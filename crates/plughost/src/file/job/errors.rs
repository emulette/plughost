use std::fmt;

use plughost_core::ParameterTitleError;

use crate::DefinitionError;
use crate::file::FileError;

pub(super) const VALUE_OR_MODULATION: &str =
    "an automation point needs exactly one of `value` and `modulation`";
pub(super) const EVENT_LENGTH: &str = "an input event's bytes or words are not one whole message";
pub(super) const EVENT_INVALID: &str = "an input event's values are out of their ranges";

/// Why a [`RenderJob`](super::RenderJob) could not be read or rendered.
#[derive(Debug)]
#[non_exhaustive]
pub enum JobError {
    /// The job file could not be read.
    Read(std::io::Error),
    /// The text is not a job, as described with the parser's message.
    Syntax(String),
    /// The job's schema is later than this version reads.
    Schema(u32),
    /// The chain definition could not be read.
    Chain(DefinitionError),
    /// The chain could not list its buses or parameters or refused the job's layout, sample
    /// rate or event output slot.
    Prepare(crate::Error),
    /// The audio file's header cannot be read, or its channels fit no input the chain has.
    Audio(FileError),
    /// An automation point's title is no parameter's, or more than one's.
    Parameter {
        /// The zero-based slot.
        slot: usize,
        /// The title.
        title: String,
        /// Whether no parameter or more than one has it.
        error: ParameterTitleError,
    },
    /// The render failed.
    File(FileError),
}

impl fmt::Display for JobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(_) => f.write_str("could not read the render job"),
            Self::Syntax(message) => write!(f, "the render job is not valid: {message}"),
            Self::Schema(schema) => write!(
                f,
                "the render job has a schema later than this version reads: {schema}"
            ),
            Self::Chain(_) => f.write_str("could not read the render job's chain definition"),
            Self::Prepare(_) => f.write_str("the chain could not be prepared for the render job"),
            Self::Audio(_) => f.write_str("the render job's audio file cannot feed the chain"),
            Self::Parameter { slot, title, .. } => {
                write!(
                    f,
                    "could not find the automated parameter titled {title:?} in slot {slot}"
                )
            }
            Self::File(_) => f.write_str("the render failed"),
        }
    }
}

impl std::error::Error for JobError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(error) => Some(error),
            Self::Chain(error) => Some(error),
            Self::Prepare(error) => Some(error),
            Self::Audio(error) | Self::File(error) => Some(error),
            Self::Parameter { error, .. } => Some(error),
            Self::Syntax(_) | Self::Schema(_) => None,
        }
    }
}
