//! The calls a driver makes, on a thread of its own or inside a call to it. They name no stream, so
//! what they work with is the process's.

use std::ptr::NonNull;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use plughost_device::audio::backend::{Call, Driver, SampleFormat};

use crate::host;

/// What the calls work with, while the driver has buffers. A call only tries the lock: the stream's
/// thread takes it for a moment as a stream starts and ends.
static PLAYING: Mutex<Option<Playing>> = Mutex::new(None);
/// The driver lost audio since the call before, as it says.
static LOST: AtomicBool = AtomicBool::new(false);
/// The stream's format is no longer the driver's: the calls get silence.
static ENDED: AtomicBool = AtomicBool::new(false);
/// What the driver told and the stream's thread has not seen yet.
static NOTICES: AtomicU32 = AtomicU32::new(0);
/// The rate that came with [`RATE_CHANGED`], as its bits.
static RATE: AtomicU64 = AtomicU64::new(0);

const RESET: u32 = 1;
const LATENCIES_CHANGED: u32 = 1 << 1;
const RATE_CHANGED: u32 = 1 << 2;

/// The two halves of a channel's buffer.
pub(crate) struct Channel {
    pub(crate) halves: [NonNull<u8>; 2],
    pub(crate) format: SampleFormat,
}

struct Playing {
    inputs: Vec<Channel>,
    outputs: Vec<Channel>,
    /// Frames of a half.
    frames: usize,
    /// The position the next call has when it follows the one before.
    next: Option<u64>,
    /// `None` until the ASIO driver has started.
    driver: Option<Box<Driver>>,
}

// SAFETY: the buffers are memory of the driver's that any thread may use, and the rest is `Send`.
unsafe impl Send for Playing {}

/// What the driver told since it was last asked.
pub(crate) struct Notices {
    pub(crate) reset: bool,
    pub(crate) latencies: bool,
    pub(crate) rate: Option<f64>,
}

fn playing() -> MutexGuard<'static, Option<Playing>> {
    PLAYING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Forgets what the driver of an earlier stream told.
pub(crate) fn begin() {
    NOTICES.store(0, Ordering::Relaxed);
    LOST.store(false, Ordering::Relaxed);
    ENDED.store(false, Ordering::Relaxed);
}

/// Gives the calls the buffers of a driver, with silence in the outputs.
///
/// # Safety
///
/// Each half has `frames` samples of its channel's format until [`close`] returns.
pub(crate) unsafe fn open(inputs: Vec<Channel>, outputs: Vec<Channel>, frames: usize) {
    let opened = Playing {
        inputs,
        outputs,
        frames,
        next: None,
        driver: None,
    };
    opened.silence(0);
    opened.silence(1);
    *playing() = Some(opened);
}

/// Has the calls run `driver` from now on.
pub(crate) fn play(driver: Box<Driver>) {
    // What was lost before its first call is not the stream's.
    LOST.store(false, Ordering::Relaxed);
    if let Some(playing) = &mut *playing() {
        playing.driver = Some(driver);
    }
}

/// Gives the calls silence from now on, until the next stream.
pub(crate) fn end() {
    ENDED.store(true, Ordering::Relaxed);
}

/// Takes the driver out, once a call under way has ended. Those that still come get silence.
pub(crate) fn take() -> Option<Box<Driver>> {
    playing().as_mut()?.driver.take()
}

/// Takes the buffers from the calls.
pub(crate) fn close() {
    *playing() = None;
}

/// What the driver told since the last time.
pub(crate) fn notices() -> Notices {
    let told = NOTICES.swap(0, Ordering::Acquire);
    Notices {
        reset: told & RESET != 0,
        latencies: told & LATENCIES_CHANGED != 0,
        rate: (told & RATE_CHANGED != 0).then(|| f64::from_bits(RATE.load(Ordering::Relaxed))),
    }
}

impl Channel {
    /// Where the samples from `first` on are in `half`, and the bytes of `frames` of them.
    fn samples(&self, half: usize, first: usize, frames: usize) -> (*mut u8, usize) {
        let bytes = self.format.bytes();
        let start = self.halves[half].as_ptr().wrapping_add(first * bytes);
        (start, frames * bytes)
    }
}

impl Playing {
    /// Zeros are silence in every sample format.
    fn silence(&self, half: usize) {
        for channel in &self.outputs {
            let (start, bytes) = channel.samples(half, 0, self.frames);
            // SAFETY: the half has that many bytes, by the contract of `open`.
            unsafe { start.write_bytes(0, bytes) };
        }
    }

    fn run(&mut self, half: usize, position: Option<u64>, now: Instant) {
        let Some(driver) = self.driver.as_mut() else {
            return self.silence(half);
        };
        let skipped = skipped(self.next, position, self.frames);
        self.next = position.map(|position| position.saturating_add(self.frames as u64));
        let told = LOST.swap(false, Ordering::Relaxed);
        let call = Call {
            frames: self.frames,
            now,
            // A driver's own times are of a clock that differs from driver to driver, while its
            // latencies count from the call: both times are estimated from those.
            input: None,
            output: None,
            lost: skipped.or(told.then_some(0)),
        };
        let (inputs, outputs) = (&self.inputs, &self.outputs);
        driver.run(
            &call,
            |channel, first, into| {
                if let Some(channel) = inputs.get(channel) {
                    let (start, bytes) = channel.samples(half, first, into.len());
                    // SAFETY: the call's frames are the half's, which has them by the contract of
                    // `open`; the driver leaves the half alone during its call.
                    let from = unsafe { slice::from_raw_parts(start, bytes) };
                    channel.format.decode(from, channel.format.bytes(), into);
                }
            },
            |channel, first, from| {
                if let Some(channel) = outputs.get(channel) {
                    let (start, bytes) = channel.samples(half, first, from.len());
                    // SAFETY: as above.
                    let into = unsafe { slice::from_raw_parts_mut(start, bytes) };
                    channel.format.encode(from, into, channel.format.bytes());
                }
            },
        );
    }
}

/// The frames a driver left out before a call at `position`, where the call before ended at `next`:
/// the whole buffers between them, as a driver that skips a call skips a half. A position that is
/// behind or less than a buffer ahead says nothing.
fn skipped(next: Option<u64>, position: Option<u64>, frames: usize) -> Option<u64> {
    let frames = frames as u64;
    let ahead = position?.checked_sub(next?)?;
    let buffers = ahead.checked_div(frames)?;
    (buffers > 0).then(|| buffers * frames)
}

/// The driver's call for `half` of each buffer. The thread and its priority are the driver's, and
/// the specification forbids a host to change them, so nothing here asks for realtime scheduling. A
/// panic ends the process, as it cannot go on through the driver.
#[unsafe(no_mangle)]
extern "C" fn plughost_asio_switch(half: i32, position: i64) {
    let now = Instant::now();
    let Ok(half @ 0..=1) = usize::try_from(half) else {
        return;
    };
    // Taken for a moment as the stream starts or ends. A call inside another, which the specification
    // allows, comes while the shim calls the driver, when it is free.
    let Ok(mut playing) = PLAYING.try_lock() else {
        return;
    };
    let Some(playing) = &mut *playing else {
        return;
    };
    if ENDED.load(Ordering::Relaxed) {
        playing.silence(half);
    } else {
        playing.run(half, u64::try_from(position).ok(), now);
    }
}

/// The driver's notices, which may come inside its call for audio: what they ask for would end the
/// driver before that call returns, so the stream's thread does it.
#[unsafe(no_mangle)]
extern "C" fn plughost_asio_notice(notice: i32) {
    let told = match notice {
        0 => {
            end();
            RESET
        }
        1 => LATENCIES_CHANGED,
        _ => {
            LOST.store(true, Ordering::Relaxed);
            return;
        }
    };
    NOTICES.fetch_or(told, Ordering::Release);
    host::wake();
}

/// The driver now runs at `rate`. It tells 0 when it does not know the rate, as while a clock from
/// outside is lost: the stream goes on, for the clock may come back as it was.
#[unsafe(no_mangle)]
extern "C" fn plughost_asio_rate(rate: f64) {
    if rate == 0.0 {
        return;
    }
    RATE.store(rate.to_bits(), Ordering::Relaxed);
    NOTICES.fetch_or(RATE_CHANGED, Ordering::Release);
    host::wake();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_whole_buffers_ahead_tells_what_was_left_out() {
        for (next, position, lost) in [
            (Some(512), Some(512), None),
            (Some(512), Some(768), Some(256)),
            (Some(512), Some(1_280), Some(768)),
            // Not whole buffers.
            (Some(512), Some(700), None),
            (Some(512), Some(1_100), Some(512)),
            // Behind, as after the driver starts to count anew.
            (Some(512), Some(0), None),
            // The first call, and a driver that tells no position.
            (None, Some(4_096), None),
            (Some(512), None, None),
            (Some(0), Some(u64::MAX), Some(u64::MAX - 255)),
        ] {
            assert_eq!(skipped(next, position, 256), lost, "{next:?}, {position:?}");
        }
    }

    #[test]
    fn a_rate_the_driver_does_not_know_is_no_change() {
        plughost_asio_rate(0.0);
        assert_eq!(notices().rate, None);
        plughost_asio_rate(44_100.0);
        assert_eq!(notices().rate, Some(44_100.0));
    }
}
