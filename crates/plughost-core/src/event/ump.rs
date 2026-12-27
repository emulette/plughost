//! Universal MIDI Packets as [`EventData::Ump`] carries them, and their translation to and from
//! MIDI 1.0 and the note events of the formats, by the MIDI 2.0 UMP specification (M2-104-UM): the
//! min-center-max scaling of values up, the dropping of low bits down, the controller sequences
//! of registered and assignable controllers and of bank select, and the velocity 0 a MIDI 2.0
//! note on may have and a MIDI 1.0 one may not.

use super::{EventData, ExpressionKind, Message, Note, NoteExpression, midi_length};

const SYSTEM: u8 = 0x1;
const MIDI1: u8 = 0x2;
const DATA64: u8 = 0x3;
const MIDI2: u8 = 0x4;
const DATA128: u8 = 0x5;
const FLEX: u8 = 0xD;

const REGISTERED_PER_NOTE: u8 = 0x0;
const ASSIGNABLE_PER_NOTE: u8 = 0x1;
const REGISTERED: u8 = 0x2;
const ASSIGNABLE: u8 = 0x3;
const RELATIVE_REGISTERED: u8 = 0x4;
const RELATIVE_ASSIGNABLE: u8 = 0x5;
const PER_NOTE_PITCH_BEND: u8 = 0x6;
const NOTE_OFF: u8 = 0x8;
const NOTE_ON: u8 = 0x9;
const POLY_PRESSURE: u8 = 0xA;
const CONTROL_CHANGE: u8 = 0xB;
const PROGRAM_CHANGE: u8 = 0xC;
const CHANNEL_PRESSURE: u8 = 0xD;
const PITCH_BEND: u8 = 0xE;
const PER_NOTE_MANAGEMENT: u8 = 0xF;

/// The 64-bit data message statuses of a whole system exclusive message, its start, a
/// continuation, and its end.
const SYSEX_COMPLETE: u8 = 0x0;
const SYSEX_START: u8 = 0x1;
const SYSEX_CONTINUE: u8 = 0x2;
const SYSEX_END: u8 = 0x3;
/// The system exclusive bytes one 64-bit data message carries at most.
pub const SYSEX_PACKET_BYTES: usize = 6;

/// The bit of a MIDI 2.0 program change's option flags that says its bank is valid.
const BANK_VALID: u8 = 1;

/// The MIDI 1.0 controllers that select a registered or an assignable controller, enter its
/// data, and select a bank.
const REGISTERED_BANK: u8 = 101;
const REGISTERED_INDEX: u8 = 100;
const ASSIGNABLE_BANK: u8 = 99;
const ASSIGNABLE_INDEX: u8 = 98;
const DATA_ENTRY: u8 = 6;
const DATA_ENTRY_FINE: u8 = 38;
const BANK_SELECT: u8 = 0;
const BANK_SELECT_FINE: u8 = 32;
/// The bank and index that select no controller.
const NULL_SELECTION: u8 = 127;

/// The semitones a MIDI 2.0 per-note pitch bend spans each way. MIDI 2.0 sets it with a
/// registered controller this translation does not follow; MPE gives member channels 48, which
/// hosts and synthesizers that take per-note bends use as the default.
const PER_NOTE_BEND_SEMITONES: f64 = 48.0;

/// The registered per-note controllers that are note expressions, by their numbers, which are
/// those of the MIDI 1.0 controllers: pan, expression, and sound controller 5, brightness.
const PER_NOTE_EXPRESSIONS: [(u8, ExpressionKind); 3] = [
    (10, ExpressionKind::Pan),
    (11, ExpressionKind::Expression),
    (74, ExpressionKind::Brightness),
];

/// The number of words of the packet whose first word is `first`, from its message type.
#[must_use]
pub fn ump_words(first: u32) -> usize {
    match first >> 28 {
        0x0..=0x2 | 0x6 | 0x7 => 1,
        0x3 | 0x4 | 0x8..=0xA => 2,
        0xB | 0xC => 3,
        _ => 4,
    }
}

fn message_type(words: &[u32; 4]) -> u8 {
    (words[0] >> 28) as u8
}

/// The group, 0..=15, of the packet `words` hold.
#[must_use]
pub fn ump_group(words: &[u32; 4]) -> u8 {
    (words[0] >> 24 & 0xF) as u8
}

/// The byte below the group: a channel voice message's opcode and channel, a system message's
/// status, or a data message's status and byte count.
fn status(words: &[u32; 4]) -> u8 {
    (words[0] >> 16) as u8
}

/// The packet's byte at `index`, counting from the first word's top byte.
fn byte(words: &[u32; 4], index: usize) -> u8 {
    (words[index / 4] >> (24 - 8 * (index % 4))) as u8
}

/// Whether events carry the packet `words` hold, as [`EventData::Ump`] says.
pub(super) fn is_valid(words: &[u32; 4]) -> bool {
    if words[ump_words(words[0])..].iter().any(|&word| word != 0) {
        return false;
    }
    let (first, second) = (byte(words, 2), byte(words, 3));
    match message_type(words) {
        SYSTEM => {
            let status = status(words);
            status >= 0xF0 && super::system_message(status, first, second).is_some()
        }
        MIDI1 => {
            let bytes = [status(words), first, second];
            bytes[0] < 0xF0 && super::Event::midi(0, bytes).message().is_some()
        }
        DATA64 => {
            let (kind, count) = (status(words) >> 4, usize::from(status(words) & 0xF));
            kind <= SYSEX_END
                && count <= SYSEX_PACKET_BYTES
                && (0..count).all(|index| byte(words, 2 + index) < 0x80)
        }
        MIDI2 => match status(words) >> 4 {
            // The per-note controllers have 8-bit indices.
            REGISTERED_PER_NOTE | ASSIGNABLE_PER_NOTE => first < 0x80,
            REGISTERED | ASSIGNABLE | RELATIVE_REGISTERED | RELATIVE_ASSIGNABLE => {
                first < 0x80 && second < 0x80
            }
            PER_NOTE_PITCH_BEND | NOTE_OFF | NOTE_ON | POLY_PRESSURE | CONTROL_CHANGE
            | PER_NOTE_MANAGEMENT => first < 0x80,
            // The program and the bank.
            PROGRAM_CHANGE => [4, 6, 7].iter().all(|&index| byte(words, index) < 0x80),
            CHANNEL_PRESSURE | PITCH_BEND => true,
            _ => false,
        },
        // System exclusive 8, and the mixed data set header and payload.
        DATA128 => matches!(status(words) >> 4, 0x0..=0x3 | 0x8 | 0x9),
        FLEX => true,
        // Utility and stream messages, and the reserved message types.
        _ => false,
    }
}

/// `value` of `from` bits scaled up to `to` bits by the specification's min-center-max scaling:
/// 0 stays 0, the center stays the center, and the largest value becomes the largest, with the
/// values above the center spread evenly up to it.
///
/// # Panics
///
/// Where `from` is 0, `to` is less than `from`, or `to - from` is 32 or more: the widths of
/// MIDI's values are constants, from 7 to 32 bits.
#[must_use]
pub(crate) fn scale_up(value: u32, from: u32, to: u32) -> u32 {
    let shift = to - from;
    let shifted = value << shift;
    let center = 1 << (from - 1);
    if value <= center {
        return shifted;
    }
    let repeat_bits = from - 1;
    let mut repeat = value & (center - 1);
    repeat = if shift > repeat_bits {
        repeat << (shift - repeat_bits)
    } else {
        repeat >> (repeat_bits - shift)
    };
    let mut scaled = shifted;
    while repeat != 0 {
        scaled |= repeat;
        repeat >>= repeat_bits;
    }
    scaled
}

/// A message of the MIDI 1.0 form of a packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Midi1<'a> {
    /// A message [`EventData::Midi`] carries.
    Message([u8; 3]),
    /// A complete system exclusive message, its F0 and F7 included.
    SysEx(&'a [u8]),
}

/// Gives `emit` the MIDI 1.0 form of the packet `words` hold, a message at a time, and returns
/// whether it has one. Only packets of group 0 have one, and among them a MIDI 1.0 message in a
/// packet, a system message, a system exclusive message one packet holds whole, and the MIDI 2.0
/// channel messages MIDI 1.0 has: note on and off, poly and channel pressure, control and program
/// change, registered and assignable controllers, and pitch bend.
pub fn to_midi1(words: &[u32; 4], mut emit: impl FnMut(Midi1<'_>)) -> bool {
    if ump_group(words) != 0 {
        return false;
    }
    let channel = status(words) & 0xF;
    let (first, second) = (byte(words, 2), byte(words, 3));
    let data = words[1];
    let seven = (data >> 25) as u8;
    match message_type(words) {
        SYSTEM | MIDI1 => {
            let status = status(words);
            let mut bytes = [status, first, second];
            bytes[midi_length(status).unwrap_or(3)..].fill(0);
            emit(Midi1::Message(bytes));
        }
        DATA64 if status(words) >> 4 == SYSEX_COMPLETE => {
            let count = usize::from(status(words) & 0xF).min(SYSEX_PACKET_BYTES);
            let mut bytes = [0; SYSEX_PACKET_BYTES + 2];
            bytes[0] = 0xF0;
            for index in 0..count {
                bytes[1 + index] = byte(words, 2 + index);
            }
            bytes[1 + count] = 0xF7;
            emit(Midi1::SysEx(&bytes[..count + 2]));
        }
        MIDI2 => {
            let mut send = |status: u8, first: u8, second: u8| {
                emit(Midi1::Message([status | channel, first, second]));
            };
            match status(words) >> 4 {
                NOTE_OFF => send(0x80, first, seven),
                // MIDI 1.0 takes a note on of velocity 0 for a note off.
                NOTE_ON => send(0x90, first, seven.max(1)),
                POLY_PRESSURE => send(0xA0, first, seven),
                CONTROL_CHANGE => send(0xB0, first, seven),
                CHANNEL_PRESSURE => send(0xD0, seven, 0),
                PITCH_BEND => {
                    let bend = data >> 18;
                    send(0xE0, (bend & 0x7F) as u8, (bend >> 7) as u8);
                }
                PROGRAM_CHANGE => {
                    if second & BANK_VALID != 0 {
                        send(0xB0, BANK_SELECT, byte(words, 6));
                        send(0xB0, BANK_SELECT_FINE, byte(words, 7));
                    }
                    send(0xC0, byte(words, 4), 0);
                }
                opcode @ (REGISTERED | ASSIGNABLE) => {
                    let (bank, index) = if opcode == REGISTERED {
                        (REGISTERED_BANK, REGISTERED_INDEX)
                    } else {
                        (ASSIGNABLE_BANK, ASSIGNABLE_INDEX)
                    };
                    send(0xB0, bank, first);
                    send(0xB0, index, second);
                    send(0xB0, DATA_ENTRY, seven);
                    send(0xB0, DATA_ENTRY_FINE, (data >> 18 & 0x7F) as u8);
                }
                _ => return false,
            }
        }
        _ => return false,
    }
    true
}

/// The least velocity of a note on a MIDI 2.0 packet becomes: MIDI 1.0's velocity 1. MIDI 2.0
/// keeps a note on of velocity 0 a note on, and its MIDI 1.0 form, as the specification
/// translates it, has velocity 1 for every velocity below 1/128 of the range. Plugins commonly
/// read a note's velocity in MIDI 1.0's 7 bits, rounding down, and take velocity 0 as a note off,
/// so a quieter note on would end the note it starts.
const LEAST_NOTE_ON_VELOCITY: f64 = 1.0 / 127.0;

/// The note event or note expression a MIDI 2.0 per-note message of group 0 is, for a port that
/// takes note events: a note on or off, a note on no quieter than MIDI 1.0's velocity 1, poly
/// pressure, a per-note pitch bend as tuning across 48 semitones each way, and the
/// registered per-note controllers of pan (10), expression (11) and brightness (74). `None` for
/// other packets.
#[must_use]
pub fn to_note_event(words: &[u32; 4]) -> Option<EventData<'static>> {
    if message_type(words) != MIDI2 || ump_group(words) != 0 {
        return None;
    }
    let (channel, key) = (status(words) & 0xF, byte(words, 2));
    let data = words[1];
    let normalized = f64::from(data) / f64::from(u32::MAX);
    let expression = |kind, value| {
        Some(EventData::Expression(NoteExpression::new(
            channel, key, kind, value,
        )))
    };
    match status(words) >> 4 {
        opcode @ (NOTE_ON | NOTE_OFF) => {
            let velocity = f64::from(data >> 16) / f64::from(u16::MAX);
            let velocity = if opcode == NOTE_ON {
                velocity.max(LEAST_NOTE_ON_VELOCITY)
            } else {
                velocity
            };
            let note = Note::new(channel, key, velocity);
            Some(if opcode == NOTE_ON {
                EventData::NoteOn(note)
            } else {
                EventData::NoteOff(note)
            })
        }
        POLY_PRESSURE => expression(ExpressionKind::Pressure, normalized),
        PER_NOTE_PITCH_BEND => {
            let center = f64::from(1u32 << 31);
            let bend = (f64::from(data) - center) / center;
            expression(ExpressionKind::Tuning, bend * PER_NOTE_BEND_SEMITONES)
        }
        REGISTERED_PER_NOTE => {
            let number = byte(words, 3);
            let (_, kind) = PER_NOTE_EXPRESSIONS
                .into_iter()
                .find(|&(controller, _)| controller == number)?;
            expression(kind, normalized)
        }
        _ => None,
    }
}

/// The first word of a MIDI 2.0 channel voice message on group 0.
fn voice(opcode: u8, channel: u8, index: u8, extra: u8) -> u32 {
    u32::from(MIDI2) << 28
        | u32::from(opcode) << 20
        | u32::from(channel & 0xF) << 16
        | u32::from(index) << 8
        | u32::from(extra)
}

/// A value in 0..=1 as an unsigned integer of 16 or 32 bits.
fn unsigned(value: f64, bits: u32) -> u32 {
    let largest = if bits == 16 {
        f64::from(u16::MAX)
    } else {
        f64::from(u32::MAX)
    };
    (value.clamp(0.0, 1.0) * largest).round() as u32
}

/// The state MIDI 1.0 to MIDI 2.0 translation keeps for one channel: the registered or assignable
/// controller its controllers selected, the coarse data entry it last gave, and the bank it
/// selected.
#[derive(Clone, Copy, Debug, Default)]
struct Channel {
    /// Whether the selection is of an assignable controller, and its bank and index as each is
    /// given, in either order.
    selection: Option<(bool, Option<u8>, Option<u8>)>,
    /// The last coarse data entry for the selection, 0 until one comes.
    data_entry: u8,
    bank: Option<(u8, u8)>,
}

/// Translates the events of one port to MIDI 2.0 packets on group 0, as the specification does:
/// channel messages scaled up; the controllers that select a registered or assignable controller
/// and enter its data, joined into one message for each data entry; and bank select joined to the
/// program change after it. Notes, chokes and the expressions MIDI 2.0 has keep their precision.
/// Data increment and decrement (controllers 96 and 97) stay control changes, as common
/// translators leave them: the step a relative controller would take is the receiver's to choose.
/// It keeps a fixed state per channel, so translating never allocates.
#[derive(Clone, Debug, Default)]
pub struct ToMidi2 {
    channels: [Channel; 16],
}

impl ToMidi2 {
    /// Forgets the selections and banks, as after a reset.
    pub fn clear(&mut self) {
        *self = ToMidi2::default();
    }

    /// Gives `emit` the MIDI 2.0 form of `data`, a packet at a time, and returns whether it has
    /// one. A packet stays as it is, and system exclusive data goes as 64-bit data packets. A
    /// controller that only selects, and a bank select, give no packet of their own and still have
    /// the form. The expressions without one are volume, vibrato and a plugin's own; tuning goes
    /// as a per-note pitch bend, which spans [`PER_NOTE_BEND_SEMITONES`].
    pub fn translate(&mut self, data: &EventData<'_>, mut emit: impl FnMut([u32; 4])) -> bool {
        if data.has_wildcard() {
            return false;
        }
        let mut send = |opcode: u8, channel: u8, key: u8, extra: u8, value: u32| {
            emit([voice(opcode, channel, key, extra), value, 0, 0]);
        };
        match *data {
            EventData::Ump(words) => emit(words),
            EventData::SysEx(bytes) => sysex(bytes, emit),
            EventData::NoteOn(note) => {
                let velocity = unsigned(note.velocity, 16) << 16;
                send(NOTE_ON, note.channel, note.key, 0, velocity);
            }
            EventData::NoteOff(note) => {
                let velocity = unsigned(note.velocity, 16) << 16;
                send(NOTE_OFF, note.channel, note.key, 0, velocity);
            }
            EventData::Choke(note) => send(NOTE_OFF, note.channel, note.key, 0, 0),
            EventData::Expression(expression) => {
                let (channel, key) = (expression.channel, expression.key);
                let value = unsigned(expression.value, 32);
                match expression.kind {
                    ExpressionKind::Pressure => send(POLY_PRESSURE, channel, key, 0, value),
                    ExpressionKind::Tuning => {
                        let bend = (expression.value / PER_NOTE_BEND_SEMITONES).clamp(-1.0, 1.0);
                        let value = unsigned((bend + 1.0) / 2.0, 32);
                        send(PER_NOTE_PITCH_BEND, channel, key, 0, value);
                    }
                    kind => {
                        let Some((number, _)) = PER_NOTE_EXPRESSIONS
                            .into_iter()
                            .find(|&(_, expression)| expression == kind)
                        else {
                            return false;
                        };
                        send(REGISTERED_PER_NOTE, channel, key, number, value);
                    }
                }
            }
            EventData::Midi(bytes) => return self.midi(bytes, emit),
            EventData::NoteParameter(_)
            | EventData::Chord(_)
            | EventData::Scale { .. }
            | EventData::Articulation { .. } => return false,
        }
        true
    }

    fn midi(&mut self, bytes: [u8; 3], mut emit: impl FnMut([u32; 4])) -> bool {
        let [status, first, second] = bytes;
        if status >= 0xF0 {
            if midi_length(status).is_none() {
                return false;
            }
            let word = u32::from(SYSTEM) << 28
                | u32::from(status) << 16
                | u32::from(first) << 8
                | u32::from(second);
            emit([word, 0, 0, 0]);
            return true;
        }
        let channel = status & 0xF;
        let mut send = |opcode: u8, index: u8, extra: u8, value: u32| {
            emit([voice(opcode, channel, index, extra), value, 0, 0]);
        };
        let seven = |value: u8| scale_up(u32::from(value), 7, 32);
        let velocity = |value: u8| scale_up(u32::from(value), 7, 16) << 16;
        let state = &mut self.channels[usize::from(channel)];
        match status & 0xF0 {
            0x80 => send(NOTE_OFF, first, 0, velocity(second)),
            // A MIDI 1.0 note on of velocity 0 is a note off of velocity 64.
            0x90 if second == 0 => send(NOTE_OFF, first, 0, velocity(64)),
            0x90 => send(NOTE_ON, first, 0, velocity(second)),
            0xA0 => send(POLY_PRESSURE, first, 0, seven(second)),
            0xB0 => match first {
                BANK_SELECT => state.bank = Some((second, state.bank.map_or(0, |bank| bank.1))),
                BANK_SELECT_FINE => {
                    state.bank = Some((state.bank.map_or(0, |bank| bank.0), second));
                }
                REGISTERED_BANK | ASSIGNABLE_BANK | REGISTERED_INDEX | ASSIGNABLE_INDEX => {
                    let assignable = matches!(first, ASSIGNABLE_BANK | ASSIGNABLE_INDEX);
                    // A selection of the other kind starts over; one of the same kind keeps the
                    // half it does not give.
                    let (mut bank, mut index) = match state.selection {
                        Some((kind, bank, index)) if kind == assignable => (bank, index),
                        _ => (None, None),
                    };
                    if matches!(first, REGISTERED_BANK | ASSIGNABLE_BANK) {
                        bank = Some(second);
                    } else {
                        index = Some(second);
                    }
                    state.selection = match (bank, index) {
                        (Some(NULL_SELECTION), Some(NULL_SELECTION)) => None,
                        _ => Some((assignable, bank, index)),
                    };
                    state.data_entry = 0;
                }
                DATA_ENTRY | DATA_ENTRY_FINE => match state.selection {
                    Some((assignable, Some(bank), Some(index))) => {
                        // Each data entry gives the whole value, a coarse one with the fine part 0
                        // so that a sender that gives only the coarse one is heard, and a fine one
                        // with the last coarse one.
                        let (coarse, fine) = if first == DATA_ENTRY {
                            state.data_entry = second;
                            (second, 0)
                        } else {
                            (state.data_entry, second)
                        };
                        let value = u32::from(coarse) << 7 | u32::from(fine);
                        let opcode = if assignable { ASSIGNABLE } else { REGISTERED };
                        send(opcode, bank, index, scale_up(value, 14, 32));
                    }
                    _ => send(CONTROL_CHANGE, first, 0, seven(second)),
                },
                _ => send(CONTROL_CHANGE, first, 0, seven(second)),
            },
            0xC0 => {
                let (flags, (coarse, fine)) = match state.bank {
                    Some(bank) => (BANK_VALID, bank),
                    None => (0, (0, 0)),
                };
                let value = u32::from(first) << 24 | u32::from(coarse) << 8 | u32::from(fine);
                send(PROGRAM_CHANGE, 0, flags, value);
            }
            0xD0 => send(CHANNEL_PRESSURE, 0, 0, seven(first)),
            _ => {
                let bend = u32::from(first) | u32::from(second) << 7;
                send(PITCH_BEND, 0, 0, scale_up(bend, 14, 32));
            }
        }
        true
    }
}

/// Gives `emit` a system exclusive message, its F0 and F7 included, as 64-bit data packets on
/// group 0 of up to six bytes each.
fn sysex(bytes: &[u8], mut emit: impl FnMut([u32; 4])) {
    let body = bytes
        .get(1..bytes.len().saturating_sub(1))
        .unwrap_or_default();
    let packets = body.len().div_ceil(SYSEX_PACKET_BYTES).max(1);
    for (packet, chunk) in (0..packets).zip(body.chunks(SYSEX_PACKET_BYTES).chain([&[][..]])) {
        let kind = match (packet, packets - 1) {
            (0, 0) => SYSEX_COMPLETE,
            (0, _) => SYSEX_START,
            (packet, last) if packet == last => SYSEX_END,
            _ => SYSEX_CONTINUE,
        };
        let mut data = [0u8; 8];
        data[0] = DATA64 << 4;
        data[1] = kind << 4 | chunk.len() as u8;
        data[2..2 + chunk.len()].copy_from_slice(chunk);
        let [a, b, c, d, e, f, g, h] = data;
        emit([
            u32::from_be_bytes([a, b, c, d]),
            u32::from_be_bytes([e, f, g, h]),
            0,
            0,
        ]);
    }
}

/// A MIDI 2.0 note off of velocity 0 on `group`, `channel` and `key`.
pub(super) fn note_off(group: u8, channel: u8, key: u8) -> [u32; 4] {
    let word = voice(NOTE_OFF, channel, key, 0) | u32::from(group & 0xF) << 24;
    [word, 0, 0, 0]
}

/// A MIDI 2.0 control change of value 0 on `group` and `channel`: a pedal's release.
pub(super) fn release_controller(group: u8, channel: u8, controller: u8) -> [u32; 4] {
    let word = voice(CONTROL_CHANGE, channel, controller, 0) | u32::from(group & 0xF) << 24;
    [word, 0, 0, 0]
}

/// The group of a channel voice packet, and the MIDI 1.0 message it is when it is a note on or
/// off or a control change: what it does to the notes and pedals held. A MIDI 2.0 note on of
/// velocity 0 is a note on.
pub(super) fn held_change(words: &[u32; 4]) -> Option<(u8, Message)> {
    let (channel, first, data) = (status(words) & 0xF, byte(words, 2), words[1]);
    let message = match message_type(words) {
        MIDI1 => super::Event::midi(0, [status(words), first, byte(words, 3)]).message()?,
        MIDI2 => match status(words) >> 4 {
            NOTE_ON => Message::NoteOn {
                channel,
                key: first,
                velocity: ((data >> 25) as u8).max(1),
            },
            NOTE_OFF => Message::NoteOff {
                channel,
                key: first,
                velocity: (data >> 25) as u8,
            },
            CONTROL_CHANGE => Message::ControlChange {
                channel,
                controller: first,
                value: (data >> 25) as u8,
            },
            _ => return None,
        },
        _ => return None,
    };
    Some((ump_group(words), message))
}

#[cfg(test)]
mod tests;
