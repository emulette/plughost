//! When the timers plugins register with the host fall due.

use std::time::{Duration, Instant};

/// When a timer called at `now`, for having fallen due at `due`, falls due again: a period after
/// it was due, so that calls that come late do not slow it down, or a period after `now` when it
/// missed that time too. `None` for a period too long to fall due.
pub(crate) fn next_due(due: Instant, period: Duration, now: Instant) -> Option<Instant> {
    due.checked_add(period)
        .filter(|next| *next > now)
        .or_else(|| now.checked_add(period))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timer_keeps_its_pace_when_called_late_and_skips_the_times_it_missed() {
        let period = Duration::from_millis(16);
        let due = Instant::now();
        let late = due + Duration::from_millis(4);
        assert_eq!(next_due(due, period, late), Some(due + period));
        let missed = due + Duration::from_millis(40);
        assert_eq!(next_due(due, period, missed), Some(missed + period));
        assert_eq!(next_due(due, Duration::MAX, late), None);
    }
}
