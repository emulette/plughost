use std::fmt;

use plughost_core::{InputError, ParameterTitleError, PluginId};

pub(super) const ADDRESS: &str = "a parameter needs exactly one of `id` and `title`";
pub(super) const VALUE: &str =
    "a parameter needs exactly one of `normalized`, `plain` and `text`, each a number or text";
pub(super) const LAYOUT: &str = "unknown layout";
pub(super) const LAYOUT_SLOTS: &str = "the layout needs one output for each slot";
const LAYOUT_FOR: &str = "outputs for";
const LAYOUT_SLOT_COUNT: &str = "slots";
pub(super) const SCHEMA_FIELD: &str = "`schema` must be a whole number from 1";
const READ: &str = "could not read the chain definition";
const WRITE: &str = "could not write the chain definition";
const NON_FINITE: &str = "a parameter value is not a finite number, in slot";
const PATH_ENCODING: &str = "the state file path is not Unicode, in slot";
const SYNTAX: &str = "the chain definition is not valid";
const SCHEMA: &str = "the chain definition has a schema later than this version reads:";
const STATE_FILE: &str = "could not read the state file of slot";
const STATE: &str = "the state is not one plughost wrote, in slot";
const PLUGIN: &str = "no installed plugin was found for slot";
const PARAMETER: &str = "could not find the parameter titled";
const CHAIN: &str = "the chain could not be opened";
const SLOT: &str = "in slot";

/// Why a [`ChainDefinition`](super::ChainDefinition) could not be read or opened.
#[derive(Debug)]
#[non_exhaustive]
pub enum DefinitionError {
    /// The definition file could not be read.
    Read(std::io::Error),
    /// The definition file could not be written.
    Write(std::io::Error),
    /// The text is not a definition, as described with the parser's message.
    Syntax(String),
    /// The definition's schema is later than this version reads.
    Schema(u32),
    /// A slot's state file could not be read.
    StateFile {
        /// The zero-based slot.
        slot: usize,
        /// Why the file could not be read.
        error: std::io::Error,
    },
    /// A slot's state is not a state plughost wrote, or is of a later format version.
    State {
        /// The zero-based slot.
        slot: usize,
        /// [`InputError::StateBytes`] or [`InputError::StateSize`].
        error: InputError,
    },
    /// No plugin was found for a slot's plugin class.
    Plugin {
        /// The zero-based slot.
        slot: usize,
        /// The class not found.
        plugin: PluginId,
    },
    /// A slot's parameter title is had by no parameter or by more than one.
    Parameter {
        /// The zero-based slot.
        slot: usize,
        /// The title.
        title: String,
        /// Whether no parameter or more than one has it.
        error: ParameterTitleError,
    },
    /// The chain did not start, or a slot refused its state, a value or its host bypass.
    Chain(crate::Error),
    /// A slot's normalized or plain parameter value is not finite, which JSON cannot hold.
    NonFinite {
        /// The zero-based slot.
        slot: usize,
    },
    /// A slot's state file path is not Unicode, which JSON cannot hold.
    PathEncoding {
        /// The zero-based slot.
        slot: usize,
    },
    /// The layout does not give one output for each slot, so the definition would not read back.
    LayoutSlots {
        /// The layout's outputs.
        outputs: usize,
        /// The definition's slots.
        slots: usize,
    },
}

impl fmt::Display for DefinitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(_) => f.write_str(READ),
            Self::Write(_) => f.write_str(WRITE),
            Self::NonFinite { slot } => write!(f, "{NON_FINITE} {slot}"),
            Self::PathEncoding { slot } => write!(f, "{PATH_ENCODING} {slot}"),
            Self::LayoutSlots { outputs, slots } => {
                write!(
                    f,
                    "{LAYOUT_SLOTS}: {outputs} {LAYOUT_FOR} {slots} {LAYOUT_SLOT_COUNT}"
                )
            }
            Self::Syntax(message) => write!(f, "{SYNTAX}: {message}"),
            Self::Schema(schema) => write!(f, "{SCHEMA} {schema}"),
            Self::StateFile { slot, .. } => write!(f, "{STATE_FILE} {slot}"),
            Self::State { slot, .. } => write!(f, "{STATE} {slot}"),
            Self::Plugin { slot, plugin } => write!(
                f,
                "{PLUGIN} {slot} ({:?} {})",
                plugin.format(),
                plugin.class_id()
            ),
            Self::Parameter { slot, title, error } => {
                write!(f, "{PARAMETER} {title:?} {SLOT} {slot}: {error}")
            }
            Self::Chain(_) => f.write_str(CHAIN),
        }
    }
}

impl std::error::Error for DefinitionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(error) | Self::Write(error) | Self::StateFile { error, .. } => Some(error),
            Self::State { error, .. } => Some(error),
            Self::Parameter { error, .. } => Some(error),
            Self::Chain(error) => Some(error),
            Self::Syntax(_)
            | Self::Schema(_)
            | Self::Plugin { .. }
            | Self::NonFinite { .. }
            | Self::PathEncoding { .. }
            | Self::LayoutSlots { .. } => None,
        }
    }
}
