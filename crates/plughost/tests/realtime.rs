//! Isolated realtime processing through real helper processes, driven by a synthetic audio
//! callback: each callback hands one quantum to the helper and plays the output of the quantum
//! submitted `latency` callbacks before, or the fallback. The manual driver calls back once the
//! helper has completed every quantum submitted before; the paced smoke test calls back at the
//! audio rate and skips ahead when it falls behind, as audio devices do, without asserting how
//! many quanta missed. Build the helper and the test plugins first.

use std::thread;
use std::time::{Duration, Instant};

use plughost::{
    AutomationEvent, BlockContext, Chain, Error, Event, Events, FailureKind, Fallback,
    FallbackReason, InputError, Layout, ParameterChange, PluginFormat, PluginRef, RealtimeConfig,
    RealtimeEndpoint, RealtimeOutput, StatePurpose, Timeouts,
};

use plughost_device::audio::{AudioBlock, BufferFrames, FixedQuantum, VirtualCall, VirtualDevice};

mod support;

use support::realtime::{
    DEADLINE, LATENCY, PACE, QUANTUM, STALL_AT, Stereo, WAIT, settle, silence, sine, started,
    wait_for,
};
use support::{delay, delay_variant, prepare, routing, spawn, spawn_with, stereo_config};

/// Serves one callback in the endpoint's quantum, or in the input's length.
fn serve(endpoint: &mut RealtimeEndpoint, input: &Stereo) -> (RealtimeOutput, Stereo) {
    automate(endpoint, input, &[])
}

/// Serves one callback with `automation`.
fn automate(
    endpoint: &mut RealtimeEndpoint,
    input: &Stereo,
    automation: &[AutomationEvent],
) -> (RealtimeOutput, Stereo) {
    let frames = input[0].len();
    let mut output = silence(frames);
    let [left, right] = &mut output;
    let played = endpoint
        .process_audio_f32(
            &BlockContext::new(frames),
            &[&input[0], &input[1]],
            &mut [left, right],
            automation,
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    (played, output)
}

/// One callback of the manual driver, once the chain's helper has completed the quanta submitted
/// before.
fn callback(
    chain: &Chain,
    endpoint: &mut RealtimeEndpoint,
    input: &Stereo,
) -> (RealtimeOutput, Stereo) {
    settle(chain);
    serve(endpoint, input)
}

/// The plugin's output for each of `callbacks` sine quanta processed offline, one block each.
fn offline(plugin: &PluginRef, callbacks: usize) -> Vec<Stereo> {
    let mut chain = spawn(std::slice::from_ref(plugin));
    prepare(&mut chain);
    (0..callbacks)
        .map(|index| {
            let input = sine(index);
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

#[test]
#[ignore = "needs helper and the delay and routing fixtures (.ps1 or .sh build scripts)"]
fn clap_realtime_output_is_the_offline_output_latency_quanta_later() {
    offline_equivalence(delay(PluginFormat::Clap), LATENCY);
    offline_equivalence(routing(PluginFormat::Clap), 0);
}

#[test]
#[ignore = "needs helper and the delay and routing fixtures (.ps1 or .sh build scripts)"]
fn vst3_realtime_output_is_the_offline_output_latency_quanta_later() {
    offline_equivalence(delay(PluginFormat::Vst3), LATENCY);
    offline_equivalence(routing(PluginFormat::Vst3), 0);
}

/// A device whose calls hold up to as many quanta as the endpoint has quanta of latency loses none
/// of them: each has the time of the calls before it, not of the quanta before it in the same call.
#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_device_s_call_of_several_quanta_misses_none_at_as_many_quanta_of_latency() {
    const CALLS: usize = 40;
    for (frames, sizes) in [
        (BufferFrames::Fixed(QUANTUM), &[QUANTUM][..]),
        (BufferFrames::Fixed(3 * QUANTUM), &[3 * QUANTUM]),
        (BufferFrames::UpTo(300), &[300, 17, 256, 300, 129]),
    ] {
        let device = VirtualDevice::new(48_000.0, frames, 2, 2).unwrap();
        let mut chain = spawn(&[delay(PluginFormat::Clap)]);
        prepare(&mut chain);
        let config = RealtimeConfig::new(QUANTUM).with_latency(frames.quanta(QUANTUM));
        let mut endpoint = started(&mut chain, &config);
        let mut produced = Events::for_block();
        let layer = FixedQuantum::new(QUANTUM, &device.format(), move |block: &mut AudioBlock| {
            let context = BlockContext::new(block.frames());
            let input = block.input().unwrap();
            let input = [0, 1].map(|channel| input.channel(channel).unwrap());
            let mut channels = block.output().unwrap().channels_mut();
            let mut output = [(); 2].map(|()| channels.next().unwrap());
            endpoint
                .process_audio_f32(
                    &context,
                    &input,
                    &mut output,
                    &[],
                    &Events::new(),
                    &mut produced,
                )
                .unwrap();
        })
        .unwrap();
        let added = layer.latency();
        let stream = device.open().unwrap().start(layer).unwrap();

        let (mut given, mut played) = (Vec::new(), Vec::new());
        for frames in sizes.iter().copied().cycle().take(CALLS) {
            settle(&chain);
            let input: Vec<f32> = (given.len()..given.len() + frames)
                .map(|frame| (frame as f32 * 0.01).sin() * 0.5)
                .collect();
            let output = device
                .call(&VirtualCall::new(frames), &[&input, &input])
                .unwrap();
            given.extend(input);
            played.extend_from_slice(&output[0]);
        }
        let status = chain.realtime_status().unwrap();
        assert_eq!((status.missed, status.overflows), (0, 0), "{frames:?}");
        // The fixture passes its input on, so the output is the input after every latency told.
        let latency = status.latency as usize + added;
        assert!(
            played[..latency].iter().all(|sample| *sample == 0.0),
            "{frames:?}"
        );
        assert_eq!(
            played[latency..],
            given[..given.len() - latency],
            "{frames:?}"
        );
        drop(stream);
    }
}

/// Without misses, the endpoint plays the plugin's offline output `latency` quanta later, from the
/// first output after priming on. The routing fixture has no latency, so its first output is not
/// silent. The manual driver waits for each quantum, so how long the helper took to complete it
/// changes only the status's timings and late count, which a loaded machine raises.
fn offline_equivalence(plugin: PluginRef, plugin_latency: usize) {
    const CALLBACKS: usize = 24;
    let expected = offline(&plugin, CALLBACKS);
    let mut chain = spawn(&[plugin]);
    prepare(&mut chain);
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM).with_latency(2))
        .unwrap();
    let whole = (plugin_latency + 2 * QUANTUM) as u32;
    assert_eq!(chain.start_realtime().unwrap(), whole);
    for index in 0..CALLBACKS {
        let (played, output) = callback(&chain, &mut endpoint, &sine(index));
        if index < 2 {
            assert_eq!(played, RealtimeOutput::Fallback(FallbackReason::Priming));
            assert_eq!(output, silence(QUANTUM));
            assert_eq!(endpoint.last_completion(), None);
            continue;
        }
        assert_eq!(played, RealtimeOutput::Processed, "callback {index}");
        assert!(endpoint.last_completion().unwrap() > Duration::ZERO);
        assert_eq!(output, expected[index - 2], "callback {index}");
    }
    let status = chain.realtime_status().unwrap();
    assert!(status.running && !status.resync);
    assert_eq!(
        (status.callbacks, status.processed, status.missed),
        (CALLBACKS as u64, CALLBACKS as u64 - 2, 0)
    );
    assert_eq!(status.latency, whole);
    // The worker completed every quantum the endpoint played.
    assert!(status.completions >= status.processed);
    assert!(status.completion_time >= status.longest_completion);
    chain.stop_realtime().unwrap();
    assert_eq!(
        callback(&chain, &mut endpoint, &sine(0)).0,
        RealtimeOutput::Fallback(FallbackReason::Stopped)
    );
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn an_endpoint_starts_at_a_sample_rate_whose_quanta_outlast_a_duration() {
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    let config = chain
        .main_bus_config(1e-300, 512, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let _endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    chain.start_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the latency-overflow fixture (.ps1 or .sh build scripts)"]
fn a_dry_fallback_longer_than_the_alignment_budget_is_refused() {
    // The fixture reports a latency of u32::MAX samples, which the dry path would delay by.
    let mut chain = spawn(&[delay_variant(PluginFormat::Vst3, "latency-overflow")]);
    prepare(&mut chain);
    // The silent fallback delays nothing.
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
        .unwrap();
    let dry = RealtimeConfig::new(QUANTUM).with_fallback(Fallback::Dry);
    assert!(matches!(
        chain.realtime_endpoint(&dry),
        Err(Error::Input {
            slot: None,
            error: InputError::RealtimeDry,
        })
    ));
    // The refusal left the endpoint created before as it was.
    chain.start_realtime().unwrap();
    let played: Vec<_> = (0..3)
        .map(|_| callback(&chain, &mut endpoint, &silence(QUANTUM)).0)
        .collect();
    assert_eq!(
        played.last(),
        Some(&RealtimeOutput::Processed),
        "{played:?}"
    );
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn the_dry_fallback_lines_up_with_the_processed_output() {
    const START: usize = 8;
    const STOP: usize = 18;
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    prepare(&mut chain);
    let config = RealtimeConfig::new(QUANTUM).with_fallback(Fallback::Dry);
    let mut endpoint = chain.realtime_endpoint(&config).unwrap();
    // Impulses whose delayed copies fall on neither edge of a callback, so a fallback has no step
    // to ramp out of, at levels every crossfade gain keeps exact. The plugin hears only what was
    // submitted, so the callbacks whose delayed input the first output covers are silent.
    let impulses = |index: usize| {
        let mut input = silence(QUANTUM);
        if index < 3 || (START..STOP).contains(&index) {
            input[index % 2][37] = 0.5;
            input[(index + 1) % 2][90] = -0.25;
        }
        input
    };
    let mut played = Vec::new();
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for index in 0..24 {
        match index {
            START => {
                chain.start_realtime().unwrap();
            }
            STOP => chain.stop_realtime().unwrap(),
            _ => {}
        }
        let input = impulses(index);
        let (output, samples) = callback(&chain, &mut endpoint, &input);
        played.push(output);
        inputs.push(input);
        outputs.push(samples);
    }
    let stopped = RealtimeOutput::Fallback(FallbackReason::Stopped);
    assert!(played[..START].iter().all(|&output| output == stopped));
    assert_eq!(
        played[START],
        RealtimeOutput::Fallback(FallbackReason::Priming)
    );
    assert!(
        played[START + 1..STOP]
            .iter()
            .all(|&output| output == RealtimeOutput::Processed)
    );
    assert!(played[STOP..].iter().all(|&output| output == stopped));
    // Whichever source a callback played, it played the input delayed by the whole latency.
    let delay = LATENCY + QUANTUM;
    let nonzero = |quanta: &[Stereo], channel: usize, shift: usize| -> Vec<(usize, f32)> {
        quanta
            .iter()
            .flat_map(|quantum| quantum[channel].iter().copied())
            .enumerate()
            .filter(|&(_, sample)| sample != 0.0)
            .map(|(frame, sample)| (frame + shift, sample))
            .filter(|&(frame, _)| frame < quanta.len() * QUANTUM)
            .collect()
    };
    for channel in 0..2 {
        assert_eq!(
            nonzero(&outputs, channel, 0),
            nonzero(&inputs, channel, delay),
            "channel {channel}"
        );
    }
}

/// The delay fixture at half gain in a prepared chain, its host bypass `bypassed`, with a started
/// endpoint of one quantum's latency.
fn half_delay(bypassed: bool) -> (Chain, RealtimeEndpoint) {
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    chain.set_parameter(0, 0, 0.5).unwrap();
    prepare(&mut chain);
    chain.set_host_bypass(0, bypassed).unwrap();
    let endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    (chain, endpoint)
}

/// The callbacks' output and input on `channel`, each as one stream, with the input delayed by
/// the delay fixture's latency and the endpoint's quantum.
fn streams(outputs: &[Stereo], inputs: &[Stereo], channel: usize) -> (Vec<f32>, Vec<f32>) {
    let output: Vec<f32> = outputs
        .iter()
        .flat_map(|quantum| quantum[channel].clone())
        .collect();
    let delayed = std::iter::repeat_n(0.0, LATENCY + QUANTUM)
        .chain(inputs.iter().flat_map(|quantum| quantum[channel].clone()))
        .take(output.len())
        .collect();
    (output, delayed)
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn host_bypass_crossfades_under_a_running_endpoint() {
    const SWITCH: usize = 12;
    const CALLBACKS: usize = 30;
    let (mut chain, mut endpoint) = half_delay(false);
    let latency = chain.realtime_status().unwrap().latency;
    let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
    for index in 0..CALLBACKS {
        if index == SWITCH {
            // The bypass applies from the next quantum the worker takes on.
            settle(&chain);
            chain.set_host_bypass(0, true).unwrap();
        }
        let input = sine(index);
        outputs.push(callback(&chain, &mut endpoint, &input).1);
        inputs.push(input);
    }
    let status = chain.realtime_status().unwrap();
    assert!(!status.resync && status.failures == 0, "{status:?}");
    assert_eq!((status.latency, status.missed), (latency, 0));
    assert_eq!(chain.latency() as usize, LATENCY);
    for channel in 0..2 {
        let (output, delayed) = streams(&outputs, &inputs, channel);
        // Up to the switch, half the delayed input; well after it, the delayed input exactly.
        let switched = (SWITCH + 1) * QUANTUM;
        for frame in 0..switched {
            assert_eq!(output[frame], delayed[frame] * 0.5, "frame {frame}");
        }
        let settled = switched + 2 * LATENCY;
        assert_eq!(output[settled..], delayed[settled..]);
        // In between, the crossfade moves in small steps and passes through the levels between.
        let ramp = &output[switched - 1..settled];
        assert!(
            ramp.windows(2).all(|pair| (pair[1] - pair[0]).abs() < 0.01),
            "channel {channel}"
        );
        let between = (switched..settled).filter(|&frame| {
            let (sample, dry) = (output[frame], delayed[frame]);
            dry.abs() > 0.1 && (sample - dry).abs() > 1e-4 && (sample - dry * 0.5).abs() > 1e-4
        });
        assert!(between.count() > LATENCY / 2, "channel {channel}");
    }
    chain.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn restoring_a_host_bypassed_slot_under_a_running_endpoint_leaves_no_gap() {
    let (mut chain, mut endpoint) = half_delay(true);
    let state = chain.save_state(0, StatePurpose::Project).unwrap();
    let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
    for index in 0..24 {
        // Same latency: the slot keeps the dry history its fresh instance does not have.
        if index == 10 {
            chain
                .restore_state(0, &state, StatePurpose::Project)
                .unwrap();
        }
        let input = sine(index);
        outputs.push(callback(&chain, &mut endpoint, &input).1);
        inputs.push(input);
    }
    assert!(!chain.realtime_status().unwrap().resync);
    for channel in 0..2 {
        let (output, delayed) = streams(&outputs, &inputs, channel);
        assert_eq!(output, delayed, "channel {channel}");
    }
    chain.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn reconfiguring_the_chain_under_a_running_endpoint_is_refused() {
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    prepare(&mut chain);
    let config = stereo_config(&mut chain);
    let state = chain.save_state(0, StatePurpose::Project).unwrap();
    let gain = chain.parameters(0).unwrap()[0].0.id;
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    let running = |result: Result<(), Error>| matches!(result, Err(Error::RealtimeRunning));
    assert!(running(chain.reset()));
    assert!(running(chain.reprepare()));
    assert!(running(chain.prepare_audio(&config).map(|_| ())));
    let input = sine(0);
    let mut output = silence(QUANTUM);
    let [left, right] = &mut output;
    assert!(running(chain.process_audio_f32(
        &BlockContext::new(QUANTUM),
        &[&input[0], &input[1]],
        &mut [left, right],
        &[],
        &Events::new(),
        &mut Events::for_block(),
    )));
    assert!(running(
        chain
            .realtime_endpoint(&RealtimeConfig::new(QUANTUM))
            .map(|_| ())
    ));
    // Changes of the slots unprepare the chain, which a running endpoint processes.
    let slot = plughost::ChainSlot::from(delay(PluginFormat::Clap));
    assert!(running(chain.insert_slot(1, &slot)));
    assert!(running(chain.replace_slot(0, &slot)));
    assert!(running(chain.remove_slot(0)));
    assert!(running(chain.move_slot(0, 0)));
    assert_eq!(chain.plugins().len(), 1);
    // Parameter edits and replacements of a slot's instance reach the running chain between
    // quanta.
    chain.set_parameter(0, gain, 0.25).unwrap();
    chain
        .restore_state(0, &state, StatePurpose::Project)
        .unwrap();
    chain.reprepare_slot(0).unwrap();
    for index in 0..4 {
        callback(&chain, &mut endpoint, &sine(index));
    }
    assert_eq!(chain.realtime_status().unwrap().processed, 3);

    chain.stop_realtime().unwrap();
    chain.reset().unwrap();
    chain.prepare_audio(&config).unwrap();
    // Preparing the chain again retired the endpoint for good.
    assert!(matches!(chain.start_realtime(), Err(Error::NotPrepared)));
    assert_eq!(chain.realtime_status(), None);
    assert_eq!(
        callback(&chain, &mut endpoint, &sine(4)).0,
        RealtimeOutput::Fallback(FallbackReason::Stopped)
    );
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_restart_request_waits_while_the_endpoint_runs() {
    /// The CLAP delay fixture's parameter whose change makes it request a restart.
    const RESTART_MODE: u64 = 10;
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    prepare(&mut chain);
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    let automation = [AutomationEvent::new(
        0,
        ParameterChange::new(RESTART_MODE, 0, 0.5),
    )];
    automate(&mut endpoint, &sine(0), &automation);
    // The plugin goes on with its current activation, and the request is reported.
    for index in 1..6 {
        assert_eq!(
            callback(&chain, &mut endpoint, &sine(index)).0,
            RealtimeOutput::Processed,
            "callback {index}"
        );
    }
    let status = chain.realtime_status().unwrap();
    assert!(!status.resync && status.failures == 0, "{status:?}");
    assert!(
        chain.take_changes().unwrap().snapshot[0]
            .unwrap()
            .restart_required
    );

    // Once the endpoint stops, the chain refuses to process until it is prepared again.
    chain.stop_realtime().unwrap();
    let input = sine(6);
    let mut output = silence(QUANTUM);
    let [left, right] = &mut output;
    let mut process = |chain: &mut Chain| {
        chain.process_audio_f32(
            &BlockContext::new(QUANTUM),
            &[&input[0], &input[1]],
            &mut [&mut *left, &mut *right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
    };
    assert_eq!(
        process(&mut chain).unwrap_err().kind(),
        FailureKind::RestartRequired
    );
    chain.reprepare().unwrap();
    process(&mut chain).unwrap();
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_callback_of_another_size_resyncs_until_the_endpoint_restarts() {
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    prepare(&mut chain);
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    for index in 0..3 {
        callback(&chain, &mut endpoint, &sine(index));
    }
    let short = sine(3).map(|mut channel| {
        channel.truncate(QUANTUM / 2);
        channel
    });
    let resync = RealtimeOutput::Fallback(FallbackReason::Resync);
    assert_eq!(callback(&chain, &mut endpoint, &short).0, resync);
    assert_eq!(callback(&chain, &mut endpoint, &sine(4)).0, resync);
    let status = chain.realtime_status().unwrap();
    assert!(status.running && status.resync);
    assert_eq!((status.size_mismatches, status.processed), (1, 2));

    chain.stop_realtime().unwrap();
    chain.reset().unwrap();
    chain.start_realtime().unwrap();
    assert_eq!(
        callback(&chain, &mut endpoint, &sine(5)).0,
        RealtimeOutput::Fallback(FallbackReason::Priming)
    );
    assert_eq!(
        callback(&chain, &mut endpoint, &sine(6)).0,
        RealtimeOutput::Processed
    );
    let status = chain.realtime_status().unwrap();
    assert!(!status.resync);
    assert_eq!(status.processed, 3);
}

#[test]
#[ignore = "needs helper and the stall-in-process fixture (.ps1 or .sh build scripts)"]
fn the_completion_times_count_the_quanta_the_callback_missed() {
    let mut stall = support::stall::Stall::new();
    let mut chain = spawn_with(
        &[delay_variant(PluginFormat::Clap, "stall-in-process")],
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    for index in 0..=STALL_AT {
        callback(&chain, &mut endpoint, &sine(index));
    }
    // The quantum just submitted is the one the helper holds up, so it is older than this.
    let submitted = Instant::now();
    stall.wait_until_entered();
    assert_eq!(
        serve(&mut endpoint, &sine(STALL_AT + 1)).0,
        RealtimeOutput::Fallback(FallbackReason::Missed)
    );
    // Held past its deadline and past the longest completion of the quanta the callback played.
    let before = chain.realtime_status().unwrap();
    #[expect(
        clippy::disallowed_methods,
        reason = "holds the quantum past its deadline; the delay is the case"
    )]
    thread::sleep(before.longest_completion.max(DEADLINE));
    let held = submitted.elapsed();
    drop(stall);
    // The helper completes the quanta it held after the callbacks stopped.
    settle(&chain);
    let status = chain.realtime_status().unwrap();
    assert!(status.missed > 0 && status.late > 0, "{status:?}");
    // The longest completion is one the callback missed: the endpoint never read it, and the
    // helper timed it all the same.
    assert!(
        status.longest_completion >= held && status.longest_completion > before.longest_completion,
        "{status:?}"
    );
    assert!(status.completions > status.processed, "{status:?}");
    assert!(status.completion_time > status.longest_completion);
    chain.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the busy-process fixture (.ps1 or .sh build scripts)"]
fn the_processing_time_is_the_plugins_and_leaves_out_the_helpers_wake_up() {
    /// The fixture spins this long in every process call.
    const BUSY_FOR: Duration = Duration::from_millis(1);
    const CALLBACKS: usize = 200;
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "busy-process")]);
    prepare(&mut chain);
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    let (mut processing, mut completion) = (Vec::new(), Vec::new());
    for index in 0..CALLBACKS {
        if callback(&chain, &mut endpoint, &sine(index)).0 != RealtimeOutput::Processed {
            assert_eq!(endpoint.last_processing(), None);
            continue;
        }
        let (processed, completed) = (
            endpoint.last_processing().unwrap(),
            endpoint.last_completion().unwrap(),
        );
        // However late the helper woke or was held up, the spin is a part of the processing,
        // and the processing a part of the completion.
        assert!(
            processed >= BUSY_FOR && processed < completed,
            "{processed:?} against {completed:?}"
        );
        processing.push(processed);
        completion.push(completed);
    }
    assert!(!processing.is_empty());
    // A loaded machine can hold up any quantum, so the times are compared with each other only.
    let median = |times: &mut Vec<Duration>| {
        times.sort();
        times[times.len() / 2]
    };
    let (processing, completion) = (median(&mut processing), median(&mut completion));
    assert!(
        processing < completion,
        "{processing:?} against {completion:?}"
    );
    let status = chain.realtime_status().unwrap();
    assert!(status.longest_processing >= BUSY_FOR, "{status:?}");
    assert!(
        status.longest_processing < status.longest_completion
            && status.processing_time < status.completion_time,
        "{status:?}"
    );
    chain.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the stall-in-process fixture (.ps1 or .sh build scripts)"]
fn a_stalled_plugin_misses_overflows_and_recovers_after_a_restart() {
    let mut stall = support::stall::Stall::new();
    let mut chain = spawn_with(
        &[delay_variant(PluginFormat::Clap, "stall-in-process")],
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    let mut last = silence(QUANTUM);
    for index in 0..=STALL_AT {
        last = callback(&chain, &mut endpoint, &sine(index)).1;
    }
    // The helper holds up the quantum just submitted; the next two callbacks miss its output and
    // the next one's, and the one after finds no free lane.
    stall.wait_until_entered();
    let (played, output) = serve(&mut endpoint, &sine(9));
    assert_eq!(played, RealtimeOutput::Fallback(FallbackReason::Missed));
    for channel in 0..2 {
        // The fallback ramps from the last sample played down to silence; the ramp's shape is
        // the endpoint's own.
        let held = last[channel][QUANTUM - 1];
        let ramp = &output[channel];
        assert_ne!(held, 0.0);
        assert!(ramp[0].signum() == held.signum() && ramp[0].abs() <= held.abs());
        assert!(ramp.windows(2).all(|pair| pair[1].abs() <= pair[0].abs()));
        assert_eq!(ramp[QUANTUM - 1], 0.0);
    }
    assert_eq!(
        serve(&mut endpoint, &sine(10)).0,
        RealtimeOutput::Fallback(FallbackReason::Missed)
    );
    assert_eq!(
        serve(&mut endpoint, &sine(11)).0,
        RealtimeOutput::Fallback(FallbackReason::Resync)
    );
    // A busy runner can complete a quantum before the stall past its deadline too.
    let late_before = chain.realtime_status().unwrap().late;
    // Released once the last of them is past its deadline.
    #[expect(
        clippy::disallowed_methods,
        reason = "holds the quanta past their deadline; the delay is the case"
    )]
    thread::sleep(DEADLINE);
    drop(stall);
    // The helper completes the three quanta it holds, each past its deadline.
    wait_for(&chain, |status| status.late >= late_before + 3);
    let status = chain.realtime_status().unwrap();
    assert!(status.resync);
    assert_eq!(
        (
            status.processed,
            status.missed,
            status.overflows,
            status.late
        ),
        (STALL_AT as u64, 2, 1, late_before + 3)
    );

    chain.stop_realtime().unwrap();
    chain.reset().unwrap();
    chain.start_realtime().unwrap();
    for index in 12..16 {
        let (played, output) = callback(&chain, &mut endpoint, &sine(index));
        let wanted = if index == 12 {
            RealtimeOutput::Fallback(FallbackReason::Priming)
        } else {
            RealtimeOutput::Processed
        };
        assert_eq!(played, wanted, "callback {index}");
        // The reset plugin's delay line starts empty; the stalled generation's late outputs, still
        // in the lanes, are not played.
        assert_eq!(output, silence(QUANTUM), "callback {index}");
    }
    assert!(!chain.realtime_status().unwrap().resync);
}

#[test]
#[ignore = "needs helper and the stall-in-state fixture (.ps1 or .sh build scripts)"]
fn a_slow_state_save_does_not_hold_up_the_endpoint() {
    let mut stall = support::stall::Stall::new();
    let mut chain = spawn_with(
        &[delay_variant(PluginFormat::Vst3, "stall-in-state")],
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    // The fixture holds up the first save after it processed.
    for index in 0..2 {
        callback(&chain, &mut endpoint, &sine(index));
    }
    let saving = thread::spawn(move || {
        let state = chain.save_state(0, StatePurpose::Project);
        (chain, state)
    });
    // The plugin goes on processing while its component saves its state: the endpoint plays an
    // output of a quantum submitted after the save began. The saving thread holds the chain, so
    // the callbacks keep the pace instead of reading its status; those whose output the helper
    // had not completed play a missed fallback.
    stall.wait_until_entered();
    let deadline = Instant::now() + WAIT;
    let mut missed = 0;
    for index in 2.. {
        assert!(Instant::now() < deadline, "callback {index}");
        #[expect(
            clippy::disallowed_methods,
            reason = "paces the callbacks as an audio device does"
        )]
        thread::sleep(PACE);
        match serve(&mut endpoint, &sine(index)).0 {
            RealtimeOutput::Processed if index > 2 => break,
            RealtimeOutput::Processed => {}
            played => {
                assert_eq!(played, RealtimeOutput::Fallback(FallbackReason::Missed));
                missed += 1;
            }
        }
    }
    drop(stall);
    let (chain, state) = saving.join().unwrap();
    state.unwrap();
    assert_eq!(chain.realtime_status().unwrap().missed, missed);
}

/// The controllers the `midi-learn` fixture's MIDI learn was given, as it saves them: event bus,
/// channel, controller number, and whether on the helper's main thread. Taking the parameter
/// events first has the helper idle its plugins, which delivers what the worker queued.
fn learned(chain: &mut Chain) -> Vec<(i32, i16, i16, bool)> {
    let _ = chain.take_parameter_events(0).unwrap();
    let state = chain.save_state(0, StatePurpose::Project).unwrap();
    state
        .controller()
        .unwrap_or_default()
        .as_chunks::<9>()
        .0
        .iter()
        .map(|record| {
            (
                i32::from_le_bytes(record[..4].try_into().unwrap()),
                i16::from_le_bytes(record[4..6].try_into().unwrap()),
                i16::from_le_bytes(record[6..8].try_into().unwrap()),
                record[8] == 1,
            )
        })
        .collect()
}

#[test]
#[ignore = "needs helper and the midi-learn fixture (.ps1 or .sh build scripts)"]
fn only_an_endpoint_with_midi_learn_passes_unassigned_controllers_to_it() {
    // Controller 7 is mapped to the delay's gain; controller 20 is not.
    let controllers = Events::from_iter([
        Event::control_change(0, 0, 7, 64),
        Event::control_change(1, 3, 20, 10),
    ]);
    let mut chain = spawn(&[delay_variant(PluginFormat::Vst3, "midi-learn")]);
    prepare(&mut chain);
    let offline = |chain: &mut Chain| {
        let input = sine(0);
        let mut output = silence(QUANTUM);
        let [left, right] = &mut output;
        chain
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &[&input[0], &input[1]],
                &mut [left, right],
                &[],
                &controllers,
                &mut Events::for_block(),
            )
            .unwrap();
    };
    let live = |chain: &mut Chain, config: &RealtimeConfig| {
        let mut endpoint = started(chain, config);
        let mut output = silence(QUANTUM);
        let [left, right] = &mut output;
        let input = sine(0);
        endpoint
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &[&input[0], &input[1]],
                &mut [left, right],
                &[],
                &controllers,
                &mut Events::for_block(),
            )
            .unwrap();
        wait_for(chain, |status| status.completions > 0);
        let learned = learned(chain);
        chain.stop_realtime().unwrap();
        learned
    };
    offline(&mut chain);
    assert!(learned(&mut chain).is_empty());
    assert!(live(&mut chain, &RealtimeConfig::new(QUANTUM)).is_empty());
    let config = RealtimeConfig::new(QUANTUM).with_midi_learn(true);
    assert_eq!(live(&mut chain, &config), [(0, 3, 20, true)]);
    // Blocks processed after the endpoint stopped are not live input.
    offline(&mut chain);
    assert_eq!(learned(&mut chain), [(0, 3, 20, true)]);
}

/// An Audio Unit's render context observer, which the system calls on the render thread before a
/// render in another workgroup than the last, is told of a workgroup each time the endpoint
/// starts, as the worker joins one of its own, and of none once blocks are processed again after
/// it stops.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs helper and the AU test bundle fixtures (.sh build script)"]
fn an_audio_unit_is_told_of_the_realtime_worker_s_workgroup_and_of_its_end() {
    // The fixture's read-only parameters: how many workgroups it was told of, in a range of 0 to
    // `MAX_COUNT`, and whether the last context had one.
    const WORKGROUPS: u64 = 2;
    const IN_WORKGROUP: u64 = 3;
    const MAX_COUNT: f64 = 1000.0;
    let cache = tempfile::tempdir().unwrap();
    let scanned = plughost::Scanner::new(&support::helper(), &cache.path().join("cache.json"))
        .inspect(&support::plugins().join("plughost-test-au-workgroup.component"))
        .unwrap();
    let plugins = scanned.plugins();
    let [(plugin, _)] = plugins.as_slice() else {
        panic!("expected one class, scanned {:?}", scanned.outcome);
    };
    let mut chain = spawn(std::slice::from_ref(plugin));
    prepare(&mut chain);
    let workgroups = |chain: &mut Chain| {
        (chain.parameter_value(0, WORKGROUPS).unwrap().unwrap() * MAX_COUNT).round()
    };
    let in_workgroup = |chain: &mut Chain| chain.parameter_value(0, IN_WORKGROUP).unwrap();
    support::block(&mut chain, QUANTUM, 0.5);
    let mut endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(QUANTUM).with_latency(2))
        .unwrap();
    for run in 1..=2 {
        let before = workgroups(&mut chain);
        chain.start_realtime().unwrap();
        for index in 0..4 {
            callback(&chain, &mut endpoint, &sine(index));
        }
        chain.stop_realtime().unwrap();
        assert!(workgroups(&mut chain) > before, "run {run}");
        assert_eq!(in_workgroup(&mut chain), Some(1.0), "run {run}");
        support::block(&mut chain, QUANTUM, 0.5);
        assert_eq!(in_workgroup(&mut chain), Some(0.0), "run {run}");
    }
}
