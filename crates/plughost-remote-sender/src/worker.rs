//! The thread a session's chain lives on, since its requests block: it changes the chain's slots, its stereo start
//! and its slots' bypass, switches the shown editor, saves the plugins' states, changes the file the preview plays,
//! resets the plugins when the preview asks, and grows the region, one request at a time. It owns the capture and
//! the preview too, which end with it before the chain they read.
//!
//! The chain is prepared for the file the preview plays as a render prepares it: at the file's rate, laid out by
//! [`chain_layout`] for the channels it is processed in and the stereo start. A slot change, a stereo start or a file
//! of another format needs the realtime endpoint stopped and the chain prepared again, so around each one the preview
//! stops and starts again; only the sound breaks meanwhile, the picture goes on. When a plugin refuses the layout it
//! is to be prepared with, the change is undone and the chain prepared as it was. Preparing again replaces each
//! slot's instance; plughost keeps the states and moves open editors to the new instances, and the shown editor is
//! opened again in case one did not move.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use plughost::remote::{EDITOR_INSET, Rect, Region};
use plughost::{
    Chain, ChainLayout, ChainSlot, DiagnosticSeverity, Layout, PluginId, PluginRef, PluginState,
    ProcessMode, RealtimeConfig, StatePurpose,
};
use plughost_capture::Capture;
use tokio::sync::broadcast;
use tokio::sync::oneshot;

use crate::errors::{self, ChangeError, Refusal};
use crate::locks;
use crate::preview::{
    self, Playback, Prepared, Preview, PreviewAudio, SharedPlayback, Sinks, Timing,
};
use crate::session::{self, Out, Plugin, Slot, View};
use crate::wire::{ToViewer, WarningCode};

/// Room right of and below the editor for the menus it opens, in points.
const MENU_ROOM_RIGHT: f64 = 240.0;
const MENU_ROOM_BELOW: f64 = 280.0;
/// How often the thread looks whether the preview wants a reset or the region should grow.
const POLL: Duration = Duration::from_millis(10);

/// A plugin's saved state, as plughost persists it, and whether its slot was off.
pub struct Saved {
    pub plugin: PluginId,
    pub state: Vec<u8>,
    pub bypass: bool,
}

/// Every slot's saved state, in slot order, and the stereo start, as the chain stood when it was saved.
pub struct SavedChain {
    pub states: Vec<Saved>,
    pub stereo_from: Option<usize>,
}

/// What the chain's thread is asked to do. Each answers with the chain as it then stands.
pub enum Request {
    Insert {
        slot: usize,
        plugin: Slot,
        reply: Reply<View>,
    },
    Replace {
        slot: usize,
        plugin: Slot,
        reply: Reply<View>,
    },
    Remove {
        slot: usize,
        reply: Reply<View>,
    },
    Move {
        from: usize,
        to: usize,
        reply: Reply<View>,
    },
    /// Makes the slot the stereo start, or leaves the chain without one.
    StereoFrom {
        slot: Option<usize>,
        reply: Reply<View>,
    },
    /// Turns the slot's plugin off (host bypass) or on.
    Bypass {
        slot: usize,
        bypass: bool,
        reply: Reply<View>,
    },
    /// Shows the editor of the slot's plugin in place of the one shown.
    Show {
        slot: usize,
        reply: Reply<View>,
    },
    /// Plays `audio`, the file `index` of `files` the preview may play, from its start.
    Listen {
        audio: Arc<PreviewAudio>,
        index: usize,
        files: usize,
        reply: Reply<View>,
    },
    /// Saves every slot's state, in slot order.
    Save {
        reply: Reply<SavedChain>,
    },
}

pub type Reply<T> = oneshot::Sender<Result<T, ChangeError>>;

/// How to undo a change whose chain a plugin refused.
enum Undo {
    /// Remove the slot inserted.
    Remove(usize),
    /// Load the plugin that was in the slot again, inserting a slot for it when it was removed.
    Restore {
        slot: usize,
        insert: bool,
        plugin: Box<ChainSlot>,
    },
    Move {
        from: usize,
        to: usize,
    },
    /// Nothing in the chain changed.
    Nothing,
}

pub struct Worker {
    /// The session, as logs name it.
    pub session: u64,
    pub chain: Chain,
    pub capture: Capture,
    pub preview: Option<Preview>,
    pub playback: SharedPlayback,
    pub timing: Arc<Timing>,
    pub out: broadcast::Sender<Out>,
    /// The region as the session tells it.
    pub region: Arc<Mutex<Rect>>,
    pub tile: Region,
    pub view: Arc<Mutex<View>>,
    /// The plugins, in slot order, as loaded: to load one again when a change is undone.
    pub references: Vec<PluginRef>,
    /// The rate and layout the chain is prepared with; none while it is not.
    pub prepared: Option<(u32, ChainLayout)>,
    /// A reset the endpoint waited for failed: it is not tried again until the preview asks or starts again.
    pub reset_failed: bool,
    /// Set when a window lies outside the region.
    pub grow: Arc<AtomicBool>,
    /// The most plugins the chain may hold.
    pub most_plugins: usize,
}

/// The region for an editor of the given size in the tile: the editor and room for its menus, so the capture reads no
/// more than it needs.
pub fn editor_region(tile: Rect, width: f64, height: f64) -> Rect {
    Rect::new(
        tile.x,
        tile.y,
        (EDITOR_INSET + width + MENU_ROOM_RIGHT)
            .min(tile.width)
            .ceil(),
        (EDITOR_INSET + height + MENU_ROOM_BELOW)
            .min(tile.height)
            .ceil(),
    )
}

/// The layout of `plugins` plugins processing `channels`, one or two. In stereo every plugin takes and gives
/// stereo. In mono every plugin takes and gives mono, unless the chain has a stereo start `stereo_from`: the plugin
/// there takes mono and gives stereo, and every plugin after it takes and gives stereo. A stereo start past the last
/// plugin leaves the whole chain mono, and in stereo the stereo start is not used.
fn chain_layout(
    channels: usize,
    plugins: usize,
    stereo_from: Option<usize>,
) -> Result<ChainLayout, ChangeError> {
    match (channels, stereo_from) {
        (1, Some(from)) => Ok(ChainLayout::widened(
            Layout::Mono,
            plugins,
            from,
            Layout::Stereo,
        )),
        (1, None) => Ok(ChainLayout::uniform(Layout::Mono, plugins)),
        (2, _) => Ok(ChainLayout::uniform(Layout::Stereo, plugins)),
        (other, _) => Err(ChangeError::Channels(other)),
    }
}

/// The rate and layout the chain is to be prepared with for what the view and the playback hold.
fn wanted(
    view: &Mutex<View>,
    playback: &Mutex<Playback>,
) -> Result<(u32, ChainLayout), ChangeError> {
    let audio = Arc::clone(&locks::lock(playback).audio);
    let (plugins, stereo_from) = {
        let view = locks::lock(view);
        (view.plugins.len(), view.stereo_from)
    };
    Ok((
        audio.rate,
        chain_layout(audio.channels.len(), plugins, stereo_from)?,
    ))
}

/// Prepares the chain for the preview as the view and the playback want it, starts its realtime endpoint and plays
/// the playback through it. Returns the preview and the rate and layout prepared.
pub fn start_preview(
    chain: &mut Chain,
    view: &Mutex<View>,
    playback: &SharedPlayback,
    timing: &Arc<Timing>,
    out: &broadcast::Sender<Out>,
) -> Result<(Preview, (u32, ChainLayout)), ChangeError> {
    let (rate, layout) = wanted(view, playback)?;
    let quantum = preview::quantum(rate);
    let mut config =
        chain.main_bus_config(f64::from(rate), quantum, layout.input, &layout.outputs)?;
    config.mode = ProcessMode::Realtime;
    chain.prepare_audio(&config).map_err(|error| {
        let refusal = error.refused_slot().and_then(|slot| {
            Some(Refusal {
                slot,
                input: layout.input_of(slot)?,
                output: layout.outputs[slot],
            })
        });
        match refusal {
            Some(refusal) => ChangeError::Layout(refusal, error),
            None => ChangeError::Plugin(error),
        }
    })?;
    let endpoint = chain.realtime_endpoint(&RealtimeConfig::new(quantum))?;
    let latency = chain.start_realtime()?;
    timing.latency.store(latency as usize, Ordering::Relaxed);
    // A fresh preparation has nothing of an earlier pass left to reset.
    timing.reset_wanted.store(false, Ordering::Release);
    let prepared = Prepared {
        rate,
        inputs: layout.input.channels(),
        outputs: layout
            .outputs
            .last()
            .map_or(layout.input, |output| *output)
            .channels(),
    };
    let audio = out.clone();
    let transport = out.clone();
    let sinks = Sinks {
        audio: Box::new(move |pcm| {
            // No viewer is connected when the send fails.
            let _ = audio.send(Out::Audio(Arc::new(preview::audio_block(&pcm))));
        }),
        transport: Box::new(move |message| session::send_text(&transport, &message)),
    };
    let preview = match Preview::start(
        endpoint,
        prepared,
        Arc::clone(playback),
        Arc::clone(timing),
        sinks,
    ) {
        Ok(preview) => preview,
        Err(error) => {
            // The endpoint went with the preview that did not start; the chain stops running it, so changes can
            // prepare it again.
            if let Err(stopped) = chain.stop_realtime() {
                tracing::warn!(error = %stopped, "the chain did not stop its realtime endpoint");
            }
            return Err(ChangeError::Thread(error));
        }
    };
    Ok((preview, (rate, layout)))
}

/// Where the item at `index` goes when the item at `from` moves to `to`.
fn shifted(index: usize, from: usize, to: usize) -> usize {
    if index == from {
        to
    } else if from < to && (from..=to).contains(&index) {
        index - 1
    } else if to < from && (to..=from).contains(&index) {
        index + 1
    } else {
        index
    }
}

/// A plugin as a slot of the chain loads it: in its state, on.
pub fn chain_slot(slot: &Slot) -> ChainSlot {
    let chain_slot = ChainSlot::new(slot.plugin.clone()).with_host_bypass(slot.bypass);
    match &slot.state {
        Some(state) => chain_slot.with_state(state.clone()),
        None => chain_slot,
    }
}

impl Worker {
    /// Serves requests until the session lets go of their sender, then ends the preview and the capture before the
    /// chain.
    pub fn run(mut self, requests: &Receiver<Request>) {
        self.log_diagnostics();
        loop {
            match requests.recv_timeout(POLL) {
                Ok(request) => {
                    self.serve(request);
                    self.log_diagnostics();
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.resync_when_wanted();
                    if self.grow.swap(false, Ordering::Relaxed) {
                        self.grow_to(self.tile.rect);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(self.preview);
        drop(self.capture);
        drop(self.chain);
    }

    /// Resets the plugins under the running endpoint when the preview asks, before it plays a file from its start,
    /// or when the endpoint waits for it, as after a plugin announced another latency.
    fn resync_when_wanted(&mut self) {
        let asked = self.timing.reset_wanted.load(Ordering::Acquire);
        let waiting = !self.reset_failed
            && self
                .chain
                .realtime_status()
                .is_some_and(|status| status.resync);
        if !asked && !waiting {
            return;
        }
        match self.chain.resync_realtime() {
            Ok(latency) => {
                self.timing
                    .latency
                    .store(latency as usize, Ordering::Relaxed);
                self.reset_failed = false;
            }
            Err(error) => {
                tracing::warn!(session = self.session, %error, "{}", errors::NOT_RESET);
                self.reset_failed = true;
            }
        }
        self.timing.reset_wanted.store(false, Ordering::Release);
    }

    /// Logs what the helper and its plugins reported since last asked, debugging and status left out: such as the
    /// machine's mouse still reaching the editors because this process has no accessibility access.
    fn log_diagnostics(&mut self) {
        let batch = match self.chain.take_diagnostics() {
            Ok(batch) => batch,
            Err(error) => {
                tracing::warn!(session = self.session, %error, "{}", errors::DIAGNOSTICS_UNREAD);
                return;
            }
        };
        for diagnostic in &batch.records {
            if matches!(
                diagnostic.severity,
                DiagnosticSeverity::Debug | DiagnosticSeverity::Info
            ) {
                continue;
            }
            tracing::warn!(
                session = self.session,
                severity = ?diagnostic.severity,
                slot = ?diagnostic.slot,
                message = %diagnostic.message,
                "{}",
                errors::HELPER_REPORTED
            );
        }
        if batch.dropped > 0 {
            tracing::warn!(
                session = self.session,
                dropped = batch.dropped,
                "{}",
                errors::DIAGNOSTICS_DROPPED
            );
        }
    }

    fn serve(&mut self, request: Request) {
        // A reply nobody waits for any more is dropped: the request was made and the chain says how it stands.
        match request {
            Request::Insert {
                slot,
                plugin,
                reply,
            } => {
                let _ = reply.send(self.insert(slot, &plugin));
            }
            Request::Replace {
                slot,
                plugin,
                reply,
            } => {
                let _ = reply.send(self.replace(slot, &plugin));
            }
            Request::Remove { slot, reply } => {
                let _ = reply.send(self.remove(slot));
            }
            Request::Move { from, to, reply } => {
                let _ = reply.send(self.move_slot(from, to));
            }
            Request::StereoFrom { slot, reply } => {
                let _ = reply.send(self.stereo_from(slot));
            }
            Request::Bypass {
                slot,
                bypass,
                reply,
            } => {
                let _ = reply.send(self.bypass(slot, bypass));
            }
            Request::Show { slot, reply } => {
                let _ = reply.send(self.show(slot).map(|()| self.told()));
            }
            Request::Listen {
                audio,
                index,
                files,
                reply,
            } => {
                let _ = reply.send(self.listen(audio, index, files));
            }
            Request::Save { reply } => {
                let _ = reply.send(self.save());
            }
        }
    }

    /// Stops the preview, which the chain's changes need.
    fn stop_preview(&mut self) -> Result<(), ChangeError> {
        if self.preview.take().is_some() {
            self.chain.stop_realtime()?;
        }
        self.prepared = None;
        Ok(())
    }

    /// Prepares the chain and starts the preview for what the view and the playback want, and records in the view
    /// how that went.
    fn start(&mut self) -> Result<(), ChangeError> {
        let started = start_preview(
            &mut self.chain,
            &self.view,
            &self.playback,
            &self.timing,
            &self.out,
        );
        let mut view = locks::lock(&self.view);
        let result = match started {
            Ok((preview, prepared)) => {
                view.layout = Some(prepared.1.clone());
                view.refused = None;
                self.preview = Some(preview);
                self.prepared = Some(prepared);
                self.reset_failed = false;
                Ok(())
            }
            Err(error) => {
                view.layout = None;
                view.refused = match &error {
                    ChangeError::Layout(refusal, _) => Some(*refusal),
                    _ => None,
                };
                Err(error)
            }
        };
        view.audio = self.preview.is_some();
        result
    }

    /// Makes a change with the preview stopped and starts the preview again for the chain it leaves. A change the
    /// chain refuses, or one whose layout a plugin refuses, leaves the chain as it was; a preview that does not start
    /// for another reason leaves the change made and the viewers warned.
    fn change(
        &mut self,
        make: impl FnOnce(&mut Self) -> Result<Undo, ChangeError>,
    ) -> Result<(), ChangeError> {
        let before = locks::lock(&self.view).clone();
        let references = self.references.clone();
        let playing = Arc::clone(&locks::lock(&self.playback).audio);
        let (index, files) = {
            let playback = locks::lock(&self.playback);
            (playback.index, playback.files)
        };
        self.stop_preview()?;
        let undo = match make(self) {
            Ok(undo) => undo,
            Err(error) => {
                // Preparing again reattaches the open editors, which may close the shown one.
                self.start_again();
                self.show_warned(before.shown);
                return Err(error);
            }
        };
        match self.start() {
            Ok(()) => Ok(()),
            Err(refused @ ChangeError::Layout(..)) => {
                tracing::info!(session = self.session, error = %refused, "a change was refused");
                // A change not undone stays in the chain, and the view and references keep telling it as it is.
                match self.undo(undo) {
                    Ok(()) => {
                        *locks::lock(&self.view) = before;
                        self.references = references;
                        if !Arc::ptr_eq(&locks::lock(&self.playback).audio, &playing) {
                            locks::lock(&self.playback).replace(playing, index, files);
                        }
                    }
                    Err(error) => session::warn(
                        &self.out,
                        WarningCode::NotUndone,
                        &format!("{}: {error}", errors::NOT_UNDONE),
                    ),
                }
                self.start_again();
                self.show_again_warned();
                Err(refused)
            }
            Err(error) => {
                session::warn(
                    &self.out,
                    WarningCode::PreviewNotStarted,
                    &format!("{}: {error}", errors::PREVIEW_NOT_STARTED),
                );
                Ok(())
            }
        }
    }

    /// Starts the preview again for the chain as it stands, warning the viewers when it does not start.
    fn start_again(&mut self) {
        if let Err(error) = self.start() {
            session::warn(
                &self.out,
                WarningCode::PreviewNotStarted,
                &format!("{}: {error}", errors::PREVIEW_NOT_STARTED),
            );
        }
    }

    fn undo(&mut self, undo: Undo) -> Result<(), plughost::Error> {
        match undo {
            Undo::Remove(slot) => self.chain.remove_slot(slot),
            Undo::Restore {
                slot,
                insert: true,
                plugin,
            } => self.chain.insert_slot(slot, &plugin),
            Undo::Restore {
                slot,
                insert: false,
                plugin,
            } => self.chain.replace_slot(slot, &plugin),
            Undo::Move { from, to } => self.chain.move_slot(from, to),
            Undo::Nothing => Ok(()),
        }
    }

    /// The plugin in the slot as it is now, to load it again if a change is undone: its bypass, and its state
    /// unless it does not save one, when it would come back as it loads.
    fn as_it_is(&mut self, slot: usize) -> Result<ChainSlot, ChangeError> {
        let reference = self
            .references
            .get(slot)
            .ok_or(ChangeError::NoSlot)?
            .clone();
        let bypass = locks::lock(&self.view).plugins[slot].bypass;
        let loaded = ChainSlot::new(reference).with_host_bypass(bypass);
        match self.chain.save_state(slot, StatePurpose::Project) {
            Ok(state) => Ok(loaded.with_state(state)),
            Err(error) => {
                tracing::info!(session = self.session, slot, %error, "{}", errors::NO_UNDO_STATE);
                Ok(loaded)
            }
        }
    }

    fn insert(&mut self, slot: usize, plugin: &Slot) -> Result<View, ChangeError> {
        if locks::lock(&self.view).plugins.len() >= self.most_plugins {
            return Err(ChangeError::Full);
        }
        self.change(|worker| {
            worker.chain.insert_slot(slot, &chain_slot(plugin))?;
            worker.references.insert(slot, plugin.plugin.clone());
            let mut view = locks::lock(&worker.view);
            view.plugins.insert(slot, Plugin::of(plugin));
            if slot <= view.shown {
                view.shown += 1;
            }
            view.stereo_from = view
                .stereo_from
                .map(|from| if from >= slot { from + 1 } else { from });
            Ok(Undo::Remove(slot))
        })?;
        self.show_warned(slot);
        Ok(self.told())
    }

    fn replace(&mut self, slot: usize, plugin: &Slot) -> Result<View, ChangeError> {
        let replaced = self.as_it_is(slot)?;
        self.change(|worker| {
            worker.chain.replace_slot(slot, &chain_slot(plugin))?;
            worker.references[slot] = plugin.plugin.clone();
            locks::lock(&worker.view).plugins[slot] = Plugin::of(plugin);
            Ok(Undo::Restore {
                slot,
                insert: false,
                plugin: Box::new(replaced),
            })
        })?;
        self.show_warned(slot);
        Ok(self.told())
    }

    fn remove(&mut self, slot: usize) -> Result<View, ChangeError> {
        let removed = self.as_it_is(slot)?;
        self.change(|worker| {
            worker.chain.remove_slot(slot)?;
            worker.references.remove(slot);
            let mut view = locks::lock(&worker.view);
            view.plugins.remove(slot);
            // The removed plugin's editor closed with it: the plugin now in its place, or the last, is to be shown.
            if slot < view.shown || view.shown == view.plugins.len() {
                view.shown -= 1;
            }
            view.stereo_from = match view.stereo_from {
                Some(from) if from == slot => None,
                Some(from) if from > slot => Some(from - 1),
                other => other,
            };
            Ok(Undo::Restore {
                slot,
                insert: true,
                plugin: Box::new(removed),
            })
        })?;
        self.show_again_warned();
        Ok(self.told())
    }

    fn move_slot(&mut self, from: usize, to: usize) -> Result<View, ChangeError> {
        self.change(|worker| {
            worker.chain.move_slot(from, to)?;
            let reference = worker.references.remove(from);
            worker.references.insert(to, reference);
            let mut view = locks::lock(&worker.view);
            let plugin = view.plugins.remove(from);
            view.plugins.insert(to, plugin);
            // A moved plugin takes its editor and its stereo start along.
            view.shown = shifted(view.shown, from, to);
            view.stereo_from = view.stereo_from.map(|start| shifted(start, from, to));
            Ok(Undo::Move { from: to, to: from })
        })?;
        self.show_again_warned();
        Ok(self.told())
    }

    /// Makes `slot` the stereo start, or leaves the chain without one. The chain is prepared again only when its
    /// layout changes: a stereo file's chain is stereo throughout whatever the stereo start.
    fn stereo_from(&mut self, slot: Option<usize>) -> Result<View, ChangeError> {
        let plugins = locks::lock(&self.view).plugins.len();
        if slot.is_some_and(|slot| slot >= plugins) {
            return Err(ChangeError::NoSlot);
        }
        let audio = Arc::clone(&locks::lock(&self.playback).audio);
        let layout = chain_layout(audio.channels.len(), plugins, slot)?;
        if self.preview.is_some() && self.prepared.as_ref() == Some(&(audio.rate, layout)) {
            locks::lock(&self.view).stereo_from = slot;
            return Ok(self.told());
        }
        self.change(|worker| {
            locks::lock(&worker.view).stereo_from = slot;
            Ok(Undo::Nothing)
        })?;
        self.show_again_warned();
        Ok(self.told())
    }

    /// Turns the slot's plugin off or on; the realtime endpoint crossfades.
    fn bypass(&mut self, slot: usize, bypass: bool) -> Result<View, ChangeError> {
        if slot >= locks::lock(&self.view).plugins.len() {
            return Err(ChangeError::NoSlot);
        }
        self.chain.set_host_bypass(slot, bypass)?;
        locks::lock(&self.view).plugins[slot].bypass = bypass;
        Ok(self.told())
    }

    /// Plays `audio` from its start, preparing the chain for it when its rate or channels need another preparation.
    fn listen(
        &mut self,
        audio: Arc<PreviewAudio>,
        index: usize,
        files: usize,
    ) -> Result<View, ChangeError> {
        let (plugins, stereo_from) = {
            let view = locks::lock(&self.view);
            (view.plugins.len(), view.stereo_from)
        };
        let layout = chain_layout(audio.channels.len(), plugins, stereo_from)?;
        if self.preview.is_some() && self.prepared.as_ref() == Some(&(audio.rate, layout)) {
            locks::lock(&self.playback).replace(audio, index, files);
            return Ok(self.told());
        }
        self.change(|worker| {
            locks::lock(&worker.playback).replace(audio, index, files);
            Ok(Undo::Nothing)
        })?;
        self.show_again_warned();
        Ok(self.told())
    }

    /// Shows the shown slot's editor again, opening it if preparing again or a removal left it closed, after a change
    /// that stands whether or not the editor opens: the viewers are warned when it does not.
    fn show_again_warned(&mut self) {
        let shown = locks::lock(&self.view).shown;
        self.show_warned(shown);
    }

    /// Shows the slot's editor after a change that stands whether or not it opens, warning the viewers when it does
    /// not.
    fn show_warned(&mut self, slot: usize) {
        if let Err(error) = self.show(slot) {
            session::warn(&self.out, WarningCode::EditorNotShown, &error.to_string());
        }
    }

    /// Shows the slot's editor, opening it if it is not open, and makes room for it in the region.
    fn show(&mut self, slot: usize) -> Result<(), ChangeError> {
        let opened = self.chain.open_remote_editor(slot)?;
        {
            let mut view = locks::lock(&self.view);
            view.shown = slot;
            view.editor = opened.editor;
        }
        let wanted = editor_region(self.tile.rect, opened.width, opened.height);
        let region = *locks::lock(&self.region);
        self.grow_to(Rect::new(
            region.x,
            region.y,
            region.width.max(wanted.width),
            region.height.max(wanted.height),
        ));
        Ok(())
    }

    /// The chain as it stands, after telling the viewers.
    fn told(&self) -> View {
        let view = locks::lock(&self.view).clone();
        session::send_text(&self.out, &view.message());
        view
    }

    fn save(&mut self) -> Result<SavedChain, ChangeError> {
        let view = locks::lock(&self.view).clone();
        let mut states = Vec::with_capacity(view.plugins.len());
        for (slot, plugin) in view.plugins.into_iter().enumerate() {
            let state: PluginState = self.chain.save_state(slot, StatePurpose::Project)?;
            states.push(Saved {
                plugin: plugin.id,
                state: state.to_bytes(),
                bypass: plugin.bypass,
            });
        }
        Ok(SavedChain {
            states,
            stereo_from: view.stereo_from,
        })
    }

    /// Grows the region to `to`, so windows that lie outside it come into the capture, and tells the viewers its new
    /// size. The capture grows at once; the chain's region follows, which waits while the plugin runs a dialog's
    /// or a panel's loop. Input keeps its origin, the tile's corner. A region already that size stays.
    fn grow_to(&mut self, to: Rect) {
        if *locks::lock(&self.region) == to {
            return;
        }
        let region = Region::new(self.tile.display, to);
        if let Err(error) = self.capture.set_region(&region) {
            session::warn(&self.out, WarningCode::RegionNotGrown, &error.to_string());
            return;
        }
        *locks::lock(&self.region) = to;
        session::send_text(
            &self.out,
            &ToViewer::Region {
                width: to.width,
                height: to.height,
            },
        );
        if let Err(error) = self.chain.set_remote_region(region) {
            session::warn(&self.out, WarningCode::RegionNotGrown, &error.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shown_slot_follows_a_move() {
        // The shown plugin itself moves.
        assert_eq!(shifted(1, 1, 3), 3);
        // A plugin between the two ends steps toward where the moved one came from.
        assert_eq!(shifted(2, 1, 3), 1);
        assert_eq!(shifted(2, 3, 1), 3);
        // A plugin outside the move stays.
        assert_eq!(shifted(0, 1, 3), 0);
        assert_eq!(shifted(4, 3, 1), 4);
    }

    #[test]
    fn an_editor_region_holds_the_editor_and_its_menus_within_the_tile() {
        let tile = Rect::new(1280.0, 0.0, 1280.0, 800.0);

        assert_eq!(
            editor_region(tile, 760.0, 335.0),
            Rect::new(1280.0, 0.0, 1020.0, 635.0)
        );
        assert_eq!(editor_region(tile, 1150.0, 690.0), tile);
    }

    /// The preview through real plugins in the helper, with Apple's AUPeakLimiter, which every Mac has and which has
    /// latency. They need the helper built by `scripts/build-helper.sh`, so they are ignored unless asked for
    /// (`cargo test -p plughost-remote-sender -- --include-ignored`). The ones that play a file play it through a
    /// realtime endpoint that is one quantum ahead, as a session does: a machine too loaded to keep up misses
    /// quanta and changes what they hear, so they run with the realtime gate on real hardware, not in CI.
    mod real_chain {
        use std::path::PathBuf;
        use std::time::Instant;

        use plughost::remote::EditorId;
        use plughost::{
            Events, Layout, RenderInput, RenderOptions, SpawnOptions, TailPolicy, render_stream,
        };
        use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
        use rubato::{Fft, FixedSync, Indexing, Resampler};
        use tokio::sync::broadcast::error::TryRecvError;

        use super::super::*;

        const HELPER_MISSING: &str = "the plugin helper is not built; run scripts/build-helper.sh";
        /// How far apart a preview and a render may be, sample by sample, once aligned: the 16-bit samples the
        /// viewer gets and the resampler's edges.
        const CLOSE: f32 = 0.01;
        /// The same for a file at another rate. The preview resamples a stream that starts before the file, so its
        /// 48 kHz frames fall a fraction of a frame away from those of the file resampled alone: at -1 dBFS and 440
        /// Hz a sample moves up to 0.05 a frame. Half a frame away it would be 0.026.
        const CLOSE_RESAMPLED: f32 = 0.03;

        fn helper() -> PathBuf {
            let helper = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/helper/PlughostHelper.app/Contents/MacOS/plughost-helper");
            assert!(helper.exists(), "{HELPER_MISSING}");
            helper
        }

        /// An Apple effect: type `aufx`, the subtype, manufacturer `appl`, as hexadecimal.
        fn apple_effect(subtype: &str) -> PluginRef {
            let class: String = format!("aufx{subtype}appl")
                .bytes()
                .map(|byte| format!("{byte:02X}"))
                .collect();
            PluginRef::audio_unit(class)
        }

        fn limiter() -> PluginRef {
            apple_effect("lmtr")
        }

        /// The limiter with its pre-gain near the top of its range, so it holds a loud tone down.
        fn limiting() -> ChainSlot {
            let mut chain = Chain::spawn(&helper(), &[limiter().into()], &SpawnOptions::default())
                .expect("a chain");
            let gain = chain
                .parameters(0)
                .expect("parameters")
                .into_iter()
                .find(|(info, _)| info.title == "Pre-Gain")
                .expect("a pre-gain parameter")
                .0
                .id;
            chain.set_parameter(0, gain, 0.8).expect("set");
            let state = chain.save_state(0, StatePurpose::Project).expect("a state");
            ChainSlot::new(limiter()).with_state(state)
        }

        /// A second of a 440 Hz tone at -1 dBFS after a quarter second of silence.
        fn tone(rate: u32) -> Vec<f32> {
            let rate = rate as usize;
            (0..rate + rate / 4)
                .map(|frame| match frame.checked_sub(rate / 4) {
                    Some(at) => {
                        0.89 * (2.0 * std::f32::consts::PI * 440.0 * at as f32 / rate as f32).sin()
                    }
                    None => 0.0,
                })
                .collect()
        }

        fn loaded(samples: Vec<f32>, rate: u32) -> Arc<PreviewAudio> {
            let frames = samples.len();
            Arc::new(
                PreviewAudio::new("tone".to_owned(), rate, vec![samples], frames)
                    .expect("preview audio"),
            )
        }

        /// The limiter's render of `samples` at `rate`, as a batch renders a file: offline, aligned to its input.
        fn rendered(samples: &[f32], rate: u32) -> Vec<f32> {
            let mut chain =
                Chain::spawn(&helper(), &[limiting()], &SpawnOptions::default()).expect("a chain");
            let config = chain
                .main_bus_config(f64::from(rate), 8_192, Layout::Mono, &[Layout::Mono])
                .expect("a configuration");
            chain.prepare_audio(&config).expect("prepared");
            let events = Events::new();
            let mut output = Vec::new();
            render_stream(
                &mut chain,
                RenderInput::new(&[samples], samples.len(), &events),
                &RenderOptions::new(TailPolicy::Reported, 0.0),
                |delivery| output.extend_from_slice(delivery.audio[0]),
                || false,
            )
            .expect("rendered");
            output
        }

        /// `samples` at `from` Hz resampled to `to` Hz with rubato's FFT resampler, without its delay, as long as
        /// `ceil(frames * to / from)`.
        fn resampled(samples: Vec<f32>, from: u32, to: u32) -> Vec<f32> {
            const CHUNK: usize = 1024;
            let frames = samples.len();
            let mut resampler =
                Fft::<f32>::new(from as usize, to as usize, CHUNK, 1, FixedSync::Input)
                    .expect("a resampler");
            let input = [samples];
            let input = SequentialSliceOfVecs::new(&input, 1, frames).expect("the input");
            let length = (frames as u64 * u64::from(to)).div_ceil(u64::from(from)) as usize;
            let delay = resampler.output_delay();
            let capacity = resampler.process_all_needed_output_len(frames);
            let mut output = vec![vec![0.0f32; capacity]];
            let mut adapter =
                SequentialSliceOfVecs::new_mut(&mut output, 1, capacity).expect("the output");
            let (mut consumed, mut produced) = (0, 0);
            while produced < delay + length {
                let left = frames.saturating_sub(consumed);
                let indexing = Indexing {
                    input_offset: consumed.min(frames),
                    output_offset: produced,
                    partial_len: (left < resampler.input_frames_next()).then_some(left),
                    ..Indexing::default()
                };
                let (read, written) = resampler
                    .process_into_buffer(&input, &mut adapter, Some(&indexing))
                    .expect("resampled");
                consumed += read;
                produced += written;
            }
            let mut output = output.remove(0);
            output.drain(..delay);
            output.resize(length, 0.0);
            output
        }

        /// When the whole chain is bypassed while the file plays.
        #[derive(Clone, Copy)]
        enum Bypass {
            Never,
            Always,
            /// Once the viewer got this many frames.
            After(usize),
        }

        fn view(plugin: &PluginRef, title: &str, stereo_from: Option<usize>) -> Mutex<View> {
            Mutex::new(View {
                plugins: vec![Plugin {
                    id: plugin.id().clone(),
                    title: title.to_owned(),
                    bypass: false,
                }],
                shown: 0,
                editor: EditorId(0),
                audio: false,
                stereo_from,
                layout: None,
                refused: None,
            })
        }

        /// Plays `loaded` once through the limiter as a session's preview does, the chain's thread doing the reset
        /// the preview asks for, and returns the left side of what the viewer gets.
        fn previewed(loaded: Arc<PreviewAudio>, bypass: Bypass) -> Vec<f32> {
            let mut chain =
                Chain::spawn(&helper(), &[limiting()], &SpawnOptions::default()).expect("a chain");
            let view = view(&limiter(), "AUPeakLimiter", None);
            let playback: SharedPlayback = Arc::new(Mutex::new(Playback::new(loaded, 0, 1)));
            let timing = Arc::new(Timing::default());
            let (out, mut received) = broadcast::channel(16_384);
            let (preview, _) = start_preview(&mut chain, &view, &playback, &timing, &out)
                .expect("the preview starts");
            {
                let mut playback = locks::lock(&playback);
                playback.set_bypass(matches!(bypass, Bypass::Always));
                playback.play();
            }
            let mut left = Vec::new();
            let mut stopped: Option<Instant> = None;
            let deadline = Instant::now() + Duration::from_secs(20);
            while stopped.is_none_or(|at| at.elapsed() < Duration::from_millis(200)) {
                assert!(Instant::now() < deadline, "the preview did not stop");
                if let Bypass::After(frames) = bypass
                    && left.len() >= frames
                {
                    locks::lock(&playback).set_bypass(true);
                }
                if timing.reset_wanted.load(Ordering::Acquire) {
                    let latency = chain.resync_realtime().expect("reset");
                    timing.latency.store(latency as usize, Ordering::Relaxed);
                    timing.reset_wanted.store(false, Ordering::Release);
                }
                match received.try_recv() {
                    Ok(Out::Audio(block)) => {
                        left.extend(block[1..].as_chunks::<4>().0.iter().map(|frame| {
                            f32::from(i16::from_le_bytes([frame[0], frame[1]]))
                                / f32::from(i16::MAX)
                        }))
                    }
                    Ok(Out::Text(text)) => {
                        let message: serde_json::Value =
                            serde_json::from_str(&text).expect("a message");
                        if message["t"] == "transport" && message["playing"] == false {
                            stopped.get_or_insert_with(Instant::now);
                        }
                    }
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(1)),
                    Err(error) => panic!("{error}"),
                }
            }
            drop(preview);
            left
        }

        /// The first frame louder than -26 dBFS.
        fn onset(samples: &[f32]) -> usize {
            samples
                .iter()
                .position(|sample| sample.abs() > 0.05)
                .expect("sound")
        }

        /// How far `actual` is from `expected` at most, sample by sample, from their onsets on, at the lag near the
        /// onsets that brings them closest; and how many frames were compared.
        fn difference(actual: &[f32], expected: &[f32]) -> (f32, usize) {
            let (from_actual, from_expected) = (onset(actual), onset(expected));
            let compared = (expected.len() - from_expected).min(actual.len() - from_actual - 8);
            let worst = (0..=16)
                .map(|lag| {
                    let start = (from_actual + lag).saturating_sub(8);
                    actual[start..start + compared]
                        .iter()
                        .zip(&expected[from_expected..from_expected + compared])
                        .map(|(actual, expected)| (actual - expected).abs())
                        .fold(0.0f32, f32::max)
                })
                .fold(f32::MAX, f32::min);
            (worst, compared)
        }

        #[test]
        #[ignore = "plays through a realtime endpoint; run with the realtime gate on real hardware"]
        fn a_file_previewed_sounds_as_its_render() {
            let samples = tone(48_000);
            let expected = rendered(&samples, 48_000);
            // The limiter changes the sound, so hearing the file itself would not pass.
            assert!(difference(&expected, &samples).0 > 0.1);

            let previewed = previewed(loaded(samples, 48_000), Bypass::Never);

            let (worst, compared) = difference(&previewed, &expected);
            assert!(compared >= 47_000, "{compared} frames compared");
            assert!(worst < CLOSE, "{worst}");
        }

        #[test]
        #[ignore = "plays through a realtime endpoint; run with the realtime gate on real hardware"]
        fn a_file_at_another_rate_is_previewed_at_its_rate_and_heard_at_48_khz() {
            let samples = tone(44_100);
            let expected = resampled(rendered(&samples, 44_100), 44_100, 48_000);

            let previewed = previewed(loaded(samples, 44_100), Bypass::Never);

            let (worst, compared) = difference(&previewed, &expected);
            assert!(compared >= 47_000, "{compared} frames compared");
            assert!(worst < CLOSE_RESAMPLED, "{worst}");
        }

        #[test]
        #[ignore = "plays through a realtime endpoint; run with the realtime gate on real hardware"]
        fn the_whole_chain_bypassed_is_the_file_itself() {
            let samples = tone(48_000);

            let previewed = previewed(loaded(samples.clone(), 48_000), Bypass::Always);

            let (worst, compared) = difference(&previewed, &samples);
            assert!(compared >= 47_000, "{compared} frames compared");
            assert!(worst < CLOSE, "{worst}");
        }

        #[test]
        #[ignore = "plays through a realtime endpoint; run with the realtime gate on real hardware"]
        fn bypassing_the_chain_while_it_plays_keeps_the_place_in_the_file() {
            let samples = tone(48_000);
            let expected = rendered(&samples, 48_000);

            // The bypass comes in somewhere in the first half of the tone.
            let previewed = previewed(loaded(samples.clone(), 48_000), Bypass::After(36_000));

            // The limiter's sound starts where the render's does: from there on the frames of the preview are the
            // file's, the bypassed ones included.
            let start = onset(&previewed) - onset(&expected);
            let late = 48_000..59_000;
            let worst = late
                .clone()
                .map(|frame| (previewed[start + frame] - samples[frame]).abs())
                .fold(0.0f32, f32::max);
            assert!(worst < CLOSE, "{worst}");
        }

        #[test]
        #[ignore = "spawns the plugin helper"]
        fn a_plugin_that_gives_no_mono_refuses_a_mono_chain_but_takes_the_stereo_start() {
            // AUMatrixReverb takes mono but gives only stereo.
            let reverb = apple_effect("mrev");
            let mut chain = Chain::spawn(
                &helper(),
                &[reverb.clone().into()],
                &SpawnOptions::default(),
            )
            .expect("a chain");
            let playback: SharedPlayback = Arc::new(Mutex::new(Playback::new(
                loaded(tone(48_000), 48_000),
                0,
                1,
            )));
            let timing = Arc::new(Timing::default());
            let (out, _) = broadcast::channel(16);

            let mono = start_preview(
                &mut chain,
                &view(&reverb, "AUMatrixReverb", None),
                &playback,
                &timing,
                &out,
            );
            let widening = start_preview(
                &mut chain,
                &view(&reverb, "AUMatrixReverb", Some(0)),
                &playback,
                &timing,
                &out,
            );

            assert!(matches!(
                mono,
                Err(ChangeError::Layout(
                    Refusal {
                        slot: 0,
                        input: Layout::Mono,
                        output: Layout::Mono,
                    },
                    _
                ))
            ));
            assert!(widening.is_ok());
        }
    }
}
