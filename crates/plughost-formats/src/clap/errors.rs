use std::fmt;

use clack_extensions::gui::GuiError;
use clack_host::entry::PluginEntryError;
use clack_host::prelude::PluginInstanceError;
use plughost_core::{FailureKind, InputError, Layout, SampleFormat};

use crate::errors::{
    ACTIVATE, INPUT, NO_EDITOR, NOT_PREPARED, PARAMETER_CONVERSION, PARAMETER_RESULT, PROCESS,
    STATE_PURPOSE_UNSUPPORTED, state_too_large,
};
use plughost_core::messages::{
    SOUND_AFTER_SLEEP, STATE_MISMATCH, TAIL_WITHOUT_EXTENSION, UNKNOWN_EVENT_PORT,
};

/// The diagnostic for blocks whose process status the plugin did not keep to since the last
/// report.
pub(crate) fn process_status(count: u64, tail: bool) -> String {
    let what = if tail {
        TAIL_WITHOUT_EXTENSION
    } else {
        SOUND_AFTER_SLEEP
    };
    format!("{what} {count}")
}

/// The diagnostic for a preset the plugin failed to load: the plugin's message, or a generic one
/// without it, and the OS error code it reported.
pub(crate) fn preset_load_failed(message: Option<&str>, os_error: i32) -> String {
    format!(
        "{} (OS {os_error})",
        message.unwrap_or("the CLAP plugin failed to load the preset")
    )
}

/// The diagnostic for a parameter count past the `read` the host lists.
pub(crate) fn too_many_parameters(count: u32, read: u32) -> String {
    format!(
        "the CLAP plugin reported more parameters than are read ({count}; the first {read} are listed)"
    )
}

/// CLAP loading, extensions, processing, state, and editor failures.
#[derive(Debug)]
pub(crate) enum ClapError {
    Input(InputError),
    AudioMetadata,
    AudioUnsupported,
    AudioConfiguration,
    BypassUnsupported,
    PresetUnsupported,
    PresetDiscovery,
    PresetMetadata,
    PresetLoad,
    PresetInput,
    NotePortMetadata,
    UnknownEventPort {
        /// Requested native event port ID.
        id: u64,
    },
    PresetLocation(std::io::Error),
    StatePurposeUnsupported,
    ParameterConversion,
    ParameterResult,
    Load(PluginEntryError),
    NoFactory,
    ClassNotFound(String),
    Instantiate(PluginInstanceError),
    SampleFormatUnsupported(SampleFormat),
    LayoutRefused {
        /// The layout the host requested.
        requested: Layout,
        /// The channel count the plugin exposed instead.
        plugin_channels: u32,
    },
    RealtimeOnly,
    Activate(PluginInstanceError),
    NotPrepared,
    RestartRequired,
    /// The plugin asked for a restart from each of the activations a preparation allows.
    RestartLoop,
    BarPositionRequired,
    ProcessingStorage,
    EventStorage,
    Process(PluginInstanceError),
    State,
    StateTooLarge,
    StateUnsupported,
    StateMismatch,
    NoEditor,
    Editor(GuiError),
}

impl fmt::Display for ClapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AudioMetadata => f.write_str("the CLAP plugin returned invalid audio bus metadata"),
            Self::AudioUnsupported => f.write_str("the CLAP plugin does not support this audio bus operation"),
            Self::AudioConfiguration => f.write_str("the CLAP plugin refused the requested audio bus configuration"),
            Self::BypassUnsupported => f.write_str("the CLAP plugin does not provide a writable bypass parameter"),
            Self::PresetUnsupported => f.write_str("the CLAP module does not support the requested preset operation"),
            Self::PresetDiscovery => f.write_str("the CLAP provider failed to discover presets"),
            Self::PresetMetadata => f.write_str("the CLAP provider returned malformed preset metadata"),
            Self::PresetLoad => f.write_str("the CLAP plugin failed to load the preset"),
            Self::PresetInput => f.write_str("the CLAP preset location, provider ID, or load key is invalid"),
            Self::NotePortMetadata => f.write_str("the CLAP plugin returned invalid note port metadata"),
            Self::UnknownEventPort { id } => write!(f, "{UNKNOWN_EVENT_PORT} ({id})"),
            Self::PresetLocation(_) => f.write_str("the CLAP preset location could not be read"),
            ClapError::ParameterConversion => f.write_str(PARAMETER_CONVERSION),
            ClapError::ParameterResult => f.write_str(PARAMETER_RESULT),
            ClapError::StatePurposeUnsupported => f.write_str(STATE_PURPOSE_UNSUPPORTED),
            ClapError::Input(_) => f.write_str(INPUT),
            ClapError::Load(_) => f.write_str("the CLAP module could not be loaded"),
            ClapError::NoFactory => f.write_str("the CLAP module has no plugin factory"),
            ClapError::ClassNotFound(id) => write!(f, "the CLAP module has no plugin with ID {id}"),
            ClapError::Instantiate(_) => f.write_str("the CLAP plugin could not be created"),
            ClapError::SampleFormatUnsupported(format) => {
                write!(f, "the CLAP audio ports do not support the requested sample format ({format:?})")
            }
            ClapError::LayoutRefused {
                requested,
                plugin_channels,
            } => write!(
                f,
                "the plugin's main audio port does not have the requested layout ({requested:?}; the port has {plugin_channels} channels)"
            ),
            ClapError::RealtimeOnly => f.write_str("the plugin cannot render offline (hard real-time requirement)"),
            ClapError::Activate(_) => f.write_str(ACTIVATE),
            ClapError::BarPositionRequired => f.write_str("CLAP beat transport requires an explicit bar position because it has no separate bar-valid flag"),
            ClapError::RestartRequired => f.write_str("the plugin requested explicit re-preparation"),
            ClapError::RestartLoop => f.write_str("the CLAP plugin asked for a restart each time it was activated"),
            ClapError::NotPrepared => f.write_str(NOT_PREPARED),
            ClapError::EventStorage => f.write_str("could not reserve the prepared CLAP input events"),
            ClapError::ProcessingStorage => f.write_str("could not reserve the prepared CLAP audio buffers"),
            ClapError::Process(_) => f.write_str(PROCESS),
            ClapError::State => f.write_str("the plugin failed to save or load its state"),
            ClapError::StateTooLarge => state_too_large(f),
            ClapError::StateUnsupported => f.write_str("the plugin does not provide the CLAP state extension"),
            ClapError::StateMismatch => f.write_str(STATE_MISMATCH),
            ClapError::NoEditor => f.write_str(NO_EDITOR),
            ClapError::Editor(_) => f.write_str("the plugin's editor failed to open"),
        }
    }
}

impl std::error::Error for ClapError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Input(error) => Some(error),
            // The entry error's display already includes its own cause; skip that level so the
            // chain names each cause once.
            Self::Load(error) => Some(error.source().unwrap_or(error)),
            Self::Instantiate(error) | Self::Activate(error) | Self::Process(error) => Some(error),
            Self::Editor(error) => Some(error),
            Self::PresetLocation(error) => Some(error),
            _ => None,
        }
    }
}

impl ClapError {
    /// Classifies this failure for scan policy and helper diagnostics.
    pub(crate) fn kind(&self) -> FailureKind {
        match self {
            Self::AudioMetadata => FailureKind::Host,
            Self::AudioUnsupported | Self::BypassUnsupported => FailureKind::Unsupported,
            Self::AudioConfiguration | Self::ProcessingStorage | Self::EventStorage => {
                FailureKind::Configuration
            }
            Self::PresetUnsupported => FailureKind::Unsupported,
            Self::PresetDiscovery | Self::PresetMetadata | Self::PresetLoad => FailureKind::State,
            Self::PresetInput | Self::UnknownEventPort { .. } => FailureKind::InvalidInput,
            Self::NotePortMetadata => FailureKind::Host,
            Self::PresetLocation(error) if error.kind() == std::io::ErrorKind::NotFound => {
                FailureKind::NotFound
            }
            Self::PresetLocation(_) => FailureKind::Host,
            Self::StatePurposeUnsupported => FailureKind::Unsupported,
            Self::ParameterConversion => FailureKind::Unsupported,
            Self::ParameterResult => FailureKind::Host,
            Self::Input(_) => FailureKind::InvalidInput,
            Self::ClassNotFound(_) => FailureKind::NotFound,
            Self::SampleFormatUnsupported(_)
            | Self::RealtimeOnly
            | Self::StateUnsupported
            | Self::NoEditor => FailureKind::Unsupported,
            Self::Load(_) | Self::NoFactory | Self::Instantiate(_) => FailureKind::Load,
            Self::LayoutRefused { .. } | Self::Activate(_) | Self::RestartLoop => {
                FailureKind::Configuration
            }
            Self::BarPositionRequired => FailureKind::Unsupported,
            Self::RestartRequired => FailureKind::RestartRequired,
            Self::NotPrepared => FailureKind::NotPrepared,
            Self::StateMismatch => FailureKind::StateMismatch,
            Self::State | Self::StateTooLarge => FailureKind::State,
            Self::Process(_) => FailureKind::Processing,
            Self::Editor(_) => FailureKind::Editor,
        }
    }
}

pub(super) const PRESET_DISCOVERY_FAILED: &str = "preset discovery failed";

pub(super) const TIMER_OFF_MAIN_THREAD: &str =
    "the CLAP plugin registered or unregistered a timer off the main thread, which was refused";
