//! An Audio Unit `.component` bundle that is not installed, through a real helper: scanned,
//! loaded, processed, and its editor opened. Build the helper and the test plugins first (see
//! `support`).
#![cfg(target_os = "macos")]

use plughost::{FailureKind, PluginFormat, PluginRef, Scanner};

mod support;

use support::desktop::{wait, windows};
use support::{block, prepare, spawn};

/// 'aufx' 'ptau' 'Plgh'
const CLASS_ID: &str = "6175667870746175506C6768";
/// The test unit's editor view.
const EDITOR_WIDTH: f64 = 400.0;
/// The size the view of the growing-view variant grows to once placed.
const GROWN: (u32, u32) = (480, 240);

/// The one unit of the test bundle `name`, scanned.
fn scanned(name: &str) -> PluginRef {
    let cache = tempfile::tempdir().unwrap();
    let scanned = Scanner::new(&support::helper(), &cache.path().join("cache.json"))
        .inspect(&support::plugins().join(format!("{name}.component")))
        .unwrap();
    let plugins = scanned.plugins();
    let [(plugin, _)] = plugins.as_slice() else {
        panic!("expected one class, scanned {:?}", scanned.outcome);
    };
    plugin.clone()
}

#[test]
#[ignore = "needs helper and AU test bundle fixtures and a desktop session"]
fn an_uninstalled_bundle_is_scanned_loaded_processed_and_edited() {
    let _serial = support::editor_test();
    let bundle = support::plugins().join("plughost-test-au.component");
    let cache = tempfile::tempdir().unwrap();
    let scanned = Scanner::new(&support::helper(), &cache.path().join("cache.json"))
        .inspect(&bundle)
        .unwrap();
    let plugins = scanned.plugins();
    let [(plugin, class)] = plugins.as_slice() else {
        panic!("expected one class, scanned {:?}", scanned.outcome);
    };
    assert_eq!(plugin.id().format(), PluginFormat::AudioUnit);
    assert_eq!(plugin.id().class_id().as_str(), CLASS_ID);
    assert_eq!(plugin.bundle(), Some(bundle.as_path()));
    assert_eq!(class.name, "test AU");

    let mut chain = spawn(std::slice::from_ref(plugin));
    prepare(&mut chain);
    assert_eq!(block(&mut chain, 256, 0.25), vec![0.25; 256]);

    chain.open_editor_without_focus(0).unwrap();
    let pid = chain.helper_monitor().process_id();
    wait(
        &mut chain,
        |_| {
            windows(pid)
                .iter()
                .any(|window| window.width == EDITOR_WIDTH && window.on_screen)
        },
        "expected the test unit's editor window",
    );
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and AU test bundle fixtures and a desktop session"]
fn the_editor_window_follows_a_size_the_view_takes_itself() {
    // The unit also reports its Cocoa view's size uneven, and refuses to write that many bytes
    // into a buffer of whole pointers.
    let _serial = support::editor_test();
    let mut chain = spawn(&[scanned("plughost-test-au-growing-view")]);
    chain.open_editor_without_focus(0).unwrap();
    let pid = chain.helper_monitor().process_id();
    wait(
        &mut chain,
        |chain| {
            chain.editor_size(0).unwrap() == Some(GROWN)
                && windows(pid)
                    .iter()
                    .any(|window| window.width == f64::from(GROWN.0) && window.on_screen)
        },
        "expected the editor window at the size the view grew to",
    );
    chain.close_editor(0).unwrap();
}

#[test]
#[ignore = "needs helper and AU test bundle fixtures and a desktop session"]
fn a_version_2_unit_without_a_view_has_no_editor() {
    let _serial = support::editor_test();
    let mut chain = spawn(&[scanned("plughost-test-au-no-view")]);
    let error = chain.open_editor_without_focus(0).unwrap_err();
    assert_eq!(error.kind(), FailureKind::Unsupported, "{error}");
}

#[test]
#[ignore = "needs helper and AU test bundle fixtures"]
fn a_preset_keeps_the_project_when_the_unit_needs_allocation_to_read_either() {
    use plughost::StatePurpose;
    // The headless unit's preset sets its gain, leaving its latency to the project.
    let plugins = [scanned("plughost-test-au-no-view")];
    let mut chain = spawn(&plugins);
    prepare(&mut chain);
    chain.set_parameter(0, 0, 0.25).unwrap();
    let bytes = chain.export_preset(0).unwrap();
    let preset = chain.save_state(0, StatePurpose::Preset).unwrap();
    let mut check = |apply: &dyn Fn(&mut plughost::Chain) -> Result<(), plughost::Error>| {
        chain.set_parameter(0, 0, 0.5).unwrap();
        chain.set_parameter(0, 1, 0.125).unwrap();
        apply(&mut chain).unwrap();
        assert_eq!(chain.latency(), 128);
        assert_eq!(chain.parameter_value(0, 0).unwrap(), Some(0.25));
    };
    check(&|chain| chain.import_preset_file(0, std::path::Path::new("Quiet.aupreset"), &bytes));
    check(&|chain| chain.import_preset(0, &bytes));
    check(&|chain| chain.restore_state(0, &preset, StatePurpose::Preset));

    // Even the active instance can be waiting for its first allocation when the
    // application loads a project and then chooses a preset.
    chain.set_parameter(0, 0, 0.5).unwrap();
    let project = chain.save_state(0, StatePurpose::Project).unwrap();
    let mut unprepared = spawn(&plugins);
    unprepared
        .restore_state(0, &project, StatePurpose::Project)
        .unwrap();
    unprepared.import_preset(0, &bytes).unwrap();
    prepare(&mut unprepared);
    assert_eq!(unprepared.latency(), 128);
    assert_eq!(unprepared.parameter_value(0, 0).unwrap(), Some(0.25));
}

#[test]
#[ignore = "needs helper and AU test bundle fixtures"]
fn an_au_nickname_survives_replacement_and_recovery_until_cleared() {
    let mut chain = spawn(&[scanned("plughost-test-au-no-view")]);
    prepare(&mut chain);
    let project = chain
        .save_state(0, plughost::StatePurpose::Project)
        .unwrap();
    let nickname = Some("Lead 보컬");
    chain.au_set_nickname(0, nickname).unwrap();
    chain
        .restore_state(0, &project, plughost::StatePurpose::Project)
        .unwrap();
    assert_eq!(chain.au_nickname(0).unwrap().as_deref(), nickname);
    let slots = chain.snapshot().unwrap().slots;
    let mut recovered = chain.recover(&slots).unwrap();
    assert_eq!(recovered.au_nickname(0).unwrap().as_deref(), nickname);
    recovered.au_set_nickname(0, None).unwrap();
    recovered
        .restore_state(0, &project, plughost::StatePurpose::Project)
        .unwrap();
    assert_eq!(recovered.au_nickname(0).unwrap(), None);
}
