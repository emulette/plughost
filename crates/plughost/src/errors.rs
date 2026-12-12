use std::fmt;
use std::process::ExitStatus;

use plughost_core::messages::CHAIN_NOT_PREPARED;
use plughost_core::{Failure, FailureKind, InputError, RenderError};

const HELPER_START: &str = "could not start the helper";
const HANDSHAKE: &str = "the helper did not identify itself with the expected token";
const PROTOCOL_VERSION: &str =
    "the helper was built with another plughost version: its protocol is";
const APPLICATION_PROTOCOL: &str = "the application's is";
const CRASHED: &str = "the helper exited";
const TIMED_OUT: &str = "the helper stopped responding and was terminated";
const CANCELLED: &str = "the call was cancelled and the helper was terminated";
const OPERATION: &str = "the operation failed";
pub(crate) const REMOTE_UNSUPPORTED: &str = "remote mode is available on macOS only";
pub(crate) const HELPER_DROPPED: &str = "a chain's helper is taken only as the chain drops";
const REMOTE_BACKLOG: &str =
    "the remote session's commands back up: the helper does not take them as fast as they come";
const REMOTE_CHANNEL: &str = "could not make the remote session's channel";
const REMOTE_SESSION_ENDED: &str =
    "the remote session ended: its helper exited or a later session replaced it";
const PROTOCOL: &str = "the helper sent an invalid or unexpected message";
const SLOT: &str = "slot";
const CACHE: &str = "could not access the scan cache";
const INPUT: &str = "invalid input";
const RENDER: &str = "rendering failed";
const REALTIME_RUNNING: &str =
    "the operation is refused while the chain's realtime endpoint runs; stop it first";

/// Failures in helper supervision, native operations, input validation, or rendering.
/// Use [`Error::kind`] for a stable category and [`std::error::Error::source`] for details.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The helper could not be launched or its local transport could not be established.
    HelperStart(std::io::Error),
    /// The helper did not present the expected token.
    Handshake,
    /// The helper presented the expected token with another internal protocol version: it was
    /// built with another plughost version than the application. Build both with the same one.
    ProtocolVersion {
        /// The application's internal protocol version.
        application: u32,
        /// The helper's internal protocol version.
        helper: u32,
    },
    /// The helper process ended. `slot` is the plugin the helper was calling, as far as the helper
    /// had recorded it, preferring the thread serving the failed request; a plugin-owned thread,
    /// the other helper thread, or earlier memory corruption can also be the cause.
    Crashed {
        /// Zero-based plugin slot when attributable to one slot; otherwise `None`.
        slot: Option<usize>,
        /// The OS exit status, when the supervisor has observed it.
        status: Option<ExitStatus>,
    },
    /// The helper did not respond within the operation's timeout and was terminated.
    TimedOut {
        /// Zero-based plugin slot when attributable to one slot; otherwise `None`.
        slot: Option<usize>,
    },
    /// A [`ChainCanceller`](crate::ChainCanceller) terminated the helper during this call, or
    /// before it.
    Cancelled {
        /// Zero-based plugin slot the helper was calling, when attributable; otherwise `None`.
        slot: Option<usize>,
    },
    /// A helper operation returned a structured native or host failure.
    Operation {
        /// Zero-based plugin slot when attributable to one slot; otherwise `None`.
        slot: Option<usize>,
        /// The portable failure category and diagnostic from the helper.
        failure: Failure,
    },
    /// A malformed or unexpected helper response invalidated the connection.
    Protocol,
    /// The chain has no usable prepared audio configuration.
    NotPrepared,
    /// Caller input failed validation before it could be applied. Input a render rejects is
    /// reported here too, never as [`Error::Render`].
    Input {
        /// Zero-based plugin slot when attributable to one slot; otherwise `None`.
        slot: Option<usize>,
        /// The violated input contract.
        error: InputError,
    },
    /// The render scheduler rejected its options or timing, could not complete delivery, or
    /// the chain output a NaN or infinite sample ([`RenderError::NonFiniteOutput`]).
    /// Input it rejects is [`Error::Input`].
    Render(RenderError),
    /// A scan writer could not lock, read, publish, or flush its cache. Discovery reads
    /// instead treat unreadable caches as empty.
    Cache(std::io::Error),
    /// The chain's realtime endpoint runs, which refuses what would reconfigure or reset the
    /// chain under it, and processing through the chain itself.
    RealtimeRunning,
    /// A remote session's channel closed: its helper exited, or a later
    /// `Chain::remote_session` (macOS) replaced it.
    RemoteSessionEnded,
    /// A remote session's commands back up past what it holds; this one was not sent.
    RemoteBacklog,
    /// A remote session's channel could not be made, as when the process has no file
    /// descriptors left.
    RemoteChannel(std::io::Error),
}

fn slot(f: &mut fmt::Formatter<'_>, slot: &Option<usize>) -> fmt::Result {
    match slot {
        Some(slot) => write!(f, " ({SLOT} {slot})"),
        None => Ok(()),
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::HelperStart(_) => f.write_str(HELPER_START),
            Error::Handshake => f.write_str(HANDSHAKE),
            Error::ProtocolVersion {
                application,
                helper,
            } => write!(
                f,
                "{PROTOCOL_VERSION} {helper}, {APPLICATION_PROTOCOL} {application}"
            ),
            Error::Crashed {
                slot: which,
                status,
            } => {
                f.write_str(CRASHED)?;
                slot(f, which)?;
                match status {
                    Some(status) => write!(f, ": {status}"),
                    None => Ok(()),
                }
            }
            Error::TimedOut { slot: which } => {
                f.write_str(TIMED_OUT)?;
                slot(f, which)
            }
            Error::Cancelled { slot: which } => {
                f.write_str(CANCELLED)?;
                slot(f, which)
            }
            Error::Operation { slot: which, .. } => {
                f.write_str(OPERATION)?;
                slot(f, which)
            }
            Error::Protocol => f.write_str(PROTOCOL),
            Error::NotPrepared => f.write_str(CHAIN_NOT_PREPARED),
            Error::Input { slot: which, .. } => {
                f.write_str(INPUT)?;
                slot(f, which)
            }
            Error::Render(_) => f.write_str(RENDER),
            Error::Cache(_) => f.write_str(CACHE),
            Error::RealtimeRunning => f.write_str(REALTIME_RUNNING),
            Error::RemoteSessionEnded => f.write_str(REMOTE_SESSION_ENDED),
            Error::RemoteBacklog => f.write_str(REMOTE_BACKLOG),
            Error::RemoteChannel(_) => f.write_str(REMOTE_CHANNEL),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::HelperStart(error) | Error::Cache(error) | Error::RemoteChannel(error) => {
                Some(error)
            }
            Error::Operation { failure, .. } => Some(failure),
            Error::Input { error, .. } => Some(error),
            Error::Render(error) => Some(error),
            _ => None,
        }
    }
}

impl From<RenderError> for Error {
    fn from(error: RenderError) -> Error {
        match error {
            RenderError::Input(error) => Error::Input { slot: None, error },
            error => Error::Render(error),
        }
    }
}

impl Error {
    /// Flattens the full chain when a scan must store its diagnostic as a portable string.
    pub(crate) fn diagnostic(&self) -> String {
        let mut message = self.to_string();
        let mut cause = std::error::Error::source(self);
        while let Some(error) = cause {
            message.push_str(": ");
            message.push_str(&error.to_string());
            cause = error.source();
        }
        message
    }

    /// The slot a configuration was refused for, when this is such a refusal: the slot's plugin
    /// refused it, such as a bus layout [`Chain::prepare_audio`](crate::Chain::prepare_audio)
    /// asked for, or the host cannot give it there, such as host bypass of a layout the slot
    /// does not pass through. `None` for any other error, including a slot with no main bus for
    /// the layout, which is [`Error::Input`].
    pub fn refused_slot(&self) -> Option<usize> {
        match self {
            Self::Operation {
                slot: Some(slot),
                failure,
            } if failure.kind == FailureKind::Configuration => Some(*slot),
            _ => None,
        }
    }

    /// Common category for local errors and structured helper failures.
    pub fn kind(&self) -> FailureKind {
        match self {
            Self::HelperStart(_)
            | Self::Cache(_)
            | Self::RemoteSessionEnded
            | Self::RemoteBacklog
            | Self::RemoteChannel(_) => FailureKind::Host,
            Self::Handshake | Self::ProtocolVersion { .. } | Self::Protocol => {
                FailureKind::Protocol
            }
            Self::Crashed { .. } => FailureKind::Crashed,
            Self::TimedOut { .. } => FailureKind::TimedOut,
            Self::Cancelled { .. } => FailureKind::Cancelled,
            Self::Operation { failure, .. } => failure.kind,
            Self::NotPrepared => FailureKind::NotPrepared,
            Self::Input { .. } | Self::RealtimeRunning => FailureKind::InvalidInput,
            Self::Render(error) => error.kind(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configuration_failure_of_a_slot_names_the_refusing_slot() {
        let refusal = Error::Operation {
            slot: Some(2),
            failure: Failure::new(FailureKind::Configuration, "no 5.1 input"),
        };
        assert_eq!(refusal.refused_slot(), Some(2));
        let unattributed = Error::Operation {
            slot: None,
            failure: Failure::new(FailureKind::Configuration, "no 5.1 input"),
        };
        assert_eq!(unattributed.refused_slot(), None);
        let other = Error::Operation {
            slot: Some(2),
            failure: Failure::new(FailureKind::State, "failed"),
        };
        assert_eq!(other.refused_slot(), None);
    }
}
