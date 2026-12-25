use std::fmt;

/// Why a thread did not get realtime scheduling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RealtimeError {
    /// The system refused it.
    Refused,
}

impl fmt::Display for RealtimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RealtimeError::Refused => {
                f.write_str("the system refused realtime scheduling to the thread")
            }
        }
    }
}

impl std::error::Error for RealtimeError {}
