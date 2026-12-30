//! Plugin discovery, manifest parsing, installation, and persistent registry (`~/.pp/plugins`).

mod install;
mod manifest;
mod remote;
mod store;

pub use install::{OFFICIAL_MARKETPLACE_NAME, OFFICIAL_MARKETPLACE_REPO, StagedInstall};
pub use manifest::{
    AuthorField, LspDeclaration, MarketplaceEntry, MarketplaceManifest, MarketplaceMetadata,
    MarketplaceOwner, MarketplaceSource, PluginComponents, PluginHookSource, PluginInstallSummary,
    PluginLspSource, PluginManifest, PluginMcpSource, expand_plugin_vars, expand_skill_vars,
    parse_plugin_hooks_value, read_plugin_hooks_json,
};
pub use store::{MarketplaceRecord, MarketplaceSourceKind, PluginRecord, PluginSourceRecord};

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
    pub display_name: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub author: Option<String>,
    pub homepage: Option<String>,
    pub marketplace: Option<String>,
    pub origin: PluginOrigin,
    pub root: PathBuf,
    pub enabled: bool,
    pub skill_dirs: Vec<PathBuf>,
    pub command_paths: Vec<PathBuf>,
    pub agent_paths: Vec<PathBuf>,
    pub hook_sources: Vec<PluginHookSource>,
    pub mcp_sources: Vec<PluginMcpSource>,
    pub lsp_sources: Vec<PluginLspSource>,
    pub components: PluginComponents,
    pub diagnostics: Vec<String>,
}

/// A plugin catalog entry advertised by a registered marketplace under `~/.pp/plugins/marketplaces/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketplacePlugin {
    pub name: String,
    pub display_name: Option<String>,
    pub marketplace: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub author: Option<String>,
    pub category: Option<String>,
    pub homepage: Option<String>,
    pub tags: Vec<String>,
    pub source: String,
    pub unsupported_reason: Option<String>,
    pub install_count: Option<u64>,
    pub installed: bool,
    pub enabled: bool,
}

/// Structured plugin or marketplace diagnostic entry for the `Errors` tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginDiagnostic {
    pub source: String,
    pub message: String,
}

/// Formats an install count compactly (`482.5K installs`, `331K installs`, `1.2M installs`, `950 installs`).
pub fn format_install_count(count: u64) -> String {
    fn format_scaled(value: f64, suffix: &str) -> String {
        let rounded = (value * 10.0).round() / 10.0;
        let text = if (rounded.fract()).abs() < f64::EPSILON {
            format!("{:.0}{suffix}", rounded)
        } else {
            format!("{rounded:.1}{suffix}")
        };
        format!("{text} installs")
    }
    if count >= 1_000_000 {
        format_scaled(count as f64 / 1_000_000.0, "M")
    } else if count >= 1_000 {
        format_scaled(count as f64 / 1_000.0, "K")
    } else if count == 1 {
        "1 install".to_owned()
    } else {
        format!("{count} installs")
    }
}

/// Process-level snapshot and manager for installed/local plugins and marketplaces.
#[derive(Clone, Debug, Default)]
pub struct PluginRegistry {
    plugins_dir: PathBuf,
    data: store::RegistryData,
    entries: Vec<LoadedPlugin>,
    marketplace_plugins: Vec<MarketplacePlugin>,
    diagnostics: Vec<String>,
    structured_diagnostics: Vec<PluginDiagnostic>,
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

    pub fn structured_diagnostics(&self) -> &[PluginDiagnostic] {
        &self.structured_diagnostics
    }

    pub fn needs_official_bootstrap(&self) -> bool {
        !self.plugins_dir.as_os_str().is_empty()
            && !self.data.official_marketplace_removed
            && !self.data.official_marketplace_bootstrapped
            && !self
                .data
                .marketplaces
                .contains_key(OFFICIAL_MARKETPLACE_NAME)
    }

    pub fn official_marketplace_removed(&self) -> bool {
        self.data.official_marketplace_removed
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
            self.structured_diagnostics.clear();
            return Ok(());
        }
        let registry_path = store::registry_path(&self.plugins_dir);
        let data = store::read_registry(&registry_path)?;
        let mut entries = Vec::with_capacity(data.plugins.len());
        let mut diagnostics = Vec::new();
        let mut structured_diagnostics = Vec::new();
        let mut seen_names = BTreeSet::new();
        let mut seen_roots = BTreeSet::new();
        for (name, record) in &data.plugins {
            seen_names.insert(record.name.clone());
            if let Ok(root) = fs::canonicalize(&record.install_path) {
                seen_roots.insert(root);
            }
            match manifest::load_installed_plugin(record) {
                Ok(mut loaded) => {
                    for msg in &loaded.diagnostics {
                        diagnostics.push(msg.clone());
                        structured_diagnostics.push(PluginDiagnostic {
                            source: format!("plugin:{name}"),
                            message: msg.clone(),
                        });
                    }
                    loaded.origin = PluginOrigin::Installed;
                    loaded.enabled = record.enabled;
                    entries.push(loaded);
                }
                Err(error) => {
                    let msg = format!("{error:#}");
                    diagnostics.push(format!("plugin `{name}`: {msg}"));
                    structured_diagnostics.push(PluginDiagnostic {
                        source: format!("plugin:{name}"),
                        message: msg.clone(),
                    });
                    entries.push(LoadedPlugin {
                        name: record.name.clone(),
                        display_name: None,
                        version: record.version.clone(),
                        description: None,
                        author: None,
                        homepage: None,
                        marketplace: record.marketplace.clone(),
                        origin: PluginOrigin::Installed,
                        root: record.install_path.clone(),
                        enabled: false,
                        skill_dirs: Vec::new(),
                        command_paths: Vec::new(),
                        agent_paths: Vec::new(),
                        hook_sources: Vec::new(),
                        mcp_sources: Vec::new(),
                        lsp_sources: Vec::new(),
                        components: PluginComponents::default(),
                        diagnostics: vec![msg],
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
                                    let msg = format!(
                                        "local plugin `{}` at {} skipped: duplicate plugin name or directory",
                                        loaded.name,
                                        candidate.display()
                                    );
                                    diagnostics.push(msg.clone());
                                    structured_diagnostics.push(PluginDiagnostic {
                                        source: format!("local:{}", loaded.name),
                                        message: msg,
                                    });
                                    continue;
                                }
                                for msg in &loaded.diagnostics {
                                    diagnostics.push(msg.clone());
                                    structured_diagnostics.push(PluginDiagnostic {
                                        source: format!("local:{}", loaded.name),
                                        message: msg.clone(),
                                    });
                                }
                                loaded.origin = PluginOrigin::LocalDirectory;
                                loaded.enabled =
                                    !data.disabled_local_plugins.contains(&loaded.name);
                                entries.push(loaded);
                            }
                            Err(error) => {
                                let msg = format!("{error:#}");
                                diagnostics.push(format!(
                                    "local plugin at {}: {msg}",
                                    candidate.display()
                                ));
                                structured_diagnostics.push(PluginDiagnostic {
                                    source: format!("local:{folder_name}"),
                                    message: msg,
                                });
                            }
                        }
                    }
                }
                Err(error) => {
                    let msg = format!(
                        "scanning plugins directory {}: {error}",
                        self.plugins_dir.display()
                    );
                    diagnostics.push(msg.clone());
                    structured_diagnostics.push(PluginDiagnostic {
                        source: "registry".to_owned(),
                        message: msg,
                    });
                }
            }
        }
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        let mut marketplace_plugins = Vec::new();
        if !data.marketplaces.is_empty() {
            let counts_cache = store::read_install_counts_cache(&self.plugins_dir);
            let installed_by_name: std::collections::HashMap<&str, bool> = entries
                .iter()
                .map(|plugin| (plugin.name.as_str(), plugin.enabled))
                .collect();
            for (mkt_name, record) in &data.marketplaces {
                if let Some(last_err) = &record.last_error {
                    diagnostics.push(format!("marketplace `{mkt_name}`: {last_err}"));
                    structured_diagnostics.push(PluginDiagnostic {
                        source: format!("marketplace:{mkt_name}"),
                        message: last_err.clone(),
                    });
                }
                match manifest::read_marketplace_manifest(&record.path) {
                    Ok(manifest) => {
                        for entry in manifest.plugins {
                            let installed_state =
                                installed_by_name.get(entry.name.as_str()).copied();
                            let installed = installed_state.is_some();
                            let enabled = installed_state.unwrap_or(false);
                            let full_key = format!("{}@{mkt_name}", entry.name);
                            let install_count = entry
                                .install_count
                                .or_else(|| counts_cache.counts.get(&full_key).copied())
                                .or_else(|| counts_cache.counts.get(&entry.name).copied());
                            let tags = entry.all_tags();
                            let unsupported_reason = entry.source.unsupported_reason();
                            marketplace_plugins.push(MarketplacePlugin {
                                name: entry.name,
                                display_name: entry.display_name,
                                marketplace: mkt_name.clone(),
                                version: entry.version,
                                description: entry.description,
                                author: entry.author.map(|a| a.name().to_owned()),
                                category: entry.category,
                                homepage: entry.homepage,
                                tags,
                                source: entry.source.display(),
                                unsupported_reason,
                                install_count,
                                installed,
                                enabled,
                            });
                        }
                    }
                    Err(error) => {
                        let msg = format!("{error:#}");
                        diagnostics.push(format!("marketplace `{mkt_name}`: {msg}"));
                        structured_diagnostics.push(PluginDiagnostic {
                            source: format!("marketplace:{mkt_name}"),
                            message: msg,
                        });
                    }
                }
            }
        }
        self.data = data;
        self.entries = entries;
        self.marketplace_plugins = marketplace_plugins;
        self.diagnostics = diagnostics;
        self.structured_diagnostics = structured_diagnostics;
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

    pub fn marketplace_set_auto_update(
        &mut self,
        name: &str,
        enabled: bool,
        token: &CancellationToken,
    ) -> Result<()> {
        install::marketplace_set_auto_update(self, name, enabled, token)
    }

    pub fn sync_official_marketplace(
        &mut self,
        force: bool,
        token: &CancellationToken,
    ) -> Result<bool> {
        install::sync_official_marketplace(self, force, token)
    }

    pub fn refresh_install_counts(
        &mut self,
        force: bool,
        token: &CancellationToken,
    ) -> Result<bool> {
        install::refresh_install_counts(self, force, None, token)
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
