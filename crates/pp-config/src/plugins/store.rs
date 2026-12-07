//! Persistent `~/.pp/plugins/plugins.json` registry with flock serialization and atomic replacement.

use crate::auth::StoreLock;
use anyhow::{Context, Result, ensure};
use pp_core::cancellation::CancellationToken;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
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
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(super) fn read_registry(path: &Path) -> Result<RegistryData> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink() && meta.is_file(),
                "plugin registry `{}` must be a regular file",
                path.display()
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RegistryData::default());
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
        return Ok(RegistryData::default());
    }
    let value = parse_json_strict(&text, "plugins.json")?;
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
    let encoded = serde_json::to_vec_pretty(&data).context("serializing plugins.json")?;
    let mut temp =
        tempfile::NamedTempFile::new_in(parent).context("creating temporary plugins.json")?;
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .context("setting plugins.json permissions")?;
    temp.write_all(&encoded)
        .and_then(|()| temp.write_all(b"\n"))
        .and_then(|()| temp.as_file().sync_all())
        .context("writing plugins.json")?;
    temp.persist(&path)
        .map_err(|error| error.error)
        .context("committing plugins.json")?;
    Ok((data, outcome))
}

pub(super) fn read_install_counts_cache(plugins_dir: &Path) -> InstallCountsCache {
    if plugins_dir.as_os_str().is_empty() {
        return InstallCountsCache::default();
    }
    let path = install_counts_cache_path(plugins_dir);
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return InstallCountsCache::default();
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return InstallCountsCache::default();
    }
    let Ok(mut file) = fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(&path)
    else {
        return InstallCountsCache::default();
    };
    let mut text = String::new();
    if std::io::Read::read_to_string(&mut file, &mut text).is_err() {
        return InstallCountsCache::default();
    }
    let Ok(value) = parse_json_strict(&text, "install-counts-cache.json") else {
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
    let path = install_counts_cache_path(plugins_dir);
    let encoded = serde_json::to_vec_pretty(cache).context("serializing install-counts-cache")?;
    let mut temp = tempfile::NamedTempFile::new_in(plugins_dir)
        .context("creating temporary install-counts-cache.json")?;
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .context("setting install-counts-cache.json permissions")?;
    temp.write_all(&encoded)
        .and_then(|()| temp.write_all(b"\n"))
        .and_then(|()| temp.as_file().sync_all())
        .context("writing install-counts-cache.json")?;
    temp.persist(&path)
        .map_err(|error| error.error)
        .context("committing install-counts-cache.json")?;
    Ok(())
}
