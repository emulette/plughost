//! `plughost run` on the repository's test plugins, through the default output device, with the
//! command serving as its own helper. Build the test plugins with `scripts/build-test-plugins.sh`
//! (`.ps1` on Windows) first.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use plughost::PluginState;

/// CLAP's transport flags (`clap_transport_flags`).
const HAS_TEMPO: u32 = 1 << 0;
const HAS_BEATS_TIMELINE: u32 = 1 << 1;
const HAS_SECONDS_TIMELINE: u32 = 1 << 2;
const HAS_TIME_SIGNATURE: u32 = 1 << 3;
const IS_PLAYING: u32 = 1 << 4;
/// The `transport` fixture's own flag: a transport came.
const RECEIVED: u32 = 1 << 31;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

/// Runs `bundle` with the editor closed and input that ends at once, as from a script.
fn run(bundle: &str, arguments: &[&str], state: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("run")
        .arg(plugins().join(bundle))
        .arg("--no-editor")
        .args(arguments)
        .arg("--state")
        .arg(state)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// The last transport the `transport` fixture processed with, from its state: flags, tempo,
/// meter, and song position in seconds and in beats.
struct Received {
    flags: u32,
    tempo: f64,
    meter: (u16, u16),
    seconds: f64,
    beats: f64,
}

fn received(state: &Path) -> Received {
    let state = PluginState::from_bytes(&std::fs::read(state).unwrap()).unwrap();
    // The gain comes first, then the transport.
    let bytes = &state.component()[8..];
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let u16_at = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
    Received {
        flags: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
        tempo: f64_at(4),
        meter: (u16_at(12), u16_at(14)),
        seconds: f64_at(16),
        beats: f64_at(24),
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and an output device"]
fn a_timed_run_ends_after_its_seconds_and_saves_the_state() {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("delay.plughost-state");
    let started = Instant::now();
    // Input that ends at once, as from a script, does not end a timed run.
    let output = run("plughost-test-delay.clap", &["--seconds", "2"], &state);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(started.elapsed() >= Duration::from_secs(2));
    assert!(state.exists());
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and an output device"]
fn the_plugin_plays_with_a_transport_that_plays_at_the_tempo_and_meter_given() {
    let directory = tempfile::tempdir().unwrap();
    for (arguments, tempo, meter) in [
        (&[][..], 120.0, (4, 4)),
        (
            &["--tempo", "90", "--time-signature", "7/8"][..],
            90.0,
            (7, 8),
        ),
    ] {
        let state = directory.path().join("transport.plughost-state");
        let output = run(
            "plughost-test-transport.clap",
            &[arguments, &["--seconds", "2"]].concat(),
            &state,
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let received = received(&state);
        let wanted = RECEIVED
            | IS_PLAYING
            | HAS_TEMPO
            | HAS_BEATS_TIMELINE
            | HAS_SECONDS_TIMELINE
            | HAS_TIME_SIGNATURE;
        assert_eq!(received.flags & wanted, wanted, "{:#x}", received.flags);
        assert_eq!((received.tempo, received.meter), (tempo, meter));
        // Two seconds of playing moved the position on from the first frame.
        assert!(received.seconds > 1.0, "{}", received.seconds);
        assert!(
            (received.beats - received.seconds * tempo / 60.0).abs() < 1e-3,
            "{} beats at {} seconds",
            received.beats,
            received.seconds
        );
    }
}

#[test]
fn a_tempo_or_time_signature_the_transport_cannot_carry_is_a_usage_error() {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("unused.plughost-state");
    for arguments in [
        &["--tempo", "0"][..],
        &["--tempo", "fast"],
        &["--time-signature", "0/4"],
        &["--time-signature", "3/5"],
        &["--time-signature", "4"],
    ] {
        let output = run("plughost-test-transport.clap", arguments, &state);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(
            message.contains("the tempo must be") || message.contains("the time signature must be"),
            "{arguments:?}: {message}"
        );
        assert!(!state.exists());
    }
}
