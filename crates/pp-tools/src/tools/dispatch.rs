//! Implementation bodies of the `execute_inner` tool branches: the parent `tools` module keeps only gating and thin dispatch.
//!
//! Submodules use `impl Tools` blocks to reach ancestor private fields and methods instead of adding getters.
//! The `bash`/`edit`/`read` modules get a `_tool` suffix to avoid shadowing `tools::bash`/`tools::edit`/`tools::read`.

mod ask;
mod bash_tool;
mod edit_tool;
mod eval_tool;
mod read_tool;
mod subagent;
mod web_search_tool;
mod write;

use super::*;

pub(in crate::tools) struct MutationTarget {
    pub(in crate::tools) record_key: PathBuf,
    pub(in crate::tools) is_external: bool,
    pub(in crate::tools) target: save::Target,
}

pub(in crate::tools) struct StagedFileCommit {
    pub(in crate::tools) original: diff::Original,
    pub(in crate::tools) final_bytes: Vec<u8>,
    pub(in crate::tools) created: bool,
    pub(in crate::tools) saved_warning: Option<String>,
    pub(in crate::tools) result: Value,
}

pub(in crate::tools) struct FileMutationContext<'a> {
    pub(in crate::tools) tool: &'a str,
    pub(in crate::tools) call_id: &'a str,
    pub(in crate::tools) permissions: pp_config::config::PermissionMode,
    pub(in crate::tools) sandbox: Option<pp_sandbox::SandboxView<'a>>,
    pub(in crate::tools) hook_ask: Option<&'a str>,
    pub(in crate::tools) cancellation: &'a CancellationToken,
}

impl Tools {
    pub(in crate::tools) fn commit_file_mutation(
        &self,
        ctx: &FileMutationContext<'_>,
        raw_path: &str,
        create_parents: bool,
        emit: &mut dyn FnMut(AgentEvent),
        diagnostics_enabled: fn(&pp_lsp::Registry) -> bool,
        stage_and_save: impl FnOnce(&save::Target, &Path) -> Result<StagedFileCommit>,
    ) -> Result<Value> {
        let prepared = self.prepare_mutation_target(
            ctx.tool,
            raw_path,
            create_parents,
            ctx.permissions,
            ctx.sandbox,
            ctx.hook_ask,
            ctx.cancellation,
        )?;
        self.commit_prepared(ctx, prepared, emit, diagnostics_enabled, stage_and_save)
    }

    pub(in crate::tools) fn commit_prepared(
        &self,
        ctx: &FileMutationContext<'_>,
        prepared: MutationTarget,
        emit: &mut dyn FnMut(AgentEvent),
        diagnostics_enabled: fn(&pp_lsp::Registry) -> bool,
        stage_and_save: impl FnOnce(&save::Target, &Path) -> Result<StagedFileCommit>,
    ) -> Result<Value> {
        let MutationTarget {
            record_key: normalized_path,
            is_external,
            target,
        } = prepared;
        let registry = (!is_external).then(|| self.lsp_save_registry()).flatten();
        let absolute = registry
            .map(|registry| registry.cwd().join(&normalized_path))
            .unwrap_or_else(|| self.cwd.join(&normalized_path));
        // Stale diagnostics are invalidated as soon as the new mutation starts; this must precede the write lock and the client operation.
        let ticket = registry.map(|registry| registry.diagnostics().mutate(&absolute));
        let guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let StagedFileCommit {
            original,
            final_bytes,
            created,
            saved_warning,
            mut result,
        } = stage_and_save(&target, &normalized_path)?;
        // Recording and diff use the content actually committed by this call.
        self.record_committed_file(ctx.call_id, normalized_path, original, &final_bytes, emit);
        drop(guard);
        if ctx.cancellation.is_cancelled() {
            // Committed side effects are kept and the existing cancellation chain is reused.
            return Err(Cancelled.into());
        }
        let mut warnings = Vec::new();
        if let Some(warning) = saved_warning {
            warnings.push(warning);
        }
        let diagnostics = registry.is_some_and(|registry| {
            diagnostics_enabled(registry) && registry.has_servers_for_file(&absolute)
        });
        warnings.extend(self.finish_lsp_save(
            lsp::LspSaveRequest {
                call_id: ctx.call_id,
                origin: ctx.tool,
                path: &absolute,
                created,
                ticket,
                diagnostics,
                permissions: ctx.permissions,
                cancellation: ctx.cancellation,
            },
            emit,
            &mut result,
        )?);
        if !warnings.is_empty() {
            result["warning"] = json!(warnings.join("; "));
        }
        Ok(result)
    }

    /// Resolve and authorize `write` / `edit` target paths: workspace regular files, `/tmp`,
    /// protected directories (`.git` / `.agents` / `.pp`, requiring approval) and absolute paths outside the workspace (`fullAccess` skips approval, other modes require it).
    #[allow(clippy::too_many_arguments)]
    pub(in crate::tools) fn prepare_mutation_target(
        &self,
        tool: &str,
        raw_path: &str,
        create_parents: bool,
        permissions: pp_config::config::PermissionMode,
        sandbox: Option<pp_sandbox::SandboxView<'_>>,
        hook_ask: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<MutationTarget> {
        let managed = self.workspace.key(Path::new(raw_path));
        let (record_key, abs_path, is_external) = match managed {
            Ok(key) => {
                let abs = if key.is_absolute() {
                    key.clone()
                } else {
                    self.cwd.join(&key)
                };
                (key, abs, false)
            }
            Err(err) => {
                if permissions == pp_config::config::PermissionMode::FullAccess {
                    let candidate = expand_tilde_for_full_access(raw_path);
                    let joined = if candidate.is_absolute() {
                        candidate
                    } else {
                        self.cwd.join(candidate)
                    };
                    let abs = lexically_clean_abs(&joined);
                    (abs.clone(), abs, true)
                } else {
                    let candidate = Path::new(raw_path);
                    if !candidate.is_absolute() {
                        return Err(err);
                    }
                    let abs = lexically_clean_abs(candidate);
                    (abs.clone(), abs, true)
                }
            }
        };

        if permissions != pp_config::config::PermissionMode::FullAccess {
            ensure!(
                !self.permission.protects_path(&abs_path),
                "permission rules must be managed with /permissions"
            );
        }

        let policy = if permissions == pp_config::config::PermissionMode::FullAccess {
            None
        } else {
            match sandbox {
                Some(view) => view.policy()?,
                None => None,
            }
        };
        let fallback_protected = protected_ancestor(&self.cwd, &abs_path);
        let sandbox_protected = policy
            .as_ref()
            .and_then(|p| match p.classify_write(&abs_path) {
                pp_sandbox::WriteAccessCheck::NeedsProtectedApproval(root) => Some(root),
                _ => None,
            });
        let effective_kind = if let Some(policy) = &policy {
            match policy.classify_write(&abs_path) {
                pp_sandbox::WriteAccessCheck::ImmutableDenied(msg) => bail!("{msg}"),
                pp_sandbox::WriteAccessCheck::NeedsProtectedApproval(_) => {
                    permission::PathWriteKind::Protected(
                        sandbox_protected
                            .as_deref()
                            .expect("checked NeedsProtectedApproval"),
                    )
                }
                pp_sandbox::WriteAccessCheck::NeedsOutsideApproval(_) => {
                    permission::PathWriteKind::OutsideWorkspace
                }
                pp_sandbox::WriteAccessCheck::NeedsReadOnlyApproval(_) => {
                    permission::PathWriteKind::ReadOnlyWorkspace
                }
                pp_sandbox::WriteAccessCheck::Allowed => {
                    if is_external {
                        permission::PathWriteKind::OutsideWorkspace
                    } else {
                        permission::PathWriteKind::WorkspaceRegular
                    }
                }
            }
        } else if let Some(root) = fallback_protected.as_deref() {
            permission::PathWriteKind::Protected(root)
        } else if is_external {
            permission::PathWriteKind::OutsideWorkspace
        } else {
            permission::PathWriteKind::WorkspaceRegular
        };

        self.permission.authorize_path_write(
            permissions,
            tool,
            &self.cwd,
            &abs_path,
            effective_kind,
            hook_ask,
            cancellation,
        )?;

        let target = if permissions == pp_config::config::PermissionMode::FullAccess {
            self.workspace
                .unrestricted_target(&abs_path, create_parents)?
        } else if is_external {
            self.workspace.external_target(&abs_path, create_parents)?
        } else {
            self.workspace.target(Path::new(raw_path), create_parents)?
        };

        Ok(MutationTarget {
            record_key,
            is_external,
            target,
        })
    }

    pub(super) fn execute_inner(
        &self,
        call: &mut ExecuteCall<'_, '_, '_>,
        hook: Option<&dyn ToolHookCall>,
        hook_ask: Option<&str>,
        images: &mut Vec<read::ToolImage>,
    ) -> Result<(Value, Option<PlanChange>, Option<todo::TodoChange>)> {
        let access = self.authorize_call(call, hook_ask)?;
        self.note_effect(call.name);
        let sandbox = access.sandbox;
        if let Some(value) = self.dispatch_subagent(
            call.name,
            call.arguments,
            call.call_id,
            &call.policy,
            call.cancellation,
            call.emit,
            call.wait_keepalive.as_deref_mut(),
        )? {
            return Ok((value, None, None));
        }
        let file_sandbox = (access.permissions != pp_config::config::PermissionMode::FullAccess)
            .then_some(sandbox);
        match call.name {
            "yield" => {
                let value: Value = serde_json::from_str(call.arguments)?;
                let data = value.get("data").context("yield requires data")?;
                validate_output(
                    self.yield_schema.as_ref().context("yield unavailable")?,
                    data,
                )?;
                *self.yielded.borrow_mut() = Some(data.clone());
                Ok(json!({"ok":true,"completed":true}))
            }
            "ask" => self.run_ask(call.arguments, call.call_id, call.cancellation),
            "read" => {
                if let Some((target, path)) = access.approved_session_read {
                    let result = read::approved_session(
                        target,
                        path,
                        &self.workspace,
                        self.limits,
                        self.edit_mode,
                        call.cancellation,
                    )?;
                    images.extend(result.images);
                    return Ok((result.value, None, None));
                }
                return self.run_read(
                    call.arguments,
                    call.cancellation,
                    call.web,
                    images,
                    access.permissions,
                    sandbox,
                    access.read_policy,
                    access.hook_ask,
                );
            }
            "edit" => self.run_edit(
                call.arguments,
                call.call_id,
                call.cancellation,
                call.emit,
                access.permissions,
                file_sandbox,
                access.hook_ask,
            ),
            "write" => {
                return self.run_write(call, access.permissions, file_sandbox, access.hook_ask);
            }
            "bash" => self.run_bash(call, access.permissions, sandbox, access.hook_ask),
            "bash_task" => self.run_bash_task(call.arguments, call.call_id, call.emit),
            "eval" => return self.run_eval(call, hook, images, access.permissions, sandbox),
            "rg" => {
                let policy =
                    self.effective_read_policy(access.permissions, access.read_policy, sandbox)?;
                rg::run_with_policy(
                    &self.cwd,
                    self.limits.rg,
                    self.edit_mode,
                    &self.workspace,
                    &mut self.snapshots.borrow_mut(),
                    call.arguments,
                    call.cancellation,
                    Some(&self.artifacts),
                    policy,
                )
            }
            "glob" => {
                let policy =
                    self.effective_read_policy(access.permissions, access.read_policy, sandbox)?;
                glob::run_with_policy(
                    &self.cwd,
                    call.arguments,
                    call.cancellation,
                    policy,
                    access.plan_glob_scope,
                )
            }
            "web_search" => {
                return self.run_web_search(
                    call.arguments,
                    call.cancellation,
                    call.web,
                    &call.policy,
                    access.permissions,
                    sandbox,
                    access.hook_ask,
                );
            }
            "lsp" => {
                let read_policy =
                    self.effective_read_policy(access.permissions, access.read_policy, sandbox)?;
                let host = self.scoped_lsp_host(access.lsp_registry, read_policy);
                pp_lsp::tool::run(
                    &host,
                    call.arguments,
                    call.call_id,
                    access.lsp_access,
                    call.cancellation,
                    call.emit,
                )
            }
            "find" | "ast_grep" | "ast_edit" => {
                let policy =
                    self.effective_read_policy(access.permissions, access.read_policy, sandbox)?;
                match call.name {
                    "find" => self.find_code(call, policy),
                    "ast_grep" => self.ast_search(call, policy),
                    _ => self.ast_edit(call, policy, access.permissions, access.hook_ask),
                }
            }
            "checkpoint" | "rewind" => self.exploration_request(call),
            "plan_find" => bail!("{} is no longer available; use glob", call.name),
            "plan_submit" => {
                // Only ToolPolicy::Plan passes the gate for plan tools; the
                // outcome is reported to the caller instead of mutating any
                // workflow state here.
                let ToolPolicy::Plan {
                    document, input, ..
                } = call.policy
                else {
                    unreachable!("plan tools are gated to ToolPolicy::Plan");
                };
                return plan::run(&self.plan_store, document, input, call.name, call.arguments)
                    .map(|(value, change)| (value, change, None));
            }
            "todo" => {
                return self
                    .run_todo(&call.policy, call.arguments)
                    .map(|(value, change)| (value, None, change));
            }
            "mcp_search" => super::mcp_proxy::run_search(
                &self.mcp,
                access.mcp_access,
                self.allowed_tools.as_ref(),
                call.arguments,
            ),
            "mcp_call" => {
                let resolved = access
                    .resolved_mcp_call
                    .as_ref()
                    .context("unresolved mcp_call target")?;
                self.call_mcp(
                    &resolved.exposed_name,
                    &resolved.inner_arguments,
                    access.mcp_access,
                    call.cancellation,
                )
            }
            _ => self.call_mcp(
                call.name,
                call.arguments,
                access.mcp_access,
                call.cancellation,
            ),
        }
        .map(|value| (value, None, None))
    }

    fn effective_read_policy(
        &self,
        permissions: pp_config::config::PermissionMode,
        read_policy: Option<std::sync::Arc<pp_sandbox::Policy>>,
        sandbox: pp_sandbox::SandboxView<'_>,
    ) -> Result<Option<std::sync::Arc<pp_sandbox::Policy>>> {
        if permissions == pp_config::config::PermissionMode::FullAccess {
            Ok(None)
        } else if let Some(policy) = read_policy {
            Ok(Some(policy))
        } else {
            sandbox.policy()
        }
    }

    fn call_mcp(
        &self,
        name: &str,
        arguments: &str,
        access: pp_mcp::Access,
        cancellation: &CancellationToken,
    ) -> Result<Value> {
        if self.mcp_shared {
            self.mcp.proxy_call(name, arguments, access, cancellation)
        } else {
            self.mcp.call(name, arguments, access, cancellation)
        }
    }
}

pub(super) fn protected_ancestor(cwd: &Path, abs_path: &Path) -> Option<PathBuf> {
    let mut cwd_comps = cwd.components();
    let mut path_comps = abs_path.components();
    loop {
        match (cwd_comps.next(), path_comps.next()) {
            (None, Some(std::path::Component::Normal(first))) => {
                let name = first.to_str()?;
                if name.eq_ignore_ascii_case_on_macos(".git")
                    || name.eq_ignore_ascii_case_on_macos(".agents")
                    || name.eq_ignore_ascii_case_on_macos(".pp")
                    || name.eq_ignore_ascii_case_on_macos(".mcp.json")
                {
                    return Some(cwd.join(first));
                }
                if name.eq_ignore_ascii_case_on_macos(".claude")
                    && let Some(std::path::Component::Normal(second)) = path_comps.next()
                    && second
                        .to_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case_on_macos(".mcp.json"))
                {
                    return Some(cwd.join(first).join(second));
                }
                return None;
            }
            (Some(a), Some(b)) if component_eq_platform(a, b) => continue,
            _ => return None,
        }
    }
}

trait StrPlatformEq {
    fn eq_ignore_ascii_case_on_macos(&self, other: &str) -> bool;
}

impl StrPlatformEq for str {
    fn eq_ignore_ascii_case_on_macos(&self, other: &str) -> bool {
        if cfg!(target_os = "macos") {
            self.eq_ignore_ascii_case(other)
        } else {
            self == other
        }
    }
}

fn component_eq_platform(a: std::path::Component<'_>, b: std::path::Component<'_>) -> bool {
    match (a, b) {
        (std::path::Component::Normal(sa), std::path::Component::Normal(sb)) => {
            if cfg!(target_os = "macos") {
                match (sa.to_str(), sb.to_str()) {
                    (Some(ta), Some(tb)) => ta.eq_ignore_ascii_case(tb),
                    _ => sa == sb,
                }
            } else {
                sa == sb
            }
        }
        _ => a == b,
    }
}

fn expand_tilde_for_full_access(raw_path: &str) -> PathBuf {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        if raw_path == "~" {
            return PathBuf::from(home);
        }
        if let Some(rest) = raw_path.strip_prefix("~/") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw_path)
}
