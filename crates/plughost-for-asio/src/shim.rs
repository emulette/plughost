//! What `shim.cpp` makes of a driver's C++ class, and a type that owns a driver.

use std::ffi::{c_char, c_void};
use std::marker::{PhantomData, PhantomPinned};
use std::ptr::{NonNull, null_mut};

use plughost_device::AudioError;
use plughost_device::audio::backend::SampleFormat;
use windows::Win32::Foundation::HWND;
use windows::Win32::Globalization::{CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
use windows::core::GUID;

/// Room for a driver's message: four times what the specification lets it write.
const MESSAGE: usize = 512;

/// A driver's object, which only the shim looks into.
#[repr(C)]
struct Object {
    _opaque: [u8; 0],
    _thread: PhantomData<(*mut u8, PhantomPinned)>,
}

/// A channel that gets buffers: `PlughostAsioBuffer` in the shim.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Buffer {
    input: i32,
    channel: i32,
    /// Where its two halves are, once the driver made them.
    pub(crate) halves: [*mut u8; 2],
}

impl Buffer {
    pub(crate) fn new(input: bool, channel: i32) -> Buffer {
        Buffer {
            input: input.into(),
            channel,
            halves: [null_mut(); 2],
        }
    }
}

unsafe extern "C" {
    fn plughost_asio_load(clsid: *const GUID, driver: *mut *mut Object) -> i32;
    fn plughost_asio_release(driver: *mut Object);
    fn plughost_asio_init(driver: *mut Object, window: *mut c_void) -> i32;
    fn plughost_asio_message(driver: *mut Object, text: *mut c_char);
    safe fn plughost_asio_outcome(code: i32) -> i32;
    fn plughost_asio_channels(driver: *mut Object, inputs: *mut i32, outputs: *mut i32) -> i32;
    fn plughost_asio_sizes(
        driver: *mut Object,
        least: *mut i32,
        most: *mut i32,
        preferred: *mut i32,
        step: *mut i32,
    ) -> i32;
    fn plughost_asio_latencies(driver: *mut Object, input: *mut i32, output: *mut i32) -> i32;
    fn plughost_asio_can_rate(driver: *mut Object, rate: f64) -> i32;
    fn plughost_asio_set_rate(driver: *mut Object, rate: f64) -> i32;
    fn plughost_asio_get_rate(driver: *mut Object, rate: *mut f64) -> i32;
    fn plughost_asio_sample(driver: *mut Object, input: i32, channel: i32, sample: *mut i32)
    -> i32;
    fn plughost_asio_create(
        driver: *mut Object,
        buffers: *mut Buffer,
        count: i32,
        frames: i32,
    ) -> i32;
    fn plughost_asio_try_ready(driver: *mut Object);
    fn plughost_asio_start(driver: *mut Object) -> i32;
    fn plughost_asio_stop(driver: *mut Object);
    fn plughost_asio_dispose(driver: *mut Object);
}

/// The sizes a driver's buffers may have, as it tells them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sizes {
    pub(crate) least: i32,
    pub(crate) most: i32,
    pub(crate) preferred: i32,
    /// The frames from one size to the next, 0 for no sizes between, or negative for powers of two.
    pub(crate) step: i32,
}

/// A driver, released as it is dropped. It stays on the thread that loaded it, as COM and the
/// specification want of all calls but one, which the shim makes.
pub(crate) struct Asio(NonNull<Object>);

impl Asio {
    /// Loads the driver of the class `clsid` and lets it look for its hardware. `window` is the
    /// parent of the dialogs it may show.
    ///
    /// # Safety
    ///
    /// The thread is in a single-threaded apartment of COM, and `window` is a window of it; both
    /// outlive the driver.
    pub(crate) unsafe fn load(clsid: &GUID, window: HWND) -> Result<Asio, AudioError> {
        let mut driver = null_mut();
        // SAFETY: the thread is in COM by this function's contract, and both pointers are valid for
        // the call.
        let result = unsafe { plughost_asio_load(clsid, &mut driver) };
        let driver = match NonNull::new(driver) {
            Some(driver) if result >= 0 => Asio(driver),
            _ => return Err(AudioError::System(result)),
        };
        // SAFETY: the driver is there while `driver` is, and the window by this function's contract.
        if unsafe { plughost_asio_init(driver.object(), window.0) } == 0 {
            let message = driver.message();
            return Err(AudioError::Refused(match message.is_empty() {
                true => "it gave no reason".to_owned(),
                false => message,
            }));
        }
        Ok(driver)
    }

    fn object(&self) -> *mut Object {
        self.0.as_ptr()
    }

    /// What the driver says of its last failure; empty when it says nothing.
    fn message(&self) -> String {
        let mut text = [0; MESSAGE];
        // SAFETY: the driver is there, and `text` has more room than it may write.
        unsafe { plughost_asio_message(self.object(), text.as_mut_ptr().cast()) };
        let length = text.iter().position(|byte| *byte == 0);
        system_text(&text[..length.unwrap_or(MESSAGE)])
    }

    /// What the `code` a call of the driver returned means.
    fn check(&self, code: i32) -> Result<(), AudioError> {
        match plughost_asio_outcome(code) {
            0 => Ok(()),
            1 => Err(AudioError::Disconnected),
            _ => {
                let message = self.message();
                Err(AudioError::Refused(match message.is_empty() {
                    true => format!("code {code}"),
                    false => format!("{message} (code {code})"),
                }))
            }
        }
    }

    /// Input and output channels.
    pub(crate) fn channels(&self) -> Result<[i32; 2], AudioError> {
        let [mut inputs, mut outputs] = [0; 2];
        // SAFETY: the driver is there, and the pointers are valid for the call.
        self.check(unsafe { plughost_asio_channels(self.object(), &mut inputs, &mut outputs) })?;
        Ok([inputs, outputs])
    }

    pub(crate) fn sizes(&self) -> Result<Sizes, AudioError> {
        let [mut least, mut most, mut preferred, mut step] = [0; 4];
        // SAFETY: the driver is there, and the pointers are valid for the call.
        self.check(unsafe {
            plughost_asio_sizes(
                self.object(),
                &mut least,
                &mut most,
                &mut preferred,
                &mut step,
            )
        })?;
        Ok(Sizes {
            least,
            most,
            preferred,
            step,
        })
    }

    /// The frames of latency of the input and of the output.
    pub(crate) fn latencies(&self) -> Result<[i32; 2], AudioError> {
        let [mut input, mut output] = [0; 2];
        // SAFETY: the driver is there, and the pointers are valid for the call.
        self.check(unsafe { plughost_asio_latencies(self.object(), &mut input, &mut output) })?;
        Ok([input, output])
    }

    pub(crate) fn rate(&self) -> Result<f64, AudioError> {
        let mut rate = 0.0;
        // SAFETY: the driver is there, and the pointer is valid for the call.
        self.check(unsafe { plughost_asio_get_rate(self.object(), &mut rate) })?;
        Ok(rate)
    }

    /// Sets the driver to `rate`; one that does not have it, or refuses, keeps its own.
    pub(crate) fn set_rate(&self, rate: f64) {
        // SAFETY: the driver is there.
        unsafe {
            if self
                .check(plughost_asio_can_rate(self.object(), rate))
                .is_ok()
            {
                plughost_asio_set_rate(self.object(), rate);
            }
        }
    }

    /// How the samples of a channel are written; [`AudioError::Format`] for a way no stream takes.
    pub(crate) fn sample_format(
        &self,
        input: bool,
        channel: i32,
    ) -> Result<SampleFormat, AudioError> {
        let mut sample = 0;
        // SAFETY: the driver is there, and the pointer is valid for the call.
        self.check(unsafe {
            plughost_asio_sample(self.object(), input.into(), channel, &mut sample)
        })?;
        match sample {
            1 => Ok(SampleFormat::F32),
            2 => Ok(SampleFormat::I32),
            3 => Ok(SampleFormat::I24),
            4 => Ok(SampleFormat::I24In32),
            5 => Ok(SampleFormat::I16),
            _ => Err(AudioError::Format),
        }
    }

    /// Has the driver make `buffers` of `frames` frames a half, and call this process from now on.
    pub(crate) fn create(&self, buffers: &mut [Buffer], frames: i32) -> Result<(), AudioError> {
        let count = i32::try_from(buffers.len()).map_err(|_| AudioError::Format)?;
        // SAFETY: the driver is there, and `buffers` has `count` of them.
        self.check(unsafe {
            plughost_asio_create(self.object(), buffers.as_mut_ptr(), count, frames)
        })
    }

    /// Tells the driver that the output's first half is filled. One that takes it is told of each
    /// from then on.
    pub(crate) fn try_ready(&self) {
        // SAFETY: the driver is there.
        unsafe { plughost_asio_try_ready(self.object()) };
    }

    pub(crate) fn start(&self) -> Result<(), AudioError> {
        // SAFETY: the driver is there.
        self.check(unsafe { plughost_asio_start(self.object()) })
    }

    /// Stops the driver, which calls no more once this returns.
    pub(crate) fn stop(&self) {
        // SAFETY: the driver is there.
        unsafe { plughost_asio_stop(self.object()) };
    }

    /// Has the driver free the buffers it made.
    pub(crate) fn dispose(&self) {
        // SAFETY: the driver is there.
        unsafe { plughost_asio_dispose(self.object()) };
    }
}

impl Drop for Asio {
    fn drop(&mut self) {
        // SAFETY: the driver was loaded once and is released once, on its thread, which `Asio`
        // cannot leave.
        unsafe { plughost_asio_release(self.object()) };
    }
}

/// `text` in the system's code page, without white space around it.
fn system_text(text: &[u8]) -> String {
    let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
    // One unit at most for each byte.
    let mut wide = [0; MESSAGE];
    // SAFETY: both slices are valid for the call, which is told their lengths. It refuses an empty
    // one and returns 0.
    let units = unsafe { MultiByteToWideChar(CP_ACP, flags, text, Some(&mut wide)) };
    let units = usize::try_from(units).unwrap_or(0).min(MESSAGE);
    String::from_utf16_lossy(&wide[..units]).trim().to_owned()
}
