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
    use std::sync::{OnceLock, mpsc};

    type Job = Box<dyn FnOnce() + Send>;
    static JOBS: OnceLock<Option<mpsc::Sender<Job>>> = OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (jobs, taken) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("plughost-device CoreMIDI".to_owned())
            .spawn(move || run_loop::run(&taken))
            .ok()
            .map(|_| jobs)
    });
    let jobs = jobs.as_ref().ok_or(Error::Unavailable)?;
    let (made, receiving) = mpsc::channel();
    jobs.send(Box::new(move || {
        let _ = made.send(make());
    }))
    .map_err(|_| Error::Unavailable)?;
    receiving.recv().map_err(|_| Error::Unavailable)?
}

#[cfg(target_os = "macos")]
mod run_loop {
    use std::sync::mpsc;
    use std::time::Duration;

    use core_foundation_sys::runloop::{
        CFRunLoopRunInMode, kCFRunLoopDefaultMode, kCFRunLoopRunFinished,
    };

    /// How long the run loop runs between looks for a client to make.
    const TURN: f64 = 0.01;

    /// Makes the clients `jobs` asks for, and runs the thread's run loop in between.
    pub fn run(jobs: &mpsc::Receiver<Box<dyn FnOnce() + Send>>) {
        loop {
            match jobs.try_recv() {
                Ok(job) => job(),
                Err(mpsc::TryRecvError::Empty) => {
                    // SAFETY: `kCFRunLoopDefaultMode` is a constant string Core Foundation
                    // defines, and running the current thread's run loop has no other
                    // precondition.
                    let ended = unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, TURN, 0) };
                    // A run loop without sources, before the first client, returns at once.
                    if ended == kCFRunLoopRunFinished {
                        std::thread::sleep(Duration::from_secs_f64(TURN));
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }
    }
}
