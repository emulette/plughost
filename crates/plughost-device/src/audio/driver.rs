//! The part every device shares: it owns the callback and its buffers, and turns what a device's
//! call brings into blocks.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::Instant;

use super::block::{AudioBlock, Place, Planes, StreamTime, shift};
use super::clock::Clock;
use super::format::StreamFormat;
use super::stream::{AudioCallback, StreamChange};

/// Changes kept until the application looks; those of one device beyond them say nothing new.
const CHANGES: usize = 16;

/// The number of streams started in this process.
static GENERATIONS: AtomicU64 = AtomicU64::new(0);

/// What a running stream counts.
#[derive(Default)]
pub(super) struct Counters {
    xruns: AtomicU64,
    callbacks: AtomicU64,
}

impl Counters {
    pub(super) fn xruns(&self) -> u64 {
        self.xruns.load(Ordering::Relaxed)
    }

    pub(super) fn callbacks(&self) -> u64 {
        self.callbacks.load(Ordering::Relaxed)
    }
}

/// Tells a stream's application of its device, from any thread, without waiting or allocating.
#[derive(Clone)]
pub struct Reporter {
    changes: SyncSender<StreamChange>,
}

impl Reporter {
    /// Tells of `change`; dropped when the application has let many go unread.
    pub fn change(&self, change: StreamChange) {
        let _ = self.changes.try_send(change);
    }
}

/// One call of a device.
#[derive(Clone, Copy, Debug)]
pub struct Call {
    /// Frames to process.
    pub frames: usize,
    /// When the device called.
    pub now: Instant,
    /// When the first input frame came in, by the device's clock.
    pub input: Option<Instant>,
    /// When the first output frame will play, by the device's clock.
    pub output: Option<Instant>,
    /// The device lost audio since the call before, of this many frames; 0 when it does not say
    /// how many.
    pub lost: Option<u64>,
}

/// The callback, its buffers and its place in the stream. A device hands it each call.
pub struct Driver {
    callback: Box<dyn AudioCallback>,
    format: StreamFormat,
    input: Option<Planes>,
    output: Option<Planes>,
    clock: Clock,
    generation: u64,
    position: u64,
    /// A loss can be reported in a call without frames to deliver.
    discontinuity: bool,
    counters: Arc<Counters>,
    changes: SyncSender<StreamChange>,
}

impl Driver {
    /// A driver of `callback` for a new stream at `format`, with what the stream reads of it.
    pub(super) fn new(
        format: &StreamFormat,
        callback: Box<dyn AudioCallback>,
    ) -> (Box<Driver>, Arc<Counters>, Receiver<StreamChange>) {
        let counters = Arc::new(Counters::default());
        let (changes, changed) = mpsc::sync_channel(CHANGES);
        let planes = |channels| Planes::new(channels, format.frames.max());
        let driver = Driver {
            callback,
            format: *format,
            input: format.input.map(|input| planes(input.channels)),
            output: format.output.map(|output| planes(output.channels)),
            clock: Clock::new(format.sample_rate),
            generation: GENERATIONS.fetch_add(1, Ordering::Relaxed) + 1,
            position: 0,
            discontinuity: false,
            counters: Arc::clone(&counters),
            changes,
        };
        (Box::new(driver), counters, changed)
    }

    pub(super) fn into_callback(self) -> Box<dyn AudioCallback> {
        self.callback
    }

    /// The handle that tells the application of the device.
    #[must_use]
    pub fn reporter(&self) -> Reporter {
        Reporter {
            changes: self.changes.clone(),
        }
    }

    /// Runs the callback for `call`. `read` fills the input channel it is given, and `write` takes
    /// the output channel it is given; both also get the channel's number and the first of the
    /// call's frames it holds. A call of more frames than the format's is run in parts, each
    /// read, processed and written in turn, as the callback's buffers hold no more.
    pub fn run(
        &mut self,
        call: &Call,
        mut read: impl FnMut(usize, usize, &mut [f32]),
        mut write: impl FnMut(usize, usize, &[f32]),
    ) {
        let rate = self.format.sample_rate;
        self.counters.callbacks.fetch_add(1, Ordering::Relaxed);
        // The first call follows nothing, so nothing was lost before it.
        let lost = call.lost.filter(|_| self.position > 0);
        if let Some(frames) = lost {
            self.counters.xruns.fetch_add(1, Ordering::Relaxed);
            self.position = self.position.saturating_add(frames);
            self.discontinuity = true;
            self.clock.restart();
        }
        let start = self
            .clock
            .start(call.now, call.output.or(call.input), call.frames);
        let estimated = |time: Option<Instant>, latency: f64| match time {
            Some(time) => StreamTime::new(time, true),
            None => StreamTime::new(shift(start, latency, rate), false),
        };
        let latency = |direction: Option<super::ChannelFormat>| {
            direction.map_or(0.0, |format| format.latency as f64)
        };
        let arrived = estimated(call.input, -latency(self.format.input));
        let plays = estimated(call.output, latency(self.format.output));
        let mut first = 0;
        while first < call.frames {
            let frames = (call.frames - first).min(self.format.frames.max());
            if let Some(input) = &mut self.input {
                for channel in 0..input.channels() {
                    read(channel, first, &mut input.channel_mut(channel)[..frames]);
                }
            }
            if let Some(output) = &mut self.output {
                output.silence();
            }
            let after = first as f64;
            self.callback.process(&mut AudioBlock {
                frames,
                place: Place {
                    generation: self.generation,
                    position: self.position,
                    start: shift(start, after, rate),
                    sample_rate: rate,
                    discontinuity: std::mem::take(&mut self.discontinuity),
                },
                input: (self.input.as_ref())
                    .map(|input| input.input(frames, arrived.after(after, rate))),
                output: (self.output.as_mut())
                    .map(|output| output.output(frames, plays.after(after, rate))),
            });
            if let Some(output) = &self.output {
                for channel in 0..output.channels() {
                    write(channel, first, &output.channel(channel)[..frames]);
                }
            }
            self.position = self.position.saturating_add(frames as u64);
            first += frames;
        }
    }
}
