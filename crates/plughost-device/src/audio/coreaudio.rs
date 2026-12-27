//! macOS: a CoreAudio device's own callback, its IOProc, which gets the input and the output of a
//! cycle together with both of their times.

mod property;
mod tap;

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_audio::{
    AudioConvertHostTimeToNanos, AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID,
    AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop, AudioGetCurrentHostTime, AudioObjectID,
    AudioObjectPropertyScope, AudioObjectPropertySelector,
    kAudioDevicePropertyAvailableNominalSampleRates, kAudioDevicePropertyBufferFrameSize,
    kAudioDevicePropertyBufferFrameSizeRange, kAudioDevicePropertyDeviceIsAlive,
    kAudioDevicePropertyDeviceUID, kAudioDevicePropertyIOProcStreamUsage,
    kAudioDevicePropertyLatency, kAudioDevicePropertyNominalSampleRate,
    kAudioDevicePropertySafetyOffset, kAudioDevicePropertyStreams,
    kAudioDevicePropertyUsesVariableBufferFrameSizes, kAudioHardwarePropertyDefaultInputDevice,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyDevices,
    kAudioHardwarePropertyServiceRestarted, kAudioObjectPropertyName,
    kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
    kAudioStreamPropertyLatency, kAudioStreamPropertyVirtualFormat,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, AudioTimeStampFlags,
};
use property::{Property, Range, Watch, check};
use tap::Tap;

use super::backend::{Call, Driver, Feeder, Follower, Opened, Reporter, Running, bridge};
use super::device::{DeviceChoice, DeviceId, DeviceInfo, InputAccess, StreamRequest};
use super::{BufferFrames, ChannelFormat, Direction, OpenStream, StreamChange, StreamFormat};
use crate::AudioError;

const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;
/// What a missing object's ID reads as.
const NONE: AudioObjectID = 0;

/// How long a device may take to run at another rate, which some reach only after they stop and
/// start their clock, or one that was made to have its streams.
const CHANGE_WAIT: Duration = Duration::from_secs(2);
/// How often it is looked at meanwhile.
const CHANGE_CHECK: Duration = Duration::from_millis(10);

/// A device of the system, and what is read of it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Device(AudioObjectID);

impl Device {
    fn global(self, selector: AudioObjectPropertySelector) -> Property {
        Property::global(self.0, selector)
    }

    fn scoped(self, selector: AudioObjectPropertySelector, input: bool) -> Property {
        Property {
            scope: scope(input),
            ..self.global(selector)
        }
    }

    /// The channels of each stream of a direction, in the order of the buffers the IOProc gets.
    fn streams(self, input: bool) -> Result<Vec<usize>, AudioError> {
        let streams = self
            .scoped(kAudioDevicePropertyStreams, input)
            .list::<u32>()?;
        (streams.into_iter())
            .map(|stream| {
                let format = Property::global(stream, kAudioStreamPropertyVirtualFormat);
                Ok(format.get::<Description>()?.0.mChannelsPerFrame as usize)
            })
            .collect()
    }

    fn channels(self, input: bool) -> usize {
        self.streams(input)
            .map_or(0, |streams| streams.iter().sum())
    }

    fn sample_rate(self) -> Result<f64, AudioError> {
        self.global(kAudioDevicePropertyNominalSampleRate).get()
    }

    fn frames(self) -> Result<BufferFrames, AudioError> {
        let frames = self
            .global(kAudioDevicePropertyBufferFrameSize)
            .get::<u32>()?;
        let most = self.global(kAudioDevicePropertyUsesVariableBufferFrameSizes);
        Ok(match most.get::<u32>() {
            Ok(most) if most > frames => BufferFrames::UpTo(most as usize),
            _ => BufferFrames::Fixed(frames as usize),
        })
    }

    /// What a direction adds between the times the IOProc gets and the connector.
    fn beyond(self, input: bool) -> usize {
        let device = self.scoped(kAudioDevicePropertyLatency, input).get::<u32>();
        let stream = (self
            .scoped(kAudioDevicePropertyStreams, input)
            .list::<u32>())
        .ok()
        .and_then(|streams| {
            Property::global(*streams.first()?, kAudioStreamPropertyLatency)
                .get::<u32>()
                .ok()
        });
        device.unwrap_or(0) as usize + stream.unwrap_or(0) as usize
    }

    /// The format a stream of the directions asked for has now.
    fn format(self, input: bool, output: bool) -> Result<StreamFormat, AudioError> {
        let frames = self.frames()?;
        let direction = |input: bool| {
            let safety = self
                .scoped(kAudioDevicePropertySafetyOffset, input)
                .get::<u32>();
            let latency = self.beyond(input) + safety.unwrap_or(0) as usize + frames.max();
            ChannelFormat::new(self.channels(input), latency)
        };
        StreamFormat::new(
            self.sample_rate()?,
            frames,
            input.then(|| direction(true)),
            output.then(|| direction(false)),
        )
    }

    /// Sets the device to `rate` if it has it, and waits until it runs at it.
    fn set_rate(self, rate: f64) -> Result<(), AudioError> {
        if self.sample_rate()? == rate {
            return Ok(());
        }
        let rates = self.global(kAudioDevicePropertyAvailableNominalSampleRates);
        let has = |range: &Range| (range.lowest..=range.highest).contains(&rate);
        if !rates.list::<Range>()?.iter().any(has) {
            return Ok(());
        }
        self.global(kAudioDevicePropertyNominalSampleRate)
            .set(rate)?;
        let limit = Instant::now() + CHANGE_WAIT;
        while self.sample_rate()? != rate && Instant::now() < limit {
            std::thread::park_timeout(CHANGE_CHECK);
        }
        Ok(())
    }

    /// Sets the frames of this process's calls to the nearest to `frames` the device can do.
    fn set_frames(self, frames: usize) -> Result<(), AudioError> {
        let range = self
            .global(kAudioDevicePropertyBufferFrameSizeRange)
            .get::<Range>()?;
        let frames = (frames as f64).max(range.lowest).min(range.highest);
        self.global(kAudioDevicePropertyBufferFrameSize)
            .set(frames as u32)
    }

    fn info(self) -> Result<DeviceInfo, AudioError> {
        Ok(DeviceInfo {
            id: DeviceId::new(self.global(kAudioDevicePropertyDeviceUID).text()?),
            name: self.global(kAudioObjectPropertyName).text()?,
            inputs: self.channels(true),
            outputs: self.channels(false),
            sample_rate: self.sample_rate()?,
            default_input: default_device(true) == Ok(self),
            default_output: default_device(false) == Ok(self),
        })
    }

    fn find(choice: &DeviceChoice, input: bool) -> Result<Device, AudioError> {
        let found = match choice {
            DeviceChoice::Default => default_device(input)?,
            DeviceChoice::Id(id) => (all()?.into_iter())
                .find(|device| {
                    let uid = device.global(kAudioDevicePropertyDeviceUID).text();
                    uid.is_ok_and(|uid| uid == id.as_str())
                })
                .ok_or(AudioError::NoDevice)?,
            DeviceChoice::SystemSound { .. } => return Err(AudioError::NoDevice),
        };
        if found.channels(input) == 0 {
            return Err(AudioError::NoDevice);
        }
        Ok(found)
    }
}

/// A stream's format as the system writes it, of numbers alone.
#[derive(Clone, Copy)]
#[repr(transparent)]
struct Description(AudioStreamBasicDescription);

impl Default for Description {
    fn default() -> Description {
        Description(AudioStreamBasicDescription {
            mSampleRate: 0.0,
            mFormatID: 0,
            mFormatFlags: 0,
            mBytesPerPacket: 0,
            mFramesPerPacket: 0,
            mBytesPerFrame: 0,
            mChannelsPerFrame: 0,
            mBitsPerChannel: 0,
            mReserved: 0,
        })
    }
}

// SAFETY: a structure of integers and a float, of which any bytes are a value.
unsafe impl property::Plain for Description {}

fn scope(input: bool) -> AudioObjectPropertyScope {
    if input {
        kAudioObjectPropertyScopeInput
    } else {
        kAudioObjectPropertyScopeOutput
    }
}

fn default_selector(input: bool) -> AudioObjectPropertySelector {
    if input {
        kAudioHardwarePropertyDefaultInputDevice
    } else {
        kAudioHardwarePropertyDefaultOutputDevice
    }
}

fn default_device(input: bool) -> Result<Device, AudioError> {
    match Property::global(SYSTEM, default_selector(input)).get()? {
        NONE => Err(AudioError::NoDevice),
        device => Ok(Device(device)),
    }
}

fn all() -> Result<Vec<Device>, AudioError> {
    let devices = Property::global(SYSTEM, kAudioHardwarePropertyDevices).list()?;
    Ok(devices.into_iter().map(Device).collect())
}

pub(super) fn devices() -> Result<Vec<DeviceInfo>, AudioError> {
    // A device that leaves while it is read is left out.
    Ok(all()?
        .into_iter()
        .filter_map(|device| device.info().ok())
        .filter(|device| !tap::made(device.id.as_str()))
        .collect())
}

pub(super) fn open(request: &StreamRequest) -> Result<OpenStream, AudioError> {
    let find = |choice: &Option<DeviceChoice>, input| {
        (choice.as_ref())
            .map(|choice| Device::find(choice, input))
            .transpose()
    };
    let output = find(&request.output, false)?;
    let tap = match request.input {
        Some(DeviceChoice::SystemSound { muted }) => Some(Tap::new(muted)?),
        _ => None,
    };
    let input = match &tap {
        Some(tap) => Some(tap.device()),
        None => find(&request.input, true)?,
    };
    for device in [output, input.filter(|input| Some(*input) != output)]
        .into_iter()
        .flatten()
    {
        if let Some(rate) = request.sample_rate {
            device.set_rate(rate)?;
        }
        if let Some(frames) = request.frames {
            device.set_frames(frames)?;
        }
    }
    let defaults: Vec<_> = [
        (Direction::Output, &request.output, output),
        (Direction::Input, &request.input, input),
    ]
    .into_iter()
    .filter(|(_, choice, _)| **choice == Some(DeviceChoice::Default))
    .filter_map(|(direction, _, device)| Some((direction, device?)))
    .collect();
    let (format, device) = match (input, output) {
        (Some(input), Some(output)) if input != output => {
            let recorded = input.format(true, false)?;
            let played = output.format(false, true)?;
            let (feeder, follower, arrives) = bridge(&recorded, &played)?;
            let format = StreamFormat::new(
                played.sample_rate,
                played.frames,
                Some(arrives),
                played.output,
            )?;
            let device = OpenDevice {
                device: output,
                format: played,
                input: Some((input, recorded, feeder, follower)),
                defaults,
                tap,
            };
            (format, device)
        }
        _ => {
            let device = output.or(input).ok_or(AudioError::Format)?;
            let format = device.format(input.is_some(), output.is_some())?;
            let device = OpenDevice {
                device,
                format,
                input: None,
                defaults,
                tap,
            };
            (format, device)
        }
    };
    Ok(OpenStream::new(format, Box::new(device)))
}

pub(super) fn input_access() -> InputAccess {
    // SAFETY: a constant of the framework.
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
        return InputAccess::Unknown;
    };
    // SAFETY: the media type is one the method takes.
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => InputAccess::Granted,
        AVAuthorizationStatus::Denied | AVAuthorizationStatus::Restricted => InputAccess::Denied,
        AVAuthorizationStatus::NotDetermined => InputAccess::NotAsked,
        _ => InputAccess::Unknown,
    }
}

/// The device whose calls are the stream's, and the one its input comes from when that is another.
struct OpenDevice {
    device: Device,
    format: StreamFormat,
    input: Option<(Device, StreamFormat, Feeder, Follower)>,
    /// The directions opened on the system's default, and the device that was it.
    defaults: Vec<(Direction, Device)>,
    /// What the input's device, or the only one, is there for.
    tap: Option<Tap>,
}

/// What a device's calls are for.
enum Role {
    /// They run the stream's callback, with the input of another device where there is one.
    Drive(Box<Driver>, Option<Box<Follower>>),
    /// They bring that input.
    Feed(Feeder),
}

/// What the IOProc works with.
struct Playing {
    role: Role,
    /// Where each channel is: its buffer, and its place in the buffer's frames.
    input: Vec<Place>,
    output: Vec<Place>,
    /// Frames the connector is beyond the times the IOProc gets, and frames per second.
    input_beyond: usize,
    output_beyond: usize,
    sample_rate: f64,
    /// The device's sample time at which the next call follows this one.
    next: Option<f64>,
}

#[derive(Clone, Copy)]
struct Place {
    buffer: usize,
    channel: usize,
}

/// The channels of streams of these numbers of channels, in order.
fn places(streams: &[usize]) -> Vec<Place> {
    (streams.iter().enumerate())
        .flat_map(|(buffer, channels)| (0..*channels).map(move |channel| Place { buffer, channel }))
        .collect()
}

/// What the IOProc and the stream share. The IOProc only tries the lock: the stream takes it to
/// take the driver out, once, as it ends.
struct Shared {
    playing: Mutex<Option<Playing>>,
    /// Cleared when a device of the stream is no longer the one opened.
    calling: Arc<AtomicBool>,
}

/// The IOProc of a device, registered until it is dropped.
struct Registration {
    device: Device,
    id: AudioDeviceIOProcID,
    shared: *const Shared,
}

// SAFETY: CoreAudio's calls on a device and an IOProc are made from any thread, and `Shared` is
// `Send` and `Sync`.
unsafe impl Send for Registration {}

impl Registration {
    fn new(device: Device, shared: &Arc<Shared>) -> Result<Registration, AudioError> {
        let shared = Arc::into_raw(Arc::clone(shared));
        let mut registration = Registration {
            device,
            id: None,
            shared,
        };
        // SAFETY: the IOProc takes its client data as a `Shared`, which `registration` keeps until
        // the IOProc is gone.
        check(unsafe {
            AudioDeviceCreateIOProcID(
                device.0,
                Some(io_proc),
                shared.cast_mut().cast(),
                NonNull::from(&mut registration.id),
            )
        })?;
        Ok(registration)
    }

    /// Leaves a direction's `streams` out of the IOProc, so that the device does not record for a
    /// stream that only plays, which would ask for the microphone, nor play for one that records.
    fn leave_out(&self, input: bool, streams: usize) -> Result<(), AudioError> {
        let Some(id) = self.id.filter(|_| streams > 0) else {
            return Ok(());
        };
        // `AudioHardwareIOProcStreamUsage`: the IOProc, the number of streams, and for each stream a
        // `u32` that says whether it is on. In words of a pointer's size, the first of which is the
        // IOProc and the second begins with the number; zeros are streams that are off.
        let size = size_of::<usize>() + size_of::<u32>() * (1 + streams);
        let mut usage = vec![0usize; size.div_ceil(size_of::<usize>())];
        usage[0] = id as usize;
        let first = NonNull::from(&mut usage[1]).cast::<u32>();
        // SAFETY: the second word has room for the number, aligned.
        unsafe { first.write(streams as u32) };
        let property = (self.device).scoped(kAudioDevicePropertyIOProcStreamUsage, input);
        // SAFETY: `usage` has `size` bytes, laid out as the property's value.
        unsafe { property.write(NonNull::from(&mut usage[..]).cast(), size as u32) }
    }

    fn start(&self) -> Result<(), AudioError> {
        // SAFETY: the device is asked to run an IOProc registered on it.
        check(unsafe { AudioDeviceStart(self.device.0, self.id) })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if self.id.is_some() {
            // SAFETY: the IOProc is registered on the device; one that is gone answers with an error.
            unsafe {
                AudioDeviceStop(self.device.0, self.id);
                AudioDeviceDestroyIOProcID(self.device.0, self.id);
            }
        }
        // SAFETY: `shared` came from `Arc::into_raw` and is given back once, after the IOProc that
        // used it was taken off the device.
        drop(unsafe { Arc::from_raw(self.shared) });
    }
}

/// The calls of one device, from its start until it is dropped.
struct Calls {
    /// Dropped first, so that nothing is told of a stream that ends.
    _watch: Watch,
    registration: Registration,
}

impl Calls {
    /// Calls for `shared` on `device`, opened at `format`, which are to be started.
    fn new(
        device: Device,
        format: StreamFormat,
        shared: &Arc<Shared>,
        reporter: Reporter,
    ) -> Result<Calls, AudioError> {
        let registration = Registration::new(device, shared)?;
        for (input, used) in [(true, format.input), (false, format.output)] {
            if used.is_none() {
                registration.leave_out(input, device.streams(input)?.len())?;
            }
        }
        let watch = watch(device, format, Arc::clone(&shared.calling), reporter);
        // Watched from here on, so that no change is missed between this look and the start.
        match change(device, &format) {
            Some(StreamChange::Disconnected(_)) => Err(AudioError::Disconnected),
            Some(_) => Err(AudioError::Changed),
            None => Ok(Calls {
                _watch: watch,
                registration,
            }),
        }
    }
}

struct RunningDevice {
    /// Dropped first, so that nothing is told of a stream that ends.
    _system: [Watch; 2],
    /// The stream's calls first, whose end leaves nothing to feed.
    _calls: Vec<Calls>,
    /// Dropped after the calls of its device.
    _tap: Option<Tap>,
    shared: Arc<Shared>,
}

impl Shared {
    fn new(role: Role, device: Device, format: &StreamFormat, calling: &Arc<AtomicBool>) -> Shared {
        let places = |input| places(&device.streams(input).unwrap_or_default());
        let shared = Shared {
            playing: Mutex::new(Some(Playing {
                role,
                input: places(true),
                output: places(false),
                input_beyond: device.beyond(true),
                output_beyond: device.beyond(false),
                sample_rate: format.sample_rate,
                next: None,
            })),
            calling: Arc::clone(calling),
        };
        // The system's lock may allocate as it is first taken, which the IOProc must not.
        drop(shared.playing.lock());
        shared
    }

    /// Takes the driver out, after which a call finds none. A call under way ends first.
    fn take(&self) -> Option<Box<Driver>> {
        let mut playing = self.playing.lock().unwrap_or_else(PoisonError::into_inner);
        match playing.take()?.role {
            Role::Drive(driver, _) => Some(driver),
            Role::Feed(_) => None,
        }
    }
}

impl Opened for OpenDevice {
    fn start(
        self: Box<Self>,
        driver: Box<Driver>,
    ) -> Result<Box<dyn Running>, (AudioError, Box<Driver>)> {
        let OpenDevice {
            device,
            format,
            input,
            defaults,
            tap,
        } = *self;
        let reporter = driver.reporter();
        let calling = Arc::new(AtomicBool::new(true));
        let (feed, follower) = match input {
            Some((input, recorded, feeder, follower)) => {
                let shared = Shared::new(Role::Feed(feeder), input, &recorded, &calling);
                (
                    Some((input, recorded, Arc::new(shared))),
                    Some(Box::new(follower)),
                )
            }
            None => (None, None),
        };
        let role = Role::Drive(driver, follower);
        let shared = Arc::new(Shared::new(role, device, &format, &calling));
        let started = || {
            let mut calls = vec![Calls::new(device, format, &shared, reporter.clone())?];
            if let Some((input, recorded, shared)) = &feed {
                calls.push(Calls::new(*input, *recorded, shared, reporter.clone())?);
            }
            for calls in &calls {
                calls.registration.start()?;
            }
            Ok(calls)
        };
        match started() {
            Ok(calls) => Ok(Box::new(RunningDevice {
                _system: [
                    watch_service(direction(&format), calling, reporter.clone()),
                    watch_defaults(defaults, reporter),
                ],
                _calls: calls,
                _tap: tap,
                shared,
            })),
            Err(error) => {
                let driver = (shared.take()).expect("a stream that did not start keeps its driver");
                Err((error, driver))
            }
        }
    }
}

impl Running for RunningDevice {
    fn stop(self: Box<Self>) -> Box<Driver> {
        let RunningDevice {
            _system: system,
            _calls: calls,
            _tap: tap,
            shared,
        } = *self;
        drop(system);
        drop(calls);
        drop(tap);
        shared
            .take()
            .expect("a stream keeps its driver until it stops")
    }
}

/// How `device` differs from the one opened at `format`, if it does.
fn change(device: Device, format: &StreamFormat) -> Option<StreamChange> {
    let alive = device
        .global(kAudioDevicePropertyDeviceIsAlive)
        .get::<u32>();
    if !alive.is_ok_and(|alive| alive != 0) {
        return Some(StreamChange::Disconnected(direction(format)));
    }
    let now = device.format(format.input.is_some(), format.output.is_some());
    // Latencies follow settings of the device that do not keep the stream from going on.
    let same = now.is_ok_and(|now| {
        let channels = |format: Option<ChannelFormat>| format.map(|format| format.channels);
        now.sample_rate == format.sample_rate
            && now.frames == format.frames
            && channels(now.input) == channels(format.input)
            && channels(now.output) == channels(format.output)
    });
    (!same).then_some(StreamChange::FormatChanged)
}

/// The direction a device opened at `format` is told of as.
fn direction(format: &StreamFormat) -> Direction {
    match format.output {
        Some(_) => Direction::Output,
        None => Direction::Input,
    }
}

/// Tells `reporter` when the device leaves or changes, which also ends the calls through `calling`.
fn watch(
    device: Device,
    format: StreamFormat,
    calling: Arc<AtomicBool>,
    reporter: Reporter,
) -> Watch {
    let changes = [
        device.global(kAudioDevicePropertyDeviceIsAlive),
        device.global(kAudioDevicePropertyNominalSampleRate),
        device.global(kAudioDevicePropertyBufferFrameSize),
        device.scoped(kAudioDevicePropertyStreams, true),
        device.scoped(kAudioDevicePropertyStreams, false),
    ];
    Watch::new(changes, move || {
        if let Some(change) = change(device, &format)
            && calling.swap(false, Ordering::Relaxed)
        {
            reporter.change(change);
        }
    })
}

/// Tells `reporter` when the system's audio service starts over: the IOProcs registered with it are
/// gone, also where its devices come back as they were.
fn watch_service(direction: Direction, calling: Arc<AtomicBool>, reporter: Reporter) -> Watch {
    let restarted = Property::global(SYSTEM, kAudioHardwarePropertyServiceRestarted);
    Watch::new([restarted], move || {
        if calling.swap(false, Ordering::Relaxed) {
            reporter.change(StreamChange::Disconnected(direction));
        }
    })
}

/// Tells `reporter` when the system's default of a direction is no longer the device in `defaults`,
/// also when it changed since that was opened.
fn watch_defaults(defaults: Vec<(Direction, Device)>, reporter: Reporter) -> Watch {
    let input = |direction| direction == Direction::Input;
    let selectors: Vec<_> = (defaults.iter())
        .map(|(direction, _)| Property::global(SYSTEM, default_selector(input(*direction))))
        .collect();
    let defaults = Mutex::new(defaults);
    let look = Arc::new(move || {
        let mut defaults = defaults.lock().unwrap_or_else(PoisonError::into_inner);
        for (direction, before) in &mut *defaults {
            if let Ok(now) = default_device(input(*direction))
                && now != *before
            {
                *before = now;
                reporter.change(StreamChange::DefaultChanged(*direction));
            }
        }
    });
    let watch = Watch::new(selectors, {
        let look = Arc::clone(&look);
        move || look()
    });
    look();
    watch
}

/// The device's call. `extern "C-unwind"` is CoreAudio's type of it; the call itself goes through
/// `cycle`, whose ABI ends the process at a panic rather than unwind into CoreAudio.
///
/// # Safety
///
/// CoreAudio must supply valid timestamps and buffer lists for this call, with readable input
/// and exclusively writable output samples of type `f32`. `shared` must be the live `Shared`
/// registered with this device.
unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    output_time: NonNull<AudioTimeStamp>,
    shared: *mut c_void,
) -> i32 {
    // SAFETY: CoreAudio's pointers are valid during the call, and the client data is the `Shared`
    // the IOProc was registered with, kept until it is taken off the device.
    unsafe { cycle(input, input_time, output, output_time, shared.cast()) };
    0
}

/// # Safety
///
/// As [`io_proc`]'s arguments are: buffers and times valid during the call, buffers of `f32`
/// samples, and a `Shared`.
unsafe extern "C" fn cycle(
    input: NonNull<AudioBufferList>,
    input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    output_time: NonNull<AudioTimeStamp>,
    shared: *const Shared,
) {
    // SAFETY: by this function's contract.
    let (shared, input, output, input_time, output_time) = unsafe {
        (
            &*shared,
            buffers(input),
            buffers(output),
            input_time.as_ref(),
            output_time.as_ref(),
        )
    };
    for buffer in output {
        if !buffer.mData.is_null() {
            // SAFETY: the buffer has as many bytes as it says.
            unsafe { buffer.mData.write_bytes(0, buffer.mDataByteSize as usize) };
        }
    }
    if !shared.calling.load(Ordering::Relaxed) {
        return;
    }
    let Ok(mut playing) = shared.playing.try_lock() else {
        return;
    };
    let Some(playing) = &mut *playing else {
        return;
    };
    let frames = |buffers: &[AudioBuffer]| {
        (buffers.iter())
            .find(|buffer| !buffer.mData.is_null() && buffer.mNumberChannels > 0)
            .map(|buffer| {
                buffer.mDataByteSize as usize / size_of::<f32>() / buffer.mNumberChannels as usize
            })
    };
    let Some(frames) = frames(output)
        .or_else(|| frames(input))
        .filter(|frames| *frames > 0)
    else {
        return;
    };
    let clock = HostClock::now();
    let rate = playing.sample_rate;
    let arrived = clock
        .instant(input_time)
        .map(|time| super::block::shift(time, -(playing.input_beyond as f64), rate));
    let plays = clock
        .instant(output_time)
        .map(|time| super::block::shift(time, playing.output_beyond as f64, rate));
    let sample_time = [output_time, input_time]
        .into_iter()
        .find(|time| time.mFlags.contains(AudioTimeStampFlags::SampleTimeValid))
        .map(|time| time.mSampleTime);
    // A device that skipped cycles says so by its sample time alone.
    let lost = (sample_time.zip(playing.next))
        .map(|(time, next)| time - next)
        .filter(|lost| lost.abs() >= 1.0)
        .map(|lost| lost.max(0.0) as u64);
    playing.next = sample_time.map(|time| time + frames as f64);
    let (input_places, output_places) = (&playing.input, &playing.output);
    let call = Call {
        frames,
        now: clock.now,
        input: arrived,
        output: plays,
        lost,
    };
    let read = |channel, first, samples: &mut [f32]| {
        let place = input_places.get(channel);
        // SAFETY: the buffers are valid during the call, by this function's contract.
        let source = place.and_then(|place| unsafe { channel_of(input, *place, first) });
        match source {
            Some((source, step, room)) => {
                let (given, missing) = samples.split_at_mut(room.min(samples.len()));
                for (frame, sample) in given.iter_mut().enumerate() {
                    // SAFETY: `channel_of` gives `room` samples, `step` apart.
                    *sample = unsafe { source.add(frame * step).read() };
                }
                missing.fill(0.0);
            }
            None => samples.fill(0.0),
        }
    };
    let write = |channel, first, samples: &[f32]| {
        let place = output_places.get(channel);
        // SAFETY: the buffers are valid during the call, by this function's contract.
        let target = place.and_then(|place| unsafe { channel_of(output, *place, first) });
        if let Some((target, step, room)) = target {
            for (frame, sample) in samples.iter().take(room).enumerate() {
                // SAFETY: `channel_of` gives `room` samples, `step` apart.
                unsafe { target.add(frame * step).write(*sample) };
            }
        }
    };
    match &mut playing.role {
        Role::Drive(driver, None) => driver.run(&call, read, write),
        Role::Drive(driver, Some(follower)) => {
            let call = follower.follow(&call);
            let read = |channel, first, samples: &mut [f32]| follower.read(channel, first, samples);
            driver.run(&call, read, write);
        }
        Role::Feed(feeder) => feeder.feed(&call, read),
    }
}

/// The buffers of `list`.
///
/// # Safety
///
/// `list` and its buffers are valid for `'a`.
unsafe fn buffers<'a>(list: NonNull<AudioBufferList>) -> &'a [AudioBuffer] {
    // SAFETY: a list has as many buffers after its header as it says. The place of the first is
    // taken without a reference to the one the type declares.
    unsafe {
        let count = (&raw const (*list.as_ptr()).mNumberBuffers).read();
        let first = (&raw const (*list.as_ptr()).mBuffers).cast::<AudioBuffer>();
        std::slice::from_raw_parts(first, count as usize)
    }
}

/// The samples of a channel from frame `first` on: the first one, the samples from one to the
/// next, and how many there are; `None` when the device gave no buffer for it.
///
/// # Safety
///
/// The buffers hold as many bytes of `f32` samples as they say.
unsafe fn channel_of(
    buffers: &[AudioBuffer],
    place: Place,
    first: usize,
) -> Option<(*mut f32, usize, usize)> {
    let buffer = buffers.get(place.buffer)?;
    let step = buffer.mNumberChannels as usize;
    let samples = buffer.mDataByteSize as usize / size_of::<f32>();
    let start = first * step + place.channel;
    if buffer.mData.is_null() || place.channel >= step || start >= samples {
        return None;
    }
    // SAFETY: `start` is within the buffer.
    let source = unsafe { buffer.mData.cast::<f32>().add(start) };
    Some((source, step, (samples - start).div_ceil(step)))
}

/// One moment on both clocks: CoreAudio's host time and [`Instant`]'s, which on macOS run alike.
struct HostClock {
    now: Instant,
    host: u64,
}

impl HostClock {
    fn now() -> HostClock {
        // SAFETY: reads the clock; it takes nothing.
        let host = unsafe { AudioGetCurrentHostTime() };
        HostClock {
            now: Instant::now(),
            host,
        }
    }

    /// The host time of `time`, if it has one.
    fn instant(&self, time: &AudioTimeStamp) -> Option<Instant> {
        if !time.mFlags.contains(AudioTimeStampFlags::HostTimeValid) {
            return None;
        }
        // SAFETY: converts a number.
        let nanos = |ticks| Duration::from_nanos(unsafe { AudioConvertHostTimeToNanos(ticks) });
        if time.mHostTime >= self.host {
            self.now.checked_add(nanos(time.mHostTime - self.host))
        } else {
            self.now.checked_sub(nanos(self.host - time.mHostTime))
        }
    }
}
