//! The realtime endpoint's callback allocates and frees nothing in any path it takes, through real
//! helper processes: stopped, priming and processing with events and automation, the dry fallback
//! and its ramps, missed outputs and the crossfade back, a full ring and a callback of another
//! size, a resync and the note offs that follow it, an earlier slot's output events, those of a
//! missed output too, delivered late or given up at a new generation, and on macOS, notes taken
//! from a MIDI input port's queue and output events given to a MIDI output port's; a VST3 effect
//! reading notes, a mapped controller and automation, with an unassigned controller passed to its
//! MIDI learn; and the times of the output each callback played, collected after it. Run it
//! with the `realtime-audit` feature; on macOS, building with `RTSAN_ENABLE=1` also makes
//! RealtimeSanitizer abort on any allocation, lock or system call the callback makes. Build the
//! helper and the test plugins first.
#![cfg(feature = "realtime-audit")]

use plughost::{
    AudioBusConfig, AudioDirection, AutomationEvent, BlockContext, Chain, Event, EventInputRoute,
    EventSource, Events, Fallback, FallbackReason, Layout, ParameterChange, PluginFormat,
    RealtimeConfig, RealtimeEndpoint, RealtimeOutput, RoutedChainConfig, SampleFormat,
    SlotAudioConfig, SlotEventConfig, Timeouts,
};

mod support;

use support::realtime::{QUANTUM, STALL_AT, settle};
use support::{delay, delay_variant, prepare, routing, spawn, spawn_with, stereo_config, synth};

#[global_allocator]
static ALLOCATOR: plughost_core::audit::Allocator = plughost_core::audit::Allocator;

/// One callback, as [`serve`], once the chain's helper has completed the quanta submitted before.
fn call(
    chain: &Chain,
    endpoint: &mut RealtimeEndpoint,
    inputs: usize,
    frames: usize,
    automation: &[AutomationEvent],
    events: &Events,
) -> RealtimeOutput {
    settle(chain);
    serve(endpoint, inputs, frames, automation, events)
}

/// One callback of `frames` frames on `inputs` input channels that collects the times of the
/// output it played, inside the audit.
fn serve(
    endpoint: &mut RealtimeEndpoint,
    inputs: usize,
    frames: usize,
    automation: &[AutomationEvent],
    events: &Events,
) -> RealtimeOutput {
    let input = vec![vec![0.25f32; frames]; inputs];
    let input: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let mut output = vec![vec![0.0f32; frames]; 2];
    let mut output: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    let mut produced = Events::for_block();
    let _audit = plughost_core::audit::processing();
    let played = endpoint
        .process_audio_f32(
            &BlockContext::new(frames),
            &input,
            &mut output,
            automation,
            events,
            &mut produced,
        )
        .unwrap();
    std::hint::black_box((endpoint.last_processing(), endpoint.last_completion()));
    played
}

#[test]
#[ignore = "needs helper and the delay, synth, routing, stall-in-process and midi-learn fixtures (.ps1 or .sh build scripts)"]
fn the_realtime_callback_allocates_nothing() {
    let processed = RealtimeOutput::Processed;
    let fallback = RealtimeOutput::Fallback;

    // An instrument takes notes; a callback of another size resynchronizes it.
    let mut chain = spawn(&[synth(PluginFormat::Clap)]);
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    assert_eq!(
        call(&chain, &mut endpoint, 0, QUANTUM, &[], &Events::new()),
        fallback(FallbackReason::Stopped)
    );
    chain.start_realtime().unwrap();
    let notes = Events::from_iter([
        Event::note_on(0, 0, 60, 100),
        Event::note_on(64, 0, 64, 100),
    ]);
    assert_eq!(
        call(&chain, &mut endpoint, 0, QUANTUM, &[], &notes),
        fallback(FallbackReason::Priming)
    );
    for _ in 0..4 {
        assert_eq!(
            call(&chain, &mut endpoint, 0, QUANTUM, &[], &notes),
            processed
        );
    }
    assert_eq!(
        call(&chain, &mut endpoint, 0, QUANTUM / 2, &[], &Events::new()),
        fallback(FallbackReason::Resync)
    );
    chain.stop_realtime().unwrap();

    // An effect plays its delayed input while stopped and priming, with automation once it runs,
    // and ramps back to the input when it stops.
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    prepare(&mut chain);
    let config = RealtimeConfig::new(QUANTUM).with_fallback(Fallback::Dry);
    let mut endpoint = chain.realtime_endpoint(&config).unwrap();
    call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new());
    chain.start_realtime().unwrap();
    let automation = [AutomationEvent::new(0, ParameterChange::new(0, 32, 0.5))];
    assert_eq!(
        call(
            &chain,
            &mut endpoint,
            2,
            QUANTUM,
            &automation,
            &Events::new()
        ),
        fallback(FallbackReason::Priming)
    );
    for _ in 0..4 {
        assert_eq!(
            call(
                &chain,
                &mut endpoint,
                2,
                QUANTUM,
                &automation,
                &Events::new()
            ),
            processed
        );
    }
    chain.stop_realtime().unwrap();
    assert_eq!(
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new()),
        fallback(FallbackReason::Stopped)
    );

    // A stalled effect misses an output, plays its delayed input, and crossfades back to the
    // output once the helper catches up.
    let mut stall = support::stall::Stall::new();
    let mut chain = spawn_with(
        &[delay_variant(PluginFormat::Clap, "stall-in-process", 0x18)],
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    let mut endpoint = chain.realtime_endpoint(&config).unwrap();
    chain.start_realtime().unwrap();
    for _ in 0..=STALL_AT {
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new());
    }
    stall.wait_until_entered();
    assert_eq!(
        serve(&mut endpoint, 2, QUANTUM, &[], &Events::new()),
        fallback(FallbackReason::Missed)
    );
    drop(stall);
    assert_eq!(
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new()),
        processed
    );
    chain.stop_realtime().unwrap();

    // A stalled plugin misses outputs and then fills the ring.
    let mut stall = support::stall::Stall::new();
    let mut chain = spawn_with(
        &[delay_variant(PluginFormat::Clap, "stall-in-process", 0x18)],
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    chain.start_realtime().unwrap();
    for _ in 0..=STALL_AT {
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new());
    }
    stall.wait_until_entered();
    for _ in 0..2 {
        assert_eq!(
            serve(&mut endpoint, 2, QUANTUM, &[], &Events::new()),
            fallback(FallbackReason::Missed)
        );
    }
    assert_eq!(
        serve(&mut endpoint, 2, QUANTUM, &[], &Events::new()),
        fallback(FallbackReason::Resync)
    );
    drop(stall);

    // Notes and a system exclusive message go through the chain, which sends them back; notes the
    // chain sent end in the first callback after a resync.
    let mut chain = spawn(&[routing(PluginFormat::Clap)]);
    prepare(&mut chain);
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    chain.start_realtime().unwrap();
    let notes = Events::from_iter([
        Event::note_on(0, 0, 60, 100),
        Event::note_on(0, 0, 62, 100),
        Event::sysex(0, &[0xF0, 0x7D, 0x01, 0x02, 0xF7]),
    ]);
    assert_eq!(
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &notes),
        fallback(FallbackReason::Priming)
    );
    assert_eq!(
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new()),
        processed
    );
    chain.resync_realtime().unwrap();
    assert_eq!(
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new()),
        fallback(FallbackReason::Priming)
    );
    assert_eq!(
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new()),
        processed
    );
    chain.stop_realtime().unwrap();

    // A MIDI effect plays an instrument, and the application receives the effect's output too;
    // the notes it sent end in the first callback after a resync.
    let mut chain = spawn(&[routing(PluginFormat::Clap), synth(PluginFormat::Clap)]);
    let port = |chain: &mut plughost::Chain, slot, direction| {
        chain
            .event_ports(slot)
            .unwrap()
            .into_iter()
            .find(|port| port.direction == direction)
            .unwrap()
            .id
    };
    let effect_output = port(&mut chain, 0, AudioDirection::Output);
    let config = RoutedChainConfig::new(
        48_000.0,
        512,
        SampleFormat::F32,
        Vec::new(),
        vec![
            SlotAudioConfig::new(Vec::new(), Vec::new()).with_events(SlotEventConfig::new(
                vec![EventInputRoute::new(
                    port(&mut chain, 0, AudioDirection::Input),
                    EventSource::External { port: 0 },
                )],
                vec![effect_output],
            )),
            SlotAudioConfig::new(
                Vec::new(),
                vec![AudioBusConfig::new(0, Layout::Stereo, true)],
            )
            .with_events(SlotEventConfig::new(
                vec![EventInputRoute::new(
                    port(&mut chain, 1, AudioDirection::Input),
                    EventSource::Previous {
                        port: effect_output,
                    },
                )],
                Vec::new(),
            )),
        ],
    )
    .with_event_inputs(1)
    .with_event_output_slots(vec![0]);
    chain.prepare_audio(&config).unwrap();
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    chain.start_realtime().unwrap();
    let notes = Events::from_iter([
        Event::note_on(0, 0, 60, 100),
        Event::note_on(64, 0, 64, 100),
    ]);
    assert_eq!(
        call(&chain, &mut endpoint, 0, QUANTUM, &[], &notes),
        fallback(FallbackReason::Priming)
    );
    assert_eq!(
        call(&chain, &mut endpoint, 0, QUANTUM, &[], &Events::new()),
        processed
    );
    assert!(!endpoint.slot_events()[0].is_empty());
    chain.resync_realtime().unwrap();
    assert_eq!(
        call(&chain, &mut endpoint, 0, QUANTUM, &[], &Events::new()),
        fallback(FallbackReason::Priming)
    );
    assert!(!endpoint.slot_events()[0].is_empty());
    assert_eq!(
        call(&chain, &mut endpoint, 0, QUANTUM, &[], &Events::new()),
        processed
    );
    chain.stop_realtime().unwrap();

    // A stalled effect after the MIDI effect misses an output. Once the helper completes it, the
    // next callback delivers the MIDI effect's events of that output, at offset 0.
    let chosen_stall = |stall: &support::stall::Stall| {
        let mut chain = spawn_with(
            &[
                routing(PluginFormat::Clap),
                delay_variant(PluginFormat::Clap, "stall-in-process", 0x18),
            ],
            &stall.identity(),
            Timeouts::default(),
        );
        let config = stereo_config(&mut chain).with_event_output_slots(vec![0]);
        chain.prepare_audio(&config).unwrap();
        let endpoint = chain
            .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
            .unwrap();
        chain.start_realtime().unwrap();
        (chain, endpoint)
    };
    // Past offset 0, so that only a missed output's events are there.
    let notes = Events::from_iter([
        Event::note_on(64, 0, 60, 100),
        Event::note_off(96, 0, 60, 0),
    ]);
    let mut stall = support::stall::Stall::new();
    let (mut chain, mut endpoint) = chosen_stall(&stall);
    for _ in 0..=STALL_AT {
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &notes);
    }
    stall.wait_until_entered();
    assert_eq!(
        serve(&mut endpoint, 2, QUANTUM, &[], &notes),
        fallback(FallbackReason::Missed)
    );
    drop(stall);
    call(&chain, &mut endpoint, 2, QUANTUM, &[], &notes);
    assert!(
        endpoint.slot_events()[0]
            .iter()
            .any(|event| event.offset == 0)
    );
    chain.stop_realtime().unwrap();

    // A resync while that output is missed gives its events up at the new generation.
    let mut stall = support::stall::Stall::new();
    let (mut chain, mut endpoint) = chosen_stall(&stall);
    for _ in 0..=STALL_AT {
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &notes);
    }
    stall.wait_until_entered();
    assert_eq!(
        serve(&mut endpoint, 2, QUANTUM, &[], &notes),
        fallback(FallbackReason::Missed)
    );
    drop(stall);
    // The worker completes the missed output before it resets the plugins.
    chain.resync_realtime().unwrap();
    let dropped = chain.realtime_status().unwrap().dropped_events;
    assert_eq!(
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new()),
        fallback(FallbackReason::Priming)
    );
    assert!(chain.realtime_status().unwrap().dropped_events > dropped);
    assert_eq!(
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new()),
        processed
    );
    chain.stop_realtime().unwrap();

    // A VST3 effect reads notes, a mapped controller and automation, and with MIDI learn on the
    // helper passes a controller its MIDI mapping does not assign to its MIDI learn.
    let mut chain = spawn(&[delay_variant(PluginFormat::Vst3, "midi-learn", 0x2C)]);
    prepare(&mut chain);
    let config = RealtimeConfig::new(QUANTUM).with_midi_learn(true);
    let mut endpoint = chain.realtime_endpoint(&config).unwrap();
    chain.start_realtime().unwrap();
    // Controller 7 is mapped to the delay's gain; controller 20 is not.
    let controllers = Events::from_iter([
        Event::note_on(0, 0, 60, 100),
        Event::control_change(0, 0, 7, 64),
        Event::control_change(1, 3, 20, 10),
        Event::note_off(64, 0, 60, 0),
    ]);
    let automation = [AutomationEvent::new(0, ParameterChange::new(0, 32, 0.5))];
    assert_eq!(
        call(&chain, &mut endpoint, 2, QUANTUM, &automation, &controllers),
        fallback(FallbackReason::Priming)
    );
    for _ in 0..4 {
        assert_eq!(
            call(&chain, &mut endpoint, 2, QUANTUM, &automation, &controllers),
            processed
        );
    }
    chain.stop_realtime().unwrap();
    // Taking the parameter events has the helper idle the plugin, which hands it what the
    // worker queued for its MIDI learn; the fixture saves what it was given.
    let _ = chain.take_parameter_events(0).unwrap();
    let state = chain
        .save_state(0, plughost::StatePurpose::Project)
        .unwrap();
    assert!(!state.controller().unwrap_or_default().is_empty());

    #[cfg(target_os = "macos")]
    midi_ports::notes_from_an_input_port_go_through_the_chain_to_an_output_port();

    assert_eq!(plughost_core::audit::processing_allocations(), (0, 0));
}

/// A callback that joins MIDI ports to the endpoint, through CoreMIDI virtual ports the test makes.
#[cfg(target_os = "macos")]
mod midi_ports {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use midir::os::unix::{VirtualInput, VirtualOutput};
    use plughost::{
        BlockContext, Chain, Event, Events, FallbackReason, PluginFormat, RealtimeConfig,
        RealtimeEndpoint, RealtimeOutput,
    };
    use plughost_device::{MidiInput, MidiReceiver, MidiSender, message_time, quantum_offset};

    use super::support::realtime::{QUANTUM, settle};
    use super::support::{prepare, routing, spawn};

    /// The ports' sides the callback holds, and when its previous quantum started.
    struct Midi {
        receiver: MidiReceiver,
        sender: MidiSender,
        previous: Option<Instant>,
    }

    /// One callback, once the chain's helper has completed the quanta submitted before, that
    /// takes the messages that arrived into the quantum's events and gives the chain's output
    /// events to the output port, inside the audit.
    fn call(chain: &Chain, endpoint: &mut RealtimeEndpoint, midi: &mut Midi) -> RealtimeOutput {
        settle(chain);
        let input = vec![vec![0.25f32; QUANTUM]; 2];
        let input: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
        let mut output = vec![vec![0.0f32; QUANTUM]; 2];
        let mut output: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
        let mut events = Events::for_block();
        let mut produced = Events::for_block();
        let _audit = plughost_core::audit::processing();
        let start = Instant::now();
        let previous = midi.previous.replace(start);
        while let Some(message) = midi.receiver.pop_before(start) {
            let offset = previous.map_or(0, |previous| {
                quantum_offset(message.arrival(), previous, QUANTUM, 48_000.0)
            });
            let mut bytes = [0; 3];
            bytes[..message.bytes().len()].copy_from_slice(message.bytes());
            let _ = events.push(Event::midi(offset, bytes));
        }
        let played = endpoint
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &input,
                &mut output,
                &[],
                &events,
                &mut produced,
            )
            .unwrap();
        for event in &produced {
            if let Some(bytes) = event.data.to_midi() {
                let time = message_time(start, event.offset, QUANTUM, 48_000.0);
                midi.sender.send(time, &bytes);
            }
        }
        played
    }

    pub fn notes_from_an_input_port_go_through_the_chain_to_an_output_port() {
        let name = |direction: &str| format!("plughost audit {direction} {}", std::process::id());
        let mut source = midir::MidiOutput::new("test")
            .unwrap()
            .create_virtual(&name("input"))
            .unwrap();
        let (received, receiving) = mpsc::channel();
        let _destination = midir::MidiInput::new("test")
            .unwrap()
            .create_virtual(
                &name("output"),
                move |_, bytes, ()| {
                    let _ = received.send(bytes.to_vec());
                },
                (),
            )
            .unwrap();
        let (_input, receiver) = MidiInput::open(&name("input")).unwrap();
        let (_output, sender) = plughost_device::MidiOutput::open(&name("output")).unwrap();
        let mut midi = Midi {
            receiver,
            sender,
            previous: None,
        };
        let mut chain = spawn(&[routing(PluginFormat::Clap)]);
        prepare(&mut chain);
        let mut endpoint = chain
            .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
            .unwrap();
        chain.start_realtime().unwrap();
        assert_eq!(
            call(&chain, &mut endpoint, &mut midi),
            RealtimeOutput::Fallback(FallbackReason::Priming)
        );
        source.send(&[0x90, 60, 100]).unwrap();
        // The fixture sends the note back an octave up.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < deadline, "the note did not come back");
            call(&chain, &mut endpoint, &mut midi);
            if receiving.try_iter().any(|bytes| bytes == [0x90, 72, 100]) {
                break;
            }
        }
        chain.stop_realtime().unwrap();
    }
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn the_realtime_callback_allocates_nothing_across_a_recovery() {
    let processed = RealtimeOutput::Processed;
    let fallback = RealtimeOutput::Fallback;

    // The callback takes the recovered chain's ring and hands back its own.
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    prepare(&mut chain);
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    chain.start_realtime().unwrap();
    call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new());
    assert_eq!(
        call(&chain, &mut endpoint, 2, QUANTUM, &[], &Events::new()),
        processed
    );
    let snapshot = chain.snapshot().unwrap();
    let mut recovered = chain.recover_realtime(&snapshot.slots).unwrap();
    assert_eq!(
        call(&recovered, &mut endpoint, 2, QUANTUM, &[], &Events::new()),
        fallback(FallbackReason::Priming)
    );
    for _ in 0..4 {
        assert_eq!(
            call(&recovered, &mut endpoint, 2, QUANTUM, &[], &Events::new()),
            processed
        );
    }
    recovered.stop_realtime().unwrap();

    assert_eq!(plughost_core::audit::processing_allocations(), (0, 0));
}
