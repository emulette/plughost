//! The run loop a VST3 host gives plugins on Linux, which has no system event loop: plugins
//! register timers and file descriptor handlers with it through the host context or the editor's
//! frame, and the owning thread serves them each time it serves the plugin.
//!
//! Every context and frame given to the plugins of one library registers with the same run loop.
//! The library may keep the one it was given first or last for all its plugins, as the SDK's
//! factory does, and unregister at one what it registered at another.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use vst3::ComPtr;
use vst3::Steinberg::Linux::{
    FileDescriptor, IEventHandler, IEventHandlerTrait, IRunLoopTrait, ITimerHandler,
    ITimerHandlerTrait, TimerInterval,
};
use vst3::Steinberg::{kInvalidArgument, kResultFalse, kResultTrue, tresult};

use super::editor::PlugFrame;
use super::host::HostApplication;
use crate::timers::next_due;

thread_local! {
    /// The run loops of the libraries this thread loaded, by their handles, which are the same
    /// however often a library is loaded.
    static LIBRARIES: RefCell<Vec<(*mut c_void, Weak<RunLoop>)>> = const { RefCell::new(Vec::new()) };
}

/// The handlers registered with the host contexts and editor frames of one library.
#[derive(Default)]
pub(crate) struct RunLoop {
    registered: Mutex<Registered>,
    /// The loaded modules of the library.
    modules: AtomicUsize,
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
    /// The run loop of the library with this handle, for one more module loaded from it, which
    /// calls [`RunLoop::leave`] before it is unloaded.
    pub(crate) fn enter(library: *mut c_void) -> Arc<RunLoop> {
        let run_loop = LIBRARIES.with_borrow_mut(|libraries| {
            libraries.retain(|(_, run_loop)| run_loop.strong_count() > 0);
            let known = libraries
                .iter()
                .find(|(known, _)| *known == library)
                .and_then(|(_, run_loop)| run_loop.upgrade());
            known.unwrap_or_else(|| {
                let run_loop = Arc::new(RunLoop::default());
                libraries.push((library, Arc::downgrade(&run_loop)));
                run_loop
            })
        });
        run_loop.modules.fetch_add(1, Ordering::Relaxed);
        run_loop
    }

    /// Releases every handler as the library's last module leaves.
    pub(crate) fn leave(&self) {
        if self.modules.fetch_sub(1, Ordering::Relaxed) == 1 {
            // Taken out first: a handler's release may call back into this run loop.
            let released = std::mem::take(&mut *self.registered());
            drop(released);
        }
    }

    /// Whether several modules share it, whose plugins may all have handlers here.
    pub(crate) fn is_shared(&self) -> bool {
        self.modules.load(Ordering::Relaxed) > 1
    }

    fn registered(&self) -> std::sync::MutexGuard<'_, Registered> {
        self.registered
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Calls the handlers whose descriptor is readable and the timers due at `now`, each without
    /// the registrations locked, so a handler may register and unregister. A timer falls due
    /// again as [`next_due`] has it. A handler unregistered by one called before it is not called.
    pub(crate) fn serve(&self, now: Instant) {
        for (fd, readable) in self.readable() {
            let handler = self
                .registered()
                .handlers
                .iter()
                .find(|(registered, handler)| *registered == fd && handler.as_ptr() == readable)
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
                .filter_map(|timer| {
                    let due = timer.due.filter(|due| *due <= now)?;
                    timer.due = next_due(due, timer.period, now);
                    Some(timer.id)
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

    /// Adds the registered descriptors to `descriptors`, each with the `poll` events its handlers
    /// wait for, and returns when the next timer falls due.
    pub(crate) fn wakes(&self, descriptors: &mut Vec<(FileDescriptor, i16)>) -> Option<Instant> {
        let registered = self.registered();
        descriptors.extend(
            registered
                .handlers
                .iter()
                .map(|&(fd, _)| (fd, libc::POLLIN)),
        );
        registered.timers.iter().filter_map(|timer| timer.due).min()
    }

    /// The registered descriptors that are readable now, or closed by their other end, each with
    /// its handlers.
    fn readable(&self) -> Vec<(FileDescriptor, *mut IEventHandler)> {
        let mut handlers: Vec<_> = self
            .registered()
            .handlers
            .iter()
            .map(|(fd, handler)| (*fd, handler.as_ptr()))
            .collect();
        // One registered twice is called once.
        handlers.sort_unstable();
        handlers.dedup();
        let ready = crate::descriptors::ready(handlers.iter().map(|&(fd, _)| (fd, libc::POLLIN)));
        handlers.retain(|&(fd, _)| ready.iter().any(|&(readable, _)| readable == fd));
        handlers
    }

    /// # Safety
    ///
    /// `handler` is null or a live event handler.
    unsafe fn register_event_handler(
        &self,
        handler: *mut IEventHandler,
        fd: FileDescriptor,
    ) -> tresult {
        // SAFETY: the VST3 API's contract for the call: a handler that is not null is a valid
        // IEventHandler; this takes its own reference.
        let Some(handler) = (unsafe { vst3::ComRef::from_raw(handler) }) else {
            return kInvalidArgument;
        };
        if fd < 0 {
            return kInvalidArgument;
        }
        // One registered again for the descriptor is unregistered as often, as in JUCE's host: a
        // library may take its handler from one context to another by registering it there first.
        self.registered().handlers.push((fd, handler.to_com_ptr()));
        kResultTrue
    }

    /// Takes one registration of the handler off every descriptor it is registered for: the call
    /// names no descriptor, and JUCE plugins register one handler for several, unregister it once
    /// and then free it whatever references are left.
    fn unregister_event_handler(&self, handler: *mut IEventHandler) -> tresult {
        if handler.is_null() {
            return kInvalidArgument;
        }
        // Released once the registrations are unlocked: a release may call back into this run loop.
        let mut descriptors = Vec::new();
        let removed: Vec<_> = self
            .registered()
            .handlers
            .extract_if(.., |(fd, known)| {
                let first = known.as_ptr() == handler && !descriptors.contains(fd);
                if first {
                    descriptors.push(*fd);
                }
                first
            })
            .collect();
        if removed.is_empty() {
            kResultFalse
        } else {
            kResultTrue
        }
    }

    /// # Safety
    ///
    /// `handler` is null or a live timer handler.
    unsafe fn register_timer(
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
        let mut registered = self.registered();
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

    fn unregister_timer(&self, handler: *mut ITimerHandler) -> tresult {
        if handler.is_null() {
            return kInvalidArgument;
        }
        let removed = {
            let mut registered = self.registered();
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

/// An object plugins find a run loop at.
pub(crate) trait RunLoopOwner {
    fn run_loop(&self) -> &RunLoop;
}

/// Gives `$owner` the interface over the run loop it owns.
macro_rules! serves_run_loop {
    ($owner:ty) => {
        impl IRunLoopTrait for $owner {
            unsafe fn registerEventHandler(
                &self,
                handler: *mut IEventHandler,
                fd: FileDescriptor,
            ) -> tresult {
                // SAFETY: the VST3 API's contract for the call: a handler that is not null is
                // live.
                unsafe { self.run_loop().register_event_handler(handler, fd) }
            }

            unsafe fn unregisterEventHandler(&self, handler: *mut IEventHandler) -> tresult {
                self.run_loop().unregister_event_handler(handler)
            }

            unsafe fn registerTimer(
                &self,
                handler: *mut ITimerHandler,
                milliseconds: TimerInterval,
            ) -> tresult {
                // SAFETY: the VST3 API's contract for the call: a handler that is not null is
                // live.
                unsafe { self.run_loop().register_timer(handler, milliseconds) }
            }

            unsafe fn unregisterTimer(&self, handler: *mut ITimerHandler) -> tresult {
                self.run_loop().unregister_timer(handler)
            }
        }
    };
}

serves_run_loop!(HostApplication);
serves_run_loop!(PlugFrame);

#[cfg(test)]
#[path = "run_loop_tests.rs"]
mod tests;
