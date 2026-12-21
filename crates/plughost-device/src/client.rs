//! The crate's MIDI clients. On macOS, CoreMIDI updates a process's list of ports, as ports come
//! and go in other processes and devices, only while a run loop runs on the thread that created the
//! process's first client. So every client of this crate is created on a thread of its own, made
//! once for the process, that runs its run loop for good. Elsewhere a client is made where it is
//! asked for.

use crate::Error;
use crate::ports::CLIENT;

/// A new input client.
pub(crate) fn input() -> Result<midir::MidiInput, Error> {
    on_client_thread(|| midir::MidiInput::new(CLIENT).map_err(|_| Error::Unavailable))
}

/// A new output client.
pub(crate) fn output() -> Result<midir::MidiOutput, Error> {
    on_client_thread(|| midir::MidiOutput::new(CLIENT).map_err(|_| Error::Unavailable))
}

#[cfg(not(target_os = "macos"))]
fn on_client_thread<T>(make: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    make()
}

/// Runs `make` on the client thread, starting it the first time, and returns what it made.
#[cfg(target_os = "macos")]
fn on_client_thread<T: Send + 'static>(
    make: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    use std::sync::{Mutex, OnceLock, PoisonError, mpsc};

    static THREAD: OnceLock<run_loop::ClientThread> = OnceLock::new();
    static STARTING: Mutex<()> = Mutex::new(());
    let thread = match THREAD.get() {
        Some(thread) => thread,
        None => {
            // A thread that failed to start is tried again on the next call.
            let _starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
            match THREAD.get() {
                Some(thread) => thread,
                None => {
                    let started = run_loop::ClientThread::start()?;
                    THREAD.get_or_init(|| started)
                }
            }
        }
    };
    let (made, receiving) = mpsc::channel();
    thread.run(Box::new(move || {
        let _ = made.send(make());
    }))?;
    receiving.recv().map_err(|_| Error::Unavailable)?
}

#[cfg(target_os = "macos")]
mod run_loop {
    use std::cell::OnceCell;
    use std::ffi::c_void;
    use std::sync::mpsc;

    use core_foundation_sys::base::kCFAllocatorDefault;
    use core_foundation_sys::runloop::{
        CFRunLoopAddSource, CFRunLoopGetCurrent, CFRunLoopRef, CFRunLoopRunInMode,
        CFRunLoopSourceContext, CFRunLoopSourceCreate, CFRunLoopSourceRef, CFRunLoopSourceSignal,
        CFRunLoopWakeUp, kCFRunLoopDefaultMode,
    };

    use crate::Error;

    type Job = Box<dyn FnOnce() + Send>;

    /// How long one run of the run loop lasts, in seconds; within it the run loop wakes for its
    /// sources, CoreMIDI's and the one that tells of a client to make, and sleeps otherwise.
    const TURN: f64 = 1e9;

    /// The thread that makes the clients and runs its run loop for good, and the run loop
    /// source that wakes it for a client to make.
    pub(super) struct ClientThread {
        jobs: mpsc::Sender<Job>,
        run_loop: CFRunLoopRef,
        source: CFRunLoopSourceRef,
    }

    // SAFETY: `run_loop` and `source` are only passed to `CFRunLoopSourceSignal` and
    // `CFRunLoopWakeUp`, which Core Foundation allows from any thread, and both live as long as
    // the thread, which never ends once it sent them.
    unsafe impl Send for ClientThread {}
    // SAFETY: as for `Send`; `jobs` is `Sync` itself.
    unsafe impl Sync for ClientThread {}

    impl ClientThread {
        /// Starts the thread and waits until its run loop has the source.
        pub(super) fn start() -> Result<ClientThread, Error> {
            let (jobs, taken) = mpsc::channel();
            let (ready, readied) = mpsc::channel();
            std::thread::Builder::new()
                .name("plughost-device CoreMIDI".to_owned())
                .spawn(move || run(taken, &ready))
                .map_err(Error::Thread)?;
            let Source(run_loop, source) = readied.recv().map_err(|_| Error::Unavailable)?;
            Ok(ClientThread {
                jobs,
                run_loop,
                source,
            })
        }

        /// Has the thread run `job`.
        pub(super) fn run(&self, job: Job) -> Result<(), Error> {
            self.jobs.send(job).map_err(|_| Error::Unavailable)?;
            // SAFETY: both live as long as the thread, which does not end; Core Foundation
            // allows signalling a source and waking a run loop from any thread.
            unsafe {
                CFRunLoopSourceSignal(self.source);
                CFRunLoopWakeUp(self.run_loop);
            }
            Ok(())
        }
    }

    /// The thread's run loop and the source added to it, sent to the thread that started it.
    struct Source(CFRunLoopRef, CFRunLoopSourceRef);

    // SAFETY: the starting thread only keeps the run loop and the source in its `ClientThread`,
    // which passes them to `CFRunLoopSourceSignal` and `CFRunLoopWakeUp` alone, both allowed
    // from any thread; both live as long as the run loop's thread, which never ends once it
    // sent them.
    unsafe impl Send for Source {}

    thread_local! {
        /// The jobs of the thread whose run loop has the source, which `perform` runs there.
        static JOBS: OnceCell<mpsc::Receiver<Job>> = const { OnceCell::new() };
    }

    /// Runs the jobs the thread has. The receiver is the thread's own rather than the source's
    /// `info`, so that a call from anywhere reads no pointer: on another thread it runs nothing.
    extern "C" fn perform(_info: *const c_void) {
        JOBS.with(|jobs| {
            if let Some(jobs) = jobs.get() {
                while let Ok(job) = jobs.try_recv() {
                    job();
                }
            }
        });
    }

    /// Adds a source that runs the jobs `jobs` has to the thread's run loop, sends it to `ready`,
    /// and runs the run loop for good.
    fn run(jobs: mpsc::Receiver<Job>, ready: &mpsc::Sender<Source>) {
        JOBS.with(|cell| {
            let _ = cell.set(jobs);
        });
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
            perform,
        };
        // SAFETY: the context is a version 0 context with no callbacks but `perform`, which reads
        // no `info`; Core Foundation copies the context.
        let source = unsafe { CFRunLoopSourceCreate(kCFAllocatorDefault, 0, &mut context) };
        if source.is_null() {
            // Dropping `ready` unsent tells the starting thread.
            return;
        }
        // SAFETY: the current thread's run loop, the source just made and a mode string Core
        // Foundation defines.
        let run_loop = unsafe {
            let run_loop = CFRunLoopGetCurrent();
            CFRunLoopAddSource(run_loop, source, kCFRunLoopDefaultMode);
            run_loop
        };
        let _ = ready.send(Source(run_loop, source));
        loop {
            // SAFETY: `kCFRunLoopDefaultMode` is a constant string Core Foundation defines, and
            // running the current thread's run loop has no other precondition. The source keeps
            // it from returning at once.
            unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, TURN, 0) };
        }
    }
}
