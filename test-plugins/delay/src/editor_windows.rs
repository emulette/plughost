//! The CLAP editor of the `editor` variant, on Windows: a child window inside the host's window,
//! narrower than the system lets a window be, so the host's window is wider than the editor. It
//! claims to be resizable but accepts only its own size; `clap::REFUSED_SIZES` counts the sizes it
//! refused and `clap::ACCEPTED_SIZES` the sizes it accepted. Set `clap::EDITOR_WINDOW` to
//! `ONE_PIXEL_WIDE`, it asks the host for a size one pixel wide, which no captioned window takes.
//!
//! The editor of the `resizable` variant asks the host for a size while it attaches, as baseview's
//! editors do: `GROWN` times as wide as it is at the scale it was told, or none when it was told no
//! scale. It draws at the size it asked for only when the host takes the request.

use std::cell::RefCell;
use std::sync::PoisonError;

use clack_extensions::gui::{GuiApiType, GuiSize, HostGui, Window as ParentWindow};
use clack_plugin::prelude::*;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WS_CHILD, WS_VISIBLE,
};
use windows_sys::core::w;

use crate::clap::MainThread;
use crate::errors;
use crate::variant::{Variant, variant};

/// The API the editor embeds in.
pub(crate) const API: GuiApiType<'static> = GuiApiType::WIN32;
pub(crate) const SIZE: GuiSize = GuiSize {
    width: 40,
    height: 120,
};

/// The `clap::EDITOR_WINDOW` action that asks the host for a size one pixel wide.
const ONE_PIXEL_WIDE: u32 = 27;

/// How many times its width the `resizable` variant's editor asks for as it attaches: enough that
/// the system lets a window be that narrow.
const GROWN: u32 = 10;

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
    /// Asks the host for the size the `resizable` variant's editor draws at, once it was told its
    /// scale, and returns the size the editor has then.
    fn size_to_attach(&self) -> GuiSize {
        let set_size = || {
            self.shared
                .set_size
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        let told = *set_size();
        let Some((width, height)) = told.filter(|_| variant() == Variant::Resizable) else {
            return SIZE;
        };
        let grown = width * GROWN;
        let taken = self.host.get_extension::<HostGui>().is_some_and(|gui| {
            gui.request_resize(&self.host.shared(), grown, height)
                .is_ok()
        });
        if !taken {
            return GuiSize { width, height };
        }
        *set_size() = Some((grown, height));
        GuiSize {
            width: grown,
            height,
        }
    }

    /// Opens the editor's window in the host's `window`.
    pub(crate) fn open_editor(&self, window: ParentWindow) -> Result<Editor, PluginError> {
        let parent = window
            .as_win32_hwnd()
            .ok_or(PluginError::Message(errors::GUI_PARENT))?;
        let size = self.size_to_attach();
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
                size.width as i32,
                size.height as i32,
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
