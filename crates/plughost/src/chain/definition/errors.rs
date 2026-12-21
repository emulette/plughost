use std::fmt;

use plughost_core::{InputError, ParameterTitleError, PluginId};

pub(super) const LAYOUT_SLOTS: &str = "the layout needs one output for each slot";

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
            Self::Read(_) => f.write_str("could not read the chain definition"),
            Self::Write(_) => f.write_str("could not write the chain definition"),
            Self::NonFinite { slot } => write!(
                f,
                "a parameter value is not a finite number, in slot {slot}"
            ),
            Self::PathEncoding { slot } => {
                write!(f, "the state file path is not Unicode, in slot {slot}")
            }
            Self::LayoutSlots { outputs, slots } => {
                write!(f, "{LAYOUT_SLOTS}: {outputs} outputs for {slots} slots")
            }
            Self::Syntax(message) => write!(f, "the chain definition is not valid: {message}"),
            Self::Schema(schema) => write!(
                f,
                "the chain definition has a schema later than this version reads: {schema}"
            ),
            Self::StateFile { slot, .. } => {
                write!(f, "could not read the state file of slot {slot}")
            }
            Self::State { slot, .. } => {
                write!(f, "the state is not one plughost wrote, in slot {slot}")
            }
            Self::Plugin { slot, plugin } => write!(
                f,
                "no installed plugin was found for slot {slot} ({:?} {})",
                plugin.format(),
                plugin.class_id()
            ),
            Self::Parameter { slot, title, error } => {
                write!(
                    f,
                    "could not find the parameter titled {title:?} in slot {slot}: {error}"
                )
            }
            Self::Chain(_) => f.write_str("the chain could not be opened"),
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
