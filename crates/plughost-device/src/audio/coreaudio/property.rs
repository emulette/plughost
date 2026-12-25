//! Reading, setting and watching the properties of CoreAudio's objects.

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2_core_audio::{
    AudioObjectAddPropertyListenerBlock, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertyScope, AudioObjectPropertySelector, AudioObjectRemovePropertyListenerBlock,
    AudioObjectSetPropertyData, kAudioHardwareBadDeviceError, kAudioHardwareBadObjectError,
    kAudioHardwareNoError, kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
};
use objc2_core_audio_types::AudioValueRange;
use objc2_core_foundation::{CFRetained, CFString};

use crate::AudioError;

/// The system's answer as a result.
pub(super) fn check(status: i32) -> Result<(), AudioError> {
    #[expect(non_upper_case_globals, reason = "CoreAudio's names")]
    match status {
        kAudioHardwareNoError => Ok(()),
        // The device left, and its object with it.
        kAudioHardwareBadDeviceError | kAudioHardwareBadObjectError => {
            Err(AudioError::Disconnected)
        }
        code => Err(AudioError::System(code)),
    }
}

/// A property of an object: what CoreAudio calls its selector, in a scope.
#[derive(Clone, Copy)]
pub(super) struct Property {
    pub object: AudioObjectID,
    pub selector: AudioObjectPropertySelector,
    pub scope: AudioObjectPropertyScope,
}

/// A property's value that CoreAudio writes as plain bytes.
///
/// # Safety
///
/// Every pattern of bytes is a value of the type.
pub(super) unsafe trait Plain: Copy + Default {}

// SAFETY: it has no bytes.
unsafe impl Plain for () {}
// SAFETY: any four bytes are a `u32`.
unsafe impl Plain for u32 {}
// SAFETY: any eight bytes are an `f64`.
unsafe impl Plain for f64 {}
/// The lowest and highest of a range.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(super) struct Range {
    pub lowest: f64,
    pub highest: f64,
}
const _: () = assert!(size_of::<Range>() == size_of::<AudioValueRange>());
// SAFETY: two `f64`, laid out as `AudioValueRange`, of which any bytes are a value.
unsafe impl Plain for Range {}

impl Property {
    /// The property `selector` of the whole `object`.
    pub(super) fn global(object: AudioObjectID, selector: AudioObjectPropertySelector) -> Property {
        Property {
            object,
            selector,
            scope: kAudioObjectPropertyScopeGlobal,
        }
    }

    fn address(self) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress {
            mSelector: self.selector,
            mScope: self.scope,
            mElement: kAudioObjectPropertyElementMain,
        }
    }

    /// Reads up to `room` bytes to `data` and returns how many the property has.
    ///
    /// # Safety
    ///
    /// `data` is valid for writes of `room` bytes, and aligned for the property's value.
    unsafe fn read(self, data: NonNull<c_void>, room: u32) -> Result<u32, AudioError> {
        // SAFETY: by this function's contract, and `()` has no bytes.
        unsafe { self.read_of(&(), data, room) }
    }

    /// As [`Property::read`], for a property whose value depends on the qualifier `of`.
    ///
    /// # Safety
    ///
    /// As [`Property::read`]'s.
    unsafe fn read_of<Q: Plain>(
        self,
        of: &Q,
        data: NonNull<c_void>,
        room: u32,
    ) -> Result<u32, AudioError> {
        let mut size = room;
        // SAFETY: the address, the qualifier and the size outlive the call, and `data` has the room
        // it is told, by this function's contract.
        check(unsafe {
            AudioObjectGetPropertyData(
                self.object,
                NonNull::from(&self.address()),
                size_of::<Q>() as u32,
                ptr::from_ref(of).cast(),
                NonNull::from(&mut size),
                data,
            )
        })?;
        Ok(size.min(room))
    }

    /// The value; the system's error for an object without the property or that is gone.
    pub(super) fn get<T: Plain>(self) -> Result<T, AudioError> {
        let mut value = T::default();
        // SAFETY: `value` has room for a `T`, of which any bytes are a value.
        unsafe { self.read(NonNull::from(&mut value).cast(), size_of::<T>() as u32)? };
        Ok(value)
    }

    /// The value for the qualifier `of`.
    pub(super) fn of<Q: Plain, T: Plain>(self, of: &Q) -> Result<T, AudioError> {
        let mut value = T::default();
        let room = size_of::<T>() as u32;
        // SAFETY: `value` has room for a `T`, of which any bytes are a value.
        unsafe { self.read_of(of, NonNull::from(&mut value).cast(), room)? };
        Ok(value)
    }

    /// The property's size in bytes now.
    fn size(self) -> Result<u32, AudioError> {
        let mut size = 0;
        // SAFETY: the address and the size outlive the call.
        check(unsafe {
            AudioObjectGetPropertyDataSize(
                self.object,
                NonNull::from(&self.address()),
                0,
                ptr::null(),
                NonNull::from(&mut size),
            )
        })?;
        Ok(size)
    }

    /// The values of a list.
    pub(super) fn list<T: Plain>(self) -> Result<Vec<T>, AudioError> {
        let mut values = vec![T::default(); self.size()? as usize / size_of::<T>()];
        let Some(first) = NonNull::new(values.as_mut_ptr()).filter(|_| !values.is_empty()) else {
            return Ok(values);
        };
        // SAFETY: `values` has room for as many bytes as it is told, and any bytes are values.
        let size = unsafe { self.read(first.cast(), size_of_val(&*values) as u32)? };
        // The list may have become shorter since its size was read.
        values.truncate(size as usize / size_of::<T>());
        Ok(values)
    }

    /// The text of a property that is a string.
    pub(super) fn text(self) -> Result<String, AudioError> {
        let mut value: *mut CFString = ptr::null_mut();
        let room = size_of::<*mut CFString>() as u32;
        // SAFETY: `value` has room for a pointer, which a string property writes.
        unsafe { self.read(NonNull::from(&mut value).cast(), room)? };
        // SAFETY: the property gives a string its reader releases, or none.
        let value = NonNull::new(value).map(|value| unsafe { CFRetained::from_raw(value) });
        Ok(value.map(|value| value.to_string()).unwrap_or_default())
    }

    /// Sets the value.
    pub(super) fn set<T: Plain>(self, value: T) -> Result<(), AudioError> {
        // SAFETY: the address and the value outlive the call, and the size is the value's.
        unsafe { self.write(NonNull::from(&value).cast(), size_of::<T>() as u32) }
    }

    /// Sets the value to the `size` bytes at `data`.
    ///
    /// # Safety
    ///
    /// `data` is valid for reads of `size` bytes, which are a value of the property.
    pub(super) unsafe fn write(self, data: NonNull<c_void>, size: u32) -> Result<(), AudioError> {
        // SAFETY: the address outlives the call; the data is as this function's contract says.
        check(unsafe {
            AudioObjectSetPropertyData(
                self.object,
                NonNull::from(&self.address()),
                0,
                ptr::null(),
                size,
                data,
            )
        })
    }
}

type Block = RcBlock<dyn Fn(u32, NonNull<AudioObjectPropertyAddress>)>;

/// Properties watched until the watch is dropped. The changes come on a queue of its own: the
/// system tells them on the process's main run loop otherwise, which a program without one never
/// runs.
pub(super) struct Watch {
    queue: DispatchRetained<DispatchQueue>,
    block: Block,
    properties: Vec<Property>,
}

// SAFETY: the queue is made to be used from any thread, and so is the block: what it captures is
// `Send` and `Sync` by the bound of `Watch::new`, and its reference count is atomic.
unsafe impl Send for Watch {}

impl Watch {
    /// Calls `changed` after each change of one of `properties`; a call may still be under way as
    /// the watch is dropped. A property its object does not have is left out.
    pub(super) fn new(
        properties: impl IntoIterator<Item = Property>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Watch {
        let mut watch = Watch {
            queue: DispatchQueue::new("plughost-device audio", None),
            block: RcBlock::new(move |_, _| changed()),
            properties: Vec::new(),
        };
        for property in properties {
            // SAFETY: the address outlives the call, and the system retains the queue and the block.
            let status = unsafe {
                AudioObjectAddPropertyListenerBlock(
                    property.object,
                    NonNull::from(&property.address()),
                    Some(&watch.queue),
                    RcBlock::as_ptr(&watch.block),
                )
            };
            if status == 0 {
                watch.properties.push(property);
            }
        }
        watch
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        for property in &self.properties {
            // SAFETY: the address outlives the call; the queue and the block are those the listener
            // was added with. The object may be gone, which the system answers with an error.
            unsafe {
                AudioObjectRemovePropertyListenerBlock(
                    property.object,
                    NonNull::from(&property.address()),
                    Some(&self.queue),
                    RcBlock::as_ptr(&self.block),
                );
            }
        }
    }
}
