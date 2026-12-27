//! Caller-owned timeline positions. Processing elapsed time belongs to the native processor.

use crate::InputError;

/// Musical meter; numerator must be nonzero and denominator a power of two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimeSignature {
    /// Number of denominator note units in a bar.
    pub numerator: u16,
    /// Note unit, such as 4 for quarter notes or 8 for eighth notes.
    pub denominator: u16,
}

impl TimeSignature {
    /// `numerator` beats of `denominator` note values per bar.
    #[must_use]
    pub const fn new(numerator: u16, denominator: u16) -> TimeSignature {
        TimeSignature {
            numerator,
            denominator,
        }
    }
}

/// Musical positions are quarter notes, including for compound meters.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct LoopRegion {
    /// Start position in quarter notes.
    pub start: f64,
    /// Exclusive loop end in quarter notes; greater than `start`.
    pub end: f64,
    /// Loop start on the caller’s absolute sample timeline.
    pub sample_start: i64,
    /// Exclusive loop end in samples; greater than `sample_start`.
    pub sample_end: i64,
}

impl LoopRegion {
    /// A loop from `start` to `end` in quarter notes, which are samples `sample_start` to
    /// `sample_end`.
    #[must_use]
    pub const fn new(start: f64, end: f64, sample_start: i64, sample_end: i64) -> LoopRegion {
        LoopRegion {
            start,
            end,
            sample_start,
            sample_end,
        }
    }
}

/// Caller-supplied start and numbering of the current musical bar.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct BarPosition {
    /// Start position in quarter notes.
    pub start: f64,
    /// Caller-supplied bar number; advancement increments it at bar boundaries.
    pub number: i32,
}

impl BarPosition {
    /// Bar `number`, which starts at `start` quarter notes.
    #[must_use]
    pub const fn new(start: f64, number: i32) -> BarPosition {
        BarPosition { start, number }
    }
}

/// A chord in one octave. The lowest bit is its root, including for inversions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Chord {
    /// Pitch class of the root, from C (0) through B (11).
    pub root: u8,
    /// Pitch class of the lowest note, from C (0) through B (11).
    pub bass: u8,
    /// A bit per semitone above the root. A major triad is `0x091`.
    pub mask: u16,
}

impl Chord {
    /// The chord of `mask` relative to `root`, with `bass` as its lowest note.
    #[must_use]
    pub const fn new(root: u8, bass: u8, mask: u16) -> Self {
        Self { root, bass, mask }
    }

    pub(crate) const fn is_valid(&self) -> bool {
        self.root < 12 && self.bass < 12 && self.mask <= 0x0fff
    }
}

/// A snapshot at the first sample of a block. `None` fields are unavailable, never synthesized.
/// A seek is a discontinuity between consecutive snapshots. Loop wrapping is caller-owned.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Transport {
    /// Signed absolute sample position of the block’s first frame.
    pub sample_position: i64,
    /// System clock in nanoseconds at the first frame, for VST3. Its origin is the caller's.
    /// Supply a fresh timestamp for each block. Rendering never reads a wall clock.
    pub system_time_ns: Option<i64>,
    /// Current chord for VST3, including its root (bit zero). Use `None` for no chord.
    pub chord: Option<Chord>,
    /// Absolute musical position in quarter notes, when available.
    pub beat_position: Option<f64>,
    /// Current bar start and number; requires an available beat position.
    pub bar_position: Option<BarPosition>,
    /// Finite, positive quarter notes per minute, when available.
    pub tempo: Option<f64>,
    /// Current musical meter, when available.
    pub time_signature: Option<TimeSignature>,
    /// Whether transport advances while samples are processed.
    pub playing: bool,
    /// Active loop boundaries, when available; wrapping remains caller-owned.
    pub loop_region: Option<LoopRegion>,
}

impl Transport {
    /// A position with no musical time, tempo, meter or loop.
    #[must_use]
    pub fn new(sample_position: i64, playing: bool) -> Transport {
        Transport {
            sample_position,
            system_time_ns: None,
            chord: None,
            beat_position: None,
            bar_position: None,
            tempo: None,
            time_signature: None,
            playing,
            loop_region: None,
        }
    }

    /// Checks scalar ranges and consistency without querying a plugin.
    /// `Transport::validate_at_rate` additionally checks sample positions at the prepared rate.
    ///
    /// # Errors
    ///
    /// Fails with [`InputError::Transport`] for values out of range or inconsistent.
    pub fn validate(&self) -> Result<(), InputError> {
        // CLAP represents beats/seconds as signed 31-bit fixed point. Keep positions in the
        // common representable range instead of silently saturating at the format boundary.
        let beat = |v: f64| (-4_294_967_296.0..4_294_967_296.0).contains(&v);
        if self.beat_position.is_some_and(|v| !beat(v))
            || self
                .chord
                .is_some_and(|chord| !chord.is_valid() || chord.mask & 1 == 0)
            || self.bar_position.is_some_and(|v| {
                !beat(v.start) || self.beat_position.is_none_or(|position| v.start > position)
            })
            || self.tempo.is_some_and(|v| !v.is_finite() || v <= 0.0)
            || self
                .time_signature
                .is_some_and(|v| v.numerator == 0 || !v.denominator.is_power_of_two())
            || self.loop_region.is_some_and(|v| {
                !beat(v.start)
                    || !beat(v.end)
                    || v.start >= v.end
                    || v.sample_start >= v.sample_end
                    || self.beat_position.is_none()
            })
        {
            return Err(InputError::Transport);
        }
        Ok(())
    }

    /// Check representability at the configured rate before calling any native processor.
    ///
    /// # Errors
    ///
    /// Fails with [`InputError::SampleRate`] for a sample rate that is not finite and positive,
    /// and [`InputError::Transport`] for a transport that is not valid or not representable at
    /// it.
    pub fn validate_at_rate(&self, sample_rate: f64) -> Result<(), InputError> {
        crate::config::validate_processing(sample_rate, 1)?;
        self.validate()?;
        let valid = |position: i64| {
            (-4_294_967_296.0..4_294_967_296.0).contains(&(position as f64 / sample_rate))
        };
        if !valid(self.sample_position)
            || self
                .loop_region
                .is_some_and(|region| !valid(region.sample_start) || !valid(region.sample_end))
        {
            return Err(InputError::Transport);
        }
        Ok(())
    }

    /// Advance within a constant-tempo segment. Stopped transport stays in place.
    /// The chord remains in effect. A nonzero advance clears the caller's system clock
    /// reading, even when stopped, since elapsed render time need not equal elapsed wall time.
    ///
    /// # Errors
    ///
    /// As [`Transport::validate_at_rate`], before and after advancing, and
    /// [`InputError::Transport`] when the position overflows.
    pub fn advanced(self, frames: usize, sample_rate: f64) -> Result<Self, InputError> {
        self.validate_at_rate(sample_rate)?;
        let mut next = self;
        if frames != 0 {
            next.system_time_ns = None;
        }
        if !self.playing {
            return Ok(next);
        }
        next.sample_position = self
            .sample_position
            .checked_add(i64::try_from(frames).map_err(|_| InputError::Transport)?)
            .ok_or(InputError::Transport)?;
        if let (Some(beat), Some(tempo)) = (self.beat_position, self.tempo) {
            let beats = beat + frames as f64 / sample_rate * tempo / 60.0;
            next.beat_position = Some(beats);
            if let (Some(bar), Some(meter)) = (self.bar_position, self.time_signature) {
                let length = f64::from(meter.numerator) * 4.0 / f64::from(meter.denominator);
                let mut count = ((beats - bar.start) / length).floor();
                // Just below a bar line, `beats - bar.start` can round up to it; that bar has
                // not started yet.
                if bar.start + count * length > beats {
                    count -= 1.0;
                }
                let number = f64::from(bar.number) + count;
                if !number.is_finite() || number < i32::MIN as f64 || number > i32::MAX as f64 {
                    return Err(InputError::Transport);
                }
                next.bar_position = Some(BarPosition {
                    start: bar.start + count * length,
                    number: number as i32,
                });
            } else if frames != 0 {
                next.bar_position = None;
            }
        } else if frames != 0 {
            next.beat_position = None;
            next.bar_position = None;
            next.loop_region = None;
        }
        next.validate_at_rate(sample_rate)?;
        Ok(next)
    }
}

/// Explicit block duration, independent of the presence of audio channels.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct BlockContext {
    /// Frames to process, independent of audio channel count; may be zero.
    pub frames: usize,
    /// Snapshot at the first frame, or `None` when time information is unavailable.
    pub transport: Option<Transport>,
}

impl BlockContext {
    /// Constructs a block duration with no transport snapshot.
    #[must_use]
    pub const fn new(frames: usize) -> Self {
        Self {
            frames,
            transport: None,
        }
    }

    /// The same block at `transport`.
    #[must_use]
    pub const fn with_transport(self, transport: Transport) -> Self {
        Self {
            transport: Some(transport),
            ..self
        }
    }

    /// Checks that the frame count fits native block lengths and validates any transport.
    ///
    /// # Errors
    ///
    /// Fails with [`InputError::BlockSize`] for a frame count over `i32::MAX`, and as
    /// [`Transport::validate`] for its transport.
    pub fn validate(&self) -> Result<(), InputError> {
        if self.frames > i32::MAX as usize {
            return Err(InputError::BlockSize);
        }
        if let Some(transport) = self.transport {
            transport.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_original_block_has_the_callers_clock_reading() {
        for playing in [true, false] {
            let mut time = Transport::new(10, playing);
            time.chord = Some(Chord::new(0, 4, 0x91));
            time.system_time_ns = Some(0);
            assert_eq!(time.advanced(0, 48_000.0).unwrap(), time);
            let next = time.advanced(64, 48_000.0).unwrap();
            assert_eq!(next.system_time_ns, None);
            assert_eq!(next.chord, time.chord);
            for invalid in [
                Chord::new(12, 4, 1),
                Chord::new(0, 12, 1),
                Chord::new(0, 0, 0x1001),
                Chord::new(0, 0, 0x90),
            ] {
                time.chord = Some(invalid);
                assert_eq!(time.validate(), Err(InputError::Transport));
            }
        }
    }

    #[test]
    fn a_beat_just_below_a_bar_boundary_stays_in_the_earlier_bar() {
        // `beat - start` rounds to exactly nine 3/4 bars, although the beat is before the ninth
        // bar line.
        let start = -25.380543983444497;
        let beat = 1.6194560165555028;
        let mut transport = Transport::new(0, true);
        transport.beat_position = Some(beat);
        transport.tempo = Some(120.0);
        transport.time_signature = Some(TimeSignature {
            numerator: 3,
            denominator: 4,
        });
        transport.bar_position = Some(BarPosition { start, number: 1 });
        let advanced = transport.advanced(0, 48_000.0).unwrap();
        assert_eq!(
            advanced.bar_position,
            Some(BarPosition {
                start: start + 8.0 * 3.0,
                number: 9,
            })
        );
    }
}
