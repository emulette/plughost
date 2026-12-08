use std::fmt;

const NO_ENCODER: &str = "VideoToolbox could not make a hardware H.264 session";
const NO_PROPERTY: &str = "VideoToolbox refused a setting of the H.264 session";
const NO_DISPLAY_LIST: &str = "CoreGraphics did not list the active displays";
const NO_MAIN_THREAD: &str = "the session displays' modes must be kept on the main thread";

pub(crate) const BYTE_PUSHED: &str = "a byte is pushed before a bit is set in it";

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

/// Why the displays were not found or their modes not kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayError {
    /// CoreGraphics' error.
    List(i32),
    NotMainThread,
}

impl fmt::Display for DisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List(error) => write!(f, "{NO_DISPLAY_LIST}: {error}"),
            Self::NotMainThread => f.write_str(NO_MAIN_THREAD),
        }
    }
}

impl std::error::Error for DisplayError {}
