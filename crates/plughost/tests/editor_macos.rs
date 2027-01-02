//! Editor windows of a real helper on the macOS desktop: keyboard focus, editors and inspections
//! that leave the front application in front, editors that show, hide and close themselves, and
//! Audio Unit views. They need the helper and the test plugins built.
#![cfg(target_os = "macos")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use plughost::{
    BlockContext, Chain, ChainSlot, Error, Event, Events, FailureKind, InputError, Layout,
    PluginFormat, PluginRef, Scanner, SpawnOptions, StatePurpose,
};

mod support;

use support::desktop::{
    HANG, Window, act, application, front_changes, front_kept_since, frontmost, on_screen_numbers,
    on_screen_owners, quit, value, wait, windows,
};
use support::{delay_variant, fixture, helper, initial, plugins, prepare, spawn, target};

/// 'aufx' 'dely' 'appl'
const AU_DELAY: &str = "6175667864656C796170706C";
/// The synth fixture's editor window is the only helper window this wide.
const SYNTH_EDITOR_WIDTH: f64 = 200.0;

fn audio_unit(class_id: &str) -> PluginRef {
    PluginRef::audio_unit(class_id)
}

/// Whether the synth's floating editor window exists, and if so whether it is on screen.
fn synth_editor(pid: u32) -> Option<bool> {
    windows(pid)
        .into_iter()
        .find(|window| window.width == SYNTH_EDITOR_WIDTH)
        .map(|window| window.on_screen)
}

/// Waits until the chain reports `open` and the synth's window is in `window`.
fn expect(chain: &mut Chain, open: bool, window: Option<bool>) {
    let pid = chain.helper_monitor().process_id();
    wait(
        chain,
        |chain| (chain.editor_open(0).unwrap(), synth_editor(pid)) == (open, window),
        &format!("expected editor open {open} and window {window:?}"),
    );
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
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn an_editor_size_of_zero_or_past_i32_is_refused_and_the_editor_keeps_its_own() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "resizable")]);
    chain.open_editor_without_focus(0).unwrap();
    let before = chain.editor_size(0).unwrap();
    for (width, height) in [(0, 100), (100, 0), (u32::MAX, 100)] {
        assert!(matches!(
            chain.resize_editor(0, width, height),
            Err(Error::Input {
                slot: Some(0),
                error: InputError::EditorSize
            })
        ));
    }
    assert_eq!(chain.editor_size(0).unwrap(), before);
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn a_size_past_the_screen_gives_the_editor_the_size_its_window_keeps() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "resizable")]);
    chain.open_editor_without_focus(0).unwrap();
    // The editor drags its window 60 points past its 240 by 120 size once open.
    wait(
        &mut chain,
        |chain| chain.editor_size(0).unwrap() == Some((300, 180)),
        "the editor never dragged its window",
    );
    let taken = chain.resize_editor(0, 8192, 8192).unwrap().unwrap();
    assert!(taken.0 < 8192 && taken.1 < 8192, "took {taken:?}");
    // The window fits its screen, so AppKit and the window server leave its size; once the
    // window server has it, the editor is not offered another size.
    let pid = chain.helper_monitor().process_id();
    wait(
        &mut chain,
        |_| {
            windows(pid)
                .iter()
                .any(|window| window.on_screen && window.width == f64::from(taken.0))
        },
        "the window server never had the size the editor took",
    );
    assert_eq!(chain.editor_size(0).unwrap(), Some(taken));
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn an_opened_editor_window_gives_the_editor_keyboard_focus() {
    let _serial = support::editor_test();
    // The editor variant reports 1 once its view is its window's first responder, and 2 once a
    // key it sends to its window reaches it.
    const FOCUS: u64 = 15;
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    chain.open_editor(0).unwrap();
    wait(
        &mut chain,
        |chain| {
            let (_, value) = chain
                .parameters(0)
                .unwrap()
                .into_iter()
                .find(|(info, _)| info.id == FOCUS)
                .unwrap();
            chain.parameter_to_plain(0, FOCUS, value.unwrap()).unwrap() == 2.0
        },
        "keys never reached the editor's view",
    );
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn unfocused_editor_leaves_the_front_application() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    let pid = chain.helper_monitor().process_id();
    let changes = front_changes();
    assert_eq!(chain.editor_window(0).unwrap(), None);
    chain.open_editor_without_focus(0).unwrap();
    wait(
        &mut chain,
        |_| windows(pid).iter().any(|window| window.on_screen),
        "the editor window never showed",
    );
    front_kept_since(changes, "the opened editor changed the front application");
    // The chain names the window the editor shows in.
    let number = chain.editor_window(0).unwrap().unwrap();
    assert!(
        windows(pid)
            .iter()
            .any(|window| window.on_screen && window.number as u64 == number)
    );
    chain.close_editor(0).unwrap();
    assert_eq!(chain.editor_window(0).unwrap(), None);
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn unfocused_editor_returns_activation_on_close() {
    let _serial = support::editor_test();
    // The editor activates its application, as a click in it does.
    const ACTIVATE: u8 = 4;
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    let pid = chain.helper_monitor().process_id();
    let front = frontmost();
    chain.open_editor_without_focus(0).unwrap();
    wait(
        &mut chain,
        |_| windows(pid).iter().any(|window| window.on_screen),
        "the editor window never showed",
    );
    act(&mut chain, ACTIVATE);
    wait(
        &mut chain,
        |_| frontmost() == Some(pid as i32),
        "the editor did not activate the helper",
    );
    chain.close_editor(0).unwrap();
    wait(
        &mut chain,
        |_| frontmost() == front,
        "the application in front before did not get the activation back",
    );
}

#[test]
#[ignore = "needs helper and hang-on-scan VST3 fixture and a desktop session"]
fn an_inspection_leaves_the_front_application_in_front() {
    let _serial = support::editor_test();
    let directory = tempfile::tempdir().unwrap();
    let scanner = Scanner::new(&helper(), &directory.path().join("cache.json"))
        .stall_timeout(Duration::from_secs(1));
    let front = frontmost();
    // An interactive scan brings the helper to the front as it receives the request; watch while
    // the plugin hangs.
    let done = AtomicBool::new(false);
    let fronts = std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            let mut fronts = Vec::new();
            while !done.load(Ordering::Relaxed) {
                fronts.push(frontmost());
            }
            fronts
        });
        scanner
            .inspect(&plugins().join("plughost-test-hang-on-scan.vst3"))
            .unwrap();
        done.store(true, Ordering::Relaxed);
        watcher.join().unwrap()
    });
    assert!(fronts.len() > 1);
    assert!(fronts.iter().all(|now| *now == front), "{fronts:?}");
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn an_editor_kept_in_front_comes_over_other_applications_windows_and_draws_on() {
    let _serial = support::editor_test();
    // The editor variant counts the frames its view's display link gives it while its window
    // can be seen.
    const FRAMES: u64 = 42;
    const OPEN_BEHIND: u8 = 27;
    const COVER_SCREEN: u8 = 31;
    let editor = delay_variant(PluginFormat::Clap, "editor");
    let mut kept = spawn(std::slice::from_ref(&editor));
    let kept_pid = kept.helper_monitor().process_id();
    kept.open_editor_without_focus(0).unwrap();
    wait(
        &mut kept,
        |_| windows(kept_pid).iter().any(|window| window.on_screen),
        "the editor window never showed",
    );
    // Another application opens a window over the whole screen.
    let mut other = spawn(&[editor]);
    let other_pid = other.helper_monitor().process_id();
    other.open_editor_without_focus(0).unwrap();
    act(&mut other, COVER_SCREEN);
    wait(
        &mut other,
        |_| {
            on_screen_numbers(other_pid).len() == 2
                && on_screen_owners(&[kept_pid, other_pid]).first() == Some(&other_pid)
        },
        "the other application's window never came over the editor",
    );
    kept.keep_editors_in_front().unwrap();
    wait(
        &mut kept,
        |_| on_screen_owners(&[kept_pid, other_pid]).first() == Some(&kept_pid),
        "the kept editor did not come over the other window",
    );
    let drawn = value(&mut kept, FRAMES);
    wait(
        &mut kept,
        |chain| value(chain, FRAMES) > drawn + 10.0,
        "the editor kept in front did not draw",
    );
    // A window its plugin opens later, behind the editor, comes over the other window too.
    act(&mut kept, OPEN_BEHIND);
    wait(
        &mut kept,
        |_| on_screen_owners(&[kept_pid, other_pid]).starts_with(&[kept_pid, kept_pid]),
        "the plugin's window stayed behind the other application's",
    );
    kept.close_editor(0).unwrap();
    other.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn a_window_size_the_editor_refuses_returns_to_the_size_it_accepted() {
    let _serial = support::editor_test();
    // The editor variant drags its window 60 points past its 240 by 120 size, which it refuses,
    // and counts the sizes it refused.
    const REFUSED_SIZES: u64 = 16;
    let refused = |chain: &mut Chain| {
        let (_, value) = chain
            .parameters(0)
            .unwrap()
            .into_iter()
            .find(|(info, _)| info.id == REFUSED_SIZES)
            .unwrap();
        chain
            .parameter_to_plain(0, REFUSED_SIZES, value.unwrap())
            .unwrap()
    };
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    let pid = chain.helper_monitor().process_id();
    chain.open_editor_without_focus(0).unwrap();
    wait(
        &mut chain,
        |chain| refused(chain) >= 1.0,
        "the editor was never offered the dragged size",
    );
    wait(
        &mut chain,
        |_| {
            windows(pid)
                .iter()
                .any(|window| window.on_screen && window.width == 240.0)
        },
        "the window kept the refused size",
    );
    // Restored, the window is not offered the refused size again. The helper compares the window's
    // size with the editor's before it answers whether the editor is open.
    let count = refused(&mut chain);
    assert!(chain.editor_open(0).unwrap());
    assert_eq!(refused(&mut chain), count);
    chain.close_editor(0).unwrap();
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
    let pid = chain.helper_monitor().process_id();
    assert_eq!(synth_editor(pid), None);
    chain.open_editor_without_focus(0).unwrap();
    expect(&mut chain, true, Some(true));
    // The plugin's own window is not one the chain knows.
    assert_eq!(chain.editor_window(0).unwrap(), None);
    // The host's own window stays hidden behind a floating editor.
    assert!(
        windows(pid)
            .iter()
            .all(|window| window.width == SYNTH_EDITOR_WIDTH || !window.on_screen)
    );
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
    let mut chain = spawn(&[
        fixture(
            PluginFormat::Clap,
            "plughost-test-synth",
            "com.studio.plughost.test-synth",
        ),
        delay_variant(PluginFormat::Clap, "resizable"),
    ]);
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::None, &[Layout::Stereo; 2])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    chain.open_editor_without_focus(0).unwrap();
    expect(&mut chain, true, Some(true));
    request(&mut chain, 0);
    expect(&mut chain, true, Some(false));
    // The synth cannot save its state, so preparing again reopens its editor in place.
    chain.prepare_audio(&config).unwrap();
    // The window server takes the helper's windows in the order it shows them: once it lists the
    // other editor's, it would list the synth's, had preparing shown it again.
    chain.open_editor_without_focus(1).unwrap();
    let pid = chain.helper_monitor().process_id();
    wait(
        &mut chain,
        |_| {
            windows(pid)
                .iter()
                .any(|window| window.on_screen && window.width != SYNTH_EDITOR_WIDTH)
        },
        "the other editor's window never showed",
    );
    assert_eq!(synth_editor(pid), Some(false));
    assert!(chain.editor_open(0).unwrap());
    chain.close_editor(1).unwrap();
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs scripts/build-helper.sh and a desktop session"]
fn an_editor_keeps_its_window_when_its_state_is_restored() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[audio_unit(AU_DELAY)]);
    prepare(&mut chain);
    let pid = chain.helper_monitor().process_id();
    let shown = || -> Vec<Window> {
        windows(pid)
            .into_iter()
            .filter(|window| window.on_screen)
            .collect()
    };
    chain.open_editor_without_focus(0).unwrap();
    wait(
        &mut chain,
        |_| !shown().is_empty(),
        "the Audio Unit's editor window never showed",
    );
    let before = shown();
    let state = chain.save_state(0, StatePurpose::Project).unwrap();
    chain
        .restore_state(0, &state, StatePurpose::Project)
        .unwrap();
    assert!(chain.editor_open(0).unwrap());
    // The new instance's editor is in the same window, at the same place and size.
    assert_eq!(shown(), before);
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn a_hidden_helper_keeps_its_editors_open() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    let pid = chain.helper_monitor().process_id();
    let shown = || windows(pid).iter().any(|window| window.on_screen);
    chain.open_editor_without_focus(0).unwrap();
    wait(&mut chain, |_| shown(), "the editor window never showed");
    act(&mut chain, 1);
    wait(
        &mut chain,
        |_| !shown(),
        "the hidden helper's window stayed on screen",
    );
    assert!(chain.editor_open(0).unwrap());
    // A window shown again holds the editor still: one closed while hidden would be gone.
    act(&mut chain, 2);
    wait(
        &mut chain,
        |_| shown(),
        "the editor window did not come back",
    );
    assert!(chain.editor_open(0).unwrap());
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn an_editor_whose_window_the_user_closes_is_closed() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    let pid = chain.helper_monitor().process_id();
    chain.open_editor_without_focus(0).unwrap();
    wait(
        &mut chain,
        |_| windows(pid).iter().any(|window| window.on_screen),
        "the editor window never showed",
    );
    act(&mut chain, 3);
    wait(
        &mut chain,
        |chain| {
            !chain.editor_open(0).unwrap() && windows(pid).iter().all(|window| !window.on_screen)
        },
        "the closed window's editor stayed open",
    );
}

#[test]
#[ignore = "needs scripts/build-helper.sh and a desktop session"]
fn an_audio_unit_view_shows_in_a_window_that_fits_it_and_reopens() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[audio_unit(AU_DELAY)]);
    prepare(&mut chain);
    let pid = chain.helper_monitor().process_id();
    let mut sizes = Vec::new();
    for _ in 0..2 {
        chain.open_editor_without_focus(0).unwrap();
        wait(
            &mut chain,
            |chain| {
                chain.editor_open(0).unwrap() && windows(pid).iter().any(|window| window.on_screen)
            },
            "the Audio Unit's editor window never showed",
        );
        let shown: Vec<_> = windows(pid)
            .into_iter()
            .filter(|window| window.on_screen)
            .map(|window| (window.width, window.height))
            .collect();
        assert_eq!(shown.len(), 1, "{shown:?}");
        sizes.push(shown[0]);
        chain.close_editor(0).unwrap();
        wait(
            &mut chain,
            |chain| {
                !chain.editor_open(0).unwrap()
                    && windows(pid).iter().all(|window| !window.on_screen)
            },
            "the Audio Unit's editor window stayed on screen",
        );
    }
    // The window takes the view's size, not the 400 × 300 content it is created with, and a
    // reopened view is the same.
    assert_ne!(sizes[0].0, 400.0, "{sizes:?}");
    assert_eq!(sizes[0], sizes[1]);
}

/// A chain of the delay fixture's editor variant, started by `helper` as a regular application while
/// its editor is open.
fn regular(helper: &std::path::Path) -> Chain {
    let mut options = SpawnOptions::default();
    options.regular_app = true;
    let slot = ChainSlot::new(delay_variant(PluginFormat::Clap, "editor"));
    Chain::spawn(helper, &[slot], &options).unwrap()
}

/// Waits until the chain's helper is a regular application, or a background one.
fn expect_regular(chain: &mut Chain, regular: bool) {
    let pid = chain.helper_monitor().process_id();
    wait(
        chain,
        |_| application(pid).1 == regular,
        &format!("expected the helper to be a regular application: {regular}"),
    );
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn a_helper_is_a_regular_application_only_as_asked_and_while_an_editor_is_open() {
    let _editor = support::editor_test();
    let bare = target().join("helper/plughost-helper");
    let mut chain = regular(&bare);
    let pid = chain.helper_monitor().process_id();
    let (made, _) = application(pid);
    assert_eq!(made, "com.studio.plughost.editor");
    expect_regular(&mut chain, false);

    let front = frontmost();
    chain.open_editor_without_focus(0).unwrap();
    expect_regular(&mut chain, true);
    assert_eq!(frontmost(), front);
    // The Dock's quit closes the editor alone.
    quit(pid, None);
    wait(
        &mut chain,
        |chain| !chain.editor_open(0).unwrap(),
        "the quit did not close the editor",
    );
    expect_regular(&mut chain, false);
    chain.save_state(0, StatePurpose::Project).unwrap();

    // A recovered chain keeps the mode.
    let mut recovered = chain.recover(&initial(&chain)).unwrap();
    recovered.open_editor_without_focus(0).unwrap();
    expect_regular(&mut recovered, true);
    drop((chain, recovered));

    // A helper in a bundle keeps its own, and one not asked to stays in the background.
    let mut bundled = regular(&helper());
    let mut background = spawn(&[delay_variant(PluginFormat::Clap, "editor")]);
    bundled.open_editor_without_focus(0).unwrap();
    background.open_editor_without_focus(0).unwrap();
    expect_regular(&mut bundled, true);
    let own = |chain: &Chain| application(chain.helper_monitor().process_id());
    assert_eq!(own(&bundled).0, "com.studio.plughost.helper");
    assert_eq!(
        own(&background),
        ("com.studio.plughost.helper".to_owned(), false)
    );
}

#[test]
#[ignore = "needs helper and delay fixtures and a desktop session"]
fn the_end_of_the_session_closes_the_editor_leaves_time_to_save_and_ends_the_helper() {
    let _editor = support::editor_test();
    let mut chain = regular(&target().join("helper/plughost-helper"));
    let monitor = chain.helper_monitor();
    chain.open_editor_without_focus(0).unwrap();
    quit(monitor.process_id(), Some(b"rlgo"));
    wait(
        &mut chain,
        |chain| !chain.editor_open(0).unwrap(),
        "the end of the session did not close the editor",
    );
    chain.save_state(0, StatePurpose::Project).unwrap();
    assert!(monitor.wait_for_exit(HANG).unwrap().success());
    assert_eq!(monitor.end_reason(), Some(FailureKind::Crashed));
}
