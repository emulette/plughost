//! Windows: WASAPI's shared mode, which wakes a thread of this module for each period of an endpoint.
//! An endpoint has one direction, and Windows does not tell whether two of them share a clock, so
//! an input always comes to an output's calls through a [`bridge`].

mod client;
mod default;
mod input;
mod output;
mod system_sound;
mod time;
mod worker;

use std::sync::Arc;

use windows::Devices::Enumeration::{DeviceAccessInformation, DeviceAccessStatus, DeviceClass};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{E_INVALIDARG, ERROR_NOT_FOUND};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_UNSUPPORTED_FORMAT,
    DEVICE_STATE_ACTIVE, EDataFlow, IMMDevice, IMMDeviceEnumerator, IMMEndpoint,
    MMDeviceEnumerator, eAll, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::core::{HSTRING, Interface, PWSTR};
use worker::{Job, Role, Runs, Shared, Source, Worker, on_thread};

use super::backend::{Driver, Feeder, Follower, Opened, Running, bridge};
use super::device::{DeviceChoice, DeviceId, DeviceInfo, InputAccess, StreamRequest};
use super::{BufferFrames, Direction, OpenStream, StreamFormat};
use crate::AudioError;

/// What a call that failed means for a device that does not run yet.
fn refused(error: &windows::core::Error) -> AudioError {
    match error.code() {
        AUDCLNT_E_DEVICE_INVALIDATED => AudioError::Disconnected,
        AUDCLNT_E_DEVICE_IN_USE => AudioError::Busy,
        AUDCLNT_E_UNSUPPORTED_FORMAT => AudioError::RateConflict,
        code if code == ERROR_NOT_FOUND.to_hresult() => AudioError::NoDevice,
        code => AudioError::System(code.0),
    }
}

fn flow(direction: Direction) -> EDataFlow {
    match direction {
        Direction::Input => eCapture,
        Direction::Output => eRender,
    }
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    // SAFETY: creates an object of the system; every thread that comes here has entered COM.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// The text the system made at `text`, which is given back to it.
///
/// # Safety
///
/// `text` is null or a string that ends with a zero, made for the caller by a COM call.
unsafe fn taken(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: by this function's contract; the string is not used after it is freed.
    unsafe {
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        copy
    }
}

fn id(device: &IMMDevice) -> windows::core::Result<String> {
    // SAFETY: the call makes the string for its caller.
    Ok(unsafe { taken(device.GetId()?) })
}

/// The ID of a direction's default endpoint; empty when it has none.
fn default_id(enumerator: &IMMDeviceEnumerator, direction: Direction) -> String {
    // SAFETY: takes nothing by pointer.
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(flow(direction), eConsole) };
    device.and_then(|device| id(&device)).unwrap_or_default()
}

fn find(choice: &DeviceChoice, direction: Direction) -> Result<IMMDevice, AudioError> {
    let enumerator = enumerator().map_err(|error| refused(&error))?;
    match choice {
        DeviceChoice::Default => {
            // SAFETY: takes nothing by pointer.
            unsafe { enumerator.GetDefaultAudioEndpoint(flow(direction), eConsole) }
                .map_err(|error| refused(&error))
        }
        DeviceChoice::Id(id) => {
            // SAFETY: the string outlives the call.
            let device =
                unsafe { enumerator.GetDevice(&HSTRING::from(id.as_str())) }.map_err(|error| {
                    match error.code() {
                        // Not what an endpoint's ID looks like.
                        E_INVALIDARG => AudioError::NoDevice,
                        _ => refused(&error),
                    }
                })?;
            // SAFETY: takes nothing.
            let its = (device.cast::<IMMEndpoint>())
                .and_then(|endpoint| unsafe { endpoint.GetDataFlow() })
                .map_err(|error| refused(&error))?;
            if !active(&device) || its != flow(direction) {
                return Err(AudioError::NoDevice);
            }
            Ok(device)
        }
        DeviceChoice::SystemSound { .. } => Err(AudioError::NoDevice),
    }
}

/// Whether the endpoint is there to be used.
fn active(device: &IMMDevice) -> bool {
    // SAFETY: takes nothing.
    unsafe { device.GetState() }.is_ok_and(|state| state == DEVICE_STATE_ACTIVE)
}

pub(super) fn devices() -> Result<Vec<DeviceInfo>, AudioError> {
    on_thread(|| {
        let failed = |error| refused(&error);
        let enumerator = enumerator().map_err(failed)?;
        // SAFETY: takes nothing by pointer.
        let all = unsafe { enumerator.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE) };
        let all = all.map_err(failed)?;
        // SAFETY: takes nothing.
        let count = unsafe { all.GetCount() }.map_err(failed)?;
        let defaults = [Direction::Input, Direction::Output]
            .map(|direction| default_id(&enumerator, direction));
        // An endpoint that leaves while it is read is left out.
        Ok((0..count)
            // SAFETY: takes a number.
            .filter_map(|index| info(&unsafe { all.Item(index) }.ok()?, &defaults).ok())
            .collect())
    })
}

/// What people see of `device`, where the input and the output of these IDs are the defaults.
fn info(device: &IMMDevice, defaults: &[String; 2]) -> Result<DeviceInfo, AudioError> {
    let failed = |error| refused(&error);
    let id = id(device).map_err(failed)?;
    // SAFETY: the key is a constant, and the rest takes nothing by pointer.
    let (name, direction) = unsafe {
        let store = device.OpenPropertyStore(STGM_READ).map_err(failed)?;
        let name = store.GetValue(&PKEY_Device_FriendlyName).map_err(failed)?;
        let endpoint = device.cast::<IMMEndpoint>().map_err(failed)?;
        (name.to_string(), endpoint.GetDataFlow().map_err(failed)?)
    };
    let (channels, sample_rate) = client::mix(device)?;
    let input = direction == eCapture;
    let [default_input, default_output] = defaults;
    Ok(DeviceInfo {
        name,
        inputs: if input { channels } else { 0 },
        outputs: if input { 0 } else { channels },
        sample_rate: f64::from(sample_rate),
        default_input: input && id == *default_input,
        default_output: !input && id == *default_output,
        id: DeviceId::new(id),
    })
}

pub(super) fn input_access() -> InputAccess {
    let status = on_thread(|| {
        DeviceAccessInformation::CreateFromDeviceClass(DeviceClass::AudioCapture)
            .and_then(|access| access.CurrentStatus())
            .map_err(|error| refused(&error))
    });
    match status {
        Ok(DeviceAccessStatus::Allowed) => InputAccess::Granted,
        Ok(DeviceAccessStatus::DeniedByUser | DeviceAccessStatus::DeniedBySystem) => {
            InputAccess::Denied
        }
        _ => InputAccess::Unknown,
    }
}

pub(super) fn open(request: &StreamRequest) -> Result<OpenStream, AudioError> {
    if let Some(DeviceChoice::SystemSound { muted: true }) = request.input {
        return Err(AudioError::Unsupported);
    }
    let shared = Arc::new(Shared::new()?);
    let output = (request.output.clone())
        .map(|choice| {
            let source = Source::Endpoint {
                choice,
                direction: Direction::Output,
            };
            Worker::open(source, request.frames, &shared)
        })
        .transpose()?;
    let input = (request.input.clone())
        .map(|choice| {
            let source = match choice {
                DeviceChoice::SystemSound { .. } => Source::SystemSound {
                    sample_rate: output.as_ref().map(|(_, runs)| runs.sample_rate),
                },
                choice => Source::Endpoint {
                    choice,
                    direction: Direction::Input,
                },
            };
            Worker::open(source, request.frames, &shared)
        })
        .transpose()?;
    let (format, device) = match (input, output) {
        (Some((input, recorded)), Some((output, played))) => {
            // The engine gives a packet at the next of its ticks, which comes up to a period after
            // the packet is whole, and the system may hold the thread up for another, as an
            // output's. Packets of the system's sound may be shorter than told.
            let late = recorded.period.saturating_mul(2);
            let recorded = Runs {
                latency: recorded.latency.saturating_add(late),
                ..recorded
            }
            .input(BufferFrames::UpTo(late))?;
            let played = played.output()?;
            let (feeder, follower, arrives) = bridge(&recorded, &played)?;
            let format = StreamFormat::new(
                played.sample_rate,
                played.frames,
                Some(arrives),
                played.output,
            )?;
            let device = OpenDevice {
                driving: output,
                input: Some((input, feeder, Box::new(follower))),
            };
            (format, device)
        }
        (Some((driving, runs)), None) => {
            let format = runs.input(BufferFrames::UpTo(runs.buffer))?;
            (
                format,
                OpenDevice {
                    driving,
                    input: None,
                },
            )
        }
        (None, Some((driving, runs))) => (
            runs.output()?,
            OpenDevice {
                driving,
                input: None,
            },
        ),
        (None, None) => return Err(AudioError::Format),
    };
    Ok(OpenStream::new(format, Box::new(device)))
}

/// The worker whose calls are the stream's, and the one that brings their input where that is
/// another. Dropping them closes the devices.
struct OpenDevice {
    driving: Worker,
    input: Option<(Worker, Feeder, Box<Follower>)>,
}

struct RunningDevice {
    driving: Worker,
    input: Option<Worker>,
}

impl Opened for OpenDevice {
    fn start(
        self: Box<Self>,
        driver: Box<Driver>,
    ) -> Result<Box<dyn Running>, (AudioError, Box<Driver>)> {
        let OpenDevice { driving, input } = *self;
        let reporter = driver.reporter();
        let (input, follower) = match input {
            Some((worker, feeder, follower)) => {
                let role = Role::Feed(feeder);
                let reporter = reporter.clone();
                if let Err(error) = worker.start(Job { role, reporter }) {
                    return Err((error, driver));
                }
                (Some(worker), Some(follower))
            }
            None => (None, None),
        };
        let role = Role::Drive(driver, follower);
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
