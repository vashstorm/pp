//! Synchronous plugin & marketplace installer: local copy, shallow git clone,
//! staging summary, and atomic directory swap.

use anyhow::{Context, Result, bail, ensure};
use pp_core::cancellation::{self, CancellationToken, Cancelled};
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use super::{
    LoadedPlugin, PluginInstallSummary, PluginOrigin, PluginRegistry,
    manifest::{
        MarketplaceEntry, MarketplaceManifest, MarketplaceSource, inspect_plugin_dir,
        materialize_marketplace_manifest, parse_marketplace_manifest_str,
        read_marketplace_manifest, resolve_contained_path, summarize_plugin, validate_plugin_name,
    },
    remote,
    store::{
        InstallCountsCache, MarketplaceRecord, MarketplaceSourceKind, PluginRecord,
        PluginSourceRecord, installed_dir, marketplaces_dir, now_ms, plugins_root,
        read_install_counts_cache, update_registry, write_install_counts_cache,
    },
};

pub const OFFICIAL_MARKETPLACE_NAME: &str = "claude-plugins-official";
pub const OFFICIAL_MARKETPLACE_REPO: &str = "anthropics/claude-plugins-official";

const GIT_TIMEOUT: Duration = Duration::from_secs(120);
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const INSTALL_COUNTS_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_COPY_TREE_FILES: usize = 20_000;
const MAX_COPY_TREE_BYTES: u64 = 512 * 1024 * 1024;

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

fn run_git(
    args: &[&str],
    cwd: Option<&Path>,
    allow_file_protocol: bool,
    token: &CancellationToken,
) -> Result<String> {
    cancellation::check(token)?;
    let mut cmd = Command::new("git");
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.symlinks=false",
    ]);
    if !allow_file_protocol {
        cmd.args(["-c", "protocol.file.allow=never"]);
    }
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

fn validate_git_sha(sha: &str) -> Result<()> {
    ensure!(
        (7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid git commit SHA `{sha}`"
    );
    Ok(())
}

fn validate_git_ref(git_ref: &str) -> Result<()> {
    ensure!(
        !git_ref.is_empty()
            && git_ref.len() <= 256
            && !git_ref.starts_with(['-', '/', '.'])
            && !git_ref.ends_with(['/', '.'])
            && !git_ref.ends_with(".lock")
            && !git_ref.contains("..")
            && !git_ref.contains("@{")
            && !git_ref.contains("//")
            && git_ref.bytes().all(|b| {
                !b.is_ascii_control()
                    && !b.is_ascii_whitespace()
                    && !matches!(b, b'\\' | b'~' | b'^' | b':' | b'?' | b'*' | b'[')
            }),
        "invalid git ref `{git_ref}`"
    );
    Ok(())
}

fn validate_git_subpath(subpath: &str) -> Result<()> {
    ensure!(
        !subpath.is_empty()
            && !subpath.starts_with('-')
            && !subpath.contains('\0')
            && !Path::new(subpath).is_absolute()
            && Path::new(subpath)
                .components()
                .all(|c| !matches!(c, std::path::Component::ParentDir)),
        "invalid git subpath `{subpath}`"
    );
    Ok(())
}

fn validate_git_url(url: &str, allow_file_protocol: bool) -> Result<()> {
    ensure!(
        !url.is_empty()
            && !url.starts_with('-')
            && !url.bytes().any(|b| b.is_ascii_control())
            && looks_like_git_url(url),
        "unsupported git URL `{url}`"
    );
    if url.starts_with("file://") && !allow_file_protocol {
        bail!("file:// git URLs are not allowed from remote marketplace sources");
    }
    Ok(())
}

fn looks_like_git_url(spec: &str) -> bool {
    !spec.starts_with('-')
        && (spec.starts_with("https://")
            || spec.starts_with("http://")
            || spec.starts_with("ssh://")
            || spec.starts_with("git@")
            || spec.starts_with("git://")
            || spec.starts_with("file://"))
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

struct CopyBudget {
    files: usize,
    bytes: u64,
}

/// Safely copies a plugin or marketplace directory tree, skipping `.git`, rejecting symlink escapes,
/// guarding against directory cycles, and bounding total copied files/bytes.
pub(crate) fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    let canonical_root =
        fs::canonicalize(src).with_context(|| format!("accessing source {}", src.display()))?;
    ensure!(
        canonical_root.is_dir(),
        "source `{}` is not a directory",
        src.display()
    );
    let mut ancestors = HashSet::new();
    let mut budget = CopyBudget { files: 0, bytes: 0 };
    copy_tree_inner(
        &canonical_root,
        &canonical_root,
        dst,
        &mut ancestors,
        &mut budget,
    )
}

fn copy_tree_inner(
    root: &Path,
    current: &Path,
    dst: &Path,
    ancestors: &mut HashSet<(u64, u64)>,
    budget: &mut CopyBudget,
) -> Result<()> {
    let dir_meta = fs::metadata(current)?;
    let dir_id = (dir_meta.dev(), dir_meta.ino());
    ensure!(
        ancestors.insert(dir_id),
        "symlink or directory cycle detected at `{}`",
        current.display()
    );
    let result = (|| -> Result<()> {
        fs::create_dir_all(dst).with_context(|| format!("creating {}", dst.display()))?;
        let _ = fs::set_permissions(dst, fs::Permissions::from_mode(0o700));
        for entry in
            fs::read_dir(current).with_context(|| format!("reading {}", current.display()))?
        {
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
                copy_tree_inner(root, &resolved, &dst_path, ancestors, budget)?;
            } else if target_meta.is_file() {
                budget.files = budget.files.saturating_add(1);
                ensure!(
                    budget.files <= MAX_COPY_TREE_FILES,
                    "plugin directory exceeds maximum file count ({MAX_COPY_TREE_FILES})"
                );
                budget.bytes = budget.bytes.saturating_add(target_meta.len());
                ensure!(
                    budget.bytes <= MAX_COPY_TREE_BYTES,
                    "plugin directory exceeds maximum total size ({MAX_COPY_TREE_BYTES} bytes)"
                );
                fs::copy(&resolved, &dst_path)
                    .with_context(|| format!("copying {}", resolved.display()))?;
                let mode = target_meta.permissions().mode() & 0o777;
                // Keep private owner-only permissions while preserving executable bit.
                let sanitized_mode = if mode & 0o111 != 0 { 0o700 } else { 0o600 };
                fs::set_permissions(&dst_path, fs::Permissions::from_mode(sanitized_mode))?;
            }
        }
        Ok(())
    })();
    ancestors.remove(&dir_id);
    result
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

fn clone_into(
    url: &str,
    dest: &Path,
    git_ref: Option<&str>,
    sha: Option<&str>,
    allow_file_protocol: bool,
    token: &CancellationToken,
) -> Result<()> {
    validate_git_url(url, allow_file_protocol)?;
    if let Some(git_ref) = git_ref {
        validate_git_ref(git_ref)?;
    }
    if let Some(sha) = sha {
        validate_git_sha(sha)?;
    }
    let dest_str = dest.to_str().context("non-UTF-8 staging path")?;
    if let Some(sha) = sha {
        // Fast path: shallow single-commit fetch avoids cloning entire monorepo histories.
        let shallow_ok = (|| -> Result<()> {
            fs::create_dir_all(dest).context("creating git staging dir")?;
            run_git(&["init", "-q"], Some(dest), allow_file_protocol, token)?;
            run_git(
                &["remote", "add", "--", "origin", url],
                Some(dest),
                allow_file_protocol,
                token,
            )?;
            run_git(
                &["fetch", "--depth", "1", "origin", "--", sha],
                Some(dest),
                allow_file_protocol,
                token,
            )?;
            run_git(
                &["checkout", "-q", "FETCH_HEAD"],
                Some(dest),
                allow_file_protocol,
                token,
            )?;
            Ok(())
        })();
        if shallow_ok.is_err() {
            cancellation::check(token)?;
            if dest.exists() {
                let _ = fs::remove_dir_all(dest);
            }
            run_git(
                &["clone", "--no-checkout", "--", url, dest_str],
                None,
                allow_file_protocol,
                token,
            )?;
            run_git(
                &["checkout", "-q", sha, "--"],
                Some(dest),
                allow_file_protocol,
                token,
            )?;
        }
    } else if let Some(git_ref) = git_ref {
        run_git(
            &[
                "clone", "--depth", "1", "--branch", git_ref, "--", url, dest_str,
            ],
            None,
            allow_file_protocol,
            token,
        )?;
    } else {
        run_git(
            &["clone", "--depth", "1", "--", url, dest_str],
            None,
            allow_file_protocol,
            token,
        )?;
    }
    Ok(())
}

fn clone_subdir_into(
    url: &str,
    subpath: &str,
    dest: &Path,
    git_ref: Option<&str>,
    sha: Option<&str>,
    allow_file_protocol: bool,
    token: &CancellationToken,
) -> Result<()> {
    validate_git_url(url, allow_file_protocol)?;
    if let Some(git_ref) = git_ref {
        validate_git_ref(git_ref)?;
    }
    if let Some(sha) = sha {
        validate_git_sha(sha)?;
    }
    let dest_str = dest.to_str().context("non-UTF-8 staging path")?;
    let trimmed = subpath.trim_start_matches("./").trim_matches('/');
    if !trimmed.is_empty() {
        validate_git_subpath(trimmed)?;
    }
    if sha.is_none() && !trimmed.is_empty() {
        let mut args = vec!["clone", "--depth", "1", "--filter=blob:none", "--sparse"];
        if let Some(git_ref) = git_ref {
            args.push("--branch");
            args.push(git_ref);
        }
        args.push("--");
        args.push(url);
        args.push(dest_str);
        if run_git(&args, None, allow_file_protocol, token).is_ok()
            && run_git(
                &["sparse-checkout", "set", "--no-cone", "--", trimmed],
                Some(dest),
                allow_file_protocol,
                token,
            )
            .is_ok()
        {
            return Ok(());
        }
        cancellation::check(token)?;
        if dest.exists() {
            let _ = fs::remove_dir_all(dest);
        }
    }
    clone_into(url, dest, git_ref, sha, allow_file_protocol, token)
}

struct StagedMarketplace {
    manifest: MarketplaceManifest,
    source_text: String,
    source_kind: MarketplaceSourceKind,
    url: Option<String>,
}

fn stage_marketplace_source(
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
        match clone_into(&git_url, stage_repo, None, None, true, token) {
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

pub(super) fn marketplace_set_auto_update(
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

pub(super) fn refresh_install_counts(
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

pub(super) fn sync_official_marketplace(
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
    let canonical_mkt = fs::canonicalize(marketplace_root)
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
                        let canonical_repo = fs::canonicalize(&repo_dir)?;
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
                        let canonical_repo = fs::canonicalize(&repo_dir)?;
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
