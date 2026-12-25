//! A device without hardware, for tests of what runs on one.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::block::shift;
use super::driver::{Call, Driver};
use super::format::{BufferFrames, ChannelFormat, StreamFormat};
use super::stream::{Direction, OpenStream, Opened, Running, StreamChange};
use crate::AudioError;

/// An audio device that exists only in the process and calls back when a test says so
/// ([`VirtualDevice::call`]), on the test's thread and on a clock that only the calls move. It
/// runs a callback the way hardware does: calls of any size, late calls, lost audio, a device that
/// leaves or changes its rate. Clones are the same device. A callback on it must not use it.
#[derive(Clone)]
pub struct VirtualDevice {
    shared: Arc<Mutex<Shared>>,
}

struct Shared {
    format: StreamFormat,
    /// Whether the device tells the times of its audio, as hardware with a clock does.
    timed: bool,
    connected: bool,
    /// When the next call is due.
    due: Instant,
    /// The stream that runs, if any. A device runs one at a time.
    driver: Option<Box<Driver>>,
    /// Whether the driver is called: a device that left or changed its format calls no more.
    calling: bool,
}

/// One call a [`VirtualDevice`] makes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct VirtualCall {
    /// Frames of the call.
    pub frames: usize,
    /// How long after its time the call comes, as on a busy system.
    pub late: Duration,
    /// The frames lost before the call; `None` when none were.
    pub lost: Option<u64>,
}

impl VirtualCall {
    /// A call of `frames` frames, on time and following the one before.
    #[must_use]
    pub fn new(frames: usize) -> VirtualCall {
        VirtualCall {
            frames,
            late: Duration::ZERO,
            lost: None,
        }
    }

    /// The call coming `late` after its time.
    #[must_use]
    pub fn late(mut self, late: Duration) -> VirtualCall {
        self.late = late;
        self
    }

    /// The call coming after `frames` frames were lost.
    #[must_use]
    pub fn after_losing(mut self, frames: u64) -> VirtualCall {
        self.lost = Some(frames);
        self
    }
}

impl VirtualDevice {
    /// A device at `sample_rate` that calls with `frames` frames, of `inputs` input and `outputs`
    /// output channels. A direction of no channels is not there.
    ///
    /// # Errors
    ///
    /// [`AudioError::Format`] for a rate that is not positive and finite, no channels at all, and
    /// more channels or frames than any device has.
    pub fn new(
        sample_rate: f64,
        frames: BufferFrames,
        inputs: usize,
        outputs: usize,
    ) -> Result<VirtualDevice, AudioError> {
        // As a device with one buffer each way, which a block fills and leaves whole.
        let direction =
            |channels| (channels > 0).then(|| ChannelFormat::new(channels, frames.max()));
        let format = StreamFormat::new(sample_rate, frames, direction(inputs), direction(outputs))?;
        Ok(VirtualDevice {
            shared: Arc::new(Mutex::new(Shared {
                format,
                timed: true,
                connected: true,
                due: Instant::now(),
                driver: None,
                calling: false,
            })),
        })
    }

    /// Whether the device tells the times of its audio; it does unless told not to here. Without
    /// them a stream estimates its times from the calls.
    #[must_use]
    pub fn timed(self, timed: bool) -> VirtualDevice {
        self.lock().timed = timed;
        self
    }

    /// The format a stream opened now runs at.
    #[must_use]
    pub fn format(&self) -> StreamFormat {
        self.lock().format
    }

    /// Opens the device.
    ///
    /// # Errors
    ///
    /// [`AudioError::Disconnected`] after [`VirtualDevice::disconnect`].
    pub fn open(&self) -> Result<OpenStream, AudioError> {
        let shared = self.lock();
        if !shared.connected {
            return Err(AudioError::Disconnected);
        }
        let device = Box::new(Device {
            shared: Arc::clone(&self.shared),
            format: shared.format,
        });
        Ok(OpenStream::new(shared.format, device))
    }

    /// Calls the running stream's callback once with `input`, a slice of samples a channel, and
    /// returns what it played, as many samples a channel. An input channel or sample that is not
    /// there is silent. The device's clock moves on by the frames of the call, and by those lost
    /// before it. `None` when no stream runs on the device any more.
    pub fn call(&self, call: &VirtualCall, input: &[&[f32]]) -> Option<Vec<Vec<f32>>> {
        let mut output = Vec::new();
        self.call_into(call, input, &mut output).then_some(output)
    }

    /// [`VirtualDevice::call`] that plays into `output` and returns whether a stream ran. It
    /// allocates nothing when `output` already has the room.
    pub fn call_into(
        &self,
        call: &VirtualCall,
        input: &[&[f32]],
        output: &mut Vec<Vec<f32>>,
    ) -> bool {
        let mut shared = self.lock();
        let Shared {
            format,
            timed,
            due,
            driver,
            calling,
            ..
        } = &mut *shared;
        let Some(driver) = driver.as_mut().filter(|_| *calling) else {
            return false;
        };
        let rate = format.sample_rate;
        let first = shift(*due, call.lost.unwrap_or(0) as f64, rate);
        *due = shift(first, call.frames as f64, rate);
        output.resize_with(format.output.map_or(0, |output| output.channels), Vec::new);
        for channel in &mut *output {
            channel.resize(call.frames, 0.0);
        }
        let length = call.frames as f64;
        driver.run(
            &Call {
                frames: call.frames,
                now: first.checked_add(call.late).unwrap_or(first),
                // The input is the block that just ended, and the output plays as the next begins.
                input: timed.then(|| shift(first, -length, rate)),
                output: timed.then(|| shift(first, length, rate)),
                lost: call.lost,
            },
            |channel, at, samples| {
                let given = input.get(channel).and_then(|input| input.get(at..));
                let given = given.unwrap_or(&[]);
                let count = given.len().min(samples.len());
                samples[..count].copy_from_slice(&given[..count]);
                samples[count..].fill(0.0);
            },
            |channel, at, samples| output[channel][at..][..samples.len()].copy_from_slice(samples),
        );
        true
    }

    /// When the next call is due, on the device's clock.
    #[must_use]
    pub fn now(&self) -> Instant {
        self.lock().due
    }

    /// Takes the device away: its stream learns of it and is called no more, and no other opens
    /// until [`VirtualDevice::connect`].
    pub fn disconnect(&self) {
        let mut shared = self.lock();
        shared.connected = false;
        let direction = match shared.format.output {
            Some(_) => Direction::Output,
            None => Direction::Input,
        };
        shared.end(StreamChange::Disconnected(direction));
    }

    /// Tells the running stream that the system's default device of `direction` is now another one,
    /// as a stream opened on the default learns. The device calls on.
    pub fn change_default(&self, direction: Direction) {
        if let Some(driver) = &self.lock().driver {
            driver
                .reporter()
                .change(StreamChange::DefaultChanged(direction));
        }
    }

    /// Brings the device back.
    pub fn connect(&self) {
        self.lock().connected = true;
    }

    /// Changes the device's rate and the frames of its calls, as another application or the user
    /// does in the system's settings: its stream learns of it and is called no more, and the next
    /// one opened runs at them.
    ///
    /// # Errors
    ///
    /// [`AudioError::Format`], with nothing changed, for what [`VirtualDevice::new`] refuses.
    pub fn set_format(&self, sample_rate: f64, frames: BufferFrames) -> Result<(), AudioError> {
        let mut shared = self.lock();
        let channels = |direction: Option<ChannelFormat>| {
            direction.map(|format| ChannelFormat::new(format.channels, frames.max()))
        };
        let (input, output) = (
            channels(shared.format.input),
            channels(shared.format.output),
        );
        shared.format = StreamFormat::new(sample_rate, frames, input, output)?;
        shared.end(StreamChange::FormatChanged);
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        lock(&self.shared)
    }
}

/// A callback that panicked in a test leaves the device usable for what the test checks next.
fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The device as a stream on it holds it, opened at `format`.
struct Device {
    shared: Arc<Mutex<Shared>>,
    format: StreamFormat,
}

impl Opened for Device {
    fn start(
        self: Box<Self>,
        driver: Box<Driver>,
    ) -> Result<Box<dyn Running>, (AudioError, Box<Driver>)> {
        let mut shared = lock(&self.shared);
        let refused = if !shared.connected {
            Some(AudioError::Disconnected)
        } else if shared.format != self.format {
            Some(AudioError::Changed)
        } else if shared.driver.is_some() {
            Some(AudioError::Busy)
        } else {
            None
        };
        if let Some(error) = refused {
            return Err((error, driver));
        }
        shared.driver = Some(driver);
        shared.calling = true;
        drop(shared);
        Ok(self)
    }
}

impl Running for Device {
    fn stop(self: Box<Self>) -> Box<Driver> {
        let mut shared = lock(&self.shared);
        shared.calling = false;
        shared
            .driver
            .take()
            .expect("the device holds the driver of the stream that runs on it")
    }
}

impl Shared {
    /// Tells the running stream of `change` and calls it no more.
    fn end(&mut self, change: StreamChange) {
        if let Some(driver) = self.driver.as_ref().filter(|_| self.calling) {
            driver.reporter().change(change);
        }
        self.calling = false;
    }
}

impl std::fmt::Debug for VirtualDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualDevice")
            .field("format", &self.format())
            .finish_non_exhaustive()
    }
}
