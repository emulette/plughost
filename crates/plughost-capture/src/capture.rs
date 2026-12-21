//! A ScreenCaptureKit stream of a region of a display, filtered to one helper's windows, or of
//! one window.

use std::ffi::c_void;
use std::fmt;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError, Weak, mpsc};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, Message, define_class, msg_send};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::kCGColorSpaceSRGB;
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetDataSize, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferIsPlanar, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStream,
    SCStreamConfiguration, SCStreamDelegate, SCStreamFrameInfoStatus, SCStreamOutput,
    SCStreamOutputType, SCWindow,
};
use plughost_core::remote::{Rect, Region};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> u32;
}

/// How long ScreenCaptureKit may take to answer a request.
const ANSWER: Duration = Duration::from_secs(10);
/// ScreenCaptureKit's error for a capture the user did not allow (`SCStreamErrorUserDeclined`).
const DECLINED: isize = -3801;
/// The status of a complete frame (`SCFrameStatusComplete`).
const COMPLETE: isize = 0;
/// How often the captures look at the windows again: the other helpers' windows a region's
/// capture leaves out, and where a captured window has moved.
const REFRESH: Duration = Duration::from_millis(500);

/// The pixels of a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PixelFormat {
    /// 8-bit blue, green, red, alpha in one plane (`'BGRA'`).
    #[default]
    Bgra,
    /// 8-bit video-range luma and interleaved chroma in two planes (`'420v'`), which video
    /// encoders take without converting.
    Nv12,
}

impl PixelFormat {
    fn code(self) -> u32 {
        match self {
            PixelFormat::Bgra => u32::from_be_bytes(*b"BGRA"),
            PixelFormat::Nv12 => u32::from_be_bytes(*b"420v"),
        }
    }
}

/// How a capture runs.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct CaptureOptions {
    /// The most frames a second. Frames come only when the region changes.
    pub max_fps: f64,
    /// How many frames the stream keeps in flight. The application can hold two fewer
    /// [`Frame`]s at once; holding more stalls the stream.
    pub queue_depth: u32,
    /// The frames' pixels.
    pub pixel_format: PixelFormat,
}

impl Default for CaptureOptions {
    fn default() -> CaptureOptions {
        CaptureOptions {
            max_fps: 30.0,
            queue_depth: 5,
            pixel_format: PixelFormat::default(),
        }
    }
}

/// One complete frame of the region or window: its pixel buffer, at the display's backing scale.
pub struct Frame {
    buffer: CFRetained<CVPixelBuffer>,
    scale: f64,
    time: Duration,
}

// SAFETY: a pixel buffer is reference counted atomically and the frame only reads it.
unsafe impl Send for Frame {}

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Frame")
            .field("width", &self.width())
            .field("height", &self.height())
            .field("scale", &self.scale)
            .field("time", &self.time)
            .finish()
    }
}

impl Frame {
    /// The frame's `CVPixelBufferRef`, valid while the frame lives. Retain it to keep it longer.
    pub fn pixel_buffer(&self) -> NonNull<c_void> {
        CFRetained::as_ptr(&self.buffer).cast()
    }

    /// The width in pixels.
    pub fn width(&self) -> usize {
        CVPixelBufferGetWidth(&self.buffer)
    }

    /// The height in pixels.
    pub fn height(&self) -> usize {
        CVPixelBufferGetHeight(&self.buffer)
    }

    /// Pixels per point.
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// When the frame was captured, on the host's clock.
    pub fn time(&self) -> Duration {
        self.time
    }
}

/// One picture of a window, its title bar included, at the display's backing scale.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Screenshot {
    /// The width in pixels.
    pub width: usize,
    /// The height in pixels.
    pub height: usize,
    /// Pixels per point.
    pub scale: f64,
    /// The red, green, blue and alpha bytes of each pixel, in sRGB, row by row from the top.
    /// Every pixel is opaque: the window's see-through corners are black.
    pub rgba: Vec<u8>,
}

/// Takes one picture of the window with the `CGWindowID` `window`, as
/// `plughost::Chain::editor_window` gives an editor's: the whole window, its title bar
/// included, at its size, also where other windows cover it, on the display that holds most of
/// it, black past that display's edges. An editor that stops drawing while covered shows what
/// it last drew. The window server lists a window a while after it opens; until then the call
/// fails as [`CaptureError::NoWindow`], and may be made again.
///
/// # Errors
///
/// Fails with [`CaptureError::NoWindow`] when no window on screen has the ID or the window is on
/// no display, and [`CaptureError::PermissionDenied`], [`CaptureError::Failed`] or
/// [`CaptureError::NoAnswer`] as permission and ScreenCaptureKit allow.
pub fn screenshot_window(window: u32) -> Result<Screenshot, CaptureError> {
    let (display, found, rect) = located(window)?;
    let filter = window_filter(&display, &found);
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let scale = f64::from(unsafe { filter.pointPixelScale() });
    let config = configuration(&rect, scale, &CaptureOptions::default());
    let (send, receive) = mpsc::channel();
    let handler = RcBlock::new(move |buffer: *mut CMSampleBuffer, error: *mut NSError| {
        // SAFETY: ScreenCaptureKit passes each argument as a live object or null, which gives
        // `None`.
        let result = match (unsafe { buffer.as_ref() }, unsafe { error.as_ref() }) {
            (Some(buffer), _) => picture(buffer, scale),
            (None, Some(error)) => Err(failed(error)),
            (None, None) => Err(CaptureError::NoAnswer),
        };
        let _ = send.send(result);
    });
    // SAFETY: a live filter and configuration, and a block of the type the call expects, which
    // ScreenCaptureKit copies.
    unsafe {
        SCScreenshotManager::captureSampleBufferWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&handler),
        )
    };
    receive
        .recv_timeout(ANSWER)
        .unwrap_or(Err(CaptureError::NoAnswer))
}

/// The pixels of `buffer`, a sample buffer of one BGRA plane, as an opaque screenshot.
fn picture(buffer: &CMSampleBuffer, scale: f64) -> Result<Screenshot, CaptureError> {
    let unreadable = |code: i32| CaptureError::Failed {
        code: code as isize,
        message: "the picture's pixels could not be read".to_owned(),
    };
    let frame = frame_of(buffer, scale).ok_or_else(|| unreadable(0))?;
    let pixels = &frame.buffer;
    if CVPixelBufferGetPixelFormatType(pixels) != PixelFormat::Bgra.code()
        || CVPixelBufferIsPlanar(pixels)
    {
        return Err(unreadable(0));
    }
    let flags = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: `pixels` is a live pixel buffer, unlocked below with the same flags.
    let locked = unsafe { CVPixelBufferLockBaseAddress(pixels, flags) };
    if locked != 0 {
        return Err(unreadable(locked));
    }
    let (width, height) = (frame.width(), frame.height());
    let stride = CVPixelBufferGetBytesPerRow(pixels);
    let base = CVPixelBufferGetBaseAddress(pixels).cast::<u8>();
    let readable = !base.is_null()
        && stride >= width * 4
        && CVPixelBufferGetDataSize(pixels) >= stride * height;
    let mut rgba = Vec::with_capacity(width * height * 4);
    if readable {
        for row in 0..height {
            // SAFETY: the buffer is locked, holds one plane of at least `height` rows `stride`
            // bytes apart, and each row starts with `width` four-byte pixels.
            let line = unsafe { std::slice::from_raw_parts(base.add(row * stride), width * 4) };
            for pixel in line.as_chunks::<4>().0 {
                rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
            }
        }
    }
    // SAFETY: `pixels` was locked above with the same flags.
    unsafe { CVPixelBufferUnlockBaseAddress(pixels, flags) };
    if !readable {
        return Err(unreadable(0));
    }
    Ok(Screenshot {
        width,
        height,
        scale,
        rgba,
    })
}

/// Why a capture could not start or change.
#[derive(Debug)]
#[non_exhaustive]
pub enum CaptureError {
    /// The application has no screen recording permission.
    PermissionDenied,
    /// No display has the region's display identifier.
    NoDisplay,
    /// The helper has no window to capture yet.
    NoHelper,
    /// The region is not within its display, a capture would move to another display, or a
    /// window's capture was given a region.
    Region,
    /// No window on screen has the window ID, or the window is on no display.
    NoWindow,
    /// ScreenCaptureKit failed with this error.
    Failed {
        /// The error's code.
        code: isize,
        /// The error's description.
        message: String,
    },
    /// ScreenCaptureKit did not answer in time.
    NoAnswer,
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::PermissionDenied => f.write_str("the application has no screen recording permission (System Settings, Privacy & Security)"),
            CaptureError::NoDisplay => f.write_str("no display has the region's display identifier"),
            CaptureError::NoHelper => f.write_str("the helper process has no window to capture yet; open its remote editor first"),
            CaptureError::Region => f.write_str("the region needs a finite position and a positive size within its display, and a capture cannot move to another display"),
            CaptureError::NoWindow => f.write_str("no window on screen has the window ID, or the window is on no display"),
            CaptureError::Failed { code, message } => write!(f, "ScreenCaptureKit could not start the capture: {message} ({code})"),
            CaptureError::NoAnswer => f.write_str("ScreenCaptureKit did not answer in time"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// Why ScreenCaptureKit stopped a running capture.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StopReason {
    /// The application lost screen recording permission.
    PermissionDenied,
    /// ScreenCaptureKit stopped with this error.
    Failed {
        /// The error's code.
        code: isize,
        /// The error's description.
        message: String,
    },
}

impl fmt::Display for StopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StopReason::PermissionDenied => f.write_str("the application has no screen recording permission (System Settings, Privacy & Security)"),
            StopReason::Failed { code, message } => write!(f, "ScreenCaptureKit stopped the capture: {message} ({code})"),
        }
    }
}

/// The code and description of an error ScreenCaptureKit reported.
fn described(error: &NSError) -> (isize, String) {
    (error.code(), error.localizedDescription().to_string())
}

fn failed(error: &NSError) -> CaptureError {
    match described(error) {
        (DECLINED, _) => CaptureError::PermissionDenied,
        (code, message) => CaptureError::Failed { code, message },
    }
}

thread_local! {
    /// The capture whose callback runs on this thread, which a drop in it does not wait for.
    static CALLING: std::cell::Cell<*const Shared> = const { std::cell::Cell::new(std::ptr::null()) };
}

/// Runs `call` as a callback of `shared`'s capture.
fn calling(shared: &Arc<Shared>, call: impl FnOnce()) {
    let before = CALLING.replace(Arc::as_ptr(shared));
    call();
    CALLING.set(before);
}

/// What the stream's callbacks share with the capture.
struct Shared {
    on_frame: Box<dyn Fn(Frame) + Send + Sync>,
    on_stop: Box<dyn Fn(StopReason) + Send + Sync>,
    scale: f64,
    paused: AtomicBool,
    /// The capture is being dropped; nothing more reaches the application.
    ended: AtomicBool,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "PlughostCaptureOutput"]
    #[ivars = Arc<Shared>]
    struct Output;

    // SAFETY: Output is an NSObject subclass and adds nothing that breaks NSObject's protocol.
    unsafe impl NSObjectProtocol for Output {}

    // SAFETY: the delegate method below has the signature the protocol declares.
    unsafe impl SCStreamDelegate for Output {
        /// Hands the reason the stream stopped to the application.
        ///
        /// # Safety
        ///
        /// ScreenCaptureKit calls it with live objects, as the protocol declares.
        #[unsafe(method(stream:didStopWithError:))]
        unsafe fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            let shared = self.ivars();
            if shared.ended.load(Ordering::Acquire) {
                return;
            }
            let reason = match described(error) {
                (DECLINED, _) => StopReason::PermissionDenied,
                (code, message) => StopReason::Failed { code, message },
            };
            calling(shared, || (shared.on_stop)(reason));
        }
    }

    // SAFETY: the output method below has the signature the protocol declares.
    unsafe impl SCStreamOutput for Output {
        /// Hands a complete frame to the application.
        ///
        /// # Safety
        ///
        /// ScreenCaptureKit calls it with live objects, as the protocol declares.
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn did_output(
            &self,
            _stream: &SCStream,
            buffer: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            let shared = self.ivars();
            if kind != SCStreamOutputType::Screen || status(buffer) != Some(COMPLETE) {
                return;
            }
            if let Some(frame) = frame_of(buffer, shared.scale) {
                hand(shared, frame);
            }
        }
    }
);

/// The frame in a sample buffer of ScreenCaptureKit's, at `scale` pixels per point.
fn frame_of(buffer: &CMSampleBuffer, scale: f64) -> Option<Frame> {
    // SAFETY: `buffer` is a live sample buffer.
    let pixels = unsafe { buffer.image_buffer() }?;
    // SAFETY: `buffer` is a live sample buffer.
    let time = unsafe { buffer.presentation_time_stamp().seconds() };
    Some(Frame {
        buffer: pixels,
        scale,
        time: Duration::try_from_secs_f64(time).unwrap_or_default(),
    })
}

/// Hands `frame` to the application, unless the capture is paused or being dropped. Runs on the
/// capture's queue.
fn hand(shared: &Arc<Shared>, frame: Frame) {
    if shared.paused.load(Ordering::Acquire) || shared.ended.load(Ordering::Acquire) {
        return;
    }
    calling(shared, || (shared.on_frame)(frame));
}

impl Output {
    fn new(shared: Arc<Shared>) -> Retained<Output> {
        let this = Output::alloc().set_ivars(shared);
        // SAFETY: `init` is NSObject's initializer, called once on the fresh allocation.
        unsafe { msg_send![super(this), init] }
    }
}

/// The frame status ScreenCaptureKit attaches to a sample buffer.
fn status(buffer: &CMSampleBuffer) -> Option<isize> {
    // SAFETY: `buffer` is a live sample buffer; the array, if any, is retained for the caller.
    let attachments = unsafe { buffer.sample_attachments_array(false) }?;
    // SAFETY: CFArray and CFDictionary are toll-free bridged to their Foundation counterparts,
    // and the attachments map strings to numbers.
    let attachments: &NSArray<NSDictionary<NSString, NSNumber>> = unsafe {
        &*(&*attachments as *const _ as *const NSArray<NSDictionary<NSString, NSNumber>>)
    };
    let first = attachments.firstObject()?;
    Some(
        first
            // SAFETY: the frame info key is a constant string ScreenCaptureKit defines.
            .objectForKey(unsafe { SCStreamFrameInfoStatus })?
            .integerValue(),
    )
}

/// The shareable content, which a completion handler hands over from ScreenCaptureKit's queue.
struct Content(Retained<SCShareableContent>);

// SAFETY: shareable content is an immutable snapshot.
unsafe impl Send for Content {}

fn shareable_content() -> Result<Content, CaptureError> {
    let (send, receive) = mpsc::channel();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: ScreenCaptureKit passes each argument as a live object or null, which gives
            // `None`.
            let result = match (unsafe { content.as_ref() }, unsafe { error.as_ref() }) {
                (Some(content), _) => Ok(Content(content.retain())),
                (None, Some(error)) => Err(failed(error)),
                (None, None) => Err(CaptureError::NoAnswer),
            };
            let _ = send.send(result);
        },
    );
    // SAFETY: `handler` is a block of the type the call expects; ScreenCaptureKit copies it.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true, true, &handler,
        )
    };
    receive
        .recv_timeout(ANSWER)
        .map_err(|_| CaptureError::NoAnswer)?
}

/// A filter for `display` with only the windows of the helper process `helper`. A filter that
/// includes an application includes every process of it, so the other helper processes'
/// windows, which belong to other sessions, are excepted; their numbers come back too.
fn filter(
    content: &SCShareableContent,
    display: u32,
    helper: u32,
) -> Result<(Retained<SCContentFilter>, Vec<u32>, Rect), CaptureError> {
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let displays = unsafe { content.displays() };
    let display = displays
        .iter()
        // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
        .find(|candidate| unsafe { candidate.displayID() } == display)
        .ok_or(CaptureError::NoDisplay)?;
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let frame = unsafe { display.frame() };
    let bounds = Rect::new(0.0, 0.0, frame.size.width, frame.size.height);
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let applications = unsafe { content.applications() };
    let application = applications
        .iter()
        // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
        .find(|application| unsafe { application.processID() } as u32 == helper)
        .ok_or(CaptureError::NoHelper)?;
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let bundle = unsafe { application.bundleIdentifier() };
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let others: Vec<Retained<SCWindow>> = unsafe { content.windows() }
        .iter()
        .filter(|window| {
            // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
            unsafe { window.owningApplication() }.is_some_and(|owner| unsafe {
                owner.processID() as u32 != helper && owner.bundleIdentifier() == bundle
            })
        })
        .collect();
    let excepted = others
        .iter()
        // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
        .map(|window| unsafe { window.windowID() })
        .collect();
    // SAFETY: a filter made from a fresh allocation and live display, application and window
    // objects.
    let filter = unsafe {
        SCContentFilter::initWithDisplay_includingApplications_exceptingWindows(
            SCContentFilter::alloc(),
            &display,
            &NSArray::from_retained_slice(&[application]),
            &NSArray::from_retained_slice(&others),
        )
    };
    Ok((filter, excepted, bounds))
}

/// What the refresher needs of a running capture.
struct Watched {
    stream: Retained<SCStream>,
    kind: Watch,
}

/// What the refresher keeps up to date in a capture.
enum Watch {
    /// A region of `display` with only the windows of the helper process `helper`.
    Region {
        display: u32,
        helper: u32,
        /// The other helpers' windows the filter leaves out.
        excepted: Mutex<Vec<u32>>,
    },
    /// The window `window`, at its size when the capture started.
    Window {
        window: u32,
        width: f64,
        height: f64,
        scale: f64,
        options: CaptureOptions,
        /// The display the filter shows and the window's place on it, as last seen.
        place: Mutex<(u32, Rect)>,
        /// The capture's callbacks and queue, which a frame taken apart from the stream reaches.
        shared: Arc<Shared>,
        queue: DispatchRetained<DispatchQueue>,
    },
}

// SAFETY: ScreenCaptureKit's stream is used from any thread.
unsafe impl Send for Watched {}
// SAFETY: as for Send: the stream's methods may be called from any thread.
unsafe impl Sync for Watched {}

static WATCHED: Mutex<Vec<Weak<Watched>>> = Mutex::new(Vec::new());

/// Keeps leaving out the windows other helpers open, such as a neighbouring session's menu that
/// reaches into the region, and following the windows captured as they move, for every capture
/// of the process, with one look at the shareable content each time.
fn watch(watched: &Arc<Watched>) {
    WATCHED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Arc::downgrade(watched));
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(|| {
            loop {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the windows are refreshed on a period; no event says when they move"
                )]
                std::thread::sleep(REFRESH);
                refresh();
            }
        });
    });
}

fn refresh() {
    let live: Vec<Arc<Watched>> = {
        let mut watched = WATCHED.lock().unwrap_or_else(PoisonError::into_inner);
        watched.retain(|watched| watched.strong_count() > 0);
        watched.iter().filter_map(Weak::upgrade).collect()
    };
    if live.is_empty() {
        return;
    }
    let Ok(Content(content)) = shareable_content() else {
        return;
    };
    for watched in live {
        match &watched.kind {
            Watch::Region {
                display,
                helper,
                excepted,
            } => {
                let Ok((filter, now_excepted, _)) = filter(&content, *display, *helper) else {
                    continue;
                };
                let mut current = excepted.lock().unwrap_or_else(PoisonError::into_inner);
                if *current != now_excepted {
                    // SAFETY: `filter` is a live filter; a null handler asks for no completion.
                    unsafe {
                        watched
                            .stream
                            .updateContentFilter_completionHandler(&filter, None)
                    };
                    *current = now_excepted;
                }
            }
            Watch::Window {
                window,
                width,
                height,
                scale,
                options,
                place,
                shared,
                queue,
            } => {
                let Some(found) = find_window(&content, *window) else {
                    continue;
                };
                let Some((display, rect)) = placed(&content, &found, *width, *height) else {
                    continue;
                };
                // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
                let display_id = unsafe { display.displayID() };
                let mut current = place.lock().unwrap_or_else(PoisonError::into_inner);
                if *current == (display_id, rect) {
                    continue;
                }
                let filter = window_filter(&display, &found);
                if current.0 != display_id {
                    // SAFETY: the filter is a live filter; a null handler asks for no completion.
                    unsafe {
                        watched
                            .stream
                            .updateContentFilter_completionHandler(&filter, None)
                    };
                }
                let config = configuration(&rect, *scale, options);
                // The stream sends a frame only when what it shows changes, which a window that
                // moved and stays still does not: once the stream shows the new place, a
                // screenshot of it is the frame there.
                let shared = Arc::clone(shared);
                let queue = queue.clone();
                let taken = (filter, config.clone());
                let handler = RcBlock::new(move |error: *mut NSError| {
                    if error.is_null() {
                        screenshot(&taken.0, &taken.1, &shared, &queue);
                    }
                });
                // SAFETY: `config` is a live configuration and `handler` a block of the type the
                // call expects; ScreenCaptureKit copies it.
                unsafe {
                    watched
                        .stream
                        .updateConfiguration_completionHandler(&config, Some(&handler))
                };
                *current = (display_id, rect);
            }
        }
    }
}

/// Takes one frame of what `filter` shows, as `config` sets it out, and hands it to the
/// application on the capture's `queue`, as a frame of the stream.
fn screenshot(
    filter: &SCContentFilter,
    config: &SCStreamConfiguration,
    shared: &Arc<Shared>,
    queue: &DispatchRetained<DispatchQueue>,
) {
    let shared = Arc::clone(shared);
    let queue = queue.clone();
    let handler = RcBlock::new(move |buffer: *mut CMSampleBuffer, _error: *mut NSError| {
        // SAFETY: ScreenCaptureKit passes the buffer as a live object or null, which gives
        // `None`.
        let Some(frame) =
            unsafe { buffer.as_ref() }.and_then(|buffer| frame_of(buffer, shared.scale))
        else {
            return;
        };
        let shared = Arc::clone(&shared);
        queue.exec_async(move || hand(&shared, frame));
    });
    // SAFETY: a live filter and configuration, and a block of the type the call expects, which
    // ScreenCaptureKit copies.
    unsafe {
        SCScreenshotManager::captureSampleBufferWithFilter_configuration_completionHandler(
            filter,
            config,
            Some(&handler),
        )
    };
}

/// The window with the `CGWindowID` `window`, the display that holds most of it, and where it is
/// on that display.
fn located(window: u32) -> Result<(Retained<SCDisplay>, Retained<SCWindow>, Rect), CaptureError> {
    // A window's filter needs the process's connection to the window server, which an
    // application has and a command-line tool makes on its first use of it; without it, the
    // process aborts.
    // SAFETY: CGMainDisplayID takes no argument.
    let _ = unsafe { CGMainDisplayID() };
    let Content(content) = shareable_content()?;
    let found = find_window(&content, window).ok_or(CaptureError::NoWindow)?;
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let size = unsafe { found.frame() }.size;
    let (display, rect) =
        placed(&content, &found, size.width, size.height).ok_or(CaptureError::NoWindow)?;
    Ok((display, found, rect))
}

/// The on-screen window with the window ID `window`.
fn find_window(content: &SCShareableContent, window: u32) -> Option<Retained<SCWindow>> {
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    unsafe { content.windows() }
        .iter()
        // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
        .find(|candidate| unsafe { candidate.windowID() } == window)
}

/// The display that holds most of `window`, and the window's place on it at `width` by
/// `height` points; `None` when it is on no display.
fn placed(
    content: &SCShareableContent,
    window: &SCWindow,
    width: f64,
    height: f64,
) -> Option<(Retained<SCDisplay>, Rect)> {
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let frame = unsafe { window.frame() };
    let overlap = |display: &SCDisplay| {
        // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
        let bounds = unsafe { display.frame() };
        let across = (frame.origin.x + frame.size.width).min(bounds.origin.x + bounds.size.width)
            - frame.origin.x.max(bounds.origin.x);
        let down = (frame.origin.y + frame.size.height).min(bounds.origin.y + bounds.size.height)
            - frame.origin.y.max(bounds.origin.y);
        across.max(0.0) * down.max(0.0)
    };
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let display = unsafe { content.displays() }
        .iter()
        .filter(|display| overlap(display) > 0.0)
        .max_by(|one, other| overlap(one).total_cmp(&overlap(other)))?;
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let bounds = unsafe { display.frame() };
    let rect = Rect::new(
        frame.origin.x - bounds.origin.x,
        frame.origin.y - bounds.origin.y,
        width,
        height,
    );
    Some((display, rect))
}

/// A filter for `display` with only `window`. A display's filter, unlike a desktop-independent
/// window's, does not hold back the window's Metal drawables: while a stream of the latter runs,
/// Metal reports each drawable shown late, and an editor that waits for its drawables to be
/// shown before it draws again draws a few frames a second.
fn window_filter(display: &SCDisplay, window: &SCWindow) -> Retained<SCContentFilter> {
    // SAFETY: a filter made from a fresh allocation and live display and window objects.
    unsafe {
        SCContentFilter::initWithDisplay_includingWindows(
            SCContentFilter::alloc(),
            display,
            &NSArray::from_retained_slice(&[window.retain()]),
        )
    }
}

/// Waits for a completion handler's error, if any.
fn completed(
    start: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> Result<(), CaptureError> {
    let (send, receive) = mpsc::channel();
    let handler = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: ScreenCaptureKit passes the error as a live object or null, which gives `None`.
        let _ = send.send(unsafe { error.as_ref() }.map(failed));
    });
    start(&handler);
    match receive.recv_timeout(ANSWER) {
        Ok(None) => Ok(()),
        Ok(Some(error)) => Err(error),
        Err(_) => Err(CaptureError::NoAnswer),
    }
}

fn configuration(
    rect: &Rect,
    scale: f64,
    options: &CaptureOptions,
) -> Retained<SCStreamConfiguration> {
    // SAFETY: SCStreamConfiguration's initializer takes no argument.
    let config = unsafe { SCStreamConfiguration::new() };
    // SAFETY: setters of a live configuration, given plain values.
    unsafe {
        config.setSourceRect(CGRect::new(
            CGPoint::new(rect.x, rect.y),
            CGSize::new(rect.width, rect.height),
        ));
        config.setWidth((rect.width * scale).round() as usize);
        config.setHeight((rect.height * scale).round() as usize);
        config.setShowsCursor(false);
        // Without it the frames are in the display's color space, which is Display P3 on a
        // Mac's built-in display.
        config.setColorSpaceName(kCGColorSpaceSRGB);
        config.setPixelFormat(options.pixel_format.code());
        config.setQueueDepth(options.queue_depth as isize);
        config.setMinimumFrameInterval(CMTime::with_seconds(1.0 / options.max_fps, 600));
    }
    config
}

/// A running capture of a region with only one helper's windows, or of one window. Dropping it
/// stops the stream and waits for it: no callback runs once the drop returns.
pub struct Capture {
    source: Source,
    stream: Retained<SCStream>,
    _output: Retained<Output>,
    queue: DispatchRetained<DispatchQueue>,
    shared: Arc<Shared>,
    options: CaptureOptions,
}

/// What a capture shows.
enum Source {
    /// A region of `display`, whose size in points is `bounds`, with one helper's windows.
    Region {
        display: u32,
        bounds: Rect,
        /// Keeps the refresher leaving out other helpers' windows while the capture runs.
        _watched: Arc<Watched>,
    },
    /// One window, followed as it moves, whatever covers it.
    Window {
        /// Keeps the refresher following the window while the capture runs.
        _watched: Arc<Watched>,
    },
}

/// A started stream and what its callbacks share.
struct Started {
    stream: Retained<SCStream>,
    output: Retained<Output>,
    queue: DispatchRetained<DispatchQueue>,
    shared: Arc<Shared>,
}

/// Starts a stream of `rect`, in points, of what `filter` shows, and returns once frames can
/// come.
fn start(
    filter: &SCContentFilter,
    rect: &Rect,
    options: &CaptureOptions,
    on_frame: impl Fn(Frame) + Send + Sync + 'static,
    on_stop: impl Fn(StopReason) + Send + Sync + 'static,
) -> Result<Started, CaptureError> {
    // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
    let scale = f64::from(unsafe { filter.pointPixelScale() });
    let shared = Arc::new(Shared {
        on_frame: Box::new(on_frame),
        on_stop: Box::new(on_stop),
        scale,
        paused: AtomicBool::new(false),
        ended: AtomicBool::new(false),
    });
    let output = Output::new(Arc::clone(&shared));
    let config = configuration(rect, scale, options);
    // SAFETY: a stream made from a fresh allocation, a live filter and configuration, and an output
    // that outlives it.
    let stream = unsafe {
        SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            filter,
            &config,
            Some(ProtocolObject::from_ref(&*output)),
        )
    };
    let queue = DispatchQueue::new("plughost.capture", None);
    // SAFETY: `output` outlives the stream, which the capture stops before dropping it, and `queue`
    // is a live serial queue.
    unsafe {
        stream.addStreamOutput_type_sampleHandlerQueue_error(
            ProtocolObject::from_ref(&*output),
            SCStreamOutputType::Screen,
            Some(&queue),
        )
    }
    .map_err(|error| failed(&error))?;
    // SAFETY: `handler` is a block of the type the call expects; ScreenCaptureKit copies it.
    completed(|handler| unsafe { stream.startCaptureWithCompletionHandler(Some(handler)) })?;
    Ok(Started {
        stream,
        output,
        queue,
        shared,
    })
}

// SAFETY: ScreenCaptureKit's stream is used from any thread; the callbacks run on the
// capture's own queue.
unsafe impl Send for Capture {}
// SAFETY: as for Send: the stream's methods may be called from any thread.
unsafe impl Sync for Capture {}

impl fmt::Debug for Capture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Capture")
            .field(
                "display",
                &match &self.source {
                    Source::Region { display, .. } => Some(*display),
                    Source::Window { .. } => None,
                },
            )
            .field("scale", &self.shared.scale)
            .finish_non_exhaustive()
    }
}

impl Capture {
    /// Starts capturing `region` with only the windows of the helper process `helper_pid`
    /// (`plughost::HelperMonitor::process_id`), and returns once frames can come. Frames go to
    /// `on_frame` and a stop ScreenCaptureKit decides to `on_stop`, on the capture's own queue,
    /// one at a time; they should not block. A callback may drop the capture, after which no
    /// other reaches the application. Start it after the helper's remote editor opened:
    /// a helper without windows may not be capturable yet.
    ///
    /// # Errors
    ///
    /// Fails with [`CaptureError::Region`] for a region that is not within its display, and as the
    /// region's display, the helper's windows, permission and ScreenCaptureKit allow:
    /// [`CaptureError::PermissionDenied`], [`CaptureError::NoDisplay`], [`CaptureError::NoHelper`],
    /// [`CaptureError::Failed`] or [`CaptureError::NoAnswer`].
    pub fn start(
        region: &Region,
        helper_pid: u32,
        options: &CaptureOptions,
        on_frame: impl Fn(Frame) + Send + Sync + 'static,
        on_stop: impl Fn(StopReason) + Send + Sync + 'static,
    ) -> Result<Capture, CaptureError> {
        if !region.is_well_formed() {
            return Err(CaptureError::Region);
        }
        let Content(content) = shareable_content()?;
        let (filter, excepted, bounds) = filter(&content, region.display, helper_pid)?;
        if !bounds.contains(&region.rect) {
            return Err(CaptureError::Region);
        }
        let started = start(&filter, &region.rect, options, on_frame, on_stop)?;
        let watched = Arc::new(Watched {
            stream: started.stream.clone(),
            kind: Watch::Region {
                display: region.display,
                helper: helper_pid,
                excepted: Mutex::new(excepted),
            },
        });
        watch(&watched);
        let source = Source::Region {
            display: region.display,
            bounds,
            _watched: watched,
        };
        Ok(Capture::new(source, started, options))
    }

    /// Starts capturing the window with the `CGWindowID` `window`, as
    /// `plughost::Chain::editor_window` gives an editor's, and returns once frames can come. The
    /// capture shows the window alone at its size when it started, also while other windows
    /// cover it, though an editor that stops drawing while covered has no new frames then. It
    /// shows the window on the display that holds most of it, black past that display's edges,
    /// and follows the window within half a second as it moves, to another display too, at the
    /// scale it started with; while the window is on no display, the capture stays where it last
    /// was. Frames and stops reach the application as from [`Capture::start`].
    ///
    /// # Errors
    ///
    /// Fails with [`CaptureError::NoWindow`] when no window on screen has the ID or the window is
    /// on no display, and
    /// [`CaptureError::PermissionDenied`], [`CaptureError::Failed`] or [`CaptureError::NoAnswer`]
    /// as permission and ScreenCaptureKit allow.
    pub fn start_window(
        window: u32,
        options: &CaptureOptions,
        on_frame: impl Fn(Frame) + Send + Sync + 'static,
        on_stop: impl Fn(StopReason) + Send + Sync + 'static,
    ) -> Result<Capture, CaptureError> {
        let (display, found, rect) = located(window)?;
        // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
        let size = unsafe { found.frame() }.size;
        let started = start(
            &window_filter(&display, &found),
            &rect,
            options,
            on_frame,
            on_stop,
        )?;
        let watched = Arc::new(Watched {
            stream: started.stream.clone(),
            kind: Watch::Window {
                window,
                width: size.width,
                height: size.height,
                scale: started.shared.scale,
                options: *options,
                // SAFETY: a ScreenCaptureKit getter on a live object, with no other precondition.
                place: Mutex::new((unsafe { display.displayID() }, rect)),
                shared: Arc::clone(&started.shared),
                queue: started.queue.clone(),
            },
        });
        watch(&watched);
        let source = Source::Window { _watched: watched };
        Ok(Capture::new(source, started, options))
    }

    fn new(source: Source, started: Started, options: &CaptureOptions) -> Capture {
        Capture {
            source,
            stream: started.stream,
            _output: started.output,
            queue: started.queue,
            shared: started.shared,
            options: *options,
        }
    }

    /// Captures `region` instead, on the same display; it moves with the application's layout.
    /// A window's capture refuses it.
    ///
    /// # Errors
    ///
    /// Fails with [`CaptureError::Region`] for a window's capture, a region that is not within
    /// the display, or one on another display; [`CaptureError::Failed`] or
    /// [`CaptureError::NoAnswer`] when ScreenCaptureKit does not take it.
    pub fn set_region(&self, region: &Region) -> Result<(), CaptureError> {
        let Source::Region {
            display, bounds, ..
        } = &self.source
        else {
            return Err(CaptureError::Region);
        };
        if !region.is_well_formed() || region.display != *display || !bounds.contains(&region.rect)
        {
            return Err(CaptureError::Region);
        }
        let config = configuration(&region.rect, self.shared.scale, &self.options);
        // SAFETY: `config` is a live configuration and `handler` a block of the type the call
        // expects.
        completed(|handler| unsafe {
            self.stream
                .updateConfiguration_completionHandler(&config, Some(handler))
        })
    }

    /// Stops handing frames to the application while no one watches, without stopping the
    /// stream. Frames come only when the region changes, so the first frame after
    /// [`Capture::resume`] waits for a change; keep the last one to show until then.
    pub fn pause(&self) {
        self.shared.paused.store(true, Ordering::Release);
    }

    /// Hands frames to the application again.
    pub fn resume(&self) {
        self.shared.paused.store(false, Ordering::Release);
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.shared.ended.store(true, Ordering::Release);
        // SAFETY: `handler` is a block of the type the call expects; ScreenCaptureKit copies it.
        let _ = completed(|handler| unsafe {
            self.stream.stopCaptureWithCompletionHandler(Some(handler))
        });
        // A callback that began before the stop finishes before the drop returns, unless the
        // drop is in that callback.
        if !std::ptr::eq(CALLING.get(), Arc::as_ptr(&self.shared)) {
            self.queue.exec_sync(|| {});
        }
    }
}
