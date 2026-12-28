//! Test plugin in VST3 and CLAP from one binary: a stereo effect that delays its input by exactly
//! [`LATENCY`] samples and reports that latency. The VST3 side is a single component that
//! processes 32-bit and 64-bit samples, with a gain kept in its state and mapped to a MIDI
//! controller, a read-only parameter telling the state type the last restored state was marked
//! with, a parameter that switches the gain's MIDI controller (7 or 11) and reports
//! the change with `kMidiCCAssignmentChanged`, and one whose edit in the controller asks for a
//! new bus configuration with `kIoChanged`. Asked for six channels, it answers 6.0 instead
//! of 5.1. The CLAP side scales the delay with
//! the sample rate and adds a gain parameter kept in its state.
//!
//! The binary also plays variants, faulty or with a feature more, each with its own class ID,
//! selected at run time by the name of the module the host loaded. `variants.rs` lists them with
//! what each does.

use std::collections::VecDeque;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};

use vst3::Steinberg::Vst::ControllerNumbers_::{kCtrlExpression, kCtrlVolume};
use vst3::Steinberg::Vst::ParameterInfo_::ParameterFlags_;
use vst3::Steinberg::Vst::RestartFlags_::kMidiCCAssignmentChanged;
use vst3::Steinberg::Vst::{
    BusDirections_, BusInfo, BusInfo_, BusTypes_, CtrlNumber, IAttributeListTrait, IAudioProcessor,
    IAudioProcessorTrait, IComponent, IComponentHandler, IComponentHandlerTrait, IComponentTrait,
    IEditController, IEditControllerTrait, IHostApplication, IHostApplicationTrait, IMidiMapping,
    IMidiMappingTrait, IParamValueQueueTrait, IParameterChangesTrait, IProcessContextRequirements,
    IProcessContextRequirementsTrait, IStreamAttributes, IStreamAttributesTrait, IoMode,
    MediaTypes_, ParamID, ParamValue, ParameterInfo, ProcessData, ProcessSetup, RoutingInfo,
    SpeakerArr, SpeakerArrangement, String128, SymbolicSampleSizes_, TChar,
};
use vst3::Steinberg::{
    FIDString, FUnknown, IBStream, IBStreamTrait, IPlugView, IPluginBaseTrait, IPluginFactory,
    IPluginFactory2, IPluginFactory2Trait, IPluginFactoryTrait, PClassInfo, PClassInfo_,
    PClassInfo2, PFactoryInfo, PFactoryInfo_, TBool, TUID, int16, int32, kInvalidArgument,
    kNotImplemented, kResultFalse, kResultOk, kResultTrue, tresult,
};
use vst3::{Class, ComPtr, ComRef, ComWrapper, uid};
use vst3_enums::{int32, uint32};

mod clap;
mod compatibility;
#[cfg(target_os = "macos")]
mod editor;
#[cfg(target_os = "windows")]
#[path = "editor_windows.rs"]
mod editor;
#[cfg(target_os = "linux")]
#[path = "editor_linux.rs"]
mod editor;
mod editor_gui;
mod errors;
mod mapping_probe;
#[cfg(target_os = "macos")]
mod metal_layer;
mod midi_learn;
#[path = "../../module_stem.rs"]
mod module_stem;
mod program_data;
mod remote_controls;
mod stall;
mod state_payload;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod system_timer;
mod thread_pool;
mod timers;
mod track_info;
mod units;
mod variant;
#[path = "../../vst3_enums.rs"]
mod vst3_enums;

use midi_learn::{Learn, NoLearn};
use variant::{Variant, variant};

/// The delay, and the latency the plugin reports, in samples (for CLAP, at 48 kHz).
pub const LATENCY: usize = 480;
/// The frames the `latency-change` variant processes before it announces its new latency.
pub const LATENCY_CHANGE_AFTER: usize = 2400;
/// The latency the `semantics` variant takes with its low latency mode on.
pub const LOW_LATENCY: usize = 120;
/// The CLAP process call, counted from 0, that the `stall-in-process` variant holds up.
pub const STALL_AT: u32 = 8;
/// The `slow-process` variant's CLAP side sleeps [`SLOW_FOR`] in every `SLOW_EVERY`th process
/// call.
pub const SLOW_EVERY: u32 = 8;
pub const SLOW_FOR: std::time::Duration = std::time::Duration::from_millis(25);
/// The `busy-process` variant's CLAP side spins this long in every process call: well within a
/// realtime quantum of 128 frames or more at 48 kHz.
pub const BUSY_FOR: std::time::Duration = std::time::Duration::from_millis(1);
/// The `subnormal-cost` variant's decay of its level a sample, and how long it spins in a process
/// call while its level is subnormal.
pub const SUBNORMAL_DECAY: f32 = 0.999;
pub const SUBNORMAL_COST: std::time::Duration = std::time::Duration::from_millis(2);
/// The `lfo` variant's LFO, in Hz, which moves its gain between 0.5 and 1.5.
pub const LFO_RATE: f64 = 1.0;
/// The gain the `hot` variant's CLAP side adds, which makes it sound unlike the delay.
pub const HOT_GAIN: f32 = 100.0;
/// The pitch and level of the hum the `sleepwalk` variant's CLAP side adds, input or not.
pub const HUM_PITCH: f64 = 50.0;
pub const HUM_LEVEL: f32 = 1e-3;
/// The level the `generator` variant's CLAP side delays in place of an input.
pub const GENERATED_LEVEL: f32 = 0.25;
/// The sample rates the `rate-limit` variant's CLAP side activates at, in Hz.
pub const TAKEN_RATES: [f64; 2] = [88_200.0, 96_000.0];

/// VST3 parameters: the output gain, the state type the last restored state was marked with
/// (read-only; see [`STATE_TYPES`]), and the MIDI controller mapped to the gain (0: volume, 1:
/// expression).
const GAIN: ParamID = 0;
const STATE_TYPE: ParamID = 1;
/// The state types the `State Type` parameter tells apart, at its steps after the first, which
/// is a state with none: a preset.
const STATE_TYPES: [&str; 3] = ["Project", "Default", "TrackPreset"];
const GAIN_CONTROLLER: ParamID = 2;
const HOST_NAME: ParamID = 3;
const PROGRAM: ParamID = 6;
const EVENT_PROBE: ParamID = 7;
const RESTART_PROBE: ParamID = 8;
/// The `semantics` variant's twelfth parameter, which it names `LowLatencyMode` and which
/// lowers its latency to [`LOW_LATENCY`] the next time it activates.
const LOW_LATENCY_MODE: ParamID = 11;
const PARAMETERS: [(&str, i32, ParamValue, i32); 12] = [
    ("Gain", 0, 1.0, ParameterFlags_::kCanAutomate),
    ("State Type", 3, 0.0, ParameterFlags_::kIsReadOnly),
    ("Gain Controller", 1, 0.0, ParameterFlags_::kIsList),
    ("Host Name", 0, 0.0, ParameterFlags_::kIsReadOnly),
    ("Transport probe", 1, 0.0, ParameterFlags_::kCanAutomate),
    ("Processed frames", 0, 0.0, ParameterFlags_::kIsReadOnly),
    (
        "Program",
        2,
        0.0,
        ParameterFlags_::kIsProgramChange | ParameterFlags_::kIsList,
    ),
    ("Event probe", 1, 0.0, ParameterFlags_::kCanAutomate),
    ("Restart probe", 1, 0.0, 0),
    (
        "Tail samples",
        32,
        0.0,
        ParameterFlags_::kCanAutomate | ParameterFlags_::kIsWrapAround,
    ),
    ("Concurrent mapping", 1, 0.0, ParameterFlags_::kIsReadOnly),
    ("Low latency", 1, 0.0, ParameterFlags_::kCanAutomate),
];

/// The parameters a variant lists: the `semantics` variant has a twelfth.
fn parameter_count() -> usize {
    if variant() == Variant::Semantics {
        PARAMETERS.len()
    } else {
        PARAMETERS.len() - 1
    }
}

fn class_id() -> TUID {
    uid(0x706C7567, 0x686F7374, 0x44656C61, variant().id())
}

/// Stops the process the way a crashing plugin does, or never returns, the way a plugin stuck in
/// a dialog or a deadlock does.
fn fail() {
    if matches!(
        variant(),
        Variant::CrashInProcess | Variant::CrashOnScan | Variant::Unrecoverable
    ) {
        std::process::abort();
    }
    // The lifetime harness opts into a real descendant before this native call stops returning.
    let _descendant = std::env::var_os("PLUGHOST_TEST_DESCENDANT").map(|executable| {
        let directory = std::env::var_os("PLUGHOST_TEST_LIFETIME_DIR").expect(errors::DESCENDANT);
        std::fs::write(
            std::path::Path::new(&directory).join("helper.pid"),
            std::process::id().to_string(),
        )
        .expect(errors::DESCENDANT);
        std::process::Command::new(executable)
            .args(["--exact", "--ignored", "--nocapture", "lifetime_descendant"])
            .spawn()
            .expect(errors::DESCENDANT)
    });
    loop {
        #[expect(
            clippy::disallowed_methods,
            reason = "the fault is a call that never returns"
        )]
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn copy_c(text: &str, out: &mut [c_char]) {
    for (byte, slot) in text.bytes().chain(std::iter::once(0)).zip(out.iter_mut()) {
        *slot = byte as c_char;
    }
}

fn copy_wide(text: &str, out: &mut [TChar]) {
    for (unit, slot) in text
        .encode_utf16()
        .chain(std::iter::once(0))
        .zip(out.iter_mut())
    {
        *slot = unit;
    }
}

struct Delay<L: Learn = NoLearn> {
    mapping_probe: mapping_probe::Probe,
    host_name: Mutex<String>,
    lines: Mutex<Vec<VecDeque<f64>>>,
    /// The gain the processor applies, as delivered with parameter changes or restored state.
    gain: Mutex<f64>,
    tail: Mutex<u32>,
    /// Controller values, normalized, indexed by parameter ID.
    values: Mutex<[ParamValue; PARAMETERS.len()]>,
    handler: Mutex<Option<ComPtr<IComponentHandler>>>,
    /// The `semantics` controller distinguishes a program selection from a state update.
    editing_program: AtomicBool,
    /// The main buses' arrangement: stereo, or 6.0 after a six-channel proposal.
    arrangement: Mutex<SpeakerArrangement>,
    /// The delay since the plugin last activated, and the frames processed so far; the
    /// `latency-change` variant doubles the delay once those reach `LATENCY_CHANGE_AFTER`.
    latency: Mutex<(usize, usize)>,
    /// The lifecycle calls the `float-mode` variant saw run with subnormal numbers not flushed.
    unflushed: AtomicU32,
    /// The `start-failure` variant failed its first block.
    failed_once: std::sync::atomic::AtomicBool,
    /// A state was restored whose gain the `skip-empty-blocks` variant has not reported yet.
    gain_restored: std::sync::atomic::AtomicBool,
    /// The `thread-check` variant is in `process`.
    processing: std::sync::atomic::AtomicBool,
    /// The queries the `thread-check` variant took while in `process`, which VST3 allows only
    /// on the UI thread while the processor does not process.
    queries_while_processing: AtomicU32,
    /// The thread that created the plugin, the only one VST3 lets call the edit controller.
    owner: std::thread::ThreadId,
    /// What the `midi-learn` variant's MIDI learn was given.
    learn: L,
    /// The track the host told, as the `track-info` variant gives it.
    track: Mutex<String>,
    /// The gain of each factory program, which the program's data holds.
    programs: Mutex<[f64; 3]>,
}

// SAFETY: the component handler is only called from the thread the host calls the controller on.
unsafe impl<L: Learn> Send for Delay<L> {}
// SAFETY: as for Send: every field shared between threads is a mutex, an atomic or immutable.
unsafe impl<L: Learn> Sync for Delay<L> {}

impl<L: Learn> Delay<L> {
    /// A query VST3 allows only while the processor does not process. The `thread-check`
    /// variant stays in it a little, so a query a host makes beside `process` overlaps it.
    fn queried(&self) {
        if variant() != Variant::ThreadCheck {
            return;
        }
        let before = self.processing.load(Ordering::SeqCst);
        #[expect(
            clippy::disallowed_methods,
            reason = "a query takes long enough for processing on another thread to begin in it"
        )]
        std::thread::sleep(std::time::Duration::from_micros(50));
        if before || self.processing.load(Ordering::SeqCst) {
            self.queries_while_processing.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn new() -> Delay<L> {
        Delay {
            mapping_probe: mapping_probe::Probe::default(),
            host_name: Mutex::new(String::new()),
            lines: Mutex::new(vec![VecDeque::from(vec![0.0; LATENCY]); 2]),
            gain: Mutex::new(1.0),
            tail: Mutex::new(0),
            values: Mutex::new(PARAMETERS.map(|(_, _, default, _)| default)),
            handler: Mutex::new(None),
            editing_program: AtomicBool::new(false),
            arrangement: Mutex::new(SpeakerArr::kStereo),
            latency: Mutex::new((LATENCY, 0)),
            unflushed: AtomicU32::new(0),
            failed_once: std::sync::atomic::AtomicBool::new(false),
            gain_restored: std::sync::atomic::AtomicBool::new(false),
            processing: std::sync::atomic::AtomicBool::new(false),
            queries_while_processing: AtomicU32::new(0),
            owner: std::thread::current().id(),
            learn: L::default(),
            track: Mutex::new(track_info::UNTOLD.to_owned()),
            programs: Mutex::new(program_data::GAINS),
        }
    }

    /// Counts a `float-mode` lifecycle call that runs with subnormal numbers not flushed.
    fn check_float_mode(&self) {
        if variant() != Variant::FloatMode {
            return;
        }
        // The product is zero only when the processor flushes subnormal results.
        let product = std::hint::black_box(f32::MIN_POSITIVE / 2.0) * std::hint::black_box(1.0f32);
        if product != 0.0 {
            self.unflushed.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Reads the gain from a state stream.
    ///
    /// # Safety
    ///
    /// `state` is a valid stream, or null, for the duration of the call.
    unsafe fn read_gain(state: *mut IBStream) -> Option<f64> {
        // SAFETY: the caller passes a valid stream or null, which gives `None`.
        let stream = unsafe { ComRef::from_raw(state) }?;
        let mut bytes = [0u8; 8];
        let mut read = 0;
        // SAFETY: `stream` is live for this call and `bytes` has room for the 8 bytes asked for.
        let result = unsafe { stream.read(bytes.as_mut_ptr().cast(), 8, &mut read) };
        (result == kResultOk && read == 8).then(|| f64::from_le_bytes(bytes))
    }

    /// The step of [`STATE_TYPE`] for the state type the stream's attributes mark it with: 0 for
    /// none, else one past its index in [`STATE_TYPES`].
    ///
    /// # Safety
    ///
    /// `state` is a valid stream, or null, for the duration of the call.
    unsafe fn state_type(state: *mut IBStream) -> usize {
        // SAFETY: the caller passes a valid stream or null, which gives `None`.
        let Some(attributes) = unsafe { ComRef::from_raw(state) }
            .and_then(|stream| stream.cast::<IStreamAttributes>())
            // SAFETY: `stream` is live and returns its attribute list, or null, which gives `None`.
            .and_then(|stream| unsafe { ComRef::from_raw(stream.getAttributes()) })
        else {
            return 0;
        };
        let mut value: [TChar; 64] = [0; 64];
        // SAFETY: `value` has room for the size passed and the key is a NUL-terminated string.
        let found = unsafe {
            attributes.getString(
                c"StateType".as_ptr(),
                value.as_mut_ptr(),
                size_of_val(&value) as u32,
            )
        } == kResultOk;
        if !found {
            return 0;
        }
        STATE_TYPES
            .iter()
            .position(|name| {
                let name: Vec<TChar> = name.encode_utf16().chain([0]).collect();
                value.starts_with(&name)
            })
            .map_or(0, |index| index + 1)
    }

    /// Takes the last gain change of the block.
    ///
    /// # Safety
    ///
    /// `data`'s parameter change list is valid, or null, for the duration of the call.
    unsafe fn apply_changes(&self, data: &ProcessData) {
        // SAFETY: the caller passes a valid change list or null, which gives `None`.
        let Some(changes) = (unsafe { ComRef::from_raw(data.inputParameterChanges) }) else {
            return;
        };
        // SAFETY: `changes` is a live change list for this call.
        for index in 0..unsafe { changes.getParameterCount() } {
            // SAFETY: `changes` is live and the index is below its count; a null queue gives
            // `None`.
            let Some(queue) = (unsafe { ComRef::from_raw(changes.getParameterData(index)) }) else {
                continue;
            };
            // SAFETY: `queue` is a live queue of `changes`.
            let points = unsafe { queue.getPointCount() };
            let (mut offset, mut value) = (0, 0.0);
            if points > 0
                // SAFETY: `queue` is live, the point index is below its count, and both outputs are
                // locals.
                && unsafe { queue.getPoint(points - 1, &mut offset, &mut value) } == kResultOk
            {
                // SAFETY: `queue` is a live queue of `changes`.
                match unsafe { queue.getParameterId() } {
                    GAIN => *lock(&self.gain) = value,
                    PROGRAM => *lock(&self.gain) = self.program_gain(value),
                    _ => {}
                }
            }
        }
    }

    /// Delays each of the two channels and applies `gains`, one per frame.
    ///
    /// # Safety
    ///
    /// `inputs` and `outputs` each hold two channel pointers, each to `frames` samples of type `S`.
    unsafe fn run<S: Copy + Into<f64>>(
        &self,
        inputs: *mut *mut S,
        outputs: *mut *mut S,
        frames: usize,
        from_f64: fn(f64) -> S,
        context: Option<&vst3::Steinberg::Vst::ProcessContext>,
        gains: &[f64],
    ) {
        let mut lines = lock(&self.lines);
        let probe = lock(&self.values)[4] >= 0.5;
        for (channel, line) in lines.iter_mut().enumerate() {
            // SAFETY: the host passes `frames` samples in each of the bus's channels, which
            // `process_block` checked are two on each side.
            let (input, output) = unsafe {
                (
                    std::slice::from_raw_parts(*inputs.add(channel), frames),
                    std::slice::from_raw_parts_mut(*outputs.add(channel), frames),
                )
            };
            for (index, (sample, out)) in input.iter().zip(output.iter_mut()).enumerate() {
                let value = if probe {
                    context.map_or(-1.0, |time| {
                        use vst3::Steinberg::Vst::ProcessContext_::StatesAndFlags_ as Flags;
                        let valid = uint32(Flags::kProjectTimeMusicValid | Flags::kTempoValid);
                        if time.state & valid != valid {
                            return -2.0;
                        }
                        let advance = if time.state & uint32(Flags::kPlaying) != 0 {
                            index as f64 / time.sampleRate * time.tempo / 60.0
                        } else {
                            0.0
                        };
                        if channel == 1 {
                            return (time.projectTimeSamples as f64
                                + if time.state & uint32(Flags::kPlaying) != 0 {
                                    index as f64
                                } else {
                                    0.0
                                })
                                / 10_000.0
                                + (time.continousTimeSamples as f64 + index as f64)
                                    / 100_000_000.0;
                        }
                        if (time.projectTimeMusic + advance).rem_euclid(1.0) < 0.25 {
                            f64::from(time.timeSigNumerator) / 4.0
                                * if time.state & uint32(Flags::kCycleActive) != 0 {
                                    0.5
                                } else {
                                    1.0
                                }
                        } else {
                            0.0
                        }
                    })
                } else {
                    (*sample).into()
                };
                line.push_back(value);
                *out = from_f64(line.pop_front().unwrap_or_default() * gains[index]);
            }
        }
    }
}

impl Class for Delay {
    type Interfaces = (
        IComponent,
        IAudioProcessor,
        IEditController,
        IMidiMapping,
        IProcessContextRequirements,
        vst3::Steinberg::Vst::IUnitInfo,
        vst3::Steinberg::Vst::IProgramListData,
        vst3::Steinberg::Vst::IParameterFunctionName,
        vst3::Steinberg::Vst::ChannelContext::IInfoListener,
        vst3::Steinberg::Vst::IRemapParamID,
        vst3::Steinberg::Vst::IEditControllerHostEditing,
    );
}

impl<L: Learn> vst3::Steinberg::Vst::IEditControllerHostEditingTrait for Delay<L> {
    /// # Safety
    /// Called on the controller's owner thread through its live VST3 interface.
    unsafe fn beginEditFromHost(&self, id: ParamID) -> tresult {
        if variant() != Variant::Semantics || id != PROGRAM {
            return kResultFalse;
        }
        self.editing_program.store(true, Ordering::Relaxed);
        kResultOk
    }

    /// # Safety
    /// Called on the controller's owner thread after a successful `beginEditFromHost`.
    unsafe fn endEditFromHost(&self, id: ParamID) -> tresult {
        if id != PROGRAM || !self.editing_program.swap(false, Ordering::Relaxed) {
            return kResultFalse;
        }
        kResultOk
    }
}

impl<L: Learn> IPluginBaseTrait for Delay<L> {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        let Some(host) =
            // SAFETY: the host passes its context, or null, for the duration of the call; null
            // gives `None`.
            (unsafe { ComRef::from_raw(context) }).and_then(|c| c.cast::<IHostApplication>())
        else {
            return kInvalidArgument;
        };
        let mut name = [0; 128];
        // SAFETY: `host` is live and `name` is the String128 `getName` writes.
        if unsafe { host.getName(&mut name) } != kResultOk {
            return kInvalidArgument;
        }
        let length = name
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(name.len());
        *lock(&self.host_name) = String::from_utf16_lossy(&name[..length]);
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        if variant() == Variant::CrashOnDestroy {
            std::process::abort();
        }
        kResultOk
    }
}

impl<L: Learn> IComponentTrait for Delay<L> {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }

    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, media: i32, dir: i32) -> int32 {
        self.queried();
        i32::from(
            media == int32(MediaTypes_::kAudio)
                || (media == int32(MediaTypes_::kEvent)
                    && dir == int32(BusDirections_::kOutput)
                    && variant() == Variant::Semantics),
        )
    }

    unsafe fn getBusInfo(&self, media: i32, dir: i32, index: int32, bus: *mut BusInfo) -> tresult {
        self.queried();
        // The semantics variant's event probe renames both outputs. Its input remains a
        // controller-only port, with no native event bus.
        let output = dir == int32(BusDirections_::kOutput) && variant() == Variant::Semantics;
        let event = media == int32(MediaTypes_::kEvent) && output;
        if (!event && media != int32(MediaTypes_::kAudio)) || index != 0 {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a valid BusInfo to fill.
        let bus = unsafe { &mut *bus };
        bus.mediaType = media;
        bus.direction = dir;
        bus.channelCount = if event { 16 } else { 2 };
        let renamed = output && lock(&self.values)[EVENT_PROBE as usize] > 0.5;
        copy_wide(
            match (event, renamed) {
                (true, true) => "Triggers",
                (true, false) => "Notes",
                (false, true) => "Envelope",
                (false, false) if dir == int32(BusDirections_::kInput) => "Input",
                _ => "Output",
            },
            &mut bus.name,
        );
        bus.busType = int32(BusTypes_::kMain);
        bus.flags = if output && !event {
            uint32(BusInfo_::BusFlags_::kIsControlVoltage)
        } else {
            uint32(BusInfo_::BusFlags_::kDefaultActive)
        };
        kResultOk
    }

    unsafe fn getRoutingInfo(
        &self,
        _in_info: *mut RoutingInfo,
        _out_info: *mut RoutingInfo,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(&self, _media: i32, _dir: i32, _index: int32, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setActive(&self, state: TBool) -> tresult {
        self.check_float_mode();
        // Once it processed audio, the `reset-failure` variant does not activate again.
        if state != 0 && variant() == Variant::ResetFailure && lock(&self.values)[5] > 0.0 {
            return kResultFalse;
        }
        if state != 0 {
            let mut latency = lock(&self.latency);
            if variant() == Variant::LatencyChange && latency.1 >= LATENCY_CHANGE_AFTER {
                latency.0 = 2 * LATENCY;
            }
            if variant() == Variant::Semantics {
                latency.0 = if lock(&self.values)[LOW_LATENCY_MODE as usize] > 0.5 {
                    LOW_LATENCY
                } else {
                    LATENCY
                };
            }
            for line in lock(&self.lines).iter_mut() {
                line.clear();
                line.resize(latency.0, 0.0);
            }
            // The host cannot reconstruct either of these from the negotiated bus or
            // parameter lists when it resynchronizes after activation.
            if variant() == Variant::Semantics
                && let Some(handler) = lock(&self.handler).clone()
            {
                use vst3::Steinberg::Vst::{
                    IComponentHandlerBusActivation, IComponentHandlerBusActivationTrait, IProgress,
                    IProgress_, IProgressTrait,
                };
                // SAFETY: the host owns the live interfaces, the description is optional and
                // the task ID is a local.
                unsafe {
                    if let Some(bus) = handler.cast::<IComponentHandlerBusActivation>() {
                        bus.requestBusActivation(
                            int32(MediaTypes_::kEvent),
                            int32(BusDirections_::kOutput),
                            0,
                            1,
                        );
                    }
                    if let Some(progress) = handler.cast::<IProgress>() {
                        let mut task = 0;
                        if progress.start(
                            IProgress_::ProgressType_::AsyncStateRestoration,
                            std::ptr::null(),
                            &mut task,
                        ) == kResultOk
                        {
                            progress.update(task, 0.25);
                            progress.finish(task);
                        }
                    }
                }
            }
            // Some plugins announce the buses they settle on as they activate.
            if variant() == Variant::RestartOnActivate
                && let Some(handler) = lock(&self.handler).clone()
            {
                use vst3::Steinberg::Vst::RestartFlags_::kIoChanged;
                // SAFETY: `handler` is the live handler the host set.
                unsafe { handler.restartComponent(kIoChanged) };
            }
        }
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a valid stream, or null, for the duration of the call.
        let Some(gain) = (unsafe { Self::read_gain(state) }) else {
            return kResultFalse;
        };
        // SAFETY: as above.
        let step = unsafe { Self::state_type(state) };
        lock(&self.values)[STATE_TYPE as usize] = step as f64 / STATE_TYPES.len() as f64;
        *lock(&self.gain) = gain;
        self.gain_restored.store(true, Ordering::Relaxed);
        // SAFETY: as above; the stream is past the gain.
        *lock(&self.programs) = unsafe { program_data::read(state) };
        // A corrupt payload can partially mutate a real plugin before it reports failure.
        if gain < 0.0 {
            return kResultFalse;
        }
        kResultOk
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a valid stream, or null, for the duration of the call; null gives
        // `None`.
        let Some(stream) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        static STALLED: AtomicBool = AtomicBool::new(false);
        if variant() == Variant::StallInState
            && lock(&self.values)[5] > 0.0
            && !STALLED.swap(true, Ordering::Relaxed)
        {
            stall::stall(lock(&self.host_name).parse().ok());
        }
        let gain = *lock(&self.gain);
        let bytes = gain.to_le_bytes();
        let mut written = 0;
        // SAFETY: `stream` is live and only reads the 8 bytes of `bytes`.
        let result = unsafe { stream.write(bytes.as_ptr().cast_mut().cast(), 8, &mut written) };
        // SAFETY: `stream` is live for this call.
        let programs = unsafe { program_data::write(&stream, *lock(&self.programs)) };
        if programs != kResultOk {
            return programs;
        }
        if variant() == Variant::LargeState {
            state_payload::write(gain, |bytes| {
                // Deliberately ignore rejected writes, as a misbehaving native plugin might.
                // SAFETY: `stream` is live and only reads `bytes`, whose length is passed.
                unsafe {
                    stream.write(
                        bytes.as_ptr().cast_mut().cast(),
                        bytes.len() as i32,
                        &mut written,
                    )
                };
            });
        }
        result
    }
}

impl<L: Learn> IAudioProcessorTrait for Delay<L> {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        num_ins: int32,
        outputs: *mut SpeakerArrangement,
        num_outs: int32,
    ) -> tresult {
        if num_ins != 1 || num_outs != 1 {
            return kResultFalse;
        }
        // SAFETY: the host passes one arrangement per bus, and there is one bus each way.
        let (input, output) = unsafe { (*inputs, *outputs) };
        if input == SpeakerArr::kStereo && output == SpeakerArr::kStereo {
            *lock(&self.arrangement) = SpeakerArr::kStereo;
            // Some plugins answer kResultFalse even when they took the requested arrangements.
            return if variant() == Variant::ArrangementFalse {
                kResultFalse
            } else {
                kResultOk
            };
        }
        // Six channels are refused and answered with the closest arrangement the plugin has, as
        // the VST3 rules allow: same channel count, other speakers.
        if input.count_ones() == 6 && output.count_ones() == 6 {
            *lock(&self.arrangement) = SpeakerArr::k60Cine;
        }
        kResultFalse
    }

    unsafe fn getBusArrangement(
        &self,
        _dir: i32,
        index: int32,
        arrangement: *mut SpeakerArrangement,
    ) -> tresult {
        self.queried();
        if index != 0 {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a valid arrangement to fill for bus 0.
        unsafe { *arrangement = *lock(&self.arrangement) };
        kResultOk
    }

    unsafe fn canProcessSampleSize(&self, _size: int32) -> tresult {
        self.queried();
        kResultOk
    }

    unsafe fn getLatencySamples(&self) -> u32 {
        match variant() {
            Variant::LatencyOverflow => u32::MAX,
            Variant::LatencyChange if std::thread::current().id() != self.owner => 0,
            _ => lock(&self.latency).0 as u32,
        }
    }

    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        if *lock(&self.gain) == 42.0 {
            return kResultFalse;
        }
        kResultOk
    }

    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        self.check_float_mode();
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        if variant() != Variant::ThreadCheck {
            // SAFETY: the host passes valid process data for the duration of the call.
            return unsafe { self.process_block(data) };
        }
        self.processing.store(true, Ordering::SeqCst);
        #[expect(
            clippy::disallowed_methods,
            reason = "processing takes long enough for a query from another thread to land in it"
        )]
        std::thread::sleep(std::time::Duration::from_micros(200));
        // SAFETY: the host passes valid process data for the duration of the call.
        let result = unsafe { self.process_block(data) };
        self.processing.store(false, Ordering::SeqCst);
        result
    }

    unsafe fn getTailSamples(&self) -> u32 {
        self.queried();
        if variant() == Variant::LatencyChange && std::thread::current().id() != self.owner {
            vst3::Steinberg::Vst::kInfiniteTail
        } else {
            *lock(&self.tail)
        }
    }
}

impl<L: Learn> IEditControllerTrait for Delay<L> {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a valid stream, or null, for the duration of the call.
        if let Some(gain) = unsafe { Self::read_gain(state) } {
            lock(&self.values)[GAIN as usize] = gain;
        }
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host passes a valid stream, or null, for the duration of the call.
        if let Some(value) = unsafe { Self::read_gain(state) } {
            lock(&self.values)[GAIN as usize] = value;
            if value < 0.0 {
                return kResultFalse;
            }
        }
        kResultOk
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let saved = self.learn.saved();
        if saved.is_empty() {
            return kResultOk;
        }
        // SAFETY: the host passes a valid stream, or null, for the duration of the call; null gives
        // `None`.
        let Some(stream) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        let mut written = 0;
        // SAFETY: `stream` is live and only reads `saved`, whose length is passed.
        unsafe {
            stream.write(
                saved.as_ptr().cast_mut().cast(),
                saved.len() as i32,
                &mut written,
            )
        }
    }

    unsafe fn getParameterCount(&self) -> int32 {
        parameter_count() as int32
    }

    unsafe fn getParameterInfo(&self, index: int32, info: *mut ParameterInfo) -> tresult {
        let Some(&(title, steps, default, flags)) =
            PARAMETERS[..parameter_count()].get(index as usize)
        else {
            return kInvalidArgument;
        };
        let flags = if index == GAIN as i32 && lock(&self.values)[EVENT_PROBE as usize] > 0.5 {
            flags | ParameterFlags_::kIsReadOnly
        } else {
            flags
        };
        // SAFETY: the host passes a valid ParameterInfo to fill.
        let info = unsafe { &mut *info };
        info.id = index as ParamID;
        copy_wide(title, &mut info.title);
        if index as ParamID == HOST_NAME {
            copy_wide(&lock(&self.host_name), &mut info.title);
        }
        copy_wide(title, &mut info.shortTitle);
        copy_wide(if index == 0 { "units" } else { "" }, &mut info.units);
        info.stepCount = steps;
        info.defaultNormalizedValue = default;
        info.unitId = if index == 0 || index as ParamID == PROGRAM {
            7
        } else {
            0
        };
        info.flags = flags;
        kResultOk
    }

    unsafe fn getParamStringByValue(
        &self,
        id: ParamID,
        value: ParamValue,
        string: *mut String128,
    ) -> tresult {
        if variant() == Variant::TrackInfo {
            // SAFETY: the host passes a String128 to fill, or null, which gives `None`.
            let Some(string) = (unsafe { string.as_mut() }) else {
                return kInvalidArgument;
            };
            copy_wide(&self.track.lock().unwrap(), string);
            return kResultOk;
        }
        if id == PROGRAM {
            // SAFETY: the host passes a String128 to fill, or null, which gives `None`.
            let Some(string) = (unsafe { string.as_mut() }) else {
                return kInvalidArgument;
            };
            copy_wide(
                ["Unity", "Quarter", "Half"][(value * 2.0).round() as usize],
                string,
            );
            return kResultOk;
        }
        if id == GAIN_CONTROLLER {
            // SAFETY: the host passes a String128 to fill, or null, which gives `None`.
            if let Some(string) = unsafe { string.as_mut() } {
                copy_wide(if value < 0.5 { "Volume" } else { "Expression" }, string);
                return kResultOk;
            }
            return kInvalidArgument;
        }
        if id != GAIN {
            return kNotImplemented;
        }
        // SAFETY: the host passes a String128 to fill, or null, which gives `None`.
        let Some(string) = (unsafe { string.as_mut() }) else {
            return kInvalidArgument;
        };
        copy_wide(&format!("{:.3} units", value * value * 100.0), string);
        kResultOk
    }

    unsafe fn getParamValueByString(
        &self,
        id: ParamID,
        string: *mut TChar,
        value: *mut ParamValue,
    ) -> tresult {
        if id != GAIN || string.is_null() || value.is_null() {
            return kInvalidArgument;
        }
        let mut length = 0;
        // SAFETY: `string` is non-null and NUL-terminated, read at most 4096 units into it.
        while length < 4096 && unsafe { *string.add(length) } != 0 {
            length += 1;
        }
        // SAFETY: the loop above found `length` units before the terminator.
        let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(string, length) });
        let Some(plain) = text
            .trim()
            .strip_suffix(" units")
            .and_then(|v| v.parse::<f64>().ok())
        else {
            return kResultFalse;
        };
        if !plain.is_finite() || !(0.0..=100.0).contains(&plain) {
            return kResultFalse;
        }
        // SAFETY: `value` is non-null, checked above, and points to the value to fill.
        unsafe {
            *value = (plain / 100.0).sqrt();
        }
        kResultOk
    }

    unsafe fn normalizedParamToPlain(&self, id: ParamID, value: ParamValue) -> ParamValue {
        if id == GAIN {
            value * value * 100.0
        } else {
            value
        }
    }

    unsafe fn plainParamToNormalized(&self, id: ParamID, value: ParamValue) -> ParamValue {
        if id == GAIN {
            (value / 100.0).sqrt()
        } else {
            value
        }
    }

    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        if id == 10 {
            return match variant() {
                Variant::FloatMode => f64::from(self.unflushed.load(Ordering::Relaxed)),
                Variant::ThreadCheck => {
                    f64::from(self.queries_while_processing.load(Ordering::SeqCst))
                }
                _ => f64::from(self.mapping_probe.processed()),
            };
        }
        lock(&self.values).get(id as usize).copied().unwrap_or(0.0)
    }

    unsafe fn setParamNormalized(&self, id: ParamID, value: ParamValue) -> tresult {
        // A controller called from another thread (the audio thread) asks to be reloaded, which
        // makes the host's violation observable.
        if std::thread::current().id() != self.owner {
            if let Some(handler) = lock(&self.handler).clone() {
                use vst3::Steinberg::Vst::RestartFlags_::kReloadComponent;
                // SAFETY: `handler` is the live handler the host set.
                unsafe { handler.restartComponent(kReloadComponent) };
            }
            return kResultFalse;
        }
        let program_edit = id == PROGRAM && self.editing_program.load(Ordering::Relaxed);
        if variant() == Variant::RefuseWrites || (program_edit && value == 1.0) {
            return kResultFalse;
        }
        let changed = {
            let mut values = lock(&self.values);
            let Some(slot) = values[..parameter_count()].get_mut(id as usize) else {
                return kInvalidArgument;
            };
            let changed = *slot != value;
            *slot = value;
            if id == PROGRAM {
                values[GAIN as usize] = self.program_gain(value);
                if program_edit {
                    values[LOW_LATENCY_MODE as usize] = f64::from(value == 0.5);
                }
            }
            changed
        };
        let handler = lock(&self.handler).clone();
        if id == EVENT_PROBE
            && changed
            && let Some(handler) = &handler
        {
            use vst3::Steinberg::Vst::RestartFlags_::{kParamTitlesChanged, kParamValuesChanged};
            use vst3::Steinberg::Vst::{IComponentHandler2, IComponentHandler2Trait};
            // SAFETY: `handler` is the live handler the host set, and the cast gives a live
            // interface or `None`.
            unsafe {
                let extended = handler.cast::<IComponentHandler2>();
                let group = extended
                    .as_ref()
                    .filter(|_| variant() == Variant::Semantics);
                if value > 0.5 {
                    if let Some(group) = group {
                        group.startGroupEdit();
                    }
                    handler.beginEdit(GAIN);
                    handler.performEdit(GAIN, 0.25);
                    handler.endEdit(GAIN);
                    if let Some(group) = group {
                        group.finishGroupEdit();
                    }
                }
                if variant() == Variant::Semantics {
                    use vst3::Steinberg::Vst::{
                        IComponentHandlerBusActivation, IComponentHandlerBusActivationTrait,
                        IProgress, IProgress_, IProgressTrait, RestartFlags_,
                    };
                    handler.restartComponent(RestartFlags_::kIoTitlesChanged);
                    if let Some(bus) = handler.cast::<IComponentHandlerBusActivation>() {
                        bus.requestBusActivation(
                            int32(MediaTypes_::kAudio),
                            int32(BusDirections_::kOutput),
                            0,
                            TBool::from(value < 0.5),
                        );
                    }
                    if let Some(progress) = handler.cast::<IProgress>() {
                        let description: Vec<_> = "Envelope Δ".encode_utf16().chain([0]).collect();
                        let mut task = 0;
                        if progress.start(
                            IProgress_::ProgressType_::UIBackgroundTask,
                            description.as_ptr(),
                            &mut task,
                        ) == kResultOk
                        {
                            progress.update(task, 0.5);
                            progress.finish(task);
                        }
                    }
                }
                handler.restartComponent(kParamTitlesChanged | kParamValuesChanged);
                if let Some(extended) = extended {
                    extended.setDirty(1);
                }
            }
        }
        if id == GAIN_CONTROLLER
            && changed
            && let Some(handler) = &handler
        {
            let mut flags = kMidiCCAssignmentChanged;
            if variant() == Variant::ThreadCheck {
                flags |= vst3::Steinberg::Vst::RestartFlags_::kIoTitlesChanged;
            }
            // SAFETY: `handler` is the live handler the host set.
            unsafe { handler.restartComponent(flags) };
        }
        if (id == LOW_LATENCY_MODE || program_edit)
            && changed
            && let Some(handler) = &handler
        {
            use vst3::Steinberg::Vst::RestartFlags_::kLatencyChanged;
            // SAFETY: `handler` is the live handler the host set.
            unsafe { handler.restartComponent(kLatencyChanged) };
        }
        if id == RESTART_PROBE
            && changed
            && value > 0.5
            && let Some(handler) = handler
        {
            use vst3::Steinberg::Vst::RestartFlags_::kIoChanged;
            // SAFETY: `handler` is the live handler the host set.
            unsafe { handler.restartComponent(kIoChanged) };
        }
        kResultOk
    }

    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        // SAFETY: the host passes its handler, or null, which gives `None`; `to_com_ptr` keeps it
        // alive.
        *lock(&self.handler) = unsafe { ComRef::from_raw(handler) }.map(|h| h.to_com_ptr());
        kResultOk
    }

    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}

impl<L: Learn> vst3::Steinberg::Vst::IParameterFunctionNameTrait for Delay<L> {
    /// The `semantics` variant names its low latency parameter; every variant names nothing else.
    unsafe fn getParameterIDFromFunctionName(
        &self,
        unit_id: vst3::Steinberg::Vst::UnitID,
        function_name: FIDString,
        param_id: *mut ParamID,
    ) -> tresult {
        if function_name.is_null() || param_id.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a NUL-terminated name, checked not null above.
        let name = unsafe { std::ffi::CStr::from_ptr(function_name) };
        let found = variant() == Variant::Semantics
            && unit_id == vst3::Steinberg::Vst::kRootUnitId
            && name == c"LowLatencyMode";
        // SAFETY: `param_id` is not null, checked above, and points to the ID to fill.
        unsafe {
            *param_id = if found {
                LOW_LATENCY_MODE
            } else {
                vst3::Steinberg::Vst::kNoParamId
            };
        }
        if found { kResultTrue } else { kResultFalse }
    }
}

impl<L: Learn> IMidiMappingTrait for Delay<L> {
    unsafe fn getMidiControllerAssignment(
        &self,
        bus: int32,
        _channel: int16,
        controller: CtrlNumber,
        id: *mut ParamID,
    ) -> tresult {
        let mapped = if lock(&self.values)[GAIN_CONTROLLER as usize] < 0.5 {
            kCtrlVolume
        } else {
            if variant() == Variant::MappingProbe {
                self.mapping_probe.query();
            }
            kCtrlExpression
        };
        if bus != 0 || controller as i64 != mapped as i64 {
            return kResultFalse;
        }
        // SAFETY: the host passes a valid ParamID to fill.
        unsafe { *id = GAIN };
        kResultTrue
    }
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        // SAFETY: the host passes a valid PFactoryInfo to fill.
        let info = unsafe { &mut *info };
        copy_c("plughost", &mut info.vendor);
        copy_c("https://example.org/delay", &mut info.url);
        copy_c("delay@example.org", &mut info.email);
        info.flags = int32(PFactoryInfo_::FactoryFlags_::kUnicode);
        kResultOk
    }

    unsafe fn countClasses(&self) -> int32 {
        if variant() == Variant::Compatibility {
            2
        } else {
            1
        }
    }

    unsafe fn getClassInfo(&self, index: int32, info: *mut PClassInfo) -> tresult {
        if index == 1 && variant() == Variant::Compatibility {
            // SAFETY: the host passes a valid PClassInfo to fill.
            let info = unsafe { &mut *info };
            info.cid = compatibility::class_id();
            info.cardinality = int32(PClassInfo_::ClassCardinality_::kManyInstances);
            copy_c("Plugin Compatibility Class", &mut info.category);
            copy_c("Compatibility", &mut info.name);
            return kResultOk;
        }
        if index != 0 {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a valid PClassInfo to fill.
        let info = unsafe { &mut *info };
        info.cid = class_id();
        info.cardinality = int32(PClassInfo_::ClassCardinality_::kManyInstances);
        copy_c("Audio Module Class", &mut info.category);
        copy_c(variant().name(), &mut info.name);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: FIDString,
        iid: FIDString,
        obj: *mut *mut c_void,
    ) -> tresult {
        // SAFETY: the host passes a 16-byte class ID.
        let cid = unsafe { *(cid as *const TUID) };
        if variant() == Variant::Compatibility && cid == compatibility::class_id() {
            let instance = ComWrapper::new(compatibility::Compatibility).to_com_ptr::<FUnknown>();
            let Some(instance) = instance else {
                return kResultFalse;
            };
            let ptr = instance.as_ptr();
            // SAFETY: `ptr` is the live instance just made, and the host passes a valid IID and
            // out pointer.
            return unsafe { ((*(*ptr).vtbl).queryInterface)(ptr, iid as *mut TUID, obj) };
        }
        if cid != class_id() {
            return kInvalidArgument;
        }
        if variant() == Variant::SlowLoad {
            #[expect(clippy::disallowed_methods, reason = "the fault is a slow load")]
            std::thread::sleep(LOAD);
        }
        let instance = if variant() == Variant::MidiLearn {
            ComWrapper::new(Delay::<midi_learn::Learned>::new()).to_com_ptr::<FUnknown>()
        } else {
            ComWrapper::new(Delay::<NoLearn>::new()).to_com_ptr::<FUnknown>()
        };
        let Some(instance) = instance else {
            return kResultFalse;
        };
        let ptr = instance.as_ptr();
        // SAFETY: `ptr` is the live instance just made, and the host passes a valid IID and out
        // pointer.
        unsafe { ((*(*ptr).vtbl).queryInterface)(ptr, iid as *mut TUID, obj) }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: int32, info: *mut PClassInfo2) -> tresult {
        if index == 1 && variant() == Variant::Compatibility {
            // SAFETY: the host passes a valid PClassInfo2 to fill.
            let info = unsafe { &mut *info };
            info.cid = compatibility::class_id();
            info.cardinality = int32(PClassInfo_::ClassCardinality_::kManyInstances);
            copy_c("Plugin Compatibility Class", &mut info.category);
            copy_c("Compatibility", &mut info.name);
            copy_c("plughost", &mut info.vendor);
            return kResultOk;
        }
        if index != 0 {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a valid PClassInfo2 to fill.
        let info = unsafe { &mut *info };
        info.cid = class_id();
        info.cardinality = int32(PClassInfo_::ClassCardinality_::kManyInstances);
        copy_c("Audio Module Class", &mut info.category);
        copy_c(variant().name(), &mut info.name);
        info.classFlags = 0;
        copy_c("Fx|Delay", &mut info.subCategories);
        copy_c("plughost", &mut info.vendor);
        copy_c("0.0.0", &mut info.version);
        copy_c("VST 3.8.0", &mut info.sdkVersion);
        kResultOk
    }
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn bundleEntry(_bundle: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "C" fn bundleExit() -> bool {
    mark_exit();
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
extern "C" fn ModuleEntry(_library: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
extern "C" fn ModuleExit() -> bool {
    mark_exit();
    true
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
extern "system" fn InitDll() -> bool {
    true
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
extern "system" fn ExitDll() -> bool {
    mark_exit();
    true
}

/// How long the `slow-unload` variant takes to exit its module.
pub const UNLOAD: std::time::Duration = std::time::Duration::from_millis(500);

/// How long the `slow-load` variant takes to create each instance.
pub const LOAD: std::time::Duration = std::time::Duration::from_millis(400);

/// The `no-factory` variant creates the file `PLUGHOST_TEST_EXIT_MARKER` names when the host
/// exits the module; `slow-unload` takes [`UNLOAD`] to exit.
fn mark_exit() {
    if variant() == Variant::SlowUnload {
        #[expect(clippy::disallowed_methods, reason = "the fault is a slow unload")]
        std::thread::sleep(UNLOAD);
    }
    if variant() == Variant::NoFactory
        && let Some(marker) = std::env::var_os("PLUGHOST_TEST_EXIT_MARKER")
    {
        std::fs::write(marker, []).expect("could not create the module exit marker");
    }
}

/// The `support-folder` variant appends its process ID to `plughost-test/load.log` in its
/// support folder when its module is loaded, finding the folder from `APPDATA` on Windows and
/// `HOME` elsewhere, as installed plugins do.
fn log_support_folder() {
    if variant() != Variant::SupportFolder {
        return;
    }
    let folder = if cfg!(windows) {
        std::env::var_os("APPDATA").map(std::path::PathBuf::from)
    } else {
        std::env::var_os("HOME")
            .map(|home| std::path::Path::new(&home).join("Library/Application Support"))
    };
    let Some(folder) = folder else {
        return;
    };
    let folder = folder.join("plughost-test");
    std::fs::create_dir_all(&folder).expect(errors::SUPPORT_FOLDER);
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("load.log"))
        .expect(errors::SUPPORT_FOLDER);
    std::io::Write::write_all(&mut log, format!("{}\n", std::process::id()).as_bytes())
        .expect(errors::SUPPORT_FOLDER);
}

#[unsafe(no_mangle)]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    log_support_folder();
    if matches!(variant(), Variant::CrashOnScan | Variant::HangOnScan) {
        fail();
    }
    if variant() == Variant::NoFactory {
        return std::ptr::null_mut();
    }
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .map_or(std::ptr::null_mut(), |factory| factory.into_raw())
}

impl<L: Learn> IProcessContextRequirementsTrait for Delay<L> {
    unsafe fn getProcessContextRequirements(&self) -> u32 {
        (1 << 1) | (1 << 2) | (1 << 6) | (1 << 7) | (1 << 10)
    }
}

impl<L: Learn> Delay<L> {
    /// Processes one block of `data`.
    ///
    /// # Safety
    ///
    /// `data` is valid process data, as the host passes to `process`, for the duration of the call.
    unsafe fn process_block(&self, data: *mut ProcessData) -> tresult {
        // SAFETY: the caller passes valid process data for the duration of the call.
        let data = unsafe { &*data };
        // The `start-failure` variant fails its first block with audio, before it takes the
        // block's parameter changes.
        if variant() == Variant::StartFailure
            && data.numSamples > 0
            && !self.failed_once.swap(true, Ordering::Relaxed)
        {
            return kResultFalse;
        }
        if variant() == Variant::SkipEmptyBlocks && data.numSamples == 0 {
            if self.gain_restored.swap(false, Ordering::Relaxed)
                // SAFETY: the host passes the output change list, or null, for the duration of
                // `process`.
                && let Some(changes) = unsafe { ComRef::from_raw(data.outputParameterChanges) }
            {
                let mut index = 0;
                if let Some(queue) =
                    // SAFETY: `changes` is live and `index` is a local the call fills; a null
                    // queue gives `None`.
                    unsafe { ComRef::from_raw(changes.addParameterData(&GAIN, &mut index)) }
                {
                    // SAFETY: `queue` is the live queue just added and `index` is a local.
                    unsafe { queue.addPoint(0, *lock(&self.gain), &mut index) };
                }
            }
            return kResultOk;
        }
        if variant() == Variant::MappingProbe {
            self.mapping_probe.process();
        }
        if variant() == Variant::ContextRequired {
            // SAFETY: the host passes the process context, or null, which gives `None`.
            let Some(context) = (unsafe { data.processContext.as_ref() }) else {
                return kInvalidArgument;
            };
            if context.sampleRate != 48_000.0
                || context.continousTimeSamples != 0
                || context.projectTimeSamples != 0
                || context.state
                    != uint32(
                        vst3::Steinberg::Vst::ProcessContext_::StatesAndFlags_::kContTimeValid,
                    )
            {
                return kInvalidArgument;
            }
        }
        let mut gains = vec![*lock(&self.gain); data.numSamples as usize];
        // SAFETY: the host passes the change list, or null, for the duration of `process`.
        if let Some(changes) = unsafe { ComRef::from_raw(data.inputParameterChanges) } {
            // SAFETY: `changes` is a live change list for this call.
            for index in 0..unsafe { changes.getParameterCount() } {
                // SAFETY: `changes` is live and the index is below its count; a null queue gives
                // `None`.
                if let Some(queue) = unsafe { ComRef::from_raw(changes.getParameterData(index)) } {
                    // SAFETY: `queue` is a live queue of `changes`.
                    for point in 0..unsafe { queue.getPointCount() } {
                        let (mut offset, mut value) = (0, 0.0);
                        // SAFETY: `queue` is live, the point index is below its count, and both
                        // outputs are locals.
                        if unsafe { queue.getPoint(point, &mut offset, &mut value) } == kResultOk {
                            // SAFETY: `queue` is a live queue of `changes`.
                            match unsafe { queue.getParameterId() } {
                                GAIN if (offset as usize) < gains.len() => {
                                    gains[offset as usize..].fill(value)
                                }
                                PROGRAM if (offset as usize) < gains.len() => {
                                    gains[offset as usize..].fill(self.program_gain(value))
                                }
                                4 => lock(&self.values)[4] = value,
                                LOW_LATENCY_MODE if variant() == Variant::Semantics => {
                                    lock(&self.values)[LOW_LATENCY_MODE as usize] = value
                                }
                                9 => *lock(&self.tail) = (value * 32.0).round() as u32,
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        // SAFETY: the host passes the change list, or null, for the duration of `process`.
        unsafe { self.apply_changes(data) };
        if lock(&self.values)[EVENT_PROBE as usize] > 0.5
            // SAFETY: the host passes the output change list, or null, for the duration of
            // `process`.
            && let Some(changes) = unsafe { ComRef::from_raw(data.outputParameterChanges) }
        {
            let mut index = 0;
            if let Some(queue) =
                // SAFETY: `changes` is live and `index` is a local the call fills; a null queue
                // gives `None`.
                unsafe { ComRef::from_raw(changes.addParameterData(&GAIN, &mut index)) }
            {
                // SAFETY: `queue` is the live queue just added and `index` is a local.
                unsafe {
                    queue.addPoint(0, 0.375, &mut index);
                }
            }
        }
        lock(&self.values)[5] += f64::from(data.numSamples) / 1_000_000.0;
        if variant() == Variant::LatencyChange {
            let mut latency = lock(&self.latency);
            let before = latency.1;
            latency.1 += data.numSamples as usize;
            // Plugins commonly announce a latency change from their process call.
            if before < LATENCY_CHANGE_AFTER
                && latency.1 >= LATENCY_CHANGE_AFTER
                && let Some(handler) = lock(&self.handler).clone()
            {
                use vst3::Steinberg::Vst::RestartFlags_::kLatencyChanged;
                // SAFETY: `handler` is the live handler the host set.
                unsafe { handler.restartComponent(kLatencyChanged) };
            }
        }
        if data.numSamples == 0 || data.numInputs < 1 || data.numOutputs < 1 {
            if data.numSamples == 0 {
                self.check_float_mode();
            }
            return kResultOk;
        }
        if matches!(variant(), Variant::CrashInProcess | Variant::HangInProcess) {
            fail();
        }
        // SAFETY: at least one bus each way, checked above, so both bus pointers are valid.
        let (input, output) = unsafe { (&*data.inputs, &*data.outputs) };
        if input.numChannels != 2 || output.numChannels != 2 {
            return kInvalidArgument;
        }
        let frames = data.numSamples as usize;
        // SAFETY: the buses hold two channels of `frames` samples in the sample size the host set,
        // checked above.
        unsafe {
            if data.symbolicSampleSize == int32(SymbolicSampleSizes_::kSample64) {
                self.run(
                    input.__field0.channelBuffers64,
                    output.__field0.channelBuffers64,
                    frames,
                    |v| v,
                    data.processContext.as_ref(),
                    &gains,
                );
            } else {
                self.run(
                    input.__field0.channelBuffers32,
                    output.__field0.channelBuffers32,
                    frames,
                    |v| v as f32,
                    data.processContext.as_ref(),
                    &gains,
                );
            }
        }
        kResultOk
    }
}
