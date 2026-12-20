//! MPE through real helper processes: with it on, the VST3 synth fixture plays each note of a
//! zone with its own bend as its tuning and its own CC74 as its weight, an expression of the
//! plugin's own, and the `routing-mpe` fixture's port that takes CLAP
//! notes and MIDI with MPE gets its notes as MIDI. Build the helper and the test plugins
//! first.

use std::f64::consts::TAU;

use plughost::{
    AudioDirection, BlockContext, Chain, ChainSlot, Event, EventData, EventInputRoute, EventSource,
    Events, ExpressionKind, Layout, Note, PluginFormat, PluginRef, RealtimeConfig, RealtimeOutput,
    RenderInput, RenderOptions, RenderSession, RoutedChainConfig, SlotEventConfig, StatePurpose,
    TailPolicy, render,
};

mod support;

use support::realtime::{QUANTUM, settle};
use support::{spawn, synth};

const SAMPLE_RATE: f64 = 48_000.0;
const FRAMES: usize = 512;
const KEY: u8 = 69;
/// The routing fixture's controller carrying a note's input key.
const KEY_CONTROLLER: u8 = 20;

fn bend(offset: usize, channel: u8, value: u16) -> Event<'static> {
    Event::midi(
        offset,
        [0xE0 | channel, (value & 0x7F) as u8, (value >> 7) as u8],
    )
}

/// How the synth fixture's voices change.
enum Change {
    On(f64),
    /// Semitones for one voice, by the order of the note ons, or for all.
    Tune(Option<usize>, f64),
    /// The pressure all voices play at.
    Press(f64),
}

/// What the synth fixture plays: each voice `velocity × (1 + pressure) × cos(phase)` at its key
/// plus its tuning.
fn plays(changes: &[(usize, Change)]) -> Vec<f32> {
    let mut voices: Vec<(f64, f64, f64)> = Vec::new();
    let mut pressure = 0.0;
    let mut pending = changes.iter().peekable();
    (0..FRAMES)
        .map(|frame| {
            while let Some((_, change)) = pending.next_if(|(offset, _)| *offset <= frame) {
                match *change {
                    Change::On(velocity) => voices.push((velocity, 0.0, 0.0)),
                    Change::Tune(voice, semitones) => {
                        for (index, (_, tuning, _)) in voices.iter_mut().enumerate() {
                            if voice.is_none_or(|voice| voice == index) {
                                *tuning = semitones;
                            }
                        }
                    }
                    Change::Press(value) => pressure = value,
                }
            }
            let mut sample = 0.0;
            for (velocity, tuning, phase) in &mut voices {
                sample += *velocity * (1.0 + pressure) * (*phase * TAU).cos();
                let frequency = 440.0 * 2f64.powf((f64::from(KEY) + *tuning - 69.0) / 12.0);
                *phase = (*phase + frequency / SAMPLE_RATE).fract();
            }
            sample as f32
        })
        .collect()
}

fn assert_plays(output: &[f32], changes: &[(usize, Change)], context: &str) {
    for (frame, (actual, expected)) in output.iter().zip(plays(changes)).enumerate() {
        assert!(
            (actual - expected).abs() < 1e-5,
            "{context}: frame {frame} is {actual}, expected {expected}"
        );
    }
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn with_mpe_a_vst3_instrument_bends_each_note_of_a_zone_by_its_own_channel() {
    // Two notes of the lower zone on its first two member channels, bent apart by a quarter of
    // the members' 48 semitones.
    let events = Events::from_iter([
        Event::note_on(0, 1, KEY, 127),
        Event::note_on(64, 2, KEY, 127),
        bend(128, 1, 8192 + 2048),
        bend(192, 2, 8192 - 2048),
    ]);
    let mut chain = spawn(&[synth(PluginFormat::Vst3)]);
    let config = chain
        .main_bus_config(SAMPLE_RATE, FRAMES, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    let mpe = render::<f32, _>(&mut chain, &[], FRAMES, &events, &options.with_mpe(true)).unwrap();
    // Each note takes its own channel's bend as its tuning, and none reaches the plugin's
    // mapped bend parameter, which would tune both.
    assert_plays(
        &mpe.channels[0],
        &[
            (0, Change::On(1.0)),
            (64, Change::On(1.0)),
            (128, Change::Tune(Some(0), 12.0)),
            (192, Change::Tune(Some(1), -12.0)),
        ],
        "MPE",
    );

    // Off, the bends reach the mapped parameter, two semitones either way, and tune both notes.
    chain.reset().unwrap();
    let plain = render::<f32, _>(&mut chain, &[], FRAMES, &events, &options).unwrap();
    let semitones = |value: u16| (f64::from(value) / 16383.0 - 0.5) * 4.0;
    assert_plays(
        &plain.channels[0],
        &[
            (0, Change::On(1.0)),
            (64, Change::On(1.0)),
            (128, Change::Tune(None, semitones(8192 + 2048))),
            (192, Change::Tune(None, semitones(8192 - 2048))),
        ],
        "without MPE",
    );
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn with_mpe_a_vst3_instrument_plays_midi_2_0_packets_as_it_does_without() {
    // MPE reads MIDI 1.0 messages. MIDI 2.0 addresses each note itself, so packets on the zone's
    // member channels, a note and a CC74 alike, play as they do with MPE off: the CC74, which
    // the synth assigns no parameter, moves no note's weight, not even that of a MIDI 1.0 note
    // MPE plays on its channel.
    let packet = |offset, words| Event::new(offset, EventData::Ump(words));
    let events = Events::from_iter([
        Event::note_on(0, 1, KEY, 64),
        packet(64, [0x4092_4500, 0xFFFF_0000, 0, 0]),
        packet(128, [0x40B1_4A00, 0xFFFF_FFFF, 0, 0]),
    ]);
    let mut chain = spawn(&[synth(PluginFormat::Vst3)]);
    let config = chain
        .main_bus_config(SAMPLE_RATE, FRAMES, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    let plain = render::<f32, _>(&mut chain, &[], FRAMES, &events, &options).unwrap();
    chain.reset().unwrap();
    let mpe = render::<f32, _>(&mut chain, &[], FRAMES, &events, &options.with_mpe(true)).unwrap();
    assert!(
        mpe.channels == plain.channels,
        "MPE changed what packets play"
    );
    assert!(plain.channels[0].iter().any(|&sample| sample != 0.0));
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn with_mpe_a_gesture_a_vst3_plugin_maps_to_its_own_expression_takes_its_range() {
    // The synth maps CC74 to weight, which it lists from 0 to 0.5 at first and from 0 to 1 once
    // a reset activated it again, when it maps channel pressure to weight too; it plays weight as
    // pressure.
    let events = Events::from_iter([
        Event::note_on(0, 1, KEY, 127),
        Event::midi(128, [0xB1, 74, 127]),
    ]);
    let mut chain = spawn(&[synth(PluginFormat::Vst3)]);
    let config = chain
        .main_bus_config(SAMPLE_RATE, FRAMES, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let options = RenderOptions::new(TailPolicy::Reported, 0.0).with_mpe(true);
    let output = render::<f32, _>(&mut chain, &[], FRAMES, &events, &options).unwrap();
    assert_plays(
        &output.channels[0],
        &[(0, Change::On(1.0)), (128, Change::Press(0.5))],
        "the first range",
    );
    chain.reset().unwrap();
    // The channel's CC74 is the next note's from its start.
    let events = Events::from_iter([
        Event::note_on(0, 1, KEY, 127),
        Event::midi(256, [0xD1, 0, 0]),
    ]);
    let output = render::<f32, _>(&mut chain, &[], FRAMES, &events, &options).unwrap();
    assert_plays(
        &output.channels[0],
        &[
            (0, Change::On(1.0)),
            (0, Change::Press(1.0)),
            (256, Change::Press(0.0)),
        ],
        "the range and mapping it changed to",
    );
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn the_zones_an_mpe_configuration_sets_outlast_a_new_preparation() {
    let controllers = |channel: u8, number: u8, value: u8| {
        [(101, 0), (100, number), (6, value)]
            .map(|(controller, value)| Event::control_change(0, channel, controller, value))
    };
    // A lower zone of one member, whose bend range is then 12 semitones.
    let configuration = Events::from_iter(
        controllers(0, 6, 1)
            .into_iter()
            .chain(controllers(1, 0, 12)),
    );
    let mut chain = spawn(&[synth(PluginFormat::Vst3)]);
    let config = chain
        .main_bus_config(SAMPLE_RATE, FRAMES, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let options = RenderOptions::new(TailPolicy::Reported, 0.0).with_mpe(true);
    render::<f32, _>(&mut chain, &[], FRAMES, &configuration, &options).unwrap();

    // Prepared again, given a state or replaced, the chain's plugin is a fresh instance that
    // keeps the zone.
    let note = Events::from_iter([Event::note_on(0, 1, KEY, 127), bend(128, 1, 8192 + 2048)]);
    let keeps = |chain: &mut Chain, case: &str| {
        let rendered = render::<f32, _>(chain, &[], FRAMES, &note, &options).unwrap();
        assert_plays(
            &rendered.channels[0],
            &[(0, Change::On(1.0)), (128, Change::Tune(Some(0), 3.0))],
            case,
        );
    };
    chain.prepare_audio(&config).unwrap();
    keeps(&mut chain, "prepared again");
    let state = chain.save_state(0, StatePurpose::Project).unwrap();
    chain
        .restore_state(0, &state, StatePurpose::Project)
        .unwrap();
    keeps(&mut chain, "given a state");
    let slot = ChainSlot::from(chain.references()[0].clone());
    chain.replace_slot(0, &slot).unwrap();
    chain.prepare_audio(&config).unwrap();
    keeps(&mut chain, "replaced");
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn a_recovered_chain_keeps_mpe_on() {
    let mut chain = spawn(&[synth(PluginFormat::Vst3)]);
    let config = chain
        .main_bus_config(SAMPLE_RATE, FRAMES, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    chain.set_mpe(true).unwrap();
    let slots: Vec<ChainSlot> = chain
        .references()
        .iter()
        .cloned()
        .map(ChainSlot::from)
        .collect();
    let mut recovered = chain.recover(&slots).unwrap();

    // A session follows the processor's own setting.
    let events = Events::from_iter([Event::note_on(0, 1, KEY, 127), bend(128, 1, 8192 + 2048)]);
    let mut output = Vec::new();
    let mut session = RenderSession::<f32, _>::new(&mut recovered).unwrap();
    let no_audio: [&[f32]; 0] = [];
    session
        .push(
            RenderInput::new(&no_audio, FRAMES, &events),
            |delivery| output.extend_from_slice(delivery.audio[0]),
            || false,
        )
        .unwrap();
    assert_plays(
        &output,
        &[(0, Change::On(1.0)), (128, Change::Tune(Some(0), 12.0))],
        "recovered",
    );
}

fn routing_mpe() -> PluginRef {
    support::fixture(
        PluginFormat::Clap,
        "plughost-test-routing-mpe",
        "com.studio.plughost.test-routing",
    )
}

/// The routing fixture with the chain's event input to its second note input, which takes CLAP
/// notes and MIDI with MPE, and its output collected.
fn to_the_mpe_port(chain: &mut Chain) -> RoutedChainConfig {
    to_input(chain, 1)
}

/// The routing fixture with the chain's event input to its note input `index`, and its output
/// collected.
fn to_input(chain: &mut Chain, index: u32) -> RoutedChainConfig {
    let mut config = chain
        .main_bus_config(SAMPLE_RATE, QUANTUM, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    let ports = chain.event_ports(0).unwrap();
    let id = |direction, index| {
        ports
            .iter()
            .find(|port| port.direction == direction && port.index == index)
            .unwrap()
            .id
    };
    config.event_inputs = 1;
    config.slots[0].events = SlotEventConfig::new(
        vec![EventInputRoute::new(
            id(AudioDirection::Input, index),
            EventSource::External { port: 0 },
        )],
        vec![id(AudioDirection::Output, 0)],
    );
    config
}

/// The note as the routing fixture passes MIDI on its second input: two octaves up, with the
/// controller carrying its key.
fn as_midi(offset: usize) -> Events {
    Events::from_iter([
        Event::note_on(offset, 1, 84, 100),
        Event::control_change(offset, 1, KEY_CONTROLLER, 60),
    ])
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn with_mpe_a_clap_port_that_takes_midi_with_mpe_gets_its_notes_as_midi() {
    let mut chain = spawn(&[routing_mpe()]);
    let config = to_the_mpe_port(&mut chain);
    chain.prepare_audio(&config).unwrap();
    let silence = vec![0.0f32; FRAMES];
    let note = Events::from_iter([Event::note_on(10, 1, 60, 100)]);
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    let input = [&silence[..], &silence[..]];
    let mpe = render::<f32, _>(&mut chain, &input, FRAMES, &note, &options.with_mpe(true));
    // The render ends the note on its last frame.
    let mut ended = as_midi(10);
    ended.push(Event::note_off(FRAMES - 1, 1, 84, 0)).unwrap();
    assert_eq!(mpe.unwrap().events, ended);

    // A note that came as a note event, as from a slot before, stays one, with its ID.
    chain.reset().unwrap();
    let with_id = Note::new(1, 60, 100.0 / 127.0).with_id(7);
    let typed = Events::from_iter([Event::new(10, EventData::NoteOn(with_id))]);
    let kept = render::<f32, _>(&mut chain, &input, FRAMES, &typed, &options.with_mpe(true));
    let kept = kept.unwrap().events;
    assert!(
        kept.iter().any(|event| event.offset == 10
            && matches!(event.data, EventData::NoteOn(note) if note.key == 60 && note.id == Some(7))),
        "{kept:?}"
    );

    // Off, the port gets it as a CLAP note, which the fixture passes on as it came.
    chain.reset().unwrap();
    let plain = render::<f32, _>(&mut chain, &input, FRAMES, &note, &options).unwrap();
    assert!(
        plain.events.iter().any(|event| event.offset == 10
            && matches!(event.data, EventData::NoteOn(note) if note.key == 60 && note.channel == 1)),
        "{:?}",
        plain.events
    );

    // The realtime endpoint turns it on as it is installed.
    let realtime = RealtimeConfig::new(QUANTUM).with_mpe(true);
    let mut endpoint = support::realtime::started(&mut chain, &realtime);
    let silent = [0.0f32; QUANTUM];
    let mut produced = Events::for_block();
    let mut previous = None;
    for _ in 0..100 {
        settle(&chain);
        let (mut left, mut right) = ([0.0f32; QUANTUM], [0.0f32; QUANTUM]);
        let played = endpoint
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &[&silent, &silent],
                &mut [&mut left, &mut right],
                &[],
                &note,
                &mut produced,
            )
            .unwrap();
        if played == RealtimeOutput::Processed && previous == Some(RealtimeOutput::Processed) {
            break;
        }
        previous = Some(played);
    }
    assert_eq!(previous, Some(RealtimeOutput::Processed));
    // After a processed callback, a processed one has no late events: its own only.
    assert_eq!(produced, as_midi(10));
    chain.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn with_mpe_a_clap_port_that_takes_clap_notes_only_gets_each_note_its_expressions() {
    let mut chain = spawn(&[support::routing(PluginFormat::Clap)]);
    // The fixture's third note input takes CLAP notes only; it passes on what it gets.
    let config = to_input(&mut chain, 2);
    chain.prepare_audio(&config).unwrap();
    let silence = vec![0.0f32; FRAMES];
    let input = [&silence[..], &silence[..]];
    // A quarter of the way up, a member channel's bend is 12 of its 48 semitones.
    let played = Events::from_iter([
        Event::note_on(10, 1, 60, 127),
        bend(20, 1, 8192 + 2048),
        Event::midi(30, [0xD1, 127, 0]),
    ]);
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    let mpe = render::<f32, _>(&mut chain, &input, FRAMES, &played, &options.with_mpe(true));
    let events = mpe.unwrap().events;
    let id = events
        .iter()
        .find_map(|event| match event.data {
            EventData::NoteOn(note) if event.offset == 10 && note.key == 60 => note.id,
            _ => None,
        })
        .unwrap_or_else(|| panic!("no note with an ID: {events:?}"));
    let expressed = |offset: usize, kind: ExpressionKind, value: f64| {
        events.iter().any(|event| {
            event.offset == offset
                && matches!(event.data, EventData::Expression(expression)
                    if expression.id == Some(id) && expression.kind == kind
                        && expression.value == value)
        })
    };
    assert!(expressed(20, ExpressionKind::Tuning, 12.0), "{events:?}");
    assert!(expressed(30, ExpressionKind::Pressure, 1.0), "{events:?}");

    // Off, the port gets the note without its gestures, which it takes no MIDI for.
    chain.reset().unwrap();
    let plain = render::<f32, _>(&mut chain, &input, FRAMES, &played, &options).unwrap();
    assert!(
        !plain
            .events
            .iter()
            .any(|event| matches!(event.data, EventData::Expression(_))),
        "{:?}",
        plain.events
    );
}
