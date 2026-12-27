//! The unit's state: its `kAudioUnitProperty_ClassInfo` dictionary, with the keys a component's
//! saved state has, the present preset's name as `name`, and its parameter values as `data`.

use std::ffi::c_void;
use std::sync::MutexGuard;

use objc2_audio_toolbox::{
    kAudioUnitErr_InvalidPropertyValue, kAudioUnitProperty_Latency,
    kAudioUnitProperty_PresentPreset,
};
use objc2_core_foundation::{
    CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, ConcreteType,
};

use crate::unit::{GAIN, LATENCY, OsStatus, State, notify};

const VERSION: i32 = 0;

fn code(code: u32) -> CFRetained<CFNumber> {
    CFNumber::new_i32(code as i32)
}

/// The unit's state as a retained property list, which the caller of the property releases.
pub(crate) fn save(state: &State) -> *const c_void {
    let mut data = state.gain.to_le_bytes().to_vec();
    data.extend_from_slice(&state.latency.to_le_bytes());
    let keys =
        ["version", "type", "subtype", "manufacturer", "name", "data"].map(CFString::from_str);
    let version = CFNumber::new_i32(VERSION);
    let component_type = code(state.description.componentType);
    let subtype = code(state.description.componentSubType);
    let manufacturer = code(state.description.componentManufacturer);
    let name = CFString::from_str(&state.preset_name);
    let data = CFData::from_bytes(&data);
    let values: [&CFType; 6] = [
        &version,
        &component_type,
        &subtype,
        &manufacturer,
        &name,
        &data,
    ];
    let keys: Vec<&CFString> = keys.iter().map(|key| &**key).collect();
    let dictionary = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    CFRetained::into_raw(dictionary)
        .as_ptr()
        .cast_const()
        .cast()
}

/// The value of `key` in `dictionary` when it has type `T`.
fn value<'a, T: ConcreteType>(dictionary: &'a CFDictionary, key: &str) -> Option<&'a T> {
    let key = CFString::from_str(key);
    // SAFETY: the dictionary's keys and values are CF objects; the value stays alive with it.
    let value = unsafe { dictionary.value((&raw const *key).cast()) };
    // SAFETY: a non-null value is a CF object.
    unsafe { value.cast::<CFType>().as_ref() }?.downcast_ref::<T>()
}

/// Restores a state from `plist`, refusing one of another component, and tells the present preset
/// listeners, as `AUBase` does, and the latency listeners when the latency changed.
pub(crate) fn restore(
    mut state: MutexGuard<'_, State>,
    plist: *const c_void,
    document: bool,
) -> OsStatus {
    // The headless unit reads state only after allocation. Its latency belongs to the
    // project, so a preset changes only its gain.
    let headless = state.variant == crate::Variant::WithoutView;
    if headless && !state.initialized {
        return objc2_audio_toolbox::kAudioUnitErr_Uninitialized;
    }
    // SAFETY: the caller passes a property list, a CF object, or null.
    let Some(dictionary) = (unsafe { plist.cast::<CFType>().as_ref() })
        .and_then(|plist| plist.downcast_ref::<CFDictionary>())
    else {
        return kAudioUnitErr_InvalidPropertyValue;
    };
    let matches = |key: &str, expected: u32| {
        value::<CFNumber>(dictionary, key).and_then(CFNumber::as_i32) == Some(expected as i32)
    };
    let description = state.description;
    if !matches("type", description.componentType)
        || !matches("subtype", description.componentSubType)
        || !matches("manufacturer", description.componentManufacturer)
    {
        return kAudioUnitErr_InvalidPropertyValue;
    }
    let Some(data) = value::<CFData>(dictionary, "data").map(CFData::to_vec) else {
        return kAudioUnitErr_InvalidPropertyValue;
    };
    let Ok(values) = <[u8; 8]>::try_from(data.as_slice()) else {
        return kAudioUnitErr_InvalidPropertyValue;
    };
    let gain = f32::from_le_bytes([values[0], values[1], values[2], values[3]]);
    let latency = if headless && !document {
        state.latency
    } else {
        f32::from_le_bytes([values[4], values[5], values[6], values[7]])
    };
    let Some(name) = value::<CFString>(dictionary, "name").map(CFString::to_string) else {
        return kAudioUnitErr_InvalidPropertyValue;
    };
    let changed = match (state.set(GAIN, gain), state.set(LATENCY, latency)) {
        (Ok(_), Ok(changed)) => changed,
        (Err(status), _) | (_, Err(status)) => return status,
    };
    state.preset_name = name;
    let announced: &[_] = if changed {
        &[kAudioUnitProperty_PresentPreset, kAudioUnitProperty_Latency]
    } else {
        &[kAudioUnitProperty_PresentPreset]
    };
    notify(state, announced);
    0
}
