//! Audio devices that call an application back with the input and the output of the same moment.
//!
//! Opening a device gives an [`OpenStream`], whose [`StreamFormat`] holds what the device really
//! runs at. The application prepares what it processes with for that format, then hands its
//! [`AudioCallback`] to [`OpenStream::start`]. Each call gets one [`AudioBlock`]: planar `f32`
//! input and output of as many frames as the device asked for, with the time the input arrived and
//! the time the output will play. [`Stream::stop`] gives the callback back, so that what it holds
//! outlives the device it played on.
//!
//! What needs blocks of one size, as a plugin host's realtime endpoint does, goes in a
//! [`FixedQuantum`], a callback that calls another with exactly that many frames.
//!
//! [`VirtualDevice`] is a device a test drives, on a clock the test moves.
//!
//! ```
//! use plughost_device::audio::{
//!     AudioBlock, BufferFrames, FixedQuantum, VirtualCall, VirtualDevice,
//! };
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let device = VirtualDevice::new(48_000.0, BufferFrames::Fixed(480), 1, 2)?;
//! let opened = device.open()?;
//! // Plays the input on every output channel, in blocks of 256 frames.
//! let through = |block: &mut AudioBlock<'_>| {
//!     let input = block.input().and_then(|input| input.channel(0));
//!     if let (Some(input), Some(output)) = (input, block.output()) {
//!         for channel in output.channels_mut() {
//!             channel.copy_from_slice(input);
//!         }
//!     }
//! };
//! let callback = FixedQuantum::new(256, opened.format(), through)?;
//! let latency = callback.latency();
//! let stream = opened.start(callback)?;
//!
//! let played = device.call(&VirtualCall::new(480), &[&[0.5; 480]]).unwrap();
//! assert_eq!(played[1][latency - 1..=latency], [0.0, 0.5]);
//!
//! // The callback comes back, to start again on another device.
//! let _callback = stream.stop();
//! # Ok(())
//! # }
//! ```

mod block;
mod bridge;
mod clock;
#[cfg(target_os = "macos")]
mod coreaudio;
mod device;
mod driver;
mod format;
#[cfg(target_os = "linux")]
mod linux;
mod quantum;
#[cfg(any(target_os = "linux", windows))]
mod sample;
mod stream;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod unsupported;
mod virtual_device;
#[cfg(windows)]
mod wasapi;

#[cfg(target_os = "macos")]
use coreaudio as system;
#[cfg(target_os = "linux")]
use linux as system;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
use unsupported as system;
#[cfg(windows)]
use wasapi as system;

pub use block::{AudioBlock, AudioInput, AudioOutput, StreamTime};
pub use device::{
    DeviceChoice, DeviceId, DeviceInfo, InputAccess, StreamRequest, devices, input_access,
};
pub use format::{BufferFrames, ChannelFormat, StreamFormat};
pub use quantum::FixedQuantum;
pub use stream::{AudioCallback, Direction, OpenStream, Stream, StreamChange};
pub use virtual_device::{VirtualCall, VirtualDevice};

/// What a device of another crate implements to run an [`AudioCallback`], and what plughost's command
/// line asks for besides. Not covered by semantic versioning.
#[doc(hidden)]
pub mod backend {
    pub use super::bridge::{Feeder, Follower, bridge};
    pub use super::device::device;
    pub use super::driver::{Call, Driver, Reporter};
    #[cfg(any(target_os = "linux", windows))]
    pub use super::sample::SampleFormat;
    pub use super::stream::{Opened, Running};
}
