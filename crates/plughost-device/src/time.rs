//! Times of MIDI messages in an audio callback's quanta, on the monotonic clock ([`Instant`]) an
//! application reads at the start of each callback and the devices read as each message arrives.
//! Messages go one quantum late each way, which keeps their spacing: a message that arrived during
//! one quantum plays in the next at the offset where it arrived, and an output message goes to the
//! device one quantum after the start of the quantum that produced it, plus its offset.

use std::time::{Duration, Instant};

/// The frame of the next quantum at which a message that arrived at `arrival` plays: where its
/// arrival fell in the quantum of `quantum` frames at `sample_rate` that started at
/// `previous_callback`, the start of the callback before the one that takes it. A message that
/// arrived before `previous_callback` is late and plays at 0; one that arrived more than a
/// quantum after it, because the next callback came late, plays at the quantum's last frame. So
/// offsets never decrease for messages taken in their order of arrival.
///
/// A `sample_rate` that is not positive, NaN included, gives 0.
#[must_use]
pub fn quantum_offset(
    arrival: Instant,
    previous_callback: Instant,
    quantum: usize,
    sample_rate: f64,
) -> usize {
    let frames = arrival
        .saturating_duration_since(previous_callback)
        .as_secs_f64()
        * sample_rate;
    // A cast of NaN or a negative number gives 0, and of one beyond the range, the maximum.
    (frames as usize).min(quantum.saturating_sub(1))
}

/// When an output message at frame `offset` of the quantum of `quantum` frames at `sample_rate`
/// that started at `callback` is due at the device: one quantum after `callback`, plus `offset`.
///
/// A `sample_rate` that is not positive and finite, or a time beyond what [`Instant`] holds,
/// gives `callback`.
#[must_use]
pub fn message_time(callback: Instant, offset: usize, quantum: usize, sample_rate: f64) -> Instant {
    Duration::try_from_secs_f64(quantum.saturating_add(offset) as f64 / sample_rate)
        .ok()
        .and_then(|after| callback.checked_add(after))
        .unwrap_or(callback)
}

/// When frame `offset` of a block at `sample_rate` plays, whose first frame plays at `plays`, as an
/// audio device tells it: when an output message at that frame is due to sound with the block's
/// audio. [`message_time`] is for a callback that knows only when it was called.
///
/// A `sample_rate` that is not positive and finite, or a time beyond what [`Instant`] holds,
/// gives `plays`.
#[must_use]
pub fn frame_time(plays: Instant, offset: usize, sample_rate: f64) -> Instant {
    message_time(plays, offset, 0, sample_rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn frames(count: u32) -> Duration {
        Duration::from_secs_f64(f64::from(count) / RATE)
    }

    #[test]
    fn a_message_plays_where_it_arrived_in_the_previous_quantum_and_keeps_its_spacing() {
        let previous = Instant::now();
        let offsets: Vec<usize> = [0, 10, 100, 255]
            .map(|frame| {
                // A hair past the frame, so that float rounding does not land on the one before.
                let arrival = previous + frames(frame) + Duration::from_nanos(100);
                quantum_offset(arrival, previous, 256, RATE)
            })
            .into();
        assert_eq!(offsets, [0, 10, 100, 255]);
    }

    #[test]
    fn a_late_message_plays_at_the_start_and_one_after_a_late_callback_at_the_end() {
        let previous = Instant::now() + Duration::from_secs(1);
        assert_eq!(
            quantum_offset(previous - frames(30), previous, 256, RATE),
            0
        );
        assert_eq!(
            quantum_offset(previous + frames(300), previous, 256, RATE),
            255
        );
        assert_eq!(quantum_offset(previous, previous, 0, RATE), 0);
    }

    #[test]
    fn a_rate_that_is_not_positive_gives_the_start() {
        let previous = Instant::now();
        let arrival = previous + frames(100);
        for rate in [0.0, -RATE, f64::NAN] {
            assert_eq!(quantum_offset(arrival, previous, 256, rate), 0);
            assert_eq!(message_time(previous, 10, 256, rate), previous);
        }
    }

    #[test]
    fn an_output_message_is_due_a_quantum_after_its_quantum_started_or_with_its_audio() {
        let callback = Instant::now();
        let due = message_time(callback, 44, 256, RATE);
        let expected = callback + frames(300);
        let difference = due.max(expected) - due.min(expected);
        assert!(difference < Duration::from_nanos(10), "{difference:?}");
        assert_eq!(frame_time(callback, 300, RATE), due);
    }
}
