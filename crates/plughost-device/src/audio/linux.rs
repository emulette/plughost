//! Linux: ALSA, which reaches a sound card itself, and through its plug-ins the sound servers.

mod alsa;
mod monotonic;

use super::device::{DeviceInfo, InputAccess, StreamRequest};
use super::stream::OpenStream;
use crate::AudioError;

#[expect(
    clippy::unnecessary_wraps,
    reason = "the systems whose devices are listed may fail to"
)]
pub(super) fn devices() -> Result<Vec<DeviceInfo>, AudioError> {
    Ok(self::alsa::devices())
}

pub(super) fn open(request: &StreamRequest) -> Result<OpenStream, AudioError> {
    self::alsa::open(request)
}

pub(super) fn input_access() -> InputAccess {
    InputAccess::Unknown
}
