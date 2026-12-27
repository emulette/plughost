//! A plugin can request a transport action, but the application owns the timeline.

use crate::TimeSignature;

/// Where a plugin asks the application to locate a cursor or loop boundary.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum TransportPosition {
    /// Signed absolute position in samples.
    Samples(i64),
    /// Signed absolute position in quarter notes.
    Beats(f64),
}

/// A plugin's request, delivered by [`ParameterEvent::TransportRequested`](crate::ParameterEvent::TransportRequested).
/// Processing never acts on it. The application decides whether to honor the request and
/// supplies the resulting [`Transport`](crate::Transport) on its own timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum TransportRequest {
    /// Locate the playback cursor without changing playback state.
    Locate(TransportPosition),
    /// Play from the current position (including CLAP's continue).
    Start,
    /// Stop at the current position (including CLAP's pause).
    Stop,
    /// Locate and begin playback.
    LocateAndStart(TransportPosition),
    /// Stop and move the cursor.
    StopAndLocate(TransportPosition),
    /// Start recording and playing from the current position.
    StartRecording,
    /// Locate and start recording and playing.
    LocateAndStartRecording(TransportPosition),
    /// Stop recording while continuing playback.
    StopRecording,
    /// Stop both playback and recording, keeping the current position.
    StopRecordingAndPlayback,
    /// Stop both playback and recording and move the cursor.
    StopRecordingAndLocate(TransportPosition),
    /// Set the start of the loop.
    SetLoopStart(TransportPosition),
    /// Set the end of the loop.
    SetLoopEnd(TransportPosition),
    /// Enable or disable looping.
    EnableLoop(bool),
    /// Play from the playback start point (CLAP's start).
    Restart,
    /// Stop and return to the start (CLAP's stop).
    StopAndReturn,
    /// Toggle playback.
    TogglePlay,
    /// Change the loop region in quarter notes.
    SetLoopRegion {
        /// Absolute position in quarter notes.
        start: f64,
        /// Positive length in quarter notes.
        duration: f64,
    },
    /// Toggle looping.
    ToggleLoop,
    /// Enable or disable recording.
    Record(bool),
    /// Toggle recording.
    ToggleRecord,
    /// Change the tempo in quarter notes per minute.
    SetTempo(f64),
    /// Change the time signature.
    SetTimeSignature(TimeSignature),
}

impl TransportRequest {
    /// Whether the request carries usable values. The application still decides which
    /// positions, rates and actions its timeline supports.
    #[must_use]
    pub fn is_valid(self) -> bool {
        match self {
            Self::Locate(position)
            | Self::LocateAndStart(position)
            | Self::StopAndLocate(position)
            | Self::LocateAndStartRecording(position)
            | Self::StopRecordingAndLocate(position)
            | Self::SetLoopStart(position)
            | Self::SetLoopEnd(position) => match position {
                TransportPosition::Samples(_) => true,
                TransportPosition::Beats(beats) => beats.is_finite(),
            },
            Self::SetLoopRegion { start, duration } => {
                let end = start + duration;
                start.is_finite() && end.is_finite() && end > start
            }
            Self::SetTempo(tempo) => tempo.is_finite() && tempo > 0.0,
            Self::SetTimeSignature(meter) => {
                meter.numerator != 0 && meter.denominator.is_power_of_two()
            }
            _ => true,
        }
    }
}

// A ring record has two data words. Position requests use a unit tag and the full sample
// count or beat value, while a loop region needs both words for its two beat values.
impl TransportRequest {
    pub(crate) fn record(self) -> (u8, u64, u64) {
        let at = |action, position| match position {
            TransportPosition::Samples(sample) => (action, 0, sample.cast_unsigned()),
            TransportPosition::Beats(beat) => (action, 1, beat.to_bits()),
        };
        match self {
            Self::Locate(p) => at(0, p),
            Self::Start => (1, 0, 0),
            Self::Stop => (2, 0, 0),
            Self::LocateAndStart(p) => at(3, p),
            Self::StopAndLocate(p) => at(4, p),
            Self::StartRecording => (5, 0, 0),
            Self::LocateAndStartRecording(p) => at(6, p),
            Self::StopRecording => (7, 0, 0),
            Self::StopRecordingAndPlayback => (8, 0, 0),
            Self::StopRecordingAndLocate(p) => at(9, p),
            Self::SetLoopStart(p) => at(10, p),
            Self::SetLoopEnd(p) => at(11, p),
            Self::EnableLoop(enabled) => (12, 0, u64::from(enabled)),
            Self::Restart => (13, 0, 0),
            Self::StopAndReturn => (14, 0, 0),
            Self::TogglePlay => (15, 0, 0),
            Self::SetLoopRegion { start, duration } => (16, start.to_bits(), duration.to_bits()),
            Self::ToggleLoop => (17, 0, 0),
            Self::Record(enabled) => (18, 0, u64::from(enabled)),
            Self::ToggleRecord => (19, 0, 0),
            Self::SetTempo(bpm) => (20, 0, bpm.to_bits()),
            Self::SetTimeSignature(meter) => {
                (21, u64::from(meter.numerator), u64::from(meter.denominator))
            }
        }
    }

    pub(crate) fn from_record(action: u8, first: u64, second: u64) -> Self {
        let position = || match first {
            0 => TransportPosition::Samples(second.cast_signed()),
            _ => TransportPosition::Beats(f64::from_bits(second)),
        };
        match action {
            0 => Self::Locate(position()),
            1 => Self::Start,
            2 => Self::Stop,
            3 => Self::LocateAndStart(position()),
            4 => Self::StopAndLocate(position()),
            5 => Self::StartRecording,
            6 => Self::LocateAndStartRecording(position()),
            7 => Self::StopRecording,
            8 => Self::StopRecordingAndPlayback,
            9 => Self::StopRecordingAndLocate(position()),
            10 => Self::SetLoopStart(position()),
            11 => Self::SetLoopEnd(position()),
            12 => Self::EnableLoop(second != 0),
            13 => Self::Restart,
            14 => Self::StopAndReturn,
            15 => Self::TogglePlay,
            16 => Self::SetLoopRegion {
                start: f64::from_bits(first),
                duration: f64::from_bits(second),
            },
            17 => Self::ToggleLoop,
            18 => Self::Record(second != 0),
            19 => Self::ToggleRecord,
            20 => Self::SetTempo(f64::from_bits(second)),
            21 => Self::SetTimeSignature(TimeSignature::new(first as u16, second as u16)),
            _ => unreachable!("only records written by TransportRequest::record"),
        }
    }
}
