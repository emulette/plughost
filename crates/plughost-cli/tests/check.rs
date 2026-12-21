//! `plughost check` on the repository's test plugins, with the command serving as its own helper.
//! Build the test plugins with `scripts/build-test-plugins.sh` (`.ps1` on Windows) first.

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::Value;

mod messages;
mod schema;

use messages::message;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

fn check(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("check")
        .args(arguments)
        .output()
        .unwrap()
}

/// Checks a test plugin and returns the exit code and the JSON report.
fn report(bundle: &str) -> (i32, Value) {
    report_with(bundle, &[])
}

/// Checks a test plugin with more options and returns the exit code and the JSON report.
fn report_with(bundle: &str, options: &[&str]) -> (i32, Value) {
    let path = plugins().join(bundle);
    let mut arguments = vec![path.to_str().unwrap(), "--json", "--timeout", "3"];
    arguments.extend_from_slice(options);
    let output = check(&arguments);
    let report = schema::parsed("check", &output.stdout);
    (output.status.code().unwrap(), report)
}

/// Whether the report's first class has items with this name and all of them failed.
fn failed_everywhere(report: &Value, name: &str) -> bool {
    let statuses = statuses(report, name);
    !statuses.is_empty() && statuses.iter().all(|status| status == "failed")
}

/// The status of each item of the report's first class with this name.
fn statuses(report: &Value, name: &str) -> Vec<String> {
    report["classes"][0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["name"] == name)
        .map(|item| item["status"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn working_plugins_pass_every_item() {
    // Each item passes but those skipped for what the plugin lacks. The editor, which a machine
    // without a display skips, is left to the editor test.
    for (bundle, skipped) in [
        ("plughost-test-delay.vst3", &[][..]),
        ("plughost-test-delay.clap", &[]),
        ("plughost-test-synth.vst3", &[]),
        (
            "plughost-test-synth.clap",
            &["state (project)", "state (preset)"],
        ),
    ] {
        let (code, report) = report(bundle);
        assert_eq!(code, 0, "{bundle}: {report:#}");
        assert_eq!(report["passed"], true);
        assert_eq!(statuses(&report, "process").len(), 6);
        for item in report["classes"][0]["items"].as_array().unwrap() {
            let name = item["name"].as_str().unwrap();
            if name == "editor" {
                continue;
            }
            let expected = if skipped.contains(&name) {
                "skipped"
            } else {
                "passed"
            };
            assert_eq!(item["status"], expected, "{bundle}, {name}: {report:#}");
        }
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn crashes_and_hangs_fail_their_items_and_later_items_run_in_new_helpers() {
    for bundle in [
        "plughost-test-crash-in-process.vst3",
        "plughost-test-hang-in-process.clap",
    ] {
        let (code, report) = report(bundle);
        assert_eq!(code, 1, "{bundle}: {report:#}");
        assert_eq!(statuses(&report, "load"), ["passed"]);
        assert!(failed_everywhere(&report, "process"), "{report:#}");
        assert_eq!(statuses(&report, "latency"), ["failed"]);
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_state_that_keeps_only_an_edit_after_seven_it_leaves_out_is_restored() {
    let (_, report) = report("plughost-test-late-state.clap");
    for item in ["state (project)", "state (preset)"] {
        assert_eq!(statuses(&report, item), ["passed"], "{report:#}");
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn an_overflowing_latency_fails_processing() {
    let (code, report) = report("plughost-test-latency-overflow.vst3");
    assert_eq!(code, 1);
    assert!(failed_everywhere(&report, "process"), "{report:#}");
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_crash_while_scanning_fails_the_scan() {
    let (code, report) = report("plughost-test-crash-on-scan.clap");
    assert_eq!(code, 1);
    assert_eq!(report["scan"]["status"], "failed");
    assert_eq!(report["classes"], serde_json::json!([]));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_hang_while_scanning_fails_the_scan_after_the_timeout() {
    // An interactive scan would wait a day for someone to answer the plugin.
    let started = std::time::Instant::now();
    let (code, report) = report("plughost-test-hang-on-scan.clap");
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    assert_eq!(code, 1);
    assert_eq!(report["scan"]["status"], "failed");
    assert_eq!(report["classes"], serde_json::json!([]));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn midi_effects_have_kinds_of_their_own() {
    let bundles: &[(&str, &str)] = &[
        ("plughost-test-routing-note-effect.clap", "midi-effect"),
        #[cfg(target_os = "macos")]
        ("plughost-test-au-midi.component", "midi-effect"),
        #[cfg(target_os = "macos")]
        ("plughost-test-au-music.component", "music-effect"),
    ];
    for &(bundle, kind) in bundles {
        let (_, report) = report(bundle);
        assert_eq!(report["classes"][0]["kind"], kind, "{bundle}: {report:#}");
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the test plugins (.sh build script)"]
fn an_audio_unit_midi_processor_passes_by_the_events_it_outputs() {
    // The unit has a stereo output and no input, and sends back the MIDI it receives.
    let (code, report) = report("plughost-test-au-midi.component");
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(statuses(&report, "load"), ["passed"]);
    assert!(detail(&report, "process").contains(" 90 3C "), "{report:#}");
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_midi_effect_without_audio_passes_by_the_events_it_outputs() {
    let (code, report) = report("plughost-test-routing-note-effect.clap");
    assert_eq!(code, 0, "{report:#}");
    let items = report["classes"][0]["items"].as_array().unwrap();
    let process: Vec<&str> = items
        .iter()
        .filter(|item| item["name"] == "process")
        .map(|item| item["detail"].as_str().unwrap())
        .collect();
    assert_eq!(process.len(), 6);
    // The routing fixture plays the note an octave up, with a controller of the key it received.
    for detail in process {
        assert!(detail.contains("at 0 90 48 64, at 0 B0 14 3C"), "{detail}");
    }
}

/// A state file in the repository: `delay.plughost-state`, which the CLAP delay saved with its
/// gain at 0.25, or `delay-unreadable.plughost-state`, of the same class with the gain as a
/// 32-bit float, which the delay cannot read.
fn state_file(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/states")
        .join(name)
}

/// Checks the CLAP delay with a state file and returns the exit code and the JSON report.
fn report_with_state(bundle: &str, state: &str) -> (i32, Value) {
    let path = plugins().join(bundle);
    let state = state_file(state);
    let output = check(&[
        path.to_str().unwrap(),
        "--json",
        "--state",
        state.to_str().unwrap(),
    ]);
    let report = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    (output.status.code().unwrap(), report)
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_state_file_the_plugin_reads_restores_and_stays_the_same_saved_again() {
    let (code, report) = report_with_state("plughost-test-delay.clap", "delay.plughost-state");
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(statuses(&report, "state file"), ["passed"], "{report:#}");
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_state_file_the_plugin_cannot_read_fails() {
    let (code, report) = report_with_state(
        "plughost-test-delay.clap",
        "delay-unreadable.plughost-state",
    );
    assert_eq!(code, 1, "{report:#}");
    assert_eq!(statuses(&report, "state file"), ["failed"], "{report:#}");
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_state_file_of_another_plugin_is_a_usage_error() {
    let path = plugins().join("plughost-test-delay.vst3");
    let state = state_file("delay.plughost-state");
    let output = check(&[path.to_str().unwrap(), "--state", state.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(message("STATE_OTHER_PLUGIN")), "{stderr}");
}

#[test]
fn a_missing_bundle_is_a_usage_error() {
    let output = check(&["no-such-plugin.vst3"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the test plugins (.sh build script)"]
fn an_uninstalled_audio_unit_bundle_is_checked_and_its_faults_fail() {
    let (code, working) = report("plughost-test-au.component");
    assert_eq!(code, 0, "{working:#}");
    assert_eq!(working["classes"][0]["format"], "audio-unit");
    for bundle in [
        "plughost-test-au-crash.component",
        "plughost-test-au-hang.component",
    ] {
        let (code, report) = report(bundle);
        assert_eq!(code, 1, "{bundle}: {report:#}");
        assert_eq!(statuses(&report, "load"), ["passed"]);
        assert!(failed_everywhere(&report, "process"), "{report:#}");
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and a display"]
fn the_editor_opens_and_closes_and_a_plugin_without_one_skips_it() {
    let (code, with) = report("plughost-test-editor.clap");
    assert_eq!(code, 0, "{with:#}");
    assert_eq!(statuses(&with, "editor"), ["passed"]);
    // The test plugins' VST3 builds have no editor.
    let (code, without) = report("plughost-test-editor.vst3");
    assert_eq!(code, 0, "{without:#}");
    assert_eq!(statuses(&without, "editor"), ["skipped"]);
}

/// The detail of the report's first item with this name.
fn detail(report: &Value, name: &str) -> String {
    report["classes"][0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == name)
        .map(|item| item["detail"].as_str().unwrap().to_owned())
        .unwrap()
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn strict_fails_a_check_with_a_warning_and_keeps_the_item_a_warning() {
    // `hot` is louder than the delay, which the comparison warns of.
    let hot = plugins().join("plughost-test-hot.clap");
    let options = ["--compare", hot.to_str().unwrap(), "--strict"];
    let (code, strict) = report_with("plughost-test-delay.vst3", &options);
    assert_eq!(code, 1, "{strict:#}");
    assert_eq!(strict["passed"], false);
    assert_eq!(statuses(&strict, "compare"), ["warning"], "{strict:#}");
}

/// The details of the report's first class's `compare` items, with their statuses.
fn comparisons(report: &Value) -> Vec<(String, String)> {
    report["classes"][0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["name"] == "compare")
        .map(|item| {
            let field = |name: &str| item[name].as_str().unwrap().to_owned();
            (field("status"), field("detail"))
        })
        .collect()
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_class_compared_with_its_other_format_passes_and_one_that_sounds_otherwise_warns() {
    let compared = |bundle: &str| plugins().join(bundle).to_str().unwrap().to_owned();
    let (delay, hot, lfo) = (
        compared("plughost-test-delay.clap"),
        compared("plughost-test-hot.clap"),
        compared("plughost-test-lfo.clap"),
    );
    let options = ["--compare", &delay, "--compare", &hot, "--compare", &lfo];
    let (code, report) = report_with("plughost-test-delay.vst3", &options);
    assert_eq!(code, 0, "{report:#}");
    let comparisons = comparisons(&report);
    let statuses: Vec<_> = comparisons.iter().map(|(status, _)| status).collect();
    assert_eq!(statuses, ["passed", "warning", "warning"], "{report:#}");
    // `hot` is louder at the same latency; `lfo` has no latency and moves its gain.
    let (hot, lfo) = (&comparisons[1].1, &comparisons[2].1);
    assert!(
        hot.contains(message("OUTPUTS_DIFFER")) && !hot.contains(message("LATENCIES_DIFFER")),
        "{hot}"
    );
    assert!(lfo.contains("latencies 480 and 0 samples"), "{lfo}");
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_comparison_starts_each_class_from_the_state_file_that_belongs_to_it() {
    // The state, of the CLAP delay, lowers its gain, which the VST3 delay keeps at its default.
    let vst3 = plugins().join("plughost-test-delay.vst3");
    let state = state_file("delay.plughost-state");
    let options = [
        "--compare",
        vst3.to_str().unwrap(),
        "--compare-state",
        state.to_str().unwrap(),
    ];
    let (code, report) = report_with("plughost-test-delay.clap", &options);
    assert_eq!(code, 0, "{report:#}");
    let comparisons = comparisons(&report);
    assert_eq!(comparisons.len(), 1, "{report:#}");
    let (status, detail) = &comparisons[0];
    assert_eq!(status, "warning", "{detail}");
    assert!(
        detail.contains(message("OUTPUTS_DIFFER")) && detail.contains("from the state files given"),
        "{detail}"
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_comparison_state_file_of_neither_class_is_a_usage_error() {
    let path = plugins().join("plughost-test-delay.vst3");
    let hot = plugins().join("plughost-test-hot.clap");
    let state = state_file("delay.plughost-state");
    let output = check(&[
        path.to_str().unwrap(),
        "--compare",
        hot.to_str().unwrap(),
        "--compare-state",
        state.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(message("COMPARE_STATE_OTHER_PLUGIN")),
        "{stderr}"
    );
}
