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
        }
    }
}

impl std::error::Error for FileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FileError::Read(error) | FileError::Write(error) => Some(error.as_ref()),
            FileError::Render(error) => Some(error),
            _ => None,
        }
    }
}
