//! Owns the process and its descendants independently of request/response traffic.
mod cpu;
mod memory;
mod scope;

use std::io;
use std::process::{Child, Command, ExitStatus};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use plughost_core::FailureKind;

/// Observes one helper generation, even while the chain sends no requests. Clones share a sticky
/// exit status; a recovered chain has a new monitor. Waiting belongs on an application/control
/// thread.
#[derive(Clone)]
pub struct HelperMonitor {
    pid: u32,
    ended: Arc<(Mutex<Ended>, Condvar)>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Ended {
    status: Option<ExitStatus>,
    reason: Option<FailureKind>,
}

impl std::fmt::Debug for HelperMonitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ended = *self.ended.0.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("HelperMonitor")
            .field("process_id", &self.pid)
            .field("exit_status", &ended.status)
            .field("end_reason", &ended.reason)
            .finish_non_exhaustive()
    }
}

impl HelperMonitor {
    /// The OS process ID of the helper generation observed by this monitor.
    pub fn process_id(&self) -> u32 {
        self.pid
    }

    /// The CPU time the helper process has used so far, user and system, across all its threads:
    /// the plugins' processing and, as its editors draw in the helper, their drawing. `None` once
    /// its exit is observed, or when the OS cannot tell. Sample it twice and divide the
    /// difference by the time between to get the share of one core the helper used. Windows
    /// charges CPU time to the thread running at each clock tick, usually every 15.625 ms, so
    /// brief work that starts and ends between ticks, as after a sleep, may not count: sample
    /// over seconds.
    pub fn cpu_time(&self) -> Option<Duration> {
        if self.exit_status().is_some() {
            return None;
        }
        cpu::time(self.pid).ok()
    }

    /// The memory the helper process owns now, in bytes: the plugins' and their editors' as well
    /// as plughost's. On macOS it is the physical footprint, which Activity Monitor shows as
    /// Memory and which leaves out pages the allocator freed for the OS to take back; a resident
    /// set size counts those, and can stay tens of MiB above the footprint after chains are
    /// prepared again and again. On Windows it is the private bytes: the memory the process
    /// committed for itself, resident or paged out. On Linux it is the anonymous memory, resident
    /// or swapped out, without the pages of the files it maps, as the plugins' binaries, which a
    /// resident set size counts. `None` once its exit is observed, or when the
    /// OS cannot tell. Compare it with a threshold to restart a helper that a plugin's leak has
    /// grown.
    pub fn memory_footprint(&self) -> Option<u64> {
        if self.exit_status().is_some() {
            return None;
        }
        memory::footprint(self.pid).ok()
    }

    /// None means no exit has been observed yet, not proof that the helper is responsive. On Linux
    /// and macOS it is exit code 1 for every exit while the application ignores SIGCHLD, as the
    /// system then keeps the status to itself.
    pub fn exit_status(&self) -> Option<ExitStatus> {
        self.ended
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
    }

    /// Why this helper generation ended, once its exit is observed: [`FailureKind::Crashed`] when
    /// it exited on its own (a crash, or a plugin ending the process), [`FailureKind::TimedOut`],
    /// [`FailureKind::Protocol`] or [`FailureKind::Cancelled`] when plughost terminated it for that
    /// reason, and [`FailureKind::Closed`] when its chain shut it down. Errors after the first
    /// one report [`Error::Crashed`](crate::Error::Crashed) whatever ended the helper; this tells
    /// them apart.
    pub fn end_reason(&self) -> Option<FailureKind> {
        self.ended
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reason
    }

    /// Waits up to timeout for the OS exit status. No plugin or IPC request is made.
    pub fn wait_for_exit(&self, timeout: Duration) -> Option<ExitStatus> {
        let ended = self.ended.0.lock().unwrap_or_else(|e| e.into_inner());
        let (ended, _) = self
            .ended
            .1
            .wait_timeout_while(ended, timeout, |ended| ended.status.is_none())
            .unwrap_or_else(|e| e.into_inner());
        ended.status
    }

    fn publish(&self, status: ExitStatus, reason: FailureKind) {
        *self.ended.0.lock().unwrap_or_else(|e| e.into_inner()) = Ended {
            status: Some(status),
            reason: Some(reason),
        };
        self.ended.1.notify_all();
    }
}

/// Cancels the calls a chain is making, from any thread. [`Chain::canceller`](crate::Chain::canceller)
/// gives one for a running chain's helper generation; a recovered chain has its own, and
/// cancelling after the helper ended does nothing. To cancel a chain while it starts, make one
/// with [`ChainCanceller::new`] before and give it to the start, in
/// [`SpawnOptions::canceller`](crate::SpawnOptions::canceller) or to
/// [`Chain::recover_with_canceller`](crate::Chain::recover_with_canceller) or
/// [`Chain::recover_realtime_with_canceller`](crate::Chain::recover_realtime_with_canceller): it
/// then cancels the chain's loading and later calls as well. Clones cancel the same helpers.
#[derive(Clone)]
pub struct ChainCanceller {
    shared: Arc<Mutex<Cancellation>>,
}

/// The helper generations a canceller ends, and whether it was used.
struct Cancellation {
    cancelled: bool,
    helpers: Vec<Weak<Mutex<State>>>,
}

impl std::fmt::Debug for ChainCanceller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChainCanceller").finish_non_exhaustive()
    }
}

impl Default for ChainCanceller {
    fn default() -> ChainCanceller {
        ChainCanceller::new()
    }
}

/// Clones of one canceller are equal; separately made cancellers are not.
impl PartialEq for ChainCanceller {
    fn eq(&self, other: &ChainCanceller) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }
}

impl Eq for ChainCanceller {}

impl ChainCanceller {
    /// A canceller for chains not started yet. Each start given it cancels with it: from the
    /// helper's start, through loading the plugins and their states, to the chain's later calls.
    /// Once it has cancelled, a start given it fails with [`Error::Cancelled`](crate::Error::Cancelled)
    /// without starting a helper, so make a new one for the next start.
    #[must_use]
    pub fn new() -> ChainCanceller {
        ChainCanceller::with_helpers(Vec::new())
    }

    fn with_helpers(helpers: Vec<Weak<Mutex<State>>>) -> ChainCanceller {
        ChainCanceller {
            shared: Arc::new(Mutex::new(Cancellation {
                cancelled: false,
                helpers,
            })),
        }
    }

    /// Terminates the helper and waits for it to exit, without waiting for the call the chain is
    /// blocked in; call it from application or control code, not from an audio callback. That
    /// call, or else the chain's next call, returns [`Error::Cancelled`](crate::Error::Cancelled);
    /// later calls return [`Error::Crashed`](crate::Error::Crashed) until the application recovers
    /// the chain. A start given this canceller that is still loading returns
    /// [`Error::Cancelled`](crate::Error::Cancelled), as does one given it later.
    pub fn cancel(&self) {
        let helpers = {
            let mut cancellation = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            cancellation.cancelled = true;
            std::mem::take(&mut cancellation.helpers)
        };
        for state in helpers.iter().filter_map(Weak::upgrade) {
            let _ = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .terminate(FailureKind::Cancelled);
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancelled
    }
}

struct State {
    child: Child,
    scope: scope::Scope,
    status: Option<ExitStatus>,
    /// Why plughost ended or is ending the helper; `None` until it does.
    reason: Option<FailureKind>,
    monitor: HelperMonitor,
}

impl State {
    fn poll(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.status.is_none() && self.scope.exited(&self.child)? {
            // Terminate the group before reaping its leader, keeping its PID reserved on macOS.
            self.finish()?;
        }
        Ok(self.status)
    }

    /// Records why the helper is about to end, unless it ended already or on its own.
    fn expect(&mut self, reason: FailureKind) {
        if self.status.is_none() && !self.scope.exited(&self.child).unwrap_or(true) {
            self.reason.get_or_insert(reason);
        }
    }

    fn terminate(&mut self, reason: FailureKind) -> io::Result<ExitStatus> {
        self.expect(reason);
        self.finish()
    }

    fn finish(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        self.scope.terminate();
        let _ = self.child.kill();
        let status = scope::reap(&mut self.child)?;
        self.status = Some(status);
        self.monitor
            .publish(status, self.reason.unwrap_or(FailureKind::Crashed));
        Ok(status)
    }
}

pub(super) struct Process {
    state: Arc<Mutex<State>>,
    monitor: HelperMonitor,
    worker: Option<JoinHandle<()>>,
}

impl Process {
    pub(super) fn spawn(command: &mut Command) -> io::Result<Self> {
        let (mut process, exit) = Self::start(command)?;
        // Keeps the child, and so the handle `exit` waits on, alive while the watcher runs.
        let watched = process.state.clone();
        let worker = thread::Builder::new().spawn(move || {
            // An error means the owner already reaped the child.
            while exit.wait().is_ok() {
                if !matches!(
                    watched.lock().unwrap_or_else(|e| e.into_inner()).poll(),
                    Ok(None)
                ) {
                    break;
                }
            }
        })?;
        process.worker = Some(worker);
        Ok(process)
    }

    // Own the child before starting its watcher so a failed thread start also reaps it.
    fn start(command: &mut Command) -> io::Result<(Self, scope::Exit)> {
        scope::configure(command);
        let mut child = command.spawn()?;
        let scope = match scope::Scope::attach(&child) {
            Ok(scope) => scope,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let monitor = HelperMonitor {
            pid: child.id(),
            ended: Arc::new((Mutex::new(Ended::default()), Condvar::new())),
        };
        let exit = scope::Exit::of(&child);
        let state = Arc::new(Mutex::new(State {
            child,
            scope,
            status: None,
            reason: None,
            monitor: monitor.clone(),
        }));
        Ok((
            Self {
                state,
                monitor,
                worker: None,
            },
            exit,
        ))
    }

    pub(super) fn monitor(&self) -> HelperMonitor {
        self.monitor.clone()
    }
    pub(super) fn canceller(&self) -> ChainCanceller {
        ChainCanceller::with_helpers(vec![Arc::downgrade(&self.state)])
    }
    /// Has `canceller` end this helper when it cancels, at once if it already has.
    pub(super) fn cancel_with(&self, canceller: &ChainCanceller) {
        let mut cancellation = canceller.shared.lock().unwrap_or_else(|e| e.into_inner());
        if cancellation.cancelled {
            drop(cancellation);
            let _ = self.kill(FailureKind::Cancelled);
        } else {
            cancellation
                .helpers
                .retain(|helper| helper.strong_count() > 0);
            cancellation.helpers.push(Arc::downgrade(&self.state));
        }
    }
    #[cfg(target_os = "windows")]
    pub(super) fn id(&self) -> u32 {
        self.monitor.pid
    }
    pub(super) fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).poll()
    }
    /// Terminates the helper for `reason`, unless it already ended.
    pub(super) fn kill(&self, reason: FailureKind) -> io::Result<()> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminate(reason)
            .map(|_| ())
    }
    /// Records `reason` for an exit plughost asked the helper for, as by `Shutdown`.
    pub(super) fn expect_exit(&self, reason: FailureKind) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .expect(reason);
    }
    pub(super) fn with_child<T>(&self, f: impl FnOnce(&Child) -> T) -> T {
        f(&self.state.lock().unwrap_or_else(|e| e.into_inner()).child)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.kill(FailureKind::Closed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[test]
fn a_helper_is_reaped_even_when_its_watcher_did_not_start() {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.arg("--list").stdout(std::process::Stdio::null());
    let (process, _exit) = Process::start(&mut command).unwrap();
    let monitor = process.monitor();
    drop(process);
    assert!(monitor.exit_status().is_some());
}
