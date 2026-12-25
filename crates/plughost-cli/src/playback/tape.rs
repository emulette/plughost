//! The last seconds of what a chain was given and gave back, which the callback records and other
//! threads read while it plays on.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

/// Seconds a tape keeps: enough to hear a change and small enough to hold for every chain that
/// plays, 31 MB for stereo in and out at 96 kHz.
pub(crate) const SECONDS: u32 = 20;

/// A ring of frames, each the chain's input channels and then its output channels.
pub(crate) struct Tape {
    samples: Box<[AtomicU32]>,
    /// Frames of the ring.
    length: u64,
    inputs: usize,
    outputs: usize,
    pub(crate) sample_rate: f64,
    /// Frames recorded, or being recorded, since the start: those before the last `length` are gone.
    begun: AtomicU64,
    /// Frames recorded since the start.
    done: AtomicU64,
}

/// A stretch of a tape: `from` frames after the chain began to play.
pub(crate) struct Stretch {
    pub from: u64,
    pub input: Vec<Vec<f32>>,
    pub output: Vec<Vec<f32>>,
}

impl Tape {
    /// A tape that goes on from frame `at`.
    pub(super) fn new(sample_rate: f64, inputs: usize, outputs: usize, at: u64) -> Tape {
        let length = (f64::from(SECONDS) * sample_rate) as u64;
        Tape {
            samples: (0..length as usize * (inputs + outputs))
                .map(|_| AtomicU32::new(0))
                .collect(),
            length,
            inputs,
            outputs,
            sample_rate,
            begun: AtomicU64::new(at),
            done: AtomicU64::new(at),
        }
    }

    /// Goes on from frame `at`, from the callback alone, on a tape nobody reads yet.
    pub(super) fn begin(&self, at: u64) {
        self.begun.store(at, Ordering::Relaxed);
        self.done.store(at, Ordering::Release);
    }

    /// Records a quantum, from the callback alone: channels past the tape's are left out, and those
    /// missing are silent.
    pub(super) fn record(&self, input: &[Vec<f32>], output: &[Vec<f32>], quantum: usize) {
        let from = self.done.load(Ordering::Relaxed);
        self.begun.store(from + quantum as u64, Ordering::Relaxed);
        // A reader that sees a sample stored below sees the store above.
        fence(Ordering::Release);
        let channels = (0..self.inputs).map(|channel| input.get(channel));
        let channels = channels.chain((0..self.outputs).map(|channel| output.get(channel)));
        for (channel, samples) in channels.enumerate() {
            for frame in 0..quantum {
                let sample = samples.map_or(0.0, |samples| samples[frame]);
                self.place(from + frame as u64, channel)
                    .store(sample.to_bits(), Ordering::Relaxed);
            }
        }
        self.done.store(from + quantum as u64, Ordering::Release);
    }

    fn place(&self, frame: u64, channel: usize) -> &AtomicU32 {
        let frame = (frame % self.length) as usize;
        &self.samples[frame * (self.inputs + self.outputs) + channel]
    }

    /// The input and the output channels it keeps.
    pub(super) fn channels(&self) -> (usize, usize) {
        (self.inputs, self.outputs)
    }

    /// Frames recorded since the start.
    pub(crate) fn position(&self) -> u64 {
        self.done.load(Ordering::Acquire)
    }

    /// The last `frames` frames, or as many as the tape has, from frame `since` on.
    pub(crate) fn last(&self, frames: u64, since: u64) -> Stretch {
        let done = self.position();
        let from = done.saturating_sub(frames.min(self.length)).max(since);
        let read = |channel: usize| -> Vec<f32> {
            (from..done)
                .map(|frame| f32::from_bits(self.place(frame, channel).load(Ordering::Relaxed)))
                .collect()
        };
        let mut channels: Vec<Vec<f32>> = (0..self.inputs + self.outputs).map(read).collect();
        // What the callback recorded meanwhile may have gone over the oldest frames.
        fence(Ordering::Acquire);
        let kept = self
            .begun
            .load(Ordering::Relaxed)
            .saturating_sub(self.length);
        let gone = kept.saturating_sub(from).min(done - from);
        for channel in &mut channels {
            channel.drain(..gone as usize);
        }
        let output = channels.split_off(self.inputs);
        Stretch {
            from: from + gone,
            input: channels,
            output,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tape_gives_back_its_last_frames_with_their_place() {
        let tape = Tape::new(100.0, 1, 1, 7);
        let frames = |from: u64| {
            (from..from + 50)
                .map(|frame| frame as f32)
                .collect::<Vec<f32>>()
        };
        for quantum in 0..60 {
            let input = frames(quantum * 50);
            let output: Vec<f32> = input.iter().map(|sample| -sample).collect();
            tape.record(&[input], &[output], 50);
        }
        assert_eq!(tape.position(), 7 + 3_000);
        let last = tape.last(75, 0);
        assert_eq!((last.from, last.input[0].len()), (3_007 - 75, 75));
        assert_eq!((last.input[0][0], last.output[0][74]), (2_925.0, -2_999.0));
        // No more than it keeps, and none from before what is asked for.
        assert_eq!(tape.last(9_999, 0).output[0].len(), 2_000);
        assert_eq!(tape.last(9_999, 3_000).from, 3_000);
    }
}
