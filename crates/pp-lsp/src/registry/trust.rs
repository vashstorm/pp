use super::{Registry, identity_of};
use crate::{adapters, config};
use anyhow::{Context, Result, ensure};
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UntrustedProjectServer {
    pub name: String,
    pub executable: PathBuf,
    pub reason: &'static str,
    pub identity: String,
}

#[derive(Clone, Default)]
pub(super) enum TrustScope {
    /// Default: only session-trusted identities recorded on `Inner` are permitted.
    #[default]
    SessionOnly,
    /// Per-call one-off authorization: permits only these exact verified identities on this handle.
    OneOff(Arc<HashSet<String>>),
    /// Per-call FullAccess bypass: permits project servers on this handle without mutating shared trust state.
    FullAccess,
}

impl Registry {
    pub(super) fn is_trust_identity_trusted(&self, trust_identity: &str) -> bool {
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
}

/// Trust credential for a project-configured or workspace-local server: binds configuration identity
/// to the resolved executable file's canonical path, OS metadata, and SHA-256 content digest.
/// Kept distinct from `identity_of` (the process cache key) so modifying or replacing the executable
/// invalidates prior trust approvals before the next launch.
pub(super) fn trust_identity_of(
    definition: &config::ServerDefinition,
    cwd: &Path,
) -> Result<String> {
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
