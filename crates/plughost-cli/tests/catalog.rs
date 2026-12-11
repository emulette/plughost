//! `plughost scan` and `plughost list` on a folder of the repository's test plugins, with the
//! command serving as its own helper. Build the test plugins with `scripts/build-test-plugins.sh`
//! (`.ps1` on Windows) first.

use std::path::{Path, PathBuf};
use std::process::Command;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

/// Copies the file or bundle folder `source` to `destination`.
fn copy(source: &Path, destination: &Path) {
    if source.is_dir() {
        std::fs::create_dir_all(destination).unwrap();
        for entry in std::fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            copy(&entry.path(), &destination.join(entry.file_name()));
        }
    } else {
        std::fs::copy(source, destination).unwrap();
    }
}

/// The JSON `plughost <command> --json` prints for `folder`, keeping its cache in `cache`.
fn run(command: &str, folder: &Path, cache: &Path) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .args([command, "--json", "--folder"])
        .arg(folder)
        .arg("--cache")
        .arg(cache)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The `(format, id)` of each listed class.
fn listed(listing: &serde_json::Value) -> Vec<(String, String)> {
    let mut classes: Vec<(String, String)> = listing["plugins"]
        .as_array()
        .unwrap()
        .iter()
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
    assert_eq!(before["schema"], 1);
    assert_eq!(listed(&before), []);
    assert_eq!(before["not_inspected"].as_array().unwrap().len(), 2);

    let scanned = run("scan", &folder, &cache);
    assert_eq!(scanned["schema"], 1);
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
    assert_eq!(
        after["plugins"][0]["path"],
        folder
            .join("plughost-test-delay.clap")
            .display()
            .to_string()
    );
    assert_eq!(after["not_inspected"], serde_json::json!([]));
}
