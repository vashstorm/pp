//! LSP support: server discovery, managed stdio clients, the `lsp` tool, save linkage and diagnostic delivery.
//!
//! Upper layers stay synchronous: each language server has its own I/O thread, and the agent/TUI never pull in Tokio.
//! LSP only provides information and suggested edits; file modifications go through the regular tools; language-server processes have no filesystem sandbox of their own.

use pp_config::config::LspSettings;

use anyhow::{Context, Result, bail, ensure};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

pub(crate) mod adapters;
pub(crate) mod client;
pub(crate) mod config;
pub mod diagnostics;
pub(crate) mod edits;
pub(crate) mod format_options;
pub(crate) mod position;
pub mod tool;
pub(crate) mod transport;
pub(crate) mod types;
pub mod uri;
pub mod writethrough;

#[cfg(test)]
#[path = "tests.rs"]
mod integration;

pub(crate) use client::Client;

/// Cache lifetime for deterministic initialization failures.
const NEGATIVE_CACHE: Duration = Duration::from_secs(180);
const LOCK_POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Debug)]
pub(crate) enum ClientState {
    NotStarted,
    Initializing,
    Ready,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspServerSummary {
    pub name: String,
    pub command: String,
    pub adapter: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspDiscoverySummary {
    pub enabled: bool,
    pub lazy: bool,
    pub servers: Vec<LspServerSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UntrustedProjectServer {
    pub name: String,
    pub executable: PathBuf,
    pub reason: &'static str,
    pub identity: String,
}

#[derive(Clone, Default)]
enum TrustScope {
    /// Default: only session-trusted identities recorded on `Inner` are permitted.
    #[default]
    SessionOnly,
    /// Per-call one-off authorization: permits only these exact verified identities on this handle.
    OneOff(Arc<HashSet<String>>),
    /// Per-call FullAccess bypass: permits project servers on this handle without mutating shared trust state.
    FullAccess,
}

/// Client registry for one workspace; cloned handles share the same set of managed processes.
#[derive(Clone)]
pub struct Registry {
    inner: Arc<Inner>,
    trust_scope: TrustScope,
}

struct Inner {
    cwd: PathBuf,
    /// Actual path of the user-level `lsp.json`; injected by the agent from the config directory, so tests never read the real HOME.
    config_path: Option<PathBuf>,
    settings: LspSettings,
    /// Lazy configuration and discovery snapshot: `None` means no query has happened yet. The first query loads the
    /// user/project `lsp.json` under the lock and does local discovery, then the same snapshot is reused and only `reload`
    /// re-reads from disk.
    config: Mutex<Option<Result<Arc<config::Config>, String>>>,
    /// Managed coordinator for save linkage and late diagnostics; its lifetime follows this Registry.
    diagnostics: writethrough::Coordinator,
    /// Identity → client: clients with the same identity in one workspace share a single process (whatever name the config uses).
    clients: Mutex<HashMap<String, Arc<Client>>>,
    /// Identity → process, including ones still initializing; only removable once reaping is confirmed.
    slots: Mutex<HashMap<String, Arc<Mutex<transport::ProcessSlot>>>>,
    /// Configured server name → identity; replaced together with the configuration on reload.
    names: Mutex<HashMap<String, String>>,
    lifecycle: Mutex<()>,
    maintenance_stop: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    statuses: Mutex<HashMap<String, String>>,
    /// Identity → startup lock; concurrent requests for the same identity (including aliases) start only once.
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    negative: Mutex<HashMap<String, (String, Instant)>>,
    trusted_identities: Mutex<HashSet<String>>,
    enforce_project_trust: AtomicBool,
    closing: AtomicBool,
    generation: AtomicU64,
}

impl Inner {
    /// Read the user/project `lsp.json`, merge built-in definitions and do local discovery.
    ///
    /// Only runs on the first query or on `reload`; errors stay redacted descriptions.
    fn load_config(&self) -> Result<Arc<config::Config>, String> {
        if !self.settings.enabled {
            return Ok(Arc::new(config::Config {
                servers: Vec::new(),
                definitions: Vec::new(),
                idle_timeout_ms: None,
            }));
        }
        config::Config::load_with(&self.cwd, self.config_path.as_deref())
            .map(Arc::new)
            .map_err(|error| format!("{error:#}"))
    }
}

impl Registry {
    /// `user_config` is the full path of the user-level `lsp.json`; the agent injects it from the config directory, so
    /// the Registry must not read HOME again internally.
    ///
    /// Construction only records the discovery inputs (cwd, user config path and settings): reading and merging `lsp.json`
    /// and local discovery are deferred to the first query, and the result is cached on those three inputs until `reload`.
    pub fn new(cwd: PathBuf, user_config: Option<PathBuf>, settings: LspSettings) -> Self {
        Self::assemble(cwd, user_config, settings, None, true)
    }

    /// Test entry point: supply an already parsed configuration and read no user-level file.
    #[cfg(test)]
    fn from_config(
        cwd: PathBuf,
        settings: LspSettings,
        config: Result<Arc<config::Config>, String>,
    ) -> Self {
        Self::assemble(cwd, None, settings, Some(config), false)
    }

    #[cfg(test)]
    pub(crate) fn disable_project_trust_for_test(&self) {
        self.inner
            .enforce_project_trust
            .store(false, Ordering::SeqCst);
    }

    fn assemble(
        cwd: PathBuf,
        config_path: Option<PathBuf>,
        settings: LspSettings,
        config: Option<Result<Arc<config::Config>, String>>,
        enforce_project_trust: bool,
    ) -> Self {
        let names = match &config {
            Some(Ok(config)) => alias_index(config, &cwd),
            _ => HashMap::new(),
        };
        Self {
            inner: Arc::new(Inner {
                cwd,
                config_path,
                settings,
                config: Mutex::new(config),
                diagnostics: writethrough::Coordinator::default(),
                clients: Mutex::new(HashMap::new()),
                slots: Mutex::new(HashMap::new()),
                names: Mutex::new(names),
                lifecycle: Mutex::new(()),
                maintenance_stop: Mutex::new(None),
                statuses: Mutex::new(HashMap::new()),
                locks: Mutex::new(HashMap::new()),
                negative: Mutex::new(HashMap::new()),
                trusted_identities: Mutex::new(HashSet::new()),
                enforce_project_trust: AtomicBool::new(enforce_project_trust),
                closing: AtomicBool::new(false),
                generation: AtomicU64::new(1),
            }),
            trust_scope: TrustScope::SessionOnly,
        }
    }

    fn ensure_maintenance_started(&self) {
        if !self.inner.settings.enabled || self.inner.closing.load(Ordering::SeqCst) {
            return;
        }
        let mut guard = self
            .inner
            .maintenance_stop
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return;
        }
        let (stop, receiver) = std::sync::mpsc::channel();
        let weak = Arc::downgrade(&self.inner);
        match std::thread::Builder::new()
            .name("pp-lsp-maintenance".into())
            .spawn(move || {
                while matches!(
                    receiver.recv_timeout(Duration::from_secs(1)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    let Some(inner) = weak.upgrade() else { break };
                    let registry = Registry {
                        inner,
                        trust_scope: TrustScope::SessionOnly,
                    };
                    if registry.inner.closing.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Err(error) = registry.idle_sweep() {
                        tracing::error!(event = "lsp_idle_cleanup", error = %error);
                    }
                }
            }) {
            Ok(_) => *guard = Some(stop),
            Err(_) => tracing::error!(event = "lsp_maintenance_spawn_failed"),
        }
    }

    pub fn settings(&self) -> LspSettings {
        self.inner.settings
    }

    /// Coordinator for save linkage and late diagnostics; its lifetime matches the client processes.
    pub fn diagnostics(&self) -> &writethrough::Coordinator {
        &self.inner.diagnostics
    }

    pub fn cwd(&self) -> &Path {
        &self.inner.cwd
    }

    pub fn enabled(&self) -> bool {
        self.inner.settings.enabled
    }

    pub fn is_lazy(&self) -> bool {
        self.inner.settings.lazy
    }

    /// After a successful reload, clear the deterministic initialization failure cache for this server name's identity.
    ///
    /// Affects only the negative cache and starts or stops no process; returns whether a record was actually removed.
    pub(crate) fn clear_failure(&self, name: &str) -> bool {
        let identity = self
            .inner
            .names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned();
        let Some(identity) = identity else {
            return false;
        };
        self.inner
            .negative
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&identity)
            .is_some()
    }

    /// Current configuration; the first call loads it and does local discovery once, then the same snapshot is reused.
    /// A configuration error returns the same redacted description.
    pub(crate) fn config(&self) -> Result<Arc<config::Config>> {
        self.cached_config()
            .map_err(|message| anyhow::anyhow!("{message}"))
    }

    pub(crate) fn config_error(&self) -> Option<String> {
        self.cached_config().err()
    }

    /// Lazy configuration slot: only the first query and `reload` read from disk, and concurrent queries share one load.
    ///
    /// A successful load also rebuilds the server name → identity index, so `ensure_client` no longer depends on
    /// construction-time parsing.
    fn cached_config(&self) -> Result<Arc<config::Config>, String> {
        let mut slot = self.inner.config.lock().unwrap_or_else(|e| e.into_inner());
        let state = slot.get_or_insert_with(|| {
            let loaded = self.inner.load_config();
            if let Ok(config) = &loaded {
                *self.inner.names.lock().unwrap_or_else(|e| e.into_inner()) =
                    alias_index(config, &self.inner.cwd);
            }
            loaded
        });
        match state {
            Ok(config) => Ok(config.clone()),
            Err(message) => Err(message.clone()),
        }
    }

    pub(crate) fn definitions(&self) -> Vec<config::ServerDefinition> {
        self.config()
            .map(|config| config.definitions.clone())
            .unwrap_or_default()
    }

    pub(crate) fn discovered(&self) -> Vec<config::ServerDefinition> {
        self.config()
            .map(|config| config.servers.clone())
            .unwrap_or_default()
    }

    /// Returns a read-only summary of discovered LSP servers without starting any server process.
    pub fn discovery_summary(&self) -> std::result::Result<LspDiscoverySummary, String> {
        let config = self.cached_config()?;
        let servers = config
            .servers
            .iter()
            .map(|def| LspServerSummary {
                name: def.name.clone(),
                command: def
                    .resolved_command
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| def.command.clone()),
                adapter: crate::adapters::is_adapter(&def.name),
            })
            .collect();
        Ok(LspDiscoverySummary {
            enabled: self.inner.settings.enabled,
            lazy: self.inner.settings.lazy,
            servers,
        })
    }

    /// Prewarm all discovered real language servers in the background.
    ///
    /// Only handles enabled registries with `lazy=false`; CLI adapters (Biome/SwiftLint)
    /// and workspace checkers are not in `servers` and are not started. Each server uses its own
    /// `warmupTimeoutMs` (falling back to `requestTimeout`) and shares the single-flight initialization with a normal
    /// `ensure_client`; an individual failure is only recorded in the return value and does not affect other servers or ordinary read/write.
    /// Returns the `(server, error)` failure list; empty means everything succeeded or nothing needed starting.
    pub fn warmup(
        &self,
        cancellation: &pp_core::cancellation::CancellationToken,
    ) -> Vec<(String, String)> {
        if !self.inner.settings.enabled || self.inner.settings.lazy {
            return Vec::new();
        }
        let mut failures = Vec::new();
        for definition in self.discovered() {
            if crate::adapters::is_adapter(&definition.name) {
                continue;
            }
            if cancellation.is_cancelled() || self.inner.closing.load(Ordering::SeqCst) {
                break;
            }
            let budget = definition
                .warmup_timeout_ms
                .filter(|value| *value > 0)
                .map(Duration::from_millis)
                .unwrap_or_else(|| self.inner.settings.request_budget());
            // An oversized millisecond value in the config would overflow Instant; degrade to immediate failure instead of panicking.
            let deadline = Instant::now()
                .checked_add(budget)
                .unwrap_or_else(Instant::now);
            if let Err(error) = self.ensure_client(&definition.name, deadline, cancellation) {
                failures.push((definition.name, format!("{error:#}")));
            }
        }
        failures
    }

    fn is_trust_identity_trusted(&self, trust_identity: &str) -> bool {
        match &self.trust_scope {
            TrustScope::FullAccess => return true,
            TrustScope::OneOff(allowed) if allowed.contains(trust_identity) => return true,
            _ => {}
        }
        self.inner
            .trusted_identities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(trust_identity)
    }

    fn project_trust_entry(
        &self,
        definition: &config::ServerDefinition,
    ) -> Result<Option<UntrustedProjectServer>> {
        if !self.inner.enforce_project_trust.load(Ordering::SeqCst)
            || !definition.requires_project_trust
            || adapters::is_adapter(&definition.name)
            || matches!(self.trust_scope, TrustScope::FullAccess)
        {
            return Ok(None);
        }
        let identity = trust_identity_of(definition, &self.inner.cwd)?;
        if self.is_trust_identity_trusted(&identity) {
            return Ok(None);
        }
        let reason = if definition.project_config_override {
            "defined in project .pp/lsp.json"
        } else {
            "resolved to a workspace-local executable"
        };
        Ok(Some(UntrustedProjectServer {
            name: definition.name.clone(),
            executable: definition
                .resolved_command
                .clone()
                .unwrap_or_else(|| PathBuf::from(&definition.command)),
            reason,
            identity,
        }))
    }

    fn verify_approved_identities(
        &self,
        servers: &[UntrustedProjectServer],
    ) -> Result<HashSet<String>> {
        let config = self.config()?;
        let mut verified = HashSet::with_capacity(servers.len());
        for server in servers {
            let definition = config.server(&server.name).with_context(|| {
                format!(
                    "approved LSP server `{}` is no longer present in configuration; retry approval",
                    server.name
                )
            })?;
            let current_identity = trust_identity_of(definition, &self.inner.cwd)?;
            ensure!(
                current_identity == server.identity,
                "approved LSP server `{}` configuration or executable changed during permission check; retry approval",
                server.name
            );
            verified.insert(server.identity.clone());
        }
        Ok(verified)
    }

    /// Returns project-configured or workspace-local LSP servers matching `path` that have not been approved yet.
    pub fn untrusted_project_servers_for_file(
        &self,
        path: &Path,
    ) -> Result<Vec<UntrustedProjectServer>> {
        if !self.inner.settings.enabled {
            return Ok(Vec::new());
        }
        let config = self.config()?;
        let mut entries = Vec::new();
        for def in config.real_servers_for_file(path) {
            if let Some(entry) = self.project_trust_entry(def)? {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Returns all discovered project-configured or workspace-local LSP servers that have not been approved yet.
    pub fn untrusted_project_servers(&self) -> Result<Vec<UntrustedProjectServer>> {
        if !self.inner.settings.enabled {
            return Ok(Vec::new());
        }
        let config = self.config()?;
        let mut entries = Vec::new();
        for def in &config.servers {
            if let Some(entry) = self.project_trust_entry(def)? {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Marks the approved server's exact identity as trusted for this Registry after verifying the
    /// current configuration still resolves `server.name` to the same identity.
    pub fn trust_project_server(&self, server: &UntrustedProjectServer) -> Result<()> {
        let verified = self.verify_approved_identities(std::slice::from_ref(server))?;
        self.inner
            .trusted_identities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(verified);
        Ok(())
    }

    /// Returns a call-scoped handle permitting only these exact approved server identities after
    /// verifying none changed in the current configuration. Does not mutate shared trust state.
    pub fn with_approved_project_servers(
        &self,
        servers: &[UntrustedProjectServer],
    ) -> Result<Self> {
        let mut verified = self.verify_approved_identities(servers)?;
        if let TrustScope::OneOff(existing) = &self.trust_scope {
            verified.extend(existing.iter().cloned());
        }
        let trust_scope = match &self.trust_scope {
            TrustScope::FullAccess => TrustScope::FullAccess,
            _ => TrustScope::OneOff(Arc::new(verified)),
        };
        Ok(Self {
            inner: Arc::clone(&self.inner),
            trust_scope,
        })
    }

    /// Returns a call-scoped handle that bypasses project-server trust checks (for a single frozen
    /// `FullAccess` call) without mutating shared trust state.
    pub fn with_full_access_bypass(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            trust_scope: TrustScope::FullAccess,
        }
    }

    pub(crate) fn servers_for_file(&self, path: &Path) -> Vec<config::ServerDefinition> {
        self.config()
            .map(|config| config.servers_for_file(path).into_iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn has_servers_for_file(&self, path: &Path) -> bool {
        !self.servers_for_file(path).is_empty()
    }

    pub fn has_started(&self) -> bool {
        !self.started().is_empty()
    }

    pub fn start_client(
        &self,
        name: &str,
        deadline: Instant,
        cancellation: &pp_core::cancellation::CancellationToken,
    ) -> Result<()> {
        self.ensure_client(name, deadline, cancellation).map(|_| ())
    }

    pub fn document_snapshot(&self, name: &str, path: &Path) -> Option<(i64, String)> {
        let doc = self.client(name)?.document(path)?;
        Some((doc.version, doc.text))
    }

    pub(crate) fn real_servers_for_file(&self, path: &Path) -> Vec<config::ServerDefinition> {
        self.config()
            .map(|config| {
                config
                    .real_servers_for_file(path)
                    .into_iter()
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn started(&self) -> Vec<Arc<Client>> {
        self.inner
            .clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    pub(crate) fn client(&self, name: &str) -> Option<Arc<Client>> {
        let identity = self
            .inner
            .names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()?;
        self.client_by_identity(&identity)
    }

    fn client_by_identity(&self, identity: &str) -> Option<Arc<Client>> {
        self.inner
            .clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(identity)
            .cloned()
    }

    /// Full identity for the server name in the current configuration; a server that was not discovered is still an error.
    fn identity_for(&self, name: &str) -> Result<String> {
        self.config()?;
        self.inner
            .names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
            .with_context(|| format!("LSP server `{name}` is not discovered for this workspace"))
    }

    fn lock_for(&self, identity: &str) -> Arc<Mutex<()>> {
        self.inner
            .locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(identity.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn register_name(&self, name: &str, identity: &str) {
        self.inner
            .names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_owned(), identity.to_owned());
    }

    /// Remove only when the slot is still the one registered here, avoiding overwriting or wrongly deleting a concurrent registration.
    fn remove_slot_if(&self, identity: &str, process: &Arc<Mutex<transport::ProcessSlot>>) {
        let mut slots = self.inner.slots.lock().unwrap_or_else(|e| e.into_inner());
        if slots
            .get(identity)
            .is_some_and(|existing| Arc::ptr_eq(existing, process))
        {
            slots.remove(identity);
        }
    }

    /// Clear the status of every configured name mapped to this identity, so aliases sharing a client leave no
    /// permanent `initializing` or stale failure text behind.
    fn clear_statuses_for_identity(&self, identity: &str) {
        let names: Vec<String> = {
            let names = self.inner.names.lock().unwrap_or_else(|e| e.into_inner());
            names
                .iter()
                .filter(|(_, mapped)| mapped.as_str() == identity)
                .map(|(name, _)| name.clone())
                .collect()
        };
        if names.is_empty() {
            return;
        }
        let mut statuses = self
            .inner
            .statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for name in names {
            statuses.remove(&name);
        }
    }

    /// Whether any server sharing this client's identity in the current configuration covers `path`.
    ///
    /// A shared client only keeps the definition that started it; other aliases may declare extra
    /// fileTypes, and a reload can change fileTypes while the identity stays the same. So the coverage
    /// must look only at the current configuration and not at the stale definition stored on the client.
    pub(crate) fn covers(&self, client: &Client, path: &Path) -> bool {
        let aliases: Vec<String> = {
            let names = self.inner.names.lock().unwrap_or_else(|e| e.into_inner());
            names
                .iter()
                .filter(|(_, identity)| identity.as_str() == client.identity)
                .map(|(name, _)| name.clone())
                .collect()
        };
        if aliases.is_empty() {
            return false;
        }
        let Ok(config) = self.config() else {
            return false;
        };
        aliases.iter().any(|name| {
            config
                .server(name)
                .is_some_and(|definition| definition.supports_file(path))
        })
    }

    pub(crate) fn state(&self, name: &str) -> ClientState {
        if let Some(client) = self.client(name) {
            return if client.is_closed() {
                ClientState::Failed(format!("{}: {}", client.name, client.close_reason()))
            } else {
                ClientState::Ready
            };
        }
        match self
            .inner
            .statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
        {
            Some(status) if status == "initializing" => ClientState::Initializing,
            Some(status) => ClientState::Failed(status.clone()),
            None => ClientState::NotStarted,
        }
    }

    fn set_status(&self, name: &str, status: Option<String>) {
        let mut statuses = self
            .inner
            .statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match status {
            Some(status) => {
                statuses.insert(name.to_owned(), status);
            }
            None => {
                statuses.remove(name);
            }
        }
    }

    /// Get (starting if needed) a server client; initialization is single-flight per identity.
    ///
    /// The name is used only for status display and configuration routing: the client, startup lock and process slot are all keyed by the full
    /// identity, so several aliases with the same initialization in one workspace share a single process.
    pub(crate) fn ensure_client(
        &self,
        name: &str,
        deadline: Instant,
        cancellation: &pp_core::cancellation::CancellationToken,
    ) -> Result<Arc<Client>> {
        pp_core::cancellation::check(cancellation)?;
        ensure!(self.inner.settings.enabled, "LSP support is disabled.");
        loop {
            // A reload may replace the configuration before the lifecycle lock is acquired; retry when the identity differs,
            // and never start a process or write a new slot with a stale identity.
            let identity = self.identity_for(name)?;
            let lock = self.lock_for(&identity);
            let _guard = acquire(&lock, deadline, cancellation)?;
            pp_core::cancellation::check(cancellation)?;
            let prepared = {
                let _lifecycle = acquire(&self.inner.lifecycle, deadline, cancellation)?;
                ensure!(
                    !self.inner.closing.load(Ordering::SeqCst),
                    "LSP support is shutting down"
                );
                let definition = self.config()?.server(name).cloned().with_context(|| {
                    format!("LSP server `{name}` is not discovered for this workspace")
                })?;
                if identity_of(&definition, &self.inner.cwd) != identity {
                    None
                } else {
                    if self.inner.enforce_project_trust.load(Ordering::SeqCst)
                        && definition.requires_project_trust
                        && !matches!(self.trust_scope, TrustScope::FullAccess)
                    {
                        let trust_identity = trust_identity_of(&definition, &self.inner.cwd)?;
                        if !self.is_trust_identity_trusted(&trust_identity) {
                            bail!(
                                "Project-configured or workspace-local LSP server `{name}` requires user trust approval before execution."
                            );
                        }
                    }
                    if let Some(client) = self.client_by_identity(&identity) {
                        if !client.is_closed() {
                            self.set_status(name, None);
                            return Ok(client);
                        }
                        self.evict_identity(&identity, &client)?;
                    }
                    if let Some((message, at)) = self
                        .inner
                        .negative
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&identity)
                        && at.elapsed() < NEGATIVE_CACHE
                    {
                        bail!("{message}");
                    }
                    // A slot retained from a failed reap must be retried first; a new slot must not be inserted over it.
                    let retained = self
                        .inner
                        .slots
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&identity)
                        .cloned();
                    if let Some(retained) = retained {
                        match transport::terminate_slot(&retained, Duration::from_millis(500)) {
                            Ok(()) => self.remove_slot_if(&identity, &retained),
                            Err(error) => {
                                return Err(pp_core::cancellation::CleanupError(error).into());
                            }
                        }
                    }
                    let process = Arc::new(Mutex::new(transport::ProcessSlot {
                        child: None,
                        closing: false,
                    }));
                    self.inner
                        .slots
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(identity.clone(), process.clone());
                    Some((
                        definition,
                        self.inner.generation.load(Ordering::SeqCst),
                        process,
                    ))
                }
            };
            let Some((definition, generation, process)) = prepared else {
                continue;
            };
            self.set_status(name, Some("initializing".to_owned()));
            let started = Client::start(
                &definition,
                definition.workspace_root(&self.inner.cwd),
                identity.clone(),
                generation,
                deadline,
                cancellation,
                process.clone(),
            );
            return match started {
                Ok(client) => {
                    let _lifecycle = match acquire(&self.inner.lifecycle, deadline, cancellation) {
                        Ok(guard) => guard,
                        Err(error) => {
                            let message = format!("{error:#}");
                            return match client.shutdown() {
                                Ok(()) => {
                                    self.remove_slot_if(&identity, &process);
                                    self.set_status(name, Some(message));
                                    Err(error)
                                }
                                Err(cleanup) => {
                                    self.set_status(name, Some(format!("{cleanup:#}")));
                                    Err(cleanup.context(message))
                                }
                            };
                        }
                    };
                    if self.inner.closing.load(Ordering::SeqCst)
                        || generation != self.inner.generation.load(Ordering::SeqCst)
                    {
                        return match client.shutdown() {
                            Ok(()) => {
                                self.remove_slot_if(&identity, &process);
                                self.set_status(
                                    name,
                                    Some("LSP initialization was superseded".to_owned()),
                                );
                                bail!("LSP initialization was superseded");
                            }
                            Err(cleanup) => {
                                let message = format!("{cleanup:#}");
                                self.set_status(name, Some(message));
                                Err(cleanup.context("LSP initialization was superseded"))
                            }
                        };
                    }
                    self.set_status(name, None);
                    self.register_name(name, &identity);
                    self.inner
                        .negative
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&identity);
                    self.inner
                        .clients
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(identity.clone(), client.clone());
                    self.ensure_maintenance_started();
                    Ok(client)
                }
                Err(error) => {
                    if let Err(cleanup) =
                        transport::terminate_slot(&process, Duration::from_millis(500))
                    {
                        self.set_status(name, Some(format!("{cleanup:#}")));
                        return Err(pp_core::cancellation::CleanupError(error.context(format!(
                            "stopping language server after startup failure: {cleanup:#}"
                        )))
                        .into());
                    }
                    self.remove_slot_if(&identity, &process);
                    let message = format!("{error:#}");
                    let deterministic = !cancellation.is_cancelled()
                        && Instant::now() < deadline
                        && !error.chain().any(|cause| {
                            cause.is::<pp_core::cancellation::Cancelled>()
                                || cause.is::<pp_core::cancellation::CleanupError>()
                        });
                    self.set_status(name, Some(message.clone()));
                    if deterministic {
                        self.inner
                            .negative
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(identity, (message.clone(), Instant::now()));
                    }
                    Err(error)
                }
            };
        }
    }

    /// Remove and reap a client (stale identity, reload or configuration switch).
    pub(crate) fn evict(&self, name: &str, client: &Arc<Client>) -> Result<()> {
        self.evict_identity(&client.identity, client)?;
        self.set_status(name, None);
        Ok(())
    }

    /// Reap a client by identity; the map entry and slot are removed only once reaping is confirmed.
    fn evict_identity(&self, identity: &str, client: &Arc<Client>) -> Result<()> {
        client.shutdown()?;
        {
            let mut clients = self.inner.clients.lock().unwrap_or_else(|e| e.into_inner());
            if clients
                .get(identity)
                .is_some_and(|existing| Arc::ptr_eq(existing, client))
            {
                clients.remove(identity);
            }
        }
        self.clear_statuses_for_identity(identity);
        self.remove_slot_if(identity, &client.transport.process);
        Ok(())
    }

    /// reload: read and validate the complete candidate configuration first, keeping the current configuration and clients unchanged on failure.
    pub(crate) fn reload_config(&self) -> Result<Vec<String>> {
        ensure!(self.inner.settings.enabled, "LSP support is disabled.");
        let candidate = Arc::new(
            config::Config::load_with(&self.inner.cwd, self.inner.config_path.as_deref())
                .context("validating the LSP configuration candidate")?,
        );
        self.reload_candidate(candidate)
    }

    fn reload_candidate(&self, candidate: Arc<config::Config>) -> Result<Vec<String>> {
        let _lifecycle = self
            .inner
            .lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        ensure!(
            !self.inner.closing.load(Ordering::SeqCst),
            "LSP support is shutting down"
        );
        // The freshness key is the set of identities, not names: an alias rename reuses the process as long as the identity is unchanged.
        let fresh = alias_index(&candidate, &self.inner.cwd);
        let fresh_identities: HashSet<&str> = fresh.values().map(String::as_str).collect();
        let mut stale = Vec::new();
        let mut stale_clients = Vec::new();
        for client in self.started() {
            if fresh_identities.contains(client.identity.as_str()) {
                continue;
            }
            stale.push(client.name.clone());
            stale_clients.push(client);
        }
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        let mut errors = Vec::new();
        for client in stale_clients {
            if let Err(error) = self.evict_identity(&client.identity, &client) {
                errors.push(error);
            }
        }
        let slots: Vec<_> = self
            .inner
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(identity, slot)| (identity.clone(), slot.clone()))
            .collect();
        for (identity, slot) in slots {
            if fresh_identities.contains(identity.as_str()) {
                continue;
            }
            match transport::terminate_slot(&slot, Duration::from_millis(500)) {
                Ok(()) => self.remove_slot_if(&identity, &slot),
                Err(error) => errors.push(error),
            }
        }
        cleanup_result(errors)?;
        *self.inner.config.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ok(candidate));
        *self.inner.names.lock().unwrap_or_else(|e| e.into_inner()) = fresh;
        self.inner
            .negative
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        Ok(stale)
    }

    /// Only takes the handle; stopping starts from an explicit stop or the fallback Drop.
    pub fn cleanup(&self) -> Cleanup {
        Cleanup {
            registry: Self {
                inner: Arc::clone(&self.inner),
                trust_scope: TrustScope::SessionOnly,
            },
            armed: true,
        }
    }

    pub fn stop_all(&self) -> Result<()> {
        self.inner.closing.store(true, Ordering::SeqCst);
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        // Tearing down worker initialization also needs the lifecycle lock; it cannot be held while joining.
        let mut errors = Vec::new();
        if let Err(error) = self.inner.diagnostics.stop() {
            errors.push(error);
        }
        let _lifecycle = self
            .inner
            .lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.inner
            .maintenance_stop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        for client in self.started() {
            if let Err(error) = self.evict_identity(&client.identity, &client) {
                errors.push(error);
            }
        }
        let slots: Vec<_> = self
            .inner
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(identity, slot)| (identity.clone(), slot.clone()))
            .collect();
        for (identity, slot) in slots {
            match transport::terminate_slot(&slot, Duration::from_millis(500)) {
                Ok(()) => self.remove_slot_if(&identity, &slot),
                Err(error) => errors.push(error),
            }
        }
        self.inner
            .statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        cleanup_result(errors)
    }

    /// Idle reaping: clients exceeding the configured `idleTimeoutMs` with no active operation are closed.
    pub(crate) fn idle_sweep(&self) -> Result<Vec<String>> {
        let _lifecycle = self
            .inner
            .lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // No timeout configuration is needed when no client has started: this also keeps lazy discovery from being triggered early by the background scan.
        let clients = self.started();
        if clients.is_empty() {
            return Ok(Vec::new());
        }
        let Some(timeout) = self
            .config()
            .ok()
            .and_then(|config| config.idle_timeout_ms)
            .filter(|value| *value > 0)
        else {
            return Ok(Vec::new());
        };
        let timeout = Duration::from_millis(timeout);
        let mut stopped = Vec::new();
        for client in clients {
            if client.shutdown_if_idle(timeout)? {
                self.evict_identity(&client.identity, &client)?;
                stopped.push(client.name.clone());
            }
        }
        Ok(stopped)
    }
}

fn cleanup_result(mut errors: Vec<anyhow::Error>) -> Result<()> {
    if errors.is_empty() {
        return Ok(());
    }
    let first = errors.remove(0);
    let note = errors
        .iter()
        .map(|error| format!("{error:#}"))
        .collect::<Vec<_>>()
        .join("; ");
    Err(
        pp_core::cancellation::CleanupError(first.context(format!("LSP cleanup failures: {note}")))
            .into(),
    )
}

fn identity_of(definition: &config::ServerDefinition, cwd: &Path) -> String {
    let spawn = definition
        .resolved_command
        .as_deref()
        .unwrap_or_else(|| Path::new(&definition.command));
    let payload = serde_json::json!([
        definition.args,
        definition.init_options,
        definition.settings,
        definition.language_id,
        definition.is_rust_analyzer(),
    ])
    .to_string();
    format!(
        "{}\u{1f}{}\u{1f}{}",
        definition.workspace_root(cwd).display(),
        spawn.display(),
        payload
    )
}

/// Trust credential for a project-configured or workspace-local server: binds configuration identity
/// to the resolved executable file's canonical path, OS metadata, and SHA-256 content digest.
/// Kept distinct from `identity_of` (the process cache key) so modifying or replacing the executable
/// invalidates prior trust approvals before the next launch.
fn trust_identity_of(definition: &config::ServerDefinition, cwd: &Path) -> Result<String> {
    let spawn = definition
        .resolved_command
        .as_deref()
        .unwrap_or_else(|| Path::new(&definition.command));
    let exec_identity = executable_identity(spawn)?;
    Ok(format!(
        "{}\u{1f}{exec_identity}",
        identity_of(definition, cwd)
    ))
}

fn executable_identity(spawn: &Path) -> Result<String> {
    let canonical = fs::canonicalize(spawn)
        .with_context(|| format!("resolving LSP server executable {}", spawn.display()))?;
    let mut file = fs::File::open(&canonical)
        .with_context(|| format!("opening LSP server executable {}", spawn.display()))?;
    let meta = file
        .metadata()
        .with_context(|| format!("inspecting LSP server executable {}", spawn.display()))?;
    ensure!(
        meta.is_file() && meta.permissions().mode() & 0o111 != 0,
        "LSP server executable {} is not an executable regular file",
        spawn.display()
    );
    let digest = pp_core::sha256_reader(&mut file)
        .with_context(|| format!("hashing LSP server executable {}", spawn.display()))?;
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        write!(hex, "{byte:02x}").expect("writing to String");
    }
    Ok(format!(
        "{}\u{1f}{}:{}:{}:{}.{}:{}.{}:{:o}\u{1f}{hex}",
        canonical.display(),
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
        meta.mode(),
    ))
}

/// Discovered server name → full identity. The name does not participate in the identity, and one identity may have several aliases.
fn alias_index(config: &config::Config, cwd: &Path) -> HashMap<String, String> {
    config
        .servers
        .iter()
        .map(|definition| (definition.name.clone(), identity_of(definition, cwd)))
        .collect()
}

pub(crate) fn acquire_mutex<'a, T>(
    lock: &'a Mutex<T>,
    deadline: Instant,
    poll: Duration,
    check_before_try: bool,
    cancellation: &pp_core::cancellation::CancellationToken,
    timeout_message: impl FnOnce() -> String,
) -> Result<MutexGuard<'a, T>> {
    loop {
        if check_before_try {
            pp_core::cancellation::check(cancellation)?;
            ensure!(Instant::now() < deadline, "{}", timeout_message());
        }
        match lock.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(poisoned)) => return Ok(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => {
                if !check_before_try {
                    pp_core::cancellation::check(cancellation)?;
                    ensure!(Instant::now() < deadline, "{}", timeout_message());
                }
                std::thread::sleep(poll);
            }
        }
    }
}

fn acquire<'a>(
    lock: &'a Mutex<()>,
    deadline: Instant,
    cancellation: &pp_core::cancellation::CancellationToken,
) -> Result<MutexGuard<'a, ()>> {
    acquire_mutex(lock, deadline, LOCK_POLL, true, cancellation, || {
        "LSP client initialization timed out".to_owned()
    })
}

/// Exit cleanup handle; explicit `stop` returns errors, `Drop` does a best effort.
pub struct Cleanup {
    registry: Registry,
    armed: bool,
}

impl Cleanup {
    /// When resources are explicitly handed to a new owner, the old handle no longer reaps the same clients.
    pub fn supersede(&mut self, replacement: &Self) {
        if Arc::ptr_eq(&self.registry.inner, &replacement.registry.inner) {
            self.armed = false;
        }
    }

    pub fn stop(&mut self) -> Result<()> {
        self.registry.stop_all()?;
        self.armed = false;
        Ok(())
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let _ = self.registry.stop_all();
    }
}

// Built-in server definitions come from oh-my-pi's packages/coding-agent/src/lsp/defaults.json, under the MIT License.
