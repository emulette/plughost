use std::fmt;

/// Why an audio device could not be opened or started, or a callback not be made for it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AudioError {
    /// The device reported a rate, a number of frames or of channels that no device has.
    Format,
    /// The device left the system.
    Disconnected,
    /// No device is the one asked for, or it has no channels in the direction asked for.
    NoDevice,
    /// The system's audio service refused, with this code of its own: an `OSStatus` on macOS, an
    /// `HRESULT` on Windows and an `errno` on Linux.
    System(i32),
    /// The device changed its rate or its buffers since it was opened.
    Changed,
    /// The device runs another stream and takes only one.
    Busy,
    /// Blocks of the number of frames asked for cannot be made.
    Quantum,
    /// The system has no way to do what was asked.
    Unsupported,
    /// The device refuses the format the system has for it, as one does whose input and output are
    /// set to different rates, which it cannot run at once.
    RateConflict,
    /// The device's driver refused, for this reason in its own words.
    Refused(String),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let AudioError::System(code) = self {
            // Windows' codes are `HRESULT`s, which its documentation writes this way.
            return if cfg!(windows) {
                write!(f, "the audio system refused with code {code:#010x}")
            } else if cfg!(target_os = "linux") {
                let error = std::io::Error::from_raw_os_error(*code);
                write!(f, "the audio system refused: {error}")
            } else {
                write!(f, "the audio system refused with code {code}")
            };
        }
        if let AudioError::Refused(reason) = self {
            return write!(f, "the audio device's driver refused: {reason}");
        }
        f.write_str(match self {
            AudioError::Format => "the audio device reported a format that cannot be used",
            AudioError::Disconnected => "the audio device is not connected",
            AudioError::NoDevice => "there is no such audio device",
            AudioError::System(_) => "the audio system refused",
            AudioError::Refused(_) => "the audio device's driver refused",
            AudioError::Changed => "the audio device changed its format since it was opened",
            AudioError::Busy => "the audio device already runs another stream",
            AudioError::Quantum => "blocks of that many frames cannot be made",
            AudioError::Unsupported => "this system's audio cannot do what was asked",
            AudioError::RateConflict => {
                "the audio device refuses the format the system has for it: in the system's sound \
                 settings, set its input and its output to the same sample rate"
            }
        })
    }
}

impl std::error::Error for AudioError {}

/// An audio stream that did not start, with the callback it was to run.
pub struct StartError<C> {
    error: AudioError,
    callback: C,
}

impl<C> StartError<C> {
    pub(crate) fn new(error: AudioError, callback: C) -> StartError<C> {
        StartError { error, callback }
    }

    /// Why the stream did not start.
    #[must_use]
    pub fn error(&self) -> &AudioError {
        &self.error
    }

    /// The callback, to start on another stream.
    #[must_use]
    pub fn into_callback(self) -> C {
        self.callback
    }
}

impl<C> fmt::Debug for StartError<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartError")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl<C> fmt::Display for StartError<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("could not start the audio stream")
    }
}

impl<C> std::error::Error for StartError<C> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}
