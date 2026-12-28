//! Captures of a real remote editor. They need screen recording permission, which processes
//! started over SSH do not have: run them from a terminal of the logged-in session that has it.
//! The region is on the display `PLUGHOST_TEST_DISPLAY` names, or the main display. Build the
//! helper and the test plugins first (`scripts/build-helper.sh`, `scripts/build-test-plugins.sh`).
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType, CGPoint, CGRect};
use objc2_core_graphics::{
    CGColor, CGColorRenderingIntent, CGColorSpace, CGDisplayCopyColorSpace, CGError,
    CGGetDisplaysWithPoint, CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo,
    CGWindowListOption, kCGWindowBounds,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use plughost::remote::{Rect, Region};
use plughost::{Chain, ChainSlot, PluginRef, SpawnOptions};
use plughost_capture::{Capture, CaptureError, CaptureOptions, Frame};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> u32;
}

/// The bound on a wait for something that is to happen: only a hang reaches it.
const HANG: Duration = Duration::from_secs(60);

/// Captures share the window server; one test at a time.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

mod delay {
    #![allow(
        dead_code,
        reason = "this test loads one of the delay fixture's variants"
    )]
    include!("../../../test-plugins/delay/variants.rs");
}

fn target() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")
}

fn display() -> u32 {
    std::env::var("PLUGHOST_TEST_DISPLAY")
        .ok()
        .and_then(|display| display.parse().ok())
        // SAFETY: CGMainDisplayID takes no argument.
        .unwrap_or_else(|| unsafe { CGMainDisplayID() })
}

fn region(x: f64, y: f64, width: f64, height: f64) -> Region {
    Region::new(display(), Rect::new(x, y, width, height))
}

/// A remote chain showing the delay fixture's editor variant, a 240 by 120 editor, in `region`.
fn editor(region: Region) -> Chain {
    let plugin = PluginRef::clap(
        target().join("test-plugins/plughost-test-editor.clap"),
        delay::Variant::Editor.clap_id(),
    );
    let mut options = SpawnOptions::default();
    options.remote = true;
    let helper = target().join("helper/PlughostHelper.app/Contents/MacOS/plughost-helper");
    let mut chain = Chain::spawn(&helper, &[ChainSlot::from(plugin)], &options).unwrap();
    chain.set_remote_region(region).unwrap();
    chain.open_remote_editor(0).unwrap();
    chain
}

/// Has the editor paint its window red, then green the next time.
fn paint(chain: &mut Chain) {
    chain.set_parameter_text(0, 17, "7").unwrap();
    chain.parameters(0).unwrap();
}

/// The frames a capture hands over, kept for the test.
#[derive(Clone, Default)]
struct Frames(Arc<Mutex<Vec<Frame>>>);

impl Frames {
    fn keep(&self) -> impl Fn(Frame) + Send + Sync + 'static {
        let frames = self.clone();
        move |frame| {
            let mut kept = frames.0.lock().unwrap();
            // Holding many would stall the stream.
            if kept.len() == 2 {
                kept.remove(0);
            }
            kept.push(frame);
        }
    }

    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    /// Waits for a frame that satisfies `check`.
    fn until(&self, mut check: impl FnMut(&Frame) -> bool, what: &str) {
        wait(|| self.0.lock().unwrap().iter().any(&mut check), what);
    }
}

fn wait(mut ready: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + HANG;
    while !ready() {
        assert!(Instant::now() < deadline, "{what}");
        #[expect(
            clippy::disallowed_methods,
            reason = "polls until the deadline; nothing signals the change"
        )]
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The blue, green and red of the pixel at `(x, y)` points of a BGRA frame.
fn pixel(frame: &Frame, x: f64, y: f64) -> [u8; 3] {
    // SAFETY: the frame's pixel buffer lives while the frame does; this retains it once more.
    let buffer: CFRetained<CVPixelBuffer> =
        unsafe { CFRetained::retain(frame.pixel_buffer().cast()) };
    let flags = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: `buffer` is a live pixel buffer, unlocked below with the same flags.
    assert_eq!(unsafe { CVPixelBufferLockBaseAddress(&buffer, flags) }, 0);
    let row = (y * frame.scale()) as usize;
    let column = (x * frame.scale()) as usize;
    let base = CVPixelBufferGetBaseAddress(&buffer).cast::<u8>();
    let offset = row * CVPixelBufferGetBytesPerRow(&buffer) + column * 4;
    // SAFETY: the buffer is locked, and the offset is a pixel of the frame within its rows.
    let bgr = unsafe {
        [
            *base.add(offset),
            *base.add(offset + 1),
            *base.add(offset + 2),
        ]
    };
    // SAFETY: `buffer` was locked above with the same flags.
    unsafe { CVPixelBufferUnlockBaseAddress(&buffer, flags) };
    bgr
}

/// The editor paints sRGB primaries. Compositing clips them to the display's gamut before
/// capture converts them back to sRGB, so even a solid green can have a red component.
fn paint_colors(display: u32) -> [impl Fn([u8; 3]) -> bool + Copy; 2] {
    // Allow rounding in the two eight-bit buffers, including gamma correction near black.
    const ROUNDING: u8 = 10;
    let profile = CGDisplayCopyColorSpace(display);
    let convert = |color: &CGColor, space: &CGColorSpace| {
        // SAFETY: the color and space are live, with no options dictionary.
        unsafe {
            CGColor::new_copy_by_matching_to_color_space(
                Some(space),
                CGColorRenderingIntent::RenderingIntentDefault,
                Some(color),
                None,
            )
        }
        .unwrap()
    };
    [
        CGColor::new_srgb(1.0, 0.0, 0.0, 1.0),
        CGColor::new_srgb(0.0, 1.0, 0.0, 1.0),
    ]
    .map(|color| {
        let srgb = CGColor::color_space(Some(&color)).unwrap();
        let expected = convert(&convert(&color, &profile), &srgb);
        assert_eq!(CGColor::number_of_components(Some(&expected)), 4);
        // SAFETY: the four sRGB components live until the retained color drops.
        let rgba = unsafe { std::slice::from_raw_parts(CGColor::components(Some(&expected)), 4) };
        let bgr = [rgba[2], rgba[1], rgba[0]].map(|c| {
            assert!(c.is_finite());
            (c * 255.0).round() as u8
        });
        move |pixel: [u8; 3]| {
            pixel
                .into_iter()
                .zip(bgr)
                .all(|(p, c)| p.abs_diff(c) <= ROUNDING)
        }
    })
}

/// The window server's bounds in global points, independent of the capture's own tracking.
fn bounds(window: u32) -> CGRect {
    let list =
        CGWindowListCopyWindowInfo(CGWindowListOption::OptionIncludingWindow, window).unwrap();
    // SAFETY: Core Graphics gives a list of window dictionaries with string keys.
    let windows = unsafe { list.cast_unchecked::<CFDictionary<CFString, CFType>>() };
    let info = windows.get(0).expect("the editor window is listed");
    // SAFETY: Core Graphics defines the bounds key as a constant string.
    let dict = info
        .get(unsafe { kCGWindowBounds })
        .unwrap()
        .downcast::<CFDictionary>()
        .unwrap();
    let mut rect = CGRect::default();
    // SAFETY: the dictionary and writable rectangle live through the call.
    assert!(unsafe { CGRectMakeWithDictionaryRepresentation(Some(&dict), &mut rect) });
    rect
}

fn window_display(rect: CGRect) -> u32 {
    let center = CGPoint::new(
        rect.origin.x + rect.size.width / 2.0,
        rect.origin.y + rect.size.height / 2.0,
    );
    let (mut display, mut found) = (0, 0);
    // SAFETY: both outputs have room for one value.
    let status = unsafe { CGGetDisplaysWithPoint(center, 1, &mut display, &mut found) };
    assert_eq!(status, CGError::Success);
    assert_eq!(found, 1);
    display
}

/// The window server lists an editor's window a while after it opened; until then the capture is
/// refused as `NoHelper`, and the test starts it again.
fn start(chain: &Chain, region: Region, frames: &Frames) -> Capture {
    let pid = chain.helper_monitor().process_id();
    let deadline = Instant::now() + HANG;
    loop {
        match Capture::start(
            &region,
            pid,
            &CaptureOptions::default(),
            frames.keep(),
            |reason| panic!("the capture stopped: {reason}"),
        ) {
            Ok(capture) => return capture,
            Err(CaptureError::NoHelper) if Instant::now() < deadline => {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "retries until the deadline while the helper's window appears; nothing signals it"
                )]
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("the capture did not start: {error:?}"),
        }
    }
}

#[test]
#[ignore = "needs screen recording permission, the helper and the delay fixtures"]
fn a_capture_holds_the_helpers_windows_in_the_region_and_nothing_else() {
    let _serial = serial();
    let area = region(100.0, 100.0, 400.0, 300.0);
    let mut chain = editor(area);
    paint(&mut chain);
    // Another session's editor, painted red too, covers the corner of the region.
    let mut neighbour = editor(region(440.0, 340.0, 300.0, 200.0));
    paint(&mut neighbour);
    let frames = Frames::default();
    let _capture = start(&chain, area, &frames);
    let [red, _] = paint_colors(display());
    // Green, then red again, so the region changes after the capture started.
    paint(&mut chain);
    paint(&mut chain);
    frames.until(
        |frame| red(pixel(frame, 20.0 + 120.0, 20.0 + 60.0)),
        "the editor's window is not in the frames",
    );
    let frames = frames.0.lock().unwrap();
    let frame = frames.last().unwrap();
    assert_eq!(
        (frame.width(), frame.height()),
        (
            (400.0 * frame.scale()) as usize,
            (300.0 * frame.scale()) as usize
        )
    );
    // The other session's editor is at the corner, past this editor, and is left out.
    assert_eq!(pixel(frame, 390.0, 290.0), [0, 0, 0]);
}

#[test]
#[ignore = "needs screen recording permission, the helper and the delay fixtures"]
fn stopping_one_capture_leaves_another_in_the_process_running() {
    let _serial = serial();
    let (left, right) = (
        region(100.0, 100.0, 300.0, 200.0),
        region(500.0, 100.0, 300.0, 200.0),
    );
    let (mut first, mut second) = (editor(left), editor(right));
    let (first_frames, second_frames) = (Frames::default(), Frames::default());
    let first_capture = start(&first, left, &first_frames);
    let _second_capture = start(&second, right, &second_frames);
    paint(&mut first);
    paint(&mut second);
    first_frames.until(|_| true, "no frame of the first");
    second_frames.until(|_| true, "no frame of the second");
    drop(first_capture);
    second_frames.clear();
    paint(&mut second);
    second_frames.until(|_| true, "the second capture stopped with the first");
}

#[test]
#[ignore = "needs screen recording permission, the helper and the delay fixtures"]
fn a_paused_capture_hands_over_no_frames_until_it_resumes() {
    let _serial = serial();
    let area = region(100.0, 100.0, 300.0, 200.0);
    let mut chain = editor(area);
    let (frames, witness) = (Frames::default(), Frames::default());
    let capture = start(&chain, area, &frames);
    // A capture of the same region that is not paused shows when a paint was captured.
    let _witness = start(&chain, area, &witness);
    let [red, green] = paint_colors(display());
    let sample = |frame: &Frame| pixel(frame, 140.0, 80.0);
    paint(&mut chain);
    frames.until(|frame| red(sample(frame)), "no frame before pausing");
    capture.pause();
    // The paused capture's stream holds at most `queue_depth` frames in flight, so once the other
    // capture had that many after the first paint's, the first paint's came to the paused one.
    // The paints turn the window green, then red, and so on.
    let mut colors = [true, false].into_iter().cycle();
    let mut painted = || {
        let turns_green = colors.next().unwrap();
        move |frame: &Frame| {
            let pixel = sample(frame);
            if turns_green {
                green(pixel)
            } else {
                red(pixel)
            }
        }
    };
    for _ in 0..=CaptureOptions::default().queue_depth {
        let color = painted();
        witness.clear();
        paint(&mut chain);
        witness.until(color, "the paint was not captured");
    }
    assert!(
        !frames
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|frame| green(sample(frame))),
        "a paused capture handed over a frame"
    );
    frames.clear();
    capture.resume();
    let color = painted();
    paint(&mut chain);
    frames.until(color, "no frame after resuming");
}

#[test]
#[ignore = "needs screen recording permission, the helper and the delay fixtures"]
fn a_capture_follows_its_region_on_its_display() {
    let _serial = serial();
    let area = region(100.0, 100.0, 300.0, 200.0);
    let mut chain = editor(area);
    let frames = Frames::default();
    let capture = start(&chain, area, &frames);
    let moved = region(200.0, 150.0, 400.0, 300.0);
    chain.set_remote_region(moved).unwrap();
    capture.set_region(&moved).unwrap();
    let [red, _] = paint_colors(display());
    frames.clear();
    paint(&mut chain);
    frames.until(
        |frame| frame.width() == (400.0 * frame.scale()) as usize && red(pixel(frame, 140.0, 80.0)),
        "the capture did not follow the region",
    );
    // Off the display, or onto another one, is refused.
    assert!(matches!(
        capture.set_region(&region(-10.0, 0.0, 300.0, 200.0)),
        Err(CaptureError::Region)
    ));
    assert!(matches!(
        capture.set_region(&Region::new(u32::MAX, Rect::new(0.0, 0.0, 300.0, 200.0))),
        Err(CaptureError::Region)
    ));
}

#[test]
#[ignore = "needs screen recording permission"]
fn a_capture_of_no_helper_or_no_display_is_refused() {
    let _serial = serial();
    let none = |_| {};
    let stopped = |_| {};
    assert!(matches!(
        Capture::start(
            &region(0.0, 0.0, 100.0, 100.0),
            u32::MAX,
            &CaptureOptions::default(),
            none,
            stopped
        ),
        Err(CaptureError::NoHelper)
    ));
    assert!(matches!(
        Capture::start(
            &Region::new(u32::MAX, Rect::new(0.0, 0.0, 100.0, 100.0)),
            std::process::id(),
            &CaptureOptions::default(),
            none,
            stopped,
        ),
        Err(CaptureError::NoDisplay)
    ));
}

#[test]
#[ignore = "needs screen recording permission, the helper and the delay fixtures"]
fn a_window_another_session_opens_later_is_left_out() {
    let _serial = serial();
    let area = region(400.0, 300.0, 400.0, 300.0);
    let mut chain = editor(area);
    // Another session's editor sits up and left of the region; the popup it opens 250 points
    // right of and 100 below its corner reaches into the region's top-left corner.
    let mut neighbour = editor(region(130.0, 210.0, 300.0, 200.0));
    let (frames, witness) = (Frames::default(), Frames::default());
    let _capture = start(&chain, area, &frames);
    neighbour.set_parameter_text(0, 17, "5").unwrap();
    neighbour.parameters(0).unwrap();
    // The popup covers the region's left edge up to and under this editor, 20 points in; a
    // capture of the other session's windows in the region shows it once it is on screen.
    let popup = |frame: &Frame| pixel(frame, 10.0, 50.0) != [0, 0, 0];
    let _witness = start(&neighbour, area, &witness);
    witness.until(popup, "the popup never showed");
    // The captures look again for other helpers' windows from time to time; each paint brings a
    // frame, until one leaves the popup out.
    let deadline = Instant::now() + HANG;
    // The editor's first paint is red, the next green, and so on.
    let [red, green] = paint_colors(display());
    let mut paints = 0;
    loop {
        frames.clear();
        paint(&mut chain);
        paints += 1;
        let color = if paints % 2 == 1 { red } else { green };
        let painted = |frame: &Frame| color(pixel(frame, 140.0, 80.0));
        frames.until(painted, "no frame of the paint");
        if frames
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|frame| painted(frame) && !popup(frame))
        {
            break;
        }
        assert!(Instant::now() < deadline, "the popup was not left out");
    }
}

#[test]
#[ignore = "needs screen recording permission, the helper and the delay fixtures"]
fn a_capture_dropped_in_its_own_callback_ends() {
    let _serial = serial();
    let area = region(100.0, 100.0, 300.0, 200.0);
    let mut chain = editor(area);
    let held: Arc<Mutex<Option<Capture>>> = Arc::default();
    let (dropped, was_dropped) = std::sync::mpsc::channel();
    let pid = chain.helper_monitor().process_id();
    let deadline = Instant::now() + HANG;
    let capture = loop {
        let (held, dropped) = (Arc::clone(&held), dropped.clone());
        match Capture::start(
            &area,
            pid,
            &CaptureOptions::default(),
            move |_| {
                let capture = held.lock().unwrap().take();
                if capture.is_some() {
                    drop(capture);
                    let _ = dropped.send(());
                }
            },
            |reason| panic!("the capture stopped: {reason}"),
        ) {
            Ok(capture) => break capture,
            Err(CaptureError::NoHelper) if Instant::now() < deadline => {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "retries until the deadline while the helper's window appears; nothing signals it"
                )]
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("the capture did not start: {error:?}"),
        }
    };
    *held.lock().unwrap() = Some(capture);
    paint(&mut chain);
    was_dropped
        .recv_timeout(HANG)
        .expect("the capture was not dropped in its callback");
}

/// A chain showing the delay fixture's editor variant in a window of its own, not remotely.
fn local_editor() -> Chain {
    let plugin = PluginRef::clap(
        target().join("test-plugins/plughost-test-editor.clap"),
        delay::Variant::Editor.clap_id(),
    );
    let helper = target().join("helper/PlughostHelper.app/Contents/MacOS/plughost-helper");
    let mut chain = Chain::spawn(
        &helper,
        &[ChainSlot::from(plugin)],
        &SpawnOptions::default(),
    )
    .unwrap();
    chain.open_editor_without_focus(0).unwrap();
    chain
}

#[test]
#[ignore = "needs screen recording permission, the helper and the delay fixtures"]
fn a_capture_of_an_editor_window_holds_that_window() {
    let _serial = serial();
    let mut chain = local_editor();
    let window = u32::try_from(chain.editor_window(0).unwrap().unwrap()).unwrap();
    let frames = Frames::default();
    // The window server lists the window a while after it opened.
    let deadline = Instant::now() + HANG;
    let _capture = loop {
        match Capture::start_window(
            window,
            &CaptureOptions::default(),
            frames.keep(),
            |reason| panic!("the capture stopped: {reason}"),
        ) {
            Ok(capture) => break capture,
            Err(CaptureError::NoWindow) if Instant::now() < deadline => {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "retries until the deadline while the window appears; nothing signals it"
                )]
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("the capture did not start: {error:?}"),
        }
    };
    let [red, _] = paint_colors(window_display(bounds(window)));
    // Red, after the capture started.
    paint(&mut chain);
    // The window is the editor's 240 points wide, with its title bar above the 120 high editor.
    frames.until(
        |frame| {
            let height = frame.height() as f64 / frame.scale();
            frame.width() == (240.0 * frame.scale()) as usize
                && height >= 120.0
                && red(pixel(frame, 120.0, height - 60.0))
        },
        "the editor's window is not in the frames",
    );
}

#[test]
#[ignore = "needs screen recording permission, the helper and the delay fixtures"]
fn a_capture_of_an_editor_window_follows_it_as_it_moves() {
    let _serial = serial();
    let mut chain = local_editor();
    let window = u32::try_from(chain.editor_window(0).unwrap().unwrap()).unwrap();
    let frames = Frames::default();
    let deadline = Instant::now() + HANG;
    let _capture = loop {
        match Capture::start_window(
            window,
            &CaptureOptions::default(),
            frames.keep(),
            |reason| panic!("the capture stopped: {reason}"),
        ) {
            Ok(capture) => break capture,
            Err(CaptureError::NoWindow) if Instant::now() < deadline => {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "retries until the deadline while the window appears; nothing signals it"
                )]
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("the capture did not start: {error:?}"),
        }
    };
    let before = bounds(window);
    let [red, _] = paint_colors(window_display(before));
    let editor = |frame: &Frame| (120.0, frame.height() as f64 / frame.scale() - 60.0);
    paint(&mut chain);
    frames.until(
        |frame| {
            let (x, y) = editor(frame);
            red(pixel(frame, x, y))
        },
        "the editor's window is not in the frames",
    );
    // The window moves, then turns green where the editor is: the frames show it there only
    // when the capture followed it.
    chain.set_parameter_text(0, 17, "32").unwrap();
    chain.parameters(0).unwrap();
    wait(
        || {
            let now = bounds(window);
            now.origin.x > before.origin.x && now.origin.y > before.origin.y
        },
        "the editor window did not move",
    );
    let [_, green] = paint_colors(window_display(bounds(window)));
    paint(&mut chain);
    frames.until(
        |frame| {
            let (x, y) = editor(frame);
            green(pixel(frame, x, y))
        },
        "the capture did not follow the window it moved",
    );
}

#[test]
#[ignore = "needs screen recording permission"]
fn a_capture_of_no_window_is_refused() {
    let _serial = serial();
    assert!(matches!(
        Capture::start_window(u32::MAX, &CaptureOptions::default(), |_| {}, |_| {}),
        Err(CaptureError::NoWindow)
    ));
}
