//! A MIDI output port that an audio callback gives messages to, each with the time it is due.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use midir::{MidiOutputConnection, MidiOutputPort};

use crate::ports::{CLIENT, PORT_CHECK, PortChange, find, names, next_change};
use crate::queue::{Reader, Ring, Writer};
use crate::watcher::Watcher;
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
/// does for a device plugged in again; otherwise, as for WinMM and ALSA, it is the first port of the
/// same name, which may be another device of that name. Dropping the output stops both threads,
/// without sending the messages still queued, and closes the port.
pub struct MidiOutput {
    name: String,
    ring: Arc<Ring<Timed>>,
    port: Shared,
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
    /// real-time one, to go to the port at `time`, as [`crate::frame_time`] or
    /// [`crate::message_time`] gives it. Messages go in the order given, so give them in the order
    /// of their times. Returns whether it queued the message; one that is empty or longer, or finds
    /// the queue full, is dropped and counted.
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
        let watcher = Watcher::new(client::output()?)?;
        let found = find(&watcher.io, port).ok_or_else(|| Error::NoPort {
            name: port.to_owned(),
            ports: names(&watcher.io),
        })?;
        let connection =
            client::output()?
                .connect(&found, CLIENT)
                .map_err(|error| Error::Connect {
                    name: port.to_owned(),
                    reason: error.kind().to_string(),
                })?;
        let id = found.id();
        let (ring, reader) = Ring::new(CAPACITY);
        let shared = Arc::new(Mutex::new(Port {
            connection: Some(Connection::Open(connection, found, id)),
            reader,
            notes: Notes::new(),
        }));
        let writer = ring.writer().expect("a new queue has no writer");
        let stop = Arc::new(AtomicBool::new(false));
        let sending = Sending {
            ring: Arc::clone(&ring),
            port: Arc::clone(&shared),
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
            port: Arc::clone(&shared),
            changes,
            stop,
            sending: Some(sending),
            stop_watching: Some(stop_watching),
            watching: None,
        };
        let watch = Watch {
            name: port.to_owned(),
            watcher,
            port: shared,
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

    /// Cancels queued messages and ends the notes and hold pedals sent to the connected port.
    /// Call on the control thread after stopping the callback: this waits for a send in progress
    /// and sends the releases directly. A release refused by the port counts in
    /// [`Self::dropped`]; deliberately cancelled messages do not.
    ///
    /// A channel with more notes held than a full queue receives All Notes Off instead of
    /// individual note offs. A port that left is never sent releases through its replacement.
    pub fn release_notes(&mut self) {
        let mut port = lock(&self.port);
        port.reader.discard();
        let notes = std::mem::replace(&mut port.notes, Notes::new());
        if let Some(Connection::Open(open, _, _)) = &mut port.connection {
            notes.release(|message| {
                if open.send(&message).is_err() {
                    self.ring.count_dropped();
                }
            });
        }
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
type Shared = Arc<Mutex<Port>>;

fn lock(port: &Shared) -> MutexGuard<'_, Port> {
    port.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cancellation and sending take the same lock so that no message can escape between the queue
/// and the set of notes that reached the port. The audio callback only touches the queue's writer.
struct Port {
    connection: Option<Connection>,
    reader: Reader<Timed>,
    notes: Notes,
}

/// Damper, sostenuto and Hold 2 can keep notes sounding after their note offs.
const PEDALS: [u8; 3] = [64, 66, 69];

/// A key can have several overlapping note ons, each needing its own note off.
struct Notes {
    held: [[u16; 128]; 16],
    pedals: [[bool; PEDALS.len()]; 16],
}

impl Notes {
    fn new() -> Self {
        Self {
            held: [[0; 128]; 16],
            pedals: [[false; PEDALS.len()]; 16],
        }
    }

    fn sent(&mut self, bytes: &[u8]) {
        let &[status, key @ 0..=127, value @ 0..=127] = bytes else {
            return;
        };
        let channel = usize::from(status & 0x0F);
        let down = &mut self.held[channel];
        match status & 0xF0 {
            0x80 | 0x90 => {
                let count = &mut down[usize::from(key)];
                // A saturated count stays unknown until the channel is released.
                if *count != u16::MAX {
                    if status & 0xF0 == 0x90 && value > 0 {
                        *count += 1;
                    } else {
                        *count = count.saturating_sub(1);
                    }
                }
            }
            0xB0 => match key {
                120 | 123..=127 => down.fill(0),
                121 => self.pedals[channel].fill(false),
                _ => {
                    if let Some(index) = PEDALS.iter().position(|pedal| key == *pedal) {
                        self.pedals[channel][index] = value >= 64;
                    }
                }
            },
            _ => {}
        }
    }

    fn release(&self, mut send: impl FnMut([u8; 3])) {
        for (channel, held) in (0u8..).zip(&self.held) {
            for (controller, down) in PEDALS.into_iter().zip(self.pedals[usize::from(channel)]) {
                if down {
                    send([0xB0 | channel, controller, 0]);
                }
            }
            // Bound the work of stopping a plugin that sends notes without ending any.
            if held.iter().map(|&count| usize::from(count)).sum::<usize>() > CAPACITY {
                send([0xB0 | channel, 123, 0]);
                continue;
            }
            for (key, &count) in (0u8..).zip(held) {
                for _ in 0..count {
                    send([0x80 | channel, key, 0]);
                }
            }
        }
    }
}

/// What the sending thread holds.
struct Sending {
    ring: Arc<Ring<Timed>>,
    port: Shared,
    stop: Arc<AtomicBool>,
}

impl Sending {
    /// Sends each message once it is due until `stop`. Sleeping in [`std::thread::sleep`] rather
    /// than a timed wait keeps to the system's finest timer, which on Windows a timed wait does
    /// not use.
    fn run(self) {
        while !self.stop.load(Ordering::Relaxed) {
            let wake = {
                let mut port = lock(&self.port);
                let now = Instant::now();
                for _ in 0..CAPACITY {
                    let Some(message) = port.reader.peek().filter(|message| message.time <= now)
                    else {
                        break;
                    };
                    port.reader.pop();
                    let sent = match &mut port.connection {
                        Some(Connection::Open(open, _, _)) => open.send(message.bytes()).is_ok(),
                        _ => false,
                    };
                    if sent {
                        port.notes.sent(message.bytes());
                    } else {
                        self.ring.count_dropped();
                    }
                }
                port.reader
                    .peek()
                    .map_or(now + POLL, |message| message.time.min(now + POLL))
            };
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
    watcher: Watcher<midir::MidiOutput>,
    port: Shared,
    changed: mpsc::Sender<PortChange>,
}

impl Watch {
    /// Looks for the port every [`PORT_CHECK`] until `stop` disconnects, closing the connection
    /// when the port leaves and opening it again when it comes back: the port of its ID, or else
    /// the first of its name.
    fn run(self, stop: &mpsc::Receiver<()>) {
        while let Err(mpsc::RecvTimeoutError::Timeout) = stop.recv_timeout(PORT_CHECK) {
            let (open, id) = match &lock(&self.port).connection {
                Some(Connection::Open(_, port, id)) => (Some(port.clone()), id.clone()),
                Some(Connection::Closed(_, id)) => (None, id.clone()),
                None => return,
            };
            match open {
                Some(port) if self.watcher.present(&port, &self.name) => {}
                Some(_) => {
                    let mut port = lock(&self.port);
                    if let Some(Connection::Open(open, _, id)) = port.connection.take() {
                        port.connection = Some(Connection::Closed(open.close(), id));
                        port.notes = Notes::new();
                    }
                    drop(port);
                    let _ = self.changed.send(PortChange::Disconnected);
                }
                None => {
                    let back = self.watcher.find_again(&id, &self.name);
                    let Some(port) = back else {
                        continue;
                    };
                    let mut shared = lock(&self.port);
                    let Some(Connection::Closed(output, id)) = shared.connection.take() else {
                        return;
                    };
                    shared.connection = Some(match output.connect(&port, CLIENT) {
                        Ok(open) => {
                            let _ = self.changed.send(PortChange::Connected);
                            let id = port.id();
                            Connection::Open(open, port, id)
                        }
                        // Of another client, as midir leaves the port it made for a connection
                        // that failed on the ALSA sequencer, which gives a client 254 at most.
                        Err(error) => {
                            let next = client::output().unwrap_or_else(|_| error.into_inner());
                            Connection::Closed(next, id)
                        }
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
