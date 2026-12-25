//! The performance counter, in which WASAPI tells times and by which [`Instant`] runs on Windows.

use std::time::{Duration, Instant};

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use super::client::UNITS;

/// One moment on both clocks.
#[derive(Clone, Copy)]
pub(super) struct Moment {
    pub now: Instant,
    /// The counter, in the units of WASAPI's times.
    counter: u64,
}

impl Moment {
    pub(super) fn now() -> Moment {
        let (mut ticks, mut frequency) = (0, 0);
        // SAFETY: the numbers' places outlive the calls.
        let read = unsafe {
            QueryPerformanceFrequency(&raw mut frequency)
                .and_then(|()| QueryPerformanceCounter(&raw mut ticks))
        };
        // Neither call fails on a system this crate runs on.
        debug_assert!(read.is_ok() && frequency > 0);
        let counter = i128::from(ticks) * i128::from(UNITS) / i128::from(frequency.max(1));
        Moment {
            now: Instant::now(),
            counter: u64::try_from(counter).unwrap_or(0),
        }
    }

    /// The moment the counter was at `counter`; `None` when it is beyond what [`Instant`] holds.
    pub(super) fn instant(&self, counter: u64) -> Option<Instant> {
        let nanos = 1_000_000_000 / u64::from(UNITS);
        let by = Duration::from_nanos(counter.abs_diff(self.counter).saturating_mul(nanos));
        if counter >= self.counter {
            self.now.checked_add(by)
        } else {
            self.now.checked_sub(by)
        }
    }
}
