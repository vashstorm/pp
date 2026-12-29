//! Server discovery and path resolution.

use crate::Registry;
use crate::adapters;
use crate::client::Client;
use crate::config::ServerDefinition;
use anyhow::Result;
use pp_core::cancellation::CancellationToken;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use super::{Action, done};

pub(super) fn resolve_path(cwd: &Path, file: &str) -> PathBuf {
    if let Some(expanded) = pp_core::util::expand_tilde(
        file,
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .as_deref()
            .map(Path::new),
    ) {
        return expanded;
    }
    let path = Path::new(file);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

pub(super) type SingleTarget = (PathBuf, ServerDefinition, Arc<Client>);

/// Resolve a concrete file path to its primary covering server and ensure the client is started.
/// Returns `Ok(Err(done_value))` when no language server covers the file so callers can return early.
pub(super) fn resolve_single_target(
    registry: &Registry,
    action: Action,
    file: &str,
    deadline: Instant,
    cancellation: &CancellationToken,
) -> Result<std::result::Result<SingleTarget, Value>> {
    let path = resolve_path(registry.cwd(), file);
    let definitions = real_servers_for(registry, &path);
    let Some(definition) = definitions.first().cloned() else {
        return Ok(Err(done(
            action,
            false,
            format!(
                "No language server covers {}.",
                display_path(registry.cwd(), &path)
            ),
        )));
    };
    let client = registry.ensure_client(&definition.name, deadline, cancellation)?;
    Ok(Ok((path, definition, client)))
}

pub(super) fn display_path(cwd: &Path, path: &Path) -> String {
    match path.strip_prefix(cwd) {
        Ok(relative) => {
            let text = relative.display().to_string();
            if text.is_empty() {
                ".".to_owned()
            } else {
                text
            }
        }
        Err(_) => path.display().to_string(),
    }
}

pub(super) fn real_servers_for(registry: &Registry, path: &Path) -> Vec<ServerDefinition> {
    registry.real_servers_for_file(path)
}

pub(super) fn all_real_servers(registry: &Registry) -> Vec<ServerDefinition> {
    registry
        .discovered()
        .into_iter()
        .filter(|definition| !adapters::is_adapter(&definition.name))
        .collect()
}
