//! Native editor parents: X11 windows, which a Wayland session shows through XWayland. VST3 and
//! CLAP editors embed in X11 windows only.

#[path = "linux/xlib.rs"]
mod xlib;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::os::fd::{AsRawFd, RawFd};
use std::rc::Rc;
use std::time::{Duration, Instant};

use plughost_core::remote::{EditorId, Region};
use plughost_core::{Failure, FailureKind};
use plughost_formats::{EditorResizeHints, EditorView, HostedPlugin, ResizeRequest};
use x11rb::connection::Connection;
use x11rb::cookie::VoidCookie;
use x11rb::errors::ReplyOrIdError;
use x11rb::properties::{AspectRatio, WmSizeHints};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux,
    ConnectionExt as _, CreateWindowAux, EventMask, InputFocus, MapState, NotifyDetail, PropMode,
    StackMode, UNMAP_NOTIFY_EVENT, UnmapNotifyEvent, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::errors::{NO_DISPLAY, NOT_REMOTE};
pub(crate) use xlib::report_errors_in;

/// The class window managers and tests find editor windows by.
const CLASS: &[u8] = b"plughost-editor\0PlughostEditorWindow\0";

/// `Xft.dpi` on a desktop that is not scaled.
const UNSCALED_DPI: f64 = 96.0;

/// The side of the largest window X11's requests can describe, whose positions are 16-bit and
/// signed.
const LARGEST_SIDE: u32 = 32_767;

/// The messages of the XEmbed protocol that the editor windows send, by their numbers in it.
#[derive(Clone, Copy)]
enum Embed {
    Notify = 0,
    WindowActivate = 1,
    WindowDeactivate = 2,
    FocusIn = 4,
    FocusOut = 5,
}

/// How long a closed editor's window outlasts it, hidden. Editors that draw on a thread of their
/// own may end that thread only after they are told to close, and one that finds its window gone
/// ends the process, as Xlib does by default on an error.
const LINGER: Duration = Duration::from_millis(500);

thread_local! {
    /// The windows of closed editors, each with the time to destroy it.
    static CLOSED: RefCell<Vec<(Instant, Rc<WindowState>)>> = const { RefCell::new(Vec::new()) };
}

/// Destroys the windows of the editors that closed long enough ago.
pub(crate) fn destroy_closed() {
    let now = Instant::now();
    CLOSED.with_borrow_mut(|closed| closed.retain(|(due, _)| *due > now));
}

// The last ones are for JUCE, which only looks up the atoms a window manager makes and ends the
// process as it uses one that does not exist: making them here has them exist.
x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        UTF8_STRING,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_USER_TIME,
        _NET_ACTIVE_WINDOW,
        WM_STATE,
        WM_CHANGE_STATE,
        WM_TAKE_FOCUS,
        _NET_WM_PING,
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_WINDOW_TYPE,
        _XEMBED,
        _XEMBED_INFO,
    }
}

/// An editor's window, on a connection of its own.
struct WindowState {
    connection: RustConnection,
    atoms: Atoms,
    root: Window,
    window: Window,
    /// The user closed the window, or the display is gone.
    closed: Cell<bool>,
    /// The size the editor has: what the plugin last asked for or accepted.
    size: Cell<(u32, u32)>,
    /// The size the window has, or the one last asked for until the display server or the window
    /// manager answers.
    shown: Cell<(u32, u32)>,
    /// The number of the request that last asked for a size. Sizes reported before it are not
    /// answers to it.
    asked: Cell<u64>,
    /// A size the editor refused and the window kept nevertheless, as a tiling window manager has
    /// it: the editor is not offered it again.
    refused: Cell<Option<(u32, u32)>>,
    resizable: Cell<bool>,
    /// What a resizable editor told of the sizes it takes.
    hints: Cell<Option<EditorResizeHints>>,
    /// The scale the editor was given.
    given_scale: Cell<Option<f64>>,
    /// The desktop changed what [`WindowState::scale`] reads since it was read.
    resources_changed: Cell<bool>,
    /// The window itself has the keyboard, which goes to the editor's window once that shows.
    focused: Cell<bool>,
    /// The window or one in it has the keyboard.
    active: Cell<bool>,
    /// The editor's window, if it takes part in the XEmbed protocol, as VSTGUI's and JUCE's do:
    /// those learn only from its messages whether they are in the active window.
    embedded: Cell<Option<Window>>,
}

impl WindowState {
    fn new(title: &str) -> Result<WindowState, Failure> {
        let Ok((connection, screen)) = RustConnection::connect(None) else {
            return Err(Failure::new(FailureKind::NoDisplay, NO_DISPLAY));
        };
        Self::create(connection, screen, title).map_err(|error| window_error(&error))
    }

    fn create(
        connection: RustConnection,
        screen: usize,
        title: &str,
    ) -> Result<WindowState, ReplyOrIdError> {
        const SIZE: (u16, u16) = (400, 300);
        let atoms = Atoms::new(&connection)?.reply()?;
        let screen = &connection.setup().roots[screen];
        let (root, black) = (screen.root, screen.black_pixel);
        let window = connection.generate_id()?;
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                SIZE.0,
                SIZE.1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().background_pixel(black).event_mask(
                    EventMask::STRUCTURE_NOTIFY
                        | EventMask::SUBSTRUCTURE_NOTIFY
                        | EventMask::FOCUS_CHANGE,
                ),
            )?
            .check()?;
        // The desktop's scale is in a property of the root window.
        connection.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        let replace = PropMode::REPLACE;
        connection.change_property8(
            replace,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            CLASS,
        )?;
        connection.change_property8(
            replace,
            window,
            atoms._NET_WM_NAME,
            atoms.UTF8_STRING,
            title.as_bytes(),
        )?;
        connection.change_property32(
            replace,
            window,
            atoms.WM_PROTOCOLS,
            AtomEnum::ATOM,
            &[atoms.WM_DELETE_WINDOW, atoms._NET_WM_PING],
        )?;
        // The process a window manager offers to end when it does not answer pings, on the machine
        // of this name.
        connection.change_property32(
            replace,
            window,
            atoms._NET_WM_PID,
            AtomEnum::CARDINAL,
            &[std::process::id()],
        )?;
        connection.change_property8(
            replace,
            window,
            AtomEnum::WM_CLIENT_MACHINE,
            AtomEnum::STRING,
            rustix::system::uname().nodename().to_bytes(),
        )?;
        // The plugin draws through a connection of its own, on which the window must exist.
        connection.sync()?;
        let size = (u32::from(SIZE.0), u32::from(SIZE.1));
        Ok(WindowState {
            connection,
            atoms,
            root,
            window,
            closed: Cell::new(false),
            size: Cell::new(size),
            shown: Cell::new(size),
            asked: Cell::new(0),
            refused: Cell::new(None),
            resizable: Cell::new(false),
            hints: Cell::new(None),
            given_scale: Cell::new(None),
            resources_changed: Cell::new(false),
            focused: Cell::new(false),
            active: Cell::new(false),
            embedded: Cell::new(None),
        })
    }

    /// How much larger than their usual size the desktop has X11 applications draw, which it tells
    /// them as the resolution of their text; `None` where it does not tell. A desktop that
    /// enlarges their finished windows instead tells them they are not scaled.
    fn scale(&self) -> Option<f64> {
        let resources = x11rb::resource_manager::new_from_default(&self.connection).ok()?;
        let dpi: f64 = resources.get_value("Xft.dpi", "Xft.Dpi").ok()??;
        (dpi.is_finite() && dpi > 0.0).then_some(dpi / UNSCALED_DPI)
    }

    /// Gives the window `width` by `height` pixels, as far as the window manager lets it, and
    /// takes them as the editor's size. The display server has the request when this returns, so
    /// what the plugin then draws comes after it.
    fn resize(&self, width: u32, height: u32) -> bool {
        // X11 has no empty windows.
        let (width, height) = (width.max(1), height.max(1));
        if width > LARGEST_SIDE || height > LARGEST_SIDE {
            return false;
        }
        let requested = (|| {
            self.limit_size(width, height)?;
            let asked = self
                .connection
                .configure_window(
                    self.window,
                    &ConfigureWindowAux::new().width(width).height(height),
                )?
                .sequence_number();
            self.connection.sync()?;
            Ok::<_, ReplyOrIdError>(asked)
        })();
        let Ok(asked) = requested else {
            return false;
        };
        self.asked.set(asked);
        self.size.set((width, height));
        self.shown.set((width, height));
        true
    }

    /// Tells the window manager the sizes the user may give the window that has `width` by `height`:
    /// any, those the editor told that it takes, or that one alone for an editor that keeps its own.
    fn limit_size(&self, width: u32, height: u32) -> Result<(), ReplyOrIdError> {
        let size = (width as i32, height as i32);
        let (horizontal, vertical, aspect) = match (self.resizable.get(), self.hints.get()) {
            (false, _) => (false, false, None),
            (true, None) => (true, true, None),
            (true, Some(hints)) => (hints.horizontal, hints.vertical, hints.aspect),
        };
        let limited = !(horizontal && vertical);
        let side = |free, side, limit| if free { limit } else { side };
        let limits = |limit| {
            limited.then_some((
                side(horizontal, size.0, limit),
                side(vertical, size.1, limit),
            ))
        };
        let aspect = aspect.and_then(|(width, height)| {
            Some((i32::try_from(width).ok()?, i32::try_from(height).ok()?))
        });
        WmSizeHints {
            size: Some((
                x11rb::properties::WmSizeHintsSpecification::ProgramSpecified,
                size.0,
                size.1,
            )),
            min_size: limits(1),
            max_size: limits(LARGEST_SIDE as i32),
            aspect: aspect.map(|(width, height)| {
                let ratio = || AspectRatio::new(width, height);
                (ratio(), ratio())
            }),
            ..WmSizeHints::default()
        }
        .set_normal_hints(&self.connection, self.window)?;
        Ok(())
    }

    /// Takes in what the display server and the window manager told the window.
    fn take_events(&self) {
        let itself = |detail| {
            matches!(
                detail,
                NotifyDetail::ANCESTOR | NotifyDetail::INFERIOR | NotifyDetail::NONLINEAR
            )
        };
        loop {
            let (event, sequence) = match self.connection.poll_for_event_with_sequence() {
                Ok(Some(event)) => event,
                Ok(None) => return,
                Err(_) => {
                    self.closed.set(true);
                    return;
                }
            };
            match event {
                Event::FocusIn(event) if event.event == self.window => {
                    if !matches!(event.detail, NotifyDetail::POINTER) {
                        self.set_active(true);
                    }
                    // The window itself was given the keyboard, by the window manager as a rule,
                    // not a window in it. The window manager may take it from the editor to do so,
                    // and an editor without it does not give it to the text field a click opens.
                    if itself(event.detail) {
                        self.focused.set(true);
                        let _ = self.focus_editor();
                    }
                }
                Event::FocusOut(event) if event.event == self.window => {
                    self.focused.set(false);
                    // To a window in it.
                    if !matches!(event.detail, NotifyDetail::INFERIOR | NotifyDetail::POINTER) {
                        self.set_active(false);
                    }
                }
                Event::ConfigureNotify(event)
                    if event.window == self.window && sequence >= self.asked.get() =>
                {
                    let shown = (u32::from(event.width), u32::from(event.height));
                    self.shown.set(shown);
                    if shown == self.size.get() {
                        self.refused.set(None);
                    }
                }
                Event::ClientMessage(event)
                    if event.type_ == self.atoms.WM_PROTOCOLS
                        && event.data.as_data32()[0] == self.atoms.WM_DELETE_WINDOW =>
                {
                    self.closed.set(true);
                }
                Event::ClientMessage(mut event)
                    if event.type_ == self.atoms.WM_PROTOCOLS
                        && event.data.as_data32()[0] == self.atoms._NET_WM_PING =>
                {
                    // The answer is the same message, sent to the root window.
                    event.window = self.root;
                    let _ = self.tell_window_manager(event);
                    let _ = self.connection.flush();
                }
                Event::MapNotify(event) if event.window != self.window => {
                    let _ = self.embed();
                    if self.focused.get() {
                        let _ = self.focus_editor();
                    }
                }
                Event::PropertyNotify(event)
                    if event.window == self.root
                        && event.atom == u32::from(AtomEnum::RESOURCE_MANAGER) =>
                {
                    self.resources_changed.set(true);
                }
                Event::DestroyNotify(event) if event.window == self.window => {
                    self.closed.set(true);
                }
                _ => {}
            }
        }
    }

    /// Shows the window over the others; with `activate` it takes the keyboard.
    fn bring_to_front(&self, activate: bool) -> Result<(), ReplyOrIdError> {
        let connection = &self.connection;
        if activate {
            connection.delete_property(self.window, self.atoms._NET_WM_USER_TIME)?;
        } else {
            // A window manager gives a window with this time no focus as it shows.
            connection.change_property32(
                PropMode::REPLACE,
                self.window,
                self.atoms._NET_WM_USER_TIME,
                AtomEnum::CARDINAL,
                &[0],
            )?;
        }
        connection.map_window(self.window)?;
        connection.configure_window(
            self.window,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        )?;
        if activate {
            // The user asked for the editor in the application, whose input the helper does not
            // see: the request is marked as a direct user action, which needs no time of an input.
            const DIRECT_USER_ACTION: u32 = 2;
            self.tell_window_manager(ClientMessageEvent::new(
                32,
                self.window,
                self.atoms._NET_ACTIVE_WINDOW,
                [DIRECT_USER_ACTION, 0, 0, 0, 0],
            ))?;
        }
        connection.flush()?;
        Ok(())
    }

    /// Gives the keyboard to the editor's own window, which otherwise gets keys only while the
    /// pointer is over it.
    fn focus_editor(&self) -> Result<(), ReplyOrIdError> {
        let children = self.connection.query_tree(self.window)?.reply()?.children;
        for child in children.into_iter().rev() {
            let attributes = self.connection.get_window_attributes(child)?.reply()?;
            if attributes.map_state == MapState::VIEWABLE {
                self.connection
                    .set_input_focus(InputFocus::PARENT, child, x11rb::CURRENT_TIME)?;
                self.connection.flush()?;
                break;
            }
        }
        Ok(())
    }

    /// Tells the editor's window, once for each that comes, that it is embedded and whether the
    /// window is active, if it takes part in the XEmbed protocol.
    fn embed(&self) -> Result<(), ReplyOrIdError> {
        let children = self.connection.query_tree(self.window)?.reply()?.children;
        for child in children.into_iter().rev() {
            let info = self
                .connection
                .get_property(false, child, self.atoms._XEMBED_INFO, AtomEnum::ANY, 0, 2)?
                .reply()?;
            if info.type_ == x11rb::NONE {
                continue;
            }
            if self.embedded.replace(Some(child)) != Some(child) {
                self.tell_editor(child, Embed::Notify)?;
                if self.active.get() {
                    self.tell_editor(child, Embed::WindowActivate)?;
                    self.tell_editor(child, Embed::FocusIn)?;
                }
                self.connection.flush()?;
            }
            break;
        }
        Ok(())
    }

    /// Takes in whether the window or one in it has the keyboard, and tells the editor.
    fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        let Some(editor) = self.embedded.get() else {
            return;
        };
        let messages = match active {
            true => [Embed::WindowActivate, Embed::FocusIn],
            false => [Embed::FocusOut, Embed::WindowDeactivate],
        };
        for message in messages {
            let _ = self.tell_editor(editor, message);
        }
        let _ = self.connection.flush();
    }

    fn tell_editor(&self, editor: Window, message: Embed) -> Result<(), ReplyOrIdError> {
        /// The version of the protocol.
        const VERSION: u32 = 0;
        let (first, second) = match message {
            Embed::Notify => (self.window, VERSION),
            _ => (0, 0),
        };
        let data = [x11rb::CURRENT_TIME, message as u32, 0, first, second];
        let event = ClientMessageEvent::new(32, editor, self.atoms._XEMBED, data);
        self.connection
            .send_event(false, editor, EventMask::NO_EVENT, event)?;
        Ok(())
    }

    /// Withdraws the window: unmapped, and taken off the window manager's lists even when it was
    /// minimized, which unmapping alone does not tell.
    fn hide(&self) -> Result<(), ReplyOrIdError> {
        self.connection.unmap_window(self.window)?;
        self.tell_window_manager(UnmapNotifyEvent {
            response_type: UNMAP_NOTIFY_EVENT,
            sequence: 0,
            event: self.root,
            window: self.window,
            from_configure: false,
        })?;
        self.connection.flush()?;
        Ok(())
    }

    fn tell_window_manager(
        &self,
        event: impl Into<[u8; 32]>,
    ) -> Result<VoidCookie<'_, RustConnection>, ReplyOrIdError> {
        Ok(self.connection.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )?)
    }
}

impl Drop for WindowState {
    fn drop(&mut self) {
        // The connection closes with this value; a display that is gone has no window left.
        let _ = self.connection.destroy_window(self.window);
        let _ = self.connection.flush();
    }
}

pub(crate) struct EditorWindow {
    state: Rc<WindowState>,
    /// The plugin draws in its own window; this one stays hidden.
    floating: bool,
    /// Hidden at the plugin's request, not closed.
    hidden: bool,
}

impl EditorWindow {
    /// Opens the editor in a new window in front; with `activate` it becomes the active window
    /// and takes the keyboard.
    pub(crate) fn open(plugin: &mut dyn HostedPlugin, activate: bool) -> Result<Self, Failure> {
        let mut editor = Self {
            state: Rc::new(WindowState::new(&plugin.info().name)?),
            floating: false,
            hidden: false,
        };
        editor.attach(plugin)?;
        if !editor.floating
            && let Err(error) = editor.state.bring_to_front(activate)
        {
            plugin.close_editor();
            return Err(window_error(&error));
        }
        Ok(editor)
    }

    /// Remote editors are available on macOS only, where a chain can start in remote mode.
    pub(crate) fn open_remote(
        _plugin: &mut dyn HostedPlugin,
        _region: Region,
        _id: EditorId,
    ) -> Result<Self, Failure> {
        Err(Failure::new(FailureKind::Unsupported, NOT_REMOTE))
    }

    /// No editor is remote on Linux.
    pub(crate) fn remote_id(&self) -> Option<EditorId> {
        None
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.state.size.get()
    }

    /// The X11 window, or `None` while the plugin draws in a window of its own.
    pub(crate) fn id(&self) -> Option<u64> {
        (!self.floating).then(|| u64::from(self.state.window))
    }

    /// The window's connection, which is readable when the display server tells it something.
    pub(crate) fn descriptor(&self) -> RawFd {
        self.state.connection.stream().as_raw_fd()
    }

    pub(crate) fn set_region(&mut self, _region: Region) {}

    /// Opens `plugin`'s editor in this window after [`EditorWindow::detach`]. The window keeps
    /// its place, order, and minimized or hidden state, and does not take focus; it shows again
    /// when a floating editor before hid it. On failure the caller drops the window.
    pub(crate) fn reattach(&mut self, plugin: &mut dyn HostedPlugin) -> Result<(), Failure> {
        let was_floating = self.floating;
        self.attach(plugin)?;
        if self.hidden {
            plugin.set_editor_visible(false);
        } else if was_floating && !self.floating {
            let _ = self.state.bring_to_front(false);
        }
        Ok(())
    }

    /// Closes the editor and keeps its window for the instance that replaces `plugin`.
    pub(crate) fn detach(&mut self, plugin: &mut dyn HostedPlugin) {
        plugin.close_editor();
    }

    fn attach(&mut self, plugin: &mut dyn HostedPlugin) -> Result<(), Failure> {
        // A plugin may keep the request past its editor, which must not keep the window.
        let window = Rc::downgrade(&self.state);
        let resize: ResizeRequest = Box::new(move |width, height| {
            window
                .upgrade()
                .is_some_and(|window| window.resize(width, height))
        });
        self.state.resources_changed.set(false);
        if let Some(scale) = self.state.scale() {
            plugin.set_editor_scale(scale);
            self.state.given_scale.set(Some(scale));
        }
        xlib::handle_errors();
        // X11 windows are numbers, which VST3 and CLAP pass in the place of a pointer.
        let parent = std::ptr::without_provenance_mut::<c_void>(self.state.window as usize);
        // SAFETY: close(), detach() and tick() detach the plugin before the native parent is
        // destroyed.
        let view =
            unsafe { plugin.open_editor(parent, resize) }.map_err(|error| error.failure())?;
        let EditorView::Embedded { width, height } = view else {
            self.floating = true;
            let _ = self.state.hide();
            return Ok(());
        };
        self.floating = false;
        let _ = self.state.embed();
        self.state.resizable.set(plugin.editor_can_resize());
        self.state.hints.set(plugin.take_editor_resize_hints());
        if !self.state.resize(width, height) {
            plugin.close_editor();
            return Err(Failure::new(
                FailureKind::Host,
                format!("could not give the editor window {width} by {height} pixels"),
            ));
        }
        Ok(())
    }

    /// Shows the editor and brings its window to the front, as the active window with `activate`.
    /// A floating editor is asked to show its own window.
    pub(crate) fn show(&mut self, plugin: &mut dyn HostedPlugin, activate: bool) {
        if self.floating || self.hidden {
            plugin.set_editor_visible(true);
        }
        self.hidden = false;
        if !self.floating {
            let _ = self.state.bring_to_front(activate);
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
            let _ = self.state.hide();
        }
    }

    pub(crate) fn tick(&mut self, plugin: &mut dyn HostedPlugin) -> bool {
        self.state.take_events();
        if self.state.closed.get() {
            plugin.close_editor();
            return false;
        }
        if !self.floating {
            self.update_scale(plugin);
            if let Some(hints) = plugin.take_editor_resize_hints() {
                self.state.resizable.set(plugin.editor_can_resize());
                self.state.hints.set(Some(hints));
                let (width, height) = self.state.size.get();
                let _ = self.state.limit_size(width, height);
                let _ = self.state.connection.flush();
            }
        }
        // A floating editor sizes its own window; a hidden one is followed once shown again.
        if !self.floating && !self.hidden {
            self.follow(plugin);
        }
        true
    }

    /// Tells the editor the scale that the desktop changed to.
    fn update_scale(&self, plugin: &mut dyn HostedPlugin) {
        if !self.state.resources_changed.take() {
            return;
        }
        let Some(scale) = self.state.scale() else {
            return;
        };
        if self.state.given_scale.replace(Some(scale)) != Some(scale)
            && let Some((width, height)) = plugin.set_editor_scale(scale)
        {
            self.state.resize(width, height);
        }
    }

    /// Offers the editor the size its window has, when the editor has another, and gives the
    /// window the size the editor took.
    fn follow(&self, plugin: &mut dyn HostedPlugin) {
        let shown = self.state.shown.get();
        if shown == self.state.size.get() || self.state.refused.get() == Some(shown) {
            return;
        }
        let accepted = if plugin.editor_can_resize() {
            plugin.resize_editor(shown.0, shown.1)
        } else {
            None
        };
        // Refused user resizes must restore the last size the plugin accepted.
        let accepted = accepted.unwrap_or(self.state.size.get());
        if accepted == shown {
            self.state.size.set(accepted);
        } else {
            self.state.refused.set(Some(shown));
            self.state.resize(accepted.0, accepted.1);
        }
    }

    /// Asks the editor to take `width` by `height` pixels, as a user dragging its window there
    /// would, and gives the window the size it took; `None` when the editor keeps its own size, as
    /// a hidden or floating editor and one that takes no host sizes do. A window manager that
    /// gives the window another size has it offered to the editor in turn.
    pub(crate) fn resize(
        &mut self,
        plugin: &mut dyn HostedPlugin,
        width: u32,
        height: u32,
    ) -> Option<(u32, u32)> {
        if self.floating || self.hidden || !plugin.editor_can_resize() {
            return None;
        }
        let accepted = plugin.resize_editor(width, height)?;
        self.state.refused.set(None);
        self.state.resize(accepted.0, accepted.1);
        Some(self.state.size.get())
    }

    pub(crate) fn close(self, plugin: &mut dyn HostedPlugin) {
        plugin.close_editor();
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        // A display that is gone has no window left to hide.
        let _ = self.state.hide();
        let due = Instant::now() + LINGER;
        CLOSED.with_borrow_mut(|closed| closed.push((due, Rc::clone(&self.state))));
    }
}

fn window_error(error: &ReplyOrIdError) -> Failure {
    Failure::new(
        FailureKind::Host,
        format!("could not create or change the editor window: {error}"),
    )
}
