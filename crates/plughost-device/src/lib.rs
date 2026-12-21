//! MIDI input and output devices timed to an application's audio callback, on macOS (CoreMIDI)
//! and Windows (WinMM), through [midir](https://crates.io/crates/midir).
//!
//! The crate has no part of a plugin host: an application joins it to whatever its callback
//! processes, such as a plughost realtime endpoint, converting the bytes of each message to that
//! side's events.
//!
//! - [`MidiInput::open`] opens an input port and returns a [`MidiReceiver`] for the callback, from
//!   which it takes the messages that arrived, each with its arrival on the monotonic clock
//!   ([`std::time::Instant`]).
//! - [`MidiOutput::open`] opens an output port and returns a [`MidiSender`] for the callback, which
//!   it gives messages with the time each is due; a thread of the output sends each then, up to
//!   about a millisecond late.
//! - [`quantum_offset`] and [`message_time`] convert between those times and frames of the
//!   callback's quanta, one quantum late each way, which keeps the messages' spacing.
//! - [`MidiInput::next_change`] and [`MidiOutput::next_change`] tell when a port leaves the
//!   system and when it comes back, which the input and output follow on their own.
//!
//! On macOS, CoreMIDI tells a process of ports that come and go, in other processes and as
//! devices are plugged in and out, only while a run loop runs on the thread that made the
//! process's first CoreMIDI client. The crate makes its clients on a thread of its own that runs
//! one. An application that made a client of its own before the crate's first, on a thread that
//! runs no run loop, sees no new ports, in this crate's lists and reconnections too, unless it
//! runs one there.
//!
//! The receiver and the sender sit on queues whose room is reserved when the port opens, so the
//! callback allocates nothing and makes no system call through them; a message that finds a
//! queue full is dropped and counted.
//!
//! # Playing input in a callback
//!
//! ```no_run
//! use std::time::Instant;
//!
//! use plughost_device::{MidiInput, quantum_offset};
//!
//! # fn main() -> Result<(), plughost_device::Error> {
//! let (input, mut receiver) = MidiInput::open("Keyboard")?;
//! let (quantum, sample_rate) = (256, 48_000.0);
//! let mut previous: Option<Instant> = None;
//! // In the audio callback, once a quantum:
//! let start = Instant::now();
//! while let Some(message) = receiver.pop_before(start) {
//!     let offset = previous.map_or(0, |previous| {
//!         quantum_offset(message.arrival(), previous, quantum, sample_rate)
//!     });
//!     // Hand `message.bytes()` at `offset` to what the callback processes.
//! }
//! previous = Some(start);
//! # let _ = (input, previous);
//! # Ok(())
//! # }
//! ```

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
