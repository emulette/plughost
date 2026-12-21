use std::fmt;

/// Why an encoder could not be made, with VideoToolbox's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncoderError {
    Session(i32),
    Property(i32),
}

impl fmt::Display for EncoderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(status) => write!(
                f,
                "VideoToolbox could not make a hardware H.264 session: {status}"
            ),
            Self::Property(status) => write!(
                f,
                "VideoToolbox refused a setting of the H.264 session: {status}"
            ),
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
            Self::List(error) => write!(f, "CoreGraphics did not list the active displays: {error}"),
            Self::NotMainThread => f.write_str("the session displays' modes must be kept, and a virtual display made, on the main thread"),
            Self::Unsupported(name) => write!(f, "CoreGraphics lacks, or changed the methods of, the private class {name}"),
            Self::NotCreated => f.write_str("the virtual display could not be made"),
            Self::NotListed => f.write_str("the virtual display did not become active with a mode in time"),
        }
    }
}

impl std::error::Error for DisplayError {}
