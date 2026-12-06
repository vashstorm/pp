//! Workspace root discovery and appending, plus rust-analyzer's readiness signals.

use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::transport::{Failure, ServerRequest};
use crate::uri::path_to_uri;
use pp_core::cancellation::CancellationToken;

use super::handshake::unauthorized_edit;
use super::{Client, DEFAULT_READY_POLL, DEFAULT_READY_SETTLE, DEFAULT_STATUS_TIMEOUT, Op, POLL};

pub(super) const WORKSPACE_NOT_READY: &str =
    "rust-analyzer did not finish loading and indexing the workspace before the deadline.";

#[derive(Clone)]
pub(crate) enum WorkspaceStatus {
    Loading,
    Ready,
    Failed(String),
}

impl WorkspaceStatus {
    pub(super) fn from_rust_analyzer(params: &Value) -> Option<Self> {
        match (
            params.get("quiescent")?.as_bool()?,
            params.get("health")?.as_str()?,
        ) {
            (false, _) => Some(Self::Loading),
            (true, "ok" | "warning") => Some(Self::Ready),
            (true, "error") => {
                let message = params
                    .get("message")
                    .and_then(Value::as_str)
                    .filter(|message| !message.trim().is_empty())
                    .unwrap_or("No additional details were provided.");
                Some(Self::Failed(
                    pp_core::logging::diagnostic_text(message)
                        .chars()
                        .take(1000)
                        .collect(),
                ))
            }
            _ => None,
        }
    }
}

/// `WorkspaceFolder` shape for a single workspace root; initialize and later appends share the same shape.
pub(super) fn folder_json(path: &Path) -> Value {
    json!({
        "uri": path_to_uri(path),
        "name": path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string()),
    })
}

/// Workspace root that should be appended before opening `file`: the checkout containing the file after resolving symlinks,
/// provided it is neither the checkout of the client root nor a root containing HOME (a dotfiles repository would hand
/// the entire home directory to the server for indexing). Only servers declaring `changeNotifications` append.
pub(super) fn checkout_to_add(
    root: &Path,
    change_notifications: bool,
    path: &Path,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if !change_notifications {
        return None;
    }
    let file = real_path(path);
    let checkout = find_repo_root(file.parent()?)?;
    if find_repo_root(&real_path(root)).as_deref() == Some(checkout.as_path()) {
        return None;
    }
    if let Some(home) = home
        && path_inside(&checkout, &real_path(home))
    {
        return None;
    }
    Some(checkout)
}

/// Absolute path with symlinks resolved; a missing tail is kept, resolving existing parent directories step by step.
/// Falls back to the lexical absolute path on failure, never giving up the decision because of permissions or a race.
pub(super) fn real_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    match std::fs::canonicalize(&absolute) {
        Ok(canonical) => canonical,
        Err(_) => match absolute.parent() {
            Some(parent) if parent != absolute.as_path() => match absolute.file_name() {
                Some(name) => real_path(parent).join(name),
                None => absolute,
            },
            _ => absolute,
        },
    }
}

/// Walk up from `start` to the nearest directory containing `.git` (file or directory).
fn find_repo_root(start: &Path) -> Option<PathBuf> {
    let mut current = real_path(start);
    loop {
        if std::fs::symlink_metadata(current.join(".git")).is_ok() {
            return Some(current);
        }
        current = current.parent()?.to_path_buf();
    }
}

/// Whether `path` equals or lies inside `workspace` (compared by path component).
fn path_inside(workspace: &Path, path: &Path) -> bool {
    path.strip_prefix(workspace).is_ok()
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

impl Client {
    pub(super) fn folders_json(&self) -> Vec<Value> {
        self.folders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|path| folder_json(path))
            .collect()
    }

    pub(crate) fn workspace_status(&self) -> Option<WorkspaceStatus> {
        self.workspace_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn require_workspace_ready(
        &self,
        deadline: Instant,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        ensure!(
            self.wait_workspace_ready(deadline, cancellation)?,
            "{WORKSPACE_NOT_READY}"
        );
        Ok(())
    }

    /// Wait without holding the document operation lock. A connected server can return empty
    /// results while its project is loading, even after the analyzerStatus text lists a workspace.
    pub(crate) fn wait_workspace_ready(
        &self,
        deadline: Instant,
        cancellation: &CancellationToken,
    ) -> Result<bool> {
        if !self.definition.is_rust_analyzer() {
            return Ok(true);
        }
        let ready = self.definition.ready;
        let limit = ready
            .timeout_ms
            .map(Duration::from_millis)
            .and_then(|total| Instant::now().checked_add(total))
            .map_or(deadline, |at| deadline.min(at));
        let poll = ready
            .poll_ms
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_READY_POLL)
            .max(POLL);
        let settle = ready
            .settle_ms
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_READY_SETTLE);
        let status_timeout = ready
            .status_request_timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_STATUS_TIMEOUT);
        // Give notification-capable servers a chance to send their initial loading status before
        // using the legacy RPC. Once a notification arrives, it takes precedence over that RPC.
        let mut next_probe = Instant::now().checked_add(poll).unwrap_or(limit);
        let mut service = |request: ServerRequest| request.respond(unauthorized_edit());
        loop {
            pp_core::cancellation::check(cancellation)?;
            if self.is_closed() {
                bail!(
                    "rust-analyzer disconnected while loading the workspace: {}",
                    self.close_reason()
                );
            }
            let status = self.workspace_status();
            match status {
                Some(WorkspaceStatus::Ready) => return Ok(true),
                Some(WorkspaceStatus::Failed(reason)) => {
                    bail!("rust-analyzer could not load the workspace: {reason}");
                }
                _ => {}
            }
            let now = Instant::now();
            if now >= limit {
                return Ok(false);
            }
            if status.is_none() && now >= next_probe {
                let poll_deadline = now
                    .checked_add(status_timeout)
                    .map_or(limit, |at| at.min(limit));
                let probe = self.transport.request(
                    "rust-analyzer/analyzerStatus",
                    json!({}),
                    poll_deadline,
                    cancellation,
                    &mut service,
                );
                match probe {
                    Ok(Value::String(status))
                        if status.starts_with("Workspaces:")
                            && self.started.elapsed() >= settle
                            && self.workspace_status().is_none() =>
                    {
                        return Ok(true);
                    }
                    Err(Failure::Cancelled) => {
                        return Err(pp_core::cancellation::Cancelled.into());
                    }
                    _ => {}
                }
                next_probe = Instant::now().checked_add(poll).unwrap_or(limit);
            }
            std::thread::sleep(POLL.min(limit.saturating_duration_since(Instant::now())));
        }
    }

    /// Add the file's checkout to the workspace before opening `path`.
    ///
    /// It is appended only when the server declares `workspaceFolders.changeNotifications`, the file lives in another
    /// checkout, and that checkout does not contain HOME. The caller already holds the operation lock, so
    /// this uses the same `Op` directly and does not enter another operation; the append must happen before the first
    /// didOpen.
    pub(crate) fn ensure_workspace_folder(&self, op: &mut Op<'_>, path: &Path) -> Result<()> {
        let Some(checkout) = self.workspace_folder_to_add(path) else {
            return Ok(());
        };
        if self.folder_listed(&checkout) {
            return Ok(());
        }
        self.deliver_workspace_folder(op, &checkout)
    }

    fn folder_listed(&self, root: &Path) -> bool {
        self.folders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|existing| existing == root)
    }

    fn workspace_folder_to_add(&self, path: &Path) -> Option<PathBuf> {
        checkout_to_add(
            &self.root,
            self.capabilities.workspace_folders_change_notifications,
            path,
            home_dir().as_deref(),
        )
    }

    /// Send one folder append inside the operation already held; on failure undo this addition and its load registration.
    fn deliver_workspace_folder(&self, op: &mut Op<'_>, root: &Path) -> Result<()> {
        // Register the pending load first: a progress end from the old project cannot complete the wait for this new root.
        self.signals.begin_pending_load();
        {
            let mut folders = self.folders.lock().unwrap_or_else(|e| e.into_inner());
            folders.push(root.to_path_buf());
        }
        let notified = op.notify(
            "workspace/didChangeWorkspaceFolders",
            json!({"event": {"added": [folder_json(root)], "removed": []}}),
        );
        if let Err(error) = notified {
            let mut folders = self.folders.lock().unwrap_or_else(|e| e.into_inner());
            folders.retain(|existing| existing != root);
            self.signals.cancel_pending_load();
            return Err(error);
        }
        self.transport.set_folders(self.folders_json());
        self.roots_added.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lsp_client_checkout_rules_follow_upstream() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        let other = dir.path().join("other");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(other.join(".git")).unwrap();
        std::fs::write(root.join("src/a.rs"), "").unwrap();
        std::fs::write(other.join("b.rs"), "").unwrap();

        // The server does not support changeNotifications: never append.
        assert_eq!(
            checkout_to_add(&root, false, &root.join("src/a.rs"), None),
            None
        );
        // The file and the client root are in the same checkout: the server already knows it.
        assert_eq!(
            checkout_to_add(&root, true, &root.join("src/a.rs"), None),
            None
        );
        // Another checkout: append the symlink-resolved root.
        assert_eq!(
            checkout_to_add(&root, true, &other.join("b.rs"), None),
            Some(real_path(&other))
        );
        // A checkout containing HOME is not appended.
        assert_eq!(
            checkout_to_add(&root, true, &other.join("b.rs"), Some(&other)),
            None
        );
        assert_eq!(
            checkout_to_add(&root, true, &other.join("b.rs"), Some(&root)),
            Some(real_path(&other))
        );
        // The nearest .git wins.
        std::fs::create_dir_all(other.join("nested/.git")).unwrap();
        std::fs::write(other.join("nested/c.rs"), "").unwrap();
        assert_eq!(
            checkout_to_add(&root, true, &other.join("nested/c.rs"), None),
            Some(real_path(&other.join("nested")))
        );
        // Symlinks in the path are resolved first, then the checkout is decided.
        std::os::unix::fs::symlink(&other, dir.path().join("link")).unwrap();
        assert_eq!(
            checkout_to_add(&root, true, &dir.path().join("link/b.rs"), None),
            Some(real_path(&other))
        );
    }
}
