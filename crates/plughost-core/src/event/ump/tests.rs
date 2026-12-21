use super::*;
use crate::{Event, Events};

/// A MIDI 2.0 channel voice message on group 0.
fn midi2(opcode: u8, channel: u8, index: u8, extra: u8, data: u32) -> [u32; 4] {
    [voice(opcode, channel, index, extra), data, 0, 0]
}

fn messages(words: [u32; 4]) -> Option<Vec<[u8; 3]>> {
    let mut messages = Vec::new();
    to_midi1(&words, |message| match message {
        Midi1::Message(bytes) => messages.push(bytes),
        Midi1::SysEx(bytes) => panic!("system exclusive {bytes:02X?}"),
    })
    .then_some(messages)
}

fn packets(translator: &mut ToMidi2, data: EventData<'_>) -> Vec<[u32; 4]> {
    let mut packets = Vec::new();
    assert!(translator.translate(&data, |words| packets.push(words)));
    packets
}

fn valid(words: [u32; 4]) -> bool {
    Event::new(0, EventData::Ump(words)).is_valid()
}

#[test]
fn scaling_up_keeps_the_ends_and_the_center() {
    // The specification's examples of min-center-max scaling.
    for (value, from, to, scaled) in [
        (0, 7, 16, 0),
        (64, 7, 16, 0x8000),
        (127, 7, 16, 0xFFFF),
        (0, 7, 32, 0),
        (64, 7, 32, 0x8000_0000),
        (127, 7, 32, u32::MAX),
        (0x2000, 14, 32, 0x8000_0000),
        (0x3FFF, 14, 32, u32::MAX),
    ] {
        assert_eq!(scale_up(value, from, to), scaled, "{value} {from} {to}");
    }
    // Up and down again gives the value back.
    for value in 0..128 {
        assert_eq!(scale_up(value, 7, 32) >> 25, value);
        assert_eq!(scale_up(value, 7, 16) >> 9, value);
    }
    for value in (0..0x4000).step_by(7) {
        assert_eq!(scale_up(value, 14, 32) >> 18, value);
    }
}

#[test]
fn midi_1_0_goes_up_and_back_down_unchanged() {
    let mut translator = ToMidi2::default();
    for bytes in [
        [0x91, 60, 100],
        [0x81, 60, 30],
        [0xA2, 61, 127],
        [0xB3, 7, 64],
        [0xC4, 5, 0],
        [0xD5, 90, 0],
        [0xE6, 0x7F, 0x7F],
        [0xE6, 0x00, 0x40],
        [0xF8, 0, 0],
        [0xF2, 3, 4],
    ] {
        let up = packets(&mut translator, EventData::Midi(bytes));
        assert_eq!(up.len(), 1, "{bytes:02X?}");
        assert!(valid(up[0]), "{bytes:02X?}");
        assert_eq!(messages(up[0]), Some(vec![bytes]), "{bytes:02X?}");
    }
}

#[test]
fn a_midi_1_0_note_on_of_velocity_0_is_a_note_off_and_a_midi_2_0_one_is_not() {
    let mut translator = ToMidi2::default();
    let up = packets(&mut translator, EventData::Midi([0x90, 60, 0]));
    assert_eq!(up, [midi2(NOTE_OFF, 0, 60, 0, 0x8000 << 16)]);
    let on = midi2(NOTE_ON, 0, 60, 0, 0x0100 << 16);
    assert_eq!(messages(on), Some(vec![[0x90, 60, 1]]));
}

#[test]
fn registered_controllers_join_their_selection_and_data_entry() {
    let mut translator = ToMidi2::default();
    for bytes in [[0xB0, 101, 0], [0xB0, 100, 0]] {
        assert!(packets(&mut translator, EventData::Midi(bytes)).is_empty());
    }
    // A coarse data entry is heard alone, and a fine one completes it.
    let coarse = packets(&mut translator, EventData::Midi([0xB0, 6, 12]));
    assert_eq!(
        coarse,
        [midi2(REGISTERED, 0, 0, 0, scale_up(12 << 7, 14, 32))]
    );
    let fine = packets(&mut translator, EventData::Midi([0xB0, 38, 50]));
    let value = scale_up(12 << 7 | 50, 14, 32);
    assert_eq!(fine, [midi2(REGISTERED, 0, 0, 0, value)]);
    assert_eq!(
        messages(fine[0]),
        Some(vec![
            [0xB0, 101, 0],
            [0xB0, 100, 0],
            [0xB0, 6, 12],
            [0xB0, 38, 50]
        ])
    );
    // Data increment and decrement stay control changes while a controller is selected.
    for controller in [96, 97] {
        let step = packets(&mut translator, EventData::Midi([0xB0, controller, 0]));
        assert_eq!(step, [midi2(CONTROL_CHANGE, 0, controller, 0, 0)]);
    }
    // An assignable controller on another channel keeps its own selection.
    for bytes in [[0xB1, 99, 3], [0xB1, 98, 9]] {
        assert!(packets(&mut translator, EventData::Midi(bytes)).is_empty());
    }
    let assignable = packets(&mut translator, EventData::Midi([0xB1, 6, 127]));
    assert_eq!(
        assignable,
        [midi2(ASSIGNABLE, 1, 3, 9, scale_up(127 << 7, 14, 32))]
    );
    // The index may come before the bank, and a new selection does not take the last one's
    // coarse data entry.
    for bytes in [[0xB2, 100, 1], [0xB2, 101, 0]] {
        assert!(packets(&mut translator, EventData::Midi(bytes)).is_empty());
    }
    let reversed = packets(&mut translator, EventData::Midi([0xB2, 6, 12]));
    assert_eq!(
        reversed,
        [midi2(REGISTERED, 2, 0, 1, scale_up(12 << 7, 14, 32))]
    );
    assert!(packets(&mut translator, EventData::Midi([0xB2, 100, 2])).is_empty());
    let fine_only = packets(&mut translator, EventData::Midi([0xB2, 38, 5]));
    assert_eq!(fine_only, [midi2(REGISTERED, 2, 0, 2, scale_up(5, 14, 32))]);
    // The null selection ends it, and data entry is a controller again.
    for bytes in [[0xB0, 101, 127], [0xB0, 100, 127]] {
        assert!(packets(&mut translator, EventData::Midi(bytes)).is_empty());
    }
    let plain = packets(&mut translator, EventData::Midi([0xB0, 6, 12]));
    assert_eq!(plain, [midi2(CONTROL_CHANGE, 0, 6, 0, scale_up(12, 7, 32))]);
    translator.clear();
    let cleared = packets(&mut translator, EventData::Midi([0xB1, 6, 1]));
    assert_eq!(
        cleared,
        [midi2(CONTROL_CHANGE, 1, 6, 0, scale_up(1, 7, 32))]
    );
}

#[test]
fn bank_select_joins_the_program_change_after_it() {
    let mut translator = ToMidi2::default();
    let without = packets(&mut translator, EventData::Midi([0xC2, 5, 0]));
    assert_eq!(without, [midi2(PROGRAM_CHANGE, 2, 0, 0, 5 << 24)]);
    assert_eq!(messages(without[0]), Some(vec![[0xC2, 5, 0]]));
    for bytes in [[0xB2, 0, 1], [0xB2, 32, 2]] {
        assert!(packets(&mut translator, EventData::Midi(bytes)).is_empty());
    }
    let with = packets(&mut translator, EventData::Midi([0xC2, 5, 0]));
    let program = midi2(PROGRAM_CHANGE, 2, 0, BANK_VALID, 5 << 24 | 1 << 8 | 2);
    assert_eq!(with, [program]);
    assert!(valid(program));
    assert_eq!(
        messages(program),
        Some(vec![[0xB2, 0, 1], [0xB2, 32, 2], [0xC2, 5, 0]])
    );
}

#[test]
fn notes_and_expressions_keep_their_precision_in_midi_2_0() {
    let mut translator = ToMidi2::default();
    let on = packets(
        &mut translator,
        EventData::NoteOn(Note::new(3, 64, 0.5).with_id(4)),
    );
    assert_eq!(on, [midi2(NOTE_ON, 3, 64, 0, 0x8000 << 16)]);
    assert_eq!(
        to_note_event(&on[0]),
        Some(EventData::NoteOn(Note::new(3, 64, 32768.0 / 65535.0)))
    );
    // A note on of velocity 0 is still a note on, and no note on is quieter than MIDI 1.0's
    // velocity 1, which a plugin reading 7 bits still takes as a note on; a note off keeps 0.
    for velocity in [0, 1, 0x0200] {
        let quiet = midi2(NOTE_ON, 3, 64, 0, velocity << 16);
        assert_eq!(
            to_note_event(&quiet),
            Some(EventData::NoteOn(Note::new(3, 64, 1.0 / 127.0)))
        );
    }
    let louder = midi2(NOTE_ON, 3, 64, 0, 0x0300 << 16);
    assert_eq!(
        to_note_event(&louder),
        Some(EventData::NoteOn(Note::new(3, 64, 768.0 / 65535.0)))
    );
    let off = midi2(NOTE_OFF, 3, 64, 0, 0);
    assert_eq!(
        to_note_event(&off),
        Some(EventData::NoteOff(Note::new(3, 64, 0.0)))
    );
    let choke = packets(&mut translator, EventData::Choke(Note::new(3, 64, 0.9)));
    assert_eq!(choke, [midi2(NOTE_OFF, 3, 64, 0, 0)]);
    for (kind, value) in [
        (ExpressionKind::Pressure, 0.25),
        (ExpressionKind::Tuning, -12.0),
        (ExpressionKind::Brightness, 1.0),
        (ExpressionKind::Pan, 0.0),
        (ExpressionKind::Expression, 0.75),
    ] {
        let expression = NoteExpression::new(1, 60, kind, value);
        let up = packets(&mut translator, EventData::Expression(expression));
        assert!(valid(up[0]), "{kind:?}");
        let Some(EventData::Expression(back)) = to_note_event(&up[0]) else {
            panic!("{kind:?}");
        };
        assert_eq!((back.channel, back.key, back.kind), (1, 60, kind));
        assert!((back.value - value).abs() < 1e-6, "{kind:?} {}", back.value);
    }
    for kind in [ExpressionKind::Volume, ExpressionKind::Vibrato] {
        let expression = NoteExpression::new(1, 60, kind, 0.5);
        assert!(!translator.translate(&EventData::Expression(expression), |_| {}));
    }
}

#[test]
fn midi_2_0_goes_down_to_midi_1_0_by_its_high_bits() {
    for (words, bytes) in [
        (midi2(CONTROL_CHANGE, 4, 1, 0, 0xFFFF_FFFF), [0xB4, 1, 127]),
        (midi2(CHANNEL_PRESSURE, 4, 0, 0, 0x8000_0000), [0xD4, 64, 0]),
        (midi2(PITCH_BEND, 4, 0, 0, 0x8000_0000), [0xE4, 0, 0x40]),
        (midi2(POLY_PRESSURE, 4, 9, 0, 0x0200_0000), [0xA4, 9, 1]),
    ] {
        assert_eq!(messages(words), Some(vec![bytes]), "{bytes:02X?}");
        assert_eq!(EventData::Ump(words).to_midi(), Some(bytes));
    }
    // A program change with its bank is three messages, which `to_midi` does not give.
    let program = midi2(PROGRAM_CHANGE, 0, 0, BANK_VALID, 0);
    assert_eq!(EventData::Ump(program).to_midi(), None);
    // Per-note messages and relative controllers have no MIDI 1.0 form.
    for words in [
        midi2(PER_NOTE_PITCH_BEND, 0, 60, 0, 0),
        midi2(REGISTERED_PER_NOTE, 0, 60, 74, 0),
        midi2(RELATIVE_REGISTERED, 0, 0, 0, 0),
        midi2(PER_NOTE_MANAGEMENT, 0, 60, 0, 0),
    ] {
        assert!(valid(words));
        assert_eq!(messages(words), None);
    }
}

#[test]
fn only_group_0_goes_down() {
    let mut words = midi2(NOTE_ON, 0, 60, 0, 0xFFFF << 16);
    words[0] |= 5 << 24;
    assert!(valid(words));
    assert_eq!(ump_group(&words), 5);
    assert_eq!(messages(words), None);
    assert_eq!(to_note_event(&words), None);
    assert_eq!(EventData::Ump(words).to_midi(), None);
}

#[test]
fn system_exclusive_data_goes_in_packets_of_six_bytes() {
    let mut translator = ToMidi2::default();
    let short = [0xF0, 1, 2, 3, 0xF7];
    let packet = packets(&mut translator, EventData::SysEx(&short));
    assert_eq!(packet, [[0x3003_0102, 0x0300_0000, 0, 0]]);
    let mut back = Vec::new();
    assert!(to_midi1(&packet[0], |message| {
        if let Midi1::SysEx(bytes) = message {
            back.extend_from_slice(bytes);
        }
    }));
    assert_eq!(back, short);
    let long: Vec<u8> = [0xF0].into_iter().chain(0..13).chain([0xF7]).collect();
    let split = packets(&mut translator, EventData::SysEx(&long));
    let statuses: Vec<u32> = split.iter().map(|words| words[0] >> 16 & 0xFF).collect();
    assert_eq!(statuses, [0x16, 0x26, 0x31]);
    assert!(split.iter().all(|&words| valid(words)));
    // A message split over packets has no MIDI 1.0 form packet by packet.
    assert_eq!(messages(split[0]), None);
    let empty = packets(&mut translator, EventData::SysEx(&[0xF0, 0xF7]));
    assert_eq!(empty, [[0x3000_0000, 0, 0, 0]]);
}

#[test]
fn events_carry_the_packets_of_their_kinds_and_lengths() {
    for words in [
        [0x10F8_0000, 0, 0, 0],
        [0x2390_3C64, 0, 0, 0],
        [0x5000_0000, 1, 2, 3],
        [0xD010_0000, 1, 2, 3],
    ] {
        assert!(valid(words), "{words:08X?}");
    }
    for words in [
        // Utility and stream messages, and a reserved message type.
        [0x0010_0000, 0, 0, 0],
        [0xF000_0000, 0, 0, 0],
        [0x6000_0000, 0, 0, 0],
        // A word past the packet's length.
        [0x2390_3C64, 1, 0, 0],
        // System messages events do not carry, and a MIDI 1.0 message with a high data bit.
        [0x10F6_0000, 0, 0, 0],
        [0x2390_BC64, 0, 0, 0],
        // A key and a program with the high bit.
        [voice(NOTE_ON, 0, 0x80, 0), 0, 0, 0],
        [voice(PROGRAM_CHANGE, 0, 0, 0), 0x8000_0000, 0, 0],
        // A reserved opcode, and seven system exclusive bytes.
        [voice(0x7, 0, 0, 0), 0, 0, 0],
        [0x3007_0000, 0, 0, 0],
    ] {
        assert!(!valid(words), "{words:08X?}");
    }
    assert_eq!(ump_words(0x2000_0000), 1);
    assert_eq!(ump_words(0x4000_0000), 2);
    assert_eq!(ump_words(0x5000_0000), 4);
    let events = Events::from_iter([Event::new(3, EventData::Ump([0x5000_0000, 1, 2, 3]))]);
    assert_eq!(
        events.get(0).map(|event| event.data),
        Some(EventData::Ump([0x5000_0000, 1, 2, 3]))
    );
}
