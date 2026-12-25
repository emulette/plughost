//! The loop of an input: every packet the device has, at each wake.

use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, IAudioCaptureClient,
};
use windows::core::Result;

use super::client::Client;
use super::time::Moment;
use super::worker::{Shared, Wake};
use crate::audio::backend::{Call, Driver, Feeder};

/// How old a packet's time may be: more than any input's latency and buffer. After one still older
/// the output would wait up to a call longer for its input, for good.
const OLDEST: Duration = Duration::from_secs(1);

/// The time `told` of a packet of `length` that is taken at `now`, if it can be that of its first
/// frame. Some inputs tell when the packet was ready, a whole length later, and the times of the
/// system's sound are off by up to 2 ms, so the line is half a length.
fn arrival(told: Instant, now: Instant, length: Duration) -> Option<Instant> {
    let ago = now.saturating_duration_since(told);
    (length / 2..=OLDEST).contains(&ago).then_some(told)
}

/// What gets an input's packets.
pub(super) enum Sink<'a> {
    Driver(&'a mut Driver),
    Feeder(&'a mut Feeder),
}

/// A client that records.
pub(super) struct Recording<'a> {
    client: &'a Client,
    capture: IAudioCaptureClient,
    /// A packet came.
    begun: bool,
}

/// A packet as the system tells of it.
struct Packet {
    data: *const f32,
    frames: u32,
    flags: u32,
    /// By the performance counter.
    at: u64,
}

impl<'a> Recording<'a> {
    pub(super) fn start(client: &'a Client) -> Result<Recording<'a>> {
        // SAFETY: the client is initialized for recording; neither call takes anything.
        let capture = unsafe {
            let capture = client.client.GetService()?;
            client.client.Start()?;
            capture
        };
        Ok(Recording {
            client,
            capture,
            begun: false,
        })
    }

    /// Gives `sink` the packets until the stream stops or ends.
    pub(super) fn run(&mut self, stream: &Shared, mut sink: Sink<'_>) -> Result<()> {
        loop {
            match stream.wait(*self.client.ready)? {
                Wake::Stop => return Ok(()),
                Wake::Ready => {}
                // The call below fails for a device that is gone, and always for the system's sound.
                // That has packets all the time once it has begun, but may begin later than this.
                Wake::Timeout if !self.begun && self.client.is_system_sound() => continue,
                Wake::Timeout => {
                    // SAFETY: takes nothing.
                    unsafe { self.client.client.GetCurrentPadding() }?;
                    continue;
                }
            }
            let moment = Moment::now();
            if stream.ended() {
                return Ok(());
            }
            while let Some(packet) = self.packet()? {
                self.pass(&packet, &moment, &mut sink);
                // SAFETY: gives back the packet, whose samples are not used any more.
                unsafe { self.capture.ReleaseBuffer(packet.frames) }?;
            }
        }
    }

    /// The next packet, to be released; `None` when there is none yet.
    fn packet(&self) -> Result<Option<Packet>> {
        let (mut data, mut frames, mut flags, mut at) = (std::ptr::null_mut(), 0, 0, 0);
        // SAFETY: the places outlive the call.
        unsafe {
            self.capture.GetBuffer(
                &raw mut data,
                &raw mut frames,
                &raw mut flags,
                None,
                Some(&raw mut at),
            )
        }?;
        Ok((frames > 0).then_some(Packet {
            data: data.cast(),
            frames,
            flags,
            at,
        }))
    }

    fn pass(&mut self, packet: &Packet, moment: &Moment, sink: &mut Sink<'_>) {
        let has = |flag: i32| packet.flags & flag.cast_unsigned() != 0;
        let (frames, channels) = (packet.frames as usize, self.client.channels);
        let length = Duration::from_secs_f64(frames as f64 / f64::from(self.client.sample_rate));
        let arrived = (moment.instant(packet.at))
            .filter(|_| !has(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0))
            .and_then(|told| arrival(told, moment.now, length));
        let call = Call {
            frames,
            now: moment.now,
            input: arrived,
            output: None,
            // The first packet has the flag too, though nothing came before it.
            lost: (self.begun && has(AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0)).then_some(0),
        };
        self.begun = true;
        let samples = if has(AUDCLNT_BUFFERFLAGS_SILENT.0) {
            &[][..]
        } else {
            // SAFETY: a packet has its frames in the client's format, `f32` samples side by side,
            // until it is released.
            unsafe { std::slice::from_raw_parts(packet.data, frames * channels) }
        };
        let read = |channel, first, into: &mut [f32]| {
            let from = samples.get(first * channels + channel..).unwrap_or(&[]);
            if from.is_empty() {
                into.fill(0.0);
            }
            for (sample, from) in into.iter_mut().zip(from.iter().step_by(channels)) {
                *sample = *from;
            }
        };
        match sink {
            Sink::Driver(driver) => driver.run(&call, read, |_, _, _| {}),
            Sink::Feeder(feeder) => feeder.feed(&call, read),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_s_time_counts_when_it_can_be_that_of_its_first_frame() {
        let told = Instant::now();
        let length = Duration::from_millis(10);
        let cases = [
            (Duration::from_millis(8), true),
            // As it was ready.
            (Duration::ZERO, false),
            (Duration::from_millis(25), true),
            (OLDEST + Duration::from_millis(1), false),
        ];
        for (ago, counts) in cases {
            let arrived = arrival(told, told + ago, length);
            assert_eq!(arrived, counts.then_some(told), "told {ago:?} ago");
        }
    }
}
