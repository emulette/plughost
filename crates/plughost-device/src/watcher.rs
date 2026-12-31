//! Watching an open port: whether it is still there, and finding it once it is back.

use midir::MidiIO;

use crate::Error;
use crate::ports::{Port, find, name};

/// A client that lists the ports for the thread that watches one, as the client of a connection is
/// taken by it.
pub(crate) struct Watcher<T> {
    pub io: T,
    #[cfg(target_os = "linux")]
    exits: exits::Exits,
}

impl<T: MidiIO<Port: Port>> Watcher<T> {
    /// A watcher that lists the ports through `io`. Made before the connection it watches, so that
    /// it misses no port that leaves.
    pub(crate) fn new(io: T) -> Result<Watcher<T>, Error> {
        Ok(Watcher {
            io,
            #[cfg(target_os = "linux")]
            exits: exits::Exits::new().map_err(|_| Error::Unavailable)?,
        })
    }

    /// Fails, with the system's reason, where an input cannot connect: midir takes one of the 32
    /// queues of the ALSA sequencer for each, and panics when none is left.
    pub(crate) fn has_room(&self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        self.exits.has_queue().map_err(|error| error.to_string())?;
        Ok(())
    }

    /// The port that had the ID `id` and the name `wanted` and left, once it is back: the port of
    /// its ID, or else the first of its name.
    pub(crate) fn find_again(&self, id: &str, wanted: &str) -> Option<T::Port> {
        // What left so far is no exit of the port found now.
        #[cfg(target_os = "linux")]
        self.exits.have(id);
        (self.io.ports().into_iter())
            .find(|port| port.system_id() == id && self.is_same(port, wanted))
            .or_else(|| find(&self.io, wanted))
    }

    /// Whether `port`, which was named `wanted`, has been among the system's ports since the last
    /// look.
    pub(crate) fn present(&self, port: &T::Port, wanted: &str) -> bool {
        // An ALSA port that is back at its address has none of its connections any more.
        #[cfg(target_os = "linux")]
        if self.exits.have(&port.system_id()) {
            return false;
        }
        self.io.ports().contains(port) && self.is_same(port, wanted)
    }

    /// Whether `port`, which has the ID of a port named `wanted`, is that port. An ALSA address goes
    /// to the next port that asks for one once its port left; elsewhere an ID stays with its port.
    fn is_same(&self, port: &T::Port, wanted: &str) -> bool {
        !cfg!(target_os = "linux") || name(&self.io, port).is_some_and(|found| found == wanted)
    }
}

#[cfg(target_os = "linux")]
mod exits {
    use alsa::seq::{Addr, Event, EventType, PortCap, PortSubscribe, PortType, Seq};
    use alsa::{Direction, Result};

    /// A client that the sequencer tells of the ports that leave it.
    pub(super) struct Exits(Seq);

    impl Exits {
        pub(super) fn new() -> Result<Exits> {
            let client = Seq::open(None, Some(Direction::Capture), true)?;
            client.set_client_name(c"plughost")?;
            // Nothing else, so that they find room however long the looks are apart.
            for exit in [EventType::ClientExit, EventType::PortExit] {
                client.set_client_event_filter(exit as i32)?;
            }
            // Not one that others may connect to, which keeps it from the lists of ports.
            let port =
                client.create_simple_port(c"exits", PortCap::WRITE, PortType::APPLICATION)?;
            let told = PortSubscribe::empty()?;
            told.set_sender(Addr::system_announce());
            told.set_dest(Addr {
                client: client.client_id()?,
                port,
            });
            client.subscribe_port(&told)?;
            Ok(Exits(client))
        }

        pub(super) fn has_queue(&self) -> Result<()> {
            self.0.free_queue(self.0.alloc_queue()?)
        }

        /// Whether the port of the address `id` is among those that left since the last call.
        pub(super) fn have(&self, id: &str) -> bool {
            let mut events = self.0.input();
            let mut left = false;
            // Ends with an error once there is none left.
            while let Ok(event) = events.event_input() {
                left |= is_exit(&event, id);
            }
            left
        }
    }

    /// Whether the port of the address `id` left with `event`. One whose whole client leaves is not
    /// told of by itself.
    fn is_exit(event: &Event<'_>, id: &str) -> bool {
        let (Some(left), Ok(port)) = (event.get_data::<Addr>(), id.parse::<Addr>()) else {
            return false;
        };
        match event.get_type() {
            EventType::ClientExit => left.client == port.client,
            EventType::PortExit => left == port,
            _ => false,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_port_leaves_by_itself_or_with_its_client() {
            for (event, client, port, leaves) in [
                (EventType::PortExit, 128, 1, true),
                (EventType::PortExit, 128, 0, false),
                (EventType::PortExit, 129, 1, false),
                (EventType::ClientExit, 128, 0, true),
                (EventType::ClientExit, 129, 1, false),
                (EventType::PortStart, 128, 1, false),
            ] {
                let told = Event::new(event, &Addr { client, port });
                assert_eq!(is_exit(&told, "128:1"), leaves, "{told:?}");
            }
        }
    }
}
