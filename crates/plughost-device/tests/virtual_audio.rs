//! What every audio device gives its callback, on a virtual one whose calls and clock the test
//! makes: blocks of the device's sizes and of one fixed size, their times and places, a callback
//! that moves to another stream, and a device that loses audio, leaves or changes.
#![cfg(feature = "audio")]

use std::time::{Duration, Instant};

use plughost_device::audio::{
    AudioBlock, AudioCallback, BufferFrames, ChannelFormat, Direction, FixedQuantum, Stream,
    StreamChange, StreamFormat, VirtualCall, VirtualDevice,
    backend::{Call, bridge},
};
use plughost_device::{AudioError, quantum_offset};

#[path = "../../../test-support/allocator.rs"]
mod allocator;

const RATE: f64 = 48_000.0;
/// Sizes a device that varies its calls asks for, up to its most.
const SIZES: [usize; 9] = [100, 256, 1, 480, 512, 37, 300, 511, 64];
const MOST: usize = 512;

fn start<C: AudioCallback>(device: &VirtualDevice, callback: C) -> Stream<C> {
    device.open().unwrap().start(callback).unwrap()
}

fn time(frames: f64) -> Duration {
    Duration::from_secs_f64(frames / RATE)
}

/// Whether two times are the same but for the rounding of a frame's length to nanoseconds.
fn same(one: Instant, other: Instant) -> bool {
    one.max(other) - one.min(other) < Duration::from_nanos(100)
}

/// The value of the input at `frame` of the stream, which tells the frames apart.
fn sample(frame: usize) -> f32 {
    (frame + 1) as f32
}

/// Copies the input to the output, or without an input plays each frame's [`sample`], and keeps
/// what it saw of each block.
#[derive(Default)]
struct Recorder {
    blocks: Vec<Seen>,
    heard: Vec<f32>,
}

struct Seen {
    frames: usize,
    position: u64,
    generation: u64,
    discontinuity: bool,
    start: Instant,
    arrived: Option<Instant>,
    plays: Option<Instant>,
}

impl AudioCallback for Recorder {
    fn process(&mut self, block: &mut AudioBlock<'_>) {
        let position = block.position();
        let input = block.input();
        if let Some(input) = input {
            self.heard.extend(input.channel(0).unwrap());
        }
        self.blocks.push(Seen {
            frames: block.frames(),
            position,
            generation: block.generation(),
            discontinuity: block.is_discontinuity(),
            start: block.start(),
            arrived: input.map(|input| input.time().instant()),
            plays: block.output().map(|output| output.time().instant()),
        });
        let Some(output) = block.output() else {
            return;
        };
        for (channel, samples) in output.channels_mut().enumerate() {
            match input {
                Some(input) => samples.copy_from_slice(input.channel(channel).unwrap()),
                None => {
                    for (frame, played) in samples.iter_mut().enumerate() {
                        *played = sample(position as usize + frame);
                    }
                }
            }
        }
    }
}

/// Calls the device with `sizes` in turn, its first input channel carrying the frames' samples,
/// and returns what its first output channel played.
fn play(device: &VirtualDevice, sizes: impl IntoIterator<Item = usize>) -> Vec<f32> {
    let (mut played, mut given) = (Vec::new(), 0);
    for frames in sizes {
        let input: Vec<f32> = (given..given + frames).map(sample).collect();
        given += frames;
        let output = device
            .call(&VirtualCall::new(frames), &[&input, &input])
            .unwrap();
        played.extend(output.first().into_iter().flatten());
    }
    played
}

#[test]
fn a_fixed_quantum_gets_whole_quanta_and_loses_no_frame_whatever_the_device_asks_for() {
    let varying = || SIZES.into_iter().cycle().take(90).collect::<Vec<_>>();
    for (quantum, frames, sizes, latency) in [
        (256, BufferFrames::UpTo(MOST), varying(), 255),
        (1000, BufferFrames::UpTo(MOST), varying(), 999),
        (1, BufferFrames::UpTo(MOST), varying(), 0),
        (128, BufferFrames::Fixed(MOST), vec![MOST; 20], 0),
        (MOST, BufferFrames::Fixed(MOST), vec![MOST; 20], 0),
        (256, BufferFrames::Fixed(480), vec![480; 40], 224),
    ] {
        for (inputs, outputs) in [(0, 2), (2, 0), (2, 2)] {
            let case = format!("{quantum} on {frames:?}, {inputs} in, {outputs} out");
            let device = VirtualDevice::new(RATE, frames, inputs, outputs).unwrap();
            let layer = FixedQuantum::new(quantum, &device.format(), Recorder::default()).unwrap();
            let delay = layer.latency();
            assert_eq!(
                delay,
                if inputs * outputs > 0 { latency } else { 0 },
                "{case}"
            );
            let stream = start(&device, layer);
            let first = device.now();
            let played = play(&device, sizes.iter().copied());
            let recorder = stream.stop().into_inner();

            let total: usize = sizes.iter().sum();
            if outputs > 0 {
                let expected: Vec<f32> = std::iter::repeat_n(0.0, delay)
                    .chain((0..).map(sample))
                    .take(total)
                    .collect();
                assert!(played == expected, "{case}");
            }
            if inputs > 0 {
                let whole = total / quantum * quantum;
                assert!(
                    recorder.heard == (0..whole).map(sample).collect::<Vec<_>>(),
                    "{case}"
                );
            }
            // Each block's times are those of its own frames.
            for (index, seen) in recorder.blocks.iter().enumerate() {
                let position = index * quantum;
                assert_eq!(
                    (seen.frames, seen.position),
                    (quantum, position as u64),
                    "{case}"
                );
                if index > 0 && (matches!(frames, BufferFrames::Fixed(_)) || position < sizes[0]) {
                    let before = recorder.blocks[index - 1].start;
                    assert!(same(seen.start, before + time(quantum as f64)), "{case}");
                }
                if let (Some(plays), Some(before)) = (
                    seen.plays,
                    index.checked_sub(1).and_then(|i| recorder.blocks[i].plays),
                ) {
                    // The virtual device's output plays as many frames late as the call has.
                    let expected = matches!(frames, BufferFrames::Fixed(_));
                    assert!(
                        !expected || same(plays, before + time(quantum as f64)),
                        "{case}"
                    );
                }
                if let (Some(arrived), BufferFrames::Fixed(frames)) = (seen.arrived, frames) {
                    let expected = first + time(position as f64) - time(frames as f64);
                    assert!(same(arrived, expected), "{case}");
                }
            }
        }
    }
}

#[test]
fn messages_that_come_evenly_are_placed_evenly_though_the_device_calls_unevenly() {
    /// Frames between two messages.
    const SPACING: f64 = 333.0;
    /// Blocks until the clock estimated from the calls alone has settled.
    const SETTLED: usize = 2_000;
    // A call comes up to a third of its length late, in no pattern.
    let late = |call: usize| time((call * 7919 % 83) as f64);
    for (timed, tolerance) in [(true, 1.0), (false, 8.0)] {
        for (quantum, frames) in [(256, 256), (64, 256), (256, 480), (512, 256)] {
            let device = VirtualDevice::new(RATE, BufferFrames::Fixed(frames), 0, 2)
                .unwrap()
                .timed(timed);
            let case = format!("{quantum} on {frames}, timed: {timed}");
            let layer = FixedQuantum::new(quantum, &device.format(), Recorder::default()).unwrap();
            let stream = start(&device, layer);
            let first = device.now();
            let calls = 6_000;
            let mut called = Vec::new();
            for call in 0..calls {
                called.push(device.now() + late(call));
                device.call(&VirtualCall::new(frames).late(late(call)), &[]);
                // One that asks for nothing tells nothing of the clock.
                if call % 1_000 == 0 {
                    device.call(&VirtualCall::new(0).late(late(call)), &[]);
                }
            }
            let blocks = stream.stop().into_inner().blocks;

            // A block runs in the call its first frame is due in, and starts no later than it.
            for (index, block) in blocks.iter().enumerate() {
                assert!(block.start <= called[index * quantum / frames], "{case}");
            }
            // The messages as a callback takes and places them.
            let mut messages = (0..)
                .map(|index| first + time(f64::from(index) * SPACING))
                .peekable();
            let mut placed = Vec::new();
            for (index, pair) in blocks.windows(2).enumerate() {
                while messages
                    .next_if(|arrival| *arrival < pair[1].start)
                    .is_some_and(|arrival| {
                        let offset = quantum_offset(arrival, pair[0].start, quantum, RATE);
                        placed.push((index, (index + 1) * quantum + offset));
                        true
                    })
                {}
            }
            let settled: Vec<usize> = (placed.iter())
                .filter(|(index, _)| *index > SETTLED * frames / quantum)
                .map(|(_, frame)| *frame)
                .collect();
            assert!(settled.len() > 1_000, "{case}");
            for pair in settled.windows(2) {
                let spacing = pair[1] as f64 - pair[0] as f64;
                assert!((spacing - SPACING).abs() <= tolerance, "{case}: {spacing}");
            }
        }
    }
}

#[test]
fn a_stopped_stream_gives_its_callback_back_to_play_on_another() {
    let device = VirtualDevice::new(RATE, BufferFrames::Fixed(256), 0, 2).unwrap();
    let stream = start(&device, Recorder::default());
    play(&device, [256; 3]);
    // Another program changes the device, whose stream then calls no more.
    device
        .set_format(96_000.0, BufferFrames::Fixed(512))
        .unwrap();
    assert_eq!(
        stream.next_change(Duration::ZERO),
        Some(StreamChange::FormatChanged)
    );
    assert_eq!(device.call(&VirtualCall::new(512), &[]), None);
    let recorder = stream.stop();

    let opened = device.open().unwrap();
    assert_eq!(opened.format().sample_rate, 96_000.0);
    let stream = opened.start(recorder).unwrap();
    play(&device, [512; 2]);
    let blocks = stream.stop().blocks;
    let places: Vec<_> = (blocks.iter())
        .map(|seen| (seen.position, seen.frames))
        .collect();
    assert_eq!(
        places,
        [(0, 256), (256, 256), (512, 256), (0, 512), (512, 512)]
    );
    assert!(
        blocks[..3]
            .iter()
            .all(|seen| seen.generation == blocks[0].generation)
    );
    assert!(blocks[3].generation > blocks[0].generation);
}

#[test]
fn a_device_that_cannot_start_gives_the_callback_back() {
    let device = VirtualDevice::new(RATE, BufferFrames::Fixed(256), 0, 2).unwrap();
    let running = start(&device, Recorder::default());
    let refused = |opened: plughost_device::audio::OpenStream, error: AudioError| {
        let callback = Recorder {
            heard: vec![7.0],
            ..Recorder::default()
        };
        let refused = opened.start(callback).unwrap_err();
        assert_eq!(*refused.error(), error);
        assert_eq!(refused.into_callback().heard, [7.0]);
    };
    refused(device.open().unwrap(), AudioError::Busy);
    drop(running);
    let opened = device.open().unwrap();
    device
        .set_format(44_100.0, BufferFrames::Fixed(256))
        .unwrap();
    refused(opened, AudioError::Changed);

    let (opened, stream) = (device.open().unwrap(), start(&device, Recorder::default()));
    // The stream goes on with a device that is no longer the default.
    device.change_default(Direction::Output);
    assert_eq!(
        stream.next_change(Duration::ZERO),
        Some(StreamChange::DefaultChanged(Direction::Output))
    );
    assert!(device.call(&VirtualCall::new(256), &[]).is_some());
    device.disconnect();
    assert_eq!(
        stream.next_change(Duration::ZERO),
        Some(StreamChange::Disconnected(Direction::Output))
    );
    assert_eq!(device.call(&VirtualCall::new(256), &[]), None);
    assert_eq!(device.open().unwrap_err(), AudioError::Disconnected);
    drop(stream);
    refused(opened, AudioError::Disconnected);
    device.connect();
    start(&device, Recorder::default());
}

#[test]
fn lost_audio_shows_on_the_next_block_alone_and_moves_its_place() {
    let device = VirtualDevice::new(RATE, BufferFrames::Fixed(256), 2, 2).unwrap();
    let layer = FixedQuantum::new(128, &device.format(), Recorder::default()).unwrap();
    let stream = start(&device, layer);
    // Nothing comes before a stream's first call to lose.
    for lost in [Some(64), None, Some(1000), None, Some(u64::MAX)] {
        let call = match lost {
            Some(frames) => VirtualCall::new(256).after_losing(frames),
            None => VirtualCall::new(256),
        };
        device.call(&call, &[]).unwrap();
    }
    assert_eq!((stream.xruns(), stream.callbacks()), (2, 5));
    let blocks = stream.stop().into_inner().blocks;
    let places: Vec<_> = (blocks.iter())
        .map(|seen| (seen.position, seen.discontinuity))
        .collect();
    assert_eq!(
        places,
        [
            (0, false),
            (128, false),
            (256, false),
            (384, false),
            (1512, true),
            (1640, false),
            (1768, false),
            (1896, false),
            (u64::MAX, true),
            (u64::MAX, false)
        ]
    );
}

#[test]
fn a_loss_discards_partial_input_and_queued_output() {
    for (inputs, outputs) in [(1, 0), (0, 1), (1, 1)] {
        let device = VirtualDevice::new(RATE, BufferFrames::Fixed(64), inputs, outputs).unwrap();
        let layer = FixedQuantum::new(128, &device.format(), Recorder::default()).unwrap();
        let delay = layer.latency();
        let stream = start(&device, layer);
        let mut played = Vec::new();
        for first in [0, 64, 128, 256, 320, 384] {
            let call = if first == 256 {
                VirtualCall::new(64).after_losing(64)
            } else {
                VirtualCall::new(64)
            };
            let input: Vec<_> = (first..first + 64).map(sample).collect();
            let output = device.call(&call, &[&input]).unwrap();
            if first >= 256 && outputs > 0 {
                played.extend_from_slice(&output[0]);
            }
        }
        let recorder = stream.stop().into_inner();
        let lost: Vec<_> = recorder
            .blocks
            .iter()
            .filter(|block| block.discontinuity)
            .map(|block| block.position)
            .collect();
        assert_eq!(lost, [256]);
        if inputs > 0 {
            let expected: Vec<_> = (0..128).chain(256..384).map(sample).collect();
            assert_eq!(recorder.heard, expected);
        }
        if outputs > 0 {
            let expected: Vec<_> = std::iter::repeat_n(0.0, delay)
                .chain((256..).map(sample))
                .take(192)
                .collect();
            assert_eq!(played, expected);
        }
    }
}

#[test]
fn a_loss_on_an_empty_call_is_carried_to_the_next_block() {
    let device = VirtualDevice::new(RATE, BufferFrames::Fixed(64), 0, 1).unwrap();
    let stream = start(&device, Recorder::default());
    device.call(&VirtualCall::new(64), &[]).unwrap();
    device
        .call(&VirtualCall::new(0).after_losing(10), &[])
        .unwrap();
    device.call(&VirtualCall::new(64), &[]).unwrap();
    device.call(&VirtualCall::new(64), &[]).unwrap();
    let blocks = stream.stop().blocks;
    assert_eq!(blocks[1].position, 74);
    assert!(blocks[1].discontinuity);
    assert!(!blocks[2].discontinuity);
}

#[test]
fn a_restarted_quantum_stream_has_no_audio_from_the_previous_one() {
    let device = VirtualDevice::new(RATE, BufferFrames::Fixed(64), 1, 1).unwrap();
    let layer = FixedQuantum::new(128, &device.format(), Recorder::default()).unwrap();
    let stream = start(&device, layer);
    play(&device, [64; 2]);
    let stream = start(&device, stream.stop());
    let played = play(&device, [64; 2]);
    let blocks = stream.stop().into_inner().blocks;
    assert_eq!(blocks[1].position, 0);
    assert!(!blocks[1].discontinuity);
    assert_eq!(played[..64], [0.0; 64]);
    assert_eq!(played[64..], (0..64).map(sample).collect::<Vec<_>>());
}

#[test]
fn a_call_beyond_the_format_s_frames_comes_in_blocks_within_them() {
    let device = VirtualDevice::new(RATE, BufferFrames::Fixed(256), 2, 2).unwrap();
    let stream = start(&device, Recorder::default());
    let played = play(&device, [600]);
    assert!(played == (0..600).map(sample).collect::<Vec<_>>());
    let recorder = stream.stop();
    let blocks: Vec<_> = (recorder.blocks.iter())
        .map(|seen| (seen.position, seen.frames))
        .collect();
    assert_eq!(blocks, [(0, 256), (256, 256), (512, 88)]);
}

#[test]
fn formats_and_quanta_no_device_has_are_refused() {
    for (rate, frames, channels) in [
        (0.0, 256, 2),
        (f64::NAN, 256, 2),
        (f64::INFINITY, 256, 2),
        (RATE, 0, 2),
        (RATE, usize::MAX, 2),
        (RATE, 256, 0),
        (RATE, 256, usize::MAX),
    ] {
        let device = VirtualDevice::new(rate, BufferFrames::UpTo(frames), 0, channels);
        assert_eq!(device.unwrap_err(), AudioError::Format);
    }
    let format = VirtualDevice::new(RATE, BufferFrames::Fixed(256), 0, 2)
        .unwrap()
        .format();
    for quantum in [0, usize::MAX] {
        let layer = FixedQuantum::new(quantum, &format, Recorder::default());
        assert_eq!(layer.unwrap_err(), AudioError::Quantum);
    }
}

#[test]
fn a_call_allocates_nothing() {
    for timed in [true, false] {
        let device = VirtualDevice::new(RATE, BufferFrames::UpTo(MOST), 2, 2)
            .unwrap()
            .timed(timed);
        let through = |block: &mut AudioBlock<'_>| {
            let input = block.input();
            if let (Some(input), Some(output)) = (input, block.output()) {
                for (input, output) in input.channels().zip(output.channels_mut()) {
                    output.copy_from_slice(input);
                }
            }
        };
        let layer = FixedQuantum::new(256, &device.format(), through).unwrap();
        let stream = start(&device, layer);
        let input = [0.5; MOST];
        let mut output: Vec<Vec<f32>> = (0..2).map(|_| Vec::with_capacity(MOST)).collect();
        let ((), heap) = allocator::measure(|| {
            for (index, frames) in SIZES.into_iter().cycle().take(100).enumerate() {
                let mut call = VirtualCall::new(frames);
                call.lost = (index == 50).then_some(10);
                assert!(device.call_into(&call, &[&input, &input], &mut output));
            }
        });
        assert_eq!(heap.requests(), 0);
        assert_eq!(stream.xruns(), 1);
    }
}

/// The input of another device, at another rate, through an input that pauses and comes back.
#[test]
fn the_input_of_another_device_uses_no_heap_in_either_device_s_calls() {
    const FED: usize = 480;
    const PLAYED: usize = 256;
    let direction = |frames| Some(ChannelFormat::new(2, frames));
    let format = |rate, frames, input, output| {
        StreamFormat::new(rate, BufferFrames::Fixed(frames), input, output).unwrap()
    };
    let input = format(44_100.0, FED, direction(FED), None);
    let output = format(RATE, PLAYED, None, direction(PLAYED));
    let (mut feeder, mut follower, _) = bridge(&input, &output).unwrap();
    let base = Instant::now();
    let call = |frames, seconds: f64| {
        let now = base + Duration::from_secs_f64(seconds);
        Call {
            frames,
            now,
            input: Some(now),
            output: Some(now),
            lost: None,
        }
    };
    let (mut samples, mut arrived) = ([0.0; PLAYED], 0);
    let (mut fed, mut played) = (0, 0);
    let ((), heap) = allocator::measure(|| {
        while played < 1_000 {
            let (feeds, plays) = (
                fed as f64 * FED as f64 / 44_100.0,
                played as f64 * PLAYED as f64 / RATE,
            );
            if feeds <= plays {
                fed += 1;
                if !(2.0..2.5).contains(&feeds) {
                    feeder.feed(&call(FED, feeds), |_, _, samples| samples.fill(0.5));
                }
            } else {
                played += 1;
                follower.follow(&call(PLAYED, plays));
                follower.read(1, 0, &mut samples);
                arrived += usize::from((samples[0] - 0.5).abs() < 0.01);
            }
        }
    });
    assert_eq!(heap.requests(), 0);
    assert!(arrived > 500, "{arrived} calls with the input");
}
