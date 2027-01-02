//! A floating editor: a plain top-level window. Notes on keys 0, 1 and 2 make the plugin ask the host to hide,
//! show and close it, as editors do on their own.

use clack_extensions::gui::{
    GuiApiType, GuiConfiguration, GuiSize, PluginGuiImpl, Window as ParentWindow,
};
use clack_plugin::prelude::*;

use crate::{MainThread, Shared};

pub(crate) const HIDE: u8 = 1;
pub(crate) const SHOW: u8 = 2;
pub(crate) const CLOSED: u8 = 3;

const SIZE: GuiSize = GuiSize {
    width: 200,
    height: 100,
};

/// Called on the main thread after the audio thread recorded a request.
pub(crate) fn serve(shared: &Shared) {
    let Some(gui) = shared.gui else {
        return;
    };
    let host = &shared.host;
    match shared
        .editor_request
        .swap(0, std::sync::atomic::Ordering::Relaxed)
    {
        HIDE => {
            let _ = gui.request_hide(host);
        }
        SHOW => {
            let _ = gui.request_show(host);
        }
        CLOSED => gui.closed(host, true),
        _ => {}
    }
}

/// The platform's window API, which the floating editor uses.
const API: GuiApiType = if cfg!(target_os = "macos") {
    GuiApiType::COCOA
} else if cfg!(target_os = "linux") {
    GuiApiType::X11
} else {
    GuiApiType::WIN32
};

fn floating(configuration: &GuiConfiguration) -> bool {
    configuration.api_type == API && configuration.is_floating
}

impl PluginGuiImpl for MainThread<'_> {
    fn is_api_supported(&self, configuration: GuiConfiguration) -> bool {
        floating(&configuration)
    }

    fn get_preferred_api(&self) -> Option<GuiConfiguration<'_>> {
        let configuration = GuiConfiguration {
            api_type: API,
            is_floating: true,
        };
        floating(&configuration).then_some(configuration)
    }

    fn create(&self, configuration: GuiConfiguration) -> Result<(), PluginError> {
        if !floating(&configuration) {
            return Err(PluginError::Message(crate::errors::GUI_API));
        }
        *self.window.borrow_mut() =
            Some(window::Window::new().ok_or(PluginError::Message(crate::errors::GUI_WINDOW))?);
        Ok(())
    }

    fn destroy(&self) {
        self.window.borrow_mut().take();
    }

    fn set_scale(&self, _scale: f64) -> Result<(), PluginError> {
        Err(PluginError::Message(crate::errors::GUI_API))
    }

    fn get_size(&self) -> Option<GuiSize> {
        Some(SIZE)
    }

    fn set_size(&self, _size: GuiSize) -> Result<(), PluginError> {
        Err(PluginError::Message(crate::errors::GUI_API))
    }

    fn set_parent(&self, _window: ParentWindow) -> Result<(), PluginError> {
        Err(PluginError::Message(crate::errors::GUI_API))
    }

    fn set_transient(&self, _window: ParentWindow) -> Result<(), PluginError> {
        Ok(())
    }

    fn suggest_title(&self, title: &str) {
        if let Some(window) = &*self.window.borrow() {
            window.set_title(title);
        }
    }

    fn show(&self) -> Result<(), PluginError> {
        self.set_visible(true)
    }

    fn hide(&self) -> Result<(), PluginError> {
        self.set_visible(false)
    }
}

impl MainThread<'_> {
    fn set_visible(&self, visible: bool) -> Result<(), PluginError> {
        let window = self.window.borrow();
        let window = window
            .as_ref()
            .ok_or(PluginError::Message(crate::errors::GUI_WINDOW))?;
        window.set_visible(visible);
        Ok(())
    }
}

#[cfg(target_os = "windows")]
pub(crate) mod window {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SW_HIDE,
        SW_SHOWNOACTIVATE, SetWindowTextW, ShowWindow, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };
    use windows_sys::core::w;

    /// Tests find the editor by this window class.
    const CLASS: windows_sys::core::PCWSTR = w!("PlughostTestSynthEditor");

    pub(crate) struct Window(HWND);

    impl Window {
        pub(crate) fn new() -> Option<Window> {
            // SAFETY: a null module name asks for the current executable's handle.
            let instance = unsafe { GetModuleHandleW(null()) };
            let class = WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: instance,
                lpszClassName: CLASS,
                ..Default::default()
            };
            // A class registered by an earlier instance stays registered.
            // SAFETY: `class` names a static class name and a valid window procedure.
            unsafe { RegisterClassW(&class) };
            // SAFETY: the class is registered above and every pointer is a static string or null.
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    CLASS,
                    w!("plughost test synth"),
                    WS_OVERLAPPEDWINDOW,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    super::SIZE.width as i32,
                    super::SIZE.height as i32,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                )
            };
            (!hwnd.is_null()).then_some(Window(hwnd))
        }

        pub(crate) fn set_visible(&self, visible: bool) {
            // SAFETY: `self.0` is the window this value created and owns.
            unsafe { ShowWindow(self.0, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
        }

        pub(crate) fn set_title(&self, title: &str) {
            let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
            // SAFETY: `self.0` is the window this value owns and `title` is NUL-terminated.
            unsafe { SetWindowTextW(self.0, title.as_ptr()) };
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            // SAFETY: `self.0` is the window this value owns, destroyed once.
            unsafe { DestroyWindow(self.0) };
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod window {
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSBackingStoreType, NSWindow, NSWindowAnimationBehavior, NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    /// Tests find the editor by its width, `SIZE.width`, among the helper's windows.
    pub(crate) struct Window(Retained<NSWindow>);

    impl Window {
        /// Called on the main thread, as CLAP GUI calls are.
        pub(crate) fn new() -> Option<Window> {
            let mtm = MainThreadMarker::new()?;
            let size = NSSize::new(f64::from(super::SIZE.width), f64::from(super::SIZE.height));
            // SAFETY: a titled window made on the main thread from a fresh allocation.
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    NSRect::new(NSPoint::new(100.0, 100.0), size),
                    NSWindowStyleMask::Titled,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            // SAFETY: the window is kept in this value until it drops, so AppKit must not release
            // it.
            unsafe { window.setReleasedWhenClosed(false) };
            // Shown and hidden at once: a window hidden as it grows in stays listed as on screen,
            // without a size, until it has shrunk out.
            window.setAnimationBehavior(NSWindowAnimationBehavior::None);
            Some(Window(window))
        }

        pub(crate) fn set_visible(&self, visible: bool) {
            if visible {
                self.0.orderFront(None);
            } else {
                self.0.orderOut(None);
            }
        }

        pub(crate) fn set_title(&self, title: &str) {
            self.0.setTitle(&NSString::from_str(title));
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            self.0.close();
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) mod window {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        AtomEnum, ConnectionExt as _, CreateWindowAux, PropMode, WindowClass,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    /// Tests find the editor by this window class.
    const CLASS: &[u8] = b"plughost-test-synth\0PlughostTestSynthEditor\0";

    /// The window, which goes with its connection.
    pub(crate) struct Window(RustConnection, u32);

    impl Window {
        pub(crate) fn new() -> Option<Window> {
            Self::create().ok()
        }

        fn create() -> Result<Window, Box<dyn std::error::Error>> {
            let (connection, screen) = x11rb::connect(None)?;
            let root = connection.setup().roots[screen].root;
            let window = connection.generate_id()?;
            connection
                .create_window(
                    x11rb::COPY_DEPTH_FROM_PARENT,
                    window,
                    root,
                    0,
                    0,
                    super::SIZE.width as u16,
                    super::SIZE.height as u16,
                    0,
                    WindowClass::INPUT_OUTPUT,
                    x11rb::COPY_FROM_PARENT,
                    &CreateWindowAux::new(),
                )?
                .check()?;
            connection
                .change_property8(
                    PropMode::REPLACE,
                    window,
                    AtomEnum::WM_CLASS,
                    AtomEnum::STRING,
                    CLASS,
                )?
                .check()?;
            Ok(Window(connection, window))
        }

        pub(crate) fn set_visible(&self, visible: bool) {
            let _ = if visible {
                self.0.map_window(self.1)
            } else {
                self.0.unmap_window(self.1)
            };
            let _ = self.0.sync();
        }

        pub(crate) fn set_title(&self, title: &str) {
            let _ = self.0.change_property8(
                PropMode::REPLACE,
                self.1,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                title.as_bytes(),
            );
            let _ = self.0.flush();
        }
    }
}
