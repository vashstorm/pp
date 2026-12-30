//! Construction, teardown and tool-side handle accessors for `Tools`.
use anyhow::{Result, bail, ensure};
use pp_config::config::EditMode;
use pp_config::config::PermissionMode;
use pp_config::config::ToolLimits;
use pp_core::plan::PlanDocument;
use pp_permission::ToolAccess;
use serde_json::Value;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};

use super::{
    ExecuteCall, PLAN_BASE_TOOLS, PLAN_SEARCH_TOOLS, SubagentHost, ToolPolicy, Tools, is_plan_tool,
    permission, plan,
};
use pp_bash::BackgroundCleanup;
use pp_workspace::{diff, save};

/// Extract only the display path from model arguments, without touching the filesystem.
pub fn edit_path(arguments: &Value) -> Option<&str> {
    let input = arguments["input"].as_str()?.trim_start_matches('\n');
    let input = input.strip_prefix("*** Begin Patch\n").unwrap_or(input);
    input
        .lines()
        .next()?
        .strip_prefix('[')?
        .strip_suffix(']')?
        .rsplit_once('#')
        .map(|(path, _)| path)
}

impl Tools {
    /// Construction for tests and mocks only: an empty `McpManager` that never reads real user MCP definitions.
    /// `eval` availability stays conservatively off and is assigned only by `configure_eval` from config,
    /// so Python is not probed here (avoiding one extra subprocess at construction time).
    pub fn new(cwd: PathBuf, edit_mode: EditMode) -> Result<Self> {
        let workspace = save::Workspace::open(&cwd)?;
        let plan_store = save::PlanStore::for_project(&workspace.path)?;
        Ok(Self {
            artifacts: Default::default(),
            ask_handler: None,
            mcp: std::sync::Arc::new(pp_mcp::McpManager::empty()),
            mcp_shared: false,
            mcp_readonly: false,
            mcp_settings: pp_config::config::McpSettings::default(),
            lsp: None,
            lsp_cleanup: None,
            lsp_readonly: false,
            lsp_owner: pp_lsp::writethrough::Owner::new(),
            subagent: None,
            allowed_tools: None,
            yield_schema: None,
            yielded: RefCell::new(None),
            permission: permission::Gate::new(),
            skills: pp_config::skills::Skills::default().shared(),
            cwd: workspace.path.clone(),
            edit_mode,
            workspace,
            plan_store,
            cache_home: None,
            write_lock: Default::default(),
            web_cache: RefCell::default(),
            read_dedup: RefCell::default(),
            snapshots: RefCell::default(),
            project_instructions: RefCell::default(),
            background_tasks: Default::default(),
            eval_py_available: false,
            eval_js_available: None,
            eval: pp_eval::Session::new(),
            eval_enabled: true,
            eval_interpreter: None,
            eval_js_runtime: None,
            wait_state: RefCell::default(),
            limits: ToolLimits::default(),
            host_defaults: pp_workspace::host_defaults::current(),
            sandbox: std::sync::Arc::new(pp_sandbox::Sandbox::disabled()),
            ast_enabled: true,
            ast_preview: RefCell::default(),
            find_settings: Default::default(),
            rerank: None,
            exploration: Default::default(),
            web_search: pp_config::config::WebSearchSettings::default(),
            definitions_revision: 0,
        })
    }

    /// Definition-affecting setters; every one of them bumps the local definitions revision so the
    /// instruction refresh key notices the change before rebuilding the tool table.
    pub fn set_mcp(&mut self, mcp: std::sync::Arc<pp_mcp::McpManager>) {
        self.mcp = mcp;
        self.touch_definitions();
    }

    pub fn set_mcp_readonly(&mut self, readonly: bool) {
        self.mcp_readonly = readonly;
        self.touch_definitions();
    }

    pub fn set_allowed_tools(&mut self, allowed: Option<crate::AllowedTools>) {
        self.allowed_tools = allowed;
        if !self.allows_eval() {
            self.eval_py_available = false;
            self.eval_js_available = None;
        }
        self.touch_definitions();
    }

    pub fn set_subagent(&mut self, subagent: Option<std::sync::Arc<dyn SubagentHost>>) {
        self.subagent = subagent;
        self.touch_definitions();
    }

    pub fn set_yield_schema(&mut self, schema: Option<Value>) {
        self.yield_schema = schema;
        self.touch_definitions();
    }

    pub fn set_ask_handler(&mut self, handler: Option<pp_core::interaction::SharedAskHandler>) {
        self.ask_handler = handler;
        self.touch_definitions();
    }

    pub fn set_permission(&mut self, gate: permission::Gate) {
        self.permission = gate;
        self.touch_definitions();
    }

    pub fn set_skills(&mut self, skills: pp_config::skills::SharedSkills) {
        self.skills = skills;
        self.touch_definitions();
    }

    pub fn set_limits(&mut self, limits: ToolLimits) {
        self.limits = limits;
        self.touch_definitions();
    }

    pub fn configure_web_search(&mut self, settings: pp_config::config::WebSearchSettings) {
        self.web_search = settings;
        self.touch_definitions();
    }

    pub fn configure_mcp(&mut self, settings: pp_config::config::McpSettings) {
        self.mcp_settings = settings;
        self.touch_definitions();
    }

    pub(super) fn uses_mcp_proxy(&self, access: pp_mcp::Access) -> bool {
        let count = self.mcp.available_tool_count(access, |name| {
            self.allowed_tools
                .as_ref()
                .is_none_or(|allowed| allowed.allows(name))
        });
        if count == 0 {
            return false;
        }
        match self.mcp_settings.proxy {
            pp_config::config::McpProxyMode::Never => false,
            pp_config::config::McpProxyMode::Always => true,
            pp_config::config::McpProxyMode::Auto => count > self.mcp_settings.proxy_threshold,
        }
    }

    pub fn set_sandbox(&mut self, sandbox: std::sync::Arc<pp_sandbox::Sandbox>) {
        self.sandbox = sandbox;
        self.touch_definitions();
    }

    pub fn sandbox(&self) -> &std::sync::Arc<pp_sandbox::Sandbox> {
        &self.sandbox
    }

    pub fn sandbox_status(&self) -> pp_sandbox::SandboxStatus {
        self.sandbox.view(self.permission.sandbox_mode()).status()
    }

    pub fn allows_any_mcp(&self) -> bool {
        self.allowed_tools
            .as_ref()
            .is_none_or(crate::AllowedTools::allows_any_mcp)
    }

    pub fn allows_lsp_lifecycle(&self) -> bool {
        self.allowed_tools
            .as_ref()
            .is_none_or(crate::AllowedTools::allows_lsp_lifecycle)
    }

    fn allows_eval(&self) -> bool {
        self.allowed_tools
            .as_ref()
            .is_none_or(|allowed| allowed.allows("eval"))
    }

    /// Production and subagent construction entry: injects the process-wide shared `McpManager`.
    pub fn with_mcp(
        cwd: PathBuf,
        edit_mode: EditMode,
        mcp: std::sync::Arc<pp_mcp::McpManager>,
    ) -> Result<Self> {
        let mut tools = Self::new(cwd, edit_mode)?;
        tools.set_mcp(mcp);
        Ok(tools)
    }

    pub fn stop_background_tasks(&self) -> Result<()> {
        self.background_tasks.stop_all()?;
        self.wait_state.borrow_mut().clear_background();
        Ok(())
    }

    pub fn background_cleanup(&self) -> BackgroundCleanup {
        self.background_tasks.cleanup()
    }

    /// The single assignment point for `eval` availability: probes the Python and JS runtimes from the `eval` section of `settings.yml`.
    pub fn configure_eval(&mut self, settings: &pp_config::config::EvalSettings) {
        self.eval_enabled = settings.enabled;
        self.eval_interpreter.clone_from(&settings.interpreter);
        self.eval_js_runtime.clone_from(&settings.js_runtime);
        if settings.enabled && self.allows_eval() {
            let active_view = self.sandbox.view(self.permission.sandbox_mode());
            let active_status = active_view.status();
            let probe_policy = if active_status.effective == pp_sandbox::EffectiveMode::Off
                && active_status.warning().is_none()
            {
                Ok(None)
            } else {
                active_view.policy().and_then(|active| match active {
                    Some(_) => self
                        .sandbox
                        .view(Some(pp_config::config::SandboxMode::ReadOnly))
                        .policy(),
                    None => Ok(None),
                })
            };
            let probe_policy = match probe_policy {
                Ok(policy) => policy,
                Err(error) => {
                    tracing::warn!(
                        event = "eval_probe_skipped_sandbox_unavailable",
                        error = %error,
                        "skipping eval runtime probe because sandbox policy is unavailable"
                    );
                    self.eval_py_available = false;
                    self.eval_js_available = None;
                    self.touch_definitions();
                    return;
                }
            };
            let cwd = &self.cwd;
            let py_interp = self.eval_interpreter.as_deref();
            let js_rt = self.eval_js_runtime.as_deref();
            let policy_ref = probe_policy.as_deref();
            let (py_ok, js_kind) = std::thread::scope(|scope| {
                let js_handle = scope.spawn(move || {
                    pp_eval::probe_js_with_sandbox(cwd, js_rt, policy_ref)
                        .ok()
                        .map(|rt| rt.kind)
                });
                let py_ok =
                    pp_eval::probe_python_with_options(cwd, py_interp, policy_ref, false).is_ok();
                let js_kind = js_handle.join().unwrap_or(None);
                (py_ok, js_kind)
            });
            self.eval_py_available = py_ok;
            self.eval_js_available = js_kind;
        } else {
            self.eval_py_available = false;
            self.eval_js_available = None;
        }
        self.touch_definitions();
    }

    pub fn eval_available(&self) -> bool {
        self.eval_py_available || self.eval_js_available.is_some()
    }

    pub fn eval_js_available(&self) -> bool {
        self.eval_js_available.is_some()
    }

    pub fn stop_eval(&self) -> Result<()> {
        self.eval.stop()
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }
    pub fn edit_mode(&self) -> EditMode {
        self.edit_mode
    }

    /// Safe read of the current plan document through the NOFOLLOW plan store
    /// handle. Oversize, non-UTF-8, symlink, missing and special-type targets
    /// are errors; a logged snapshot is never substituted for the file. A
    /// document without a saved lifecycle path reports `No saved plan.`
    pub fn read_plan(&self, document: &PlanDocument) -> Result<String> {
        plan::read_plan(&self.plan_store, document)
    }

    /// True only when `path` resolves to the exact plan file `expected_path` inside the project's
    /// plan storage directory (`~/.pp/plans/<hash_id>/...`).
    pub fn is_plan_path(&self, path: &str, expected_path: &str) -> bool {
        self.plan_store
            .matches_path(&self.cwd, Path::new(path), expected_path)
    }

    /// Lazy, symlink-safe plan storage handle for this project (`~/.pp/plans/<hash_id>/`).
    pub fn plan_store(&self) -> &save::PlanStore {
        &self.plan_store
    }

    /// Canonical path to this project's plan storage directory (`~/.pp/plans/<hash_id>`).
    pub fn plan_dir(&self) -> &Path {
        self.plan_store.path()
    }

    /// Override the home directory backing plan storage (for isolated unit tests and mocks).
    pub fn set_plan_home(&mut self, home: &Path) -> Result<()> {
        self.plan_store = save::PlanStore::for_home_and_project(home, &self.cwd)?;
        Ok(())
    }

    /// Override the home directory backing `~/.pp/cache` (for isolated unit tests and mocks).
    pub fn set_cache_home(&mut self, home: &Path) {
        self.cache_home = Some(home.to_path_buf());
    }

    pub(in crate::tools) fn cache_dir(&self) -> Result<PathBuf> {
        match self.cache_home.as_deref() {
            Some(home) => save::cache_dir_in(home),
            None => save::cache_dir(),
        }
    }

    pub(super) fn invalidate_read_dedup_path(&self, path: &Path) {
        let mut dedup = self.read_dedup.borrow_mut();
        dedup.invalidate_path(path);
        if !path.is_absolute() {
            dedup.invalidate_path(&self.cwd.join(path));
        }
    }

    /// The caller already committed safely and passes the canonical workspace-relative path; nothing is read here.
    pub(super) fn record_committed_file(
        &self,
        call_id: &str,
        path: PathBuf,
        before: diff::Original,
        after: &[u8],
        emit: &mut dyn FnMut(pp_core::events::AgentEvent),
    ) {
        self.note_change(&path);
        let diff = diff::committed(&before, Some(after));
        self.snapshots.borrow_mut().invalidate(&path);
        self.invalidate_read_dedup_path(&path);
        emit(pp_core::events::AgentEvent::FileChanged {
            id: call_id.to_owned(),
            path: path.display().to_string(),
            diff,
        });
    }

    pub fn invalidate_read_dedup(&self) {
        self.read_dedup.borrow_mut().clear();
    }

    pub fn clear_caches(&self) {
        self.web_cache.borrow_mut().clear();
        self.read_dedup.borrow_mut().clear();
        self.snapshots.borrow_mut().clear();
    }

    pub fn mcp_access(&self) -> pp_mcp::Access {
        if self.mcp_readonly {
            pp_mcp::Access::ReadOnly
        } else {
            pp_mcp::Access::Full
        }
    }

    pub(super) fn authorize_call<'a>(
        &'a self,
        call: &ExecuteCall<'_, '_, '_>,
        hook_ask: Option<&'a str>,
    ) -> Result<AuthorizedAccess<'a>> {
        // Freeze the permission tier and the actual sandbox snapshot (including the /sandbox override) before any approval wait,
        // so switching tiers or clearing the override during the wait cannot affect a call already in approval.
        self.sandbox
            .set_permission_overlay(self.permission.sandbox_overlay(&self.cwd));
        let (permissions, sandbox_mode) = self.permission.snapshot_with_sandbox();
        let sandbox = self.sandbox.view(sandbox_mode);
        let name = call.name;
        let arguments = call.arguments;
        let policy_check = self.check_tool_policy_and_features(call)?;
        let PolicyCheck {
            mcp_access,
            lsp_access,
            is_mcp,
            mcp_readonly_tool,
            mcp_target_name,
            resolved_mcp_call,
            apply,
        } = policy_check;
        // MCP tools not marked read-only keep the Execute write-tier permission rules under Plan;
        // local read tools (read/rg/glob/lsp) under Execute and Plan go through sandbox read-path classification and approval,
        // while Review stays non-interactive and read-only, with the sandbox intercepting out-of-scope reads directly.
        let needs_permission = match call.policy {
            ToolPolicy::Execute { .. } => {
                !(mcp_readonly_tool && self.subagent.as_ref().is_some_and(|b| b.plan_mode()))
            }
            ToolPolicy::Plan { .. } => is_mcp && !mcp_readonly_tool,
            ToolPolicy::Review => false,
        };
        let is_read_checked_tool = matches!(
            name,
            "read" | "rg" | "glob" | "lsp" | "find" | "ast_grep" | "ast_edit"
        );
        let mut read_policy: Option<std::sync::Arc<pp_sandbox::Policy>> = None;
        let mut plan_glob_scope = None;
        let mut approved_session_read = None;

        if matches!(call.policy, ToolPolicy::Review)
            && name == "lsp"
            && let Some(policy) = sandbox.policy()?
        {
            for target in
                pp_lsp::tool::resolve_read_targets(&self.cwd, arguments, call.cancellation)?
            {
                policy.check_read(&target)?;
            }
        }

        if needs_permission
            || (matches!(call.policy, ToolPolicy::Plan { .. }) && is_read_checked_tool)
        {
            let perm_name = mcp_target_name.as_str();
            let perm_args = resolved_mcp_call
                .as_ref()
                .map_or(arguments, |resolved| resolved.inner_arguments.as_str());
            let tier = if mcp_readonly_tool {
                permission::Tier::Read
            } else {
                permission::tier_of_arguments(perm_name, perm_args)
            };
            // Approval must reflect the real sandbox policy frozen for this call: only sandbox-constrained
            // tools under Execute count as sandboxed when the policy really exists. off / auto degradation
            // (policy is None) falls back to ordinary approval; explicitly enabled but unavailable on the
            // platform fails closed, returning an error before approval or any side effect.
            let sandbox_checked_tool = matches!(call.policy, ToolPolicy::Execute { .. })
                && (apply || matches!(name, "write" | "edit" | "bash" | "bash_task" | "eval"));
            let policy = if permissions == PermissionMode::FullAccess {
                None
            } else if sandbox_checked_tool
                || (matches!(call.policy, ToolPolicy::Execute { .. }) && name == "web_search")
                || (matches!(
                    call.policy,
                    ToolPolicy::Execute { .. } | ToolPolicy::Plan { .. }
                ) && is_read_checked_tool)
            {
                sandbox.policy()?
            } else {
                None
            };
            let sandboxed = sandbox_checked_tool && policy.is_some();
            let network_enabled = policy.as_ref().is_none_or(|p| p.network());
            let read_target = (name == "read")
                .then(|| super::read::parse_args(arguments, &self.cwd).ok())
                .flatten()
                .and_then(|path| super::read::Target::parse(&path, &self.cwd).ok());
            let deferred_to_dispatch = matches!(call.policy, ToolPolicy::Execute { .. })
                && (apply
                    || matches!(name, "bash" | "write" | "edit" | "web_search")
                    || read_target.as_ref().is_some_and(|target| target.is_url()));

            let mut path_reads_authorized = false;
            if is_read_checked_tool && let Some(policy) = policy.as_ref() {
                let authorized = self.authorize_sandbox_read_paths(
                    call,
                    ReadPathCheck {
                        perm_name,
                        permissions,
                        policy,
                        apply,
                        read_target,
                        hook_ask,
                    },
                )?;
                read_policy = Some(authorized.read_policy);
                plan_glob_scope = authorized.plan_glob_scope;
                approved_session_read = authorized.approved_session_read;
                path_reads_authorized = authorized.authorized;
            }

            if needs_permission && !path_reads_authorized && !deferred_to_dispatch {
                self.permission.enforce_for(
                    permissions,
                    perm_name,
                    perm_args,
                    ToolAccess {
                        tier,
                        sandboxed,
                        network_enabled,
                    },
                    hook_ask,
                    call.cancellation,
                )?;
            }
        }
        let lsp_registry = self.resolve_lsp_registry_trust(call, permissions)?;
        Ok(AuthorizedAccess {
            mcp_access,
            lsp_access,
            lsp_registry,
            permissions,
            sandbox,
            read_policy,
            plan_glob_scope,
            hook_ask,
            resolved_mcp_call,
            approved_session_read,
        })
    }

    /// Execution-layer policy gate and feature switches. Runs before argument parsing,
    /// file access, process creation, and MCP dispatch.
    fn check_tool_policy_and_features(
        &self,
        call: &ExecuteCall<'_, '_, '_>,
    ) -> Result<PolicyCheck> {
        let name = call.name;
        let arguments = call.arguments;
        ensure!(
            self.yielded.borrow().is_none(),
            "subagent task is complete; further tools were not executed"
        );
        if name == "plan_submit"
            && let Some(binding) = &self.subagent
        {
            ensure!(
                !binding.pending(),
                "wait for the subagent result to complete and commit to context before submitting a plan."
            );
        }
        if let Some(allowed) = &self.allowed_tools
            && !(name == "yield" && self.yield_schema.is_some())
        {
            allowed.authorize_call(name, arguments)?;
        }
        // A sealed batch (plan already submitted) refuses every call before
        // any parsing or dispatch, while still producing one result per call
        // ID through the ordinary ToolStarted/ToolFinished path.
        if let ToolPolicy::Plan { sealed: true, .. } = call.policy {
            bail!("Not executed: plan submitted for review.");
        }
        let is_mcp_search = name == super::mcp_proxy::MCP_SEARCH_TOOL;
        let is_mcp_call = name == super::mcp_proxy::MCP_CALL_TOOL;
        let resolved_mcp_call = if is_mcp_call {
            Some(super::mcp_proxy::resolve_call(&self.mcp, arguments)?)
        } else {
            None
        };
        if let Some(resolved) = &resolved_mcp_call
            && let Some(allowed) = &self.allowed_tools
        {
            allowed.authorize_call(&resolved.exposed_name, &resolved.inner_arguments)?;
        }
        let mcp_target_name = resolved_mcp_call
            .as_ref()
            .map_or(name, |resolved| resolved.exposed_name.as_str());
        let is_mcp = is_mcp_call || name.starts_with("mcp__");
        let mcp_readonly_tool = is_mcp && self.mcp.is_read_only(mcp_target_name);
        let mcp_access = match call.policy {
            ToolPolicy::Review => pp_mcp::Access::ReadOnly,
            _ => self.mcp_access(),
        };
        let allowed = match &call.policy {
            ToolPolicy::Execute { .. } => {
                !is_plan_tool(name)
                    && (is_mcp_search
                        || mcp_access == pp_mcp::Access::Full
                        || !is_mcp
                        || mcp_readonly_tool)
            }
            ToolPolicy::Review => {
                PLAN_BASE_TOOLS.contains(&name)
                    || PLAN_SEARCH_TOOLS.contains(&name)
                    || name == "lsp" && self.lsp.is_some()
                    || is_mcp_search
                    || mcp_readonly_tool
            }
            ToolPolicy::Plan { .. } => {
                PLAN_BASE_TOOLS.contains(&name)
                    || PLAN_SEARCH_TOOLS.contains(&name)
                    || name == "lsp" && self.lsp.is_some()
                    || is_mcp_search
                    || is_mcp
                        && (mcp_access == pp_mcp::Access::Full || mcp_readonly_tool)
                        && self.mcp.has_available_tool(mcp_target_name)
                    || self.subagent.is_some() && matches!(name, "task" | "wait")
                    || name == "write"
                    || is_plan_tool(name)
                    || matches!(name, "checkpoint" | "rewind" | "ast_edit")
                    || name == "ask" && self.ask_handler.is_some()
            }
        };
        // Legacy shell-style find calls remain unavailable even in research modes.
        let legacy_find = name == "find"
            && serde_json::from_str::<Value>(arguments).is_ok_and(|v| v.get("args").is_some());
        if !allowed || (legacy_find && !matches!(call.policy, ToolPolicy::Execute { .. })) {
            bail!(
                "{}",
                match &call.policy {
                    ToolPolicy::Execute { .. } => {
                        format!("{name} is only available in Plan mode.")
                    }
                    ToolPolicy::Review => "Tool is not available during Plan review.".to_owned(),
                    ToolPolicy::Plan { .. } => "Tool is not available in Plan mode.".to_owned(),
                }
            );
        }
        let apply = name == "ast_edit" && super::ast::is_apply(arguments)?;
        if matches!(name, "ast_grep" | "ast_edit") {
            ensure!(self.ast_enabled, "AST tools disabled");
            if name == "ast_edit" {
                ensure!(
                    !apply || matches!(call.policy, ToolPolicy::Execute { .. }),
                    "AST edits are not allowed in this mode"
                );
            }
        }
        if name == "find" {
            ensure!(self.find_settings.enabled, "find disabled");
        }
        if matches!(name, "checkpoint" | "rewind") {
            ensure!(self.exploration_enabled(), "Exploration tools unavailable");
        }
        if name == "eval" && !self.eval_enabled {
            bail!("eval is disabled in settings.");
        }
        if name == "web_search" && !self.web_search.enabled {
            bail!("web_search is disabled in settings.");
        }
        // An explicit call fails outright when not installed (enabled=false or the Agent did not initialize LSP),
        // neither entering approval nor trying to discover a server.
        if name == "lsp" && self.lsp.is_none() {
            bail!("lsp is not available; LSP is disabled or not installed.");
        }
        // LSP action-level authorization happens in the execution layer: restricted modes (Plan/Review/readonly
        // subagents) reject write actions without even parsing their arguments, and it must precede the permission
        // gate so a restricted Agent cannot bypass the allowlist through an approval prompt. Schema trimming is only a hint.
        let lsp_access = match &call.policy {
            ToolPolicy::Execute { .. } if !self.lsp_readonly => pp_lsp::tool::Access::Execute,
            _ => pp_lsp::tool::Access::ReadOnly,
        };
        if name == "lsp" {
            pp_lsp::tool::validate_access(arguments, lsp_access)?;
        }
        if let Some(message) = self.instruction_batch_blocked() {
            bail!("{message}");
        }
        let mcp_target_name = resolved_mcp_call
            .as_ref()
            .map_or(name.to_owned(), |resolved| resolved.exposed_name.clone());
        Ok(PolicyCheck {
            mcp_access,
            lsp_access,
            is_mcp,
            mcp_readonly_tool,
            mcp_target_name,
            resolved_mcp_call,
            apply,
        })
    }

    fn authorize_sandbox_read_paths<'a>(
        &'a self,
        call: &ExecuteCall<'_, '_, '_>,
        check: ReadPathCheck<'_>,
    ) -> Result<AuthorizedReadPaths<'a>> {
        let name = call.name;
        let arguments = call.arguments;
        let raw_targets: Vec<PathBuf> = match name {
            "read" => check
                .read_target
                .as_ref()
                .and_then(|target| target.local_path(&self.cwd))
                .into_iter()
                .collect(),
            "ast_grep" | "find" | "ast_edit" if !check.apply => self.candidate_roots(arguments)?,
            "rg" => super::rg::inspect_roots(&self.cwd, arguments)?,
            "glob" => super::glob::inspect_root(&self.cwd, arguments)?
                .into_iter()
                .collect(),
            "lsp" => pp_lsp::tool::resolve_read_targets(&self.cwd, arguments, call.cancellation)?,
            _ => Vec::new(),
        };

        let mut session_checks = Vec::new();
        let mut outside_checks = Vec::new();
        let mut session_reads = Vec::new();
        let mut outside_reads = Vec::new();
        let mut plan_glob_scope = None;
        for local in raw_targets {
            match check.policy.classify_read(&local) {
                pp_sandbox::ReadAccessCheck::Allowed => {}
                pp_sandbox::ReadAccessCheck::ImmutableDenied(msg) => bail!("{msg}"),
                pp_sandbox::ReadAccessCheck::NeedsSessionApproval(path) => {
                    if name == "read" {
                        ensure!(path.is_file(), "read requires a regular file");
                    }
                    session_checks.push((local, path.clone()));
                    if !session_reads.contains(&path) {
                        session_reads.push(path);
                    }
                }
                pp_sandbox::ReadAccessCheck::NeedsOutsideApproval(path) => {
                    // Glob can start at the shared plans directory in Plan mode, but the
                    // walker must stay within the current project's subtree.
                    if name == "glob"
                        && matches!(call.policy, ToolPolicy::Plan { .. })
                        && self.plan_dir().parent() == Some(path.as_path())
                    {
                        plan_glob_scope = Some(self.plan_dir());
                        continue;
                    }
                    outside_checks.push((local, path.clone()));
                    if !outside_reads.contains(&path) {
                        outside_reads.push(path);
                    }
                }
            }
        }

        if session_reads.is_empty() && outside_reads.is_empty() {
            return Ok(AuthorizedReadPaths {
                read_policy: std::sync::Arc::clone(check.policy),
                plan_glob_scope,
                approved_session_read: None,
                authorized: false,
            });
        }
        self.permission.authorize_path_reads(
            check.permissions,
            check.perm_name,
            &self.cwd,
            &session_reads,
            &outside_reads,
            check.hook_ask,
            call.cancellation,
        )?;
        for (local, expected) in &session_checks {
            ensure!(
                check.policy.classify_read(local)
                    == pp_sandbox::ReadAccessCheck::NeedsSessionApproval(expected.clone()),
                "approved session path changed during permission check"
            );
        }
        for (local, expected) in &outside_checks {
            let result = check.policy.classify_read(local);
            ensure!(
                matches!(
                    &result,
                    pp_sandbox::ReadAccessCheck::NeedsOutsideApproval(current)
                        if current == expected
                ) || matches!(&result, pp_sandbox::ReadAccessCheck::Allowed),
                "approved read path changed during permission check"
            );
        }
        let scoped = check
            .policy
            .with_approved_reads(&session_reads, &outside_reads)?;
        let approved_session_read = if name == "read"
            && let Some(target) = check.read_target
            && let [only_session] = session_reads.as_slice()
        {
            Some((target, only_session.clone()))
        } else {
            None
        };
        Ok(AuthorizedReadPaths {
            read_policy: scoped,
            plan_glob_scope,
            approved_session_read,
            authorized: true,
        })
    }

    fn resolve_lsp_registry_trust(
        &self,
        call: &ExecuteCall<'_, '_, '_>,
        permissions: PermissionMode,
    ) -> Result<Option<pp_lsp::Registry>> {
        if call.name != "lsp" {
            return Ok(None);
        }
        let Some(registry) = &self.lsp else {
            return Ok(None);
        };
        if permissions == PermissionMode::FullAccess
            && matches!(call.policy, ToolPolicy::Execute { .. })
        {
            return Ok(Some(registry.with_full_access_bypass()));
        }
        let arguments = call.arguments;
        let parsed = serde_json::from_str::<Value>(arguments).ok();
        let action_name = parsed
            .as_ref()
            .and_then(|v| v.get("action"))
            .and_then(Value::as_str);
        let file_arg = parsed
            .as_ref()
            .and_then(|v| v.get("file"))
            .and_then(Value::as_str);
        if matches!(action_name, Some("status")) {
            return Ok(Some(registry.clone()));
        }
        let raw_targets =
            pp_lsp::tool::resolve_read_targets(&self.cwd, arguments, call.cancellation)?;
        let check_all = raw_targets.is_empty()
            || file_arg.is_some_and(|f| f.contains(['*', '?', '[', '{']) || f.trim() == "*")
            || raw_targets.iter().any(|p| p.is_dir());
        let mut untrusted = Vec::new();
        let mut seen_servers = std::collections::HashSet::new();
        if check_all {
            for srv in registry.untrusted_project_servers()? {
                if seen_servers.insert((srv.name.clone(), srv.identity.clone())) {
                    untrusted.push(srv);
                }
            }
        } else {
            for target in &raw_targets {
                for srv in registry.untrusted_project_servers_for_file(target)? {
                    if seen_servers.insert((srv.name.clone(), srv.identity.clone())) {
                        untrusted.push(srv);
                    }
                }
            }
        }
        let (already_trusted, needs_approval): (Vec<_>, Vec<_>) = untrusted
            .into_iter()
            .partition(|srv| self.permission.is_lsp_identity_trusted(&srv.identity));
        if !needs_approval.is_empty() {
            let details: Vec<String> = needs_approval
                .iter()
                .map(|s| format!("{} ({}; {})", s.name, s.executable.display(), s.reason))
                .collect();
            ensure!(
                matches!(call.policy, ToolPolicy::Execute { .. }),
                "Untrusted project-configured or workspace-local LSP server(s) require approval in Execute mode before starting: {}",
                details.join(", ")
            );
            let trust_reason = format!(
                "Project-configured or workspace-local LSP server(s) run unsandboxed and require trust approval before starting: {}",
                details.join("; ")
            );
            let decision = self.permission.authorize_lsp_trust(
                permissions,
                &trust_reason,
                call.cancellation,
            )?;
            let mut approved = Vec::with_capacity(already_trusted.len() + needs_approval.len());
            approved.extend(already_trusted);
            approved.extend(needs_approval.iter().cloned());
            let scoped = registry.with_approved_project_servers(&approved)?;
            if decision == permission::LspTrustDecision::Session {
                self.permission
                    .grant_lsp_session_trust(needs_approval.into_iter().map(|s| s.identity));
            }
            Ok(Some(scoped))
        } else if !already_trusted.is_empty() {
            Ok(Some(
                registry.with_approved_project_servers(&already_trusted)?,
            ))
        } else {
            Ok(Some(registry.clone()))
        }
    }
}

struct PolicyCheck {
    mcp_access: pp_mcp::Access,
    lsp_access: pp_lsp::tool::Access,
    is_mcp: bool,
    mcp_readonly_tool: bool,
    mcp_target_name: String,
    resolved_mcp_call: Option<super::mcp_proxy::ResolvedMcpCall>,
    apply: bool,
}

struct ReadPathCheck<'a> {
    perm_name: &'a str,
    permissions: PermissionMode,
    policy: &'a std::sync::Arc<pp_sandbox::Policy>,
    apply: bool,
    read_target: Option<super::read::Target>,
    hook_ask: Option<&'a str>,
}

struct AuthorizedReadPaths<'a> {
    read_policy: std::sync::Arc<pp_sandbox::Policy>,
    plan_glob_scope: Option<&'a Path>,
    approved_session_read: Option<(super::read::Target, PathBuf)>,
    authorized: bool,
}

pub(super) struct AuthorizedAccess<'a> {
    pub(super) mcp_access: pp_mcp::Access,
    pub(super) lsp_access: pp_lsp::tool::Access,
    pub(super) lsp_registry: Option<pp_lsp::Registry>,
    pub(super) permissions: PermissionMode,
    pub(super) sandbox: pp_sandbox::SandboxView<'a>,
    pub(super) read_policy: Option<std::sync::Arc<pp_sandbox::Policy>>,
    pub(super) plan_glob_scope: Option<&'a Path>,
    pub(super) hook_ask: Option<&'a str>,
    pub(super) resolved_mcp_call: Option<super::mcp_proxy::ResolvedMcpCall>,
    pub(super) approved_session_read: Option<(super::read::Target, PathBuf)>,
}

impl Drop for Tools {
    fn drop(&mut self) {
        if let Some(binding) = self.subagent.take().filter(|b| b.is_root())
            && let Err(error) = binding.shutdown()
        {
            tracing::error!(error=%error,"subagent exit cleanup failed");
        }
        // Only the owner of the root/standalone Registry holds this handle; explicit stop leaves error
        // reporting to the caller, so this is a safety-net reclaim.
        if let Some(mut cleanup) = self.lsp_cleanup.take()
            && let Err(error) = cleanup.stop()
        {
            tracing::error!(error=%error,"LSP exit cleanup failed");
        }
    }
}
