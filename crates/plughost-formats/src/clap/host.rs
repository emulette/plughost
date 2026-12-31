//! The host side of a CLAP instance: the callbacks the plugin can make, and the plugin extensions
//! the host uses. Requests that must be served on the main thread are recorded here and served by
//! `Plugin::idle`.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use clack_extensions::ambisonic::{HostAmbisonic, HostAmbisonicImpl, PluginAmbisonic};
use clack_extensions::audio_ports::{
    AudioPortRescanFlags, HostAudioPorts, HostAudioPortsImpl, PluginAudioPorts,
};
use clack_extensions::audio_ports_activation::PluginAudioPortsActivation;
use clack_extensions::audio_ports_config::{
    HostAudioPortsConfig, HostAudioPortsConfigImpl, PluginAudioPortsConfig,
    PluginAudioPortsConfigInfo,
};
use clack_extensions::configurable_audio_ports::PluginConfigurableAudioPorts;
use clack_extensions::gui::{GuiSize, HostGui, HostGuiImpl, PluginGui};
use clack_extensions::latency::{HostLatency, HostLatencyImpl, PluginLatency};
use clack_extensions::log::{HostLog, HostLogImpl, LogSeverity};
use clack_extensions::note_ports::{
    HostNotePortsImpl, NoteDialects, NotePortRescanFlags, PluginNotePorts,
};
use clack_extensions::params::{
    HostParams, HostParamsImplMainThread, HostParamsImplShared, ParamClearFlags, ParamRescanFlags,
    PluginParams,
};
use clack_extensions::preset_discovery::{HostPresetLoad, PluginPresetLoad};
use clack_extensions::remote_controls::{
    HostRemoteControls, HostRemoteControlsImpl, PluginRemoteControls,
};
use clack_extensions::render::PluginRender;
mod presets;
use crate::undelivered::Undelivered;
#[cfg(target_os = "linux")]
use clack_extensions::posix_fd::{FdFlags, HostPosixFd, HostPosixFdImpl, PluginPosixFd};
use clack_extensions::state::{HostState, HostStateImpl, PluginState};
use clack_extensions::state_context::PluginStateContext;
use clack_extensions::surround::{HostSurround, HostSurroundImpl, PluginSurround};
use clack_extensions::tail::{HostTail, HostTailImpl, PluginTail};
use clack_extensions::thread_check::{HostThreadCheck, HostThreadCheckImpl};
use clack_extensions::timer::{HostTimer, HostTimerImpl, PluginTimer, TimerId};
use clack_extensions::voice_info::{HostVoiceInfo, HostVoiceInfoImpl, PluginVoiceInfo};
use clack_host::prelude::*;
use plughost_core::internal::{DiagnosticBuffer, ParameterEventBuffer};
use plughost_core::{Diagnostic, DiagnosticSeverity, ParameterEvent, PluginId};

use super::context::{HostParamHovered, PluginOctaveNumber, PluginProjectLocation};
use super::host_note_ports::HostNotePorts;
use super::host_thread_pool::{HostThreadPool, PluginThreadPool};
use super::host_track_info::HostTrackInfo;
use super::host_transport_control::HostTransportControl;
use super::meters::{Display, Gain, HostDisplay, PluginDisplay};

thread_local! {
    /// Set while this thread calls into the plugin's audio processor under the engine lock, which
    /// makes it the plugin's audio thread for that call.
    pub static AUDIO_CONTEXT: Cell<bool> = const { Cell::new(false) };
}

/// Runs `call` as the plugin's audio thread.
pub(super) fn in_audio_context<R>(call: impl FnOnce() -> R) -> R {
    AUDIO_CONTEXT.with(|flag| flag.set(true));
    let result = call();
    AUDIO_CONTEXT.with(|flag| flag.set(false));
    result
}

pub(super) struct Host;

impl HostHandlers for Host {
    type Shared<'a> = Shared;
    type MainThread<'a> = MainThread<'a>;
    type AudioProcessor<'a> = AudioThread<'a>;

    fn declare_extensions(builder: &mut HostExtensions<Self>, _shared: &Shared) {
        builder
            .register::<HostAmbisonic>()
            .register::<HostAudioPorts>()
            .register::<HostAudioPortsConfig>()
            .register::<HostDisplay>()
            .register::<HostGui>()
            .register::<HostLatency>()
            .register::<HostTail>()
            .register::<HostLog>()
            .register::<HostNotePorts>()
            .register::<HostParamHovered>()
            .register::<HostParams>()
            .register::<HostPresetLoad>()
            .register::<HostRemoteControls>()
            .register::<HostState>()
            .register::<HostSurround>()
            .register::<HostThreadCheck>()
            .register::<HostThreadPool>()
            .register::<HostTimer>()
            .register::<HostTrackInfo>()
            .register::<HostTransportControl>()
            .register::<HostVoiceInfo>();
        #[cfg(target_os = "linux")]
        builder.register::<HostPosixFd>();
    }
}

/// Plugin extensions, queried once while the plugin initializes.
#[derive(Default)]
pub(super) struct Extensions {
    pub preset_load: Option<PluginPresetLoad>,
    pub audio_ports: Option<PluginAudioPorts>,
    pub audio_config: Option<PluginAudioPortsConfig>,
    pub audio_config_info: Option<PluginAudioPortsConfigInfo>,
    pub audio_activation: Option<PluginAudioPortsActivation>,
    pub ambisonic: Option<PluginAmbisonic>,
    pub configurable_audio: Option<PluginConfigurableAudioPorts>,
    pub gain: Option<Gain>,
    pub display: Option<PluginDisplay>,
    pub gui: Option<PluginGui>,
    pub latency: Option<PluginLatency>,
    pub note_ports: Option<PluginNotePorts>,
    pub octave_number: Option<PluginOctaveNumber>,
    pub params: Option<PluginParams>,
    pub project_location: Option<PluginProjectLocation>,
    pub voice_info: Option<PluginVoiceInfo>,
    #[cfg(target_os = "linux")]
    pub posix_fd: Option<PluginPosixFd>,
    pub remote_controls: Option<PluginRemoteControls>,
    pub render: Option<PluginRender>,
    pub state: Option<PluginState>,
    pub state_context: Option<PluginStateContext>,
    pub surround: Option<PluginSurround>,
    pub tail: Option<PluginTail>,
    pub thread_pool: Option<PluginThreadPool>,
    pub timer: Option<PluginTimer>,
    pub track_info: Option<clack_extensions::track_info::PluginTrackInfo>,
}

pub(super) struct Shared {
    pub parameter_events: ParameterEventBuffer,
    /// The native parameter ID under the pointer or CLAP_INVALID_ID.
    pub hovered: AtomicU32,
    pub preset_load_failed: AtomicBool,
    diagnostics: DiagnosticBuffer,
    plugin: PluginId,
    main_thread: ThreadId,
    pub extensions: OnceLock<Extensions>,
    pub restart_requested: AtomicBool,
    pub audio_ports_reset: AtomicBool,
    /// The plugin renamed audio ports, which a prepared plugin reads again when asked for them.
    pub audio_ports_renamed: AtomicBool,
    /// The plugin renamed note ports, which a prepared plugin reads again when asked for them.
    pub note_ports_renamed: AtomicBool,
    pub latency_changed: AtomicBool,
    /// The plugin is active for offline processing, where the host runs the tasks it hands over.
    pub offline: AtomicBool,
    /// The plugin reported a changed tail from its audio thread, which reads it after the block.
    pub tail_changed: AtomicBool,
    pub callback_requested: AtomicBool,
    pub flush_requested: AtomicBool,
    /// The plugin asked to be processed, as one woken from sleep between blocks does.
    pub process_requested: AtomicBool,
    /// Counts the blocks that processed, which take the queued host edits.
    pub blocks: AtomicU64,
    /// The plugin rescanned its parameter info; the cached parameter list is stale.
    pub parameters_changed: AtomicBool,
    /// An editor size the plugin asked for, applied on the main thread.
    pub resize_requested: Mutex<Option<(u32, u32)>>,
    /// The hints about the sizes the open editor takes were not read since it opened or since the
    /// plugin changed them.
    pub resize_hints_changed: AtomicBool,
    /// The plugin's latest request to show, hide or close its editor.
    pub editor_request: Mutex<Option<crate::EditorRequest>>,
    /// Whether the host has the plugin's editor open, which visibility requests need.
    pub editor_open: AtomicBool,
    /// Whether that editor draws in the host's window, which resize requests need. Set before the
    /// editor attaches.
    pub editor_embedded: AtomicBool,
    /// Host edits no block has delivered to the plugin.
    edits: Mutex<Edits>,
    /// The track the application told the plugin it plays on, which `track-info` gives it.
    pub track: Mutex<Option<plughost_core::TrackInfo>>,
    /// Events the plugin's ports could not take or give; system messages go only to note ports
    /// with a MIDI dialect.
    pub undelivered: Undelivered,
    /// Blocks that broke the process status of the block before (`CLAP_PROCESS_SLEEP`) and
    /// blocks that returned `CLAP_PROCESS_TAIL` without the tail extension, not reported yet.
    status_broken: [AtomicU64; 2],
}

impl Shared {
    pub(super) fn new(diagnostics: DiagnosticBuffer, plugin: PluginId) -> Shared {
        Shared {
            parameter_events: ParameterEventBuffer::default(),
            hovered: AtomicU32::new(clap_sys::id::CLAP_INVALID_ID),
            preset_load_failed: AtomicBool::new(false),
            diagnostics,
            plugin,
            main_thread: std::thread::current().id(),
            extensions: OnceLock::new(),
            restart_requested: AtomicBool::new(false),
            audio_ports_reset: AtomicBool::new(false),
            audio_ports_renamed: AtomicBool::new(false),
            note_ports_renamed: AtomicBool::new(false),
            latency_changed: AtomicBool::new(false),
            offline: AtomicBool::new(false),
            tail_changed: AtomicBool::new(false),
            callback_requested: AtomicBool::new(false),
            flush_requested: AtomicBool::new(false),
            process_requested: AtomicBool::new(false),
            blocks: AtomicU64::new(0),
            parameters_changed: AtomicBool::new(true),
            resize_requested: Mutex::new(None),
            resize_hints_changed: AtomicBool::new(false),
            editor_request: Mutex::new(None),
            editor_open: AtomicBool::new(false),
            editor_embedded: AtomicBool::new(false),
            edits: Mutex::new(Edits {
                queue: Vec::with_capacity(plughost_core::MAX_BLOCK_EVENTS),
                issued: 0,
            }),
            track: Mutex::new(None),
            undelivered: Undelivered::default(),
            status_broken: [AtomicU64::new(0), AtomicU64::new(0)],
        }
    }

    pub(super) fn extensions(&self) -> &Extensions {
        self.extensions.get_or_init(Extensions::default)
    }

    fn edits(&self) -> MutexGuard<'_, Edits> {
        self.edits.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Queues an edit of parameter `id` to the plain `value`, which the plugin gave as `before`
    /// until now, in place of the parameter's flushed ones. Returns whether there was room.
    pub(super) fn queue_edit(&self, id: u32, value: f64, before: Option<f64>) -> bool {
        let mut edits = self.edits();
        edits.queue.retain(|edit| !(edit.flushed && edit.id == id));
        if edits.queue.len() == plughost_core::MAX_BLOCK_EVENTS {
            let Some(flushed) = edits.queue.iter().position(|edit| edit.flushed) else {
                return false;
            };
            edits.queue.remove(flushed);
        }
        edits.issued += 1;
        let serial = edits.issued;
        edits.queue.push(Edit {
            id,
            value,
            before,
            serial,
            flushed: false,
        });
        true
    }

    /// Whether an edit waits that neither a flush nor a block has sent.
    pub(super) fn has_pending(&self) -> bool {
        self.edits().queue.iter().any(|edit| !edit.flushed)
    }

    /// Whether an edit waits for a block, flushed or not.
    pub(super) fn has_undelivered(&self) -> bool {
        !self.edits().queue.is_empty()
    }

    /// Drops every edit, for a state or a preset about to replace what they changed.
    pub(super) fn drop_edits(&self) {
        self.edits().queue.clear();
    }

    /// Passes the edits no flush has sent to `send`. They wait on for the next block, unless
    /// the owning thread finds that the plugin took them ([`Edit::ignored`]).
    pub(super) fn flush_edits(&self, mut send: impl FnMut(u32, f64)) {
        for edit in self.edits().queue.iter_mut().filter(|edit| !edit.flushed) {
            send(edit.id, edit.value);
            edit.flushed = true;
        }
    }

    /// The flushed edits, for the owning thread to ask the plugin whether it took them.
    pub(super) fn flushed_edits(&self) -> Vec<Edit> {
        let edits = self.edits();
        edits
            .queue
            .iter()
            .filter(|edit| edit.flushed)
            .copied()
            .collect()
    }

    /// Forgets `edit`, unless a block delivered it meanwhile.
    pub(super) fn forget_edit(&self, edit: Edit) {
        self.edits()
            .queue
            .retain(|queued| queued.serial != edit.serial);
    }

    /// Processing sends the edits without taking them, so that a block that fails leaves them for
    /// the next one: the values are absolute, so one the plugin already has may reach it again.
    /// Returns what it sent, for [`Shared::forget_delivered`].
    pub(super) fn copy_edits(&self, mut send: impl FnMut(u32, f64)) -> Sent {
        let edits = self.edits();
        for edit in &edits.queue {
            send(edit.id, edit.value);
        }
        Sent(edits.queue.last().map(|edit| edit.serial))
    }

    /// Forgets the edits a block delivered, keeping those queued since and the producer's storage.
    pub(super) fn forget_delivered(&self, sent: Sent) {
        if let Some(last) = sent.0 {
            self.edits().queue.retain(|edit| edit.serial > last);
        }
    }
}

/// A host edit on its way to the plugin.
#[derive(Clone, Copy)]
pub(super) struct Edit {
    pub(super) id: u32,
    /// The plain value it sets.
    value: f64,
    /// The plain value the plugin gave when the edit was made.
    before: Option<f64>,
    /// Its number in the order the edits were made.
    serial: u64,
    /// Whether `params.flush` sent it. The next block sends it again if the plugin ignored it, as
    /// Odin2 does.
    flushed: bool,
}

impl Edit {
    /// Whether the plugin ignored the flushed edit: `current`, the plain value it gives now, is the
    /// one from before. A value that changed is the edit's, or a later one the edit must not undo.
    pub(super) fn ignored(&self, current: Option<f64>) -> bool {
        current.is_some() && current == self.before && current != Some(self.value)
    }
}

/// The queued host edits, in the order they were made.
struct Edits {
    queue: Vec<Edit>,
    /// How many were ever queued.
    issued: u64,
}

/// The last host edit a block sent, by its serial, from [`Shared::copy_edits`].
#[derive(Clone, Copy)]
pub(super) struct Sent(Option<u64>);

impl Sent {
    /// Whether no edit was sent.
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}

impl<'a> SharedHandler<'a> for Shared {
    fn initializing(&self, instance: InitializingPluginHandle<'a>) {
        let _ = self.extensions.set(Extensions {
            preset_load: instance.get_extension(),
            audio_ports: instance.get_extension(),
            audio_config: instance.get_extension(),
            audio_config_info: instance.get_extension(),
            audio_activation: instance.get_extension(),
            ambisonic: instance.get_extension(),
            configurable_audio: instance.get_extension(),
            gain: instance.get_extension(),
            display: instance.get_extension(),
            gui: instance.get_extension(),
            latency: instance.get_extension(),
            note_ports: instance.get_extension(),
            octave_number: instance.get_extension(),
            params: instance.get_extension(),
            project_location: instance.get_extension(),
            voice_info: instance.get_extension(),
            #[cfg(target_os = "linux")]
            posix_fd: instance.get_extension(),
            remote_controls: instance.get_extension(),
            render: instance.get_extension(),
            state: instance.get_extension(),
            state_context: instance.get_extension(),
            surround: instance.get_extension(),
            tail: instance.get_extension(),
            // SAFETY: the plugin is initializing, and the extension is used only while it
            // processes.
            thread_pool: unsafe { PluginThreadPool::read(instance.as_raw()) },
            timer: instance.get_extension(),
            track_info: instance.get_extension(),
        });
    }

    fn request_restart(&self) {
        let _audit = plughost_core::audit::callback();
        self.restart_requested.store(true, Ordering::Relaxed);
    }

    fn request_process(&self) {
        let _audit = plughost_core::audit::callback();
        self.process_requested.store(true, Ordering::Relaxed);
    }

    fn request_callback(&self) {
        let _audit = plughost_core::audit::callback();
        self.callback_requested.store(true, Ordering::Relaxed);
    }
}

impl Shared {
    /// Counts, on the processing thread, a block that broke the process status the plugin
    /// returned for the block before (`tail` false), or that returned `CLAP_PROCESS_TAIL` without
    /// the tail extension.
    pub(super) fn add_broken_status(&self, tail: bool) {
        self.status_broken[usize::from(tail)].fetch_add(1, Ordering::Relaxed);
    }

    /// The diagnostics for the blocks counted by [`Shared::add_broken_status`] since the last
    /// report.
    pub(super) fn take_broken_status(&self) -> [Option<Diagnostic>; 2] {
        [false, true].map(|tail| {
            let count = self.status_broken[usize::from(tail)].swap(0, Ordering::Relaxed);
            (count > 0).then(|| {
                Diagnostic::new(
                    DiagnosticSeverity::PluginMisbehaving,
                    super::errors::process_status(count, tail),
                    Some(self.plugin.clone()),
                    None,
                    None,
                    false,
                )
            })
        })
    }

    /// Reports something the plugin did within CLAP's rules that the host worked around.
    pub(super) fn info(&self, message: &str) {
        self.diagnostics
            .record(DiagnosticSeverity::Info, message, None, None);
    }

    /// Reports something the plugin did against CLAP's rules, which the host did not follow.
    pub(super) fn plugin_misbehaving(&self, message: &str) {
        self.diagnostics
            .record(DiagnosticSeverity::PluginMisbehaving, message, None, None);
    }
}

impl HostLogImpl for Shared {
    fn log(&self, severity: LogSeverity, message: &str) {
        let _audit = plughost_core::audit::callback();
        let severity = match severity {
            LogSeverity::Debug => DiagnosticSeverity::Debug,
            LogSeverity::Info => DiagnosticSeverity::Info,
            LogSeverity::Warning => DiagnosticSeverity::Warning,
            LogSeverity::Error => DiagnosticSeverity::Error,
            LogSeverity::Fatal => DiagnosticSeverity::Fatal,
            LogSeverity::HostMisbehaving => DiagnosticSeverity::HostMisbehaving,
            LogSeverity::PluginMisbehaving => DiagnosticSeverity::PluginMisbehaving,
        };
        self.diagnostics.record(severity, message, None, None);
    }
}

impl HostThreadCheckImpl for Shared {
    fn is_main_thread(&self) -> bool {
        let _audit = plughost_core::audit::callback();
        std::thread::current().id() == self.main_thread
    }

    fn is_audio_thread(&self) -> bool {
        let _audit = plughost_core::audit::callback();
        AUDIO_CONTEXT.with(Cell::get)
    }
}

impl HostParamsImplShared for Shared {
    fn request_flush(&self) {
        let _audit = plughost_core::audit::callback();
        self.flush_requested.store(true, Ordering::Relaxed);
    }
}

impl Shared {
    fn request_visibility(&self, request: crate::EditorRequest) -> Result<(), HostError> {
        if self.editor_open.load(Ordering::Relaxed) {
            self.request_editor(request);
        } else if request == crate::EditorRequest::Show
            && self
                .extensions
                .get()
                .is_some_and(|extensions| extensions.gui.is_some())
        {
            self.request_editor(crate::EditorRequest::Open);
        } else {
            // A hide can overtake an open before the main thread has created the editor.
            let mut pending = self
                .editor_request
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if request == crate::EditorRequest::Hide && *pending == Some(crate::EditorRequest::Open)
            {
                *pending = None;
                return Ok(());
            }
            return Err(HostError::Message(
                "the plugin requested visibility for an unavailable editor",
            ));
        }
        Ok(())
    }

    fn request_editor(&self, request: crate::EditorRequest) {
        *self
            .editor_request
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(request);
    }
}

impl HostGuiImpl for Shared {
    fn resize_hints_changed(&self) {
        self.resize_hints_changed.store(true, Ordering::Relaxed);
    }

    /// Accepts a size for the main thread to give the host window; a size the window cannot take
    /// is reverted there. A floating editor sizes its own window.
    fn request_resize(&self, size: GuiSize) -> Result<(), HostError> {
        if !self.editor_embedded.load(Ordering::Relaxed) {
            return Err(HostError::Message(
                "the plugin asked to resize an editor that is not open in the host's window",
            ));
        }
        *self
            .resize_requested
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((size.width, size.height));
        Ok(())
    }

    fn request_show(&self) -> Result<(), HostError> {
        self.request_visibility(crate::EditorRequest::Show)
    }

    fn request_hide(&self) -> Result<(), HostError> {
        self.request_visibility(crate::EditorRequest::Hide)
    }

    /// A destroyed GUI is acknowledged with destroy when the host closes the editor; one only
    /// hidden by its window closing is destroyed there too, since the host no longer shows it.
    fn closed(&self, _was_destroyed: bool) {
        self.request_editor(crate::EditorRequest::Closed);
    }
}

pub(super) struct Timer {
    pub id: TimerId,
    pub period: Duration,
    /// `None` for a period too long to fall due.
    pub due: Option<Instant>,
}

pub(super) struct MainThread<'a> {
    pub shared: &'a Shared,
    pub display: Display,
    pub timers: RefCell<Vec<Timer>>,
    next_timer: Cell<u32>,
    /// The descriptors the plugin waits on, each registered once.
    #[cfg(target_os = "linux")]
    pub descriptors: RefCell<Vec<(std::os::fd::RawFd, FdFlags)>>,
}

impl<'a> MainThread<'a> {
    pub(super) fn new(shared: &'a Shared) -> MainThread<'a> {
        MainThread {
            shared,
            display: Display::default(),
            timers: RefCell::new(Vec::new()),
            next_timer: Cell::new(1),
            #[cfg(target_os = "linux")]
            descriptors: RefCell::new(Vec::new()),
        }
    }
}

impl<'a> MainThreadHandler<'a> for MainThread<'a> {}

impl MainThread<'_> {
    /// The track the application told, which a plugin reads with `track-info`.
    pub(super) fn track_info(&self) -> Option<plughost_core::TrackInfo> {
        self.shared
            .track
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Refuses and reports a timer call made off the main thread, before it touches the timer
    /// list, which only the main thread may use. CLAP allows the calls on the main thread only.
    fn timer_call(&self) -> Result<(), HostError> {
        self.main_thread_call(super::errors::TIMER_OFF_MAIN_THREAD)
    }

    /// Refuses and reports as `message` a call made off the main thread.
    fn main_thread_call(&self, message: &'static str) -> Result<(), HostError> {
        if std::thread::current().id() == self.shared.main_thread {
            return Ok(());
        }
        self.shared.plugin_misbehaving(message);
        Err(HostError::Message(message))
    }
}

#[cfg(target_os = "linux")]
impl MainThread<'_> {
    /// Refuses and reports a descriptor call made off the main thread, before it touches the
    /// list, which only the main thread may use. CLAP allows the calls on the main thread only.
    fn descriptor_call(&self) -> Result<(), HostError> {
        self.main_thread_call(
            "the CLAP plugin called the host's file descriptor functions off the main thread",
        )
    }
}

#[cfg(target_os = "linux")]
impl HostPosixFdImpl for MainThread<'_> {
    fn register_fd(&self, fd: std::os::fd::RawFd, flags: FdFlags) -> Result<(), HostError> {
        self.descriptor_call()?;
        let mut descriptors = self.descriptors.borrow_mut();
        if fd < 0 || descriptors.iter().any(|&(known, _)| known == fd) {
            return Err(HostError::Message(
                "the CLAP plugin registered an invalid file descriptor or one already registered",
            ));
        }
        descriptors.push((fd, flags));
        Ok(())
    }

    fn modify_fd(&self, fd: std::os::fd::RawFd, flags: FdFlags) -> Result<(), HostError> {
        self.descriptor_call()?;
        self.descriptors
            .borrow_mut()
            .iter_mut()
            .find(|(known, _)| *known == fd)
            .map(|(_, waited)| *waited = flags)
            .ok_or(HostError::Message(UNKNOWN_DESCRIPTOR))
    }

    fn unregister_fd(&self, fd: std::os::fd::RawFd) -> Result<(), HostError> {
        self.descriptor_call()?;
        let mut descriptors = self.descriptors.borrow_mut();
        let index = descriptors
            .iter()
            .position(|&(known, _)| known == fd)
            .ok_or(HostError::Message(UNKNOWN_DESCRIPTOR))?;
        descriptors.remove(index);
        Ok(())
    }
}

#[cfg(target_os = "linux")]
const UNKNOWN_DESCRIPTOR: &str = "the CLAP plugin named a file descriptor it has not registered";

impl HostTimerImpl for MainThread<'_> {
    fn register_timer(&self, period_ms: u32) -> Result<TimerId, HostError> {
        self.timer_call()?;
        let id = self.next_timer.get();
        // IDs are not reused, and CLAP reserves `u32::MAX` as the invalid ID.
        if id == u32::MAX {
            return Err(HostError::Message(
                "the CLAP plugin registered more timers than there are timer IDs",
            ));
        }
        self.next_timer.set(id + 1);
        let id = TimerId(id);
        let period = Duration::from_millis(u64::from(period_ms.max(1)));
        self.timers.borrow_mut().push(Timer {
            id,
            period,
            due: Instant::now().checked_add(period),
        });
        Ok(id)
    }

    fn unregister_timer(&self, timer_id: TimerId) -> Result<(), HostError> {
        self.timer_call()?;
        self.timers
            .borrow_mut()
            .retain(|timer| timer.id != timer_id);
        Ok(())
    }
}

impl HostLatencyImpl for MainThread<'_> {
    fn changed(&self) {
        self.shared.latency_changed.store(true, Ordering::Relaxed);
        self.shared
            .parameter_events
            .record(ParameterEvent::LatencyChanged);
    }
}

impl HostParamsImplMainThread for MainThread<'_> {
    fn rescan(&self, flags: ParamRescanFlags) {
        if flags.intersects(ParamRescanFlags::ALL | ParamRescanFlags::INFO) {
            self.shared
                .parameters_changed
                .store(true, Ordering::Relaxed);
        }
        if flags.intersects(ParamRescanFlags::ALL | ParamRescanFlags::INFO | ParamRescanFlags::TEXT)
        {
            self.shared
                .parameter_events
                .record(ParameterEvent::MetadataChanged);
        }
        if flags.intersects(ParamRescanFlags::ALL | ParamRescanFlags::VALUES) {
            self.shared
                .parameter_events
                .record(ParameterEvent::ValuesChanged);
        }
    }

    fn clear(&self, _param_id: ClapId, _flags: ParamClearFlags) {}
}

impl HostVoiceInfoImpl for MainThread<'_> {
    fn changed(&self) {
        self.shared
            .parameter_events
            .record(ParameterEvent::VoiceInfoChanged);
    }
}

impl HostRemoteControlsImpl for MainThread<'_> {
    fn changed(&self) {
        self.shared
            .parameter_events
            .record(ParameterEvent::RemoteControlsChanged);
    }

    /// The page a plugin suggests is for a host that shows one page at a time; the application
    /// reads every page and chooses itself.
    fn suggest_page(&self, _page_id: ClapId) {}
}

impl HostStateImpl for MainThread<'_> {
    fn mark_dirty(&self) {
        self.shared
            .parameter_events
            .record(ParameterEvent::Dirty { dirty: true });
    }
}

impl HostNotePortsImpl for MainThread<'_> {
    fn supported_dialects(&self) -> NoteDialects {
        NoteDialects::CLAP | NoteDialects::MIDI | NoteDialects::MIDI2
    }

    /// Port names are read again when next needed; only a changed port list needs the plugin
    /// prepared again.
    fn rescan(&self, flags: NotePortRescanFlags) {
        if flags.contains(NotePortRescanFlags::NAMES) {
            self.shared
                .note_ports_renamed
                .store(true, Ordering::Relaxed);
        }
        if flags.contains(NotePortRescanFlags::ALL) {
            self.shared.restart_requested.store(true, Ordering::Relaxed);
        }
    }
}

impl HostSurroundImpl for MainThread<'_> {
    fn changed(&self) {
        self.shared.restart_requested.store(true, Ordering::Relaxed);
    }
}

impl HostAmbisonicImpl for MainThread<'_> {
    fn changed(&self) {
        self.shared.restart_requested.store(true, Ordering::Relaxed);
    }
}

impl HostAudioPortsImpl for MainThread<'_> {
    fn is_rescan_flag_supported(&self, flag: AudioPortRescanFlags) -> bool {
        AudioPortRescanFlags::all().contains(flag)
    }

    /// Port names are read again when next needed, and a plugin may change them while active.
    /// Every other change needs the plugin prepared again.
    fn rescan(&self, flags: AudioPortRescanFlags) {
        if flags.contains(AudioPortRescanFlags::NAMES) {
            self.shared
                .audio_ports_renamed
                .store(true, Ordering::Relaxed);
        }
        if flags.contains(AudioPortRescanFlags::LIST) {
            self.shared.audio_ports_reset.store(true, Ordering::Relaxed);
        }
        if !flags.difference(AudioPortRescanFlags::NAMES).is_empty() {
            self.shared.restart_requested.store(true, Ordering::Relaxed);
        }
    }
}

pub(super) struct AudioThread<'a> {
    pub shared: &'a Shared,
}
impl<'a> AudioProcessorHandler<'a> for AudioThread<'a> {}
impl HostTailImpl for AudioThread<'_> {
    fn changed(&mut self) {
        let _audit = plughost_core::audit::callback();
        self.shared.tail_changed.store(true, Ordering::Relaxed);
        self.shared
            .parameter_events
            .record_from_processing(ParameterEvent::TailChanged);
    }
}

impl HostAudioPortsConfigImpl for MainThread<'_> {
    fn rescan(&self) {
        self.shared.restart_requested.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plughost_core::PluginFormat;

    fn shared() -> Shared {
        Shared::new(
            DiagnosticBuffer::default(),
            PluginId::new(PluginFormat::Clap, ""),
        )
    }

    #[test]
    fn only_an_editor_in_the_host_window_may_ask_for_a_size() {
        let shared = shared();
        let size = GuiSize {
            width: 300,
            height: 150,
        };
        assert!(HostGuiImpl::request_resize(&shared, size).is_err());
        shared.editor_open.store(true, Ordering::Relaxed);
        assert!(HostGuiImpl::request_resize(&shared, size).is_err());
        assert_eq!(*shared.resize_requested.lock().unwrap(), None);
        shared.editor_embedded.store(true, Ordering::Relaxed);
        assert!(HostGuiImpl::request_resize(&shared, size).is_ok());
        assert_eq!(*shared.resize_requested.lock().unwrap(), Some((300, 150)));
    }

    #[test]
    fn renamed_ports_do_not_require_a_restart() {
        let shared = shared();
        let main = MainThread::new(&shared);
        HostAudioPortsImpl::rescan(&main, AudioPortRescanFlags::NAMES);
        HostNotePortsImpl::rescan(&main, NotePortRescanFlags::NAMES);
        assert!(!shared.restart_requested.load(Ordering::Relaxed));
        HostAudioPortsImpl::rescan(&main, AudioPortRescanFlags::CHANNEL_COUNT);
        assert!(shared.restart_requested.load(Ordering::Relaxed));
        shared.restart_requested.store(false, Ordering::Relaxed);
        HostNotePortsImpl::rescan(&main, NotePortRescanFlags::ALL);
        assert!(shared.restart_requested.load(Ordering::Relaxed));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_descriptor_is_registered_once_and_changed_until_it_is_unregistered() {
        let shared = shared();
        let main = MainThread::new(&shared);
        let (read, write) = (FdFlags::READ, FdFlags::WRITE);
        assert!(main.register_fd(-1, read).is_err());
        assert!(main.modify_fd(7, read).is_err());
        assert!(main.unregister_fd(7).is_err());
        main.register_fd(7, read).unwrap();
        assert!(main.register_fd(7, write).is_err());
        main.modify_fd(7, write).unwrap();
        assert_eq!(*main.descriptors.borrow(), [(7, write)]);
        main.unregister_fd(7).unwrap();
        assert!(main.descriptors.borrow().is_empty());
    }

    #[test]
    fn timer_registration_fails_once_the_ids_run_out() {
        let shared = shared();
        let main = MainThread::new(&shared);
        main.next_timer.set(u32::MAX - 1);
        let last = HostTimerImpl::register_timer(&main, 10).unwrap();
        assert_eq!(last, TimerId(u32::MAX - 1));
        assert!(HostTimerImpl::register_timer(&main, 10).is_err());
        assert_eq!(main.timers.borrow().len(), 1);
    }
}
