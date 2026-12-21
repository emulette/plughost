//! The pieces of a session that only macOS frameworks without a safe Rust interface give: hardware H.264 encoding of
//! captured frames (VideoToolbox), the displays the remote editors show on and a virtual one (CoreGraphics), and the
//! process's screen recording and accessibility permissions. All are reached through Objective-C and Core Foundation calls; what this
//! module exports is safe to call.

mod errors;
mod sps;

pub(crate) mod displays;
pub(crate) mod encoder;
pub(crate) mod permissions;
pub(crate) mod virtual_display;

pub use errors::DisplayError;
pub use virtual_display::VirtualDisplay;
