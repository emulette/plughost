//! The run loop a VST3 host gives plugins on Linux, which has no system event loop: plugins
//! register timers and file descriptor handlers with it through the host context, and the owning
//! thread serves them each time it serves the plugin.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use vst3::ComPtr;
use vst3::Steinberg::Linux::{
    FileDescriptor, IEventHandler, IEventHandlerTrait, IRunLoopTrait, ITimerHandler,
    ITimerHandlerTrait, TimerInterval,
};
use vst3::Steinberg::{kInvalidArgument, kResultFalse, kResultTrue, tresult};

use super::host::HostApplication;

/// The handlers registered with one host context.
#[derive(Default)]
pub(crate) struct RunLoop {
    registered: Mutex<Registered>,
}

#[derive(Default)]
struct Registered {
    handlers: Vec<(FileDescriptor, ComPtr<IEventHandler>)>,
    timers: Vec<Timer>,
    next_timer: u64,
}

struct Timer {
    id: u64,
    handler: ComPtr<ITimerHandler>,
    period: Duration,
    /// `None` for a period too long to fall due.
    due: Option<Instant>,
}

impl RunLoop {
    fn registered(&self) -> std::sync::MutexGuard<'_, Registered> {
        self.registered
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Calls the handlers whose descriptor is readable and the timers due at `now`, each without
    /// the registrations locked, so a handler may register and unregister. A timer falls due
    /// again a period after `now`, as in the SDK's own host. A handler unregistered by one called
    /// before it is not called.
    pub(crate) fn serve(&self, now: Instant) {
        for fd in self.readable() {
            let handler = self
                .registered()
                .handlers
                .iter()
                .find(|(registered, _)| *registered == fd)
                .map(|(_, handler)| handler.clone());
            if let Some(handler) = handler {
                // SAFETY: the registration holds a reference to the handler the plugin gave.
                unsafe { handler.onFDIsSet(fd) };
            }
        }
        let due: Vec<u64> = {
            let mut registered = self.registered();
            registered
                .timers
                .iter_mut()
                .filter(|timer| timer.due.is_some_and(|due| due <= now))
                .map(|timer| {
                    timer.due = now.checked_add(timer.period);
                    timer.id
                })
                .collect()
        };
        for id in due {
            let handler = self
                .registered()
                .timers
                .iter()
                .find(|timer| timer.id == id)
                .map(|timer| timer.handler.clone());
            if let Some(handler) = handler {
                // SAFETY: the registration holds a reference to the handler the plugin gave.
                unsafe { handler.onTimer() };
            }
        }
    }

    /// The registered descriptors that are readable now, or closed by their other end.
    fn readable(&self) -> Vec<FileDescriptor> {
        let mut polled: Vec<libc::pollfd> = self
            .registered()
            .handlers
            .iter()
            .map(|&(fd, _)| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        if polled.is_empty() {
            return Vec::new();
        }
        let Ok(count) = libc::nfds_t::try_from(polled.len()) else {
            return Vec::new();
        };
        // SAFETY: `polled` is a local array of `count` pollfd entries; a zero timeout returns at
        // once.
        if unsafe { libc::poll(polled.as_mut_ptr(), count, 0) } <= 0 {
            return Vec::new();
        }
        polled
            .iter()
            .filter(|entry| entry.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0)
            .map(|entry| entry.fd)
            .collect()
    }

    /// Releases every handler, which the owner does while the plugin's module is still loaded.
    pub(crate) fn clear(&self) {
        // Taken out first: a handler's release may call back into this run loop.
        let released = std::mem::take(&mut *self.registered());
        drop(released);
    }
}

impl IRunLoopTrait for HostApplication {
    unsafe fn registerEventHandler(
        &self,
        handler: *mut IEventHandler,
        fd: FileDescriptor,
    ) -> tresult {
        // SAFETY: the VST3 API's contract for the call: a handler that is not null is a valid
        // IEventHandler; this takes its own reference.
        let Some(handler) = (unsafe { vst3::ComRef::from_raw(handler) }) else {
            return kInvalidArgument;
        };
        let mut registered = self.run_loop.registered();
        if fd < 0 || registered.handlers.iter().any(|&(known, _)| known == fd) {
            return kInvalidArgument;
        }
        registered.handlers.push((fd, handler.to_com_ptr()));
        kResultTrue
    }

    /// Takes the handler off every descriptor it is registered for: the call names no descriptor,
    /// and JUCE plugins register one handler for several, unregister it once and then free it
    /// whatever references are left.
    unsafe fn unregisterEventHandler(&self, handler: *mut IEventHandler) -> tresult {
        if handler.is_null() {
            return kInvalidArgument;
        }
        // Released once the registrations are unlocked: a release may call back into this run loop.
        let removed: Vec<_> = self
            .run_loop
            .registered()
            .handlers
            .extract_if(.., |(_, known)| known.as_ptr() == handler)
            .collect();
        if removed.is_empty() {
            kResultFalse
        } else {
            kResultTrue
        }
    }

    unsafe fn registerTimer(
        &self,
        handler: *mut ITimerHandler,
        milliseconds: TimerInterval,
    ) -> tresult {
        if milliseconds == 0 {
            return kInvalidArgument;
        }
        // SAFETY: the VST3 API's contract for the call: a handler that is not null is a valid
        // ITimerHandler; this takes its own reference.
        let Some(handler) = (unsafe { vst3::ComRef::from_raw(handler) }) else {
            return kInvalidArgument;
        };
        let period = Duration::from_millis(milliseconds);
        let mut registered = self.run_loop.registered();
        let id = registered.next_timer;
        registered.next_timer = id.wrapping_add(1);
        registered.timers.push(Timer {
            id,
            handler: handler.to_com_ptr(),
            period,
            due: Instant::now().checked_add(period),
        });
        kResultTrue
    }

    unsafe fn unregisterTimer(&self, handler: *mut ITimerHandler) -> tresult {
        if handler.is_null() {
            return kInvalidArgument;
        }
        let removed = {
            let mut registered = self.run_loop.registered();
            let index = registered
                .timers
                .iter()
                .position(|timer| timer.handler.as_ptr() == handler);
            index.map(|index| registered.timers.remove(index))
        };
        if removed.is_some() {
            kResultTrue
        } else {
            kResultFalse
        }
    }
}

#[cfg(test)]
#[path = "run_loop_tests.rs"]
mod tests;
