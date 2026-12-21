//! What the AUv3 subclasses that Audio Unit tests register in their own process share: 48 kHz
//! stereo buses, a render block that leaves the buffers alone, and registration under the tests'
//! manufacturer code.
#![allow(
    dead_code,
    reason = "every test target that declares this module uses a different part of it"
)]

use std::ffi::c_void;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{AnyThread, ClassType, msg_send};
use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitBus, AUAudioUnitBusArray, AUAudioUnitBusType, AudioComponentDescription,
};
use objc2_avf_audio::AVAudioFormat;
use objc2_core_audio_types::AudioBufferList;
use objc2_foundation::{NSArray, NSError, NSInteger, NSString};
use plughost_formats::au;

/// The signature of an `AUAudioUnit`'s internal render block.
pub(crate) type InternalRender = dyn Fn(
    *mut c_void,
    *const c_void,
    u32,
    NSInteger,
    *mut AudioBufferList,
    *const c_void,
    *mut c_void,
) -> i32;

/// The manufacturer code of every unit the tests register.
const MANUFACTURER: [u8; 4] = *b"Plgh";

/// `unit`'s input and output bus arrays, with `inputs` and `outputs` 48 kHz stereo buses.
pub(crate) fn bus_arrays(
    unit: &AUAudioUnit,
    inputs: usize,
    outputs: usize,
) -> Option<(Retained<AUAudioUnitBusArray>, Retained<AUAudioUnitBusArray>)> {
    // SAFETY: the allocation is fresh.
    let format = unsafe {
        AVAudioFormat::initStandardFormatWithSampleRate_channels(
            AVAudioFormat::alloc(),
            48_000.0,
            2,
        )
    }?;
    let array = |kind, count| -> Option<Retained<AUAudioUnitBusArray>> {
        let buses = (0..count)
            .map(|_| {
                let bus: Result<Retained<AUAudioUnitBus>, Retained<NSError>> =
                    // SAFETY: the allocation is fresh, `format` is live, and the error returns
                    // through objc2's out-parameter.
                    unsafe { msg_send![AUAudioUnitBus::alloc(), initWithFormat: &*format, error: _] };
                bus.ok()
            })
            .collect::<Option<Vec<_>>>()?;
        // SAFETY: the allocation is fresh, `unit` is initialized, and the buses are live.
        Some(unsafe {
            AUAudioUnitBusArray::initWithAudioUnit_busType_busses(
                AUAudioUnitBusArray::alloc(),
                unit,
                kind,
                &NSArray::from_retained_slice(&buses),
            )
        })
    };
    Some((
        array(AUAudioUnitBusType::Input, inputs)?,
        array(AUAudioUnitBusType::Output, outputs)?,
    ))
}

/// A render block that leaves the buffers as the host passed them and reports success.
pub(crate) fn silent_render() -> RcBlock<InternalRender> {
    RcBlock::new(
        |_: *mut c_void,
         _: *const c_void,
         _: u32,
         _: NSInteger,
         _: *mut AudioBufferList,
         _: *const c_void,
         _: *mut c_void| 0,
    )
}

/// Registers the subclass `T` in this process as a unit of `kind` and `subtype`, named
/// `plughost: {name}`.
pub(crate) fn register<T: ClassType<Super = AUAudioUnit>>(kind: u32, subtype: [u8; 4], name: &str) {
    let description = AudioComponentDescription {
        componentType: kind,
        componentSubType: u32::from_be_bytes(subtype),
        componentManufacturer: u32::from_be_bytes(MANUFACTURER),
        componentFlags: 0,
        componentFlagsMask: 0,
    };
    // SAFETY: `T` is an AUAudioUnit subclass, and the description and name are values.
    unsafe {
        AUAudioUnit::registerSubclass_asComponentDescription_name_version(
            T::class(),
            description,
            &NSString::from_str(&format!("plughost: {name}")),
            1,
        );
    }
}

/// The class ID that plughost lists for the registered unit of `kind` named `name`.
pub(crate) fn class_id(kind: u32, name: &str) -> String {
    let kind = format!("{kind:08X}");
    au::components()
        .into_iter()
        .map(|component| (component.name, component.id.class_id().to_string()))
        .find(|(listed, id)| listed == name && id.starts_with(&kind))
        .unwrap()
        .1
}
