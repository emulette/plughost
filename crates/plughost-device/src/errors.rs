use std::fmt;

#[cfg(feature = "audio")]
mod audio;
#[cfg(feature = "audio")]
pub use audio::{AudioError, StartError};

/// Why a MIDI port could not be listed or opened.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The system's MIDI service could not be reached.
    Unavailable,
    /// No port of the direction asked for has the name.
    #[non_exhaustive]
    NoPort {
        /// The name asked for.
        name: String,
        /// The names of the ports there are in that direction.
        ports: Vec<String>,
    },
    /// The port refused the connection.
    #[non_exhaustive]
    Connect {
        /// The port's name.
        name: String,
        /// The system's reason, a text for people.
        reason: String,
    },
    /// The thread that watches the port, or sends to it, could not start.
    Thread(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unavailable => f.write_str("the system's MIDI service is unavailable"),
            Error::NoPort { name, ports } if ports.is_empty() => {
                write!(f, "no MIDI port is named {name:?}; there are none")
            }
            Error::NoPort { name, ports } => {
                write!(f, "no MIDI port is named {name:?}; the ports are")?;
                for (index, port) in ports.iter().enumerate() {
                    let separator = if index == 0 { " " } else { ", " };
                    write!(f, "{separator}{port:?}")?;
                }
                Ok(())
            }
            Error::Connect { name, reason } => {
                write!(f, "could not connect to the MIDI port {name:?}: {reason}")
            }
            Error::Thread(_) => f.write_str("could not start the MIDI port's thread"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Thread(error) => Some(error),
            _ => None,
        }
    }
}
