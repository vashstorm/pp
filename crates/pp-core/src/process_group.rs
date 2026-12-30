//! Single-child Unix process-group probing, non-blocking pipes, and escalated reaping.

use anyhow::{Context, Result, bail};
pub use rustix::process::{Pid, Signal};
use rustix::{
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    io::{Errno, FdFlags, fcntl_getfd, fcntl_setfd},
    process::{
        WaitId, WaitIdOptions, kill_process, kill_process_group, test_kill_process_group, waitid,
    },
};
use std::{
    io,
    os::fd::AsFd,
    process::Child,
    thread,
    time::{Duration, Instant},
};

/// Escalation timings and diagnostic label for [`terminate_child_group`].
#[derive(Debug, Clone, Copy)]
pub struct TerminateOptions<'a> {
    pub grace: Duration,
    pub term_grace: Option<Duration>,
    pub kill_grace: Duration,
    pub poll: Duration,
    pub label: &'a str,
}

/// Set `O_NONBLOCK` on an open file descriptor.
pub fn set_nonblocking(fd: &impl AsFd) -> io::Result<()> {
    let flags = fcntl_getfl(fd).map_err(io::Error::from)?;
    fcntl_setfl(fd, flags | OFlags::NONBLOCK).map_err(io::Error::from)
}

/// Set `FD_CLOEXEC` on an open file descriptor.
pub fn set_cloexec(fd: &impl AsFd) -> io::Result<()> {
    let flags = fcntl_getfd(fd).map_err(io::Error::from)?;
    fcntl_setfd(fd, flags | FdFlags::CLOEXEC).map_err(io::Error::from)
}

/// Non-destructive check (`WNOWAIT`) whether the direct child has exited or been reaped (`ECHILD`).
///
/// Keeping the zombie unreaped ensures the PID/PGID cannot be recycled before the group is cleared.
pub fn leader_exited(pid: Pid) -> io::Result<bool> {
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
        ) {
            Ok(status) => return Ok(status.is_some()),
            Err(Errno::INTR) => continue,
            Err(Errno::CHILD) => return Ok(true),
            Err(error) => return Err(error.into()),
        }
    }
}

/// Non-destructive peek (`WNOWAIT`) at an exited leader's status without reaping its zombie.
///
/// Returns `Ok(Some(Some(code)))` if the leader exited normally with `code`,
/// `Ok(Some(None))` if it exited via signal, or `Ok(None)` if still running or already reaped.
pub fn peek_leader_exit_code(pid: Pid) -> io::Result<Option<Option<i32>>> {
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
        ) {
            Ok(Some(status)) => return Ok(Some(status.exit_status())),
            Ok(None) => return Ok(None),
            Err(Errno::INTR) => continue,
            Err(Errno::CHILD) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
}

/// Whether the process group still exists (`EPERM` on macOS counts as present because live descendants
/// may coexist with a zombie leader).
pub fn group_present(group: Pid) -> io::Result<bool> {
    match test_kill_process_group(group) {
        Ok(()) => Ok(true),
        Err(Errno::SRCH) => Ok(false),
        Err(Errno::PERM) if cfg!(target_os = "macos") => Ok(true),
        Err(error) => Err(error.into()),
    }
}

/// Whether the process group has no runnable members left (`ESRCH`, macOS `EPERM` once the
/// leader has exited and only zombies remain, or on Linux an unreaped zombie leader with no live
/// members in `/proc`). Callers must still reap the root child before considering cleanup complete.
pub fn group_settled(group: Pid) -> io::Result<bool> {
    match test_kill_process_group(group) {
        Ok(()) => {
            #[cfg(target_os = "linux")]
            {
                // Linux `kill(-pgid, 0)` still succeeds while an unreaped zombie leader remains in
                // the process group; once the leader has exited, check `/proc` for any live member.
                if leader_exited(group)? {
                    return Ok(!linux_group_has_live_members(group)?);
                }
            }
            Ok(false)
        }
        Err(Errno::SRCH) => Ok(true),
        // Only treat macOS EPERM as settled when the leader has actually exited;
        // otherwise live members may still be running.
        Err(Errno::PERM) if cfg!(target_os = "macos") => leader_exited(group),
        Err(error) => Err(error.into()),
    }
}

#[cfg(any(target_os = "linux", test))]
fn is_proc_vanished(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
    ) || Errno::from_io_error(error) == Some(Errno::SRCH)
}

#[cfg(any(target_os = "linux", test))]
fn proc_stat_is_live_in_group(stat: &str, pgid: i32) -> bool {
    // Field 2 (comm) may contain spaces and parentheses; parse after the last ')' to reach
    // field 3 (state), field 4 (ppid), field 5 (pgrp), ..., field 20 (num_threads).
    let Some(end) = stat.rfind(')') else {
        return false;
    };
    let mut fields = stat[end + 1..].split_whitespace();
    let Some(state) = fields.next() else {
        return false;
    };
    let _ppid = fields.next();
    let Some(pgrp) = fields.next().and_then(|value| value.parse::<i32>().ok()) else {
        return false;
    };
    if pgrp != pgid {
        return false;
    }
    match state {
        "X" | "x" => false,
        // A multithreaded process whose main thread called pthread_exit() reports state 'Z' on the
        // thread group leader while worker threads are still running (num_threads > 1).
        "Z" => fields
            .nth(14)
            .and_then(|value| value.parse::<i64>().ok())
            .is_some_and(|threads| threads > 1),
        _ => true,
    }
}

#[cfg(any(target_os = "linux", test))]
fn proc_root_has_live_members(proc_root: &std::path::Path, pgid: i32) -> io::Result<bool> {
    for entry in std::fs::read_dir(proc_root)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if is_proc_vanished(&error) => continue,
            Err(error) => return Err(error),
        };
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|value| value.parse::<i32>().ok()) else {
            continue;
        };
        if pid <= 0 {
            continue;
        }
        let stat = match std::fs::read_to_string(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error) if is_proc_vanished(&error) => continue,
            Err(error) => return Err(error),
        };
        if proc_stat_is_live_in_group(&stat, pgid) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(target_os = "linux")]
fn linux_group_has_live_members(group: Pid) -> io::Result<bool> {
    proc_root_has_live_members(std::path::Path::new("/proc"), group.as_raw_nonzero().get())
}

/// Send a signal to a process group, tolerating `ESRCH` and macOS zombie-group `EPERM` once the
/// leader has exited.
pub fn signal_group(group: Pid, signal: Signal) -> io::Result<()> {
    match kill_process_group(group, signal) {
        Ok(()) | Err(Errno::SRCH) => Ok(()),
        // macOS returns EPERM for a group with only zombies left; once the leader has exited or
        // been reaped, zombie members cannot run or answer signals.
        Err(Errno::PERM) if cfg!(target_os = "macos") && leader_exited(group)? => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Send a signal directly to the child leader only if it has not yet exited (preventing PID reuse races).
pub fn signal_leader(child: &Child, signal: Signal) -> io::Result<()> {
    let Some(pid) = Pid::from_raw(child.id() as i32) else {
        return Ok(());
    };
    if !leader_exited(pid)? {
        match kill_process(pid, signal) {
            Ok(()) | Err(Errno::SRCH) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Poll [`leader_exited`] without reaping until `window` expires.
pub fn wait_leader_exited(pid: Pid, window: Duration, poll: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + window;
    loop {
        if leader_exited(pid)? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(poll);
    }
}

/// Wait for the root child to exit within `window`, reaping it if exited.
pub fn wait_child(child: &mut Child, window: Duration, poll: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + window;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(poll);
    }
}

/// Wait for the entire process group to settle within `window` without reaping the leader early
/// (keeping the zombie unreaped prevents PID/PGID recycling before group signals finish).
pub fn wait_group(
    _child: &mut Child,
    group: Pid,
    window: Duration,
    poll: Duration,
) -> io::Result<bool> {
    let deadline = Instant::now() + window;
    loop {
        if group_settled(group)? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(poll);
    }
}

/// Reap a single child and its dedicated process group (`process_group(0)`), escalating through
/// optional initial grace, optional `SIGTERM`, and mandatory `SIGKILL`.
///
/// The root child is kept unreaped until the entire process group has settled to avoid PID/PGID
/// recycling races during signal escalation.
pub fn terminate_child_group(child: &mut Child, opts: TerminateOptions<'_>) -> Result<()> {
    let raw_id = child.id();
    if let Some(group) = Pid::from_raw(raw_id as i32) {
        let _ = wait_leader_exited(group, opts.grace, opts.poll)
            .with_context(|| format!("checking {} process", opts.label))?;

        let mut settled = group_settled(group)
            .with_context(|| format!("checking {} process group", opts.label))?;

        if !settled && let Some(term_grace) = opts.term_grace {
            signal_group(group, Signal::TERM)
                .with_context(|| format!("terminating {} process group", opts.label))?;
            settled = wait_group(child, group, term_grace, opts.poll)
                .with_context(|| format!("checking {} process", opts.label))?;
        }

        if !settled {
            signal_group(group, Signal::KILL)
                .with_context(|| format!("terminating {} process group", opts.label))?;
            settled = wait_group(child, group, opts.kill_grace, opts.poll)
                .with_context(|| format!("checking {} process", opts.label))?;
        }

        if !settled {
            bail!("{} process group {raw_id} did not exit", opts.label);
        }
    }

    if !wait_child(child, opts.kill_grace, opts.poll)
        .with_context(|| format!("checking {} process", opts.label))?
    {
        bail!("{} process {raw_id} did not exit", opts.label);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    fn fake_stat(pid: i32, comm: &str, state: &str, pgrp: i32, num_threads: i64) -> String {
        // Fields 1..=22 of Linux `/proc/<pid>/stat` (enough to include field 20 `num_threads`).
        format!(
            "{pid} ({comm}) {state} 1 {pgrp} 1 0 -1 4194308 0 0 0 0 0 0 0 0 20 0 {num_threads} 0 12345"
        )
    }

    #[test]
    fn proc_stat_parser_distinguishes_live_members_from_zombies() {
        let cases = [
            (
                "single-thread zombie leader in same pgid is settled",
                fake_stat(22284, "codebase-memory", "Z", 22284, 1),
                false,
            ),
            (
                "dead process in same pgid is settled",
                fake_stat(22285, "worker", "X", 22284, 1),
                false,
            ),
            (
                "sleeping descendant in same pgid is live",
                fake_stat(22286, "sleep", "S", 22284, 1),
                true,
            ),
            (
                "uninterruptible descendant with parens and spaces in comm is live",
                fake_stat(22287, "my (worker) 1", "D", 22284, 1),
                true,
            ),
            (
                "multithreaded zombie leader with live worker threads is live",
                fake_stat(22288, "threaded-child", "Z", 22284, 3),
                true,
            ),
            (
                "live process in another pgid is ignored",
                fake_stat(22289, "other", "R", 99999, 1),
                false,
            ),
            (
                "malformed stat without closing paren is ignored",
                "22284 (broken".into(),
                false,
            ),
        ];
        for (name, stat, expected) in cases {
            assert_eq!(
                proc_stat_is_live_in_group(&stat, 22284),
                expected,
                "case: {name}"
            );
        }
    }

    #[test]
    fn proc_root_scan_ignores_zombie_leader_and_vanished_entries_but_detects_live_descendant() {
        let root = tempfile::tempdir().expect("tempdir");
        fs::write(root.path().join("cpuinfo"), "not a pid").unwrap();
        // Vanished process directory whose `stat` file disappeared before read.
        fs::create_dir(root.path().join("22280")).unwrap();
        // Unreaped zombie leader in pgid 22284.
        fs::create_dir(root.path().join("22284")).unwrap();
        fs::write(
            root.path().join("22284/stat"),
            fake_stat(22284, "codebase-memory", "Z", 22284, 1),
        )
        .unwrap();
        // Unrelated live process in another pgid.
        fs::create_dir(root.path().join("30000")).unwrap();
        fs::write(
            root.path().join("30000/stat"),
            fake_stat(30000, "other", "S", 30000, 1),
        )
        .unwrap();

        assert!(
            !proc_root_has_live_members(root.path(), 22284).unwrap(),
            "only zombie leader in pgid should count as settled"
        );

        // Add a live descendant in pgid 22284.
        fs::create_dir(root.path().join("22285")).unwrap();
        fs::write(
            root.path().join("22285/stat"),
            fake_stat(22285, "child (bg)", "S", 22284, 1),
        )
        .unwrap();

        assert!(
            proc_root_has_live_members(root.path(), 22284).unwrap(),
            "live descendant in pgid must keep the group unsettled"
        );
    }

    #[test]
    fn terminate_child_group_reaps_unreaped_zombie_leader_without_descendants() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("spawn shell");
        let pid = Pid::from_raw(child.id() as i32).expect("valid pid");
        assert!(
            wait_leader_exited(pid, Duration::from_secs(5), Duration::from_millis(10)).unwrap()
        );
        // The leader is still an unreaped zombie; the group has no live members left.
        assert!(group_settled(pid).unwrap());

        terminate_child_group(
            &mut child,
            TerminateOptions {
                grace: Duration::ZERO,
                term_grace: None,
                kill_grace: Duration::from_secs(2),
                poll: Duration::from_millis(10),
                label: "test",
            },
        )
        .expect("terminate zombie leader");

        assert!(group_settled(pid).unwrap());
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn terminate_child_group_reaps_leader_and_descendants() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "sleep 60 & exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("spawn shell");
        let pid = Pid::from_raw(child.id() as i32).expect("valid pid");
        assert!(
            wait_leader_exited(pid, Duration::from_secs(5), Duration::from_millis(10)).unwrap()
        );
        assert!(group_present(pid).unwrap());
        assert!(!group_settled(pid).unwrap());

        terminate_child_group(
            &mut child,
            TerminateOptions {
                grace: Duration::ZERO,
                term_grace: None,
                kill_grace: Duration::from_secs(2),
                poll: Duration::from_millis(10),
                label: "test",
            },
        )
        .expect("terminate group");

        assert!(group_settled(pid).unwrap());
        assert!(child.try_wait().unwrap().is_some());
    }
}
