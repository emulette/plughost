//! What the application a sender runs in does for it: where the plugins' states are kept, and what the preview plays.

use std::any::Any;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use plughost::PluginState;
use plughost::remote::{PanelKind, PanelRequest};
use serde_json::{Map, Value};

use crate::preview::PreviewAudio;
use crate::protocol::Ending;
use crate::session::RemoteSession;

/// How a request the application could not answer is told: the management API answers with the status it gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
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
    /// What kind of problem it is, which gives the answer's status.
    pub kind: ProblemKind,
    /// What the answer says.
    pub message: String,
}

impl Problem {
    /// A problem of `kind` whose answer says `message`.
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
/// application keeps about them for the session, which [`RemoteSession::app_state`] gives back.
#[non_exhaustive]
pub struct OpenedPreview {
    /// The first file the preview plays.
    pub audio: PreviewAudio,
    /// How many files the preview may play; the viewer chooses among them by number.
    pub files: usize,
    /// What the application keeps about the files.
    pub state: Box<dyn Any + Send + Sync>,
}

impl OpenedPreview {
    /// A preview that plays `audio` first, of `files` it may play, with `state` kept for the application.
    #[must_use]
    pub fn new(audio: PreviewAudio, files: usize, state: Box<dyn Any + Send + Sync>) -> Self {
        Self {
            audio,
            files,
            state,
        }
    }
}

/// A file panel a plugin asks for, which the application places in a folder.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct PanelAsk<'a> {
    /// The session whose plugin asks.
    pub session: u64,
    /// The panel the plugin asks for, with the folder it names, if any.
    pub request: &'a PanelRequest,
    /// The sender's panel folder.
    pub panel_folder: &'a Path,
}

impl<'a> PanelAsk<'a> {
    /// The panel `request` of session `session`, under the sender's `panel_folder`.
    #[must_use]
    pub fn new(session: u64, request: &'a PanelRequest, panel_folder: &'a Path) -> Self {
        Self {
            session,
            request,
            panel_folder,
        }
    }
}

/// The application's side of a sender.
#[async_trait::async_trait]
pub trait App: Send + Sync + 'static {
    /// The plugin state `reference` names, as an open names the state a slot starts in.
    async fn load_state(&self, reference: &Value) -> Result<PluginState, Problem>;

    /// Keeps `state` where `reference` says, as a confirmation names a place for each slot's state.
    async fn store_state(&self, reference: &Value, state: &[u8]) -> Result<(), Problem>;

    /// The preview of a session about to open, from what its open asked for besides the chain.
    async fn open_preview(&self, request: &Map<String, Value>) -> Result<OpenedPreview, Problem>;

    /// Plays the file `index` of what the session previews, as its viewer chose it: the application reads it and
    /// gives it to [`RemoteSession::listen`]. What went wrong is warned to the viewers.
    async fn choose_file(&self, session: Arc<RemoteSession>, index: usize) -> Result<(), String>;

    /// The session `session` ended, for `ending`.
    fn ended(&self, _session: u64, _ending: &Ending) {}

    /// The folder a file panel lists, whose entries the viewer's answer names, or none to cancel the panel without
    /// asking the viewer, who may still be told the panel finished. A viewer is told the folder's name and its
    /// entries' names, never a path. By default an open panel lists the folder its plugin names, wherever that is,
    /// and a save panel or one that names no folder the sender's panel folder.
    ///
    /// It runs on the session's notice thread, not the async runtime: until it returns, the session's viewers are
    /// told nothing more and the plugin waits on its panel, so it should return quickly.
    fn panel_folder(&self, ask: &PanelAsk<'_>) -> Option<PathBuf> {
        let asked = match ask.request.kind {
            PanelKind::Save => None,
            _ => ask.request.directory.as_deref(),
        };
        Some(asked.unwrap_or(ask.panel_folder).to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Defaults;

    #[async_trait::async_trait]
    impl App for Defaults {
        async fn load_state(&self, _reference: &Value) -> Result<PluginState, Problem> {
            unreachable!("not asked")
        }

        async fn store_state(&self, _reference: &Value, _state: &[u8]) -> Result<(), Problem> {
            unreachable!("not asked")
        }

        async fn open_preview(
            &self,
            _request: &Map<String, Value>,
        ) -> Result<OpenedPreview, Problem> {
            unreachable!("not asked")
        }

        async fn choose_file(
            &self,
            _session: Arc<RemoteSession>,
            _index: usize,
        ) -> Result<(), String> {
            unreachable!("not asked")
        }
    }

    #[test]
    fn by_default_an_open_panel_lists_its_plugins_folder_and_any_other_the_panel_folder() {
        let placed = |save: bool, asked: Option<&str>| {
            let kind = if save {
                PanelKind::Save
            } else {
                PanelKind::Open
            };
            let request = PanelRequest::new(kind, asked.map(PathBuf::from), "", Vec::new(), "");
            Defaults.panel_folder(&PanelAsk::new(1, &request, Path::new("/panels")))
        };

        assert_eq!(
            placed(false, Some("/Library/Audio")),
            Some(PathBuf::from("/Library/Audio"))
        );
        assert_eq!(placed(false, None), Some(PathBuf::from("/panels")));
        assert_eq!(
            placed(true, Some("/Library/Audio")),
            Some(PathBuf::from("/panels"))
        );
    }
}
