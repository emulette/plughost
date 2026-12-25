//! A system whose audio devices this crate does not open: it has none.

use super::device::{DeviceInfo, InputAccess, StreamRequest};
use super::stream::OpenStream;
use crate::AudioError;

#[expect(
    clippy::unnecessary_wraps,
    reason = "the systems whose devices are listed may fail to"
)]
pub(super) fn devices() -> Result<Vec<DeviceInfo>, AudioError> {
    Ok(Vec::new())
}

pub(super) fn open(_request: &StreamRequest) -> Result<OpenStream, AudioError> {
    Err(AudioError::NoDevice)
}

pub(super) fn input_access() -> InputAccess {
    InputAccess::Unknown
}
