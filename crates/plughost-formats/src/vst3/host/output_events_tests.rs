use super::*;
use vst3::Steinberg::Vst::{Event__type0, NoteExpressionValueEvent, NoteOffEvent, NoteOnEvent};

fn native(kind: u32, body: Event__type0) -> Event {
    Event {
        busIndex: 0,
        sampleOffset: 0,
        ppqPosition: 0.0,
        flags: 0,
        r#type: kind as u16,
        __field0: body,
    }
}

fn note_on(pitch: i16, id: i32, tuning: f32) -> Event {
    native(
        NOTE_ON,
        Event__type0 {
            noteOn: NoteOnEvent {
                channel: 0,
                pitch,
                tuning,
                velocity: 0.5,
                length: 0,
                noteId: id,
            },
        },
    )
}

fn note_off(pitch: i16, id: i32) -> Event {
    native(
        NOTE_OFF,
        Event__type0 {
            noteOff: NoteOffEvent {
                channel: 0,
                pitch,
                velocity: 0.0,
                noteId: id,
                tuning: 0.0,
            },
        },
    )
}

/// Five octaves up for the note with `id`.
fn tuning(id: i32) -> Event {
    native(
        NOTE_EXPRESSION_VALUE,
        Event__type0 {
            noteExpressionValue: NoteExpressionValueEvent {
                typeId: note_expression::type_id(ExpressionKind::Tuning).unwrap(),
                noteId: id,
                value: 0.75,
            },
        },
    )
}

/// What the plugin's `events` become in one block, and how many had no portable form.
fn block(list: &OutputEventList, events: &[Event]) -> (Events, u64) {
    for event in events {
        let mut event = *event;
        // SAFETY: `event` is a local.
        assert_eq!(unsafe { list.addEvent(&mut event) }, kResultOk);
    }
    let mut taken = Events::for_block();
    list.take(&mut taken, 1);
    (taken, list.take_unconvertible())
}

fn data(events: &Events) -> Vec<EventData<'_>> {
    events.iter().map(|event| event.data).collect()
}

fn five_octaves_up(key: u8, id: Option<u32>) -> EventData<'static> {
    let mut expression = NoteExpression::new(0, key, ExpressionKind::Tuning, 60.0);
    expression.id = id;
    EventData::Expression(expression)
}

#[test]
fn notes_ended_by_key_leave_room_to_follow_later_notes() {
    let list = OutputEventList::new().unwrap();
    for id in 0..MAX_BLOCK_EVENTS as i32 {
        let (_, unconvertible) = block(&list, &[note_on(60, id, 0.0), note_off(60, -1)]);
        assert_eq!(unconvertible, 0);
    }
    let (taken, unconvertible) = block(&list, &[note_on(62, 9999, 0.0), tuning(9999)]);
    assert_eq!(unconvertible, 0);
    assert_eq!(data(&taken)[1], five_octaves_up(62, Some(9999)));
}

#[test]
fn past_the_budget_new_notes_are_refused_and_releases_keep_their_room() {
    let list = OutputEventList::new().unwrap();
    let add = |event: Event| {
        let mut event = event;
        // SAFETY: `event` is a local.
        unsafe { list.addEvent(&mut event) }
    };
    assert_eq!(add(note_on(60, 5, 0.0)), kResultOk);
    // Each note on keeps a place for its note off.
    for key in 0..(MAX_BLOCK_EVENTS as i16 - 2) / 2 {
        assert_eq!(add(note_on(key % 128, -1, 0.0)), kResultOk);
    }
    assert_eq!(add(note_on(62, -1, 0.0)), kResultFalse);
    // A refused note's expression has no note to name.
    assert_eq!(add(tuning(9999)), kResultOk);
    assert_eq!(add(note_off(60, 5)), kResultOk);
    assert!(list.output.claim_as_host().sounding.notes.is_empty());
    assert!(list.output.claim_as_host().sounding.used.is_empty());
    let mut taken = Events::for_block();
    list.take(&mut taken, 1);
    assert_eq!(taken.len(), MAX_BLOCK_EVENTS / 2 + 1);
    assert_eq!(
        taken.iter().next_back().unwrap().data,
        EventData::NoteOff(Note::new(0, 60, 0.0).with_id(5))
    );
    assert_eq!(list.take_refused(), 1);
    assert_eq!(list.take_unconvertible(), 1);
}

#[test]
fn an_event_added_while_the_host_takes_the_block_is_refused_without_waiting() {
    let list = OutputEventList::new().unwrap();
    {
        let _host = list.output.claim_as_host();
        let mut event = note_on(60, -1, 0.0);
        // SAFETY: `event` is a local.
        assert_eq!(unsafe { list.addEvent(&mut event) }, kResultFalse);
        // SAFETY: `list` is a live list.
        assert_eq!(unsafe { list.getEventCount() }, 0);
    }
    let (taken, unconvertible) = block(&list, &[note_on(60, -1, 0.0)]);
    assert_eq!((taken.len(), unconvertible), (1, 0));
}

#[test]
fn plugin_note_ids_stay_distinct_on_the_same_key_across_blocks_and_buses() {
    let list = OutputEventList::new().unwrap();
    let (taken, lost) = block(&list, &[note_on(60, -5000, 0.0), note_on(60, -5001, 0.0)]);
    assert_eq!(lost, 0);
    let id = |event: EventData<'_>| match event {
        EventData::NoteOn(note) => note.id.unwrap(),
        _ => unreachable!(),
    };
    let ids = data(&taken);
    let (first, second) = (id(ids[0]), id(ids[1]));
    assert_ne!(first, second);
    let mut another = note_on(65, -5000, 0.0);
    another.busIndex = 1;
    let (taken, lost) = block(
        &list,
        &[
            another,
            note_on(64, first as i32, 0.0),
            tuning(-5000),
            tuning(first as i32),
        ],
    );
    assert_eq!(lost, 0);
    let notes = data(&taken);
    let third = id(notes[1]);
    assert_ne!(third, first);
    assert_ne!(third, second);
    assert_eq!(notes[2], five_octaves_up(60, Some(first)));
    assert_eq!(notes[3], five_octaves_up(64, Some(third)));
    let (taken, lost) = block(
        &list,
        &[
            note_off(60, -5001),
            tuning(-5000),
            note_off(60, -5000),
            tuning(-5000),
        ],
    );
    assert_eq!(lost, 1);
    assert_eq!(
        data(&taken),
        [
            EventData::NoteOff(Note::new(0, 60, 0.0).with_id(second)),
            five_octaves_up(60, Some(first)),
            EventData::NoteOff(Note::new(0, 60, 0.0).with_id(first)),
        ]
    );
    list.forget_notes();
    let (taken, lost) = block(
        &list,
        &[note_on(64, first as i32, 0.0), note_on(60, -1, 0.0)],
    );
    assert_eq!(lost, 0);
    assert_eq!(
        data(&taken),
        [
            EventData::NoteOn(Note::new(0, 64, 0.5).with_id(first)),
            EventData::NoteOn(Note::new(0, 60, 0.5)),
        ]
    );
}

#[test]
fn a_note_on_with_a_tuning_that_is_not_a_number_plays_untuned() {
    let list = OutputEventList::new().unwrap();
    let (taken, unconvertible) = block(&list, &[note_on(60, 3, f32::NAN)]);
    assert_eq!(unconvertible, 0);
    assert_eq!(
        data(&taken),
        [EventData::NoteOn(Note::new(0, 60, 0.5).with_id(3))]
    );
}

#[test]
fn live_notes_keep_their_tuning_and_integer_articulations() {
    use vst3::Steinberg::Vst::NoteExpressionIntValueEvent;
    let list = OutputEventList::new().unwrap();
    let mut on = note_on(60, 7, 25.0);
    on.flags = uint32(kIsLive) as u16;
    let tag = |type_id, value| {
        native(
            NOTE_EXPRESSION_INT,
            Event__type0 {
                noteExpressionIntValue: NoteExpressionIntValueEvent {
                    typeId: type_id,
                    noteId: 7,
                    value,
                },
            },
        )
    };
    let (events, rejected) = block(
        &list,
        &[
            on,
            tag(203_017, 0x2100),
            tag(204_016, 0x1001),
            tag(203_017, 0x10000),
            tag(203_024, 0),
            note_off(60, 7),
            tag(203_017, 0),
        ],
    );
    assert_eq!((events.len(), rejected), (5, 3));
    assert!(events.get(0).unwrap().live && events.get(1).unwrap().live);
    assert!(!events.get(2).unwrap().live);
    assert_eq!(
        data(&events)[2],
        EventData::Articulation {
            note_id: 7,
            end: false,
            attribute: 0x11,
            data: 0x2100
        }
    );
    assert_eq!(
        data(&events)[3],
        EventData::Articulation {
            note_id: 7,
            end: true,
            attribute: 0x10,
            data: 0x1001
        }
    );
}

#[test]
fn harmony_uses_pitch_classes_and_no_text() {
    use vst3::Steinberg::Vst::{ChordEvent, ScaleEvent};
    let list = OutputEventList::new().unwrap();
    let chord = ChordEvent {
        root: 65,
        bassNote: 45,
        mask: 0x91,
        textLen: 0,
        text: std::ptr::null(),
    };
    let scale = ScaleEvent {
        root: 60,
        mask: 0x5ab5,
        textLen: 0,
        text: std::ptr::null(),
    };
    let (events, rejected) = block(
        &list,
        &[
            native(CHORD, Event__type0 { chord }),
            native(SCALE, Event__type0 { scale }),
        ],
    );
    assert_eq!(rejected, 0);
    assert_eq!(
        data(&events),
        [
            EventData::Chord(plughost_core::Chord::new(5, 9, 0x91)),
            EventData::Scale {
                root: 0,
                mask: 0xab5
            },
        ]
    );
}
