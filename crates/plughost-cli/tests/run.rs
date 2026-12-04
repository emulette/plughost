//! `plughost run` on the repository's test plugins, through the default output device, with the
//! command serving as its own helper. Build the test plugins with `scripts/build-test-plugins.sh`
//! (`.ps1` on Windows) first.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and an output device"]
fn a_timed_run_ends_after_its_seconds_and_saves_the_state() {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("delay.plughost-state");
    let started = Instant::now();
    // Input that ends at once, as from a script, does not end a timed run.
    let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("run")
        .arg(plugins().join("plughost-test-delay.clap"))
        .args(["--no-editor", "--seconds", "2", "--state"])
        .arg(&state)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(started.elapsed() >= Duration::from_secs(2));
    assert!(state.exists());
}
