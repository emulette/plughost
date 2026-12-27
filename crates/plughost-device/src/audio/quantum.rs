//! Blocks of one size on a device of any.

use std::time::Instant;

use super::block::{AudioBlock, AudioInput, AudioOutput, Place, Planes, StreamTime, shift};
use super::format::{BufferFrames, MAX_FRAMES, StreamFormat};
use super::stream::AudioCallback;
use crate::AudioError;

/// A callback that calls another with blocks of exactly one number of frames, whatever the
/// device asks for, for what processes in fixed quanta as a plugin host's realtime endpoint does.
///
/// Without an input, a block runs as its first frame is due and adds no latency. With one, a block
/// runs as its last input frame comes in, so its output waits: [`FixedQuantum::latency`] frames,
/// which is none when the device always asks for whole blocks and less than one block otherwise.
///
/// One call of the device may run several blocks ([`BufferFrames::quanta`]). Each has its own
/// times and position, as if it had been called alone, and [`AudioBlock::start`]s a block apart.
/// A loss of audio or a new stream discards partial input and queued output. The output waits
/// the same latency again, with silence until it plays the new input.
pub struct FixedQuantum<C> {
    callback: C,
    quantum: usize,
    latency: usize,
    input: Option<Planes>,
    /// Input frames of the next block that came in so far.
    filled: usize,
    /// The output of the block that ran last, before it is queued.
    output: Option<Planes>,
    /// Output the device has not taken yet.
    queue: Option<Queue>,
    /// The latest offset at which a block can run, subtracted from every start so that none is
    /// after its call, even when the first call already runs several blocks.
    latest: usize,
    start: Option<Instant>,
    /// Audio was lost since the last block.
    discontinuity: bool,
}

impl<C: AudioCallback> FixedQuantum<C> {
    /// Calls `callback` with blocks of `quantum` frames on a stream of `format`. A stream of
    /// another format needs another one, made of [`FixedQuantum::into_inner`].
    ///
    /// # Errors
    ///
    /// [`AudioError::Quantum`] for a quantum of no frames or more than a device's call has.
    pub fn new(
        quantum: usize,
        format: &StreamFormat,
        callback: C,
    ) -> Result<FixedQuantum<C>, AudioError> {
        if !(1..=MAX_FRAMES).contains(&quantum) {
            return Err(AudioError::Quantum);
        }
        // Output runs out by at most the input frames that wait for their block to fill: the most
        // the calls so far can leave over from whole blocks.
        let step = match format.frames {
            BufferFrames::Fixed(frames) => common(quantum, frames),
            BufferFrames::UpTo(_) => 1,
        };
        let latency = if format.input.is_some() && format.output.is_some() {
            quantum - step
        } else {
            0
        };
        // With input a block may complete right at the end of a call. Without it, a block
        // starts strictly before the end and at a multiple of the common step.
        let latest = format.frames.max() - if format.input.is_some() { 0 } else { step };
        // The queue holds the latency and what one call adds, and twice the latency when a device
        // of fixed calls breaks its word.
        let room = 2 * quantum + quantum + format.frames.max();
        Ok(FixedQuantum {
            callback,
            quantum,
            latency,
            input: format
                .input
                .map(|input| Planes::new(input.channels, quantum)),
            filled: 0,
            output: (format.output).map(|output| Planes::new(output.channels, quantum)),
            queue: (format.output).map(|output| Queue::new(output.channels, room, latency)),
            latest,
            start: None,
            discontinuity: false,
        })
    }

    /// Frames the blocks delay the output by, on top of the latencies of the device's format.
    #[must_use]
    pub fn latency(&self) -> usize {
        self.latency
    }

    /// The callback the blocks go to.
    #[must_use]
    pub fn into_inner(self) -> C {
        self.callback
    }

    /// Runs the block due at frame `at` of `call`, or whose input is complete there, with output
    /// that plays from `plays` on.
    fn next(&mut self, call: &Call, at: usize, plays: Option<StreamTime>) {
        let quantum = self.quantum;
        let rate = call.place.sample_rate;
        self.latest = self.latest.max(at);
        let start = shift(call.place.start, at as f64 - self.latest as f64, rate);
        let start = self.start.map_or(start, |before| start.max(before));
        self.start = Some(start);
        let first = at as i64
            - if call.arrived.is_some() {
                quantum as i64
            } else {
                0
            };
        if let Some(output) = &mut self.output {
            output.silence();
        }
        self.callback.process(&mut AudioBlock {
            frames: quantum,
            place: Place {
                position: call.place.position.saturating_add_signed(first),
                start,
                discontinuity: std::mem::take(&mut self.discontinuity),
                ..call.place
            },
            input: (self.input.as_ref().zip(call.arrived))
                .map(|(input, arrived)| input.input(quantum, arrived.after(first as f64, rate))),
            output: (self.output.as_mut().zip(plays))
                .map(|(output, plays)| output.output(quantum, plays)),
        });
        if let (Some(output), Some(queue)) = (&self.output, &mut self.queue) {
            queue.push(output, quantum);
        }
    }

    /// Runs a block each time the call's input completes one, then plays what is queued.
    fn duplex(&mut self, call: &Call, frames: usize, input: AudioInput<'_>) {
        let mut taken = 0;
        while taken < frames {
            let count = (self.quantum - self.filled).min(frames - taken);
            if let Some(waiting) = &mut self.input {
                for (channel, samples) in input.channels().enumerate() {
                    waiting.channel_mut(channel)[self.filled..][..count]
                        .copy_from_slice(&samples[taken..][..count]);
                }
            }
            self.filled += count;
            taken += count;
            if self.filled == self.quantum {
                self.filled = 0;
                let queued = self.queue.as_ref().map_or(0, |queue| queue.length);
                let plays =
                    (call.plays).map(|plays| plays.after(queued as f64, call.place.sample_rate));
                self.next(call, taken, plays);
            }
        }
    }

    /// Runs a block each time the output runs out.
    fn play(&mut self, call: &Call, frames: usize, output: &mut AudioOutput<'_>) {
        let mut given = 0;
        while given < frames {
            if self.queue.as_ref().is_none_or(|queue| queue.length == 0) {
                let plays =
                    (call.plays).map(|plays| plays.after(given as f64, call.place.sample_rate));
                self.next(call, given, plays);
            }
            let Some(queue) = &mut self.queue else {
                return;
            };
            given += queue.pop(output, given, frames - given);
        }
    }
}

/// The times of the device's call the blocks run in.
struct Call {
    place: Place,
    arrived: Option<StreamTime>,
    plays: Option<StreamTime>,
}

impl<C: AudioCallback> AudioCallback for FixedQuantum<C> {
    fn process(&mut self, block: &mut AudioBlock<'_>) {
        let frames = block.frames;
        let call = Call {
            place: block.place,
            arrived: block.input.map(|input| input.time()),
            plays: block.output.as_ref().map(AudioOutput::time),
        };
        if block.place.discontinuity || block.place.position == 0 {
            if block.place.position == 0 {
                self.start = None;
            }
            self.discontinuity = self.start.is_some();
            self.filled = 0;
            if let Some(queue) = &mut self.queue {
                queue.restart(self.latency);
            }
        }
        if let Some(input) = block.input {
            self.duplex(&call, frames, input);
            if let (Some(queue), Some(output)) = (&mut self.queue, &mut block.output) {
                // Less is queued only when a device of fixed calls breaks its word: the block
                // stays silent there, and what it left plays that much later from then on.
                queue.pop(output, 0, frames);
            }
        } else if let Some(output) = &mut block.output {
            self.play(&call, frames, output);
        }
    }
}

impl<C> std::fmt::Debug for FixedQuantum<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixedQuantum")
            .field("quantum", &self.quantum)
            .field("latency", &self.latency)
            .finish_non_exhaustive()
    }
}

/// Output frames in the order they play, in room reserved up front.
struct Queue {
    planes: Planes,
    room: usize,
    first: usize,
    length: usize,
}

impl Queue {
    /// Room for `room` frames, of which `silent` silent ones are queued.
    fn new(channels: usize, room: usize, silent: usize) -> Queue {
        Queue {
            planes: Planes::new(channels, room),
            room,
            first: 0,
            length: silent,
        }
    }

    /// Leaves only the silence needed before the next block can play.
    fn restart(&mut self, silent: usize) {
        self.first = 0;
        self.length = silent;
        for channel in 0..self.planes.channels() {
            self.planes.channel_mut(channel)[..silent].fill(0.0);
        }
    }

    /// Queues the first `frames` frames of `block`.
    fn push(&mut self, block: &Planes, frames: usize) {
        debug_assert!(self.length + frames <= self.room);
        let end = (self.first + self.length) % self.room;
        let before = frames.min(self.room - end);
        for channel in 0..block.channels() {
            let samples = &block.channel(channel)[..frames];
            let queue = self.planes.channel_mut(channel);
            queue[end..][..before].copy_from_slice(&samples[..before]);
            queue[..frames - before].copy_from_slice(&samples[before..]);
        }
        self.length = (self.length + frames).min(self.room);
    }

    /// Moves up to `frames` frames to `output` from its frame `at` on, and returns how many.
    fn pop(&mut self, output: &mut AudioOutput<'_>, at: usize, frames: usize) -> usize {
        let frames = frames.min(self.length);
        let before = frames.min(self.room - self.first);
        for (channel, samples) in output.channels_mut().enumerate() {
            let queue = self.planes.channel(channel);
            let samples = &mut samples[at..][..frames];
            samples[..before].copy_from_slice(&queue[self.first..][..before]);
            samples[before..].copy_from_slice(&queue[..frames - before]);
        }
        self.first = (self.first + frames) % self.room;
        self.length -= frames;
        frames
    }
}

/// The greatest common divisor.
fn common(a: usize, b: usize) -> usize {
    if b == 0 { a } else { common(b, a % b) }
}
