//! A MIDI output port that an audio callback gives messages to, each with the time it is due.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use midir::{MidiOutputConnection, MidiOutputPort};

use crate::ports::{CLIENT, PORT_CHECK, PortChange, find, names, next_change, present};
use crate::queue::{Reader, Ring, Writer};
use crate::{Error, client};

/// Messages the queue between the callback and the sending thread holds: the 4096 events a
/// plughost processing block holds at most.
const CAPACITY: usize = 4096;

/// How long the sending thread sleeps at most between looks at the queue, and so how late after
/// its time a message given while it sleeps may go.
const POLL: Duration = Duration::from_millis(1);

/// A message of one to three bytes and when it is due.
#[derive(Clone, Copy)]
struct Timed {
    time: Instant,
    bytes: [u8; 3],
    length: u8,
}

impl Timed {
    fn bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.length)]
    }
}

/// An open MIDI output port. A thread of its own sends the messages the [`MidiSender`]
/// [`MidiOutput::open`] returns is given, each once its time comes and never before: the thread
/// looks at the queue every millisecond, or at the time of the next message queued, so a message
/// goes up to about a millisecond after its time, plus the system's sleep precision. Messages the
/// sender is given while the queue is full, and those due while the port is away or that the port
/// refuses, are dropped and counted.
///
/// Another thread looks for the port every quarter of a second: when it leaves the system, as a
/// device unplugged does, [`MidiOutput::next_change`] tells [`PortChange::Disconnected`], and
/// when it comes back, the output connects to it again and tells [`PortChange::Connected`]. The
/// port that comes back is the one of the same system ID where the system keeps it, as CoreMIDI
/// does for a device plugged in again; otherwise, as for WinMM, it is the first port of the same
/// name, which may be another device of that name. Dropping the output stops both threads,
/// without sending the messages still queued, and closes the port.
pub struct MidiOutput {
    name: String,
    ring: Arc<Ring<Timed>>,
    changes: mpsc::Receiver<PortChange>,
    stop: Arc<AtomicBool>,
    sending: Option<JoinHandle<()>>,
    /// Dropping it ends the watching thread.
    stop_watching: Option<mpsc::Sender<()>>,
    watching: Option<JoinHandle<()>>,
}

/// The audio callback's side of a [`MidiOutput`]. Giving it a message allocates nothing and makes
/// no system call.
pub struct MidiSender {
    writer: Writer<Timed>,
}

impl MidiSender {
    /// Queues `message`, of one to three bytes, a channel message or a system common or
    /// real-time one, to go to the port at `time`, as [`crate::message_time`] gives it. Messages
    /// go in the order given, so give them in the order of their times. Returns whether it
    /// queued the message; one that is empty or longer, or finds the queue full, is dropped and
    /// counted.
    pub fn send(&mut self, time: Instant, message: &[u8]) -> bool {
        let Some(length) = u8::try_from(message.len())
            .ok()
            .filter(|length| (1..=3).contains(length))
        else {
            self.writer.count_dropped();
            return false;
        };
        let mut bytes = [0; 3];
        bytes[..message.len()].copy_from_slice(message);
        self.writer.push(Timed {
            time,
            bytes,
            length,
        })
    }
}

impl std::fmt::Debug for MidiOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiOutput")
            .field("port", &self.name)
            .field("dropped", &self.ring.dropped())
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for MidiSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiSender").finish_non_exhaustive()
    }
}

impl MidiOutput {
    /// Opens the output port named `port`, as [`crate::output_ports`] names it, the first of
    /// that name if several have it.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`] when the system's MIDI service cannot be reached,
    /// [`Error::NoPort`] when no output port has the name, [`Error::Connect`] when the port
    /// refuses the connection, and [`Error::Thread`] when the sending or the watching thread
    /// cannot start.
    #[expect(
        clippy::missing_panics_doc,
        reason = "a new ring always gives its first writer"
    )]
    pub fn open(port: &str) -> Result<(MidiOutput, MidiSender), Error> {
        let watcher = client::output()?;
        let found = find(&watcher, port).ok_or_else(|| Error::NoPort {
            name: port.to_owned(),
            ports: names(&watcher),
        })?;
        let connection =
            client::output()?
                .connect(&found, CLIENT)
                .map_err(|error| Error::Connect {
                    name: port.to_owned(),
                    reason: error.kind().to_string(),
                })?;
        let id = found.id();
        let shared = Arc::new(Mutex::new(Some(Connection::Open(connection, found, id))));
        let (ring, reader) = Ring::new(CAPACITY);
        let writer = ring.writer().expect("a new queue has no writer");
        let stop = Arc::new(AtomicBool::new(false));
        let sending = Sending {
            ring: Arc::clone(&ring),
            reader,
            connection: Arc::clone(&shared),
            stop: Arc::clone(&stop),
        };
        let sending = std::thread::Builder::new()
            .name("plughost-device MIDI output".to_owned())
            .spawn(move || sending.run())
            .map_err(Error::Thread)?;
        let (changed, changes) = mpsc::channel();
        let (stop_watching, stopped) = mpsc::channel();
        let mut output = MidiOutput {
            name: port.to_owned(),
            ring,
            changes,
            stop,
            sending: Some(sending),
            stop_watching: Some(stop_watching),
            watching: None,
        };
        let watch = Watch {
            name: port.to_owned(),
            watcher,
            connection: shared,
            changed,
        };
        // On a failure, dropping `output` stops the sending thread.
        output.watching = Some(
            std::thread::Builder::new()
                .name("plughost-device MIDI output port".to_owned())
                .spawn(move || watch.run(&stopped))
                .map_err(Error::Thread)?,
        );
        Ok((output, MidiSender { writer }))
    }

    /// The port's name, as given to [`MidiOutput::open`].
    #[must_use]
    pub fn port(&self) -> &str {
        &self.name
    }

    /// Messages dropped so far: given while the queue was full, empty or longer than three
    /// bytes, due while the port was away, or refused by it.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.ring.dropped()
    }

    /// The next change in the port's connection, waiting up to `timeout` for one; `None` when
    /// none came. A zero `timeout` does not wait.
    #[must_use]
    pub fn next_change(&self, timeout: Duration) -> Option<PortChange> {
        next_change(&self.changes, timeout)
    }
}

impl Drop for MidiOutput {
    fn drop(&mut self) {
        drop(self.stop_watching.take());
        if let Some(watching) = self.watching.take() {
            let _ = watching.join();
        }
        self.stop.store(true, Ordering::Relaxed);
        if let Some(sending) = self.sending.take() {
            let _ = sending.join();
        }
    }
}

/// The connection, with its port and the port's system ID, read while the port was there; or the
/// client and that ID while the port is away.
enum Connection {
    Open(MidiOutputConnection, MidiOutputPort, String),
    Closed(midir::MidiOutput, String),
}

/// The connection the two threads share. The watching thread holds it only to close or open it,
/// never while it lists the ports, so the sending thread waits for it only that long.
type Shared = Arc<Mutex<Option<Connection>>>;

fn lock(connection: &Shared) -> MutexGuard<'_, Option<Connection>> {
    connection.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the sending thread holds.
struct Sending {
    ring: Arc<Ring<Timed>>,
    reader: Reader<Timed>,
    connection: Shared,
    stop: Arc<AtomicBool>,
}

impl Sending {
    /// Sends each message once it is due until `stop`. Sleeping in [`std::thread::sleep`] rather
    /// than a timed wait keeps to the system's finest timer, which on Windows a timed wait does
    /// not use.
    fn run(mut self) {
        while !self.stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            while let Some(message) = self.reader.peek().filter(|message| message.time <= now) {
                self.reader.pop();
                let sent = match &mut *lock(&self.connection) {
                    Some(Connection::Open(open, _, _)) => open.send(message.bytes()).is_ok(),
                    _ => false,
                };
                if !sent {
                    self.ring.count_dropped();
                }
            }
            let wake = self
                .reader
                .peek()
                .map_or(now + POLL, |message| message.time.min(now + POLL));
            #[expect(
                clippy::disallowed_methods,
                reason = "the thread sleeps until the next message is due, or the next poll"
            )]
            std::thread::sleep(wake.saturating_duration_since(Instant::now()));
        }
    }
}

/// What the watching thread holds.
struct Watch {
    name: String,
    /// A client of its own that lists the ports: the connection's client is taken by it.
    watcher: midir::MidiOutput,
    connection: Shared,
    changed: mpsc::Sender<PortChange>,
}

impl Watch {
    /// Looks for the port every [`PORT_CHECK`] until `stop` disconnects, closing the connection
    /// when the port leaves and opening it again when it comes back: the port of its ID, or else
    /// the first of its name.
    fn run(self, stop: &mpsc::Receiver<()>) {
        while let Err(mpsc::RecvTimeoutError::Timeout) = stop.recv_timeout(PORT_CHECK) {
            let (open, id) = match &*lock(&self.connection) {
                Some(Connection::Open(_, port, id)) => (Some(port.clone()), id.clone()),
                Some(Connection::Closed(_, id)) => (None, id.clone()),
                None => return,
            };
            match open {
                Some(port) if present(&self.watcher, &port) => {}
                Some(_) => {
                    let mut connection = lock(&self.connection);
                    if let Some(Connection::Open(open, _, id)) = connection.take() {
                        *connection = Some(Connection::Closed(open.close(), id));
                    }
                    drop(connection);
                    let _ = self.changed.send(PortChange::Disconnected);
                }
                None => {
                    let back = self
                        .watcher
                        .find_port_by_id(&id)
                        .or_else(|| find(&self.watcher, &self.name));
                    let Some(port) = back else {
                        continue;
                    };
                    let mut connection = lock(&self.connection);
                    let Some(Connection::Closed(output, id)) = connection.take() else {
                        return;
                    };
                    *connection = Some(match output.connect(&port, CLIENT) {
                        Ok(open) => {
                            let _ = self.changed.send(PortChange::Connected);
                            let id = port.id();
                            Connection::Open(open, port, id)
                        }
                        Err(error) => Connection::Closed(error.into_inner(), id),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sender_queues_messages_of_one_to_three_bytes_and_counts_the_others() {
        let (ring, mut reader) = Ring::new(2);
        let mut sender = MidiSender {
            writer: ring.writer().unwrap(),
        };
        let now = Instant::now();
        assert!(!sender.send(now, &[]));
        assert!(!sender.send(now, &[0xF0, 0x7D, 0x01, 0xF7]));
        assert!(sender.send(now, &[0x90, 60, 100]));
        assert!(sender.send(now, &[0xFA]));
        assert!(!sender.send(now, &[0xFC]));
        assert_eq!(ring.dropped(), 3);
        assert_eq!(reader.pop().unwrap().bytes(), [0x90, 60, 100]);
        assert_eq!(reader.pop().unwrap().bytes(), [0xFA]);
    }
}
