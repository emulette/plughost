use std::fmt;
use std::marker::PhantomData;
use std::time::Duration;

use crate::RealtimeError;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::Schedule;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::Schedule;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Schedule;

/// Realtime scheduling of the thread that took it, given back on drop.
///
/// - **macOS:** the time-constraint policy, with half of the period as the computation, all of it
///   as the constraint, and preemptible. On drop the thread gets the standard policy, whatever it
///   had before.
/// - **Windows:** the MMCSS "Pro Audio" task, which the thread leaves on drop. The period is not
///   used.
/// - **Linux:** a realtime policy at priority 83, or the highest the system allows below it:
///   `SCHED_FIFO` where `RLIMIT_RTPRIO` allows a realtime priority, otherwise the policy that rtkit
///   gives, the system service that desktop systems have for it, which is `SCHED_RR` unless it was
///   set to another. The period is not used. On drop the thread gets back the policy it had.
///   Threads and processes that it starts begin at the default policy, also after the drop, as
///   `SCHED_RESET_ON_FORK` stays set.
///
/// # The limit rtkit sets on the process
///
/// On Linux, rtkit serves only a process whose `RLIMIT_RTTIME` is within rtkit's own maximum,
/// 200 ms by default. [`Realtime::enter`] therefore lowers the soft and the hard limit of the
/// process to that maximum, where they are higher, before it asks rtkit. This cannot be undone: it
/// outlasts the `Realtime`, and stays when rtkit then refuses. From then on the system ends the
/// process if one of its threads with a realtime policy, whoever gave it that policy, runs for that
/// long without blocking. Threads without one are not limited.
pub struct Realtime {
    _schedule: Schedule,
    /// The scheduling is given back to the thread that drops the value, which must be the one that
    /// took it.
    _thread: PhantomData<*const ()>,
}

impl Realtime {
    /// Takes realtime scheduling for the calling thread, whose work comes once every `period`.
    ///
    /// Call it before the thread's work starts: it makes system calls, and on Linux it may wait for
    /// the system bus and rtkit to answer.
    ///
    /// # Errors
    ///
    /// [`RealtimeError::Refused`] if the system does not grant it. The thread keeps the scheduling
    /// it had.
    pub fn enter(period: Duration) -> Result<Realtime, RealtimeError> {
        Ok(Realtime {
            _schedule: Schedule::enter(period)?,
            _thread: PhantomData,
        })
    }
}

impl fmt::Debug for Realtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Realtime").finish_non_exhaustive()
    }
}
