//! What a callback gets: planar buffers, and where and when they are in the stream.

use std::time::{Duration, Instant};

/// `time` moved by `frames` frames at `sample_rate`, back when they are negative; `time` itself
/// when the result is beyond what [`Instant`] holds.
pub(super) fn shift(time: Instant, frames: f64, sample_rate: f64) -> Instant {
    let Ok(by) = Duration::try_from_secs_f64((frames / sample_rate).abs()) else {
        return time;
    };
    if frames < 0.0 {
        time.checked_sub(by).unwrap_or(time)
    } else {
        time.checked_add(by).unwrap_or(time)
    }
}

/// When a block's first frame passes the device, on the clock of [`Instant::now`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamTime {
    instant: Instant,
    measured: bool,
}

impl StreamTime {
    pub(super) fn new(instant: Instant, measured: bool) -> StreamTime {
        StreamTime { instant, measured }
    }

    /// The same time `frames` frames later.
    pub(super) fn after(self, frames: f64, sample_rate: f64) -> StreamTime {
        StreamTime {
            instant: shift(self.instant, frames, sample_rate),
            ..self
        }
    }

    /// The time.
    #[must_use]
    pub fn instant(self) -> Instant {
        self.instant
    }

    /// Whether the device's clock gave the time. Otherwise it is estimated from when the callbacks
    /// came and the latency the device reports.
    #[must_use]
    pub fn is_measured(self) -> bool {
        self.measured
    }
}

/// Channels one after another in one buffer, each `stride` samples after the one before.
pub(super) struct Planes {
    samples: Vec<f32>,
    channels: usize,
    stride: usize,
}

impl Planes {
    pub(super) fn new(channels: usize, frames: usize) -> Planes {
        Planes {
            samples: vec![0.0; channels * frames],
            channels,
            stride: frames,
        }
    }

    pub(super) fn channels(&self) -> usize {
        self.channels
    }

    pub(super) fn silence(&mut self) {
        self.samples.fill(0.0);
    }

    /// The first `frames` frames of every channel as input that arrived at `time`.
    pub(super) fn input(&self, frames: usize, time: StreamTime) -> AudioInput<'_> {
        debug_assert!(frames <= self.stride);
        AudioInput {
            samples: &self.samples,
            channels: self.channels,
            stride: self.stride,
            frames,
            time,
        }
    }

    /// The first `frames` frames of every channel as output that plays at `time`.
    pub(super) fn output(&mut self, frames: usize, time: StreamTime) -> AudioOutput<'_> {
        debug_assert!(frames <= self.stride);
        AudioOutput {
            samples: &mut self.samples,
            channels: self.channels,
            stride: self.stride,
            frames,
            time,
        }
    }

    /// Channel `channel`, all the frames there is room for.
    pub(super) fn channel(&self, channel: usize) -> &[f32] {
        &self.samples[channel * self.stride..][..self.stride]
    }

    /// Channel `channel`, all the frames there is room for.
    pub(super) fn channel_mut(&mut self, channel: usize) -> &mut [f32] {
        &mut self.samples[channel * self.stride..][..self.stride]
    }
}

/// The input of an [`AudioBlock`], one slice of samples a channel.
#[derive(Clone, Copy)]
pub struct AudioInput<'a> {
    samples: &'a [f32],
    channels: usize,
    stride: usize,
    frames: usize,
    time: StreamTime,
}

impl<'a> AudioInput<'a> {
    /// The number of channels, at least one.
    #[must_use]
    pub fn channel_count(&self) -> usize {
        self.channels
    }

    /// The block's samples of channel `channel`; `None` past the last channel.
    #[must_use]
    pub fn channel(&self, channel: usize) -> Option<&'a [f32]> {
        (channel < self.channels).then(|| &self.samples[channel * self.stride..][..self.frames])
    }

    /// The block's samples of each channel.
    pub fn channels(&self) -> impl ExactSizeIterator<Item = &'a [f32]> + use<'a> {
        let frames = self.frames;
        self.samples
            .chunks_exact(self.stride)
            .map(move |channel| &channel[..frames])
    }

    /// When the first frame came in at the device.
    #[must_use]
    pub fn time(&self) -> StreamTime {
        self.time
    }
}

/// The output of an [`AudioBlock`], one slice of samples a channel. It is silent until the callback
/// writes to it.
pub struct AudioOutput<'a> {
    samples: &'a mut [f32],
    channels: usize,
    stride: usize,
    frames: usize,
    time: StreamTime,
}

impl AudioOutput<'_> {
    /// The number of channels, at least one.
    #[must_use]
    pub fn channel_count(&self) -> usize {
        self.channels
    }

    /// The block's samples of channel `channel`; `None` past the last channel.
    #[must_use]
    pub fn channel_mut(&mut self, channel: usize) -> Option<&mut [f32]> {
        (channel < self.channels).then(|| &mut self.samples[channel * self.stride..][..self.frames])
    }

    /// The block's samples of each channel.
    pub fn channels_mut(&mut self) -> impl ExactSizeIterator<Item = &mut [f32]> {
        let frames = self.frames;
        self.samples
            .chunks_exact_mut(self.stride)
            .map(move |channel| &mut channel[..frames])
    }

    /// When the first frame plays at the device.
    #[must_use]
    pub fn time(&self) -> StreamTime {
        self.time
    }
}

/// Where a block is in its stream.
#[derive(Clone, Copy)]
pub(super) struct Place {
    pub generation: u64,
    pub position: u64,
    pub start: Instant,
    pub sample_rate: f64,
    pub discontinuity: bool,
}

/// One call's audio: the input that arrived and the output to fill, of the same number of frames.
pub struct AudioBlock<'a> {
    pub(super) frames: usize,
    pub(super) place: Place,
    pub(super) input: Option<AudioInput<'a>>,
    pub(super) output: Option<AudioOutput<'a>>,
}

impl<'a> AudioBlock<'a> {
    /// Frames in each channel, from one to the format's [`max`](crate::audio::BufferFrames::max).
    #[must_use]
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// The stream's frames per second.
    #[must_use]
    pub fn sample_rate(&self) -> f64 {
        self.place.sample_rate
    }

    /// The input; `None` for a stream without one.
    #[must_use]
    pub fn input(&self) -> Option<AudioInput<'a>> {
        self.input
    }

    /// The output; `None` for a stream without one.
    #[must_use]
    pub fn output(&mut self) -> Option<&mut AudioOutput<'a>> {
        self.output.as_mut()
    }

    /// The first frame's place in the stream, which starts at 0. Frames the device lost count when
    /// it said how many they were.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.place.position
    }

    /// A number every started stream has of its own, higher than those of the streams started
    /// before it. A callback that sees another one has been started again, on a stream whose
    /// position begins at 0.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.place.generation
    }

    /// Whether audio was lost between the block before and this one: the device ran out of output
    /// or had to drop input. The first block of a stream follows none, so it is never set there.
    #[must_use]
    pub fn is_discontinuity(&self) -> bool {
        self.place.discontinuity
    }

    /// When the block started: the time of the call with the jitter of the calls taken out, which
    /// is never later than the call. The starts of consecutive blocks are as far apart as their
    /// frames, so messages placed by them ([`quantum_offset`](crate::quantum_offset)) keep their
    /// spacing though the device calls unevenly.
    #[must_use]
    pub fn start(&self) -> Instant {
        self.place.start
    }
}
