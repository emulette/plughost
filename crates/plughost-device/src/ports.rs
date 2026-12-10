//! Listing the system's MIDI ports, finding one by name, and telling an open port's user when
//! the port leaves and comes back.

use std::sync::mpsc;
use std::time::Duration;

use midir::MidiIO;

use crate::{Error, client};

/// The name the system shows for this crate's MIDI clients.
pub(crate) const CLIENT: &str = "plughost";

/// How often an open input or output looks for its port, to notice it leave and come back.
pub(crate) const PORT_CHECK: Duration = Duration::from_millis(250);

/// A change in the connection of an open MIDI input or output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PortChange {
    /// The port left the system, as a device unplugged does. Input stops arriving, and output
    /// due while it is away is dropped and counted.
    Disconnected,
    /// The port came back and the connection to it opened again.
    Connected,
}

/// The names of the MIDI input ports, in the system's order.
///
/// # Errors
///
/// [`Error::Unavailable`] when the system's MIDI service cannot be reached.
pub fn input_ports() -> Result<Vec<String>, Error> {
    Ok(names(&client::input()?))
}

/// The names of the MIDI output ports, in the system's order.
///
/// # Errors
///
/// [`Error::Unavailable`] when the system's MIDI service cannot be reached.
pub fn output_ports() -> Result<Vec<String>, Error> {
    Ok(names(&client::output()?))
}

pub(crate) fn names<T: MidiIO>(io: &T) -> Vec<String> {
    io.ports()
        .iter()
        .filter_map(|port| io.port_name(port).ok())
        .collect()
}

/// The first port named `name`.
pub(crate) fn find<T: MidiIO>(io: &T, name: &str) -> Option<T::Port> {
    io.ports()
        .into_iter()
        .find(|port| io.port_name(port).is_ok_and(|found| found == name))
}

/// Whether `port` is still among the system's ports.
pub(crate) fn present<T: MidiIO>(io: &T, port: &T::Port) -> bool
where
    T::Port: PartialEq,
{
    io.ports().contains(port)
}

/// Waits up to `timeout` for the next of `changes`.
pub(crate) fn next_change(
    changes: &mpsc::Receiver<PortChange>,
    timeout: Duration,
) -> Option<PortChange> {
    if timeout.is_zero() {
        changes.try_recv().ok()
    } else {
        changes.recv_timeout(timeout).ok()
    }
}
