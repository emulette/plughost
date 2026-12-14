use std::fmt;

const UNAVAILABLE: &str = "the system's MIDI service is unavailable";
const NO_PORT: &str = "no MIDI port is named";
const PORTS: &str = "the ports are";
const NO_PORTS: &str = "there are none";
const CONNECT: &str = "could not connect to the MIDI port";
const THREAD: &str = "could not start the MIDI port's thread";
pub(crate) const NEW_QUEUE: &str = "a new queue has no writer";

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
            Error::Unavailable => f.write_str(UNAVAILABLE),
            Error::NoPort { name, ports } if ports.is_empty() => {
                write!(f, "{NO_PORT} {name:?}; {NO_PORTS}")
            }
            Error::NoPort { name, ports } => {
                write!(f, "{NO_PORT} {name:?}; {PORTS}")?;
                for (index, port) in ports.iter().enumerate() {
                    let separator = if index == 0 { " " } else { ", " };
                    write!(f, "{separator}{port:?}")?;
                }
                Ok(())
            }
            Error::Connect { name, reason } => write!(f, "{CONNECT} {name:?}: {reason}"),
            Error::Thread(_) => f.write_str(THREAD),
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
