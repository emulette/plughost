//! Editor windows of a real helper on an X11 display: the editor inside its window, the sizes the
//! user gives it, keyboard focus, the window manager's close button, editors that show, hide and
//! close themselves, and windows that outlast the instance whose editor they show. They need the
//! helper and the test plugins built.
#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

use plughost::{
    BlockContext, Chain, ChainSlot, Event, Events, HostIdentity, Layout, PluginFormat,
    SpawnOptions, StatePurpose, Timeouts,
};
use x11rb::connection::Connection;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux,
    ConnectionExt as _, EventMask, InputFocus, MapState, PropMode, Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

mod support;

use support::{delay_variant, fixture, prepare, spawn};

/// The size of the fixture's editor.
const EDITOR: (u32, u32) = (200, 120);

/// Calls `poll` every 20 milliseconds until it succeeds, and fails with its last error after 5
/// seconds.
fn wait_for<T, E: std::fmt::Debug>(mut poll: impl FnMut() -> Result<T, E>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match poll() {
            Ok(value) => return value,
            Err(error) => assert!(Instant::now() < deadline, "{error:?}"),
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "polls until the deadline; nothing signals the change"
        )]
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The display as a client apart from the helper sees it.
struct Display(RustConnection, Window);

impl Display {
    fn open() -> Display {
        let (connection, screen) = x11rb::connect(None).expect("the tests need an X11 display");
        let root = connection.setup().roots[screen].root;
        Display(connection, root)
    }

    /// The size of `window`, or `None` once it is destroyed.
    fn size(&self, window: Window) -> Option<(u32, u32)> {
        let geometry = self.0.get_geometry(window).unwrap().reply().ok()?;
        Some((geometry.width.into(), geometry.height.into()))
    }

    fn shown(&self, window: Window) -> bool {
        let attributes = self.0.get_window_attributes(window).unwrap().reply();
        attributes.is_ok_and(|attributes| attributes.map_state == MapState::VIEWABLE)
    }

    /// The windows directly inside `window`.
    fn children(&self, window: Window) -> Vec<Window> {
        let tree = self.0.query_tree(window).unwrap().reply();
        tree.map_or(Vec::new(), |tree| tree.children)
    }

    /// Whether the synth's floating editor window exists, and if so whether it is visible.
    fn synth(&self) -> Option<bool> {
        // A window manager puts the window inside one of its own.
        let mut windows = self.children(self.1);
        let inner: Vec<_> = windows.iter().flat_map(|w| self.children(*w)).collect();
        windows.extend(inner);
        let window = windows.into_iter().find(|window| {
            let class = self
                .0
                .get_property(false, *window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 64)
                .unwrap()
                .reply();
            class.is_ok_and(|class| class.value.ends_with(b"\0PlughostTestSynthEditor\0"))
        })?;
        Some(self.shown(window))
    }

    /// Gives `window` another size, as a user dragging its edge has the window manager do.
    fn resize(&self, window: Window, (width, height): (u32, u32)) {
        let size = ConfigureWindowAux::new().width(width).height(height);
        self.0.configure_window(window, &size).unwrap();
        self.0.sync().unwrap();
    }

    fn atom(&self, name: &str) -> Atom {
        let atom = self.0.intern_atom(false, name.as_bytes()).unwrap();
        atom.reply().unwrap().atom
    }

    /// Asks for `window` to close, as a window manager does for its close button.
    fn close(&self, window: Window) {
        self.send_protocol(window, "WM_DELETE_WINDOW");
    }

    /// Sends `window` the message of the window manager protocol `name`.
    fn send_protocol(&self, window: Window, name: &str) {
        let event = ClientMessageEvent::new(
            32,
            window,
            self.atom("WM_PROTOCOLS"),
            [self.atom(name), 0, window, 0, 0],
        );
        self.0
            .send_event(false, window, EventMask::NO_EVENT, event)
            .unwrap();
        self.0.sync().unwrap();
    }
}

/// The editor's window once it shows with the size `size`.
fn shown_editor(chain: &mut Chain, display: &Display, size: (u32, u32)) -> Window {
    wait_for(|| {
        let window = chain.editor_window(0).unwrap().ok_or("no editor window")?;
        let window = Window::try_from(window).unwrap();
        (display.shown(window) && display.size(window) == Some(size))
            .then_some(window)
            .ok_or("the editor window never showed at the editor's size")
    })
}

/// The `resizable` fixture on a desktop whose text has `dpi` dots an inch, 96 where it is not
/// scaled, which the returned file tells its helper each time an editor opens.
fn resizable(dpi: &str) -> (Chain, tempfile::NamedTempFile) {
    // Goes before the display's own resources, which stay as they are.
    let resources = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(&resources, format!("Xft.dpi: {dpi}\n")).unwrap();
    let mut options = SpawnOptions::new(HostIdentity::default(), Timeouts::default());
    options.environment = vec![("XENVIRONMENT".into(), resources.path().into())];
    let slot = ChainSlot::from(delay_variant(PluginFormat::Clap, "resizable"));
    let chain = Chain::spawn(&support::helper(), &[slot], &options).unwrap();
    (chain, resources)
}

/// The parameter `id`, plain.
fn plain(chain: &mut Chain, id: u64) -> f64 {
    let (_, value) = chain
        .parameters(0)
        .unwrap()
        .into_iter()
        .find(|(info, _)| info.id == id)
        .unwrap();
    chain.parameter_to_plain(0, id, value.unwrap()).unwrap()
}

#[test]
#[ignore = "needs helper and delay fixtures and an X11 display"]
fn the_editor_is_inside_its_window_and_the_window_goes_once_it_is_closed() {
    let _serial = support::editor_test();
    let display = Display::open();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    chain.open_editor_without_focus(0).unwrap();
    let window = shown_editor(&mut chain, &display, EDITOR);
    let children = display.children(window);
    assert_eq!(children.len(), 1);
    assert!(display.shown(children[0]));
    // Through the window's close button, then through the chain.
    display.close(window);
    wait_for(|| {
        let open = chain.editor_open(0).unwrap();
        (!open).then_some(()).ok_or("the editor never closed")
    });
    assert_eq!(chain.editor_window(0).unwrap(), None);
    let gone = |window| {
        wait_for(|| match display.size(window) {
            None => Ok(()),
            Some(_) => Err("the closed editor's window stayed"),
        });
    };
    gone(window);
    chain.open_editor_without_focus(0).unwrap();
    let window = shown_editor(&mut chain, &display, EDITOR);
    chain.close_editor(0).unwrap();
    assert!(!display.shown(window));
    gone(window);
}

#[test]
#[ignore = "needs helper and delay fixtures and an X11 display"]
fn the_window_names_its_process_and_answers_the_window_manager_s_pings() {
    let _serial = support::editor_test();
    let display = Display::open();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    chain.open_editor_without_focus(0).unwrap();
    let window = shown_editor(&mut chain, &display, EDITOR);
    let process = display
        .0
        .get_property(
            false,
            window,
            display.atom("_NET_WM_PID"),
            AtomEnum::CARDINAL,
            0,
            1,
        )
        .unwrap()
        .reply()
        .unwrap();
    let process: Vec<_> = process.value32().unwrap().collect();
    assert_eq!(process, [chain.helper_monitor().process_id()]);
    // The answers go to the root window, for the clients that take its windows' notifications.
    let notified = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
    display
        .0
        .change_window_attributes(display.1, &notified)
        .unwrap();
    display.send_protocol(window, "_NET_WM_PING");
    let ping = display.atom("_NET_WM_PING");
    wait_for(|| {
        while let Some(event) = display.0.poll_for_event().unwrap() {
            if let x11rb::protocol::Event::ClientMessage(event) = event
                && event.window == display.1
                && event.data.as_data32()[0] == ping
                && event.data.as_data32()[2] == window
            {
                return Ok(());
            }
        }
        Err("the ping was never answered")
    });
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and an X11 display"]
fn a_size_the_editor_refuses_returns_the_window_to_the_one_it_had() {
    let _serial = support::editor_test();
    const REFUSED_SIZES: u64 = 16;
    let display = Display::open();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    chain.open_editor_without_focus(0).unwrap();
    let window = shown_editor(&mut chain, &display, EDITOR);
    assert_eq!(plain(&mut chain, REFUSED_SIZES), 0.0);
    display.resize(window, (320, 240));
    wait_for(|| {
        (plain(&mut chain, REFUSED_SIZES) == 1.0)
            .then_some(())
            .ok_or("the editor was never offered the window's size")
    });
    shown_editor(&mut chain, &display, EDITOR);
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and an X11 display"]
fn an_editor_takes_the_size_the_user_and_the_application_give_it() {
    let _serial = support::editor_test();
    let display = Display::open();
    let (mut chain, _resources) = resizable("96");
    chain.open_editor_without_focus(0).unwrap();
    let window = shown_editor(&mut chain, &display, EDITOR);
    // What the window manager is told of the sizes the user may give it: the ratio the editor
    // keeps, and once it is as wide as it gets, its height.
    let hints = || {
        let hints = WmSizeHints::get_normal_hints(&display.0, window).unwrap();
        hints.reply().unwrap().unwrap()
    };
    let (least, most) = hints().aspect.unwrap();
    assert_eq!((least.numerator, least.denominator), (4, 3));
    assert_eq!((most.numerator, most.denominator), (4, 3));
    assert_eq!(hints().min_size, None);
    display.resize(window, (320, 240));
    wait_for(|| match chain.editor_size(0).unwrap() {
        Some((320, 240)) => Ok(()),
        size => Err(size),
    });
    assert_eq!(chain.resize_editor(0, 400, 300).unwrap(), Some((400, 300)));
    assert_eq!(shown_editor(&mut chain, &display, (400, 300)), window);
    wait_for(|| {
        let hints = hints();
        let heights = [hints.min_size, hints.max_size].map(|size| size.map(|(_, height)| height));
        (heights == [Some(300); 2] && hints.aspect.is_none())
            .then_some(())
            .ok_or(heights)
    });
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and an X11 display"]
fn an_editor_opens_at_the_scale_of_the_desktop_and_follows_it() {
    let _serial = support::editor_test();
    let display = Display::open();
    let (mut chain, resources) = resizable("144");
    chain.open_editor_without_focus(0).unwrap();
    let window = shown_editor(&mut chain, &display, (EDITOR.0 * 3 / 2, EDITOR.1 * 3 / 2));
    std::fs::write(&resources, "Xft.dpi: 192\n").unwrap();
    // Leaves the display's own resources as they are, and tells their readers that they changed.
    let (resources, string) = (AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING);
    display
        .0
        .change_property8(PropMode::APPEND, display.1, resources, string, &[])
        .unwrap();
    display.0.sync().unwrap();
    let scaled = shown_editor(&mut chain, &display, (EDITOR.0 * 2, EDITOR.1 * 2));
    assert_eq!(scaled, window);
}

#[test]
#[ignore = "needs helper and delay fixtures and an X11 display"]
fn the_keyboard_goes_to_the_editor_when_its_window_is_given_it() {
    let _serial = support::editor_test();
    const EDITOR_FOCUS: u64 = 15;
    let display = Display::open();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    chain.open_editor_without_focus(0).unwrap();
    let window = shown_editor(&mut chain, &display, EDITOR);
    assert_eq!(plain(&mut chain, EDITOR_FOCUS), 0.0);
    // As a window manager gives it to the window the user activates.
    let activate = || {
        display
            .0
            .set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)
            .unwrap();
        display.0.sync().unwrap();
    };
    activate();
    // The editor learns it over a connection the helper waits on for it, from the display server
    // and from the helper's window.
    const FOCUSED: f64 = 1.0;
    const TOLD_FOCUSED: f64 = 2.0;
    let expect = |chain: &mut Chain, focus: f64| {
        wait_for(|| match plain(chain, EDITOR_FOCUS) {
            told if told == focus => Ok(()),
            told => Err(told),
        });
    };
    expect(&mut chain, FOCUSED + TOLD_FOCUSED);
    let focus = || display.0.get_input_focus().unwrap().reply().unwrap().focus;
    let editor = display.children(window);
    assert_eq!(editor, [focus()]);
    // Activated again, the window takes the keyboard from the editor, which gets it back.
    activate();
    wait_for(|| {
        let focus = focus();
        (editor == [focus]).then_some(()).ok_or(focus)
    });
    expect(&mut chain, FOCUSED + TOLD_FOCUSED);
    display
        .0
        .set_input_focus(InputFocus::PARENT, x11rb::NONE, x11rb::CURRENT_TIME)
        .unwrap();
    display.0.sync().unwrap();
    expect(&mut chain, FOCUSED);
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and an X11 display"]
fn an_editor_keeps_its_window_when_its_instance_is_replaced() {
    let _serial = support::editor_test();
    let display = Display::open();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    prepare(&mut chain);
    chain.open_editor_without_focus(0).unwrap();
    let window = shown_editor(&mut chain, &display, EDITOR);
    let first = display.children(window);
    // Restoring a state and preparing the chain again each replace the plugin's instance.
    let state = chain.save_state(0, StatePurpose::Project).unwrap();
    chain
        .restore_state(0, &state, StatePurpose::Project)
        .unwrap();
    assert_eq!(shown_editor(&mut chain, &display, EDITOR), window);
    let second = display.children(window);
    prepare(&mut chain);
    assert_eq!(shown_editor(&mut chain, &display, EDITOR), window);
    let third = display.children(window);
    assert_eq!((first.len(), second.len(), third.len()), (1, 1, 1));
    chain.close_editor(0).unwrap();
}

/// A note on the synth's editor keys: 0 hides, 1 shows, 2 closes.
fn request(chain: &mut Chain, key: u8) {
    let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
    chain
        .process_audio_f32(
            &BlockContext::new(64),
            &[],
            &mut [&mut left, &mut right],
            &[],
            &Events::from_iter([Event::note_on(0, 0, key, 127)]),
            &mut Events::for_block(),
        )
        .unwrap();
}

#[test]
#[ignore = "needs helper and synth fixtures and an X11 display"]
fn a_floating_editor_follows_its_own_requests_and_reopens() {
    let _serial = support::editor_test();
    let display = Display::open();
    let mut chain = spawn(&[fixture(
        PluginFormat::Clap,
        "plughost-test-synth",
        "com.studio.plughost.test-synth",
    )]);
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    // Waits until the chain reports `open` and the window is in `window`.
    let expect = |chain: &mut Chain, open: bool, window: Option<bool>| {
        wait_for(|| {
            let state = (chain.editor_open(0).unwrap(), display.synth());
            (state == (open, window)).then_some(()).ok_or(state)
        });
    };
    expect(&mut chain, false, None);
    chain.open_editor_without_focus(0).unwrap();
    expect(&mut chain, true, Some(true));
    // The plugin's own window is not one the chain knows.
    assert_eq!(chain.editor_window(0).unwrap(), None);
    request(&mut chain, 0);
    expect(&mut chain, true, Some(false));
    // Preparing a prepared chain stages a fresh instance, whose editor reopens in place, hidden.
    chain.prepare_audio(&config).unwrap();
    expect(&mut chain, true, Some(false));
    request(&mut chain, 1);
    expect(&mut chain, true, Some(true));
    // The editor reports its window closed; the host detaches and destroys it.
    request(&mut chain, 2);
    expect(&mut chain, false, None);
    chain.open_editor_without_focus(0).unwrap();
    expect(&mut chain, true, Some(true));
    chain.close_editor(0).unwrap();
    expect(&mut chain, false, None);
}
