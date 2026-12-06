use std::fmt;

use crate::Error;

const READ: &str = "could not read the WAV file";
const FORMAT: &str =
    "the WAV file's samples are not 8-, 16-, 24- or 32-bit integers or 32-bit floats";
const WRITE: &str = "could not write the WAV file";
const CHANNELS: &str =
    "the file's channels do not fit the chain's input with the channel adaptation: the file has";
const CHAIN_CHANNELS: &str = "the chain's input";
const NO_OUTPUT: &str = "the chain has no audio output channels to write";
const SAMPLE_RATE: &str =
    "the sample rate cannot be converted: it must be a whole number of hertz above zero, not";
const RENDER: &str = "rendering failed";
const MIDI: &str = "could not read the MIDI file";
const SEQUENTIAL: &str =
    "the MIDI file is of type 2, a set of separate songs, not one song of tracks played together";
const DIVISION: &str = "the MIDI file's ticks have no length: its division is zero";
const TEMPO: &str = "the MIDI file sets a tempo of zero microseconds per quarter note";
const METER: &str = "the MIDI file sets a time signature without beats, or with a note value below a 32768th: its numerator and denominator power are";
const LENGTH: &str = "the MIDI file lasts longer than a render can count in samples";
const WAV_LENGTH: &str =
    "the MIDI file lasts longer than a WAV file of the output's channels and format holds";

/// Failures in reading, converting, rendering or writing audio files.
#[derive(Debug)]
#[non_exhaustive]
pub enum FileError {
    /// The input could not be opened or read: it is missing, not a WAV file, or damaged.
    Read(Box<dyn std::error::Error + Send + Sync>),
    /// The input's samples are in none of the [`WavFormat`](super::WavFormat)s.
    Format,
    /// The output could not be written.
    Write(Box<dyn std::error::Error + Send + Sync>),
    /// The file's channels do not fit the chain's input channels with the
    /// [`WavOptions::channels`](super::WavOptions::channels) adaptation.
    Channels {
        /// The file's channels.
        file: usize,
        /// The chain's input channels.
        chain: usize,
    },
    /// The chain has no audio output channels, so there is nothing to write.
    NoOutput,
    /// A sample rate the resampler cannot convert from or to: zero, or a chain rate that is not a
    /// whole number of hertz.
    SampleRate(f64),
    /// The chain failed to render.
    Render(Error),
    /// The MIDI file could not be read or played: it is missing, not a Standard MIDI File, of
    /// type 2, which holds separate songs, damaged in its header, tempos or time signatures, or
    /// longer than the output file holds.
    Midi(Box<dyn std::error::Error + Send + Sync>),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::Read(_) => f.write_str(READ),
            FileError::Format => f.write_str(FORMAT),
            FileError::Write(_) => f.write_str(WRITE),
            FileError::Channels { file, chain } => {
                write!(f, "{CHANNELS} {file}, {CHAIN_CHANNELS} {chain}")
            }
            FileError::NoOutput => f.write_str(NO_OUTPUT),
            FileError::SampleRate(rate) => write!(f, "{SAMPLE_RATE} {rate}"),
            FileError::Render(_) => f.write_str(RENDER),
            FileError::Midi(_) => f.write_str(MIDI),
        }
    }
}

impl std::error::Error for FileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FileError::Read(error) | FileError::Write(error) | FileError::Midi(error) => {
                Some(error.as_ref())
            }
            FileError::Render(error) => Some(error),
            _ => None,
        }
    }
}

/// Why a Standard MIDI File that parses cannot be played as one song.
#[derive(Debug)]
pub(super) enum MidiProblem {
    /// A type 2 file.
    Sequential,
    /// A division of zero ticks per quarter note or per frame.
    Division,
    /// A tempo of zero microseconds per quarter note.
    Tempo,
    /// A time signature with no beats, or a note value of 2 to a power above 15.
    Meter { numerator: u8, power: u8 },
    /// A position past what a `u64` counts in samples, or a bar past what an `i32` counts.
    Length,
    /// A song longer than a WAV file holds at the output's rate, channels and format.
    WavLength,
}

impl fmt::Display for MidiProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MidiProblem::Sequential => f.write_str(SEQUENTIAL),
            MidiProblem::Division => f.write_str(DIVISION),
            MidiProblem::Tempo => f.write_str(TEMPO),
            MidiProblem::Meter { numerator, power } => write!(f, "{METER} {numerator} and {power}"),
            MidiProblem::Length => f.write_str(LENGTH),
            MidiProblem::WavLength => f.write_str(WAV_LENGTH),
        }
    }
}

impl std::error::Error for MidiProblem {}

impl From<MidiProblem> for FileError {
    fn from(problem: MidiProblem) -> FileError {
        FileError::Midi(Box::new(problem))
    }
}
