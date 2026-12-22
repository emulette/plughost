//! The sender: its sessions and the session displays they hold, the tokens that admit viewers, and the answers to the
//! viewers' offers.
//!
//! Each session display holds one session, which may use all of it. A session ends after its idle limit without
//! anything a person did; the management API's calls that change a session count, reading it and its tokens do not.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use axum::http::HeaderValue;
use plughost::remote::Rect;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;

use crate::app::{App, OpenedPreview};
use crate::config::SenderConfig;
use crate::connection::{self, Description, DescriptionKind};
use crate::errors::{self, OpenError, SenderError, SignalError};
use crate::ice::{Ice, IceServer};
use crate::locks;
use crate::protocol::Ending;
use crate::session::{RemoteSession, Setup, Slot};
use crate::tokens::Tokens;
use crate::video::displays::{self, Display};
use crate::video::permissions;

/// How often ended and idle sessions are looked for.
const IDLE_SWEEP: Duration = Duration::from_secs(5);
/// How long [`RemoteSender::close_all`] waits for the viewers' connections to send that their sessions ended and to
/// close.
const CONNECTIONS_CLOSING: Duration = Duration::from_secs(2);

/// The session displays there now, the sessions, and the display each holds. A display is taken before its session
/// starts, so two opens never share one, and stays held until its ended session's helper has exited, so the next
/// session's editor never shares the display with the windows of one that is ending. A display taken out while held
/// stays held too, so one put back in under the same identifier goes to no other session meanwhile.
struct Sessions {
    displays: Vec<Display>,
    held: BTreeMap<u32, u64>,
    running: BTreeMap<u64, Arc<RemoteSession>>,
}

impl Sessions {
    fn new(displays: Vec<Display>) -> Self {
        Self {
            displays,
            held: BTreeMap::new(),
            running: BTreeMap::new(),
        }
    }

    /// Holds the first display there that no session holds for the session `id`, and gives it.
    fn take(&mut self, id: u64) -> Option<Display> {
        let free = self
            .displays
            .iter()
            .find(|display| !self.held.contains_key(&display.id))
            .copied()?;
        self.held.insert(free.id, id);
        Some(free)
    }
}

/// A session display, its size in points, and the session that holds it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "DisplayInfo"))]
#[non_exhaustive]
pub struct DisplayUse {
    /// The display's identifier, as `SenderConfig::displays` names it.
    pub id: u32,
    /// Its width in points.
    pub width: f64,
    /// Its height in points.
    pub height: f64,
    /// The session that holds it, also while that session's helper exits after the session ended.
    pub session: Option<u64>,
}

/// Whether macOS lets the sender capture the screen and keep the machine's own mouse and keyboard from the editors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Permissions {
    /// Screen Recording: without it no session sends a picture.
    pub screen_recording: bool,
    /// Accessibility: without it the Mac's own mouse and keyboard still reach the editors.
    pub accessibility: bool,
}

/// A viewer's token for one session, with the ICE servers the viewer connects through.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub(crate) struct Admission {
    pub token: String,
    pub ice_servers: Vec<IceServer>,
}

struct Inner {
    config: SenderConfig,
    app: Arc<dyn App>,
    /// The SHA-256 of the management key.
    management_key: [u8; 32],
    origins: Vec<HeaderValue>,
    tokens: Tokens,
    ice: Ice,
    sessions: Mutex<Sessions>,
    next_session: AtomicU64,
    /// Set by [`RemoteSender::close_all`]: a session that finishes starting afterwards ends at once.
    stopping: AtomicBool,
    /// The viewers' connections, which send their sessions until either ends.
    connections: Mutex<Vec<JoinHandle<()>>>,
}

/// The remote editor sender. Cloning it gives another handle on the same sender.
#[derive(Clone)]
pub struct RemoteSender {
    inner: Arc<Inner>,
}

/// The displays of `there` the configuration names; all of them when it names none.
fn chosen(there: &[Display], wanted: &[u32]) -> Vec<Display> {
    there
        .iter()
        .filter(|display| wanted.is_empty() || wanted.contains(&display.id))
        .copied()
        .collect()
}

impl RemoteSender {
    /// A sender on the session displays there now; at least one must be.
    ///
    /// # Errors
    ///
    /// Fails when the management key is empty, when the displays cannot be read, when no session display is
    /// there or none of those the configuration names, when a viewer origin is `*` or not a header value,
    /// or when the HTTP client for Cloudflare's TURN service cannot be made.
    pub fn new(config: SenderConfig, app: Arc<dyn App>) -> Result<Self, SenderError> {
        if config.management_key.is_empty() {
            return Err(SenderError::NoManagementKey);
        }
        let there = displays::session_displays().map_err(SenderError::Displays)?;
        let displays = chosen(&there, &config.displays);
        if displays.is_empty() {
            return Err(SenderError::NoDisplays);
        }
        let origins = viewer_origins(&config.viewer_origins)?;
        let ice = Ice::new(&config.ice)?;
        Ok(Self {
            inner: Arc::new(Inner {
                management_key: Sha256::digest(config.management_key.as_bytes()).into(),
                origins,
                tokens: Tokens::default(),
                ice,
                sessions: Mutex::new(Sessions::new(displays)),
                next_session: AtomicU64::new(1),
                stopping: AtomicBool::new(false),
                connections: Mutex::new(Vec::new()),
                config,
                app,
            }),
        })
    }

    /// What the sender was made with.
    pub fn config(&self) -> &SenderConfig {
        &self.inner.config
    }

    pub(crate) fn app(&self) -> &Arc<dyn App> {
        &self.inner.app
    }

    pub(crate) fn origins(&self) -> Vec<HeaderValue> {
        self.inner.origins.clone()
    }

    /// Whether `key` is the management key. Digests are compared, so the time the comparison takes says nothing of
    /// the key.
    pub(crate) fn admits(&self, key: &str) -> bool {
        <[u8; 32]>::from(Sha256::digest(key.as_bytes())) == self.inner.management_key
    }

    /// Watches the session displays until `stop` says to end: new sessions go to the ones there, and their modes are
    /// kept. Call it on the main thread, which it keeps running AppKit's run loop.
    ///
    /// # Errors
    ///
    /// Fails when it is not called on the main thread.
    pub fn watch_displays(&self, stop: impl Fn() -> bool) -> Result<(), SenderError> {
        let listed = locks::lock(&self.inner.sessions).displays.clone();
        let wanted = &self.inner.config.displays;
        displays::watch(
            &listed,
            |there| chosen(there, wanted),
            |used| locks::lock(&self.inner.sessions).displays = used.to_vec(),
            stop,
        )
        .map_err(SenderError::Displays)
    }

    /// The session displays there now, each with the session it holds.
    pub fn displays(&self) -> Vec<DisplayUse> {
        let sessions = locks::lock(&self.inner.sessions);
        sessions
            .displays
            .iter()
            .map(|display| DisplayUse {
                id: display.id,
                width: display.width,
                height: display.height,
                session: sessions.held.get(&display.id).copied(),
            })
            .collect()
    }

    /// Whether macOS gives the sender what its sessions need, found without asking for it.
    pub fn preflight(&self) -> Permissions {
        Permissions {
            screen_recording: permissions::screen_recording(),
            accessibility: permissions::accessibility(),
        }
    }

    /// The running session `id`, if there is one.
    pub fn session(&self, id: u64) -> Option<Arc<RemoteSession>> {
        locks::lock(&self.inner.sessions).running.get(&id).cloned()
    }

    /// The sessions running, by number.
    pub fn sessions(&self) -> Vec<Arc<RemoteSession>> {
        locks::lock(&self.inner.sessions)
            .running
            .values()
            .cloned()
            .collect()
    }

    /// Ends the session, for whatever `ending`, and frees its display once its helper has exited. The one way a
    /// session ends; the application is told. Whether the session was running.
    pub fn close(&self, id: u64, ending: &Ending) -> bool {
        let closed = locks::lock(&self.inner.sessions).running.remove(&id);
        match closed {
            Some(session) => {
                self.end(&session, ending);
                true
            }
            None => false,
        }
    }

    /// Ends a session no longer in the table, tells the application, and frees its display once its helper exited.
    fn end(&self, session: &RemoteSession, ending: &Ending) {
        let inner: Weak<Inner> = Arc::downgrade(&self.inner);
        let display = session.display;
        let id = session.id;
        session.end(ending, move || {
            if let Some(inner) = inner.upgrade() {
                let mut sessions = locks::lock(&inner.sessions);
                if sessions.held.get(&display) == Some(&id) {
                    sessions.held.remove(&display);
                }
            }
        });
        tracing::info!(session = id, reason = ?ending.reason(), "session closed");
        self.inner.app.ended(id, ending);
    }

    /// Ends every session, as when the sender stops: those still starting end as they finish. Waits a moment for the
    /// viewers' connections to tell their viewers the sender stopped and to close, so call it before the runtime
    /// stops.
    pub async fn close_all(&self) {
        self.inner.stopping.store(true, Ordering::Relaxed);
        let running: Vec<u64> = locks::lock(&self.inner.sessions)
            .running
            .keys()
            .copied()
            .collect();
        for id in running {
            self.close(id, &Ending::ServerStopped);
        }
        let connections = std::mem::take(&mut *locks::lock(&self.inner.connections));
        let deadline = tokio::time::Instant::now() + CONNECTIONS_CLOSING;
        for connection in connections {
            if tokio::time::timeout_at(deadline, connection).await.is_err() {
                break;
            }
        }
    }

    /// Ends every session whose helper's connection was lost, and every one no one did anything in for too long.
    fn close_ended(&self, now: Instant) {
        let ended: Vec<(u64, Ending)> = locks::lock(&self.inner.sessions)
            .running
            .values()
            .filter_map(|session| session.ending(now).map(|ending| (session.id, ending)))
            .collect();
        for (id, ending) in ended {
            self.close(id, &ending);
        }
    }

    /// Looks for ended and idle sessions every few seconds and ends them; it runs until dropped.
    pub async fn sweep(&self) {
        let mut tick = tokio::time::interval(IDLE_SWEEP);
        loop {
            tick.tick().await;
            self.close_ended(Instant::now());
        }
    }

    /// Whether a session may open with a chain of `slots` plugins and the stereo start `stereo_from`.
    ///
    /// # Errors
    ///
    /// Fails when the chain holds no plugin or more than the configuration allows, or when the stereo
    /// start names no slot of the chain.
    pub(crate) fn fits(&self, slots: usize, stereo_from: Option<usize>) -> Result<(), OpenError> {
        if !(1..=self.inner.config.most_plugins).contains(&slots) {
            return Err(OpenError::ChainSize);
        }
        if stereo_from.is_some_and(|slot| slot >= slots) {
            return Err(OpenError::NoSlot);
        }
        Ok(())
    }

    /// Opens a session on a free display: loads the chain, opens the editor of the first plugin that has one a viewer
    /// can see and plays the preview's first file through the chain, stopped. A plugin without an editor, with an Audio
    /// Unit v3 editor or with one that draws only in its own window is passed over, so the view's
    /// [`shown`](crate::View::shown) slot need not be 0. A chain a plugin refuses to be prepared with for that file
    /// opens without the preview, with what it refused in its view.
    ///
    /// # Errors
    ///
    /// Fails as [`RemoteSender::fits`] does, when no session display is there or every one holds a session,
    /// when no plugin of the chain has an editor a viewer can see, and when the session does not start otherwise
    /// or its start ends before it finishes.
    pub(crate) async fn open(
        &self,
        chain: Vec<Slot>,
        stereo_from: Option<usize>,
        preview: OpenedPreview,
    ) -> Result<Arc<RemoteSession>, OpenError> {
        self.fits(chain.len(), stereo_from)?;
        let config = &self.inner.config;
        let id = self.inner.next_session.fetch_add(1, Ordering::Relaxed);
        let display = {
            let mut sessions = locks::lock(&self.inner.sessions);
            match sessions.take(id) {
                Some(display) => display,
                None if sessions.displays.is_empty() => return Err(OpenError::NoDisplays),
                None => return Err(OpenError::NoRoom),
            }
        };
        let setup = Setup {
            id,
            helper: config.helper.clone(),
            host: config.host.clone(),
            timeouts: config.timeouts,
            display: display.id,
            tile_rect: Rect::new(0.0, 0.0, display.width, display.height),
            chain,
            stereo_from,
            preview,
            panel_folder: config.panel_folder.clone(),
            bit_rate: config.bit_rate,
            max_fps: config.max_fps,
            most_plugins: config.most_plugins,
            idle_limit: config.idle_limit,
            app: Arc::clone(&self.inner.app),
        };
        // Starting a session loads every plugin and can outlast the caller's wait. It runs apart from the caller, so
        // one that gives up still leaves the session registered on its display, where the idle sweep ends it, or the
        // display freed: never a display held by no session.
        let starting = self.clone();
        let opening = tokio::spawn(async move {
            let started = tokio::task::spawn_blocking(move || RemoteSession::start(setup)).await;
            let mut sessions = locks::lock(&starting.inner.sessions);
            match started {
                Ok(Ok(session)) if starting.inner.stopping.load(Ordering::Relaxed) => {
                    drop(sessions);
                    starting.end(&session, &Ending::ServerStopped);
                    Err(OpenError::Stopped)
                }
                Ok(Ok(session)) => {
                    sessions.running.insert(id, Arc::clone(&session));
                    Ok(session)
                }
                Ok(Err(error)) => {
                    sessions.held.remove(&display.id);
                    tracing::warn!(session = id, %error, "the session did not start");
                    Err(OpenError::Start(error))
                }
                Err(error) => {
                    sessions.held.remove(&display.id);
                    tracing::error!(session = id, %error, "{}", errors::START_STOPPED);
                    Err(OpenError::Stopped)
                }
            }
        });
        let session = match opening.await {
            Ok(opened) => opened?,
            Err(error) => {
                locks::lock(&self.inner.sessions).held.remove(&display.id);
                tracing::error!(session = id, %error, "{}", errors::START_STOPPED);
                return Err(OpenError::Stopped);
            }
        };
        tracing::info!(
            session = id,
            display = session.display,
            plugins = session.view().plugins.len(),
            "session opened"
        );
        Ok(session)
    }

    /// The ICE servers for one connection's two peers, from the configured provider.
    async fn ice_servers(&self) -> Result<Vec<IceServer>, SignalError> {
        self.inner.ice.ice_servers().await.map_err(SignalError::Ice)
    }

    /// A token for one viewer of the session, with the ICE servers the viewer connects through. The sender's side of
    /// the connection takes the same servers when the viewer offers with the token.
    ///
    /// # Errors
    ///
    /// Fails when no session has the ID, when the TURN service does not give ICE servers, or when the system gives no
    /// random bytes for the token.
    pub(crate) async fn issue_token(&self, id: u64) -> Result<Admission, SignalError> {
        if self.session(id).is_none() {
            return Err(SignalError::NoSession);
        }
        let ice_servers = self.ice_servers().await?;
        let token =
            self.inner
                .tokens
                .issue(id, self.inner.config.token_valid, ice_servers.clone())?;
        Ok(Admission { token, ice_servers })
    }

    /// Answers a viewer's offer, made with its candidates gathered, with an answer that holds this side's, and starts
    /// sending the session the token admits to.
    ///
    /// # Errors
    ///
    /// Fails when the token is not one this sender issued, still valid and not offered with before, when its session
    /// has ended, when `offer` is not an offer, or when the WebRTC connection cannot answer it. Any offer uses its
    /// token up.
    pub(crate) async fn answer(
        &self,
        token: &str,
        offer: &Description,
    ) -> Result<Description, SignalError> {
        let admitted = self.inner.tokens.take(token).ok_or(SignalError::BadToken)?;
        let session = self
            .session(admitted.session)
            .ok_or(SignalError::NoSession)?;
        if offer.kind != DescriptionKind::Offer {
            return Err(SignalError::NotOffer);
        }
        // Subscribed before the answer is made, which may take seconds, so a session that ends meanwhile still tells
        // the connection; one that ended before admits no viewer.
        let events = session.subscribe();
        if session.has_ended() {
            return Err(SignalError::NoSession);
        }
        let ice_servers = admitted.ice_servers;
        let address = match self.inner.config.bind {
            Some(address) => address,
            None => connection::local_ip().map_err(SignalError::Rtc)?,
        };
        let (answer, connection) = connection::answer(session, events, offer, ice_servers, address)
            .await
            .map_err(SignalError::Rtc)?;
        let mut connections = locks::lock(&self.inner.connections);
        connections.retain(|running| !running.is_finished());
        connections.push(connection);
        Ok(answer)
    }
}

/// The viewer origins as the header values the signaling endpoint answers with. `*` is not an origin: the
/// endpoint answers named origins only.
fn viewer_origins(origins: &[String]) -> Result<Vec<HeaderValue>, SenderError> {
    origins
        .iter()
        .map(|origin| {
            if origin == "*" {
                return Err(SenderError::ViewerOrigin(origin.clone()));
            }
            HeaderValue::from_str(origin).map_err(|_| SenderError::ViewerOrigin(origin.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(id: u32) -> Display {
        Display {
            id,
            width: 1920.0,
            height: 1080.0,
        }
    }

    #[test]
    fn a_session_takes_a_display_no_other_session_holds() {
        let mut sessions = Sessions::new(vec![display(2), display(3)]);

        assert_eq!(sessions.take(1), Some(display(2)));
        assert_eq!(sessions.take(2), Some(display(3)));
        assert_eq!(sessions.take(3), None);
    }

    #[test]
    fn a_display_put_in_after_the_start_takes_sessions_and_one_taken_out_takes_none() {
        let mut sessions = Sessions::new(vec![display(2)]);

        sessions.displays = vec![display(4)];

        assert_eq!(sessions.take(1), Some(display(4)));
        assert_eq!(sessions.take(2), None);
    }

    #[test]
    fn a_held_display_taken_out_and_put_back_stays_with_its_session() {
        let mut sessions = Sessions::new(vec![display(2), display(3)]);
        assert_eq!(sessions.take(1), Some(display(2)));

        sessions.displays = vec![display(3)];
        sessions.displays = vec![display(2), display(3)];

        assert_eq!(sessions.take(2), Some(display(3)));
        assert_eq!(sessions.take(3), None);
    }

    #[test]
    fn a_wildcard_is_no_viewer_origin() {
        assert!(viewer_origins(&["https://viewer.example".to_owned()]).is_ok());
        assert!(matches!(
            viewer_origins(&["*".to_owned()]),
            Err(SenderError::ViewerOrigin(origin)) if origin == "*"
        ));
    }

    #[test]
    fn only_the_displays_the_configuration_names_are_used() {
        let there = [display(2), display(3), display(4)];

        assert_eq!(chosen(&there, &[]), there.to_vec());
        assert_eq!(chosen(&there, &[4, 2]), vec![display(2), display(4)]);
    }
}
