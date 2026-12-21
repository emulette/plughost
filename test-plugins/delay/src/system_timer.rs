//! An OS timer that advances only when the host pumps its native event loop.
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use objc2_core_foundation::{
        CFAbsoluteTimeGetCurrent, CFRetained, CFRunLoop, CFRunLoopTimer, CFRunLoopTimerContext,
        kCFRunLoopDefaultMode,
    };
    use std::ffi::c_void;

    pub(crate) struct SystemTimer {
        timer: CFRetained<CFRunLoopTimer>,
        _calls: Arc<AtomicU32>,
    }

    /// Counts a call of the timer.
    ///
    /// # Safety
    ///
    /// `context` is the `Arc<AtomicU32>` the timer was made with, still alive.
    unsafe extern "C-unwind" fn tick(_: *mut CFRunLoopTimer, context: *mut c_void) {
        // SAFETY: `context` is the timer's `Arc<AtomicU32>`, which the owner invalidates the timer
        // before releasing.
        unsafe { &*context.cast::<AtomicU32>() }.fetch_add(1, Ordering::Relaxed);
    }

    impl SystemTimer {
        pub(crate) fn new(calls: Arc<AtomicU32>) -> Self {
            let mut context = CFRunLoopTimerContext {
                version: 0,
                info: Arc::as_ptr(&calls).cast_mut().cast(),
                retain: None,
                release: None,
                copyDescription: None,
            };
            // SAFETY: `tick` reads `info` as the `Arc<AtomicU32>` the timer's owner keeps alive
            // until it invalidates the timer in `drop`.
            let timer = unsafe {
                CFRunLoopTimer::new(
                    None,
                    CFAbsoluteTimeGetCurrent() + 0.001,
                    0.001,
                    0,
                    0,
                    Some(tick),
                    &mut context,
                )
            }
            .unwrap();
            CFRunLoop::current()
                .unwrap()
                // SAFETY: the default mode is a constant CoreFoundation defines.
                .add_timer(Some(&timer), unsafe { kCFRunLoopDefaultMode });
            Self {
                timer,
                _calls: calls,
            }
        }
    }
    impl Drop for SystemTimer {
        fn drop(&mut self) {
            self.timer.invalidate();
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

    thread_local! {
        static TIMERS: RefCell<HashMap<usize, Arc<AtomicU32>>> = RefCell::new(HashMap::new());
    }
    pub(crate) struct SystemTimer(usize);

    extern "system" fn tick(_: HWND, _: u32, id: usize, _: u32) {
        TIMERS.with_borrow(|timers| {
            if let Some(calls) = timers.get(&id) {
                calls.fetch_add(1, Ordering::Relaxed);
            }
        });
    }
    impl SystemTimer {
        pub(crate) fn new(calls: Arc<AtomicU32>) -> Self {
            // SAFETY: a thread timer with no window; `tick` matches TIMERPROC.
            let id = unsafe { SetTimer(std::ptr::null_mut(), 0, 1, Some(tick)) };
            assert_ne!(id, 0);
            TIMERS.with_borrow_mut(|timers| timers.insert(id, calls));
            Self(id)
        }
    }
    impl Drop for SystemTimer {
        fn drop(&mut self) {
            // SAFETY: `self.0` is the thread timer `SetTimer` made, killed once.
            unsafe { KillTimer(std::ptr::null_mut(), self.0) };
            TIMERS.with_borrow_mut(|timers| timers.remove(&self.0));
        }
    }
}

pub(crate) use platform::SystemTimer;
