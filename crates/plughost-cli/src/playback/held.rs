//! The keys a source or a port holds down, for a chain that did not get their notes.

use plughost::{Event, Events};

const CHANNELS: usize = 16;
const KEYS: usize = 128;

/// Damper, sostenuto and Hold 2 may outlast the keys they hold.
const PEDALS: [u8; 3] = [64, 66, 69];

/// The velocity each key of each channel is held at, and any pedals that are down.
pub(super) struct Held {
    keys: [[u8; KEYS]; CHANNELS],
    pedals: [[u8; PEDALS.len()]; CHANNELS],
}

impl Held {
    pub(super) fn new() -> Held {
        Held {
            keys: [[0; KEYS]; CHANNELS],
            pedals: [[0; PEDALS.len()]; CHANNELS],
        }
    }

    /// Follows the events of `events` from the one at `first` on.
    pub(super) fn follow(&mut self, events: &Events, first: usize) {
        /// The controllers that end all sound and all notes of a channel.
        const ALL_OFF: [u8; 2] = [120, 123];
        for event in events.iter().skip(first) {
            let Some([status, key, value]) = event.data.to_midi() else {
                continue;
            };
            let index = usize::from(status & 0x0F);
            let channel = &mut self.keys[index];
            match status & 0xF0 {
                0x80 => channel[usize::from(key & 0x7F)] = 0,
                // One of velocity 0 ends the note.
                0x90 => channel[usize::from(key & 0x7F)] = value,
                0xB0 if ALL_OFF.contains(&key) => channel.fill(0),
                0xB0 if key == 121 => self.pedals[index].fill(0),
                0xB0 => {
                    if let Some(pedal) = PEDALS.iter().position(|controller| key == *controller) {
                        self.pedals[index][pedal] = value;
                    }
                }
                _ => {}
            }
        }
    }

    /// Adds a note on for each key held, at the start of the quantum.
    pub(super) fn press(&self, events: &mut Events) {
        self.pedals(events, true);
        for (channel, key, velocity) in self.keys() {
            let _ = events.push(Event::note_on(0, channel, key, velocity));
        }
    }

    /// Adds a note off for each key held, at the start of the quantum, and holds none.
    pub(super) fn release(&mut self, events: &mut Events) {
        self.pedals(events, false);
        for (channel, key, _) in self.keys() {
            let _ = events.push(Event::note_off(0, channel, key, 0));
        }
        *self = Held::new();
    }

    fn pedals(&self, events: &mut Events, down: bool) {
        for (channel, pedals) in (0u8..).zip(&self.pedals) {
            for (controller, &value) in PEDALS.into_iter().zip(pedals) {
                if value >= 64 {
                    let value = if down { value } else { 0 };
                    let _ = events.push(Event::control_change(0, channel, controller, value));
                }
            }
        }
    }

    fn keys(&self) -> impl Iterator<Item = (u8, u8, u8)> + '_ {
        (0u8..).zip(&self.keys).flat_map(|(channel, keys)| {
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
