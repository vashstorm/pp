//! Synchronous plugin & marketplace installer: local copy, shallow git clone,
//! staging summary, and atomic directory swap.

use anyhow::{Context, Result, bail, ensure};
use pp_core::cancellation::{self, CancellationToken, Cancelled};
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use std::{
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use super::{
    LoadedPlugin, PluginInstallSummary, PluginOrigin, PluginRegistry,
    manifest::{
        MarketplaceEntry, MarketplaceSource, inspect_plugin_dir, read_marketplace_manifest,
        resolve_contained_path, summarize_plugin, validate_plugin_name,
    },
    store::{
        MarketplaceRecord, PluginRecord, PluginSourceRecord, installed_dir, marketplaces_dir,
        now_ms, plugins_root, update_registry,
    },
};

const GIT_TIMEOUT: Duration = Duration::from_secs(120);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Prepared plugin install in a temporary directory awaiting confirmation and atomic commit.
pub struct StagedInstall {
    pub summary: PluginInstallSummary,
    pub(super) staging_dir: tempfile::TempDir,
    pub(super) plugin_root: PathBuf,
    pub(super) loaded: LoadedPlugin,
    pub(super) source: PluginSourceRecord,
    pub(super) pending_marketplace: Option<(String, String, Option<String>, PathBuf)>,
}

struct ChildGuard {
    child: Option<Child>,
    group: u32,
}

impl ChildGuard {
    fn reap(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if let Some(pid) = Pid::from_raw(self.group as i32)
            && test_kill_process_group(pid).is_ok()
        {
            let _ = kill_process_group(pid, Signal::TERM);
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(POLL_INTERVAL);
            }
            let _ = kill_process_group(pid, Signal::KILL);
        }
        let _ = child.wait();
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.reap();
    }
}

fn run_git(args: &[&str], cwd: Option<&Path>, token: &CancellationToken) -> Result<String> {
    cancellation::check(token)?;
    let mut cmd = Command::new("git");
    cmd.args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let child = cmd.spawn().context("spawning git")?;
    let group = child.id();
    let mut guard = ChildGuard {
        child: Some(child),
        group,
    };
    let deadline = Instant::now() + GIT_TIMEOUT;
    loop {
        if token.is_cancelled() {
            guard.reap();
            return Err(Cancelled.into());
        }
        let child = guard.child.as_mut().expect("child held by guard");
        match child.try_wait().context("polling git process")? {
            Some(_) => {
                let mut child = guard.child.take().expect("child present");
                let mut stdout = String::new();
                let mut stderr = String::new();
                if let Some(mut out) = child.stdout.take() {
                    let _ = out.read_to_string(&mut stdout);
                }
                if let Some(mut err) = child.stderr.take() {
                    let _ = err.read_to_string(&mut stderr);
                }
                let status = child.wait().context("waiting on git process")?;
                if !status.success() {
                    let msg = stderr.trim();
                    if msg.is_empty() {
                        bail!("git command failed with status {status}");
                    }
                    bail!("git command failed: {}", bounded_message(msg));
                }
                return Ok(stdout);
            }
            None if Instant::now() >= deadline => {
                guard.reap();
                bail!("git command timed out after {}s", GIT_TIMEOUT.as_secs());
            }
            None => thread::sleep(POLL_INTERVAL),
        }
    }
}

fn bounded_message(text: &str) -> String {
    let redacted = pp_core::logging::diagnostic_text(text);
    let clean = pp_core::text::display_text(&redacted);
    let trimmed = clean.trim();
    if trimmed.chars().count() <= 400 {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(400).collect();
    out.push_str("...");
    out
}

fn looks_like_github_slug(spec: &str) -> bool {
    let Some((owner, repo)) = spec.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && !repo.is_empty()
        && !repo.contains('/')
        && !spec.contains(':')
        && !spec.starts_with('.')
        && validate_plugin_name(owner).is_ok()
        && validate_plugin_name(repo.trim_end_matches(".git")).is_ok()
}

fn looks_like_git_url(spec: &str) -> bool {
    spec.starts_with("https://")
        || spec.starts_with("http://")
        || spec.starts_with("ssh://")
        || spec.starts_with("git@")
        || spec.starts_with("git://")
        || spec.starts_with("file://")
}

fn resolve_git_url(spec: &str) -> Option<String> {
    if looks_like_git_url(spec) {
        Some(spec.to_owned())
    } else if looks_like_github_slug(spec) {
        let slug = spec.trim_end_matches(".git");
        Some(format!("https://github.com/{slug}.git"))
    } else {
        None
    }
}

/// Safely copies a plugin or marketplace directory tree, skipping `.git` and rejecting symlink escapes.
pub(crate) fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    let canonical_root =
        fs::canonicalize(src).with_context(|| format!("accessing source {}", src.display()))?;
    ensure!(
        canonical_root.is_dir(),
        "source `{}` is not a directory",
        src.display()
    );
    copy_tree_inner(&canonical_root, &canonical_root, dst)
}

fn copy_tree_inner(root: &Path, current: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst).with_context(|| format!("creating {}", dst.display()))?;
    for entry in fs::read_dir(current).with_context(|| format!("reading {}", current.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = fs::symlink_metadata(&src_path)?;
        let resolved = if meta.file_type().is_symlink() {
            let target = fs::canonicalize(&src_path)
                .with_context(|| format!("resolving symlink {}", src_path.display()))?;
            ensure!(
                target.starts_with(root),
                "symlink `{}` points outside the plugin directory",
                src_path.display()
            );
            target
        } else {
            src_path
        };
        let target_meta = fs::metadata(&resolved)?;
        if target_meta.is_dir() {
            copy_tree_inner(root, &resolved, &dst_path)?;
        } else if target_meta.is_file() {
            fs::copy(&resolved, &dst_path)
                .with_context(|| format!("copying {}", resolved.display()))?;
            let mode = target_meta.permissions().mode() & 0o777;
            // Preserve executable bit while keeping files private/user-writable.
            let sanitized_mode = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
            fs::set_permissions(&dst_path, fs::Permissions::from_mode(sanitized_mode))?;
        }
    }
    Ok(())
}

/// Replaces `dst` directory atomically within its parent filesystem.
fn replace_dir(staged: &Path, dst: &Path) -> Result<()> {
    let parent = dst.parent().context("invalid destination directory")?;
    fs::create_dir_all(parent)?;
    let tmp_dest = tempfile::Builder::new()
        .prefix(".stage-")
        .tempdir_in(parent)
        .context("creating staging target")?;
    let staged_copy = tmp_dest.path().join("pkg");
    copy_tree(staged, &staged_copy)?;

    let backup = if dst.exists() {
        let backup_dir = tempfile::Builder::new()
            .prefix(".old-")
            .tempdir_in(parent)?;
        let backup_path = backup_dir.path().join("pkg");
        fs::rename(dst, &backup_path).context("moving previous installation aside")?;
        Some((backup_dir, backup_path))
    } else {
        None
    };

    if let Err(error) = fs::rename(&staged_copy, dst) {
        if let Some((_dir, backup_path)) = backup {
            let _ = fs::rename(&backup_path, dst);
        }
        return Err(error).context("activating installed plugin directory");
    }
    Ok(())
}

fn ensure_tmp_root(plugins_dir: &Path) -> Result<PathBuf> {
    let dir = plugins_root(plugins_dir).join("tmp");
    fs::create_dir_all(&dir).context("creating plugins tmp directory")?;
    Ok(dir)
}

fn clone_into(
    url: &str,
    dest: &Path,
    git_ref: Option<&str>,
    sha: Option<&str>,
    token: &CancellationToken,
) -> Result<()> {
    let dest_str = dest.to_str().context("non-UTF-8 staging path")?;
    if let Some(sha) = sha {
        run_git(&["clone", "--no-checkout", url, dest_str], None, token)?;
        run_git(&["checkout", sha], Some(dest), token)?;
    } else if let Some(git_ref) = git_ref {
        run_git(
            &["clone", "--depth", "1", "--branch", git_ref, url, dest_str],
            None,
            token,
        )?;
    } else {
        run_git(&["clone", "--depth", "1", url, dest_str], None, token)?;
    }
    Ok(())
}

pub(super) fn marketplace_add(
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

    let local_path = Path::new(spec);
    let url = if local_path.is_dir() {
        copy_tree(local_path, &stage_repo)?;
        None
    } else if let Some(git_url) = resolve_git_url(spec) {
        clone_into(&git_url, &stage_repo, None, None, token)?;
        Some(git_url)
    } else {
        bail!(
            "invalid marketplace source `{spec}`: expected local directory, owner/repo, or git URL"
        );
    };

    let manifest = read_marketplace_manifest(&stage_repo)?;
    let name = manifest.name.clone();
    let dest = marketplaces_dir(&registry.plugins_dir).join(&name);
    let source_text = if local_path.is_dir() {
        fs::canonicalize(local_path)?.to_string_lossy().into_owned()
    } else {
        spec.to_owned()
    };

    update_registry(&registry.plugins_dir, token, |data| {
        replace_dir(&stage_repo, &dest)?;
        data.marketplaces.insert(
            name.clone(),
            MarketplaceRecord {
                name: name.clone(),
                source: source_text,
                url,
                path: dest.clone(),
                updated_at_ms: now_ms(),
            },
        );
        Ok(())
    })?;
    registry.reload()?;
    Ok(name)
}

pub(super) fn marketplace_remove(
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

pub(super) fn marketplace_update(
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
    for record in targets {
        cancellation::check(token)?;
        let tmp_root = ensure_tmp_root(&registry.plugins_dir)?;
        let stage = tempfile::tempdir_in(&tmp_root)?;
        let stage_repo = stage.path().join("repo");
        if let Some(url) = &record.url {
            clone_into(url, &stage_repo, None, None, token)?;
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
        let manifest = read_marketplace_manifest(&stage_repo)?;
        ensure!(
            manifest.name == record.name,
            "marketplace manifest name `{}` changed from `{}`",
            manifest.name,
            record.name
        );
        update_registry(&registry.plugins_dir, token, |data| {
            replace_dir(&stage_repo, &record.path)?;
            if let Some(entry) = data.marketplaces.get_mut(&record.name) {
                entry.updated_at_ms = now_ms();
            }
            Ok(())
        })?;
        updated.push(record.name);
    }
    registry.reload()?;
    Ok(updated)
}

fn stage_from_marketplace_entry(
    marketplace_name: &str,
    marketplace_root: &Path,
    entry: &MarketplaceEntry,
    stage_dir: &Path,
    token: &CancellationToken,
) -> Result<(PathBuf, PluginSourceRecord)> {
    let canonical_mkt = fs::canonicalize(marketplace_root)
        .with_context(|| format!("accessing marketplace {}", marketplace_root.display()))?;
    match &entry.source {
        MarketplaceSource::RelativePath(rel) => {
            let src = resolve_contained_path(&canonical_mkt, rel)?;
            ensure!(
                src.is_dir(),
                "marketplace plugin path `{rel}` does not exist"
            );
            let dst = stage_dir.join("plugin");
            copy_tree(&src, &dst)?;
            Ok((
                dst,
                PluginSourceRecord::Marketplace {
                    marketplace: marketplace_name.to_owned(),
                    subpath: Some(rel.clone()),
                    url: None,
                    git_ref: None,
                    sha: None,
                },
            ))
        }
        MarketplaceSource::Descriptor(desc) => match desc.source.as_str() {
            "github" => {
                let repo = desc
                    .repo
                    .as_deref()
                    .context("marketplace github source missing `repo`")?;
                let url = resolve_git_url(repo)
                    .ok_or_else(|| anyhow::anyhow!("invalid github repo `{repo}`"))?;
                let repo_dir = stage_dir.join("repo");
                clone_into(
                    &url,
                    &repo_dir,
                    desc.git_ref.as_deref(),
                    desc.sha.as_deref(),
                    token,
                )?;
                let plugin_dir = match desc.path.as_deref() {
                    Some(subpath) => {
                        let canonical_repo = fs::canonicalize(&repo_dir)?;
                        let resolved = resolve_contained_path(&canonical_repo, subpath)?;
                        let dst = stage_dir.join("plugin");
                        copy_tree(&resolved, &dst)?;
                        dst
                    }
                    None => repo_dir,
                };
                Ok((
                    plugin_dir,
                    PluginSourceRecord::Marketplace {
                        marketplace: marketplace_name.to_owned(),
                        subpath: desc.path.clone(),
                        url: Some(url),
                        git_ref: desc.git_ref.clone(),
                        sha: desc.sha.clone(),
                    },
                ))
            }
            "url" | "git-subdir" => {
                let url = desc
                    .url
                    .as_deref()
                    .context("marketplace git source missing `url`")?;
                ensure!(
                    looks_like_git_url(url),
                    "unsupported marketplace git URL `{url}`"
                );
                let repo_dir = stage_dir.join("repo");
                clone_into(
                    url,
                    &repo_dir,
                    desc.git_ref.as_deref(),
                    desc.sha.as_deref(),
                    token,
                )?;
                let plugin_dir = match desc.path.as_deref() {
                    Some(subpath) => {
                        let canonical_repo = fs::canonicalize(&repo_dir)?;
                        let resolved = resolve_contained_path(&canonical_repo, subpath)?;
                        let dst = stage_dir.join("plugin");
                        copy_tree(&resolved, &dst)?;
                        dst
                    }
                    None => repo_dir,
                };
                Ok((
                    plugin_dir,
                    PluginSourceRecord::Marketplace {
                        marketplace: marketplace_name.to_owned(),
                        subpath: desc.path.clone(),
                        url: Some(url.to_owned()),
                        git_ref: desc.git_ref.clone(),
                        sha: desc.sha.clone(),
                    },
                ))
            }
            other => bail!("unsupported marketplace plugin source type `{other}`"),
        },
    }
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
        let record = registry.data.marketplaces.get(mkt).ok_or_else(|| {
            anyhow::anyhow!("Unknown marketplace `{mkt}`; run `/plugins marketplace add` first")
        })?;
        let manifest = read_marketplace_manifest(&record.path)?;
        let entry = manifest
            .plugins
            .iter()
            .find(|p| p.name == plugin)
            .ok_or_else(|| anyhow::anyhow!("Plugin `{plugin}` not found in marketplace `{mkt}`"))?;
        let (dir, src) =
            stage_from_marketplace_entry(&record.name, &record.path, entry, staging.path(), token)?;
        (dir, src, Some(record.name.clone()))
    } else if Path::new(target).is_dir() {
        let local = fs::canonicalize(target)?;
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
            let (dir, src) =
                stage_from_marketplace_entry(&manifest.name, &local, entry, staging.path(), token)?;
            (dir, src, Some(manifest.name))
        } else {
            bail!(
                "directory `{}` does not contain .claude-plugin/plugin.json or marketplace.json",
                target
            );
        }
    } else if let Some((mkt_record, entry)) = find_in_marketplaces(registry, target)? {
        let (dir, src) = stage_from_marketplace_entry(
            &mkt_record.name,
            &mkt_record.path,
            &entry,
            staging.path(),
            token,
        )?;
        (dir, src, Some(mkt_record.name.clone()))
    } else if let Some(git_url) = resolve_git_url(target) {
        let repo_dir = staging.path().join("repo");
        clone_into(&git_url, &repo_dir, None, None, token)?;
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
            let (dir, src) =
                stage_from_marketplace_entry(&mkt_name, &repo_dir, entry, staging.path(), token)?;
            pending_marketplace =
                Some((mkt_name.clone(), target.to_owned(), Some(git_url), repo_dir));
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
) -> Result<Option<(&'a MarketplaceRecord, MarketplaceEntry)>> {
    if validate_plugin_name(plugin_name).is_err() {
        return Ok(None);
    }
    let mut matches = Vec::new();
    for record in registry.data.marketplaces.values() {
        if let Ok(manifest) = read_marketplace_manifest(&record.path)
            && let Some(entry) = manifest.plugins.into_iter().find(|p| p.name == plugin_name)
        {
            matches.push((record, entry));
        }
    }
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.into_iter().next()),
        _ => {
            let names: Vec<_> = matches
                .iter()
                .map(|(r, _)| format!("{plugin_name}@{}", r.name))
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
        if let Some((mkt_name, mkt_source, mkt_url, mkt_repo)) = pending_marketplace {
            let mkt_dest = marketplaces_dir(&registry.plugins_dir).join(&mkt_name);
            replace_dir(&mkt_repo, &mkt_dest)?;
            data.marketplaces.insert(
                mkt_name.clone(),
                MarketplaceRecord {
                    name: mkt_name,
                    source: mkt_source,
                    url: mkt_url,
                    path: mkt_dest,
                    updated_at_ms: now_ms(),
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
        fs::remove_dir_all(&path).with_context(|| format!("removing {}", path.display()))?;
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
                clone_into(url, &dst, git_ref.as_deref(), None, token)?;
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
                let entry = manifest
                    .plugins
                    .iter()
                    .find(|p| p.name == record.name)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "Plugin `{}` no longer exists in marketplace `{marketplace}`",
                            record.name
                        )
                    })?;
                stage_from_marketplace_entry(&mkt.name, &mkt.path, entry, staging.path(), token)?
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
