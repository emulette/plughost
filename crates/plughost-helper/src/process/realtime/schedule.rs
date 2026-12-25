//! The realtime worker's scheduling, for as long as it runs. The worker takes the system's realtime
//! scheduling ([`Realtime`]). On macOS it also joins a workgroup interval of its own, which it
//! starts and finishes around each quantum, and holds a latency-critical activity that keeps App
//! Nap away from the helper. Each is undone when the worker stops. A part the system refuses leaves
//! the worker as it was and is reported in the helper's diagnostics.
//!
//! Where rtkit gives the worker its scheduling, the limit it needs on the process also ends a
//! helper whose plugin hangs in a quantum. A worker that completes its quanta blocks on the doorbell
//! between them and stays within it.
//!
//! An Audio Unit whose own realtime threads should join the worker's workgroup learns of it from
//! the system, which calls the unit's render context observer on the worker before a render in
//! another workgroup than the last. The helper does not call the observer: Apple reserves it to
//! the system.

use std::time::Duration;

use plughost_thread::Realtime;

use crate::Responder;

/// The worker's scheduling, undone on drop.
pub(super) struct Schedule {
    /// Each quantum's deadline after its submission, in
    /// [`clock`](plughost_core::ipc::shared::clock) ticks.
    deadline: u64,
    platform: platform::Schedule,
    /// Declared last, so that the thread returns to its policy after `platform` is undone.
    _realtime: Option<Realtime>,
}

impl Schedule {
    /// Schedules the calling thread for quanta of `quantum` that must complete within
    /// `deadline` ticks of their submission.
    pub(super) fn enter(quantum: Duration, deadline: u64, responder: &Responder) -> Schedule {
        let realtime = Realtime::enter(quantum).ok();
        if realtime.is_none() {
            responder.warn(if cfg!(target_os = "macos") {
                "the realtime worker did not get the time-constraint policy and runs at its default priority"
            } else if cfg!(windows) {
                "the realtime worker could not join the MMCSS Pro Audio task and runs at its default priority"
            } else {
                "the realtime worker got a realtime policy neither from RLIMIT_RTPRIO nor from rtkit and runs at its default priority"
            });
        }
        Schedule {
            deadline,
            platform: platform::Schedule::enter(responder),
            _realtime: realtime,
        }
    }

    /// Marks the work on a quantum submitted at `submitted_at` until the returned guard drops.
    pub(super) fn interval(&self, submitted_at: u64) -> Interval<'_> {
        Interval {
            started: self
                .platform
                .start(submitted_at, submitted_at.saturating_add(self.deadline)),
            schedule: self,
        }
    }
}

/// One quantum's work.
pub(super) struct Interval<'a> {
    schedule: &'a Schedule,
    started: bool,
}

impl Drop for Interval<'_> {
    fn drop(&mut self) {
        if self.started {
            self.schedule.platform.finish();
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{c_char, c_int, c_void};

    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

    use crate::Responder;

    const OS_CLOCK_MACH_ABSOLUTE_TIME: u32 = 32;
    const WORKGROUP_NAME: &std::ffi::CStr = c"plughost realtime";
    const ACTIVITY_REASON: &str = "plughost realtime processing";

    /// `os_workgroup_join_token_s` on 64-bit targets.
    #[repr(C)]
    struct JoinToken {
        sig: u32,
        opaque: [u8; 36],
    }

    #[link(name = "AudioToolbox", kind = "framework")]
    unsafe extern "C" {
        fn AudioWorkIntervalCreate(
            name: *const c_char,
            clock: u32,
            attr: *const c_void,
        ) -> *mut c_void;
    }

    unsafe extern "C" {
        fn os_workgroup_join(workgroup: *mut c_void, token: *mut JoinToken) -> c_int;
        fn os_workgroup_leave(workgroup: *mut c_void, token: *mut JoinToken);
        fn os_workgroup_interval_start(
            workgroup: *mut c_void,
            start: u64,
            deadline: u64,
            data: *mut c_void,
        ) -> c_int;
        fn os_workgroup_interval_finish(workgroup: *mut c_void, data: *mut c_void) -> c_int;
        fn os_release(object: *mut c_void);
    }

    /// The joined workgroup interval and its join token.
    struct Workgroup {
        interval: *mut c_void,
        token: JoinToken,
    }

    pub(super) struct Schedule {
        workgroup: Option<Workgroup>,
        activity: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    impl Schedule {
        pub(super) fn enter(responder: &Responder) -> Schedule {
            let workgroup = join();
            if workgroup.is_none() {
                responder.warn("the realtime worker could not join a workgroup interval");
            }
            let options = NSActivityOptions::LatencyCritical
                | NSActivityOptions::UserInitiatedAllowingIdleSystemSleep;
            let activity = NSProcessInfo::processInfo()
                .beginActivityWithOptions_reason(options, &NSString::from_str(ACTIVITY_REASON));
            Schedule {
                workgroup,
                activity,
            }
        }

        /// Starts a workgroup interval; whether it started.
        pub(super) fn start(&self, start: u64, deadline: u64) -> bool {
            self.workgroup.as_ref().is_some_and(|workgroup| {
                // SAFETY: this thread joined the interval, which lives until `self` drops.
                unsafe {
                    os_workgroup_interval_start(
                        workgroup.interval,
                        start,
                        deadline,
                        std::ptr::null_mut(),
                    ) == 0
                }
            })
        }

        pub(super) fn finish(&self) {
            if let Some(workgroup) = &self.workgroup {
                // SAFETY: as in `start`, after an interval started.
                unsafe { os_workgroup_interval_finish(workgroup.interval, std::ptr::null_mut()) };
            }
        }
    }

    impl Drop for Schedule {
        fn drop(&mut self) {
            if let Some(mut workgroup) = self.workgroup.take() {
                // SAFETY: this thread joined the interval with `token`; leaving releases nothing
                // else, and the interval's own reference is released last.
                unsafe {
                    os_workgroup_leave(workgroup.interval, &mut workgroup.token);
                    os_release(workgroup.interval);
                }
            }
            // SAFETY: the activity came from `beginActivityWithOptions_reason`.
            unsafe { NSProcessInfo::processInfo().endActivity(&self.activity) };
        }
    }

    /// Creates a workgroup interval on the mach clock and joins it.
    fn join() -> Option<Workgroup> {
        // SAFETY: the name is a static C string and the attributes default.
        let interval = unsafe {
            AudioWorkIntervalCreate(
                WORKGROUP_NAME.as_ptr(),
                OS_CLOCK_MACH_ABSOLUTE_TIME,
                std::ptr::null(),
            )
        };
        if interval.is_null() {
            return None;
        }
        let mut workgroup = Workgroup {
            interval,
            token: JoinToken {
                sig: 0,
                opaque: [0; 36],
            },
        };
        // SAFETY: a valid interval, and a token of the size the system expects.
        if unsafe { os_workgroup_join(workgroup.interval, &mut workgroup.token) } != 0 {
            // SAFETY: the interval was created retained and is not used again.
            unsafe { os_release(workgroup.interval) };
            return None;
        }
        Some(workgroup)
    }
}

/// Only macOS has workgroup intervals and App Nap.
#[cfg(not(target_os = "macos"))]
mod platform {
    use crate::Responder;

    pub(super) struct Schedule;

    impl Schedule {
        pub(super) fn enter(_responder: &Responder) -> Schedule {
            Schedule
        }

        pub(super) fn start(&self, _start: u64, _deadline: u64) -> bool {
            false
        }

        pub(super) fn finish(&self) {}
    }
}
