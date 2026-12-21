#![doc = include_str!("../README.md")]
#![warn(missing_docs)]
#![warn(clippy::unwrap_used)]

mod client;
mod errors;
mod input;
mod output;
mod ports;
mod queue;
mod time;

pub use errors::Error;
pub use input::{MidiInput, MidiMessage, MidiReceiver};
pub use output::{MidiOutput, MidiSender};
pub use ports::{PortChange, input_ports, output_ports};
pub use time::{message_time, quantum_offset};
