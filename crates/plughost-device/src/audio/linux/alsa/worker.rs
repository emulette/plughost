//! The threads that serve the PCMs, one each or one for both directions of a card.

use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::panic::resume_unwind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

use plughost_thread::Realtime;
use rustix::event::{EventfdFlags, eventfd};

use super::input::{Recording, Sink};
use super::output::Playing;
use super::pcm::{Device, Fault};
use super::{ENODEV, Quiet};
use crate::AudioError;
use crate::audio::backend::{Driver, Feeder, Reporter};

/// What the threads of a stream share: its end, which the application or the first thread whose
/// device fails brings about, and after which none calls.
pub(super) struct Shared {
    over: AtomicBool,
    /// An eventfd that is set at the end. Nobody reads it, so it wakes every thread for good.
    wake: OwnedFd,
}

impl Shared {
    pub(super) fn new() -> Result<Shared, AudioError> {
        let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
            .map_err(|error| AudioError::System(error.raw_os_error()))?;
        Ok(Shared {
            over: AtomicBool::new(false),
            wake,
        })
    }

    pub(super) fn is_over(&self) -> bool {
        self.over.load(Ordering::Relaxed)
    }

    /// What a wait for the end polls for input.
    pub(super) fn descriptor(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    /// Ends the stream, and returns whether it had not ended before.
    fn end(&self) -> bool {
        let first = !self.over.swap(true, Ordering::Relaxed);
        // Adding to an open eventfd fails only once it holds nearly 2^64.
        let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
        first
    }
}

/// What a thread is started for.
pub(super) struct Job {
    pub role: Role,
    pub reporter: Reporter,
}

pub(super) enum Role {
    /// Runs the stream's callback in the calls of an output.
    Play(Playing, Box<Driver>),
    /// Runs it in those of an input.
    Record(Recording, Box<Driver>),
    /// Brings an input to the calls of another thread.
    Feed(Recording, Feeder),
}

impl Role {
    /// The device whose calls these are.
    fn device(&self) -> &Device {
        match self {
            Role::Play(playing, _) => &playing.output,
            Role::Record(recording, _) | Role::Feed(recording, _) => &recording.device,
        }
    }

    fn start(&mut self) -> Result<(), Fault> {
        match self {
            Role::Play(playing, _) => playing.start(),
            Role::Record(recording, _) | Role::Feed(recording, _) => recording.device.start(),
        }
    }

    /// Runs until `stream` is over, or the device ends with the fault returned.
    fn run(&mut self, stream: &Shared) -> Result<(), Fault> {
        match self {
            Role::Play(playing, driver) => playing.run(stream, driver),
            Role::Record(recording, driver) => recording.run(stream, &mut Sink::Driver(driver)),
            Role::Feed(recording, feeder) => recording.run(stream, &mut Sink::Feeder(feeder)),
        }
    }

    fn into_driver(self) -> Option<Box<Driver>> {
        match self {
            Role::Play(_, driver) | Role::Record(_, driver) => Some(driver),
            Role::Feed(..) => None,
        }
    }
}

/// A thread of a stream, which waits for its job. Dropping it ends the stream and waits for the
/// thread to end, which closes the devices of its job.
pub(super) struct Worker {
    stream: Arc<Shared>,
    /// Both taken only as the worker ends.
    jobs: Option<SyncSender<Job>>,
    thread: Option<JoinHandle<Option<Box<Driver>>>>,
    started: Receiver<Result<(), AudioError>>,
}

impl Worker {
    pub(super) fn new(stream: &Arc<Shared>) -> Result<Worker, AudioError> {
        let (jobs, job) = mpsc::sync_channel(1);
        let (start, started) = mpsc::sync_channel(1);
        let shared = Arc::clone(stream);
        let thread = thread::Builder::new()
            .name("plughost audio".into())
            .spawn(move || work(job.recv().ok()?, &shared, &start))
            .map_err(|error| AudioError::System(error.raw_os_error().unwrap_or(0)))?;
        Ok(Worker {
            stream: Arc::clone(stream),
            jobs: Some(jobs),
            thread: Some(thread),
            started,
        })
    }

    /// Starts the devices of `job`. Where they do not start the worker still has the job's driver,
    /// which [`Worker::finish`] gives back.
    pub(super) fn start(&self, job: Job) -> Result<(), AudioError> {
        if let Some(jobs) = &self.jobs {
            // A thread that is gone panicked, which `finish` tells.
            let _ = jobs.send(job);
        }
        (self.started.recv()).unwrap_or(Err(AudioError::Disconnected))
    }

    /// Ends the stream and closes the devices. Returns the driver of the worker's job, if it had
    /// one. A panic of the thread goes on here.
    pub(super) fn finish(mut self) -> Option<Box<Driver>> {
        self.join().unwrap_or_else(|panic| resume_unwind(panic))
    }

    fn join(&mut self) -> thread::Result<Option<Box<Driver>>> {
        self.stream.end();
        self.jobs = None;
        self.thread.take().map_or(Ok(None), JoinHandle::join)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // The driver goes with the stream, and a panic was told as the thread made it.
        let _ = self.join();
    }
}

/// Runs `job` until `stream` is over, tells `started` whether its devices started, and returns its
/// driver.
fn work(
    job: Job,
    stream: &Shared,
    started: &SyncSender<Result<(), AudioError>>,
) -> Option<Box<Driver>> {
    let _quiet = Quiet::new();
    let Job { mut role, reporter } = job;
    // A thread that the system refuses it goes on without.
    let _realtime = Realtime::enter(role.device().length(1.0));
    if let Err(fault) = role.start() {
        let _ = started.send(Err(match fault.code() {
            ENODEV => AudioError::Disconnected,
            code => AudioError::System(code),
        }));
        return role.into_driver();
    }
    let _ = started.send(Ok(()));
    if let Err(fault) = role.run(stream)
        && stream.end()
    {
        reporter.change(role.device().change(fault));
    }
    role.into_driver()
}
