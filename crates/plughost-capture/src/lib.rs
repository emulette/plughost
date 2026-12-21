#![doc = include_str!("../README.md")]
#![warn(missing_docs)]
#![warn(clippy::unwrap_used)]

#[cfg(target_os = "macos")]
mod capture;
#[cfg(target_os = "macos")]
#[cfg(target_os = "macos")]
pub use capture::{
    Capture, CaptureError, CaptureOptions, Frame, PixelFormat, Screenshot, StopReason,
    screenshot_window,
};
