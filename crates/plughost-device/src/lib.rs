#![doc = include_str!("../README.md")]
#![warn(missing_docs)]
#![warn(clippy::unwrap_used)]

#[cfg(feature = "audio")]
pub mod audio;
mod client;
mod errors;
mod input;
mod output;
mod ports;
mod queue;
mod time;
mod watcher;

pub use errors::Error;
#[cfg(feature = "audio")]
pub use errors::{AudioError, StartError};
pub use input::{MidiInput, MidiMessage, MidiReceiver};
pub use output::{MidiOutput, MidiSender};
pub use ports::{PortChange, input_ports, output_ports};
pub use time::{frame_time, message_time, quantum_offset};
