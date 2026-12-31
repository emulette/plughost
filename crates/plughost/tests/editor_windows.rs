//! Editor windows of a real helper on the desktop: keyboard focus, editors that open without taking
//! it, window sizes the system corrects, editors that show, hide and close themselves, and windows
//! that outlast the instance whose editor they show. They need the helper and the test plugins
//! built.
#![cfg(target_os = "windows")]

use std::time::{Duration, Instant};

use plughost::{BlockContext, Chain, Event, Events, Layout, PluginFormat, StatePurpose};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GUITHREADINFO, GW_CHILD, GetAncestor, GetClassNameW, GetClientRect,
    GetForegroundWindow, GetGUIThreadInfo, GetWindow, GetWindowPlacement, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, SW_MINIMIZE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    ShowWindowAsync, WINDOWPLACEMENT,
};

mod support;

use support::{delay_variant, fixture, prepare, spawn};

fn class_name(hwnd: windows_sys::Win32::Foundation::HWND) -> String {
    let mut name = [0u16; 128];
    // SAFETY: `name` has room for the length passed.
    let length = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    String::from_utf16_lossy(&name[..length.max(0) as usize])
}

/// Whether the synth's floating editor window exists, and if so whether it is visible.
fn editor_window(pid: u32) -> Option<bool> {
    // SAFETY: window queries take a handle by value and fail on a stale one; outputs are locals.
    window(pid, "PlughostTestSynthEditor").map(|hwnd| unsafe { IsWindowVisible(hwnd) } != 0)
}

fn window(pid: u32, class: &str) -> Option<HWND> {
    struct Search<'a> {
        pid: u32,
        class: &'a str,
        found: HWND,
    }
    /// Records `hwnd` in the search `data` points to if it is the window sought.
    ///
    /// # Safety
    ///
    /// `data` points to the live `Search` that [`EnumWindows`] was given.
    unsafe extern "system" fn visit(hwnd: HWND, data: isize) -> i32 {
        // SAFETY: EnumWindows calls synchronously with this function's live Search.
        let search = unsafe { &mut *(data as *mut Search<'_>) };
        let mut pid = 0;
        // SAFETY: window queries take a handle by value and fail on a stale one; outputs are
        // locals.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == search.pid && class_name(hwnd) == search.class {
            search.found = hwnd;
            0
        } else {
            1
        }
    }
    let mut search = Search {
        pid,
        class,
        found: std::ptr::null_mut(),
    };
    // SAFETY: `visit` matches WNDENUMPROC and `search` outlives the synchronous enumeration.
    unsafe { EnumWindows(Some(visit), std::ptr::from_mut(&mut search) as isize) };
    (!search.found.is_null()).then_some(search.found)
}

/// Calls `poll` every 20 milliseconds until it succeeds, and fails with its last error after a
/// minute, which only a hang takes.
fn wait_for<T, E: std::fmt::Debug>(mut poll: impl FnMut() -> Result<T, E>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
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

/// Waits until the chain reports `open` and the window is in `window`.
fn expect(chain: &mut Chain, open: bool, window: Option<bool>) {
    wait_for(|| {
        let state = (
            chain.editor_open(0).unwrap(),
            editor_window(chain.helper_monitor().process_id()),
        );
        if state == (open, window) {
            Ok(())
        } else {
            Err(state)
        }
    });
}

/// The editor window of the helper with process ID `pid` and its client area, once it has a size.
fn sized_editor(pid: u32) -> Option<(HWND, RECT)> {
    let window = window(pid, "PlughostEditorWindow")?;
    let mut rect = RECT::default();
    // SAFETY: window queries take a handle by value and fail on a stale one; outputs are locals.
    let sized = unsafe { GetClientRect(window, &mut rect) } != 0 && rect.right > 0;
    sized.then_some((window, rect))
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
#[ignore = "needs helper and synth fixtures and a desktop session"]
fn a_floating_editor_follows_its_own_requests_and_reopens() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[fixture(
        PluginFormat::Clap,
        "plughost-test-synth",
        "com.studio.plughost.test-synth",
    )]);
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    assert_eq!(editor_window(chain.helper_monitor().process_id()), None);
    chain.open_editor_without_focus(0).unwrap();
    expect(&mut chain, true, Some(true));
    // The plugin's own window is not one the chain knows.
    assert_eq!(chain.editor_window(0).unwrap(), None);
    request(&mut chain, 0);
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

#[test]
#[ignore = "needs helper and synth fixtures and a desktop session"]
fn a_hidden_floating_editor_stays_hidden_when_the_chain_is_prepared_again() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[fixture(
        PluginFormat::Clap,
        "plughost-test-synth",
        "com.studio.plughost.test-synth",
    )]);
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    chain.open_editor_without_focus(0).unwrap();
    expect(&mut chain, true, Some(true));
    request(&mut chain, 0);
    expect(&mut chain, true, Some(false));
    // Preparing a prepared chain stages a fresh instance, whose editor reopens in place, hidden
    // by the time the call returns: Windows changes a window's visibility as it is asked to.
    chain.prepare_audio(&config).unwrap();
    expect(&mut chain, true, Some(false));
    chain.close_editor(0).unwrap();
}

/// The window's normal place, whether it is visible and minimized, and whether it holds an editor.
fn frame(window: HWND) -> ((i32, i32, i32, i32), bool, bool, bool) {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: window queries take a handle by value and fail on a stale one; outputs are locals.
    assert_ne!(unsafe { GetWindowPlacement(window, &mut placement) }, 0);
    let place = placement.rcNormalPosition;
    (
        (place.left, place.top, place.right, place.bottom),
        // SAFETY: window queries take a handle by value and fail on a stale one; outputs are
        // locals.
        unsafe { IsWindowVisible(window) } != 0,
        // SAFETY: window queries take a handle by value and fail on a stale one; outputs are
        // locals.
        unsafe { IsIconic(window) } != 0,
        // SAFETY: window queries take a handle by value and fail on a stale one; outputs are
        // locals.
        !unsafe { GetWindow(window, GW_CHILD) }.is_null(),
    )
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn an_editor_keeps_its_window_when_its_instance_is_replaced() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    prepare(&mut chain);
    let pid = chain.helper_monitor().process_id();
    chain.open_editor(0).unwrap();
    let editor = wait_for(|| {
        assert!(chain.editor_open(0).unwrap());
        window(pid, "PlughostEditorWindow")
            .filter(|editor| frame(*editor).1)
            .ok_or("the editor window never showed")
    });
    // Restoring a state and preparing the chain again each replace the plugin's instance.
    let replace = |chain: &mut Chain| {
        let state = chain.save_state(0, StatePurpose::Project).unwrap();
        chain
            .restore_state(0, &state, StatePurpose::Project)
            .unwrap();
        assert!(chain.editor_open(0).unwrap());
        let restored = (window(pid, "PlughostEditorWindow"), frame(editor));
        prepare(chain);
        assert!(chain.editor_open(0).unwrap());
        [
            restored,
            (window(pid, "PlughostEditorWindow"), frame(editor)),
        ]
    };
    // The user moved the window.
    assert_ne!(
        // SAFETY: a window call taking the handle by value, with no pointer.
        unsafe {
            SetWindowPos(
                editor,
                std::ptr::null_mut(),
                160,
                140,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        },
        0
    );
    let shown = frame(editor);
    assert!(shown.1 && !shown.2 && shown.3, "{shown:?}");
    assert_eq!(replace(&mut chain), [(Some(editor), shown); 2]);
    // The user minimized it and went on in another window.
    // SAFETY: a window call taking the handle by value, with no pointer.
    unsafe { ShowWindowAsync(editor, SW_MINIMIZE) };
    wait_for(|| {
        assert!(chain.editor_open(0).unwrap());
        // SAFETY: window queries take a handle by value and fail on a stale one; outputs are
        // locals.
        let minimized =
            unsafe { IsIconic(editor) } != 0 && unsafe { GetForegroundWindow() } != editor;
        minimized
            .then_some(())
            .ok_or("the editor window never minimized")
    });
    let minimized = frame(editor);
    assert_eq!(replace(&mut chain), [(Some(editor), minimized); 2]);
    // SAFETY: GetForegroundWindow takes no argument.
    assert_ne!(unsafe { GetForegroundWindow() }, editor);
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn unfocused_editor_leaves_the_foreground_window() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    let pid = chain.helper_monitor().process_id();
    // SAFETY: GetForegroundWindow takes no argument.
    let foreground = unsafe { GetForegroundWindow() };
    chain.open_editor_without_focus(0).unwrap();
    let editor = wait_for(|| {
        window(pid, "PlughostEditorWindow")
            // SAFETY: window queries take a handle by value and fail on a stale one; outputs are
            // locals.
            .filter(|window| unsafe { IsWindowVisible(*window) } != 0)
            .ok_or("the editor window never showed")
    });
    // Windows changes the foreground window as it is asked to, so a window that took it would
    // have it once shown.
    // SAFETY: GetForegroundWindow takes no argument.
    assert_ne!(unsafe { GetForegroundWindow() }, editor);
    // SAFETY: GetForegroundWindow takes no argument.
    assert_eq!(unsafe { GetForegroundWindow() }, foreground);
    assert_eq!(
        chain.editor_window(0).unwrap(),
        Some(editor as usize as u64)
    );
    chain.close_editor(0).unwrap();
    assert_eq!(chain.editor_window(0).unwrap(), None);
}

#[test]
#[ignore = "needs helper and SDK sample fixtures and a desktop session"]
fn an_activated_editor_window_gives_the_editor_keyboard_focus() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[fixture(
        PluginFormat::Vst3,
        "again",
        "84E8DE5F92554F5396FAE4133C935A18",
    )]);
    prepare(&mut chain);
    chain.open_editor(0).unwrap();
    let pid = chain.helper_monitor().process_id();
    let (window, focus) = wait_for(|| {
        const NEVER_ACTIVE: &str = "the editor window never became active";
        chain.editor_open(0).unwrap();
        let Some(window) = window(pid, "PlughostEditorWindow") else {
            return Err(NEVER_ACTIVE);
        };
        // SAFETY: window queries take a handle by value and fail on a stale one; outputs are
        // locals.
        let thread = unsafe { GetWindowThreadProcessId(window, std::ptr::null_mut()) };
        // SAFETY: GUITHREADINFO is plain C data, for which all zeros is a valid value.
        let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        // SAFETY: window queries take a handle by value and fail on a stale one; outputs are
        // locals.
        let found = unsafe { GetGUIThreadInfo(thread, &mut info) } != 0;
        if found && info.hwndActive == window && !info.hwndFocus.is_null() {
            Ok((window, info.hwndFocus))
        } else {
            Err(NEVER_ACTIVE)
        }
    });
    // Keys reach the plugin's view inside the window, not the host's frame around it.
    assert_ne!(focus, window);
    // SAFETY: window queries take a handle by value and fail on a stale one; outputs are locals.
    assert_eq!(unsafe { GetAncestor(focus, GA_ROOT) }, window);
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn a_window_the_system_widens_past_the_editor_is_not_offered_to_it() {
    let _serial = support::editor_test();
    // The editor variant is 40 pixels wide, narrower than the system lets a window be. It claims
    // to be resizable, accepts only its own size and counts the sizes it refused.
    const WIDTH: i32 = 40;
    const REFUSED_SIZES: u64 = 16;
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    chain.open_editor_without_focus(0).unwrap();
    let pid = chain.helper_monitor().process_id();
    let (_, rect) = wait_for(|| sized_editor(pid).ok_or("the editor window never opened"));
    let width = rect.right - rect.left;
    assert!(width > WIDTH, "the window is {width} pixels wide");
    // The window has the width the system gave it. The helper compares it with the editor's before
    // it answers whether the editor is open.
    assert!(chain.editor_open(0).unwrap());
    let (_, value) = chain
        .parameters(0)
        .unwrap()
        .into_iter()
        .find(|(info, _)| info.id == REFUSED_SIZES)
        .unwrap();
    assert_eq!(
        chain
            .parameter_to_plain(0, REFUSED_SIZES, value.unwrap())
            .unwrap(),
        0.0
    );
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn an_editor_that_asks_for_a_size_as_it_attaches_fills_its_window() {
    let _serial = support::editor_test();
    // The resizable variant's editor at 96 DPI, once it was told its scale and its request taken.
    const SIZE: (u32, u32) = (400, 120);
    // Has the sizes below in pixels, as the helper has them, not scaled for this thread, which ends
    // with the test.
    // SAFETY: sets this thread's DPI awareness to a constant context.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "resizable")]);
    chain.open_editor_without_focus(0).unwrap();
    let pid = chain.helper_monitor().process_id();
    let (window, _) = wait_for(|| sized_editor(pid).ok_or("the editor window never opened"));
    // SAFETY: window queries take a handle by value and fail on a stale one.
    let dpi = unsafe { GetDpiForWindow(window) };
    let expected = (SIZE.0 * dpi / 96, SIZE.1 * dpi / 96);
    wait_for(|| {
        // The helper serves the request before it answers.
        assert!(chain.editor_open(0).unwrap());
        // SAFETY: window queries take a handle by value and fail on a stale one.
        let editor = unsafe { GetWindow(window, GW_CHILD) };
        let sizes = [window, editor].map(|window| {
            let mut rect = RECT::default();
            // SAFETY: window queries take a handle by value and fail on a stale one; outputs are
            // locals.
            unsafe { GetClientRect(window, &mut rect) };
            (rect.right as u32, rect.bottom as u32)
        });
        (sizes == [expected; 2])
            .then_some(())
            .ok_or((expected, sizes))
    });
    chain.close_editor(0).unwrap();
}

/// The editor variant's parameter value, plain.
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
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn a_size_the_window_cannot_take_returns_the_editor_to_the_size_it_had() {
    let _serial = support::editor_test();
    // The editor variant accepts only its own size and counts the sizes it accepted and refused.
    // Set to `ONE_PIXEL_WIDE`, the window action parameter has it ask for a size one pixel wide.
    const REFUSED_SIZES: u64 = 16;
    const EDITOR_WINDOW: u64 = 17;
    const ACCEPTED_SIZES: u64 = 40;
    const ONE_PIXEL_WIDE: &str = "27";
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    chain.open_editor_without_focus(0).unwrap();
    let pid = chain.helper_monitor().process_id();
    let (window, size) = wait_for(|| sized_editor(pid).ok_or("the editor window never opened"));
    assert_eq!(plain(&mut chain, ACCEPTED_SIZES), 0.0);
    chain
        .set_parameter_text(0, EDITOR_WINDOW, ONE_PIXEL_WIDE)
        .unwrap();
    wait_for(|| {
        (plain(&mut chain, ACCEPTED_SIZES) != 0.0)
            .then_some(())
            .ok_or("the editor was never given its size back")
    });
    // The window refused the size and kept its own; the editor got back only the size it had.
    let mut rect = RECT::default();
    // SAFETY: window queries take a handle by value and fail on a stale one; outputs are locals.
    assert_ne!(unsafe { GetClientRect(window, &mut rect) }, 0);
    assert_eq!(
        (rect.right - rect.left, rect.bottom - rect.top),
        (size.right - size.left, size.bottom - size.top)
    );
    assert_eq!(plain(&mut chain, ACCEPTED_SIZES), 1.0);
    assert_eq!(plain(&mut chain, REFUSED_SIZES), 0.0);
    assert!(chain.editor_open(0).unwrap());
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and SDK sample fixtures and a desktop session"]
fn editor_edits_survive_a_crash_and_recovery_reopens_it() {
    let _serial = support::editor_test();
    const GAIN: u64 = 0;
    let plugin = fixture(
        PluginFormat::Vst3,
        "again",
        "84E8DE5F92554F5396FAE4133C935A18",
    );
    let mut chain = spawn(std::slice::from_ref(&plugin));
    prepare(&mut chain);
    chain.open_editor_without_focus(0).unwrap();
    let input = [0.5f32; 512];
    let mut snapshot = None;
    for block in 0..40 {
        // Edits, processing and saves interleave while the editor shows the plugin.
        chain
            .set_parameter(0, GAIN, f64::from(block % 8) / 8.0)
            .unwrap();
        let (mut left, mut right) = ([0.0f32; 512], [0.0f32; 512]);
        chain
            .process_audio_f32(
                &BlockContext::new(512),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
        if block % 10 == 9 {
            snapshot = Some(
                chain
                    .save_state(0, plughost::StatePurpose::Project)
                    .unwrap(),
            );
        }
        assert!(chain.editor_open(0).unwrap());
    }
    let snapshot = snapshot.unwrap();
    // The helper dies with the editor open, the way a crashing plugin takes it down.
    let pid = chain.helper_monitor().process_id();
    // SAFETY: the process handle is checked and closed once; the calls take only it and a PID.
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };
        let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
        assert!(!process.is_null());
        assert_ne!(TerminateProcess(process, 17), 0);
        CloseHandle(process);
    }
    assert!(
        chain
            .helper_monitor()
            .wait_for_exit(Duration::from_secs(5))
            .is_some()
    );
    assert!(matches!(
        chain.editor_open(0),
        Err(plughost::Error::Crashed { .. })
    ));
    let mut recovered = chain
        .recover(&[plughost::ChainSlot::new(plugin.clone()).with_state(snapshot.clone())])
        .unwrap();
    // Editors start closed after recovery; the application reopens them.
    assert!(!recovered.editor_open(0).unwrap());
    assert_eq!(
        recovered
            .save_state(0, plughost::StatePurpose::Project)
            .unwrap(),
        snapshot
    );
    recovered.open_editor_without_focus(0).unwrap();
    assert!(recovered.editor_open(0).unwrap());
    recovered.close_editor(0).unwrap();
}
