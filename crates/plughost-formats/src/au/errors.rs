use std::fmt;

use plughost_core::{FailureKind, InputError, Layout, SampleFormat};

use crate::errors::{
    CLOSED, INPUT, NOT_PREPARED, PARAMETER_CONVERSION, PARAMETER_RESULT, STATE_PURPOSE_UNSUPPORTED,
    state_too_large,
};
use plughost_core::messages::{STATE_MISMATCH, UNKNOWN_EVENT_PORT};

/// The code and localized description of an `NSError` returned by an Audio Unit call. The code
/// is an `OSStatus` for Audio Unit errors.
#[derive(Debug)]
pub(crate) struct NativeError {
    pub(crate) code: isize,
    pub(crate) description: String,
}

impl fmt::Display for NativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (code {})", self.description, self.code)
    }
}

impl std::error::Error for NativeError {}

/// Audio Unit loading, configuration, rendering, state, and editor failures.
#[derive(Debug)]
pub(crate) enum AuError {
    Input(InputError),
    UnknownEventPort {
        /// Requested native event port ID.
        id: u64,
    },
    AudioBusMetadata,
    AudioConfiguration,
    ControlUnsupported,
    ControlResult,
    ControlStatus(i32),
    BypassUnsupported,
    StateTooLarge,
    FactoryPreset,
    FactoryPresetMetadata,
    FactoryPresetSelection,
    UserPresetsUnsupported,
    UserPreset,
    UserPresetSelection,
    UserPresetMetadata,
    StatePurposeUnsupported,
    ParameterConversion,
    ParameterResult,
    ClassId(String),
    ClassNotFound(String),
    Bundle(std::path::PathBuf),
    BundleClass(String),
    Factory(String),
    Instantiate(Option<NativeError>),
    SampleFormatUnsupported(SampleFormat),
    NoBus(Layout),
    LayoutRefused(Layout, NativeError),
    RateRefused(NativeError),
    Allocate(NativeError),
    MaximumFrames {
        /// The prepared maximum block size.
        requested: usize,
        /// The maximum the unit kept.
        accepted: u64,
    },
    FrequencyResponse(i32),
    SetParameter(i32),
    NotPrepared,
    ProcessingStorage,
    Render(i32),
    RenderOutput,
    RenderBlocks,
    State,
    /// A version 2 unit refused the state with this `OSStatus`.
    StateRefused(i32),
    StateMismatch,
    Closed,
    Invalidated,
    NoEditor,
}

impl fmt::Display for AuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuError::AudioBusMetadata => {
                f.write_str("the Audio Unit returned invalid audio bus metadata")
            }
            AuError::AudioConfiguration => {
                f.write_str("the Audio Unit does not support the requested bus configuration")
            }
            AuError::ControlUnsupported => {
                f.write_str("the Audio Unit does not support this version 2 control")
            }
            AuError::ControlResult => {
                f.write_str("the Audio Unit returned invalid or excessive control data")
            }
            AuError::ControlStatus(status) => {
                write!(f, "the Audio Unit control call failed (OSStatus {status})")
            }
            AuError::BypassUnsupported => {
                f.write_str("the Audio Unit does not support the requested bypass state")
            }
            AuError::StateTooLarge => state_too_large(f),
            AuError::FactoryPreset => f.write_str("the Audio Unit factory preset is unavailable"),
            AuError::FactoryPresetMetadata => {
                f.write_str("the Audio Unit returned invalid or excessive factory preset metadata")
            }
            AuError::FactoryPresetSelection => {
                f.write_str("the Audio Unit did not select the requested factory preset")
            }
            AuError::UserPresetsUnsupported => {
                f.write_str("the Audio Unit does not support user presets")
            }
            AuError::UserPreset => f.write_str("the Audio Unit has no such user preset"),
            AuError::UserPresetSelection => {
                f.write_str("the Audio Unit did not select the requested user preset")
            }
            AuError::UserPresetMetadata => {
                f.write_str("the Audio Unit returned invalid or excessive user preset metadata")
            }
            AuError::ParameterConversion => f.write_str(PARAMETER_CONVERSION),
            AuError::ParameterResult => f.write_str(PARAMETER_RESULT),
            AuError::StatePurposeUnsupported => f.write_str(STATE_PURPOSE_UNSUPPORTED),
            AuError::Input(_) => f.write_str(INPUT),
            AuError::ClassId(id) => write!(
                f,
                "not an Audio Unit class ID (24 hexadecimal digits): {id}"
            ),
            AuError::ClassNotFound(id) => write!(f, "no registered Audio Unit has class ID {id}"),
            AuError::Bundle(path) => write!(
                f,
                "the Audio Unit bundle could not be read or loaded: {}",
                path.display()
            ),
            AuError::BundleClass(id) => {
                write!(f, "the Audio Unit bundle lists no unit with class ID {id}")
            }
            AuError::Factory(name) => write!(
                f,
                "the Audio Unit bundle does not have the factory function it names: {name}"
            ),
            AuError::Instantiate(_) => f.write_str("the Audio Unit could not be instantiated"),
            AuError::FrequencyResponse(status) => write!(
                f,
                "the Audio Unit frequency response query failed (OSStatus {status})"
            ),
            AuError::SetParameter(status) => write!(
                f,
                "the Audio Unit rejected the parameter change (OSStatus {status})"
            ),
            AuError::SampleFormatUnsupported(format) => {
                write!(
                    f,
                    "Audio Units process 32-bit float samples only ({format:?})"
                )
            }
            AuError::NoBus(layout) => write!(
                f,
                "the Audio Unit has no bus for the requested layout ({layout:?})"
            ),
            AuError::LayoutRefused(layout, _) => write!(
                f,
                "the Audio Unit refused the requested layout ({layout:?})"
            ),
            AuError::RateRefused(_) => {
                f.write_str("the Audio Unit refused the sample rate on an inactive bus")
            }
            AuError::Allocate(_) => {
                f.write_str("the Audio Unit could not allocate render resources")
            }
            AuError::MaximumFrames {
                requested,
                accepted,
            } => write!(
                f,
                "the Audio Unit lowered the maximum block size from {requested} to {accepted} frames"
            ),
            AuError::NotPrepared => f.write_str(NOT_PREPARED),
            AuError::Invalidated => f.write_str(
                "the Audio Unit extension connection was invalidated; create a new instance",
            ),
            AuError::ProcessingStorage => {
                f.write_str("could not reserve the prepared Audio Unit audio buffers")
            }
            AuError::UnknownEventPort { id } => write!(f, "{UNKNOWN_EVENT_PORT} ({id})"),
            AuError::Render(status) => {
                write!(f, "the Audio Unit's render call failed (OSStatus {status})")
            }
            AuError::RenderOutput => {
                f.write_str("the Audio Unit returned render buffers that do not match the request")
            }
            AuError::RenderBlocks => {
                f.write_str("the Audio Unit returned no render or parameter scheduling block")
            }
            AuError::State => f.write_str("the Audio Unit state could not be encoded or decoded"),
            AuError::StateRefused(status) => {
                write!(f, "the Audio Unit refused the state (OSStatus {status})")
            }
            AuError::StateMismatch => f.write_str(STATE_MISMATCH),
            AuError::Closed => f.write_str(CLOSED),
            AuError::NoEditor => f.write_str("the Audio Unit has no editor view"),
        }
    }
}

impl std::error::Error for AuError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Input(error) => Some(error),
            Self::Instantiate(Some(error))
            | Self::LayoutRefused(_, error)
            | Self::RateRefused(error)
            | Self::Allocate(error) => Some(error),
            _ => None,
        }
    }
}

impl AuError {
    /// The `OSStatus` of the failed call, or the code of the `NSError` it returned.
    pub(crate) fn native_code(&self) -> Option<i32> {
        match self {
            Self::ControlStatus(status)
            | Self::FrequencyResponse(status)
            | Self::Render(status)
            | Self::SetParameter(status)
            | Self::StateRefused(status) => Some(*status),
            Self::Instantiate(Some(error))
            | Self::LayoutRefused(_, error)
            | Self::RateRefused(error)
            | Self::Allocate(error) => i32::try_from(error.code).ok(),
            _ => None,
        }
    }

    /// Classifies this failure for scan policy and helper diagnostics.
    pub(crate) fn kind(&self) -> FailureKind {
        match self {
            Self::AudioBusMetadata | Self::RenderBlocks => FailureKind::Host,
            Self::AudioConfiguration | Self::ProcessingStorage => FailureKind::Configuration,
            Self::ControlResult => FailureKind::Host,
            Self::ControlStatus(status)
                if *status == objc2_audio_toolbox::kAudioUnitErr_InvalidProperty =>
            {
                FailureKind::Unsupported
            }
            Self::ControlStatus(status)
                if *status == objc2_audio_toolbox::kAudioUnitErr_Uninitialized =>
            {
                FailureKind::NotPrepared
            }
            Self::ControlStatus(_) => FailureKind::State,
            Self::ControlUnsupported | Self::BypassUnsupported => FailureKind::Unsupported,
            Self::StateTooLarge => FailureKind::State,
            Self::FactoryPreset => FailureKind::InvalidInput,
            Self::FactoryPresetMetadata => FailureKind::Host,
            Self::FactoryPresetSelection => FailureKind::State,
            Self::UserPresetsUnsupported => FailureKind::Unsupported,
            Self::UserPreset => FailureKind::InvalidInput,
            Self::UserPresetSelection => FailureKind::State,
            Self::UserPresetMetadata => FailureKind::Host,
            Self::StatePurposeUnsupported => FailureKind::Unsupported,
            Self::ParameterConversion => FailureKind::Unsupported,
            Self::ParameterResult => FailureKind::Host,
            Self::Input(_) | Self::ClassId(_) | Self::UnknownEventPort { .. } => {
                FailureKind::InvalidInput
            }
            Self::ClassNotFound(_) | Self::BundleClass(_) => FailureKind::NotFound,
            Self::Instantiate(_) | Self::Bundle(_) | Self::Factory(_) => FailureKind::Load,
            Self::SetParameter(_) => FailureKind::State,
            Self::SampleFormatUnsupported(_) | Self::NoEditor => FailureKind::Unsupported,
            Self::NoBus(_)
            | Self::LayoutRefused(_, _)
            | Self::RateRefused(_)
            | Self::Allocate(_)
            | Self::MaximumFrames { .. } => FailureKind::Configuration,
            Self::NotPrepared => FailureKind::NotPrepared,
            Self::Closed => FailureKind::Closed,
            Self::Invalidated => FailureKind::RestartRequired,
            Self::StateMismatch => FailureKind::StateMismatch,
            Self::State | Self::StateRefused(_) => FailureKind::State,
            Self::FrequencyResponse(_) | Self::Render(_) | Self::RenderOutput => {
                FailureKind::Processing
            }
        }
    }
}
