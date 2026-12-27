//! LSP wiring and save linkage for `Tools`.
use anyhow::Result;
use async_openai::types::chat::FunctionObject;
use pp_core::cancellation::CancellationToken;
use pp_core::cancellation::Cancelled;
use pp_core::cancellation::CleanupError;
use pp_core::events::AgentEvent;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;

use super::POST_SAVE_SYNC;
use super::Tools;

pub(super) struct ScopedLspHost<'a> {
    tools: &'a Tools,
    registry: Option<pp_lsp::Registry>,
    read_policy: Option<std::sync::Arc<pp_sandbox::Policy>>,
}

impl pp_lsp::tool::LspToolHost for ScopedLspHost<'_> {
    fn lsp_registry(&self) -> Option<&pp_lsp::Registry> {
        self.registry.as_ref()
    }

    fn lsp_owner_id(&self) -> &str {
        self.tools.lsp_owner.id()
    }

    fn workspace(&self) -> &pp_workspace::save::Workspace {
        &self.tools.workspace
    }

    fn authorize_read_path(&self, path: &Path) -> Result<()> {
        if let Some(policy) = self.read_policy.as_ref() {
            policy.check_read(path)?;
        }
        Ok(())
    }
}

impl Tools {
    pub(super) fn scoped_lsp_host(
        &self,
        registry: Option<pp_lsp::Registry>,
        read_policy: Option<std::sync::Arc<pp_sandbox::Policy>>,
    ) -> ScopedLspHost<'_> {
        ScopedLspHost {
            tools: self,
            registry,
            read_policy,
        }
    }

    pub fn lsp_registry(&self) -> Option<&pp_lsp::Registry> {
        self.lsp.as_ref()
    }

    /// The root/standalone owner installs the Registry and keeps the exit cleanup right. With `enabled=false`
    /// it neither exposes the tool nor holds cleanup, skipping discovery and delivery entirely.
    pub fn install_lsp(&mut self, registry: pp_lsp::Registry) {
        if !registry.enabled() {
            self.lsp = None;
            self.lsp_cleanup = None;
            self.touch_definitions();
            return;
        }
        let cleanup = registry.cleanup();
        // Reinstalling the same Registry (Plan↔Execute keeps clients) only transfers the cleanup right;
        // with a different Registry the old handle reclaims the old process when it leaves scope.
        if let Some(mut previous) = self.lsp_cleanup.take() {
            previous.supersede(&cleanup);
        }
        self.lsp_cleanup = Some(cleanup);
        self.lsp = Some(registry);
        self.touch_definitions();
    }

    /// A subagent borrows the parent Registry: it shares the same clients but never obtains the right
    /// to stop the parent process, and Drop does not reclaim the parent server.
    pub fn install_shared_lsp(&mut self, registry: pp_lsp::Registry) {
        debug_assert!(
            self.lsp_cleanup.is_none(),
            "child tools must not own an LSP cleanup handle"
        );
        self.lsp = registry.enabled().then_some(registry);
        self.touch_definitions();
    }

    /// Hands a new cleanup handle to an external holder such as the TUI; it exists only after the owner installs.
    /// Multiple handles for one Registry are handed over via `Cleanup::supersede`, so cleanup never runs twice.
    pub fn lsp_cleanup(&self) -> Option<pp_lsp::Cleanup> {
        self.lsp_cleanup.as_ref()?;
        self.lsp.as_ref().map(pp_lsp::Registry::cleanup)
    }

    pub fn set_lsp_readonly(&mut self, readonly: bool) {
        self.lsp_readonly = readonly;
        self.touch_definitions();
    }

    /// LSP tool schema: present only once a Registry is installed; restricted modes trim both the
    /// schema and the execution-layer actions, so a hidden schema is never an authorization boundary.
    pub(super) fn lsp_definition(&self, read_only: bool) -> Option<FunctionObject> {
        self.lsp
            .as_ref()
            .map(|_| pp_lsp::tool::definition(read_only))
    }

    /// The LSP Registry this session can auto-link: neither a disabled nor a read-only session takes part in ordinary writes.
    pub(super) fn lsp_save_registry(&self) -> Option<&pp_lsp::Registry> {
        self.lsp
            .as_ref()
            .filter(|registry| registry.enabled() && !self.lsp_readonly)
    }

    /// Returns a call-scoped Registry authorized for save linkage on `path` under the frozen
    /// `permissions` mode without mutating shared trust state.
    fn save_registry_for_file(
        &self,
        registry: &pp_lsp::Registry,
        path: &Path,
        permissions: pp_config::config::PermissionMode,
    ) -> Option<pp_lsp::Registry> {
        if permissions == pp_config::config::PermissionMode::FullAccess {
            return Some(registry.with_full_access_bypass());
        }
        // Background save linkage must never trigger an untrusted project-local LSP server without prior session approval.
        let untrusted = registry.untrusted_project_servers_for_file(path).ok()?;
        if untrusted.is_empty() {
            return Some(registry.clone());
        }
        if untrusted
            .iter()
            .all(|server| self.permission.is_lsp_identity_trusted(&server.identity))
        {
            registry.with_approved_project_servers(&untrusted).ok()
        } else {
            None
        }
    }

    /// After the final commit and once the diff is published: sync clients and collect inline diagnostics per settings.
    ///
    /// Returns ordinary warnings; `Cancelled`/`CleanupError` still propagate upward with their types.
    pub(super) fn finish_lsp_save(
        &self,
        request: LspSaveRequest<'_>,
        emit: &mut dyn FnMut(AgentEvent),
        result: &mut Value,
    ) -> Result<Vec<String>> {
        let LspSaveRequest {
            call_id,
            origin,
            path,
            created,
            ticket,
            diagnostics,
            permissions,
            cancellation,
        } = request;
        let Some(registry) = self.lsp_save_registry() else {
            return Ok(Vec::new());
        };
        let Some(scoped_registry) = self.save_registry_for_file(registry, path, permissions) else {
            return Ok(Vec::new());
        };
        let (Some(ticket), true) = (ticket, diagnostics) else {
            return Ok(pp_lsp::writethrough::sync_saved(
                &scoped_registry,
                path,
                created,
                Instant::now() + POST_SAVE_SYNC,
                cancellation,
            ));
        };
        let mut warnings = Vec::new();
        match scoped_registry.diagnostics().collect_after_save(
            &scoped_registry,
            &self.lsp_owner,
            ticket,
            origin,
            created,
            None,
        ) {
            Ok(Some(report)) => {
                // The diff was already published in the previous step; the inline diagnostics event only displays that same report.
                emit(AgentEvent::LspDiagnostics {
                    id: Some(call_id.to_owned()),
                    report: report.clone(),
                });
                result["diagnostics"] = json!(&report);
                result["content"] = json!(pp_lsp::diagnostics::render(
                    &report,
                    Some(pp_lsp::diagnostics::AUTO_MESSAGE_LIMIT),
                ));
            }
            Ok(None) => warnings.push(format!(
                "Diagnostics for {} are still running in the background; a late report will follow.",
                path.display()
            )),
            Err(error) if is_control_lsp_error(&error) => return Err(error),
            Err(error) => warnings.push(format!("Diagnostics were not collected: {error:#}")),
        }
        Ok(warnings)
    }
}

pub(super) struct LspSaveRequest<'a> {
    pub(super) call_id: &'a str,
    pub(super) origin: &'a str,
    pub(super) path: &'a Path,
    pub(super) created: bool,
    pub(super) ticket: Option<pp_lsp::writethrough::Ticket>,
    pub(super) diagnostics: bool,
    pub(super) permissions: pp_config::config::PermissionMode,
    pub(super) cancellation: &'a CancellationToken,
}

/// Control-flow errors must keep their type; ordinary diagnostic failures are only status notes.
fn is_control_lsp_error(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.is::<Cancelled>() || cause.is::<CleanupError>())
}
