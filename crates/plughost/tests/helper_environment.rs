//! The environment the application gives its scan and chain helpers.
use std::ffi::OsString;
use std::path::Path;

use plughost::{Chain, ChainSlot, PluginFormat, ScanOutcome, Scanner, SpawnOptions};

mod support;

use support::{delay_variant, helper};

/// The variable the support-folder fixture finds its support folder from, set to `home`.
fn environment(home: &Path) -> Vec<(OsString, OsString)> {
    let name = if cfg!(windows) { "APPDATA" } else { "HOME" };
    vec![(OsString::from(name), home.as_os_str().to_owned())]
}

/// The helper processes that loaded the fixture with `home` as their support location, none of
/// which passes on to the programs it starts that it is a helper.
fn loads(home: &Path) -> usize {
    let folder = if cfg!(windows) {
        home.to_path_buf()
    } else {
        home.join("Library/Application Support")
    };
    let log = std::fs::read_to_string(folder.join("plughost-test/load.log")).unwrap_or_default();
    assert!(log.lines().all(|line| line.ends_with(" false")), "{log}");
    log.lines().count()
}

#[test]
#[ignore = "needs helper and the support-folder fixture (.ps1 or .sh build scripts)"]
fn scan_and_chain_helpers_take_the_environment_given() {
    // The helper does this alike for every format.
    let format = PluginFormat::Clap;
    let home = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let plugin = delay_variant(format, "support-folder");
    let bundle = plugin.bundle().unwrap().to_path_buf();

    let scan = Scanner::new(&helper(), &cache.path().join("cache.json"))
        .environment(environment(home.path()))
        .inspect(&bundle)
        .unwrap();
    assert!(matches!(scan.outcome, ScanOutcome::Found(_)), "{scan:?}");
    assert_eq!(loads(home.path()), 1, "{format:?} scan");

    let mut options = SpawnOptions::default();
    options.environment = environment(home.path());
    let chain = Chain::spawn(&helper(), &[ChainSlot::new(plugin)], &options).unwrap();
    assert_eq!(loads(home.path()), 2, "{format:?} chain");

    let slots: Vec<ChainSlot> = chain
        .references()
        .iter()
        .cloned()
        .map(ChainSlot::from)
        .collect();
    let recovered = chain.recover(&slots).unwrap();
    assert_eq!(loads(home.path()), 3, "{format:?} recovered chain");
    drop((chain, recovered));
}
