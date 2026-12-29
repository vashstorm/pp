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

/// Whether the process group has no runnable members left (`ESRCH`, or macOS `EPERM` when only
/// zombies remain). Callers must still reap the root child before considering cleanup complete.
pub fn group_settled(group: Pid) -> io::Result<bool> {
    match test_kill_process_group(group) {
        Ok(()) => Ok(false),
        Err(Errno::SRCH) => Ok(true),
        Err(Errno::PERM) if cfg!(target_os = "macos") => Ok(true),
        Err(error) => Err(error.into()),
    }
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

/// Wait for the entire process group to settle within `window` while polling `try_wait` on the root.
pub fn wait_group(
    child: &mut Child,
    group: Pid,
    window: Duration,
    poll: Duration,
) -> io::Result<bool> {
    let deadline = Instant::now() + window;
    loop {
        let _ = child.try_wait()?;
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
/// The root child is only considered cleanly reaped once the entire process group has settled.
pub fn terminate_child_group(child: &mut Child, opts: TerminateOptions<'_>) -> Result<()> {
    let raw_id = child.id();
    let _ = wait_child(child, opts.grace, opts.poll)
        .with_context(|| format!("checking {} process", opts.label))?;

    if let Some(group) = Pid::from_raw(raw_id as i32) {
        if let Some(term_grace) = opts.term_grace
            && group_present(group)
                .with_context(|| format!("checking {} process group", opts.label))?
        {
            signal_group(group, Signal::TERM)
                .with_context(|| format!("terminating {} process group", opts.label))?;
            let _ = wait_group(child, group, term_grace, opts.poll)
                .with_context(|| format!("checking {} process", opts.label))?;
        }

        if !group_settled(group)
            .with_context(|| format!("checking {} process group", opts.label))?
        {
            signal_group(group, Signal::KILL)
                .with_context(|| format!("terminating {} process group", opts.label))?;
            let _ = wait_group(child, group, opts.kill_grace, opts.poll)
                .with_context(|| format!("checking {} process", opts.label))?;
        }

        if !group_settled(group)
            .with_context(|| format!("checking {} process group", opts.label))?
        {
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
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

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
