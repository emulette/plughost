//! Notes with IDs and the expression of single notes, in CLAP and VST3, through real helper
//! processes: the synth fixture plays overlapping notes on one key and their tuning and pressure
//! from the samples they arrive at, and the routing fixture passes them on to the next slot and
//! the application. Build the helper and the test plugins first.

use std::f64::consts::TAU;

use plughost::{
    AudioDirection, BlockContext, Chain, Event, EventData, EventInputRoute, EventSource, Events,
    ExpressionKind, Layout, Note, NoteExpression, NoteParameter, PluginFormat, RoutedChainConfig,
    SlotEventConfig,
};

mod support;

use support::{routing, spawn, synth};

const FORMATS: [PluginFormat; 2] = [PluginFormat::Vst3, PluginFormat::Clap];
const SAMPLE_RATE: f64 = 48_000.0;
const FRAMES: usize = 512;
const KEY: u8 = 69;

fn note_on(offset: usize, id: u32, velocity: f64) -> Event<'static> {
    Event::new(
        offset,
        EventData::NoteOn(Note::new(0, KEY, velocity).with_id(id)),
    )
}

fn note_off(offset: usize, id: u32) -> Event<'static> {
    Event::new(
        offset,
        EventData::NoteOff(Note::new(0, KEY, 0.0).with_id(id)),
    )
}

fn expression(offset: usize, id: u32, kind: ExpressionKind, value: f64) -> Event<'static> {
    let expression = NoteExpression::new(0, KEY, kind, value).with_id(id);
    Event::new(offset, EventData::Expression(expression))
}

/// What the synth fixture plays for `events` on its first port: each note a voice of
/// `velocity × (1 + pressure) × cos(phase)` at its key plus its tuning, from the sample of its
/// note on to the sample of its note off. A note off or expression without an ID reaches every
/// note.
fn expected(events: &Events) -> Vec<f32> {
    struct Voice {
        id: u32,
        velocity: f64,
        tuning: f64,
        pressure: f64,
        phase: f64,
    }
    let mut voices: Vec<Voice> = Vec::new();
    let mut pending = events.iter().peekable();
    (0..FRAMES)
        .map(|frame| {
            while let Some(event) = pending.next_if(|event| event.offset <= frame) {
                match &event.data {
                    EventData::NoteOn(note) => voices.push(Voice {
                        id: note.id.unwrap(),
                        velocity: note.velocity,
                        tuning: 0.0,
                        pressure: 0.0,
                        phase: 0.0,
                    }),
                    EventData::NoteOff(note) => {
                        voices.retain(|voice| note.id.is_some_and(|id| id != voice.id))
                    }
                    EventData::Expression(expression) => {
                        let addressed = |v: &&mut Voice| expression.id.is_none_or(|id| id == v.id);
                        for voice in voices.iter_mut().filter(addressed) {
                            match expression.kind {
                                ExpressionKind::Tuning => voice.tuning = expression.value,
                                ExpressionKind::Pressure => voice.pressure = expression.value,
                                kind => panic!("the synth does not play {kind:?}"),
                            }
                        }
                    }
                    data => panic!("unexpected {data:?}"),
                }
            }
            let mut sample = 0.0;
            for voice in &mut voices {
                sample += voice.velocity * (1.0 + voice.pressure) * (voice.phase * TAU).cos();
                let pitch = f64::from(KEY) + voice.tuning;
                let frequency = 440.0 * 2f64.powf((pitch - 69.0) / 12.0);
                voice.phase = (voice.phase + frequency / SAMPLE_RATE).fract();
            }
            sample as f32
        })
        .collect()
}

/// Processes one block of `events` and returns the left channel and the chain's output events.
fn run(chain: &mut Chain, config: &RoutedChainConfig, events: &Events) -> (Vec<f32>, Events) {
    let outputs = config.output_channels();
    let mut output = vec![vec![0.0; FRAMES]; outputs];
    let mut views: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    let mut produced = Events::for_block();
    chain
        .process_audio_f32(
            &BlockContext::new(FRAMES),
            &[],
            &mut views,
            &[],
            events,
            &mut produced,
        )
        .unwrap();
    (output.into_iter().next().unwrap_or_default(), produced)
}

fn assert_plays(output: &[f32], events: &Events, context: &str) {
    let expected = expected(events);
    for (frame, (actual, expected)) in output.iter().zip(&expected).enumerate() {
        assert!(
            (actual - expected).abs() < 1e-5,
            "{context}: frame {frame} is {actual}, expected {expected}"
        );
    }
}

/// The routing fixture's events: the chain's external event input to its expression port, and
/// its output collected.
fn routing_slot(chain: &mut Chain, slot: usize) -> (SlotEventConfig, u64) {
    let ports = chain.event_ports(slot).unwrap();
    let id = |direction, index| {
        ports
            .iter()
            .find(|port| port.direction == direction && port.index == index)
            .unwrap()
            .id
    };
    let output = id(AudioDirection::Output, 0);
    let events = SlotEventConfig::new(
        vec![EventInputRoute::new(
            id(AudioDirection::Input, 2),
            EventSource::External { port: 0 },
        )],
        vec![output],
    );
    (events, output)
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn overlapping_notes_on_one_key_take_their_own_tuning_and_pressure() {
    let events = Events::from_iter([
        note_on(0, 1, 0.5),
        // A second note on the same key, told apart by its ID.
        note_on(64, 2, 0.25),
        // An octave up for the second note alone.
        expression(128, 2, ExpressionKind::Tuning, 12.0),
        expression(192, 1, ExpressionKind::Pressure, 0.5),
        // The first note ends; the second keeps sounding with its tuning.
        note_off(256, 1),
        note_off(320, 2),
    ]);
    for format in FORMATS {
        let mut chain = spawn(&[synth(format)]);
        let config = chain
            .main_bus_config(SAMPLE_RATE, FRAMES, Layout::None, &[Layout::Stereo])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        let (output, _) = run(&mut chain, &config, &events);
        assert_eq!(output[0], 0.5, "{format:?}");
        assert_plays(&output, &events, &format!("{format:?}"));
        assert!(output[320..].iter().all(|&s| s == 0.0), "{format:?}");
    }
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn a_note_off_or_expression_without_an_id_reaches_every_note_on_its_key() {
    let tuning = NoteExpression::new(0, KEY, ExpressionKind::Tuning, 12.0);
    let events = Events::from_iter([
        note_on(0, 1, 0.5),
        note_on(64, 2, 0.25),
        // Both notes go an octave up, and both end.
        Event::new(128, EventData::Expression(tuning)),
        Event::new(256, EventData::NoteOff(Note::new(0, KEY, 0.0))),
    ]);
    for format in FORMATS {
        let mut chain = spawn(&[synth(format)]);
        let config = chain
            .main_bus_config(SAMPLE_RATE, FRAMES, Layout::None, &[Layout::Stereo])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        let (output, _) = run(&mut chain, &config, &events);
        assert_plays(&output, &events, &format!("{format:?}"));
        assert!(output[256..].iter().all(|&s| s == 0.0), "{format:?}");
    }
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn notes_and_expressions_a_plugin_sends_reach_the_application() {
    let events = Events::from_iter([
        note_on(4, 7, 0.5),
        expression(10, 7, ExpressionKind::Tuning, 15.0),
        expression(12, 7, ExpressionKind::Pressure, 0.5),
        Event::new(20, EventData::NoteOff(Note::new(0, KEY, 0.25).with_id(7))),
    ]);
    for format in FORMATS {
        let mut chain = spawn(&[routing(format)]);
        let mut config = chain
            .main_bus_config(SAMPLE_RATE, FRAMES, Layout::Stereo, &[Layout::Stereo])
            .unwrap();
        config.slots[0].events = routing_slot(&mut chain, 0).0;
        chain.prepare_audio(&config).unwrap();
        let input = vec![0.0; FRAMES];
        let mut output = vec![vec![0.0; FRAMES]; 2];
        let mut views: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
        let mut produced = Events::for_block();
        chain
            .process_audio_f32(
                &BlockContext::new(FRAMES),
                &[&input, &input],
                &mut views,
                &[],
                &events,
                &mut produced,
            )
            .unwrap();
        assert_eq!(produced, events, "{format:?}");
    }
}

#[test]
#[ignore = "needs helper, routing and synth fixtures (.ps1 or .sh build scripts)"]
fn expressions_a_plugin_sends_play_the_next_slot_at_their_offsets() {
    let events = Events::from_iter([
        note_on(0, 3, 0.5),
        expression(100, 3, ExpressionKind::Tuning, 12.0),
        expression(200, 3, ExpressionKind::Pressure, 0.5),
        note_off(300, 3),
    ]);
    for source in FORMATS {
        for instrument in FORMATS {
            let mut chain = spawn(&[routing(source), synth(instrument)]);
            // The routing fixture's audio buses stay inactive; its output events reach the
            // synth's first input.
            let mut config = chain
                .main_bus_config(
                    SAMPLE_RATE,
                    FRAMES,
                    Layout::None,
                    &[Layout::None, Layout::Stereo],
                )
                .unwrap();
            config.slots[0].events = routing_slot(&mut chain, 0).0;
            chain.prepare_audio(&config).unwrap();
            let (played, _) = run(&mut chain, &config, &events);
            assert_plays(&played, &events, &format!("{source:?} to {instrument:?}"));
        }
    }
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn notes_reach_a_midi_port_in_their_midi_form() {
    // The CLAP routing fixture's first input takes MIDI alone; it moves notes up an octave.
    let mut chain = spawn(&[routing(PluginFormat::Clap)]);
    let config = chain
        .main_bus_config(SAMPLE_RATE, FRAMES, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let input = vec![0.0; FRAMES];
    let mut output = vec![vec![0.0; FRAMES]; 2];
    let mut views: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    let mut produced = Events::for_block();
    chain
        .process_audio_f32(
            &BlockContext::new(FRAMES),
            &[&input, &input],
            &mut views,
            &[],
            &Events::from_iter([
                Event::new(5, EventData::NoteOn(Note::new(0, 60, 0.5).with_id(9))),
                // Tuning has no MIDI 1.0 form; it does not reach the port.
                expression(6, 9, ExpressionKind::Tuning, 1.0),
                Event::new(7, EventData::NoteOff(Note::new(0, 60, 0.0).with_id(9))),
            ]),
            &mut produced,
        )
        .unwrap();
    assert_eq!(
        produced,
        [
            Event::note_on(5, 0, 72, 64),
            Event::control_change(5, 0, 20, 60),
            Event::note_off(7, 0, 72, 0),
        ]
    );
}

#[test]
#[ignore = "needs helper, routing and synth fixtures (.ps1 or .sh build scripts)"]
fn a_later_slot_that_cannot_take_its_notes_stops_processing_until_reset() {
    let mut chain = spawn(&[routing(PluginFormat::Clap), synth(PluginFormat::Vst3)]);
    let mut config = chain
        .main_bus_config(
            SAMPLE_RATE,
            FRAMES,
            Layout::None,
            &[Layout::None, Layout::Stereo],
        )
        .unwrap();
    config.slots[0].events = routing_slot(&mut chain, 0).0;
    chain.prepare_audio(&config).unwrap();
    run(
        &mut chain,
        &config,
        &Events::from_iter([note_on(0, 1, 0.5), note_on(0, 2, 0.5), note_on(0, 3, 0.5)]),
    );
    // Each tuning without an ID reaches all three notes in VST3: 9,000 native events, more
    // than one block holds, after the routing slot took them.
    let tuning = NoteExpression::new(0, KEY, ExpressionKind::Tuning, 1.0);
    let events = Events::from_iter([Event::new(0, EventData::Expression(tuning)); 3000]);
    let mut output = vec![vec![0.0; FRAMES]; 2];
    let mut views: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    let mut block = |events: &Events| {
        chain.process_audio_f32(
            &BlockContext::new(FRAMES),
            &[],
            &mut views,
            &[],
            events,
            &mut Events::for_block(),
        )
    };
    let error = block(&events).unwrap_err();
    assert!(
        matches!(error, plughost::Error::Operation { slot: Some(1), .. }),
        "{error:?}"
    );
    let error = block(&Events::new()).unwrap_err();
    assert!(
        matches!(error, plughost::Error::Operation { slot: None, .. }),
        "{error:?}"
    );
    chain.reset().unwrap();
    run(&mut chain, &config, &Events::new());
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn a_first_slot_native_event_overflow_is_rejected_without_advancing() {
    let mut chain = spawn(&[synth(PluginFormat::Vst3)]);
    let mut reference = spawn(&[synth(PluginFormat::Vst3)]);
    let config = chain
        .main_bus_config(SAMPLE_RATE, FRAMES, Layout::None, &[Layout::Stereo])
        .unwrap();
    let notes = Events::from_iter([note_on(0, 1, 0.5), note_on(0, 2, 0.5), note_on(0, 3, 0.5)]);
    for chain in [&mut chain, &mut reference] {
        chain.prepare_audio(&config).unwrap();
        run(chain, &config, &notes);
    }
    let tuning = NoteExpression::new(0, KEY, ExpressionKind::Tuning, 1.0);
    let mut events = Events::from_iter([Event::new(0, EventData::Expression(tuning)); 3000]);
    events
        .push(Event::new(
            FRAMES - 1,
            EventData::NoteOff(Note::new(0, KEY, 0.0)),
        ))
        .unwrap();
    let mut output = vec![vec![7.0; FRAMES]; 2];
    let mut views: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    let mut produced = Events::from_iter(notes.get(0));
    let error = chain
        .process_audio_f32(
            &BlockContext::new(FRAMES),
            &[],
            &mut views,
            &[],
            &events,
            &mut produced,
        )
        .unwrap_err();
    assert!(
        matches!(
            error,
            plughost::Error::Input {
                slot: Some(0),
                error: plughost::InputError::EventCapacity,
            }
        ),
        "{error:?}"
    );
    assert!(output.iter().flatten().all(|&sample| sample == 7.0));
    assert_eq!(produced.get(0), notes.get(0));
    assert_eq!(produced.len(), 1);
    // Retrying needs no reset, and the rejected tuning/note off did not change or advance DSP.
    let (retried, _) = run(&mut chain, &config, &Events::new());
    assert_eq!(retried, run(&mut reference, &config, &Events::new()).0);
    assert!(retried.iter().any(|&sample| sample != 0.0));
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn a_note_parameter_changes_the_level_of_the_note_it_addresses_only() {
    let mut chain = spawn(&[synth(PluginFormat::Clap)]);
    let level = chain
        .parameters(0)
        .unwrap()
        .into_iter()
        .find(|(parameter, _)| parameter.id == 0)
        .unwrap()
        .0;
    assert!(level.flags.note_modulation.note_id && level.flags.note_automation.key);
    let config = chain
        .main_bus_config(SAMPLE_RATE, FRAMES, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    // The second of two notes on one key modulated down by half its level plays as at half its
    // velocity, and the first as it is.
    let halved = NoteParameter::modulation(0, 0, KEY, -0.5).with_note_id(2);
    let events = Events::from_iter([
        note_on(0, 1, 0.5),
        note_on(0, 2, 0.5),
        Event::new(0, EventData::NoteParameter(halved)),
        note_off(256, 1),
        note_off(256, 2),
    ]);
    let (output, _) = run(&mut chain, &config, &events);
    let equivalent = Events::from_iter([
        note_on(0, 1, 0.5),
        note_on(0, 2, 0.25),
        note_off(256, 1),
        note_off(256, 2),
    ]);
    assert_plays(&output, &equivalent, "modulated");
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn packets_play_as_the_notes_and_expressions_they_carry() {
    // MIDI 2.0 channel voice messages on group 0 and channel 0 for the key.
    let packet = |offset, opcode: u32, data| {
        let words = [0x4000_0000 | opcode << 20 | u32::from(KEY) << 8, data, 0, 0];
        Event::new(offset, EventData::Ump(words))
    };
    let events = Events::from_iter([
        // A velocity MIDI 1.0 has not, half of 16 bits.
        packet(0, 0x9, 0x8000_0000),
        // A per-note pitch bend a quarter of its 48 semitones up.
        packet(128, 0x6, 0xA000_0000),
        packet(192, 0xA, 0x8000_0000),
        packet(256, 0x8, 0),
    ]);
    let equivalent = Events::from_iter([
        note_on(0, 1, 32_768.0 / 65_535.0),
        expression(128, 1, ExpressionKind::Tuning, 12.0),
        expression(
            192,
            1,
            ExpressionKind::Pressure,
            f64::from(0x8000_0000u32) / f64::from(u32::MAX),
        ),
        note_off(256, 1),
    ]);
    for format in FORMATS {
        let mut chain = spawn(&[synth(format)]);
        let config = chain
            .main_bus_config(SAMPLE_RATE, FRAMES, Layout::None, &[Layout::Stereo])
            .unwrap();
        chain.prepare_audio(&config).unwrap();
        let (output, _) = run(&mut chain, &config, &events);
        assert_plays(&output, &equivalent, &format!("{format:?}"));
        assert!(output[256..].iter().all(|&s| s == 0.0), "{format:?}");
    }
}
