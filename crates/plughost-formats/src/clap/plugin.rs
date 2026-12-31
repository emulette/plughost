//! One CLAP plugin instance. The instance stays on the thread that created it; its audio
//! processor lives in an engine shared with a processing thread.

mod audio;
mod audio_process;
mod buffers;
#[cfg(target_os = "linux")]
mod descriptors;
mod event_ports;
mod events;
mod flushing;
mod hosted;
mod input_events;
mod output_events;
mod parameter_cache;
mod parameters;
mod presets;
mod render;
#[cfg(test)]
mod thread_tests;
use std::ffi::{CString, c_void};
mod capabilities;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use crate::mpe::{CarriedZone, MpeInput};

use clack_extensions::audio_ports::{AudioPortFlags, AudioPortType};
use clack_extensions::gui::{GuiApiType, GuiConfiguration, GuiSize, Window};
use clack_extensions::note_ports::{NoteDialect, NoteDialects};
use clack_extensions::render::RenderMode;
use clack_extensions::surround::SurroundChannel;
use clack_host::events::event_types::{
    MidiEvent as ClapMidiEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent,
};
use clack_host::events::{Match, Pckn};
use clack_host::plugin::PluginDescriptor;
use clack_host::prelude::*;
use plughost_core::internal::{DiagnosticBuffer, NoteLedger};
use plughost_core::render::Tail;
use plughost_core::{DiagnosticBatch, PluginId};
use plughost_core::{
    HostIdentity, Layout, Message, ParameterInfo, PluginFormat, PluginInfo, PluginKind,
    PluginState, PluginTiming, ProcessConfig, ProcessMode, SampleFormat,
};

use super::errors::ClapError;
use super::host::{Host, MainThread, Shared, in_audio_context};
use crate::AudioThread;
use crate::audio_thread::AudioCalls;
use crate::hosted::{EditorView, ResizeRequest};
use parameter_cache::ParameterCache;

const INSTRUMENT: &str = "instrument";
const AUDIO_EFFECT: &str = "audio-effect";
const NOTE_EFFECT: &str = "note-effect";

/// The kind a plugin's features declare: an instrument whatever else it declares, a music effect
/// when it processes audio and takes notes, as a vocoder or harmonizer does, and a MIDI effect
/// when it takes notes only.
fn kind(features: &[String]) -> PluginKind {
    let has = |feature| features.iter().any(|f| f == feature);
    if has(INSTRUMENT) {
        PluginKind::Instrument
    } else if has(NOTE_EFFECT) && has(AUDIO_EFFECT) {
        PluginKind::MusicEffect
    } else if has(NOTE_EFFECT) {
        PluginKind::MidiEffect
    } else {
        PluginKind::Effect
    }
}

fn text(value: Option<&std::ffi::CStr>) -> String {
    value
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(super) fn info(descriptor: &PluginDescriptor) -> Option<PluginInfo> {
    let categories: Vec<String> = descriptor
        .features()
        .map(|feature| feature.to_string_lossy().into_owned())
        .collect();
    Some({
        let mut plugin_info = PluginInfo::new(
            PluginId::new(PluginFormat::Clap, descriptor.id()?.to_str().ok()?),
            text(descriptor.name()),
            kind(&categories),
        );
        plugin_info.vendor = text(descriptor.vendor());
        plugin_info.metadata.url = text(descriptor.url());
        plugin_info.metadata.manual_url = text(descriptor.manual_url());
        plugin_info.metadata.support_url = text(descriptor.support_url());
        plugin_info.metadata.description = text(descriptor.description());
        plugin_info.version = text(descriptor.version());
        plugin_info.sdk_version = "CLAP".to_owned();
        plugin_info.categories = categories;
        plugin_info
    })
}

struct Engine {
    processor: Option<PluginAudioProcessor<Host>>,
    prepared: Option<Prepared>,
    /// Blocks go on while a restart request waits (see `BlockProcessor::defer_restart`).
    restart_deferred: bool,
    /// Whether the application turned MPE on (see `BlockProcessor::set_mpe`).
    mpe: bool,
    /// The MPE zones of each event bus while the plugin is not prepared, which its next
    /// preparation takes.
    mpe_zones: Vec<[CarriedZone; 2]>,
    /// While the owning thread activates an active plugin again, the timing it had: blocks
    /// come out silent rather than failing, as hosts pause a plugin they restart.
    reactivating: Option<PluginTiming>,
}

struct Prepared {
    input_events: input_events::InputBuffer,
    /// Validated block edits in native form, before pending host edits may be consumed, and
    /// whether each is a modulation.
    automation: Vec<(u32, parameter_cache::Target, f64, bool)>,
    buffers: buffers::AudioBuffers,
    config: ProcessConfig,
    audio_config: Option<plughost_core::AudioConfig>,
    /// The ports as scanned just before activation. CLAP lets a host scan them only while the
    /// plugin is inactive, so queries while it is active answer with these.
    buses: Vec<plughost_core::AudioBusInfo>,
    event_ports: Vec<plughost_core::EventPortInfo>,
    port_support: capabilities::PortSupport,
    /// Channel count of every input and output port; the main port is at `main_input` or
    /// `main_output`.
    inputs: Vec<usize>,
    outputs: Vec<usize>,
    main_input: Option<usize>,
    main_output: Option<usize>,
    /// Per note input port index, the dialects of a port the routing uses; events reach only
    /// those ports.
    event_inputs: Vec<Option<NoteDialects>>,
    /// The latency the plugin reported as it activated; CLAP changes it only by a restart.
    latency: u32,
    /// The tail read at activation and after each block in which the plugin reported a change.
    tail: Tail,
    steady_time: u64,
    parameters: Arc<ParameterCache>,
    /// The plugin's output notes with IDs.
    sounding: output_events::Sounding,
    /// The notes and pedals the plugin's output holds, which keep room for their releases. It
    /// follows what the plugin sent, delivered or not: the plugin ends the notes it started in a
    /// block that then failed, and those releases keep their room.
    ledger: NoteLedger,
    /// Output events the blocks' room could not take, since the last call.
    refused: u64,
    /// MPE for the ports that take CLAP notes and not MIDI with MPE, when the plugin has one.
    mpe: Option<Box<MpeInput>>,
    /// Room for what one event becomes with MPE.
    expanded: Vec<plughost_core::Event<'static>>,
    /// Whether the last block returned `CLAP_PROCESS_SLEEP`.
    asleep: bool,
    /// The last sample of each input and output channel of the last block, for whether the next
    /// one's input varies and its output changes; NaN before the first block.
    last_samples: Vec<f64>,
}

impl Engine {
    /// Turns MPE on or off, unless it already is (see `BlockProcessor::set_mpe`).
    fn set_mpe(&mut self, enabled: bool) {
        if self.mpe == enabled {
            return;
        }
        self.mpe = enabled;
        self.mpe_zones.clear();
        if let Some(mpe) = self
            .prepared
            .as_mut()
            .and_then(|prepared| prepared.mpe.as_mut())
        {
            mpe.set(enabled);
        }
    }

    /// The MPE zones the event buses follow.
    fn mpe_zones(&self) -> Vec<[CarriedZone; 2]> {
        match self
            .prepared
            .as_ref()
            .and_then(|prepared| prepared.mpe.as_ref())
        {
            Some(mpe) => mpe.zones(),
            None => self.mpe_zones.clone(),
        }
    }
}

fn lock(engine: &Mutex<Engine>) -> MutexGuard<'_, Engine> {
    engine
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// An in-process native plugin owned and controlled by the thread that created it.
pub struct Plugin {
    diagnostics: DiagnosticBuffer,
    info: PluginInfo,
    instance: PluginInstance<Host>,
    engine: Arc<Mutex<Engine>>,
    audio: AudioCalls,
    parameters: Arc<ParameterCache>,
    editor: Option<ResizeRequest>,
    /// The size the host window last gave the embedded editor, which a failed resize restores,
    /// if the plugin told it.
    editor_size: Option<(u32, u32)>,
    /// The scale the desktop or the window's monitor draws at, for the GUIs opened from now on.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    editor_scale: Option<f64>,
    /// While host edits are queued, how many blocks had processed when an idle first saw them
    /// waiting, and when: edits that waited that long with no block are flushed.
    idle_edits: Option<(u64, Instant)>,
    /// Whether the host uses each port, by whether it is an input and its ID.
    audio_active: std::collections::HashMap<(bool, u64), bool>,
    /// The ports the plugin deactivated when asked, by the same key. The others are natively
    /// active, among them those the host left out and the plugin kept active.
    audio_deactivated: std::collections::HashSet<(bool, u64)>,
    /// Whether the timing [`Plugin::poll_timing`] last gave asked for a restart.
    restart_polled: AtomicBool,
}

impl std::fmt::Debug for Plugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plugin")
            .field("info", &self.info)
            .field("editor_open", &self.editor.is_some())
            .finish_non_exhaustive()
    }
}

impl Plugin {
    /// Creates the named class of a loaded module with the supplied host identity.
    ///
    /// # Errors
    ///
    /// Fails with `FailureKind::InvalidInput` for an invalid `identity`, `FailureKind::NotFound`
    /// for a class the module does not list, and when the plugin does not instantiate or
    /// initialize.
    pub fn new(
        entry: &super::Entry,
        class_id: &str,
        identity: &HostIdentity,
    ) -> Result<Plugin, crate::Error> {
        let diagnostics = DiagnosticBuffer::for_plugin(PluginId::new(PluginFormat::Clap, class_id));
        identity.validate().map_err(ClapError::Input)?;
        let entry = entry.native();
        let factory = entry.get_plugin_factory().ok_or(ClapError::NoFactory)?;
        let info = factory
            .plugin_descriptors()
            .filter_map(info)
            .find(|info| info.id == PluginId::new(PluginFormat::Clap, class_id))
            .ok_or_else(|| ClapError::ClassNotFound(class_id.to_owned()))?;
        let id =
            CString::new(class_id).map_err(|_| ClapError::ClassNotFound(class_id.to_owned()))?;
        let host_info = HostInfo::new(
            identity.name.as_str(),
            identity.vendor.as_str(),
            "",
            identity.version.as_str(),
        )
        .map_err(|_| ClapError::Input(plughost_core::InputError::HostIdentity))?;
        let instance = PluginInstance::<Host>::new(
            |_| {
                Shared::new(
                    diagnostics.clone(),
                    PluginId::new(PluginFormat::Clap, class_id),
                )
            },
            |shared| MainThread::new(shared),
            entry,
            &id,
            &host_info,
        )
        .map_err(ClapError::Instantiate)?;
        Ok(Plugin {
            diagnostics,
            info,
            instance,
            engine: Arc::new(Mutex::new(Engine {
                processor: None,
                prepared: None,
                restart_deferred: false,
                mpe: false,
                mpe_zones: Vec::new(),
                reactivating: None,
            })),
            audio: AudioCalls::default(),
            parameters: Arc::default(),
            editor: None,
            editor_size: None,
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            editor_scale: None,
            idle_edits: None,
            audio_active: std::collections::HashMap::new(),
            audio_deactivated: std::collections::HashSet::new(),
            restart_polled: AtomicBool::new(false),
        })
    }

    /// Drains messages from the CLAP host log extension, including initialization messages, and
    /// reports the output events with no MIDI 1.0 form, the MIDI system messages note ports
    /// without a MIDI dialect dropped, the packets note ports took in no form, and the blocks
    /// that broke a process status.
    pub(crate) fn take_diagnostics(&self) -> DiagnosticBatch {
        let shared = self.shared();
        let [slept, tail] = shared.take_broken_status();
        let counted = shared
            .undelivered
            .take(Some(&self.info.id))
            .chain(slept)
            .chain(tail);
        // The host's own counts come first, so that a plugin logging past the batch's capacity
        // does not crowd them out.
        let mut batch = DiagnosticBatch::new(counted.collect(), 0);
        batch.append(self.diagnostics.take());
        batch
    }

    fn shared(&self) -> &Shared {
        self.instance.access_shared_handler(|shared| {
            // SAFETY: the shared handler lives as long as the instance, which outlives `self`'s borrow.
            unsafe { &*(shared as *const Shared) }
        })
    }

    fn curve_display(&self) -> Result<super::meters::PluginDisplay, crate::Error> {
        self.shared()
            .extensions()
            .display
            .ok_or_else(|| crate::Error::new(crate::errors::Repr::CurvesUnsupported))
    }

    /// A parameter edit can trigger a main-thread callback to invalidate static curves.
    /// Serve it before answering a query, even when no editor or idle loop is running.
    fn serve_curve_changes(&mut self) {
        if self.shared().has_pending() || self.shared().flush_requested.load(Ordering::Relaxed) {
            self.flush();
        }
        if self
            .shared()
            .callback_requested
            .swap(false, Ordering::Relaxed)
        {
            self.instance.call_on_main_thread_callback();
        }
    }

    /// Stops processing on the audio thread (`stop_processing` is an audio-thread function),
    /// then deactivates on the main thread.
    fn deactivate(&mut self) {
        let processor = {
            let mut engine = lock(&self.engine);
            engine.reactivating = match (&engine.processor, &engine.prepared) {
                (Some(_), Some(prepared)) => {
                    Some(PluginTiming::new(prepared.latency, prepared.tail))
                }
                _ => None,
            };
            engine.mpe_zones = engine.mpe_zones();
            engine.prepared = None;
            engine.processor.take()
        };
        if let Some(processor) = processor {
            let stopped = self.audio.run(|| {
                let _call = crate::float_mode::PluginCall::enter();
                in_audio_context(|| processor.into_stopped())
            });
            self.instance.deactivate(stopped);
        }
    }

    /// The sample rate, block size, sample format and main bus layouts the plugin is prepared
    /// with, by [`HostedPlugin::prepare`] or [`HostedPlugin::prepare_audio`]; `None` before
    /// preparation.
    ///
    /// [`HostedPlugin::prepare`]: crate::HostedPlugin::prepare
    /// [`HostedPlugin::prepare_audio`]: crate::HostedPlugin::prepare_audio
    pub fn config(&self) -> Option<ProcessConfig> {
        lock(&self.engine)
            .prepared
            .as_ref()
            .map(|prepared| prepared.config)
    }

    pub(crate) fn processor(&self) -> Processor {
        Processor {
            engine: Arc::clone(&self.engine),
        }
    }

    /// The prepared plugin's timing, with its tail read again: a plugin reports a changed tail
    /// only from a block it processes, so a tail it changed since, for example with a state it
    /// loaded, shows here before the next block.
    pub(crate) fn timing(&self) -> Result<PluginTiming, ClapError> {
        if self.shared().has_pending() {
            self.flush_active();
        }
        let mut engine = lock(&self.engine);
        let Engine {
            processor: Some(processor),
            prepared: Some(prepared),
            ..
        } = &mut *engine
        else {
            return Err(ClapError::NotPrepared);
        };
        self.shared().tail_changed.store(false, Ordering::Relaxed);
        prepared.tail = read_tail(processor);
        Ok(timing(processor, prepared))
    }

    /// The cached parameter list, read again after the plugin rescanned its parameter info. The
    /// processing thread's copy follows.
    fn parameter_cache(&mut self) -> Arc<ParameterCache> {
        if self
            .shared()
            .parameters_changed
            .swap(false, Ordering::Relaxed)
        {
            let params = self.shared().extensions().params;
            let (parameters, count) = ParameterCache::read(params, &self.instance.plugin_handle());
            if count > parameter_cache::MAX_PARAMETERS {
                self.shared()
                    .plugin_misbehaving(&super::errors::too_many_parameters(
                        count,
                        parameter_cache::MAX_PARAMETERS,
                    ));
            }
            self.parameters = Arc::new(parameters);
            if let Some(prepared) = &mut lock(&self.engine).prepared {
                prepared.parameters = Arc::clone(&self.parameters);
            }
        }
        Arc::clone(&self.parameters)
    }

    /// Each parameter with its current value, normalized over its range and clamped to it, or
    /// `None` when the plugin does not give one, or it or its range is not finite. Queued host
    /// edits reach the plugin first.
    pub(crate) fn parameters(&mut self) -> Vec<(ParameterInfo, Option<f64>)> {
        if self.shared().has_pending() {
            self.flush();
        }
        let Some(params) = self.shared().extensions().params else {
            return Vec::new();
        };
        let cache = self.parameter_cache();
        let handle = self.instance.plugin_handle();
        cache
            .iter()
            .map(|parameter| {
                let value = params
                    .get_value(&handle, parameter.native)
                    .and_then(|plain| parameter.normalized(plain));
                (parameter.info.clone(), value)
            })
            .collect()
    }

    /// The plugin's remote controls pages, in its order, or none when it has no
    /// `remote-controls`: the first [`plughost_core::MAX_REMOTE_CONTROL_PAGES`] of those it
    /// counts. A page the plugin does not give, or gives without a valid ID, is left out.
    pub(crate) fn remote_control_pages(&mut self) -> Vec<plughost_core::RemoteControlPage> {
        use clack_extensions::remote_controls::RemoteControlsPageBuffer;
        let Some(remote) = self.shared().extensions().remote_controls else {
            return Vec::new();
        };
        let handle = self.instance.plugin_handle();
        let count = remote
            .count(&handle)
            .min(plughost_core::MAX_REMOTE_CONTROL_PAGES as u32);
        (0..count)
            .filter_map(|index| {
                // A fresh buffer each time: a plugin that answers without writing gives a page
                // without an ID, not the page before.
                let mut buffer = RemoteControlsPageBuffer::new();
                let page = remote.get(&handle, index, &mut buffer)?;
                Some(plughost_core::RemoteControlPage::new(
                    String::from_utf8_lossy(page.section_name).into_owned(),
                    page.page_id.get(),
                    String::from_utf8_lossy(page.page_name).into_owned(),
                    page.param_ids.map(|id| id.map(|id| u64::from(id.get()))),
                    page.is_for_preset,
                ))
            })
            .collect()
    }

    /// A parameter's current plain value, not clamped to its range, or `None` when the plugin
    /// gives none or one that is not finite. Queued host edits reach the plugin first.
    pub(crate) fn current_plain(&mut self, native: ClapId) -> Option<f64> {
        if self.shared().has_pending() {
            self.flush();
        }
        self.native_value(native).filter(|value| value.is_finite())
    }

    /// The plain value the plugin gives parameter `native` now.
    fn native_value(&mut self, native: ClapId) -> Option<f64> {
        let params = self.shared().extensions().params?;
        params.get_value(&self.instance.plugin_handle(), native)
    }

    /// Clears the plugin's internal audio state with its native `reset`, an audio-thread
    /// function, keeping its settings.
    pub(crate) fn reset(&mut self) -> Result<(), ClapError> {
        let engine = Arc::clone(&self.engine);
        self.audio.run(move || {
            let mut engine = lock(&engine);
            // An inactive plugin holds no audio state to clear.
            let Some(processor) = engine.processor.as_mut() else {
                return Ok(());
            };
            {
                let _call = crate::float_mode::PluginCall::enter();
                in_audio_context(|| processor.reset());
            }
            if let Some(prepared) = &mut engine.prepared {
                // Reset ended the plugin's notes.
                for bus in &mut prepared.buses {
                    bus.output_mask = None;
                }
                prepared.sounding.clear();
                prepared.ledger.clear();
                prepared.input_events.reset();
                if let Some(mpe) = &mut prepared.mpe {
                    mpe.end_notes();
                }
                // The output a reset clears is the host's change, not the plugin's.
                prepared.asleep = false;
            }
            Ok(())
        })
    }

    /// Opens the editor embedded in `parent` and returns its size.
    ///
    /// # Safety
    ///
    /// `parent` must be a valid native view that outlives the editor.
    pub(crate) unsafe fn open_editor(
        &mut self,
        parent: *mut c_void,
        resize: ResizeRequest,
    ) -> Result<EditorView, ClapError> {
        self.close_editor();
        let gui = self.shared().extensions().gui.ok_or(ClapError::NoEditor)?;
        let api = GuiApiType::default_for_current_platform().ok_or(ClapError::NoEditor)?;
        let handle = self.instance.plugin_handle();
        // An editor that cannot draw into the host's view may still open its own window.
        let configuration = [false, true]
            .map(|is_floating| GuiConfiguration {
                api_type: api,
                is_floating,
            })
            .into_iter()
            .find(|configuration| gui.is_api_supported(&handle, *configuration))
            .ok_or(ClapError::NoEditor)?;
        gui.create(&handle, configuration)
            .map_err(ClapError::Editor)?;
        if configuration.is_floating {
            if let Ok(title) = CString::new(self.info.name.as_str()) {
                gui.suggest_title(&handle, &title);
            }
            if let Err(error) = gui.show(&handle) {
                gui.destroy(&handle);
                return Err(ClapError::Editor(error));
            }
            // A floating editor sizes its own window.
            self.editor = Some(Box::new(|_, _| false));
            self.shared().editor_open.store(true, Ordering::Relaxed);
            return Ok(EditorView::Floating);
        }
        #[cfg(target_os = "macos")]
        // SAFETY: the caller guarantees `parent` is a live NSView that outlives the editor.
        let window = unsafe { Window::from_cocoa_nsview(parent) };
        #[cfg(target_os = "windows")]
        // SAFETY: the caller guarantees `parent` is a live HWND that outlives the editor.
        let window = unsafe { Window::from_win32_hwnd(parent) };
        #[cfg(target_os = "linux")]
        let window = Window::from_x11_handle(parent as std::ffi::c_ulong);
        // Before the GUI's size is read and it attaches, as CLAP orders the calls. One that finds
        // the scale itself refuses.
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        if let Some(scale) = self.editor_scale {
            let _ = gui.set_scale(&handle, scale);
        }
        // The window takes the editor's size before the editor attaches, as a VST3 view's does:
        // an editor placed at the top of a smaller parent stays below the window's top.
        if let Some(size) = gui.get_size(&handle)
            && size.width > 0
            && size.height > 0
        {
            resize(size.width, size.height);
        }
        // An editor may ask for its size while it attaches, as baseview's do, and draws at another
        // when refused.
        self.shared().editor_embedded.store(true, Ordering::Relaxed);
        let handle = self.instance.plugin_handle();
        // SAFETY: the window wraps the caller's parent view, which outlives the editor.
        let attached = unsafe { gui.set_parent(&handle, window) };
        if let Err(error) = attached {
            gui.destroy(&handle);
            self.shared()
                .editor_embedded
                .store(false, Ordering::Relaxed);
            return Err(ClapError::Editor(error));
        }
        let _ = gui.show(&handle);
        self.editor_size = gui.get_size(&handle).map(|size| (size.width, size.height));
        let (width, height) = self.editor_size.unwrap_or_default();
        self.editor = Some(resize);
        (self.shared().resize_hints_changed).store(true, Ordering::Relaxed);
        self.shared().editor_open.store(true, Ordering::Relaxed);
        Ok(EditorView::Embedded { width, height })
    }

    pub(crate) fn close_editor(&mut self) {
        self.shared().editor_open.store(false, Ordering::Relaxed);
        self.shared()
            .editor_embedded
            .store(false, Ordering::Relaxed);
        if self.editor.take().is_some()
            && let Some(gui) = self.shared().extensions().gui
        {
            gui.destroy(&self.instance.plugin_handle());
        }
        self.shared()
            .hovered
            .store(clap_sys::id::CLAP_INVALID_ID, Ordering::Relaxed);
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        let _ = crate::HostedPlugin::stop_observing_mini_curves(self);
        self.close_editor();
        self.deactivate();
        lock(&self.engine).reactivating = None;
    }
}

/// The native speaker of each portable channel, for layouts CLAP's surround speakers express.
/// CLAP has no wide speakers. Ls and Rs are CLAP's back speakers.
fn surround_order(layout: Layout) -> Option<&'static [SurroundChannel]> {
    use SurroundChannel::{
        BackCenter, BackLeft, BackRight, FrontCenter, FrontLeft, FrontLeftCenter, FrontRight,
        FrontRightCenter, LowFrequency, SideLeft, SideRight, TopBackLeft, TopBackRight,
        TopFrontLeft, TopFrontRight, TopSideLeft, TopSideRight,
    };
    match layout {
        Layout::Lcr => Some(&[FrontLeft, FrontRight, FrontCenter]),
        Layout::Lcrs => Some(&[FrontLeft, FrontRight, FrontCenter, BackCenter]),
        Layout::Surround60 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            BackLeft,
            BackRight,
            BackCenter,
        ]),
        Layout::Surround61 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            BackCenter,
        ]),
        Layout::Surround70Sdds => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            BackLeft,
            BackRight,
            FrontLeftCenter,
            FrontRightCenter,
        ]),
        Layout::Surround71Sdds => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            FrontLeftCenter,
            FrontRightCenter,
        ]),
        Layout::Surround502 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            BackLeft,
            BackRight,
            TopSideLeft,
            TopSideRight,
        ]),
        Layout::Surround504 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            BackLeft,
            BackRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
        ]),
        Layout::Surround704 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
        ]),
        Layout::Surround706 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
            TopSideLeft,
            TopSideRight,
        ]),
        Layout::Surround916Itu => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            FrontLeftCenter,
            FrontRightCenter,
            SideLeft,
            SideRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
            TopSideLeft,
            TopSideRight,
        ]),
        Layout::Quad => Some(&[FrontLeft, FrontRight, BackLeft, BackRight]),
        Layout::Surround50 => Some(&[FrontLeft, FrontRight, FrontCenter, BackLeft, BackRight]),
        Layout::Surround51 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
        ]),
        Layout::Surround70 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
        ]),
        Layout::Surround71 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
        ]),
        Layout::Surround512 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            TopSideLeft,
            TopSideRight,
        ]),
        Layout::Surround514 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
        ]),
        Layout::Surround712 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
            TopSideLeft,
            TopSideRight,
        ]),
        Layout::Surround714 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
        ]),
        Layout::Surround716 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
            TopSideLeft,
            TopSideRight,
        ]),
        Layout::Surround702 => Some(&[
            FrontLeft,
            FrontRight,
            FrontCenter,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
            TopSideLeft,
            TopSideRight,
        ]),
        _ => None,
    }
}

/// Ambisonic layouts exchange ACN-ordered, SN3D-normalized channels.
fn is_ambisonic(layout: Layout) -> bool {
    matches!(
        layout,
        Layout::Ambisonics1
            | Layout::Ambisonics2
            | Layout::Ambisonics3
            | Layout::Ambisonics4
            | Layout::Ambisonics5
            | Layout::Ambisonics6
            | Layout::Ambisonics7
    )
}

/// Processes a CLAP plugin from a processing thread.
///
/// A block's events address note input ports by native index: the first one after
/// [`HostedPlugin::prepare`], the requested ones after [`HostedPlugin::prepare_audio`]; an event on
/// another port fails the block with `InputError::EventPort`. Notes go as CLAP note events when
/// the port takes them, other messages (and notes on MIDI-only ports) as MIDI events when it takes
/// MIDI; messages the port takes in neither form are dropped.
///
/// [`HostedPlugin::prepare`]: crate::HostedPlugin::prepare
/// [`HostedPlugin::prepare_audio`]: crate::HostedPlugin::prepare_audio
#[derive(Clone)]
pub struct Processor {
    engine: Arc<Mutex<Engine>>,
}

impl std::fmt::Debug for Processor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Processor")
            .field("engine", &Arc::as_ptr(&self.engine))
            .finish_non_exhaustive()
    }
}

impl Processor {
    /// Processes one block. `input` and `output` hold the main port channels after
    /// [`Plugin::prepare`], or every active port's channels in native order after
    /// [`Plugin::prepare_audio`]. `events` go to their requested note input ports: notes as CLAP
    /// note events when the port takes them, other messages (and notes on MIDI-only ports) as MIDI
    /// events when it takes MIDI; the rest are not delivered. `produced` receives the output
    /// events in offset order.
    pub(crate) fn process<S: plughost_core::Sample>(
        &self,
        context: &plughost_core::BlockContext,
        input: &[&[S]],
        output: &mut [&mut [S]],
        automation: &[plughost_core::ParameterChange],
        events: &plughost_core::Events,
        produced: &mut plughost_core::Events,
    ) -> Result<(), ClapError> {
        self.process_audio_impl(context, input, output, automation, events, produced)
    }

    pub(crate) fn mpe_zones(&self) -> Vec<[CarriedZone; 2]> {
        lock(&self.engine).mpe_zones()
    }

    pub(crate) fn set_mpe_zones(&self, zones: &[[CarriedZone; 2]]) {
        let mut engine = lock(&self.engine);
        engine.mpe_zones = zones.to_vec();
        if let Some(mpe) = engine
            .prepared
            .as_mut()
            .and_then(|prepared| prepared.mpe.as_mut())
        {
            mpe.set_zones(zones);
        }
    }
}

/// A restart request stops processing until the plugin is prepared again, which is also how a
/// CLAP plugin changes its latency.
fn timing(processor: &PluginAudioProcessor<Host>, prepared: &Prepared) -> PluginTiming {
    let mut timing = PluginTiming::new(prepared.latency, prepared.tail);
    timing.restart_required = processor.access_shared_handler(|shared| {
        shared.restart_requested.load(Ordering::Relaxed)
            || shared.latency_changed.load(Ordering::Relaxed)
    });
    timing
}

/// The tail the plugin reports, read as its audio thread under the engine lock: as it activates,
/// after a block in which it reported a change, which CLAP does from the audio thread, and when
/// the owning thread reads the timing.
fn read_tail(processor: &mut PluginAudioProcessor<Host>) -> Tail {
    let Some(extension) = processor.access_shared_handler(|shared| shared.extensions().tail) else {
        return Tail::Samples(0);
    };
    let tail = {
        let _audit = plughost_core::audit::query();
        in_audio_context(|| extension.get(&processor.plugin_handle()))
    };
    if tail.is_infinite() {
        Tail::Infinite
    } else {
        Tail::Samples(tail.to_raw())
    }
}

fn state_context(
    purpose: plughost_core::StatePurpose,
) -> Result<clack_extensions::state_context::StateContextType, ClapError> {
    use clack_extensions::state_context::StateContextType;
    Ok(match purpose {
        plughost_core::StatePurpose::Project => StateContextType::ForProject,
        plughost_core::StatePurpose::Preset => StateContextType::ForPreset,
        plughost_core::StatePurpose::Duplicate => StateContextType::ForDuplicate,
        _ => return Err(ClapError::StatePurposeUnsupported),
    })
}

#[cfg(all(test, feature = "vst3"))]
mod layout_tests {
    use super::*;
    use vst3::Steinberg::Vst::*;

    /// The CLAP speaker of each VST3 speaker that has one.
    fn clap_speaker(speaker: Speaker) -> Option<SurroundChannel> {
        use SurroundChannel::*;
        [
            (kSpeakerL, FrontLeft),
            (kSpeakerR, FrontRight),
            (kSpeakerC, FrontCenter),
            (kSpeakerLfe, LowFrequency),
            (kSpeakerLs, BackLeft),
            (kSpeakerRs, BackRight),
            (kSpeakerCs, BackCenter),
            (kSpeakerLc, FrontLeftCenter),
            (kSpeakerRc, FrontRightCenter),
            (kSpeakerSl, SideLeft),
            (kSpeakerSr, SideRight),
            (kSpeakerTfl, TopFrontLeft),
            (kSpeakerTfr, TopFrontRight),
            (kSpeakerTrl, TopBackLeft),
            (kSpeakerTrr, TopBackRight),
            (kSpeakerTsl, TopSideLeft),
            (kSpeakerTsr, TopSideRight),
        ]
        .into_iter()
        .find(|&(vst3, _)| vst3 == speaker)
        .map(|(_, clap)| clap)
    }

    #[test]
    fn surround_orders_are_the_speakers_of_the_vst3_arrangements() {
        let surround = Layout::ALL
            .into_iter()
            .filter(|&layout| layout.channels() > 2 && !is_ambisonic(layout));
        for layout in surround {
            let arrangement = crate::vst3::audio::arrangement(layout).unwrap();
            let speakers: Option<Vec<_>> = (0..64)
                .map(|bit| 1u64 << bit)
                .filter(|speaker| arrangement & speaker != 0)
                .map(clap_speaker)
                .collect();
            assert_eq!(surround_order(layout), speakers.as_deref(), "{layout:?}");
        }
    }
}

#[cfg(test)]
mod kind_tests {
    use super::*;

    #[test]
    fn features_declare_the_kind() {
        for (features, expected) in [
            (&["audio-effect"][..], PluginKind::Effect),
            (&["note-effect"], PluginKind::MidiEffect),
            (&["audio-effect", "note-effect"], PluginKind::MusicEffect),
            (&["instrument", "note-effect"], PluginKind::Instrument),
            (
                &["instrument", "audio-effect", "note-effect"],
                PluginKind::Instrument,
            ),
            (&[], PluginKind::Effect),
        ] {
            let features: Vec<String> = features.iter().map(|f| (*f).to_owned()).collect();
            assert_eq!(kind(&features), expected, "{features:?}");
        }
    }
}
