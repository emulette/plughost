//! One plugin editor session: a remote chain of plugins, the editor of one of them in a region of its display, the
//! region's capture encoded to H.264, the preview the application supplies played through the chain, and the helper's
//! notices.
//! Everything a viewer gets goes out on one broadcast channel, so any number of viewers see the same session. The
//! chain lives on a thread of its own, which changes it and saves its states when asked; ending the session ends
//! that thread, and with it the helper, the capture and the preview, and tells every viewer's connection to close.
//!
//! A session ends after its idle limit without anything a person did: input to the editors and the preview's controls
//! from a viewer, and the management API's changes to the session. Playing on, looping included, does not count.

use std::any::Any;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use plughost::remote::{self, EditorId, Notice, Opened, PanelRequest, Rect, Region};
use plughost::{
    Chain, ChainCanceller, ChainLayout, ChainSlot, HelperMonitor, HostIdentity, PluginId,
    PluginRef, PluginState, SpawnOptions, Timeouts,
};
use plughost_capture::{Capture, CaptureError, CaptureOptions, Frame, StopReason};
use tokio::sync::broadcast;
use tokio::sync::oneshot;

use crate::app::{App, OpenedPreview, PanelAsk};
use crate::errors::{self, ChangeError, Refusal, SessionError};
use crate::locks;
use crate::preview::{Playback, PreviewAudio, SharedPlayback, Timing};
use crate::protocol::{self, Ending, FromViewer, Passed};
use crate::video::encoder::{Encoded, Encoder, Totals};
use crate::wire::{ChainTold, PanelTold, ToViewer, WarningCode};
use crate::worker::{self, Reply, Request, SavedChain, Worker};

/// How long the window server may take to list the editor's window for capture.
const LISTING: Duration = Duration::from_secs(5);
const LISTING_RETRY: Duration = Duration::from_millis(100);
/// How long the notices' thread waits for a notice before it looks again.
const NOTICE_WAIT: Duration = Duration::from_millis(500);
/// Messages a viewer may fall behind before it loses some and asks for a key frame.
const BACKLOG: usize = 512;
/// How long the chain's helper has, once its session ended, to exit before it is ended: longer than the chain's thread
/// takes to stop the preview and the capture and to shut the helper down. A change still running when the session
/// ended, which may take minutes, is cut short then.
const END_GRACE: Duration = Duration::from_secs(30);

/// What viewers receive.
#[derive(Clone)]
pub(crate) enum Out {
    /// A notice or a state change, as JSON for the `control` channel.
    Text(Arc<String>),
    Video(Arc<Encoded>),
    /// A preview block for the `audio` channel: its kind byte, then 16-bit interleaved stereo at 48 kHz.
    Audio(Arc<Vec<u8>>),
    /// The session ended; nothing follows.
    Ended,
}

/// The latest of each kind of state a viewer that joins needs before the next change.
#[derive(Default)]
struct Latest {
    windows: Option<ToViewer>,
    cursor: Option<ToViewer>,
    nested: Option<ToViewer>,
    menus: BTreeMap<u64, ToViewer>,
    panels: BTreeMap<u64, PanelTold>,
}

impl Latest {
    fn remember(&mut self, message: &ToViewer) {
        match message {
            ToViewer::Windows { .. } => self.windows = Some(message.clone()),
            ToViewer::Cursor { .. } => self.cursor = Some(message.clone()),
            ToViewer::Nested { .. } => self.nested = Some(message.clone()),
            ToViewer::MenuOpened { menu, .. } => {
                self.menus.insert(*menu, message.clone());
            }
            ToViewer::MenuClosed { menu } => {
                self.menus.remove(menu);
            }
            ToViewer::Panel { panel } => {
                self.panels.insert(panel.panel, panel.clone());
            }
            ToViewer::PanelFinished { panel } => {
                self.panels.remove(panel);
            }
            _ => {}
        }
    }
}

/// A plugin to load into a slot of a chain.
pub(crate) struct Slot {
    pub id: PluginId,
    pub plugin: PluginRef,
    /// Its vendor and name.
    pub title: String,
    /// The state it starts in; its own initial state without one.
    pub state: Option<PluginState>,
    /// Whether it starts off.
    pub bypass: bool,
}

/// A plugin of a session's chain.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Plugin {
    /// Its identifier, as the sender's plugin list gives it.
    pub id: PluginId,
    /// Its vendor and name.
    pub title: String,
    /// Whether it is off: the host bypass passes its input on.
    pub bypass: bool,
}

impl Plugin {
    pub(crate) fn of(slot: &Slot) -> Self {
        Self {
            id: slot.id.clone(),
            title: slot.title.clone(),
            bypass: slot.bypass,
        }
    }
}

/// A session's chain as it stands.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct View {
    /// The plugins, in slot order.
    pub plugins: Vec<Plugin>,
    /// The slot whose editor is shown. A session starts showing the first slot whose plugin has an editor that opens
    /// remotely, which need not be slot 0.
    pub shown: usize,
    /// The shown editor, which a viewer's input goes to.
    pub editor: EditorId,
    /// Whether no editor is shown: the shown slot's editor closed, as when the shown slot was removed or replaced,
    /// and no slot's editor opened in its place. `shown` is then the slot whose editor was to be shown and `editor`
    /// the editor that closed, which input does not reach, until a slot's editor is shown.
    pub no_editor: bool,
    /// Whether the preview runs.
    pub audio: bool,
    /// The slot whose plugin turns a mono chain stereo.
    pub stereo_from: Option<usize>,
    /// The layout the chain is prepared with for the preview; none while it is not prepared.
    pub layout: Option<ChainLayout>,
    /// What a plugin refused when the chain could not be prepared for the preview.
    pub refused: Option<Refusal>,
}

impl View {
    /// The chain as viewers are told it.
    fn told(&self) -> ChainTold {
        ChainTold {
            plugins: self
                .plugins
                .iter()
                .map(|plugin| plugin.title.clone())
                .collect(),
            bypass: self.plugins.iter().map(|plugin| plugin.bypass).collect(),
            stereo_from: self.stereo_from,
            shown: self.shown,
            editor: self.editor.0,
            no_editor: self.no_editor,
            audio: self.audio,
        }
    }

    /// The `chain` message that tells viewers the chain or the shown editor changed.
    pub(crate) fn message(&self) -> ToViewer {
        ToViewer::Chain { chain: self.told() }
    }
}

/// A running plugin editor session, which any number of viewers may join. [`RemoteSender::close`] ends it.
///
/// [`RemoteSender::close`]: crate::RemoteSender::close
pub struct RemoteSession {
    /// The session's number, which the management API and the viewers' tokens name it by.
    pub id: u64,
    /// The session display the session's region is in.
    pub display: u32,
    /// When it started.
    pub started: Instant,
    view: Arc<Mutex<View>>,
    /// What the preview plays and how.
    playback: SharedPlayback,
    /// What the application keeps about the session's preview.
    app_state: Box<dyn Any + Send + Sync>,
    app: Arc<dyn App>,
    idle_limit: Duration,
    /// The region, in points from the display's top-left corner. It grows when a window lies outside it or a larger
    /// editor is shown.
    region: Arc<Mutex<Rect>>,
    sender: remote::Sender,
    out: broadcast::Sender<Out>,
    /// The last input applied, which frames encoded after it carry.
    input: Arc<AtomicU64>,
    /// When a viewer last gave input, or the session started.
    last_input: Mutex<Instant>,
    video: Arc<Mutex<Video<Encoder>>>,
    latest: Arc<Mutex<Latest>>,
    /// Why the helper's connection was lost, once it was; the sender then ends the session.
    failure: Arc<Mutex<Option<String>>>,
    /// What the chain's thread takes its requests from; taken when the session ends, which ends the thread.
    requests: Mutex<Option<mpsc::Sender<Request>>>,
    /// Watches the chain's helper exit; taken when the session ends.
    helper: Mutex<Option<HelperMonitor>>,
    /// Ends the chain's helper when it does not exit in time.
    canceller: ChainCanceller,
    /// Set once the session has ended, before its viewers are told.
    ended: AtomicBool,
}

/// What a session needs from the sender.
pub(crate) struct Setup {
    pub id: u64,
    pub helper: PathBuf,
    pub host: HostIdentity,
    pub timeouts: Timeouts,
    pub display: u32,
    /// The whole display, in points from its top-left corner.
    pub tile_rect: Rect,
    pub chain: Vec<Slot>,
    pub stereo_from: Option<usize>,
    pub preview: OpenedPreview,
    pub panel_folder: PathBuf,
    pub bit_rate: i32,
    pub max_fps: f64,
    pub most_plugins: usize,
    pub idle_limit: Duration,
    pub app: Arc<dyn App>,
}

pub(crate) fn send_text(out: &broadcast::Sender<Out>, message: &ToViewer) {
    // No viewer is connected when the send fails; one that joins gets the state it needs from `welcome`.
    let _ = out.send(Out::Text(Arc::new(message.to_text())));
}

/// Logs what went wrong in a session that runs on and warns its viewers of it.
pub(crate) fn warn(out: &broadcast::Sender<Out>, code: WarningCode, detail: &str) {
    tracing::warn!(?code, "{detail}");
    send_text(out, &protocol::warning(code, detail));
}

/// Whether a session whose viewers last gave input at `last_input` has been idle `limit` or longer at `now`.
fn is_idle(last_input: Instant, now: Instant, limit: Duration) -> bool {
    now.saturating_duration_since(last_input) >= limit
}

/// How a session ends at `now`: a lost helper connection ends it whatever its viewers did, else being idle `limit`.
fn ending(
    failure: Option<String>,
    last_input: Instant,
    now: Instant,
    limit: Duration,
) -> Option<Ending> {
    match failure {
        Some(error) => Some(Ending::SessionFailed(error)),
        None => is_idle(last_input, now, limit).then_some(Ending::Idle),
    }
}

/// Passes the helper's notices on to the viewers until the remote session ends, then keeps why it ended in `failure`
/// for the sender, which ends the session.
fn pass_notices(
    mut remote: remote::Session,
    out: &broadcast::Sender<Out>,
    latest: &Mutex<Latest>,
    grow: &AtomicBool,
    place: impl Fn(&PanelRequest) -> Option<PathBuf>,
    failure: &Mutex<Option<String>>,
) {
    let sender = remote.sender();
    loop {
        match remote.recv(NOTICE_WAIT) {
            Ok(Some(notice)) => {
                if let Notice::Windows { windows, .. } = &notice
                    && windows.iter().any(|window| window.outside)
                {
                    grow.store(true, Ordering::Relaxed);
                }
                match protocol::notice(&notice, &place) {
                    Some(Passed::Told(message)) => {
                        locks::lock(latest).remember(&message);
                        send_text(out, &message);
                    }
                    Some(Passed::Answered(command)) => {
                        if let Err(error) = sender.send(command) {
                            tracing::warn!(%error, "{}", errors::NOT_ANSWERED);
                        }
                    }
                    None => {}
                }
            }
            Ok(None) => {}
            Err(error) => {
                *locks::lock(failure) = Some(error.to_string());
                return;
            }
        }
    }
}

/// Starts capturing the region, trying again while the window server has not listed the editor's window yet.
fn start_capture(
    region: &Region,
    helper_process: u32,
    max_fps: f64,
    on_frame: impl Fn(Frame) + Send + Sync + 'static,
    on_stop: impl Fn(StopReason) + Send + Sync + 'static,
) -> Result<Capture, SessionError> {
    let mut options = CaptureOptions::default();
    options.max_fps = max_fps;
    let on_frame = Arc::new(on_frame);
    let on_stop = Arc::new(on_stop);
    let started = Instant::now();
    loop {
        let on_frame = Arc::clone(&on_frame);
        let on_stop = Arc::clone(&on_stop);
        let capture = Capture::start(
            region,
            helper_process,
            &options,
            move |frame| on_frame(frame),
            move |reason| on_stop(reason),
        );
        match capture {
            Ok(capture) => return Ok(capture),
            Err(CaptureError::NoHelper) if started.elapsed() < LISTING => {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the window server lists the helper when it does; nothing signals it"
                )]
                thread::sleep(LISTING_RETRY);
            }
            Err(CaptureError::NoHelper) => return Err(SessionError::NotListed),
            Err(error) => return Err(SessionError::Capture(error)),
        }
    }
}

/// Opens, with `open`, the editor of the first of the chain's `slots` plugins that has one a viewer can see, as
/// [`worker::first_editor`] picks it, and returns that slot and its editor.
///
/// # Errors
///
/// Fails with [`SessionError::NoEditor`] when no plugin has such an editor, and with [`SessionError::Plugin`] when the
/// helper or a plugin fails otherwise.
fn first_editor(
    slots: usize,
    open: impl FnMut(usize) -> Result<Opened, plughost::Error>,
) -> Result<(usize, Opened), SessionError> {
    worker::first_editor(0..slots, open)?.ok_or(SessionError::NoEditor)
}

/// The size of the frames a video encoder takes.
trait FrameEncoder {
    fn width(&self) -> usize;
    fn height(&self) -> usize;
}

impl FrameEncoder for Encoder {
    fn width(&self) -> usize {
        Encoder::width(self)
    }

    fn height(&self) -> usize {
        Encoder::height(self)
    }
}

/// Why the last encoder was not made, and the frame size it was for.
struct NotMade {
    width: usize,
    height: usize,
    detail: String,
}

/// A session's video: the encoder for the capture's frames, and why the last one was not made. An encoder that cannot
/// be made at a size, as when the machine's hardware encoding sessions run out, is not tried again for each frame of
/// that size: that would take as long and warn the viewers with every frame.
struct Video<E> {
    encoder: Option<E>,
    /// Why the last encoder was not made; cleared once one is made, or the one there is fits the frames again.
    not_made: Option<NotMade>,
    /// A viewer asked for a key frame since the last encoder was not made, so the next frame tries again at any size.
    retry: bool,
}

impl<E: FrameEncoder> Video<E> {
    fn new() -> Self {
        Self {
            encoder: None,
            not_made: None,
            retry: false,
        }
    }

    /// The encoder for a frame of `width` by `height` pixels, made by `make` when the one there is is for another
    /// size or there is none. When `make` fails, `warn` takes why, and frames of that size go unencoded without trying
    /// again until a viewer asks for a key frame; a frame of another size tries again at once.
    fn encoder_for<M: std::fmt::Display>(
        &mut self,
        width: usize,
        height: usize,
        make: impl FnOnce() -> Result<E, M>,
        warn: impl FnOnce(&str),
    ) -> Option<&E> {
        let fits = |encoder: &E| encoder.width() == width && encoder.height() == height;
        if self.encoder.as_ref().is_some_and(fits) {
            // Frames of a size another encoder was refused for are gone: the video plays again.
            self.not_made = None;
            self.retry = false;
            return self.encoder.as_ref();
        }
        let refused = self
            .not_made
            .as_ref()
            .is_some_and(|not_made| not_made.width == width && not_made.height == height);
        if refused && !self.retry {
            return None;
        }
        self.retry = false;
        match make() {
            Ok(made) => {
                self.not_made = None;
                self.encoder = Some(made);
                self.encoder.as_ref()
            }
            Err(error) => {
                let detail = error.to_string();
                warn(&detail);
                self.not_made = Some(NotMade {
                    width,
                    height,
                    detail,
                });
                None
            }
        }
    }

    /// Notes a viewer's request for a key frame, which tries again to make an encoder that was not made, and returns
    /// the encoder there is to encode one.
    fn key_frame(&mut self) -> Option<&E> {
        if self.not_made.is_some() {
            self.retry = true;
        }
        self.encoder.as_ref()
    }

    /// The warning that tells a viewer that joins why the last encoder was not made, until one is.
    fn warning(&self) -> Option<ToViewer> {
        self.not_made
            .as_ref()
            .map(|not_made| protocol::warning(WarningCode::VideoNotStarted, &not_made.detail))
    }
}

impl RemoteSession {
    /// Starts the session; blocks while the chain loads and the editor of its first plugin that has one opens, as
    /// [`first_editor`] picks it.
    ///
    /// # Errors
    ///
    /// Fails when the helper or a plugin refuses the chain or its region, when no plugin's editor opens
    /// remotely, when the helper or a plugin fails opening one, when the capture does not start or the
    /// window server does not list the editor's window in time, when the panel folder cannot be made, or
    /// when a thread does not start.
    pub(crate) fn start(setup: Setup) -> Result<Arc<Self>, SessionError> {
        let mut options = SpawnOptions::new(setup.host.clone(), setup.timeouts);
        options.remote = true;
        let slots: Vec<ChainSlot> = setup.chain.iter().map(worker::chain_slot).collect();
        let mut chain = Chain::spawn(&setup.helper, &slots, &options)?;
        let tile = Region::new(setup.display, setup.tile_rect);
        chain.set_remote_region(tile)?;
        let (shown, opened) =
            first_editor(setup.chain.len(), |slot| chain.open_remote_editor(slot))?;
        let rect = worker::editor_region(setup.tile_rect, opened.width, opened.height);
        let region = Region::new(setup.display, rect);
        chain.set_remote_region(region)?;

        let (out, _) = broadcast::channel(BACKLOG);
        let view = Arc::new(Mutex::new(View {
            plugins: setup.chain.iter().map(Plugin::of).collect(),
            shown,
            editor: opened.editor,
            no_editor: false,
            audio: false,
            stereo_from: setup.stereo_from,
            layout: None,
            refused: None,
        }));
        let OpenedPreview {
            audio,
            files,
            state: app_state,
        } = setup.preview;
        let playback: SharedPlayback =
            Arc::new(Mutex::new(Playback::new(Arc::new(audio), 0, files)));
        let timing = Arc::new(Timing::default());
        let (preview, prepared) = match worker::start_preview(
            &mut chain, &view, &playback, &timing, &out,
        ) {
            Ok((preview, prepared)) => (Some(preview), Some(prepared)),
            Err(error) => {
                // The session opens without the preview, so the chain can be changed until a plugin takes it.
                tracing::warn!(session = setup.id, %error, "{}", errors::SESSION_WITHOUT_PREVIEW);
                let mut view = locks::lock(&view);
                if let ChangeError::Layout(refusal, _) = &error {
                    view.refused = Some(*refusal);
                }
                (None, None)
            }
        };
        {
            let mut view = locks::lock(&view);
            view.audio = preview.is_some();
            view.layout = prepared.as_ref().map(|(_, layout)| layout.clone());
        }

        let remote = chain.remote_session()?;
        let sender = remote.sender();
        let latest = Arc::new(Mutex::new(Latest::default()));
        // Set when a window lies outside the region; the chain's thread grows it to the tile.
        let grow = Arc::new(AtomicBool::new(false));
        let failure = Arc::new(Mutex::new(None));
        std::fs::create_dir_all(&setup.panel_folder).map_err(SessionError::PanelFolder)?;
        {
            let out = out.clone();
            let latest = Arc::clone(&latest);
            let grow = Arc::clone(&grow);
            let failure = Arc::clone(&failure);
            let panel_folder = setup.panel_folder.clone();
            let app = Arc::clone(&setup.app);
            let session = setup.id;
            let place = move |request: &PanelRequest| {
                app.panel_folder(&PanelAsk::new(session, request, &panel_folder))
            };
            thread::Builder::new()
                .name(format!("notices-{}", setup.id))
                .spawn(move || pass_notices(remote, &out, &latest, &grow, place, &failure))
                .map_err(SessionError::Thread)?;
        }

        let input = Arc::new(AtomicU64::new(0));
        let video: Arc<Mutex<Video<Encoder>>> = Arc::new(Mutex::new(Video::new()));
        let bit_rate = setup.bit_rate;
        let on_frame = {
            let video = Arc::clone(&video);
            let input = Arc::clone(&input);
            let out = out.clone();
            move |frame: Frame| {
                let mut video = locks::lock(&video);
                let (width, height) = (frame.width(), frame.height());
                let make = || {
                    let sink = out.clone();
                    Encoder::try_new(
                        width,
                        height,
                        bit_rate,
                        Box::new(move |encoded| {
                            // No viewer is connected when the send fails.
                            let _ = sink.send(Out::Video(Arc::new(encoded)));
                        }),
                    )
                };
                let warned = |detail: &str| warn(&out, WarningCode::VideoNotStarted, detail);
                if let Some(encoder) = video.encoder_for(width, height, make, warned) {
                    encoder.encode(&frame, input.load(Ordering::Relaxed));
                }
            }
        };
        let on_stop = {
            let out = out.clone();
            move |reason: StopReason| {
                send_text(&out, &protocol::stopped(&reason.to_string()));
            }
        };
        let capture = start_capture(
            &region,
            chain.helper_monitor().process_id(),
            setup.max_fps,
            on_frame,
            on_stop,
        )?;

        let shared_region = Arc::new(Mutex::new(rect));
        let (requests, served) = mpsc::channel::<Request>();
        let helper = chain.helper_monitor();
        let canceller = chain.canceller();
        let started = Instant::now();
        let session = Arc::new(Self {
            id: setup.id,
            display: setup.display,
            started,
            view: Arc::clone(&view),
            playback: Arc::clone(&playback),
            app_state,
            app: setup.app,
            idle_limit: setup.idle_limit,
            region: Arc::clone(&shared_region),
            sender,
            out: out.clone(),
            input,
            last_input: Mutex::new(started),
            video,
            latest,
            failure,
            requests: Mutex::new(Some(requests)),
            helper: Mutex::new(Some(helper)),
            canceller,
            ended: AtomicBool::new(false),
        });
        let worker = Worker {
            session: setup.id,
            chain,
            capture,
            preview,
            playback,
            timing,
            out,
            region: shared_region,
            tile,
            view,
            references: setup.chain.iter().map(|slot| slot.plugin.clone()).collect(),
            prepared,
            reset_failed: false,
            grow,
            most_plugins: setup.most_plugins,
        };
        thread::Builder::new()
            .name(format!("chain-{}", setup.id))
            .spawn(move || worker.run(&served))
            .map_err(SessionError::Thread)?;
        Ok(session)
    }

    /// Ends the session: the helper, the capture and the preview stop, and every viewer's connection closes. Viewers
    /// still connected hold the session until their connections have closed. `exited` runs once the helper has
    /// exited, or was ended for not exiting in time.
    pub(crate) fn end(&self, ending: &Ending, exited: impl FnOnce() + Send + 'static) {
        self.ended.store(true, Ordering::Release);
        locks::lock(&self.requests).take();
        match locks::lock(&self.helper).take() {
            Some(helper) => {
                let canceller = self.canceller.clone();
                let id = self.id;
                let exited = Arc::new(Mutex::new(Some(exited)));
                let watching = Arc::clone(&exited);
                let watched = thread::Builder::new()
                    .name(format!("chain-{id}-end"))
                    .spawn(move || {
                        if helper.wait_for_exit(END_GRACE).is_none() {
                            tracing::warn!(session = id, "{}", errors::HELPER_NOT_EXITED);
                            canceller.cancel();
                        }
                        if let Some(exited) = locks::lock(&watching).take() {
                            exited();
                        }
                    });
                if let Err(error) = watched {
                    tracing::warn!(session = id, %error, "{}", errors::NO_END_THREAD);
                    if let Some(exited) = locks::lock(&exited).take() {
                        exited();
                    }
                }
            }
            None => exited(),
        }
        send_text(&self.out, &protocol::ended(ending));
        // No viewer is connected when the send fails.
        let _ = self.out.send(Out::Ended);
    }

    /// Whether the session has ended.
    pub(crate) fn has_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// How the session is to end at `now`, if it is: with its helper's lost connection, or idle.
    pub(crate) fn ending(&self, now: Instant) -> Option<Ending> {
        ending(
            locks::lock(&self.failure).clone(),
            *locks::lock(&self.last_input),
            now,
            self.idle_limit,
        )
    }

    /// What the application kept about the session's preview when it opened, as the type it kept.
    pub fn app_state<T: 'static>(&self) -> Option<&T> {
        self.app_state.downcast_ref()
    }

    /// Counts something a person did, which keeps the session from ending as idle.
    pub fn touch(&self) {
        *locks::lock(&self.last_input) = Instant::now();
    }

    /// How long of the idle limit is left now.
    fn idle_left(&self) -> Duration {
        let idle = Instant::now().saturating_duration_since(*locks::lock(&self.last_input));
        self.idle_limit.saturating_sub(idle)
    }

    /// The chain as it stands.
    pub fn view(&self) -> View {
        locks::lock(&self.view).clone()
    }

    /// Asks the chain's thread for something and waits for its answer.
    async fn ask<T>(&self, request: impl FnOnce(Reply<T>) -> Request) -> Result<T, ChangeError> {
        let (reply, answer) = oneshot::channel();
        {
            let requests = locks::lock(&self.requests);
            let requests = requests.as_ref().ok_or(ChangeError::Ended)?;
            requests
                .send(request(reply))
                .map_err(|_| ChangeError::Ended)?;
        }
        answer.await.map_err(|_| ChangeError::Ended)?
    }

    /// Loads `plugin` into a new slot at `slot` and shows its editor.
    ///
    /// # Errors
    ///
    /// Fails with [`ChangeError::Ended`] when the session has ended, [`ChangeError::Full`] when the chain holds
    /// as many plugins as it may, [`ChangeError::Layout`] when a plugin refuses the layout the chain
    /// then needs (the change is undone), and [`ChangeError::Plugin`] when the helper or a plugin
    /// fails, a slot past the chain's end included.
    pub(crate) async fn insert(&self, slot: usize, plugin: Slot) -> Result<View, ChangeError> {
        self.touch();
        self.ask(|reply| Request::Insert {
            slot,
            plugin,
            reply,
        })
        .await
    }

    /// Loads `plugin` in place of the slot's plugin and shows its editor.
    ///
    /// # Errors
    ///
    /// Fails with [`ChangeError::Ended`] when the session has ended, [`ChangeError::NoSlot`] for a slot the chain
    /// does not have, [`ChangeError::Layout`] when a plugin refuses the layout the chain then needs
    /// (the change is undone), and [`ChangeError::Plugin`] when the helper or a plugin fails.
    pub(crate) async fn replace(&self, slot: usize, plugin: Slot) -> Result<View, ChangeError> {
        self.touch();
        self.ask(|reply| Request::Replace {
            slot,
            plugin,
            reply,
        })
        .await
    }

    /// Removes the slot and its plugin; the last one stays.
    ///
    /// # Errors
    ///
    /// Fails with [`ChangeError::Ended`] when the session has ended, [`ChangeError::NoSlot`] for a slot the chain
    /// does not have, [`ChangeError::Layout`] when a plugin refuses the layout the chain then needs
    /// (the change is undone), and [`ChangeError::Plugin`] when the helper or a plugin fails.
    pub(crate) async fn remove(&self, slot: usize) -> Result<View, ChangeError> {
        self.touch();
        self.ask(|reply| Request::Remove { slot, reply }).await
    }

    /// Moves the slot's plugin to `to`.
    ///
    /// # Errors
    ///
    /// Fails with [`ChangeError::Ended`] when the session has ended, [`ChangeError::NoSlot`] for a slot the chain
    /// does not have, [`ChangeError::Layout`] when a plugin refuses the layout the chain then needs
    /// (the change is undone), and [`ChangeError::Plugin`] when the helper or a plugin fails.
    pub(crate) async fn move_slot(&self, from: usize, to: usize) -> Result<View, ChangeError> {
        self.touch();
        self.ask(|reply| Request::Move { from, to, reply }).await
    }

    /// Shows the editor of the slot's plugin in place of the one shown.
    ///
    /// # Errors
    ///
    /// Fails with [`ChangeError::Ended`] when the session has ended, and [`ChangeError::Plugin`] when
    /// the helper does not show the editor, for a slot the chain does not have too.
    pub(crate) async fn show(&self, slot: usize) -> Result<View, ChangeError> {
        self.touch();
        self.ask(|reply| Request::Show { slot, reply }).await
    }

    /// Makes the slot the stereo start, or leaves the chain without one.
    ///
    /// # Errors
    ///
    /// Fails with [`ChangeError::Ended`] when the session has ended, [`ChangeError::NoSlot`] for a slot the chain
    /// does not have, [`ChangeError::Layout`] when a plugin refuses the layout the chain then needs
    /// (the change is undone), and [`ChangeError::Plugin`] when the helper or a plugin fails.
    pub(crate) async fn stereo_from(&self, slot: Option<usize>) -> Result<View, ChangeError> {
        self.touch();
        self.ask(|reply| Request::StereoFrom { slot, reply }).await
    }

    /// Turns the slot's plugin off or on.
    ///
    /// # Errors
    ///
    /// Fails with [`ChangeError::Ended`] when the session has ended, [`ChangeError::NoSlot`] for a slot the chain
    /// does not have, and [`ChangeError::Plugin`] when the helper or the plugin fails.
    pub(crate) async fn bypass(&self, slot: usize, bypass: bool) -> Result<View, ChangeError> {
        self.touch();
        self.ask(|reply| Request::Bypass {
            slot,
            bypass,
            reply,
        })
        .await
    }

    /// Plays `audio`, the file `index` of `files` the preview may play, from its start.
    ///
    /// # Errors
    ///
    /// Fails with [`ChangeError::Ended`] when the session has ended, [`ChangeError::Channels`] for audio of other
    /// than one or two channels, [`ChangeError::Layout`] when a plugin refuses the layout the audio
    /// needs (the file playing before plays on), [`ChangeError::Thread`] when the preview thread does
    /// not start, and [`ChangeError::Plugin`] when the helper or a plugin fails.
    pub async fn listen(
        &self,
        audio: PreviewAudio,
        index: usize,
        files: usize,
    ) -> Result<View, ChangeError> {
        let view = self
            .ask(|reply| Request::Listen {
                audio: Arc::new(audio),
                index,
                files,
                reply,
            })
            .await?;
        self.tell_transport();
        Ok(view)
    }

    /// Notes that the file playing is now the file `index` of `files` the preview may play; it plays on.
    pub fn moved(&self, index: usize, files: usize) {
        locks::lock(&self.playback).moved(index, files);
        self.tell_transport();
    }

    /// Applies a viewer's control of the preview and tells every viewer where it then stands.
    fn transport(&self, control: impl FnOnce(&mut Playback)) {
        self.touch();
        control(&mut locks::lock(&self.playback));
        self.tell_transport();
    }

    /// Tells the viewers where the preview stands.
    fn tell_transport(&self) {
        let message = locks::lock(&self.playback).message();
        send_text(&self.out, &message);
    }

    /// Every slot's state, in slot order, with the editors' edits in them, and the stereo start, as the chain stood
    /// when it was saved.
    ///
    /// # Errors
    ///
    /// Fails with [`ChangeError::Ended`] when the session has ended, and with [`ChangeError::Plugin`] when a
    /// plugin does not give its state.
    pub(crate) async fn save(&self) -> Result<SavedChain, ChangeError> {
        self.touch();
        self.ask(|reply| Request::Save { reply }).await
    }

    /// What every viewer of the session receives from now on.
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Out> {
        self.out.subscribe()
    }

    /// The region, in points from the display's top-left corner.
    pub fn region(&self) -> Rect {
        *locks::lock(&self.region)
    }

    /// What a viewer gets when it joins, or again when it fell behind and lost messages: the session, then the
    /// current state. The `hello` tells the viewer the state that follows replaces what it holds.
    pub(crate) fn welcome(&self) -> Vec<ToViewer> {
        let region = self.region();
        let (scale, video) = {
            let video = locks::lock(&self.video);
            let scale = video
                .encoder
                .as_ref()
                .map_or(1.0, |encoder| encoder.width() as f64 / region.width);
            (scale, video.warning())
        };
        let mut messages = vec![
            hello(
                self.id,
                &self.view(),
                region,
                scale,
                self.idle_limit,
                self.idle_left(),
            ),
            locks::lock(&self.playback).message(),
        ];
        let latest = locks::lock(&self.latest);
        messages.extend(latest.windows.clone());
        messages.extend(latest.cursor.clone());
        messages.extend(latest.nested.clone());
        messages.extend(latest.menus.values().cloned());
        messages.extend(
            latest
                .panels
                .values()
                .cloned()
                .map(|panel| ToViewer::Panel { panel }),
        );
        // The capture starts before any viewer joins, so the viewers told when the encoder was not made may be none.
        messages.extend(video);
        messages
    }

    /// The waiting panel `panel` as the viewers were told it, or none when no such panel waits.
    fn waiting_panel(&self, panel: u64) -> Option<PanelTold> {
        locks::lock(&self.latest).panels.get(&panel).cloned()
    }

    /// Applies a viewer's `control` message to the session. A ping returns the pong to answer it with. Anything but
    /// a ping or a request for a key frame is something a person did, which keeps the session from ending as idle.
    pub(crate) fn apply(self: &Arc<Self>, text: &str) -> Option<String> {
        let message: FromViewer = serde_json::from_str(text).ok()?;
        match message {
            FromViewer::Ping { c } => {
                let idle_left_ms = millis(self.idle_left());
                return Some(ToViewer::Pong { c, idle_left_ms }.to_text());
            }
            FromViewer::KeyFrame => self.key_frame(),
            FromViewer::File { index } => {
                self.touch();
                let session = Arc::clone(self);
                tokio::spawn(async move {
                    let app = Arc::clone(&session.app);
                    let out = session.out.clone();
                    if let Err(error) = app.choose_file(session, index).await {
                        warn(&out, WarningCode::FileNotLoaded, &error);
                    }
                });
            }
            FromViewer::Play => self.transport(Playback::play),
            FromViewer::Stop => self.transport(Playback::stop),
            FromViewer::Seek { position } => self.transport(|playback| playback.seek(position)),
            FromViewer::Loop { on } => self.transport(|playback| playback.set_loop(on)),
            FromViewer::Bypass { on } => self.transport(|playback| playback.set_bypass(on)),
            message => {
                self.touch();
                let seq = message.seq();
                let editor = locks::lock(&self.view).editor;
                let command = message.command(editor, |panel| self.waiting_panel(panel))?;
                if let Some(seq) = seq {
                    self.input.store(seq, Ordering::Relaxed);
                }
                if let Err(error) = self.sender.send(command) {
                    tracing::debug!(session = self.id, %error, "{}", errors::INPUT_NOT_TAKEN);
                }
            }
        }
        None
    }

    /// Encodes the picture again as a key frame, for a viewer that has just joined or lost frames. While the last
    /// encoder was not made, the next frame tries to make one again, whatever its size.
    pub(crate) fn key_frame(&self) {
        if let Some(encoder) = locks::lock(&self.video).key_frame() {
            encoder.key_frame();
        }
    }

    /// The encoder's totals, as the `stats` message viewers show.
    pub(crate) fn stats(&self) -> ToViewer {
        let totals: Totals = locks::lock(&self.video)
            .encoder
            .as_ref()
            .map(Encoder::totals)
            .unwrap_or_default();
        stats(&totals, self.started.elapsed())
    }
}

/// The `hello` a joining viewer gets first: the session, its chain, its region, how many encoded pixels a region point
/// takes, how long the session lives without anything a person did, and how long of that is left now.
fn hello(
    session: u64,
    view: &View,
    region: Rect,
    scale: f64,
    idle_limit: Duration,
    idle_left: Duration,
) -> ToViewer {
    ToViewer::Hello {
        protocol: crate::wire::PROTOCOL,
        session,
        chain: view.told(),
        width: region.width,
        height: region.height,
        scale,
        idle_limit_ms: millis(idle_limit),
        idle_left_ms: millis(idle_left),
    }
}

/// `duration` in whole milliseconds, as the messages to viewers tell durations.
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// The `stats` message: the encoder's totals and how long the session has run.
fn stats(totals: &Totals, uptime: Duration) -> ToViewer {
    ToViewer::Stats {
        frames: totals.frames,
        bytes: totals.bytes,
        dropped: totals.dropped,
        encode_micros: totals.encode_micros,
        uptime: uptime.as_secs_f64(),
    }
}

#[cfg(test)]
mod tests {
    use plughost::FailureKind;
    use serde_json::json;

    use super::*;
    use crate::contract;

    const LIMIT: Duration = Duration::from_secs(300);

    #[test]
    fn a_session_is_idle_once_its_limit_passes_without_input() {
        let last_input = Instant::now();

        assert!(!is_idle(
            last_input,
            last_input + Duration::from_secs(299),
            LIMIT
        ));
        assert!(is_idle(last_input, last_input + LIMIT, LIMIT));
    }

    #[test]
    fn a_session_whose_helper_hung_up_ends_as_failed_before_it_is_idle() {
        let last_input = Instant::now();

        assert_eq!(ending(None, last_input, last_input, LIMIT), None);
        assert_eq!(
            ending(
                Some("the helper hung up".to_owned()),
                last_input,
                last_input,
                LIMIT
            ),
            Some(Ending::SessionFailed("the helper hung up".to_owned()))
        );
        assert_eq!(
            ending(None, last_input, last_input + LIMIT, LIMIT),
            Some(Ending::Idle)
        );
    }

    fn view() -> View {
        View {
            plugins: vec![Plugin {
                id: serde_json::from_value(
                    json!({ "format": "vst3", "class_id": "0123456789ABCDEF0123456789ABCDEF" }),
                )
                .expect("a plugin ID"),
                title: "FabFilter Pro-Q 4".to_owned(),
                bypass: false,
            }],
            shown: 0,
            editor: EditorId(7),
            no_editor: false,
            audio: true,
            stereo_from: None,
            layout: None,
            refused: None,
        }
    }

    #[test]
    fn the_chain_message_is_a_server_message_of_the_contract() {
        contract::assert_matches(
            &contract::viewer("serverMessage"),
            &contract::json(&view().message()),
        );
    }

    #[test]
    fn the_hello_message_is_a_server_message_of_the_contract() {
        let told = contract::json(&hello(
            3,
            &view(),
            Rect::new(0.0, 0.0, 1280.0, 720.0),
            2.0,
            LIMIT,
            Duration::from_secs(60),
        ));

        contract::assert_matches(&contract::viewer("serverMessage"), &told);
        assert_eq!(told["protocol"], json!(crate::wire::PROTOCOL));
        assert_eq!(told["session"], json!(3));
        assert_eq!(told["scale"], json!(2.0));
        assert_eq!(told["idleLimitMs"], json!(300_000));
        assert_eq!(told["idleLeftMs"], json!(60_000));
    }

    fn failed(kind: FailureKind) -> plughost::Error {
        plughost::Error::Operation {
            slot: None,
            failure: plughost::Failure::new(kind, "refused"),
        }
    }

    fn opened(editor: u64) -> Opened {
        Opened::new(EditorId(editor), 400.0, 300.0)
    }

    #[test]
    fn a_session_starts_on_the_first_slot_whose_editor_opens() {
        let mut asked = Vec::new();

        let first = first_editor(3, |slot| {
            asked.push(slot);
            match slot {
                0 => Err(failed(FailureKind::Unsupported)),
                _ => Ok(opened(4)),
            }
        });

        assert!(matches!(first, Ok((1, first)) if first.editor == EditorId(4)));
        assert_eq!(asked, [0, 1]);
    }

    #[test]
    fn a_session_whose_plugins_have_no_editor_that_opens_does_not_start() {
        let first = first_editor(2, |_| Err(failed(FailureKind::Unsupported)));

        assert!(matches!(first, Err(SessionError::NoEditor)));
    }

    #[test]
    fn an_editor_that_fails_otherwise_fails_the_start() {
        let mut asked = Vec::new();

        let first = first_editor(2, |slot| {
            asked.push(slot);
            Err(failed(FailureKind::Load))
        });

        assert!(matches!(first, Err(SessionError::Plugin(_))));
        assert_eq!(asked, [0]);
    }

    /// An encoder that only knows its size.
    struct Fixed(usize, usize);

    impl FrameEncoder for Fixed {
        fn width(&self) -> usize {
            self.0
        }

        fn height(&self) -> usize {
            self.1
        }
    }

    #[test]
    fn an_encoder_refused_at_a_size_is_tried_and_warned_once_and_told_to_viewers_that_join() {
        let mut video = Video::<Fixed>::new();
        let (mut tries, mut warnings) = (0, 0);

        for _ in 0..5 {
            let encoder = video.encoder_for(
                1000,
                600,
                || {
                    tries += 1;
                    Err("no hardware session")
                },
                |_| warnings += 1,
            );
            assert!(encoder.is_none());
        }

        assert_eq!((tries, warnings), (1, 1));
        let told = contract::json(
            &video
                .warning()
                .expect("the failure, for a viewer that joins"),
        );
        contract::assert_matches(&contract::viewer("serverMessage"), &told);
        assert_eq!(told["code"], json!("VIDEO_NOT_STARTED"));
        assert_eq!(told["detail"], json!("no hardware session"));

        let encoder = video.encoder_for(
            1000,
            640,
            || Ok::<_, &str>(Fixed(1000, 640)),
            |_| panic!("no warning"),
        );
        assert!(encoder.is_some_and(|encoder| encoder.height() == 640));
        assert!(video.warning().is_none());
    }

    #[test]
    fn a_size_refused_after_one_that_encodes_is_forgotten_once_the_size_comes_back() {
        let mut video = Video::<Fixed>::new();
        let made = || Ok::<_, &str>(Fixed(1000, 600));
        assert!(video.encoder_for(1000, 600, made, |_| {}).is_some());
        let refused = video.encoder_for(1000, 640, || Err("no hardware session"), |_| {});
        assert!(refused.is_none());
        assert!(video.warning().is_some());

        let encoder = video.encoder_for(
            1000,
            600,
            || -> Result<Fixed, &str> { panic!("the encoder there is fits") },
            |_| panic!("no warning"),
        );

        assert!(encoder.is_some_and(|encoder| encoder.height() == 600));
        assert!(video.warning().is_none());
    }

    #[test]
    fn a_key_frame_request_tries_a_refused_size_again() {
        let mut video = Video::<Fixed>::new();
        let refuse = || Err("no hardware session");
        assert!(video.encoder_for(1000, 600, refuse, |_| {}).is_none());

        let mut warnings = 0;
        assert!(video.key_frame().is_none());
        assert!(
            video
                .encoder_for(1000, 600, refuse, |_| warnings += 1)
                .is_none()
        );
        assert!(
            video
                .encoder_for(1000, 600, refuse, |_| warnings += 1)
                .is_none()
        );
        assert_eq!(warnings, 1);

        assert!(video.key_frame().is_none());
        let encoder = video.encoder_for(
            1000,
            600,
            || Ok::<_, &str>(Fixed(1000, 600)),
            |_| panic!("no warning"),
        );
        assert!(encoder.is_some());
        assert!(video.warning().is_none());
    }

    #[test]
    fn the_stats_message_is_a_server_message_of_the_contract() {
        let totals = Totals {
            frames: 30,
            bytes: 4096,
            dropped: 1,
            encode_micros: 900,
        };

        let told = contract::json(&stats(&totals, Duration::from_millis(1500)));

        contract::assert_matches(&contract::viewer("serverMessage"), &told);
        assert_eq!(told["uptime"], json!(1.5));
    }
}
