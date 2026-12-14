//! Effective permissions, tool gating, auto-review callbacks and user grants.
//!
//! Interactive requests go to the caller through `PermissionHandler`;
//! without a handler the call is denied. The tool allowlist is checked before permissions; Execute tools and
//! Plan MCP tools not marked read-only go through this module.

use pp_config::config::{PermissionMode, PermissionPolicy, SandboxMode};
use pp_sandbox::SandboxOverlay;
use std::path::{Path, PathBuf};

mod auto_review;
mod bash_ast;
mod enforce;
mod preapproved;
mod rules;

pub use auto_review::{
    AutoReviewCallback, AutoReviewDecision, AutoReviewRequest, AutoReviewVerdict,
};
pub use enforce::{ApprovedBashScope, LspTrustDecision, PathWriteKind};
use preapproved::PreapprovedTools;
pub use preapproved::{BashCommandPattern, check_bash_command_rules};
pub use rules::{BashRule, FsAccess, MatchMode, SandboxGrant};

use anyhow::{Result, bail};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex},
};

use pp_core::cancellation::CancellationToken;

pub use pp_workspace::Tier;

/// Runtime shape of the settings.yml `tools:` section; constructed inside the permission gate.
#[derive(Clone, Debug, Default)]
struct PermissionConfig {
    policy: BTreeMap<String, PermissionPolicy>,
}

impl From<pp_config::config::ToolsSettings> for PermissionConfig {
    fn from(settings: pp_config::config::ToolsSettings) -> Self {
        Self {
            policy: settings.permission,
        }
    }
}

/// Permission request: carries only the tool name and a redacted reason, never raw arguments;
/// argument details are viewed in the TUI through the existing ToolStarted / Ctrl+O.
#[derive(Clone, Debug)]
pub struct PermissionRequest {
    pub tool: String,
    pub agent: Option<String>,
    pub reason: String,
    /// True only when this prompt allows "allow for this session"; forced prompts
    /// (critical commands, user `prompt` policy) ask every time and do not offer the option.
    pub session_grant: bool,
    pub persistent_grant: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionDecision {
    Approve,
    ApproveSession,
    ApprovePersistently,
    Deny,
}

pub type PermissionCallback =
    dyn Fn(PermissionRequest, &CancellationToken) -> Result<PermissionDecision> + Send + Sync;
pub type PermissionHandler = Box<PermissionCallback>;

pub struct ToolAccess {
    pub tier: Tier,
    pub sandboxed: bool,
    pub network_enabled: bool,
}

#[derive(Default)]
struct ModeState {
    config: PermissionConfig,
    configured: PermissionMode,
    startup: Option<PermissionMode>,
    selected: Option<PermissionMode>,
    manage_sandbox: bool,
    full_access_unlocked: bool,
    last_execute_mode: PermissionMode,
    pre_plan_selected: Option<Option<PermissionMode>>,
    pre_plan_manage_sandbox: Option<bool>,
}

impl ModeState {
    fn current(&self) -> PermissionMode {
        self.selected.or(self.startup).unwrap_or(self.configured)
    }

    fn sandbox_mode(&self) -> Option<SandboxMode> {
        self.manage_sandbox.then(|| match self.current() {
            PermissionMode::FullAccess => SandboxMode::Off,
            PermissionMode::Manual | PermissionMode::AcceptEdits | PermissionMode::Auto => {
                SandboxMode::WorkspaceWrite
            }
            PermissionMode::Plan => SandboxMode::ReadOnly,
        })
    }
}

#[derive(Clone)]
pub struct Gate {
    default_mode: PermissionMode,
    /// Session-level grants for regular tools.
    grants: Arc<Mutex<HashSet<String>>>,
    /// Session-level grants for Bash command rules (precise to arguments/files).
    bash_grants: Arc<Mutex<HashSet<BashRule>>>,
    /// Session-level write grants for concrete file paths (for .git/.agents/outside the workspace/read-only).
    path_grants: Arc<Mutex<HashSet<PathBuf>>>,
    /// Session-level read grants for files/directories outside the workspace and protected session paths.
    read_path_grants: Arc<Mutex<HashSet<PathBuf>>>,
    /// Session-level internet access grant.
    network_grant: Arc<Mutex<bool>>,
    /// Session-level trust grants for project-configured or workspace-local LSP server identities.
    lsp_trust_grants: Arc<Mutex<HashSet<String>>>,
    /// Tool pre-approval set granted to this run by CLI `--allowed-tools`; not cleared by session resets.
    preapproved: Arc<Mutex<PreapprovedTools>>,
    handler: Option<Arc<PermissionCallback>>,
    auto_review: Arc<Mutex<Option<Arc<AutoReviewCallback>>>>,
    modes: Arc<Mutex<ModeState>>,
    sandbox_grants: Arc<Mutex<HashSet<SandboxGrant>>>,
    store: Option<rules::Store>,
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate {
    pub fn new() -> Self {
        let default_mode = PermissionMode::FullAccess;
        Self {
            default_mode,
            grants: Default::default(),
            bash_grants: Default::default(),
            path_grants: Default::default(),
            read_path_grants: Default::default(),
            network_grant: Default::default(),
            lsp_trust_grants: Default::default(),
            preapproved: Default::default(),
            handler: None,
            auto_review: Default::default(),
            modes: Arc::new(Mutex::new(ModeState {
                configured: default_mode,
                full_access_unlocked: true,
                last_execute_mode: PermissionMode::FullAccess,
                ..Default::default()
            })),
            sandbox_grants: Default::default(),
            store: None,
        }
    }

    pub fn for_process(
        agent_dir: &Path,
        startup: Option<PermissionMode>,
        _sandbox_override: bool,
    ) -> Self {
        let default_mode = PermissionMode::Manual;
        let full_access_unlocked = startup == Some(PermissionMode::FullAccess);
        let last_execute_mode = match startup {
            Some(mode) if mode != PermissionMode::Plan => mode,
            _ => PermissionMode::Manual,
        };
        Self {
            default_mode,
            modes: Arc::new(Mutex::new(ModeState {
                config: PermissionConfig::default(),
                configured: default_mode,
                startup,
                selected: None,
                manage_sandbox: startup.is_some(),
                full_access_unlocked,
                last_execute_mode,
                pre_plan_selected: None,
                pre_plan_manage_sandbox: None,
            })),
            store: Some(rules::Store::new(agent_dir)),
            ..Self::new()
        }
    }

    pub fn protects_path(&self, path: &Path) -> bool {
        self.store
            .as_ref()
            .is_some_and(|store| store.protects_path(path))
    }

    pub fn snapshot(&self) -> PermissionMode {
        self.snapshot_with_sandbox().0
    }

    pub fn sandbox_mode(&self) -> Option<SandboxMode> {
        self.snapshot_with_sandbox().1
    }

    /// Atomically reads the currently effective permission mode and its sandbox preset for a single tool call entry point.
    pub fn snapshot_with_sandbox(&self) -> (PermissionMode, Option<SandboxMode>) {
        let state = self.modes.lock().unwrap_or_else(|error| error.into_inner());
        (state.current(), state.sandbox_mode())
    }

    /// Exports the filesystem and network overlay of the active `permission.toml` profile for sandbox synchronization.
    pub fn sandbox_overlay(&self, cwd: &Path) -> SandboxOverlay {
        let Some(store) = &self.store else {
            return SandboxOverlay::default();
        };
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        store
            .load()
            .ok()
            .and_then(|doc| doc.sandbox_overlay(cwd, home.as_deref()).ok())
            .unwrap_or_default()
    }

    pub fn full_access_unlocked(&self) -> bool {
        self.modes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .full_access_unlocked
    }

    pub fn last_execute_mode(&self) -> PermissionMode {
        self.modes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .last_execute_mode
    }

    pub fn next_mode(&self, include_plan: bool) -> PermissionMode {
        let state = self.modes.lock().unwrap_or_else(|error| error.into_inner());
        state
            .current()
            .next_in_cycle(state.full_access_unlocked, include_plan)
    }

    pub fn select(&self, requested: Option<PermissionMode>) -> Result<PermissionMode> {
        let mut state = self.modes.lock().unwrap_or_else(|error| error.into_inner());
        let current = state.current();
        let selected =
            requested.unwrap_or_else(|| current.next_in_cycle(state.full_access_unlocked, true));
        if selected == PermissionMode::FullAccess && !state.full_access_unlocked {
            bail!("fullAccess requires starting pp with --yolo or --permission-mode fullAccess.");
        }
        state.selected = Some(selected);
        if selected != PermissionMode::Plan {
            state.last_execute_mode = selected;
            state.pre_plan_selected = None;
            state.pre_plan_manage_sandbox = None;
        }
        state.manage_sandbox = true;
        if current != selected {
            self.clear_session();
        }
        Ok(selected)
    }

    pub fn enter_plan_mode(&self) {
        let mut state = self.modes.lock().unwrap_or_else(|error| error.into_inner());
        let current = state.current();
        if current != PermissionMode::Plan {
            state.pre_plan_selected = Some(state.selected);
            state.pre_plan_manage_sandbox = Some(state.manage_sandbox);
            state.last_execute_mode = current;
            state.selected = Some(PermissionMode::Plan);
            state.manage_sandbox = true;
            self.clear_session();
        }
    }

    pub fn leave_plan_mode(&self, requested: Option<PermissionMode>) -> Result<PermissionMode> {
        let mut state = self.modes.lock().unwrap_or_else(|error| error.into_inner());
        let current = state.current();
        if let Some(target) = requested {
            if target == PermissionMode::Plan {
                bail!("cannot leave Plan mode into plan permission.");
            }
            if target == PermissionMode::FullAccess && !state.full_access_unlocked {
                bail!(
                    "fullAccess requires starting pp with --yolo or --permission-mode fullAccess."
                );
            }
            state.pre_plan_selected = None;
            state.pre_plan_manage_sandbox = None;
            state.last_execute_mode = target;
            state.selected = Some(target);
            state.manage_sandbox = true;
            if current != target {
                self.clear_session();
            }
            return Ok(target);
        }
        if current != PermissionMode::Plan {
            return Ok(current);
        }
        let target = state.last_execute_mode;
        let prev_selected = state.pre_plan_selected.take().unwrap_or(Some(target));
        let prev_manage_sandbox = state.pre_plan_manage_sandbox.take().unwrap_or(true);
        if state.startup == Some(PermissionMode::Plan) && prev_selected.is_none() {
            state.selected = Some(target);
            state.manage_sandbox = true;
        } else {
            state.selected = prev_selected;
            state.manage_sandbox = prev_manage_sandbox;
        }
        let next = state.current();
        if current != next {
            self.clear_session();
        }
        Ok(next)
    }

    pub fn clear_session(&self) {
        self.grants
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        self.bash_grants
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        self.path_grants
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        self.read_path_grants
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        *self
            .network_grant
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = false;
        self.sandbox_grants
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        self.lsp_trust_grants
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    pub fn is_lsp_identity_trusted(&self, identity: &str) -> bool {
        self.lsp_trust_grants
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(identity)
    }

    pub fn grant_lsp_session_trust(&self, identities: impl IntoIterator<Item = String>) {
        self.lsp_trust_grants
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .extend(identities);
    }

    /// Registers the process-level pre-approved tools and fine-grained Bash command rule set from CLI `--allowed-tools`.
    pub fn grant_allowed_tools(
        &self,
        exact: impl IntoIterator<Item = String>,
        prefixes: Vec<String>,
        all_standard: bool,
        bash_patterns: Vec<BashCommandPattern>,
    ) {
        let mut preapproved = self
            .preapproved
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        preapproved.exact = exact.into_iter().collect();
        preapproved.prefixes = prefixes;
        preapproved.all_standard = all_standard;
        preapproved.bash_patterns = bash_patterns;
    }

    pub(crate) fn is_preapproved(&self, name: &str) -> bool {
        self.preapproved
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(name)
    }

    pub(crate) fn matches_preapproved_bash_leaf(&self, leaf: &bash_ast::LeafCommand) -> bool {
        self.preapproved
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .matches_bash_leaf(leaf)
    }

    pub fn list_rules(&self) -> Result<String> {
        self.store.as_ref().map_or_else(
            || Ok("No saved permission rules.".into()),
            rules::Store::list,
        )
    }

    pub fn save_bash_rule(&self, rule: BashRule) -> Result<()> {
        let Some(store) = &self.store else {
            bail!("permission rule store unavailable");
        };
        store.save_bash_batch(vec![rule])
    }

    pub fn revoke_rule(&self, target: &str) -> Result<()> {
        let Some(store) = &self.store else {
            bail!("permission rule store unavailable");
        };
        store.revoke(target)
    }

    pub fn authorize_sandbox(
        &self,
        grant: SandboxGrant,
        cwd: Option<&Path>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        pp_core::cancellation::check(cancellation)?;
        let mode = self.snapshot();
        if mode == PermissionMode::FullAccess {
            return Ok(());
        }
        if self
            .sandbox_grants
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(&grant)
        {
            return Ok(());
        }
        let load_error = match self.store.as_ref().map(rules::Store::load).transpose() {
            Ok(Some(doc)) if doc.sandbox.iter().any(|rule| rule == &grant) => {
                return Ok(());
            }
            Ok(_) => None,
            Err(error) => {
                let message = pp_core::logging::diagnostic_text(&format!("{error:#}"));
                tracing::warn!(%message, "failed to read persistent permissions");
                Some(message)
            }
        };
        let mut reason = grant.summary(cwd);
        if let Some(message) = &load_error {
            reason.push_str(&format!("\nSaved permissions unavailable: {message}"));
        }
        let persistent_grant = self.store.is_some() && load_error.is_none();
        if mode == PermissionMode::Auto
            && let Some(reviewer) = self
                .auto_review
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        {
            let review_req = AutoReviewRequest {
                tool: "bash".into(),
                agent: None,
                mode,
                cwd: cwd
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("/")),
                trigger_reason: grant.summary(cwd),
                action_summary: pp_core::logging::diagnostic_text(&grant.command),
                requested_writable: grant.writable.clone(),
                requested_protected: grant.allow_protected.clone(),
                requested_network: grant.network,
            };
            match reviewer(review_req, cancellation) {
                Ok(verdict) if verdict.decision == AutoReviewDecision::Pass => return Ok(()),
                Ok(verdict) => {
                    reason = format!(
                        "Reviewer flagged as potentially unsafe: {}\n{reason}",
                        pp_core::text::display_text(&verdict.reason)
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
                    reason = format!(
                        "Auto-review unavailable ({msg}); manual approval required.\n{reason}"
                    );
                }
            }
        }

        let Some(handler) = &self.handler else {
            if let Some(message) = load_error {
                bail!(
                    "Bash requires sandbox permission and no interactive UI is available. {message}"
                );
            }
            bail!("Bash requires sandbox permission and no interactive UI is available.");
        };
        let decision = handler(
            PermissionRequest {
                tool: "bash".into(),
                agent: None,
                reason,
                session_grant: true,
                persistent_grant,
            },
            cancellation,
        )?;
        pp_core::cancellation::check(cancellation)?;
        match decision {
            PermissionDecision::Approve => Ok(()),
            PermissionDecision::ApproveSession => {
                self.sandbox_grants
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .insert(grant);
                Ok(())
            }
            PermissionDecision::ApprovePersistently if persistent_grant => {
                self.store
                    .as_ref()
                    .expect("persistent grant option requires a rules store")
                    .save(grant)?;
                pp_core::cancellation::check(cancellation)?;
                Ok(())
            }
            PermissionDecision::ApprovePersistently => {
                bail!("persistent permission is unavailable")
            }
            PermissionDecision::Deny => bail!("Bash sandbox permission was denied by the user."),
        }
    }

    pub fn label(&mut self, label: String, owner: String) {
        if let Some(handler) = self.handler.clone() {
            self.handler = Some(Arc::new(move |mut request, token| {
                request.agent = Some(owner.clone());
                request.reason = format!("[{label}] {}", request.reason);
                pp_core::cancellation::check(token)?;
                handler(request, token)
            }));
        }
    }

    pub fn set_config(&self, settings: pp_config::config::ToolsSettings) {
        let mut state = self.modes.lock().unwrap_or_else(|error| error.into_inner());
        state.configured = self.default_mode;
        state.manage_sandbox = state.selected.is_some() || state.startup.is_some();
        state.config = PermissionConfig::from(settings);
    }

    pub fn set_handler(&mut self, handler: PermissionHandler) {
        self.handler = Some(Arc::from(handler));
    }

    pub fn set_auto_review_handler(&self, handler: Arc<AutoReviewCallback>) {
        *self
            .auto_review
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(handler);
    }

    /// Effective permission mode; read-only query that stores no extra state.
    pub fn effective_mode(&self) -> PermissionMode {
        self.snapshot()
    }

    pub(crate) fn policy_for(&self, name: &str) -> Option<PermissionPolicy> {
        self.modes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .config
            .policy
            .get(name)
            .copied()
    }

    pub(crate) fn load_store(&self) -> (Option<Arc<rules::Document>>, Option<String>) {
        match self.store.as_ref().map(rules::Store::load).transpose() {
            Ok(doc) => (doc, None),
            Err(error) => {
                let message = pp_core::logging::diagnostic_text(&format!("{error:#}"));
                tracing::warn!(%message, "failed to read persistent permissions");
                (None, Some(message))
            }
        }
    }

    pub(crate) fn prompt_user(
        &self,
        request: PermissionRequest,
        target: Option<GrantTarget>,
        load_error: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        let Some(handler) = self.handler.as_ref() else {
            let reason_note = request
                .reason
                .lines()
                .next()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| format!(" ({line})"))
                .unwrap_or_default();
            if let Some(message) = load_error {
                bail!(
                    "{} requires permission and no interactive UI is available{reason_note}. {message}",
                    request.tool
                );
            }
            bail!(
                "{} requires permission and no interactive UI is available{reason_note}; run in an interactive TUI or use --permission-mode / --yolo.",
                request.tool
            );
        };
        let name = request.tool.clone();
        let allow_session_grant = request.session_grant;
        let allow_persistent_grant = request.persistent_grant;
        let decision = handler(request, cancellation)?;
        pp_core::cancellation::check(cancellation)?;
        match decision {
            PermissionDecision::Approve => Ok(()),
            PermissionDecision::ApproveSession => {
                if allow_session_grant {
                    match target {
                        Some(GrantTarget::Tool(tool_name)) => {
                            self.grants
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(tool_name);
                        }
                        Some(GrantTarget::BashRules(rules)) => {
                            let mut bash_grants =
                                self.bash_grants.lock().unwrap_or_else(|e| e.into_inner());
                            for rule in rules {
                                bash_grants.insert(rule);
                            }
                        }
                        Some(GrantTarget::Sandbox(grant)) => {
                            self.sandbox_grants
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(grant);
                        }
                        Some(GrantTarget::BashAndSandbox { rules, sandbox }) => {
                            let mut bash_grants =
                                self.bash_grants.lock().unwrap_or_else(|e| e.into_inner());
                            for rule in rules {
                                bash_grants.insert(rule);
                            }
                            drop(bash_grants);
                            self.sandbox_grants
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(sandbox);
                        }
                        Some(GrantTarget::WorkspacePath { abs, .. })
                        | Some(GrantTarget::HostPath(abs)) => {
                            self.path_grants
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(abs);
                        }
                        Some(GrantTarget::HostReadPaths(paths)) => {
                            let mut read_grants = self
                                .read_path_grants
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            for path in paths {
                                read_grants.insert(path);
                            }
                        }
                        Some(GrantTarget::BashAndOutsideReads {
                            rules,
                            sandbox,
                            read_paths,
                        }) => {
                            if let Some(rules) = rules {
                                let mut bash_grants =
                                    self.bash_grants.lock().unwrap_or_else(|e| e.into_inner());
                                for rule in rules {
                                    bash_grants.insert(rule);
                                }
                            }
                            if let Some(sandbox) = sandbox {
                                self.sandbox_grants
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .insert(sandbox);
                            }
                            let mut read_grants = self
                                .read_path_grants
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            for path in read_paths {
                                read_grants.insert(path);
                            }
                        }
                        Some(GrantTarget::Network) => {
                            *self.network_grant.lock().unwrap_or_else(|e| e.into_inner()) = true;
                        }
                        None => {}
                    }
                }
                Ok(())
            }
            PermissionDecision::ApprovePersistently if allow_persistent_grant => {
                let store = self
                    .store
                    .as_ref()
                    .expect("persistent grant option requires a rules store");
                match target {
                    Some(GrantTarget::Tool(tool_name)) => {
                        store.save_tool(&tool_name, PermissionPolicy::Allow)?
                    }
                    Some(GrantTarget::BashRules(rules)) => store.save_bash_batch(rules)?,
                    Some(GrantTarget::Sandbox(grant)) => store.save(grant)?,
                    Some(GrantTarget::BashAndSandbox { rules, sandbox }) => {
                        store.save_bash_batch(rules)?;
                        store.save(sandbox)?;
                    }
                    Some(GrantTarget::WorkspacePath { rel, .. }) => {
                        store.save_workspace_fs(&rel, FsAccess::Write)?
                    }
                    Some(GrantTarget::HostPath(abs)) => {
                        let raw = abs
                            .to_str()
                            .ok_or_else(|| anyhow::anyhow!("non-UTF-8 path cannot be saved"))?;
                        store.save_host_fs(raw, FsAccess::Write)?;
                    }
                    Some(GrantTarget::HostReadPaths(paths)) => {
                        store.save_host_reads(&paths)?;
                    }
                    Some(GrantTarget::BashAndOutsideReads {
                        rules,
                        sandbox,
                        read_paths,
                    }) => {
                        if let Some(rules) = rules {
                            store.save_bash_batch(rules)?;
                        }
                        if let Some(sandbox) = sandbox {
                            store.save(sandbox)?;
                        }
                        for abs in read_paths {
                            let raw = abs
                                .to_str()
                                .ok_or_else(|| anyhow::anyhow!("non-UTF-8 path cannot be saved"))?;
                            store.save_host_fs(raw, FsAccess::Read)?;
                        }
                    }
                    Some(GrantTarget::Network) => store.save_network_enabled(true)?,
                    None => bail!("{name} was denied by the user."),
                }
                pp_core::cancellation::check(cancellation)?;
                Ok(())
            }
            PermissionDecision::ApprovePersistently => {
                bail!("{name} was denied by the user.")
            }
            PermissionDecision::Deny => bail!("{name} was denied by the user."),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum GrantTarget {
    Tool(String),
    BashRules(Vec<BashRule>),
    Sandbox(SandboxGrant),
    BashAndSandbox {
        rules: Vec<BashRule>,
        sandbox: SandboxGrant,
    },
    WorkspacePath {
        abs: PathBuf,
        rel: String,
    },
    HostPath(PathBuf),
    HostReadPaths(Vec<PathBuf>),
    BashAndOutsideReads {
        rules: Option<Vec<BashRule>>,
        sandbox: Option<SandboxGrant>,
        read_paths: Vec<PathBuf>,
    },
    Network,
}

#[cfg(test)]
fn destructive_reason(arguments: &str) -> Option<&'static str> {
    bash_ast::analyze_bash_arguments(arguments)?.critical_reason
}

#[cfg(test)]
#[path = "bash_ast_tests.rs"]
mod bash_ast_tests;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
