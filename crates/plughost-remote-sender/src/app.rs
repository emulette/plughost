//! What the application a sender runs in does for it: where the plug-ins' states are kept, and what the preview plays.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use plughost::PluginState;
use serde_json::{Map, Value};

use crate::preview::PreviewAudio;
use crate::protocol::Ending;
use crate::session::Session;

/// How a request the application could not answer is told: the management API answers with the status it gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProblemKind {
    /// What the request names is not there. When a session opens this answers 404; on a session's paths, where 404
    /// means the session ended, 422.
    Missing,
    /// Where something was to be written already holds something: 409.
    Taken,
    /// The request is malformed: 400.
    Invalid,
    /// The request is well formed but cannot be done: 422.
    Unprocessable,
    /// A service the application depends on failed: 502.
    Unavailable,
    /// The application failed: 500.
    Internal,
}

/// Why the application could not answer, with the message the answer carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub kind: ProblemKind,
    pub message: String,
}

impl Problem {
    pub fn new(kind: ProblemKind, message: String) -> Self {
        Self { kind, message }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Problem {}

/// What a session's preview starts with: the first file it plays, how many files it may play, and what the
/// application keeps about them for the session, which [`Session::app_state`] gives back.
pub struct OpenedPreview {
    pub audio: PreviewAudio,
    pub files: usize,
    pub state: Box<dyn Any + Send + Sync>,
}

/// The application's side of a sender.
#[async_trait::async_trait]
pub trait App: Send + Sync + 'static {
    /// The plug-in state `reference` names, as an open names the state a slot starts in.
    async fn load_state(&self, reference: &Value) -> Result<PluginState, Problem>;

    /// Keeps `state` where `reference` says, as a confirmation names a place for each slot's state.
    async fn store_state(&self, reference: &Value, state: &[u8]) -> Result<(), Problem>;

    /// The preview of a session about to open, from what its open asked for besides the chain.
    async fn open_preview(&self, request: &Map<String, Value>) -> Result<OpenedPreview, Problem>;

    /// Plays the file `index` of what the session previews, as its viewer chose it: the application reads it and
    /// gives it to [`Session::listen`]. What went wrong is warned to the viewers.
    async fn choose_file(&self, session: Arc<Session>, index: usize) -> Result<(), String>;

    /// The session `session` ended, for `ending`.
    fn ended(&self, _session: u64, _ending: &Ending) {}
}
