//! Editor windows: a top-level window of the helper per open editor. They are not embedded in the
//! application's windows.

#[cfg(target_os = "macos")]
mod platform {
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSWindow, NSWindowAnimationBehavior,
        NSWindowNumberListOptions, NSWindowStyleMask, NSWindowWillCloseNotification,
    };
    use objc2_foundation::{
        NSNotification, NSNotificationCenter, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
    };
    use plughost_core::remote::{EDITOR_INSET, EditorId, Point, Rect, Region, Window, WindowKind};
    use plughost_core::{Failure, FailureKind};
    use plughost_formats::{EditorView, HostedPlugin, ResizeRequest};

    use crate::errors::{EXTENSION_EDITOR, FLOATING_REMOTE, NO_DISPLAY, NOT_MAIN_THREAD};
    use crate::regular::OpenEditor;

    /// AppKit's level for menus (`NSPopUpMenuWindowLevel`).
    const MENU_LEVEL: isize = 101;
    /// AppKit's level for floating windows (`NSFloatingWindowLevel`), over every application's
    /// normal windows.
    const FLOATING_LEVEL: isize = 3;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGDisplayBounds(display: u32) -> NSRect;
        fn CGMainDisplayID() -> u32;
        fn CGGetActiveDisplayList(capacity: u32, displays: *mut u32, count: *mut u32) -> i32;
        fn CGSessionCopyCurrentDictionary() -> *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
    }

    /// Whether the process has a window server session, as one outside a login session (started
    /// over SSH or as a daemon) has not, with a display to show a window on.
    fn has_display() -> bool {
        // SAFETY: the dictionary returned, when there is one, is this caller's to release.
        let session = unsafe { CGSessionCopyCurrentDictionary() };
        if session.is_null() {
            return false;
        }
        // SAFETY: `session` is the non-null dictionary the copy call gave this function, released
        // once.
        unsafe { CFRelease(session) };
        let mut count = 0;
        // SAFETY: with no room for displays, the call only counts them.
        let error = unsafe { CGGetActiveDisplayList(0, std::ptr::null_mut(), &mut count) };
        error == 0 && count > 0
    }

    /// The height of the main display, against whose top Core Graphics measures global points
    /// down and AppKit's screen points are measured up from the bottom.
    pub(crate) fn main_height() -> f64 {
        // SAFETY: CGDisplayBounds takes a display ID by value, here the main display's.
        unsafe { CGDisplayBounds(CGMainDisplayID()) }.size.height
    }

    /// Whether `region` lies within its display, which exists.
    pub(crate) fn region_fits(region: &Region) -> bool {
        // SAFETY: CGDisplayBounds takes a display ID by value; an unknown one gives an empty
        // rectangle.
        let bounds = unsafe { CGDisplayBounds(region.display) };
        bounds.size.width > 0.0
            && Rect::new(0.0, 0.0, bounds.size.width, bounds.size.height).contains(&region.rect)
    }

    /// The region's top-left corner in Core Graphics global points, or `None` when no display has
    /// its identifier.
    fn region_origin(region: &Region) -> Option<NSPoint> {
        // SAFETY: CGDisplayBounds takes a display ID by value; an unknown one gives an empty
        // rectangle.
        let bounds = unsafe { CGDisplayBounds(region.display) };
        (bounds.size.width > 0.0).then(|| {
            NSPoint::new(
                bounds.origin.x + region.rect.x,
                bounds.origin.y + region.rect.y,
            )
        })
    }

    /// The AppKit screen point where a remote editor's window has its top-left corner.
    fn editor_top_left(region: &Region) -> Option<NSPoint> {
        let origin = region_origin(region)?;
        Some(NSPoint::new(
            origin.x + EDITOR_INSET,
            main_height() - (origin.y + EDITOR_INSET),
        ))
    }

    /// Gives the window's content `size`; a remote editor's window keeps its top-left corner
    /// where its region puts it.
    fn set_content_size(window: &NSWindow, size: NSSize, region: Option<Region>) {
        window.setContentSize(size);
        if let Some(top_left) = region.as_ref().and_then(editor_top_left) {
            window.setFrameTopLeftPoint(top_left);
        }
    }

    /// The AppKit screen point at `at` in `region`, or `None` when no display has its identifier.
    pub(crate) fn screen_point(region: &Region, at: Point) -> Option<NSPoint> {
        let origin = region_origin(region)?;
        Some(NSPoint::new(
            origin.x + at.x,
            main_height() - (origin.y + at.y),
        ))
    }

    /// The helper's windows on screen, front to back, but for the other editors' windows in
    /// `others`.
    pub(crate) fn front_to_back(others: &[Retained<NSWindow>]) -> Vec<Retained<NSWindow>> {
        let Some(mtm) = MainThreadMarker::new() else {
            return Vec::new();
        };
        let app = NSApplication::sharedApplication(mtm);
        NSWindow::windowNumbersWithOptions(NSWindowNumberListOptions(0), mtm)
            .map(|numbers| numbers.to_vec())
            .unwrap_or_default()
            .iter()
            .filter_map(|number| app.windowWithWindowNumber(number.integerValue()))
            .filter(|window| window.isVisible() && !others.iter().any(|other| other == window))
            .collect()
    }

    /// The helper's windows on screen while the remote editor in `editor` is shown in
    /// `region`, front to back, but for the other editors' windows in `others`: the editor's and
    /// those its plugin opened.
    pub(crate) fn remote_window_list(
        editor: &NSWindow,
        region: &Region,
        others: &[Retained<NSWindow>],
    ) -> Vec<Window> {
        let Some(origin) = region_origin(region) else {
            return Vec::new();
        };
        let height = main_height();
        let bounds = Rect::new(0.0, 0.0, region.rect.width, region.rect.height);
        front_to_back(others)
            .into_iter()
            .map(|window| {
                let frame = window.frame();
                let frame = Rect::new(
                    frame.origin.x - origin.x,
                    height - (frame.origin.y + frame.size.height) - origin.y,
                    frame.size.width,
                    frame.size.height,
                );
                let kind = if &*window == editor {
                    WindowKind::Editor
                } else if window.level() >= MENU_LEVEL {
                    WindowKind::Menu
                } else if window.styleMask().contains(NSWindowStyleMask::Titled) {
                    WindowKind::Dialog
                } else {
                    WindowKind::Popup
                };
                Window::new(
                    window.windowNumber() as u64,
                    kind,
                    frame,
                    !bounds.contains(&frame),
                    window.styleMask().contains(NSWindowStyleMask::Closable),
                )
            })
            .collect()
    }

    /// The region's display, in points from the region's top-left corner, or `None` when no
    /// display has its identifier.
    pub(crate) fn display_in_region(region: &Region) -> Option<Rect> {
        // SAFETY: CGDisplayBounds takes a display ID by value; an unknown one gives an empty
        // rectangle.
        let bounds = unsafe { CGDisplayBounds(region.display) };
        (bounds.size.width > 0.0).then(|| {
            Rect::new(
                -region.rect.x,
                -region.rect.y,
                bounds.size.width,
                bounds.size.height,
            )
        })
    }

    /// The helper's window numbered `id`, if it has one.
    fn numbered(id: u64) -> Option<Retained<NSWindow>> {
        let mtm = MainThreadMarker::new()?;
        NSApplication::sharedApplication(mtm).windowWithWindowNumber(id as isize)
    }

    /// The window numbered `id` that the plugin of the remote editor in `editor` opened on
    /// screen: not that editor's own, not a menu's, not one of the other editors' in `others`.
    pub(crate) fn plugin_window(
        id: u64,
        editor: &NSWindow,
        others: &[Retained<NSWindow>],
    ) -> Option<Retained<NSWindow>> {
        front_to_back(others).into_iter().find(|window| {
            window.windowNumber() as u64 == id && &**window != editor && window.level() < MENU_LEVEL
        })
    }

    /// The numbers of the helper's menu windows on screen, front to back.
    pub(crate) fn menu_windows() -> Vec<u64> {
        front_to_back(&[])
            .iter()
            .filter(|window| window.level() >= MENU_LEVEL)
            .map(|window| window.windowNumber() as u64)
            .collect()
    }

    /// Moves the helper's window numbered `id` so its top-left corner is at `at` in `region`, as
    /// near as the window stays on the region's display: a window off it would show on another
    /// display, such as another session's.
    pub(crate) fn move_in_region(id: u64, region: &Region, at: Point) {
        let Some(window) = numbered(id) else {
            return;
        };
        let Some(display) = display_in_region(region) else {
            return;
        };
        let size = window.frame().size;
        let at = on_display(&display, at, size.width, size.height);
        if let Some(top_left) = screen_point(region, at) {
            window.setFrameTopLeftPoint(top_left);
        }
    }

    /// The top-left corner nearest `at` for a window of `width` and `height` to lie on `display`;
    /// a window larger than the display keeps its top-left corner on it.
    fn on_display(display: &Rect, at: Point, width: f64, height: f64) -> Point {
        let within =
            |at: f64, start: f64, room: f64, size: f64| at.min(start + room - size).max(start);
        Point::new(
            within(at.x, display.x, display.width, width),
            within(at.y, display.y, display.height, height),
        )
    }

    /// Raises the helper's windows below the floating level to it, over other applications'
    /// windows: editors and the windows their plugins opened. Menus, modal panels and the
    /// plugins' own floating windows keep their higher levels.
    pub(crate) fn keep_in_front() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        for window in NSApplication::sharedApplication(mtm).windows() {
            if window.level() < FLOATING_LEVEL {
                window.setLevel(FLOATING_LEVEL);
            }
        }
    }

    /// Brings the helper's window numbered `id` to the front without activating the helper.
    pub(crate) fn order_front(id: u64) {
        if let Some(window) = numbered(id) {
            window.orderFrontRegardless();
        }
    }

    /// Brings `window` to the front without activating the helper, as a click on a window of an
    /// active application does: not a menu's, and not while a loop nested in the helper's own (a
    /// modal dialog's, a menu's, a panel's) takes the input, whose window stays in front.
    pub(crate) fn raise(window: &Retained<NSWindow>) {
        if window.level() >= MENU_LEVEL || crate::events::nested_depth() > 0 {
            return;
        }
        if front_to_back(&[])
            .iter()
            .find(|front| front.level() < MENU_LEVEL)
            .is_some_and(|front| front != window)
        {
            window.orderFrontRegardless();
        }
    }

    /// A remote editor: which one it is, and the region its window is in, which the window's
    /// resizes follow when the region moves.
    struct Remote {
        id: EditorId,
        region: Rc<Cell<Region>>,
    }

    pub(crate) struct EditorWindow {
        window: Retained<NSWindow>,
        /// The editor size as last set by the plugin or accepted after a user resize.
        size: Rc<Cell<(u32, u32)>>,
        /// The plugin draws in its own window; this one stays hidden.
        floating: bool,
        /// Hidden at the plugin's request, not closed.
        hidden: bool,
        /// The window is closing: the user closed it. Hidden or minimized windows are not.
        closed: Rc<Cell<bool>>,
        /// Sets `closed` when the window closes.
        observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
        /// A remote editor's window, which never activates the helper.
        remote: Option<Remote>,
        /// A local editor that is open.
        open: Option<OpenEditor>,
    }

    fn content_size(width: u32, height: u32) -> NSSize {
        NSSize::new(f64::from(width), f64::from(height))
    }

    fn style(resizable: bool, remote: bool) -> NSWindowStyleMask {
        if remote {
            return NSWindowStyleMask::Borderless;
        }
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable;
        if resizable {
            style | NSWindowStyleMask::Resizable
        } else {
            style
        }
    }

    impl EditorWindow {
        /// Opens the editor in a new window, centered and in front; with `activate` the helper
        /// becomes the active application and the editor takes the keyboard.
        pub(crate) fn open(
            plugin: &mut dyn HostedPlugin,
            activate: bool,
        ) -> Result<EditorWindow, Failure> {
            if !has_display() {
                return Err(Failure::new(FailureKind::NoDisplay, NO_DISPLAY));
            }
            let mut editor = Self::new(plugin, None)?;
            editor.attach(plugin)?;
            editor.open = Some(OpenEditor::new(editor.window.mtm()));
            if !editor.floating {
                editor.window.center();
                editor.bring_to_front(activate);
            }
            Ok(editor)
        }

        /// Opens the editor as remote editor `id` in a borderless window [`EDITOR_INSET`] points
        /// in from the top-left corner of `region`, in front of the other windows there without
        /// activating the helper. An editor that draws only in its own window cannot be placed
        /// there and is closed again.
        pub(crate) fn open_remote(
            plugin: &mut dyn HostedPlugin,
            region: Region,
            id: EditorId,
        ) -> Result<EditorWindow, Failure> {
            let remote = Remote {
                id,
                region: Rc::new(Cell::new(region)),
            };
            let mut editor = Self::new(plugin, Some(remote))?;
            editor.attach(plugin)?;
            if editor.floating {
                plugin.close_editor();
                return Err(Failure::new(FailureKind::Unsupported, FLOATING_REMOTE));
            }
            editor.bring_to_front(false);
            Ok(editor)
        }

        /// The remote editor this window shows, if it is one.
        pub(crate) fn remote_id(&self) -> Option<EditorId> {
            self.remote.as_ref().map(|remote| remote.id)
        }

        /// The editor's size in points.
        pub(crate) fn size(&self) -> (u32, u32) {
            self.size.get()
        }

        /// Moves a remote editor's window into `region`.
        pub(crate) fn set_region(&mut self, region: Region) {
            let Some(remote) = &self.remote else {
                return;
            };
            remote.region.set(region);
            if let Some(top_left) = editor_top_left(&region) {
                self.window.setFrameTopLeftPoint(top_left);
            }
        }

        /// The window's `CGWindowID`, or `None` while the plugin draws in a window of its own.
        pub(crate) fn id(&self) -> Option<u64> {
            (!self.floating).then(|| self.window.windowNumber() as u64)
        }

        /// The window, for following a remote editor's windows from outside the host.
        pub(crate) fn native(&self) -> Retained<NSWindow> {
            self.window.clone()
        }

        fn new(
            plugin: &mut dyn HostedPlugin,
            remote: Option<Remote>,
        ) -> Result<EditorWindow, Failure> {
            let mtm = MainThreadMarker::new()
                .ok_or_else(|| Failure::new(FailureKind::Host, NOT_MAIN_THREAD))?;
            // SAFETY: a window made on the main thread from a fresh allocation.
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), content_size(400, 300)),
                    style(false, remote.is_some()),
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            // SAFETY: the window is kept in this value until it drops, so AppKit must not release
            // it.
            unsafe { window.setReleasedWhenClosed(false) };
            // Shown and hidden at once, so the window list and a remote session's capture never
            // hold a window growing in or shrinking out.
            window.setAnimationBehavior(NSWindowAnimationBehavior::None);
            window.setTitle(&NSString::from_str(&plugin.info().name));
            let closed = Rc::new(Cell::new(false));
            let flag = Rc::clone(&closed);
            let callback = RcBlock::new(move |_: NonNull<NSNotification>| flag.set(true));
            // SAFETY: the observation is limited to this window and removed when it is dropped;
            // the notification is posted on the main thread, which owns `closed`.
            let observer = unsafe {
                NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                    Some(NSWindowWillCloseNotification),
                    Some(&window),
                    None,
                    &callback,
                )
            };
            Ok(EditorWindow {
                window,
                size: Rc::new(Cell::new((0, 0))),
                floating: false,
                hidden: false,
                closed,
                observer,
                remote,
                open: None,
            })
        }

        /// Opens `plugin`'s editor in this window after [`EditorWindow::detach`]. The window
        /// keeps its place, order, and minimized or hidden state, and does not take focus; it
        /// shows again when a floating editor before hid it. A remote editor fails as
        /// [`EditorWindow::open_remote`] does. On failure the caller drops the window.
        pub(crate) fn reattach(&mut self, plugin: &mut dyn HostedPlugin) -> Result<(), Failure> {
            if self.remote.is_some() && plugin.editor_in_extension() {
                return Err(Failure::new(FailureKind::Unsupported, EXTENSION_EDITOR));
            }
            let was_floating = self.floating;
            self.attach(plugin)?;
            if self.remote.is_some() && self.floating {
                plugin.close_editor();
                return Err(Failure::new(FailureKind::Unsupported, FLOATING_REMOTE));
            }
            if self.hidden {
                plugin.set_editor_visible(false);
            } else if was_floating && !self.floating {
                self.window.orderFrontRegardless();
            }
            Ok(())
        }

        /// Closes the editor and keeps its window for the instance that replaces `plugin`.
        pub(crate) fn detach(&mut self, plugin: &mut dyn HostedPlugin) {
            plugin.close_editor();
        }

        fn attach(&mut self, plugin: &mut dyn HostedPlugin) -> Result<(), Failure> {
            let (frame_window, frame_size) = (self.window.clone(), Rc::clone(&self.size));
            let region = self.remote.as_ref().map(|remote| Rc::clone(&remote.region));
            let resize: ResizeRequest = Box::new(move |width, height| {
                let region = region.as_ref().map(|region| region.get());
                set_content_size(&frame_window, content_size(width, height), region);
                frame_size.set((width, height));
                true
            });
            let content = self
                .window
                .contentView()
                .ok_or_else(|| Failure::new(FailureKind::Host, NOT_MAIN_THREAD))?;
            // SAFETY: the content view belongs to the window, which outlives the editor: close(),
            // detach() and tick() detach the editor before the window goes away.
            let view =
                unsafe { plugin.open_editor(Retained::as_ptr(&content) as *mut c_void, resize) }
                    .map_err(|error| error.failure())?;
            let EditorView::Embedded { width, height } = view else {
                self.floating = true;
                self.window.orderOut(None);
                return Ok(());
            };
            self.floating = false;
            self.window
                .setStyleMask(style(plugin.editor_can_resize(), self.remote.is_some()));
            set_content_size(&self.window, content_size(width, height), self.region());
            self.size.set((width, height));
            Ok(())
        }

        /// Shows the editor and brings its window to the front, activating the helper with
        /// `activate`. A floating editor is asked to show its own window.
        pub(crate) fn show(&mut self, plugin: &mut dyn HostedPlugin, activate: bool) {
            if self.floating || self.hidden {
                plugin.set_editor_visible(true);
            }
            self.hidden = false;
            if !self.floating {
                self.bring_to_front(activate);
            }
        }

        /// Hides the editor without closing it.
        pub(crate) fn hide(&mut self, plugin: &mut dyn HostedPlugin) {
            if self.hidden {
                return;
            }
            self.hidden = true;
            plugin.set_editor_visible(false);
            if !self.floating {
                self.window.orderOut(None);
            }
        }

        /// The region a remote editor's window is in.
        pub(crate) fn region(&self) -> Option<Region> {
            self.remote.as_ref().map(|remote| remote.region.get())
        }

        /// Brings the window to the front. With `activate`, a local editor's also activates the
        /// helper and takes the keyboard; a remote editor's never does.
        fn bring_to_front(&self, activate: bool) {
            if self.remote.is_some() {
                self.window.orderFrontRegardless();
                return;
            }
            if !activate {
                crate::events::remember_front();
                self.window.orderFrontRegardless();
                return;
            }
            crate::events::activate();
            self.window.makeKeyAndOrderFront(None);
        }

        /// Follows the window: detaches the editor when the user closed it (returns false), and
        /// offers the editor the size the user dragged the window to.
        pub(crate) fn tick(&mut self, plugin: &mut dyn HostedPlugin) -> bool {
            if self.closed.get() {
                plugin.close_editor();
                return false;
            }
            // A floating editor sizes its own window; a hidden one is followed once shown again.
            if self.floating || self.hidden {
                return true;
            }
            if plugin.editor_can_resize() {
                self.follow(plugin);
            }
            true
        }

        /// Offers the editor the size its window has, when the editor has another, and gives the
        /// window the size the editor took.
        fn follow(&self, plugin: &mut dyn HostedPlugin) {
            let frame = self.window.contentRectForFrameRect(self.window.frame());
            let dragged = (frame.size.width as u32, frame.size.height as u32);
            if dragged != self.size.get() {
                // A refused size restores the last size the editor accepted.
                let accepted = plugin
                    .resize_editor(dragged.0, dragged.1)
                    .unwrap_or(self.size.get());
                if accepted != dragged {
                    set_content_size(
                        &self.window,
                        content_size(accepted.0, accepted.1),
                        self.region(),
                    );
                }
                self.size.set(accepted);
            }
        }

        /// Asks the editor to take `width` by `height` points, as a user dragging its window
        /// there would, and gives the window the size it took; `None` when it keeps its own
        /// size, as a hidden or floating editor and one that takes no host sizes do.
        pub(crate) fn resize(
            &mut self,
            plugin: &mut dyn HostedPlugin,
            width: u32,
            height: u32,
        ) -> Option<(u32, u32)> {
            if self.floating || self.hidden || !plugin.editor_can_resize() {
                return None;
            }
            let (width, height) = self.within_screen(width, height);
            let accepted = plugin.resize_editor(width, height)?;
            set_content_size(
                &self.window,
                content_size(accepted.0, accepted.1),
                self.region(),
            );
            self.size.set(accepted);
            // AppKit keeps a window within its screen, so the editor is offered the size the
            // window got.
            self.follow(plugin);
            Some(self.size.get())
        }

        /// `width` by `height` points, made no larger than the content of a window filling the
        /// visible part of the window's screen. AppKit and the window server change the size of
        /// a window past its screen after it is set, and the editor would then be offered a size
        /// it was not asked for.
        fn within_screen(&self, width: u32, height: u32) -> (u32, u32) {
            let Some(screen) = self.window.screen() else {
                return (width, height);
            };
            let room = self
                .window
                .contentRectForFrameRect(screen.visibleFrame())
                .size;
            (width.min(room.width as u32), height.min(room.height as u32))
        }

        pub(crate) fn close(self, plugin: &mut dyn HostedPlugin) {
            plugin.close_editor();
        }
    }

    impl Drop for EditorWindow {
        fn drop(&mut self) {
            // SAFETY: the observer was added to the default center by this value and is removed
            // once.
            unsafe {
                NSNotificationCenter::defaultCenter().removeObserver((*self.observer).as_ref())
            };
            // The editor has already detached, or never attached; the window can now close.
            self.window.close();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A 1920 by 1080 display whose top-left corner is 100 points left of the region's
        /// and 50 above.
        fn display() -> Rect {
            Rect::new(-100.0, -50.0, 1920.0, 1080.0)
        }

        #[test]
        fn a_window_moved_off_its_display_stays_on_it() {
            let at = |x, y| on_display(&display(), Point::new(x, y), 400.0, 300.0);
            assert_eq!(at(10.0, 20.0), Point::new(10.0, 20.0));
            assert_eq!(at(-500.0, -500.0), Point::new(-100.0, -50.0));
            assert_eq!(at(5000.0, 5000.0), Point::new(1420.0, 730.0));
        }

        #[test]
        fn a_window_larger_than_its_display_keeps_its_top_left_corner_on_it() {
            let at = on_display(&display(), Point::new(300.0, 200.0), 2500.0, 1200.0);
            assert_eq!(at, Point::new(-100.0, -50.0));
        }
    }
}

#[cfg(target_os = "windows")]
#[path = "editor/windows.rs"]
mod platform;

#[cfg(target_os = "linux")]
#[path = "editor/linux.rs"]
mod platform;

pub(crate) use platform::EditorWindow;
#[cfg(target_os = "linux")]
pub(crate) use platform::{destroy_closed, report_errors_in};

/// Whether `region` lies within its display, which exists. No display takes remote editors on
/// Windows.
#[cfg(target_os = "macos")]
pub(crate) use platform::{
    display_in_region, front_to_back, keep_in_front, main_height, menu_windows, move_in_region,
    order_front, plugin_window, raise, region_fits, remote_window_list, screen_point,
};
#[cfg(not(target_os = "macos"))]
pub(crate) fn region_fits(_region: &plughost_core::remote::Region) -> bool {
    false
}
