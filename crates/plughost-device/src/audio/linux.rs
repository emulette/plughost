//! Linux: PipeWire, whose graph has the devices of a desktop, and ALSA, which opens a sound card by
//! itself, and serves everything where there is no PipeWire.

mod alsa;
mod monotonic;
mod pipewire;

use super::device::{DeviceChoice, DeviceInfo, InputAccess, StreamRequest};
use super::stream::OpenStream;
use crate::AudioError;

/// Whether `choice` is a sound card opened by itself, past any sound server.
fn is_card(choice: &DeviceChoice) -> bool {
    let DeviceChoice::Id(id) = choice else {
        return false;
    };
    ["hw:", "plughw:"]
        .iter()
        .any(|plugin| id.as_str().starts_with(plugin))
}

pub(super) fn devices() -> Result<Vec<DeviceInfo>, AudioError> {
    let Some(mut devices) = self::pipewire::devices()? else {
        return Ok(self::alsa::devices());
    };
    devices.extend(self::alsa::cards(None));
    Ok(devices)
}

/// Those of [`devices`] that `choice` may be.
pub(super) fn devices_for(choice: &DeviceChoice) -> Result<Vec<DeviceInfo>, AudioError> {
    if let DeviceChoice::Id(id) = choice
        && is_card(choice)
    {
        return Ok(self::alsa::cards(Some(id.as_str())));
    }
    let devices = self::pipewire::devices()?;
    Ok(devices.unwrap_or_else(|| self::alsa::default().into_iter().collect()))
}

pub(super) fn open(request: &StreamRequest) -> Result<OpenStream, AudioError> {
    let choices = [&request.input, &request.output].into_iter().flatten();
    let cards = choices.clone().filter(|choice| is_card(choice)).count();
    // PipeWire is not asked for what it has no part in.
    if cards == choices.count() {
        return self::alsa::open(request);
    }
    match self::pipewire::connect()? {
        // Nothing brings a card's clock and that of the graph together.
        Some(_) if cards > 0 => Err(AudioError::Unsupported),
        Some(connection) => self::pipewire::open(connection, request),
        None => self::alsa::open(request),
    }
}

pub(super) fn input_access() -> InputAccess {
    InputAccess::Unknown
}
