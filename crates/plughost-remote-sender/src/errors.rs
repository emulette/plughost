//! The sender's error messages and the reasons its parts fail.

use std::fmt;
use std::io;

use plughost::Layout;
use plughost_capture::CaptureError;

use crate::video::DisplayError;

pub(crate) const LOCK_POISONED: &str =
    "a sender lock was poisoned by a panic; the state it guards is used as the panic left it";
pub(crate) const HMAC_KEY: &str = "HMAC takes a key of any length";
pub(crate) const WIRE_SERIALIZE: &str = "a message to a viewer always serializes";
pub(crate) const HELPER_REPORTED: &str = "the plugin host reported";
pub(crate) const DIAGNOSTICS_UNREAD: &str = "the plugin host's reports could not be read";
pub(crate) const DIAGNOSTICS_DROPPED: &str = "the plugin host dropped reports it had no room for";
pub(crate) const NOT_RESET: &str = "the plugins were not reset under the preview";
pub(crate) const NOT_ANSWERED: &str = "the plugin was not answered";
pub(crate) const HELPER_NOT_EXITED: &str =
    "the ended session's plugin host did not exit in time and is ended";
pub(crate) const NO_END_THREAD: &str =
    "the thread that sees the session's plugin host exit did not start";
pub(crate) const NOT_UNDONE: &str = "a refused change was not undone";
pub(crate) const NO_UNDO_STATE: &str =
    "the plugin's state was not saved, so undoing the change loads it as it loads";
pub(crate) const PREVIEW_NOT_STARTED: &str = "the preview did not start again";
pub(crate) const NO_REMOTE_EDITOR: &str =
    "the plugin has no editor that opens remotely, so the session passes over its slot";
pub(crate) const NO_EDITOR_IN_PLACE: &str =
    "no other slot's editor was shown in place of the one that closed";
pub(crate) const RTP_NOT_WRITTEN: &str = "an RTP packet was not written";
pub(crate) const VIEWER_NOT_CLOSED: &str = "a viewer's connection did not close cleanly";
pub(crate) const VIEWER_NOT_CONNECTED: &str = "a viewer was not connected";
pub(crate) const INPUT_NOT_TAKEN: &str = "a viewer's input was not taken";
pub(crate) const PREVIEW_PANICKED: &str = "the preview thread panicked";
pub(crate) const NOT_RESAMPLED: &str = "the preview's sound was not resampled";
pub(crate) const SESSION_NOT_STARTED: &str = "the session did not start";
pub(crate) const SESSION_WITHOUT_PREVIEW: &str = "the session has no preview";
pub(crate) const CHAIN_NOT_CHANGED: &str = "the chain was not changed";
pub(crate) const CHANGE_REFUSED: &str = "a change was refused";
pub(crate) const STATE_NOT_STORED: &str = "a state was not stored";
pub(crate) const REALTIME_NOT_STOPPED: &str = "the chain did not stop its realtime endpoint";

pub(crate) const UNAUTHORIZED: &str = "the management key is missing or wrong";
pub(crate) const NO_PLUGIN: &str = "a plugin of the chain is not installed";
pub(crate) const CHAIN_SIZE: &str =
    "a chain holds at least one plugin and no more than the sender allows";
pub(crate) const NO_SESSION: &str = "no such session";
pub(crate) const NO_ROOM: &str = "every session display is in use";
pub(crate) const BAD_TOKEN: &str =
    "the session token is missing, expired, used or from another sender";
pub(crate) const STATES_COUNT: &str = "a confirmation names one place for each plugin of the chain";
pub(crate) const NO_SLOT: &str = "the chain has no such slot";
pub(crate) const START_STOPPED: &str = "the session's start ended before it finished";
pub(crate) const BAD_OFFER: &str = "the offer is not a session description of an offer";

pub(crate) const NO_DISPLAYS: &str =
    "no display for plugin editor sessions: connect one besides the built-in and the main display";
const NO_MANAGEMENT_KEY: &str = "the management key is empty";
const VIEWER_ORIGIN: &str = "a viewer origin is `*` or not a header value";
const RANDOM: &str = "the system gave no random bytes";
const HTTP_CLIENT: &str = "the HTTP client for Cloudflare's TURN service could not be made";

const CAPTURE_NOT_LISTED: &str =
    "the helper's editor window was not listed for capture within 5 seconds";
const PANEL_FOLDER: &str = "the folder file panels answer from could not be made";
const NO_EDITOR: &str = "no plugin of the chain has an editor that opens remotely";
const THREAD: &str = "a thread of the session could not start";

const TURN_UNREACHABLE: &str = "Cloudflare could not be reached for TURN credentials";
const TURN_REFUSED: &str = "Cloudflare did not give TURN credentials";
const TURN_ANSWER: &str = "Cloudflare's TURN credentials could not be read";

const RTC: &str = "the WebRTC answer could not be made";
const RTC_NO_ANSWER: &str = "the WebRTC stack has no local description after answering";

const SESSION_ENDED: &str = "the session has ended";
const CHAIN_FULL: &str = "the chain already holds as many plugins as the sender allows";
const LAYOUT_REFUSED: &str = "a plugin refused the channels it was to be prepared with";
const CHANNELS: &str = "plugins take one or two channels, and the preview is in";
const PREVIEW_AUDIO: &str = "the preview's audio has no channel, channels of different lengths, no sample rate or an end past its samples";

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
    /// The system gave no random bytes for the tokens' key.
    Random,
    /// The HTTP client for Cloudflare's TURN service could not be made.
    HttpClient(reqwest::Error),
}

impl fmt::Display for SenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoManagementKey => f.write_str(NO_MANAGEMENT_KEY),
            Self::Displays(error) => error.fmt(f),
            Self::NoDisplays => f.write_str(NO_DISPLAYS),
            Self::ViewerOrigin(origin) => write!(f, "{VIEWER_ORIGIN}: {origin}"),
            Self::Random => f.write_str(RANDOM),
            Self::HttpClient(error) => write!(f, "{HTTP_CLIENT}: {error}"),
        }
    }
}

impl std::error::Error for SenderError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Displays(error) => Some(error),
            Self::HttpClient(error) => Some(error),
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
            Self::NotListed => f.write_str(CAPTURE_NOT_LISTED),
            Self::NoEditor => f.write_str(NO_EDITOR),
            Self::PanelFolder(error) => write!(f, "{PANEL_FOLDER}: {error}"),
            Self::Thread(error) => write!(f, "{THREAD}: {error}"),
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
            Self::ChainSize => f.write_str(CHAIN_SIZE),
            Self::NoSlot => f.write_str(NO_SLOT),
            Self::NoDisplays => f.write_str(NO_DISPLAYS),
            Self::NoRoom => f.write_str(NO_ROOM),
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
            Self::Ended => f.write_str(SESSION_ENDED),
            Self::Full => f.write_str(CHAIN_FULL),
            Self::Layout(refusal, error) => write!(
                f,
                "{LAYOUT_REFUSED}: slot {}, {} in, {} out: {error}",
                refusal.slot, refusal.input, refusal.output
            ),
            Self::Channels(channels) => write!(f, "{CHANNELS} {channels}"),
            Self::NoSlot => f.write_str(NO_SLOT),
            Self::Thread(error) => write!(f, "{THREAD}: {error}"),
            Self::Audio => f.write_str(PREVIEW_AUDIO),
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
            Self::Unreachable(error) => write!(f, "{TURN_UNREACHABLE}: {error}"),
            Self::Refused(status) => write!(f, "{TURN_REFUSED}: HTTP {status}"),
            Self::Answer(error) => write!(f, "{TURN_ANSWER}: {error}"),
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
    Ice(TurnError),
    Rtc(RtcError),
}

impl fmt::Display for SignalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadToken => f.write_str(BAD_TOKEN),
            Self::NoSession => f.write_str(NO_SESSION),
            Self::NotOffer => f.write_str(BAD_OFFER),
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
    Random,
    NoAnswer,
}

impl fmt::Display for RtcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stack(error) => write!(f, "{RTC}: {error}"),
            Self::Random => write!(f, "{RTC}: {RANDOM}"),
            Self::NoAnswer => write!(f, "{RTC}: {RTC_NO_ANSWER}"),
        }
    }
}

impl std::error::Error for RtcError {}

impl From<webrtc::error::Error> for RtcError {
    fn from(error: webrtc::error::Error) -> Self {
        Self::Stack(error)
    }
}
