//! The processing times of the quanta the device played, counted by the audio callback without
//! allocating or waiting and read by the control loop for their percentiles. Each power of two
//! of nanoseconds is cut into [`STEPS`] buckets, so a percentile is within 1% of the time it
//! stands for.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Buckets per power of two, from 128 ns up; below that, one per nanosecond.
const STEPS: u64 = 64;
const STEP_BITS: u32 = STEPS.trailing_zeros();
/// Enough buckets for any `u64` of nanoseconds.
const BUCKETS: usize = ((u64::BITS - STEP_BITS - 1) as usize + 2) * STEPS as usize;

/// The counts of the times in each bucket.
pub(crate) struct Histogram {
    counts: Box<[AtomicU64]>,
}

/// The counts of a [`Histogram`] at one moment.
#[derive(Clone)]
pub(crate) struct Counts(Vec<u64>);

impl Histogram {
    pub(super) fn new() -> Histogram {
        Histogram {
            counts: (0..BUCKETS).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Counts `time`, without allocating or waiting.
    pub(super) fn record(&self, time: Duration) {
        let nanoseconds = u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
        self.counts[bucket(nanoseconds)].fetch_add(1, Ordering::Relaxed);
    }

    /// The counts so far.
    pub(super) fn counts(&self) -> Counts {
        Counts(
            self.counts
                .iter()
                .map(|count| count.load(Ordering::Relaxed))
                .collect(),
        )
    }
}

impl Counts {
    /// No times counted.
    pub(super) fn zero() -> Counts {
        Counts(vec![0; BUCKETS])
    }

    /// The time `quantile` (0 to 1) of the times counted since `earlier` are at most, as the
    /// middle of its bucket; `None` when none were counted.
    pub(super) fn quantile_since(&self, earlier: &Counts, quantile: f64) -> Option<Duration> {
        let counts = || {
            self.0
                .iter()
                .zip(&earlier.0)
                .map(|(now, before)| now.saturating_sub(*before))
        };
        let total: u64 = counts().sum();
        // The rank, counted from 1, of the time at the quantile.
        let rank = ((quantile * total as f64).ceil() as u64).clamp(1, total.max(1));
        let mut seen = 0;
        for (index, count) in counts().enumerate() {
            seen += count;
            if count > 0 && seen >= rank {
                let (start, width) = range(index);
                return Some(Duration::from_nanos(start + width / 2));
            }
        }
        None
    }
}

/// The bucket of `nanoseconds`.
fn bucket(nanoseconds: u64) -> usize {
    let shift = (u64::BITS - 1 - (nanoseconds | STEPS).leading_zeros()) - STEP_BITS;
    ((u64::from(shift) << STEP_BITS) + (nanoseconds >> shift)) as usize
}

/// The first nanosecond of bucket `index`, and how many it holds.
fn range(index: usize) -> (u64, u64) {
    let index = index as u64;
    let shift = (index >> STEP_BITS).saturating_sub(1);
    let start = (index - (shift << STEP_BITS)) << shift;
    (start, 1 << shift)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_time_falls_in_a_bucket_that_holds_it() {
        for nanoseconds in (0..5000)
            .chain([1_000_000, 5_333_333, 25_000_000, u64::MAX / 3, u64::MAX])
            .chain((0..64).map(|bits| 1 << bits))
        {
            let index = bucket(nanoseconds);
            assert!(index < BUCKETS, "{nanoseconds}");
            let (start, width) = range(index);
            assert!(
                start <= nanoseconds && nanoseconds - start < width,
                "{nanoseconds} in {start} + {width}"
            );
            // From 128 ns on, a bucket is at most a 64th of its start wide.
            assert!(width == 1 || width * 64 <= start, "{nanoseconds}");
        }
        // The buckets follow one another.
        for index in 1..BUCKETS {
            let (start, width) = range(index - 1);
            assert_eq!(range(index).0, start + width, "{index}");
        }
    }

    #[test]
    fn the_quantiles_are_those_of_the_times_counted_since() {
        let histogram = Histogram::new();
        let close = |time: Option<Duration>, expected: Duration| {
            let time = time.unwrap();
            let difference = time.abs_diff(expected).as_secs_f64();
            assert!(difference <= expected.as_secs_f64() / 100.0, "{time:?}");
        };
        histogram.record(Duration::from_secs(1));
        let earlier = histogram.counts();
        assert_eq!(histogram.counts().quantile_since(&earlier, 0.99), None);
        // 1990 quanta of 1 ms, 9 of 2 ms and 1 of 5 ms.
        for _ in 0..1990 {
            histogram.record(Duration::from_millis(1));
        }
        for _ in 0..9 {
            histogram.record(Duration::from_millis(2));
        }
        histogram.record(Duration::from_millis(5));
        let counts = histogram.counts();
        close(
            counts.quantile_since(&earlier, 0.5),
            Duration::from_millis(1),
        );
        close(
            counts.quantile_since(&earlier, 0.99),
            Duration::from_millis(1),
        );
        close(
            counts.quantile_since(&earlier, 0.999),
            Duration::from_millis(2),
        );
        close(
            counts.quantile_since(&earlier, 1.0),
            Duration::from_millis(5),
        );
        // The second counted before `earlier` belongs to the whole count.
        close(
            counts.quantile_since(&Counts::zero(), 1.0),
            Duration::from_secs(1),
        );
    }
}
