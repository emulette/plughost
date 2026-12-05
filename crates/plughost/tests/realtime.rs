//! Isolated realtime processing through real helper processes, driven by a synthetic audio
//! callback: each callback hands one quantum to the helper and plays the output of the quantum
//! submitted `latency` callbacks before, or the fallback. The manual driver leaves the helper far
//! more time than it needs for each quantum; the paced smoke test calls back at the audio rate
//! and skips ahead when it falls behind, as audio devices do, without asserting how many quanta
//! missed. Build the helper and the test plugins first (see `support`).

use std::thread;
use std::time::{Duration, Instant};

use plughost::{
    AutomationEvent, BlockContext, Chain, Error, Events, FailureKind, Fallback, FallbackReason,
    ParameterChange, PluginFormat, PluginRef, RealtimeConfig, RealtimeEndpoint, RealtimeOutput,
    StatePurpose, Timeouts,
};

mod support;

use support::{delay, delay_variant, prepare, routing, spawn, spawn_with, stereo_config};

const QUANTUM: usize = 128;
/// The delay fixture's latency, by which it passes its input through.
const LATENCY: usize = 480;
/// The time the manual driver leaves between callbacks.
const PACE: Duration = Duration::from_millis(10);
/// The process call the `stall-in-process` fixture holds up, counted from 0.
const STALL_AT: u64 = 8;

type Stereo = [Vec<f32>; 2];

fn silence(frames: usize) -> Stereo {
    [vec![0.0; frames], vec![0.0; frames]]
}

/// Callback `index`'s input: a different sine on each channel.
fn sine(index: usize) -> Stereo {
    let channel = |offset: f32| {
        (0..QUANTUM)
            .map(|frame| (((index * QUANTUM + frame) as f32) * 0.01 + offset).sin() * 0.5)
            .collect()
    };
    [channel(0.0), channel(1.0)]
}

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

/// One callback of the manual driver.
fn callback(endpoint: &mut RealtimeEndpoint, input: &Stereo) -> (RealtimeOutput, Stereo) {
    thread::sleep(PACE);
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

/// A started endpoint for the prepared chain.
fn started(chain: &mut Chain, config: &RealtimeConfig) -> RealtimeEndpoint {
    let endpoint = chain.realtime_endpoint(config).unwrap();
    chain.start_realtime().unwrap();
    endpoint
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

/// Without misses, the endpoint plays the plugin's offline output `latency` quanta later, from the
/// first output after priming on. The routing fixture has no latency, so its first output is not
/// silent.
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
        let (played, output) = callback(&mut endpoint, &sine(index));
        if index < 2 {
            assert_eq!(played, RealtimeOutput::Fallback(FallbackReason::Priming));
            assert_eq!(output, silence(QUANTUM));
            assert_eq!(endpoint.last_completion(), None);
            continue;
        }
        assert_eq!(played, RealtimeOutput::Processed, "callback {index}");
        // The helper completed the quantum well before the callback that played it.
        let completion = endpoint.last_completion().unwrap();
        assert!(
            completion > Duration::ZERO && completion < PACE,
            "{completion:?}"
        );
        assert_eq!(output, expected[index - 2], "callback {index}");
    }
    let status = chain.realtime_status().unwrap();
    assert!(status.running && !status.resync);
    assert_eq!(
        (
            status.callbacks,
            status.processed,
            status.missed,
            status.late
        ),
        (CALLBACKS as u64, CALLBACKS as u64 - 2, 0, 0)
    );
    assert_eq!(status.latency, whole);
    // The worker completed every quantum the endpoint played, each well within a callback.
    assert!(status.completions >= status.processed);
    assert!(status.longest_completion < PACE);
    assert!(status.completion_time >= status.longest_completion);
    chain.stop_realtime().unwrap();
    assert_eq!(
        callback(&mut endpoint, &sine(0)).0,
        RealtimeOutput::Fallback(FallbackReason::Stopped)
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
        let (output, samples) = callback(&mut endpoint, &input);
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
            chain.set_host_bypass(0, true).unwrap();
        }
        let input = sine(index);
        outputs.push(callback(&mut endpoint, &input).1);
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
        outputs.push(callback(&mut endpoint, &input).1);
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
        callback(&mut endpoint, &sine(index));
    }
    assert_eq!(chain.realtime_status().unwrap().processed, 3);

    chain.stop_realtime().unwrap();
    chain.reset().unwrap();
    chain.prepare_audio(&config).unwrap();
    // Preparing the chain again retired the endpoint for good.
    assert!(matches!(chain.start_realtime(), Err(Error::NotPrepared)));
    assert_eq!(chain.realtime_status(), None);
    assert_eq!(
        callback(&mut endpoint, &sine(4)).0,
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
    thread::sleep(PACE);
    automate(&mut endpoint, &sine(0), &automation);
    // The plugin goes on with its current activation, and the request is reported.
    for index in 1..6 {
        assert_eq!(
            callback(&mut endpoint, &sine(index)).0,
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
        callback(&mut endpoint, &sine(index));
    }
    let short = sine(3).map(|mut channel| {
        channel.truncate(QUANTUM / 2);
        channel
    });
    let resync = RealtimeOutput::Fallback(FallbackReason::Resync);
    assert_eq!(callback(&mut endpoint, &short).0, resync);
    assert_eq!(callback(&mut endpoint, &sine(4)).0, resync);
    let status = chain.realtime_status().unwrap();
    assert!(status.running && status.resync);
    assert_eq!((status.size_mismatches, status.processed), (1, 2));

    chain.stop_realtime().unwrap();
    chain.reset().unwrap();
    chain.start_realtime().unwrap();
    assert_eq!(
        callback(&mut endpoint, &sine(5)).0,
        RealtimeOutput::Fallback(FallbackReason::Priming)
    );
    assert_eq!(
        callback(&mut endpoint, &sine(6)).0,
        RealtimeOutput::Processed
    );
    let status = chain.realtime_status().unwrap();
    assert!(!status.resync);
    assert_eq!(status.processed, 3);
}

#[test]
#[ignore = "needs helper and the slow-process fixture (.ps1 or .sh build scripts)"]
fn the_completion_times_count_the_quanta_the_callback_missed() {
    /// The fixture sleeps this long in every eighth process call.
    const SLOW_FOR: Duration = Duration::from_millis(25);
    /// Longer than a quantum, so a quantum of the slow call's length is late, and shorter than
    /// the slow call, so the callback after it misses its output.
    const SLOW_PACE: Duration = Duration::from_millis(4);
    /// Enough for the callbacks after several slow calls, so one late wake-up of this thread
    /// does not hide every miss.
    const CALLBACKS: usize = 40;
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "slow-process", 0x1F)]);
    prepare(&mut chain);
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    for index in 0..CALLBACKS {
        // Spun, not slept: a busy runner's sleep can outlast the slow call and hide its miss.
        let paced = Instant::now() + SLOW_PACE;
        while Instant::now() < paced {
            std::hint::spin_loop();
        }
        serve(&mut endpoint, &sine(index));
    }
    thread::sleep(2 * SLOW_FOR);
    let status = chain.realtime_status().unwrap();
    assert!(status.missed > 0 && status.late > 0, "{status:?}");
    // The longest completion is one the callback missed: the endpoint never read it, and the
    // helper timed it all the same.
    assert!(status.longest_completion >= SLOW_FOR, "{status:?}");
    assert!(status.completions > status.processed, "{status:?}");
    assert!(status.completion_time > status.longest_completion);
    chain.stop_realtime().unwrap();
}

#[test]
#[ignore = "needs helper and the stall-in-process fixture (.ps1 or .sh build scripts)"]
fn a_stalled_plugin_misses_overflows_and_recovers_after_a_restart() {
    let mut stall = support::stall::Stall::new();
    let mut chain = spawn_with(
        &[delay_variant(PluginFormat::Clap, "stall-in-process", 0x18)],
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    let mut last = silence(QUANTUM);
    for index in 0..=STALL_AT as usize {
        last = callback(&mut endpoint, &sine(index)).1;
    }
    // The helper holds up the quantum just submitted; the next two callbacks miss its output and
    // the next one's, and the one after finds no free lane.
    stall.wait_until_entered();
    let (played, output) = callback(&mut endpoint, &sine(9));
    assert_eq!(played, RealtimeOutput::Fallback(FallbackReason::Missed));
    for channel in 0..2 {
        // The fallback ramps from the last sample played down to silence.
        let held = f64::from(last[channel][QUANTUM - 1]);
        assert_ne!(held, 0.0);
        assert_eq!(
            output[channel][0],
            (held * (1.0 - 1.0 / QUANTUM as f64)) as f32
        );
        assert_eq!(output[channel][QUANTUM - 1], 0.0);
    }
    assert_eq!(
        callback(&mut endpoint, &sine(10)).0,
        RealtimeOutput::Fallback(FallbackReason::Missed)
    );
    assert_eq!(
        callback(&mut endpoint, &sine(11)).0,
        RealtimeOutput::Fallback(FallbackReason::Resync)
    );
    // A busy runner can complete a quantum before the stall past its deadline too.
    let late_before = chain.realtime_status().unwrap().late;
    drop(stall);
    // The helper completes the three quanta it holds, each past its deadline.
    let started_waiting = Instant::now();
    while chain.realtime_status().unwrap().late < late_before + 3 {
        assert!(started_waiting.elapsed() < Duration::from_secs(10));
        thread::sleep(PACE);
    }
    let status = chain.realtime_status().unwrap();
    assert!(status.resync);
    assert_eq!(
        (
            status.processed,
            status.missed,
            status.overflows,
            status.late
        ),
        (STALL_AT, 2, 1, late_before + 3)
    );

    chain.stop_realtime().unwrap();
    chain.reset().unwrap();
    chain.start_realtime().unwrap();
    for index in 12..16 {
        let (played, output) = callback(&mut endpoint, &sine(index));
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
        &[delay_variant(PluginFormat::Vst3, "stall-in-state", 0x19)],
        &stall.identity(),
        Timeouts::default(),
    );
    prepare(&mut chain);
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM));
    // The fixture holds up the first save after it processed.
    for index in 0..2 {
        callback(&mut endpoint, &sine(index));
    }
    let saving = thread::spawn(move || {
        let state = chain.save_state(0, StatePurpose::Project);
        (chain, state)
    });
    // The plugin goes on processing while its component saves its state.
    stall.wait_until_entered();
    for index in 2..10 {
        let played = callback(&mut endpoint, &sine(index)).0;
        assert_eq!(played, RealtimeOutput::Processed, "callback {index}");
    }
    drop(stall);
    let (chain, state) = saving.join().unwrap();
    state.unwrap();
    assert_eq!(chain.realtime_status().unwrap().missed, 0);
}

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn paced_callbacks_play_the_offline_output() {
    const CALLBACKS: usize = 750;
    let expected = offline(&delay(PluginFormat::Clap), CALLBACKS);
    let mut chain = spawn(&[delay(PluginFormat::Clap)]);
    prepare(&mut chain);
    let mut endpoint = started(&mut chain, &RealtimeConfig::new(QUANTUM).with_latency(2));
    let period = Duration::from_secs_f64(QUANTUM as f64 / 48_000.0);
    let start = Instant::now();
    let mut slot = 0;
    let mut previous = RealtimeOutput::Fallback(FallbackReason::Priming);
    for index in 0..CALLBACKS {
        let due = start + period * slot;
        let now = Instant::now();
        if due > now {
            thread::sleep(due - now);
        }
        let (played, output) = serve(&mut endpoint, &sine(index));
        // A driver that fell behind skips to its next slot instead of calling back in a burst.
        let passed = (start.elapsed().as_secs_f64() / period.as_secs_f64()).ceil() as u32;
        slot = (slot + 1).max(passed);
        // A callback after a missed output fades in; the others, the first after the start too,
        // play the offline output exactly.
        if played == RealtimeOutput::Processed
            && previous != RealtimeOutput::Fallback(FallbackReason::Missed)
        {
            assert!(output == expected[index - 2], "callback {index}");
        }
        previous = played;
    }
    assert!(chain.realtime_status().unwrap().processed > 0);
}
