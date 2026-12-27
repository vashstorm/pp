mod lifecycle;
mod trust;

pub use lifecycle::Cleanup;
pub(crate) use lifecycle::{ClientState, acquire_mutex};
pub use trust::UntrustedProjectServer;

use crate::{adapters, client::Client, config, transport, writethrough};
use anyhow::{Context, Result, ensure};
use lifecycle::cleanup_result;
use pp_config::config::LspSettings;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use trust::TrustScope;

/// Cache lifetime for deterministic initialization failures.
const NEGATIVE_CACHE: Duration = Duration::from_secs(180);
const LOCK_POLL: Duration = Duration::from_millis(20);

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
    pub(crate) fn from_config(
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
                adapter: adapters::is_adapter(&def.name),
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
            if adapters::is_adapter(&definition.name) {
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

    pub(crate) fn servers_for_file(&self, path: &Path) -> Vec<config::ServerDefinition> {
        self.config()
            .map(|config| config.servers_for_file(path).into_iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn has_servers_for_file(&self, path: &Path) -> bool {
        !self.servers_for_file(path).is_empty()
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

    /// reload: read and validate the complete candidate configuration first, keeping the current configuration and clients unchanged on failure.
    pub(crate) fn reload_config(&self) -> Result<Vec<String>> {
        ensure!(self.inner.settings.enabled, "LSP support is disabled.");
        let candidate = Arc::new(
            config::Config::load_with(&self.inner.cwd, self.inner.config_path.as_deref())
                .context("validating the LSP configuration candidate")?,
        );
        self.reload_candidate(candidate)
    }

    pub(crate) fn reload_candidate(&self, candidate: Arc<config::Config>) -> Result<Vec<String>> {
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

/// Discovered server name → full identity. The name does not participate in the identity, and one identity may have several aliases.
fn alias_index(config: &config::Config, cwd: &Path) -> HashMap<String, String> {
    config
        .servers
        .iter()
        .map(|definition| (definition.name.clone(), identity_of(definition, cwd)))
        .collect()
}
