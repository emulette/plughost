//! The unit's properties.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use objc2_audio_toolbox::{
    AUChannelInfo, AUPreset, AudioUnitCocoaViewInfo, AudioUnitConnection, AudioUnitParameterInfo,
    AudioUnitParameterOptions, AudioUnitParameterUnit, AudioUnitPropertyID, AudioUnitScope,
    kAudioUnitErr_FormatNotSupported, kAudioUnitErr_Initialized, kAudioUnitErr_InvalidProperty,
    kAudioUnitErr_InvalidPropertyValue, kAudioUnitProperty_BypassEffect,
    kAudioUnitProperty_ClassInfo, kAudioUnitProperty_ClassInfoFromDocument,
    kAudioUnitProperty_CocoaUI, kAudioUnitProperty_ElementCount,
    kAudioUnitProperty_LastRenderError, kAudioUnitProperty_Latency,
    kAudioUnitProperty_MIDIOutputCallback, kAudioUnitProperty_MIDIOutputCallbackInfo,
    kAudioUnitProperty_MakeConnection, kAudioUnitProperty_MaximumFramesPerSlice,
    kAudioUnitProperty_ParameterInfo, kAudioUnitProperty_ParameterList,
    kAudioUnitProperty_PresentPreset, kAudioUnitProperty_RenderContextObserver,
    kAudioUnitProperty_RenderQuality, kAudioUnitProperty_SampleRate,
    kAudioUnitProperty_SetRenderCallback, kAudioUnitProperty_StreamFormat,
    kAudioUnitProperty_SupportedNumChannels, kAudioUnitProperty_TailTime, kAudioUnitScope_Global,
    kAudioUnitScope_Input, kAudioUnitScope_Output,
};
use objc2_core_audio_types::AudioStreamBasicDescription;
use objc2_core_foundation::{CFArray, CFRetained, CFString};

use crate::unit::{
    Contexts, GAIN, IN_WORKGROUP, LATENCY, MAX_LATENCY, MAX_RENDER_QUALITY, MidiOutput, OsStatus,
    RENDER_QUALITY, RenderCallback, Source, State, WORKGROUPS, notify, parameters, state, stereo,
};
use crate::{Variant, state as class_info, view};

// Property IDs under names that can be matched on.
const CLASS_INFO: AudioUnitPropertyID = kAudioUnitProperty_ClassInfo;
const NICKNAME: AudioUnitPropertyID = objc2_audio_toolbox::kAudioUnitProperty_NickName;
/// The headless unit restores its latency only from a document.
const DOCUMENT_CLASS_INFO: AudioUnitPropertyID = kAudioUnitProperty_ClassInfoFromDocument;
const LAST_RENDER_ERROR: AudioUnitPropertyID = kAudioUnitProperty_LastRenderError;
const MAKE_CONNECTION: AudioUnitPropertyID = kAudioUnitProperty_MakeConnection;
const SAMPLE_RATE: AudioUnitPropertyID = kAudioUnitProperty_SampleRate;
const PARAMETER_LIST: AudioUnitPropertyID = kAudioUnitProperty_ParameterList;
const PARAMETER_INFO: AudioUnitPropertyID = kAudioUnitProperty_ParameterInfo;
const STREAM_FORMAT: AudioUnitPropertyID = kAudioUnitProperty_StreamFormat;
const ELEMENT_COUNT: AudioUnitPropertyID = kAudioUnitProperty_ElementCount;
const LATENCY_TIME: AudioUnitPropertyID = kAudioUnitProperty_Latency;
const SUPPORTED_NUM_CHANNELS: AudioUnitPropertyID = kAudioUnitProperty_SupportedNumChannels;
const MAXIMUM_FRAMES_PER_SLICE: AudioUnitPropertyID = kAudioUnitProperty_MaximumFramesPerSlice;
const TAIL_TIME: AudioUnitPropertyID = kAudioUnitProperty_TailTime;
const SET_RENDER_CALLBACK: AudioUnitPropertyID = kAudioUnitProperty_SetRenderCallback;
const COCOA_UI: AudioUnitPropertyID = kAudioUnitProperty_CocoaUI;
const PRESENT_PRESET: AudioUnitPropertyID = kAudioUnitProperty_PresentPreset;
const BYPASS_EFFECT: AudioUnitPropertyID = kAudioUnitProperty_BypassEffect;
const MIDI_OUTPUT_CALLBACK_INFO: AudioUnitPropertyID = kAudioUnitProperty_MIDIOutputCallbackInfo;
const MIDI_OUTPUT_CALLBACK: AudioUnitPropertyID = kAudioUnitProperty_MIDIOutputCallback;
const RENDER_CONTEXT_OBSERVER: AudioUnitPropertyID = kAudioUnitProperty_RenderContextObserver;
const QUALITY: AudioUnitPropertyID = kAudioUnitProperty_RenderQuality;

/// The name of the MIDI processor's one MIDI output.
const MIDI_OUTPUT: &str = "MIDI Out";
/// The preset number of a user preset, which is named rather than numbered.
const USER_PRESET: i32 = -1;
/// The bytes past its view information the growing view's unit reports for its Cocoa view.
const UNEVEN_VIEW_BYTES: usize = 4;
/// The top of the range of the workgroup variant's count of workgroups.
const MAX_COUNT: f32 = 1000.0;

/// `AudioUnitRenderContext`, which objc2-audio-toolbox does not define.
#[repr(C)]
struct RenderContext {
    workgroup: *mut c_void,
    reserved: [u32; 6],
}

/// The size of a property, or `None` when the unit of `variant` does not have it there. The MIDI
/// processor and the instruments have no input, the MIDI processor has a MIDI output, one
/// instrument has a bypass, one variant has no Cocoa view and the growing view reports its own
/// longer than it is, the workgroup variant has a render context observer and two read-only
/// parameters more, and the render quality variant a render quality and a read-only parameter
/// more.
fn property_size(
    variant: Variant,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
) -> Option<usize> {
    let global = scope == kAudioUnitScope_Global;
    let midi = variant == Variant::Midi;
    let input = scope == kAudioUnitScope_Input && element == 0 && variant.has_input();
    let bus = (input || scope == kAudioUnitScope_Output) && element == 0;
    Some(match id {
        MIDI_OUTPUT_CALLBACK_INFO if global && midi => size_of::<*const CFArray>(),
        MIDI_OUTPUT_CALLBACK if global && midi => size_of::<MidiOutput>(),
        CLASS_INFO | DOCUMENT_CLASS_INFO if global => size_of::<*const c_void>(),
        NICKNAME if global && variant == Variant::WithoutView => size_of::<*const CFString>(),
        LAST_RENDER_ERROR if global => size_of::<OsStatus>(),
        MAKE_CONNECTION if input => size_of::<AudioUnitConnection>(),
        SET_RENDER_CALLBACK if input => size_of::<RenderCallback>(),
        SAMPLE_RATE if global || bus => size_of::<f64>(),
        STREAM_FORMAT if bus => size_of::<AudioStreamBasicDescription>(),
        PARAMETER_LIST => usize::from(global) * parameters(variant).len() * size_of::<u32>(),
        PARAMETER_INFO if global && parameters(variant).contains(&element) => {
            size_of::<AudioUnitParameterInfo>()
        }
        ELEMENT_COUNT => size_of::<u32>(),
        LATENCY_TIME | TAIL_TIME if global => size_of::<f64>(),
        SUPPORTED_NUM_CHANNELS if global => size_of::<AUChannelInfo>(),
        MAXIMUM_FRAMES_PER_SLICE if global => size_of::<u32>(),
        // The growing view's unit reports a size that is not whole pointers, as a unit may.
        COCOA_UI if global && variant == Variant::GrowingView => {
            size_of::<AudioUnitCocoaViewInfo>() + UNEVEN_VIEW_BYTES
        }
        COCOA_UI if global && variant != Variant::WithoutView => {
            size_of::<AudioUnitCocoaViewInfo>()
        }
        BYPASS_EFFECT if global && variant == Variant::Instrument => size_of::<u32>(),
        PRESENT_PRESET if global => size_of::<AUPreset>(),
        RENDER_CONTEXT_OBSERVER if global && variant == Variant::Workgroup => {
            size_of::<*const c_void>()
        }
        QUALITY if global && variant == Variant::RenderQuality => size_of::<u32>(),
        _ => return None,
    })
}

/// Whether a property can be set; formats and the block size only while uninitialized.
fn writable(id: AudioUnitPropertyID, initialized: bool) -> bool {
    match id {
        CLASS_INFO | DOCUMENT_CLASS_INFO | NICKNAME | MAKE_CONNECTION | SET_RENDER_CALLBACK
        | PRESENT_PRESET | MIDI_OUTPUT_CALLBACK | BYPASS_EFFECT | QUALITY => true,
        SAMPLE_RATE | STREAM_FORMAT | MAXIMUM_FRAMES_PER_SLICE => !initialized,
        _ => false,
    }
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
pub(crate) unsafe extern "C-unwind" fn get_property_info(
    this: NonNull<c_void>,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
    size: *mut u32,
    can_write: *mut u8,
) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    let variant = unsafe { state(this) }.variant;
    let Some(bytes) = property_size(variant, id, scope, element) else {
        return kAudioUnitErr_InvalidProperty;
    };
    // SAFETY: the caller passes null or valid outputs, and the instance `new` made.
    unsafe {
        if let Some(size) = size.as_mut() {
            *size = bytes as u32;
        }
        if let Some(can_write) = can_write.as_mut() {
            *can_write = u8::from(writable(id, state(this).initialized));
        }
    }
    0
}

/// A render context observer that records the contexts it is told of in `contexts`. The reference
/// it returns goes to the system, which keeps the block while the unit is open; the unit never
/// releases it.
fn observer(contexts: &Arc<Contexts>) -> *const c_void {
    let contexts = Arc::clone(contexts);
    let block = block2::RcBlock::new(move |context: *const c_void| {
        // SAFETY: the system passes a valid `AudioUnitRenderContext`.
        let workgroup = unsafe { (*context.cast::<RenderContext>()).workgroup };
        if !workgroup.is_null() {
            contexts.workgroups.fetch_add(1, Ordering::Relaxed);
        }
        contexts
            .in_workgroup
            .store(!workgroup.is_null(), Ordering::Relaxed);
    });
    block2::RcBlock::into_raw(block).cast_const().cast()
}

fn parameter_info(id: u32) -> AudioUnitParameterInfo {
    let (name, unit, max, default) = match id {
        GAIN => ("Gain", AudioUnitParameterUnit::LinearGain, 2.0, 1.0),
        LATENCY => (
            "Latency",
            AudioUnitParameterUnit::SampleFrames,
            MAX_LATENCY as f32,
            0.0,
        ),
        WORKGROUPS => (
            "Workgroups",
            AudioUnitParameterUnit::Generic,
            MAX_COUNT,
            0.0,
        ),
        IN_WORKGROUP => ("In workgroup", AudioUnitParameterUnit::Boolean, 1.0, 0.0),
        RENDER_QUALITY => (
            "Render quality",
            AudioUnitParameterUnit::Generic,
            MAX_RENDER_QUALITY as f32,
            0.0,
        ),
        _ => unreachable!("the unit has no parameter {id}"),
    };
    let flags = if id == GAIN {
        AudioUnitParameterOptions::Flag_IsWritable | AudioUnitParameterOptions::Flag_CanRamp
    } else if id == LATENCY {
        AudioUnitParameterOptions::Flag_IsWritable
    } else {
        AudioUnitParameterOptions::empty()
    };
    AudioUnitParameterInfo {
        name: [0; 52],
        unitName: std::ptr::null(),
        clumpID: 0,
        // Released by the caller, as the flag says.
        cfNameString: CFRetained::into_raw(CFString::from_str(name)).as_ptr(),
        unit,
        minValue: 0.0,
        maxValue: max,
        defaultValue: default,
        flags: AudioUnitParameterOptions::Flag_IsReadable
            | flags
            | AudioUnitParameterOptions::Flag_HasCFNameString
            | AudioUnitParameterOptions::Flag_CFNameRelease,
    }
}

/// Writes `value` to a property's output, checking the size the caller offers.
///
/// # Safety
///
/// `data` must be writable for `*size` bytes and `size` valid.
unsafe fn put<T>(data: *mut c_void, size: *mut u32, value: T) -> OsStatus {
    // SAFETY: as the caller guarantees.
    unsafe {
        if (*size as usize) < size_of::<T>() {
            return kAudioUnitErr_InvalidProperty;
        }
        data.cast::<T>().write_unaligned(value);
        *size = size_of::<T>() as u32;
    }
    0
}

fn format(state: &State, scope: AudioUnitScope) -> AudioStreamBasicDescription {
    if scope == kAudioUnitScope_Input {
        state.input
    } else {
        state.output
    }
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
pub(crate) unsafe extern "C-unwind" fn get_property(
    this: NonNull<c_void>,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
    data: *mut c_void,
    size: *mut u32,
) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    let mut state = unsafe { state(this) };
    if property_size(state.variant, id, scope, element).is_none() {
        return kAudioUnitErr_InvalidProperty;
    }
    // SAFETY: the caller passes an output of the size the property info reported.
    unsafe {
        match id {
            CLASS_INFO | DOCUMENT_CLASS_INFO => put(data, size, class_info::save(&state)),
            NICKNAME => {
                let nickname = state.nickname.as_deref().map_or(std::ptr::null(), |name| {
                    CFRetained::into_raw(CFString::from_str(name))
                        .as_ptr()
                        .cast_const()
                });
                put(data, size, nickname)
            }
            // Read once, as the component API has it.
            LAST_RENDER_ERROR => put(data, size, std::mem::take(&mut state.last_render_error)),
            SAMPLE_RATE => put(data, size, format(&state, scope).mSampleRate),
            STREAM_FORMAT => put(data, size, format(&state, scope)),
            PARAMETER_LIST if scope == kAudioUnitScope_Global => {
                let ids = parameters(state.variant);
                if (*size as usize) < size_of_val(ids) {
                    return kAudioUnitErr_InvalidProperty;
                }
                // Bytes, as the caller's output need not be aligned.
                data.cast::<u8>()
                    .copy_from_nonoverlapping(ids.as_ptr().cast(), size_of_val(ids));
                *size = size_of_val(ids) as u32;
                0
            }
            PARAMETER_LIST => {
                *size = 0;
                0
            }
            PARAMETER_INFO => put(data, size, parameter_info(element)),
            ELEMENT_COUNT => put(
                data,
                size,
                u32::from(state.variant.has_input() || scope != kAudioUnitScope_Input),
            ),
            LATENCY_TIME => put(
                data,
                size,
                f64::from(state.latency_samples()) / state.output.mSampleRate,
            ),
            TAIL_TIME => put(data, size, 0.0f64),
            SUPPORTED_NUM_CHANNELS => put(
                data,
                size,
                AUChannelInfo {
                    inChannels: if state.variant.has_input() { 2 } else { 0 },
                    outChannels: 2,
                },
            ),
            MAXIMUM_FRAMES_PER_SLICE => put(data, size, state.max_frames),
            BYPASS_EFFECT => put(data, size, u32::from(state.bypassed)),
            QUALITY => put(data, size, state.render_quality),
            // A host's buffer for the view's bundle and classes is whole pointers, so a size that
            // is not, such as the growing view's reported one, would be written past.
            COCOA_UI if !(*size as usize).is_multiple_of(size_of::<*const c_void>()) => {
                kAudioUnitErr_InvalidPropertyValue
            }
            COCOA_UI => match view::info(state.variant) {
                Some(info) => put(data, size, info),
                None => kAudioUnitErr_InvalidProperty,
            },
            PRESENT_PRESET => put(
                data,
                size,
                AUPreset {
                    presetNumber: USER_PRESET,
                    // Released by the caller, as the property has it.
                    presetName: CFRetained::into_raw(CFString::from_str(&state.preset_name))
                        .as_ptr(),
                },
            ),
            MIDI_OUTPUT_CALLBACK_INFO => {
                let names = [CFString::from_str(MIDI_OUTPUT)];
                // Released by the caller, as the property has it.
                let names = CFRetained::into_raw(CFArray::from_retained_objects(&names));
                put(data, size, names.as_ptr().cast_const())
            }
            RENDER_CONTEXT_OBSERVER => put(data, size, observer(&state.contexts)),
            // Connections, render callbacks and the MIDI output callback are set, not read.
            _ => kAudioUnitErr_InvalidProperty,
        }
    }
}

/// Takes a new format for the input or output, refused while initialized unless it is the same.
fn set_format(
    state: &mut State,
    scope: AudioUnitScope,
    new: AudioStreamBasicDescription,
) -> OsStatus {
    if new != stereo(new.mSampleRate) || new.mSampleRate <= 0.0 {
        return kAudioUnitErr_FormatNotSupported;
    }
    let current = if scope == kAudioUnitScope_Input {
        &mut state.input
    } else {
        &mut state.output
    };
    if *current == new {
        return 0;
    }
    if state.initialized {
        return kAudioUnitErr_Initialized;
    }
    *current = new;
    0
}

/// # Safety
///
/// The Audio Unit API's contract for the call: `this` is an open instance of this unit, and
/// every pointer is valid as the call's documentation describes.
pub(crate) unsafe extern "C-unwind" fn set_property(
    this: NonNull<c_void>,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
    data: *const c_void,
    size: u32,
) -> OsStatus {
    // SAFETY: the component manager passes the instance `new` made.
    let mut state = unsafe { state(this) };
    let expected = property_size(state.variant, id, scope, element);
    if id == NICKNAME && expected.is_some() && data.is_null() && size == 0 {
        state.nickname = None;
        return 0;
    }
    if expected.is_some_and(|expected| (size as usize) < expected) {
        return kAudioUnitErr_InvalidProperty;
    }
    // SAFETY: the caller passes `size` readable bytes, at least the property's size.
    unsafe {
        match (id, expected) {
            (CLASS_INFO | DOCUMENT_CLASS_INFO, Some(_)) => class_info::restore(
                state,
                data.cast::<*const c_void>().read_unaligned(),
                id == DOCUMENT_CLASS_INFO,
            ),
            (NICKNAME, Some(_)) => {
                let name = data.cast::<*const CFString>().read_unaligned();
                state.nickname = name.as_ref().map(CFString::to_string);
                0
            }
            (MAKE_CONNECTION, Some(_)) => {
                let connection = data.cast::<AudioUnitConnection>().read_unaligned();
                state.source = if connection.sourceAudioUnit.is_null() {
                    Source::Silence
                } else {
                    Source::Connection(connection)
                };
                0
            }
            (SET_RENDER_CALLBACK, Some(_)) => {
                let callback = data.cast::<RenderCallback>().read_unaligned();
                state.source = match callback.proc {
                    Some(proc) => Source::Callback(proc, callback.ref_con),
                    None => Source::Silence,
                };
                0
            }
            (SAMPLE_RATE, Some(_)) => {
                let rate = data.cast::<f64>().read_unaligned();
                let scopes: &[AudioUnitScope] = if scope == kAudioUnitScope_Global {
                    &[kAudioUnitScope_Input, kAudioUnitScope_Output]
                } else {
                    &[scope]
                };
                for &scope in scopes {
                    let status = set_format(&mut state, scope, stereo(rate));
                    if status != 0 {
                        return status;
                    }
                }
                0
            }
            (STREAM_FORMAT, Some(_)) => set_format(
                &mut state,
                scope,
                data.cast::<AudioStreamBasicDescription>().read_unaligned(),
            ),
            (MAXIMUM_FRAMES_PER_SLICE, Some(_)) => {
                let frames = data.cast::<u32>().read_unaligned();
                if frames == state.max_frames {
                    0
                } else if state.initialized {
                    // Render reads the unit's buffers while the lock is released to pull input.
                    kAudioUnitErr_Initialized
                } else {
                    state.set_max_frames(frames);
                    notify(state, &[MAXIMUM_FRAMES_PER_SLICE]);
                    0
                }
            }
            (BYPASS_EFFECT, Some(_)) => {
                state.bypassed = data.cast::<u32>().read_unaligned() != 0;
                0
            }
            (QUALITY, Some(_)) => match data.cast::<u32>().read_unaligned() {
                quality if quality <= MAX_RENDER_QUALITY => {
                    state.render_quality = quality;
                    0
                }
                _ => kAudioUnitErr_InvalidPropertyValue,
            },
            (MIDI_OUTPUT_CALLBACK, Some(_)) => {
                state.midi_output = Some(data.cast::<MidiOutput>().read_unaligned());
                0
            }
            (PRESENT_PRESET, Some(_)) => {
                let preset = data.cast::<AUPreset>().read_unaligned();
                match preset.presetName.as_ref() {
                    // The unit has no factory presets to select by number.
                    Some(name) if preset.presetNumber < 0 => {
                        state.preset_name = name.to_string();
                        0
                    }
                    _ => kAudioUnitErr_InvalidPropertyValue,
                }
            }
            (_, Some(_)) => kAudioUnitErr_InvalidProperty,
            // Hosts also set properties this unit has no use for, such as host callbacks.
            (_, None) => 0,
        }
    }
}
