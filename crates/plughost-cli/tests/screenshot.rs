//! `plughost screenshot` on the repository's test plugins, with the command serving as its own
//! helper. Build the test plugins with `scripts/build-test-plugins.sh` (`.ps1` on Windows) first.
//! On macOS the test needs screen recording permission for the process that runs it.

#![cfg(any(target_os = "macos", windows))]

use std::fs::File;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::Value;

mod schema;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts), a display and, on macOS, screen recording permission"]
fn the_editor_s_window_is_saved_as_a_png_file_of_the_size_reported() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("editor.png");
    let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("screenshot")
        .arg(plugins().join("plughost-test-editor.clap"))
        .arg("--out")
        .arg(&file)
        .args(["--wait", "500", "--json"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let taken: Value = schema::parsed("screenshot", &output.stdout);
    assert_eq!(taken["slot"], 0);

    let mut decoder = png::Decoder::new(std::io::BufReader::new(File::open(&file).unwrap()))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; decoder.output_buffer_size().unwrap()];
    let frame = decoder.next_frame(&mut pixels).unwrap();
    assert_eq!(u64::from(frame.width), taken["width"].as_u64().unwrap());
    assert_eq!(u64::from(frame.height), taken["height"].as_u64().unwrap());
    assert!(frame.width > 0 && frame.height > 0);
    assert_eq!(frame.color_type, png::ColorType::Rgba);
    // The editor draws over the window's own background: a picture taken before it drew, or
    // that failed to read the window, has one colour.
    let pixels = &pixels[..frame.buffer_size()];
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel != &pixels[..4])
    );
}

#[test]
fn a_screenshot_that_fails_leaves_the_file_already_at_the_output_and_no_other() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("kept.png");
    std::fs::write(&file, "an earlier picture").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("screenshot")
        .arg(directory.path().join("missing.clap"))
        .arg("--out")
        .arg(&file)
        .arg("--json")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(schema::parsed("screenshot", &output.stdout)["error"].is_object());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "an earlier picture"
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}
