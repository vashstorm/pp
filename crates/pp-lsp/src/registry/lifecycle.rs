use super::trust::{TrustScope, trust_identity_of};
use super::{LOCK_POLL, NEGATIVE_CACHE, Registry, identity_of};
use crate::{client::Client, transport};
use anyhow::{Context, Result, bail, ensure};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub(crate) enum ClientState {
    NotStarted,
    Initializing,
    Ready,
    Failed(String),
}

impl Registry {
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
    pub(super) fn remove_slot_if(
        &self,
        identity: &str,
        process: &Arc<Mutex<transport::ProcessSlot>>,
    ) {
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
    pub(super) fn evict_identity(&self, identity: &str, client: &Arc<Client>) -> Result<()> {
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

pub(super) fn cleanup_result(mut errors: Vec<anyhow::Error>) -> Result<()> {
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
