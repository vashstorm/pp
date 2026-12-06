//! Server discovery and path resolution.

use crate::Registry;
use crate::adapters;
use crate::config::ServerDefinition;
use std::path::{Path, PathBuf};

pub(super) fn resolve_path(cwd: &Path, file: &str) -> PathBuf {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        if file == "~" {
            return PathBuf::from(home);
        }
        if let Some(rest) = file.strip_prefix("~/") {
            return PathBuf::from(home).join(rest);
        }
    }
    let path = Path::new(file);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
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
