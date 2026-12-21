use std::fmt;

use crate::Error;

/// Failures in reading, converting, rendering or writing audio files.
#[derive(Debug)]
#[non_exhaustive]
pub enum FileError {
    /// The input could not be opened or read: it is missing, not a WAV file, or damaged.
    Read(Box<dyn std::error::Error + Send + Sync>),
    /// The input's samples are in none of the [`WavFormat`](super::WavFormat)s.
    Format,
    /// The output could not be written, or grew longer than an RF64 file holds: past 2^64 bytes.
    /// Also an events file of [`render_midi_with_events`](super::render_midi_with_events) that
    /// could not be written or is the output file.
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
    /// The output layout, [`WavOptions::layout`](super::WavOptions::layout) or
    /// [`MidiOptions::layout`](super::MidiOptions::layout), has other than the chain's output
    /// channels.
    OutputLayout {
        /// The layout asked for.
        layout: crate::Layout,
        /// The chain's output channels.
        chain: usize,
    },
    /// A sample rate the resampler cannot convert from or to: zero, or a chain rate that is not a
    /// whole number of hertz.
    SampleRate(f64),
    /// The chain failed to render.
    Render(Error),
    /// The "could not read the MIDI file" file could not be read or played: it is missing, not a Standard "could not read the MIDI file" File, of
    /// type 2, which holds separate songs, damaged in its header, tempos or time signatures,
    /// longer than the output file holds, or past the quarter notes or bars a transport counts.
    /// Also output events of [`render_midi_with_events`](super::render_midi_with_events) past
    /// the ticks a `u64` counts.
    Midi(Box<dyn std::error::Error + Send + Sync>),
    /// [`OutputEvents::Slot`](super::OutputEvents::Slot) names this slot, whose output events the
    /// chain does not deliver: it is not one of the prepared
    /// [`RoutedChainConfig::event_output_slots`](crate::RoutedChainConfig::event_output_slots).
    EventSlot(usize),
    /// [`FileOptions::tempo`](super::FileOptions::tempo), in quarter notes a minute, is not a
    /// tempo a Standard "could not read the MIDI file" File holds: it does not round to from 1 to 16 777 215 microseconds a
    /// quarter note.
    Tempo(f64),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileError::Read(_) => f.write_str("could not read the WAV file"),
            FileError::Format => f.write_str(
                "the WAV file's samples are not 8-, 16-, 24- or 32-bit integers or 32-bit floats",
            ),
            FileError::Write(_) => f.write_str("could not write the WAV file"),
            FileError::Channels { file, chain } => {
                write!(
                    f,
                    "the file's channels do not fit the chain's input with the channel adaptation: the file has {file}, the chain's input {chain}"
                )
            }
            FileError::NoOutput => f.write_str("the chain has no audio output channels to write"),
            FileError::OutputLayout { layout, chain } => write!(
                f,
                "the output layout's channels are not the chain's output channels: {layout} has {}, the chain's output {chain}",
                layout.channels()
            ),
            FileError::SampleRate(rate) => write!(
                f,
                "the sample rate cannot be converted: it must be a whole number of hertz above zero, not {rate}"
            ),
            FileError::Render(_) => f.write_str("rendering failed"),
            FileError::Midi(_) => f.write_str("could not read the MIDI file"),
            FileError::EventSlot(slot) => write!(
                f,
                "the chain does not deliver the output events of this slot, which is not one of its event output slots: {slot}"
            ),
            FileError::Tempo(tempo) => write!(
                f,
                "the tempo is not one a Standard MIDI File holds, from 1 to 16 777 215 whole microseconds a quarter note: it is, in quarter notes a minute, {tempo}"
            ),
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

/// Why a Standard "could not read the MIDI file" File that parses cannot be played as one song.
#[derive(Debug)]
pub(super) enum MidiProblem {
    /// A type 2 file.
    Sequential,
    /// A division of zero ticks per quarter note or per frame.
    Division,
    /// An SMPTE division of -128 frames a second, which midly cannot read.
    FrameRate,
    /// A tempo of zero microseconds per quarter note.
    Tempo,
    /// A time signature with no beats, or a note value of 2 to a power above 15.
    Meter { numerator: u8, power: u8 },
    /// A position past what a `u64` counts in samples or a transport in quarter notes, or a bar
    /// past what an `i32` counts.
    Length,
    /// A song longer than an RF64 file, whose sizes are counted in 64 bits, holds at the output's
    /// rate, channels and format.
    WavLength,
}

impl fmt::Display for MidiProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MidiProblem::Sequential => f.write_str("the MIDI file is of type 2, a set of separate songs, not one song of tracks played together"),
            MidiProblem::Division => f.write_str("the MIDI file's ticks have no length: its division is zero"),
            MidiProblem::FrameRate => f.write_str("the MIDI file's division gives a frame rate other than 24, 25, 29.97 or 30 frames a second"),
            MidiProblem::Tempo => f.write_str("the MIDI file sets a tempo of zero microseconds per quarter note"),
            MidiProblem::Meter { numerator, power } => write!(f, "the MIDI file sets a time signature without beats, or with a note value below a 32768th: its numerator and denominator power are {numerator} and {power}"),
            MidiProblem::Length => f.write_str("the MIDI file lasts longer than a render can count in samples, quarter notes or bars"),
            MidiProblem::WavLength => f.write_str("the MIDI file lasts longer than an RF64 file of the output's channels and format holds, whose sizes are counted in 64 bits"),
        }
    }
}

impl std::error::Error for MidiProblem {}

impl From<MidiProblem> for FileError {
    fn from(problem: MidiProblem) -> FileError {
        FileError::Midi(Box::new(problem))
    }
}

/// An events file at the output's path, which the output would replace or be replaced by.
#[derive(Debug)]
pub(super) struct EventsOverOutput;

impl fmt::Display for EventsOverOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the events file is the output file")
    }
}

impl std::error::Error for EventsOverOutput {}

/// Output past what an RF64 file holds: its data and headers are counted in 64 bits.
#[derive(Debug)]
pub(super) struct OutputLength;

impl fmt::Display for OutputLength {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "the output is longer than an RF64 file holds, whose sizes are counted in 64 bits",
        )
    }
}

impl std::error::Error for OutputLength {}

/// A WAV file header that cannot be followed to its samples.
#[derive(Debug)]
pub(super) enum HeaderProblem {
    /// No `fmt ` chunk, or no `data` chunk whose size the file gives.
    Chunks,
    /// An RF64 file's `fmt ` chunk that is too short, names no channels, or has a frame size
    /// other than whole bytes for each channel.
    Fmt,
}

impl fmt::Display for HeaderProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HeaderProblem::Chunks => {
                "the WAV file has no `fmt ` chunk, or no `data` chunk of known size"
            }
            HeaderProblem::Fmt => "the RF64 file's `fmt ` chunk is damaged or too short",
        })
    }
}

impl std::error::Error for HeaderProblem {}
