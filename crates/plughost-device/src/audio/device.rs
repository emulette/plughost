//! The system's audio devices, and opening them.

use std::fmt;

use super::stream::{Direction, OpenStream};
use super::system;
use crate::AudioError;

/// The name the system keeps for a device from one run to the next, to store and open the same
/// device again: of a device by its connector or serial number where it has one.
///
/// On Linux it is the name of a PipeWire node, or for a sound card opened by itself that of an ALSA
/// PCM, which begins with `hw:` or `plughw:` and opens also where [`devices`] does not list it.
/// Where PipeWire does not serve audio it is the name of any ALSA PCM, such as one of a person's own
/// configuration.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeviceId(String);

impl DeviceId {
    /// The ID written as `id`, as [`DeviceId::as_str`] gave it.
    pub fn new(id: impl Into<String>) -> DeviceId {
        DeviceId(id.into())
    }

    /// The ID as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An audio device of the system.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct DeviceInfo {
    /// What opens the device.
    pub id: DeviceId,
    /// The name the system shows people, which several devices may share.
    pub name: String,
    /// Input channels; 0 for a device that only plays.
    pub inputs: usize,
    /// Output channels; 0 for a device that only records.
    pub outputs: usize,
    /// The frames per second the device is set to; on Linux, those a stream on it has when it asks
    /// for no rate.
    pub sample_rate: f64,
    /// Whether it is the system's default input.
    pub default_input: bool,
    /// Whether it is the system's default output.
    pub default_output: bool,
}

impl DeviceInfo {
    /// A device that is not the system's default in either direction.
    #[doc(hidden)]
    #[must_use]
    pub fn new(
        id: DeviceId,
        name: String,
        inputs: usize,
        outputs: usize,
        sample_rate: f64,
    ) -> DeviceInfo {
        DeviceInfo {
            id,
            name,
            inputs,
            outputs,
            sample_rate,
            default_input: false,
            default_output: false,
        }
    }
}

/// The audio devices the system has now, in its order.
///
/// On Linux they are PipeWire's, where version 1.0 or newer serves audio, else ALSA's `default`,
/// which is the default device of another sound server where one runs. After them comes each device of
/// each sound card by itself, as `hw:CARD=<card>,DEV=<number>`. A stream on one of these has the
/// device to itself: it does not open while a sound server or another program uses it.
///
/// # Errors
///
/// [`AudioError::System`] when the system's audio service does not answer.
pub fn devices() -> Result<Vec<DeviceInfo>, AudioError> {
    system::devices()
}

/// The device that `choice` is in `direction`, as [`devices`] lists it, while it is there. On Linux no
/// other sound card is opened for it, as [`devices`] does each.
///
/// # Errors
///
/// As for [`devices`].
pub fn device(
    choice: &DeviceChoice,
    direction: Direction,
) -> Result<Option<DeviceInfo>, AudioError> {
    #[cfg(target_os = "linux")]
    let there = system::devices_for(choice)?;
    #[cfg(not(target_os = "linux"))]
    let there = system::devices()?;
    Ok(there.into_iter().find(|device| match (choice, direction) {
        (DeviceChoice::Id(id), _) => device.id == *id,
        (_, Direction::Input) => device.default_input,
        (_, Direction::Output) => device.default_output,
    }))
}

/// Whether the system lets this process record from an audio input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InputAccess {
    /// It does.
    Granted,
    /// It does not, for the process or the application that started it, as a terminal. An input
    /// then opens and gives silence; on Windows it does not open.
    Denied,
    /// Nobody was asked yet: the system asks as an input first starts, which gives silence until
    /// it is answered.
    NotAsked,
    /// The system does not tell.
    Unknown,
}

/// Whether the system lets this process record from an audio input, without asking for it.
#[must_use]
pub fn input_access() -> InputAccess {
    system::input_access()
}

/// Which device a direction of a stream uses.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeviceChoice {
    /// The one that is the system's default when the stream opens.
    Default,
    /// The one of this ID.
    Id(DeviceId),
    /// As an input, what the system's other programs play, in stereo, on whichever device they
    /// play it. What this process plays is left out, so that a stream may play what it makes of it.
    /// As an output, no device.
    ///
    /// - macOS asks people for their permission once, apart from the microphone's, and gives silence
    ///   without it.
    /// - Windows needs none. It has it from Windows 11 and Windows Server 2022 (build 20348) on, and
    ///   leaves out what this process's children play too.
    /// - Linux needs none. It has it through PipeWire: with ALSA alone, or the output on a sound card
    ///   opened by itself, the stream does not open, with [`AudioError::Unsupported`]. A program that
    ///   plays on what this stream plays, as a loopback of its output does, is left out from then on.
    ///   When another program begins or ends to play on another device than the output, the stream may
    ///   lose some tens of milliseconds, which [`Stream::xruns`](super::Stream::xruns) counts.
    SystemSound {
        /// Whether those programs are heard only through the stream while it runs, for one that
        /// plays them processed. Windows cannot: the stream does not open, with
        /// [`AudioError::Unsupported`].
        ///
        /// On Linux they are moved to a sink of the stream's, and back as it stops. One that does not
        /// let itself be moved is heard on its own device too, and one that a person moves to another
        /// device meanwhile is heard only there.
        muted: bool,
    },
}

/// What to open. The device decides what it runs at: read [`OpenStream::format`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct StreamRequest {
    /// The input; `None` for a stream that only plays. One of another device than the output comes
    /// at the output's rate and in its calls, however the clocks of the two run, with more
    /// latency, which [`StreamFormat`](super::StreamFormat) tells. On Windows an interface's input
    /// and output are two devices, and so are those of most devices on Linux, where a sound card's
    /// own (`hw:`) and one of PipeWire do not open together ([`AudioError::Unsupported`]).
    pub input: Option<DeviceChoice>,
    /// The output; `None` for a stream that only records.
    pub output: Option<DeviceChoice>,
    /// The frames per second to set the device to, for every program that uses it; `None` leaves
    /// it as it is. A device that does not have the rate keeps its own, as every device does on
    /// Windows.
    ///
    /// PipeWire runs its devices at one rate, and a device at another only if its settings allow it
    /// (`default.clock.allowed-rates`) and no other program uses the device. A device of ALSA has no
    /// rate of its own: one that is asked for none, or for one it does not have, opens at 48 kHz or
    /// the nearest it has.
    pub sample_rate: Option<f64>,
    /// The frames each call should have, brought within what the device can do; `None` leaves them
    /// to the device. PipeWire's calls have fewer while another program asks for fewer.
    pub frames: Option<usize>,
}

impl StreamRequest {
    /// A stream that plays on `output`.
    #[must_use]
    pub fn output(output: DeviceChoice) -> StreamRequest {
        StreamRequest {
            input: None,
            output: Some(output),
            sample_rate: None,
            frames: None,
        }
    }

    /// A stream that records from `input`.
    #[must_use]
    pub fn input(input: DeviceChoice) -> StreamRequest {
        StreamRequest {
            input: Some(input),
            output: None,
            sample_rate: None,
            frames: None,
        }
    }

    /// The stream with an input from `input` too.
    #[must_use]
    pub fn with_input(mut self, input: DeviceChoice) -> StreamRequest {
        self.input = Some(input);
        self
    }

    /// Asks for `sample_rate` ([`StreamRequest::sample_rate`]).
    #[must_use]
    pub fn with_sample_rate(mut self, sample_rate: f64) -> StreamRequest {
        self.sample_rate = Some(sample_rate);
        self
    }

    /// Asks for calls of `frames` frames ([`StreamRequest::frames`]).
    #[must_use]
    pub fn with_frames(mut self, frames: usize) -> StreamRequest {
        self.frames = Some(frames);
        self
    }

    /// Opens the device, which does not call yet. One of PipeWire already plays silence.
    ///
    /// On Linux the threads that call the application for ALSA take their realtime scheduling as
    /// `plughost_thread::Realtime` of the crate `plughost-thread` does, which may set a limit on the
    /// whole process that its documentation describes. PipeWire's library gives it to its own, as its
    /// configuration for clients says, and may set the same limit.
    ///
    /// # Errors
    ///
    /// [`AudioError::NoDevice`] when a device asked for is not there, as none of PipeWire's is until
    /// its session manager runs, which this waits two seconds for, [`AudioError::Format`] for one
    /// that reports a format no stream can have or a request for neither direction,
    /// [`AudioError::Busy`] for one that another stream or program has to itself,
    /// [`AudioError::RateConflict`] for one that refuses its own format,
    /// [`AudioError::Unsupported`] for what the system cannot do, and [`AudioError::System`] when it
    /// refuses.
    pub fn open(&self) -> Result<OpenStream, AudioError> {
        system::open(self)
    }
}
