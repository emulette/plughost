//! ALSA's PCMs, each of which has one direction and is served by a thread of this module. One is a
//! sound card's own (`hw:`), or a plug-in of alsa-lib's, which brings the audio to a sound server or
//! converts it for a card. The two directions of one card run by one clock, so one thread serves
//! both and each call has the input and the output of the same moment. An input of any other device
//! comes to the output's calls through a [`bridge`].

mod devices;
mod input;
mod output;
mod pcm;
mod worker;

use std::ffi::{c_char, c_int};
use std::marker::PhantomData;
use std::sync::Arc;

use alsa::PCM;
use alsa_sys::{__va_list_tag, snd_lib_error_set_local, snd_local_error_handler_t};
use rustix::io::Errno;

use self::input::Recording;
use self::output::{Input, Playing};
use self::pcm::Device;
use self::worker::{Job, Role, Shared, Worker};
use crate::AudioError;
use crate::audio::backend::{Driver, Feeder, Follower, Opened, Running, bridge};
use crate::audio::device::{DeviceChoice, StreamRequest};
use crate::audio::{BufferFrames, ChannelFormat, Direction, OpenStream, StreamFormat};

pub(super) use self::devices::{cards, default, devices};

/// The PCM that the system or its user made the default of both directions.
const DEFAULT: &str = "default";

const EBUSY: i32 = Errno::BUSY.raw_os_error();
const EINVAL: i32 = Errno::INVAL.raw_os_error();
const ENODEV: i32 = Errno::NODEV.raw_os_error();
const ENOENT: i32 = Errno::NOENT.raw_os_error();
const ENXIO: i32 = Errno::NXIO.raw_os_error();

/// The `errno` of `error`, which some of the crate's calls give as the negative number that alsa-lib
/// returned.
fn code(error: &alsa::Error) -> i32 {
    error.errno().saturating_abs()
}

/// What a call that failed means for a device that is being opened.
fn refused(error: &alsa::Error) -> AudioError {
    match code(error) {
        ENOENT | ENODEV | ENXIO => AudioError::NoDevice,
        EBUSY => AudioError::Busy,
        code => AudioError::System(code),
    }
}

/// Whether `name` is a card's own PCM, with no plug-in of alsa-lib's before it.
fn is_hw(name: &str) -> bool {
    name == "hw" || name.starts_with("hw:")
}

/// Keeps alsa-lib from printing what fails on this thread, as it does otherwise, until dropped.
struct Quiet {
    before: snd_local_error_handler_t,
    /// The handler is the thread's that set it.
    _thread: PhantomData<*const ()>,
}

impl Quiet {
    fn new() -> Quiet {
        // SAFETY: `ignore` may be called at any time and with any arguments.
        let before = unsafe { snd_lib_error_set_local(Some(ignore)) };
        Quiet {
            before,
            _thread: PhantomData,
        }
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        // SAFETY: gives the thread back the handler it had.
        unsafe { snd_lib_error_set_local(self.before) };
    }
}

/// # Safety
///
/// ALSA may supply any arguments. The handler does not read the pointers.
unsafe extern "C" fn ignore(
    _file: *const c_char,
    _line: c_int,
    _function: *const c_char,
    _error: c_int,
    _format: *const c_char,
    _arguments: *mut __va_list_tag,
) {
}

fn name(choice: &DeviceChoice) -> Result<&str, AudioError> {
    match choice {
        DeviceChoice::Default => Ok(DEFAULT),
        DeviceChoice::Id(id) => Ok(id.as_str()),
        DeviceChoice::SystemSound { .. } => Err(AudioError::NoDevice),
    }
}

/// Opens the PCMs of `choices` without setting them up, which shows what serves them: a plug-in
/// connects to its sound server as it opens, and only waits for it once it is set up.
pub(super) fn reach<'a>(
    choices: impl IntoIterator<Item = (&'a DeviceChoice, Direction)>,
) -> Vec<Result<PCM, AudioError>> {
    let _quiet = Quiet::new();
    (choices.into_iter())
        .map(|(choice, direction)| self::pcm::open(name(choice)?, direction))
        .collect()
}

pub(super) fn open(request: &StreamRequest) -> Result<OpenStream, AudioError> {
    if let Some(DeviceChoice::SystemSound { .. }) = request.input {
        return Err(AudioError::Unsupported);
    }
    let _quiet = Quiet::new();
    let shared = Arc::new(Shared::new()?);
    let input = request.input.as_ref().map(name).transpose()?;
    let output = request.output.as_ref().map(name).transpose()?;
    let same_card = input == output && input.is_some_and(is_hw);
    let output = output
        .map(|name| Device::open(name, Direction::Output, request.sample_rate, request.frames))
        .transpose()?;
    let input = input
        .map(|name| {
            let sample_rate = (output.as_ref())
                .map(|output| f64::from(output.sample_rate))
                .or(request.sample_rate);
            let frames = (output.as_ref().filter(|_| same_card))
                .map(|output| output.period)
                .or(request.frames);
            Device::open(name, Direction::Input, sample_rate, frames)
        })
        .transpose()?;
    let (format, streams) = match (input, output) {
        (Some(input), Some(output))
            if same_card
                && (input.sample_rate, input.period) == (output.sample_rate, output.period) =>
        {
            // A card that cannot link the two starts one after the other.
            let _ = input.pcm.link(&output.pcm);
            let (recorded, played) = (input.format()?, output.format()?);
            let format = StreamFormat::new(
                played.sample_rate,
                played.frames,
                recorded.input,
                played.output,
            )?;
            (
                format,
                Streams::One(Playing::new(output, Input::SameCard(input))),
            )
        }
        (Some(input), Some(output)) => {
            // A period comes once it is whole, at a wake of the thread's that the system may hold
            // up for about another, and a plug-in passes on what its server has at a time.
            let late = input.period.saturating_mul(2);
            let told = input.format()?;
            let recorded = StreamFormat::new(
                told.sample_rate,
                BufferFrames::UpTo(late),
                Some(ChannelFormat::new(
                    input.channels,
                    input.period.saturating_add(late),
                )),
                None,
            )?;
            let played = output.format()?;
            let (feeder, follower, arrives) = bridge(&recorded, &played)?;
            let format = StreamFormat::new(
                played.sample_rate,
                played.frames,
                Some(arrives),
                played.output,
            )?;
            (
                format,
                Streams::Two {
                    input: Recording::new(input),
                    feeder,
                    output,
                    follower: Box::new(follower),
                },
            )
        }
        (Some(input), None) => (input.format()?, Streams::Input(Recording::new(input))),
        (None, Some(output)) => (
            output.format()?,
            Streams::One(Playing::new(output, Input::None)),
        ),
        (None, None) => return Err(AudioError::Format),
    };
    Ok(OpenStream::new(
        format,
        Box::new(OpenDevice { shared, streams }),
    ))
}

/// The PCMs of a stream, by the threads that serve them. Dropping them closes the devices.
enum Streams {
    /// An output, alone or with the input of the same card.
    One(Playing),
    Input(Recording),
    /// An output, and the input of another device, which is brought to its calls.
    Two {
        input: Recording,
        feeder: Feeder,
        output: Device,
        follower: Box<Follower>,
    },
}

struct OpenDevice {
    shared: Arc<Shared>,
    streams: Streams,
}

struct RunningDevice {
    /// The one whose calls are the stream's.
    driving: Worker,
    input: Option<Worker>,
}

impl Opened for OpenDevice {
    fn start(
        self: Box<Self>,
        driver: Box<Driver>,
    ) -> Result<Box<dyn Running>, (AudioError, Box<Driver>)> {
        let OpenDevice { shared, streams } = *self;
        let reporter = driver.reporter();
        let driving = match Worker::new(&shared) {
            Ok(worker) => worker,
            Err(error) => return Err((error, driver)),
        };
        let (role, input) = match streams {
            Streams::One(playing) => (Role::Play(playing, driver), None),
            Streams::Input(recording) => (Role::Record(recording, driver), None),
            Streams::Two {
                input,
                feeder,
                output,
                follower,
            } => {
                let role = Role::Feed(input, feeder);
                let reporter = reporter.clone();
                // Before the output, whose first calls then find the input on its way.
                let started = Worker::new(&shared)
                    .and_then(|worker| worker.start(Job { role, reporter }).map(|()| worker));
                let worker = match started {
                    Ok(worker) => worker,
                    Err(error) => return Err((error, driver)),
                };
                let playing = Playing::new(output, Input::Bridged(follower));
                (Role::Play(playing, driver), Some(worker))
            }
        };
        let started = driving.start(Job { role, reporter });
        let running = Box::new(RunningDevice { driving, input });
        match started {
            Ok(()) => Ok(running),
            Err(error) => Err((error, running.stop())),
        }
    }
}

impl Running for RunningDevice {
    fn stop(self: Box<Self>) -> Box<Driver> {
        let RunningDevice { driving, input } = *self;
        let driver = driving.finish();
        if let Some(input) = input {
            input.finish();
        }
        driver.expect("a worker keeps the driver of its job until it ends")
    }
}
