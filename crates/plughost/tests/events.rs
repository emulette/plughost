//! Event ports, routing between slots, MIDI and system exclusive output, and the output budget,
//! through real helper processes. Build the helper and the test plugins first.

use plughost::{
    AudioBusConfig, AudioDirection, AudioInputRoute, AudioSource, AutomationEvent, BlockContext,
    Chain, DiagnosticSeverity, Error, Event, EventData, EventInputRoute, EventPortInfo,
    EventSource, Events, FailureKind, FallbackReason, InputError, Layout, MAX_BLOCK_EVENTS, Note,
    NoteParameter, ParameterChange, PluginFormat, PluginRef, RealtimeConfig, RealtimeEndpoint,
    RealtimeOutput, RenderOptions, RoutedChainConfig, SampleFormat, SlotAudioConfig,
    SlotEventConfig, StatePurpose, Support, TailPolicy, render,
};

mod support;

use support::realtime::{QUANTUM, settle};
use support::{delay, fixture, routing, spawn, synth};

const KEY_CONTROLLER: u8 = 20;
const FLOOD: [u8; 4] = [0xF0, 0x7D, 0x7F, 0xF7];

fn stereo(id: u64) -> AudioBusConfig {
    AudioBusConfig::new(id, Layout::Stereo, true)
}

fn ports(chain: &mut Chain, slot: usize, direction: AudioDirection) -> Vec<u64> {
    chain
        .event_ports(slot)
        .unwrap()
        .into_iter()
        .filter(|port| port.direction == direction)
        .map(|port| port.id)
        .collect()
}

/// Routes `slot`'s first two event inputs from the chain's two external event inputs.
fn two_inputs(chain: &mut Chain, config: &mut RoutedChainConfig, slot: usize) {
    config.event_inputs = 2;
    config.slots[slot].events.inputs = ports(chain, slot, AudioDirection::Input)
        .into_iter()
        .take(2)
        .enumerate()
        .map(|(port, id)| EventInputRoute::new(id, EventSource::External { port }))
        .collect();
}

/// The events in their MIDI 1.0 form, as a MIDI consumer sees them. The routing fixture's VST3
/// side sends its notes as VST3 note events, which arrive as notes; its CLAP side sends MIDI.
fn as_midi(format: PluginFormat, events: &Events) -> Events {
    events
        .iter()
        .map(|event| match (&event.data, event.data.to_midi()) {
            (EventData::NoteOn(_) | EventData::NoteOff(_), Some(bytes)) => {
                assert_eq!(format, PluginFormat::Vst3);
                Event::midi(event.offset, bytes).on_port(event.port)
            }
            (EventData::Midi(_), _)
                if event.message().is_some_and(|message| {
                    matches!(
                        message,
                        plughost::Message::NoteOn { .. } | plughost::Message::NoteOff { .. }
                    )
                }) =>
            {
                assert_eq!(format, PluginFormat::Clap);
                event
            }
            _ => event,
        })
        .collect()
}

/// Processes one block of silence, returning the last slot's left channel and the chain's output
/// events.
fn run(
    chain: &mut Chain,
    config: &RoutedChainConfig,
    frames: usize,
    events: &Events,
) -> Result<(Vec<f32>, Events), Error> {
    let input = vec![0.0; frames];
    let inputs = vec![input.as_slice(); config.inputs.len() * 2];
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    let mut produced = Events::for_block();
    chain.process_audio_f32(
        &BlockContext::new(frames),
        &inputs,
        &mut [&mut left, &mut right],
        &[],
        events,
        &mut produced,
    )?;
    Ok((left, produced))
}

fn instrument_chain() -> (Chain, RoutedChainConfig) {
    let mut chain = spawn(&[synth(PluginFormat::Clap)]);
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::None, &[Layout::Stereo])
        .unwrap();
    (chain, config)
}

/// The CLAP `routing-faults` bundle, or the routing fixture in other formats.
fn routing_faults(format: PluginFormat) -> PluginRef {
    let reference = routing(format);
    if format != PluginFormat::Clap {
        return reference;
    }
    PluginRef::clap(
        reference
            .bundle()
            .unwrap()
            .with_file_name("plughost-test-routing-faults.clap"),
        reference.id().class_id().as_str(),
    )
}

fn routing_chain(format: PluginFormat, faults: bool) -> (Chain, RoutedChainConfig) {
    let reference = if faults {
        routing_faults(format)
    } else {
        routing(format)
    };
    let mut chain = spawn(&[reference]);
    let mut config = chain
        .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    two_inputs(&mut chain, &mut config, 0);
    chain.prepare_audio(&config).unwrap();
    (chain, config)
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn a_prepared_chain_refuses_a_state_that_changes_the_event_ports() {
    let (mut chain, config) = routing_chain(PluginFormat::Clap, true);
    // The fixture adds an output port when it restores a state with this gain.
    chain.set_parameter(0, 0, 0.125).unwrap();
    let state = chain
        .save_state(0, plughost::StatePurpose::Project)
        .unwrap();
    match chain.restore_state(0, &state, plughost::StatePurpose::Project) {
        Err(Error::Operation {
            slot: Some(0),
            failure,
        }) => assert_eq!(failure.kind, FailureKind::Configuration),
        other => panic!("{other:?}"),
    }
    // The active instance stays, with the ports the chain routes by.
    assert_eq!(ports(&mut chain, 0, AudioDirection::Output).len(), 1);
    run(&mut chain, &config, 512, &Events::new()).unwrap();
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn event_ports_describe_native_buses_in_order() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = spawn(&[routing(format)]);
        let ports: Vec<(AudioDirection, u32, String)> = chain
            .event_ports(0)
            .unwrap()
            .into_iter()
            .map(|port: EventPortInfo| (port.direction, port.index, port.name))
            .collect();
        let mut expected = vec![
            (AudioDirection::Input, 0, "Notes".to_owned()),
            (AudioDirection::Input, 1, "Octave notes".to_owned()),
            (AudioDirection::Input, 2, "Expressions".to_owned()),
        ];
        // The CLAP fixture has a fourth input, which takes MIDI 2.0 only.
        if format == PluginFormat::Clap {
            expected.push((AudioDirection::Input, 3, "MIDI 2.0".to_owned()));
        }
        expected.push((AudioDirection::Output, 0, "Notes out".to_owned()));
        assert_eq!(ports, expected, "{format:?}");
    }
}

#[test]
#[ignore = "needs helper, routing and synth fixtures (.ps1 or .sh build scripts)"]
fn event_ports_tell_where_note_expressions_and_mpe_arrive() {
    let inputs = |plugin: PluginRef| -> Vec<(Support, Support)> {
        spawn(&[plugin])
            .event_ports(0)
            .unwrap()
            .into_iter()
            .filter(|port| port.direction == AudioDirection::Input)
            .map(|port| (port.note_expression, port.mpe))
            .collect()
    };
    use Support::{Supported, Unknown, Unsupported};
    // The CLAP routing fixture's first input takes plain MIDI, its second MIDI with MPE, its
    // third CLAP notes, and its fourth MIDI 2.0.
    assert_eq!(
        inputs(routing(PluginFormat::Clap)),
        [
            (Unsupported, Unsupported),
            (Unsupported, Supported),
            (Supported, Unsupported),
            (Unsupported, Unsupported)
        ]
    );
    // Its VST3 controller lists no note expressions, and VST3 declares no MPE.
    assert_eq!(
        inputs(routing(PluginFormat::Vst3)),
        [(Unsupported, Unknown); 3]
    );
    assert_eq!(
        inputs(synth(PluginFormat::Clap)),
        [(Supported, Unsupported); 2]
    );
    // The VST3 synth's controller lists tuning for both buses.
    assert_eq!(inputs(synth(PluginFormat::Vst3)), [(Supported, Unknown); 2]);
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn midi_effect_output_plays_an_instrument_before_an_audio_effect() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = spawn(&[
            routing(format),
            synth(PluginFormat::Clap),
            delay(PluginFormat::Vst3),
        ]);
        let effect_output = ports(&mut chain, 0, AudioDirection::Output)[0];
        let config = RoutedChainConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            Vec::new(),
            vec![
                // The MIDI effect's audio buses stay inactive.
                SlotAudioConfig::new(Vec::new(), Vec::new()).with_events(SlotEventConfig::new(
                    vec![EventInputRoute::new(
                        ports(&mut chain, 0, AudioDirection::Input)[0],
                        EventSource::External { port: 0 },
                    )],
                    vec![effect_output],
                )),
                SlotAudioConfig::new(Vec::new(), vec![stereo(0)]).with_events(
                    SlotEventConfig::new(
                        vec![EventInputRoute::new(
                            0,
                            EventSource::Previous {
                                port: effect_output,
                            },
                        )],
                        Vec::new(),
                    ),
                ),
                SlotAudioConfig::new(
                    vec![AudioInputRoute::new(
                        stereo(0),
                        AudioSource::Previous { bus: 0 },
                    )],
                    vec![stereo(0)],
                ),
            ],
        )
        .with_event_inputs(1);
        chain.prepare_audio(&config).unwrap();
        // The effect moves key 57 up an octave, so the instrument plays A4 from frame 1000.
        let events = Events::from_iter([
            Event::note_on(1000, 0, 57, 127),
            Event::note_off(2000, 0, 57, 0),
        ]);
        let options = RenderOptions::new(TailPolicy::Reported, 0.0);
        let rendered = render::<f32, _>(&mut chain, &[], 4800, &events, &options).unwrap();
        let output = &rendered.channels[0];
        assert!(output[..1000].iter().all(|&s| s == 0.0), "{format:?}");
        assert_eq!(output[1000], 1.0, "{format:?}");
        // A4 completes a cycle in 48000 / 440 frames; A3 would be at the trough there.
        assert!((output[1000 + 109] - 1.0).abs() < 0.05, "{format:?}");
        assert!(output[2000..].iter().all(|&s| s == 0.0), "{format:?}");
        assert!(rendered.events.is_empty());
    }
}

/// 'aumi' 'ptmi' 'Plgh': the AU test bundle's MIDI processor, which sends back the MIDI it
/// receives as it renders.
#[cfg(target_os = "macos")]
const AU_MIDI: &str = "61756D6970746D69506C6768";

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs helper, AU test bundle and synth fixtures (.sh build script)"]
fn an_audio_unit_midi_processor_with_its_output_off_plays_an_instrument() {
    let mut chain = spawn(&[
        PluginRef::audio_unit_bundle(
            support::plugins().join("plughost-test-au-midi.component"),
            AU_MIDI,
        ),
        synth(PluginFormat::Clap),
    ]);
    let processor_output = ports(&mut chain, 0, AudioDirection::Output)[0];
    let config = RoutedChainConfig::new(
        48_000.0,
        512,
        SampleFormat::F32,
        Vec::new(),
        vec![
            // The MIDI processor's audio output stays off.
            SlotAudioConfig::new(Vec::new(), Vec::new()).with_events(SlotEventConfig::new(
                vec![EventInputRoute::new(
                    ports(&mut chain, 0, AudioDirection::Input)[0],
                    EventSource::External { port: 0 },
                )],
                vec![processor_output],
            )),
            SlotAudioConfig::new(Vec::new(), vec![stereo(0)]).with_events(SlotEventConfig::new(
                vec![EventInputRoute::new(
                    0,
                    EventSource::Previous {
                        port: processor_output,
                    },
                )],
                Vec::new(),
            )),
        ],
    )
    .with_event_inputs(1);
    chain.prepare_audio(&config).unwrap();
    // The instrument plays the A4 the processor sends back, from frame 1000 to frame 2000.
    let events = Events::from_iter([
        Event::note_on(1000, 0, 69, 127),
        Event::note_off(2000, 0, 69, 0),
    ]);
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    let rendered = render::<f32, _>(&mut chain, &[], 4800, &events, &options).unwrap();
    let output = &rendered.channels[0];
    assert!(output[..1000].iter().all(|&s| s == 0.0));
    assert_eq!(output[1000], 1.0);
    // A4 completes a cycle in 48000 / 440 frames.
    assert!((output[1000 + 109] - 1.0).abs() < 0.05);
    assert!(output[2000..].iter().all(|&s| s == 0.0));
    assert!(rendered.events.is_empty());
}

/// A prepared [routing → synth] chain: the routing fixture's first event output plays the
/// synth, and the application also receives that output when `choose` says so.
fn routing_synth_chain(format: PluginFormat, choose: bool) -> (Chain, RoutedChainConfig) {
    let mut chain = spawn(&[routing(format), synth(PluginFormat::Clap)]);
    let effect_output = ports(&mut chain, 0, AudioDirection::Output)[0];
    let config = routing_synth_config(&mut chain, vec![effect_output], effect_output, choose);
    chain.prepare_audio(&config).unwrap();
    (chain, config)
}

/// Routes the chain's event input through the routing fixture in slot 0, which collects
/// `effect_outputs`, to the synth in slot 1, which plays `effect_output`'s events.
fn routing_synth_config(
    chain: &mut Chain,
    effect_outputs: Vec<u64>,
    effect_output: u64,
    choose: bool,
) -> RoutedChainConfig {
    RoutedChainConfig::new(
        48_000.0,
        512,
        SampleFormat::F32,
        Vec::new(),
        vec![
            SlotAudioConfig::new(Vec::new(), Vec::new()).with_events(SlotEventConfig::new(
                vec![EventInputRoute::new(
                    ports(chain, 0, AudioDirection::Input)[0],
                    EventSource::External { port: 0 },
                )],
                effect_outputs,
            )),
            SlotAudioConfig::new(Vec::new(), vec![stereo(0)]).with_events(SlotEventConfig::new(
                vec![EventInputRoute::new(
                    ports(chain, 1, AudioDirection::Input)[0],
                    EventSource::Previous {
                        port: effect_output,
                    },
                )],
                Vec::new(),
            )),
        ],
    )
    .with_event_inputs(1)
    .with_event_output_slots(if choose { vec![0] } else { Vec::new() })
}

/// A note the routing fixture moves up an octave, reporting its key, and what it sends on.
fn transposed_note(start: usize, end: usize) -> (Events, Events) {
    (
        Events::from_iter([
            Event::note_on(start, 0, 57, 100),
            Event::note_off(end, 0, 57, 0),
        ]),
        Events::from_iter([
            Event::note_on(start, 0, 69, 100),
            Event::control_change(start, 0, KEY_CONTROLLER, 57),
            Event::note_off(end, 0, 69, 0),
        ]),
    )
}

#[test]
#[ignore = "needs helper, routing and synth fixtures (.ps1 or .sh build scripts)"]
fn an_earlier_slots_output_events_reach_the_application_at_their_offsets() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let (mut chain, config) = routing_synth_chain(format, true);
        let (events, sent) = transposed_note(5, 40);
        let (output, produced) = run(&mut chain, &config, 64, &events).unwrap();
        // The synth plays what it received, and the chain's own event outputs stay empty.
        assert!(output[..5].iter().all(|&s| s == 0.0), "{format:?}");
        assert!(output[5..40].iter().all(|&s| s != 0.0), "{format:?}");
        assert!(produced.is_empty(), "{format:?}");
        assert_eq!(chain.slot_events().len(), 1, "{format:?}");
        assert_eq!(as_midi(format, &chain.slot_events()[0]), sent, "{format:?}");

        // A render counts them from the start of its input, like the chain's output events.
        let (events, sent) = transposed_note(1000, 2000);
        let options = RenderOptions::new(TailPolicy::Reported, 0.0);
        let rendered = render::<f32, _>(&mut chain, &[], 4800, &events, &options).unwrap();
        assert!(rendered.events.is_empty(), "{format:?}");
        assert_eq!(rendered.slot_events.len(), 1, "{format:?}");
        assert_eq!(
            as_midi(format, &rendered.slot_events[0]),
            sent,
            "{format:?}"
        );

        // Without the choice, the application receives the last slot's events only, as when no
        // slot is chosen.
        let (mut chain, config) = routing_synth_chain(format, false);
        let (_, produced) = run(&mut chain, &config, 64, &transposed_note(5, 40).0).unwrap();
        assert!(produced.is_empty(), "{format:?}");
        assert!(chain.slot_events().is_empty(), "{format:?}");
        let rendered = render::<f32, _>(&mut chain, &[], 4800, &events, &options).unwrap();
        assert!(rendered.slot_events.is_empty(), "{format:?}");
    }
}

#[test]
#[ignore = "needs helper, routing and synth fixtures (.ps1 or .sh build scripts)"]
fn a_chosen_slots_events_take_ports_in_collected_order_and_outlast_failed_blocks() {
    const FAIL: [u8; 4] = [0xF0, 0x7D, 0x7B, 0xF7];
    // The chain checks this alike for every format.
    let format = PluginFormat::Clap;
    let mut chain = spawn(&[routing_faults(format), synth(format)]);
    // The fixture adds an output port when it restores a state with this gain.
    chain.set_parameter(0, 0, 0.125).unwrap();
    let state = chain.save_state(0, StatePurpose::Project).unwrap();
    chain
        .restore_state(0, &state, StatePurpose::Project)
        .unwrap();
    let outputs = ports(&mut chain, 0, AudioDirection::Output);
    assert_eq!(outputs.len(), 2);
    // The fixture sends on its first output, collected second, so its events arrive on port 1.
    let config = routing_synth_config(&mut chain, vec![outputs[1], outputs[0]], outputs[0], true);
    chain.prepare_audio(&config).unwrap();
    let (events, sent) = transposed_note(5, 40);
    let sent = Events::from_iter(sent.iter().map(|event| event.on_port(1)));
    let (output, _) = run(&mut chain, &config, 64, &events).unwrap();
    assert!(output[5..40].iter().all(|&s| s != 0.0));
    assert_eq!(as_midi(format, &chain.slot_events()[0]), sent);

    // A failed block leaves the events of the last block that completed.
    let snapshot = chain.snapshot().unwrap();
    let error = run(
        &mut chain,
        &config,
        64,
        &Events::from_iter([Event::sysex(0, &FAIL)]),
    )
    .unwrap_err();
    assert!(
        matches!(error, Error::Operation { slot: Some(0), .. }),
        "{error:?}"
    );
    assert_eq!(as_midi(format, &chain.slot_events()[0]), sent);

    // A recovered chain collects the same outputs and delivers the chosen slot's events.
    let mut recovered = chain.recover(&snapshot.slots).unwrap();
    let (output, produced) = run(&mut recovered, &config, 64, &events).unwrap();
    assert!(output[5..40].iter().all(|&s| s != 0.0));
    assert!(produced.is_empty());
    assert_eq!(recovered.slot_events().len(), 1);
    assert_eq!(as_midi(format, &recovered.slot_events()[0]), sent);
}

#[test]
#[ignore = "needs helper, routing and synth fixtures (.ps1 or .sh build scripts)"]
fn an_earlier_slots_output_events_reach_the_realtime_callback_at_their_offsets() {
    const ATTEMPTS: usize = 100;
    let call = |chain: &Chain, endpoint: &mut RealtimeEndpoint, events: &Events| {
        settle(chain);
        let (mut left, mut right) = ([0.0f32; QUANTUM], [0.0f32; QUANTUM]);
        let mut produced = Events::for_block();
        let played = endpoint
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &[],
                &mut [&mut left, &mut right],
                &[],
                events,
                &mut produced,
            )
            .unwrap();
        (played, produced, endpoint.slot_events().to_vec())
    };
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let (mut chain, _) = routing_synth_chain(format, true);
        let mut endpoint = support::realtime::started(&mut chain, &RealtimeConfig::new(QUANTUM));
        let (events, sent) = transposed_note(5, 40);
        // Every quantum brings the note. A missed quantum's events arrive late, at offset 0,
        // before a later output's own, so the first processed output ends with its own events
        // at their offsets.
        let mut slots = None;
        for _ in 0..ATTEMPTS {
            let (played, produced, events) = call(&chain, &mut endpoint, &events);
            assert!(produced.is_empty(), "{format:?}");
            assert_eq!(events.len(), 1, "{format:?}");
            match played {
                RealtimeOutput::Processed => {
                    slots = Some(events);
                    break;
                }
                RealtimeOutput::Fallback(FallbackReason::Priming | FallbackReason::Missed) => {}
                other => panic!("{format:?}: {other:?}"),
            }
        }
        let slots = slots.expect("a quantum is processed");
        let received = as_midi(format, &slots[0]);
        let own = received
            .len()
            .checked_sub(sent.len())
            .expect("the note's events");
        assert_eq!(
            Events::from_iter(received.iter().skip(own)),
            sent,
            "{format:?}"
        );
        // Each missed quantum's events come whole, in order, at offset 0.
        assert_eq!(own % sent.len(), 0, "{format:?}: {received:?}");
        let late = Events::from_iter(
            (0..own / sent.len()).flat_map(|_| sent.iter().map(|event| event.at(0))),
        );
        assert_eq!(
            Events::from_iter(received.iter().take(own)),
            late,
            "{format:?}"
        );
        chain.stop_realtime().unwrap();
    }
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn a_choke_reaches_a_clap_note_port_as_one_and_a_vst3_plugin_as_a_note_off() {
    let note = Note::new(0, 60, 1.0).with_id(7);
    let played = Events::from_iter([
        Event::new(0, EventData::NoteOn(note)),
        Event::new(10, EventData::Choke(Note::new(0, 60, 0.0).with_id(7))),
    ]);
    // The CLAP fixture's third note input takes CLAP notes only; it passes on what it gets.
    let mut chain = spawn(&[routing(PluginFormat::Clap)]);
    let mut config = chain
        .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    config.event_inputs = 1;
    config.slots[0].events = SlotEventConfig::new(
        vec![EventInputRoute::new(
            ports(&mut chain, 0, AudioDirection::Input)[2],
            EventSource::External { port: 0 },
        )],
        ports(&mut chain, 0, AudioDirection::Output),
    );
    chain.prepare_audio(&config).unwrap();
    let (_, produced) = run(&mut chain, &config, 64, &played).unwrap();
    assert_eq!(produced, played);

    // The VST3 fixture passes its first input's notes on an octave up.
    let (mut chain, config) = routing_chain(PluginFormat::Vst3, false);
    let (_, produced) = run(&mut chain, &config, 64, &played).unwrap();
    assert!(
        produced.iter().any(|event| event.offset == 10
            && matches!(event.data, EventData::NoteOff(off)
                if off.key == 72 && off.velocity == 0.0 && off.id == Some(7))),
        "{produced:?}"
    );
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn the_same_note_on_two_ports_sounds_twice() {
    let (mut chain, mut config) = instrument_chain();
    two_inputs(&mut chain, &mut config, 0);
    chain.prepare_audio(&config).unwrap();
    let (output, _) = run(
        &mut chain,
        &config,
        64,
        &Events::from_iter([
            Event::note_on(0, 0, 69, 127),
            Event::note_on(0, 0, 69, 127).on_port(1),
            Event::note_off(32, 0, 69, 0),
        ]),
    )
    .unwrap();
    // The second port's voice is inverted: together they cancel, and alone it remains.
    assert!(output[..32].iter().all(|&s| s == 0.0));
    assert_eq!(output[32..].len(), 32);
    assert!(output[32..].iter().all(|&s| s != 0.0));
    let (output, _) = run(
        &mut chain,
        &config,
        64,
        &Events::from_iter([Event::note_off(0, 0, 69, 0).on_port(1)]),
    )
    .unwrap();
    assert!(output.iter().all(|&s| s == 0.0));
}

#[test]
#[ignore = "needs helper and synth fixtures (.ps1 or .sh build scripts)"]
fn system_exclusive_sustain_and_reset_reach_the_instrument() {
    let (mut chain, config) = instrument_chain();
    chain.prepare_audio(&config).unwrap();
    let (output, _) = run(
        &mut chain,
        &config,
        64,
        &Events::from_iter([
            Event::sysex(0, &[0xF0, 0x7D, 0x01, 64, 0xF7]),
            Event::control_change(0, 0, 64, 127),
            Event::note_on(10, 0, 69, 127),
            Event::note_off(20, 0, 69, 0),
            Event::control_change(40, 0, 64, 0),
        ]),
    )
    .unwrap();
    assert_eq!(output[10], 64.0 / 127.0);
    // The pedal holds the note past its note off until the pedal is released.
    assert!(output[10..40].iter().all(|&s| s != 0.0));
    assert!(output[40..].iter().all(|&s| s == 0.0));
    run(
        &mut chain,
        &config,
        64,
        &Events::from_iter([Event::note_on(0, 0, 69, 127)]),
    )
    .unwrap();
    chain.reset().unwrap();
    let (output, _) = run(&mut chain, &config, 64, &Events::new()).unwrap();
    assert!(output.iter().all(|&s| s == 0.0));
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn a_reset_ends_the_notes_and_pedals_each_slot_sent() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let (mut chain, config) = routing_chain(format, false);
        let mut held = vec![
            Event::note_on(0, 0, 60, 100),
            Event::note_on(1, 0, 60, 90),
            Event::note_on(2, 1, 62, 90),
            Event::note_off(3, 1, 62, 0),
        ];
        // Only the CLAP side passes pedals on.
        if format == PluginFormat::Clap {
            held.extend([
                Event::control_change(4, 0, 64, 127),
                Event::control_change(5, 2, 66, 100),
            ]);
        }
        run(&mut chain, &config, 64, &Events::from_iter(held)).unwrap();
        chain.reset().unwrap();
        let (_, produced) = run(&mut chain, &config, 64, &Events::new()).unwrap();
        let mut ended = vec![Event::note_off(0, 0, 72, 0), Event::note_off(0, 0, 72, 0)];
        if format == PluginFormat::Clap {
            ended.extend([
                Event::control_change(0, 0, 64, 0),
                Event::control_change(0, 2, 66, 0),
            ]);
        }
        assert_eq!(as_midi(format, &produced), ended, "{format:?}");
        // The releases go out once.
        let (_, produced) = run(&mut chain, &config, 64, &Events::new()).unwrap();
        assert_eq!(produced, [], "{format:?}");
    }
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn a_slot_receives_the_releases_of_the_previous_one_first_until_a_block_completes() {
    // The second slot fails the block that brings `FAIL`, and the first echoes it.
    const FAIL: [u8; 4] = [0xF0, 0x7D, 0x7B, 0xF7];
    let mut chain = spawn(&[
        routing(PluginFormat::Clap),
        routing_faults(PluginFormat::Clap),
    ]);
    let mut config = chain
        .main_bus_config(
            48_000.0,
            512,
            Layout::Stereo,
            &[Layout::Stereo, Layout::Stereo],
        )
        .unwrap();
    let output = ports(&mut chain, 0, AudioDirection::Output)[0];
    let first = ports(&mut chain, 1, AudioDirection::Input)[0];
    config.event_inputs = 1;
    config.slots[0].events = SlotEventConfig::new(
        vec![EventInputRoute::new(
            ports(&mut chain, 0, AudioDirection::Input)[0],
            EventSource::External { port: 0 },
        )],
        vec![output],
    );
    // The chain's input reaches the second slot before the first slot's output.
    config.slots[1].events.inputs = vec![
        EventInputRoute::new(first, EventSource::External { port: 0 }),
        EventInputRoute::new(first, EventSource::Previous { port: output }),
    ];
    chain.prepare_audio(&config).unwrap();
    // The chain checks this alike for every format.
    let format = PluginFormat::Clap;
    run(
        &mut chain,
        &config,
        64,
        &Events::from_iter([Event::note_on(0, 0, 60, 100)]),
    )
    .unwrap();
    chain.reset().unwrap();
    // The block fails after the first slot sent its releases, and no reset follows.
    let error = run(
        &mut chain,
        &config,
        64,
        &Events::from_iter([Event::sysex(0, &FAIL)]),
    )
    .unwrap_err();
    assert!(
        matches!(error, Error::Operation { slot: Some(1), .. }),
        "{error:?}"
    );
    let (_, produced) = run(
        &mut chain,
        &config,
        64,
        &Events::from_iter([Event::note_on(0, 0, 48, 100)]),
    )
    .unwrap();
    // The second slot's own releases, then the first slot's, which the second moves up an
    // octave, ahead of the chain's note.
    assert_eq!(
        as_midi(format, &produced),
        [
            Event::note_off(0, 0, 72, 0),
            Event::note_off(0, 0, 84, 0),
            Event::note_off(0, 0, 84, 0),
            Event::note_on(0, 0, 60, 100),
            Event::control_change(0, 0, KEY_CONTROLLER, 48),
            Event::note_on(0, 0, 72, 100),
            Event::control_change(0, 0, KEY_CONTROLLER, 60),
        ]
    );
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn last_slot_events_leave_the_chain_in_offset_order() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let (mut chain, config) = routing_chain(format, false);
        let sysex = vec![0xF0, 0x7D, 0x01, 0x02, 0xF7];
        let (_, produced) = run(
            &mut chain,
            &config,
            64,
            &Events::from_iter([
                Event::note_on(5, 0, 60, 100),
                Event::note_on(7, 3, 60, 90).on_port(1),
                Event::sysex(9, &sysex),
                Event::note_off(11, 3, 60, 0).on_port(1),
            ]),
        )
        .unwrap();
        assert_eq!(
            as_midi(format, &produced),
            [
                Event::note_on(5, 0, 72, 100),
                Event::control_change(5, 0, KEY_CONTROLLER, 60),
                Event::note_on(7, 3, 84, 90),
                Event::control_change(7, 3, KEY_CONTROLLER, 60),
                Event::sysex(9, &sysex),
                Event::note_off(11, 3, 84, 0),
            ],
            "{format:?}"
        );
    }
}

/// Song position, start, clocks, continue and stop over the chain's two external inputs.
fn timing_messages() -> Events {
    Events::from_iter([
        Event::midi(3, [0xF2, 0x10, 0x01]),
        Event::midi(5, [0xFA, 0, 0]),
        Event::midi(5, [0xF8, 0, 0]),
        Event::midi(7, [0xF8, 0, 0]).on_port(1),
        Event::midi(9, [0xFC, 0, 0]),
        Event::midi(11, [0xFB, 0, 0]).on_port(1),
    ])
}

/// The count in each diagnostic about system messages that were not delivered.
fn undelivered_system_messages(chain: &mut Chain) -> Vec<u64> {
    let prefix = plughost_core::messages::UNDELIVERED_SYSTEM_MESSAGES;
    let plugin = chain.plugins()[0].id.clone();
    chain
        .take_diagnostics()
        .unwrap()
        .records
        .into_iter()
        .filter_map(|record| {
            let count = record.message.strip_prefix(prefix)?.trim().parse().unwrap();
            assert_eq!(record.slot, Some(0));
            assert_eq!(record.plugin.as_ref(), Some(&plugin));
            Some(count)
        })
        .collect()
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn system_messages_reach_clap_midi_ports_and_its_output_at_their_offsets() {
    let (mut chain, config) = routing_chain(PluginFormat::Clap, false);
    let system: Vec<_> = chain
        .event_ports(0)
        .unwrap()
        .into_iter()
        .map(|port| (port.direction, port.system))
        .collect();
    // The first input takes MIDI, the second MIDI with MPE, the third CLAP notes only, and the
    // fourth MIDI 2.0, which carries system messages too; the output sends all three.
    assert_eq!(
        system,
        [
            (AudioDirection::Input, Support::Supported),
            (AudioDirection::Input, Support::Supported),
            (AudioDirection::Input, Support::Unsupported),
            (AudioDirection::Input, Support::Supported),
            (AudioDirection::Output, Support::Supported),
        ]
    );
    let events = timing_messages();
    let (_, produced) = run(&mut chain, &config, 64, &events).unwrap();
    // The fixture sends back what it receives on its one output.
    let expected: Events = events.iter().map(|event| event.on_port(0)).collect();
    assert_eq!(produced, expected);
    let messages: Vec<_> = produced
        .iter()
        .filter_map(|event| event.message())
        .collect();
    assert_eq!(
        messages,
        [
            plughost::Message::SongPosition { beats: 0x90 },
            plughost::Message::Start,
            plughost::Message::Clock,
            plughost::Message::Clock,
            plughost::Message::Stop,
            plughost::Message::Continue,
        ]
    );
    assert!(undelivered_system_messages(&mut chain).is_empty());
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn system_messages_vst3_and_clap_notes_ports_cannot_take_are_counted_not_delivered() {
    // The CLAP fixture's third input takes CLAP notes only.
    let (mut clap, mut clap_config) = routing_chain(PluginFormat::Clap, false);
    let port = ports(&mut clap, 0, AudioDirection::Input)[2];
    clap_config.slots[0].events.inputs = (0..2)
        .map(|source| EventInputRoute::new(port, EventSource::External { port: source }))
        .collect();
    clap.prepare_audio(&clap_config).unwrap();
    let (mut vst3, vst3_config) = routing_chain(PluginFormat::Vst3, false);
    assert!(
        vst3.event_ports(0)
            .unwrap()
            .iter()
            .all(|port| port.system == Support::Unsupported)
    );
    for (format, chain, config) in [
        (PluginFormat::Clap, &mut clap, &clap_config),
        (PluginFormat::Vst3, &mut vst3, &vst3_config),
    ] {
        let _ = chain.take_diagnostics().unwrap();
        let timing = timing_messages();
        let events: Events = timing
            .iter()
            .chain([Event::note_on(13, 0, 60, 100)])
            .collect();
        let (_, produced) = run(chain, config, 64, &events).unwrap();
        // The note passes in the same block; the system messages do not.
        assert!(!produced.is_empty(), "{format:?}");
        assert!(
            produced
                .iter()
                .all(|event| !matches!(event.data, EventData::Midi([0xF0..=0xFF, _, _]))),
            "{format:?}: {produced:?}"
        );
        assert_eq!(undelivered_system_messages(chain), [6], "{format:?}");
        run(chain, config, 64, &Events::new()).unwrap();
        assert!(undelivered_system_messages(chain).is_empty(), "{format:?}");
    }
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn events_a_plugin_sends_past_the_block_land_on_its_last_frame() {
    // The fixture sends a note off on key 0 at the block's length; CLAP also reports its end.
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let (mut chain, config) = routing_chain(format, true);
        let _ = chain.take_diagnostics().unwrap();
        let (_, produced) = run(
            &mut chain,
            &config,
            64,
            &Events::from_iter([Event::note_off(10, 0, 0, 0)]),
        )
        .unwrap();
        assert_eq!(
            as_midi(format, &produced),
            [Event::note_off(63, 0, 12, 0)],
            "{format:?}"
        );
        let (_, produced) = run(&mut chain, &config, 64, &Events::new()).unwrap();
        assert_eq!(produced, [], "{format:?}");
        let diagnostics = chain.take_diagnostics().unwrap();
        assert!(
            diagnostics.records.is_empty(),
            "{format:?}: {diagnostics:?}"
        );
    }
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn the_realtime_endpoint_counts_the_events_refused_past_the_output_budget() {
    const ATTEMPTS: usize = 100;
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let (mut chain, _) = routing_chain(format, true);
        let mut endpoint = support::realtime::started(&mut chain, &RealtimeConfig::new(QUANTUM));
        let flood = Events::from_iter([Event::sysex(0, &FLOOD)]);
        let mut processed = false;
        for _ in 0..ATTEMPTS {
            settle(&chain);
            let (mut left, mut right) = ([0.0f32; QUANTUM], [0.0f32; QUANTUM]);
            let played = endpoint
                .process_audio_f32(
                    &BlockContext::new(QUANTUM),
                    &[&[0.0; QUANTUM], &[0.0; QUANTUM]],
                    &mut [&mut left, &mut right],
                    &[],
                    &flood,
                    &mut Events::for_block(),
                )
                .unwrap();
            match played {
                RealtimeOutput::Processed => {
                    processed = true;
                    break;
                }
                RealtimeOutput::Fallback(FallbackReason::Priming | FallbackReason::Missed) => {}
                other => panic!("{format:?}: {other:?}"),
            }
        }
        assert!(processed, "{format:?}");
        // Each processed quantum lets 4,096 of the 5,000 echoes through.
        let status = chain.realtime_status().unwrap();
        assert!(!status.resync, "{format:?}: {status:?}");
        assert!(status.dropped_events >= 904, "{format:?}: {status:?}");
        chain.stop_realtime().unwrap();
    }
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn past_the_output_budget_new_events_are_refused_and_held_notes_still_end() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let (mut chain, config) = routing_chain(format, true);
        run(
            &mut chain,
            &config,
            64,
            &Events::from_iter([Event::note_on(0, 0, 60, 100)]),
        )
        .unwrap();
        let _ = chain.take_diagnostics().unwrap();
        // The fixture echoes the flood 5,000 times, past the block's room.
        let (_, produced) = run(
            &mut chain,
            &config,
            64,
            &Events::from_iter([Event::sysex(0, &FLOOD), Event::note_off(10, 0, 60, 0)]),
        )
        .unwrap();
        let produced = as_midi(format, &produced);
        let echoes = produced.len() - 1;
        assert_eq!(
            produced.get(echoes),
            Some(Event::note_off(10, 0, 72, 0)),
            "{format:?}"
        );
        assert!(
            produced
                .iter()
                .take(echoes)
                .all(|event| event == Event::sysex(0, &FLOOD)),
            "{format:?}"
        );
        // The held note's release keeps the block's last place.
        assert_eq!(echoes, MAX_BLOCK_EVENTS - 1, "{format:?}");
        // The 5,000 echoes less the 4,095 let through.
        let diagnostics = chain.take_diagnostics().unwrap();
        let [warning] = diagnostics.records.as_slice() else {
            panic!("{format:?}: {diagnostics:?}");
        };
        assert_eq!(
            (warning.severity, warning.slot, warning.failure_kind),
            (DiagnosticSeverity::Warning, Some(0), None),
            "{format:?}"
        );
        assert!(
            warning.message.starts_with("905 "),
            "{format:?}: {warning:?}"
        );
        // The chain goes on.
        let (_, produced) = run(
            &mut chain,
            &config,
            64,
            &Events::from_iter([Event::note_on(0, 0, 60, 100)]),
        )
        .unwrap();
        assert_eq!(
            as_midi(format, &produced.iter().take(1).collect()),
            [Event::note_on(0, 0, 72, 100)],
            "{format:?}"
        );
    }
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn system_exclusive_output_declared_past_the_budget_is_refused_unread() {
    // The fixture echoes this message declaring 4 GiB of bytes; it holds four.
    const OVERSIZED: [u8; 4] = [0xF0, 0x7D, 0x7E, 0xF7];
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let (mut chain, config) = routing_chain(format, true);
        let (_, produced) = run(
            &mut chain,
            &config,
            64,
            &Events::from_iter([Event::sysex(0, &OVERSIZED)]),
        )
        .unwrap();
        assert_eq!(produced, [], "{format:?}");
        let diagnostics = chain.take_diagnostics().unwrap();
        let [warning] = diagnostics.records.as_slice() else {
            panic!("{format:?}: {diagnostics:?}");
        };
        assert_eq!(
            (warning.severity, warning.slot),
            (DiagnosticSeverity::Warning, Some(0)),
            "{format:?}"
        );
        assert!(warning.message.starts_with("1 "), "{format:?}: {warning:?}");
    }
}

#[test]
#[ignore = "needs helper and routing fixtures"]
fn first_slot_route_expansion_is_rejected_without_requiring_reset() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let (mut chain, mut config) = routing_chain(format, false);
        // Both native inputs receive the same external stream, doubling its cost.
        for route in &mut config.slots[0].events.inputs {
            route.source = EventSource::External { port: 0 };
        }
        chain.prepare_audio(&config).unwrap();
        let mut sysex = vec![0x7D; plughost::MAX_BLOCK_SYSEX_BYTES / 2 + 1];
        sysex[0] = 0xF0;
        *sysex.last_mut().unwrap() = 0xF7;
        for events in [
            Events::from_iter([Event::note_off(0, 0, 60, 0); plughost::MAX_BLOCK_EVENTS / 2 + 1]),
            Events::from_iter([Event::sysex(0, &sysex)]),
        ] {
            assert!(
                matches!(
                    run(&mut chain, &config, 64, &events),
                    Err(Error::Input {
                        slot: Some(0),
                        error: plughost::InputError::EventCapacity
                    })
                ),
                "{format:?}"
            );
            let (_, produced) = run(
                &mut chain,
                &config,
                64,
                &Events::from_iter([Event::note_on(0, 0, 60, 100)]),
            )
            .unwrap();
            assert_eq!(
                as_midi(format, &produced),
                [
                    Event::note_on(0, 0, 72, 100),
                    Event::control_change(0, 0, KEY_CONTROLLER, 60),
                    Event::note_on(0, 0, 84, 100),
                    Event::control_change(0, 0, KEY_CONTROLLER, 60)
                ],
            );
        }
    }
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn events_from_the_previous_slot_past_its_budget_with_automation_are_refused() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = spawn(&[routing(format), routing(format)]);
        let mut config = chain
            .main_bus_config(
                48_000.0,
                512,
                Layout::Stereo,
                &[Layout::Stereo, Layout::Stereo],
            )
            .unwrap();
        let output = ports(&mut chain, 0, AudioDirection::Output)[0];
        config.event_inputs = 1;
        config.slots[0].events = SlotEventConfig::new(
            vec![EventInputRoute::new(
                ports(&mut chain, 0, AudioDirection::Input)[0],
                EventSource::External { port: 0 },
            )],
            vec![output],
        );
        config.slots[1].events.inputs = vec![EventInputRoute::new(
            ports(&mut chain, 1, AudioDirection::Input)[0],
            EventSource::Previous { port: output },
        )];
        chain.prepare_audio(&config).unwrap();
        let parameter = chain
            .parameters(1)
            .unwrap()
            .into_iter()
            .find(|(info, _)| info.flags.automatable)
            .unwrap()
            .0
            .id;
        // The first slot sends each note on with a controller: 4,000 events for the second slot,
        // which with its 100 automation points exceed one block.
        let events: Events = (0..2000)
            .map(|index| Event::note_on(index * 512 / 2000, 0, 60, 100))
            .collect();
        let automation: Vec<AutomationEvent> = (0..100)
            .map(|offset| AutomationEvent::new(1, ParameterChange::new(parameter, offset, 0.5)))
            .collect();
        let input = [0.0f32; 512];
        let (mut left, mut right) = ([0.0f32; 512], [0.0f32; 512]);
        let mut block = |chain: &mut Chain, automation: &[AutomationEvent], events: &Events| {
            chain.process_audio_f32(
                &BlockContext::new(512),
                &[&input, &input],
                &mut [&mut left, &mut right],
                automation,
                events,
                &mut Events::for_block(),
            )
        };
        let _ = chain.take_diagnostics().unwrap();
        block(&mut chain, &automation, &events).unwrap();
        // The second slot's input refuses what does not fit, and the block goes on. The notes
        // the first slot holds keep room for their releases in its output too.
        let diagnostics = chain.take_diagnostics().unwrap();
        assert!(
            diagnostics.records.iter().any(|warning| {
                (warning.severity, warning.slot) == (DiagnosticSeverity::Warning, Some(1))
            }),
            "{format:?}: {diagnostics:?}"
        );
        block(&mut chain, &automation, &events.iter().take(1000).collect()).unwrap();
    }
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn misplaced_events_are_refused_as_event_input() {
    let (mut chain, config) = routing_chain(PluginFormat::Clap, false);
    let on = Event::note_on(10, 0, 60, 100);
    let off = Event::note_off(20, 0, 60, 0);
    for events in [
        Events::from_iter([off, on]),
        Events::from_iter([on.at(64)]),
        Events::from_iter([Event::midi(0, [0x90, 0x80, 1])]),
    ] {
        assert!(
            matches!(
                run(&mut chain, &config, 64, &events),
                Err(Error::Input {
                    slot: None,
                    error: plughost::InputError::Events
                })
            ),
            "{events:?}"
        );
    }
    // Program change has one data byte; the third is ignored.
    run(
        &mut chain,
        &config,
        64,
        &Events::from_iter([Event::midi(0, [0xC0, 5, 0x80])]),
    )
    .unwrap();
}

fn notes(events: &Events) -> Vec<(usize, usize, u8)> {
    events
        .iter()
        .filter_map(|event| {
            let [status, key, velocity] = event.data.to_midi()?;
            (status & 0xf0 == 0x90 && velocity != 0).then_some((event.offset, event.port, key))
        })
        .collect()
}

fn process(chain: &mut Chain, events: &Events) -> Events {
    let input = [0.0f32; 16];
    let (mut left, mut right) = ([0.0; 16], [0.0; 16]);
    let mut output = Events::for_block();
    chain
        .process_audio_f32(
            &BlockContext::new(16),
            &[&input, &input],
            &mut [&mut left, &mut right],
            &[],
            events,
            &mut output,
        )
        .unwrap();
    output
}

#[test]
#[ignore = "needs helper and routing VST3/CLAP fixtures"]
fn main_bus_defaults_carry_events_between_slots_and_stop_at_a_missing_port() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = support::spawn(&[support::routing(format), support::routing(format)]);
        support::prepare(&mut chain);
        let events =
            Events::from_iter([Event::note_on(2, 0, 40, 127), Event::note_on(5, 0, 45, 127)]);
        // Each routing fixture transposes its first native input by one octave.
        assert_eq!(
            notes(&process(&mut chain, &events)),
            [(2, 0, 64), (5, 0, 69)]
        );

        let mut broken = support::spawn(&[
            support::routing(format),
            support::delay(format),
            support::routing(format),
        ]);
        support::prepare(&mut broken);
        assert!(
            process(&mut broken, &events).is_empty(),
            "a slot without event ports breaks the path"
        );
    }
}

#[test]
#[ignore = "needs helper and routing VST3/CLAP fixtures"]
fn merged_native_inputs_order_by_offset_then_route_then_source() {
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut chain = support::spawn(&[support::routing(format)]);
        let mut config = support::stereo_config(&mut chain);
        let port = config.slots[0].events.inputs[0].port;
        config.event_inputs = 2;
        config.slots[0].events.inputs = [1, 0]
            .map(|source| EventInputRoute::new(port, EventSource::External { port: source }))
            .into();
        chain.prepare_audio(&config).unwrap();
        let events = Events::from_iter([
            Event::note_on(2, 0, 24, 127),
            Event::note_on(5, 0, 25, 127),
            Event::note_on(5, 0, 35, 127).on_port(1),
            Event::note_on(5, 0, 26, 127),
            Event::note_on(5, 0, 36, 127).on_port(1),
        ]);
        assert_eq!(
            notes(&process(&mut chain, &events)),
            [(2, 0, 36), (5, 0, 47), (5, 0, 48), (5, 0, 37), (5, 0, 38),],
            "{format:?}"
        );
    }
}

#[test]
#[ignore = "needs helper and routing fixtures"]
fn an_unconfigured_external_port_is_rejected_before_native_processing() {
    // The chain checks this alike for every format.
    let format = PluginFormat::Clap;
    let mut chain = support::spawn(&[support::routing(format)]);
    support::prepare(&mut chain);
    let input = [1.0f32; 16];
    let (mut left, mut right) = ([7.0; 16], [7.0; 16]);
    let error = chain
        .process_audio_f32(
            &BlockContext::new(16),
            &[&input, &input],
            &mut [&mut left, &mut right],
            &[],
            &Events::from_iter([Event::note_on(0, 0, 40, 127).on_port(1)]),
            &mut Events::for_block(),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        Error::Input {
            slot: None,
            error: InputError::EventPort { port: 1 }
        }
    ));
    assert_eq!(left, [7.0; 16]);
    assert_eq!(right, left);
    assert_eq!(
        notes(&process(
            &mut chain,
            &Events::from_iter([Event::note_on(0, 0, 40, 127)])
        )),
        [(0, 0, 52)]
    );
}

/// The `routing-latency` bundle of the routing fixture, which reports a latency of 100 samples,
/// or 200 below half gain, without delaying its audio.
fn routing_latency() -> PluginRef {
    support::fixture(
        PluginFormat::Clap,
        "plughost-test-routing-latency",
        "com.studio.plughost.test-routing",
    )
}

/// One 128-frame block of `input` on both channels with `events`: the left output, the chain's
/// output events and the chosen slots'.
fn aligned_block(
    chain: &mut Chain,
    input: &[f32],
    events: &Events,
) -> (Vec<f32>, Events, Vec<Events>) {
    let (mut left, mut right) = (vec![0.0; 128], vec![0.0; 128]);
    let mut produced = Events::for_block();
    chain
        .process_audio_f32(
            &BlockContext::new(128),
            &[input, input],
            &mut [&mut left, &mut right],
            &[],
            events,
            &mut produced,
        )
        .unwrap();
    (left, produced, chain.slot_events().to_vec())
}

/// Two stereo slots with the chain's event input routed to `slot`'s first input.
fn external_to(chain: &mut Chain, slot: usize) -> RoutedChainConfig {
    let mut config = chain
        .main_bus_config(
            48_000.0,
            128,
            Layout::Stereo,
            &[Layout::Stereo, Layout::Stereo],
        )
        .unwrap();
    config.event_inputs = 1;
    config.slots[slot].events.inputs = vec![EventInputRoute::new(
        ports(chain, slot, AudioDirection::Input)[0],
        EventSource::External { port: 0 },
    )];
    config
}

#[test]
#[ignore = "needs helper, delay and routing fixtures (.ps1 or .sh build scripts)"]
fn the_chains_input_events_reach_a_later_slot_with_the_audio_delayed_before_it() {
    // The delay fixture passes its input 480 samples late.
    let mut chain = spawn(&[delay(PluginFormat::Clap), routing(PluginFormat::Clap)]);
    let config = external_to(&mut chain, 1);
    chain.prepare_audio(&config).unwrap();
    let mut impulse = vec![0.0; 128];
    impulse[10] = 1.0;
    let note = Events::from_iter([Event::note_on(10, 0, 60, 100)]);
    let mut blocks = vec![aligned_block(&mut chain, &impulse, &note)];
    for _ in 0..3 {
        blocks.push(aligned_block(&mut chain, &[0.0; 128], &Events::new()));
    }
    // 490 samples in: the fourth block's frame 106, where the impulse comes out, the routing
    // fixture sends the note it received.
    let (left, produced, _) = &blocks[3];
    assert_eq!(
        left.iter().position(|sample| *sample != 0.0),
        Some(106),
        "{left:?}"
    );
    assert_eq!(
        *produced,
        [
            Event::note_on(106, 0, 72, 100),
            Event::control_change(106, 0, KEY_CONTROLLER, 60)
        ]
    );
    assert!(
        blocks[..3]
            .iter()
            .all(|(_, produced, _)| produced.is_empty())
    );
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn an_earlier_slots_events_stand_beside_the_output_audio_offline_and_in_realtime() {
    // The second slot's latency of 100 samples comes after the first's events.
    let mut chain = spawn(&[routing(PluginFormat::Clap), routing_latency()]);
    let mut config = external_to(&mut chain, 0);
    config.slots[0].events.outputs = vec![ports(&mut chain, 0, AudioDirection::Output)[0]];
    config.event_output_slots = vec![0];
    chain.prepare_audio(&config).unwrap();
    let silent = [0.0; 128];
    let notes = Events::from_iter([
        Event::note_on(60, 0, 60, 100),
        Event::note_off(100, 0, 60, 0),
    ]);
    // Each block's note comes out of the chain 100 samples later: in the next block.
    let late = Events::from_iter([
        Event::note_on(32, 0, 72, 100),
        Event::control_change(32, 0, KEY_CONTROLLER, 60),
        Event::note_off(72, 0, 72, 0),
    ]);
    assert_eq!(
        aligned_block(&mut chain, &silent, &notes).2,
        [Events::new()]
    );
    assert_eq!(
        aligned_block(&mut chain, &silent, &Events::new()).2,
        std::slice::from_ref(&late)
    );

    // A render takes the latency off them, as off the audio: they are where the slot sent them.
    chain.reset().unwrap();
    let rendered = render::<f32, _>(
        &mut chain,
        &[&[0.0; 4800][..], &[0.0; 4800][..]],
        4800,
        &Events::from_iter([
            Event::note_on(1000, 0, 60, 100),
            Event::note_off(2000, 0, 60, 0),
        ]),
        &RenderOptions::new(TailPolicy::Reported, 0.0),
    )
    .unwrap();
    assert_eq!(
        rendered.slot_events,
        [Events::from_iter([
            Event::note_on(1000, 0, 72, 100),
            Event::control_change(1000, 0, KEY_CONTROLLER, 60),
            Event::note_off(2000, 0, 72, 0),
        ])]
    );
    assert_eq!(rendered.early_events, 0);

    // A realtime callback has them where the block did.
    let mut endpoint = support::realtime::started(&mut chain, &RealtimeConfig::new(QUANTUM));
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
                &notes,
                &mut Events::for_block(),
            )
            .unwrap();
        if played == RealtimeOutput::Processed && previous == Some(RealtimeOutput::Processed) {
            break;
        }
        previous = Some(played);
    }
    assert_eq!(previous, Some(RealtimeOutput::Processed));
    // After a processed callback, a processed one has no late events: its own only.
    assert_eq!(endpoint.slot_events(), [late]);
    chain.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn events_waiting_for_a_later_slot_move_when_the_latency_before_it_changes() {
    let mut chain = spawn(&[routing_latency(), routing(PluginFormat::Clap)]);
    let config = external_to(&mut chain, 1);
    chain.prepare_audio(&config).unwrap();
    let silent = [0.0; 128];
    // Due 100 samples later, at frame 32 of the next block.
    let note = Events::from_iter([Event::note_on(60, 0, 60, 100)]);
    assert_eq!(aligned_block(&mut chain, &silent, &note).1, []);
    // The first slot prepared again at twice the latency: the note waits 100 samples more.
    chain.set_parameter(0, 0, 0.25).unwrap();
    chain.reprepare_slot(0).unwrap();
    assert_eq!(aligned_block(&mut chain, &silent, &Events::new()).1, []);
    assert_eq!(
        aligned_block(&mut chain, &silent, &Events::new()).1,
        [
            Event::note_on(60 + 200 - 256, 0, 72, 100),
            Event::control_change(60 + 200 - 256, 0, KEY_CONTROLLER, 60)
        ]
    );
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn a_reset_ends_the_notes_an_output_delivered_though_their_note_offs_still_wait() {
    // The second slot's latency of 100 samples comes after the first's events.
    let mut chain = spawn(&[routing(PluginFormat::Clap), routing_latency()]);
    let mut config = external_to(&mut chain, 0);
    config.slots[0].events.outputs = vec![ports(&mut chain, 0, AudioDirection::Output)[0]];
    config.event_output_slots = vec![0];
    chain.prepare_audio(&config).unwrap();
    let silent = [0.0; 128];
    // The note on comes out at frame 110; its note off, due at 200, waits.
    let notes = Events::from_iter([
        Event::note_on(10, 0, 60, 100),
        Event::note_off(100, 0, 60, 0),
    ]);
    assert_eq!(
        aligned_block(&mut chain, &silent, &notes).2,
        [Events::from_iter([
            Event::note_on(110, 0, 72, 100),
            Event::control_change(110, 0, KEY_CONTROLLER, 60),
        ])]
    );
    chain.reset().unwrap();
    assert_eq!(
        aligned_block(&mut chain, &silent, &Events::new()).2,
        [Events::from_iter([Event::note_off(0, 0, 72, 0)])]
    );
    assert_eq!(
        aligned_block(&mut chain, &silent, &Events::new()).2,
        [Events::new()]
    );
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn events_to_another_slot_take_no_room_from_a_later_slot_s_waiting_events() {
    // The first slot takes the first event input, the second, 100 samples later, the second.
    let mut chain = spawn(&[routing_latency(), routing(PluginFormat::Clap)]);
    let mut config = external_to(&mut chain, 0);
    config.event_inputs = 2;
    config.slots[1].events.inputs = vec![EventInputRoute::new(
        ports(&mut chain, 1, AudioDirection::Input)[0],
        EventSource::External { port: 1 },
    )];
    chain.prepare_audio(&config).unwrap();
    let silent = [0.0; 128];
    // A block's worth of controllers for the first slot, which the second's events would wait
    // beside if its line took them.
    let controllers = (0..MAX_BLOCK_EVENTS)
        .map(|_| Event::control_change(50, 0, 1, 64))
        .collect::<Events>();
    aligned_block(&mut chain, &silent, &controllers);
    let note = Events::from_iter([Event::note_on(0, 0, 60, 100).on_port(1)]);
    assert_eq!(
        aligned_block(&mut chain, &silent, &note).1,
        [
            Event::note_on(100, 0, 72, 100),
            Event::control_change(100, 0, KEY_CONTROLLER, 60)
        ]
    );
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn events_waiting_beside_the_output_audio_outlast_two_replacements_before_a_block() {
    // The second slot's latency of 100 samples comes after the first's events.
    let mut chain = spawn(&[routing(PluginFormat::Clap), routing_latency()]);
    let mut config = external_to(&mut chain, 0);
    config.slots[0].events.outputs = vec![ports(&mut chain, 0, AudioDirection::Output)[0]];
    config.event_output_slots = vec![0];
    chain.prepare_audio(&config).unwrap();
    let silent = [0.0; 128];
    // The note off, due at 200, waits.
    let notes = Events::from_iter([
        Event::note_on(10, 0, 60, 100),
        Event::note_off(100, 0, 60, 0),
    ]);
    aligned_block(&mut chain, &silent, &notes);
    // Without the latency, the note off is due at the next block's start; preparing the first
    // slot again after that keeps it there.
    chain.set_parameter(1, 0, 0.0).unwrap();
    chain.reprepare_slot(1).unwrap();
    chain.reprepare_slot(0).unwrap();
    assert_eq!(
        aligned_block(&mut chain, &silent, &Events::new()).2,
        [Events::from_iter([Event::note_off(0, 0, 72, 0)])]
    );
}

/// The count in each diagnostic about packets that were not delivered.
fn undelivered_packets(chain: &mut Chain) -> Vec<u64> {
    let prefix = plughost_core::messages::UNDELIVERED_UMP;
    chain
        .take_diagnostics()
        .unwrap()
        .records
        .into_iter()
        .filter_map(|record| record.message.strip_prefix(prefix)?.trim().parse().ok())
        .collect()
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn a_clap_midi_2_0_port_takes_packets_as_they_are_and_midi_1_0_translated() {
    let (mut chain, mut config) = routing_chain(PluginFormat::Clap, false);
    let inputs = ports(&mut chain, 0, AudioDirection::Input);
    let support: Vec<_> = chain
        .event_ports(0)
        .unwrap()
        .into_iter()
        .map(|port| port.ump)
        .collect();
    assert_eq!(
        support,
        [
            Support::Unsupported,
            Support::Unsupported,
            Support::Unsupported,
            Support::Supported,
            Support::Supported
        ]
    );
    // The first external input reaches the MIDI port, the second the MIDI 2.0 one.
    config.slots[0].events.inputs = vec![
        EventInputRoute::new(inputs[0], EventSource::External { port: 0 }),
        EventInputRoute::new(inputs[3], EventSource::External { port: 1 }),
    ];
    chain.prepare_audio(&config).unwrap();
    let _ = chain.take_diagnostics().unwrap();
    // A 128-bit packet on group 7, a MIDI 2.0 note on with a velocity MIDI 1.0 has not, and a
    // MIDI 1.0 control change; then a packet of group 5 for the MIDI port, which it cannot take.
    let wide = [0x5700_1234, 1, 2, 3];
    let note = [0x4090_3C00, 0x0123_0000, 0, 0];
    let events = Events::from_iter([
        Event::new(0, EventData::Ump(wide)).on_port(1),
        Event::new(1, EventData::Ump(note)).on_port(1),
        Event::control_change(2, 0, 7, 127).on_port(1),
        Event::new(3, EventData::Ump([0x4590_3C00, 0xFFFF_0000, 0, 0])),
    ]);
    let (_, produced) = run(&mut chain, &config, 64, &events).unwrap();
    assert_eq!(
        produced,
        [
            Event::new(0, EventData::Ump(wide)),
            Event::new(1, EventData::Ump(note)),
            Event::new(2, EventData::Ump([0x40B0_0700, u32::MAX, 0, 0])),
        ]
    );
    assert_eq!(undelivered_packets(&mut chain), [1]);
}

#[test]
#[ignore = "needs helper and the routing-strict fixture (.ps1 or .sh build scripts)"]
fn a_vst3_controller_whose_imidimapping2_lists_no_midi_1_0_controllers_keeps_its_imidimapping() {
    // The routing-strict bundle uses IMidiMapping2 for its assignable controller alone; its
    // IMidiMapping assigns controllers 3 and 6 of channel 1 to the gain.
    let strict = fixture(
        PluginFormat::Vst3,
        "plughost-test-routing-strict",
        "706C7567686F7374526F7574696E6701",
    );
    let mut chain = spawn(&[strict]);
    let mut config = chain
        .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    two_inputs(&mut chain, &mut config, 0);
    chain.prepare_audio(&config).unwrap();
    let events = Events::from_iter([Event::control_change(0, 1, 3, 0)]);
    run(&mut chain, &config, 64, &events).unwrap();
    let (_, gain) = chain
        .parameters(0)
        .unwrap()
        .into_iter()
        .find(|(parameter, _)| parameter.id == 0)
        .unwrap();
    assert_eq!(gain, Some(0.0));
}

#[test]
#[ignore = "needs helper and routing fixtures (.ps1 or .sh build scripts)"]
fn vst3_mapped_controllers_take_a_packet_s_32_bit_value() {
    let (mut chain, config) = routing_chain(PluginFormat::Vst3, false);
    assert!(
        chain
            .event_ports(0)
            .unwrap()
            .iter()
            .all(|port| port.ump == Support::Unsupported)
    );
    let gain = |chain: &mut Chain| {
        chain
            .parameters(0)
            .unwrap()
            .into_iter()
            .find(|(parameter, _)| parameter.id == 0)
            .unwrap()
            .1
            .unwrap()
    };
    // The fixture's MIDI mappings assign controllers 3 and 6 and the assignable controller of
    // bank 1, index 2, all on channel 1, to its gain, and its IMidiMapping2 controller 9 too,
    // which the host reads there before IMidiMapping.
    let mapping2_only = Events::from_iter([Event::control_change(0, 1, 9, 0)]);
    run(&mut chain, &config, 64, &mapping2_only).unwrap();
    assert_eq!(gain(&mut chain), 0.0);
    let control_change = [0x40B1_0300, 0x1234_5678, 0, 0];
    let assignable = [0x4031_0102, 0x8765_4321, 0, 0];
    // A registered controller no mapping assigns goes as its MIDI 1.0 controllers, the data
    // entry among them.
    let registered = [0x4021_0000, 0x8000_0000, 0, 0];
    for (words, expected) in [
        (
            control_change,
            f64::from(0x1234_5678u32) / f64::from(u32::MAX),
        ),
        (assignable, f64::from(0x8765_4321u32) / f64::from(u32::MAX)),
        (registered, 64.0 / 127.0),
    ] {
        let events = Events::from_iter([Event::new(0, EventData::Ump(words))]);
        run(&mut chain, &config, 64, &events).unwrap();
        assert_eq!(gain(&mut chain), expected, "{words:08X?}");
    }
    let _ = chain.take_diagnostics().unwrap();
    // A packet of group 1 reaches the plugin in no form.
    let other_group = Events::from_iter([Event::new(0, EventData::Ump([0x41B1_0300, 0, 0, 0]))]);
    run(&mut chain, &config, 64, &other_group).unwrap();
    assert_eq!(undelivered_packets(&mut chain), [1]);
    // VST3 parameters take no change for single notes.
    let note_gain = NoteParameter::value(0, 0, 60, 0.5);
    let error = run(
        &mut chain,
        &config,
        64,
        &Events::from_iter([Event::new(0, EventData::NoteParameter(note_gain))]),
    )
    .unwrap_err();
    assert!(
        matches!(
            error,
            Error::Input {
                slot: Some(0),
                error: InputError::NotPerNote { id: 0 }
            }
        ),
        "{error:?}"
    );
}
