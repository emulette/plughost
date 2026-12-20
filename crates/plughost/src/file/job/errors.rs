use std::fmt;

use plughost_core::ParameterTitleError;

use crate::DefinitionError;
use crate::file::FileError;

pub(super) const ADDRESS: &str = "an automation point needs exactly one of `id` and `title`";
pub(super) const TIME: &str = "an automation point needs exactly one of `sample` and `beat`";
pub(super) const SLOT: &str = "the chain has no slot";
pub(super) const SCHEMA_FIELD: &str = "`schema` must be a whole number from 1";
pub(super) const TAIL: &str = "unknown tail policy";
pub(super) const FORMAT: &str = "unknown sample format";
pub(super) const VALUE: &str = "an automation value must be from 0 to 1";
pub(super) const MODULATION: &str = "a modulation amount must be from -1 to 1";
pub(super) const VALUE_OR_MODULATION: &str =
    "an automation point needs exactly one of `value` and `modulation`";
pub(super) const BEAT: &str = "an automation beat must be from 0";
pub(super) const TEMPO: &str = "the tempo must be a number above 0";
pub(super) const TAIL_SECONDS: &str = "the maximum tail must be from 0 seconds";
pub(super) const RATE: &str = "a sample rate must be above 0";
pub(super) const EVENT_TIME: &str = "an input event needs exactly one of `sample` and `beat`";
pub(super) const EVENT_BEAT: &str = "an input event's beat must be from 0";
pub(super) const EVENT_KIND: &str = "unknown input event kind";
pub(super) const EVENT_FIELD: &str = "an input event of this kind does not take the field";
pub(super) const EVENT_MISSING: &str = "an input event of this kind needs the field";
pub(super) const EVENT_EXPRESSION: &str = "unknown note expression";
pub(super) const EVENT_LENGTH: &str = "an input event's bytes or words are not one whole message";
pub(super) const EVENT_INVALID: &str = "an input event's values are out of their ranges";
pub(super) const EVENT_SCHEMA: &str = "`input_events` needs schema 2";
const READ: &str = "could not read the render job";
const SYNTAX: &str = "the render job is not valid";
const SCHEMA: &str = "the render job has a schema later than this version reads:";
const CHAIN: &str = "could not read the render job's chain definition";
const PREPARE: &str = "the chain could not be prepared for the render job";
const AUDIO: &str = "the render job's audio file cannot feed the chain";
const PARAMETER: &str = "could not find the automated parameter titled";
const IN_SLOT: &str = "in slot";
const FILE: &str = "the render failed";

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
            Self::Read(_) => f.write_str(READ),
            Self::Syntax(message) => write!(f, "{SYNTAX}: {message}"),
            Self::Schema(schema) => write!(f, "{SCHEMA} {schema}"),
            Self::Chain(_) => f.write_str(CHAIN),
            Self::Prepare(_) => f.write_str(PREPARE),
            Self::Audio(_) => f.write_str(AUDIO),
            Self::Parameter { slot, title, .. } => {
                write!(f, "{PARAMETER} {title:?} {IN_SLOT} {slot}")
            }
            Self::File(_) => f.write_str(FILE),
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
