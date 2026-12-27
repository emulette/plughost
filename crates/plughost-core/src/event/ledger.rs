//! The notes and pedals one stream of events holds: what a slot received or sent, or what reached
//! the application. Counts are kept per port, channel and key, so a key pressed twice ends twice,
//! and a note is told by its key: the releases the ledger sends name no note ID. Notes of
//! Universal MIDI Packets on groups other than 0 are kept per group, as held or not. The tables
//! have a fixed size, reserved when the ledger is made, so following and admitting events never
//! allocates.

use super::{Event, EventData, Events, MAX_BLOCK_EVENTS, Message, Note, ump};
use crate::MAX_EVENT_PORTS;

const CHANNELS: usize = 16;
const KEYS: usize = 128;
/// The groups of Universal MIDI Packets. Group 0 is the one MIDI 1.0 and note events are on.
const GROUPS: usize = 16;
const SUSTAIN: u8 = 64;
const SOSTENUTO: u8 = 66;
const ALL_SOUND_OFF: u8 = 120;
const ALL_NOTES_OFF: u8 = 123;
/// The pedals a ledger follows, by bit: sustain and sostenuto.
const PEDALS: [u8; 2] = [SUSTAIN, SOSTENUTO];

/// What an event does to the notes and pedals a ledger holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Starts a note or presses a pedal, which the ledger then owes a release for.
    Start,
    /// Ends notes or releases a pedal the ledger holds.
    Release,
    /// Anything else, a note off or pedal release the ledger does not hold included.
    Other,
}

/// How a held note started, which is how its release goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    /// A MIDI 1.0 note on, or a packet's on group 0; a MIDI note off ends it.
    Midi,
    /// A note event; a note off without an ID ends it.
    Note,
    /// A packet's note on, on a group other than 0; a MIDI 2.0 note off on its group ends it.
    Ump,
}

/// The key of a note a CLAP release may later name by ID alone. The port is the
/// ledger's index into its table of at most MAX_EVENT_PORTS entries.
#[derive(Clone, Copy)]
struct Named {
    id: u32,
    port: u8,
    channel: u8,
    key: u8,
}

/// The notes and pedals held on one port.
struct Port {
    port: usize,
    /// Held MIDI notes, then held note events, per channel and key.
    counts: Box<[u8]>,
    /// Held notes of packets on groups 1 to 15, a bit per key, per group and channel.
    group_notes: Box<[u128]>,
    /// Per group and channel, a bit per pedal in [`PEDALS`].
    pedals: [u8; GROUPS * CHANNELS],
    /// Held notes per group and channel, of any form.
    channel_notes: [u16; GROUPS * CHANNELS],
}

impl Port {
    fn new() -> Port {
        Port {
            port: usize::MAX,
            counts: vec![0; 2 * CHANNELS * KEYS].into_boxed_slice(),
            group_notes: vec![0; (GROUPS - 1) * CHANNELS].into_boxed_slice(),
            pedals: [0; GROUPS * CHANNELS],
            channel_notes: [0; GROUPS * CHANNELS],
        }
    }

    /// The held keys of a group other than 0, a bit per key.
    fn group_keys(&mut self, group: u8, channel: u8) -> &mut u128 {
        &mut self.group_notes[(usize::from(group) - 1) * CHANNELS + usize::from(channel)]
    }

    fn count(&mut self, form: Form, channel: u8, key: u8) -> &mut u8 {
        let table = match form {
            Form::Midi | Form::Ump => 0,
            Form::Note => CHANNELS * KEYS,
        };
        &mut self.counts[table + usize::from(channel) * KEYS + usize::from(key)]
    }
}

/// The notes and pedals one stream of events holds: note ons not yet ended, and sustain
/// (controller 64) and sostenuto (controller 66) pressed and not released. A note off ends one
/// note on its port, channel and key; all notes off and all sound off (controllers 123 and 120) end
/// every note on their channel. Universal MIDI Packets count by their MIDI 1.0 meaning, on their
/// group: a MIDI 2.0 note on of velocity 0 is a note on, and a group other than 0 holds a key
/// once, however often it is pressed.
///
/// A ledger also admits events into a block's room so that what it holds can always be released:
/// it keeps a place for each release it owes, and once the room left is that, it refuses new notes
/// and other events while it still admits the releases of what it holds, in place.
///
/// It follows up to [`MAX_EVENT_PORTS`] ports; events on further ports pass as other events.
pub struct NoteLedger {
    ports: Vec<Port>,
    /// Up to a block of IDs. Releases the ledger generates itself remain key-based.
    named: Vec<Named>,
    used: usize,
    /// Releases owed: held notes and pressed pedals.
    owed: usize,
}

impl std::fmt::Debug for NoteLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoteLedger")
            .field("used", &self.used)
            .field("owed", &self.owed)
            .finish_non_exhaustive()
    }
}

impl Default for NoteLedger {
    fn default() -> Self {
        NoteLedger::new()
    }
}

impl NoteLedger {
    /// An empty ledger, with its tables reserved.
    #[must_use]
    pub fn new() -> NoteLedger {
        NoteLedger {
            ports: (0..MAX_EVENT_PORTS).map(|_| Port::new()).collect(),
            named: Vec::with_capacity(MAX_BLOCK_EVENTS),
            used: 0,
            owed: 0,
        }
    }

    /// How many releases the ledger owes: one for each held note and each pressed pedal.
    #[must_use]
    pub fn owed(&self) -> usize {
        self.owed
    }

    /// Whether the ledger holds no note and no pedal.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.owed == 0
    }

    /// Forgets every note and pedal, as after a reset ended them.
    pub fn clear(&mut self) {
        for port in &mut self.ports[..self.used] {
            port.counts.fill(0);
            port.group_notes.fill(0);
            port.pedals = [0; GROUPS * CHANNELS];
            port.channel_notes = [0; GROUPS * CHANNELS];
            port.port = usize::MAX;
        }
        self.named.clear();
        self.used = 0;
        self.owed = 0;
    }

    /// Follows `event`, which went out.
    pub fn record(&mut self, event: &Event<'_>) {
        self.apply(event, self.resolve(event));
    }

    /// Follows every event of `events`, which went out.
    pub fn record_all(&mut self, events: &Events) {
        for event in events {
            self.record(&event);
        }
    }

    /// Pushes `event` into `into` and follows it, unless `into` would then have no place left for
    /// the releases the ledger owes among its first `limit` events. A note on or a pressed pedal
    /// needs a place for its own release too. A release of something the ledger holds always has
    /// its place. Returns whether it pushed the event; one beyond the room `into` reserved is
    /// refused alike.
    pub fn admit(&mut self, event: Event<'_>, into: &mut Events, limit: usize) -> bool {
        let change = self.resolve(&event);
        let needed = match self.kind(event.port, change) {
            Kind::Release => 1,
            Kind::Start => self.owed + 2,
            Kind::Other => self.owed + 1,
        };
        if limit.saturating_sub(into.len()) < needed || !into.push_within_capacity(event) {
            return false;
        }
        self.apply(&event, change);
        true
    }

    /// Pushes into `into`, at `offset`, a release for each note and pedal the ledger holds, a
    /// note off for each time a key was pressed, and keeps them. Returns how many releases found
    /// no room in `into`.
    pub fn releases(&self, offset: usize, into: &mut Events) -> u64 {
        let mut lost = 0;
        let mut push = |event: Event<'_>| {
            if !into.push_within_capacity(event) {
                lost += 1;
            }
        };
        for port in &self.ports[..self.used] {
            for channel in 0..CHANNELS as u8 {
                if port.channel_notes[usize::from(channel)] > 0 {
                    for (table, form) in [Form::Midi, Form::Note].into_iter().enumerate() {
                        for key in 0..KEYS as u8 {
                            let index = table * CHANNELS * KEYS
                                + usize::from(channel) * KEYS
                                + usize::from(key);
                            for _ in 0..port.counts[index] {
                                let data = match form {
                                    Form::Midi | Form::Ump => {
                                        EventData::Midi([0x80 | channel, key, 0])
                                    }
                                    Form::Note => EventData::NoteOff(Note::new(channel, key, 0.0)),
                                };
                                push(Event::new(offset, data).on_port(port.port));
                            }
                        }
                    }
                }
                for (bit, controller) in PEDALS.into_iter().enumerate() {
                    if port.pedals[usize::from(channel)] & (1 << bit) != 0 {
                        let data = EventData::Midi([0xB0 | channel, controller, 0]);
                        push(Event::new(offset, data).on_port(port.port));
                    }
                }
            }
            for group in 1..GROUPS as u8 {
                for channel in 0..CHANNELS as u8 {
                    let index = usize::from(group) * CHANNELS + usize::from(channel);
                    let keys = port.group_notes[index - CHANNELS];
                    for key in (0..KEYS as u8).filter(|&key| keys >> key & 1 != 0) {
                        let data = EventData::Ump(ump::note_off(group, channel, key));
                        push(Event::new(offset, data).on_port(port.port));
                    }
                    for (bit, controller) in PEDALS.into_iter().enumerate() {
                        if port.pedals[index] & (1 << bit) != 0 {
                            let words = ump::release_controller(group, channel, controller);
                            push(Event::new(offset, EventData::Ump(words)).on_port(port.port));
                        }
                    }
                }
            }
        }
        lost
    }

    /// Takes over what `other` holds on top of what this ledger holds, and empties `other`. A
    /// key's presses beyond 255 are not kept, and ports beyond [`MAX_EVENT_PORTS`] neither.
    pub fn absorb(&mut self, other: &mut NoteLedger) {
        for (source, from) in other.ports[..other.used].iter().enumerate() {
            let index = match self.port(from.port) {
                Some(index) => index,
                None if self.used < self.ports.len() => {
                    self.ports[self.used].port = from.port;
                    self.used += 1;
                    self.used - 1
                }
                None => continue,
            };
            for note in &other.named {
                if self.named.len() == MAX_BLOCK_EVENTS {
                    break;
                }
                if usize::from(note.port) == source {
                    self.named.push(Named {
                        port: index as u8,
                        ..*note
                    });
                }
            }
            let into = &mut self.ports[index];
            for (index, &count) in from.counts.iter().enumerate() {
                let added = count.min(u8::MAX - into.counts[index]);
                into.counts[index] += added;
                into.channel_notes[index % (CHANNELS * KEYS) / KEYS] += u16::from(added);
                self.owed += usize::from(added);
            }
            for (index, &keys) in from.group_notes.iter().enumerate() {
                let added = keys & !into.group_notes[index];
                into.group_notes[index] |= added;
                into.channel_notes[CHANNELS + index] += added.count_ones() as u16;
                self.owed += added.count_ones() as usize;
            }
            for (channel, &pedals) in from.pedals.iter().enumerate() {
                let added = pedals & !into.pedals[channel];
                into.pedals[channel] |= added;
                self.owed += added.count_ones() as usize;
            }
        }
        other.clear();
    }

    fn port(&self, port: usize) -> Option<usize> {
        self.ports[..self.used]
            .iter()
            .position(|held| held.port == port)
    }

    /// Resolve only a missing key or channel. The event delivered to the plugin
    /// keeps its original address.
    fn resolve(&self, event: &Event<'_>) -> Option<Change> {
        if let EventData::NoteOff(note) | EventData::Choke(note) = event.data
            && let Some(id) = note.id
            && event.data.has_wildcard()
        {
            let index = self.port(event.port)?;
            let named = self.named.iter().find(|named| {
                usize::from(named.port) == index
                    && named.id == id
                    && (note.channel == Note::ANY || named.channel == note.channel)
                    && (note.key == Note::ANY || named.key == note.key)
            })?;
            return Some(Change::Off {
                form: Form::Note,
                group: 0,
                channel: named.channel,
                key: named.key,
            });
        }
        change(event)
    }

    fn kind(&self, port: usize, change: Option<Change>) -> Kind {
        let held = self.port(port).map(|index| &self.ports[index]);
        let at = |group: u8, channel: u8| usize::from(group) * CHANNELS + usize::from(channel);
        let pressed = |group: u8, channel: u8, bit: u8| {
            held.is_some_and(|port| port.pedals[at(group, channel)] & bit != 0)
        };
        match change {
            Some(Change::On { .. }) => Kind::Start,
            Some(Change::Press {
                group,
                channel,
                bit,
            }) if !pressed(group, channel, bit) => Kind::Start,
            Some(Change::Wildcard { channel, key }) => {
                let holds = held.is_some_and(|port| {
                    channels(channel).any(|channel| {
                        if key == Note::ANY {
                            return port.channel_notes[channel] > 0;
                        }
                        let index = channel * KEYS + usize::from(key);
                        port.counts[index] > 0 || port.counts[CHANNELS * KEYS + index] > 0
                    })
                });
                if holds { Kind::Release } else { Kind::Other }
            }
            Some(Change::Off {
                group,
                channel,
                key,
                ..
            }) => {
                let index = usize::from(channel) * KEYS + usize::from(key);
                let holds = held.is_some_and(|port| match group {
                    0 => port.counts[index] > 0 || port.counts[CHANNELS * KEYS + index] > 0,
                    _ => port.group_notes[at(group, channel) - CHANNELS] >> key & 1 != 0,
                });
                if holds { Kind::Release } else { Kind::Other }
            }
            Some(Change::Lift {
                group,
                channel,
                bit,
            }) if pressed(group, channel, bit) => Kind::Release,
            Some(Change::AllOff { group, channel })
                if held.is_some_and(|port| port.channel_notes[at(group, channel)] > 0) =>
            {
                Kind::Release
            }
            _ => Kind::Other,
        }
    }

    fn apply(&mut self, event: &Event<'_>, change: Option<Change>) {
        let Some(change) = change else {
            return;
        };
        let index = match self.port(event.port) {
            Some(index) => index,
            None => {
                // Only a start makes a port held.
                if !matches!(change, Change::On { .. } | Change::Press { .. })
                    || self.used == self.ports.len()
                {
                    return;
                }
                self.ports[self.used].port = event.port;
                self.used += 1;
                self.used - 1
            }
        };
        let port = &mut self.ports[index];
        let at = |group: u8, channel: u8| usize::from(group) * CHANNELS + usize::from(channel);
        match change {
            Change::On {
                form: Form::Ump,
                group,
                channel,
                key,
            } => {
                let keys = port.group_keys(group, channel);
                if *keys >> key & 1 == 0 {
                    *keys |= 1 << key;
                    port.channel_notes[at(group, channel)] += 1;
                    self.owed += 1;
                }
            }
            Change::On {
                form, channel, key, ..
            } => {
                let count = port.count(form, channel, key);
                if *count < u8::MAX {
                    *count += 1;
                    if let EventData::NoteOn(note) = event.data
                        && let Some(id) = note.id
                        && self.named.len() < MAX_BLOCK_EVENTS
                    {
                        self.named.push(Named {
                            id,
                            port: index as u8,
                            channel,
                            key,
                        });
                    }
                    port.channel_notes[usize::from(channel)] += 1;
                    self.owed += 1;
                }
            }
            Change::Off {
                form: Form::Ump,
                group,
                channel,
                key,
            } => {
                let keys = port.group_keys(group, channel);
                if *keys >> key & 1 != 0 {
                    *keys &= !(1 << key);
                    port.channel_notes[at(group, channel)] -= 1;
                    self.owed -= 1;
                }
            }
            Change::Off {
                form, channel, key, ..
            } => {
                let other = match form {
                    Form::Midi | Form::Ump => Form::Note,
                    Form::Note => Form::Midi,
                };
                for form in [form, other] {
                    let count = port.count(form, channel, key);
                    if *count > 0 {
                        *count -= 1;
                        if form == Form::Note {
                            let id = match event.data {
                                EventData::NoteOff(note) | EventData::Choke(note) => note.id,
                                _ => None,
                            };
                            let same_key = |named: &Named| {
                                usize::from(named.port) == index
                                    && named.channel == channel
                                    && named.key == key
                            };
                            if *count == 0 {
                                self.named.retain(|named| !same_key(named));
                            } else if let Some(position) = self.named.iter().position(|named| {
                                same_key(named) && id.is_none_or(|id| named.id == id)
                            }) {
                                self.named.swap_remove(position);
                            }
                        }
                        port.channel_notes[usize::from(channel)] -= 1;
                        self.owed -= 1;
                        break;
                    }
                }
            }
            Change::Press {
                group,
                channel,
                bit,
            } => {
                let pedals = &mut port.pedals[at(group, channel)];
                if *pedals & bit == 0 {
                    *pedals |= bit;
                    self.owed += 1;
                }
            }
            Change::Lift {
                group,
                channel,
                bit,
            } => {
                let pedals = &mut port.pedals[at(group, channel)];
                if *pedals & bit != 0 {
                    *pedals &= !bit;
                    self.owed -= 1;
                }
            }
            Change::Wildcard { channel, key } => {
                self.named.retain(|named| {
                    usize::from(named.port) != index
                        || (channel != Note::ANY && named.channel != channel)
                        || (key != Note::ANY && named.key != key)
                });
                for channel in channels(channel) {
                    if port.channel_notes[channel] == 0 {
                        continue;
                    }
                    for table in [0, CHANNELS * KEYS] {
                        let start = table + channel * KEYS;
                        let counts = &mut port.counts[start..start + KEYS];
                        let released = if key == Note::ANY {
                            let held: u16 = counts.iter().copied().map(u16::from).sum();
                            counts.fill(0);
                            held
                        } else {
                            u16::from(std::mem::take(&mut counts[usize::from(key)]))
                        };
                        port.channel_notes[channel] -= released;
                        self.owed -= usize::from(released);
                    }
                }
            }
            Change::AllOff { group, channel } => {
                let notes = std::mem::take(&mut port.channel_notes[at(group, channel)]);
                if notes > 0 {
                    if group == 0 {
                        self.named.retain(|named| {
                            usize::from(named.port) != index || named.channel != channel
                        });
                        for table in [0, CHANNELS * KEYS] {
                            let start = table + usize::from(channel) * KEYS;
                            port.counts[start..start + KEYS].fill(0);
                        }
                    } else {
                        *port.group_keys(group, channel) = 0;
                    }
                    self.owed -= usize::from(notes);
                }
            }
        }
    }
}

/// What an event changes of the notes and pedals on its port. Group is 0 but for packets.
#[derive(Clone, Copy)]
enum Change {
    On {
        form: Form,
        group: u8,
        channel: u8,
        key: u8,
    },
    Off {
        form: Form,
        group: u8,
        channel: u8,
        key: u8,
    },
    /// Every note matched by a CLAP address on this port, with no note ID.
    Wildcard {
        channel: u8,
        key: u8,
    },
    /// A pedal pressed, by its bit.
    Press {
        group: u8,
        channel: u8,
        bit: u8,
    },
    /// A pedal released, by its bit.
    Lift {
        group: u8,
        channel: u8,
        bit: u8,
    },
    AllOff {
        group: u8,
        channel: u8,
    },
}

/// Channels selected by a validated CLAP wildcard release.
fn channels(channel: u8) -> impl Iterator<Item = usize> {
    (0..CHANNELS).filter(move |&c| channel == Note::ANY || c == usize::from(channel))
}

fn change(event: &Event<'_>) -> Option<Change> {
    match event.data {
        EventData::NoteOn(note) => valid(note.channel, note.key).then_some(Change::On {
            form: Form::Note,
            group: 0,
            channel: note.channel,
            key: note.key,
        }),
        EventData::NoteOff(note) | EventData::Choke(note)
            if note.id.is_none() && event.data.has_wildcard() && event.is_valid() =>
        {
            Some(Change::Wildcard {
                channel: note.channel,
                key: note.key,
            })
        }
        EventData::NoteOff(note) | EventData::Choke(note) => valid(note.channel, note.key)
            .then_some(Change::Off {
                form: Form::Note,
                group: 0,
                channel: note.channel,
                key: note.key,
            }),
        EventData::Midi(_) => message_change(0, event.message()?),
        EventData::Ump(words) => {
            let (group, message) = ump::held_change(&words)?;
            message_change(group, message)
        }
        _ => None,
    }
}

/// What a MIDI 1.0 message on `group` changes.
fn message_change(group: u8, message: Message) -> Option<Change> {
    let form = if group == 0 { Form::Midi } else { Form::Ump };
    match message {
        // A key past 127 is no key: only an event no one validated has one.
        Message::NoteOn { channel, key, .. } if valid(channel, key) => Some(Change::On {
            form,
            group,
            channel,
            key,
        }),
        Message::NoteOff { channel, key, .. } if valid(channel, key) => Some(Change::Off {
            form,
            group,
            channel,
            key,
        }),
        Message::ControlChange {
            channel,
            controller: ALL_SOUND_OFF | ALL_NOTES_OFF,
            ..
        } => Some(Change::AllOff { group, channel }),
        Message::ControlChange {
            channel,
            controller,
            value,
        } => {
            let bit = 1 << PEDALS.iter().position(|&pedal| pedal == controller)?;
            Some(if value >= 64 {
                Change::Press {
                    group,
                    channel,
                    bit,
                }
            } else {
                Change::Lift {
                    group,
                    channel,
                    bit,
                }
            })
        }
        _ => None,
    }
}

fn valid(channel: u8, key: u8) -> bool {
    usize::from(channel) < CHANNELS && usize::from(key) < KEYS
}

/// Room for a block's events and for as many releases again: what a slot sends on, its own events
/// after the releases of what it held.
#[must_use]
pub fn sent_events() -> Events {
    Events::with_room(2 * MAX_BLOCK_EVENTS, super::MAX_BLOCK_SYSEX_BYTES)
}

#[cfg(test)]
mod tests;
