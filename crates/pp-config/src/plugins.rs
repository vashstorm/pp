//! Plugin discovery, manifest parsing, installation, and persistent registry (`~/.pp/plugins`).

mod install;
mod manifest;
mod store;

pub use install::StagedInstall;
pub use manifest::{
    MarketplaceEntry, MarketplaceManifest, MarketplaceSource, PluginComponents, PluginHookSource,
    PluginInstallSummary, PluginManifest, PluginMcpSource, expand_plugin_vars, expand_skill_vars,
    parse_plugin_hooks_value, read_plugin_hooks_json,
};
pub use store::{MarketplaceRecord, PluginRecord, PluginSourceRecord};

use anyhow::Result;
use pp_core::cancellation::CancellationToken;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub type SharedPlugins = Arc<Mutex<PluginRegistry>>;

/// Origin of a discovered plugin in `~/.pp/plugins`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginOrigin {
    Installed,
    LocalDirectory,
}

/// Materialized plugin entry resolved from disk and registered in `plugins.json` or `~/.pp/plugins/<name>`.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedPlugin {
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub marketplace: Option<String>,
    pub origin: PluginOrigin,
    pub root: PathBuf,
    pub enabled: bool,
    pub skill_dirs: Vec<PathBuf>,
    pub command_paths: Vec<PathBuf>,
    pub agent_paths: Vec<PathBuf>,
    pub hook_sources: Vec<PluginHookSource>,
    pub mcp_sources: Vec<PluginMcpSource>,
    pub components: PluginComponents,
    pub diagnostics: Vec<String>,
}

/// A plugin catalog entry advertised by a registered marketplace under `~/.pp/plugins/marketplaces/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketplacePlugin {
    pub name: String,
    pub marketplace: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub source: String,
    pub installed: bool,
}

/// Process-level snapshot and manager for installed/local plugins and marketplaces.
#[derive(Clone, Debug, Default)]
pub struct PluginRegistry {
    plugins_dir: PathBuf,
    data: store::RegistryData,
    entries: Vec<LoadedPlugin>,
    marketplace_plugins: Vec<MarketplacePlugin>,
    diagnostics: Vec<String>,
}

impl PluginRegistry {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn shared(self) -> SharedPlugins {
        Arc::new(Mutex::new(self))
    }

    pub fn from_dir(plugins_dir: &Path) -> Self {
        let mut registry = Self {
            plugins_dir: plugins_dir.to_path_buf(),
            ..Self::default()
        };
        if let Err(error) = registry.reload() {
            registry.diagnostics.push(format!("{error:#}"));
        }
        registry
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    pub fn entries(&self) -> &[LoadedPlugin] {
        &self.entries
    }

    pub fn plugin(&self, name: &str) -> Option<&LoadedPlugin> {
        self.entries.iter().find(|plugin| plugin.name == name)
    }

    pub fn marketplaces(&self) -> &BTreeMap<String, MarketplaceRecord> {
        &self.data.marketplaces
    }

    /// Cached plugin entries advertised by registered marketplaces (populated during `reload()`).
    pub fn marketplace_plugins(&self) -> &[MarketplacePlugin] {
        &self.marketplace_plugins
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub fn enabled_plugins(&self) -> impl Iterator<Item = &LoadedPlugin> {
        self.entries.iter().filter(|plugin| plugin.enabled)
    }

    /// `(plugin_name, plugin_root, skill_dir)` for all enabled plugins.
    pub fn skill_roots(&self) -> Vec<(String, PathBuf, PathBuf)> {
        self.enabled_plugins()
            .flat_map(|plugin| {
                plugin
                    .skill_dirs
                    .iter()
                    .map(|dir| (plugin.name.clone(), plugin.root.clone(), dir.clone()))
            })
            .collect()
    }

    /// `(plugin_name, plugin_root, command_path)` for all enabled plugins.
    pub fn command_roots(&self) -> Vec<(String, PathBuf, PathBuf)> {
        self.enabled_plugins()
            .flat_map(|plugin| {
                plugin
                    .command_paths
                    .iter()
                    .map(|path| (plugin.name.clone(), plugin.root.clone(), path.clone()))
            })
            .collect()
    }

    /// Agent file or directory paths from all enabled plugins.
    pub fn agent_roots(&self) -> Vec<PathBuf> {
        self.enabled_plugins()
            .flat_map(|plugin| plugin.agent_paths.iter().cloned())
            .collect()
    }

    /// `(plugin_name, plugin_root, agent_path)` for all enabled plugins.
    pub fn agent_sources(&self) -> Vec<(String, PathBuf, PathBuf)> {
        self.enabled_plugins()
            .flat_map(|plugin| {
                plugin
                    .agent_paths
                    .iter()
                    .map(|path| (plugin.name.clone(), plugin.root.clone(), path.clone()))
            })
            .collect()
    }

    /// `(plugin_name, plugin_root, hook_source)` for all enabled plugins.
    pub fn hook_sources(&self) -> Vec<(String, PathBuf, PluginHookSource)> {
        self.enabled_plugins()
            .flat_map(|plugin| {
                plugin
                    .hook_sources
                    .iter()
                    .map(|source| (plugin.name.clone(), plugin.root.clone(), source.clone()))
            })
            .collect()
    }

    /// `(plugin_name, plugin_root, mcp_source)` for all enabled plugins.
    pub fn mcp_sources(&self) -> Vec<(String, PathBuf, PluginMcpSource)> {
        self.enabled_plugins()
            .flat_map(|plugin| {
                plugin
                    .mcp_sources
                    .iter()
                    .map(|source| (plugin.name.clone(), plugin.root.clone(), source.clone()))
            })
            .collect()
    }

    /// Reads marketplace entries from a registered marketplace on disk.
    pub fn list_marketplace_plugins(&self, name: &str) -> Result<MarketplaceManifest> {
        let record = self
            .data
            .marketplaces
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown marketplace: {name}"))?;
        manifest::read_marketplace_manifest(&record.path)
    }

    /// Reloads from disk and reports whether the discovered plugin entries changed.
    pub fn reload_if_changed(&mut self) -> Result<bool> {
        let before = self.entries.clone();
        self.reload()?;
        Ok(self.entries != before)
    }

    pub fn reload(&mut self) -> Result<()> {
        if self.plugins_dir.as_os_str().is_empty() {
            self.data = store::RegistryData::default();
            self.entries.clear();
            self.marketplace_plugins.clear();
            self.diagnostics.clear();
            return Ok(());
        }
        let registry_path = store::registry_path(&self.plugins_dir);
        let data = store::read_registry(&registry_path)?;
        let mut entries = Vec::with_capacity(data.plugins.len());
        let mut diagnostics = Vec::new();
        let mut seen_names = BTreeSet::new();
        let mut seen_roots = BTreeSet::new();
        for (name, record) in &data.plugins {
            seen_names.insert(record.name.clone());
            if let Ok(root) = fs::canonicalize(&record.install_path) {
                seen_roots.insert(root);
            }
            match manifest::load_installed_plugin(record) {
                Ok(mut loaded) => {
                    diagnostics.extend(loaded.diagnostics.iter().cloned());
                    loaded.origin = PluginOrigin::Installed;
                    loaded.enabled = record.enabled;
                    entries.push(loaded);
                }
                Err(error) => {
                    diagnostics.push(format!("plugin `{name}`: {error:#}"));
                    entries.push(LoadedPlugin {
                        name: record.name.clone(),
                        version: record.version.clone(),
                        description: None,
                        marketplace: record.marketplace.clone(),
                        origin: PluginOrigin::Installed,
                        root: record.install_path.clone(),
                        enabled: false,
                        skill_dirs: Vec::new(),
                        command_paths: Vec::new(),
                        agent_paths: Vec::new(),
                        hook_sources: Vec::new(),
                        mcp_sources: Vec::new(),
                        components: PluginComponents::default(),
                        diagnostics: vec![format!("{error:#}")],
                    });
                }
            }
        }
        if self.plugins_dir.is_dir() {
            match fs::read_dir(&self.plugins_dir) {
                Ok(dir_entries) => {
                    let mut candidates: Vec<PathBuf> =
                        dir_entries.flatten().map(|entry| entry.path()).collect();
                    candidates.sort();
                    for candidate in candidates {
                        let Some(folder_name) = candidate.file_name().and_then(|n| n.to_str())
                        else {
                            continue;
                        };
                        if folder_name.starts_with('.')
                            || matches!(folder_name, "installed" | "marketplaces" | "tmp")
                        {
                            continue;
                        }
                        if !candidate.is_dir()
                            || !candidate.join(".claude-plugin/plugin.json").is_file()
                        {
                            continue;
                        }
                        match manifest::inspect_plugin_dir(&candidate, None, true) {
                            Ok(mut loaded) => {
                                if !seen_names.insert(loaded.name.clone())
                                    || !seen_roots.insert(loaded.root.clone())
                                {
                                    diagnostics.push(format!(
                                        "local plugin `{}` at {} skipped: duplicate plugin name or directory",
                                        loaded.name,
                                        candidate.display()
                                    ));
                                    continue;
                                }
                                diagnostics.extend(loaded.diagnostics.iter().cloned());
                                loaded.origin = PluginOrigin::LocalDirectory;
                                loaded.enabled =
                                    !data.disabled_local_plugins.contains(&loaded.name);
                                entries.push(loaded);
                            }
                            Err(error) => {
                                diagnostics.push(format!(
                                    "local plugin at {}: {error:#}",
                                    candidate.display()
                                ));
                            }
                        }
                    }
                }
                Err(error) => {
                    diagnostics.push(format!(
                        "scanning plugins directory {}: {error}",
                        self.plugins_dir.display()
                    ));
                }
            }
        }
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        let mut marketplace_plugins = Vec::new();
        for (mkt_name, record) in &data.marketplaces {
            match manifest::read_marketplace_manifest(&record.path) {
                Ok(manifest) => {
                    for entry in manifest.plugins {
                        let installed = entries.iter().any(|plugin| plugin.name == entry.name);
                        marketplace_plugins.push(MarketplacePlugin {
                            name: entry.name,
                            marketplace: mkt_name.clone(),
                            version: entry.version,
                            description: entry.description,
                            source: entry.source.display(),
                            installed,
                        });
                    }
                }
                Err(error) => {
                    diagnostics.push(format!("marketplace `{mkt_name}`: {error:#}"));
                }
            }
        }
        self.data = data;
        self.entries = entries;
        self.marketplace_plugins = marketplace_plugins;
        self.diagnostics = diagnostics;
        Ok(())
    }

    pub fn marketplace_add(&mut self, spec: &str, token: &CancellationToken) -> Result<String> {
        install::marketplace_add(self, spec, token)
    }

    pub fn marketplace_remove(&mut self, name: &str, token: &CancellationToken) -> Result<()> {
        install::marketplace_remove(self, name, token)
    }

    pub fn marketplace_update(
        &mut self,
        name: Option<&str>,
        token: &CancellationToken,
    ) -> Result<Vec<String>> {
        install::marketplace_update(self, name, token)
    }

    pub fn prepare_install(
        &self,
        target: &str,
        token: &CancellationToken,
    ) -> Result<StagedInstall> {
        install::prepare_install(self, target, token)
    }

    pub fn commit_install(
        &mut self,
        staged: StagedInstall,
        token: &CancellationToken,
    ) -> Result<LoadedPlugin> {
        install::commit_install(self, staged, token)
    }

    pub fn install(&mut self, target: &str, token: &CancellationToken) -> Result<LoadedPlugin> {
        let staged = self.prepare_install(target, token)?;
        self.commit_install(staged, token)
    }

    pub fn set_enabled(
        &mut self,
        name: &str,
        enabled: bool,
        token: &CancellationToken,
    ) -> Result<()> {
        install::set_enabled(self, name, enabled, token)
    }

    pub fn uninstall(&mut self, name: &str, token: &CancellationToken) -> Result<()> {
        install::uninstall(self, name, token)
    }

    pub fn update(&mut self, name: Option<&str>, token: &CancellationToken) -> Result<Vec<String>> {
        install::update(self, name, token)
    }
}

/// Converts a JSON value from `.mcp.json` / inline `mcpServers` into `(server_map, error_diagnostics)`.
pub fn extract_mcp_servers_map(
    source: &PluginMcpSource,
    plugin_root: &Path,
) -> Result<BTreeMap<String, Value>> {
    manifest::extract_mcp_servers_map(source, plugin_root)
}

#[cfg(test)]
mod tests;
