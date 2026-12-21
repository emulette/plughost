//! Hardware H.264 encoding of a plugin editor session's captured frames: each frame goes to a VideoToolbox session
//! without a copy, with no frame reordering and a fixed average bit rate. Each encoded frame carries the last input the
//! session had applied when its frame was submitted, which a viewer uses to time input to picture, and key frames carry
//! the stream's `avcC` record, whose SPS says no frame is reordered so a decoder does not hold frames back.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_core_foundation::{CFArray, CFData, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMSampleBuffer, CMTime, kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
    kCMSampleAttachmentKey_NotSync, kCMTimeInvalid,
};
use objc2_core_video::CVImageBuffer;
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use objc2_video_toolbox::{
    VTCompressionSession, VTEncodeInfoFlags, VTSession, VTSessionSetProperty,
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_MaxKeyFrameInterval, kVTCompressionPropertyKey_ProfileLevel,
    kVTCompressionPropertyKey_RealTime, kVTEncodeFrameOptionKey_ForceKeyFrame,
    kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel,
    kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};
use plughost_capture::Frame;

use crate::video::errors::EncoderError;
use crate::video::sps;

/// The most frames between two key frames.
const KEY_FRAME_INTERVAL: i32 = 120;
/// The four-character code of H.264 in an `avc1` sample description.
const H264: u32 = u32::from_be_bytes(*b"avc1");

/// One encoded frame.
#[derive(Debug, Clone)]
pub(crate) struct Encoded {
    /// The frame's NAL units, each behind its 4-byte length.
    pub data: Vec<u8>,
    /// The stream's `avcC` record, on key frames.
    pub avcc: Option<Vec<u8>>,
    /// The last input applied before the frame was submitted.
    pub input: u64,
    /// Submission to output.
    pub took: Duration,
}

/// What takes each encoded frame, on VideoToolbox's thread.
pub(crate) type Sink = Box<dyn Fn(Encoded) + Send + Sync>;

/// Totals since the encoder started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Totals {
    pub frames: u64,
    pub bytes: u64,
    pub dropped: u64,
    /// Submission to output, summed, in microseconds.
    pub encode_micros: u64,
}

struct Shared {
    totals: Mutex<Totals>,
    sink: Sink,
}

/// What a submitted frame hands its output through VideoToolbox.
struct Submitted {
    at: Instant,
    input: u64,
}

/// A VideoToolbox H.264 session for frames of one size.
pub(crate) struct Encoder {
    session: CFRetained<VTCompressionSession>,
    // Boxed so the output callback's pointer stays valid while the session lives.
    shared: Box<Shared>,
    /// The last image submitted, to encode again as a key frame when a viewer joins an editor that is not redrawing.
    /// Its lock also keeps submissions in order.
    last: Mutex<Option<CFRetained<CVImageBuffer>>>,
    force_key: AtomicBool,
    /// The input the last submitted frame followed, which a repeated image carries too.
    input: AtomicU64,
    origin: Instant,
    width: usize,
    height: usize,
}

// SAFETY: a VideoToolbox compression session may be used from any thread: the capture queue submits frames and the
// session's own thread delivers them. The image kept in `last` is only retained and handed back to the session.
unsafe impl Send for Encoder {}
// SAFETY: as above; every field that changes is behind a lock or atomic.
unsafe impl Sync for Encoder {}

fn as_ns(key: &CFString) -> &NSString {
    // SAFETY: CFString and NSString are toll-free bridged, so a reference to one is a reference to the other.
    unsafe { &*std::ptr::from_ref(key).cast::<NSString>() }
}

fn as_cf(value: &NSNumber) -> &CFType {
    // SAFETY: NSNumber is toll-free bridged to CFNumber, which is a CFType.
    unsafe { &*std::ptr::from_ref(value).cast::<CFType>() }
}

impl Encoder {
    /// A hardware encoder for frames of `width` by `height` pixels at an average of `bit_rate` bits a second, which
    /// hands each encoded frame to `sink`.
    pub(crate) fn try_new(
        width: usize,
        height: usize,
        bit_rate: i32,
        sink: Sink,
    ) -> Result<Self, EncoderError> {
        let shared = Box::new(Shared {
            totals: Mutex::new(Totals::default()),
            sink,
        });
        let yes = NSNumber::new_bool(true);
        // SAFETY: the keys are constants VideoToolbox defines for the life of the process.
        let keys = unsafe {
            [
                as_ns(kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder),
                as_ns(kVTVideoEncoderSpecification_EnableLowLatencyRateControl),
            ]
        };
        let specification: Retained<NSDictionary<NSString, NSNumber>> =
            NSDictionary::from_slices(&keys, &[&*yes, &*yes]);
        let mut session: *mut VTCompressionSession = std::ptr::null_mut();
        // SAFETY: the specification is an NSDictionary, toll-free bridged to CFDictionary, and lives past the call;
        // `shared` is boxed and outlives the session, which `Drop` invalidates before the box goes; `session` is a
        // valid place for the created session.
        let status = unsafe {
            VTCompressionSession::create(
                None,
                i32::try_from(width).unwrap_or(i32::MAX),
                i32::try_from(height).unwrap_or(i32::MAX),
                H264,
                Some(&*(Retained::as_ptr(&specification).cast::<CFDictionary>())),
                None,
                None,
                Some(output),
                std::ptr::from_ref::<Shared>(&shared).cast_mut().cast(),
                NonNull::from(&mut session),
            )
        };
        let Some(session) = NonNull::new(session).filter(|_| status == 0) else {
            return Err(EncoderError::Session(status));
        };
        // SAFETY: `create` returned the session retained once, and this takes that reference.
        let session = unsafe { CFRetained::from_raw(session) };
        // SAFETY: a compression session is a VTSession.
        let as_session =
            unsafe { &*std::ptr::from_ref::<VTCompressionSession>(&session).cast::<VTSession>() };
        let no = NSNumber::new_bool(false);
        let bit_rate = NSNumber::new_i32(bit_rate);
        let key_interval = NSNumber::new_i32(KEY_FRAME_INTERVAL);
        // Low-latency rate control takes the constrained profiles only; Constrained Baseline is the one every WebRTC
        // receiver negotiates.
        // SAFETY: the keys and the profile are constants VideoToolbox defines for the life of the process, and a
        // CFString is a CFType.
        let properties = unsafe {
            [
                (kVTCompressionPropertyKey_RealTime, as_cf(&yes)),
                (kVTCompressionPropertyKey_AllowFrameReordering, as_cf(&no)),
                (kVTCompressionPropertyKey_AverageBitRate, as_cf(&bit_rate)),
                (
                    kVTCompressionPropertyKey_MaxKeyFrameInterval,
                    as_cf(&key_interval),
                ),
                (
                    kVTCompressionPropertyKey_ProfileLevel,
                    &*std::ptr::from_ref::<CFString>(
                        kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel,
                    )
                    .cast::<CFType>(),
                ),
            ]
        };
        for (key, value) in properties {
            // SAFETY: the session, the key and the value are valid for the call.
            let status = unsafe { VTSessionSetProperty(as_session, key, Some(value)) };
            if status != 0 {
                // SAFETY: the session is valid, and nothing was submitted to it.
                unsafe { session.invalidate() };
                return Err(EncoderError::Property(status));
            }
        }
        Ok(Self {
            session,
            shared,
            last: Mutex::new(None),
            force_key: AtomicBool::new(false),
            input: AtomicU64::new(0),
            origin: Instant::now(),
            width,
            height,
        })
    }

    /// The width of the frames it encodes, in pixels.
    pub(crate) fn width(&self) -> usize {
        self.width
    }

    /// The height of the frames it encodes, in pixels.
    pub(crate) fn height(&self) -> usize {
        self.height
    }

    /// Encodes `frame`, which followed the input numbered `input`.
    pub(crate) fn encode(&self, frame: &Frame, input: u64) {
        // SAFETY: a captured frame's pixel buffer is a valid CVPixelBuffer for as long as the frame lives, and
        // retaining it keeps it past that.
        let image = unsafe { CFRetained::retain(frame.pixel_buffer().cast::<CVImageBuffer>()) };
        let Ok(mut last) = self.last.lock() else {
            return;
        };
        self.input.store(input, Ordering::Relaxed);
        self.submit(&image);
        *last = Some(image);
    }

    /// Encodes the last image again as a key frame, for a viewer that has just joined or lost frames.
    pub(crate) fn key_frame(&self) {
        let Ok(last) = self.last.lock() else {
            return;
        };
        self.force_key.store(true, Ordering::Relaxed);
        if let Some(image) = last.as_ref() {
            self.submit(image);
        }
    }

    /// The totals so far; zeros once a panic on VideoToolbox's thread poisoned them.
    pub(crate) fn totals(&self) -> Totals {
        self.shared
            .totals
            .lock()
            .map(|totals| *totals)
            .unwrap_or_default()
    }

    /// Submits under the `last` lock. Time stamps come from this encoder's clock, so a repeated image follows the
    /// frames before it.
    fn submit(&self, image: &CVImageBuffer) {
        let submitted = Box::into_raw(Box::new(Submitted {
            at: Instant::now(),
            input: self.input.load(Ordering::Relaxed),
        }));
        let yes = NSNumber::new_bool(true);
        // SAFETY: the key is a constant VideoToolbox defines for the life of the process.
        let force_key = as_ns(unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame });
        let force: Retained<NSDictionary<NSString, NSNumber>> =
            NSDictionary::from_slices(&[force_key], &[&*yes]);
        let properties = self.force_key.swap(false, Ordering::Relaxed).then(|| {
            // SAFETY: NSDictionary is toll-free bridged to CFDictionary, and `force` lives past the call below.
            unsafe { &*(Retained::as_ptr(&force).cast::<CFDictionary>()) }
        });
        // SAFETY: the session and the image are valid; `submitted` is a leaked box the output callback takes back,
        // exactly once, for every frame the session accepts.
        let status = unsafe {
            self.session.encode_frame(
                image,
                CMTime::with_seconds(self.origin.elapsed().as_secs_f64(), 1_000_000),
                kCMTimeInvalid,
                properties,
                submitted.cast(),
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            // SAFETY: the session refused the frame, so the callback never sees `submitted`.
            drop(unsafe { Box::from_raw(submitted) });
            if let Ok(mut totals) = self.shared.totals.lock() {
                totals.dropped += 1;
            }
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: the session is valid. Completing every frame first runs the output callback for each frame still in
        // flight, which frees its box, and returns once they have run, so no callback reads `shared` after it is
        // freed.
        unsafe {
            self.session.complete_frames(kCMTimeInvalid);
            self.session.invalidate();
        }
    }
}

/// VideoToolbox's output callback.
///
/// # Safety
/// `shared` is the `Shared` the session was made with and `submitted` the box `submit` leaked for this frame.
unsafe extern "C-unwind" fn output(
    shared: *mut c_void,
    submitted: *mut c_void,
    status: i32,
    _flags: VTEncodeInfoFlags,
    sample: *mut CMSampleBuffer,
) {
    // SAFETY: `shared` is the encoder's boxed `Shared` the session was made with, which the encoder keeps alive
    // until the session is invalidated, after its last callback; it is only read through a shared reference.
    let shared = unsafe { &*shared.cast::<Shared>() };
    // SAFETY: `submitted` is the box `submit` leaked for this frame, and VideoToolbox runs the callback once for each
    // frame it accepted, so the box is taken back once.
    let submitted = unsafe { Box::from_raw(submitted.cast::<Submitted>()) };
    let took = submitted.at.elapsed();
    // SAFETY: VideoToolbox passes a valid sample buffer or null.
    let sample = unsafe { sample.as_ref() }.filter(|_| status == 0);
    let data = sample.and_then(|sample| Some((sample, sample_bytes(sample)?)));
    let Some((sample, data)) = data else {
        if let Ok(mut totals) = shared.totals.lock() {
            totals.dropped += 1;
        }
        return;
    };
    if let Ok(mut totals) = shared.totals.lock() {
        totals.frames += 1;
        totals.bytes += data.len() as u64;
        totals.encode_micros += u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
    }
    let avcc = if is_key(sample) { avcc(sample) } else { None };
    (shared.sink)(Encoded {
        data,
        avcc,
        input: submitted.input,
        took,
    });
}

/// The frame's NAL units, each behind its 4-byte length.
fn sample_bytes(sample: &CMSampleBuffer) -> Option<Vec<u8>> {
    // SAFETY: the sample buffer is valid for the callback it was passed to.
    let block = unsafe { sample.data_buffer() }?;
    // SAFETY: the block buffer was just returned by its sample buffer.
    let length = unsafe { block.data_length() };
    let mut data = vec![0u8; length];
    // SAFETY: `data` has room for `length` bytes.
    let status =
        unsafe { block.copy_data_bytes(0, length, NonNull::new(data.as_mut_ptr().cast())?) };
    (status == 0).then_some(data)
}

/// A frame is a key frame unless its first attachment says `NotSync`. CoreMedia's dictionaries are read through
/// CoreFoundation's types: objc2 encodes those as pointers, and its debug-build check of a Foundation call refuses
/// them as the object `objectForKey:` returns.
fn is_key(sample: &CMSampleBuffer) -> bool {
    // SAFETY: the sample buffer is valid for the callback it was passed to.
    let Some(attachments) = (unsafe { sample.sample_attachments_array(false) }) else {
        return true;
    };
    // SAFETY: the attachments are dictionaries keyed by strings.
    let attachments = unsafe {
        CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(attachments)
    };
    // SAFETY: the key is a constant CoreMedia defines for the life of the process.
    let not_sync = unsafe { kCMSampleAttachmentKey_NotSync };
    attachments
        .get(0)
        .is_none_or(|first| !first.contains_key(not_sync))
}

/// The `avcC` record (profile, level, SPS and PPS) of the sample's stream.
fn avcc(sample: &CMSampleBuffer) -> Option<Vec<u8>> {
    // SAFETY: the sample buffer is valid for the callback it was passed to.
    let format = unsafe { sample.format_description() }?;
    // SAFETY: the key is a constant CoreMedia defines for the life of the process.
    let atoms =
        unsafe { format.extension(kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms) }?;
    // SAFETY: the sample description atoms are a dictionary keyed by atom name; each value is data, or an array of
    // data for several atoms of one name, so it is taken as a CFType and checked.
    let atoms = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(atoms) };
    let record = atoms
        .get(&CFString::from_static_str("avcC"))?
        .downcast::<CFData>()
        .ok()?;
    Some(sps::without_reordering(&record.to_vec()))
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use objc2_core_video::{CVPixelBufferCreate, kCVPixelFormatType_32BGRA, kCVReturnSuccess};

    use super::*;

    const WIDTH: usize = 640;
    const HEIGHT: usize = 360;
    const OUTPUT: Duration = Duration::from_secs(5);

    fn image() -> CFRetained<CVImageBuffer> {
        let mut buffer = std::ptr::null_mut();
        // SAFETY: `buffer` is a valid place for the pixel buffer the call makes, retained once.
        let made = unsafe {
            CVPixelBufferCreate(
                None,
                WIDTH,
                HEIGHT,
                kCVPixelFormatType_32BGRA,
                None,
                NonNull::from(&mut buffer),
            )
        };
        assert_eq!(made, kCVReturnSuccess, "a pixel buffer");
        let buffer = NonNull::new(buffer).expect("a pixel buffer");
        // SAFETY: the call returned the buffer retained once, and this takes that reference.
        unsafe { CFRetained::from_raw(buffer) }
    }

    #[test]
    fn key_frames_carry_the_streams_avcc_record_and_other_frames_do_not() {
        let (sent, encoded) = mpsc::channel();
        let encoder = Encoder::try_new(
            WIDTH,
            HEIGHT,
            1_000_000,
            Box::new(move |frame| drop(sent.send(frame))),
        )
        .expect("a hardware H.264 encoder");
        let image = image();
        let next = || {
            encoder.submit(&image);
            encoded.recv_timeout(OUTPUT).expect("an encoded frame")
        };
        let first = next();
        let second = next();
        encoder.force_key.store(true, Ordering::Relaxed);
        let forced = next();
        let record = first.avcc.expect("the first frame's avcC record");
        assert_eq!(record[0], 1, "an avcC record starts with its version, 1");
        assert!(record[5] & 0x1f >= 1, "the record holds an SPS");
        assert_eq!(record[8] & 0x1f, 7, "its first NAL unit is an SPS");
        assert!(
            second.avcc.is_none(),
            "a frame after the key frame is no key frame"
        );
        assert_eq!(
            forced.avcc,
            Some(record),
            "a forced key frame carries the same record"
        );
        assert!(!first.data.is_empty() && !second.data.is_empty());
    }
}
