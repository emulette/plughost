//! `plughost scan` and `plughost list` on a folder of the repository's test plugins, with the
//! command serving as its own helper. Build the test plugins with `scripts/build-test-plugins.sh`
//! (`.ps1` on Windows) first.

use std::path::{Path, PathBuf};
use std::process::Command;

mod schema;
mod support;

use support::copy;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

/// The JSON `plughost <command> --json` prints for `folder`, keeping its cache in `cache`.
fn run(command: &str, folder: &Path, cache: &Path) -> serde_json::Value {
    run_with(command, &[], folder, cache)
}

/// As [`run`], with `options` too.
fn run_with(command: &str, options: &[&str], folder: &Path, cache: &Path) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg(command)
        .args(options)
        .args(["--json", "--folder"])
        .arg(folder)
        .arg("--cache")
        .arg(cache)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    schema::parsed(command, &output.stdout)
}

/// The `(format, id)` of each listed class in a bundle, leaving out the Audio Units of the
/// system registry.
fn listed(listing: &serde_json::Value) -> Vec<(String, String)> {
    let mut classes: Vec<(String, String)> = listing["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|plugin| plugin.get("path").is_some())
        .map(|plugin| {
            (
                plugin["class"]["format"].as_str().unwrap().to_owned(),
                plugin["class"]["id"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    classes.sort();
    classes
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn list_names_what_scan_found_and_keeps_in_its_cache() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("plugins");
    std::fs::create_dir(&folder).unwrap();
    for bundle in [
        "plughost-test-delay.clap",
        "plughost-test-crash-on-scan.clap",
    ] {
        copy(&plugins().join(bundle), &folder.join(bundle));
    }
    let cache = directory.path().join("cache").join("scan-cache.json");

    // Before a scan, a CLAP bundle's classes are not known without loading it.
    let before = run("list", &folder, &cache);
    assert_eq!(listed(&before), []);
    assert_eq!(before["not_inspected"].as_array().unwrap().len(), 2);

    let scanned = run("scan", &folder, &cache);
    let mut outcomes: Vec<&str> = scanned["bundles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bundle| bundle["outcome"].as_str().unwrap())
        .collect();
    outcomes.sort_unstable();
    assert_eq!(outcomes, ["crashed", "found"]);
    assert!(cache.exists());

    let after = run("list", &folder, &cache);
    let delay = (
        "clap".to_owned(),
        "com.studio.plughost.test-delay.79000001".to_owned(),
    );
    assert_eq!(listed(&after), [delay]);
    let bundled: Vec<&serde_json::Value> = after["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|plugin| plugin.get("path").is_some())
        .collect();
    assert_eq!(bundled[0]["class"]["url"], "https://example.org/delay");
    assert_eq!(bundled[0]["class"]["description"], "A test delay");
    assert_eq!(
        bundled[0]["path"],
        folder
            .join("plughost-test-delay.clap")
            .display()
            .to_string()
    );
    assert_eq!(after["not_inspected"], serde_json::json!([]));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_bundle_skipped_for_failing_is_loaded_again_only_by_a_retry() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("plugins");
    std::fs::create_dir(&folder).unwrap();
    let bundle = "plughost-test-crash-on-scan.clap";
    copy(&plugins().join(bundle), &folder.join(bundle));
    let cache = directory.path().join("scan-cache.json");
    // Each scan's options with the failures in a row and the exclusion it reports.
    for (options, failures, excluded) in [
        (&["--retry"][..], 1, false),
        // The scan itself loads it, and a retry does not do so again.
        (&["--retry"], 2, true),
        (&[], 2, true),
        (&["--retry"], 3, true),
    ] {
        let scanned = run_with("scan", options, &folder, &cache);
        let bundle = &scanned["bundles"][0];
        assert_eq!(bundle["outcome"], "crashed");
        assert_eq!(
            (&bundle["failures"], &bundle["excluded"]),
            (&failures.into(), &excluded.into())
        );
    }
}
