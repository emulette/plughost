use clack_extensions::ambisonic::*;
use clack_extensions::audio_ports::*;
use clack_extensions::audio_ports_activation::*;
use clack_extensions::audio_ports_config::*;
use clack_extensions::configurable_audio_ports::*;
use clack_extensions::latency::{PluginLatency, PluginLatencyImpl};
use clack_extensions::note_ports::{HostNotePorts, NotePortRescanFlags, PluginNotePorts};
use clack_extensions::params::*;
use clack_extensions::state::*;
use clack_extensions::surround::*;
use clack_plugin::entry::prelude::*;
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};
use clack_plugin::utils::Cookie;
use std::ffi::CStr;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::sync::{Mutex, MutexGuard};
#[path = "clap_audio.rs"]
mod audio;
#[path = "clap_events.rs"]
mod events;
#[path = "clap_ports.rs"]
mod ports;
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}
pub(crate) struct Fixture;
/// A main port layout the host applied through configurable ports.
#[derive(Clone, PartialEq)]
enum Main {
    Surround(Vec<SurroundChannel>),
    /// Channels of ACN-ordered, SN3D-normalized ambisonics.
    Ambisonic(u32),
}
pub(crate) struct Shared {
    values: Mutex<[f64; 2]>,
    configuration: Mutex<u32>,
    /// Replaces the selected configuration's main ports until another is selected.
    main: Mutex<Option<Main>>,
    active: Mutex<[[bool; 2]; 2]>,
    /// A restored state added the second note output port.
    extra_port: std::sync::atomic::AtomicBool,
    /// A restored state renamed the main audio ports and the first note input port.
    renamed: std::sync::atomic::AtomicBool,
    /// How often the host read the gain's value, which the `routing-faults` bundle reports as
    /// the value of its `GAIN_READS` parameter.
    gain_reads: std::sync::atomic::AtomicU64,
}
impl Shared {
    fn apply(&self, input: &InputEvents) {
        for event in input {
            if let Some(CoreEventSpace::ParamValue(value)) = event.as_core_event()
                && let Some(id) = value.param_id()
                && id.get() < 2
            {
                lock(&self.values)[id.get() as usize] = value.value();
            }
        }
    }
}
impl PluginShared<'_> for Shared {}
pub(crate) struct MainThread<'a> {
    shared: &'a Shared,
    host: HostMainThreadHandle<'a>,
}
impl<'a> PluginMainThread<'a, Shared> for MainThread<'a> {}
impl Plugin for Fixture {
    type Shared<'a> = Shared;
    type MainThread<'a> = MainThread<'a>;
    type AudioProcessor<'a> = audio::Processor<'a>;
    fn declare_extensions(builder: &mut PluginExtensions<Self>, _shared: Option<&Shared>) {
        if !FIXED_PORTS.load(std::sync::atomic::Ordering::Relaxed) {
            builder.register::<PluginAudioPortsActivation>();
        }
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginAudioPortsConfig>()
            .register::<PluginAudioPortsConfigInfo>()
            .register::<PluginNotePorts>()
            .register::<PluginSurround>()
            .register::<PluginAmbisonic>()
            .register::<PluginConfigurableAudioPorts>()
            .register::<PluginParams>()
            .register::<PluginState>();
        if LATENCY_VARIANT.load(std::sync::atomic::Ordering::Relaxed) {
            builder.register::<PluginLatency>();
        }
    }
}
impl PluginLatencyImpl for MainThread<'_> {
    fn get(&self) -> u32 {
        match lock(&self.shared.values)[0] {
            0.0 => 0,
            gain if gain < 0.5 => 2 * crate::LATENCY,
            _ => crate::LATENCY,
        }
    }
}
impl DefaultPluginFactory for Fixture {
    fn get_descriptor() -> PluginDescriptor {
        PluginDescriptor::new("com.studio.plughost.test-routing", "plughost test routing")
            .with_features([if NOTE_EFFECT.load(std::sync::atomic::Ordering::Relaxed) {
                clack_plugin::plugin::features::NOTE_EFFECT
            } else {
                clack_plugin::plugin::features::AUDIO_EFFECT
            }])
    }
    fn new_shared(_host: HostSharedHandle<'_>) -> Result<Shared, PluginError> {
        Ok(Shared {
            values: Mutex::new([1.0, 0.0]),
            configuration: Mutex::new(101),
            main: Mutex::new(None),
            active: Mutex::new([[true; 2]; 2]),
            extra_port: std::sync::atomic::AtomicBool::new(false),
            renamed: std::sync::atomic::AtomicBool::new(false),
            gain_reads: std::sync::atomic::AtomicU64::new(0),
        })
    }
    fn new_main_thread<'a>(
        host: HostMainThreadHandle<'a>,
        shared: &'a Shared,
    ) -> Result<MainThread<'a>, PluginError> {
        Ok(MainThread { shared, host })
    }
}
impl PluginMainThreadParams for MainThread<'_> {
    fn count(&self) -> u32 {
        if COUNTS.load(std::sync::atomic::Ordering::Relaxed) {
            u32::MAX
        } else if FAULTS.load(std::sync::atomic::Ordering::Relaxed) {
            4
        } else {
            2
        }
    }
    fn get_info(&self, index: u32, writer: &mut ParamInfoWriter) {
        if index == 2 && FAULTS.load(std::sync::atomic::Ordering::Relaxed) {
            writer.set(&ParamInfo {
                id: ClapId::new(UNBOUNDED),
                flags: ParamInfoFlags::IS_AUTOMATABLE,
                cookie: Cookie::empty(),
                name: b"Unbounded",
                module: b"",
                min_value: f64::NEG_INFINITY,
                max_value: f64::INFINITY,
                default_value: 0.0,
            });
        } else if index == 3 && FAULTS.load(std::sync::atomic::Ordering::Relaxed) {
            writer.set(&ParamInfo {
                id: ClapId::new(GAIN_READS),
                flags: ParamInfoFlags::IS_READONLY,
                cookie: Cookie::empty(),
                name: b"Gain reads",
                module: b"",
                min_value: 0.0,
                max_value: f64::from(u32::MAX),
                default_value: 0.0,
            });
        } else if index >= 2 && COUNTS.load(std::sync::atomic::Ordering::Relaxed) {
            writer.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_READONLY,
                cookie: Cookie::empty(),
                name: b"Count",
                module: b"",
                min_value: 0.0,
                max_value: 1.0,
                default_value: 0.0,
            });
        } else if index < 2 {
            writer.set(&ParamInfo {
                id: ClapId::new(index),
                flags: ParamInfoFlags::IS_AUTOMATABLE
                    | if index == 1 {
                        ParamInfoFlags::IS_BYPASS | ParamInfoFlags::IS_STEPPED
                    } else {
                        ParamInfoFlags::empty()
                    },
                cookie: Cookie::empty(),
                name: if index == 0 { b"Gain" } else { b"Bypass" },
                module: b"",
                min_value: 0.0,
                max_value: 1.0,
                default_value: if index == 0 { 1.0 } else { 0.0 },
            });
        }
    }
    fn get_value(&self, id: ClapId) -> Option<f64> {
        if id.get() == UNBOUNDED && FAULTS.load(std::sync::atomic::Ordering::Relaxed) {
            return Some(0.0);
        }
        if id.get() == GAIN_READS && FAULTS.load(std::sync::atomic::Ordering::Relaxed) {
            return Some(
                self.shared
                    .gain_reads
                    .load(std::sync::atomic::Ordering::Relaxed) as f64,
            );
        }
        if id.get() == 0 {
            self.shared
                .gain_reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        lock(&self.shared.values).get(id.get() as usize).copied()
    }
    fn value_to_text(
        &self,
        _id: ClapId,
        value: f64,
        writer: &mut ParamDisplayWriter,
    ) -> std::fmt::Result {
        write!(writer, "{value}")
    }
    fn text_to_value(&self, _id: ClapId, text: &CStr) -> Option<f64> {
        text.to_str().ok()?.parse().ok()
    }
    fn flush(&self, input: &InputEvents, _output: &mut OutputEvents) {
        self.shared.apply(input);
    }
}
impl PluginStateImpl for MainThread<'_> {
    fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
        output.write_all(b"PR01")?;
        for value in *lock(&self.shared.values) {
            output.write_all(&value.to_le_bytes())?;
        }
        Ok(())
    }
    fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
        let mut magic = [0; 4];
        input.read_exact(&mut magic)?;
        if &magic != b"PR01" {
            return Err(PluginError::Message(crate::errors::STATE));
        }
        let mut values = [0.0; 2];
        for value in &mut values {
            let mut bytes = [0; 8];
            input.read_exact(&mut bytes)?;
            *value = f64::from_le_bytes(bytes);
        }
        if values
            .iter()
            .any(|value| !value.is_finite() || !(0.0..=1.0).contains(value))
            || values[1].fract() != 0.0
        {
            return Err(PluginError::Message(crate::errors::STATE));
        }
        *lock(&self.shared.values) = values;
        self.shared.extra_port.store(
            FAULTS.load(std::sync::atomic::Ordering::Relaxed) && values[0] == crate::PORTS_GAIN,
            std::sync::atomic::Ordering::Relaxed,
        );
        if let Some(params) = self.host.get_extension::<HostParams>() {
            params.rescan(&self.host, ParamRescanFlags::VALUES);
        }
        // Port names may change while the plugin is active.
        let renamed = values[0] == crate::RENAME_GAIN;
        if self
            .shared
            .renamed
            .swap(renamed, std::sync::atomic::Ordering::Relaxed)
            != renamed
        {
            if let Some(ports) = self.host.get_extension::<HostAudioPorts>() {
                ports.rescan(&self.host, AudioPortRescanFlags::NAMES);
            }
            if let Some(ports) = self.host.get_extension::<HostNotePorts>() {
                ports.rescan(&self.host, NotePortRescanFlags::NAMES);
            }
        }
        Ok(())
    }
}
static FAULTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The `routing-faults` bundle's parameter whose range is the whole real line, which has no
/// normalized form.
const UNBOUNDED: u32 = 2;
/// The `routing-faults` bundle's read-only parameter whose value counts the host's reads of the
/// gain's value.
const GAIN_READS: u32 = 3;
/// The `routing-fixed-ports` bundle leaves out audio port activation, so every port stays active.
static FIXED_PORTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The `routing-untyped` bundle leaves its mono and stereo audio ports' type unset, as CLAP
/// allows, and refuses to activate or deactivate any port, as plugins built on clap-helpers before
/// 2025 do.
static UNTYPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The `routing-counts` bundle reports `u32::MAX` parameters, note outputs that take no dialect
/// and audio port configurations, and describes each of them.
static COUNTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The `routing-restart-on-activate` bundle reports changed parameter values and asks to be
/// restarted each time it activates.
static RESTART_ON_ACTIVATE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// The `routing-note-effect` bundle declares the `note-effect` feature instead of `audio-effect`
/// and has no audio ports.
static NOTE_EFFECT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The `routing-latency` bundle reports a latency of [`crate::LATENCY`] samples, twice that
/// below half gain, and none at zero gain.
static LATENCY_VARIANT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The `routing-mpe` bundle's second note input takes CLAP notes as well as MIDI with MPE.
static MPE_VARIANT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) struct RoutingEntry(SinglePluginEntry<Fixture>);
impl Entry for RoutingEntry {
    fn new(path: Option<&CStr>) -> Result<Self, EntryLoadError> {
        let named = |name: &[u8]| {
            path.is_some_and(|path| path.to_bytes().windows(name.len()).any(|part| part == name))
        };
        FAULTS.store(
            named(b"routing-faults"),
            std::sync::atomic::Ordering::Relaxed,
        );
        FIXED_PORTS.store(
            named(b"routing-fixed-ports"),
            std::sync::atomic::Ordering::Relaxed,
        );
        UNTYPED.store(
            named(b"routing-untyped"),
            std::sync::atomic::Ordering::Relaxed,
        );
        COUNTS.store(
            named(b"routing-counts"),
            std::sync::atomic::Ordering::Relaxed,
        );
        RESTART_ON_ACTIVATE.store(
            named(b"routing-restart-on-activate"),
            std::sync::atomic::Ordering::Relaxed,
        );
        NOTE_EFFECT.store(
            named(b"routing-note-effect"),
            std::sync::atomic::Ordering::Relaxed,
        );
        LATENCY_VARIANT.store(
            named(b"routing-latency"),
            std::sync::atomic::Ordering::Relaxed,
        );
        MPE_VARIANT.store(named(b"routing-mpe"), std::sync::atomic::Ordering::Relaxed);
        SinglePluginEntry::new(path).map(Self)
    }
    fn declare_factories<'a>(&'a self, builder: &mut EntryFactories<'a>) {
        self.0.declare_factories(builder);
    }
}
clack_export_entry!(RoutingEntry);
