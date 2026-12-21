//! Control of a running realtime endpoint through real helper processes: replacing a slot's
//! instance between quanta (restored state, presets, factory presets, a slot prepared again),
//! resynchronizing without stopping, and ending the notes the application received, and those
//! the slots sent, once a new generation starts. A synthetic audio callback drives the endpoint,
//! calling back once the helper has completed every quantum submitted before. Build the helper and
//! the test plugins first.

use std::thread;
use std::time::{Duration, Instant};

use plughost::{
    AudioDirection, AutomationEvent, BlockContext, Chain, Error, Event, EventData, EventInputRoute,
    EventSource, Events, FallbackReason, HostIdentity, Layout, Note, ParameterChange, PluginFormat,
    PluginRef, PresetLocation, RealtimeConfig, RealtimeEndpoint, RealtimeOutput, StatePurpose,
    Timeouts,
};

mod support;

use support::realtime::{
    DEADLINE, GAIN, LATENCY, PACE, PRIMING, QUANTUM, RESYNC, STALL_AT, Stereo, settle, silence,
    sine, started, wait_for,
};
use support::{delay, delay_variant, fixture, prepare, routing, spawn, spawn_with};

const PROCESSED: RealtimeOutput = RealtimeOutput::Processed;
const MISSED: RealtimeOutput = RealtimeOutput::Fallback(FallbackReason::Missed);

/// Serves one callback with `events`, returning what it played and produced.
fn serve(
    endpoint: &mut RealtimeEndpoint,
    input: &Stereo,
    automation: &[AutomationEvent],
    events: &Events,
) -> (RealtimeOutput, Stereo, Events) {
    let mut output = silence(QUANTUM);
    let [left, right] = &mut output;
    let mut produced = Events::for_block();
    let played = endpoint
        .process_audio_f32(
            &BlockContext::new(QUANTUM),
            &[&input[0], &input[1]],
            &mut [left, right],
            automation,
            events,
            &mut produced,
        )
        .unwrap();
    (played, output, produced)
}

/// One callback of the manual driver, once the chain's helper has completed the quanta submitted
/// before.
fn callback(
    chain: &Chain,
    endpoint: &mut RealtimeEndpoint,
    input: &Stereo,
) -> (RealtimeOutput, Stereo) {
    settle(chain);
    let (played, output, _) = serve(endpoint, input, &[], &Events::new());
    (played, output)
}

/// One callback while another thread holds the chain in a call, after the pace.
fn paced(endpoint: &mut RealtimeEndpoint, input: &Stereo) -> (RealtimeOutput, Stereo) {
    #[expect(
        clippy::disallowed_methods,
        reason = "paces the callbacks as an audio device does"
    )]
    thread::sleep(PACE);
    let (played, output, _) = serve(endpoint, input, &[], &Events::new());
    (played, output)
}

/// What a prepared chain plays for `inputs`, one block each.
fn offline(chain: &mut Chain, inputs: impl IntoIterator<Item = Stereo>) -> Vec<Stereo> {
    inputs
        .into_iter()
        .map(|input| {
            let mut output = silence(QUANTUM);
            let [left, right] = &mut output;
            chain
                .process_audio_f32(
                    &BlockContext::new(QUANTUM),
                    &[&input[0], &input[1]],
                    &mut [left, right],
                    &[],
                    &Events::new(),
                    &mut Events::for_block(),
                )
                .unwrap();
            output
        })
        .collect()
}

/// A prepared chain of `plugin`, with `state` restored when there is one.
fn prepared(plugin: &PluginRef, state: Option<&plughost::PluginState>) -> Chain {
    let mut chain = spawn(std::slice::from_ref(plugin));
    prepare(&mut chain);
    if let Some(state) = state {
        chain
            .restore_state(0, state, StatePurpose::Project)
            .unwrap();
    }
    chain
}

/// Whether each channel of `outputs`, end to end, is `inputs` end to end delayed by `delay`
/// frames, silent before.
fn delayed(outputs: &[Stereo], inputs: &[Stereo], delay: usize) -> bool {
    (0..2).all(|channel| {
        let output: Vec<f32> = outputs.iter().flat_map(|o| o[channel].clone()).collect();
        let input: Vec<f32> = inputs.iter().flat_map(|i| i[channel].clone()).collect();
        output.iter().enumerate().all(|(frame, &sample)| {
            sample == frame.checked_sub(delay).map_or(0.0, |source| input[source])
        })
    })
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_state_restored_while_running_plays_from_the_next_quantum() {
    const SWAP: usize = 6;
    const CALLBACKS: usize = 16;
    let plugin = delay(PluginFormat::Clap);
    let mut chain = prepared(&plugin, None);
    chain.set_parameter(0, GAIN, 0.25).unwrap();
    let state = chain.save_state(0, StatePurpose::Project).unwrap();
    chain.set_parameter(0, GAIN, 1.0).unwrap();
    let before = offline(&mut prepared(&plugin, None), (0..SWAP).map(sine));
    let after = offline(
        &mut prepared(&plugin, Some(&state)),
        (SWAP..CALLBACKS).map(sine),
    );

    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    let mut outputs = Vec::new();
    for index in 0..CALLBACKS {
        if index == SWAP {
            // The worker completed the quanta submitted so far; the next one is the new
            // instance's first.
            settle(&chain);
            chain
                .restore_state(0, &state, StatePurpose::Project)
                .unwrap();
        }
        let (played, output) = callback(&chain, &mut endpoint, &sine(index));
        if index > 0 {
            assert_eq!(played, PROCESSED, "callback {index}");
            outputs.push(output);
        }
    }
    let expected: Vec<Stereo> = before.into_iter().chain(after).collect();
    for (index, output) in outputs.iter().enumerate() {
        assert!(*output == expected[index], "quantum {index}");
    }
    // The new instance starts with an empty delay line, at the restored gain.
    assert!(outputs[SWAP + 4][0].iter().any(|&sample| sample != 0.0));
    let status = chain.realtime_status().unwrap();
    assert!(!status.resync, "{status:?}");
    assert_eq!((status.missed, status.failures), (0, 0));
    assert_eq!(status.latency, (LATENCY + QUANTUM) as u32);
}

#[test]
#[ignore = "needs helper and the delay and presets fixtures (.ps1 or .sh build scripts)"]
fn presets_and_factory_presets_apply_while_running() {
    let ones = || [vec![1.0; QUANTUM], vec![1.0; QUANTUM]];
    // A VST3 factory program, then an imported preset, each from the next quantum on.
    let plugin = delay(PluginFormat::Vst3);
    let mut chain = prepared(&plugin, None);
    let unity = chain.export_preset(0).unwrap();
    let presets = chain.factory_presets(0).unwrap();
    let mut quarter = prepared(&plugin, None);
    quarter.select_factory_preset(0, &presets[1].id).unwrap();
    let quarter = offline(&mut quarter, (0..8).map(|_| ones()));
    let mut unity_chain = prepared(&plugin, None);
    unity_chain.import_preset(0, &unity).unwrap();
    let unity_output = offline(&mut unity_chain, (0..8).map(|_| ones()));

    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    callback(&chain, &mut endpoint, &ones());
    settle(&chain);
    chain.select_factory_preset(0, &presets[1].id).unwrap();
    let mut outputs = Vec::new();
    for _ in 0..9 {
        let (played, output) = callback(&chain, &mut endpoint, &ones());
        assert_eq!(played, PROCESSED);
        outputs.push(output);
    }
    assert!(outputs[1..] == quarter[..]);
    settle(&chain);
    chain.import_preset(0, &unity).unwrap();
    let mut outputs = Vec::new();
    for _ in 0..9 {
        let (played, output) = callback(&chain, &mut endpoint, &ones());
        assert_eq!(played, PROCESSED);
        outputs.push(output);
    }
    assert!(outputs[1..] == unity_output[..]);
    let status = chain.realtime_status().unwrap();
    assert!(!status.resync && status.missed == 0, "{status:?}");

    // A CLAP preset from the plugin's own location.
    let mut chain = spawn_with(
        &[fixture(
            PluginFormat::Clap,
            "plughost-test-presets",
            "com.studio.plughost.test-presets",
        )],
        &HostIdentity::default(),
        Timeouts::default(),
    );
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    let play = |chain: &Chain, endpoint: &mut RealtimeEndpoint| {
        settle(chain);
        let mut output = silence(QUANTUM);
        let [left, right] = &mut output;
        let played = endpoint
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &[],
                &mut [left, right],
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
        (played, output)
    };
    for index in 0..3 {
        let (played, output) = play(&chain, &mut endpoint);
        if index > 0 {
            assert_eq!(
                (played, output),
                (PROCESSED, [vec![1.0; QUANTUM], vec![1.0; QUANTUM]])
            );
        }
    }
    settle(&chain);
    chain
        .load_discovered_preset(0, &PresetLocation::Plugin, Some("quarter"))
        .unwrap();
    // The quantum submitted before the change plays first.
    assert_eq!(play(&chain, &mut endpoint).1[0], vec![1.0; QUANTUM]);
    for _ in 0..3 {
        assert_eq!(
            play(&chain, &mut endpoint),
            (PROCESSED, [vec![0.25; QUANTUM], vec![0.25; QUANTUM]])
        );
    }
}

#[test]
#[ignore = "needs helper and the latency-change fixture (.ps1 or .sh build scripts)"]
fn a_latency_change_starts_a_new_generation() {
    /// The latency the `latency-change` variant announces and takes once it has processed 2,400
    /// frames.
    const CHANGED: usize = 2 * LATENCY;
    let plugin = delay_variant(PluginFormat::Vst3, "latency-change");
    let mut chain = prepared(&plugin, None);
    let fresh = chain.save_state(0, StatePurpose::Project).unwrap();
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    // The plugin announces its new latency in the quantum that reaches 2,400 frames, the
    // nineteenth, which the twentieth callback plays; the endpoint says so and keeps its
    // alignment.
    for index in 0..20 {
        callback(&chain, &mut endpoint, &sine(index));
        let status = chain.realtime_status().unwrap();
        assert_eq!(status.latency_changed, index >= 19, "callback {index}");
        assert_eq!(status.latency, (LATENCY + QUANTUM) as u32);
    }
    // The resync's reset applies the announced latency, which the new generation reports.
    assert_eq!(chain.resync_realtime().unwrap(), (CHANGED + QUANTUM) as u32);
    assert_eq!(chain.latency(), CHANGED as u32);
    // The old generation's input from its first callback, which its outputs, from the next
    // callback on, play end to end delayed by its latency.
    let mut inputs: Vec<Stereo> = Vec::new();
    let mut played = Vec::new();
    let mut outputs = Vec::new();
    for index in 20..32 {
        let input = sine(index);
        let (output, samples) = callback(&chain, &mut endpoint, &input);
        assert_eq!(output, if index == 20 { PRIMING } else { PROCESSED });
        inputs.push(input);
        played.push(output);
        outputs.push(samples);
    }
    let status = chain.realtime_status().unwrap();
    assert!(
        status.running && !status.resync && !status.latency_changed,
        "{status:?}"
    );
    assert_eq!(status.latency, (CHANGED + QUANTUM) as u32);

    // A fresh instance has the first latency again. The callbacks go on while the slot is
    // replaced; no output of the new instance plays in the old generation.
    let restoring = thread::spawn(move || {
        let restored = chain.restore_state(0, &fresh, StatePurpose::Project);
        (chain, restored)
    });
    let started_waiting = Instant::now();
    let mut index = 32;
    while !restoring.is_finished() {
        assert!(started_waiting.elapsed() < Duration::from_secs(30));
        let input = sine(index);
        let (output, samples) = paced(&mut endpoint, &input);
        played.push(output);
        inputs.push(input);
        outputs.push(samples);
        index += 1;
    }
    let (chain, restored) = restoring.join().unwrap();
    restored.unwrap();
    let mut ready = played.len() >= 20 && played.last() == Some(&PROCESSED);
    let mut call = |index: usize| {
        let input = sine(index);
        let (output, samples) = callback(&chain, &mut endpoint, &input);
        played.push(output);
        inputs.push(input);
        outputs.push(samples);
        played.len() >= 20 && output == PROCESSED
    };
    while !ready {
        ready = call(index);
        index += 1;
    }
    for index in index..index + 8 {
        call(index);
    }
    assert_eq!(chain.latency(), LATENCY as u32);
    // The old generation plays until the replacement, then the fallback, then the new one. A
    // paced callback whose output the helper had not completed plays a missed fallback; the
    // outputs after it keep their place in the stream, the first fading in from the fallback.
    let priming = played
        .iter()
        .rposition(|&output| output == PRIMING)
        .unwrap();
    // The replacement may also fall between two callbacks, which play no resync fallback.
    let resync = played[..priming]
        .iter()
        .position(|&output| output == RESYNC)
        .unwrap_or(priming);
    assert!(played[resync..priming].iter().all(|&o| o == RESYNC));
    let stream: [Vec<f32>; 2] = std::array::from_fn(|channel| {
        inputs[..resync]
            .iter()
            .flat_map(|input| input[channel].clone())
            .collect()
    });
    for (callback, output) in outputs.iter().enumerate().take(resync).skip(1) {
        if played[callback] != PROCESSED {
            assert_eq!(played[callback], MISSED, "callback {callback}");
            continue;
        }
        if played[callback - 1] == MISSED {
            continue;
        }
        for (channel, samples) in output.iter().enumerate() {
            for (frame, &sample) in samples.iter().enumerate() {
                let at = (callback - 1) * QUANTUM + frame;
                let expected = at
                    .checked_sub(CHANGED)
                    .map_or(0.0, |at| stream[channel][at]);
                assert_eq!(sample, expected, "callback {callback}, frame {frame}");
            }
        }
    }
    assert!(played[priming + 1..].iter().all(|&o| o == PROCESSED));
    assert!(delayed(
        &outputs[priming + 1..],
        &inputs[priming..],
        LATENCY
    ));
    let status = chain.realtime_status().unwrap();
    let missed = played.iter().filter(|&&output| output == MISSED).count();
    assert!(
        !status.resync && status.missed == missed as u64 && status.failures == 0,
        "{status:?}"
    );
    assert_eq!(status.latency, (LATENCY + QUANTUM) as u32);
}

#[test]
#[ignore = "needs helper and the delay and stall-in-process fixtures (.ps1 or .sh build scripts)"]
fn a_resync_after_an_overflow_plays_the_offline_output_without_a_stop() {
    let mut stall = support::stall::Stall::new();
    let mut chain = spawn_with(
        &[delay_variant(PluginFormat::Clap, "stall-in-process")],
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    assert!(matches!(chain.resync_realtime(), Err(Error::NotPrepared)));
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    for index in 0..=STALL_AT {
        callback(&chain, &mut endpoint, &sine(index));
    }
    stall.wait_until_entered();
    for index in STALL_AT + 1..STALL_AT + 4 {
        serve(&mut endpoint, &sine(index), &[], &Events::new());
    }
    // Released once the last quantum it holds is past its deadline.
    #[expect(
        clippy::disallowed_methods,
        reason = "holds the quanta past their deadline; the delay is the case"
    )]
    thread::sleep(DEADLINE);
    drop(stall);
    wait_for(&chain, |status| status.late >= 3);
    let status = chain.realtime_status().unwrap();
    assert!(status.resync && status.overflows == 1, "{status:?}");

    assert_eq!(chain.resync_realtime().unwrap(), (LATENCY + QUANTUM) as u32);
    let first = STALL_AT + 4;
    let expected = offline(
        &mut prepared(&delay(PluginFormat::Clap), None),
        (first..first + 12).map(sine),
    );
    for (offset, index) in (first..first + 13).enumerate() {
        let (played, output) = callback(&chain, &mut endpoint, &sine(index));
        if offset == 0 {
            assert_eq!(played, PRIMING);
            continue;
        }
        assert_eq!(played, PROCESSED, "callback {index}");
        // The reset plugin plays as a fresh one, from the first quantum after the resync on.
        assert!(output == expected[offset - 1], "callback {index}");
    }
    let status = chain.realtime_status().unwrap();
    assert!(status.running && !status.resync, "{status:?}");
    assert_eq!(status.processed, (STALL_AT + 12) as u64);

    // A stopped endpoint has nothing to resynchronize.
    chain.stop_realtime().unwrap();
    assert_eq!(chain.resync_realtime().unwrap(), (LATENCY + QUANTUM) as u32);
    assert!(!chain.realtime_status().unwrap().running);
}

#[test]
#[ignore = "needs helper, the stall-in-process and routing fixtures (.ps1 or .sh build scripts)"]
fn a_missed_outputs_events_arrive_at_offset_0_of_a_later_callback_and_are_counted() {
    let mut stall = support::stall::Stall::new();
    let mut chain = spawn_with(
        &[
            delay_variant(PluginFormat::Clap, "stall-in-process"),
            routing(PluginFormat::Clap),
        ],
        &stall.identity(),
        Timeouts::default(),
    );
    let mut config = chain
        .main_bus_config(
            48_000.0,
            512,
            Layout::Stereo,
            &[Layout::Stereo, Layout::Stereo],
        )
        .unwrap();
    let input = chain
        .event_ports(1)
        .unwrap()
        .into_iter()
        .find(|port| port.direction == AudioDirection::Input && port.index == 0)
        .unwrap()
        .id;
    config.event_inputs = 1;
    config.slots[1].events.inputs = vec![EventInputRoute::new(
        input,
        EventSource::External { port: 0 },
    )];
    chain.prepare_audio(&config).unwrap();
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    // Each quantum brings a note, which the routing fixture moves up an octave.
    let notes = Events::from_iter([Event::note_on(5, 0, 60, 100), Event::note_off(40, 0, 60, 0)]);
    let silent = silence(QUANTUM);
    let mut played = Vec::new();
    // The quantum the delay fixture holds up is missed, and the helper completes it later.
    for _ in 0..=STALL_AT {
        settle(&chain);
        played.push(serve(&mut endpoint, &silent, &[], &notes));
    }
    stall.wait_until_entered();
    played.push(serve(&mut endpoint, &silent, &[], &notes));
    drop(stall);
    wait_for(&chain, |status| status.completions >= played.len() as u64);
    played.push(serve(&mut endpoint, &silent, &[], &notes));
    // The chain's notes reach the routing fixture late by the delay fixture's latency, 480
    // frames: three quanta and 101 frames. So from the fifth quantum on, each one's own events
    // are the note off of four quanta before and the note of three before, none at offset 0.
    let sent = Events::from_iter([
        Event::note_off(8, 0, 72, 0),
        Event::note_on(101, 0, 72, 100),
        Event::control_change(101, 0, 20, 60),
    ]);
    let (missed, _, produced) = &played[STALL_AT + 1];
    assert_eq!(
        (*missed, produced),
        (
            RealtimeOutput::Fallback(FallbackReason::Missed),
            &Events::new()
        )
    );
    // Missed quanta's events come first, at offset 0, then the callback's own: the stalled
    // quantum's, and any other a slow machine missed.
    let (last, _, produced) = played.last().unwrap();
    assert_eq!(*last, PROCESSED);
    let late = produced.len() - sent.len();
    assert!(late >= sent.len() && late % sent.len() == 0, "{produced:?}");
    assert_eq!(
        *produced,
        Events::from_iter(
            (0..late / sent.len())
                .flat_map(|_| sent.iter().map(|event| event.at(0)))
                .chain(sent.iter())
        )
    );
    // Every callback's events but a processed one's own arrived late.
    let delivered: usize = played
        .iter()
        .map(|(played, _, produced)| match played {
            RealtimeOutput::Processed => produced.iter().filter(|event| event.offset == 0).count(),
            _ => produced.len(),
        })
        .sum();
    let status = chain.realtime_status().unwrap();
    assert_eq!(
        (status.late_events, status.dropped_events),
        (delivered as u64, 0),
        "{status:?}"
    );
}

#[test]
#[ignore = "needs helper and the routing fixture (.ps1 or .sh build scripts)"]
fn notes_the_application_received_end_after_a_resync() {
    // The CLAP routing fixture moves MIDI notes on its first input up an octave, and passes
    // notes with IDs on its third input on as they are, to its one output.
    let mut chain = spawn(&[routing(PluginFormat::Clap)]);
    let mut config = chain
        .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    let ports = chain.event_ports(0).unwrap();
    let input = |index| {
        ports
            .iter()
            .find(|port| port.direction == AudioDirection::Input && port.index == index)
            .unwrap()
            .id
    };
    config.event_inputs = 2;
    config.slots[0].events.inputs = vec![
        EventInputRoute::new(input(0), EventSource::External { port: 0 }),
        EventInputRoute::new(input(2), EventSource::External { port: 1 }),
    ];
    chain.prepare_audio(&config).unwrap();
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    let note = |id, key| Note::new(0, key, 0.5).with_id(id);
    let starts = Events::from_iter([
        Event::note_on(0, 0, 60, 100),
        Event::note_on(0, 0, 62, 100),
        Event::new(10, EventData::NoteOn(note(5, 64))).on_port(1),
        Event::new(10, EventData::NoteOn(note(6, 65))).on_port(1),
    ]);
    let sysex = Event::sysex(0, &[0xF0, 0x7D, 0x01, 0x02, 0xF7]);
    let ends = Events::from_iter([
        Event::note_off(0, 0, 62, 0),
        sysex,
        Event::new(10, EventData::NoteOff(note(6, 65))).on_port(1),
    ]);
    let silent = silence(QUANTUM);
    settle(&chain);
    serve(&mut endpoint, &silent, &[], &starts);
    settle(&chain);
    let (_, _, produced) = serve(&mut endpoint, &silent, &[], &ends);
    assert_eq!(produced.len(), 6, "{produced:?}");
    settle(&chain);
    let (_, _, produced) = serve(&mut endpoint, &silent, &[], &Events::new());
    // The system exclusive message comes back too.
    assert_eq!(produced.len(), 3, "{produced:?}");
    assert!(produced.iter().any(|event| event == sysex), "{produced:?}");

    chain.resync_realtime().unwrap();
    settle(&chain);
    let (played, _, produced) = serve(&mut endpoint, &silent, &[], &Events::new());
    assert_eq!(played, PRIMING);
    assert_eq!(
        produced,
        [
            Event::note_off(0, 0, 72, 0),
            Event::new(0, EventData::NoteOff(Note::new(0, 64, 0.0).with_id(5))),
        ]
    );
    // The reset under the resync ends, by key, the notes the slot sent, in the new
    // generation's first output.
    settle(&chain);
    let (played, _, produced) = serve(&mut endpoint, &silent, &[], &Events::new());
    assert_eq!(played, PROCESSED);
    assert_eq!(
        produced,
        [
            Event::note_off(0, 0, 72, 0),
            Event::new(0, EventData::NoteOff(Note::new(0, 64, 0.0))),
        ]
    );
    settle(&chain);
    let (played, _, produced) = serve(&mut endpoint, &silent, &[], &Events::new());
    assert_eq!((played, produced), (PROCESSED, Events::new()));

    // A new generation's first callback that fails leaves the note offs to the next one that
    // returns Ok, so an application that reads `produced` only then still ends the notes.
    settle(&chain);
    serve(&mut endpoint, &silent, &[], &starts);
    settle(&chain);
    let (played, _, _) = serve(&mut endpoint, &silent, &[], &Events::new());
    assert_eq!(played, PROCESSED);
    chain.resync_realtime().unwrap();
    let invalid = [AutomationEvent::new(1, ParameterChange::new(0, 0, 0.5))];
    let mut output = silence(QUANTUM);
    let [left, right] = &mut output;
    let mut produced = Events::for_block();
    settle(&chain);
    let failed = endpoint.process_audio_f32(
        &BlockContext::new(QUANTUM),
        &[&silent[0], &silent[1]],
        &mut [left, right],
        &invalid,
        &Events::new(),
        &mut produced,
    );
    assert!(matches!(failed, Err(Error::Input { .. })), "{failed:?}");
    assert_eq!(produced, Events::new());
    settle(&chain);
    let (played, _, produced) = serve(&mut endpoint, &silent, &[], &Events::new());
    assert_eq!(played, RESYNC);
    assert_eq!(produced.len(), 4, "{produced:?}");
    for ended in [
        Event::note_off(0, 0, 72, 0),
        Event::note_off(0, 0, 74, 0),
        Event::new(0, EventData::NoteOff(Note::new(0, 64, 0.0).with_id(5))),
        Event::new(0, EventData::NoteOff(Note::new(0, 65, 0.0).with_id(6))),
    ] {
        assert!(produced.iter().any(|event| event == ended), "{produced:?}");
    }
    assert_eq!(chain.realtime_status().unwrap().dropped_events, 0);
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_slot_prepared_again_drops_its_restart_request() {
    /// The CLAP delay fixture's parameter whose change makes it request a restart.
    const RESTART_MODE: u64 = 10;
    let restart = [AutomationEvent::new(
        0,
        ParameterChange::new(RESTART_MODE, 0, 0.5),
    )];
    let restart_required = |chain: &mut Chain| {
        chain.take_changes().unwrap().snapshot[0]
            .unwrap()
            .restart_required
    };

    // Offline, the request refuses blocks until the slot is prepared again.
    let plugin = delay(PluginFormat::Clap);
    let mut chain = spawn(std::slice::from_ref(&plugin));
    assert!(matches!(chain.reprepare_slot(0), Err(Error::NotPrepared)));
    prepare(&mut chain);
    chain.set_parameter(0, GAIN, 0.375).unwrap();
    let block = |chain: &mut Chain, automation: &[AutomationEvent]| {
        let input = sine(0);
        let mut output = silence(QUANTUM);
        let [left, right] = &mut output;
        chain.process_audio_f32(
            &BlockContext::new(QUANTUM),
            &[&input[0], &input[1]],
            &mut [left, right],
            automation,
            &Events::new(),
            &mut Events::for_block(),
        )
    };
    assert_eq!(
        block(&mut chain, &restart).unwrap_err().kind(),
        plughost::FailureKind::RestartRequired
    );
    assert!(restart_required(&mut chain));
    chain.reprepare_slot(0).unwrap();
    assert!(!restart_required(&mut chain));
    block(&mut chain, &[]).unwrap();
    let gain = chain.parameters(0).unwrap()[0].1;
    assert_eq!(gain, Some(0.375));

    // While the endpoint runs, the stream goes on through the request and the replacement, and
    // a request of the new instance waits too.
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    settle(&chain);
    serve(&mut endpoint, &sine(0), &restart, &Events::new());
    for index in 1..4 {
        assert_eq!(callback(&chain, &mut endpoint, &sine(index)).0, PROCESSED);
    }
    assert!(restart_required(&mut chain));
    assert!(chain.realtime_status().unwrap().restart_required);
    settle(&chain);
    chain.reprepare_slot(0).unwrap();
    assert!(!restart_required(&mut chain));
    // The first callback after it plays the quantum the old activation processed.
    for index in [100, 101] {
        callback(&chain, &mut endpoint, &sine(index));
    }
    assert!(!chain.realtime_status().unwrap().restart_required);
    settle(&chain);
    serve(&mut endpoint, &sine(4), &restart, &Events::new());
    for index in 5..9 {
        assert_eq!(callback(&chain, &mut endpoint, &sine(index)).0, PROCESSED);
    }
    assert!(restart_required(&mut chain));
    let status = chain.realtime_status().unwrap();
    assert!(!status.resync && status.failures == 0, "{status:?}");
    chain.stop_realtime().unwrap();
    chain.reprepare_slot(0).unwrap();
    block(&mut chain, &[]).unwrap();
}
