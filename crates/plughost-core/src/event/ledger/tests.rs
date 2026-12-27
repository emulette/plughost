use super::*;

fn midi(offset: usize, bytes: [u8; 3]) -> Event<'static> {
    Event::new(offset, EventData::Midi(bytes))
}

fn collect(events: &Events) -> Vec<(usize, usize, EventData<'_>)> {
    events
        .iter()
        .map(|event| (event.offset, event.port, event.data))
        .collect()
}

#[test]
fn a_key_pressed_twice_ends_twice_and_pedals_are_released() {
    let mut ledger = NoteLedger::new();
    ledger.record(&midi(0, [0x90, 60, 100]));
    ledger.record(&midi(1, [0x90, 60, 90]));
    ledger.record(&Event::new(2, EventData::NoteOn(Note::new(1, 62, 0.5).with_id(7))).on_port(1));
    ledger.record(&midi(3, [0xB0, 64, 127]));
    ledger.record(&midi(4, [0xB2, 66, 100]));
    // A pedal pressed again owes no second release.
    ledger.record(&midi(5, [0xB0, 64, 90]));
    assert_eq!(ledger.owed(), 5);

    let mut into = Events::for_block();
    assert_eq!(ledger.releases(9, &mut into), 0);
    assert_eq!(
        collect(&into),
        [
            (9, 0, EventData::Midi([0x80, 60, 0])),
            (9, 0, EventData::Midi([0x80, 60, 0])),
            (9, 0, EventData::Midi([0xB0, 64, 0])),
            (9, 0, EventData::Midi([0xB2, 66, 0])),
            (9, 1, EventData::NoteOff(Note::new(1, 62, 0.0))),
        ]
    );
}

#[test]
fn note_offs_end_one_press_and_all_notes_off_ends_the_channel() {
    let mut ledger = NoteLedger::new();
    ledger.record(&midi(0, [0x90, 60, 100]));
    ledger.record(&midi(0, [0x90, 60, 100]));
    ledger.record(&midi(0, [0x90, 61, 100]));
    ledger.record(&midi(0, [0x91, 62, 100]));
    // A note on with velocity 0 is a note off.
    ledger.record(&midi(1, [0x90, 60, 0]));
    assert_eq!(ledger.owed(), 3);
    ledger.record(&midi(2, [0xB0, 123, 0]));
    assert_eq!(ledger.owed(), 1);
    ledger.record(&Event::new(3, EventData::NoteOff(Note::new(1, 62, 0.0))));
    assert!(ledger.is_empty());
}

#[test]
fn a_choke_ends_its_note_and_keeps_the_room_of_a_release() {
    let mut ledger = NoteLedger::new();
    let on = Event::new(0, EventData::NoteOn(Note::new(1, 62, 0.5).with_id(7)));
    let choke = Event::new(1, EventData::Choke(Note::new(1, 62, 0.0).with_id(7)));
    let mut into = Events::for_block();
    assert!(ledger.admit(on, &mut into, 2));
    // The room left is the note's release, which a choke may take.
    assert!(ledger.admit(choke, &mut into, 2));
    assert!(ledger.is_empty());
}

#[test]
fn a_full_room_keeps_its_places_for_the_releases_owed() {
    let mut ledger = NoteLedger::new();
    let mut into = Events::for_block();
    let limit = 3;
    assert!(ledger.admit(midi(0, [0x90, 60, 100]), &mut into, limit));
    // Two places left, one of them owed: a note on needs two.
    assert!(!ledger.admit(midi(0, [0x90, 61, 100]), &mut into, limit));
    assert!(ledger.admit(midi(0, [0xC0, 3, 0]), &mut into, limit));
    // One place left, owed to the held note.
    assert!(!ledger.admit(midi(0, [0xC0, 4, 0]), &mut into, limit));
    assert!(!ledger.admit(midi(0, [0x80, 61, 0]), &mut into, limit));
    assert!(ledger.admit(midi(1, [0x80, 60, 0]), &mut into, limit));
    assert!(ledger.is_empty());
    assert_eq!(into.len(), 3);
}

#[test]
fn releases_keep_the_ledger_and_absorb_adds_another() {
    let mut first = NoteLedger::new();
    first.record(&midi(0, [0x90, 60, 100]));
    first.record(&midi(0, [0xB0, 64, 127]));
    let mut second = NoteLedger::new();
    second.record(&midi(0, [0x90, 60, 100]));
    second.record(&midi(0, [0x90, 61, 100]).on_port(3));
    second.record(&midi(0, [0xB0, 64, 127]));
    let mut into = Events::for_block();
    assert_eq!(first.releases(0, &mut into), 0);
    assert_eq!((into.len(), first.owed()), (2, 2));
    first.absorb(&mut second);
    assert!(second.is_empty());
    // The pedal held in both owes one release.
    assert_eq!(first.owed(), 4);
    let mut into = Events::for_block();
    first.releases(0, &mut into);
    assert_eq!(
        collect(&into),
        [
            (0, 0, EventData::Midi([0x80, 60, 0])),
            (0, 0, EventData::Midi([0x80, 60, 0])),
            (0, 0, EventData::Midi([0xB0, 64, 0])),
            (0, 3, EventData::Midi([0x80, 61, 0])),
        ]
    );
}

#[test]
fn packets_hold_notes_on_their_group_and_release_them_there() {
    let mut ledger = NoteLedger::new();
    // A MIDI 2.0 note on of velocity 0 on group 0, held as a MIDI note.
    ledger.record(&Event::new(0, EventData::Ump([0x4090_3C00, 0, 0, 0])));
    // A MIDI 1.0 note on in a packet on group 2, pressed twice and held once.
    ledger.record(&Event::new(0, EventData::Ump([0x2291_4064, 0, 0, 0])));
    ledger.record(&Event::new(0, EventData::Ump([0x2291_4064, 0, 0, 0])));
    // Sustain on group 2.
    ledger.record(&Event::new(
        0,
        EventData::Ump([0x42B1_4000, u32::MAX, 0, 0]),
    ));
    assert_eq!(ledger.owed(), 3);
    let mut into = Events::for_block();
    assert_eq!(ledger.releases(5, &mut into), 0);
    assert_eq!(
        collect(&into),
        [
            (5, 0, EventData::Midi([0x80, 60, 0])),
            (5, 0, EventData::Ump([0x4281_4000, 0, 0, 0])),
            (5, 0, EventData::Ump([0x42B1_4000, 0, 0, 0])),
        ]
    );
    // A note off on another group ends nothing; one on the group ends its note, and all notes
    // off on group 0 the MIDI note.
    ledger.record(&Event::new(0, EventData::Ump([0x4381_4000, 0, 0, 0])));
    assert_eq!(ledger.owed(), 3);
    ledger.record(&Event::new(0, EventData::Ump([0x4281_4000, 0, 0, 0])));
    ledger.record(&Event::new(0, EventData::Ump([0x40B0_7B00, 0, 0, 0])));
    assert_eq!(ledger.owed(), 1);
    // A packet of a key past 127, which no validated event has, holds nothing.
    ledger.record(&Event::new(
        0,
        EventData::Ump([0x4190_C800, u32::MAX, 0, 0]),
    ));
    ledger.record(&Event::new(
        0,
        EventData::Ump([0x4090_C800, u32::MAX, 0, 0]),
    ));
    assert_eq!(ledger.owed(), 1);
    let mut other = NoteLedger::new();
    other.absorb(&mut ledger);
    assert_eq!(other.owed(), 1);
}

#[test]
fn a_wildcard_release_keeps_its_place_and_only_clears_matching_keys() {
    let mut ledger = NoteLedger::new();
    for (channel, key) in [(0, 60), (0, 60), (1, 60), (1, 61), (2, 62)] {
        ledger.record(&Event::new(
            0,
            EventData::NoteOn(Note::new(channel, key, 1.0)),
        ));
    }
    let mut into = Events::for_block();
    for (channel, key, remaining) in [
        (Note::ANY, 60, 2),
        (1, Note::ANY, 1),
        (Note::ANY, Note::ANY, 0),
    ] {
        let release = Event::new(0, EventData::Choke(Note::new(channel, key, 0.0)));
        let limit = into.len() + ledger.owed();
        assert!(ledger.admit(release, &mut into, limit));
        assert_eq!(ledger.owed(), remaining);
    }
}

#[test]
fn a_release_by_id_alone_keeps_its_place_on_the_right_port() {
    let mut ledger = NoteLedger::new();
    let mut into = Events::for_block();
    let on = |id, port| {
        Event::new(0, EventData::NoteOn(Note::new(1, 60, 0.8).with_id(id))).on_port(port)
    };
    let release = |id, channel| {
        Event::new(
            0,
            EventData::NoteOff(Note::new(channel, Note::ANY, 0.0).with_id(id)),
        )
    };
    ledger.record(&on(4, 1));
    ledger.record(&on(4, 0));
    ledger.record(&on(5, 0));
    assert!(!ledger.admit(release(4, 2), &mut into, 3));
    assert!(ledger.admit(release(4, Note::ANY), &mut into, 3));
    assert!(!ledger.admit(release(4, Note::ANY), &mut into, 3));
    assert!(ledger.admit(release(5, 1), &mut into, 3));
    assert_eq!(ledger.owed(), 1);
    let mut another = NoteLedger::new();
    another.record(&midi(0, [0x90, 60, 90]));
    another.absorb(&mut ledger);
    assert!(another.admit(release(4, Note::ANY).on_port(1), &mut into, 4));
    assert_eq!(another.owed(), 1);
    assert!(ledger.is_empty());
}

#[test]
fn old_ids_cannot_release_a_new_note_on_the_same_key() {
    let mut ledger = NoteLedger::new();
    let on = |id| Event::new(0, EventData::NoteOn(Note::new(1, 60, 0.8).with_id(id)));
    let release = |id| {
        Event::new(
            0,
            EventData::Choke(Note::new(Note::ANY, Note::ANY, 0.0).with_id(id)),
        )
    };
    for end in [
        midi(0, [0xB1, 123, 0]),
        midi(0, [0x81, 60, 0]),
        Event::new(0, EventData::NoteOff(Note::new(1, 60, 0.0).with_id(7))),
        Event::new(0, EventData::Choke(Note::new(1, Note::ANY, 0.0))),
    ] {
        ledger.record(&on(7));
        ledger.record(&end);
        ledger.record(&on(8));
        ledger.record(&release(7));
        assert_eq!(ledger.owed(), 1);
        ledger.record(&release(8));
        assert!(ledger.is_empty());
    }
}
