//! The CLAP editor of the `editor` variant, on Linux: a white X11 window with a green field inside
//! the host's window, on a display connection of its own that the host waits on with
//! `posix-fd-support`. It claims to be resizable but accepts only its own size;
//! `clap::REFUSED_SIZES` counts the sizes it refused and `clap::ACCEPTED_SIZES` the sizes it
//! accepted. `clap::EDITOR_FOCUS` tells whether its window was given the keyboard, which it learns
//! only when the host serves its connection.

use std::cell::RefCell;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::Ordering;

use clack_extensions::gui::{GuiApiType, GuiSize, Window as ParentWindow};
use clack_extensions::posix_fd::{FdFlags, HostPosixFd, PluginPosixFdImpl};
use clack_plugin::prelude::*;
use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{ConnectionExt as _, CreateWindowAux, EventMask, WindowClass};
use x11rb::rust_connection::RustConnection;

use crate::clap::MainThread;
use crate::errors;

/// The API the editor embeds in.
pub(crate) const API: GuiApiType<'static> = GuiApiType::X11;
pub(crate) const SIZE: GuiSize = GuiSize {
    width: 200,
    height: 120,
};

const WHITE: u32 = 0x00ff_ffff;
const GREEN: u32 = 0x0000_ff00;
/// The `clap::EDITOR_FOCUS` value of an editor that was given the keyboard.
const FOCUSED: u32 = 1;

/// The open editor's connection, whose window goes with it when dropped.
pub(crate) struct Editor(RustConnection);

/// Opens the editor's window in the X11 window `parent`.
fn open(parent: u32) -> Result<Editor, Box<dyn std::error::Error>> {
    let (connection, _) = x11rb::connect(None)?;
    let create = |parent, size: GuiSize, colour| {
        let window = connection.generate_id()?;
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                parent,
                0,
                0,
                size.width as u16,
                size.height as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new()
                    .background_pixel(colour)
                    .event_mask(EventMask::FOCUS_CHANGE),
            )?
            .check()?;
        connection.map_window(window)?.check()?;
        Ok::<_, ReplyOrIdError>(window)
    };
    let window = create(parent, SIZE, WHITE)?;
    let field = GuiSize {
        width: SIZE.width / 2,
        height: SIZE.height / 2,
    };
    create(window, field, GREEN)?;
    Ok(Editor(connection))
}

impl MainThread<'_> {
    /// Opens the editor's window in the host's `window`.
    pub(crate) fn open_editor(&self, window: ParentWindow) -> Result<Editor, PluginError> {
        let parent = window
            .as_x11_handle()
            .and_then(|window| u32::try_from(window).ok())
            .ok_or(PluginError::Message(errors::GUI_PARENT))?;
        let editor = open(parent).map_err(|_| PluginError::Message(errors::GUI_PARENT))?;
        if let Some(host) = self.host.get_extension::<HostPosixFd>() {
            let _ = host.register_fd(&self.host, editor.0.stream().as_raw_fd(), FdFlags::READ);
        }
        Ok(editor)
    }

    /// Has the host stop waiting on the open editor's connection.
    pub(crate) fn unwatch_editor(&self) {
        if let (Some(editor), Some(host)) = (
            &*self.editor().borrow(),
            self.host.get_extension::<HostPosixFd>(),
        ) {
            let _ = host.unregister_fd(&self.host, editor.0.stream().as_raw_fd());
        }
    }
}

impl PluginPosixFdImpl for MainThread<'_> {
    fn on_fd(&self, _fd: RawFd, _flags: FdFlags) {
        if let Some(editor) = &*self.editor().borrow() {
            while let Ok(Some(event)) = editor.0.poll_for_event() {
                if let Event::FocusIn(_) = event {
                    self.focus().store(FOCUSED, Ordering::Relaxed);
                }
            }
        }
    }
}

/// Where the main thread keeps the open editor.
pub(crate) type Slot = RefCell<Option<Editor>>;
