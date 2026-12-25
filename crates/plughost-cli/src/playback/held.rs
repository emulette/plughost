//! The keys a source or a port holds down, for a chain that did not get their notes.

use plughost::{Event, Events};

const CHANNELS: usize = 16;
const KEYS: usize = 128;

/// The velocity each key of each channel is held at; 0 for one that is not.
pub(super) struct Held([[u8; KEYS]; CHANNELS]);

impl Held {
    pub(super) fn new() -> Held {
        Held([[0; KEYS]; CHANNELS])
    }

    /// Follows the events of `events` from the one at `first` on.
    pub(super) fn follow(&mut self, events: &Events, first: usize) {
        /// The controllers that end all sound and all notes of a channel.
        const ALL_OFF: [u8; 2] = [120, 123];
        for event in events.iter().skip(first) {
            let Some([status, key, value]) = event.data.to_midi() else {
                continue;
            };
            let channel = &mut self.0[usize::from(status & 0x0F)];
            match status & 0xF0 {
                0x80 => channel[usize::from(key & 0x7F)] = 0,
                // One of velocity 0 ends the note.
                0x90 => channel[usize::from(key & 0x7F)] = value,
                0xB0 if ALL_OFF.contains(&key) => channel.fill(0),
                _ => {}
            }
        }
    }

    /// Adds a note on for each key held, at the start of the quantum.
    pub(super) fn press(&self, events: &mut Events) {
        for (channel, key, velocity) in self.keys() {
            let _ = events.push(Event::note_on(0, channel, key, velocity));
        }
    }

    /// Adds a note off for each key held, at the start of the quantum, and holds none.
    pub(super) fn release(&mut self, events: &mut Events) {
        for (channel, key, _) in self.keys() {
            let _ = events.push(Event::note_off(0, channel, key, 0));
        }
        *self = Held::new();
    }

    fn keys(&self) -> impl Iterator<Item = (u8, u8, u8)> + '_ {
        (0u8..).zip(&self.0).flat_map(|(channel, keys)| {
            ((0u8..).zip(keys))
                .filter(|(_, velocity)| **velocity > 0)
                .map(move |(key, velocity)| (channel, key, *velocity))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_that_are_down_are_pressed_and_released() {
        let mut played = Events::for_block();
        for event in [
            Event::note_on(0, 0, 60, 100),
            Event::note_on(1, 0, 64, 90),
            Event::note_on(2, 3, 60, 80),
            Event::note_on(3, 5, 50, 70),
            Event::note_off(4, 0, 60, 0),
            // The other ways to end a note.
            Event::note_on(5, 3, 60, 0),
            Event::control_change(6, 5, 123, 0),
        ] {
            played.push(event).unwrap();
        }
        let mut held = Held::new();
        held.follow(&played, 0);
        let mut events = Events::for_block();
        held.press(&mut events);
        held.release(&mut events);
        held.release(&mut events);
        let events: Vec<_> = events.iter().map(|event| event.data.to_midi()).collect();
        assert_eq!(events, [Some([0x90, 64, 90]), Some([0x80, 64, 0])]);
    }
}
