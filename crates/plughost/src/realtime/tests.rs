//! The callback's side of recovery, without a helper: the callback takes a recovered chain's ring
//! when the generation recovery started begins, and hands back the ring it replaces, which only
//! the control thread frees.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use plughost_core::ipc::shared::SlotConfig;
use plughost_core::ipc::shared::clock;
use plughost_core::ipc::shared::realtime::{Finished, Quantum, Ring, RingDescriptor};
use plughost_core::render::Tail;
use plughost_core::{
    AudioBusConfig, BlockContext, Event, Events, FailureKind, Layout, ProcessMode,
    RoutedChainConfig, SampleFormat, SlotAudioConfig,
};

use super::{
    DryDelay, Fallback, FallbackReason, RealtimeConfig, RealtimeEndpoint, RealtimeFailure,
    RealtimeOutput, State, add_saturating,
};

const QUANTUM: usize = 64;

fn ring(first: u64) -> Ring {
    slot_ring(first, 0)
}

/// A ring with `event_slots` slot output event regions.
fn slot_ring(first: u64, event_slots: usize) -> Ring {
    Ring::new(RingDescriptor {
        control: first,
        first_lane: first + 1,
        lanes: 3,
        config: SlotConfig {
            sample_format: SampleFormat::F32,
            max_frames: QUANTUM,
            input_channels: 2,
            output_channels: 2,
            event_slots,
        },
    })
    .unwrap()
}

/// A stereo effect's configuration.
fn chain() -> RoutedChainConfig {
    RoutedChainConfig::new(
        48_000.0,
        QUANTUM,
        SampleFormat::F32,
        vec![Layout::Stereo],
        vec![SlotAudioConfig::new(
            Vec::new(),
            vec![AudioBusConfig::new(0, Layout::Stereo, true)],
        )],
    )
    .with_mode(ProcessMode::Realtime)
    .with_event_inputs(1)
}

fn call(endpoint: &mut RealtimeEndpoint) -> RealtimeOutput {
    let input = [0.5f32; QUANTUM];
    let mut left = [0.0f32; QUANTUM];
    let mut right = [0.0f32; QUANTUM];
    endpoint
        .process_audio_f32(
            &BlockContext::new(QUANTUM),
            &[&input, &input],
            &mut [&mut left, &mut right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap()
}

#[test]
fn callback_swaps_in_a_recovered_ring() {
    let priming = RealtimeOutput::Fallback(FallbackReason::Priming);
    let state = Arc::new(State::default());
    let old = ring(1);
    let old_control = old.control();
    let config = RealtimeConfig::new(QUANTUM);
    let mut endpoint = RealtimeEndpoint::new(old, Arc::clone(&state), &config, &chain(), None);
    state.start(1, 0, 0);
    assert_eq!(call(&mut endpoint), priming);
    assert_eq!(old_control.progress().0, 1);

    // Recovery stops the submissions, then starts the next generation with a new ring.
    state.suspend();
    assert_eq!(
        call(&mut endpoint),
        RealtimeOutput::Fallback(FallbackReason::Resync)
    );
    let new = ring(10);
    let new_control = new.control();
    state.send_ring(Box::new(new));
    state.start(2, 0, 0);
    assert_eq!(call(&mut endpoint), priming);
    assert_eq!(
        call(&mut endpoint),
        RealtimeOutput::Fallback(FallbackReason::Missed)
    );
    assert_eq!(new_control.progress().0, 2);
    assert_eq!(old_control.progress().0, 1);

    // The callback handed the old ring back without freeing it; the control thread frees it.
    assert_eq!(Arc::strong_count(&old_control), 2);
    state.reclaim();
    assert_eq!(Arc::strong_count(&old_control), 1);

    // A start without a ring keeps the callback's, numbering quanta from 1 again.
    state.stop();
    state.start(3, 0, 0);
    assert_eq!(call(&mut endpoint), priming);
    assert_eq!(new_control.progress().0, 1);
    assert_eq!(Arc::strong_count(&new_control), 2);
}

#[test]
fn dry_callback_longer_than_the_line_pads_with_silence() {
    let state = Arc::new(State::default());
    let config = RealtimeConfig::new(QUANTUM).with_fallback(Fallback::Dry);
    // One quantum of added latency over a chain latency of 0: the line holds two quanta.
    let line = Box::new(DryDelay::new(2, 2 * QUANTUM));
    let mut endpoint =
        RealtimeEndpoint::new(ring(1), Arc::clone(&state), &config, &chain(), Some(line));
    state.start(1, 0, QUANTUM as u64);

    let frames = 4 * QUANTUM;
    let input: Vec<f32> = (0..frames).map(|frame| frame as f32).collect();
    let mut left = vec![1.0f32; frames];
    let mut right = vec![1.0f32; frames];
    let played = endpoint
        .process_audio_f32(
            &BlockContext::new(frames),
            &[&input, &input],
            &mut [&mut left, &mut right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();

    assert_eq!(played, RealtimeOutput::Fallback(FallbackReason::Resync));
    assert_eq!(
        state
            .status(Default::default(), Default::default(), 0)
            .size_mismatches,
        1
    );
    // The line holds the last two quanta of input. Delayed by one quantum, the older of them
    // plays in the callback's last quantum; what would play before it is no longer held.
    let held = frames - QUANTUM;
    for channel in [&left, &right] {
        assert!(channel[..held].iter().all(|&sample| sample == 0.0));
        assert!(
            channel[held..]
                .iter()
                .zip(held - QUANTUM..)
                .all(|(&sample, source)| sample == source as f32)
        );
    }
}

#[test]
fn stop_and_suspend_halt_the_generation_a_late_call_may_still_follow() {
    let state = State::default();
    state.start(1, 0, 0);
    state.stop();
    assert!(state.halted(1));
    state.start(2, 0, 0);
    assert!(!state.halted(2));
    state.suspend();
    assert!(state.halted(2));
}

#[test]
fn a_failure_in_a_slot_the_chain_does_not_have_is_a_protocol_failure() {
    let state = Arc::new(State::default());
    let mut ring = ring(1);
    // The worker's report on the first quantum, which the callback reads one quantum later.
    ring.fail(1, 1, None, Some(99), FailureKind::Processing)
        .unwrap();
    let config = RealtimeConfig::new(QUANTUM);
    let mut endpoint = RealtimeEndpoint::new(ring, Arc::clone(&state), &config, &chain(), None);
    state.start(1, 0, 0);
    assert_eq!(
        call(&mut endpoint),
        RealtimeOutput::Fallback(FallbackReason::Priming)
    );
    assert_eq!(
        call(&mut endpoint),
        RealtimeOutput::Fallback(FallbackReason::Resync)
    );
    let status = state.status(Default::default(), Default::default(), 0);
    assert_eq!(status.failures, 1);
    assert_eq!(
        status.last_failure,
        Some(RealtimeFailure {
            slot: None,
            kind: FailureKind::Protocol,
        })
    );
}

#[test]
fn the_last_failure_keeps_its_kind() {
    let state = State::default();
    for kind in [FailureKind::Cancelled, FailureKind::NoDisplay] {
        state.fail(Some(0), kind);
        let status = state.status(Default::default(), Default::default(), 0);
        assert_eq!(
            status.last_failure,
            Some(RealtimeFailure {
                slot: Some(0),
                kind,
            })
        );
    }
}

#[test]
fn outputs_with_non_finite_samples_play_and_are_counted() {
    let state = Arc::new(State::default());
    let mut ring = ring(1);
    // The worker's output for the first quantum, which the callback plays one quantum later.
    let mut left = [0.25f32; QUANTUM];
    left[3] = f32::NAN;
    let quantum = Quantum {
        generation: 1,
        sequence: 1,
        context: BlockContext::new(QUANTUM),
        submitted_at: clock::now(),
        taken_at: clock::now(),
    };
    ring.complete::<f32>(
        &quantum,
        &[&left, &[0.25; QUANTUM]],
        &Events::new(),
        &[],
        Finished {
            latency: 0,
            latency_changed: false,
            restart_required: false,
            tail: Tail::Samples(0),
            refused: 0,
        },
    )
    .unwrap();
    let config = RealtimeConfig::new(QUANTUM);
    let mut endpoint = RealtimeEndpoint::new(ring, Arc::clone(&state), &config, &chain(), None);
    state.start(1, 0, 0);
    assert_eq!(
        call(&mut endpoint),
        RealtimeOutput::Fallback(FallbackReason::Priming)
    );
    assert_eq!(call(&mut endpoint), RealtimeOutput::Processed);
    let status = state.status(Default::default(), Default::default(), 0);
    assert_eq!((status.processed, status.non_finite_outputs), (1, 1));
}

#[test]
fn a_missed_quantums_events_go_out_with_the_first_callback_after_it_completed() {
    let state = Arc::new(State::default());
    let mut chain = chain();
    chain.slots[0].events.outputs = vec![0];
    let config = RealtimeConfig::new(QUANTUM);
    let mut endpoint = RealtimeEndpoint::new(ring(1), Arc::clone(&state), &config, &chain, None);
    state.start(1, 0, 0);
    let serve = |endpoint: &mut RealtimeEndpoint| {
        let input = [0.0f32; QUANTUM];
        let (mut left, mut right) = ([0.0f32; QUANTUM], [0.0f32; QUANTUM]);
        let mut produced = Events::for_block();
        let played = endpoint
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut produced,
            )
            .unwrap();
        (played, produced)
    };
    let missed = RealtimeOutput::Fallback(FallbackReason::Missed);
    assert_eq!(
        serve(&mut endpoint).0,
        RealtimeOutput::Fallback(FallbackReason::Priming)
    );
    assert_eq!(serve(&mut endpoint), (missed, Events::new()));

    // The helper completes the first quantum after the callback played the fallback for it.
    let quantum = Quantum {
        generation: 1,
        sequence: 1,
        context: BlockContext::new(QUANTUM),
        submitted_at: clock::now(),
        taken_at: clock::now(),
    };
    let silence = [0.0f32; QUANTUM];
    endpoint
        .ring()
        .complete::<f32>(
            &quantum,
            &[&silence, &silence],
            &Events::from_iter([Event::note_off(5, 0, 60, 0)]),
            &[],
            Finished {
                latency: 0,
                latency_changed: false,
                restart_required: false,
                tail: Tail::Samples(0),
                refused: 0,
            },
        )
        .unwrap();
    assert_eq!(
        serve(&mut endpoint),
        (missed, Events::from_iter([Event::note_off(0, 0, 60, 0)]))
    );
    assert_eq!(serve(&mut endpoint), (missed, Events::new()));
    assert_eq!(
        state
            .status(Default::default(), Default::default(), 0)
            .dropped_events,
        0
    );
}

#[test]
fn chosen_slot_events_arrive_late_and_end_their_notes_apart_from_the_chain_output() {
    let state = Arc::new(State::default());
    let mut chain = chain();
    chain
        .slots
        .insert(0, SlotAudioConfig::new(Vec::new(), Vec::new()));
    chain.slots[0].events.outputs = vec![7];
    chain.slots[1].events.outputs = vec![0];
    let chain = chain.with_event_output_slots(vec![0]);
    let config = RealtimeConfig::new(QUANTUM);
    let mut endpoint =
        RealtimeEndpoint::new(slot_ring(1, 1), Arc::clone(&state), &config, &chain, None);
    state.start(1, 0, 0);
    let serve = |endpoint: &mut RealtimeEndpoint| {
        let input = [0.0f32; QUANTUM];
        let (mut left, mut right) = ([0.0f32; QUANTUM], [0.0f32; QUANTUM]);
        let mut produced = Events::for_block();
        let played = endpoint
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut produced,
            )
            .unwrap();
        (played, produced, endpoint.slot_events().to_vec())
    };
    let complete = |endpoint: &mut RealtimeEndpoint, sequence, chain: Events, slot: Events| {
        let quantum = Quantum {
            generation: 1,
            sequence,
            context: BlockContext::new(QUANTUM),
            submitted_at: clock::now(),
            taken_at: clock::now(),
        };
        let silence = [0.0f32; QUANTUM];
        endpoint
            .ring()
            .complete::<f32>(
                &quantum,
                &[&silence, &silence],
                &chain,
                &[slot],
                Finished {
                    latency: 0,
                    latency_changed: false,
                    restart_required: false,
                    tail: Tail::Samples(0),
                    refused: 0,
                },
            )
            .unwrap();
    };
    let priming = RealtimeOutput::Fallback(FallbackReason::Priming);
    let missed = RealtimeOutput::Fallback(FallbackReason::Missed);
    assert_eq!(
        serve(&mut endpoint),
        (priming, Events::new(), vec![Events::new()])
    );
    complete(
        &mut endpoint,
        1,
        Events::from_iter([Event::note_on(3, 0, 70, 100)]),
        Events::from_iter([Event::note_on(5, 0, 60, 100), Event::note_on(6, 0, 62, 100)]),
    );
    assert_eq!(
        serve(&mut endpoint),
        (
            RealtimeOutput::Processed,
            Events::from_iter([Event::note_on(3, 0, 70, 100)]),
            vec![Events::from_iter([
                Event::note_on(5, 0, 60, 100),
                Event::note_on(6, 0, 62, 100)
            ])]
        )
    );
    // The slot's note off of a missed output comes with the next callback, at offset 0.
    assert_eq!(
        serve(&mut endpoint),
        (missed, Events::new(), vec![Events::new()])
    );
    complete(
        &mut endpoint,
        2,
        Events::new(),
        Events::from_iter([Event::note_off(7, 0, 60, 0)]),
    );
    assert_eq!(
        serve(&mut endpoint),
        (
            missed,
            Events::new(),
            vec![Events::from_iter([Event::note_off(0, 0, 60, 0)])]
        )
    );
    // A new generation ends each held note where it started.
    state.stop();
    state.start(2, 0, 0);
    assert_eq!(
        serve(&mut endpoint),
        (
            priming,
            Events::from_iter([Event::note_off(0, 0, 70, 0)]),
            vec![Events::from_iter([Event::note_off(0, 0, 62, 0)])]
        )
    );
    assert_eq!(
        state
            .status(Default::default(), Default::default(), 0)
            .dropped_events,
        0
    );
}

#[test]
fn a_new_generation_counts_the_events_of_a_missed_quantum_it_drops() {
    let state = Arc::new(State::default());
    let mut chain = chain();
    chain.slots[0].events.outputs = vec![0];
    let config = RealtimeConfig::new(QUANTUM);
    let mut endpoint = RealtimeEndpoint::new(ring(1), Arc::clone(&state), &config, &chain, None);
    state.start(1, 0, 0);
    let serve = |endpoint: &mut RealtimeEndpoint| {
        let input = [0.0f32; QUANTUM];
        let (mut left, mut right) = ([0.0f32; QUANTUM], [0.0f32; QUANTUM]);
        let mut produced = Events::for_block();
        let played = endpoint
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut produced,
            )
            .unwrap();
        (played, produced)
    };
    let priming = RealtimeOutput::Fallback(FallbackReason::Priming);
    assert_eq!(serve(&mut endpoint).0, priming);
    assert_eq!(
        serve(&mut endpoint),
        (
            RealtimeOutput::Fallback(FallbackReason::Missed),
            Events::new()
        )
    );

    // The helper completes the missed quantum, but a new generation begins before the next
    // callback.
    let quantum = Quantum {
        generation: 1,
        sequence: 1,
        context: BlockContext::new(QUANTUM),
        submitted_at: clock::now(),
        taken_at: clock::now(),
    };
    let silence = [0.0f32; QUANTUM];
    endpoint
        .ring()
        .complete::<f32>(
            &quantum,
            &[&silence, &silence],
            &Events::from_iter([Event::note_on(5, 0, 60, 100), Event::note_off(9, 0, 60, 0)]),
            &[],
            Finished {
                latency: 0,
                latency_changed: false,
                restart_required: false,
                tail: Tail::Samples(0),
                refused: 0,
            },
        )
        .unwrap();
    state.stop();
    state.start(2, 0, 0);
    assert_eq!(serve(&mut endpoint), (priming, Events::new()));
    assert_eq!(
        state
            .status(Default::default(), Default::default(), 0)
            .dropped_events,
        2
    );
}

#[test]
fn a_new_generation_counts_a_chosen_slots_events_of_a_missed_quantum_it_drops() {
    let state = Arc::new(State::default());
    let mut chain = chain();
    chain
        .slots
        .insert(0, SlotAudioConfig::new(Vec::new(), Vec::new()));
    chain.slots[0].events.outputs = vec![7];
    chain.slots[1].events.outputs = vec![0];
    let chain = chain.with_event_output_slots(vec![0]);
    let config = RealtimeConfig::new(QUANTUM);
    let mut endpoint =
        RealtimeEndpoint::new(slot_ring(1, 1), Arc::clone(&state), &config, &chain, None);
    state.start(1, 0, 0);
    let serve = |endpoint: &mut RealtimeEndpoint| {
        let input = [0.0f32; QUANTUM];
        let (mut left, mut right) = ([0.0f32; QUANTUM], [0.0f32; QUANTUM]);
        let mut produced = Events::for_block();
        let played = endpoint
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut produced,
            )
            .unwrap();
        (played, produced, endpoint.slot_events().to_vec())
    };
    let priming = RealtimeOutput::Fallback(FallbackReason::Priming);
    assert_eq!(serve(&mut endpoint).0, priming);
    assert_eq!(
        serve(&mut endpoint),
        (
            RealtimeOutput::Fallback(FallbackReason::Missed),
            Events::new(),
            vec![Events::new()]
        )
    );

    // The helper completes the missed quantum, but a new generation begins before the next
    // callback.
    let quantum = Quantum {
        generation: 1,
        sequence: 1,
        context: BlockContext::new(QUANTUM),
        submitted_at: clock::now(),
        taken_at: clock::now(),
    };
    let silence = [0.0f32; QUANTUM];
    endpoint
        .ring()
        .complete::<f32>(
            &quantum,
            &[&silence, &silence],
            &Events::from_iter([Event::note_on(5, 0, 60, 100)]),
            &[Events::from_iter([
                Event::note_on(5, 0, 62, 100),
                Event::note_off(9, 0, 62, 0),
                Event::control_change(9, 0, 1, 64),
            ])],
            Finished {
                latency: 0,
                latency_changed: false,
                restart_required: false,
                tail: Tail::Samples(0),
                refused: 0,
            },
        )
        .unwrap();
    state.stop();
    state.start(2, 0, 0);
    assert_eq!(
        serve(&mut endpoint),
        (priming, Events::new(), vec![Events::new()])
    );
    assert_eq!(
        state
            .status(Default::default(), Default::default(), 0)
            .dropped_events,
        4
    );
}

#[test]
fn a_dropped_count_past_the_total_leaves_it_at_its_largest() {
    let counter = AtomicU64::new(1);
    add_saturating(&counter, u64::MAX);
    add_saturating(&counter, 1);
    assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);
}
