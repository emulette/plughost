use super::*;

#[test]
fn malformed_output_events_are_rejected_before_copying_audio() {
    for events in [
        vec![Event::note_on(8, 0, 60, 100)],
        vec![Event::note_on(7, 0, 60, 100), Event::note_off(0, 0, 60, 0)],
        vec![Event::new(0, EventData::NoteOn(Note::new(0, 60, f64::NAN)))],
        vec![Event::new(0, EventData::NoteOn(Note::new(16, 60, 0.5)))],
        vec![Event::new(0, EventData::NoteOn(Note::new(0, 128, 0.5)))],
        vec![Event::new(
            0,
            EventData::NoteOn(Note::new(0, 60, 0.5).with_id(u32::MAX)),
        )],
    ] {
        let (mut owner, mut peer) = pair(SampleFormat::F32);
        let submission = owner
            .write_input::<f32>(1, 8, &[&[0.0; 8][..]; 2], &[], &Events::new())
            .unwrap();
        peer.write_output::<f32>(
            submission,
            &[&[0.25; 8][..]; 2],
            &Events::from_iter(events.clone()),
        )
        .unwrap();
        let mut audio = vec![vec![42.0; 8]; 2];
        assert!(
            owner
                .read_output::<f32>(
                    submission,
                    &mut views(&mut audio),
                    events.len(),
                    crate::MAX_EVENT_PORTS,
                    &mut Events::for_block()
                )
                .is_err(),
            "{events:?}"
        );
        assert_eq!(audio, vec![vec![42.0; 8]; 2]);
    }
}

#[test]
fn overlapping_sysex_ranges_still_share_one_block_budget() {
    let (mut owner, mut peer) = pair(SampleFormat::F32);
    let submission = owner
        .write_input::<f32>(1, 8, &[&[0.0; 8][..]; 2], &[], &Events::new())
        .unwrap();
    let mut bytes = vec![0x7D; MAX_BLOCK_SYSEX_BYTES];
    bytes[0] = 0xF0;
    bytes[MAX_BLOCK_SYSEX_BYTES - 1] = 0xF7;
    peer.write_output::<f32>(
        submission,
        &[&[0.25; 8][..]; 2],
        &Events::from_iter([Event::sysex(0, &bytes)]),
    )
    .unwrap();
    // A corrupted peer repeats the first record, reusing the same valid arena range. The
    // decoded allocation budget must count each occurrence, not only the highest arena offset.
    let start = peer.layout.output_events.slots;
    for offset in (0..EVENT_BYTES).step_by(8) {
        peer.store(start + EVENT_BYTES + offset, peer.load(start + offset));
    }
    let mut audio = vec![vec![42.0; 8]; 2];
    assert!(
        owner
            .read_output::<f32>(
                submission,
                &mut views(&mut audio),
                2,
                crate::MAX_EVENT_PORTS,
                &mut Events::for_block()
            )
            .is_err()
    );
    assert_eq!(audio, vec![vec![42.0; 8]; 2]);
}

fn descriptor(format: SampleFormat) -> Descriptor {
    Descriptor {
        generation: 9,
        config: SlotConfig {
            sample_format: format,
            max_frames: 8,
            input_channels: 2,
            output_channels: 2,
            event_slots: 0,
        },
    }
}

fn pair(format: SampleFormat) -> (SharedAudio, SharedAudio) {
    let owner = SharedAudio::new(descriptor(format)).unwrap();
    let peer = peer(&owner, owner.descriptor());
    (owner, peer)
}

fn peer(owner: &SharedAudio, descriptor: Descriptor) -> SharedAudio {
    let handle = owner.memory.handle().try_clone().unwrap();
    // SAFETY: the owner's own shared memory, for its descriptor.
    unsafe { SharedAudio::open(handle, descriptor) }.unwrap()
}

fn automation() -> Vec<AutomationEvent> {
    vec![
        crate::ParameterChange::new(u64::MAX, 0, 0.25),
        crate::ParameterChange::modulation(u64::MAX, 0, -0.75),
    ]
    .into_iter()
    .map(|change| AutomationEvent::new(1, change))
    .collect()
}

fn views<T>(channels: &mut [Vec<T>]) -> Vec<&mut [T]> {
    channels.iter_mut().map(Vec::as_mut_slice).collect()
}

#[test]
fn fixed_slots_preserve_precision_event_order_and_variable_frames() {
    let (mut owner, mut peer) = pair(SampleFormat::F64);
    let mut audio = vec![vec![0.0; 8]; 2];
    let mut returned = audio.clone();
    let mut edits = Vec::with_capacity(MAX_BLOCK_EVENTS);
    let mut notes = Events::for_block();
    let expected_edits = automation();
    let note = Note::new(15, 127, 1.0 / 3.0);
    let expression = NoteExpression::new(3, 64, ExpressionKind::Tuning, -0.1);
    let own = NoteExpression::new(0, 60, ExpressionKind::Custom(200_000), 0.25);
    let expected_notes = [
        Event::note_on(0, 0, 64, 100),
        Event::sysex(0, &[0xF0, 0x7D, 0x12, 0x34, 0xF7])
            .on_port(3)
            .with_live(true),
        Event::new(0, EventData::Chord(crate::Chord::new(5, 9, 0x91))).on_port(2),
        Event::new(
            0,
            EventData::Scale {
                root: 2,
                mask: 0xab5,
            },
        )
        .on_port(1),
        Event::new(
            0,
            EventData::Articulation {
                note_id: crate::MAX_NOTE_ID,
                end: false,
                attribute: 0x11,
                data: 0x2100,
            },
        )
        .with_live(true),
        Event::new(
            0,
            EventData::Articulation {
                note_id: 0,
                end: true,
                attribute: 0x10,
                data: 0x1001,
            },
        ),
        Event::new(0, EventData::Choke(Note::new(Note::ANY, 60, 0.0))).with_live(true),
        Event::new(0, EventData::NoteOn(note.with_id(crate::MAX_NOTE_ID))).on_port(2),
        Event::new(0, EventData::Expression(expression.with_id(0))),
        Event::new(0, EventData::Expression(expression)).on_port(15),
        Event::note_off(0, 0, 64, 32).on_port(1),
        Event::new(0, EventData::NoteOff(note)),
        Event::new(0, EventData::Choke(note)).on_port(2),
        Event::new(0, EventData::Expression(own.with_id(crate::MAX_NOTE_ID))).on_port(1),
        Event::sysex(0, &[0xF0, 0xF7]),
        // A packet of every word, whose second word would be a custom expression's type.
        Event::new(0, EventData::Ump([0x5F00_1234, u32::MAX, 0x8000_0001, 7])).on_port(4),
        Event::new(
            0,
            EventData::NoteParameter(
                crate::NoteParameter::modulation(u64::from(u32::MAX), 15, 127, -0.5)
                    .with_note_id(crate::MAX_NOTE_ID),
            ),
        ),
        Event::new(
            0,
            EventData::NoteParameter(crate::NoteParameter::value(3, 0, 60, 1.0 / 3.0)),
        )
        .on_port(1),
    ];
    let mut produced = Events::for_block();
    for (index, frames) in [8, 3, 0, 1, 8].into_iter().enumerate() {
        let input = vec![1.0 + f64::EPSILON; frames];
        let a = if frames == 0 {
            &[][..]
        } else {
            &expected_edits
        };
        let m = if frames == 0 {
            Events::new()
        } else {
            Events::from_iter(expected_notes)
        };
        let submission = owner
            .write_input::<f64>(index as u64 + 1, frames, &[&input, &input], a, &m)
            .unwrap();
        peer.read_input::<f64>(submission, &mut audio, &mut edits, &mut notes)
            .unwrap();
        assert_eq!(audio, [input.clone(), input.clone()]);
        assert_eq!(edits, a);
        assert_eq!(notes, m);
        for channel in &mut audio {
            for sample in channel {
                *sample = -*sample;
            }
        }
        // The output events are the input events in reverse, echoed back.
        let echoed: Events = notes.iter().rev().collect();
        peer.write_output::<f64>(submission, &[&audio[0], &audio[1]], &echoed)
            .unwrap();
        returned
            .iter_mut()
            .for_each(|channel| channel.resize(frames, 0.0));
        owner
            .read_output::<f64>(
                submission,
                &mut views(&mut returned),
                echoed.len(),
                crate::MAX_EVENT_PORTS,
                &mut produced,
            )
            .unwrap();
        assert_eq!(returned, audio);
        assert_eq!(produced, echoed);
    }
}

#[test]
fn each_slot_output_region_keeps_its_own_events_budget_and_ports() {
    let descriptor = Descriptor {
        generation: 3,
        config: SlotConfig {
            event_slots: 2,
            ..descriptor(SampleFormat::F32).config
        },
    };
    let mut owner = SharedAudio::new(descriptor).unwrap();
    let mut peer = peer(&owner, descriptor);
    let submission = owner
        .write_input::<f32>(1, 8, &[&[0.0; 8][..]; 2], &[], &Events::new())
        .unwrap();
    let mut flood = vec![0x7D; MAX_BLOCK_SYSEX_BYTES];
    flood[0] = 0xF0;
    flood[MAX_BLOCK_SYSEX_BYTES - 1] = 0xF7;
    let chain = Events::from_iter([Event::note_on(1, 0, 60, 100)]);
    // Each region holds a full block's system exclusive budget beside the others.
    let first = Events::from_iter([Event::sysex(2, &flood).on_port(1)]);
    let second = Events::from_iter([Event::note_off(7, 0, 61, 0), Event::sysex(7, &flood)]);
    peer.write_output::<f32>(submission, &[&[0.5; 8][..]; 2], &chain)
        .unwrap();
    peer.write_slot_events(submission, 0, &first).unwrap();
    peer.write_slot_events(submission, 1, &second).unwrap();
    assert!(
        peer.write_slot_events(submission, 2, &Events::new())
            .is_err()
    );
    let mut audio = vec![vec![0.0; 8]; 2];
    let mut events = Events::for_block();
    owner
        .read_output::<f32>(submission, &mut views(&mut audio), 1, 1, &mut events)
        .unwrap();
    assert_eq!(events, chain);
    owner
        .read_slot_events(submission, 0, 2, &mut events)
        .unwrap();
    assert_eq!(events, first);
    owner
        .read_slot_events(submission, 1, 1, &mut events)
        .unwrap();
    assert_eq!(events, second);
    // The first region names its second port, which a slot with one port does not have.
    assert!(
        owner
            .read_slot_events(submission, 0, 1, &mut events)
            .is_err()
    );
    assert!(
        owner
            .read_slot_events(submission, 2, 2, &mut events)
            .is_err()
    );
    let stale = Submission {
        generation: 4,
        ..submission
    };
    assert!(owner.read_slot_events(stale, 0, 2, &mut events).is_err());
}

#[test]
fn slot_output_regions_count_against_the_mapping_budget() {
    let config = descriptor(SampleFormat::F32).config;
    let fits = (MAX_SHARED_BYTES - config.layout().unwrap().bytes) / SLOT_EVENTS_BYTES;
    for (event_slots, valid) in [(fits, true), (fits + 1, false), (usize::MAX, false)] {
        let config = SlotConfig {
            event_slots,
            ..config
        };
        assert_eq!(config.layout().is_ok(), valid, "{event_slots}");
    }
}

#[test]
fn submissions_outside_the_generation_or_slot_bounds_are_rejected() {
    let (mut owner, mut peer) = pair(SampleFormat::F32);
    let mut audio = vec![vec![0.0; 8]; 2];
    let mut edits = Vec::with_capacity(MAX_BLOCK_EVENTS);
    let mut notes = Events::for_block();
    let submission = owner
        .write_input::<f32>(1, 1, &[&[0.25], &[0.5]], &automation(), &Events::new())
        .unwrap();
    for bad in [
        Submission {
            generation: 8,
            ..submission
        },
        Submission {
            frames: 9,
            ..submission
        },
        Submission {
            automation: usize::MAX,
            ..submission
        },
    ] {
        assert!(
            peer.read_input::<f32>(bad, &mut audio, &mut edits, &mut notes)
                .is_err()
        );
    }
    peer.read_input::<f32>(submission, &mut audio, &mut edits, &mut notes)
        .unwrap();
    peer.write_output::<f32>(submission, &[&audio[0], &audio[1]], &Events::new())
        .unwrap();
    for bad in [
        Submission {
            generation: 8,
            ..submission
        },
        Submission {
            frames: 9,
            ..submission
        },
    ] {
        assert!(
            owner
                .read_output::<f32>(
                    bad,
                    &mut views(&mut audio),
                    0,
                    crate::MAX_EVENT_PORTS,
                    &mut Events::for_block()
                )
                .is_err()
        );
    }
    owner
        .read_output::<f32>(
            submission,
            &mut views(&mut audio),
            0,
            crate::MAX_EVENT_PORTS,
            &mut Events::for_block(),
        )
        .unwrap();
    assert_eq!(audio, [vec![0.25], vec![0.5]]);
}

#[test]
fn invalid_shape_precision_and_event_budget_do_not_replace_valid_input() {
    let (mut owner, mut peer) = pair(SampleFormat::F32);
    let submission = owner
        .write_input::<f32>(1, 1, &[&[0.25], &[0.5]], &[], &Events::new())
        .unwrap();
    assert!(
        owner
            .write_input::<f64>(2, 1, &[&[1.0], &[1.0]], &[], &Events::new())
            .is_err()
    );
    assert!(
        owner
            .write_input::<f32>(2, 2, &[&[1.0], &[1.0]], &[], &Events::new())
            .is_err()
    );
    let too_many = Events::from_iter([Event::note_on(0, 0, 60, 127); MAX_BLOCK_EVENTS]);
    assert!(
        owner
            .write_input::<f32>(2, 1, &[&[1.0], &[1.0]], &automation(), &too_many)
            .is_err()
    );
    let mut audio = vec![vec![0.0; 8]; 2];
    peer.read_input::<f32>(
        submission,
        &mut audio,
        &mut Vec::new(),
        &mut Events::for_block(),
    )
    .unwrap();
    assert_eq!(audio, [vec![0.25], vec![0.5]]);
    for config in [
        SlotConfig {
            max_frames: 0,
            ..owner.descriptor.config
        },
        SlotConfig {
            input_channels: usize::MAX,
            ..owner.descriptor.config
        },
        SlotConfig {
            max_frames: i32::MAX as usize,
            ..owner.descriptor.config
        },
    ] {
        assert!(
            SharedAudio::new(Descriptor {
                generation: 1,
                config
            })
            .is_err()
        );
    }
}

#[test]
fn insufficient_scratch_is_rejected_before_dsp() {
    let (mut owner, mut peer) = pair(SampleFormat::F32);
    let submission = owner
        .write_input::<f32>(
            1,
            1,
            &[&[1.0], &[1.0]],
            &[],
            &Events::from_iter([Event::note_on(0, 0, 60, 127)]),
        )
        .unwrap();
    let mut audio = vec![vec![0.0; 8]; 2];
    let mut edits = Vec::with_capacity(MAX_BLOCK_EVENTS);
    let mut notes = Events::for_block();
    assert!(
        peer.read_input::<f32>(submission, &mut [], &mut edits, &mut notes)
            .is_err()
    );
    assert!(
        peer.read_input::<f32>(submission, &mut audio, &mut edits, &mut Events::new())
            .is_err()
    );
    peer.read_input::<f32>(submission, &mut audio, &mut edits, &mut notes)
        .unwrap();
    assert_eq!(notes, [Event::note_on(0, 0, 60, 127)]);
}

#[test]
fn anonymous_mapping_survives_peer_drop() {
    let (mut owner, mut peer) = pair(SampleFormat::F32);
    let submission = owner
        .write_input::<f32>(1, 1, &[&[0.25], &[0.5]], &[], &Events::new())
        .unwrap();
    let mut audio = vec![vec![0.0; 8]; 2];
    peer.read_input::<f32>(
        submission,
        &mut audio,
        &mut Vec::new(),
        &mut Events::for_block(),
    )
    .unwrap();
    peer.write_output::<f32>(submission, &[&audio[0], &audio[1]], &Events::new())
        .unwrap();
    drop(peer);
    owner
        .read_output::<f32>(
            submission,
            &mut views(&mut audio),
            0,
            crate::MAX_EVENT_PORTS,
            &mut Events::for_block(),
        )
        .unwrap();
    assert_eq!(audio, [vec![0.25], vec![0.5]]);
}

#[test]
fn zero_audio_input_carries_the_full_event_budget_and_preserves_float_bits() {
    let descriptor = Descriptor {
        generation: 1,
        config: SlotConfig {
            input_channels: 0,
            output_channels: 1,
            ..descriptor(SampleFormat::F32).config
        },
    };
    let mut owner = SharedAudio::new(descriptor).unwrap();
    let mut peer = peer(&owner, descriptor);
    let notes = Events::from_iter([Event::note_off(0, 0, 60, 0); MAX_BLOCK_EVENTS - 1]);
    let changes = automation();
    let submission = owner
        .write_input::<f32>(1, 2, &[], &changes[..1], &notes)
        .unwrap();
    let mut edits = Vec::with_capacity(MAX_BLOCK_EVENTS);
    let mut received = Events::for_block();
    peer.read_input::<f32>(submission, &mut [], &mut edits, &mut received)
        .unwrap();
    assert_eq!(edits, changes[..1]);
    assert_eq!(received, notes);
    let bits = [0xffc00123, 0x80000000];
    let output = bits.map(f32::from_bits);
    peer.write_output::<f32>(submission, &[&output], &Events::new())
        .unwrap();
    let mut result = vec![vec![0.0; 2]];
    owner
        .read_output::<f32>(
            submission,
            &mut views(&mut result),
            0,
            crate::MAX_EVENT_PORTS,
            &mut Events::for_block(),
        )
        .unwrap();
    assert_eq!(
        result[0]
            .iter()
            .map(|sample| sample.to_bits())
            .collect::<Vec<_>>(),
        bits
    );
}

/// A mapped file that a peer truncates kills the process that reads the mapping.
#[cfg(unix)]
#[test]
fn a_peer_cannot_shrink_the_shared_memory() {
    let (mut owner, mut peer) = pair(SampleFormat::F32);
    let handle = owner.memory.handle().try_clone().unwrap();
    assert!(std::fs::File::from(handle).set_len(0).is_err());
    let submission = owner
        .write_input::<f32>(1, 8, &[&[0.25; 8], &[0.5; 8]], &[], &Events::new())
        .unwrap();
    let mut audio = vec![vec![0.0; 8]; 2];
    peer.read_input::<f32>(
        submission,
        &mut audio,
        &mut Vec::new(),
        &mut Events::for_block(),
    )
    .unwrap();
    assert_eq!(audio, [vec![0.25; 8], vec![0.5; 8]]);
}

#[test]
fn ramp_segments_cross_as_pairs_of_records_in_the_points_budget() {
    let (mut owner, mut peer) = pair(SampleFormat::F32);
    let input = [&[0.0f32; 8][..]; 2];
    let mut audio = vec![vec![0.0; 8]; 2];
    let mut points = Vec::with_capacity(MAX_BLOCK_EVENTS);
    let mut ramps = Vec::with_capacity(MAX_BLOCK_EVENTS / 2);
    let mut events = Events::for_block();
    let expected_points = automation();
    let expected_ramps = [
        AutomationRamp::new(1, u64::MAX, 0, 7, 0.25, 1.0 / 3.0),
        AutomationRamp::new(0, 7, 5, 5, 0.5, 0.5),
    ];
    let submission = owner
        .write_ramped_input::<f32>(
            1,
            8,
            &input,
            crate::render::BlockAutomation::new(&expected_points, &expected_ramps),
            &Events::new(),
        )
        .unwrap();
    assert_eq!(submission.automation, expected_points.len() + 4);
    peer.read_ramped_input::<f32>(submission, &mut audio, &mut points, &mut ramps, &mut events)
        .unwrap();
    assert_eq!(points, expected_points);
    assert_eq!(ramps, expected_ramps);
    // A reader without room for segments refuses them.
    assert!(
        peer.read_input::<f32>(submission, &mut audio, &mut points, &mut events)
            .is_err()
    );
    let mut small = Vec::with_capacity(1);
    assert!(
        peer.read_ramped_input::<f32>(submission, &mut audio, &mut points, &mut small, &mut events)
            .is_err()
    );
    // An end that does not match its start, comes before it or is a modulation, or a start
    // without an end, is refused.
    let start = owner.layout.automation + expected_points.len() * AUTOMATION_BYTES;
    let end = start + AUTOMATION_BYTES;
    for (offset, corrupt) in [
        (end + 8, 6),
        (end, 1 << RAMP_BIT),
        (start + 16, 8),
        (start, 1 | 1 << RAMP_BIT | 1 << MODULATION_BIT),
        (end, 1 | 1 << RAMP_BIT | 1 << MODULATION_BIT),
    ] {
        let kept = owner.load(offset);
        owner.store(offset, corrupt);
        assert!(
            peer.read_ramped_input::<f32>(
                submission,
                &mut audio,
                &mut points,
                &mut ramps,
                &mut events
            )
            .is_err(),
            "{offset} {corrupt:#x}"
        );
        owner.store(offset, kept);
    }
    let cut = Submission {
        automation: expected_points.len() + 1,
        ..submission
    };
    assert!(
        peer.read_ramped_input::<f32>(cut, &mut audio, &mut points, &mut ramps, &mut events)
            .is_err()
    );
    // Each segment takes the room of two points.
    let full = vec![AutomationRamp::new(0, 1, 0, 7, 0.0, 1.0); MAX_BLOCK_EVENTS / 2];
    let point = [AutomationEvent::new(
        0,
        crate::ParameterChange::new(2, 0, 0.0),
    )];
    let submission = owner
        .write_ramped_input::<f32>(
            2,
            8,
            &input,
            crate::render::BlockAutomation::new(&[], &full),
            &Events::new(),
        )
        .unwrap();
    peer.read_ramped_input::<f32>(submission, &mut audio, &mut points, &mut ramps, &mut events)
        .unwrap();
    assert_eq!(ramps, full);
    assert!(
        owner
            .write_ramped_input::<f32>(
                3,
                8,
                &input,
                crate::render::BlockAutomation::new(&point, &full),
                &Events::new(),
            )
            .is_err()
    );
}
