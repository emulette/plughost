//! The thread a driver lives on, from its loading to its release: in a single-threaded apartment, as
//! drivers expect, with a window for their dialogs and a message loop, as they post to themselves.

use std::io;
use std::panic::resume_unwind;
use std::ptr::NonNull;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};

use plughost_device::AudioError;
use plughost_device::audio::backend::{Driver, Reporter};
use plughost_device::audio::{BufferFrames, ChannelFormat, DeviceInfo, StreamChange, StreamFormat};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage,
    WINDOW_EX_STYLE, WS_POPUP,
};
use windows::core::{HRESULT, w};

use crate::registry::Installed;
use crate::shim::{Asio, Buffer, Sizes};
use crate::stream::{self, Channel};

fn system(error: &windows::core::Error) -> AudioError {
    AudioError::System(error.code().0)
}

/// Wakes the stream's thread, which the driver's calls do too. Never closed, as they may come at any
/// time.
struct Wake(HANDLE);

// SAFETY: the system lets any thread set an event and wait for it, and it is never closed.
unsafe impl Send for Wake {}
// SAFETY: as above.
unsafe impl Sync for Wake {}

static WAKE: OnceLock<Wake> = OnceLock::new();

/// The event that wakes the stream's thread, made as the first stream opens.
fn waker() -> Result<&'static Wake, AudioError> {
    if let Some(wake) = WAKE.get() {
        return Ok(wake);
    }
    // SAFETY: takes nothing by pointer.
    let event = unsafe { CreateEventW(None, false, false, None) };
    let event = event.map_err(|error| system(&error))?;
    Ok(WAKE.get_or_init(|| Wake(event)))
}

/// Has the stream's thread look for what it is to do.
pub(crate) fn wake() {
    if let Some(wake) = WAKE.get() {
        // SAFETY: the event is open; setting an open event does not fail.
        let _ = unsafe { SetEvent(wake.0) };
    }
}

/// The thread's stay in a single-threaded apartment, which no driver outlives.
struct Apartment;

impl Apartment {
    fn enter() -> Result<Apartment, AudioError> {
        // SAFETY: undone once, by the guard, on the same thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|error| system(&error))?;
        Ok(Apartment)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: undoes `Apartment::enter` on its thread, which no COM object is left on.
        unsafe { CoUninitialize() };
    }
}

/// A window nobody sees, the parent of a driver's dialogs.
struct Window(HWND);

impl Window {
    fn new() -> Result<Window, AudioError> {
        // SAFETY: the class is the system's own, and the names are constants.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("plughost"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
        };
        window.map(Window).map_err(|error| system(&error))
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: the window is this thread's and is destroyed once.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// A driver whose hardware is there, and what it stands on: the fields are dropped in this order.
struct Loaded {
    asio: Asio,
    _window: Window,
}

impl Loaded {
    /// Loads `driver`, which the apartment outlives.
    fn new(driver: &Installed, _apartment: &Apartment) -> Result<Loaded, AudioError> {
        let window = Window::new()?;
        // SAFETY: the thread is in the apartment, and `Loaded` drops the driver before the window.
        // Both are dropped before the apartment by every caller, which made it first.
        let asio = unsafe { Asio::load(&driver.clsid, window.0) }?;
        Ok(Loaded {
            asio,
            _window: window,
        })
    }

    /// What people see of the driver, installed as `driver`.
    fn info(&self, driver: &Installed) -> Result<DeviceInfo, AudioError> {
        let [inputs, outputs] = self.asio.channels()?.map(count);
        let name = driver.name.clone();
        Ok(DeviceInfo::new(
            driver.id(),
            name,
            inputs,
            outputs,
            self.asio.rate()?,
        ))
    }
}

/// A number of a driver's, which none below zero can be.
fn count(number: i32) -> usize {
    usize::try_from(number).unwrap_or(0)
}

/// Why a thread could not be made.
fn no_thread(error: &io::Error) -> AudioError {
    let code = error.raw_os_error().unwrap_or(0);
    AudioError::System(HRESULT::from_win32(code.cast_unsigned()).0)
}

fn builder() -> thread::Builder {
    thread::Builder::new().name("plughost asio".into())
}

/// What there is to say of those of `installed` whose hardware is there.
pub(crate) fn devices(installed: Vec<Installed>) -> Result<Vec<DeviceInfo>, AudioError> {
    if installed.is_empty() {
        return Ok(Vec::new());
    }
    let look = move || {
        let apartment = Apartment::enter()?;
        Ok(installed
            .iter()
            .filter_map(|driver| Loaded::new(driver, &apartment).ok()?.info(driver).ok())
            .collect())
    };
    let looking = builder().spawn(look).map_err(|error| no_thread(&error))?;
    looking.join().unwrap_or_else(|panic| resume_unwind(panic))
}

/// What to open.
pub(crate) struct Wanted {
    pub(crate) driver: Installed,
    pub(crate) input: bool,
    pub(crate) output: bool,
    pub(crate) sample_rate: Option<f64>,
    pub(crate) frames: Option<usize>,
}

/// What was opened.
pub(crate) struct Opened {
    pub(crate) format: StreamFormat,
    pub(crate) device: DeviceInfo,
}

/// A stream to start.
struct Start {
    driver: Box<Driver>,
    started: SyncSender<Result<(), AudioError>>,
}

/// The thread of a stream's driver. Dropping it stops and releases the driver and waits for the
/// thread to end.
pub(crate) struct Host {
    /// Both taken only as the thread ends, which the first tells it to.
    jobs: Option<SyncSender<Start>>,
    thread: Option<JoinHandle<Option<Box<Driver>>>>,
}

impl Host {
    /// Opens the driver on a thread of its own.
    pub(crate) fn open(wanted: Wanted) -> Result<(Host, Opened), AudioError> {
        let wake = waker()?;
        let (open, opened) = mpsc::sync_channel(1);
        let (jobs, job) = mpsc::sync_channel(1);
        let live = move || {
            // Before the driver, and so left after it is gone.
            let apartment = Apartment::enter();
            let session = (apartment.as_ref().map_err(Clone::clone))
                .and_then(|apartment| Session::open(&wanted, apartment));
            match session {
                Ok((session, device)) => {
                    let format = session.format;
                    let _ = open.send(Ok(Opened { format, device }));
                    session.serve(&job, wake)
                }
                Err(error) => {
                    let _ = open.send(Err(error));
                    None
                }
            }
        };
        let thread = builder().spawn(live).map_err(|error| no_thread(&error))?;
        let host = Host {
            jobs: Some(jobs),
            thread: Some(thread),
        };
        match opened.recv() {
            // An error drops the host, which waits for the driver to be gone.
            Ok(opened) => Ok((host, opened?)),
            // The thread panicked before it answered, which goes on here.
            Err(_) => {
                host.finish();
                Err(AudioError::Disconnected)
            }
        }
    }

    /// Starts the driver's calls for `driver`, which [`Host::finish`] gives back.
    pub(crate) fn start(&self, driver: Box<Driver>) -> Result<(), AudioError> {
        let (started, answer) = mpsc::sync_channel(1);
        if let Some(jobs) = &self.jobs {
            // A thread that is gone panicked, which `finish` tells.
            let _ = jobs.send(Start { driver, started });
        }
        wake();
        answer.recv().unwrap_or(Err(AudioError::Disconnected))
    }

    /// Stops and releases the driver, and returns what [`Host::start`] was given. A panic of the
    /// thread goes on here.
    pub(crate) fn finish(mut self) -> Option<Box<Driver>> {
        self.join().unwrap_or_else(|panic| resume_unwind(panic))
    }

    fn join(&mut self) -> thread::Result<Option<Box<Driver>>> {
        self.jobs = None;
        wake();
        self.thread.take().map_or(Ok(None), JoinHandle::join)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // The driver goes with the stream, and a panic was told as the thread made it.
        let _ = self.join();
    }
}

/// A driver with buffers, on its thread.
struct Session {
    loaded: Loaded,
    format: StreamFormat,
    /// As the driver told them when it was opened.
    latencies: [i32; 2],
    running: bool,
}

impl Session {
    fn open(wanted: &Wanted, apartment: &Apartment) -> Result<(Session, DeviceInfo), AudioError> {
        let loaded = Loaded::new(&wanted.driver, apartment)?;
        let asio = &loaded.asio;
        // A driver takes a rate of 0 as the wish to follow a clock outside of it.
        if let Some(rate) = wanted.sample_rate
            && rate.is_finite()
            && rate > 0.0
            && asio.rate() != Ok(rate)
        {
            asio.set_rate(rate);
        }
        // Read after the rate is set, as an interface may have fewer channels at a high one.
        let device = loaded.info(&wanted.driver)?;
        if (wanted.input && device.inputs == 0) || (wanted.output && device.outputs == 0) {
            return Err(AudioError::NoDevice);
        }
        let sizes = asio.sizes()?;
        let format = |frames: i32| {
            StreamFormat::new(
                device.sample_rate,
                BufferFrames::Fixed(count(frames)),
                (wanted.input).then(|| ChannelFormat::new(device.inputs, 0)),
                (wanted.output).then(|| ChannelFormat::new(device.outputs, 0)),
            )
        };
        let mut frames = sizes.nearest(wanted.frames);
        // Checked before anything is made of the numbers.
        let mut opened = format(frames)?;
        let mut buffers = Vec::new();
        let mut samples = Vec::new();
        for (input, direction) in [(true, opened.input), (false, opened.output)] {
            for channel in 0..direction.map_or(0, |direction| direction.channels) as i32 {
                buffers.push(Buffer::new(input, channel));
                samples.push(asio.sample_format(input, channel)?);
            }
        }
        stream::begin();
        let preferred = sizes.nearest(None);
        match asio.create(&mut buffers, frames) {
            Err(AudioError::Refused(_)) if frames != preferred => {
                frames = preferred;
                opened = format(frames)?;
                asio.create(&mut buffers, frames)?;
            }
            made => made?,
        }
        // From here on dropping the session has the driver free the buffers.
        let mut session = Session {
            loaded,
            format: opened,
            latencies: [0; 2],
            running: false,
        };
        let mut channels = Vec::with_capacity(buffers.len());
        for (buffer, format) in buffers.iter().zip(samples) {
            let [Some(first), Some(second)] = buffer.halves.map(NonNull::new) else {
                return Err(AudioError::Format);
            };
            let halves = [first, second];
            channels.push(Channel { halves, format });
        }
        let outputs = channels.split_off(opened.input.map_or(0, |input| input.channels));
        // SAFETY: the driver made each half for `frames` samples of the format it told, and frees
        // them only after `close`, which `Session` calls before it.
        unsafe { stream::open(channels, outputs, count(frames)) };
        // A driver that is told of each half needs no copy of it, which shortens its latency.
        session.loaded.asio.try_ready();
        session.latencies = session.loaded.asio.latencies()?;
        let [input, output] = session.latencies.map(count);
        if let Some(format) = &mut session.format.input {
            format.latency = input;
        }
        if let Some(format) = &mut session.format.output {
            format.latency = output;
        }
        Ok((session, device))
    }

    /// Starts the stream a job brings, and tells it of the driver's changes, until no job can come
    /// any more. Returns the job's driver.
    fn serve(mut self, jobs: &Receiver<Start>, wake: &Wake) -> Option<Box<Driver>> {
        let mut changed = false;
        let mut reporter: Option<Reporter> = None;
        loop {
            wait(wake);
            if self.changed() && !changed {
                changed = true;
                stream::end();
                if let Some(reporter) = &reporter {
                    reporter.change(StreamChange::FormatChanged);
                }
            }
            match jobs.try_recv() {
                Ok(Start { driver, started }) => {
                    // No lock is held meanwhile: the driver calls for its first buffers in here,
                    // which get silence, as they come at once and tell nothing of the time.
                    let start = if changed {
                        Err(AudioError::Changed)
                    } else {
                        self.loaded.asio.start()
                    };
                    if let Err(error) = start {
                        let _ = started.send(Err(error));
                        return Some(driver);
                    }
                    self.running = true;
                    reporter = Some(driver.reporter());
                    stream::play(driver);
                    let _ = started.send(Ok(()));
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => return stream::take(),
            }
        }
    }

    /// Whether what the driver told since the last time makes its format another than the stream's.
    fn changed(&self) -> bool {
        let told = stream::notices();
        // Drivers also tell of latencies that are what they were, as right after a start.
        let latencies =
            || (self.loaded.asio.latencies()).is_ok_and(|latencies| latencies != self.latencies);
        told.reset
            || (told.rate).is_some_and(|rate| rate != self.format.sample_rate)
            || (told.latencies && latencies())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.running {
            // No lock is held meanwhile: the driver waits for its thread, which may be in a call.
            self.loaded.asio.stop();
        }
        stream::close();
        self.loaded.asio.dispose();
    }
}

/// Waits until `wake` is set or a message comes, and hands the messages on.
fn wait(wake: &Wake) {
    // SAFETY: the event is never closed.
    unsafe {
        MsgWaitForMultipleObjectsEx(Some(&[wake.0]), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
    };
    let mut message = MSG::default();
    // SAFETY: the message is valid for each call, and those of this thread are handed on as they
    // came.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

impl Sizes {
    /// The size nearest to `frames` that the driver can do, or the one it prefers; the smaller of
    /// two that are as near. Never outside of the smallest and the largest, whatever else the driver
    /// tells.
    fn nearest(&self, frames: Option<usize>) -> i32 {
        let least = self.least.max(1);
        let most = self.most.max(least);
        let preferred = self.preferred.clamp(least, most);
        let Some(frames) = frames else {
            return preferred;
        };
        let frames = i32::try_from(frames).unwrap_or(i32::MAX).clamp(least, most);
        let (below, above) = match self.step {
            0 if frames < preferred => (least, Some(preferred)),
            0 => (preferred, Some(most)),
            step @ 1.. => {
                let below = least + (frames - least) / step * step;
                (below, below.checked_add(step))
            }
            _ => {
                let below = least << (frames / least).ilog2();
                (below, below.checked_mul(2))
            }
        };
        match above.filter(|above| *above <= most) {
            Some(above) if above - frames < frames - below => above,
            _ => below,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_is_the_nearest_the_driver_can_do_and_stays_within_its_limits() {
        for ([least, most, preferred, step], asked) in [
            // Steps of 32, the last of which ends below the largest.
            (
                [64, 1_000, 256, 32],
                &[
                    (None, 256),
                    (Some(1), 64),
                    (Some(80), 64),
                    (Some(81), 96),
                    (Some(990), 992),
                    (Some(usize::MAX), 992),
                ][..],
            ),
            // Powers of two.
            (
                [48, 700, 192, -1],
                &[
                    (None, 192),
                    (Some(0), 48),
                    (Some(144), 96),
                    (Some(145), 192),
                    (Some(600), 384),
                ],
            ),
            // One size, and three.
            (
                [480, 480, 480, 0],
                &[(None, 480), (Some(64), 480), (Some(4_096), 480)],
            ),
            (
                [64, 1_024, 256, 0],
                &[(Some(100), 64), (Some(300), 256), (Some(900), 1_024)],
            ),
            // What no driver should tell: nothing below one frame, or outside of the limits.
            (
                [0, 1_024, 256, -1],
                &[(None, 256), (Some(0), 1), (Some(100), 128)],
            ),
            ([-64, 256, -1, 16], &[(None, 1), (Some(20), 17)]),
            ([64, -5, 256, -1], &[(None, 64), (Some(256), 64)]),
            ([512, 64, 256, 32], &[(None, 512), (Some(64), 512)]),
            ([64, 1_024, 100_000, 0], &[(None, 1_024), (Some(100), 64)]),
            (
                [1, i32::MAX, 256, i32::MAX],
                &[(Some(usize::MAX), 1), (Some(5), 1)],
            ),
            ([1, i32::MAX, 256, i32::MIN], &[(Some(usize::MAX), 1 << 30)]),
        ] {
            let sizes = Sizes {
                least,
                most,
                preferred,
                step,
            };
            for (frames, size) in asked {
                assert_eq!(sizes.nearest(*frames), *size, "{frames:?} of {sizes:?}");
            }
        }
    }
}
