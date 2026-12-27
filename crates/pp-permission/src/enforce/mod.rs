//! Permission decisions for regular tools, file path writes, network and the Bash AST.

mod bash;

use crate::auto_review::{AutoReviewDecision, AutoReviewRequest};
use crate::rules::{self, FsAccess};
use crate::{GrantTarget, PermissionRequest, ToolAccess};
use anyhow::{Result, bail};
use pp_config::config::{PermissionMode, PermissionPolicy};
use pp_core::cancellation::CancellationToken;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathWriteKind<'a> {
    WorkspaceRegular,
    ReadOnlyWorkspace,
    Protected(&'a Path),
    OutsideWorkspace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LspTrustDecision {
    /// Approved for this single tool call only; caller must not cache session trust.
    Once,
    /// User explicitly approved for the rest of this session (within the current permission mode).
    Session,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApprovedBashScope {
    pub writable: Vec<PathBuf>,
    pub allow_protected: Vec<PathBuf>,
    pub network: bool,
    pub session_reads: Vec<PathBuf>,
    pub outside_reads: Vec<PathBuf>,
}

impl crate::Gate {
    /// Confirms read permission for a protected session file identified by the sandbox.
    pub fn authorize_session_read(
        &self,
        target: &Path,
        hook_ask: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        self.authorize_path_reads(
            self.snapshot(),
            "read",
            Path::new("/"),
            &[target.to_path_buf()],
            &[],
            hook_ask,
            cancellation,
        )
    }

    /// Unified file/directory read approval gate (shared by `read` / `rg` / `glob` / `lsp`):
    /// - Protected session paths reuse read-only grants by exact path and need human confirmation the first time.
    /// - Ordinary paths outside the workspace reuse grants by directory scope; when not yet granted they go
    ///   through the optional `auto_review` approval (one-off / this session / global read-only write to `permission.toml`).
    #[allow(clippy::too_many_arguments)]
    pub fn authorize_path_reads(
        &self,
        mode: PermissionMode,
        tool: &str,
        cwd: &Path,
        session_reads: &[PathBuf],
        outside_reads: &[PathBuf],
        hook_ask: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        pp_core::cancellation::check(cancellation)?;
        if mode == PermissionMode::FullAccess && hook_ask.is_none() {
            return Ok(());
        }
        if session_reads.is_empty() && outside_reads.is_empty() && hook_ask.is_none() {
            return Ok(());
        }
        let (doc, load_error) = self.load_store();
        let policy = self.effective_tool_policy(tool, doc.as_deref());
        if mode != PermissionMode::FullAccess && matches!(policy, Some(PermissionPolicy::Deny)) {
            bail!("{tool} is blocked by permission policy.");
        }

        if mode != PermissionMode::FullAccess {
            for path in outside_reads {
                if matches!(
                    self.lookup_fs_access(doc.as_deref(), cwd, path),
                    Some(FsAccess::None)
                ) {
                    bail!(
                        "{} is blocked by permission.toml filesystem rule.",
                        path.display()
                    );
                }
            }
        }

        let unapproved_session_reads = if mode == PermissionMode::FullAccess {
            Vec::new()
        } else {
            self.unapproved_session_reads(doc.as_deref(), session_reads)?
        };
        let unapproved_outside = if mode == PermissionMode::FullAccess {
            Vec::new()
        } else {
            self.unapproved_read_paths(doc.as_deref(), cwd, outside_reads)
        };
        let policy_prompt =
            mode != PermissionMode::FullAccess && matches!(policy, Some(PermissionPolicy::Prompt));
        let forced_prompt = policy_prompt || hook_ask.is_some();
        if unapproved_session_reads.is_empty() && unapproved_outside.is_empty() && !forced_prompt {
            return Ok(());
        }

        let mut reasons = Vec::new();
        if !unapproved_session_reads.is_empty() {
            reasons.push(format!(
                "Read protected session path(s): {}",
                display_paths(&unapproved_session_reads)
            ));
        }
        if !unapproved_outside.is_empty() {
            reasons.push(format!(
                "Read outside workspace requires approval: {}",
                display_paths(&unapproved_outside)
            ));
        }
        if let Some(hook_reason) = hook_ask {
            reasons.push(hook_reason.to_owned());
        } else if policy_prompt && reasons.is_empty() {
            reasons.push("required by the permission policy for this tool.".to_owned());
        }
        let trigger = reasons.join("\n");

        if forced_prompt {
            return self.prompt_once(
                tool,
                append_load_error(&trigger, load_error.as_deref()),
                load_error.as_deref(),
                cancellation,
            );
        }

        if !unapproved_session_reads.is_empty() {
            return self.prompt_read_paths(
                tool,
                &trigger,
                unapproved_session_reads
                    .into_iter()
                    .chain(unapproved_outside)
                    .collect(),
                load_error.as_deref(),
                cancellation,
            );
        }

        let persistent_grant = self.store.is_some()
            && load_error.is_none()
            && unapproved_outside.iter().all(|p| p.to_str().is_some());
        let summary = format!("{tool} read={}", display_paths(&unapproved_outside));
        self.decide_with_optional_review(
            mode,
            PermissionRequest {
                tool: tool.to_owned(),
                agent: None,
                reason: append_load_error(&trigger, load_error.as_deref()),
                session_grant: true,
                persistent_grant,
            },
            AutoReviewRequest {
                tool: tool.to_owned(),
                agent: None,
                mode,
                cwd: cwd.to_path_buf(),
                trigger_reason: trigger,
                action_summary: truncate_summary(&summary, 1024),
                requested_writable: Vec::new(),
                requested_protected: Vec::new(),
                requested_network: false,
            },
            Some(GrantTarget::HostReadPaths(unapproved_outside)),
            load_error.as_deref(),
            cancellation,
        )
    }

    pub(super) fn unapproved_session_reads(
        &self,
        doc: Option<&rules::Document>,
        paths: &[PathBuf],
    ) -> Result<Vec<PathBuf>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let active = doc.and_then(|doc| doc.resolve_active_profile().ok());
        let grants = self
            .read_path_grants
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // A read grant for an ordinary parent directory cannot cover protected session data.
        let mut pending = Vec::new();
        for path in paths {
            let access = active
                .as_ref()
                .and_then(|profile| profile.filesystem.host.get(path.to_str()?));
            match access {
                Some(FsAccess::None) => bail!(
                    "{} is blocked by permission.toml filesystem rule.",
                    path.display()
                ),
                Some(FsAccess::Read | FsAccess::Write) => {}
                None if grants.contains(path) => {}
                None => pending.push(path.clone()),
            }
        }
        Ok(pending)
    }

    pub(super) fn prompt_read_paths(
        &self,
        tool: &str,
        reason: &str,
        paths: Vec<PathBuf>,
        load_error: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        let persistent_grant = self.store.is_some()
            && load_error.is_none()
            && paths.iter().all(|path| {
                path.to_str()
                    .is_some_and(|path| rules::validate_host_fs_path(path).is_ok())
            });
        self.prompt_user(
            PermissionRequest {
                tool: tool.to_owned(),
                agent: None,
                reason: append_load_error(reason, load_error),
                session_grant: true,
                persistent_grant,
            },
            Some(GrantTarget::HostReadPaths(paths)),
            load_error,
            cancellation,
        )
    }

    pub(super) fn unapproved_read_paths(
        &self,
        doc: Option<&rules::Document>,
        cwd: &Path,
        paths: &[PathBuf],
    ) -> Vec<PathBuf> {
        let session_granted = self
            .read_path_grants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut out = Vec::new();
        for path in paths {
            let fs_ok = matches!(
                self.lookup_fs_access(doc, cwd, path),
                Some(FsAccess::Read | FsAccess::Write)
            );
            let session_ok = session_granted
                .iter()
                .any(|granted| path == granted || path.starts_with(granted));
            if !fs_ok && !session_ok && !out.contains(path) {
                out.push(path.clone());
            }
        }
        out
    }

    pub fn enforce(
        &self,
        name: &str,
        arguments: &str,
        tier: pp_workspace::Tier,
        hook_ask: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        self.enforce_for(
            self.snapshot(),
            name,
            arguments,
            ToolAccess {
                tier,
                sandboxed: false,
                network_enabled: false,
            },
            hook_ask,
            cancellation,
        )
    }

    pub fn enforce_for(
        &self,
        mode: PermissionMode,
        name: &str,
        arguments: &str,
        access: ToolAccess,
        hook_ask: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let _ =
            self.authorize_tool_call(mode, name, arguments, access, &cwd, hook_ask, cancellation)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn authorize_tool_call(
        &self,
        mode: PermissionMode,
        name: &str,
        arguments: &str,
        access: ToolAccess,
        cwd: &Path,
        hook_ask: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<ApprovedBashScope> {
        let tier = access.tier;
        let (doc, load_error) = self.load_store();
        let policy = self.effective_tool_policy(name, doc.as_deref());
        if self.handle_hook_ask(mode, name, policy, hook_ask, cancellation)? {
            return Ok(ApprovedBashScope::default());
        }
        if mode == PermissionMode::FullAccess {
            return Ok(ApprovedBashScope::default());
        }
        match policy {
            Some(PermissionPolicy::Allow) => return Ok(ApprovedBashScope::default()),
            Some(PermissionPolicy::Deny) => {
                bail!("{name} is blocked by permission policy.")
            }
            _ => {}
        }
        let bash_analysis = (name == "bash")
            .then(|| crate::bash_ast::analyze_bash_arguments(arguments))
            .flatten();
        if let Some(reason) = bash_analysis.as_ref().and_then(|a| a.critical_reason) {
            self.prompt_once(name, reason.to_owned(), None, cancellation)?;
            return Ok(ApprovedBashScope::default());
        }
        if matches!(policy, Some(PermissionPolicy::Prompt)) {
            self.prompt_once(
                name,
                "required by the permission policy for this tool.".to_owned(),
                None,
                cancellation,
            )?;
            return Ok(ApprovedBashScope::default());
        }
        if let Some(analysis) = bash_analysis {
            return self.enforce_bash_analysis(
                mode,
                access,
                cwd,
                arguments,
                analysis,
                &[],
                &[],
                &[],
                false,
                None,
                None,
                doc,
                load_error,
                cancellation,
            );
        }

        let needs_prompt = match (mode, tier) {
            (PermissionMode::FullAccess, _) => false,
            (PermissionMode::AcceptEdits | PermissionMode::Auto, _) if access.sandboxed => false,
            (_, pp_workspace::Tier::Read) => false,
            (
                PermissionMode::Manual
                | PermissionMode::AcceptEdits
                | PermissionMode::Auto
                | PermissionMode::Plan,
                pp_workspace::Tier::Write | pp_workspace::Tier::Exec,
            ) => true,
        };
        if !needs_prompt {
            return Ok(ApprovedBashScope::default());
        }
        if self.is_preapproved(name)
            || self
                .grants
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(name)
        {
            return Ok(ApprovedBashScope::default());
        }

        let trigger = match mode {
            PermissionMode::Manual => "tool requires permission in manual mode.",
            PermissionMode::Plan => "tool requires permission in plan mode.",
            PermissionMode::AcceptEdits | PermissionMode::Auto => {
                "tool runs outside the workspace sandbox and requires permission."
            }
            PermissionMode::FullAccess => unreachable!(),
        };
        let summary = pp_core::logging::diagnostic_text(&format!("tool={name} args={arguments}"));
        self.decide_with_optional_review(
            mode,
            PermissionRequest {
                tool: name.to_owned(),
                agent: None,
                reason: append_load_error(trigger, load_error.as_deref()),
                session_grant: true,
                persistent_grant: self.store.is_some() && load_error.is_none(),
            },
            AutoReviewRequest {
                tool: name.to_owned(),
                agent: None,
                mode,
                cwd: cwd.to_path_buf(),
                trigger_reason: trigger.to_owned(),
                action_summary: truncate_summary(&summary, 1024),
                requested_writable: Vec::new(),
                requested_protected: Vec::new(),
                requested_network: false,
            },
            Some(GrantTarget::Tool(name.to_owned())),
            load_error.as_deref(),
            cancellation,
        )?;
        Ok(ApprovedBashScope::default())
    }

    /// Authorize the exact workspace set once. Never turn a batch decision into a broad grant.
    pub fn authorize_ast_batch(
        &self,
        mode: PermissionMode,
        cwd: &Path,
        targets: &[(PathBuf, PathWriteKind<'_>)],
        hook_ask: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        pp_core::cancellation::check(cancellation)?;
        let tool = "ast_edit";
        let (doc, load_error) = self.load_store();
        let policy = self.effective_tool_policy(tool, doc.as_deref());
        if mode == PermissionMode::Plan {
            bail!("AST writes are blocked in plan mode");
        }
        if mode != PermissionMode::FullAccess && policy == Some(PermissionPolicy::Deny) {
            bail!("ast_edit is blocked by permission policy");
        }
        let mut protected = Vec::new();
        let mut writable = Vec::new();
        let mut needs_prompt = false;
        let mut paths = Vec::new();
        for (path, kind) in targets {
            paths.push(path.clone());
            if mode == PermissionMode::FullAccess {
                continue;
            }
            if self.protects_path(path) {
                bail!("permission rules must be managed with /permissions");
            }
            let access = self.lookup_fs_access(doc.as_deref(), cwd, path);
            match access {
                Some(FsAccess::None) => bail!("AST target blocked by filesystem policy"),
                Some(FsAccess::Write) => continue,
                _ => {}
            }
            if self
                .path_grants
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|p| path.starts_with(p))
            {
                continue;
            }
            match kind {
                PathWriteKind::Protected(root) => protected.push(root.to_path_buf()),
                PathWriteKind::OutsideWorkspace => bail!("AST edits require workspace files"),
                PathWriteKind::ReadOnlyWorkspace => writable.push(path.clone()),
                PathWriteKind::WorkspaceRegular
                    if access.is_none()
                        && (matches!(mode, PermissionMode::AcceptEdits | PermissionMode::Auto)
                            || policy == Some(PermissionPolicy::Allow)
                            || self.is_preapproved(tool)
                            || self
                                .grants
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .contains(tool)) =>
                {
                    continue;
                }
                _ => {}
            }
            needs_prompt = true;
        }
        let summary = format!(
            "Apply preview to {} file(s): {}",
            paths.len(),
            display_paths(&paths)
        );
        if hook_ask.is_some()
            || (mode != PermissionMode::FullAccess && policy == Some(PermissionPolicy::Prompt))
        {
            return self.prompt_once(
                tool,
                format!("{} {summary}", hook_ask.unwrap_or("Approval required.")),
                load_error.as_deref(),
                cancellation,
            );
        }
        if !needs_prompt {
            return Ok(());
        }
        self.decide_with_optional_review(
            mode,
            PermissionRequest {
                tool: tool.into(),
                agent: None,
                reason: append_load_error(&summary, load_error.as_deref()),
                session_grant: false,
                persistent_grant: false,
            },
            AutoReviewRequest {
                tool: tool.into(),
                agent: None,
                mode,
                cwd: cwd.to_owned(),
                trigger_reason: summary.clone(),
                action_summary: summary,
                requested_writable: writable,
                requested_protected: protected,
                requested_network: false,
            },
            None,
            load_error.as_deref(),
            cancellation,
        )
    }

    /// Fine-grained permission gate for write/modify path tools (`write` / `edit`):
    /// distinguishes ordinary files inside the workspace, protected paths (`.git` / `.agents` / `.pp`) and paths outside the workspace.
    #[allow(clippy::too_many_arguments)]
    pub fn authorize_path_write(
        &self,
        mode: PermissionMode,
        tool: &str,
        cwd: &Path,
        target_path: &Path,
        kind: PathWriteKind<'_>,
        hook_ask: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        pp_core::cancellation::check(cancellation)?;
        let (doc, load_error) = self.load_store();
        let policy = self.effective_tool_policy(tool, doc.as_deref());
        if self.handle_hook_ask(mode, tool, policy, hook_ask, cancellation)? {
            return Ok(());
        }
        if mode == PermissionMode::FullAccess {
            return Ok(());
        }
        if mode == PermissionMode::Plan {
            bail!("Write outside the plan directory is blocked in plan mode.");
        }
        match policy {
            Some(PermissionPolicy::Deny) => bail!("{tool} is blocked by permission policy."),
            Some(PermissionPolicy::Prompt) => {
                return self.prompt_once(
                    tool,
                    "required by the permission policy for this tool.".to_owned(),
                    None,
                    cancellation,
                );
            }
            Some(PermissionPolicy::Allow) => {
                if matches!(kind, PathWriteKind::WorkspaceRegular) {
                    return Ok(());
                }
            }
            None => {}
        }

        // Check the explicit path settings of `[profile.filesystem]` in permission.toml
        if let Some(access) = self.lookup_fs_access(doc.as_deref(), cwd, target_path) {
            match access {
                FsAccess::None => bail!(
                    "{} is blocked by permission.toml filesystem rule.",
                    target_path.display()
                ),
                FsAccess::Write => return Ok(()),
                FsAccess::Read => {
                    // When explicitly set to read, even an ordinary workspace file must go through approval
                }
            }
        } else if matches!(kind, PathWriteKind::WorkspaceRegular)
            && matches!(mode, PermissionMode::AcceptEdits | PermissionMode::Auto)
        {
            return Ok(());
        }

        // Tool-level preapproved/grants may only open an "ordinary in-workspace path + Manual mode";
        // protected directories (.git/.agents/.pp) and files outside the workspace need an exact path grant!
        if matches!(kind, PathWriteKind::WorkspaceRegular)
            && (self.is_preapproved(tool)
                || self
                    .grants
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(tool))
        {
            return Ok(());
        }

        if self
            .path_grants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|granted| target_path == granted || target_path.starts_with(granted))
        {
            return Ok(());
        }

        let display_target = sanitize_display(&target_path.display().to_string());
        let (trigger, req_writable, req_protected, grant_target, persistent_grant) = match kind {
            PathWriteKind::Protected(root) => {
                let rel_root = root.strip_prefix(cwd).unwrap_or(root);
                let rel_display =
                    pp_core::text::display_text(&rel_root.display().to_string()).into_owned();
                let target_rel = target_path
                    .strip_prefix(cwd)
                    .ok()
                    .and_then(|r| r.to_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let persist_ok =
                    self.store.is_some() && load_error.is_none() && target_rel.is_some();
                (
                    format!(
                        "Protected path write requires approval ({rel_display}): {display_target}"
                    ),
                    Vec::new(),
                    vec![root.to_path_buf()],
                    Some(match target_rel {
                        Some(rel) => GrantTarget::WorkspacePath {
                            abs: target_path.to_path_buf(),
                            rel,
                        },
                        None => GrantTarget::HostPath(target_path.to_path_buf()),
                    }),
                    persist_ok,
                )
            }
            PathWriteKind::OutsideWorkspace => {
                let persist_ok =
                    self.store.is_some() && load_error.is_none() && target_path.to_str().is_some();
                (
                    format!("Edit outside workspace requires approval: {display_target}"),
                    vec![target_path.to_path_buf()],
                    Vec::new(),
                    Some(GrantTarget::HostPath(target_path.to_path_buf())),
                    persist_ok,
                )
            }
            PathWriteKind::ReadOnlyWorkspace => {
                let persist_ok = false;
                (
                    format!(
                        "Write inside workspace requires approval while read-only sandbox is active: {display_target}"
                    ),
                    Vec::new(),
                    Vec::new(),
                    Some(GrantTarget::HostPath(target_path.to_path_buf())),
                    persist_ok,
                )
            }
            PathWriteKind::WorkspaceRegular => (
                format!("Write requires approval in manual mode: {display_target}"),
                Vec::new(),
                Vec::new(),
                Some(GrantTarget::HostPath(target_path.to_path_buf())),
                false,
            ),
        };

        self.decide_with_optional_review(
            mode,
            PermissionRequest {
                tool: tool.to_owned(),
                agent: None,
                reason: append_load_error(&trigger, load_error.as_deref()),
                session_grant: true,
                persistent_grant,
            },
            AutoReviewRequest {
                tool: tool.to_owned(),
                agent: None,
                mode,
                cwd: cwd.to_path_buf(),
                trigger_reason: trigger.clone(),
                action_summary: format!("{tool} target={display_target}"),
                requested_writable: req_writable,
                requested_protected: req_protected,
                requested_network: false,
            },
            grant_target,
            load_error.as_deref(),
            cancellation,
        )
    }

    /// Internet access approval for network tools (`web_search` and URL `read`) under a network-isolated sandbox.
    #[allow(clippy::too_many_arguments)]
    pub fn authorize_network(
        &self,
        mode: PermissionMode,
        tool: &str,
        cwd: &Path,
        target_summary: &str,
        network_enabled: bool,
        hook_ask: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        pp_core::cancellation::check(cancellation)?;
        let (doc, load_error) = self.load_store();
        let policy = self.effective_tool_policy(tool, doc.as_deref());
        if self.handle_hook_ask(mode, tool, policy, hook_ask, cancellation)? {
            return Ok(());
        }
        if mode == PermissionMode::FullAccess {
            return Ok(());
        }
        match policy {
            Some(PermissionPolicy::Deny) => bail!("{tool} is blocked by permission policy."),
            Some(PermissionPolicy::Prompt) => {
                return self.prompt_once(
                    tool,
                    "required by the permission policy for this tool.".to_owned(),
                    None,
                    cancellation,
                );
            }
            Some(PermissionPolicy::Allow) => return Ok(()),
            None => {}
        }
        if network_enabled {
            return Ok(());
        }
        if let Some(doc) = &doc
            && let Ok(active) = doc.resolve_active_profile()
            && active.network.enabled == Some(true)
        {
            return Ok(());
        }
        if *self.network_grant.lock().unwrap_or_else(|e| e.into_inner())
            || self
                .grants
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(tool)
        {
            return Ok(());
        }
        let clean_target = sanitize_display(target_summary);
        let trigger = format!(
            "Internet access ({tool}) is blocked by sandbox policy (outbound network is disabled) and requires approval: {clean_target}"
        );
        self.decide_with_optional_review(
            mode,
            PermissionRequest {
                tool: tool.to_owned(),
                agent: None,
                reason: append_load_error(&trigger, load_error.as_deref()),
                session_grant: true,
                persistent_grant: self.store.is_some() && load_error.is_none(),
            },
            AutoReviewRequest {
                tool: tool.to_owned(),
                agent: None,
                mode,
                cwd: cwd.to_path_buf(),
                trigger_reason: trigger.clone(),
                action_summary: truncate_summary(&clean_target, 512),
                requested_writable: Vec::new(),
                requested_protected: Vec::new(),
                requested_network: true,
            },
            Some(GrantTarget::Network),
            load_error.as_deref(),
            cancellation,
        )
    }

    /// Requests human confirmation before starting untrusted project-configured or workspace-local LSP servers.
    /// Distinguishes one-off (`Allow once`) from explicit session approval (`Allow for this session`), and
    /// never auto-approves through `auto_review`.
    pub fn authorize_lsp_trust(
        &self,
        mode: PermissionMode,
        reason: &str,
        cancellation: &CancellationToken,
    ) -> Result<LspTrustDecision> {
        pp_core::cancellation::check(cancellation)?;
        if mode == PermissionMode::FullAccess {
            return Ok(LspTrustDecision::Once);
        }
        let (doc, load_error) = self.load_store();
        let policy = self.effective_tool_policy("lsp", doc.as_deref());
        if matches!(policy, Some(PermissionPolicy::Deny)) {
            bail!("lsp is blocked by permission policy.");
        }
        let session_grant = !matches!(policy, Some(PermissionPolicy::Prompt));
        let Some(handler) = self.handler.as_ref() else {
            let reason_note = reason
                .lines()
                .next()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| format!(" ({line})"))
                .unwrap_or_default();
            if let Some(message) = load_error {
                bail!(
                    "lsp requires permission and no interactive UI is available{reason_note}. {message}"
                );
            }
            bail!(
                "lsp requires permission and no interactive UI is available{reason_note}; run in an interactive TUI or use --permission-mode / --yolo."
            );
        };
        let decision = handler(
            PermissionRequest {
                tool: "lsp".to_owned(),
                agent: None,
                reason: append_load_error(reason, load_error.as_deref()),
                session_grant,
                persistent_grant: false,
            },
            cancellation,
        )?;
        pp_core::cancellation::check(cancellation)?;
        match decision {
            crate::PermissionDecision::Approve => Ok(LspTrustDecision::Once),
            crate::PermissionDecision::ApproveSession if session_grant => {
                Ok(LspTrustDecision::Session)
            }
            crate::PermissionDecision::ApproveSession => Ok(LspTrustDecision::Once),
            crate::PermissionDecision::ApprovePersistently | crate::PermissionDecision::Deny => {
                bail!("lsp was denied by the user.")
            }
        }
    }

    pub(super) fn decide_with_optional_review(
        &self,
        mode: PermissionMode,
        mut request: PermissionRequest,
        review_request: AutoReviewRequest,
        target: Option<GrantTarget>,
        load_error: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        if mode == PermissionMode::Auto
            && let Some(reviewer) = self
                .auto_review
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        {
            match reviewer(review_request, cancellation) {
                Ok(verdict) if verdict.decision == AutoReviewDecision::Pass => {
                    tracing::info!(
                        event = "auto_review_pass",
                        tool = %request.tool,
                        reason = %verdict.reason,
                    );
                    return Ok(());
                }
                Ok(verdict) => {
                    tracing::info!(
                        event = "auto_review_deny",
                        tool = %request.tool,
                        reason = %verdict.reason,
                    );
                    let detail = pp_core::text::display_text(&verdict.reason);
                    request.reason = format!(
                        "Reviewer flagged as potentially unsafe: {detail}\n{}",
                        request.reason
                    );
                }
                Err(error) => {
                    if error
                        .chain()
                        .any(|cause| cause.is::<pp_core::cancellation::Cancelled>())
                    {
                        return Err(error);
                    }
                    let msg = pp_core::logging::diagnostic_text(&format!("{error:#}"));
                    tracing::warn!(event = "auto_review_error", error = %msg);
                    request.reason = format!(
                        "Auto-review unavailable ({msg}); manual approval required.\n{}",
                        request.reason
                    );
                }
            }
        }
        self.prompt_user(request, target, load_error, cancellation)
    }

    pub(super) fn effective_tool_policy(
        &self,
        name: &str,
        doc: Option<&rules::Document>,
    ) -> Option<PermissionPolicy> {
        let mut best = self.policy_for(name);
        if let Some(doc) = doc
            && let Ok(active) = doc.resolve_active_profile()
            && let Some(&rule_policy) = active.tools.get(name)
        {
            best = Some(match best {
                Some(existing) if policy_severity(existing) >= policy_severity(rule_policy) => {
                    existing
                }
                _ => rule_policy,
            });
        }
        best
    }

    pub(super) fn lookup_fs_access(
        &self,
        doc: Option<&rules::Document>,
        cwd: &Path,
        target: &Path,
    ) -> Option<FsAccess> {
        let doc = doc?;
        let active = doc.resolve_active_profile().ok()?;
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let mut best: Option<(usize, FsAccess)> = None;
        for (raw, &access) in &active.filesystem.host {
            if let Some(base) = rules::expand_host_fs_path(raw, home.as_deref())
                && target.starts_with(&base)
            {
                let depth = base.components().count();
                if best.is_none_or(|(d, _)| depth >= d) {
                    best = Some((depth, access));
                }
            }
        }
        for (rel, &access) in &active.filesystem.workspace {
            let base = cwd.join(rel);
            if target.starts_with(&base) {
                let depth = base.components().count();
                if best.is_none_or(|(d, _)| depth >= d) {
                    best = Some((depth, access));
                }
            }
        }
        best.map(|(_, access)| access)
    }

    pub(super) fn prompt_once(
        &self,
        tool: &str,
        reason: String,
        load_error: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        self.prompt_user(
            PermissionRequest {
                tool: tool.to_owned(),
                agent: None,
                reason,
                session_grant: false,
                persistent_grant: false,
            },
            None,
            load_error,
            cancellation,
        )
    }

    fn handle_hook_ask(
        &self,
        mode: PermissionMode,
        tool: &str,
        policy: Option<PermissionPolicy>,
        hook_ask: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<bool> {
        let Some(reason) = hook_ask else {
            return Ok(false);
        };
        if mode != PermissionMode::FullAccess && matches!(policy, Some(PermissionPolicy::Deny)) {
            bail!("{tool} is blocked by permission policy.");
        }
        self.prompt_once(tool, reason.to_owned(), None, cancellation)?;
        Ok(true)
    }
}

pub(super) fn sanitize_display(text: &str) -> String {
    pp_core::text::display_text(&pp_core::logging::diagnostic_text(text)).into_owned()
}

pub(super) fn display_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| sanitize_display(&path.display().to_string()))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn append_load_error(reason: &str, load_error: Option<&str>) -> String {
    match load_error {
        Some(message) => format!("{reason}\nSaved permissions unavailable: {message}"),
        None => reason.to_owned(),
    }
}

pub(super) fn truncate_summary(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

pub(super) fn policy_severity(policy: PermissionPolicy) -> u8 {
    match policy {
        PermissionPolicy::Deny => 3,
        PermissionPolicy::Prompt => 2,
        PermissionPolicy::Allow => 1,
    }
}
