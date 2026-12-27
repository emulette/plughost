//! The notes the callback delivered to the application through `produced` and the chosen slots'
//! events that have not ended, by the slot that sent them. A new generation starts from reset or
//! replaced plugins, which will not send their note offs, so its first callback sends them
//! instead, each where its note on went. The table has a fixed capacity, reserved with the
//! endpoint; the callback records and ends notes without allocating.

use plughost_core::{Event, EventData, Events, Message, Note};

/// The most notes the table holds, across the chain's event outputs and the chosen slots'.
pub(crate) const CAPACITY: usize = 256;
const CHANNELS: usize = 16;
const KEYS: usize = 128;

/// How a note started, which is how its note off goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    /// A MIDI 1.0 note on.
    Midi,
    /// A note event, with its ID if it had one.
    Note(Option<u32>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Held {
    slot: usize,
    port: usize,
    channel: u8,
    key: u8,
    form: Form,
}

pub(crate) struct Notes {
    held: Vec<Held>,
    /// Held notes on each channel and key, on any slot and port, so that a note off on a key
    /// without one looks no further.
    keys: Vec<u16>,
    /// Note ons the table had no room for since it was last emptied.
    unrecorded: u64,
}

impl Notes {
    pub(super) fn new() -> Notes {
        Notes {
            held: Vec::with_capacity(CAPACITY),
            keys: vec![0; CHANNELS * KEYS],
            unrecorded: 0,
        }
    }

    /// Follows the note ons and offs among the `events` that `slot` sent. A note off or choke with
    /// an ID ends the note with that ID; one without, as a MIDI note off, ends every note on its
    /// slot, port, channel and key.
    pub(super) fn record(&mut self, slot: usize, events: &Events) {
        for event in events {
            let at = (slot, event.port);
            match event.data {
                EventData::NoteOn(note) => {
                    self.start(at, note.channel, note.key, Form::Note(note.id));
                }
                EventData::NoteOff(note) | EventData::Choke(note) => {
                    self.stop(at, note.channel, note.key, note.id);
                }
                EventData::Midi(_) => match event.message() {
                    Some(Message::NoteOn { channel, key, .. }) => {
                        self.start(at, channel, key, Form::Midi);
                    }
                    Some(Message::NoteOff { channel, key, .. }) => {
                        self.stop(at, channel, key, None);
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    /// Appends a note off at offset 0 for each note `slot` holds to `events` while the room they
    /// have reserved lasts, and forgets them. Returns how many note offs could not be sent for
    /// want of that room.
    pub(super) fn end(&mut self, slot: usize, events: &mut Events) -> u64 {
        let mut dropped = 0;
        let keys = &mut self.keys;
        self.held.retain(|held| {
            if held.slot != slot {
                return true;
            }
            let data = match held.form {
                Form::Midi => EventData::Midi([0x80 | held.channel, held.key, 0]),
                Form::Note(id) => {
                    let note = Note::new(held.channel, held.key, 0.0);
                    EventData::NoteOff(id.map_or(note, |id| note.with_id(id)))
                }
            };
            if !events.push_within_capacity(Event::new(0, data).on_port(held.port)) {
                dropped += 1;
            }
            keys[index(held.channel, held.key)] -= 1;
            false
        });
        dropped
    }

    /// Forgets every note left and returns one for each note on the table had no room for, whose
    /// note off cannot be sent.
    pub(super) fn forget(&mut self) -> u64 {
        self.held.clear();
        self.keys.fill(0);
        std::mem::take(&mut self.unrecorded)
    }

    fn start(&mut self, (slot, port): (usize, usize), channel: u8, key: u8, form: Form) {
        let held = Held {
            slot,
            port,
            channel,
            key,
            form,
        };
        let index = index(channel, key);
        if self.keys[index] > 0 && self.held.contains(&held) {
            return;
        }
        if self.held.len() == CAPACITY {
            self.unrecorded += 1;
            return;
        }
        self.held.push(held);
        self.keys[index] += 1;
    }

    fn stop(&mut self, (slot, port): (usize, usize), channel: u8, key: u8, id: Option<u32>) {
        if channel != Note::ANY && key != Note::ANY && self.keys[index(channel, key)] == 0 {
            return;
        }
        self.held.retain(|held| {
            let ends = held.slot == slot
                && held.port == port
                && (channel == Note::ANY || held.channel == channel)
                && (key == Note::ANY || held.key == key)
                && id.is_none_or(|id| held.form == Form::Note(Some(id)));
            if ends {
                self.keys[index(held.channel, held.key)] -= 1;
            }
            !ends
        });
    }
}

/// Only a concrete channel and key have a table entry.
fn index(channel: u8, key: u8) -> usize {
    usize::from(channel) * KEYS + usize::from(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plughost_core::MAX_BLOCK_EVENTS;

    fn note_on(port: usize, channel: u8, key: u8, id: Option<u32>) -> Event<'static> {
        let note = Note::new(channel, key, 1.0);
        Event::new(0, EventData::NoteOn(id.map_or(note, |id| note.with_id(id)))).on_port(port)
    }

    fn note_off(port: usize, channel: u8, key: u8, id: Option<u32>) -> Event<'static> {
        let note = Note::new(channel, key, 0.0);
        Event::new(
            0,
            EventData::NoteOff(id.map_or(note, |id| note.with_id(id))),
        )
        .on_port(port)
    }

    fn ended(notes: &mut Notes) -> Events {
        let mut events = Events::for_block();
        assert_eq!(notes.end(0, &mut events), 0);
        assert_eq!(notes.forget(), 0);
        events
    }

    #[test]
    fn notes_that_did_not_end_get_note_offs_in_their_form_and_port() {
        let mut notes = Notes::new();
        notes.record(
            0,
            &Events::from_iter([
                Event::note_on(0, 1, 60, 100).on_port(1),
                Event::note_on(0, 1, 62, 100),
                Event::note_on(0, 1, 62, 0),
                note_on(0, 2, 64, Some(7)),
                note_on(0, 2, 64, Some(8)),
                note_off(0, 2, 64, Some(8)),
                note_on(2, 3, 65, None),
                Event::control_change(0, 1, 20, 60),
            ]),
        );
        assert_eq!(
            ended(&mut notes),
            [
                Event::note_off(0, 1, 60, 0).on_port(1),
                note_off(0, 2, 64, Some(7)),
                note_off(2, 3, 65, None),
            ]
        );
        assert!(ended(&mut notes).is_empty());
    }

    #[test]
    fn a_note_off_without_an_id_ends_every_note_on_its_key_and_port() {
        let mut notes = Notes::new();
        notes.record(
            0,
            &Events::from_iter([
                note_on(0, 0, 60, Some(1)),
                note_on(0, 0, 60, Some(2)),
                Event::note_on(0, 0, 60, 100),
                Event::note_on(0, 0, 60, 100).on_port(1),
                Event::note_off(0, 0, 60, 0),
            ]),
        );
        assert_eq!(ended(&mut notes), [Event::note_off(0, 0, 60, 0).on_port(1)]);
    }

    #[test]
    fn wildcard_releases_leave_only_the_unmatched_notes_for_recovery() {
        let mut notes = Notes::new();
        notes.record(
            0,
            &Events::from_iter([
                note_on(0, 2, 60, Some(1)),
                note_on(0, 3, 60, Some(2)),
                note_on(0, 3, 62, Some(3)),
                note_on(1, 2, 60, Some(4)),
                note_off(0, Note::ANY, 60, None),
                note_off(0, 3, Note::ANY, None),
            ]),
        );
        assert_eq!(ended(&mut notes), [note_off(1, 2, 60, Some(4))]);
    }

    #[test]
    fn each_slot_ends_only_its_own_notes() {
        let mut notes = Notes::new();
        let on = Events::from_iter([Event::note_on(0, 0, 60, 100), note_on(0, 1, 61, Some(4))]);
        notes.record(0, &on);
        notes.record(2, &on);
        // A note off from one slot leaves the same note of another slot held.
        notes.record(2, &Events::from_iter([Event::note_off(0, 0, 60, 0)]));
        let mut events = Events::for_block();
        assert_eq!(notes.end(2, &mut events), 0);
        assert_eq!(events, [note_off(0, 1, 61, Some(4))]);
        assert_eq!(
            ended(&mut notes),
            [Event::note_off(0, 0, 60, 0), note_off(0, 1, 61, Some(4))]
        );
    }

    #[test]
    fn notes_beyond_the_table_or_the_events_capacity_are_counted() {
        let mut notes = Notes::new();
        let events: Events = (0..CAPACITY + 3)
            .map(|index| note_on(0, 0, 0, Some(index as u32)))
            .collect();
        notes.record(0, &events);
        // Leave room for fewer note offs than there are held notes.
        let room = CAPACITY - 11;
        let mut produced = Events::for_block();
        for _ in 0..MAX_BLOCK_EVENTS - room {
            produced.push(Event::note_on(0, 0, 1, 1)).unwrap();
        }
        assert_eq!(notes.end(0, &mut produced), (CAPACITY - room) as u64);
        assert_eq!(notes.forget(), 3);
        assert_eq!(produced.len(), MAX_BLOCK_EVENTS);
        assert_eq!(notes.end(0, &mut Events::new()), 0);
        assert_eq!(notes.forget(), 0);
    }
}
