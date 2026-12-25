//! What a device runs at.

use crate::AudioError;

/// The most channels of one direction a device may have: well beyond the 128 of the largest
/// interfaces and of an ASIO or Dante driver.
pub(super) const MAX_CHANNELS: usize = 1024;
/// The most frames of one call: past PipeWire's largest quantum, 8192, and the second a WASAPI
/// device may buffer at 48 kHz.
pub(super) const MAX_FRAMES: usize = 65_536;

/// How many frames a device asks for in each call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BufferFrames {
    /// The same number in every call.
    Fixed(usize),
    /// From one up to this many, different from call to call.
    UpTo(usize),
}

impl BufferFrames {
    /// The most frames one call has.
    #[must_use]
    pub fn max(self) -> usize {
        match self {
            BufferFrames::Fixed(frames) | BufferFrames::UpTo(frames) => frames,
        }
    }

    /// The most blocks of `quantum` frames a [`FixedQuantum`](crate::audio::FixedQuantum) runs in
    /// one call. What processes them elsewhere and hands them back later, as a realtime endpoint
    /// does, needs that many quanta of latency to have a whole call's time for them. At least 1,
    /// also for a quantum of 0.
    #[must_use]
    pub fn quanta(self, quantum: usize) -> usize {
        self.max().div_ceil(quantum.max(1)).max(1)
    }
}

/// One direction of a [`StreamFormat`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelFormat {
    /// Channels each block has, at least one.
    pub channels: usize,
    /// Frames between the device's connector and the callback, as far as the device tells them:
    /// for an input, from a sound's arrival to the block it is in; for an output, from the block to
    /// its sound. A device may leave out part of it, so an application that lines up what it
    /// records measures the rest.
    pub latency: usize,
}

impl ChannelFormat {
    /// `channels` channels, `latency` frames from the connector.
    #[doc(hidden)]
    #[must_use]
    pub fn new(channels: usize, latency: usize) -> ChannelFormat {
        ChannelFormat { channels, latency }
    }
}

/// What an open stream really runs at, which may differ from what was asked for. It has an input,
/// an output or both.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct StreamFormat {
    /// Frames per second, positive and finite.
    pub sample_rate: f64,
    /// Frames of each call.
    pub frames: BufferFrames,
    /// The input; `None` when the stream has none.
    pub input: Option<ChannelFormat>,
    /// The output; `None` when the stream has none.
    pub output: Option<ChannelFormat>,
}

impl StreamFormat {
    /// The format of a stream, checked here once as the numbers come from a device.
    ///
    /// # Errors
    ///
    /// [`AudioError::Format`] for a rate that is not positive and finite, for calls or directions
    /// without frames or channels or with more than any device has, and for no direction at all.
    #[doc(hidden)]
    pub fn new(
        sample_rate: f64,
        frames: BufferFrames,
        input: Option<ChannelFormat>,
        output: Option<ChannelFormat>,
    ) -> Result<StreamFormat, AudioError> {
        let channels = |direction: Option<ChannelFormat>| {
            direction.is_none_or(|format| (1..=MAX_CHANNELS).contains(&format.channels))
        };
        let usable = sample_rate.is_finite()
            && sample_rate > 0.0
            && (1..=MAX_FRAMES).contains(&frames.max())
            && channels(input)
            && channels(output)
            && (input.is_some() || output.is_some());
        if !usable {
            return Err(AudioError::Format);
        }
        Ok(StreamFormat {
            sample_rate,
            frames,
            input,
            output,
        })
    }
}
