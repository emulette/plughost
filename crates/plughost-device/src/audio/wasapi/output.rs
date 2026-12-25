//! The loop of an output: one period of the callback's audio at a time, whenever the device's
//! buffer has room for it within the frames that [`Client::queued`] says to keep there.

use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{AUDCLNT_BUFFERFLAGS_SILENT, IAudioClock, IAudioRenderClient};
use windows::core::Result;

use super::client::Client;
use super::time::Moment;
use super::worker::{Shared, Wake};
use crate::audio::backend::{Call, Driver, Follower};
use crate::audio::block::shift;
use crate::audio::clock::seconds_between;

/// How long the device's clock may take to move, during which the output is silent so that every
/// call has a time: far more than the 25 ms of devices that work.
const CLOCK_WAIT: Duration = Duration::from_millis(200);
/// How much of the difference from the device's clock each call's time takes over: of the
/// millisecond that a virtual device's clock is off by, a small part of the shortest period.
const FOLLOW: f64 = 1.0 / 16.0;

/// A client that plays.
pub(super) struct Playing<'a> {
    client: &'a Client,
    render: IAudioRenderClient,
    clock: IAudioClock,
    /// The clock's units in a second, of any size.
    frequency: u64,
    /// Frames given to the device.
    written: u64,
    /// The frames the device had played at a time of the performance counter, as last read; `None`
    /// until it has played some.
    played: Option<(f64, u64)>,
    /// When the period of the last call plays.
    plays: Option<Instant>,
}

impl<'a> Playing<'a> {
    pub(super) fn start(client: &'a Client) -> Result<Playing<'a>> {
        // SAFETY: the client is initialized for playing, and its services take nothing.
        let (render, clock, frequency) = unsafe {
            let clock: IAudioClock = client.client.GetService()?;
            let frequency = clock.GetFrequency()?;
            (client.client.GetService()?, clock, frequency)
        };
        let mut playing = Playing {
            client,
            render,
            clock,
            frequency,
            written: 0,
            played: None,
            plays: None,
        };
        for _ in 0..client.queued() / client.period {
            playing.silence()?;
        }
        // SAFETY: takes nothing.
        unsafe { client.client.Start() }?;
        Ok(playing)
    }

    /// Writes a period of silence.
    fn silence(&mut self) -> Result<()> {
        let period = self.client.period;
        // SAFETY: the buffer is given back unread, as silence.
        unsafe {
            self.render.GetBuffer(period)?;
            self.render
                .ReleaseBuffer(period, AUDCLNT_BUFFERFLAGS_SILENT.0.cast_unsigned())
        }?;
        self.written += u64::from(period);
        Ok(())
    }

    /// Frames that wait to be played.
    fn padding(&self) -> Result<u32> {
        // SAFETY: takes nothing.
        unsafe { self.client.client.GetCurrentPadding() }
    }

    /// Looks at the device's clock.
    fn look(&mut self) {
        let (mut position, mut at) = (0, 0);
        // SAFETY: the numbers' places outlive the call.
        let read = unsafe { self.clock.GetPosition(&raw mut position, Some(&raw mut at)) };
        if read.is_ok() && position > 0 && self.frequency > 0 {
            let seconds = position as f64 / self.frequency as f64;
            self.played = Some((seconds * f64::from(self.client.sample_rate), at));
        }
    }

    /// When the frame written next plays. The times of calls keep an even distance, though the
    /// device's clock is read with a jitter, except after a loss.
    fn next(&mut self, moment: &Moment, lost: bool) -> Option<Instant> {
        let rate = f64::from(self.client.sample_rate);
        let (played, at) = self.played?;
        let measured = shift(moment.instant(at)?, self.written as f64 - played, rate);
        let plays = match self.plays.filter(|_| !lost) {
            Some(last) => {
                let even = shift(last, f64::from(self.client.period), rate);
                shift(even, seconds_between(even, measured) * FOLLOW, 1.0)
            }
            None => measured,
        };
        self.plays = Some(plays);
        Some(plays)
    }

    /// Calls `driver`, with the input `follower` gets, until the stream stops or ends.
    pub(super) fn run(
        &mut self,
        stream: &Shared,
        driver: &mut Driver,
        mut follower: Option<&mut Follower>,
    ) -> Result<()> {
        let Client {
            period, channels, ..
        } = *self.client;
        let rate = f64::from(self.client.sample_rate);
        let length = f64::from(period);
        let queued = self.client.queued();
        let limit = Instant::now() + CLOCK_WAIT;
        // When the last call began.
        let mut last = None;
        // When the device finds nothing more, unless more is written. It comes once a period, so
        // what is queued lasts until a period after it.
        let mut dry: Option<Instant> = None;
        let mut lost = None;
        loop {
            if stream.stopping() || stream.ended() {
                return Ok(());
            }
            // Fails for a device that is gone, which sets no event any more.
            let padding = self.padding()?;
            if padding.saturating_add(period) > queued {
                match stream.wait(*self.client.ready)? {
                    Wake::Stop => return Ok(()),
                    Wake::Ready | Wake::Timeout => continue,
                }
            }
            // After a hold-up several periods are due at once. A callback that hands each to another
            // process needs time to get one back before the next.
            let rest = last.map(|last| {
                shift(last, length / 2.0, rate).saturating_duration_since(Instant::now())
            });
            if let Some(rest) = rest.filter(|rest| !rest.is_zero()) {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the time between two calls is what is wanted, and a wait on an event \
                              ends only at a tick of the system's timer, up to 15.6 ms later"
                )]
                std::thread::sleep(rest);
                continue;
            }
            let moment = Moment::now();
            self.look();
            if self.played.is_none() && moment.now < limit {
                self.silence()?;
                continue;
            }
            last = Some(moment.now);
            let call = Call {
                frames: period as usize,
                now: moment.now,
                input: None,
                output: self.next(&moment, lost.is_some()),
                lost: lost.take(),
            };
            // SAFETY: the engine gives a buffer of a period's frames in the client's format, `f32`
            // samples side by side, which is this thread's until it is released.
            let samples = unsafe {
                let data = self.render.GetBuffer(period)?.cast::<f32>();
                std::slice::from_raw_parts_mut(data, period as usize * channels)
            };
            let write = |channel, first, from: &[f32]| {
                let places = samples[first * channels + channel..].iter_mut();
                for (place, sample) in places.step_by(channels).zip(from) {
                    *place = *sample;
                }
            };
            match &mut follower {
                Some(follower) => {
                    let call = follower.follow(&call);
                    let read =
                        |channel, first, into: &mut [f32]| follower.read(channel, first, into);
                    driver.run(&call, read, write);
                }
                None => driver.run(&call, |_, _, _| {}, write),
            }
            let now = Instant::now();
            dry = if dry.is_some_and(|dry| dry <= now) && self.padding()? == 0 {
                lost = Some(0);
                Some(shift(now, 2.0 * length, rate))
            } else {
                Some(shift(moment.now, f64::from(padding) + 2.0 * length, rate))
            };
            // SAFETY: gives back the buffer taken above, all of which was written.
            unsafe { self.render.ReleaseBuffer(period, 0) }?;
            self.written += u64::from(period);
        }
    }
}
