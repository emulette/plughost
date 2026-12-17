//! The CLAP side of the test plugin: the same delay, but [`LATENCY`] long at 48 kHz and
//! proportional to the sample rate at others, so a host that reads the latency before activation
//! gets it wrong; plus a gain parameter kept in the state, so parameter changes and state round
//! trips can be tested, a range parameter that, set while inactive, doubles the gain's range
//! and announces it with `params.rescan`, and a tail parameter whose change, with a block or a
//! flush between blocks, the plugin reports from its audio thread. The `thread-check` variant
//! checks the thread of each call CLAP assigns to the main or the audio thread.

use std::collections::VecDeque;
use std::ffi::CStr;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use clack_extensions::audio_ports::{
    AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, AudioPortType, PluginAudioPorts,
    PluginAudioPortsImpl,
};
use clack_extensions::gui::HostGui;
use clack_extensions::latency::{HostLatency, PluginLatency, PluginLatencyImpl};
use clack_extensions::log::{HostLog, LogSeverity};
use clack_extensions::note_ports::{
    NoteDialect, NoteDialects, NotePortInfo, NotePortInfoWriter, PluginNotePorts,
    PluginNotePortsImpl,
};
use clack_extensions::params::{
    HostParams, ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, ParamRescanFlags,
    PluginAudioProcessorParams, PluginMainThreadParams, PluginParams,
};
use clack_extensions::state::{HostState, PluginState, PluginStateImpl};
use clack_extensions::state_context::{
    PluginStateContext, PluginStateContextImpl, StateContextType,
};
use clack_extensions::tail::{HostTail, PluginTail, PluginTailImpl, TailLength};
use clack_extensions::thread_check::HostThreadCheck;
use clack_plugin::entry::prelude::*;
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};
use clack_plugin::utils::Cookie;

use crate::variant::{Variant, variant};
use crate::{LATENCY, state_payload};

const GAIN: ClapId = ClapId::new(0);
const RANGE: ClapId = ClapId::new(1);
/// The `editor` variant's report of its editor's keyboard focus: whether the host focused its
/// view, and whether keys reach it.
const EDITOR_FOCUS: ClapId = ClapId::new(15);
/// The `editor` variant's count of editor sizes it refused.
const REFUSED_SIZES: ClapId = ClapId::new(16);
/// Set on the `editor` variant, what its editor does next to the helper application or its
/// window, as a user would.
const EDITOR_WINDOW: ClapId = ClapId::new(17);
/// The `editor` variant's report of whether its application said it was active after the
/// editor tried to activate it.
const APPLICATION_ACTIVE: ClapId = ClapId::new(18);
/// The `editor` variant's count of editor sizes it accepted.
const ACCEPTED_SIZES: ClapId = ClapId::new(40);
/// How many characters the `editor` variant's text view holds.
const TEXT_LENGTH: ClapId = ClapId::new(41);
/// The frames the `editor` variant's editor drew: one per frame of its display link while its
/// window can be seen.
const EDITOR_FRAMES: ClapId = ClapId::new(42);
/// The `meters` variant's meters, which report their values every block, and its count of the
/// host's parameter value reads.
const METERS: u32 = 200;
const VALUE_READS: ClapId = ClapId::new(15);
/// The `slotted-choice` variant's choice of [`CHOICES`] in eight slots.
const MODE: ClapId = ClapId::new(15);
/// The `slotted-choice` variant's choice that ignores writes and stays on its last.
const IGNORED: ClapId = ClapId::new(16 + crate::SLOTTED_LEVELS);
/// The highest slot of the `slotted-choice` variant's choices.
const LAST_SLOT: f64 = 7.0;
const CHOICES: [&str; 4] = ["A", "B", "C", "D"];
/// The `late-state` variant's first level its state leaves out; the others follow.
const UNKEPT: ClapId = ClapId::new(15);
/// The `late-state` variant's choice, of [`CHOICES`], that its state keeps, after its levels.
const KEPT: ClapId = ClapId::new(15 + UNKEPT_LEVELS);
const UNKEPT_LEVELS: u32 = 6;

/// The choice a slot reads as: one past the last reads as the last.
fn choice(slot: f64) -> f64 {
    slot.round().clamp(0.0, (CHOICES.len() - 1) as f64)
}
static VALUE_READS_SEEN: AtomicU64 = AtomicU64::new(0);

/// The `timers` variant's report of calls for a removed timer.
const REMOVED_TIMER_CALLS: ClapId = ClapId::new(15);

fn id() -> String {
    format!("com.studio.plughost.test-delay.{:x}", variant().id())
}

pub struct TestPlugin;

impl Plugin for TestPlugin {
    type AudioProcessor<'a> = Processor<'a>;
    type Shared<'a> = Shared;
    type MainThread<'a> = MainThread<'a>;

    fn declare_extensions(builder: &mut PluginExtensions<Self>, _shared: Option<&Shared>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginLatency>()
            .register::<PluginParams>()
            .register::<PluginState>();
        if variant() != Variant::Sleepwalk {
            builder.register::<PluginTail>();
        }
        if variant() != Variant::NoopReset {
            builder.register::<PluginStateContext>();
        }
        if variant() == Variant::Timers {
            builder.register::<clack_extensions::timer::PluginTimer>();
        }
        if matches!(variant(), Variant::MpePorts | Variant::ThreadCheck) {
            builder.register::<PluginNotePorts>();
        }
        if variant() == Variant::Semantics {
            builder.register::<clack_extensions::remote_controls::PluginRemoteControls>();
        }
        if variant() == Variant::TrackInfo {
            builder.register::<clack_extensions::track_info::PluginTrackInfo>();
        }
        if variant() == Variant::ThreadPool {
            builder.register::<clack_extensions::thread_pool::PluginThreadPool>();
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if matches!(
            variant(),
            Variant::Editor | Variant::Repaint | Variant::LyingSize | Variant::Resizable
        ) {
            builder.register::<clack_extensions::gui::PluginGui>();
        }
    }
}

impl DefaultPluginFactory for TestPlugin {
    fn get_descriptor() -> PluginDescriptor {
        PluginDescriptor::new(&id(), variant().name())
    }

    fn new_shared(host: HostSharedHandle<'_>) -> Result<Shared, PluginError> {
        if variant() == Variant::SlowLoad {
            std::thread::sleep(crate::LOAD);
        }
        if let Some(log) = host.get_extension::<HostLog>() {
            for severity in [
                LogSeverity::Debug,
                LogSeverity::Info,
                LogSeverity::Warning,
                LogSeverity::Error,
                LogSeverity::Fatal,
                LogSeverity::HostMisbehaving,
                LogSeverity::PluginMisbehaving,
            ] {
                log.log(&host, severity, c"fixture initialized");
            }
        }
        Ok(Shared {
            thread_check: host.get_extension(),
            has_log: host.get_extension::<HostLog>().is_some(),
            checks: AtomicU32::new(0),
            wrong_threads: AtomicU32::new(0),
            active: AtomicBool::new(false),
            active_port_scans: AtomicU32::new(0),
            stall_endpoint: matches!(
                variant(),
                Variant::StallMainThread | Variant::StallInProcess
            )
            .then(|| {
                host.name()
                    .and_then(|name| name.to_str().ok())
                    .and_then(|name| name.parse().ok())
            })
            .flatten(),
            gui_requests_accepted: host.get_extension::<HostGui>().map(|gui| {
                [
                    gui.request_show(&host).is_ok(),
                    gui.request_hide(&host).is_ok(),
                ]
            }),
            identity: [host.name(), host.vendor(), host.version()]
                .map(|s| s.map(|s| s.to_bytes().to_vec()).unwrap_or_default()),
            saved_context: AtomicU32::new(0),
            loaded_context: AtomicU32::new(0),
            tail: AtomicU32::new(if variant() == Variant::Ringing {
                LATENCY as u32 + crate::RING_SAMPLES
            } else {
                0
            }),
            restart_mode: AtomicU32::new(0),
            restart_later: AtomicBool::new(false),
            activated: AtomicBool::new(false),
            probe: AtomicU32::new(0),
            clock: AtomicU64::new(0),
            gain: AtomicU64::new(1.0f64.to_bits()),
            slotted: std::iter::once(3.0f64)
                .chain(std::iter::repeat_n(0.5, crate::SLOTTED_LEVELS as usize))
                .map(|value| AtomicU64::new(value.to_bits()))
                .collect(),
            late: std::array::from_fn(|_| AtomicU64::new(0)),
            held: Mutex::default(),
            gain_max: AtomicU64::new(1.0f64.to_bits()),
            latency: AtomicU32::new(0),
            editor_focus: Arc::new(AtomicU32::new(0)),
            refused_sizes: AtomicU32::new(0),
            accepted_sizes: AtomicU32::new(0),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            set_size: std::sync::Mutex::new(None),
            removed_timer_calls: AtomicU32::new(0),
            timer_calls: AtomicU32::new(0),
            system_timer_calls: Arc::new(AtomicU32::new(0)),
            flush_calls: AtomicU32::new(0),
            tail_reads: AtomicU32::new(0),
            transport_flags: AtomicU32::new(0),
            transport_tempo: AtomicU64::new(0),
            transport_meter: AtomicU32::new(0),
            transport_seconds: AtomicU64::new(0),
            transport_beats: AtomicU64::new(0),
            preset_pages: AtomicBool::new(false),
            track: Mutex::new(crate::track_info::UNTOLD.to_owned()),
            tasks: crate::thread_pool::Tasks::default(),
            first_rate: std::sync::OnceLock::new(),
        })
    }

    fn new_main_thread<'a>(
        host: HostMainThreadHandle<'a>,
        shared: &'a Shared,
    ) -> Result<MainThread<'a>, PluginError> {
        let timers = (variant() == Variant::Timers)
            .then(|| crate::timers::Timers::register(&host))
            .flatten();
        Ok(MainThread {
            timers,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            _system_timer: (variant() == Variant::Timers).then(|| {
                crate::system_timer::SystemTimer::new(Arc::clone(&shared.system_timer_calls))
            }),
            shared,
            params: host.get_extension(),
            host,
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            editor: Default::default(),
        })
    }
}

pub struct Shared {
    thread_check: Option<HostThreadCheck>,
    has_log: bool,
    checks: AtomicU32,
    wrong_threads: AtomicU32,
    /// Between activation and deactivation, when CLAP forbids the host to scan ports.
    active: AtomicBool,
    /// Port scans the `thread-check` variant saw while active.
    active_port_scans: AtomicU32,
    stall_endpoint: Option<std::net::SocketAddr>,
    saved_context: AtomicU32,
    loaded_context: AtomicU32,
    gui_requests_accepted: Option<[bool; 2]>,
    identity: [Vec<u8>; 3],
    gain: AtomicU64,
    probe: AtomicU32,
    tail: AtomicU32,
    restart_mode: AtomicU32,
    /// A restart mode edit flushed between blocks, whose restart the main thread asks for.
    restart_later: AtomicBool,
    /// Whether the instance activated before; at gain 43 it activates only once.
    activated: AtomicBool,
    clock: AtomicU64,
    /// The upper end of the gain's range: 1, or 2 once the range parameter is set.
    gain_max: AtomicU64,
    /// The delay at the active sample rate, set on activation.
    latency: AtomicU32,
    /// What the `editor` variant's editor received, reported as `editor::FOCUS`.
    editor_focus: Arc<AtomicU32>,
    /// How often the `editor` variant's editor refused a size, reported as `REFUSED_SIZES`.
    pub(crate) refused_sizes: AtomicU32,
    /// How often the `editor` variant's editor accepted a size, reported as `ACCEPTED_SIZES`.
    pub(crate) accepted_sizes: AtomicU32,
    /// The size the host last set on the `resizable` variant's editor, which it reports.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(crate) set_size: std::sync::Mutex<Option<(u32, u32)>>,
    /// Calls the `timers` variant received for a timer it had removed, reported as
    /// `REMOVED_TIMER_CALLS`.
    pub(crate) removed_timer_calls: AtomicU32,
    pub(crate) timer_calls: AtomicU32,
    system_timer_calls: Arc<AtomicU32>,
    flush_calls: AtomicU32,
    tail_reads: AtomicU32,
    /// The `transport` variant's last processed transport: its flags, with
    /// [`TRANSPORT_RECEIVED`] set once one came, and its tempo, meter, and song position.
    transport_flags: AtomicU32,
    transport_tempo: AtomicU64,
    transport_meter: AtomicU32,
    transport_seconds: AtomicU64,
    transport_beats: AtomicU64,
    /// The `semantics` variant loaded a state, or took a parameter while inactive, and gives the
    /// preset's remote controls page.
    pub(crate) preset_pages: AtomicBool,
    /// The track the host told, as the `track-info` variant gives it.
    pub(crate) track: Mutex<String>,
    /// The `thread-pool` variant's tasks.
    pub(crate) tasks: crate::thread_pool::Tasks,
    /// The sample rate of the instance's first activation, as bits.
    first_rate: std::sync::OnceLock<u64>,
    /// The `slotted-choice` variant's mode, as the choice it reads as, and its levels.
    slotted: Vec<AtomicU64>,
    /// The `late-state` variant's levels, then its kept choice.
    late: [AtomicU64; UNKEPT_LEVELS as usize + 1],
    /// The audio the `noop-reset` variant held as it deactivated.
    held: Mutex<[VecDeque<f32>; 2]>,
}

/// Set in `transport_flags` once a transport came; CLAP's own flags use the low bits.
const TRANSPORT_RECEIVED: u32 = 1 << 31;

/// The thread CLAP assigns a plugin function to.
#[derive(Clone, Copy)]
enum Thread {
    Main,
    Audio,
}

impl Shared {
    /// The `thread-check` variant logs a host misbehaving, naming `function`, when the host's
    /// thread check says the calling thread is not `thread`.
    fn check(&self, host: &HostSharedHandle, thread: Thread, function: &str) {
        if variant() != Variant::ThreadCheck {
            return;
        }
        self.checks.fetch_add(1, Ordering::Relaxed);
        let Some(check) = self.thread_check else {
            return;
        };
        let on = (check.is_main_thread(host), check.is_audio_thread(host));
        // CLAP allows the main and audio thread to coincide during offline processing.
        let correct = match thread {
            Thread::Main => on.0 == Some(true),
            Thread::Audio => on.1 == Some(true),
        };
        if !correct {
            self.wrong_threads.fetch_add(1, Ordering::Relaxed);
            if let Some(log) = host.get_extension::<HostLog>()
                && let Ok(message) =
                    std::ffi::CString::new(format!("{}{function}", crate::errors::WRONG_THREAD))
            {
                log.log(host, LogSeverity::HostMisbehaving, &message);
            }
        }
    }

    fn gain(&self) -> f64 {
        f64::from_bits(self.gain.load(Ordering::Relaxed))
    }

    fn gain_max(&self) -> f64 {
        f64::from_bits(self.gain_max.load(Ordering::Relaxed))
    }

    fn apply(&self, events: &InputEvents) {
        for event in events {
            if let Some(CoreEventSpace::ParamValue(change)) = event.as_core_event()
                && change.param_id() == Some(ClapId::new(7))
            {
                self.probe
                    .store(u32::from(change.value() >= 0.5), Ordering::Relaxed);
            }
            if let Some(CoreEventSpace::ParamValue(change)) = event.as_core_event()
                && change.param_id() == Some(GAIN)
            {
                self.gain.store(change.value().to_bits(), Ordering::Relaxed);
            }
            if let Some(CoreEventSpace::ParamValue(change)) = event.as_core_event()
                && variant() == Variant::LateState
                && let Some(id) = change.param_id()
                && (UNKEPT.get()..=KEPT.get()).contains(&id.get())
            {
                self.late[(id.get() - UNKEPT.get()) as usize]
                    .store(change.value().to_bits(), Ordering::Relaxed);
            }
            if let Some(CoreEventSpace::ParamValue(change)) = event.as_core_event()
                && variant() == Variant::SlottedChoice
                && let Some(id) = change.param_id()
                && (MODE.get()..IGNORED.get()).contains(&id.get())
            {
                let value = if id == MODE {
                    choice(change.value())
                } else {
                    change.value()
                };
                self.slotted[(id.get() - MODE.get()) as usize]
                    .store(value.to_bits(), Ordering::Relaxed);
            }
        }
    }
}

impl PluginShared<'_> for Shared {}

pub struct MainThread<'a> {
    pub(crate) shared: &'a Shared,
    pub(crate) host: HostMainThreadHandle<'a>,
    pub(crate) timers: Option<crate::timers::Timers>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    _system_timer: Option<crate::system_timer::SystemTimer>,
    params: Option<HostParams>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    editor: crate::editor::Slot,
}

impl Drop for MainThread<'_> {
    fn drop(&mut self) {
        if variant() == Variant::CrashOnDestroy {
            std::process::abort();
        }
    }
}

impl MainThread<'_> {
    fn check(&self, function: &str) {
        self.shared
            .check(&self.host.shared(), Thread::Main, function);
    }

    /// A port scan, which CLAP allows only while the plugin is inactive.
    fn scan(&self, function: &str) {
        self.check(function);
        if variant() == Variant::ThreadCheck && self.shared.active.load(Ordering::Relaxed) {
            self.shared
                .active_port_scans
                .fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl MainThread<'_> {
    pub(crate) fn editor(&self) -> &crate::editor::Slot {
        &self.editor
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn focus(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.shared.editor_focus)
    }
}

impl<'a> PluginMainThread<'a, Shared> for MainThread<'a> {
    /// Holds up the host's main thread once, as a modal dialog would.
    fn on_main_thread(&self) {
        self.check("on_main_thread");
        static STALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if variant() == Variant::StallMainThread && !STALLED.swap(true, Ordering::Relaxed) {
            crate::stall::stall(self.shared.stall_endpoint);
        }
        if self.shared.restart_later.swap(false, Ordering::Relaxed) {
            self.host.shared().request_restart();
        }
    }
}

impl PluginAudioPortsImpl for MainThread<'_> {
    fn count(&self, _is_input: bool) -> u32 {
        self.scan("audio_ports.count");
        1
    }

    fn get(&self, index: u32, is_input: bool, writer: &mut AudioPortInfoWriter) {
        self.scan("audio_ports.get");
        if index == 0 {
            writer.set(&AudioPortInfo {
                id: ClapId::new(0),
                name: if is_input { b"Input" } else { b"Output" },
                channel_count: 2,
                flags: AudioPortFlags::IS_MAIN,
                port_type: Some(AudioPortType::STEREO),
                in_place_pair: None,
            });
        }
    }
}

impl PluginLatencyImpl for MainThread<'_> {
    fn get(&self) -> u32 {
        self.check("latency.get");
        self.shared.latency.load(Ordering::Relaxed)
    }
}

impl PluginNotePortsImpl for MainThread<'_> {
    fn count(&self, _input: bool) -> u32 {
        self.scan("note_ports.count");
        1
    }
    fn get(&self, index: u32, _input: bool, writer: &mut NotePortInfoWriter) {
        self.scan("note_ports.get");
        if index == 0 {
            writer.set(&NotePortInfo {
                id: ClapId::new(0),
                name: b"MPE",
                supported_dialects: NoteDialects::MIDI_MPE,
                preferred_dialect: Some(NoteDialect::MidiMpe),
            });
        }
    }
}

impl PluginMainThreadParams for MainThread<'_> {
    fn count(&self) -> u32 {
        self.check("params.count");
        15 + u32::from(matches!(
            variant(),
            Variant::Editor | Variant::Timers | Variant::FlushRequest | Variant::ThreadCheck
        )) + 27 * u32::from(variant() == Variant::Editor)
            + 3 * u32::from(variant() == Variant::Timers)
            + 5 * u32::from(variant() == Variant::ThreadCheck)
            + (1 + METERS) * u32::from(variant() == Variant::Meters)
            + (2 + crate::SLOTTED_LEVELS) * u32::from(variant() == Variant::SlottedChoice)
            + (UNKEPT_LEVELS + 1) * u32::from(variant() == Variant::LateState)
    }

    fn get_info(&self, index: u32, info: &mut ParamInfoWriter) {
        self.check("params.get_info");
        match index {
            15.. if variant() == Variant::LateState && index < KEPT.get() => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_AUTOMATABLE,
                cookie: Cookie::empty(),
                name: b"Unkept level",
                module: b"",
                min_value: 0.0,
                max_value: 1.0,
                default_value: 0.0,
            }),
            _ if variant() == Variant::LateState && index == KEPT.get() => info.set(&ParamInfo {
                id: KEPT,
                flags: ParamInfoFlags::IS_STEPPED | ParamInfoFlags::IS_AUTOMATABLE,
                cookie: Cookie::empty(),
                name: b"Kept",
                module: b"",
                min_value: 0.0,
                max_value: (CHOICES.len() - 1) as f64,
                default_value: 0.0,
            }),
            15 if variant() == Variant::SlottedChoice => info.set(&ParamInfo {
                id: MODE,
                flags: ParamInfoFlags::IS_STEPPED | ParamInfoFlags::IS_AUTOMATABLE,
                cookie: Cookie::empty(),
                name: b"Mode",
                module: b"",
                min_value: 0.0,
                max_value: LAST_SLOT,
                default_value: 3.0,
            }),
            16.. if variant() == Variant::SlottedChoice && index < IGNORED.get() => {
                info.set(&ParamInfo {
                    id: ClapId::new(index),
                    flags: ParamInfoFlags::IS_AUTOMATABLE,
                    cookie: Cookie::empty(),
                    name: b"Level",
                    module: b"",
                    min_value: 0.0,
                    max_value: 1.0,
                    default_value: 0.5,
                });
            }
            _ if variant() == Variant::SlottedChoice && index == IGNORED.get() => {
                info.set(&ParamInfo {
                    id: IGNORED,
                    flags: ParamInfoFlags::IS_STEPPED | ParamInfoFlags::IS_AUTOMATABLE,
                    cookie: Cookie::empty(),
                    name: b"Ignored",
                    module: b"",
                    min_value: 0.0,
                    max_value: LAST_SLOT,
                    default_value: 3.0,
                });
            }
            15 if variant() == Variant::Meters => info.set(&ParamInfo {
                id: VALUE_READS,
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Parameter value reads",
                module: b"",
                min_value: 0.0,
                max_value: 1e12,
                default_value: 0.0,
            }),
            16.. if variant() == Variant::Meters && index < 16 + METERS => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_READONLY,
                cookie: Cookie::empty(),
                name: b"Meter",
                module: b"",
                min_value: 0.0,
                max_value: 1.0,
                default_value: 0.0,
            }),
            16..=20 if variant() == Variant::ThreadCheck => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: match index {
                    16 => b"Host thread check present",
                    17 => b"Host log present",
                    18 => b"Thread checks",
                    19 => b"Wrong thread calls",
                    _ => b"Port scans while active",
                },
                module: b"",
                min_value: 0.0,
                max_value: if index < 18 { 1.0 } else { 1_000_000.0 },
                default_value: 0.0,
            }),
            15 if variant() == Variant::ThreadCheck => info.set(&ParamInfo {
                id: ClapId::new(15),
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Tail reads",
                module: b"",
                min_value: 0.0,
                max_value: 1_000_000.0,
                default_value: 0.0,
            }),
            16..=18 if variant() == Variant::Timers => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: match index {
                    16 => b"Timer calls",
                    17 => b"System timer calls",
                    _ => b"Timer calls accepted off the main thread",
                },
                module: b"",
                min_value: 0.0,
                max_value: 1_000_000.0,
                default_value: 0.0,
            }),
            15 if variant() == Variant::FlushRequest => info.set(&ParamInfo {
                id: ClapId::new(15),
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Flush calls",
                module: b"",
                min_value: 0.0,
                max_value: 1000.0,
                default_value: 0.0,
            }),
            15 if variant() == Variant::Timers => info.set(&ParamInfo {
                id: REMOVED_TIMER_CALLS,
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Removed timer calls",
                module: b"",
                min_value: 0.0,
                max_value: 1000.0,
                default_value: 0.0,
            }),
            18 if variant() == Variant::Editor => info.set(&ParamInfo {
                id: APPLICATION_ACTIVE,
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Application active",
                module: b"",
                min_value: 0.0,
                max_value: 1.0,
                default_value: 0.0,
            }),
            19..=39 if variant() == Variant::Editor => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Editor input",
                module: b"",
                min_value: -1_000_000.0,
                max_value: 1_000_000.0,
                default_value: 0.0,
            }),
            17 if variant() == Variant::Editor => info.set(&ParamInfo {
                id: EDITOR_WINDOW,
                flags: ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Editor window action",
                module: b"",
                min_value: 0.0,
                max_value: 32.0,
                default_value: 0.0,
            }),
            42 if variant() == Variant::Editor => info.set(&ParamInfo {
                id: EDITOR_FRAMES,
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Editor frames",
                module: b"",
                min_value: 0.0,
                max_value: 1e12,
                default_value: 0.0,
            }),
            41 if variant() == Variant::Editor => info.set(&ParamInfo {
                id: TEXT_LENGTH,
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Text length",
                module: b"",
                min_value: 0.0,
                max_value: 1_000_000.0,
                default_value: 0.0,
            }),
            40 if variant() == Variant::Editor => info.set(&ParamInfo {
                id: ACCEPTED_SIZES,
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Accepted editor sizes",
                module: b"",
                min_value: 0.0,
                max_value: 1_000_000.0,
                default_value: 0.0,
            }),
            16 if variant() == Variant::Editor => info.set(&ParamInfo {
                id: REFUSED_SIZES,
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Refused editor sizes",
                module: b"",
                min_value: 0.0,
                max_value: 1_000_000.0,
                default_value: 0.0,
            }),
            15 => info.set(&ParamInfo {
                id: EDITOR_FOCUS,
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: b"Editor focus",
                module: b"",
                min_value: 0.0,
                max_value: 3.0,
                default_value: 0.0,
            }),
            13..=14 => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_READONLY
                    | ParamInfoFlags::IS_STEPPED
                    | ParamInfoFlags::IS_ENUM,
                cookie: Cookie::empty(),
                name: if index == 13 {
                    b"Constant"
                } else {
                    b"Large list"
                },
                module: b"",
                min_value: if index == 13 { 5.0 } else { 0.0 },
                max_value: if index == 13 { 5.0 } else { 999.0 },
                default_value: if index == 13 { 5.0 } else { 0.0 },
            }),
            11..=12 => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_READONLY | ParamInfoFlags::IS_STEPPED,
                cookie: Cookie::empty(),
                name: if index == 11 {
                    b"Saved context"
                } else {
                    b"Loaded context"
                },
                module: b"",
                min_value: 0.0,
                max_value: 3.0,
                default_value: 0.0,
            }),
            0 => info.set(&ParamInfo {
                id: GAIN,
                flags: if variant() == Variant::Modulation {
                    ParamInfoFlags::IS_AUTOMATABLE | ParamInfoFlags::IS_MODULATABLE
                } else {
                    ParamInfoFlags::IS_AUTOMATABLE
                },
                cookie: Cookie::empty(),
                name: b"Gain",
                module: b"Effects/Delay",
                min_value: 0.0,
                max_value: self.shared.gain_max(),
                default_value: 1.0,
            }),
            1 => info.set(&ParamInfo {
                id: RANGE,
                flags: ParamInfoFlags::IS_STEPPED | ParamInfoFlags::IS_ENUM,
                cookie: Cookie::empty(),
                name: b"Gain Range",
                module: b"",
                min_value: 0.0,
                max_value: 1.0,
                default_value: 0.0,
            }),
            2..=4 => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_READONLY,
                cookie: Cookie::empty(),
                name: &self.shared.identity[index as usize - 2],
                module: b"",
                min_value: 0.0,
                max_value: 1.0,
                default_value: 0.0,
            }),
            9..=10 => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_STEPPED | ParamInfoFlags::IS_AUTOMATABLE,
                cookie: Cookie::empty(),
                name: if index == 9 {
                    b"Tail samples"
                } else {
                    b"Restart mode"
                },
                module: b"",
                min_value: 0.0,
                max_value: if index == 9 { 32.0 } else { 2.0 },
                default_value: 0.0,
            }),
            7..=8 => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: if index == 7 {
                    ParamInfoFlags::IS_STEPPED | ParamInfoFlags::IS_AUTOMATABLE
                } else {
                    ParamInfoFlags::IS_READONLY
                },
                cookie: Cookie::empty(),
                name: if index == 7 {
                    b"Transport probe"
                } else {
                    b"Processed frames"
                },
                module: b"",
                min_value: 0.0,
                max_value: if index == 7 { 1.0 } else { 1_000_000.0 },
                default_value: 0.0,
            }),
            5..=6 => info.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_READONLY,
                cookie: Cookie::empty(),
                name: if index == 5 {
                    b"Show request accepted"
                } else {
                    b"Hide request accepted"
                },
                module: b"",
                min_value: 0.0,
                max_value: 1.0,
                default_value: 0.0,
            }),
            _ => {}
        }
    }

    fn get_value(&self, id: ClapId) -> Option<f64> {
        self.check("params.get_value");
        if variant() == Variant::LateState && (UNKEPT.get()..=KEPT.get()).contains(&id.get()) {
            return Some(f64::from_bits(
                self.shared.late[(id.get() - UNKEPT.get()) as usize].load(Ordering::Relaxed),
            ));
        }
        if variant() == Variant::SlottedChoice && (MODE.get()..=IGNORED.get()).contains(&id.get()) {
            return Some(if id == IGNORED {
                3.0
            } else {
                f64::from_bits(
                    self.shared.slotted[(id.get() - MODE.get()) as usize].load(Ordering::Relaxed),
                )
            });
        }
        if variant() == Variant::Meters {
            let reads = VALUE_READS_SEEN.fetch_add(1, Ordering::Relaxed) + 1;
            if id == VALUE_READS {
                return Some(reads as f64);
            }
            if (16..16 + METERS).contains(&id.get()) {
                return Some(0.5);
            }
        }
        if variant() == Variant::ThreadCheck {
            match id.get() {
                16 => return Some(f64::from(self.shared.thread_check.is_some())),
                17 => return Some(f64::from(self.shared.has_log)),
                18 => return Some(f64::from(self.shared.checks.load(Ordering::Relaxed))),
                19 => return Some(f64::from(self.shared.wrong_threads.load(Ordering::Relaxed))),
                20 => {
                    return Some(f64::from(
                        self.shared.active_port_scans.load(Ordering::Relaxed),
                    ));
                }
                _ => {}
            }
        }
        if id.get() == 15 && variant() == Variant::ThreadCheck {
            return Some(f64::from(self.shared.tail_reads.load(Ordering::Relaxed)));
        }
        if id.get() == 15 && variant() == Variant::FlushRequest {
            return Some(f64::from(self.shared.flush_calls.load(Ordering::Relaxed)));
        }
        if id.get() == 17 && variant() == Variant::Timers {
            return Some(f64::from(
                self.shared.system_timer_calls.load(Ordering::Relaxed),
            ));
        }
        if id.get() == 18
            && let Some(timers) = &self.timers
        {
            return Some(f64::from(timers.accepted_off_main_thread));
        }
        if id.get() == 16 && variant() == Variant::Timers {
            return Some(f64::from(self.shared.timer_calls.load(Ordering::Relaxed)));
        }
        if id == REMOVED_TIMER_CALLS && variant() == Variant::Timers {
            return Some(f64::from(
                self.shared.removed_timer_calls.load(Ordering::Relaxed),
            ));
        }
        if id == EDITOR_FOCUS && variant() == Variant::Editor {
            return Some(f64::from(self.shared.editor_focus.load(Ordering::Relaxed)));
        }
        if id == REFUSED_SIZES && variant() == Variant::Editor {
            return Some(f64::from(self.shared.refused_sizes.load(Ordering::Relaxed)));
        }
        if id == EDITOR_FRAMES && variant() == Variant::Editor {
            #[cfg(target_os = "macos")]
            return Some(crate::editor::frames());
            #[cfg(not(target_os = "macos"))]
            return Some(0.0);
        }
        if id == TEXT_LENGTH && variant() == Variant::Editor {
            #[cfg(target_os = "macos")]
            return Some(crate::editor::text_length());
            #[cfg(not(target_os = "macos"))]
            return Some(0.0);
        }
        if id == ACCEPTED_SIZES && variant() == Variant::Editor {
            return Some(f64::from(
                self.shared.accepted_sizes.load(Ordering::Relaxed),
            ));
        }
        if id == EDITOR_WINDOW && variant() == Variant::Editor {
            return Some(0.0);
        }
        #[cfg(target_os = "macos")]
        if (19..=39).contains(&id.get()) && variant() == Variant::Editor {
            return Some(crate::editor::input(id.get() - 19));
        }
        if id == APPLICATION_ACTIVE && variant() == Variant::Editor {
            #[cfg(target_os = "macos")]
            return Some(f64::from(crate::editor::application_active()));
            #[cfg(not(target_os = "macos"))]
            return Some(0.0);
        }
        if id.get() == 13 {
            return Some(5.0);
        }
        if id.get() == 14 {
            return Some(0.0);
        }
        if id.get() == 11 {
            return Some(f64::from(self.shared.saved_context.load(Ordering::Relaxed)));
        }
        if id.get() == 12 {
            return Some(f64::from(
                self.shared.loaded_context.load(Ordering::Relaxed),
            ));
        }
        if id.get() == 9 {
            return Some(f64::from(self.shared.tail.load(Ordering::Relaxed)));
        }
        if id.get() == 10 {
            return Some(f64::from(self.shared.restart_mode.load(Ordering::Relaxed)));
        }
        if id.get() == 7 {
            return Some(f64::from(self.shared.probe.load(Ordering::Relaxed)));
        }
        if id.get() == 8 {
            return Some(self.shared.clock.load(Ordering::Relaxed) as f64);
        }
        if (5..=6).contains(&id.get()) {
            return self
                .shared
                .gui_requests_accepted
                .map(|accepted| f64::from(accepted[id.get() as usize - 5]));
        }
        if (2..=4).contains(&id.get()) {
            return Some(0.0);
        }
        match id {
            GAIN => Some(self.shared.gain()),
            RANGE => Some(if self.shared.gain_max() > 1.0 {
                1.0
            } else {
                0.0
            }),
            _ => None,
        }
    }

    fn value_to_text(
        &self,
        id: ClapId,
        value: f64,
        writer: &mut ParamDisplayWriter,
    ) -> std::fmt::Result {
        self.check("params.value_to_text");
        if variant() == Variant::TrackInfo {
            return writer.write_str(&self.shared.track.lock().unwrap());
        }
        if variant() == Variant::ThreadPool {
            return writer.write_str(self.shared.tasks.runner());
        }
        if variant() == Variant::SlottedChoice && (id == MODE || id == IGNORED) {
            return writer.write_str(CHOICES[choice(value) as usize]);
        }
        if id.get() == 14 {
            return write!(writer, "Item {}", value as i64);
        }
        if id == RANGE {
            return writer.write_str(if value < 0.5 { "Normal" } else { "Double" });
        }
        write!(writer, "{value:.3}")
    }

    fn text_to_value(&self, _id: ClapId, text: &CStr) -> Option<f64> {
        self.check("params.text_to_value");
        text.to_str().ok()?.trim().parse().ok()
    }

    /// Runs while inactive, when a range change is allowed.
    fn flush(&self, input: &InputEvents, output: &mut OutputEvents) {
        self.check("params.flush (inactive)");
        self.shared.apply(input);
        report_edits(input, output);
        if variant() == Variant::Semantics && !input.is_empty() {
            crate::remote_controls::loaded(self);
        }
        if input
            .iter()
            .any(|event| matches!(event.as_core_event(), Some(CoreEventSpace::ParamValue(_))))
            && let Some(state) = self.host.get_extension::<HostState>()
        {
            state.mark_dirty(&self.host);
        }
        for event in input {
            #[cfg(target_os = "macos")]
            if let Some(CoreEventSpace::ParamValue(change)) = event.as_core_event()
                && change.param_id() == Some(EDITOR_WINDOW)
                && let Some(editor) = &*self.editor().borrow()
            {
                editor.act(change.value() as u32);
            }
            #[cfg(target_os = "windows")]
            if let Some(CoreEventSpace::ParamValue(change)) = event.as_core_event()
                && change.param_id() == Some(EDITOR_WINDOW)
                && self.editor().borrow().is_some()
            {
                self.act(change.value() as u32);
            }
            if let Some(CoreEventSpace::ParamValue(change)) = event.as_core_event()
                && change.param_id() == Some(RANGE)
            {
                let max: f64 = if change.value() >= 0.5 { 2.0 } else { 1.0 };
                self.shared.gain_max.store(max.to_bits(), Ordering::Relaxed);
                if let Some(params) = &self.params {
                    params.rescan(&self.host, ParamRescanFlags::ALL);
                }
            }
        }
    }
}

/// Whether the `unrecoverable` variant saved its state, which it does once.
static SAVED_ONCE: AtomicBool = AtomicBool::new(false);

impl PluginStateImpl for MainThread<'_> {
    fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
        self.check("state.save");
        if variant() == Variant::Unrecoverable && SAVED_ONCE.swap(true, Ordering::Relaxed) {
            crate::fail();
        }
        output.write_all(&self.shared.gain().to_le_bytes())?;
        if variant() == Variant::LateState {
            let kept = &self.shared.late[UNKEPT_LEVELS as usize];
            output.write_all(&kept.load(Ordering::Relaxed).to_le_bytes())?;
        }
        if variant() == Variant::LargeState {
            state_payload::write(self.shared.gain(), |bytes| {
                let _ = output.write_all(bytes);
            });
        }
        // The last transport, little-endian: flags (u32), tempo (f64), meter numerator and
        // denominator (u16 each), and song position in seconds and in beats (f64 each).
        if variant() == Variant::Transport {
            let shared = &self.shared;
            let meter = shared.transport_meter.load(Ordering::Relaxed);
            output.write_all(&shared.transport_flags.load(Ordering::Relaxed).to_le_bytes())?;
            output.write_all(&shared.transport_tempo.load(Ordering::Relaxed).to_le_bytes())?;
            output.write_all(&((meter >> 16) as u16).to_le_bytes())?;
            output.write_all(&(meter as u16).to_le_bytes())?;
            output.write_all(
                &shared
                    .transport_seconds
                    .load(Ordering::Relaxed)
                    .to_le_bytes(),
            )?;
            output.write_all(&shared.transport_beats.load(Ordering::Relaxed).to_le_bytes())?;
        }
        // The frames due to its editor, little-endian (u64), the seconds since the first (f64),
        // and the frames it presented (u64).
        if variant() == Variant::Repaint {
            #[cfg(target_os = "macos")]
            let (frames, seconds, presented) = (
                crate::editor::frames() as u64,
                crate::editor::painting_seconds(),
                crate::metal_layer::presented(),
            );
            #[cfg(not(target_os = "macos"))]
            let (frames, seconds, presented) = (0u64, 0.0f64, 0u64);
            output.write_all(&frames.to_le_bytes())?;
            output.write_all(&seconds.to_le_bytes())?;
            output.write_all(&presented.to_le_bytes())?;
        }
        Ok(())
    }

    fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
        self.check("state.load");
        if variant() == Variant::Unrecoverable {
            return Err(PluginError::Message(crate::errors::UNRECOVERABLE_STATE));
        }
        let mut bytes = [0; 8];
        let read = input.read_exact(&mut bytes);
        if read.is_err() && variant() == Variant::CrashOnTruncatedState {
            crate::fail();
        }
        read?;
        if variant() == Variant::LateState {
            let mut kept = [0; 8];
            input.read_exact(&mut kept)?;
            self.shared.late[UNKEPT_LEVELS as usize]
                .store(u64::from_le_bytes(kept), Ordering::Relaxed);
            return Ok(());
        }
        self.shared
            .gain
            .store(f64::from_le_bytes(bytes).to_bits(), Ordering::Relaxed);
        if f64::from_le_bytes(bytes) < 0.0 {
            return Err(PluginError::Message(crate::errors::PARTIAL_STATE));
        }
        if variant() == Variant::Semantics {
            crate::remote_controls::loaded(self);
        }
        Ok(())
    }
}

impl PluginStateContextImpl for MainThread<'_> {
    fn save(
        &self,
        output: &mut OutputStream,
        context: StateContextType,
    ) -> Result<(), PluginError> {
        self.shared
            .saved_context
            .store(context.to_raw(), Ordering::Relaxed);
        PluginStateImpl::save(self, output)
    }
    fn load(&self, input: &mut InputStream, context: StateContextType) -> Result<(), PluginError> {
        self.shared
            .loaded_context
            .store(context.to_raw(), Ordering::Relaxed);
        PluginStateImpl::load(self, input)
    }
}

pub struct Processor<'a> {
    host: HostAudioProcessorHandle<'a>,
    log: Option<HostLog>,
    shared: &'a Shared,
    lines: [VecDeque<f32>; 2],
    rate: f64,
    start_attempted: bool,
    /// The `subnormal-cost` variant's decaying level of its input.
    level: f32,
    /// The `ringing` variant's last output of each channel.
    rings: [f32; 2],
    /// The frames the `lfo` variant processed, which set its LFO's phase.
    lfo_frames: u64,
    /// The `modulation` variant's modulation of its gain, which lasts until the next one.
    modulation: f64,
}

impl<'a> PluginAudioProcessor<'a, Shared, MainThread<'a>> for Processor<'a> {
    fn activate(
        host: HostAudioProcessorHandle<'a>,
        main_thread: &MainThread<'a>,
        shared: &'a Shared,
        config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        shared.check(&host.shared(), Thread::Main, "activate");
        if shared.gain() == 42.0 {
            return Err(PluginError::Message(crate::errors::PREPARE_STATE));
        }
        if shared.activated.swap(true, Ordering::Relaxed) && shared.gain() == 43.0 {
            return Err(PluginError::Message(crate::errors::REACTIVATE_STATE));
        }
        let restart_mode = shared.restart_mode.load(Ordering::Relaxed);
        // The `sticky-latency` variant keeps the rate it first activated at for its latency.
        let first_rate = shared
            .first_rate
            .get_or_init(|| config.sample_rate.to_bits());
        let rate = if variant() == Variant::StickyLatency {
            f64::from_bits(*first_rate)
        } else {
            config.sample_rate
        };
        let latency = if variant() == Variant::Lfo {
            0
        } else {
            (LATENCY as f64 * rate / 48_000.0).round() as usize + 32 * restart_mode as usize
        };
        shared.latency.store(latency as u32, Ordering::Relaxed);
        if let Some(extension) = main_thread.host.get_extension::<HostLatency>() {
            extension.changed(&main_thread.host);
        }
        if restart_mode == 2 {
            host.shared().request_restart();
        }
        if variant() == Variant::FlushRequest {
            host.get_extension::<HostParams>()
                .unwrap()
                .request_flush(&host.shared());
        }
        shared.active.store(true, Ordering::Relaxed);
        // Empty but for the `noop-reset` variant.
        let mut lines = std::mem::take(&mut *shared.held.lock().unwrap());
        for line in &mut lines {
            line.resize(latency, 0.0);
        }
        Ok(Processor {
            level: 0.0,
            rings: [0.0; 2],
            lfo_frames: 0,
            modulation: 0.0,
            start_attempted: false,
            rate: config.sample_rate,
            log: host.get_extension(),
            host,
            shared,
            lines,
        })
    }

    fn process(
        &mut self,
        process: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        self.check("process");
        // The thread check's reports must not be lost to a full log.
        if variant() != Variant::ThreadCheck
            && let Some(log) = self.log
        {
            for _ in 0..256 {
                log.log(
                    &self.host.shared(),
                    LogSeverity::Warning,
                    c"fixture process log",
                );
            }
        }
        match variant() {
            Variant::HangInProcess => hang_while_logging(self.log, self.host.shared()),
            Variant::StallMainThread => self.host.shared().request_callback(),
            Variant::StallInProcess => {
                static CALLS: AtomicU32 = AtomicU32::new(0);
                if CALLS.fetch_add(1, Ordering::Relaxed) == crate::STALL_AT {
                    crate::stall::stall(self.shared.stall_endpoint);
                }
            }
            Variant::CrashInProcess => crate::fail(),
            Variant::SlowProcess => {
                static CALLS: AtomicU32 = AtomicU32::new(0);
                if CALLS.fetch_add(1, Ordering::Relaxed) % crate::SLOW_EVERY
                    == crate::SLOW_EVERY - 1
                {
                    std::thread::sleep(crate::SLOW_FOR);
                }
            }
            Variant::BusyProcess => {
                let started = std::time::Instant::now();
                while started.elapsed() < crate::BUSY_FOR {
                    std::hint::spin_loop();
                }
            }
            _ => {}
        }
        let count = audio.frames_count() as u64;
        self.shared
            .clock
            .store(process.steady_time.unwrap_or(0) + count, Ordering::Relaxed);
        if variant() == Variant::Transport
            && let Some(time) = process.transport
        {
            let shared = &self.shared;
            shared
                .transport_flags
                .store(time.flags.bits() | TRANSPORT_RECEIVED, Ordering::Relaxed);
            shared
                .transport_tempo
                .store(time.tempo.to_bits(), Ordering::Relaxed);
            shared.transport_meter.store(
                u32::from(time.time_signature_numerator) << 16
                    | u32::from(time.time_signature_denominator),
                Ordering::Relaxed,
            );
            shared.transport_seconds.store(
                time.song_pos_seconds.to_float().to_bits(),
                Ordering::Relaxed,
            );
            shared
                .transport_beats
                .store(time.song_pos_beats.to_float().to_bits(), Ordering::Relaxed);
        }
        let mut gain = self.shared.gain();
        let mut gains = vec![(gain + self.modulation) as f32; count as usize];
        for event in events.input {
            if let Some(CoreEventSpace::ParamValue(change)) = event.as_core_event()
                && change.param_id() == Some(GAIN)
            {
                // The `block-start-automation` variant takes a change from the start of its block.
                let from = if variant() == Variant::BlockStartAutomation {
                    0
                } else {
                    change.header().time() as usize
                };
                gain = change.value();
                gains[from..].fill((gain + self.modulation) as f32);
            }
            if let Some(CoreEventSpace::ParamMod(modulation)) = event.as_core_event()
                && variant() == Variant::Modulation
                && modulation.param_id() == Some(GAIN)
            {
                self.modulation = modulation.amount();
                gains[modulation.header().time() as usize..].fill((gain + self.modulation) as f32);
            }
        }
        if variant() == Variant::ThreadPool {
            let share = crate::thread_pool::run(self.shared, &mut self.host);
            gains.iter_mut().for_each(|gain| *gain *= share);
        }
        self.shared.apply(events.input);
        report_edits(events.input, events.output);
        self.apply_timing(events.input, false);
        if variant() == Variant::Meters {
            let level = (self.shared.clock.load(Ordering::Relaxed) % 1000) as f64 / 1000.0;
            for id in 16..16 + METERS {
                let _ = events.output.try_push(
                    clack_plugin::events::event_types::ParamValueEvent::new(
                        0,
                        ClapId::new(id),
                        clack_plugin::events::Pckn::match_all(),
                        level,
                    ),
                );
            }
        }
        // The `block-steps` and `faint-steps` variants' gain steps at every block boundary.
        static BLOCKS: AtomicU32 = AtomicU32::new(0);
        let step = match variant() {
            Variant::BlockSteps | Variant::FaintSteps
                if !BLOCKS.fetch_add(1, Ordering::Relaxed).is_multiple_of(2) =>
            {
                1.0
            }
            Variant::BlockSteps => crate::BLOCK_STEP,
            Variant::FaintSteps => crate::FAINT_STEP,
            _ => 1.0,
        };
        // The `endless` and `sleepwalk` variants' hum, counted in samples from their first block.
        static HUMMED: AtomicU64 = AtomicU64::new(0);
        let hummed = HUMMED.fetch_add(count, Ordering::Relaxed);
        // The blocks the `sleepwalk` variant processed, whose parity picks its process status.
        static WALKED: AtomicU64 = AtomicU64::new(0);
        let walked = WALKED.fetch_add(1, Ordering::Relaxed);
        let level = &mut self.level;
        for mut port in &mut audio {
            let Some(channels) = port.channels()?.into_f32() else {
                continue;
            };
            for (channel, ((pair, line), ring)) in channels
                .into_iter()
                .zip(self.lines.iter_mut())
                .zip(self.rings.iter_mut())
                .enumerate()
            {
                let mut index = 0;
                let probe = self.shared.probe.load(Ordering::Relaxed) != 0;
                let rate = self.rate;
                let lfo_frames = self.lfo_frames;
                let mut delay = |sample: f32| {
                    let sample = if probe {
                        process.transport.map_or(-1.0, |time| {
                            use clack_plugin::events::event_types::TransportFlags;
                            if !time.flags.contains(
                                TransportFlags::HAS_BEATS_TIMELINE | TransportFlags::HAS_TEMPO,
                            ) {
                                return -2.0;
                            }
                            let advance = if time.flags.contains(TransportFlags::IS_PLAYING) {
                                index as f64 / rate * time.tempo / 60.0
                            } else {
                                0.0
                            };
                            if channel == 1 {
                                return ((time.song_pos_seconds.to_float() * rate
                                    + if time.flags.contains(TransportFlags::IS_PLAYING) {
                                        index as f64
                                    } else {
                                        0.0
                                    })
                                    / 10_000.0
                                    + (process.steady_time.unwrap_or(0) as f64 + index as f64)
                                        / 100_000_000.0)
                                    as f32;
                            }
                            if (time.song_pos_beats.to_float() + advance).rem_euclid(1.0) < 0.25 {
                                f32::from(time.time_signature_numerator) / 4.0
                                    * if time.flags.contains(TransportFlags::IS_LOOP_ACTIVE) {
                                        0.5
                                    } else {
                                        1.0
                                    }
                            } else {
                                0.0
                            }
                        })
                    } else {
                        sample
                    };
                    if variant() == Variant::SubnormalCost {
                        *level = crate::SUBNORMAL_DECAY * *level + sample.abs();
                    }
                    let gain = gains[index];
                    let hum = (hummed + index as u64) as f64 * crate::HUM_PITCH / rate;
                    index += 1;
                    line.push_back(sample);
                    let out = line.pop_front().unwrap_or_default() * gain;
                    match variant() {
                        Variant::BlockSteps | Variant::FaintSteps => out * step,
                        Variant::Hot => out * crate::HOT_GAIN,
                        Variant::Dc => out + crate::DC_OFFSET,
                        Variant::Endless | Variant::Sleepwalk => {
                            out + crate::HUM_LEVEL * (hum * std::f64::consts::TAU).sin() as f32
                        }
                        Variant::UnseededNoise => out + crate::NOISE_LEVEL * noise(),
                        Variant::Square => out * out,
                        Variant::Lfo => {
                            let phase =
                                (lfo_frames + index as u64 - 1) as f64 * crate::LFO_RATE / rate;
                            out * (1.0 + 0.5 * (phase * std::f64::consts::TAU).sin() as f32)
                        }
                        Variant::Ringing => {
                            *ring = out + crate::RING_FEEDBACK * *ring;
                            *ring
                        }
                        _ => out,
                    }
                };
                match pair {
                    ChannelPair::InputOutput(input, output) => {
                        for (sample, out) in input.iter().zip(output.iter_mut()) {
                            *out = delay(*sample);
                        }
                    }
                    ChannelPair::InPlace(buffer) => {
                        for sample in buffer.iter_mut() {
                            *sample = delay(*sample);
                        }
                    }
                    ChannelPair::InputOnly(_) => {}
                    ChannelPair::OutputOnly(buffer) => buffer.fill(0.0),
                }
            }
        }
        self.lfo_frames += count;
        if variant() == Variant::SubnormalCost && self.level.is_subnormal() {
            let started = std::time::Instant::now();
            while started.elapsed() < crate::SUBNORMAL_COST {
                std::hint::spin_loop();
            }
        }
        if variant() == Variant::Sleepwalk {
            return Ok(if walked.is_multiple_of(2) {
                ProcessStatus::Sleep
            } else {
                ProcessStatus::Tail
            });
        }
        Ok(ProcessStatus::ContinueIfNotQuiet)
    }

    fn deactivate(self, main_thread: &MainThread<'a>) {
        main_thread.check("deactivate");
        main_thread.shared.active.store(false, Ordering::Relaxed);
        if variant() == Variant::NoopReset {
            *main_thread.shared.held.lock().unwrap() = self.lines;
        }
    }

    fn start_processing(&mut self) -> Result<(), PluginError> {
        self.check("start_processing");
        if variant() == Variant::StartFailure && !std::mem::replace(&mut self.start_attempted, true)
        {
            return Err(PluginError::Message(crate::errors::FIRST_START));
        }
        Ok(())
    }

    fn stop_processing(&mut self) {
        self.check("stop_processing");
    }

    fn reset(&mut self) {
        self.check("reset");
        if variant() != Variant::NoopReset {
            for line in &mut self.lines {
                line.iter_mut().for_each(|sample| *sample = 0.0);
            }
            self.level = 0.0;
            self.rings = [0.0; 2];
        }
    }
}

/// The `unseeded-noise` variant's noise, uniform in -1 to 1, from one generator for the process,
/// which reset leaves running.
fn noise() -> f32 {
    use std::hash::{BuildHasher, Hasher};
    static STATE: AtomicU64 = AtomicU64::new(0);
    let mut state = STATE.load(Ordering::Relaxed);
    if state == 0 {
        state = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
            | 1;
    }
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    STATE.store(state, Ordering::Relaxed);
    (state >> 40) as f32 / (1u32 << 23) as f32 - 1.0
}

impl Processor<'_> {
    fn check(&self, function: &str) {
        self.shared
            .check(&self.host.shared(), Thread::Audio, function);
    }

    /// Applies the tail and restart mode parameters, reporting a tail change from this audio
    /// thread as CLAP asks, whether the edits arrive with a block or a flush between blocks. A
    /// restart mode edit in a block asks for the restart from this thread; one `flushed` between
    /// blocks asks for it from the main thread, as an editor that changes the latency would.
    fn apply_timing(&mut self, input: &InputEvents, flushed: bool) {
        for event in input {
            if let Some(CoreEventSpace::ParamValue(change)) = event.as_core_event() {
                match change.param_id().map(|id| id.get()) {
                    Some(9) => {
                        self.shared
                            .tail
                            .store(change.value() as u32, Ordering::Relaxed);
                        if let Some(tail) = self.host.get_extension::<HostTail>() {
                            tail.changed(&mut self.host);
                        }
                    }
                    Some(10) => {
                        self.shared
                            .restart_mode
                            .store(change.value() as u32, Ordering::Relaxed);
                        if flushed {
                            self.shared.restart_later.store(true, Ordering::Relaxed);
                            self.host.shared().request_callback();
                        } else {
                            self.host.shared().request_restart();
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

impl PluginAudioProcessorParams for Processor<'_> {
    fn flush(&mut self, input: &InputEvents, output: &mut OutputEvents) {
        self.check("params.flush (active)");
        self.shared.flush_calls.fetch_add(1, Ordering::Relaxed);
        self.shared.apply(input);
        report_edits(input, output);
        self.apply_timing(input, true);
    }
}

/// This fixture reports each gain edit as a native plugin gesture to exercise host delivery.
fn report_edits(input: &InputEvents, output: &mut OutputEvents) {
    use clack_plugin::events::event_types::{ParamGestureBeginEvent, ParamGestureEndEvent};
    for event in input {
        if let Some(CoreEventSpace::ParamValue(change)) = event.as_core_event()
            && change.param_id() == Some(GAIN)
        {
            let time = change.header().time();
            let _ = output.try_push(ParamGestureBeginEvent::new(time, GAIN));
            let _ = output.try_push(change);
            let _ = output.try_push(ParamGestureEndEvent::new(time, GAIN));
        }
    }
}

fn hang_while_logging(log: Option<HostLog>, host: HostSharedHandle<'_>) {
    loop {
        if let Some(log) = log {
            log.log(&host, LogSeverity::Warning, c"fixture hangs while logging");
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// The entry, which fails while the host scans for the scan-failure variants.
pub struct TestEntry(SinglePluginEntry<TestPlugin>);

impl Entry for TestEntry {
    fn new(bundle_path: Option<&CStr>) -> Result<Self, EntryLoadError> {
        crate::log_support_folder();
        if matches!(variant(), Variant::CrashOnScan | Variant::HangOnScan) {
            crate::fail();
        }
        SinglePluginEntry::new(bundle_path).map(TestEntry)
    }

    fn declare_factories<'a>(&'a self, builder: &mut EntryFactories<'a>) {
        self.0.declare_factories(builder);
    }
}

impl Drop for TestEntry {
    fn drop(&mut self) {
        if variant() == Variant::SlowUnload {
            std::thread::sleep(crate::UNLOAD);
        }
    }
}

clack_export_entry!(TestEntry);

impl PluginTailImpl for Processor<'_> {
    fn get(&self) -> TailLength {
        self.shared.tail_reads.fetch_add(1, Ordering::Relaxed);
        TailLength::Finite(self.shared.tail.load(Ordering::Relaxed))
    }
}
