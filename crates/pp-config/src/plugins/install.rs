//! Synchronous plugin & marketplace installer: local copy, shallow git clone,
//! staging summary, and atomic directory swap.

mod fs;
mod git;
mod marketplace;

pub(crate) use fs::copy_tree;
pub(super) use marketplace::{
    marketplace_add, marketplace_remove, marketplace_set_auto_update, marketplace_update,
    refresh_install_counts, sync_official_marketplace,
};

use anyhow::{Context, Result, bail, ensure};
use pp_core::cancellation::{self, CancellationToken};
use std::path::{Path, PathBuf};

use fs::{ensure_tmp_root, replace_dir};
use git::{clone_into, clone_subdir_into, looks_like_github_slug, resolve_git_url};
use marketplace::stage_marketplace_source;

use super::{
    LoadedPlugin, PluginInstallSummary, PluginOrigin, PluginRegistry,
    manifest::{
        MarketplaceEntry, MarketplaceManifest, MarketplaceSource, inspect_plugin_dir,
        materialize_marketplace_manifest, read_marketplace_manifest, resolve_contained_path,
        summarize_plugin, validate_plugin_name,
    },
    store::{
        MarketplaceRecord, MarketplaceSourceKind, PluginRecord, PluginSourceRecord, installed_dir,
        marketplaces_dir, now_ms, update_registry,
    },
};

pub const OFFICIAL_MARKETPLACE_NAME: &str = "claude-plugins-official";
pub const OFFICIAL_MARKETPLACE_REPO: &str = "anthropics/claude-plugins-official";

pub(super) struct PendingMarketplace {
    pub name: String,
    pub source: String,
    pub source_kind: MarketplaceSourceKind,
    pub url: Option<String>,
    pub description: Option<String>,
    pub owner: Option<String>,
    pub auto_update: bool,
    pub repo_dir: PathBuf,
}

/// Prepared plugin install in a temporary directory awaiting confirmation and atomic commit.
pub struct StagedInstall {
    pub summary: PluginInstallSummary,
    pub(super) staging_dir: tempfile::TempDir,
    pub(super) plugin_root: PathBuf,
    pub(super) loaded: LoadedPlugin,
    pub(super) source: PluginSourceRecord,
    pub(super) pending_marketplace: Option<PendingMarketplace>,
}

fn resolve_marketplace_entry_path(
    canonical_mkt: &Path,
    plugin_root: Option<&str>,
    rel: &str,
) -> Result<PathBuf> {
    if let Some(root_prefix) = plugin_root {
        let trimmed_root = root_prefix.trim_matches('/');
        let trimmed_rel = rel.trim_start_matches("./").trim_start_matches('/');
        if !trimmed_root.is_empty()
            && !trimmed_rel.is_empty()
            && !trimmed_rel.starts_with(trimmed_root)
        {
            let combined = format!("{trimmed_root}/{trimmed_rel}");
            if let Ok(path) = resolve_contained_path(canonical_mkt, &combined)
                && path.is_dir()
            {
                return Ok(path);
            }
        }
    }
    resolve_contained_path(canonical_mkt, rel)
}

fn stage_from_marketplace_entry(
    marketplace_name: &str,
    marketplace_root: &Path,
    source_kind: MarketplaceSourceKind,
    plugin_root: Option<&str>,
    entry: &MarketplaceEntry,
    stage_dir: &Path,
    token: &CancellationToken,
) -> Result<(PathBuf, PluginSourceRecord)> {
    if let Some(reason) = entry.source.unsupported_reason() {
        bail!("plugin `{}` cannot be installed: {reason}", entry.name);
    }
    let allow_file_protocol = source_kind == MarketplaceSourceKind::Local;
    let canonical_mkt = std::fs::canonicalize(marketplace_root)
        .with_context(|| format!("accessing marketplace {}", marketplace_root.display()))?;
    let (plugin_dir, source_record) = match &entry.source {
        MarketplaceSource::RelativePath(rel) => {
            let src = resolve_marketplace_entry_path(&canonical_mkt, plugin_root, rel)?;
            ensure!(
                src.is_dir(),
                "marketplace plugin path `{rel}` does not exist"
            );
            let dst = stage_dir.join("plugin");
            copy_tree(&src, &dst)?;
            (
                dst,
                PluginSourceRecord::Marketplace {
                    marketplace: marketplace_name.to_owned(),
                    subpath: Some(rel.clone()),
                    url: None,
                    git_ref: None,
                    sha: None,
                },
            )
        }
        MarketplaceSource::Descriptor(desc) => match desc.source.as_str() {
            "directory" => {
                ensure!(
                    source_kind == MarketplaceSourceKind::Local,
                    "remote marketplace `{marketplace_name}` cannot use local `directory` plugin sources"
                );
                let raw_path = desc
                    .path
                    .as_deref()
                    .context("marketplace directory source missing `path`")?;
                let src = resolve_marketplace_entry_path(&canonical_mkt, plugin_root, raw_path)?;
                ensure!(
                    src.is_dir(),
                    "marketplace plugin directory `{raw_path}` does not exist"
                );
                let dst = stage_dir.join("plugin");
                copy_tree(&src, &dst)?;
                (
                    dst,
                    PluginSourceRecord::Marketplace {
                        marketplace: marketplace_name.to_owned(),
                        subpath: Some(raw_path.to_owned()),
                        url: None,
                        git_ref: None,
                        sha: None,
                    },
                )
            }
            "github" => {
                let repo = desc
                    .repo
                    .as_deref()
                    .context("marketplace github source missing `repo`")?;
                let url = resolve_git_url(repo)
                    .ok_or_else(|| anyhow::anyhow!("invalid github repo `{repo}`"))?;
                let repo_dir = stage_dir.join("repo");
                if let Some(subpath) = desc.path.as_deref() {
                    clone_subdir_into(
                        &url,
                        subpath,
                        &repo_dir,
                        desc.git_ref.as_deref(),
                        desc.sha.as_deref(),
                        false,
                        token,
                    )?;
                } else {
                    clone_into(
                        &url,
                        &repo_dir,
                        desc.git_ref.as_deref(),
                        desc.sha.as_deref(),
                        false,
                        token,
                    )?;
                }
                let plugin_dir = match desc.path.as_deref() {
                    Some(subpath) => {
                        let canonical_repo = std::fs::canonicalize(&repo_dir)?;
                        let resolved = resolve_contained_path(&canonical_repo, subpath)?;
                        let dst = stage_dir.join("plugin");
                        copy_tree(&resolved, &dst)?;
                        dst
                    }
                    None => repo_dir,
                };
                (
                    plugin_dir,
                    PluginSourceRecord::Marketplace {
                        marketplace: marketplace_name.to_owned(),
                        subpath: desc.path.clone(),
                        url: Some(url),
                        git_ref: desc.git_ref.clone(),
                        sha: desc.sha.clone(),
                    },
                )
            }
            "url" | "git-subdir" => {
                let raw_url = desc
                    .url
                    .as_deref()
                    .context("marketplace git source missing `url`")?;
                let url = resolve_git_url(raw_url).ok_or_else(|| {
                    anyhow::anyhow!("unsupported marketplace git URL `{raw_url}`")
                })?;
                let repo_dir = stage_dir.join("repo");
                if let Some(subpath) = desc.path.as_deref() {
                    clone_subdir_into(
                        &url,
                        subpath,
                        &repo_dir,
                        desc.git_ref.as_deref(),
                        desc.sha.as_deref(),
                        allow_file_protocol,
                        token,
                    )?;
                } else {
                    clone_into(
                        &url,
                        &repo_dir,
                        desc.git_ref.as_deref(),
                        desc.sha.as_deref(),
                        allow_file_protocol,
                        token,
                    )?;
                }
                let plugin_dir = match desc.path.as_deref() {
                    Some(subpath) => {
                        let canonical_repo = std::fs::canonicalize(&repo_dir)?;
                        let resolved = resolve_contained_path(&canonical_repo, subpath)?;
                        let dst = stage_dir.join("plugin");
                        copy_tree(&resolved, &dst)?;
                        dst
                    }
                    None => repo_dir,
                };
                (
                    plugin_dir,
                    PluginSourceRecord::Marketplace {
                        marketplace: marketplace_name.to_owned(),
                        subpath: desc.path.clone(),
                        url: Some(url),
                        git_ref: desc.git_ref.clone(),
                        sha: desc.sha.clone(),
                    },
                )
            }
            other => bail!("unsupported marketplace plugin source type `{other}`"),
        },
    };
    materialize_marketplace_manifest(&plugin_dir, entry)?;
    Ok((plugin_dir, source_record))
}

fn lookup_marketplace_entry<'a>(
    manifest: &'a MarketplaceManifest,
    marketplace: &str,
    plugin: &str,
) -> Result<&'a MarketplaceEntry> {
    if let Some(entry) = manifest.plugins.iter().find(|p| p.name == plugin) {
        return Ok(entry);
    }
    if let Some(mapped) = manifest.renames.get(plugin) {
        match mapped {
            Some(new_name) => {
                if let Some(entry) = manifest.plugins.iter().find(|p| p.name == *new_name) {
                    return Ok(entry);
                }
            }
            None => {
                bail!("Plugin `{plugin}` has been removed from marketplace `{marketplace}`");
            }
        }
    }
    bail!("Plugin `{plugin}` not found in marketplace `{marketplace}`")
}

pub(super) fn prepare_install(
    registry: &PluginRegistry,
    target: &str,
    token: &CancellationToken,
) -> Result<StagedInstall> {
    ensure!(
        !registry.plugins_dir.as_os_str().is_empty(),
        "plugin registry is unconfigured"
    );
    let tmp_root = ensure_tmp_root(&registry.plugins_dir)?;
    let staging = tempfile::tempdir_in(&tmp_root)?;

    let mut pending_marketplace = None;
    let (plugin_root, source, marketplace_name) = if let Some((plugin, mkt)) =
        target.split_once('@')
        && !target.starts_with("git@")
    {
        validate_plugin_name(plugin)?;
        validate_plugin_name(mkt)?;
        let (mkt_name, mkt_root, mkt_kind, manifest) =
            if let Some(record) = registry.data.marketplaces.get(mkt) {
                (
                    record.name.clone(),
                    record.path.clone(),
                    record.source_kind,
                    read_marketplace_manifest(&record.path)?,
                )
            } else if mkt == OFFICIAL_MARKETPLACE_NAME {
                let repo_dir = staging.path().join("official-mkt");
                let staged = stage_marketplace_source(OFFICIAL_MARKETPLACE_REPO, &repo_dir, token)?;
                let description = staged.manifest.effective_description().map(str::to_owned);
                let owner = staged.manifest.owner.as_ref().map(|o| o.name.clone());
                let kind = staged.source_kind;
                pending_marketplace = Some(PendingMarketplace {
                    name: staged.manifest.name.clone(),
                    source: staged.source_text,
                    source_kind: staged.source_kind,
                    url: staged.url,
                    description,
                    owner,
                    auto_update: true,
                    repo_dir: repo_dir.clone(),
                });
                (
                    staged.manifest.name.clone(),
                    repo_dir,
                    kind,
                    staged.manifest,
                )
            } else {
                bail!("Unknown marketplace `{mkt}`; run `/plugins marketplace add` first");
            };
        let entry = lookup_marketplace_entry(&manifest, &mkt_name, plugin)?;
        let (dir, src) = stage_from_marketplace_entry(
            &mkt_name,
            &mkt_root,
            mkt_kind,
            manifest.plugin_root(),
            entry,
            staging.path(),
            token,
        )?;
        (dir, src, Some(mkt_name))
    } else if Path::new(target).is_dir() {
        let local = std::fs::canonicalize(target)?;
        if local.join(".claude-plugin/plugin.json").is_file() {
            let dst = staging.path().join("plugin");
            copy_tree(&local, &dst)?;
            (dst, PluginSourceRecord::Local { path: local }, None)
        } else if local.join(".claude-plugin/marketplace.json").is_file() {
            let manifest = read_marketplace_manifest(&local)?;
            ensure!(
                manifest.plugins.len() == 1,
                "directory `{}` is a marketplace with {} plugins; add it as a marketplace and specify `<plugin>@{}`",
                target,
                manifest.plugins.len(),
                manifest.name
            );
            let entry = &manifest.plugins[0];
            let (dir, src) = stage_from_marketplace_entry(
                &manifest.name,
                &local,
                MarketplaceSourceKind::Local,
                manifest.plugin_root(),
                entry,
                staging.path(),
                token,
            )?;
            (dir, src, Some(manifest.name))
        } else {
            bail!(
                "directory `{}` does not contain .claude-plugin/plugin.json or marketplace.json",
                target
            );
        }
    } else if let Some((mkt_record, plugin_root_opt, entry)) =
        find_in_marketplaces(registry, target)?
    {
        let (dir, src) = stage_from_marketplace_entry(
            &mkt_record.name,
            &mkt_record.path,
            mkt_record.source_kind,
            plugin_root_opt.as_deref(),
            &entry,
            staging.path(),
            token,
        )?;
        (dir, src, Some(mkt_record.name.clone()))
    } else if let Some(git_url) = resolve_git_url(target) {
        let repo_dir = staging.path().join("repo");
        clone_into(&git_url, &repo_dir, None, None, true, token)?;
        if repo_dir.join(".claude-plugin/plugin.json").is_file() {
            (
                repo_dir,
                PluginSourceRecord::Git {
                    url: git_url,
                    git_ref: None,
                },
                None,
            )
        } else if repo_dir.join(".claude-plugin/marketplace.json").is_file() {
            let manifest = read_marketplace_manifest(&repo_dir)?;
            let entry = if manifest.plugins.len() == 1 {
                &manifest.plugins[0]
            } else {
                let repo_slug = target
                    .trim_end_matches(".git")
                    .rsplit('/')
                    .next()
                    .unwrap_or("");
                manifest
                    .plugins
                    .iter()
                    .find(|p| p.name == repo_slug)
                    .ok_or_else(|| {
                        let names: Vec<_> =
                            manifest.plugins.iter().map(|p| p.name.as_str()).collect();
                        anyhow::anyhow!(
                            "repository `{target}` is a marketplace ({}) containing: {}; run marketplace add and install `<plugin>@{}`",
                            manifest.name,
                            names.join(", "),
                            manifest.name
                        )
                    })?
            };
            let mkt_name = manifest.name.clone();
            let description = manifest.effective_description().map(str::to_owned);
            let owner = manifest.owner.as_ref().map(|o| o.name.clone());
            let source_kind = if looks_like_github_slug(target) {
                MarketplaceSourceKind::Github
            } else {
                MarketplaceSourceKind::Git
            };
            let (dir, src) = stage_from_marketplace_entry(
                &mkt_name,
                &repo_dir,
                source_kind,
                manifest.plugin_root(),
                entry,
                staging.path(),
                token,
            )?;
            pending_marketplace = Some(PendingMarketplace {
                name: mkt_name.clone(),
                source: target.to_owned(),
                source_kind,
                url: Some(git_url),
                description,
                owner,
                auto_update: mkt_name == OFFICIAL_MARKETPLACE_NAME,
                repo_dir,
            });
            (dir, src, Some(mkt_name))
        } else {
            bail!(
                "repository `{target}` does not contain .claude-plugin/plugin.json or marketplace.json"
            );
        }
    } else {
        bail!(
            "plugin `{target}` not found in registered marketplaces and is not a valid path or git repo"
        );
    };

    let loaded = inspect_plugin_dir(&plugin_root, marketplace_name, true)?;
    let display_root = installed_dir(&registry.plugins_dir).join(&loaded.name);
    let summary = summarize_plugin(&loaded, &display_root);
    Ok(StagedInstall {
        summary,
        staging_dir: staging,
        plugin_root,
        loaded,
        source,
        pending_marketplace,
    })
}

fn find_in_marketplaces<'a>(
    registry: &'a PluginRegistry,
    plugin_name: &str,
) -> Result<Option<(&'a MarketplaceRecord, Option<String>, MarketplaceEntry)>> {
    if validate_plugin_name(plugin_name).is_err() {
        return Ok(None);
    }
    let mut matches = Vec::new();
    for record in registry.data.marketplaces.values() {
        if let Ok(manifest) = read_marketplace_manifest(&record.path) {
            let root = manifest.plugin_root().map(str::to_owned);
            if let Ok(entry) = lookup_marketplace_entry(&manifest, &record.name, plugin_name) {
                matches.push((record, root, entry.clone()));
            }
        }
    }
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.into_iter().next()),
        _ => {
            let names: Vec<_> = matches
                .iter()
                .map(|(r, _, _)| format!("{plugin_name}@{}", r.name))
                .collect();
            bail!(
                "plugin `{plugin_name}` exists in multiple marketplaces; specify one of: {}",
                names.join(", ")
            );
        }
    }
}

pub(super) fn commit_install(
    registry: &mut PluginRegistry,
    staged: StagedInstall,
    token: &CancellationToken,
) -> Result<LoadedPlugin> {
    let StagedInstall {
        staging_dir,
        plugin_root,
        loaded,
        source,
        pending_marketplace,
        ..
    } = staged;
    let name = loaded.name.clone();
    let dest = installed_dir(&registry.plugins_dir).join(&name);

    update_registry(&registry.plugins_dir, token, |data| {
        if let Some(pending) = pending_marketplace {
            let mkt_dest = marketplaces_dir(&registry.plugins_dir).join(&pending.name);
            replace_dir(&pending.repo_dir, &mkt_dest)?;
            if pending.name == OFFICIAL_MARKETPLACE_NAME {
                data.official_marketplace_removed = false;
                data.official_marketplace_bootstrapped = true;
            }
            data.marketplaces.insert(
                pending.name.clone(),
                MarketplaceRecord {
                    name: pending.name,
                    source: pending.source,
                    source_kind: pending.source_kind,
                    url: pending.url,
                    path: mkt_dest,
                    description: pending.description,
                    owner: pending.owner,
                    auto_update: pending.auto_update,
                    updated_at_ms: now_ms(),
                    last_error: None,
                },
            );
        }
        replace_dir(&plugin_root, &dest)?;
        data.disabled_local_plugins.remove(&name);
        data.plugins.insert(
            name.clone(),
            PluginRecord {
                name: name.clone(),
                marketplace: loaded.marketplace.clone(),
                source,
                install_path: dest.clone(),
                version: loaded.version.clone(),
                enabled: true,
                installed_at_ms: now_ms(),
            },
        );
        Ok(())
    })?;
    drop(staging_dir);
    registry.reload()?;
    registry
        .entries
        .iter()
        .find(|entry| entry.name == name)
        .cloned()
        .context("installed plugin missing after reload")
}

pub(super) fn set_enabled(
    registry: &mut PluginRegistry,
    name: &str,
    enabled: bool,
    token: &CancellationToken,
) -> Result<()> {
    validate_plugin_name(name)?;
    ensure!(
        !registry.plugins_dir.as_os_str().is_empty(),
        "plugin registry is unconfigured"
    );
    registry.reload()?;
    let is_local = registry
        .plugin(name)
        .is_some_and(|entry| entry.origin == PluginOrigin::LocalDirectory);
    update_registry(&registry.plugins_dir, token, |data| {
        if let Some(record) = data.plugins.get_mut(name) {
            record.enabled = enabled;
        } else if is_local {
            if enabled {
                data.disabled_local_plugins.remove(name);
            } else {
                data.disabled_local_plugins.insert(name.to_owned());
            }
        } else {
            bail!("Unknown plugin: {name}");
        }
        Ok(())
    })?;
    registry.reload()?;
    Ok(())
}

pub(super) fn uninstall(
    registry: &mut PluginRegistry,
    name: &str,
    token: &CancellationToken,
) -> Result<()> {
    validate_plugin_name(name)?;
    ensure!(
        !registry.plugins_dir.as_os_str().is_empty(),
        "plugin registry is unconfigured"
    );
    registry.reload()?;
    let is_local = registry
        .plugin(name)
        .is_some_and(|entry| entry.origin == PluginOrigin::LocalDirectory);
    let mut removed_path = None;
    update_registry(&registry.plugins_dir, token, |data| {
        if let Some(record) = data.plugins.remove(name) {
            removed_path = Some(record.install_path);
            Ok(())
        } else if is_local {
            bail!(
                "Plugin `{name}` is a local directory in `{}`; remove it from disk or disable it instead",
                registry.plugins_dir.display()
            );
        } else {
            bail!("Unknown plugin: {name}");
        }
    })?;
    if let Some(path) = removed_path
        && path.exists()
    {
        std::fs::remove_dir_all(&path).with_context(|| format!("removing {}", path.display()))?;
    }
    registry.reload()?;
    Ok(())
}

pub(super) fn update(
    registry: &mut PluginRegistry,
    name: Option<&str>,
    token: &CancellationToken,
) -> Result<Vec<String>> {
    ensure!(
        !registry.plugins_dir.as_os_str().is_empty(),
        "plugin registry is unconfigured"
    );
    registry.reload()?;
    let records: Vec<PluginRecord> = match name {
        Some(name) => {
            if let Some(record) = registry.data.plugins.get(name).cloned() {
                vec![record]
            } else if registry
                .plugin(name)
                .is_some_and(|entry| entry.origin == PluginOrigin::LocalDirectory)
            {
                bail!(
                    "Plugin `{name}` is a local directory in `{}`; update it directly on disk",
                    registry.plugins_dir.display()
                );
            } else {
                bail!("Unknown plugin: {name}");
            }
        }
        None => registry.data.plugins.values().cloned().collect(),
    };
    let mut updated = Vec::new();
    for record in records {
        cancellation::check(token)?;
        let was_enabled = record.enabled;
        let tmp_root = ensure_tmp_root(&registry.plugins_dir)?;
        let staging = tempfile::tempdir_in(&tmp_root)?;
        let (plugin_dir, next_source) = match &record.source {
            PluginSourceRecord::Local { path } => {
                ensure!(
                    path.is_dir(),
                    "local plugin source `{}` no longer exists",
                    path.display()
                );
                let dst = staging.path().join("plugin");
                copy_tree(path, &dst)?;
                (dst, PluginSourceRecord::Local { path: path.clone() })
            }
            PluginSourceRecord::Git { url, git_ref } => {
                let dst = staging.path().join("repo");
                clone_into(url, &dst, git_ref.as_deref(), None, true, token)?;
                (
                    dst,
                    PluginSourceRecord::Git {
                        url: url.clone(),
                        git_ref: git_ref.clone(),
                    },
                )
            }
            PluginSourceRecord::Marketplace { marketplace, .. } => {
                let mkt_names = marketplace_update(registry, Some(marketplace), token)?;
                let _ = mkt_names;
                let mkt = registry
                    .data
                    .marketplaces
                    .get(marketplace)
                    .ok_or_else(|| anyhow::anyhow!("Marketplace `{marketplace}` not found"))?;
                let manifest = read_marketplace_manifest(&mkt.path)?;
                let entry = lookup_marketplace_entry(&manifest, marketplace, &record.name)?;
                stage_from_marketplace_entry(
                    &mkt.name,
                    &mkt.path,
                    mkt.source_kind,
                    manifest.plugin_root(),
                    entry,
                    staging.path(),
                    token,
                )?
            }
        };
        let loaded = inspect_plugin_dir(&plugin_dir, record.marketplace.clone(), was_enabled)?;
        ensure!(
            loaded.name == record.name,
            "updated plugin manifest name `{}` does not match `{}`",
            loaded.name,
            record.name
        );
        update_registry(&registry.plugins_dir, token, |data| {
            replace_dir(&plugin_dir, &record.install_path)?;
            if let Some(entry) = data.plugins.get_mut(&record.name) {
                entry.source = next_source;
                entry.version = loaded.version.clone();
                entry.enabled = was_enabled;
                entry.installed_at_ms = now_ms();
            }
            Ok(())
        })?;
        updated.push(record.name);
    }
    registry.reload()?;
    Ok(updated)
}
