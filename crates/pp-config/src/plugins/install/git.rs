use anyhow::{Context, Result, bail, ensure};
use pp_core::cancellation::{self, CancellationToken, Cancelled};
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use std::{
    fs,
    io::Read,
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use super::super::manifest::validate_plugin_name;

const GIT_TIMEOUT: Duration = Duration::from_secs(120);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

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

pub(super) fn bounded_message(text: &str) -> String {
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

pub(super) fn looks_like_github_slug(spec: &str) -> bool {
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

pub(super) fn resolve_git_url(spec: &str) -> Option<String> {
    if looks_like_git_url(spec) {
        Some(spec.to_owned())
    } else if looks_like_github_slug(spec) {
        let slug = spec.trim_end_matches(".git");
        Some(format!("https://github.com/{slug}.git"))
    } else {
        None
    }
}

pub(super) fn clone_into(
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

pub(super) fn clone_subdir_into(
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
