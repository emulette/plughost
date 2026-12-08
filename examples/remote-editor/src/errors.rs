use std::fmt;
use std::io;
use std::path::PathBuf;

const FOLDER: &str = "the example's folder could not be made";
const NO_PAGE: &str = "the receiver package is not built; run `npm ci && npm run build` in packages/plughost-remote-receiver, or start the example with examples/remote-editor/run.sh";
const TLS_FILES: &str = "the certificate or its key could not be read";
const TLS_PEM: &str = "the certificate and key are not a PEM certificate chain and private key";
const TLS_CONFIG: &str = "the certificate and key do not make a TLS server";
const LISTEN: &str = "the example could not listen on";
const RUNTIME: &str = "the async runtime did not start";
const SERVER_THREAD: &str = "the server thread did not start";
const SERVER_ENDED: &str = "the server ended";
const SERVER_PANICKED: &str = "the server panicked";
const SCAN_CACHE: &str = "the plugin scan cache could not be removed";
const RANDOM: &str = "the system gave no random management key";
const NOT_SECURE: &str =
    "over HTTP the example listens only on a loopback address; give --cert and --key to listen on";

pub const NOT_LOCAL_NAME: &str = "over HTTP the example answers only to localhost and IP addresses; give it a certificate for another name";
pub const NOT_A_NAME: &str = "a name may not be empty, start with a dot or hold a slash";
pub const NOT_WAV: &str = "only WAV files are taken";
pub const NOT_WRITTEN: &str = "the file could not be written";
pub const NOT_READ: &str = "the file could not be read";
pub const NOT_LISTED: &str = "the folder could not be listed";
pub const NO_FILE: &str = "the folder holds no WAV file of that name";
pub const PREVIEW_REQUEST: &str = "a preview names its first file as {\"file\": <name>}";
pub const STATE_REFERENCE: &str = "a state is named as {\"chain\": <name>, \"slot\": <number>}";
pub const NO_STATE: &str = "no state is saved there";
pub const BAD_STATE: &str = "the saved state is damaged";
pub const PREVIEW_CHANNELS: &str = "the preview plays files of one or two channels";
pub const PREVIEW_RATE: &str = "the preview plays files at 8 to 384 kHz";
pub const NO_CHAIN: &str = "no chain is saved under that name";
pub const BAD_CHAIN: &str = "the saved chain is damaged";
pub const UNLISTED_PLUGIN: &str = "a plugin of the saved chain is not listed";
pub const RENDER_CHANNELS: &str = "files of one or two channels are rendered";
pub const RENDER_STOPPED: &str = "the render stopped";
pub const STUN_ONLY: &str = "--ice-server takes a STUN URL (stun: or stuns:); give a TURN server with --turn-url or --cloudflare-key-id";

/// Why the example did not start or stopped.
#[derive(Debug)]
pub enum ExampleError {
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
    Display(plughost_remote_sender::DisplayError),
    Sender(plughost_remote_sender::SenderError),
    Scan(plughost::Error),
    ScanCache(PathBuf, io::Error),
}

impl fmt::Display for ExampleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Folder(path, error) => write!(f, "{FOLDER} ({}): {error}", path.display()),
            Self::NoPage(path) => write!(f, "{NO_PAGE} (no {})", path.display()),
            Self::TlsFiles(error) => write!(f, "{TLS_FILES}: {error}"),
            Self::TlsPem(error) => write!(f, "{TLS_PEM}: {error}"),
            Self::TlsConfig(error) => write!(f, "{TLS_CONFIG}: {error}"),
            Self::Listen(address, error) => write!(f, "{LISTEN} {address}: {error}"),
            Self::NotSecure(address) => write!(f, "{NOT_SECURE} {address}"),
            Self::Runtime(error) => write!(f, "{RUNTIME}: {error}"),
            Self::ServerThread(error) => write!(f, "{SERVER_THREAD}: {error}"),
            Self::ServerEnded(error) => write!(f, "{SERVER_ENDED}: {error}"),
            Self::ServerPanicked => f.write_str(SERVER_PANICKED),
            Self::Random => f.write_str(RANDOM),
            Self::Display(error) => error.fmt(f),
            Self::Sender(error) => error.fmt(f),
            Self::Scan(error) => error.fmt(f),
            Self::ScanCache(path, error) => {
                write!(f, "{SCAN_CACHE} ({}): {error}", path.display())
            }
        }
    }
}

impl std::error::Error for ExampleError {}
