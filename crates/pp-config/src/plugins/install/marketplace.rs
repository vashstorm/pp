use anyhow::{Context, Result, bail, ensure};
use pp_core::cancellation::{self, CancellationToken, Cancelled};
use std::{fs, path::Path};

use super::super::{
    PluginRegistry,
    manifest::{
        MarketplaceManifest, parse_marketplace_manifest_str, read_marketplace_manifest,
        validate_plugin_name,
    },
    remote,
    store::{
        InstallCountsCache, MarketplaceRecord, MarketplaceSourceKind, marketplaces_dir, now_ms,
        read_install_counts_cache, update_registry, write_install_counts_cache,
    },
};
use super::{
    OFFICIAL_MARKETPLACE_NAME, OFFICIAL_MARKETPLACE_REPO,
    fs::{copy_tree, ensure_tmp_root, replace_dir},
    git::{bounded_message, clone_into, looks_like_github_slug, resolve_git_url},
};

const INSTALL_COUNTS_TTL_MS: u64 = 24 * 60 * 60 * 1000;

pub(super) struct StagedMarketplace {
    pub(super) manifest: MarketplaceManifest,
    pub(super) source_text: String,
    pub(super) source_kind: MarketplaceSourceKind,
    pub(super) url: Option<String>,
}

fn is_http_url(spec: &str) -> bool {
    spec.starts_with("https://") || spec.starts_with("http://")
}

fn looks_like_json_url(spec: &str) -> bool {
    if !is_http_url(spec) {
        return false;
    }
    let path_part = spec.split(['?', '#']).next().unwrap_or(spec);
    path_part.ends_with(".json")
}

fn stage_json_marketplace(stage_repo: &Path, json_text: &str) -> Result<MarketplaceManifest> {
    let manifest = parse_marketplace_manifest_str(json_text)?;
    let manifest_dir = stage_repo.join(".claude-plugin");
    fs::create_dir_all(&manifest_dir)
        .with_context(|| format!("creating {}", manifest_dir.display()))?;
    fs::write(manifest_dir.join("marketplace.json"), json_text)
        .context("writing staged marketplace.json")?;
    Ok(manifest)
}

pub(super) fn stage_marketplace_source(
    spec: &str,
    stage_repo: &Path,
    token: &CancellationToken,
) -> Result<StagedMarketplace> {
    let local_path = Path::new(spec);
    if local_path.is_dir() {
        copy_tree(local_path, stage_repo)?;
        let manifest = read_marketplace_manifest(stage_repo)?;
        return Ok(StagedMarketplace {
            manifest,
            source_text: fs::canonicalize(local_path)?.to_string_lossy().into_owned(),
            source_kind: MarketplaceSourceKind::Local,
            url: None,
        });
    }
    if local_path.is_file() {
        let text = fs::read_to_string(local_path)
            .with_context(|| format!("reading {}", local_path.display()))?;
        let manifest = stage_json_marketplace(stage_repo, &text)?;
        return Ok(StagedMarketplace {
            manifest,
            source_text: fs::canonicalize(local_path)?.to_string_lossy().into_owned(),
            source_kind: MarketplaceSourceKind::Local,
            url: None,
        });
    }
    if looks_like_json_url(spec) {
        let text = remote::fetch_marketplace_json(spec, token)?;
        let manifest = stage_json_marketplace(stage_repo, &text)?;
        return Ok(StagedMarketplace {
            manifest,
            source_text: spec.to_owned(),
            source_kind: MarketplaceSourceKind::Url,
            url: Some(spec.to_owned()),
        });
    }
    if looks_like_github_slug(spec) {
        let git_url = resolve_git_url(spec).expect("valid github slug");
        clone_into(&git_url, stage_repo, None, None, false, token)?;
        let manifest = read_marketplace_manifest(stage_repo)?;
        return Ok(StagedMarketplace {
            manifest,
            source_text: spec.to_owned(),
            source_kind: MarketplaceSourceKind::Github,
            url: Some(git_url),
        });
    }
    if let Some(git_url) = resolve_git_url(spec) {
        let allow_file = git_url.starts_with("file://");
        match clone_into(&git_url, stage_repo, None, None, allow_file, token) {
            Ok(()) => {
                let manifest = read_marketplace_manifest(stage_repo)?;
                return Ok(StagedMarketplace {
                    manifest,
                    source_text: spec.to_owned(),
                    source_kind: MarketplaceSourceKind::Git,
                    url: Some(git_url),
                });
            }
            Err(clone_err) => {
                cancellation::check(token)?;
                if is_http_url(spec)
                    && !spec.ends_with(".git")
                    && let Ok(text) = remote::fetch_marketplace_json(spec, token)
                    && let Ok(manifest) = stage_json_marketplace(stage_repo, &text)
                {
                    return Ok(StagedMarketplace {
                        manifest,
                        source_text: spec.to_owned(),
                        source_kind: MarketplaceSourceKind::Url,
                        url: Some(spec.to_owned()),
                    });
                }
                return Err(clone_err);
            }
        }
    }
    bail!(
        "invalid marketplace source `{spec}`: expected local directory, marketplace.json path/URL, owner/repo, or git URL"
    );
}

pub(in crate::plugins) fn marketplace_add(
    registry: &mut PluginRegistry,
    spec: &str,
    token: &CancellationToken,
) -> Result<String> {
    ensure!(
        !registry.plugins_dir.as_os_str().is_empty(),
        "plugin registry is unconfigured"
    );
    let tmp_root = ensure_tmp_root(&registry.plugins_dir)?;
    let stage = tempfile::tempdir_in(&tmp_root)?;
    let stage_repo = stage.path().join("repo");

    let staged = stage_marketplace_source(spec, &stage_repo, token)?;
    let name = staged.manifest.name.clone();
    let description = staged.manifest.effective_description().map(str::to_owned);
    let owner = staged.manifest.owner.as_ref().map(|o| o.name.clone());
    let dest = marketplaces_dir(&registry.plugins_dir).join(&name);

    update_registry(&registry.plugins_dir, token, |data| {
        replace_dir(&stage_repo, &dest)?;
        let auto_update = data
            .marketplaces
            .get(&name)
            .map_or(name == OFFICIAL_MARKETPLACE_NAME, |prev| prev.auto_update);
        if name == OFFICIAL_MARKETPLACE_NAME {
            data.official_marketplace_removed = false;
            data.official_marketplace_bootstrapped = true;
        }
        data.marketplaces.insert(
            name.clone(),
            MarketplaceRecord {
                name: name.clone(),
                source: staged.source_text,
                source_kind: staged.source_kind,
                url: staged.url,
                path: dest.clone(),
                description,
                owner,
                auto_update,
                updated_at_ms: now_ms(),
                last_error: None,
            },
        );
        Ok(())
    })?;
    registry.reload()?;
    Ok(name)
}

pub(in crate::plugins) fn marketplace_remove(
    registry: &mut PluginRegistry,
    name: &str,
    token: &CancellationToken,
) -> Result<()> {
    validate_plugin_name(name)?;
    let mut removed_path = None;
    update_registry(&registry.plugins_dir, token, |data| {
        let record = data
            .marketplaces
            .remove(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown marketplace: {name}"))?;
        if name == OFFICIAL_MARKETPLACE_NAME {
            data.official_marketplace_removed = true;
        }
        removed_path = Some(record.path);
        Ok(())
    })?;
    if let Some(path) = removed_path
        && path.exists()
    {
        fs::remove_dir_all(&path).with_context(|| format!("removing {}", path.display()))?;
    }
    registry.reload()?;
    Ok(())
}

pub(in crate::plugins) fn marketplace_set_auto_update(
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
    update_registry(&registry.plugins_dir, token, |data| {
        let record = data
            .marketplaces
            .get_mut(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown marketplace: {name}"))?;
        record.auto_update = enabled;
        Ok(())
    })?;
    registry.reload()?;
    Ok(())
}

fn update_single_marketplace(
    plugins_dir: &Path,
    record: &MarketplaceRecord,
    token: &CancellationToken,
) -> Result<()> {
    let tmp_root = ensure_tmp_root(plugins_dir)?;
    let stage = tempfile::tempdir_in(&tmp_root)?;
    let stage_repo = stage.path().join("repo");
    let manifest = match record.source_kind {
        MarketplaceSourceKind::Url => {
            let url = record
                .url
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("marketplace `{}` missing URL", record.name))?;
            let text = remote::fetch_marketplace_json(url, token)?;
            stage_json_marketplace(&stage_repo, &text)?
        }
        MarketplaceSourceKind::Local => {
            let local = Path::new(&record.source);
            if local.is_dir() {
                copy_tree(local, &stage_repo)?;
                read_marketplace_manifest(&stage_repo)?
            } else if local.is_file() {
                let text = fs::read_to_string(local)
                    .with_context(|| format!("reading {}", local.display()))?;
                stage_json_marketplace(&stage_repo, &text)?
            } else {
                bail!(
                    "local marketplace `{}` no longer exists at {}",
                    record.name,
                    local.display()
                );
            }
        }
        MarketplaceSourceKind::Git | MarketplaceSourceKind::Github => {
            if let Some(url) = &record.url {
                let allow_file =
                    record.source_kind == MarketplaceSourceKind::Git && url.starts_with("file://");
                clone_into(url, &stage_repo, None, None, allow_file, token)?;
            } else {
                let local = Path::new(&record.source);
                ensure!(
                    local.is_dir(),
                    "local marketplace `{}` no longer exists at {}",
                    record.name,
                    local.display()
                );
                copy_tree(local, &stage_repo)?;
            }
            read_marketplace_manifest(&stage_repo)?
        }
    };
    ensure!(
        manifest.name == record.name,
        "marketplace manifest name `{}` changed from `{}`",
        manifest.name,
        record.name
    );
    let description = manifest.effective_description().map(str::to_owned);
    let owner = manifest.owner.as_ref().map(|o| o.name.clone());
    update_registry(plugins_dir, token, |data| {
        replace_dir(&stage_repo, &record.path)?;
        if let Some(entry) = data.marketplaces.get_mut(&record.name) {
            entry.description = description;
            entry.owner = owner;
            entry.updated_at_ms = now_ms();
            entry.last_error = None;
        }
        Ok(())
    })?;
    Ok(())
}

pub(in crate::plugins) fn marketplace_update(
    registry: &mut PluginRegistry,
    name: Option<&str>,
    token: &CancellationToken,
) -> Result<Vec<String>> {
    ensure!(
        !registry.plugins_dir.as_os_str().is_empty(),
        "plugin registry is unconfigured"
    );
    registry.reload()?;
    let targets: Vec<MarketplaceRecord> = match name {
        Some(name) => vec![
            registry
                .data
                .marketplaces
                .get(name)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("Unknown marketplace: {name}"))?,
        ],
        None => registry.data.marketplaces.values().cloned().collect(),
    };
    let mut updated = Vec::new();
    let mut errors = Vec::new();
    for record in targets {
        cancellation::check(token)?;
        match update_single_marketplace(&registry.plugins_dir, &record, token) {
            Ok(()) => updated.push(record.name),
            Err(error) => {
                if error.is::<Cancelled>() {
                    return Err(error);
                }
                let msg = bounded_message(&format!("{error:#}"));
                let _ = update_registry(&registry.plugins_dir, token, |data| {
                    if let Some(entry) = data.marketplaces.get_mut(&record.name) {
                        entry.last_error = Some(msg.clone());
                    }
                    Ok(())
                });
                errors.push(format!("{}: {msg}", record.name));
            }
        }
    }
    if registry
        .data
        .marketplaces
        .contains_key(OFFICIAL_MARKETPLACE_NAME)
        && (name.is_none() || name == Some(OFFICIAL_MARKETPLACE_NAME))
    {
        let _ = refresh_install_counts(registry, true, None, token);
    }
    registry.reload()?;
    if !errors.is_empty() {
        bail!("failed to update marketplace(s): {}", errors.join("; "));
    }
    Ok(updated)
}

pub(in crate::plugins) fn refresh_install_counts(
    registry: &mut PluginRegistry,
    force: bool,
    endpoint_override: Option<&str>,
    token: &CancellationToken,
) -> Result<bool> {
    if registry.plugins_dir.as_os_str().is_empty() {
        return Ok(false);
    }
    let existing = read_install_counts_cache(&registry.plugins_dir);
    let now = now_ms();
    if !force
        && !existing.counts.is_empty()
        && now.saturating_sub(existing.fetched_at_ms) < INSTALL_COUNTS_TTL_MS
    {
        return Ok(false);
    }
    let counts = remote::fetch_install_counts(endpoint_override, token)?;
    let cache = InstallCountsCache {
        version: 1,
        fetched_at_ms: now,
        counts,
    };
    write_install_counts_cache(&registry.plugins_dir, &cache)?;
    registry.reload()?;
    Ok(true)
}

pub(in crate::plugins) fn sync_official_marketplace(
    registry: &mut PluginRegistry,
    force: bool,
    token: &CancellationToken,
) -> Result<bool> {
    ensure!(
        !registry.plugins_dir.as_os_str().is_empty(),
        "plugin registry is unconfigured"
    );
    registry.reload()?;
    if !force && !registry.needs_official_bootstrap() {
        let _ = refresh_install_counts(registry, false, None, token);
        return Ok(false);
    }
    if registry
        .data
        .marketplaces
        .contains_key(OFFICIAL_MARKETPLACE_NAME)
    {
        marketplace_update(registry, Some(OFFICIAL_MARKETPLACE_NAME), token)?;
    } else {
        marketplace_add(registry, OFFICIAL_MARKETPLACE_REPO, token)?;
    }
    let _ = refresh_install_counts(registry, force, None, token);
    Ok(true)
}
