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
    collections::VecDeque,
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
const MAX_RAW_QUEUE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct RawQueue {
    items: VecDeque<KernelFrame>,
    bytes: usize,
    dropped_bytes: u64,
}

impl RawQueue {
    fn push(&mut self, frame: KernelFrame) {
        self.push_with_limit(frame, MAX_RAW_QUEUE_BYTES);
    }

    fn push_with_limit(&mut self, frame: KernelFrame, limit: usize) {
        let size = match &frame {
            KernelFrame::RawStdout(b) | KernelFrame::RawStderr(b) => b.len(),
            KernelFrame::Stdout { data, .. } | KernelFrame::Stderr { data, .. } => data.len(),
            _ => 0,
        };
        if self.dropped_bytes > 0 {
            self.dropped_bytes = self.dropped_bytes.saturating_add(size as u64);
            return;
        }
        let avail = limit.saturating_sub(self.bytes);
        if size <= avail {
            self.bytes += size;
            self.items.push_back(frame);
            return;
        }
        // Keep draining pipes without blocking the control channel reader, retain whatever
        // prefix fits in the remaining budget, and account for every dropped byte so OutputSink
        // can mark the result truncated and the artifact incomplete.
        if avail > 0 {
            match frame {
                KernelFrame::RawStdout(mut b) => {
                    let dropped = (b.len() - avail) as u64;
                    b.truncate(avail);
                    self.bytes += avail;
                    self.dropped_bytes = self.dropped_bytes.saturating_add(dropped);
                    self.items.push_back(KernelFrame::RawStdout(b));
                }
                KernelFrame::RawStderr(mut b) => {
                    let dropped = (b.len() - avail) as u64;
                    b.truncate(avail);
                    self.bytes += avail;
                    self.dropped_bytes = self.dropped_bytes.saturating_add(dropped);
                    self.items.push_back(KernelFrame::RawStderr(b));
                }
                KernelFrame::Stdout { id, mut data } => {
                    let mut keep = avail.min(data.len());
                    while keep > 0 && !data.is_char_boundary(keep) {
                        keep -= 1;
                    }
                    let dropped = (data.len() - keep) as u64;
                    self.dropped_bytes = self.dropped_bytes.saturating_add(dropped);
                    if keep > 0 {
                        data.truncate(keep);
                        self.bytes += keep;
                        self.items.push_back(KernelFrame::Stdout { id, data });
                    }
                }
                KernelFrame::Stderr { id, mut data } => {
                    let mut keep = avail.min(data.len());
                    while keep > 0 && !data.is_char_boundary(keep) {
                        keep -= 1;
                    }
                    let dropped = (data.len() - keep) as u64;
                    self.dropped_bytes = self.dropped_bytes.saturating_add(dropped);
                    if keep > 0 {
                        data.truncate(keep);
                        self.bytes += keep;
                        self.items.push_back(KernelFrame::Stderr { id, data });
                    }
                }
                other => {
                    self.items.push_back(other);
                }
            }
        } else {
            self.dropped_bytes = self.dropped_bytes.saturating_add(size as u64);
        }
    }

    fn drain(&mut self) -> (VecDeque<KernelFrame>, u64) {
        self.bytes = 0;
        let dropped = std::mem::take(&mut self.dropped_bytes);
        (std::mem::take(&mut self.items), dropped)
    }
}

pub(crate) struct RunningKernel {
    language: Language,
    runtime_name: Option<&'static str>,
    child: Child,
    ctrl_in: Option<File>,
    frames: Option<Receiver<KernelFrame>>,
    raw_queue: Arc<Mutex<RawQueue>>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_queue_retains_prefix_and_counts_dropped_bytes_on_overflow() {
        let mut queue = RawQueue::default();
        // UTF-8 multi-byte character ('中' = 3 bytes) tests char-boundary truncation when the
        // remaining budget cuts through a multibyte sequence.
        queue.push_with_limit(
            KernelFrame::Stdout {
                id: "eval-1".to_owned(),
                data: "a中b".to_owned(),
            },
            3,
        );
        queue.push_with_limit(KernelFrame::RawStdout(b"extra".to_vec()), 3);

        let (items, dropped) = queue.drain();
        assert_eq!(items.len(), 1);
        match &items[0] {
            KernelFrame::Stdout { id, data } => {
                assert_eq!(id, "eval-1");
                assert_eq!(data, "a");
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        // "a中b" is 5 bytes (1 kept, 4 dropped) + "extra" (5 bytes dropped) = 9 bytes dropped.
        assert_eq!(dropped, 9);
    }
}
