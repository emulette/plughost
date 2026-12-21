use std::fmt;
use std::io;
use std::path::PathBuf;

pub(crate) const NOT_A_NAME: &str = "a name may not be empty, start with a dot or hold a slash";
pub(crate) const NOT_WRITTEN: &str = "the file could not be written";
pub(crate) const NOT_READ: &str = "the file could not be read";
pub(crate) const NOT_LISTED: &str = "the folder could not be listed";
pub(crate) const NO_FILE: &str = "the folder holds no WAV file of that name";
pub(crate) const NO_STATE: &str = "no state is saved there";
pub(crate) const BAD_STATE: &str = "the saved state is damaged";
pub(crate) const BAD_CHAIN: &str = "the saved chain is damaged";

/// Why the example did not start or stopped.
#[derive(Debug)]
pub(crate) enum ExampleError {
    Folder(PathBuf, io::Error),
    NoPage(PathBuf),
    TlsFiles(io::Error),
    TlsPem(rustls::pki_types::pem::Error),
    TlsConfig(rustls::Error),
    Listen(String, io::Error),
    NotSecure(String),
    Runtime(io::Error),
    ServerThread(io::Error),
    ServerEnded(io::Error),
    ServerPanicked,
    Random,
    Sender(plughost_remote_sender::SenderError),
    Scan(plughost::Error),
    ScanCache(PathBuf, io::Error),
}

impl fmt::Display for ExampleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Folder(path, error) => write!(
                f,
                "the example's folder could not be made ({}): {error}",
                path.display()
            ),
            Self::NoPage(path) => write!(
                f,
                "the receiver package is not built; run `npm ci && npm run build` in packages/plughost-remote-receiver, or start the example with examples/remote-editor/run.sh (no {})",
                path.display()
            ),
            Self::TlsFiles(error) => {
                write!(f, "the certificate or its key could not be read: {error}")
            }
            Self::TlsPem(error) => write!(
                f,
                "the certificate and key are not a PEM certificate chain and private key: {error}"
            ),
            Self::TlsConfig(error) => write!(
                f,
                "the certificate and key do not make a TLS server: {error}"
            ),
            Self::Listen(address, error) => {
                write!(f, "the example could not listen on {address}: {error}")
            }
            Self::NotSecure(address) => write!(
                f,
                "over HTTP the example listens only on a loopback address; give --cert and --key to listen on {address}"
            ),
            Self::Runtime(error) => write!(f, "the async runtime did not start: {error}"),
            Self::ServerThread(error) => write!(f, "the server thread did not start: {error}"),
            Self::ServerEnded(error) => write!(f, "the server ended: {error}"),
            Self::ServerPanicked => f.write_str("the server panicked"),
            Self::Random => f.write_str("the system gave no random management key"),
            Self::Sender(error) => error.fmt(f),
            Self::Scan(error) => error.fmt(f),
            Self::ScanCache(path, error) => {
                write!(
                    f,
                    "the plugin scan cache could not be removed ({}): {error}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for ExampleError {}
