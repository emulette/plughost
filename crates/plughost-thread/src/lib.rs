#![doc = include_str!("../README.md")]
#![warn(missing_docs)]
#![warn(clippy::unwrap_used)]

mod errors;
mod realtime;

pub use errors::RealtimeError;
pub use realtime::Realtime;
