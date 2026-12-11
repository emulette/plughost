//! `plughost edit` on the repository's test plugins, with the command serving as its own helper.
//! Build the test plugins with `scripts/build-test-plugins.sh` (`.ps1` on Windows) first.

#![cfg(any(target_os = "macos", windows))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

mod schema;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

/// Edits `bundle` with `arguments` in `directory`, with input that ends at once, as from a script.
fn edit(bundle: &str, arguments: &[&str], directory: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("edit")
        .arg(plugins().join(bundle))
        .args(arguments)
        .current_dir(directory)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and a display"]
fn the_editor_stays_open_for_its_seconds_and_the_state_file_restores_and_saves() {
    let directory = tempfile::tempdir().unwrap();
    let started = Instant::now();
    // Input that ends at once leaves the editor open; without `--state` no file is written.
    let opened = stdout(&edit(
        "plughost-test-editor.clap",
        &["--seconds", "2"],
        directory.path(),
    ));
    assert!(started.elapsed() >= Duration::from_secs(2));
    assert!(opened.contains("editor open"), "{opened}");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);

    let state = directory.path().join("editor.plughost-state");
    let state_argument = state.to_str().unwrap();
    // With `--json`, what the edit did is one object on stdout.
    let saved = schema::parsed(
        "edit",
        stdout(&edit(
            "plughost-test-editor.clap",
            &["--seconds", "1", "--state", state_argument, "--json"],
            directory.path(),
        ))
        .as_bytes(),
    );
    assert_eq!(saved["schema"], 1);
    assert_eq!(saved["restored"], serde_json::Value::Null);
    assert_eq!(saved["ended"], "seconds");
    assert_eq!(saved["saved"], state_argument);
    assert!(state.exists());
    // The lines for people go to stderr then.
    let output = edit(
        "plughost-test-editor.clap",
        &["--seconds", "1", "--state", state_argument, "--json"],
        directory.path(),
    );
    let restored = schema::parsed("edit", stdout(&output).as_bytes());
    assert_eq!(restored["restored"], state_argument);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("state restored from"), "{stderr}");
    assert!(stderr.contains("state saved to"), "{stderr}");
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and a display"]
fn a_plugin_without_an_editor_cannot_be_edited() {
    let directory = tempfile::tempdir().unwrap();
    // The test plugins' VST3 builds have no editor.
    let output = edit(
        "plughost-test-editor.vst3",
        &["--seconds", "1", "--json"],
        directory.path(),
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(schema::parsed("edit", &output.stdout)["error"].is_object());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("could not open the plugin's editor"),
        "{stderr}"
    );
}
