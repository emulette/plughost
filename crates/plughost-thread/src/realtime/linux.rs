use std::ffi::c_int;
use std::io;
use std::time::Duration;

use rustix::process::{Resource, Rlimit, getpid, getrlimit, setrlimit};
use rustix::thread::gettid;

use crate::RealtimeError;

mod rtkit;
use rtkit::Rtkit;

/// The priority PipeWire gives its clients' data threads. Lower limits from `RLIMIT_RTPRIO` or
/// rtkit cap it.
const PRIORITY: i64 = 83;
/// `SCHED_RESET_ON_FORK` from `<linux/sched.h>`: a process the thread forks starts at the
/// default policy. Once set it stays unless the thread has `CAP_SYS_NICE`.
const RESET_ON_FORK: c_int = 0x4000_0000;

/// The policy the thread had before it was promoted, restored on drop.
pub(super) struct Schedule {
    previous: (c_int, libc::sched_param),
}

impl Schedule {
    /// Takes `SCHED_FIFO` directly where `RLIMIT_RTPRIO` allows a realtime priority, and
    /// otherwise asks rtkit, as PipeWire does.
    pub(super) fn enter(_period: Duration) -> Result<Schedule, RealtimeError> {
        let previous = current().ok_or(RealtimeError::Refused)?;
        if !fifo() && through_rtkit().is_err() {
            return Err(RealtimeError::Refused);
        }
        Ok(Schedule { previous })
    }
}

impl Drop for Schedule {
    fn drop(&mut self) {
        let (policy, parameters) = self.previous;
        // A thread may always leave a realtime policy. Promotion set the flag, which only
        // `CAP_SYS_NICE` could clear.
        set(policy | RESET_ON_FORK, parameters);
    }
}

/// The calling thread's policy and parameters.
fn current() -> Option<(c_int, libc::sched_param)> {
    // SAFETY: 0 names the calling thread; the call writes one sched_param.
    unsafe {
        let policy = libc::sched_getscheduler(0);
        let mut parameters: libc::sched_param = std::mem::zeroed();
        (policy >= 0 && libc::sched_getparam(0, &mut parameters) == 0)
            .then_some((policy, parameters))
    }
}

/// Sets the calling thread's policy; whether the system accepted it.
fn set(policy: c_int, parameters: libc::sched_param) -> bool {
    // SAFETY: 0 names the calling thread, and `parameters` outlives the call.
    unsafe { libc::sched_setscheduler(0, policy, &parameters) == 0 }
}

/// Takes `SCHED_FIFO` at the priority `RLIMIT_RTPRIO` allows; whether it did.
fn fifo() -> bool {
    let limit = getrlimit(Resource::Rtprio)
        .current
        .map_or(PRIORITY, |limit| i64::try_from(limit).unwrap_or(PRIORITY));
    // SAFETY: takes a plain policy constant.
    let highest = i64::from(unsafe { libc::sched_get_priority_max(libc::SCHED_FIFO) });
    let Ok(priority) = c_int::try_from(PRIORITY.min(limit).min(highest)) else {
        return false;
    };
    priority >= 1
        && set(
            libc::SCHED_FIFO | RESET_ON_FORK,
            libc::sched_param {
                sched_priority: priority,
            },
        )
}

/// Asks rtkit for realtime scheduling of the calling thread.
fn through_rtkit() -> io::Result<()> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut rtkit = Rtkit::connect()?;
    let priority = u32::try_from(PRIORITY.min(rtkit.max_priority()?)).map_err(|_| invalid())?;
    if priority == 0 {
        return Err(invalid());
    }
    let most = u64::try_from(rtkit.max_realtime_time()?).map_err(|_| invalid())?;
    // rtkit refuses a process whose RLIMIT_RTTIME is unlimited or above its maximum, soft or hard.
    // The limit also ends a process whose realtime thread runs that long without blocking. Lowering
    // the hard limit cannot be undone, and the limit binds only threads that run at a realtime
    // policy.
    let limit = getrlimit(Resource::Rttime);
    if limit.maximum.is_none_or(|maximum| maximum > most) {
        setrlimit(
            Resource::Rttime,
            Rlimit {
                current: Some(limit.current.map_or(most, |current| current.min(most))),
                maximum: Some(most),
            },
        )?;
    }
    let process = getpid().as_raw_pid();
    let thread = gettid().as_raw_pid();
    let id = |pid: i32| u64::try_from(pid).map_err(|_| invalid());
    rtkit.make_realtime(id(process)?, id(thread)?, priority)
}
