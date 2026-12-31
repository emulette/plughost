//! A MIDI input port whose messages an audio callback takes, each with the time it arrived.

use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use midir::{Ignore, MidiInputConnection, MidiInputPort};

use crate::Error;
use crate::client;
use crate::ports::{CLIENT, PORT_CHECK, PortChange, find, names, next_change};
use crate::queue::{Reader, Ring, Writer};
use crate::watcher::Watcher;

/// Messages the queue between the port and the callback holds: a second of a MIDI cable at its
/// full rate, 31 250 bits a second in three-byte messages.
const CAPACITY: usize = 1024;

/// The part of the time by which the clock of the ALSA sequencer may be off: one in this many. It
/// counts whole nanoseconds for each tick of a kernel timer, which is off by less than one in a
/// million.
const DRIFT: u32 = 100_000;

/// A MIDI message of one to three bytes, a channel message or a system common or real-time one,
/// and when it arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiMessage {
    arrival: Instant,
    bytes: [u8; 3],
    length: u8,
}

impl MidiMessage {
    /// A message of `bytes` that arrived at `arrival`; `None` unless it has one to three bytes.
    fn new(arrival: Instant, bytes: &[u8]) -> Option<MidiMessage> {
        let mut message = MidiMessage {
            arrival,
            bytes: [0; 3],
            length: u8::try_from(bytes.len()).ok()?,
        };
        message.bytes.get_mut(..bytes.len())?.copy_from_slice(bytes);
        (!bytes.is_empty()).then_some(message)
    }

    /// The messages that `bytes`, as the system gives them at once, are: one, or the control changes
    /// that an event of the ALSA sequencer for a parameter (RPN, NRPN) or a 14-bit controller stands
    /// for, each with its status byte.
    fn all(arrival: Instant, bytes: &[u8]) -> impl Iterator<Item = MidiMessage> {
        (bytes.chunks(3)).filter_map(move |bytes| MidiMessage::new(arrival, bytes))
    }

    /// When the message arrived, on the clock of [`Instant::now`]: on Linux by the kernel's stamp,
    /// elsewhere read as the system delivered it.
    #[must_use]
    pub fn arrival(&self) -> Instant {
        self.arrival
    }

    /// The message's bytes, its status byte first.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.length)]
    }
}

/// An open MIDI input port. Its messages go, with the time each arrived, to the [`MidiReceiver`]
/// [`MidiInput::open`] returns, which an audio callback empties; one that finds it full is
/// dropped and counted. System exclusive messages are not received.
///
/// A thread looks for the port every quarter of a second: when it leaves the system, as a device
/// unplugged does, [`MidiInput::next_change`] tells [`PortChange::Disconnected`], and when it
/// comes back, the input connects to it again and tells [`PortChange::Connected`]. The port that
/// comes back is the one of the same system ID where the system keeps it, as CoreMIDI does for a
/// device plugged in again; otherwise, as for WinMM and ALSA, it is the first port of the same name,
/// which may be another device of that name. Dropping the input closes the port.
pub struct MidiInput {
    name: String,
    ring: Arc<Ring<MidiMessage>>,
    changes: mpsc::Receiver<PortChange>,
    /// Dropping it ends the watching thread.
    stop: Option<mpsc::Sender<()>>,
    watching: Option<JoinHandle<()>>,
}

/// The audio callback's side of a [`MidiInput`]: the messages that arrived, oldest first. Taking
/// them allocates nothing and makes no system call.
pub struct MidiReceiver {
    reader: Reader<MidiMessage>,
}

impl MidiReceiver {
    /// Takes the oldest message if it arrived before `time`, as the start of the callback that
    /// takes it, so that a message arriving while the callback runs waits for the next one.
    pub fn pop_before(&mut self, time: Instant) -> Option<MidiMessage> {
        if self.reader.peek()?.arrival >= time {
            return None;
        }
        self.reader.pop()
    }
}

impl MidiInput {
    /// Opens the input port named `port`, as [`crate::input_ports`] names it, the first of that
    /// name if several have it.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`] when the system's MIDI service cannot be reached,
    /// [`Error::NoPort`] when no input port has the name, [`Error::Connect`] when the port refuses
    /// the connection, and [`Error::Thread`] when the thread that watches it cannot start.
    pub fn open(port: &str) -> Result<(MidiInput, MidiReceiver), Error> {
        let watcher = Watcher::new(client::input()?)?;
        let found = find(&watcher.io, port).ok_or_else(|| Error::NoPort {
            name: port.to_owned(),
            ports: names(&watcher.io),
        })?;
        let (ring, reader) = Ring::new(CAPACITY);
        let connection =
            connect(&watcher, client::input()?, &found, &ring).map_err(|(_, reason)| {
                Error::Connect {
                    name: port.to_owned(),
                    reason,
                }
            })?;
        let (changed, changes) = mpsc::channel();
        let (stop, stopped) = mpsc::channel();
        let watch = Watch {
            name: port.to_owned(),
            watcher,
            ring: Arc::clone(&ring),
            changed,
        };
        let watching = std::thread::Builder::new()
            .name("plughost-device MIDI input".to_owned())
            .spawn(move || {
                let id = found.id();
                watch.run(Connection::Open(connection, found, id), &stopped);
            })
            .map_err(Error::Thread)?;
        let input = MidiInput {
            name: port.to_owned(),
            ring,
            changes,
            stop: Some(stop),
            watching: Some(watching),
        };
        Ok((input, MidiReceiver { reader }))
    }

    /// The port's name, as given to [`MidiInput::open`].
    #[must_use]
    pub fn port(&self) -> &str {
        &self.name
    }

    /// Messages dropped so far because the [`MidiReceiver`] was full.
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

impl std::fmt::Debug for MidiInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiInput")
            .field("port", &self.name)
            .field("dropped", &self.dropped())
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for MidiReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiReceiver").finish_non_exhaustive()
    }
}

impl Drop for MidiInput {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(watching) = self.watching.take() {
            let _ = watching.join();
        }
    }
}

/// Turns the stamps of a connection's messages into [`Instant`]s. They count from a start that the
/// system does not tell. No message is taken before its stamp, so the start is no later than any
/// message says, and the one taken soonest after its stamp says it best.
#[derive(Default)]
struct Stamps {
    last: Option<Stamped>,
}

/// The last message, and the start as far as it is known.
struct Stamped {
    start: Instant,
    stamp: Duration,
    arrival: Instant,
}

impl Stamps {
    /// When a message arrived that has the stamp `stamp` and is taken at `now`: never before the
    /// one before it, though that one's time was told while the start was known less well.
    fn arrival(&mut self, stamp: Duration, now: Instant) -> Instant {
        let Some(mut start) = now.checked_sub(stamp) else {
            return now;
        };
        if let Some(last) = &self.last {
            start = start.min(last.start + stamp.saturating_sub(last.stamp) / DRIFT);
        }
        let arrival =
            (self.last.as_ref()).map_or(start + stamp, |last| last.arrival.max(start + stamp));
        self.last = Some(Stamped {
            start,
            stamp,
            arrival,
        });
        arrival
    }
}

type Open = MidiInputConnection<Writer<MidiMessage>>;

/// Connects `input` to `port`, its messages pushed into `ring` with their arrival. On a failure,
/// the client back and the system's reason; one that finds the writer of the connection before
/// still held, as by a handler the system has not released yet, has no reason.
fn connect(
    watcher: &Watcher<midir::MidiInput>,
    mut input: midir::MidiInput,
    port: &MidiInputPort,
    ring: &Arc<Ring<MidiMessage>>,
) -> Result<Open, (midir::MidiInput, String)> {
    if let Err(reason) = watcher.has_room() {
        return Err((input, reason));
    }
    // The writer of a connection that was dropped or failed to open goes with its handler.
    let Some(writer) = ring.writer() else {
        return Err((input, String::new()));
    };
    input.ignore(Ignore::Sysex);
    let mut stamps = Stamps::default();
    input
        .connect(
            port,
            CLIENT,
            move |stamp, bytes, writer: &mut Writer<MidiMessage>| {
                let now = Instant::now();
                // On Linux midir takes them on a thread that the system may run late, not in the
                // system's own call.
                let arrival = match cfg!(target_os = "linux") {
                    true => stamps.arrival(Duration::from_micros(stamp), now),
                    false => now,
                };
                // System exclusive messages are ignored above.
                for message in MidiMessage::all(arrival, bytes) {
                    writer.push(message);
                }
            },
            writer,
        )
        .map_err(|error| {
            let reason = error.kind().to_string();
            (error.into_inner(), reason)
        })
}

/// The connection, with its port and the port's system ID, read while the port was there; or that
/// ID while the port is away.
enum Connection {
    Open(Open, MidiInputPort, String),
    Closed(String),
}

/// What the watching thread holds besides the connection.
struct Watch {
    name: String,
    watcher: Watcher<midir::MidiInput>,
    ring: Arc<Ring<MidiMessage>>,
    changed: mpsc::Sender<PortChange>,
}

impl Watch {
    /// Looks for the port every [`PORT_CHECK`] until `stop` disconnects, closing the connection
    /// when the port leaves and opening it again when it comes back: the port of its ID, or else
    /// the first of its name.
    fn run(self, mut connection: Connection, stop: &mpsc::Receiver<()>) {
        while let Err(mpsc::RecvTimeoutError::Timeout) = stop.recv_timeout(PORT_CHECK) {
            connection = match connection {
                Connection::Open(open, port, id) if self.watcher.present(&port, &self.name) => {
                    Connection::Open(open, port, id)
                }
                Connection::Open(open, _, id) => {
                    // Dropped, not closed: midir's `close` on macOS takes the writer from the
                    // handler while the port can still call it, which a message arriving then
                    // panics on. Dropping disposes of the port first, and the writer goes with
                    // the handler, which lets `connect` take it again.
                    drop(open);
                    let _ = self.changed.send(PortChange::Disconnected);
                    Connection::Closed(id)
                }
                Connection::Closed(id) => {
                    let back = self.watcher.find_again(&id, &self.name);
                    let reconnected = back.and_then(|port| {
                        let open = connect(&self.watcher, client::input().ok()?, &port, &self.ring)
                            .ok()?;
                        Some((open, port))
                    });
                    match reconnected {
                        Some((open, port)) => {
                            let _ = self.changed.send(PortChange::Connected);
                            let id = port.id();
                            Connection::Open(open, port, id)
                        }
                        None => Connection::Closed(id),
                    }
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_has_one_to_three_bytes() {
        let now = Instant::now();
        assert_eq!(
            MidiMessage::new(now, &[0x90, 60, 100]).unwrap().bytes(),
            [0x90, 60, 100]
        );
        assert_eq!(MidiMessage::new(now, &[0xF8]).unwrap().bytes(), [0xF8]);
        assert_eq!(MidiMessage::new(now, &[]), None);
        assert_eq!(MidiMessage::new(now, &[0xF0, 1, 2, 0xF7]), None);
    }

    #[test]
    fn the_control_changes_of_one_event_come_one_by_one() {
        let all = |bytes: &[u8]| -> Vec<Vec<u8>> {
            let messages = MidiMessage::all(Instant::now(), bytes);
            messages.map(|message| message.bytes().to_vec()).collect()
        };
        // What alsa-lib makes of a non-registered parameter and of a 14-bit controller.
        assert_eq!(
            all(&[0xB2, 99, 1, 0xB2, 98, 2, 0xB2, 6, 3, 0xB2, 38, 4]),
            [[0xB2, 99, 1], [0xB2, 98, 2], [0xB2, 6, 3], [0xB2, 38, 4]]
        );
        assert_eq!(
            all(&[0xB2, 1, 5, 0xB2, 33, 6]),
            [[0xB2, 1, 5], [0xB2, 33, 6]]
        );
        assert_eq!(all(&[0xC2, 5]), [[0xC2, 5]]);
    }

    #[test]
    fn a_message_taken_late_arrived_when_it_was_stamped() {
        let start = Instant::now();
        let mut stamps = Stamps::default();
        let millis = Duration::from_millis;
        for (stamp, taken, arrived) in [
            // Nothing tells yet that the first was taken late.
            (100, 105, 105),
            (101, 101, 105),
            (110, 110, 110),
            (120, 128, 120),
            (121, 128, 121),
        ] {
            let arrival = stamps.arrival(millis(stamp), start + millis(taken));
            let off = arrival.saturating_duration_since(start + millis(arrived));
            assert!(arrival >= start + millis(arrived), "{stamp}");
            assert!(off < Duration::from_micros(1), "{stamp}: {off:?}");
        }
        // The sequencer's clock fell 10 ms behind in a day.
        let day = Duration::from_secs(24 * 60 * 60);
        let taken = start + day + millis(10);
        assert_eq!(stamps.arrival(day, taken), taken);
    }

    #[test]
    fn the_callback_takes_the_messages_that_arrived_before_it_started() {
        let (ring, reader) = Ring::new(4);
        let mut writer = ring.writer().unwrap();
        let mut receiver = MidiReceiver { reader };
        let start = Instant::now();
        let at = |micros| start + Duration::from_micros(micros);
        for (micros, key) in [(10, 60), (20, 62), (30, 64)] {
            writer.push(MidiMessage::new(at(micros), &[0x90, key, 100]).unwrap());
        }
        let keys: Vec<u8> = std::iter::from_fn(|| receiver.pop_before(at(30)))
            .map(|message| message.bytes()[1])
            .collect();
        assert_eq!(keys, [60, 62]);
        assert_eq!(receiver.pop_before(at(31)).unwrap().bytes()[1], 64);
        assert_eq!(receiver.pop_before(at(1000)), None);
    }
}
