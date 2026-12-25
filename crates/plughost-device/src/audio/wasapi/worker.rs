//! The threads that audio clients live on: one each, as COM's objects stay on the thread that made
//! them and a caller's thread may need another COM apartment than theirs.

use std::io;
use std::panic::resume_unwind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{HANDLE, WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, INFINITE, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::{Error, HRESULT, Owned, w};

use super::client::{Client, event};
use super::default::DefaultWatch;
use super::input::{Recording, Sink};
use super::output::Playing;
use super::{find, refused, system_sound};
use crate::AudioError;
use crate::audio::backend::{Driver, Feeder, Follower, Reporter};
use crate::audio::{BufferFrames, ChannelFormat, DeviceChoice, Direction, StreamFormat};

/// How long a client may leave its thread waiting, in milliseconds, before the thread looks whether
/// the device is still there: many periods, and short enough to tell people of a device that left.
const CHECK: u32 = 500;

/// The thread's stay in the multithreaded apartment, which COM's objects must not outlive.
struct Apartment;

impl Apartment {
    fn enter() -> Result<Apartment, AudioError> {
        // SAFETY: undone once, by the guard, on the same thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|error| refused(&error))?;
        Ok(Apartment)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: undoes `Apartment::enter` on its thread, which no COM object is left on.
        unsafe { CoUninitialize() };
    }
}

/// Why a thread could not be made.
fn no_thread(error: &io::Error) -> AudioError {
    let code = error.raw_os_error().unwrap_or(0);
    AudioError::System(HRESULT::from_win32(code.cast_unsigned()).0)
}

/// Runs `look` on a thread that has entered COM, and waits for what it returns.
pub(super) fn on_thread<T: Send>(
    look: impl FnOnce() -> Result<T, AudioError> + Send,
) -> Result<T, AudioError> {
    thread::scope(|scope| {
        let looking = thread::Builder::new()
            .spawn_scoped(scope, || {
                let _apartment = Apartment::enter()?;
                look()
            })
            .map_err(|error| no_thread(&error))?;
        looking.join().unwrap_or_else(|panic| resume_unwind(panic))
    })
}

/// What a wait of a worker ended with.
pub(super) enum Wake {
    /// The stream stops.
    Stop,
    /// The client's event was set.
    Ready,
    /// Neither came for [`CHECK`].
    Timeout,
}

/// What the workers of a stream share.
pub(super) struct Shared {
    stop: Stop,
    /// Set by the first worker whose device fails, after which none calls.
    ended: AtomicBool,
}

/// An event that stays set once it is, when the stream is to stop.
struct Stop(Owned<HANDLE>);

// SAFETY: the system lets any thread set an event, wait for it and close it, and it is closed once,
// when nothing refers to it.
unsafe impl Send for Stop {}
// SAFETY: as above.
unsafe impl Sync for Stop {}

impl Shared {
    pub(super) fn new() -> Result<Shared, AudioError> {
        let stop = event(true).map_err(|error| refused(&error))?;
        Ok(Shared {
            stop: Stop(stop),
            ended: AtomicBool::new(false),
        })
    }

    /// Waits until the stream stops or `ready` is set.
    pub(super) fn wait(&self, ready: HANDLE) -> windows::core::Result<Wake> {
        // SAFETY: both events are open while they are waited for.
        match unsafe { WaitForMultipleObjects(&[*self.stop.0, ready], false, CHECK) } {
            WAIT_OBJECT_0 => Ok(Wake::Stop),
            WAIT_EVENT(event) if event == WAIT_OBJECT_0.0 + 1 => Ok(Wake::Ready),
            WAIT_TIMEOUT => Ok(Wake::Timeout),
            _ => Err(Error::from_thread()),
        }
    }

    pub(super) fn stopping(&self) -> bool {
        is_set(*self.stop.0)
    }

    pub(super) fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }

    fn stop(&self) {
        // SAFETY: the event is open; setting an open event does not fail.
        let _ = unsafe { SetEvent(*self.stop.0) };
    }

    fn wait_for_stop(&self) {
        // SAFETY: the event is open while it is waited for.
        unsafe { WaitForSingleObject(*self.stop.0, INFINITE) };
    }
}

/// Whether `event` is set, without waiting. An event that is not a manual one is reset.
fn is_set(event: HANDLE) -> bool {
    // SAFETY: a handle that is not open is refused.
    unsafe { WaitForSingleObject(event, 0) == WAIT_OBJECT_0 }
}

/// What a worker opens.
pub(super) enum Source {
    Endpoint {
        choice: DeviceChoice,
        direction: Direction,
    },
    SystemSound {
        sample_rate: Option<u32>,
    },
}

impl Source {
    fn open(&self, frames: Option<usize>) -> Result<Client, AudioError> {
        match self {
            Source::Endpoint { choice, direction } => {
                let device = find(choice, *direction)?;
                Client::open(device, *direction, frames)
            }
            Source::SystemSound { sample_rate } => system_sound::open(*sample_rate),
        }
    }

    fn is_default(&self) -> bool {
        matches!(
            self,
            Source::Endpoint {
                choice: DeviceChoice::Default,
                ..
            }
        )
    }
}

/// What a client runs at, in frames.
#[derive(Clone, Copy)]
pub(super) struct Runs {
    pub channels: usize,
    pub sample_rate: u32,
    pub period: usize,
    pub buffer: usize,
    /// What an output keeps in its buffer.
    pub queued: usize,
    /// What the system adds to a period of an input, or to what an output keeps.
    pub latency: usize,
}

impl Runs {
    fn of(client: &Client) -> Runs {
        Runs {
            channels: client.channels,
            sample_rate: client.sample_rate,
            period: client.period as usize,
            buffer: client.buffer as usize,
            queued: client.queued() as usize,
            latency: client.latency as usize,
        }
    }

    /// The channels, with a latency of `frames` and what the system adds to them.
    fn channels(self, frames: usize) -> ChannelFormat {
        ChannelFormat::new(self.channels, frames.saturating_add(self.latency))
    }

    pub(super) fn input(self, frames: BufferFrames) -> Result<StreamFormat, AudioError> {
        StreamFormat::new(
            f64::from(self.sample_rate),
            frames,
            Some(self.channels(self.period)),
            None,
        )
    }

    pub(super) fn output(self) -> Result<StreamFormat, AudioError> {
        StreamFormat::new(
            f64::from(self.sample_rate),
            BufferFrames::Fixed(self.period),
            None,
            Some(self.channels(self.queued)),
        )
    }
}

/// What a worker's client is started for.
pub(super) struct Job {
    pub role: Role,
    pub reporter: Reporter,
}

pub(super) enum Role {
    /// Its calls run the stream's callback, with the input of another client where there is one.
    Drive(Box<Driver>, Option<Box<Follower>>),
    /// They bring that input.
    Feed(Feeder),
}

/// The thread of one client. Dropping it stops its stream, closes the client and waits for the
/// thread to end.
pub(super) struct Worker {
    stream: Arc<Shared>,
    /// Both taken only as the worker ends.
    jobs: Option<SyncSender<Job>>,
    thread: Option<JoinHandle<Option<Box<Driver>>>>,
    started: Receiver<Result<(), AudioError>>,
}

impl Worker {
    /// A worker of `stream` with a client of `source`, whose calls have the number of frames
    /// nearest to `frames`, and what the client runs at.
    pub(super) fn open(
        source: Source,
        frames: Option<usize>,
        stream: &Arc<Shared>,
    ) -> Result<(Worker, Runs), AudioError> {
        let (open, opened) = mpsc::sync_channel(1);
        let (jobs, job) = mpsc::sync_channel(1);
        let (start, started) = mpsc::sync_channel(1);
        let shared = Arc::clone(stream);
        let thread = thread::Builder::new()
            .name("plughost audio".into())
            .spawn(move || {
                // Before the client, and so left after it is gone.
                let entered = Apartment::enter();
                let client = match entered.as_ref().map_err(Clone::clone) {
                    Ok(_) => source.open(frames),
                    Err(error) => Err(error),
                };
                let _ = open.send(client.as_ref().map(Runs::of).map_err(Clone::clone));
                let client = client.ok()?;
                // No job comes for a stream that is dropped before it starts.
                let job = job.recv().ok()?;
                work(&client, source.is_default(), job, &shared, &start)
            })
            .map_err(|error| no_thread(&error))?;
        let worker = Worker {
            stream: Arc::clone(stream),
            jobs: Some(jobs),
            thread: Some(thread),
            started,
        };
        match opened.recv() {
            Ok(runs) => Ok((worker, runs?)),
            // The thread panicked before it answered, which goes on here.
            Err(_) => {
                worker.finish();
                Err(AudioError::Disconnected)
            }
        }
    }

    /// Starts the client for `job`. One that does not start still has the job's driver, which
    /// [`Worker::finish`] gives back.
    pub(super) fn start(&self, job: Job) -> Result<(), AudioError> {
        if let Some(jobs) = &self.jobs {
            // A thread that is gone panicked, which `finish` tells.
            let _ = jobs.send(job);
        }
        (self.started.recv()).unwrap_or(Err(AudioError::Disconnected))
    }

    /// Stops the stream and closes the client. Returns the driver of the worker's job, if it had
    /// one. A panic of the thread goes on here.
    pub(super) fn finish(mut self) -> Option<Box<Driver>> {
        self.join().unwrap_or_else(|panic| resume_unwind(panic))
    }

    fn join(&mut self) -> thread::Result<Option<Box<Driver>>> {
        self.stream.stop();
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

/// The time the system's scheduler keeps free for audio, for the thread that has it.
struct ProAudio(Option<HANDLE>);

impl ProAudio {
    /// A thread that is refused it goes on without.
    fn enter() -> ProAudio {
        let mut index = 0;
        // SAFETY: the name is a constant, and the index's place outlives the call.
        ProAudio(unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &raw mut index) }.ok())
    }
}

impl Drop for ProAudio {
    fn drop(&mut self) {
        if let Some(task) = self.0 {
            // SAFETY: undoes `ProAudio::enter` on its thread, once.
            let _ = unsafe { AvRevertMmThreadCharacteristics(task) };
        }
    }
}

/// Runs `job` on `client` until the stream stops, tells `started` whether the client did, and
/// returns the job's driver. `default` says that the client's endpoint was opened as the system's
/// default.
fn work(
    client: &Client,
    default: bool,
    job: Job,
    stream: &Shared,
    started: &SyncSender<Result<(), AudioError>>,
) -> Option<Box<Driver>> {
    let Job { mut role, reporter } = job;
    let _task = ProAudio::enter();
    // A stream whose watch the system refuses plays all the same.
    let _watch = (default.then(|| client.id()).flatten())
        .and_then(|id| DefaultWatch::new(client.direction, id, reporter.clone()).ok());
    let start = |result: windows::core::Result<()>| {
        let _ = started.send(result.map_err(|error| client.refused(&error)));
    };
    let ended = match &mut role {
        Role::Drive(driver, follower) if client.direction == Direction::Output => {
            match Playing::start(client) {
                Ok(mut playing) => {
                    start(Ok(()));
                    playing.run(stream, driver, follower.as_deref_mut())
                }
                Err(error) => {
                    start(Err(error));
                    return role.into_driver();
                }
            }
        }
        Role::Drive(..) | Role::Feed(_) => match Recording::start(client) {
            Ok(mut recording) => {
                start(Ok(()));
                let sink = match &mut role {
                    Role::Drive(driver, _) => Sink::Driver(driver),
                    Role::Feed(feeder) => Sink::Feeder(feeder),
                };
                recording.run(stream, sink)
            }
            Err(error) => {
                start(Err(error));
                return role.into_driver();
            }
        },
    };
    if let Err(error) = ended
        && !stream.ended.swap(true, Ordering::Relaxed)
    {
        reporter.change(client.change(&error));
    }
    // A client that is gone need not stop.
    // SAFETY: takes nothing.
    let _ = unsafe { client.client.Stop() };
    stream.wait_for_stop();
    role.into_driver()
}

impl Role {
    fn into_driver(self) -> Option<Box<Driver>> {
        match self {
            Role::Drive(driver, _) => Some(driver),
            Role::Feed(_) => None,
        }
    }
}
