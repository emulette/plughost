use std::ffi::c_int;
use std::time::Duration;

use crate::RealtimeError;

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut Timebase) -> c_int;
}

pub(super) struct Schedule;

impl Schedule {
    pub(super) fn enter(period: Duration) -> Result<Schedule, RealtimeError> {
        if !time_constraint(ticks(period)) {
            return Err(RealtimeError::Refused);
        }
        Ok(Schedule)
    }
}

impl Drop for Schedule {
    fn drop(&mut self) {
        default_policy();
    }
}

/// Mach absolute time ticks in `duration`, rounded down, or `u32::MAX`, the longest period a policy
/// holds.
fn ticks(duration: Duration) -> u32 {
    let mut timebase = Timebase { numer: 0, denom: 0 };
    // SAFETY: fills the struct; it never fails on macOS.
    unsafe { mach_timebase_info(&mut timebase) };
    // One tick is `numer / denom` nanoseconds.
    (duration.as_nanos() * u128::from(timebase.denom) / u128::from(timebase.numer))
        .try_into()
        .unwrap_or(u32::MAX)
}

/// Takes the time-constraint policy for periods of `quantum` ticks, of which the work may
/// take half; whether the system granted it.
fn time_constraint(quantum: u32) -> bool {
    let mut policy = libc::thread_time_constraint_policy {
        period: quantum,
        computation: quantum / 2,
        constraint: quantum,
        preemptible: 1,
    };
    set_policy(
        libc::THREAD_TIME_CONSTRAINT_POLICY,
        (&raw mut policy).cast(),
        libc::THREAD_TIME_CONSTRAINT_POLICY_COUNT,
    )
}

/// Returns the thread to the standard policy.
fn default_policy() {
    let mut policy = libc::thread_standard_policy { no_data: 0 };
    set_policy(
        libc::THREAD_STANDARD_POLICY,
        (&raw mut policy).cast(),
        libc::THREAD_STANDARD_POLICY_COUNT as u32,
    );
}

fn set_policy(flavor: c_int, policy: libc::thread_policy_t, count: u32) -> bool {
    // SAFETY: `policy` points to `count` words of the flavor's policy, for this thread.
    unsafe {
        libc::thread_policy_set(
            libc::pthread_mach_thread_np(libc::pthread_self()),
            flavor as u32,
            policy,
            count,
        ) == libc::KERN_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_period_longer_than_a_policy_holds_is_the_longest_it_holds() {
        assert_eq!(ticks(Duration::MAX), u32::MAX);
        assert!(ticks(Duration::from_millis(5)) < ticks(Duration::from_millis(10)));
    }
}
