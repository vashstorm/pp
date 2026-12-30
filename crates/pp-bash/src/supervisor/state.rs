//! Supervisor shared state, stop reasons and process group leases.

use brush_core::ManagedGroup;
#[cfg(target_os = "macos")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use super::Permit;
use super::process::ProcessRecord;

#[cfg(target_os = "macos")]
pub(super) const KQ_WAKE_IDENT: usize = 1;

#[cfg(target_os = "macos")]
fn create_kqueue() -> Option<OwnedFd> {
    let fd = unsafe { libc::kqueue() };
    if fd < 0 {
        return None;
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let flags = unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_GETFD) };
    if flags >= 0 {
        unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC) };
    }
    let change = libc::kevent {
        ident: KQ_WAKE_IDENT,
        filter: libc::EVFILT_USER,
        flags: libc::EV_ADD | libc::EV_CLEAR,
        fflags: 0,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    let rc = unsafe {
        libc::kevent(
            owned.as_raw_fd(),
            &change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if rc < 0 {
        return None;
    }
    Some(owned)
}

pub(super) struct Shared {
    pub(super) state: Mutex<State>,
    pub(super) wake: Condvar,
    #[cfg(target_os = "macos")]
    pub(super) kqueue: Option<OwnedFd>,
    /// Monitor wakeup counter: incremented on every wakeup trigger. The monitor uses it to distinguish "woken
    /// by an event" from "poll timeout" so a state change returns to the 5ms baseline instead of backing off
    /// further.
    generation: AtomicU64,
}

impl Shared {
    pub(super) fn new(deadline: Option<Instant>) -> Self {
        Self {
            state: Mutex::new(State::new(deadline)),
            wake: Condvar::new(),
            #[cfg(target_os = "macos")]
            kqueue: create_kqueue(),
            generation: AtomicU64::new(0),
        }
    }

    /// Wake the monitor and record a state change event (new registration, explicit stop, interpreter
    /// finished, process group lease released). Only the atomic counter is bumped and the condition variable
    /// is signaled; the registry lock is not taken.
    pub(super) fn notify(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        self.wake.notify_all();
        #[cfg(target_os = "macos")]
        if let Some(kq) = &self.kqueue {
            let trigger = libc::kevent {
                ident: KQ_WAKE_IDENT,
                filter: libc::EVFILT_USER,
                flags: 0,
                fflags: libc::NOTE_TRIGGER,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            unsafe {
                libc::kevent(
                    kq.as_raw_fd(),
                    &trigger,
                    1,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                );
            }
        }
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Running,
    Stopping,
    Killing,
    Draining,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StopReason {
    TimedOut,
    Cancelled,
    Stopped,
}

impl StopReason {
    pub(super) const fn termination(self) -> super::Termination {
        match self {
            Self::TimedOut => super::Termination::TimedOut,
            Self::Cancelled => super::Termination::Cancelled,
            Self::Stopped => super::Termination::Stopped,
        }
    }
}

pub(super) struct State {
    pub(super) phase: Phase,
    pub(super) deadline: Option<Instant>,
    pub(super) explicit_stop: bool,
    pub(super) interpreter_done: bool,
    pub(super) stop: Option<StopReason>,
    pub(super) permit: Option<Arc<Permit>>,
    pub(super) grace_deadline: Option<Instant>,
    /// Independent reclamation deadline after the SIGKILL escalation; when it expires and the external process
    /// still has not been terminated by SIGKILL, reclamation is abandoned (when only the interpreter's pending
    /// group lease/anchor is left the refresh window keeps waiting and this does not count as a reclamation
    /// failure). It does not reuse the long-expired `grace_deadline` and bounds the wait of the Killing phase.
    pub(super) kill_deadline: Option<Instant>,
    /// The SIGKILL grace period elapsed and the external process still has not exited: the registry keeps the
    /// unreclaimed record, terminal-state decisions skip the live work check, and the record keeps its real
    /// observed/reaped state.
    pub(super) abandoned: bool,
    pub(super) errors: BTreeSet<String>,
    pub(super) groups: BTreeMap<u64, GroupRecord>,
    pub(super) procs: BTreeMap<i32, ProcessRecord>,
    /// Every PID this supervisor ever returned from `ManagedProcess::pid()`.
    /// Kept after reaping so a later `kill` on a finished job PID reports
    /// success instead of ESRCH or touching a reused PID.
    pub(super) managed_pids: BTreeSet<i32>,
    pub(super) next_key: u64,
}

impl State {
    pub(super) fn new(deadline: Option<Instant>) -> Self {
        Self {
            phase: Phase::Running,
            deadline,
            explicit_stop: false,
            interpreter_done: false,
            stop: None,
            permit: None,
            grace_deadline: None,
            kill_deadline: None,
            abandoned: false,
            errors: BTreeSet::new(),
            groups: BTreeMap::new(),
            procs: BTreeMap::new(),
            managed_pids: BTreeSet::new(),
            next_key: 0,
        }
    }

    pub(super) fn has_live_work(&self) -> bool {
        !self.groups.is_empty() || !self.procs.is_empty()
    }
}

/// A spawn/terminate lease for one process group. Arc clones given to the
/// interpreter keep the group alive; the registry only holds a Weak handle, so
/// `Drop` runs when the final clone is released and never takes the registry
/// lock (which a caller may already hold inside `spawn`).
pub(super) struct GroupLease {
    pub(super) key: u64,
    pub(super) pgid: i32,
    pub(super) shared: Weak<Shared>,
}

impl ManagedGroup for GroupLease {
    fn pgid(&self) -> i32 {
        self.pgid
    }

    fn key(&self) -> u64 {
        self.key
    }
}

impl Drop for GroupLease {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.notify();
        }
    }
}

pub(super) struct GroupRecord {
    pub(super) pgid: i32,
    pub(super) leader: i32,
    /// The interpreter's group handle; present while any Arc clone is alive.
    pub(super) lease: Weak<GroupLease>,
}
