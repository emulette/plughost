//! Listing the system's MIDI ports, finding one by name, and telling an open port's user when
//! the port leaves and comes back.

use std::sync::mpsc;
use std::time::Duration;

use midir::{MidiIO, MidiInputPort, MidiOutputPort};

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

/// A port of either direction, with the system's ID of it.
pub(crate) trait Port: PartialEq {
    fn system_id(&self) -> String;
}

impl Port for MidiInputPort {
    fn system_id(&self) -> String {
        self.id()
    }
}

impl Port for MidiOutputPort {
    fn system_id(&self) -> String {
        self.id()
    }
}

/// The name of `port`, or `None` once it left.
fn name<T: MidiIO<Port: Port>>(io: &T, port: &T::Port) -> Option<String> {
    let name = io.port_name(port).ok()?;
    // midir ends an ALSA port's name with its address, which is its ID here and which the system
    // gives anew each time the port appears.
    #[cfg(target_os = "linux")]
    if let Some(name) = name
        .strip_suffix(&port.system_id())
        .and_then(|name| name.strip_suffix(' '))
    {
        return Some(name.to_owned());
    }
    Some(name)
}

pub(crate) fn names<T: MidiIO<Port: Port>>(io: &T) -> Vec<String> {
    io.ports()
        .iter()
        .filter_map(|port| name(io, port))
        .collect()
}

/// The first port named `wanted`.
pub(crate) fn find<T: MidiIO<Port: Port>>(io: &T, wanted: &str) -> Option<T::Port> {
    io.ports()
        .into_iter()
        .find(|port| name(io, port).is_some_and(|found| found == wanted))
}

/// The port that had the ID `id` and the name `wanted` and left, once it is back: the port of its
/// ID, or else the first of its name.
pub(crate) fn find_again<T: MidiIO<Port: Port>>(io: &T, id: &str, wanted: &str) -> Option<T::Port> {
    io.ports()
        .into_iter()
        .find(|port| port.system_id() == id && is_same(io, port, wanted))
        .or_else(|| find(io, wanted))
}

/// Whether `port`, which was named `wanted`, is still among the system's ports.
pub(crate) fn present<T: MidiIO<Port: Port>>(io: &T, port: &T::Port, wanted: &str) -> bool {
    io.ports().contains(port) && is_same(io, port, wanted)
}

/// Whether `port`, which has the ID of a port named `wanted`, is that port. An ALSA address goes to
/// the next port that asks for one once its port left; elsewhere an ID stays with its port.
fn is_same<T: MidiIO<Port: Port>>(io: &T, port: &T::Port, wanted: &str) -> bool {
    !cfg!(target_os = "linux") || name(io, port).is_some_and(|found| found == wanted)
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
