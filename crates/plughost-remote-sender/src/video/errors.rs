use std::fmt;

const NO_ENCODER: &str = "VideoToolbox could not make a hardware H.264 session";
const NO_PROPERTY: &str = "VideoToolbox refused a setting of the H.264 session";
const NO_DISPLAY_LIST: &str = "CoreGraphics did not list the active displays";
const NO_MAIN_THREAD: &str =
    "the session displays' modes must be kept, and a virtual display made, on the main thread";
const UNSUPPORTED: &str = "CoreGraphics lacks, or changed the methods of, the private class";
const NO_VIRTUAL_DISPLAY: &str = "the virtual display could not be made";
const NOT_LISTED: &str = "the virtual display did not become active with a mode in time";

pub(crate) const NOT_LISTED_AGAIN: &str = "the session displays were not listed again";
pub(crate) const MODE_SET_BACK: &str = "a session display's mode was changed; set back";
pub(crate) const MODE_NOT_SET_BACK: &str =
    "a session display's mode was changed and could not be set back";
pub(crate) const CLASS_CHANGED: &str = "a private CoreGraphics class changed";
pub(crate) const BYTE_PUSHED: &str = "a byte is pushed before a bit is set in it";
pub(crate) const SPS_NOT_REWRITTEN: &str = "an SPS of the stream was not read, so it does not say that no frame is \
     reordered: viewers' decoders may hold frames back";

/// Why an encoder could not be made, with VideoToolbox's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderError {
    Session(i32),
    Property(i32),
}

impl fmt::Display for EncoderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(status) => write!(f, "{NO_ENCODER}: {status}"),
            Self::Property(status) => write!(f, "{NO_PROPERTY}: {status}"),
        }
    }
}

impl std::error::Error for EncoderError {}

/// Why the displays were not found, their modes not kept, or a virtual display not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DisplayError {
    /// The active displays were not listed, with CoreGraphics' error.
    List(i32),
    /// The call must be made on the main thread.
    NotMainThread,
    /// CoreGraphics no longer has the private class of this name, or a method of it as the sender calls it.
    Unsupported(&'static str),
    /// CoreGraphics did not make the virtual display or did not take its mode.
    NotCreated,
    /// The virtual display was made but did not become active with a mode in time.
    NotListed,
}

impl fmt::Display for DisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List(error) => write!(f, "{NO_DISPLAY_LIST}: {error}"),
            Self::NotMainThread => f.write_str(NO_MAIN_THREAD),
            Self::Unsupported(name) => write!(f, "{UNSUPPORTED} {name}"),
            Self::NotCreated => f.write_str(NO_VIRTUAL_DISPLAY),
            Self::NotListed => f.write_str(NOT_LISTED),
        }
    }
}

impl std::error::Error for DisplayError {}
