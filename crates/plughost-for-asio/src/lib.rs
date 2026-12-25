#![cfg(windows)]
#![doc = include_str!("../README.md")]
#![warn(missing_docs)]
#![warn(clippy::unwrap_used)]

mod host;
mod registry;
mod shim;
mod stream;

use std::sync::{Mutex, MutexGuard, PoisonError};

use host::{Host, Wanted};
use plughost_device::AudioError;
use plughost_device::audio::backend::{Driver, Opened, Running};
use plughost_device::audio::{DeviceChoice, DeviceInfo, OpenStream, StreamRequest};
use registry::Installed;

/// The driver of the process's stream, while there is one. Held while drivers are loaded, as many
/// exist only once in a process or take the hardware from the others.
static IN_USE: Mutex<Option<DeviceInfo>> = Mutex::new(None);

fn in_use() -> MutexGuard<'static, Option<DeviceInfo>> {
    IN_USE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The ASIO drivers of this system whose hardware is there, by the names they are installed under.
/// A driver's ID is `asio:` and its class ID in braces.
///
/// Each driver is loaded to ask for its channels and its rate, which takes a moment: some tenths of
/// a second for some. While a stream of this crate is open, only the driver of that stream is
/// listed, and none is loaded, since many drivers take the hardware from the others or exist only
/// once in a process.
///
/// None is the system's default device.
///
/// # Errors
///
/// [`AudioError::System`] when the system does not tell which drivers are installed or refuses a
/// thread to load them on.
pub fn devices() -> Result<Vec<DeviceInfo>, AudioError> {
    let in_use = in_use();
    if let Some(device) = &*in_use {
        return Ok(vec![device.clone()]);
    }
    host::devices(registry::installed()?)
}

/// Opens the ASIO driver that `request` names by its ID ([`DeviceChoice::Id`]), for its output, its
/// input or both. The driver does not call yet.
///
/// A process has one stream of this crate at a time, open or running, as a driver's calls do not
/// tell which stream they are for.
///
/// The driver keeps its rate where it does not have the one asked for, and is set to it for every
/// program otherwise. The frames of each call are those nearest to the ones asked for that the driver
/// can do.
///
/// # Errors
///
/// - [`AudioError::NoDevice`] when the request names no ASIO driver, without any being loaded, so
///   that an application can go on to [`StreamRequest::open`], and for a driver without channels in
///   a direction asked for.
/// - [`AudioError::Unsupported`] for a driver in one direction and any other device in the other.
/// - [`AudioError::Busy`] while another stream of this crate is open.
/// - [`AudioError::Refused`] when the driver refuses, with its reason, as one does whose hardware
///   is not there.
/// - [`AudioError::Disconnected`] when the driver says that its hardware is not there.
/// - [`AudioError::Format`] for a driver whose samples or numbers no stream can have.
/// - [`AudioError::System`] when the driver does not load.
pub fn open(request: &StreamRequest) -> Result<OpenStream, AudioError> {
    let Some(driver) = named(request)? else {
        return Err(AudioError::NoDevice);
    };
    let mut in_use = in_use();
    if in_use.is_some() {
        return Err(AudioError::Busy);
    }
    let (host, opened) = Host::open(Wanted {
        driver,
        input: request.input.is_some(),
        output: request.output.is_some(),
        sample_rate: request.sample_rate,
        frames: request.frames,
    })?;
    *in_use = Some(opened.device);
    let device = Device { host, _use: Use };
    Ok(OpenStream::new(opened.format, Box::new(device)))
}

/// The driver that `request` names, if it does.
fn named(request: &StreamRequest) -> Result<Option<Installed>, AudioError> {
    let ids = [&request.input, &request.output].map(|choice| match choice {
        Some(DeviceChoice::Id(id)) if id.as_str().starts_with(registry::PREFIX) => Some(id),
        _ => None,
    });
    if ids == [None, None] {
        return Ok(None);
    }
    let mut installed = registry::installed()?;
    let mut position = |id| installed.iter().position(|driver| Some(&driver.id()) == id);
    let index = match ids.map(&mut position) {
        [None, None] => return Ok(None),
        [Some(input), Some(output)] if input == output => input,
        [Some(index), None] if request.output.is_none() => index,
        [None, Some(index)] if request.input.is_none() => index,
        _ => return Err(AudioError::Unsupported),
    };
    Ok(Some(installed.swap_remove(index)))
}

/// The process's stream, until it is dropped.
struct Use;

impl Drop for Use {
    fn drop(&mut self) {
        *in_use() = None;
    }
}

/// The open driver, whose fields are dropped in this order: no other may be loaded before it is gone.
struct Device {
    host: Host,
    _use: Use,
}

impl Opened for Device {
    fn start(
        self: Box<Self>,
        driver: Box<Driver>,
    ) -> Result<Box<dyn Running>, (AudioError, Box<Driver>)> {
        match self.host.start(driver) {
            Ok(()) => Ok(self),
            Err(error) => Err((error, self.stop())),
        }
    }
}

impl Running for Device {
    fn stop(self: Box<Self>) -> Box<Driver> {
        let Device { host, _use } = *self;
        host.finish()
            .expect("the thread keeps the driver it was given until it ends")
    }
}
