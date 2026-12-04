//! An Audio Unit `.component` bundle that is not installed, through a real helper: scanned,
//! loaded, processed, and its editor opened. Build the helper and the test plugins first (see
//! `support`).
#![cfg(target_os = "macos")]

use plughost::{PluginFormat, Scanner};

mod support;

use support::desktop::{wait, windows};
use support::{block, prepare, spawn};

/// 'aufx' 'ptau' 'Plgh'
const CLASS_ID: &str = "6175667870746175506C6768";
/// The test unit's editor view.
const EDITOR_WIDTH: f64 = 400.0;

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
