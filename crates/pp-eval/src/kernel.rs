//! Persistent Python / JavaScript kernel child processes, process-group supervision and the NDJSON duplex frame loop.

mod cell;
mod protocol;
mod spawn;

pub(crate) use cell::run_cell;
pub use protocol::{CapturedImage, CellOutcome, CellRequest, Language};

use anyhow::{Result, bail};
use pp_core::cancellation::CleanupError;
use pp_core::process_group::{
    Pid, Signal, TerminateOptions, leader_exited, signal_leader, terminate_child_group,
};
use protocol::KernelFrame;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Write,
    process::Child,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    thread::JoinHandle,
    time::Duration,
};

const SHUTDOWN_GRACE: Duration = Duration::from_millis(800);
const READER_DRAIN_GRACE: Duration = Duration::from_millis(500);

pub(crate) struct RunningKernel {
    language: Language,
    runtime_name: Option<&'static str>,
    child: Child,
    ctrl_in: Option<File>,
    frames: Option<Receiver<KernelFrame>>,
    cell_active: Arc<AtomicBool>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    reader_handle: Option<JoinHandle<()>>,
    reader_done: Option<Receiver<()>>,
    stderr_handle: Option<JoinHandle<()>>,
    stderr_done: Option<Receiver<()>>,
}

impl RunningKernel {
    fn is_alive(&mut self) -> bool {
        Pid::from_raw(self.child.id() as i32).is_some_and(|pid| !leader_exited(pid).unwrap_or(true))
    }

    fn send_line(&mut self, value: &Value) -> Result<()> {
        let Some(ctrl_in) = self.ctrl_in.as_mut() else {
            bail!(
                "{} kernel control channel is closed",
                self.language.display_name()
            );
        };
        let mut line = serde_json::to_string(value)?;
        line.push('\n');
        ctrl_in.write_all(line.as_bytes())?;
        ctrl_in.flush()?;
        Ok(())
    }

    fn send_sigint_leader(&mut self) {
        let _ = signal_leader(&self.child, Signal::INT);
    }

    fn stderr_summary(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|buf| String::from_utf8_lossy(&buf).trim().to_owned())
            .unwrap_or_default()
    }

    pub(crate) fn shutdown(mut self) -> Result<()> {
        self.cell_active.store(false, Ordering::Release);
        let _ = self.send_line(&json!({ "type": "exit" }));
        self.ctrl_in.take();
        // Drop the receiver first so a reader thread blocked in sync_channel::send on a full channel cannot self-deadlock.
        self.frames.take();
        if let Err(error) = terminate_child_group(
            &mut self.child,
            TerminateOptions {
                grace: SHUTDOWN_GRACE,
                term_grace: Some(SHUTDOWN_GRACE),
                kill_grace: SHUTDOWN_GRACE,
                poll: Duration::from_millis(15),
                label: self.language.display_name(),
            },
        ) {
            return Err(CleanupError(error).into());
        }
        join_bounded(self.reader_handle.take(), self.reader_done.take());
        join_bounded(self.stderr_handle.take(), self.stderr_done.take());
        Ok(())
    }
}

fn join_bounded(handle: Option<JoinHandle<()>>, done: Option<Receiver<()>>) {
    let (Some(handle), Some(done)) = (handle, done) else {
        return;
    };
    if !matches!(
        done.recv_timeout(READER_DRAIN_GRACE),
        Err(RecvTimeoutError::Timeout)
    ) {
        let _ = handle.join();
    }
}

#[derive(Default)]
pub(crate) struct KernelState {
    pub(crate) running: Option<RunningKernel>,
    pub(crate) next_req_id: u64,
    pub(crate) restarted_notice: bool,
    pub(crate) sandbox_fingerprint: Option<(pp_sandbox::EffectiveMode, u64)>,
    /// Test-only: the next in-loop kernel reap returns a fixed `CleanupError`, deterministically covering the cleanup-failure teardown.
    #[cfg(test)]
    fail_next_shutdown: bool,
}

impl KernelState {
    /// Take and reap the current long-running kernel, called uniformly by cleanup paths inside the main loop.
    /// Tests can inject a cleanup fault to simulate the "in-loop shutdown failure" error boundary.
    pub(crate) fn shutdown_running(&mut self) -> Result<()> {
        #[cfg(test)]
        if self.fail_next_shutdown {
            self.fail_next_shutdown = false;
            // Simulate the "SIGKILL sent but process not reaped" cleanup failure: kill the group first, then return the fixed error.
            if let Some(kernel) = self.running.take() {
                if let Some(pid) = Pid::from_raw(kernel.child.id() as i32) {
                    let _ = pp_core::process_group::signal_group(pid, Signal::KILL);
                }
                drop(kernel);
            }
            return Err(CleanupError(anyhow::anyhow!(
                "eval kernel shutdown failed (injected for test)"
            ))
            .into());
        }
        match self.running.take() {
            Some(kernel) => kernel.shutdown(),
            None => Ok(()),
        }
    }

    #[cfg(test)]
    pub(crate) fn fail_next_shutdown_for_test(&mut self) {
        self.fail_next_shutdown = true;
    }
}
