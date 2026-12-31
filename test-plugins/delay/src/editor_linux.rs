//! The CLAP editor of the `editor` variant, on Linux: a white X11 window with a green field inside
//! the host's window, on a display connection of its own that the host waits on with
//! `posix-fd-support`. It claims to be resizable but accepts only its own size;
//! `clap::REFUSED_SIZES` counts the sizes it refused and `clap::ACCEPTED_SIZES` the sizes it
//! accepted. `clap::EDITOR_FOCUS` tells whether its window was given the keyboard, which it learns
//! only when the host serves its connection, and whether the host told it so with the XEmbed
//! protocol.

use std::cell::{Cell, RefCell};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::Ordering;

use clack_extensions::gui::{GuiApiType, GuiSize, Window as ParentWindow};
use clack_extensions::posix_fd::{FdFlags, HostPosixFd, PluginPosixFdImpl};
use clack_plugin::prelude::*;
use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    ConnectionExt as _, CreateWindowAux, EventMask, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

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
/// The `clap::EDITOR_FOCUS` flag of an editor that was given the keyboard.
const FOCUSED: u32 = 1;
/// The `clap::EDITOR_FOCUS` flag of an embedded editor that the host told it has the focus, until
/// the host tells it otherwise.
const TOLD_FOCUSED: u32 = 2;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _XEMBED,
        _XEMBED_INFO,
    }
}

/// The open editor's connection, whose window goes with it when dropped.
pub(crate) struct Editor {
    connection: RustConnection,
    atoms: Atoms,
    /// The host told it that it is embedded.
    embedded: Cell<bool>,
}

/// Opens the editor's window in the X11 window `parent`.
fn open(parent: u32) -> Result<Editor, Box<dyn std::error::Error>> {
    let (connection, _) = x11rb::connect(None)?;
    let atoms = Atoms::new(&connection)?.reply()?;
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
        // Version 0, to be shown.
        let info = [0, 1];
        let kind = atoms._XEMBED_INFO;
        connection.change_property32(PropMode::REPLACE, window, kind, kind, &info)?;
        connection.map_window(window)?.check()?;
        Ok::<_, ReplyOrIdError>(window)
    };
    let window = create(parent, SIZE, WHITE)?;
    let field = GuiSize {
        width: SIZE.width / 2,
        height: SIZE.height / 2,
    };
    create(window, field, GREEN)?;
    Ok(Editor {
        connection,
        atoms,
        embedded: Cell::new(false),
    })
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
            let _ = host.register_fd(
                &self.host,
                editor.connection.stream().as_raw_fd(),
                FdFlags::READ,
            );
        }
        Ok(editor)
    }

    /// Has the host stop waiting on the open editor's connection.
    pub(crate) fn unwatch_editor(&self) {
        if let (Some(editor), Some(host)) = (
            &*self.editor().borrow(),
            self.host.get_extension::<HostPosixFd>(),
        ) {
            let _ = host.unregister_fd(&self.host, editor.connection.stream().as_raw_fd());
        }
    }
}

impl PluginPosixFdImpl for MainThread<'_> {
    fn on_fd(&self, _fd: RawFd, _flags: FdFlags) {
        if let Some(editor) = &*self.editor().borrow() {
            while let Ok(Some(event)) = editor.connection.poll_for_event() {
                match event {
                    Event::FocusIn(_) => {
                        self.focus().fetch_or(FOCUSED, Ordering::Relaxed);
                    }
                    Event::ClientMessage(event) if event.type_ == editor.atoms._XEMBED => {
                        // The numbers of the protocol's messages.
                        match event.data.as_data32()[1] {
                            0 => editor.embedded.set(true),
                            4 if editor.embedded.get() => {
                                self.focus().fetch_or(TOLD_FOCUSED, Ordering::Relaxed);
                            }
                            5 => {
                                self.focus().fetch_and(!TOLD_FOCUSED, Ordering::Relaxed);
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Where the main thread keeps the open editor.
pub(crate) type Slot = RefCell<Option<Editor>>;
