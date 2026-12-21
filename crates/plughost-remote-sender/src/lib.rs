//! The remote editor sender: plugin editor sessions a browser works from afar. Each session shows a chain's editor
//! in a region of a session display of its own, sends the region's picture as H.264 and the preview's sound over
//! WebRTC, and takes the viewer's input. The sender keeps the sessions, their displays and tokens, and serves the
//! management API and the signaling endpoint; the application it runs in gives it the plugins, reads and writes the
//! plugins' states, and supplies the audio the preview plays.
//!
//! It takes a poisoned lock's contents and never ends the process. macOS only; on other platforms the crate is
//! empty.

#![warn(missing_docs)]
#![warn(clippy::unwrap_used)]

#[cfg(target_os = "macos")]
mod api;
#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod config;
#[cfg(target_os = "macos")]
mod connection;
#[cfg(all(test, target_os = "macos"))]
mod contract;
#[cfg(target_os = "macos")]
mod errors;
#[cfg(target_os = "macos")]
mod ice;
#[cfg(target_os = "macos")]
mod locks;
#[cfg(target_os = "macos")]
mod preview;
#[cfg(target_os = "macos")]
mod protocol;
#[cfg(target_os = "macos")]
mod remote_sender;
#[cfg(target_os = "macos")]
mod router;
#[cfg(all(test, target_os = "macos"))]
mod schema;
#[cfg(target_os = "macos")]
mod session;
#[cfg(target_os = "macos")]
mod tokens;
#[cfg(target_os = "macos")]
mod video;
#[cfg(target_os = "macos")]
mod wire;
#[cfg(target_os = "macos")]
mod worker;

#[cfg(target_os = "macos")]
pub use api::{ChainBody, RefusedBody, SlotBody};
#[cfg(target_os = "macos")]
pub use app::{App, OpenedPreview, PanelAsk, Problem, ProblemKind};
#[cfg(target_os = "macos")]
pub use config::{IceProvider, ListedPlugin, SenderConfig, TurnKey};
#[cfg(target_os = "macos")]
pub use errors::{ChangeError, Refusal, SenderError};
#[cfg(target_os = "macos")]
pub use ice::IceServer;
#[cfg(target_os = "macos")]
pub use preview::PreviewAudio;
#[cfg(target_os = "macos")]
pub use protocol::Ending;
#[cfg(target_os = "macos")]
pub use remote_sender::{DisplayUse, Permissions, RemoteSender};
#[cfg(target_os = "macos")]
pub use router::{chain, change_problem, no_session};
#[cfg(target_os = "macos")]
pub use session::{Plugin, RemoteSession, View};
#[cfg(target_os = "macos")]
pub use video::{DisplayError, VirtualDisplay};
