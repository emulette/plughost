//! What a remote session is told without asking. A timer in the run loop's common modes, which
//! also fire inside dialogs', menus' and panels' loops, compares the shown editor's windows, the
//! nesting depth and the region's display with what it last told, and tells the menus whose
//! windows showed. The host records its remote
//! editors after each request and tick, and the editors that went are told closed; the windows are
//! then compared only if something the process itself can tell of them changed, since listing them
//! front to back asks the window server.

use std::cell::{OnceCell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSWindow, NSWindowStyleMask};
use objc2_core_foundation::{
    CFAbsoluteTimeGetCurrent, CFRetained, CFRunLoop, CFRunLoopTimer, kCFRunLoopCommonModes,
};
use objc2_foundation::{NSArray, NSPoint, NSRect};
use plughost_core::remote::{
    EDITOR_INSET, EditorId, Notice, Point, Rect, Region, Window, WindowKind,
};

use super::session;
use crate::editor;

/// How often the timer looks.
const INTERVAL: f64 = 0.05;
/// How far each window moved into the region over the editor sits from the one before, so their
/// title bars stay in reach.
const CASCADE: f64 = 24.0;

/// The shown remote editor.
pub(crate) struct Shown {
    pub id: EditorId,
    pub window: Retained<NSWindow>,
    pub region: Region,
}

#[derive(Default)]
struct Watch {
    /// The open remote editors and their slots.
    editors: Vec<(EditorId, usize)>,
    shown: Option<Shown>,
    /// The other editors' windows, which are not the shown editor's.
    others: Vec<Retained<NSWindow>>,
    told_windows: Option<(EditorId, Vec<Window>)>,
    told_depth: Option<u32>,
    told_lost: bool,
    /// Windows already moved into the region, which are not moved again.
    placed: Vec<u64>,
    /// Windows already brought to the front once they opened.
    fronted: Vec<u64>,
    /// What the last comparison of the shown editor's windows began from.
    seen: Option<Seen>,
    /// The next tick or request compares the windows even if `seen` still holds: the window server
    /// may not list yet what the process already says of them, or their order alone changed.
    unsettled: bool,
}

/// All that what the session is told of the shown editor's windows depends on, but for their
/// order, as the process has it without asking the window server.
#[derive(PartialEq)]
struct Seen {
    id: EditorId,
    region: Region,
    /// Where the region's corner is on AppKit's screen, and its display around it: neither while
    /// the display is gone.
    origin: Option<NSPoint>,
    display: Option<Rect>,
    /// The numbers of the other editors' windows.
    others: Vec<isize>,
    windows: Vec<SeenWindow>,
}

#[derive(PartialEq)]
struct SeenWindow {
    number: isize,
    visible: bool,
    frame: NSRect,
    level: isize,
    style: NSWindowStyleMask,
}

impl Seen {
    fn new(shown: &Shown, others: &[Retained<NSWindow>], windows: &NSArray<NSWindow>) -> Seen {
        Seen {
            id: shown.id,
            region: shown.region,
            origin: editor::screen_point(&shown.region, Point::new(0.0, 0.0)),
            display: editor::display_in_region(&shown.region),
            others: others.iter().map(|window| window.windowNumber()).collect(),
            windows: windows
                .iter()
                .map(|window| SeenWindow {
                    number: window.windowNumber(),
                    visible: window.isVisible(),
                    frame: window.frame(),
                    level: window.level(),
                    style: window.styleMask(),
                })
                .collect(),
        }
    }

    /// How many windows the window server lists once it shows what the process says is visible.
    fn visible(&self) -> usize {
        self.windows
            .iter()
            .filter(|window| window.visible && !self.others.contains(&window.number))
            .count()
    }
}

thread_local! {
    static WATCH: RefCell<Watch> = RefCell::default();
    static TIMER: OnceCell<CFRetained<CFRunLoopTimer>> = const { OnceCell::new() };
}

static START: OnceLock<Instant> = OnceLock::new();
/// When the timer last fired, in milliseconds from `START`.
static FIRED: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Whether the main run loop ran the timer within `within`: the main thread is in a loop that
/// runs, its own or a nested one, rather than held up outside any.
pub(crate) fn running_within(within: Duration) -> bool {
    let fired = FIRED.load(Ordering::Relaxed);
    fired != 0 && now().saturating_sub(fired) <= within.as_millis() as u64
}

extern "C-unwind" fn fired(_timer: *mut CFRunLoopTimer, _info: *mut std::ffi::c_void) {
    FIRED.store(now().max(1), Ordering::Relaxed);
    check();
}

fn start_timer() {
    TIMER.with(|timer| {
        timer.get_or_init(|| {
            // SAFETY: the callout matches the timer's signature and takes no context.
            let created = unsafe {
                CFRunLoopTimer::new(
                    None,
                    CFAbsoluteTimeGetCurrent() + INTERVAL,
                    INTERVAL,
                    0,
                    0,
                    Some(fired),
                    std::ptr::null_mut(),
                )
            }
            .expect("Core Foundation could not create a run loop timer");
            if let Some(main) = CFRunLoop::main() {
                // SAFETY: the run loop mode is a constant CoreFoundation defines.
                main.add_timer(Some(&created), unsafe { kCFRunLoopCommonModes });
            }
            created
        });
    });
}

/// Records the open remote editors, the shown one and the other editors' windows, and tells
/// the session of the editors that closed since.
pub(crate) fn update(
    editors: Vec<(EditorId, usize)>,
    shown: Option<Shown>,
    others: Vec<Retained<NSWindow>>,
) {
    start_timer();
    let closed: Vec<usize> = WATCH.with_borrow_mut(|watch| {
        let closed = watch
            .editors
            .iter()
            .filter(|(id, _)| !editors.iter().any(|(open, _)| open == id))
            .map(|&(id, slot)| {
                session::notify(Notice::editor_closed(id, slot));
                slot
            })
            .collect();
        watch.editors = editors;
        watch.shown = shown;
        watch.others = others;
        closed
    });
    for slot in closed {
        super::panel::give_up(Some(slot));
    }
    if changed() {
        check();
    }
}

/// Has the next tick or request compare the windows: the helper changed their order, which the
/// process cannot tell without asking the window server.
pub(crate) fn reordered() {
    WATCH.with_borrow_mut(|watch| watch.unsettled = true);
}

/// Whether a tick or a request has something to compare: anything but the windows' order changed
/// since the last comparison, or that one was not the last word. An order that the plugin alone
/// changes waits for the timer.
fn changed() -> bool {
    let Some(windows) = application_windows() else {
        return true;
    };
    keep_shown(&windows);
    if super::menu::tracking() {
        return true;
    }
    let depth = crate::events::nested_depth();
    WATCH.with_borrow(|watch| {
        let Some(shown) = &watch.shown else {
            return true;
        };
        watch.unsettled
            || watch.told_depth != Some(depth)
            || watch.seen.as_ref() != Some(&Seen::new(shown, &watch.others, &windows))
    })
}

/// The shown remote editor as input sees it.
pub(crate) struct Target {
    pub id: EditorId,
    pub window: Retained<NSWindow>,
    pub region: Region,
    /// The other editors' windows, which take no input for this one.
    pub others: Vec<Retained<NSWindow>>,
}

/// The slot of the shown remote editor, if one is.
pub(crate) fn shown_slot() -> Option<usize> {
    WATCH.with_borrow(|watch| {
        let shown = watch.shown.as_ref()?;
        watch
            .editors
            .iter()
            .find(|(id, _)| *id == shown.id)
            .map(|(_, slot)| *slot)
    })
}

/// The shown remote editor, if one is.
pub(crate) fn shown() -> Option<Target> {
    WATCH.with_borrow(|watch| {
        watch.shown.as_ref().map(|shown| Target {
            id: shown.id,
            window: shown.window.clone(),
            region: shown.region,
            others: watch.others.clone(),
        })
    })
}

/// Tells a new session the current state.
pub(crate) fn tell_all() {
    WATCH.with_borrow_mut(|watch| {
        watch.told_windows = None;
        watch.told_depth = None;
        watch.told_lost = false;
    });
    super::cursor::tell_all();
    super::menu::tell_all();
    super::panel::tell_all();
    check();
}

fn check() {
    let windows = application_windows();
    if let Some(windows) = &windows {
        keep_shown(windows);
    }
    super::menu::expire();
    let depth = crate::events::nested_depth();
    WATCH.with_borrow_mut(|watch| {
        if let Some(shown) = &watch.shown {
            let lost = !editor::region_fits(&shown.region);
            if lost && !watch.told_lost {
                session::notify(Notice::DisplayLost);
            }
            watch.told_lost = lost;
            let seen = windows
                .as_ref()
                .map(|windows| Seen::new(shown, &watch.others, windows));
            let mut windows =
                editor::remote_window_list(&shown.window, &shown.region, &watch.others);
            let placed = place_strays(&windows, &shown.region, &mut watch.placed);
            let arranged = front_new(&windows, &mut watch.fronted) || placed;
            watch.unsettled = arranged
                || seen
                    .as_ref()
                    .is_none_or(|seen| seen.visible() != windows.len());
            watch.seen = seen;
            if arranged {
                windows = editor::remote_window_list(&shown.window, &shown.region, &watch.others);
            }
            super::menu::tell_opened(&windows);
            if watch.told_windows.as_ref() != Some(&(shown.id, windows.clone())) {
                session::notify(Notice::windows(shown.id, windows.clone()));
                watch.told_windows = Some((shown.id, windows));
            }
        } else {
            super::menu::tell_opened(&[]);
        }
        if watch.told_depth != Some(depth) {
            session::notify(Notice::nested(depth));
            watch.told_depth = Some(depth);
        }
    });
}

/// The helper's windows, shown or not.
fn application_windows() -> Option<Retained<NSArray<NSWindow>>> {
    MainThreadMarker::new().map(|mtm| NSApplication::sharedApplication(mtm).windows())
}

/// Has the helper's windows that hide while their application is inactive, as a utility panel
/// does (iZotope's preset browser), show: the helper never activates, so the window server would
/// keep them hidden while AppKit reports them visible.
fn keep_shown(windows: &NSArray<NSWindow>) {
    for window in windows {
        if window.hidesOnDeactivate() {
            window.setHidesOnDeactivate(false);
        }
    }
}

/// Brings the dialogs and popups a plugin opened to the front once, back to front so they keep
/// their order: a plugin's window the helper does not activate for may open behind the editor,
/// and nothing on the machine raises it. Returns whether one was brought.
fn front_new(windows: &[Window], fronted: &mut Vec<u64>) -> bool {
    fronted.retain(|id| windows.iter().any(|window| window.id == *id));
    let mut brought = false;
    for window in windows.iter().rev() {
        if matches!(window.kind, WindowKind::Dialog | WindowKind::Popup)
            && !fronted.contains(&window.id)
        {
            editor::order_front(window.id);
            fronted.push(window.id);
            brought = true;
        }
    }
    brought
}

/// Where a window moved into the region goes: beside the editor where it fits, to its right, then
/// below it, else over the editor, each window moved before pushing it one step further down and
/// to the right.
fn spot(editor: &Rect, window: &Window, region: &Region, before: usize) -> Point {
    let step = CASCADE * before as f64;
    let fits = |x: f64, y: f64| {
        x + step + window.frame.width <= region.rect.width
            && y + step + window.frame.height <= region.rect.height
    };
    let right = (editor.x + editor.width + EDITOR_INSET, editor.y);
    let below = (editor.x, editor.y + editor.height + EDITOR_INSET);
    let (x, y) = [right, below]
        .into_iter()
        .find(|&(x, y)| fits(x, y))
        .unwrap_or((editor.x + CASCADE, editor.y + CASCADE));
    Point::new(x + step, y + step)
}

/// Moves dialogs and popups that opened on another display than the region's, such as an alert
/// centered on the main display, into the region beside the editor (see [`spot`]): the
/// application reads only the region. Menus stay where AppKit puts them, and a window is moved
/// once. Returns whether one moved.
fn place_strays(windows: &[Window], region: &Region, placed: &mut Vec<u64>) -> bool {
    let Some(display) = editor::display_in_region(region) else {
        return false;
    };
    let Some(editor) = windows
        .iter()
        .find(|window| window.kind == WindowKind::Editor)
        .map(|window| window.frame)
    else {
        return false;
    };
    placed.retain(|id| windows.iter().any(|window| window.id == *id));
    let mut moved = false;
    for window in windows {
        let center = Rect::new(
            window.frame.x + window.frame.width / 2.0,
            window.frame.y + window.frame.height / 2.0,
            0.0,
            0.0,
        );
        if matches!(window.kind, WindowKind::Dialog | WindowKind::Popup)
            && !display.contains(&center)
            && !placed.contains(&window.id)
        {
            editor::move_in_region(
                window.id,
                region,
                spot(&editor, window, region, placed.len()),
            );
            placed.push(window.id);
            moved = true;
        }
    }
    moved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dialog(width: f64, height: f64) -> Window {
        Window::new(
            2,
            WindowKind::Dialog,
            Rect::new(0.0, 0.0, width, height),
            true,
            true,
        )
    }

    #[test]
    fn a_moved_window_goes_beside_the_editor_where_it_fits_else_over_it() {
        let region = Region::new(1, Rect::new(0.0, 0.0, 1000.0, 800.0));
        let editor = Rect::new(20.0, 20.0, 400.0, 300.0);
        let right = Point::new(420.0 + EDITOR_INSET, 20.0);
        assert_eq!(spot(&editor, &dialog(300.0, 200.0), &region, 0), right);
        // Each window moved before pushes the next one step down and to the right.
        assert_eq!(
            spot(&editor, &dialog(300.0, 200.0), &region, 2),
            Point::new(right.x + 2.0 * CASCADE, right.y + 2.0 * CASCADE)
        );
        let below = Point::new(20.0, 320.0 + EDITOR_INSET);
        assert_eq!(spot(&editor, &dialog(700.0, 200.0), &region, 0), below);
        let over = Point::new(20.0 + CASCADE, 20.0 + CASCADE);
        assert_eq!(spot(&editor, &dialog(900.0, 700.0), &region, 0), over);
    }
}
