//! Listing the system's MIDI ports, finding one by name, and telling an open port's user when
//! the port leaves and comes back.

use std::sync::mpsc;
use std::time::Duration;

use midir::{MidiIO, MidiInputPort, MidiOutputPort};

use crate::{Error, client};

/// The name the system shows for this crate's MIDI clients.
pub(crate) const CLIENT: &str = "plughost";

/// The name ALSA lists the ports of this crate's own connections by: that of the client and that of
/// the port, which are both [`CLIENT`].
const CONNECTION: &str = "plughost:plughost";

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

/// The names of the MIDI input ports, in the system's order. The connections of this crate, which ALSA
/// has as ports too, are left out.
///
/// # Errors
///
/// [`Error::Unavailable`] when the system's MIDI service cannot be reached.
pub fn input_ports() -> Result<Vec<String>, Error> {
    Ok(names(&client::input()?))
}

/// The names of the MIDI output ports, in the system's order. The connections of this crate, which ALSA
/// has as ports too, are left out.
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
pub(crate) fn name<T: MidiIO<Port: Port>>(io: &T, port: &T::Port) -> Option<String> {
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

/// The names of the ports, but for those of this crate's own connections.
pub(crate) fn names<T: MidiIO<Port: Port>>(io: &T) -> Vec<String> {
    io.ports()
        .iter()
        .filter_map(|port| name(io, port))
        .filter(|name| !cfg!(target_os = "linux") || name != CONNECTION)
        .collect()
}

/// The first port named `wanted`.
pub(crate) fn find<T: MidiIO<Port: Port>>(io: &T, wanted: &str) -> Option<T::Port> {
    io.ports()
        .into_iter()
        .find(|port| name(io, port).is_some_and(|found| found == wanted))
}

/// Waits up to `timeout` for the next of `changes`.
pub(crate) fn next_change<T>(changes: &mpsc::Receiver<T>, timeout: Duration) -> Option<T> {
    if timeout.is_zero() {
        changes.try_recv().ok()
    } else {
        changes.recv_timeout(timeout).ok()
    }
}
