//! The sender's error messages and the reasons its parts fail.

use std::fmt;
use std::io;

use plughost::Layout;
use plughost_capture::CaptureError;

use crate::video::DisplayError;

pub(crate) const PREVIEW_NOT_STARTED: &str = "the preview did not start again";
pub(crate) const VIEWER_NOT_CONNECTED: &str = "a viewer was not connected";

pub(crate) const NO_SESSION: &str = "no such session";
pub(crate) const START_STOPPED: &str = "the session's start ended before it finished";

/// Why a sender was not made, or did not watch its displays.
#[derive(Debug)]
#[non_exhaustive]
pub enum SenderError {
    /// The management key is empty.
    NoManagementKey,
    /// The displays could not be read or watched.
    Displays(DisplayError),
    /// No session display is there, or none of those the configuration names.
    NoDisplays,
    /// A viewer origin is `*` or not a header value.
    ViewerOrigin(String),
    /// The HTTP client for Cloudflare's TURN service could not be made.
    HttpClient(Box<dyn std::error::Error + Send + Sync>),
}

impl fmt::Display for SenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoManagementKey => f.write_str("the management key is empty"),
            Self::Displays(error) => error.fmt(f),
            Self::NoDisplays => f.write_str("no display for plugin editor sessions: connect one besides the built-in and the main display"),
            Self::ViewerOrigin(origin) => write!(f, "a viewer origin is `*` or not a header value: {origin}"),
            Self::HttpClient(error) => write!(f, "the HTTP client for Cloudflare's TURN service could not be made: {error}"),
        }
    }
}

impl std::error::Error for SenderError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Displays(error) => Some(error),
            Self::HttpClient(error) => Some(&**error),
            _ => None,
        }
    }
}

/// Why a session did not start.
#[derive(Debug)]
pub(crate) enum SessionError {
    /// The helper or a plugin refused: the chain, its region, its editor or its remote session.
    Plugin(plughost::Error),
    Capture(CaptureError),
    /// The window server did not list the editor's window in time.
    NotListed,
    /// No plugin of the chain has an editor that opens remotely.
    NoEditor,
    PanelFolder(io::Error),
    Thread(io::Error),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plugin(error) => error.fmt(f),
            Self::Capture(error) => error.fmt(f),
            Self::NotListed => f.write_str(
                "the helper's editor window was not listed for capture within 5 seconds",
            ),
            Self::NoEditor => {
                f.write_str("no plugin of the chain has an editor that opens remotely")
            }
            Self::PanelFolder(error) => write!(
                f,
                "the folder file panels answer from could not be made: {error}"
            ),
            Self::Thread(error) => write!(f, "a thread of the session could not start: {error}"),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<plughost::Error> for SessionError {
    fn from(error: plughost::Error) -> Self {
        Self::Plugin(error)
    }
}

/// Why a session did not open.
#[derive(Debug)]
pub(crate) enum OpenError {
    /// The chain holds no plugin or more than the sender allows.
    ChainSize,
    /// The stereo start names no slot of the chain.
    NoSlot,
    /// No session display is there.
    NoDisplays,
    /// Every session display holds a session.
    NoRoom,
    Start(SessionError),
    /// The start ended before it finished: it panicked or was cancelled.
    Stopped,
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChainSize => f.write_str("a chain holds at least one plugin and no more than the sender allows"),
            Self::NoSlot => f.write_str("the chain has no such slot"),
            Self::NoDisplays => f.write_str("no display for plugin editor sessions: connect one besides the built-in and the main display"),
            Self::NoRoom => f.write_str("every session display is in use"),
            Self::Start(error) => error.fmt(f),
            Self::Stopped => f.write_str(START_STOPPED),
        }
    }
}

impl std::error::Error for OpenError {}

/// Why a session's chain was not changed or saved, or its preview did not play a file.
#[derive(Debug)]
#[non_exhaustive]
pub enum ChangeError {
    /// The session ended before the request was answered.
    Ended,
    /// The chain holds as many plugins as it may.
    Full,
    /// A plugin refused the layout it was to be prepared with; what it refused, and plughost's error.
    Layout(Refusal, plughost::Error),
    /// The chain was to be prepared for this many channels; plugins take one or two.
    Channels(usize),
    /// The chain has no slot of the number asked for.
    NoSlot,
    /// The preview thread did not start.
    Thread(io::Error),
    /// The preview's audio is not sound the preview plays: no channel, channels of different lengths, no sample rate,
    /// or an end past the channels' end.
    Audio,
    /// The helper or a plugin failed.
    Plugin(plughost::Error),
}

/// The plugin at chain position `slot` refused to be prepared taking `input` and giving `output`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Refusal {
    /// The plugin's chain position.
    pub slot: usize,
    /// The layout it was to take.
    pub input: Layout,
    /// The layout it was to give.
    pub output: Layout,
}

impl fmt::Display for ChangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended => f.write_str("the session has ended"),
            Self::Full => f.write_str("the chain already holds as many plugins as the sender allows"),
            Self::Layout(refusal, error) => write!(
                f,
                "a plugin refused the channels it was to be prepared with: slot {}, {} in, {} out: {error}",
                refusal.slot, refusal.input, refusal.output
            ),
            Self::Channels(channels) => write!(f, "plugins take one or two channels, and the preview is in {channels}"),
            Self::NoSlot => f.write_str("the chain has no such slot"),
            Self::Thread(error) => write!(f, "a thread of the session could not start: {error}"),
            Self::Audio => f.write_str("the preview's audio has no channel, channels of different lengths, no sample rate or an end past its samples"),
            Self::Plugin(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ChangeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Layout(_, error) | Self::Plugin(error) => Some(error),
            Self::Thread(error) => Some(error),
            _ => None,
        }
    }
}

impl From<plughost::Error> for ChangeError {
    fn from(error: plughost::Error) -> Self {
        Self::Plugin(error)
    }
}

/// Why Cloudflare's TURN credentials were not had.
#[derive(Debug)]
pub(crate) enum TurnError {
    Unreachable(reqwest::Error),
    Refused(reqwest::StatusCode),
    Answer(reqwest::Error),
}

impl fmt::Display for TurnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(error) => write!(
                f,
                "Cloudflare could not be reached for TURN credentials: {error}"
            ),
            Self::Refused(status) => {
                write!(f, "Cloudflare did not give TURN credentials: HTTP {status}")
            }
            Self::Answer(error) => write!(
                f,
                "Cloudflare's TURN credentials could not be read: {error}"
            ),
        }
    }
}

impl std::error::Error for TurnError {}

/// Why a viewer was not given a token, or its offer was not answered.
#[derive(Debug)]
pub(crate) enum SignalError {
    /// The token is missing, expired, used or from another sender.
    BadToken,
    NoSession,
    /// What the viewer sent is not an offer.
    NotOffer,
    /// The system gave no random bytes for a token.
    Random,
    Ice(TurnError),
    Rtc(RtcError),
}

impl fmt::Display for SignalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadToken => {
                f.write_str("the session token is missing, expired, used or from another sender")
            }
            Self::NoSession => f.write_str(NO_SESSION),
            Self::NotOffer => f.write_str("the offer is not a session description of an offer"),
            Self::Random => f.write_str("the system gave no random bytes"),
            Self::Ice(error) => error.fmt(f),
            Self::Rtc(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SignalError {}

/// Why a viewer's offer was not answered.
#[derive(Debug)]
pub(crate) enum RtcError {
    Stack(webrtc::error::Error),
    /// No network route gives this side's candidate an address.
    NoAddress(io::Error),
    Random,
    NoAnswer,
}

impl fmt::Display for RtcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stack(error) => write!(f, "the WebRTC answer could not be made: {error}"),
            Self::NoAddress(error) => write!(
                f,
                "this Mac has no default network route to take its address from, which `SenderConfig::bind` can name instead: {error}"
            ),
            Self::Random => write!(
                f,
                "the WebRTC answer could not be made: the system gave no random bytes"
            ),
            Self::NoAnswer => write!(
                f,
                "the WebRTC answer could not be made: the WebRTC stack has no local description after answering"
            ),
        }
    }
}

impl std::error::Error for RtcError {}

impl From<webrtc::error::Error> for RtcError {
    fn from(error: webrtc::error::Error) -> Self {
        Self::Stack(error)
    }
}
