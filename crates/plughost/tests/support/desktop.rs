//! The macOS desktop as editor tests see it: the helper's windows from the window server, the
//! frontmost application, and the delay fixture's editor variant acting as a user would.

use std::ptr::NonNull;
use std::time::{Duration, Instant};

use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use plughost::Chain;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const CFArray;
    pub(crate) fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> objc2_core_foundation::CGRect;
    fn CGEventCreate(source: *const std::ffi::c_void) -> *mut std::ffi::c_void;
    fn CGEventGetLocation(event: *mut std::ffi::c_void) -> objc2_core_foundation::CGPoint;
    fn CGEventCreateMouseEvent(
        source: *const std::ffi::c_void,
        kind: u32,
        location: objc2_core_foundation::CGPoint,
        button: u32,
    ) -> *mut std::ffi::c_void;
    fn CGEventPost(tap: u32, event: *mut std::ffi::c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: *mut std::ffi::c_void);
}

/// Core Services' `AEDesc`, which its header packs to two bytes.
#[repr(C, packed(2))]
struct AppleEvent {
    kind: u32,
    data: *mut std::ffi::c_void,
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn AECreateDesc(
        kind: u32,
        data: *const std::ffi::c_void,
        size: isize,
        result: *mut AppleEvent,
    ) -> i16;
    fn AECreateAppleEvent(
        class: u32,
        id: u32,
        target: *const AppleEvent,
        return_id: i16,
        transaction: i32,
        result: *mut AppleEvent,
    ) -> i16;
    fn AEPutAttributePtr(
        event: *mut AppleEvent,
        keyword: u32,
        kind: u32,
        data: *const std::ffi::c_void,
        size: isize,
    ) -> i16;
    fn AESendMessage(
        event: *const AppleEvent,
        reply: *mut AppleEvent,
        mode: i32,
        timeout: isize,
    ) -> i32;
    fn AEDisposeDesc(event: *mut AppleEvent) -> i16;
}

/// Asks the process `pid` to quit, as the Dock does or, with `reason`, as the system does when the
/// user logs out (`rlgo`) or shuts down (`shut`).
pub(crate) fn quit(pid: u32, reason: Option<&[u8; 4]>) {
    const NO_REPLY: i32 = 1;
    const DEFAULT_TIMEOUT: isize = -1;
    const AUTOMATIC_RETURN_ID: i16 = -1;
    let code = |code: &[u8; 4]| u32::from_be_bytes(*code);
    let empty = || AppleEvent {
        kind: code(b"null"),
        data: std::ptr::null_mut(),
    };
    let (mut target, mut event, mut reply) = (empty(), empty(), empty());
    let pid = pid as i32;
    // SAFETY: each call reads data of the size given and writes a descriptor, which is disposed of
    // once; without a reply asked for, `reply` stays empty.
    unsafe {
        let data = (&raw const pid).cast();
        assert_eq!(AECreateDesc(code(b"kpid"), data, 4, &mut target), 0);
        let created = AECreateAppleEvent(
            code(b"aevt"),
            code(b"quit"),
            &target,
            AUTOMATIC_RETURN_ID,
            0,
            &mut event,
        );
        assert_eq!(created, 0);
        if let Some(reason) = reason.map(code) {
            let data = (&raw const reason).cast();
            let put = AEPutAttributePtr(&mut event, code(b"why?"), code(b"enum"), data, 4);
            assert_eq!(put, 0);
        }
        assert_eq!(
            AESendMessage(&event, &mut reply, NO_REPLY, DEFAULT_TIMEOUT),
            0
        );
        AEDisposeDesc(&mut event);
        AEDisposeDesc(&mut target);
    }
}

/// Where the machine's cursor is, in the window server's global points.
pub(crate) fn cursor() -> (f64, f64) {
    // SAFETY: an event made from no source is released once read.
    unsafe {
        let event = CGEventCreate(std::ptr::null());
        let point = CGEventGetLocation(event);
        CFRelease(event);
        (point.x, point.y)
    }
}

/// Moves the machine's cursor to `(x, y)` global points as its mouse would, through the HID
/// level, and waits until it is there. Posting there needs accessibility access.
pub(crate) fn move_machine_cursor(x: f64, y: f64) {
    const MOUSE_MOVED: u32 = 5;
    const HID_EVENT_TAP: u32 = 0;
    let deadline = Instant::now() + HANG;
    while cursor() != (x, y) {
        assert!(
            Instant::now() < deadline,
            "the machine's cursor did not move: the tests need accessibility access"
        );
        // Posted again at each look: a hand on the mouse may move the cursor on before one.
        // SAFETY: the event is released once posted.
        unsafe {
            let event = CGEventCreateMouseEvent(
                std::ptr::null(),
                MOUSE_MOVED,
                objc2_core_foundation::CGPoint::new(x, y),
                0,
            );
            CGEventPost(HID_EVENT_TAP, event);
            CFRelease(event);
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls until the deadline; nothing signals the change"
        )]
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The display remote editor tests use: `PLUGHOST_TEST_DISPLAY`, a virtual display's identifier
/// for instance, or the main display.
pub(crate) fn test_display() -> u32 {
    std::env::var("PLUGHOST_TEST_DISPLAY")
        .ok()
        .and_then(|display| display.parse().ok())
        // SAFETY: CGMainDisplayID takes no argument.
        .unwrap_or_else(|| unsafe { CGMainDisplayID() })
}

/// The display's top-left corner in the window server's global points.
pub(crate) fn display_origin(display: u32) -> (f64, f64) {
    // SAFETY: CGDisplayBounds takes a display ID by value.
    let bounds = unsafe { CGDisplayBounds(display) };
    (bounds.origin.x, bounds.origin.y)
}

/// The display's size in points.
pub(crate) fn display_size(display: u32) -> (f64, f64) {
    // SAFETY: CGDisplayBounds takes a display ID by value.
    let bounds = unsafe { CGDisplayBounds(display) };
    (bounds.size.width, bounds.size.height)
}

type Info = CFDictionary<CFString, CFType>;

/// A window of the helper: its number, place, size and whether it is on screen.
#[derive(Debug, PartialEq)]
pub(crate) struct Window {
    pub number: f64,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub on_screen: bool,
}

fn number(info: &Info, key: &'static str) -> Option<f64> {
    info.get(&CFString::from_static_str(key))?
        .downcast::<CFNumber>()
        .ok()?
        .as_f64()
}

/// The windows the window server lists for process `pid`, including hidden ones.
pub(crate) fn windows(pid: u32) -> Vec<Window> {
    // kCGWindowListOptionAll, relative to no window.
    // SAFETY: the window list is a new array the caller owns, released below.
    let Some(list) = NonNull::new(unsafe { CGWindowListCopyWindowInfo(0, 0) }.cast_mut()) else {
        return Vec::new();
    };
    // SAFETY: the copy returns +1 an array of window information dictionaries.
    let list: CFRetained<CFArray<Info>> = unsafe { CFRetained::from_raw(list.cast()) };
    (0..list.len())
        .filter_map(|index| list.get(index))
        .filter(|info| number(info, "kCGWindowOwnerPID") == Some(f64::from(pid)))
        .filter_map(|info| {
            let bounds = info
                .get(&CFString::from_static_str("kCGWindowBounds"))?
                .downcast::<CFDictionary>()
                .ok()?;
            // SAFETY: window bounds map CFString keys to CFNumbers.
            let bounds: CFRetained<Info> = unsafe { CFRetained::cast_unchecked(bounds) };
            Some(Window {
                number: number(&info, "kCGWindowNumber")?,
                x: number(&bounds, "X")?,
                y: number(&bounds, "Y")?,
                width: number(&bounds, "Width")?,
                height: number(&bounds, "Height")?,
                on_screen: info
                    .get(&CFString::from_static_str("kCGWindowIsOnscreen"))
                    .and_then(|value| value.downcast::<CFBoolean>().ok())
                    .is_some_and(|value| value.as_bool()),
            })
        })
        .collect()
}

/// The processes of the windows on screen, front to back, keeping those of `pids` only.
pub(crate) fn on_screen_owners(pids: &[u32]) -> Vec<u32> {
    on_screen()
        .into_iter()
        .map(|(pid, _)| pid)
        .filter(|pid| pids.contains(pid))
        .collect()
}

/// The numbers of the windows of `pid` on screen, front to back.
pub(crate) fn on_screen_numbers(pid: u32) -> Vec<f64> {
    on_screen()
        .into_iter()
        .filter(|(owner, _)| *owner == pid)
        .map(|(_, number)| number)
        .collect()
}

/// The owner and number of each window on screen, front to back.
fn on_screen() -> Vec<(u32, f64)> {
    // kCGWindowListOptionOnScreenOnly, relative to no window: front to back.
    // SAFETY: the window list is a new array the caller owns, released below.
    let Some(list) = NonNull::new(unsafe { CGWindowListCopyWindowInfo(1, 0) }.cast_mut()) else {
        return Vec::new();
    };
    // SAFETY: the copy returns +1 an array of window information dictionaries.
    let list: CFRetained<CFArray<Info>> = unsafe { CFRetained::from_raw(list.cast()) };
    (0..list.len())
        .filter_map(|index| list.get(index))
        .filter_map(|info| {
            let pid = number(&info, "kCGWindowOwnerPID")?;
            Some((pid as u32, number(&info, "kCGWindowNumber")?))
        })
        .collect()
}

/// The bound on a wait for something that is to happen: only a hang reaches it.
pub(crate) const HANG: Duration = Duration::from_secs(60);

/// Waits until `check` holds, with the chain's editor state polled so the helper serves requests.
pub(crate) fn wait(chain: &mut Chain, mut check: impl FnMut(&mut Chain) -> bool, what: &str) {
    let deadline = Instant::now() + HANG;
    while !check(chain) {
        let pid = chain.helper_monitor().process_id();
        assert!(
            Instant::now() < deadline,
            "{what}; windows {:?}",
            windows(pid)
        );
        #[expect(
            clippy::disallowed_methods,
            reason = "polls until the deadline; nothing signals the change"
        )]
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Has the delay fixture's editor variant act as a user would: 1 hides the helper, 2 shows it
/// again, 3 closes the editor's window, 4 activates the helper as a click in a JUCE editor does,
/// 5 opens a popup 250 points right of and 100 below the editor's top-left corner, 6 runs a
/// dialog for eight seconds, 7 paints the window red, then green. Reading the parameters
/// delivers the edit to an active plugin that gets no blocks.
pub(crate) fn act(chain: &mut Chain, action: u8) {
    const EDITOR_WINDOW: u64 = 17;
    chain
        .set_parameter_text(0, EDITOR_WINDOW, &action.to_string())
        .unwrap();
    chain.parameters(0).unwrap();
}

/// The editor variant's parameter value, plain.
pub(crate) fn value(chain: &mut Chain, id: u64) -> f64 {
    let (_, value) = chain
        .parameters(0)
        .unwrap()
        .into_iter()
        .find(|(info, _)| info.id == id)
        .unwrap();
    chain.parameter_to_plain(0, id, value.unwrap()).unwrap()
}

/// What Launch Services answers to `arguments`.
fn lsappinfo(arguments: &[&str]) -> String {
    let output = std::process::Command::new("lsappinfo")
        .args(arguments)
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// The bundle identifier of the process `pid` and whether it is a regular application, with an icon
/// in the Dock, as Launch Services has them.
pub(crate) fn application(pid: u32) -> (String, bool) {
    let info = lsappinfo(&["info", &pid.to_string()]);
    let (_, identifier) = info.split_once("bundleID=\"").unwrap();
    let (identifier, _) = identifier.split_once('"').unwrap();
    (identifier.to_owned(), info.contains("type=\"Foreground\""))
}

/// How often the front application changed, as Launch Services counts it.
pub(crate) fn front_changes() -> u64 {
    let info = lsappinfo(&["metainfo"]);
    let (_, count) = info.split_once("frontApplicationSeed=").unwrap();
    let digits = count.find(|c: char| !c.is_ascii_digit());
    count[..digits.unwrap_or(count.len())].parse().unwrap()
}

/// Checks that nothing the caller did since [`front_changes`] was `before` changed the front
/// application, not even for a moment. Another helper activates itself now: Launch Services makes
/// that change after every one asked for earlier, so it has to be the first.
pub(crate) fn front_kept_since(before: u64, what: &str) {
    const ACTIVATE: u8 = 4;
    let front = frontmost();
    let editor = super::delay_variant(plughost::PluginFormat::Clap, "editor");
    let mut other = super::spawn(&[editor]);
    let pid = other.helper_monitor().process_id();
    other.open_editor_without_focus(0).unwrap();
    act(&mut other, ACTIVATE);
    wait(
        &mut other,
        |_| frontmost() == Some(pid as i32),
        "the other helper did not come to the front",
    );
    assert_eq!(front_changes(), before + 1, "{what}");
    // The next check begins with the application that was in front.
    other.close_editor(0).unwrap();
    wait(
        &mut other,
        |_| frontmost() == front,
        "the application in front before did not come back",
    );
}

/// The frontmost application's process, as Launch Services has it now. `NSWorkspace` follows
/// it through notifications on the main run loop, which a test's thread does not run, so it
/// keeps telling the application that was in front first.
pub(crate) fn frontmost() -> Option<i32> {
    let front = lsappinfo(&["front"]);
    let info = lsappinfo(&["info", "-only", "pid", &front]);
    if let Some(pid) = info.strip_prefix("\"pid\"=") {
        return pid.parse().ok();
    }
    // macOS 27 ignores `-only` and prints every field, the process as `pid = <pid>`.
    info.lines()
        .find_map(|line| line.trim_start().strip_prefix("pid = "))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}
