//! What the system's other programs play, as an input device that only this process sees.

use std::ptr::NonNull;
use std::time::Instant;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_core_audio::{
    AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap, AudioObjectID,
    CATapDescription, CATapMuteBehavior, kAudioAggregateDeviceIsPrivateKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey,
    kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioSubTapUIDKey,
};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_foundation::{NSArray, NSNumber};

use super::property::{Property, check};
use super::{CHANGE_CHECK, CHANGE_WAIT, Device, NONE, SYSTEM};
use crate::AudioError;

/// What the IDs of the devices made here begin with.
const PREFIX: &str = "plughost-system-sound-";

/// Whether `id` is of a device made here, which is not one of the system's.
pub(super) fn made(id: &str) -> bool {
    id.starts_with(PREFIX)
}

/// A tap on every other process, and the device that records from it, until it is dropped.
pub(super) struct Tap {
    tap: AudioObjectID,
    /// [`NONE`] until it is made.
    device: AudioObjectID,
}

impl Tap {
    pub(super) fn new(muted: bool) -> Result<Tap, AudioError> {
        let process = Property::global(SYSTEM, kAudioHardwarePropertyTranslatePIDToProcessObject)
            .of::<u32, u32>(&std::process::id())?;
        // Without it the tap would have what this process plays, and feed it back.
        if process == NONE {
            return Err(AudioError::NoDevice);
        }
        let without = NSArray::from_retained_slice(&[NSNumber::new_u32(process)]);
        // SAFETY: the array holds the object IDs of processes, as the method takes them.
        let description: Retained<CATapDescription> = unsafe {
            CATapDescription::initStereoGlobalTapButExcludeProcesses(
                CATapDescription::alloc(),
                &without,
            )
        };
        // SAFETY: setters and getters of a description only this function has.
        let id = unsafe {
            description.setPrivate(true);
            if muted {
                description.setMuteBehavior(CATapMuteBehavior::MutedWhenTapped);
            }
            description.UUID().UUIDString().to_string()
        };
        let mut made = Tap {
            tap: NONE,
            device: NONE,
        };
        // SAFETY: the description and the ID's place outlive the call.
        check(unsafe { AudioHardwareCreateProcessTap(Some(&description), &raw mut made.tap) })?;
        let description = device(&id);
        // SAFETY: the description and the ID's place outlive the call.
        check(unsafe {
            AudioHardwareCreateAggregateDevice(
                description.as_opaque(),
                NonNull::from(&mut made.device),
            )
        })?;
        // The system gives the device its streams a moment after it is made.
        let limit = Instant::now() + CHANGE_WAIT;
        while made.device().channels(true) == 0 {
            if Instant::now() >= limit {
                return Err(AudioError::NoDevice);
            }
            std::thread::park_timeout(CHANGE_CHECK);
        }
        Ok(made)
    }

    pub(super) fn device(&self) -> Device {
        Device(self.device)
    }
}

/// The description of a device of this process alone that records from the tap `id`.
fn device(id: &str) -> CFRetained<CFDictionary<CFString, CFType>> {
    let text = CFString::from_str;
    let key = |key: &std::ffi::CStr| text(&key.to_string_lossy());
    let tap = CFDictionary::<CFString, CFType>::from_slices(
        &[&*key(kAudioSubTapUIDKey)],
        &[text(id).as_ref()],
    );
    CFDictionary::from_slices(
        &[
            &*key(kAudioAggregateDeviceUIDKey),
            &*key(kAudioAggregateDeviceNameKey),
            &*key(kAudioAggregateDeviceIsPrivateKey),
            &*key(kAudioAggregateDeviceTapListKey),
        ],
        &[
            text(&format!("{PREFIX}{id}")).as_ref(),
            text("plughost system sound").as_ref(),
            CFNumber::new_i32(1).as_ref(),
            CFArray::from_objects(&[&*tap]).as_ref(),
        ],
    )
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: both were made by `Tap::new`, unless they are none.
        unsafe {
            if self.device != NONE {
                AudioHardwareDestroyAggregateDevice(self.device);
            }
            if self.tap != NONE {
                AudioHardwareDestroyProcessTap(self.tap);
            }
        }
    }
}
