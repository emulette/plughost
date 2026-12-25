//! Even start times for callbacks that come unevenly.

use std::time::{Duration, Instant};

use super::block::shift;

/// How fast the estimated clock follows the calls, in hertz: slow enough to pass on little of a
/// call's jitter, fast enough to settle in a few seconds.
const BANDWIDTH: f64 = 0.5;
/// The largest step of the loop, which stays stable below 1, for blocks so long that the bandwidth
/// asks for more.
const MAX_STEP: f64 = 0.5;

/// How much of the time an estimated clock starts blocks early, to stay before their calls, is given
/// back, in seconds a second. Its first calls may come much later than those that follow, which then
/// hold messages back for a minute rather than for good, and the starts keep their spacing to a
/// ten-thousandth. A device's own times are off by no such start.
const GIVE_BACK: f64 = 0.0001;

/// How much of the difference from the device's clock each time of [`Evened`] takes over: of the
/// millisecond that a virtual device's clock is off by, a small part of the shortest period.
#[cfg(any(target_os = "linux", windows))]
const FOLLOW: f64 = 1.0 / 16.0;

/// The device's clock, followed from the times the calls come when the device gives none: a
/// second-order delay-locked loop, as JACK and PipeWire smooth theirs.
#[derive(Clone, Copy)]
struct Follower {
    /// When the next block is due.
    due: Instant,
    /// Seconds a frame takes on the device's clock.
    frame: f64,
}

/// The start time of each block, from the device's time where there is one and from the calls'
/// otherwise.
pub(super) struct Clock {
    sample_rate: f64,
    follower: Option<Follower>,
    /// The most the even time was ahead of a call, or the least it was behind, in seconds:
    /// what is taken off it so that no block starts after its call.
    ahead: Option<f64>,
    start: Option<Instant>,
    /// Whether the device gave the time of the last block.
    timed: bool,
}

impl Clock {
    pub(super) fn new(sample_rate: f64) -> Clock {
        Clock {
            sample_rate,
            follower: None,
            ahead: None,
            start: None,
            timed: false,
        }
    }

    pub(super) fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// Forgets the calls so far, whose spacing says nothing about those after a loss.
    pub(super) fn restart(&mut self) {
        self.follower = None;
        self.ahead = None;
    }

    /// The start of a block of `frames` frames called at `now`, whose first frame passes the device
    /// at `device` on its own clock. Never after `now`, and never before the start before it. A
    /// block of no frames tells nothing of the clock and leaves it as it is.
    pub(super) fn start(
        &mut self,
        now: Instant,
        device: Option<Instant>,
        frames: usize,
    ) -> Instant {
        if frames == 0 {
            return self.start.map_or(now, |start| start.min(now));
        }
        // How far the calls come after the device's times says nothing of how far they come after
        // times followed from the calls themselves, nor the other way round.
        if device.is_some() != self.timed {
            self.timed = device.is_some();
            self.restart();
        }
        let even = device.unwrap_or_else(|| self.follow(now, frames));
        let ahead = seconds_between(now, even);
        let back = match device {
            Some(_) => 0.0,
            None => GIVE_BACK * frames as f64 / self.sample_rate,
        };
        let ahead = self.ahead.map_or(ahead, |most| ahead.max(most - back));
        self.ahead = Some(ahead);
        let start = shift(even, -ahead, 1.0).min(now);
        let start = self.start.map_or(start, |before| start.max(before));
        self.start = Some(start);
        start
    }

    /// The even time of a block called at `now`, and the follower moved past it.
    fn follow(&mut self, now: Instant, frames: usize) -> Instant {
        let nominal = 1.0 / self.sample_rate;
        let follower = self.follower.get_or_insert(Follower {
            due: now,
            frame: nominal,
        });
        let even = follower.due;
        let error = seconds_between(even, now);
        let length = frames as f64;
        let step = (std::f64::consts::TAU * BANDWIDTH * length * nominal).min(MAX_STEP);
        let advance = std::f64::consts::SQRT_2 * step * error + length * follower.frame;
        follower.due = shift(even, advance, 1.0);
        follower.frame += step * step * error / length;
        even
    }
}

/// When the calls of a device play: at an even distance, though its clock is read with a jitter.
#[cfg(any(target_os = "linux", windows))]
#[derive(Default)]
pub(super) struct Evened {
    last: Option<Instant>,
}

#[cfg(any(target_os = "linux", windows))]
impl Evened {
    /// The time of the call after the last one, which was `seconds` long, that plays at `measured`
    /// by the device's clock.
    pub(super) fn next(&mut self, measured: Instant, seconds: f64) -> Instant {
        let next = self.last.map_or(measured, |last| {
            let even = shift(last, seconds, 1.0);
            shift(even, seconds_between(even, measured) * FOLLOW, 1.0)
        });
        self.last = Some(next);
        next
    }

    /// Forgets the calls so far, as after a loss.
    pub(super) fn restart(&mut self) {
        self.last = None;
    }
}

/// Seconds from `from` to `to`, negative when `to` is earlier.
pub(super) fn seconds_between(from: Instant, to: Instant) -> f64 {
    let after = to.saturating_duration_since(from);
    if after > Duration::ZERO {
        after.as_secs_f64()
    } else {
        -from.saturating_duration_since(to).as_secs_f64()
    }
}
