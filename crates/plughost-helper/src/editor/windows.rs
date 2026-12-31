//! Native editor parents. Window messages only update state; plugin calls stay outside WndProc.

use std::cell::Cell;
use std::io;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::OnceLock;

use plughost_core::remote::{EditorId, Region};
use plughost_core::{Failure, FailureKind};
use plughost_formats::{EditorView, HostedPlugin, ResizeRequest};
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    GetDpiForWindow, GetSystemMetricsForDpi, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

const CLASS: windows_sys::core::PCWSTR = w!("PlughostEditorWindow");
const STYLE: u32 = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;

/// The DPI of a monitor that is not scaled.
const UNSCALED_DPI: f64 = 96.0;

struct DpiContext(DPI_AWARENESS_CONTEXT);

impl DpiContext {
    fn enter() -> Self {
        // SAFETY: sets this thread's DPI awareness to a constant context; the drop restores the old
        // one.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for DpiContext {
    fn drop(&mut self) {
        // SAFETY: restores the context `enter` replaced, on the same thread.
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

#[derive(Default)]
struct WindowState {
    hwnd: Cell<HWND>,
    closed: Cell<bool>,
    size: Cell<(u32, u32)>,
    /// The DPI the window changed to, until the editor is told.
    scale: Cell<Option<u32>>,
}

impl WindowState {
    /// Restores a maximized window that shows, without activating it, for an editor that cannot
    /// take its size.
    fn unmaximize(&self) {
        let hwnd = self.hwnd.get();
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        if unsafe { IsZoomed(hwnd) } != 0 && unsafe { IsWindowVisible(hwnd) } != 0 {
            // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
            // until the drop.
            unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        }
    }

    fn resize(&self, width: u32, height: u32) -> bool {
        let _context = DpiContext::enter();
        let hwnd = self.hwnd.get();
        let (Ok(width_i32), Ok(height_i32)) = (i32::try_from(width), i32::try_from(height)) else {
            return false;
        };
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width_i32,
            bottom: height_i32,
        };
        // SAFETY: the window belongs to this thread and outlives every plugin resize callback.
        if unsafe {
            AdjustWindowRectExForDpi(
                &mut rect,
                GetWindowLongW(hwnd, GWL_STYLE) as u32,
                0,
                0,
                GetDpiForWindow(hwnd),
            )
        } == 0
        {
            return false;
        }
        let (outer_width, outer_height) = (rect.right - rect.left, rect.bottom - rect.top);
        // `SetWindowPos` sizes what shows: the frame of a maximized window, which stays
        // maximized, or nothing of a minimized one, not the window either restores to.
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        if unsafe { IsZoomed(hwnd) } != 0 {
            // A maximized window keeps its size, which `tick` offers the editor.
            self.size.set((width, height));
            return true;
        }
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        if unsafe { IsIconic(hwnd) } != 0 {
            // The window restores to this size, still minimized and not activated meanwhile.
            // `SetWindowPlacement` stores any size, so the window's smallest and largest sizes,
            // which restoring applies, are applied here.
            // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
            // until the drop.
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            // SAFETY: GetSystemMetricsForDpi takes plain values.
            let metric = |index| unsafe { GetSystemMetricsForDpi(index, dpi) };
            let restored = (
                outer_width.clamp(metric(SM_CXMINTRACK), metric(SM_CXMAXTRACK)),
                outer_height.clamp(metric(SM_CYMINTRACK), metric(SM_CYMAXTRACK)),
            );
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..WINDOWPLACEMENT::default()
            };
            // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
            // until the drop. `placement` is a local.
            let got = unsafe { GetWindowPlacement(hwnd, &mut placement) } != 0;
            let normal = &mut placement.rcNormalPosition;
            normal.right = normal.left + restored.0;
            normal.bottom = normal.top + restored.1;
            placement.showCmd = SW_SHOWMINNOACTIVE as u32;
            // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
            // until the drop. `placement` is a local.
            if !got || unsafe { SetWindowPlacement(hwnd, &placement) } == 0 {
                return false;
            }
            // A minimized window has no client area; record the one it restores to, which
            // `tick` compares the window with once it shows.
            self.size.set((
                (width_i32 + restored.0 - outer_width) as u32,
                (height_i32 + restored.1 - outer_height) as u32,
            ));
            return true;
        }
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        let resized = unsafe {
            SetWindowPos(
                hwnd,
                null_mut(),
                0,
                0,
                outer_width,
                outer_height,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        } != 0;
        // The system keeps a window between its smallest and largest sizes. Record the size the
        // window got, which `tick` compares it with.
        let mut client = RECT::default();
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop. `client` is a local.
        if resized && unsafe { GetClientRect(hwnd, &mut client) } != 0 {
            self.size.set((
                (client.right - client.left) as u32,
                (client.bottom - client.top) as u32,
            ));
        }
        resized
    }

    /// Gives the window the size a plugin asked for. When the system keeps the window from
    /// taking exactly that size, the window goes back to the size it had and the request fails;
    /// a maximized window takes no other size.
    fn resize_exactly(&self, width: u32, height: u32) -> bool {
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        if unsafe { IsZoomed(self.hwnd.get()) } != 0 {
            return false;
        }
        let previous = self.size.get();
        if self.resize(width, height) && self.size.get() == (width, height) {
            return true;
        }
        self.resize(previous.0, previous.1);
        false
    }
}

/// Whether the helper runs on a desktop someone sees, with a monitor: a service's window station
/// is not visible, and a session without monitors shows nothing.
fn interactive() -> bool {
    let mut flags = USEROBJECTFLAGS::default();
    // SAFETY: the window station handle needs no closing, and `flags` has the size passed.
    let visible = unsafe {
        GetUserObjectInformationW(
            GetProcessWindowStation(),
            UOI_FLAGS,
            (&raw mut flags).cast(),
            size_of::<USEROBJECTFLAGS>() as u32,
            null_mut(),
        )
    } != 0
        && flags.dwFlags & WSF_VISIBLE as u32 != 0;
    // SAFETY: reads a system metric.
    visible && unsafe { GetSystemMetrics(SM_CMONITORS) } != 0
}

pub(crate) struct EditorWindow {
    state: Rc<WindowState>,
    /// The plugin draws in its own window; this one stays hidden.
    floating: bool,
    /// Hidden at the plugin's request, not closed.
    hidden: bool,
}

impl EditorWindow {
    /// Opens the editor in a new window in front; with `activate` it becomes the foreground
    /// window and takes the keyboard.
    pub(crate) fn open(plugin: &mut dyn HostedPlugin, activate: bool) -> Result<Self, Failure> {
        if !interactive() {
            return Err(Failure::new(
                FailureKind::NoDisplay,
                crate::errors::NO_DISPLAY,
            ));
        }
        let _context = DpiContext::enter();
        register().map_err(window_error)?;
        let state = Rc::new(WindowState::default());
        let title: Vec<u16> = plugin.info().name.encode_utf16().chain([0]).collect();
        // SAFETY: state has a stable allocation, owned until after DestroyWindow; title is read
        // during this call. WM_NCCREATE installs the state pointer before other messages use it.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                CLASS,
                title.as_ptr(),
                STYLE,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                400,
                300,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null_mut()),
                Rc::as_ptr(&state).cast(),
            )
        };
        if hwnd.is_null() {
            return Err(window_error(io::Error::last_os_error()));
        }
        state.hwnd.set(hwnd);
        let mut window = Self {
            state,
            floating: false,
            hidden: false,
        };
        window.attach(plugin)?;
        if !window.floating {
            window.bring_to_front(activate);
        }
        Ok(window)
    }

    /// Remote editors are available on macOS only, where a chain can start in remote mode.
    pub(crate) fn open_remote(
        _plugin: &mut dyn HostedPlugin,
        _region: Region,
        _id: EditorId,
    ) -> Result<Self, Failure> {
        Err(Failure::new(
            FailureKind::Unsupported,
            crate::errors::NOT_REMOTE,
        ))
    }

    /// No editor is remote on Windows.
    pub(crate) fn remote_id(&self) -> Option<EditorId> {
        None
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.state.size.get()
    }

    /// The window's `HWND`, or `None` while the plugin draws in a window of its own.
    pub(crate) fn id(&self) -> Option<u64> {
        (!self.floating).then(|| self.state.hwnd.get() as usize as u64)
    }

    pub(crate) fn set_region(&mut self, _region: Region) {}

    /// Opens `plugin`'s editor in this window after [`EditorWindow::detach`]. The window keeps
    /// its place, order, and minimized or hidden state, and does not take focus; it shows again
    /// when a floating editor before hid it. On failure the caller drops the window.
    pub(crate) fn reattach(&mut self, plugin: &mut dyn HostedPlugin) -> Result<(), Failure> {
        let _context = DpiContext::enter();
        let was_floating = self.floating;
        self.attach(plugin)?;
        if self.hidden {
            plugin.set_editor_visible(false);
        } else if was_floating && !self.floating {
            // The floating editor before hid the window; it shows again without activating.
            // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
            // until the drop.
            unsafe { ShowWindow(self.state.hwnd.get(), SW_SHOWNA) };
        }
        Ok(())
    }

    /// Closes the editor and keeps its window for the instance that replaces `plugin`.
    pub(crate) fn detach(&mut self, plugin: &mut dyn HostedPlugin) {
        let _context = DpiContext::enter();
        plugin.close_editor();
    }

    fn attach(&mut self, plugin: &mut dyn HostedPlugin) -> Result<(), Failure> {
        let hwnd = self.state.hwnd.get();
        // The editor opens at the scale the window has now; one that changes meanwhile is left for
        // `tick`.
        self.state.scale.set(None);
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        plugin.set_editor_scale(f64::from(unsafe { GetDpiForWindow(hwnd) }) / UNSCALED_DPI);
        let frame = Rc::clone(&self.state);
        let resize: ResizeRequest =
            Box::new(move |width, height| frame.resize_exactly(width, height));
        // SAFETY: close(), detach() and tick() detach the plugin before the native parent is
        // destroyed.
        let view = unsafe { plugin.open_editor(hwnd, resize) }.map_err(|error| error.failure())?;
        let EditorView::Embedded { width, height } = view else {
            self.floating = true;
            // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
            // until the drop.
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            return Ok(());
        };
        self.floating = false;
        // Only the resize frame follows the editor; the window keeps its visible, minimized and
        // maximized state, which a reattached editor must not change.
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
        let style = if plugin.editor_can_resize() {
            style | WS_THICKFRAME | WS_MAXIMIZEBOX
        } else {
            style & !(WS_THICKFRAME | WS_MAXIMIZEBOX)
        };
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        unsafe { SetWindowLongW(hwnd, GWL_STYLE, style as i32) };
        if !plugin.editor_can_resize() {
            self.state.unmaximize();
        }
        if !self.state.resize(width, height) {
            let error = window_error(io::Error::last_os_error());
            plugin.close_editor();
            return Err(error);
        }
        Ok(())
    }

    /// Tells the editor the scale its window changed to.
    fn update_scale(&self, plugin: &mut dyn HostedPlugin) {
        if let Some(dpi) = self.state.scale.take()
            && let Some((width, height)) = plugin.set_editor_scale(f64::from(dpi) / UNSCALED_DPI)
        {
            self.state.resize(width, height);
        }
    }

    /// Shows the editor and brings its window to the front, as the foreground window with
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
            // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
            // until the drop.
            unsafe { ShowWindow(self.state.hwnd.get(), SW_HIDE) };
        }
    }

    fn bring_to_front(&self, activate: bool) {
        let hwnd = self.state.hwnd.get();
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        let iconic = unsafe { IsIconic(hwnd) } != 0;
        if !activate {
            // Restored or shown, and raised over the other windows, without activating it: the
            // foreground window keeps the keyboard.
            // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
            // until the drop.
            unsafe {
                ShowWindow(hwnd, if iconic { SW_SHOWNOACTIVATE } else { SW_SHOWNA });
                SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            return;
        }
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        unsafe {
            ShowWindow(hwnd, if iconic { SW_RESTORE } else { SW_SHOW });
            SetForegroundWindow(hwnd);
        }
    }

    pub(crate) fn tick(&mut self, plugin: &mut dyn HostedPlugin) -> bool {
        let _context = DpiContext::enter();
        if self.state.closed.get() {
            plugin.close_editor();
            return false;
        }
        // A floating editor sizes its own window; a hidden one is followed once shown again.
        if self.floating || self.hidden {
            return true;
        }
        self.update_scale(plugin);
        self.follow(plugin);
        true
    }

    /// Offers the editor the size the window's client area has, when the editor has another,
    /// and gives the window the size the editor took.
    fn follow(&self, plugin: &mut dyn HostedPlugin) {
        let hwnd = self.state.hwnd.get();
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop.
        if unsafe { IsIconic(hwnd) } != 0 {
            return;
        }
        let mut rect = RECT::default();
        // SAFETY: window calls take the handle by value; `hwnd` is this editor's window, alive
        // until the drop. `rect` is a local.
        if unsafe { GetClientRect(hwnd, &mut rect) } != 0 {
            let dragged = (
                (rect.right - rect.left) as u32,
                (rect.bottom - rect.top) as u32,
            );
            if dragged != self.state.size.get() {
                let accepted = if plugin.editor_can_resize() {
                    plugin.resize_editor(dragged.0, dragged.1)
                } else {
                    None
                };
                // Refused user resizes must restore the last size the plugin accepted.
                let accepted = accepted.unwrap_or(self.state.size.get());
                if accepted != dragged {
                    // A maximized window the editor cannot fill is restored to its size.
                    self.state.unmaximize();
                    self.state.resize(accepted.0, accepted.1);
                } else {
                    self.state.size.set(accepted);
                }
            }
        }
    }

    /// Asks the editor to take `width` by `height` physical pixels, as a user dragging its
    /// window there would, and gives the window the size it took, as far as the system lets it;
    /// `None` when the editor keeps its own size, as a hidden or floating editor and one that
    /// takes no host sizes do.
    pub(crate) fn resize(
        &mut self,
        plugin: &mut dyn HostedPlugin,
        width: u32,
        height: u32,
    ) -> Option<(u32, u32)> {
        let _context = DpiContext::enter();
        if self.floating || self.hidden || !plugin.editor_can_resize() {
            return None;
        }
        let accepted = plugin.resize_editor(width, height)?;
        self.state.unmaximize();
        self.state.resize(accepted.0, accepted.1);
        // The system keeps a window between its smallest and largest sizes, which `resize`
        // records: the editor is offered the size the window got.
        let got = self.state.size.get();
        if got == accepted {
            return Some(accepted);
        }
        let Some(taken) = plugin.resize_editor(got.0, got.1) else {
            return Some(accepted);
        };
        if taken != got {
            self.state.resize(taken.0, taken.1);
        }
        Some(taken)
    }

    pub(crate) fn close(self, plugin: &mut dyn HostedPlugin) {
        let _context = DpiContext::enter();
        plugin.close_editor();
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        // The editor has already detached; its parent and the WndProc state can now be freed.
        // SAFETY: the window this value created, destroyed once.
        unsafe { DestroyWindow(self.state.hwnd.get()) };
    }
}

fn window_error(error: io::Error) -> Failure {
    Failure::new(
        FailureKind::Host,
        format!("could not create or resize the editor window: {error}"),
    )
}

fn register() -> io::Result<()> {
    static REGISTERED: OnceLock<Result<(), i32>> = OnceLock::new();
    let result = REGISTERED.get_or_init(|| {
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            // SAFETY: a null module name asks for the current executable's handle.
            hInstance: unsafe { GetModuleHandleW(null_mut()) },
            // SAFETY: loads a system cursor by its constant ID.
            hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
            lpszClassName: CLASS,
            ..Default::default()
        };
        // SAFETY: `class` names a static class name and a valid window procedure.
        if unsafe { RegisterClassW(&class) } == 0 {
            // SAFETY: GetLastError reads only the thread's last error.
            Err(unsafe { GetLastError() } as i32)
        } else {
            Ok(())
        }
    });
    result.map_err(io::Error::from_raw_os_error)
}

/// The window procedure of the editor window class.
///
/// # Safety
///
/// Win32 calls it for a window of the class, whose `GWLP_USERDATA` is null or the window's live
/// [`WindowState`], with the message's pointers valid as the message describes.
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Win32 supplies these message-specific pointers. The EditorWindow retains the
    // WindowState through DestroyWindow. Only Cells are changed, including during reentrancy.
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let state = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowState).as_ref();
        if let Some(state) = state {
            match message {
                WM_CLOSE => {
                    state.closed.set(true);
                    ShowWindow(hwnd, SW_HIDE);
                    return 0;
                }
                // Activating the window gives keyboard focus back to the editor inside it.
                WM_SETFOCUS => {
                    let child = GetWindow(hwnd, GW_CHILD);
                    if !child.is_null() {
                        SetFocus(child);
                        return 0;
                    }
                }
                WM_DPICHANGED => {
                    state.scale.set(Some((wparam & 0xffff) as u32));
                    let rect = &*(lparam as *const RECT);
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

#[cfg(test)]
#[path = "windows/tests.rs"]
mod tests;
