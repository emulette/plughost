//! The CLAP editor of the `editor` variant, on Windows: a child window inside the host's window,
//! narrower than the system lets a window be, so the host's window is wider than the editor. It
//! claims to be resizable but accepts only its own size; `clap::REFUSED_SIZES` counts the sizes it
//! refused and `clap::ACCEPTED_SIZES` the sizes it accepted. Set `clap::EDITOR_WINDOW` to
//! `ONE_PIXEL_WIDE`, it asks the host for a size one pixel wide, which no captioned window takes.

use std::cell::RefCell;

use clack_extensions::gui::{GuiApiType, GuiSize, HostGui, Window as ParentWindow};
use clack_plugin::prelude::*;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WS_CHILD, WS_VISIBLE,
};
use windows_sys::core::w;

use crate::clap::MainThread;
use crate::errors;

/// The API the editor embeds in.
pub(crate) const API: GuiApiType<'static> = GuiApiType::WIN32;
pub(crate) const SIZE: GuiSize = GuiSize {
    width: 40,
    height: 120,
};

/// The `clap::EDITOR_WINDOW` action that asks the host for a size one pixel wide.
const ONE_PIXEL_WIDE: u32 = 27;

impl MainThread<'_> {
    /// Asks the host for a size one pixel wide for `ONE_PIXEL_WIDE`.
    pub(crate) fn act(&self, action: u32) {
        if action == ONE_PIXEL_WIDE
            && let Some(gui) = self.host.get_extension::<HostGui>()
        {
            let _ = gui.request_resize(&self.host.shared(), 1, SIZE.height);
        }
    }
}

/// The open editor's window, destroyed when dropped.
pub(crate) struct Editor(HWND);

impl Drop for Editor {
    fn drop(&mut self) {
        // SAFETY: the window `set_parent` created on this thread.
        unsafe { DestroyWindow(self.0) };
    }
}

impl MainThread<'_> {
    /// Opens the editor's window in the host's `window`.
    pub(crate) fn open_editor(&self, window: ParentWindow) -> Result<Editor, PluginError> {
        let parent = window
            .as_win32_hwnd()
            .ok_or(PluginError::Message(errors::GUI_PARENT))?;
        // SAFETY: the host's window outlives the editor, which `destroy` removes; STATIC is a
        // system window class.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                SIZE.width as i32,
                SIZE.height as i32,
                parent,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err(PluginError::Message(errors::GUI_PARENT));
        }
        Ok(Editor(hwnd))
    }
}

/// Where the main thread keeps the open editor.
pub(crate) type Slot = RefCell<Option<Editor>>;
