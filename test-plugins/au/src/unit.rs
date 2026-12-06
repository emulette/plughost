//! The unit's instance, its component methods, and its processing.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use objc2_audio_toolbox::{
    AudioComponentDescription, AudioComponentInstance, AudioComponentMethod,
    AudioComponentPlugInInterface, AudioUnit, AudioUnitConnection, AudioUnitPropertyID,
    AudioUnitPropertyListenerProc, AudioUnitRender, AudioUnitRenderActionFlags, AudioUnitScope,
    kAudioUnitErr_FormatNotSupported, kAudioUnitErr_InvalidParameter,
    kAudioUnitErr_TooManyFramesToProcess, kAudioUnitErr_Uninitialized, kAudioUnitProperty_Latency,
    kAudioUnitScope_Global,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp,
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsNonInterleaved, kAudioFormatFlagIsPacked,
    kAudioFormatLinearPCM,
};

use crate::Variant;
use crate::properties;

pub(crate) type OsStatus = i32;

/// Parameter IDs.
pub(crate) const GAIN: u32 = 0;
pub(crate) const LATENCY: u32 = 1;
/// The largest latency the unit takes, in samples.
pub(crate) const MAX_LATENCY: u32 = 1024;
const DEFAULT_SAMPLE_RATE: f64 = 44_100.0;
const DEFAULT_MAX_FRAMES: u32 = 1156;
/// The present preset's name until a host names one.
const UNTITLED: &str = "Untitled";

/// AURenderCallbackStruct, with a reference constant that may be null.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct RenderCallback {
    pub(crate) proc: Option<InputProc>,
    pub(crate) ref_con: *mut c_void,
}

pub(crate) type InputProc = unsafe extern "C-unwind" fn(
    *mut c_void,
    *mut AudioUnitRenderActionFlags,
    *const AudioTimeStamp,
    u32,
    u32,
    *mut AudioBufferList,
) -> OsStatus;

/// Where the unit's input comes from.
#[derive(Clone, Copy)]
pub(crate) enum Source {
    Silence,
    Callback(InputProc, *mut c_void),
    Connection(AudioUnitConnection),
}

/// An AudioBufferList of two buffers.
#[repr(C)]
struct StereoBufferList {
    count: u32,
    buffers: [AudioBuffer; 2],
}

pub(crate) struct Listener {
    pub(crate) property: AudioUnitPropertyID,
    pub(crate) proc: AudioUnitPropertyListenerProc,
    pub(crate) user_data: *mut c_void,
}

/// A render notification and its reference constant, which may be null.
#[derive(Clone, Copy)]
pub(crate) struct RenderNotify {
    proc: InputProc,
    ref_con: *mut c_void,
}

pub(crate) struct State {
    pub(crate) unit: AudioUnit,
    pub(crate) description: AudioComponentDescription,
    pub(crate) variant: Variant,
    pub(crate) input: AudioStreamBasicDescription,
    pub(crate) output: AudioStreamBasicDescription,
    pub(crate) max_frames: u32,
    pub(crate) initialized: bool,
    pub(crate) gain: f32,
    /// In samples, as set; the delay is its nearest whole number.
    pub(crate) latency: f32,
    /// The status of the last render that failed, until it is read.
    pub(crate) last_render_error: OsStatus,
    pub(crate) listeners: Vec<Listener>,
    render_notifies: Vec<RenderNotify>,
    /// The name of the present preset, a user preset; the unit has no factory presets.
    pub(crate) preset_name: String,
    pub(crate) source: Source,
    inputs: [Vec<f32>; 2],
    outputs: [Vec<f32>; 2],
    /// One ring per channel, long enough for the largest latency.
    delay: [Vec<f32>; 2],
    position: usize,
}

#[repr(C)]
struct Instance {
    interface: AudioComponentPlugInInterface,
    state: Mutex<State>,
}

/// Locks the state of the instance `this`.
///
/// # Safety
///
/// `this` is an instance [`new`] made that has not been closed.
pub(crate) unsafe fn state<'a>(this: NonNull<c_void>) -> MutexGuard<'a, State> {
    // SAFETY: the caller passes a live instance `new` made.
    unsafe { this.cast::<Instance>().as_ref() }
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The canonical stereo format at `sample_rate`: non-interleaved 32-bit float.
pub(crate) fn stereo(sample_rate: f64) -> AudioStreamBasicDescription {
    AudioStreamBasicDescription {
        mSampleRate: sample_rate,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat
            | kAudioFormatFlagIsPacked
            | kAudioFormatFlagIsNonInterleaved,
        mBytesPerPacket: 4,
        mFramesPerPacket: 1,
        mBytesPerFrame: 4,
        mChannelsPerFrame: 2,
        mBitsPerChannel: 32,
        mReserved: 0,
    }
}

pub(crate) fn new(
    description: AudioComponentDescription,
    variant: Variant,
) -> *mut AudioComponentPlugInInterface {
    let ring = MAX_LATENCY as usize + 1;
    let instance = Box::new(Instance {
        interface: AudioComponentPlugInInterface {
            Open: open,
            Close: close,
            Lookup: lookup,
            reserved: std::ptr::null_mut(),
        },
        state: Mutex::new(State {
            unit: std::ptr::null_mut(),
            description,
            variant,
            input: stereo(DEFAULT_SAMPLE_RATE),
            output: stereo(DEFAULT_SAMPLE_RATE),
            max_frames: DEFAULT_MAX_FRAMES,
            initialized: false,
            gain: 1.0,
            latency: 0.0,
            last_render_error: 0,
            listeners: Vec::new(),
            render_notifies: Vec::new(),
            preset_name: UNTITLED.to_owned(),
            source: Source::Silence,
            inputs: [Vec::new(), Vec::new()],
            outputs: [Vec::new(), Vec::new()],
            delay: [vec![0.0; ring], vec![0.0; ring]],
            position: 0,
        }),
    });
    Box::into_raw(instance).cast()
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn open(this: NonNull<c_void>, unit: AudioComponentInstance) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    unsafe { state(this) }.unit = unit;
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn close(this: NonNull<c_void>) -> OsStatus {
    // SAFETY: the instance came from `Box::into_raw` in `new`, and Close is its last call.
    drop(unsafe { Box::from_raw(this.cast::<Instance>().as_ptr()) });
    0
}

extern "C-unwind" fn lookup(selector: i16) -> AudioComponentMethod {
    let method: *const c_void = match selector {
        0x0001 => initialize as *const c_void,
        0x0002 => uninitialize as *const c_void,
        0x0003 => properties::get_property_info as *const c_void,
        0x0004 => properties::get_property as *const c_void,
        0x0005 => properties::set_property as *const c_void,
        0x0006 => get_parameter as *const c_void,
        0x0007 => set_parameter as *const c_void,
        0x0009 => reset as *const c_void,
        0x000A => add_listener as *const c_void,
        0x000B => remove_listener as *const c_void,
        0x0012 => remove_listener_with_user_data as *const c_void,
        0x000E => render as *const c_void,
        0x000F => add_render_notify as *const c_void,
        0x0010 => remove_render_notify as *const c_void,
        0x0011 => schedule_parameters as *const c_void,
        _ => return None,
    };
    // SAFETY: each function has the signature of its selector's API call.
    unsafe { std::mem::transmute::<*const c_void, AudioComponentMethod>(method) }
}

impl State {
    /// Takes a new maximum block size and sizes the unit's own buffers for it.
    pub(crate) fn set_max_frames(&mut self, frames: u32) {
        self.max_frames = frames;
        for buffer in self.inputs.iter_mut().chain(self.outputs.iter_mut()) {
            buffer.resize(frames as usize, 0.0);
        }
    }
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn initialize(this: NonNull<c_void>) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    let mut state = unsafe { state(this) };
    if state.input.mSampleRate != state.output.mSampleRate {
        return kAudioUnitErr_FormatNotSupported;
    }
    let frames = state.max_frames;
    state.set_max_frames(frames);
    state.initialized = true;
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn uninitialize(this: NonNull<c_void>) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    unsafe { state(this) }.initialized = false;
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn reset(this: NonNull<c_void>, _: AudioUnitScope, _: u32) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    let mut state = unsafe { state(this) };
    for ring in &mut state.delay {
        ring.fill(0.0);
    }
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn get_parameter(
    this: NonNull<c_void>,
    id: u32,
    scope: AudioUnitScope,
    _: u32,
    value: *mut f32,
) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    let state = unsafe { state(this) };
    let current = match id {
        GAIN => state.gain,
        LATENCY => state.latency,
        _ => return kAudioUnitErr_InvalidParameter,
    };
    if scope != kAudioUnitScope_Global {
        return kAudioUnitErr_InvalidParameter;
    }
    // SAFETY: the caller passes a valid output.
    unsafe { *value = current };
    0
}

impl State {
    /// Sets a parameter, and says whether the latency changed.
    pub(crate) fn set(&mut self, id: u32, value: f32) -> Result<bool, OsStatus> {
        let latency = self.latency_samples();
        match id {
            GAIN => self.gain = value.clamp(0.0, 2.0),
            LATENCY => self.latency = value.clamp(0.0, MAX_LATENCY as f32),
            _ => return Err(kAudioUnitErr_InvalidParameter),
        }
        Ok(self.latency_samples() != latency)
    }

    /// The delay, in whole samples.
    pub(crate) fn latency_samples(&self) -> u32 {
        self.latency.clamp(0.0, MAX_LATENCY as f32).round() as u32
    }
}

/// Sets a parameter and, when the latency changed, tells the latency listeners.
pub(crate) fn apply(mut state: MutexGuard<'_, State>, id: u32, value: f32) -> OsStatus {
    match state.set(id, value) {
        Ok(true) => {
            notify(state, kAudioUnitProperty_Latency);
            0
        }
        Ok(false) => 0,
        Err(status) => status,
    }
}

/// AudioUnitPropertyListenerProc with a reference constant that may be null, as C allows.
type ListenerProc =
    unsafe extern "C-unwind" fn(*mut c_void, AudioUnit, AudioUnitPropertyID, AudioUnitScope, u32);
/// AudioUnitPropertyListenerProc as the binding has it.
type BoundListenerProc = unsafe extern "C-unwind" fn(
    NonNull<c_void>,
    AudioUnit,
    AudioUnitPropertyID,
    AudioUnitScope,
    u32,
);

/// Calls the listeners of `property`, without the unit's lock, since they may query the unit.
pub(crate) fn notify(state: MutexGuard<'_, State>, property: AudioUnitPropertyID) {
    let unit = state.unit;
    let listeners: Vec<_> = state
        .listeners
        .iter()
        .filter(|listener| listener.property == property)
        .filter_map(|listener| listener.proc.map(|proc| (proc, listener.user_data)))
        .collect();
    drop(state);
    for (proc, user_data) in listeners {
        // SAFETY: the binding's non-null first parameter has the representation of a pointer
        // that may be null.
        let proc = unsafe { std::mem::transmute::<BoundListenerProc, ListenerProc>(proc) };
        // SAFETY: the listener was registered for this unit with this user data.
        unsafe { proc(user_data, unit, property, kAudioUnitScope_Global, 0) };
    }
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn set_parameter(
    this: NonNull<c_void>,
    id: u32,
    scope: AudioUnitScope,
    _: u32,
    value: f32,
    _: u32,
) -> OsStatus {
    if scope != kAudioUnitScope_Global {
        return kAudioUnitErr_InvalidParameter;
    }
    // SAFETY: the component manager passes the instance `new` made.
    apply(unsafe { state(this) }, id, value)
}

/// AudioUnitParameterEvent. An immediate event's values are its buffer offset and value; a ramp's
/// are its start offset, duration, start value, and end value.
#[repr(C)]
struct ScheduledEvent {
    scope: u32,
    element: u32,
    parameter: u32,
    kind: u32,
    values: [u32; 4],
}
const IMMEDIATE: u32 = 1;
const RAMP: u32 = 2;

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn schedule_parameters(
    this: NonNull<c_void>,
    events: *const ScheduledEvent,
    count: u32,
) -> OsStatus {
    // SAFETY: the caller passes `count` events.
    for event in unsafe { std::slice::from_raw_parts(events, count as usize) } {
        let value = match event.kind {
            IMMEDIATE => f32::from_bits(event.values[1]),
            RAMP => f32::from_bits(event.values[3]),
            _ => continue,
        };
        if event.scope == kAudioUnitScope_Global {
            // SAFETY: the component manager passes the instance `new` made.
            let status = apply(unsafe { state(this) }, event.parameter, value);
            if status != 0 {
                return status;
            }
        }
    }
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn add_listener(
    this: NonNull<c_void>,
    property: AudioUnitPropertyID,
    proc: AudioUnitPropertyListenerProc,
    user_data: *mut c_void,
) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    unsafe { state(this) }.listeners.push(Listener {
        property,
        proc,
        user_data,
    });
    0
}

fn same_proc(a: AudioUnitPropertyListenerProc, b: AudioUnitPropertyListenerProc) -> bool {
    a.map(|proc| proc as usize) == b.map(|proc| proc as usize)
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn remove_listener(
    this: NonNull<c_void>,
    property: AudioUnitPropertyID,
    proc: AudioUnitPropertyListenerProc,
) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    unsafe { state(this) }
        .listeners
        .retain(|listener| listener.property != property || !same_proc(listener.proc, proc));
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn remove_listener_with_user_data(
    this: NonNull<c_void>,
    property: AudioUnitPropertyID,
    proc: AudioUnitPropertyListenerProc,
    user_data: *mut c_void,
) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    unsafe { state(this) }.listeners.retain(|listener| {
        listener.property != property
            || !same_proc(listener.proc, proc)
            || listener.user_data != user_data
    });
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn add_render_notify(
    this: NonNull<c_void>,
    proc: Option<InputProc>,
    ref_con: *mut c_void,
) -> OsStatus {
    let Some(proc) = proc else {
        return kAudioUnitErr_InvalidParameter;
    };
    // SAFETY: the component manager passes the instance `new` made.
    unsafe { state(this) }
        .render_notifies
        .push(RenderNotify { proc, ref_con });
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn remove_render_notify(
    this: NonNull<c_void>,
    proc: Option<InputProc>,
    ref_con: *mut c_void,
) -> OsStatus {
    let proc = proc.map(|proc| proc as usize);
    // SAFETY: the component manager passes the instance `new` made.
    unsafe { state(this) }
        .render_notifies
        .retain(|notify| Some(notify.proc as usize) != proc || notify.ref_con != ref_con);
    0
}

/// Calls the render notifications with `flags`, without the unit's lock, since they may query
/// the unit.
///
/// # Safety
///
/// `time` and `data` must be the render's own.
unsafe fn notify_render(
    notifies: &[RenderNotify],
    flags: AudioUnitRenderActionFlags,
    time: *const AudioTimeStamp,
    bus: u32,
    frames: u32,
    data: *mut AudioBufferList,
) {
    for notify in notifies {
        let mut flags = flags;
        // SAFETY: the host registered this notification for this unit's renders.
        unsafe { (notify.proc)(notify.ref_con, &mut flags, time, bus, frames, data) };
    }
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn render(
    this: NonNull<c_void>,
    _: *mut AudioUnitRenderActionFlags,
    time: *const AudioTimeStamp,
    bus: u32,
    frames: u32,
    data: *mut AudioBufferList,
) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    let guard = unsafe { state(this) };
    // Cloning no notifications, as plughost registers none, allocates nothing.
    let notifies = guard.render_notifies.clone();
    drop(guard);
    let pre = AudioUnitRenderActionFlags::UnitRenderAction_PreRender;
    // SAFETY: the time stamp and buffers are this render's.
    unsafe { notify_render(&notifies, pre, time, bus, frames, data) };
    // SAFETY: as the caller passes them.
    let status = unsafe { process(this, time, frames, data) };
    let mut post = AudioUnitRenderActionFlags::UnitRenderAction_PostRender;
    if status != 0 {
        post |= AudioUnitRenderActionFlags::UnitRenderAction_PostRenderError;
    }
    // SAFETY: the time stamp and buffers are this render's.
    unsafe { notify_render(&notifies, post, time, bus, frames, data) };
    status
}

/// Renders `frames` into `data`: pulls the input and writes it delayed and scaled.
///
/// # Safety
///
/// `time` and `data` must be valid as the render call passes them.
unsafe fn process(
    this: NonNull<c_void>,
    time: *const AudioTimeStamp,
    frames: u32,
    data: *mut AudioBufferList,
) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    let mut guard = unsafe { state(this) };
    if !guard.initialized {
        guard.last_render_error = kAudioUnitErr_Uninitialized;
        return kAudioUnitErr_Uninitialized;
    }
    if frames > guard.max_frames {
        guard.last_render_error = kAudioUnitErr_TooManyFramesToProcess;
        return kAudioUnitErr_TooManyFramesToProcess;
    }
    match guard.variant {
        Variant::Working | Variant::KeepsRefusedValues => {}
        Variant::CrashInRender => std::process::abort(),
        Variant::HangInRender => {
            drop(guard);
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
    let count = frames as usize;
    let mut input = StereoBufferList {
        count: 2,
        buffers: [0, 1].map(|channel| AudioBuffer {
            mNumberChannels: 1,
            mDataByteSize: frames * 4,
            mData: guard.inputs[channel].as_mut_ptr().cast(),
        }),
    };
    let source = guard.source;
    // The source may call into its own units, so it runs without this unit's lock. The input
    // buffers stay allocated while the unit is initialized.
    drop(guard);
    let mut flags = AudioUnitRenderActionFlags(0);
    let list = (&raw mut input).cast::<AudioBufferList>();
    let status = match source {
        Source::Silence => {
            for buffer in &input.buffers {
                // SAFETY: each input buffer holds `max_frames` samples, at least `count`.
                unsafe { std::ptr::write_bytes(buffer.mData.cast::<f32>(), 0, count) };
            }
            0
        }
        Source::Callback(proc, ref_con) => {
            // SAFETY: the host registered this callback to provide the unit's input.
            unsafe { proc(ref_con, &mut flags, time, 0, frames, list) }
        }
        Source::Connection(connection) => {
            // SAFETY: the host connected this unit's input to the source unit's output, and the
            // time stamp is the one this render received.
            unsafe {
                AudioUnitRender(
                    connection.sourceAudioUnit,
                    &mut flags,
                    NonNull::new_unchecked(time.cast_mut()),
                    connection.sourceOutputNumber,
                    frames,
                    NonNull::new_unchecked(list),
                )
            }
        }
    };
    // SAFETY: the component manager passes the instance `new` made.
    let mut state = unsafe { state(this) };
    if status != 0 {
        state.last_render_error = status;
        return status;
    }
    // SAFETY: the caller passes a buffer list with its declared buffers.
    let outputs = unsafe {
        std::slice::from_raw_parts_mut(
            (*data).mBuffers.as_mut_ptr(),
            ((*data).mNumberBuffers as usize).min(2),
        )
    };
    let ring = state.delay[0].len();
    let start = state.position;
    let (latency, gain) = (state.latency_samples() as usize, state.gain);
    for (channel, output) in outputs.iter_mut().enumerate() {
        if output.mData.is_null() {
            // A null buffer asks the unit for its own.
            output.mData = state.outputs[channel].as_mut_ptr().cast();
        }
        output.mDataByteSize = frames * 4;
        // SAFETY: the source filled `count` samples, possibly into buffers of its own; the output
        // holds `count` samples.
        let (source, target) = unsafe {
            (
                std::slice::from_raw_parts(input.buffers[channel].mData.cast::<f32>(), count),
                std::slice::from_raw_parts_mut(output.mData.cast::<f32>(), count),
            )
        };
        let delay = &mut state.delay[channel];
        let mut position = start;
        for (sample, out) in source.iter().zip(target) {
            delay[position] = *sample;
            *out = gain * delay[(position + ring - latency) % ring];
            position = (position + 1) % ring;
        }
    }
    state.position = (start + count) % ring;
    0
}
