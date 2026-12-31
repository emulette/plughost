//! The OS event loop the helper's main thread runs between requests.

#[cfg(target_os = "macos")]
mod platform {
    use std::cell::{Cell, RefCell};

    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy, NSEventMask,
        NSRunningApplication, NSWorkspace,
    };
    use objc2_core_foundation::{
        CFRetained, CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, CFRunLoopSource,
        CFRunLoopSourceContext, kCFRunLoopCommonModes, kCFRunLoopDefaultMode,
    };
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode};

    unsafe extern "C" {
        // objc2-app-kit's NSApp function calls sharedApplication, creating it unconditionally.
        #[link_name = "NSApp"]
        static APPLICATION: *mut NSApplication;
    }

    thread_local! {
        /// The application that was frontmost when the helper last brought itself to the front.
        static PREVIOUS: Cell<Option<Retained<NSRunningApplication>>> = const { Cell::new(None) };
        static LAUNCHED: Cell<bool> = const { Cell::new(false) };
    }

    /// Plugins create windows, timers, and dialogs, which need an application object. The helper
    /// is a background (`LSUIElement`) application.
    pub(crate) struct Runtime;

    fn application(mtm: MainThreadMarker) -> Retained<NSApplication> {
        let app = NSApplication::sharedApplication(mtm);
        if !LAUNCHED.replace(true) {
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            app.finishLaunching();
        }
        app
    }

    pub(crate) fn init(host: bool) -> std::io::Result<Runtime> {
        if let Some(mtm) = MainThreadMarker::new() {
            WAKER.get_or_init(|| Waker::new(mtm));
            if host {
                application(mtm);
            }
        }
        Ok(Runtime)
    }

    /// Wakes the main thread from [`wait`] from any thread. A run loop wakeup alone is lost when
    /// the main thread is not asleep yet; the signaled source stays signaled until the run loop
    /// handles it.
    struct Waker {
        source: CFRetained<CFRunLoopSource>,
        run_loop: CFRetained<CFRunLoop>,
    }

    // SAFETY: signaling a run loop source and waking a run loop are thread-safe.
    unsafe impl Send for Waker {}
    // SAFETY: as for Send: shared references only signal the source and wake the run loop.
    unsafe impl Sync for Waker {}

    static WAKER: std::sync::OnceLock<Waker> = std::sync::OnceLock::new();

    thread_local! {
        /// How many runs of the main run loop are in progress, one inside the other.
        static DEPTH: Cell<u32> = const { Cell::new(0) };
        /// The helper's own loop is running the run loop: waiting for a request or pumping. A
        /// run it started is not nested; runs inside it, or started while it handles a request
        /// or an event, are.
        static OUTER: Cell<bool> = const { Cell::new(false) };
        /// The helper handles a request.
        static REQUEST: Cell<bool> = const { Cell::new(false) };
        /// How many loops the helper runs for a plugin as its own: a panel's.
        static INTERACTIVE: Cell<u32> = const { Cell::new(0) };
        /// For each run of the main run loop in progress, innermost last, whether it is a wait.
        static RUNS: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    }

    /// Counts the runs of the main run loop. One in the default mode that host code starts while
    /// the helper handles a request, as an Audio Unit's wait for its listeners or its
    /// instantiation does, is a wait, not a loop nested in the helper's: no events are taken
    /// in it, so no one can act in it, as a plugin's dialog, menu or panel lets one.
    extern "C-unwind" fn counted(
        _observer: *mut CFRunLoopObserver,
        activity: CFRunLoopActivity,
        _info: *mut std::ffi::c_void,
    ) {
        if activity.contains(CFRunLoopActivity::Entry) {
            let wait = REQUEST.get()
                && INTERACTIVE.get() == 0
                && CFRunLoop::main()
                    .and_then(|main| main.current_mode())
                    // SAFETY: the run loop mode is a constant CoreFoundation defines.
                    .is_some_and(|mode| Some(&*mode) == unsafe { kCFRunLoopDefaultMode });
            RUNS.with_borrow_mut(|runs| runs.push(wait));
            if !wait {
                DEPTH.set(DEPTH.get() + 1);
            }
        } else if activity.contains(CFRunLoopActivity::Exit)
            && RUNS.with_borrow_mut(Vec::pop) == Some(false)
        {
            DEPTH.set(DEPTH.get().saturating_sub(1));
        }
    }

    /// Handles a request: runs of the run loop in it in the default mode are waits.
    pub(crate) fn handling<R>(handle: impl FnOnce() -> R) -> R {
        let previous = REQUEST.replace(true);
        let result = handle();
        REQUEST.set(previous);
        result
    }

    /// Runs a loop the helper runs for a plugin in the default mode, which counts as nested.
    pub(crate) fn interactive<R>(run: impl FnOnce() -> R) -> R {
        INTERACTIVE.set(INTERACTIVE.get() + 1);
        let result = run();
        INTERACTIVE.set(INTERACTIVE.get() - 1);
        result
    }

    /// Whether the innermost run of the main run loop is a wait, in which nothing a plugin does
    /// for someone acting should run.
    pub(crate) fn in_wait() -> bool {
        RUNS.with_borrow(|runs| runs.last() == Some(&true))
    }

    /// How many loops are nested in the helper's own on the main thread: a dialog's, a menu's,
    /// a panel's. Call it on the main thread, from inside such a loop or between requests.
    pub(crate) fn nested_depth() -> u32 {
        DEPTH.get().saturating_sub(u32::from(OUTER.get()))
    }

    /// Runs `run` as the helper's own run of the run loop.
    fn outer<R>(run: impl FnOnce() -> R) -> R {
        let previous = OUTER.replace(true);
        let result = run();
        OUTER.set(previous);
        result
    }

    extern "C-unwind" fn woken(_info: *mut std::ffi::c_void) {}

    impl Waker {
        fn new(_mtm: MainThreadMarker) -> Waker {
            let mut context = CFRunLoopSourceContext {
                version: 0,
                info: std::ptr::null_mut(),
                retain: None,
                release: None,
                copyDescription: None,
                equal: None,
                hash: None,
                schedule: None,
                cancel: None,
                perform: Some(woken),
            };
            // SAFETY: the context is a valid version 0 context, copied by the call.
            let source = unsafe { CFRunLoopSource::new(None, 0, &mut context) }
                .expect(crate::errors::RUN_LOOP_SOURCE);
            let run_loop = CFRunLoop::main().expect(crate::errors::MAIN_RUN_LOOP);
            // SAFETY: the run loop mode is a constant CoreFoundation defines.
            run_loop.add_source(Some(&source), unsafe { kCFRunLoopDefaultMode });
            // SAFETY: the callout matches the observer's signature and takes no context.
            let observer = unsafe {
                CFRunLoopObserver::new(
                    None,
                    (CFRunLoopActivity::Entry | CFRunLoopActivity::Exit).0,
                    true,
                    0,
                    Some(counted),
                    std::ptr::null_mut(),
                )
            }
            .expect("Core Foundation could not create a run loop observer");
            // SAFETY: the run loop mode is a constant CoreFoundation defines.
            run_loop.add_observer(Some(&observer), unsafe { kCFRunLoopCommonModes });
            Waker { source, run_loop }
        }
    }

    /// Brings the helper to the front, so editors and the dialogs plugins show can be used. The
    /// application that was frontmost gets the activation back once the helper shows no windows.
    pub(crate) fn activate() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = application(mtm);
        remember_front();
        #[expect(
            deprecated,
            reason = "the cooperative `activate` replacing it can leave another app frontmost"
        )]
        app.activateIgnoringOtherApps(true);
    }

    /// Remembers the frontmost application, which gets the activation back once the helper shows
    /// no windows, should a click in a window it shows without activating make it active.
    pub(crate) fn remember_front() {
        let previous = NSWorkspace::sharedWorkspace().frontmostApplication();
        if let Some(previous) =
            previous.filter(|app| *app != NSRunningApplication::currentApplication())
        {
            PREVIOUS.set(Some(previous));
        }
    }

    /// An accessory application stays active after its last window closes, which leaves key input
    /// with no window to go to. Returns the activation to the application that had it.
    fn return_activation(app: &NSApplication) {
        if !app.isActive()
            || app
                .windows()
                .iter()
                .any(|window| window.isVisible() || window.isMiniaturized())
        {
            return;
        }
        if let Some(previous) = PREVIOUS.take() {
            previous.activateWithOptions(NSApplicationActivationOptions::empty());
        }
    }

    /// Runs `work` in an autorelease pool. The helper's threads never return to a run loop that
    /// drains one, so objects AppKit, Audio Units and plugins autorelease there, closed editor
    /// windows among them, would otherwise live until the thread exits.
    pub(crate) fn with_pool<R>(work: impl FnOnce() -> R) -> R {
        objc2::rc::autoreleasepool(|_| work())
    }

    /// Waits up to `timeout` on the main run loop until a run loop source, an event or [`wake`]
    /// comes, then handles the events that are ready. Run loop sources, timers and the main
    /// queue run while the helper waits for requests, not only when it pumps.
    pub(crate) fn wait(timeout: std::time::Duration) {
        // SAFETY: runs the main run loop on the main thread in a constant mode.
        outer(|| unsafe {
            CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, timeout.as_secs_f64(), true)
        });
        pump();
    }

    /// Wakes the main thread from [`wait`], from any thread: a request is waiting for it.
    pub(crate) fn wake() {
        if let Some(waker) = WAKER.get() {
            waker.source.signal();
            waker.run_loop.wake_up();
        }
    }

    /// Handles the events and run loop sources that are ready, without waiting, then returns the
    /// activation if the last window closed.
    pub(crate) fn pump() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        // SAFETY: AppKit's application pointer is inspected only on the main thread. A scan
        // does not need an application unless a plugin created one or an interactive retry did.
        if unsafe { APPLICATION.is_null() } {
            // SAFETY: runs the main run loop on the main thread in a constant mode.
            outer(|| unsafe { CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, 0.0, true) });
            return;
        }
        let app = application(mtm);
        let now = NSDate::now();
        loop {
            // SAFETY: `app` is the main thread's application and `now` a live date.
            let event = outer(|| unsafe {
                app.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&now),
                    NSDefaultRunLoopMode,
                    true,
                )
            });
            match event {
                Some(event) => app.sendEvent(&event),
                None => break,
            }
        }
        return_activation(&app);
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
    };

    use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_NOREMOVE,
        PM_QS_SENDMESSAGE, PM_REMOVE, PeekMessageW, QS_SENDMESSAGE, TranslateMessage, WM_PAINT,
    };

    pub(crate) struct Runtime;

    impl Drop for Runtime {
        fn drop(&mut self) {
            // SAFETY: balances the CoInitializeEx that made this value, on the same thread.
            unsafe { CoUninitialize() };
        }
    }

    pub(crate) fn init(_host: bool) -> std::io::Result<Runtime> {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
        };
        // A crashed plugin must exit so the host can report it, rather than wait in a system dialog.
        // SAFETY: SetErrorMode takes plain flags.
        unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
        // Plugin editors use COM services (including WIC and drag/drop) on the owning thread.
        // SAFETY: initializes COM on this thread with no reserved pointer; `Runtime` uninitializes
        // it.
        let result = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if result < 0 {
            return Err(std::io::Error::other(format!(
                "{}: {result:#x}",
                "could not initialize the helper's COM apartment"
            )));
        }
        Ok(Runtime)
    }

    /// Foreground permission is granted by the application before an interactive request.
    pub(crate) fn activate() {}

    /// The Windows helper waits for requests on its channel, which wakes it.
    pub(crate) fn wake() {}

    /// Runs `work`; Windows has no autorelease pools.
    pub(crate) fn with_pool<R>(work: impl FnOnce() -> R) -> R {
        work()
    }

    /// Dispatches the messages waiting for this thread, without waiting. Windows hands out
    /// `WM_PAINT` only once no other message waits, and again for as long as a window has a part
    /// to paint; one dispatched ends the pump, so a window that is made to paint again as it paints
    /// cannot keep the thread from its requests. It paints again at the next pump.
    pub(crate) fn pump() {
        // SAFETY: MSG is plain C data PeekMessageW fills in.
        let mut message: MSG = unsafe { std::mem::zeroed() };
        // SAFETY: `message` is a local MSG the calls fill and read on this thread.
        unsafe {
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
                if message.message == WM_PAINT {
                    break;
                }
            }
        }
    }

    /// An unnamed auto-reset event, initially unsignaled, that another thread sets to end
    /// [`wait_sent`].
    pub(crate) fn signal() -> std::io::Result<OwnedHandle> {
        // SAFETY: creates a new event with default security.
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the new handle is owned here.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    pub(crate) fn raise(signal: &OwnedHandle) {
        // SAFETY: the event is live.
        unsafe { SetEvent(signal.as_raw_handle()) };
    }

    /// Returns once `signal` is set, or once another thread sent this one messages, which it
    /// handles first: a plugin that sends the main thread a message from its processing waits
    /// for them. Posted messages stay queued for the event loop.
    pub(crate) fn wait_sent(signal: &OwnedHandle) {
        let handle = signal.as_raw_handle();
        // SAFETY: one live event handle; MSG is plain C data PeekMessageW fills in, and a peek
        // limited to sent messages removes nothing from the queue.
        unsafe {
            MsgWaitForMultipleObjectsEx(1, &handle, INFINITE, QS_SENDMESSAGE, MWMO_INPUTAVAILABLE);
            let mut message: MSG = std::mem::zeroed();
            PeekMessageW(
                &mut message,
                std::ptr::null_mut(),
                0,
                0,
                PM_NOREMOVE | PM_QS_SENDMESSAGE,
            );
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::os::fd::{BorrowedFd, OwnedFd, RawFd};
    use std::sync::OnceLock;
    use std::time::Duration;

    use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};

    /// Readable from [`wake`] until the next [`wait`] returns.
    static WAKER: OnceLock<OwnedFd> = OnceLock::new();

    pub(crate) struct Runtime;

    pub(crate) fn init(_host: bool) -> std::io::Result<Runtime> {
        let waker = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        WAKER.get_or_init(|| waker);
        Ok(Runtime)
    }

    pub(crate) fn activate() {}

    /// Ends the current or the next [`wait`].
    pub(crate) fn wake() {
        if let Some(waker) = WAKER.get() {
            let _ = rustix::io::write(waker, &1u64.to_ne_bytes());
        }
    }

    /// Waits until [`wake`] was called, one of `descriptors` has one of the `poll` events it is
    /// given with, or `timeout` has passed; whether it was not [`wake`] that ended the wait.
    pub(crate) fn wait(descriptors: &[(RawFd, i16)], timeout: Duration) -> bool {
        let Some(waker) = WAKER.get() else {
            return true;
        };
        const UNASKED: PollFlags = PollFlags::HUP.union(PollFlags::ERR).union(PollFlags::NVAL);
        let deadline = std::time::Instant::now() + timeout;
        let mut waited = vec![PollFd::new(waker, PollFlags::IN)];
        waited.extend(descriptors.iter().map(|&(fd, events)| {
            // SAFETY: a plugin's descriptor stays open while it is registered, and `poll` only
            // reports one that is not.
            let fd = unsafe { BorrowedFd::borrow_raw(fd) };
            PollFd::from_borrowed_fd(fd, PollFlags::from_bits_retain(events as u16))
        }));
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let Ok(left) = Timespec::try_from(left) else {
                return true;
            };
            match poll(&mut waited, Some(&left)) {
                Ok(0) => return true,
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => return true,
            }
            if waited[0].revents().contains(PollFlags::IN) {
                let _ = rustix::io::read(waker, &mut [0; 8]);
                return false;
            }
            if waited.iter().any(|fd| !UNASKED.contains(fd.revents())) {
                return true;
            }
            // One whose other end closed, or that is closed itself, has events forever.
            waited.retain(|fd| fd.revents().is_empty());
        }
    }

    pub(crate) fn with_pool<R>(work: impl FnOnce() -> R) -> R {
        work()
    }

    /// Editor windows read their own events as they are served; those of closed editors go here.
    pub(crate) fn pump() {
        crate::editor::destroy_closed();
    }
}

#[cfg(target_os = "linux")]
pub(crate) use platform::wait;
pub(crate) use platform::{activate, init, pump, wake, with_pool};
#[cfg(target_os = "macos")]
pub(crate) use platform::{handling, in_wait, interactive, nested_depth, remember_front, wait};
#[cfg(target_os = "windows")]
pub(crate) use platform::{raise, signal, wait_sent};

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::thread;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_MESSAGE, RegisterClassW, SendMessageW,
        WM_NULL, WM_PAINT, WNDCLASSW, WS_POPUP, WS_VISIBLE,
    };

    use super::{pump, raise, signal, wait_sent};

    /// The paints of the window that is made to paint again as it paints.
    static PAINTS: AtomicU32 = AtomicU32::new(0);

    /// Paints, then makes the whole window to be painted again, as an editor that draws each
    /// frame on its paint does.
    ///
    /// # Safety
    ///
    /// Called by Windows as a window procedure, with a window of the class it is registered for
    /// and the message's own parameters.
    unsafe extern "system" fn paint_again(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message != WM_PAINT {
            // SAFETY: the arguments are those Windows gave this window procedure.
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: `window` is the window being painted; `paint` is a local the calls fill and read.
        unsafe {
            BeginPaint(window, &mut paint);
            EndPaint(window, &paint);
            InvalidateRect(window, std::ptr::null(), 0);
        }
        PAINTS.fetch_add(1, Ordering::Relaxed);
        0
    }

    #[test]
    #[ignore = "opens a window"]
    fn a_window_made_to_paint_again_as_it_paints_lets_the_pump_return() {
        let name: Vec<u16> = "plughost-paint-again".encode_utf16().chain([0]).collect();
        let class = WNDCLASSW {
            lpfnWndProc: Some(paint_again),
            lpszClassName: name.as_ptr(),
            ..WNDCLASSW::default()
        };
        // SAFETY: the class's name outlives the class's windows, all made and destroyed here.
        assert_ne!(unsafe { RegisterClassW(&class) }, 0);
        // SAFETY: a window of the class just registered, on this thread.
        let window = unsafe {
            CreateWindowExW(
                0,
                name.as_ptr(),
                std::ptr::null(),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                100,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!window.is_null());
        pump();
        assert_eq!(PAINTS.load(Ordering::Relaxed), 1);
        pump();
        assert_eq!(
            PAINTS.load(Ordering::Relaxed),
            2,
            "it paints again at the next pump"
        );
        // SAFETY: this thread created the window.
        unsafe { DestroyWindow(window) };
    }

    #[test]
    fn a_wait_handles_what_another_thread_sends_until_it_is_signaled() {
        let class: Vec<u16> = "STATIC".encode_utf16().chain([0]).collect();
        // SAFETY: a message-only window of a system class, on this thread.
        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!window.is_null());
        let answered = Arc::new(signal().unwrap());
        let raised = Arc::clone(&answered);
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let address = window as usize;
        // As a plugin's processing would: it waits for this thread before it answers.
        let sender = thread::spawn(move || {
            // SAFETY: the window lives until this thread is joined.
            unsafe { SendMessageW(address as _, WM_NULL, 0, 0) };
            finished.store(true, Ordering::Release);
            raise(&raised);
        });
        while !done.load(Ordering::Acquire) {
            wait_sent(&answered);
        }
        sender.join().unwrap();
        // SAFETY: this thread created the window.
        unsafe { DestroyWindow(window) };
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    use super::{init, wait, wake};

    #[test]
    fn a_wait_ends_with_a_wake_or_a_descriptor_but_not_with_one_whose_other_end_closed() {
        const TIMEOUT: Duration = Duration::from_secs(60);
        const SHORT: Duration = Duration::from_millis(20);
        init(true).unwrap();
        wake();
        assert!(!wait(&[], TIMEOUT));
        let (reader, mut writer) = std::io::pipe().unwrap();
        let watched = [(reader.as_raw_fd(), libc::POLLIN)];
        writer.write_all(&[0]).unwrap();
        let started = Instant::now();
        assert!(wait(&watched, TIMEOUT));
        assert!(started.elapsed() < TIMEOUT);
        // Not one of the events it waits for, but one there is as long as the pipe.
        let (closed, writer) = std::io::pipe().unwrap();
        drop(writer);
        let started = Instant::now();
        assert!(wait(&[(closed.as_raw_fd(), libc::POLLIN)], SHORT));
        assert!(started.elapsed() >= SHORT);
    }
}
