//! A version 2 Audio Unit this test registers in its own process, which the system hosts through
//! its v2 bridge like an installed v2 component. The unit is a MIDI processor with a stereo
//! output that sends the MIDI it receives back on its MIDI output. Its first parameter is a list;
//! setting its second one renames the list's values, which the unit announces through
//! `kAudioUnitProperty_ParameterValueStrings` listeners. Its third parameter is an index from 0 to
//! 22, whose values the unit records as it receives them. Setting its fourth one to one of its
//! values makes the change the value names, which the unit announces to that property's listeners
//! on the setting thread, or not. Its state, `kAudioUnitProperty_ClassInfo`, holds its values and
//! its registration's codes, and it refuses one of another registration as `AUBase` does.
//!
//! Five more registrations of the unit differ in one way each: one lowers a maximum block size
//! above `FRAME_LIMIT` to it, one has a second stereo output and fails to initialize while its
//! outputs have different sample rates, one reports a tail of `HOUR_TAIL` seconds, the length
//! plugframe's glue gives an infinite tail, one takes two or four output channels, lists
//! stereo and quad as the layouts it supports, and refuses any other layout, keeping none, and
//! one has no audio outputs. One more takes MIDI 2.0: it receives event lists, and sends them back
//! through the event list output callback.

#![cfg(target_os = "macos")]

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Mutex, MutexGuard, Once};

/// The sample times of the renders of a unit whose `STEPS` is `TIMED`.
static RENDER_TIMES: Mutex<Vec<f64>> = Mutex::new(Vec::new());
const TIMED: f32 = 7.0;
/// Whether the unit's `reset` ran with subnormal numbers flushed, once per call.
static RESETS_FLUSHED: Mutex<Vec<bool>> = Mutex::new(Vec::new());
/// A note on this key makes the next render fail.
const FAIL_KEY: u8 = 127;
/// A MIDI 2.0 note on this key makes the unit that takes MIDI 2.0 send a MIDI 1.0 note on of
/// it, velocity 100, through its MIDI 1.0 output callback rather than its event list one.
const LEGACY_KEY: u8 = 61;

/// The values the unit received for `STEPS`: set, or scheduled at a buffer offset.
static STEPS_RECEIVED: Mutex<Vec<(Option<u32>, f32)>> = Mutex::new(Vec::new());

/// The context names the units were given, `None` for none.
static CONTEXT_NAMES: Mutex<Vec<Option<String>>> = Mutex::new(Vec::new());

/// The largest maximum block size the `LIMITED` registration accepts.
const FRAME_LIMIT: u32 = 256;

/// The registrations of the unit, by subtype.
const ECHO: [u8; 4] = *b"v2ec";
const LIMITED: [u8; 4] = *b"v2lm";
const AUXILIARY: [u8; 4] = *b"v2ax";
const HOUR: [u8; 4] = *b"v2hr";
const LAYOUTS: [u8; 4] = *b"v2ly";
const SILENT: [u8; 4] = *b"v2no";
/// Refuses a state until it is initialized.
const LATE_STATE: [u8; 4] = *b"v2lt";
/// Takes MIDI 2.0.
const MIDI2: [u8; 4] = *b"v2m2";

/// The MIDI protocols hosts asked units to send in, with the subtypes of the units' registrations.
/// Every unit takes the property, as a unit may that does not know it.
static HOST_PROTOCOLS: Mutex<Vec<([u8; 4], i32)>> = Mutex::new(Vec::new());

/// The output element and the number of buffers of each render of a unit of the `SILENT`
/// registration.
static SILENT_RENDERS: Mutex<Vec<(u32, Option<u32>)>> = Mutex::new(Vec::new());

/// The layouts the `LAYOUTS` registration lists and takes.
const SUPPORTED_LAYOUTS: [AudioChannelLayoutTag; 2] = [
    kAudioChannelLayoutTag_Stereo,
    kAudioChannelLayoutTag_Quadraphonic,
];

/// The tail the `HOUR` registration reports, in seconds.
const HOUR_TAIL: f64 = 3600.0;

use block2::{DynBlock, RcBlock};
use objc2_audio_toolbox::{
    AUChannelInfo, AUDependentParameter, AudioComponentDescription, AudioComponentInstance,
    AudioComponentMethod, AudioComponentPlugInInterface, AudioComponentRegister, AudioUnit,
    AudioUnitParameter, AudioUnitParameterIDName, AudioUnitParameterInfo,
    AudioUnitParameterOptions, AudioUnitParameterStringFromValue, AudioUnitParameterUnit,
    AudioUnitPropertyID, AudioUnitPropertyListenerProc, AudioUnitRenderActionFlags, AudioUnitScope,
    kAudioUnitErr_FormatNotSupported, kAudioUnitErr_InvalidElement, kAudioUnitErr_InvalidParameter,
    kAudioUnitErr_InvalidProperty, kAudioUnitErr_InvalidPropertyValue, kAudioUnitErr_Uninitialized,
    kAudioUnitProperty_AudioChannelLayout, kAudioUnitProperty_AudioUnitMIDIProtocol,
    kAudioUnitProperty_ContextName, kAudioUnitProperty_ElementCount,
    kAudioUnitProperty_HostMIDIProtocol, kAudioUnitProperty_Latency,
    kAudioUnitProperty_MIDIOutputCallback, kAudioUnitProperty_MIDIOutputCallbackInfo,
    kAudioUnitProperty_MIDIOutputEventListCallback, kAudioUnitProperty_MaximumFramesPerSlice,
    kAudioUnitProperty_ParameterInfo, kAudioUnitProperty_ParameterList,
    kAudioUnitProperty_ParameterStringFromValue, kAudioUnitProperty_ParameterValueStrings,
    kAudioUnitProperty_SampleRate, kAudioUnitProperty_StreamFormat,
    kAudioUnitProperty_SupportedChannelLayoutTags, kAudioUnitProperty_SupportedNumChannels,
    kAudioUnitProperty_TailTime, kAudioUnitScope_Global, kAudioUnitScope_Input,
    kAudioUnitScope_Output, kAudioUnitType_MIDIProcessor,
};
use objc2_core_audio_types::{
    AudioBufferList, AudioChannelBitmap, AudioChannelDescription, AudioChannelFlags,
    AudioChannelLayout, AudioChannelLayoutTag, AudioStreamBasicDescription, AudioTimeStamp,
    kAudioChannelLayoutTag_Quadraphonic, kAudioChannelLayoutTag_Stereo, kAudioFormatFlagIsFloat,
    kAudioFormatFlagIsNonInterleaved, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM,
};
use objc2_core_foundation::{
    CFArray, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, ConcreteType,
};
use objc2_core_midi::{MIDIEventList, MIDIEventPacket, MIDIProtocolID};
use plughost_core::internal::{Midi1, ToMidi2, to_midi1};
use plughost_core::render::Tail;
use plughost_core::{
    AudioBusConfig, AudioConfig, AudioDirection, Event, EventConfig, EventData, Events,
    FailureKind, Layout, NoteParameter, ParameterEvent, PluginState, SampleFormat, StatePurpose,
    Support,
};
use plughost_formats::HostedPlugin;
use plughost_formats::au::{self, Plugin};

// Property IDs under names that can be matched on.
const ELEMENT_COUNT: AudioUnitPropertyID = kAudioUnitProperty_ElementCount;
const LATENCY: AudioUnitPropertyID = kAudioUnitProperty_Latency;
const MIDI_OUTPUT_CALLBACK: AudioUnitPropertyID = kAudioUnitProperty_MIDIOutputCallback;
const MIDI_OUTPUT_CALLBACK_INFO: AudioUnitPropertyID = kAudioUnitProperty_MIDIOutputCallbackInfo;
const MAXIMUM_FRAMES_PER_SLICE: AudioUnitPropertyID = kAudioUnitProperty_MaximumFramesPerSlice;
const PARAMETER_INFO: AudioUnitPropertyID = kAudioUnitProperty_ParameterInfo;
const SHORT_NAME: AudioUnitPropertyID = objc2_audio_toolbox::kAudioUnitProperty_ParameterIDName;
const DEPENDENTS: AudioUnitPropertyID = objc2_audio_toolbox::kAudioUnitProperty_DependentParameters;
const OVERVIEW: AudioUnitPropertyID = objc2_audio_toolbox::kAudioUnitProperty_ParametersForOverview;
const PARAMETER_LIST: AudioUnitPropertyID = kAudioUnitProperty_ParameterList;
const PARAMETER_STRING_FROM_VALUE: AudioUnitPropertyID =
    kAudioUnitProperty_ParameterStringFromValue;
const PARAMETER_VALUE_STRINGS: AudioUnitPropertyID = kAudioUnitProperty_ParameterValueStrings;
const SAMPLE_RATE: AudioUnitPropertyID = kAudioUnitProperty_SampleRate;
const STREAM_FORMAT: AudioUnitPropertyID = kAudioUnitProperty_StreamFormat;
const CHANNEL_LAYOUT: AudioUnitPropertyID = kAudioUnitProperty_AudioChannelLayout;
const CLASS_INFO: AudioUnitPropertyID = objc2_audio_toolbox::kAudioUnitProperty_ClassInfo;
const SUPPORTED_LAYOUT_TAGS: AudioUnitPropertyID = kAudioUnitProperty_SupportedChannelLayoutTags;
const SUPPORTED_NUM_CHANNELS: AudioUnitPropertyID = kAudioUnitProperty_SupportedNumChannels;
const TAIL_TIME: AudioUnitPropertyID = kAudioUnitProperty_TailTime;
const CONTEXT_NAME: AudioUnitPropertyID = kAudioUnitProperty_ContextName;
const MIDI_OUTPUT_EVENT_LIST_CALLBACK: AudioUnitPropertyID =
    kAudioUnitProperty_MIDIOutputEventListCallback;
const UNIT_MIDI_PROTOCOL: AudioUnitPropertyID = kAudioUnitProperty_AudioUnitMIDIProtocol;
const HOST_MIDI_PROTOCOL: AudioUnitPropertyID = kAudioUnitProperty_HostMIDIProtocol;

type OsStatus = i32;
type OutputCallback = unsafe extern "C-unwind" fn(
    *mut c_void,
    *const AudioTimeStamp,
    u32,
    *const PacketList,
) -> OsStatus;

/// `AUMIDIEventListBlock`, through which the unit sends event lists.
type EventListBlock = dyn Fn(i64, u8, *const MIDIEventList) -> OsStatus;

/// AUMIDIOutputCallbackStruct.
#[repr(C)]
#[derive(Clone, Copy)]
struct OutputTarget {
    callback: Option<OutputCallback>,
    user_data: *mut c_void,
}

/// MIDIPacket and a MIDIPacketList of one packet, which CoreMIDI packs to 4 bytes.
#[repr(C, packed(4))]
struct Packet {
    time: u64,
    length: u16,
    data: [u8; 256],
}
#[repr(C, packed(4))]
struct PacketList {
    count: u32,
    packet: Packet,
}

const MODE: u32 = 0;
const RENAME: u32 = 1;
const STEPS: u32 = 2;
const CHANGE: u32 = 3;
const NAMES: [&str; 4] = ["Mode", "Rename values", "Steps", "Change"];

/// The values of `CHANGE` and the change each makes: the unit's state, announced through
/// `ClassInfo`; its latency to `CHANGED_LATENCY`, announced or not; and its tail to
/// `CHANGED_TAIL`, announced.
const STATE_CHANGE: u32 = 1;
const ANNOUNCED_LATENCY: u32 = 2;
const SILENT_LATENCY: u32 = 3;
const ANNOUNCED_TAIL: u32 = 4;
/// In seconds: 480 and 240 frames at 48 kHz.
const CHANGED_LATENCY: f64 = 0.01;
const CHANGED_TAIL: f64 = 0.005;

struct Listener {
    property: AudioUnitPropertyID,
    proc: AudioUnitPropertyListenerProc,
    user_data: *mut c_void,
}

struct State {
    unit: AudioUnit,
    subtype: [u8; 4],
    /// The format of each output.
    formats: Vec<AudioStreamBasicDescription>,
    /// The layout of the first output, for the `LAYOUTS` registration.
    layout: Option<AudioChannelLayoutTag>,
    max_frames: u32,
    initialized: bool,
    values: [f32; 4],
    renamed: bool,
    /// In seconds.
    latency: f64,
    tail: f64,
    listeners: Vec<Listener>,
    output: Option<OutputTarget>,
    list_output: Option<RcBlock<EventListBlock>>,
    /// MIDI received for the next render, with its offset into it.
    received: Vec<(u32, Vec<u8>)>,
    /// The words of the event list packets received for the next render, with their offsets.
    received_packets: Vec<(u32, Vec<u32>)>,
    scratch: Vec<f32>,
    names: [CFRetained<CFString>; 4],
}

impl State {
    fn mode_names(&self) -> [&'static str; 2] {
        if self.renamed {
            ["Dry", "Wet"]
        } else {
            ["Off", "On"]
        }
    }
}

#[repr(C)]
struct Instance {
    interface: AudioComponentPlugInInterface,
    state: Mutex<State>,
}

/// # Safety
///
/// `this` must be an instance [`factory`] made that has not been closed.
unsafe fn state<'a>(this: NonNull<c_void>) -> MutexGuard<'a, State> {
    // SAFETY: every method receives the instance the factory created.
    unsafe { this.cast::<Instance>().as_ref() }
        .state
        .lock()
        .unwrap()
}

fn stereo(sample_rate: f64) -> AudioStreamBasicDescription {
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

/// # Safety
///
/// `description` is the description of the registered component AudioToolbox instantiates.
unsafe extern "C-unwind" fn factory(
    description: NonNull<AudioComponentDescription>,
) -> *mut AudioComponentPlugInInterface {
    // SAFETY: the system passes the description of the registered component it instantiates.
    let subtype = unsafe { description.as_ref() }
        .componentSubType
        .to_be_bytes();
    let outputs = match subtype {
        AUXILIARY => 2,
        SILENT => 0,
        _ => 1,
    };
    let instance = Box::new(Instance {
        interface: AudioComponentPlugInInterface {
            Open: open,
            Close: close,
            Lookup: lookup,
            reserved: std::ptr::null_mut(),
        },
        state: Mutex::new(State {
            unit: std::ptr::null_mut(),
            subtype,
            formats: vec![stereo(48_000.0); outputs],
            layout: None,
            max_frames: 1156,
            initialized: false,
            values: [0.0; 4],
            renamed: false,
            latency: 0.0,
            tail: if subtype == HOUR { HOUR_TAIL } else { 0.0 },
            listeners: Vec::new(),
            output: None,
            list_output: None,
            received: Vec::new(),
            received_packets: Vec::new(),
            scratch: Vec::new(),
            names: NAMES.map(CFString::from_str),
        }),
    });
    Box::into_raw(instance).cast()
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn open(this: NonNull<c_void>, unit: AudioComponentInstance) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    unsafe { state(this) }.unit = unit;
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn close(this: NonNull<c_void>) -> OsStatus {
    // SAFETY: `this` is the box the factory made, which AudioToolbox closes once.
    drop(unsafe { Box::from_raw(this.cast::<Instance>().as_ptr()) });
    0
}

extern "C-unwind" fn lookup(selector: i16) -> AudioComponentMethod {
    let method: *const c_void = match selector {
        0x0001 => initialize as *const c_void,
        0x0002 => no_op as *const c_void,
        0x0003 => get_property_info as *const c_void,
        0x0004 => get_property as *const c_void,
        0x0005 => set_property as *const c_void,
        0x0006 => get_parameter as *const c_void,
        0x0007 => set_parameter as *const c_void,
        0x0009 => reset as *const c_void,
        0x000A => add_listener as *const c_void,
        0x000B => remove_listener as *const c_void,
        0x0012 => remove_listener_with_user_data as *const c_void,
        0x000E => render as *const c_void,
        0x0011 => schedule_parameters as *const c_void,
        0x0101 => midi_event as *const c_void,
        0x0102 => sysex as *const c_void,
        0x0107 => midi_event_list as *const c_void,
        _ => return None,
    };
    // SAFETY: each function has the signature of its selector's API call.
    unsafe { std::mem::transmute::<*const c_void, AudioComponentMethod>(method) }
}

extern "C-unwind" fn no_op(_: NonNull<c_void>) -> OsStatus {
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn initialize(this: NonNull<c_void>) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    let mut state = unsafe { state(this) };
    if state
        .formats
        .windows(2)
        .any(|pair| pair[0].mSampleRate != pair[1].mSampleRate)
    {
        return kAudioUnitErr_FormatNotSupported;
    }
    state.initialized = true;
    0
}

extern "C-unwind" fn reset(_: NonNull<c_void>, _: AudioUnitScope, _: u32) -> OsStatus {
    // The product is zero only when the thread flushes subnormal results.
    let product = std::hint::black_box(f32::MIN_POSITIVE / 2.0) * std::hint::black_box(1.0f32);
    RESETS_FLUSHED.lock().unwrap().push(product == 0.0);
    0
}

/// The size of a property, or None when the unit does not have it there.
fn property_size(
    state: &State,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
) -> Option<usize> {
    let global = scope == kAudioUnitScope_Global;
    let output = scope == kAudioUnitScope_Output && (element as usize) < state.formats.len();
    let layouts = state.subtype == LAYOUTS && output;
    Some(match id {
        SAMPLE_RATE | LATENCY | TAIL_TIME => size_of::<f64>(),
        CLASS_INFO if global => size_of::<*const c_void>(),
        PARAMETER_LIST => usize::from(global) * NAMES.len() * size_of::<u32>(),
        PARAMETER_INFO if global && element <= CHANGE => size_of::<AudioUnitParameterInfo>(),
        SHORT_NAME if global => size_of::<AudioUnitParameterIDName>(),
        DEPENDENTS if global && element == RENAME => size_of::<AUDependentParameter>(),
        OVERVIEW if global && element == 0 => size_of::<[AudioUnitParameter; 2]>(),
        PARAMETER_VALUE_STRINGS if global && element == MODE => size_of::<*const CFArray>(),
        PARAMETER_STRING_FROM_VALUE => size_of::<AudioUnitParameterStringFromValue>(),
        STREAM_FORMAT if output => size_of::<AudioStreamBasicDescription>(),
        CHANNEL_LAYOUT if layouts => size_of::<AudioChannelLayout>(),
        SUPPORTED_LAYOUT_TAGS if layouts => size_of_val(&SUPPORTED_LAYOUTS),
        ELEMENT_COUNT | MAXIMUM_FRAMES_PER_SLICE => size_of::<u32>(),
        SUPPORTED_NUM_CHANNELS => size_of::<AUChannelInfo>(),
        MIDI_OUTPUT_CALLBACK_INFO => size_of::<*const CFArray>(),
        MIDI_OUTPUT_CALLBACK => size_of::<OutputTarget>(),
        UNIT_MIDI_PROTOCOL if global && state.subtype == MIDI2 => size_of::<i32>(),
        MIDI_OUTPUT_EVENT_LIST_CALLBACK if global && state.subtype == MIDI2 => {
            size_of::<*const c_void>()
        }
        _ => return None,
    })
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn get_property_info(
    this: NonNull<c_void>,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
    size: *mut u32,
    writable: *mut u8,
) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    let Some(bytes) = property_size(&*unsafe { state(this) }, id, scope, element) else {
        return kAudioUnitErr_InvalidProperty;
    };
    // SAFETY: the caller passes null or valid outputs.
    unsafe {
        if let Some(size) = size.as_mut() {
            *size = bytes as u32;
        }
        if let Some(writable) = writable.as_mut() {
            *writable = u8::from(matches!(
                id,
                SAMPLE_RATE
                    | STREAM_FORMAT
                    | CHANNEL_LAYOUT
                    | MAXIMUM_FRAMES_PER_SLICE
                    | MIDI_OUTPUT_CALLBACK
                    | CLASS_INFO
            ));
        }
    }
    0
}

fn parameter_info(state: &State, id: u32) -> AudioUnitParameterInfo {
    AudioUnitParameterInfo {
        name: [0; 52],
        unitName: std::ptr::null(),
        clumpID: 0,
        cfNameString: CFRetained::as_ptr(&state.names[id as usize]).as_ptr(),
        unit: AudioUnitParameterUnit::Indexed,
        minValue: 0.0,
        maxValue: match id {
            STEPS => 22.0,
            CHANGE => ANNOUNCED_TAIL as f32,
            _ => 1.0,
        },
        defaultValue: 0.0,
        flags: AudioUnitParameterOptions::Flag_IsReadable
            | AudioUnitParameterOptions::Flag_IsWritable
            | AudioUnitParameterOptions::Flag_HasCFNameString
            | if id == MODE {
                AudioUnitParameterOptions::Flag_NonRealTime
            } else if id == RENAME {
                AudioUnitParameterOptions::Flag_ExpertMode
                    | AudioUnitParameterOptions::Flag_IsGlobalMeta
            } else {
                AudioUnitParameterOptions::empty()
            },
    }
}

/// Writes `value` to a property's output, checking the size the caller offers.
///
/// # Safety
///
/// `data` must be writable for `*size` bytes.
unsafe fn put<T>(data: *mut c_void, size: *mut u32, value: T) -> OsStatus {
    // SAFETY: the caller guarantees `data` is writable for `*size` bytes, and `size` is the
    // caller's.
    unsafe {
        if (*size as usize) < size_of::<T>() {
            return kAudioUnitErr_InvalidProperty;
        }
        data.cast::<T>().write_unaligned(value);
        *size = size_of::<T>() as u32;
    }
    0
}

/// A retained CFArray of `names`, which the caller of a property releases.
fn names_array(names: &[&str]) -> *const CFArray {
    let names: Vec<_> = names.iter().map(|name| CFString::from_str(name)).collect();
    CFRetained::into_raw(CFArray::from_retained_objects(&names))
        .as_ptr()
        .cast_const()
        .cast()
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn get_property(
    this: NonNull<c_void>,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
    data: *mut c_void,
    size: *mut u32,
) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    let state = unsafe { state(this) };
    if property_size(&state, id, scope, element).is_none() {
        return kAudioUnitErr_InvalidProperty;
    }
    // SAFETY: the caller passes an output of the size the property info reported.
    unsafe {
        match id {
            SAMPLE_RATE => put(
                data,
                size,
                state
                    .formats
                    .first()
                    .map_or(48_000.0, |format| format.mSampleRate),
            ),
            LATENCY => put(data, size, state.latency),
            TAIL_TIME => put(data, size, state.tail),
            CLASS_INFO => put(data, size, save(&state)),
            PARAMETER_LIST if scope == kAudioUnitScope_Global => {
                put(data, size, [MODE, RENAME, STEPS, CHANGE])
            }
            PARAMETER_LIST => {
                *size = 0;
                0
            }
            PARAMETER_INFO => put(data, size, parameter_info(&state, element)),
            SHORT_NAME => {
                let request = data.cast::<AudioUnitParameterIDName>();
                if (*request).inID != RENAME || (*request).inDesiredLength != 8 {
                    return kAudioUnitErr_InvalidParameter;
                }
                (*request).outName = CFRetained::into_raw(CFString::from_str("Names")).as_ptr();
                0
            }
            DEPENDENTS => put(
                data,
                size,
                AUDependentParameter {
                    mScope: kAudioUnitScope_Global,
                    mParameterID: MODE,
                },
            ),
            OVERVIEW => put(
                data,
                size,
                [RENAME, MODE].map(|id| AudioUnitParameter {
                    mAudioUnit: state.unit,
                    mParameterID: id,
                    mScope: kAudioUnitScope_Global,
                    mElement: 0,
                }),
            ),
            PARAMETER_VALUE_STRINGS => put(data, size, names_array(&state.mode_names())),
            PARAMETER_STRING_FROM_VALUE => {
                // Formats values the way AUBase does, from the value strings.
                let request = data.cast::<AudioUnitParameterStringFromValue>();
                if (*request).inParamID != MODE {
                    return kAudioUnitErr_InvalidParameter;
                }
                let index = (*request).inValue.read().round() as usize;
                let Some(name) = state.mode_names().get(index).copied() else {
                    return kAudioUnitErr_InvalidParameter;
                };
                (*request).outString = CFRetained::into_raw(CFString::from_str(name)).as_ptr();
                0
            }
            STREAM_FORMAT => put(data, size, state.formats[element as usize]),
            CHANNEL_LAYOUT => match state.layout {
                Some(tag) => put(
                    data,
                    size,
                    AudioChannelLayout {
                        mChannelLayoutTag: tag,
                        mChannelBitmap: AudioChannelBitmap(0),
                        mNumberChannelDescriptions: 0,
                        mChannelDescriptions: [AudioChannelDescription {
                            mChannelLabel: 0,
                            mChannelFlags: AudioChannelFlags(0),
                            mCoordinates: [0.0; 3],
                        }],
                    },
                ),
                None => kAudioUnitErr_InvalidPropertyValue,
            },
            SUPPORTED_LAYOUT_TAGS => put(data, size, SUPPORTED_LAYOUTS),
            ELEMENT_COUNT => put(
                data,
                size,
                if scope == kAudioUnitScope_Input {
                    0
                } else {
                    state.formats.len() as u32
                },
            ),
            MAXIMUM_FRAMES_PER_SLICE => put(data, size, state.max_frames),
            SUPPORTED_NUM_CHANNELS => put(
                data,
                size,
                AUChannelInfo {
                    inChannels: 0,
                    outChannels: match state.subtype {
                        LAYOUTS => -1,
                        SILENT => 0,
                        _ => 2,
                    },
                },
            ),
            MIDI_OUTPUT_CALLBACK_INFO => put(data, size, names_array(&["Out"])),
            UNIT_MIDI_PROTOCOL => put(data, size, MIDIProtocolID::Protocol_2_0.0),
            _ => kAudioUnitErr_InvalidProperty,
        }
    }
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn set_property(
    this: NonNull<c_void>,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
    data: *const c_void,
    size: u32,
) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    let mut state = unsafe { state(this) };
    let size = size as usize;
    // SAFETY: the caller passes `size` readable bytes.
    unsafe {
        match id {
            SAMPLE_RATE
                if scope == kAudioUnitScope_Output
                    && (element as usize) < state.formats.len()
                    && size == size_of::<f64>() =>
            {
                state.formats[element as usize].mSampleRate = data.cast::<f64>().read_unaligned();
                0
            }
            STREAM_FORMAT
                if scope == kAudioUnitScope_Output
                    && (element as usize) < state.formats.len()
                    && size == size_of::<AudioStreamBasicDescription>() =>
            {
                let format = data.cast::<AudioStreamBasicDescription>().read_unaligned();
                let channels = if state.subtype == LAYOUTS {
                    &[2, 4][..]
                } else {
                    &[2]
                };
                let expected = AudioStreamBasicDescription {
                    mChannelsPerFrame: format.mChannelsPerFrame,
                    ..stereo(format.mSampleRate)
                };
                if !channels.contains(&format.mChannelsPerFrame) || format != expected {
                    return kAudioUnitErr_FormatNotSupported;
                }
                if format.mChannelsPerFrame != state.formats[element as usize].mChannelsPerFrame {
                    state.layout = None;
                }
                state.formats[element as usize] = format;
                0
            }
            STREAM_FORMAT => kAudioUnitErr_InvalidElement,
            CHANNEL_LAYOUT
                if state.subtype == LAYOUTS
                    && scope == kAudioUnitScope_Output
                    && element == 0
                    && size >= size_of::<AudioChannelLayoutTag>() =>
            {
                // Like AUBase, the unit takes only the tags it lists, of its channel count.
                let tag = data.cast::<AudioChannelLayoutTag>().read_unaligned();
                if !SUPPORTED_LAYOUTS.contains(&tag)
                    || tag & 0xffff != state.formats[0].mChannelsPerFrame
                {
                    return kAudioUnitErr_InvalidPropertyValue;
                }
                state.layout = Some(tag);
                0
            }
            MAXIMUM_FRAMES_PER_SLICE if size == size_of::<u32>() => {
                let frames = data.cast::<u32>().read_unaligned();
                state.max_frames = if state.subtype == LIMITED {
                    frames.min(FRAME_LIMIT)
                } else {
                    frames
                };
                0
            }
            MIDI_OUTPUT_CALLBACK if size == size_of::<OutputTarget>() => {
                state.output = Some(data.cast::<OutputTarget>().read_unaligned());
                0
            }
            // The callback is an `AUMIDIEventListBlock`, or null for none, which the unit copies.
            MIDI_OUTPUT_EVENT_LIST_CALLBACK
                if state.subtype == MIDI2 && size == size_of::<*const c_void>() =>
            {
                let block = data
                    .cast::<*mut DynBlock<EventListBlock>>()
                    .read_unaligned();
                state.list_output = RcBlock::copy(block);
                0
            }
            HOST_MIDI_PROTOCOL if size == size_of::<i32>() => {
                HOST_PROTOCOLS
                    .lock()
                    .unwrap()
                    .push((state.subtype, data.cast::<i32>().read_unaligned()));
                0
            }
            CLASS_INFO if state.subtype == LATE_STATE && !state.initialized => {
                kAudioUnitErr_Uninitialized
            }
            CLASS_INFO if size == size_of::<*const c_void>() => {
                restore(&mut state, data.cast::<*const c_void>().read_unaligned())
            }
            CONTEXT_NAME if size == size_of::<*const CFString>() => {
                // A null name clears it; a name is a CFString live for the call.
                let name = data.cast::<*const CFString>().read_unaligned().as_ref();
                CONTEXT_NAMES
                    .lock()
                    .unwrap()
                    .push(name.map(ToString::to_string));
                0
            }
            // The bridge also sets properties this unit has no use for, such as host callbacks.
            _ => 0,
        }
    }
}

/// The keys of the unit's state that name its registration.
const CODES: [&str; 3] = ["type", "subtype", "manufacturer"];

/// The registration's codes, in the order of [`CODES`].
fn codes(state: &State) -> [i32; 3] {
    [
        kAudioUnitType_MIDIProcessor,
        u32::from_be_bytes(state.subtype),
        u32::from_be_bytes(*b"Plgh"),
    ]
    .map(|code| code as i32)
}

/// The unit's state as a retained property list, which the caller of the property releases.
fn save(state: &State) -> *const c_void {
    let data: Vec<u8> = state
        .values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    let numbers = codes(state).map(CFNumber::new_i32);
    let version = CFNumber::new_i32(0);
    let data = CFData::from_bytes(&data);
    let keys = ["version", CODES[0], CODES[1], CODES[2], "data"].map(CFString::from_str);
    let keys: Vec<&CFString> = keys.iter().map(|key| &**key).collect();
    let values: [&CFType; 5] = [&version, &numbers[0], &numbers[1], &numbers[2], &data];
    let dictionary = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    CFRetained::into_raw(dictionary)
        .as_ptr()
        .cast_const()
        .cast()
}

/// The value of `key` in `dictionary` when it has type `T`.
fn entry<'a, T: ConcreteType>(dictionary: &'a CFDictionary, key: &str) -> Option<&'a T> {
    let key = CFString::from_str(key);
    // SAFETY: the dictionary's keys and values are CF objects; the value stays alive with it.
    let value = unsafe { dictionary.value((&raw const *key).cast()) };
    // SAFETY: a non-null value is a CF object.
    unsafe { value.cast::<CFType>().as_ref() }?.downcast_ref::<T>()
}

/// Restores the values of a state from `plist`, refusing one of another registration.
fn restore(state: &mut State, plist: *const c_void) -> OsStatus {
    // SAFETY: the caller passes a property list, a CF object, or null.
    let Some(dictionary) = (unsafe { plist.cast::<CFType>().as_ref() })
        .and_then(|plist| plist.downcast_ref::<CFDictionary>())
    else {
        return kAudioUnitErr_InvalidPropertyValue;
    };
    let ours = CODES.iter().zip(codes(state)).all(|(key, code)| {
        entry::<CFNumber>(dictionary, key).and_then(CFNumber::as_i32) == Some(code)
    });
    let data = entry::<CFData>(dictionary, "data").map(CFData::to_vec);
    match data.as_deref().map(<[u8; 16]>::try_from) {
        Some(Ok(bytes)) if ours => {
            for (value, bytes) in state.values.iter_mut().zip(bytes.as_chunks::<4>().0) {
                *value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            }
            0
        }
        _ => kAudioUnitErr_InvalidPropertyValue,
    }
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn add_listener(
    this: NonNull<c_void>,
    property: AudioUnitPropertyID,
    proc: AudioUnitPropertyListenerProc,
    user_data: *mut c_void,
) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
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
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn remove_listener(
    this: NonNull<c_void>,
    property: AudioUnitPropertyID,
    proc: AudioUnitPropertyListenerProc,
) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    unsafe { state(this) }
        .listeners
        .retain(|listener| listener.property != property || !same_proc(listener.proc, proc));
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn remove_listener_with_user_data(
    this: NonNull<c_void>,
    property: AudioUnitPropertyID,
    proc: AudioUnitPropertyListenerProc,
    user_data: *mut c_void,
) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    unsafe { state(this) }.listeners.retain(|listener| {
        listener.property != property
            || !same_proc(listener.proc, proc)
            || listener.user_data != user_data
    });
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn get_parameter(
    this: NonNull<c_void>,
    id: u32,
    scope: AudioUnitScope,
    _: u32,
    value: *mut f32,
) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    match unsafe { state(this) }.values.get(id as usize) {
        Some(&current) if scope == kAudioUnitScope_Global => {
            // SAFETY: the caller passes a valid output.
            unsafe { *value = current };
            0
        }
        _ => kAudioUnitErr_InvalidParameter,
    }
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn set_parameter(
    this: NonNull<c_void>,
    id: u32,
    scope: AudioUnitScope,
    _: u32,
    value: f32,
    _: u32,
) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    let mut state = unsafe { state(this) };
    if scope != kAudioUnitScope_Global || id as usize >= state.values.len() {
        return kAudioUnitErr_InvalidParameter;
    }
    if id == STEPS {
        STEPS_RECEIVED.lock().unwrap().push((None, value));
    }
    state.values[id as usize] = value;
    match id {
        RENAME if value >= 0.5 && !state.renamed => {
            state.renamed = true;
            notify(state, PARAMETER_VALUE_STRINGS, MODE);
        }
        CHANGE => match value.round() as u32 {
            STATE_CHANGE => notify(state, CLASS_INFO, 0),
            ANNOUNCED_LATENCY => {
                state.latency = CHANGED_LATENCY;
                notify(state, LATENCY, 0);
            }
            SILENT_LATENCY => state.latency = CHANGED_LATENCY,
            ANNOUNCED_TAIL => {
                state.tail = CHANGED_TAIL;
                notify(state, TAIL_TIME, 0);
            }
            _ => {}
        },
        _ => {}
    }
    0
}

/// Calls the listeners of `property` on this thread, as a unit announces a change.
fn notify(state: MutexGuard<'_, State>, property: AudioUnitPropertyID, element: u32) {
    let unit = state.unit;
    let listeners: Vec<_> = state
        .listeners
        .iter()
        .filter(|listener| listener.property == property)
        .map(|listener| (listener.proc, listener.user_data))
        .collect();
    // Listeners may query the unit, so they run without its lock.
    drop(state);
    for (proc, user_data) in listeners {
        if let (Some(proc), Some(user_data)) = (proc, NonNull::new(user_data)) {
            // SAFETY: the listener registered this proc with this user data, and the unit is open.
            unsafe { proc(user_data, unit, property, kAudioUnitScope_Global, element) };
        }
    }
}

/// AudioUnitParameterEvent: an immediate event's values are its buffer offset and value.
#[repr(C)]
struct ScheduledEvent {
    scope: u32,
    element: u32,
    parameter: u32,
    kind: u32,
    values: [u32; 4],
}
const IMMEDIATE: u32 = 1;

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn schedule_parameters(
    _: NonNull<c_void>,
    events: *const ScheduledEvent,
    count: u32,
) -> OsStatus {
    // SAFETY: the caller passes `count` events.
    for event in unsafe { std::slice::from_raw_parts(events, count as usize) } {
        if event.parameter == STEPS && event.kind == IMMEDIATE {
            STEPS_RECEIVED
                .lock()
                .unwrap()
                .push((Some(event.values[0]), f32::from_bits(event.values[1])));
        }
    }
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn midi_event(
    this: NonNull<c_void>,
    status: u32,
    data1: u32,
    data2: u32,
    offset: u32,
) -> OsStatus {
    // A v2 unit receives every message as a status and two data bytes, and knows from the status
    // how many of them it has.
    let length = match status {
        0xC0..=0xDF => 2,
        0xF8.. => 1,
        _ => 3,
    };
    let bytes = [status as u8, data1 as u8, data2 as u8];
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    unsafe { state(this) }
        .received
        .push((offset, bytes[..length].to_vec()));
    0
}

/// v2 units receive system exclusive messages without a time; this one sends them at the start.
///
/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and `data`
/// holds `length` readable bytes.
unsafe extern "C-unwind" fn sysex(this: NonNull<c_void>, data: *const u8, length: u32) -> OsStatus {
    // SAFETY: the caller passes `length` readable bytes.
    let bytes = unsafe { std::slice::from_raw_parts(data, length as usize) }.to_vec();
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    unsafe { state(this) }.received.push((0, bytes));
    0
}

/// Receives an event list, whose packets the unit sends back in the next render, one list each, at
/// the call's offset plus the packet's time stamp, as `MusicDevice.h` defines a packet's offset.
///
/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and `list`
/// is a valid event list, packets of which follow each other.
unsafe extern "C-unwind" fn midi_event_list(
    this: NonNull<c_void>,
    offset: u32,
    list: *const MIDIEventList,
) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    let mut state = unsafe { state(this) };
    // SAFETY: the caller passes a valid list whose packets each follow the one before.
    unsafe {
        let mut packet = std::ptr::addr_of!((*list).packet).cast::<MIDIEventPacket>();
        for _ in 0..(*list).numPackets {
            let stamp = std::ptr::addr_of!((*packet).timeStamp).read_unaligned() as u32;
            let count = std::ptr::addr_of!((*packet).wordCount).read_unaligned() as usize;
            let words = std::ptr::addr_of!((*packet).words).cast::<u32>();
            let received = (0..count).map(|index| words.add(index).read_unaligned());
            state
                .received_packets
                .push((offset + stamp, received.collect()));
            packet = words.add(count).cast();
        }
    }
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an instance [`factory`] made, and
/// every pointer is valid as the call's documentation describes.
unsafe extern "C-unwind" fn render(
    this: NonNull<c_void>,
    _: *mut AudioUnitRenderActionFlags,
    time: *const AudioTimeStamp,
    element: u32,
    frames: u32,
    data: *mut AudioBufferList,
) -> OsStatus {
    // SAFETY: AudioToolbox passes the instance the factory made, open until `close`.
    let mut state = unsafe { state(this) };
    if state.subtype == SILENT {
        // SAFETY: the caller passes its buffer list or null.
        let buffers = unsafe { data.as_ref() }.map(|list| list.mNumberBuffers);
        SILENT_RENDERS.lock().unwrap().push((element, buffers));
        if buffers.is_none() {
            return kAudioUnitErr_InvalidParameter;
        }
    }
    if state.values[STEPS as usize] == TIMED {
        // SAFETY: the caller passes a valid time stamp.
        RENDER_TIMES
            .lock()
            .unwrap()
            .push(unsafe { (*time).mSampleTime });
    }
    if state
        .received
        .iter()
        .any(|(_, bytes)| bytes[..] == [0x90, FAIL_KEY, 1])
    {
        state.received.clear();
        return kAudioUnitErr_InvalidParameter;
    }
    let frames = frames as usize;
    state.scratch.resize(2 * frames, 0.0);
    let scratch = state.scratch.as_mut_ptr();
    // SAFETY: the caller passes a buffer list with its declared buffers; a null buffer asks the
    // unit for its own.
    let buffers = unsafe {
        std::slice::from_raw_parts_mut(
            (*data).mBuffers.as_mut_ptr(),
            (*data).mNumberBuffers as usize,
        )
    };
    for (index, buffer) in buffers.iter_mut().enumerate() {
        if buffer.mData.is_null() {
            // SAFETY: the output is stereo, so the index is below two, and the scratch holds two
            // channels of `frames`.
            buffer.mData = unsafe { scratch.add(index * frames) }.cast();
        }
        buffer.mDataByteSize = (frames * size_of::<f32>()) as u32;
        // SAFETY: each buffer holds `frames` samples: the host's for the render call, or the
        // scratch.
        unsafe { std::ptr::write_bytes(buffer.mData.cast::<f32>(), 0, frames) };
    }
    let (legacy, packets): (Vec<_>, Vec<_>) = std::mem::take(&mut state.received_packets)
        .into_iter()
        .partition(|(_, words)| {
            words.first().is_some_and(|&word| {
                word >> 28 == 4
                    && (word >> 20) & 0xF == 9
                    && (word >> 8) & 0x7F == u32::from(LEGACY_KEY)
            })
        });
    if let Some(output) = &state.list_output {
        // SAFETY: the caller passes a valid time stamp.
        let start = unsafe { (*time).mSampleTime } as i64;
        for (offset, words) in packets {
            let mut packet = [0; 64];
            packet[..words.len()].copy_from_slice(&words);
            let list = MIDIEventList {
                protocol: MIDIProtocolID::Protocol_2_0,
                numPackets: 1,
                packet: [MIDIEventPacket {
                    timeStamp: 0,
                    wordCount: words.len() as u32,
                    words: packet,
                }],
            };
            output.call((start + i64::from(offset), 0, std::ptr::from_ref(&list)));
        }
    }
    let mut received = std::mem::take(&mut state.received);
    received.extend(legacy.into_iter().map(|(offset, words)| {
        let channel = ((words[0] >> 16) & 0xF) as u8;
        (offset, vec![0x90 | channel, LEGACY_KEY, 100])
    }));
    let Some(OutputTarget {
        callback: Some(callback),
        user_data,
    }) = state.output
    else {
        return 0;
    };
    for (offset, bytes) in received {
        let mut data = [0; 256];
        data[..bytes.len()].copy_from_slice(&bytes);
        // A packet's time is its offset into the rendered block.
        let list = PacketList {
            count: 1,
            packet: Packet {
                time: u64::from(offset),
                length: bytes.len() as u16,
                data,
            },
        };
        // SAFETY: the host registered this callback with this user data, and `list` is a local.
        unsafe { callback(user_data, time, 0, &list) };
    }
    0
}

fn description(subtype: [u8; 4]) -> AudioComponentDescription {
    AudioComponentDescription {
        componentType: kAudioUnitType_MIDIProcessor,
        componentSubType: u32::from_be_bytes(subtype),
        componentManufacturer: u32::from_be_bytes(*b"Plgh"),
        componentFlags: 0,
        componentFlagsMask: 0,
    }
}

/// Registers the unit's registrations once and returns the class ID of the one with `subtype`.
fn registered(subtype: [u8; 4]) -> String {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        for (subtype, name) in [
            (ECHO, "plughost: v2 echo"),
            (LIMITED, "plughost: v2 limited"),
            (AUXILIARY, "plughost: v2 auxiliary"),
            (HOUR, "plughost: v2 hour tail"),
            (LAYOUTS, "plughost: v2 layouts"),
            (SILENT, "plughost: v2 without audio"),
            (LATE_STATE, "plughost: v2 late state"),
            (MIDI2, "plughost: v2 MIDI 2.0"),
        ] {
            // SAFETY: the description and name are values, and `factory` has the factory signature.
            unsafe {
                AudioComponentRegister(
                    NonNull::from(&description(subtype)),
                    &CFString::from_str(name),
                    1,
                    Some(factory),
                );
            }
        }
    });
    let id = format!(
        "{:08X}{:08X}{:08X}",
        kAudioUnitType_MIDIProcessor,
        u32::from_be_bytes(subtype),
        u32::from_be_bytes(*b"Plgh")
    );
    assert!(
        au::components()
            .iter()
            .any(|component| component.id.class_id().to_string() == id)
    );
    id
}

fn class_id() -> String {
    registered(ECHO)
}

/// Prepares the registration with `subtype` with its first output active and stereo.
fn prepare(
    subtype: [u8; 4],
    sample_rate: f64,
    max_frames: usize,
) -> Result<Plugin, plughost_formats::Error> {
    prepare_output(subtype, sample_rate, max_frames, Layout::Stereo)
}

/// Prepares the registration with `subtype` with its first output active in `layout`.
fn prepare_output(
    subtype: [u8; 4],
    sample_rate: f64,
    max_frames: usize,
    layout: Layout,
) -> Result<Plugin, plughost_formats::Error> {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&registered(subtype)) }.unwrap();
    prepare_plugin(&mut plugin, sample_rate, max_frames, layout)?;
    Ok(plugin)
}

/// Prepares `plugin` with its first output active in `layout`.
fn prepare_plugin(
    plugin: &mut Plugin,
    sample_rate: f64,
    max_frames: usize,
    layout: Layout,
) -> Result<(), plughost_formats::Error> {
    let output = plugin
        .audio_buses()
        .unwrap()
        .into_iter()
        .find(|bus| bus.direction == AudioDirection::Output)
        .unwrap();
    plugin.prepare_audio(
        &AudioConfig::new(
            sample_rate,
            max_frames,
            SampleFormat::F32,
            Vec::new(),
            vec![AudioBusConfig::new(output.id, layout, true)],
        )
        .with_events(EventConfig::new(vec![0], vec![0])),
    )?;
    Ok(())
}

fn prepared() -> Plugin {
    prepare(ECHO, 48_000.0, 512).unwrap()
}

fn block(plugin: &mut Plugin, events: &Events) -> Events {
    let mut output = vec![vec![0.0f32; 512]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    let mut produced = Events::for_block();
    plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(512),
            &[],
            &mut outputs,
            &[],
            events,
            &mut produced,
        )
        .unwrap();
    produced
}

#[test]
fn midi_a_v2_unit_sends_arrives_through_the_bridge_at_its_offsets() {
    let mut plugin = prepared();
    let events = Events::from_iter([
        Event::note_on(100, 0, 60, 100),
        Event::control_change(300, 1, 7, 64),
    ]);
    assert_eq!(block(&mut plugin, &events), events);
    let sysex = Event::sysex(200, &[0xF0, 0x7D, 0x01, 0x02, 0xF7]);
    assert_eq!(
        block(&mut plugin, &Events::from_iter([sysex])),
        [sysex.at(0)]
    );
    assert_eq!(block(&mut plugin, &Events::new()), []);
}

#[test]
fn a_unit_that_takes_midi_2_0_takes_and_sends_packets_of_every_group() {
    let mut plugin = prepare(MIDI2, 48_000.0, 512).unwrap();
    assert!(
        HOST_PROTOCOLS
            .lock()
            .unwrap()
            .contains(&(MIDI2, MIDIProtocolID::Protocol_2_0.0))
    );
    let ports = plugin.event_ports().unwrap();
    assert_eq!(ports.len(), 2);
    assert!(ports.iter().all(|port| port.ump == Support::Supported));
    // A MIDI 2.0 note on of group 0, and one of group 3.
    let on = [0x4091_3C00, 0x8000_0000, 0, 0];
    let elsewhere = [0x4391_3C00, 0x8000_0000, 0, 0];
    let produced = block(
        &mut plugin,
        &Events::from_iter([
            Event::new(100, EventData::Ump(on)),
            Event::new(200, EventData::Ump(elsewhere)),
            Event::note_on(300, 0, 60, 100),
        ]),
    );
    // Other events go in their MIDI 2.0 form, as the translator gives it.
    let mut translated = Vec::new();
    ToMidi2::default().translate(&Event::note_on(0, 0, 60, 100).data, |words| {
        translated.push(words)
    });
    assert_eq!(
        produced,
        [
            Event::new(100, EventData::Ump(on)),
            Event::new(200, EventData::Ump(elsewhere)),
            Event::new(300, EventData::Ump(translated[0])),
        ]
    );
    assert!(plugin.take_diagnostics().records.is_empty());
}

#[test]
fn a_unit_that_takes_midi_2_0_and_sends_midi_1_0_is_heard() {
    // Asked for MIDI 2.0, the unit may still send through its MIDI 1.0 output callback; what it
    // sends there reaches the host in the one form or the other, whole.
    let mut plugin = prepare(MIDI2, 48_000.0, 512).unwrap();
    let on = [0x4091_0000 | u32::from(LEGACY_KEY) << 8, 0x8000_0000, 0, 0];
    let produced = block(
        &mut plugin,
        &Events::from_iter([Event::new(100, EventData::Ump(on))]),
    );
    let sent = [0x91, LEGACY_KEY, 100];
    let heard: Vec<_> = produced
        .iter()
        .map(|event| {
            let bytes = match event.data {
                EventData::Midi(bytes) => Some(bytes),
                EventData::Ump(words) => {
                    let mut bytes = None;
                    to_midi1(&words, |message| {
                        if let Midi1::Message(message) = message {
                            bytes = Some(message);
                        }
                    });
                    bytes
                }
                _ => None,
            };
            (event.offset, bytes)
        })
        .collect();
    assert_eq!(heard, [(100, Some(sent))]);
    assert!(plugin.take_diagnostics().records.is_empty());
}

#[test]
fn a_unit_that_takes_midi_1_0_takes_what_a_packet_of_group_0_translates_to() {
    let mut plugin = prepared();
    // The host protocol would turn the unit's MIDI 1.0 output into MIDI 2.0.
    assert!(
        HOST_PROTOCOLS
            .lock()
            .unwrap()
            .iter()
            .all(|(subtype, _)| *subtype != ECHO)
    );
    let ports = plugin.event_ports().unwrap();
    assert!(ports.iter().all(|port| port.ump == Support::Unsupported));
    let produced = block(
        &mut plugin,
        &Events::from_iter([
            Event::new(100, EventData::Ump([0x4091_3C00, 0x8000_0000, 0, 0])),
            // A SysEx of one packet, and a note on of group 3, which has no MIDI 1.0 form.
            Event::new(150, EventData::Ump([0x3002_7D01, 0, 0, 0])),
            Event::new(200, EventData::Ump([0x4391_3C00, 0x8000_0000, 0, 0])),
        ]),
    );
    // v2 units receive system exclusive messages without a time.
    assert_eq!(
        produced,
        [
            Event::sysex(0, &[0xF0, 0x7D, 0x01, 0xF7]),
            Event::note_on(100, 1, 60, 64),
        ]
    );
    let diagnostics = plugin.take_diagnostics().records;
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(
        diagnostics[0]
            .message
            .strip_prefix(plughost_core::messages::UNDELIVERED_UMP)
            .map(str::trim),
        Some("1"),
        "{diagnostics:?}"
    );
}

#[test]
fn a_note_parameter_is_refused_before_anything_is_scheduled() {
    let mut plugin = prepared();
    let mut output = vec![vec![0.0f32; 512]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    let events = Events::from_iter([
        Event::note_on(0, 0, 60, 100),
        Event::new(
            10,
            EventData::NoteParameter(NoteParameter::value(u64::from(MODE), 0, 60, 0.5)),
        ),
    ]);
    let error = plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(512),
            &[],
            &mut outputs,
            &[],
            &events,
            &mut Events::for_block(),
        )
        .unwrap_err();
    assert_eq!(
        error.input_error(),
        Some(plughost_core::InputError::NotPerNote {
            id: u64::from(MODE)
        }),
        "{error}"
    );
    // The note on before it was not scheduled either.
    assert_eq!(block(&mut plugin, &Events::new()), []);
}

#[test]
fn system_messages_pass_the_bridge_both_ways_at_their_offsets() {
    let mut plugin = prepared();
    let events = Events::from_iter([
        Event::midi(10, [0xF2, 0x10, 0x01]),
        Event::midi(20, [0xFA, 0, 0]),
        Event::midi(30, [0xF8, 0, 0]),
        Event::midi(40, [0xFB, 0, 0]),
        Event::midi(50, [0xFC, 0, 0]),
    ]);
    assert_eq!(block(&mut plugin, &events), events);
    let diagnostics = plugin.take_diagnostics().records;
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn reset_runs_with_subnormal_numbers_flushed_to_zero() {
    let mut plugin = prepared();
    plugin.reset().unwrap();
    assert_eq!(*RESETS_FLUSHED.lock().unwrap(), [true]);
}

#[test]
fn a_version_2_editor_runs_in_this_process() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    assert!(!plugin.editor_in_extension());
}

/// The value of parameter `id` of `plugin`.
fn value(plugin: &mut Plugin, id: u32) -> f64 {
    plugin
        .parameters()
        .into_iter()
        .find(|(parameter, _)| parameter.id == u64::from(id))
        .unwrap()
        .1
        .unwrap()
}

#[test]
fn a_state_of_another_registration_is_refused_and_the_parameters_stay() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut other = unsafe { Plugin::new(&registered(LIMITED)) }.unwrap();
    other.set_parameter(u64::from(MODE), 1.0).unwrap();
    let saved = other.save_state(StatePurpose::Project).unwrap();
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    let foreign = PluginState::new(plugin.info(), saved.component().to_vec(), None);
    let error = plugin
        .restore_state(&foreign, StatePurpose::Project)
        .unwrap_err();
    assert_eq!(error.kind(), FailureKind::State);
    assert_eq!(value(&mut plugin, MODE), 0.0);

    // Its own state, the same values, it takes.
    plugin.set_parameter(u64::from(MODE), 1.0).unwrap();
    let own = plugin.save_state(StatePurpose::Project).unwrap();
    plugin.set_parameter(u64::from(MODE), 0.0).unwrap();
    plugin.restore_state(&own, StatePurpose::Project).unwrap();
    assert_eq!(value(&mut plugin, MODE), 1.0);
}

#[test]
fn a_state_the_unit_takes_only_once_initialized_is_taken_when_prepared() {
    let mut saved = prepare(LATE_STATE, 48_000.0, 512).unwrap();
    saved.set_parameter(u64::from(MODE), 1.0).unwrap();
    let state = saved.save_state(StatePurpose::Project).unwrap();
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&registered(LATE_STATE)) }.unwrap();
    plugin.restore_state(&state, StatePurpose::Project).unwrap();
    prepare_plugin(&mut plugin, 48_000.0, 512, Layout::Stereo).unwrap();
    assert_eq!(value(&mut plugin, MODE), 1.0);
}

#[test]
fn a_state_refused_once_initialized_fails_one_preparation_and_is_dropped() {
    let mut other = prepare(LIMITED, 48_000.0, 256).unwrap();
    other.set_parameter(u64::from(MODE), 1.0).unwrap();
    let saved = other.save_state(StatePurpose::Project).unwrap();
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&registered(LATE_STATE)) }.unwrap();
    let foreign = PluginState::new(plugin.info(), saved.component().to_vec(), None);
    plugin
        .restore_state(&foreign, StatePurpose::Project)
        .unwrap();
    let error = prepare_plugin(&mut plugin, 48_000.0, 512, Layout::Stereo).unwrap_err();
    assert_eq!(error.kind(), FailureKind::State);
    prepare_plugin(&mut plugin, 48_000.0, 512, Layout::Stereo).unwrap();
    assert_eq!(value(&mut plugin, MODE), 0.0);
}

#[test]
fn renamed_parameter_values_are_reported_as_changed_metadata() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    let details = plugin.parameter_details(u64::from(RENAME)).unwrap();
    assert_eq!(details.info.short_title, "Names");
    assert!(details.info.flags.expert);
    assert!(
        AudioUnitParameterOptions::from_bits_retain(details.native_flags.unwrap())
            .contains(AudioUnitParameterOptions::Flag_IsGlobalMeta)
    );
    assert_eq!(details.dependents, [u64::from(MODE)]);
    assert_eq!(details.overview_index, Some(0));
    let steps = plugin.parameter_details(u64::from(STEPS)).unwrap();
    assert_eq!(steps.info.short_title, steps.info.title);
    assert_eq!(steps.overview_index, None);
    assert!(steps.dependents.is_empty());
    assert_eq!(plugin.parameter_text(u64::from(MODE), 1.0).unwrap(), "On");
    assert!(plugin.take_parameter_events().events.is_empty());

    plugin.set_parameter(u64::from(RENAME), 1.0).unwrap();
    let batch = plugin.take_parameter_events();
    assert_eq!(batch.events, [ParameterEvent::MetadataChanged]);
    assert!(batch.resync_required);
    assert_eq!(plugin.parameter_text(u64::from(MODE), 1.0).unwrap(), "Wet");
    assert!(plugin.take_parameter_events().events.is_empty());
}

#[test]
fn index_values_reach_the_unit_whole_and_scheduled_at_their_offsets() {
    let mut plugin = prepared();
    // 13 / 22 times 22 is 12.999999 in single precision, which a unit that truncates reads as 12.
    let thirteen = 13.0 / 22.0;
    plugin.set_parameter(u64::from(STEPS), thirteen).unwrap();
    let mut output = vec![vec![0.0f32; 512]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(512),
            &[],
            &mut outputs,
            &[plughost_core::ParameterChange::new(
                u64::from(STEPS),
                256,
                thirteen,
            )],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    // Another test times its renders by setting `TIMED`.
    let received: Vec<_> = STEPS_RECEIVED
        .lock()
        .unwrap()
        .iter()
        .copied()
        .filter(|&(_, value)| value != TIMED)
        .collect();
    assert_eq!(received, [(None, 13.0), (Some(256), 13.0)]);
}

#[test]
fn a_failed_render_still_moves_the_timeline_on() {
    let mut plugin = prepared();
    plugin
        .set_parameter(u64::from(STEPS), f64::from(TIMED) / 22.0)
        .unwrap();
    let render = |events: &Events| {
        let mut output = vec![vec![0.0f32; 512]; 2];
        let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
        plugin.processor().process_audio_f32(
            &plughost_core::BlockContext::new(512),
            &[],
            &mut outputs,
            &[],
            events,
            &mut Events::for_block(),
        )
    };
    render(&Events::new()).unwrap();
    render(&Events::from_iter([Event::note_on(0, 0, FAIL_KEY, 1)])).unwrap_err();
    render(&Events::new()).unwrap();
    assert_eq!(*RENDER_TIMES.lock().unwrap(), [0.0, 512.0, 1024.0]);
}

#[test]
fn non_realtime_parameters_allow_edits_but_reject_block_automation() {
    let mut plugin = prepared();
    let (mode, _) = plugin
        .parameters()
        .into_iter()
        .find(|(info, _)| info.id == u64::from(MODE))
        .unwrap();
    assert!(!mode.flags.automatable);
    assert!(!mode.flags.read_only);
    plugin.set_parameter(u64::from(MODE), 1.0).unwrap();
    let (_, value) = plugin
        .parameters()
        .into_iter()
        .find(|(info, _)| info.id == u64::from(MODE))
        .unwrap();
    assert_eq!(value, Some(1.0));
    let mut output = [[7.0f32; 512]; 2];
    let mut channels: Vec<_> = output
        .iter_mut()
        .map(|channel| channel.as_mut_slice())
        .collect();
    let result = plugin.processor().process_audio_f32(
        &plughost_core::BlockContext::new(512),
        &[],
        &mut channels,
        &[
            plughost_core::ParameterChange::new(u64::from(STEPS), 5, 13.0 / 22.0),
            plughost_core::ParameterChange::new(u64::from(MODE), 10, 0.0),
        ],
        &Events::new(),
        &mut Events::for_block(),
    );
    assert_eq!(
        result.unwrap_err().input_error(),
        Some(plughost_core::InputError::NotAutomatable {
            id: u64::from(MODE)
        })
    );
    assert_eq!(output, [[7.0; 512]; 2]);
    block(&mut plugin, &Events::new());
    let steps = plugin
        .parameters()
        .into_iter()
        .find(|(info, _)| info.id == u64::from(STEPS))
        .unwrap()
        .1;
    assert_eq!(
        steps,
        Some(0.0),
        "the valid prefix must not have been scheduled"
    );
}

#[test]
fn a_maximum_block_size_the_unit_lowers_fails_preparation() {
    let error = prepare(LIMITED, 48_000.0, FRAME_LIMIT as usize + 1)
        .err()
        .unwrap();
    assert_eq!(error.kind(), plughost_core::FailureKind::Configuration);
    let plugin = prepare(LIMITED, 48_000.0, FRAME_LIMIT as usize).unwrap();
    let mut output = vec![vec![0.0f32; FRAME_LIMIT as usize]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(FRAME_LIMIT as usize),
            &[],
            &mut outputs,
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
}

#[test]
fn an_inactive_output_runs_at_the_prepared_sample_rate() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let buses = unsafe { Plugin::new(&registered(AUXILIARY)) }
        .unwrap()
        .audio_buses()
        .unwrap();
    assert_eq!(
        buses
            .iter()
            .filter(|bus| bus.direction == AudioDirection::Output)
            .count(),
        2
    );
    prepare(AUXILIARY, 44_100.0, 512).unwrap();
}

#[test]
fn a_v2_unit_takes_the_layouts_it_lists() {
    prepare_output(LAYOUTS, 48_000.0, 512, Layout::Stereo).unwrap();
    prepare_output(LAYOUTS, 48_000.0, 512, Layout::Quad).unwrap();
}

#[test]
fn a_layout_a_v2_unit_refuses_fails_to_prepare() {
    // Four channels the unit takes, in a layout it does not.
    let error = prepare_output(LAYOUTS, 48_000.0, 512, Layout::Ambisonics1)
        .err()
        .unwrap();
    assert_eq!(error.kind(), plughost_core::FailureKind::Configuration);
    assert_eq!(
        error.native_code(),
        Some(kAudioUnitErr_InvalidPropertyValue)
    );
}

#[test]
fn a_tail_of_an_hour_is_infinite() {
    let plugin = prepare(HOUR, 48_000.0, 512).unwrap();
    assert_eq!(plugin.timing().unwrap().tail, Tail::Infinite);
}

/// Sets `CHANGE` to `change`, which the unit makes as it is set, on this thread.
fn make(plugin: &mut Plugin, change: u32) {
    plugin
        .set_parameter(
            u64::from(CHANGE),
            f64::from(change) / f64::from(ANNOUNCED_TAIL),
        )
        .unwrap();
}

#[test]
fn a_state_change_the_unit_announces_is_reported_as_dirty() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    let _ = plugin.take_parameter_events();
    make(&mut plugin, STATE_CHANGE);
    let events = plugin.take_parameter_events().events;
    assert!(
        events.contains(&ParameterEvent::Dirty { dirty: true }),
        "{events:?}"
    );
    assert!(!events.contains(&ParameterEvent::LatencyChanged));
    assert!(!plugin.timing_announced());
}

#[test]
fn an_announced_latency_is_read_at_once_and_reported() {
    let mut plugin = prepared();
    let _ = plugin.take_parameter_events();
    assert!(!plugin.timing_announced());
    let processor = plugin.processor();
    assert!(!processor.timing().unwrap().latency_changed);
    make(&mut plugin, ANNOUNCED_LATENCY);
    // The announced timing is read at once, without waiting for a block.
    assert!(plugin.timing_announced());
    let timing = plugin.poll_timing().unwrap();
    // The host keeps the latency it aligns to, 0, until the unit is reset or prepared again.
    assert_eq!((timing.latency, timing.latency_changed), (0, true));
    assert!(!plugin.timing_announced());
    // The processing thread takes the read without asking the unit.
    let timing = processor.timing().unwrap();
    assert_eq!((timing.latency, timing.latency_changed), (0, true));
    let events = plugin.take_parameter_events().events;
    assert!(
        events.contains(&ParameterEvent::LatencyChanged),
        "{events:?}"
    );
}

#[test]
fn a_latency_the_unit_does_not_announce_is_read_with_the_timing_but_not_reported() {
    let mut plugin = prepared();
    let _ = plugin.take_parameter_events();
    make(&mut plugin, SILENT_LATENCY);
    assert!(!plugin.timing_announced());
    // Nothing reads it at a cadence.
    assert_eq!(plugin.poll_timing(), None);
    let timing = plugin.timing().unwrap();
    assert_eq!((timing.latency, timing.latency_changed), (0, true));
    let events = plugin.take_parameter_events().events;
    assert!(
        !events.contains(&ParameterEvent::LatencyChanged),
        "{events:?}"
    );
}

#[test]
fn an_announced_tail_is_read_at_once_and_reported_without_a_latency_report() {
    let mut plugin = prepared();
    let _ = plugin.take_parameter_events();
    let processor = plugin.processor();
    assert_ne!(processor.timing().unwrap().tail, Tail::Samples(240));
    make(&mut plugin, ANNOUNCED_TAIL);
    assert!(plugin.timing_announced());
    let timing = plugin.poll_timing().unwrap();
    assert_eq!(
        (timing.tail, timing.latency_changed),
        (Tail::Samples(240), false)
    );
    assert!(!plugin.timing_announced());
    let timing = processor.timing().unwrap();
    assert_eq!(
        (timing.tail, timing.latency_changed),
        (Tail::Samples(240), false)
    );
    let events = plugin.take_parameter_events().events;
    assert!(
        events.contains(&ParameterEvent::TailChanged)
            && !events.contains(&ParameterEvent::LatencyChanged),
        "{events:?}"
    );
}

#[test]
fn a_unit_with_its_output_off_receives_and_sends_midi_as_it_renders() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    plugin
        .prepare(&plughost_core::ProcessConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            Layout::None,
            Layout::None,
        ))
        .unwrap();
    let outputs: Vec<_> = plugin
        .audio_buses()
        .unwrap()
        .into_iter()
        .filter(|bus| bus.direction == AudioDirection::Output)
        .map(|bus| bus.active)
        .collect();
    assert_eq!(outputs, [Some(false)]);
    let events = Events::from_iter([
        Event::note_on(100, 0, 60, 100),
        Event::control_change(300, 1, 7, 64),
    ]);
    for _ in 0..2 {
        let mut produced = Events::for_block();
        plugin
            .processor()
            .process_audio_f32(
                &plughost_core::BlockContext::new(512),
                &[],
                &mut [],
                &[],
                &events,
                &mut produced,
            )
            .unwrap();
        assert_eq!(produced, events);
    }
}

#[test]
fn a_unit_without_audio_outputs_renders_into_no_buffers_and_sends_midi() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&registered(SILENT)) }.unwrap();
    plugin
        .prepare(&plughost_core::ProcessConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            Layout::None,
            Layout::None,
        ))
        .unwrap();
    assert_eq!(plugin.audio_buses().unwrap(), []);
    SILENT_RENDERS.lock().unwrap().clear();
    let events = Events::from_iter([
        Event::note_on(100, 0, 60, 100),
        Event::control_change(300, 1, 7, 64),
    ]);
    for _ in 0..2 {
        let mut produced = Events::for_block();
        plugin
            .processor()
            .process_audio_f32(
                &plughost_core::BlockContext::new(512),
                &[],
                &mut [],
                &[],
                &events,
                &mut produced,
            )
            .unwrap();
        assert_eq!(produced, events);
    }
    assert_eq!(*SILENT_RENDERS.lock().unwrap(), [(0, Some(0)); 2]);
}

#[test]
fn a_unit_is_given_the_track_s_name_as_its_context_name_and_none_for_no_track() {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    let track =
        plughost_core::TrackInfo::new("Drums").with_color(plughost_core::TrackColor::rgb(1, 2, 3));
    plugin.set_track_info(Some(&track));
    plugin.set_track_info(Some(&plughost_core::TrackInfo::new("Bass")));
    plugin.set_track_info(None);
    assert_eq!(
        *CONTEXT_NAMES.lock().unwrap(),
        [Some("Drums".to_owned()), Some("Bass".to_owned()), None]
    );
}

#[test]
fn missing_v2_properties_preserve_the_native_error_and_reject_bad_control_data() {
    use plughost_core::{AuMidiMapping, AuMigrationSource, InputError};
    // SAFETY: this test loads only the in-process echo fixture registered above.
    let mut plugin = unsafe { Plugin::new(&class_id()) }.unwrap();
    assert!(!plugin.au_supports_start_stop_note().unwrap());
    assert_eq!(
        plugin.au_start_note(0, 60.5, 100.0, 0).unwrap_err().kind(),
        FailureKind::Unsupported
    );
    let error = plugin.au_midi_mappings().unwrap_err();
    assert_eq!(error.kind(), FailureKind::Unsupported);
    assert_eq!(error.native_code(), Some(kAudioUnitErr_InvalidProperty));
    for (pitch, velocity) in [(f32::NAN, 12.0), (-1.0, 0.0), (62.5, 128.0)] {
        assert_eq!(
            plugin
                .au_start_note(0, pitch, velocity, 0)
                .unwrap_err()
                .input_error(),
            Some(InputError::AuControl)
        );
    }
    let mapping = AuMidiMapping {
        status: 0xb0,
        data1: 1,
        ..AuMidiMapping::default()
    };
    for invalid in [
        AuMidiMapping {
            sub_range: [0.0, f32::INFINITY],
            ..mapping
        },
        AuMidiMapping {
            status: 0x7f,
            ..mapping
        },
        AuMidiMapping {
            status: 0xf0,
            ..mapping
        },
        AuMidiMapping {
            status: 0xf8,
            ..mapping
        },
        AuMidiMapping {
            data1: 128,
            ..mapping
        },
    ] {
        for result in [
            plugin.au_add_midi_mapping(invalid),
            plugin.au_set_midi_mappings(&[mapping, invalid]),
        ] {
            assert_eq!(
                result.unwrap_err().input_error(),
                Some(InputError::AuControl)
            );
        }
    }
    assert_eq!(
        plugin
            .au_translate_automation(AuMigrationSource::default(), 1, f32::NAN)
            .unwrap_err()
            .input_error(),
        Some(InputError::AuControl)
    );
}
