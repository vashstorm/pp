//! Persistent `~/.pp/plugins/plugins.json` registry with flock serialization and atomic replacement.

use crate::auth::StoreLock;
use anyhow::{Context, Result, ensure};
use pp_core::cancellation::CancellationToken;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use super::manifest::parse_json_strict;

const REGISTRY_VERSION: u32 = 1;
const INSTALL_COUNTS_CACHE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MarketplaceSourceKind {
    #[default]
    Git,
    Github,
    Url,
    Local,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceRecord {
    pub name: String,
    pub source: String,
    #[serde(default)]
    pub source_kind: MarketplaceSourceKind,
    pub url: Option<String>,
    pub path: PathBuf,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub auto_update: bool,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PluginSourceRecord {
    Local {
        path: PathBuf,
    },
    Git {
        url: String,
        #[serde(default)]
        git_ref: Option<String>,
    },
    Marketplace {
        marketplace: String,
        #[serde(default)]
        subpath: Option<String>,
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        git_ref: Option<String>,
        #[serde(default)]
        sha: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRecord {
    pub name: String,
    #[serde(default)]
    pub marketplace: Option<String>,
    pub source: PluginSourceRecord,
    pub install_path: PathBuf,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub installed_at_ms: u64,
}

fn default_enabled() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RegistryData {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub marketplaces: BTreeMap<String, MarketplaceRecord>,
    #[serde(default)]
    pub plugins: BTreeMap<String, PluginRecord>,
    #[serde(default)]
    pub disabled_local_plugins: BTreeSet<String>,
    #[serde(default)]
    pub official_marketplace_removed: bool,
    #[serde(default)]
    pub official_marketplace_bootstrapped: bool,
}

fn default_version() -> u32 {
    REGISTRY_VERSION
}

impl Default for RegistryData {
    fn default() -> Self {
        Self {
            version: REGISTRY_VERSION,
            marketplaces: BTreeMap::new(),
            plugins: BTreeMap::new(),
            disabled_local_plugins: BTreeSet::new(),
            official_marketplace_removed: false,
            official_marketplace_bootstrapped: false,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InstallCountsCache {
    #[serde(default = "default_install_counts_version")]
    pub version: u32,
    #[serde(default)]
    pub fetched_at_ms: u64,
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
}

fn default_install_counts_version() -> u32 {
    INSTALL_COUNTS_CACHE_VERSION
}

pub(super) fn plugins_root(plugins_dir: &Path) -> PathBuf {
    plugins_dir.to_path_buf()
}

pub(super) fn registry_path(plugins_dir: &Path) -> PathBuf {
    plugins_dir.join("plugins.json")
}

pub(super) fn marketplaces_dir(plugins_dir: &Path) -> PathBuf {
    plugins_dir.join("marketplaces")
}

pub(super) fn installed_dir(plugins_dir: &Path) -> PathBuf {
    plugins_dir.join("installed")
}

pub(super) fn install_counts_cache_path(plugins_dir: &Path) -> PathBuf {
    plugins_dir.join("install-counts-cache.json")
}

pub(super) fn now_ms() -> u64 {
    pp_core::util::now_ms()
}

fn read_strict_json_file(path: &Path, label: &str) -> Result<Option<serde_json::Value>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink() && meta.is_file(),
                "{label} `{}` must be a regular file",
                path.display()
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => {
            return Err(error).with_context(|| format!("inspecting {}", path.display()));
        }
    }
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut file, &mut text)
        .with_context(|| format!("reading {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    parse_json_strict(&text, label).map(Some)
}

fn write_pretty_json_atomic<T: Serialize>(path: &Path, value: &T, label: &str) -> Result<()> {
    let mut encoded =
        serde_json::to_vec_pretty(value).with_context(|| format!("serializing {label}"))?;
    encoded.push(b'\n');
    crate::atomic::atomic_write_private(path, &encoded)
        .with_context(|| format!("committing {label}"))?;
    Ok(())
}

pub(super) fn read_registry(path: &Path) -> Result<RegistryData> {
    let Some(value) = read_strict_json_file(path, "plugins.json")? else {
        return Ok(RegistryData::default());
    };
    let data: RegistryData =
        serde_json::from_value(value).context("invalid plugins.json structure")?;
    ensure!(
        data.version == REGISTRY_VERSION,
        "unsupported plugins.json version {}",
        data.version
    );
    Ok(data)
}

pub(super) fn update_registry<T>(
    global_dir: &Path,
    token: &CancellationToken,
    mutator: impl FnOnce(&mut RegistryData) -> Result<T>,
) -> Result<(RegistryData, T)> {
    let path = registry_path(global_dir);
    let parent = path.parent().context("invalid plugins directory")?;
    fs::create_dir_all(parent).context("creating plugins directory")?;
    let _lock = StoreLock::acquire_plugins(&path, token)?;
    let mut data = read_registry(&path)?;
    let outcome = mutator(&mut data)?;
    write_pretty_json_atomic(&path, &data, "plugins.json")?;
    Ok((data, outcome))
}

pub(super) fn read_install_counts_cache(plugins_dir: &Path) -> InstallCountsCache {
    if plugins_dir.as_os_str().is_empty() {
        return InstallCountsCache::default();
    }
    let path = install_counts_cache_path(plugins_dir);
    let Ok(Some(value)) = read_strict_json_file(&path, "install-counts-cache.json") else {
        return InstallCountsCache::default();
    };
    let Ok(cache) = serde_json::from_value::<InstallCountsCache>(value) else {
        return InstallCountsCache::default();
    };
    if cache.version != INSTALL_COUNTS_CACHE_VERSION {
        return InstallCountsCache::default();
    }
    cache
}

pub(super) fn write_install_counts_cache(
    plugins_dir: &Path,
    cache: &InstallCountsCache,
) -> Result<()> {
    fs::create_dir_all(plugins_dir).context("creating plugins directory")?;
    write_pretty_json_atomic(
        &install_counts_cache_path(plugins_dir),
        cache,
        "install-counts-cache.json",
    )
}
