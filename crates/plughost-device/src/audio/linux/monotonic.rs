//! Times of the kernel's `CLOCK_MONOTONIC`, which ALSA and PipeWire give theirs in, as [`Instant`]s.

use std::time::{Duration, Instant};

use rustix::time::{ClockId, clock_gettime};

/// How old a time told by a device may be: more than the latency and buffer of any that works.
pub(super) const OLDEST: Duration = Duration::from_secs(1);

/// The time on the clock.
pub(super) fn clock() -> Duration {
    Duration::try_from(clock_gettime(ClockId::Monotonic)).unwrap_or_default()
}

/// The moment of a stamp `told`, when the clock it is of is at `clock` and it is `now`; `now` for a
/// stamp that cannot be one of a device that has run since it was `readied`.
pub(super) fn stamped(told: Duration, readied: Duration, clock: Duration, now: Instant) -> Instant {
    (clock.checked_sub(told))
        .filter(|ago| told >= readied && *ago <= OLDEST)
        .and_then(|ago| now.checked_sub(ago))
        .unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stamp_counts_when_a_running_device_can_have_made_it() {
        let now = Instant::now();
        let (readied, clock) = (Duration::from_millis(99_500), Duration::from_secs(100));
        let ago = |millis| now.checked_sub(Duration::from_millis(millis)).unwrap();
        for (told, at) in [
            (Duration::from_millis(99_990), ago(10)),
            (clock, now),
            // Of a device that does not stamp, of the time of day, and of the run before.
            (Duration::ZERO, now),
            (Duration::from_secs(1_700_000_000), now),
            (Duration::from_millis(99_400), now),
        ] {
            assert_eq!(stamped(told, readied, clock, now), at, "{told:?}");
        }
        let still = Duration::from_millis(98_900);
        assert_eq!(stamped(still, Duration::ZERO, clock, now), now);
    }
}
