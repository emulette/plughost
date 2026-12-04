//! `plughost check` on the repository's test plugins, with the command serving as its own helper.
//! Build the test plugins with `scripts/build-test-plugins.sh` (`.ps1` on Windows) first.

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::Value;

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
    let path = plugins().join(bundle);
    let output = check(&[path.to_str().unwrap(), "--json", "--timeout", "3"]);
    let report = serde_json::from_slice(&output.stdout).unwrap();
    (output.status.code().unwrap(), report)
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
    for bundle in [
        "plughost-test-delay.vst3",
        "plughost-test-delay.clap",
        "plughost-test-synth.vst3",
    ] {
        let (code, report) = report(bundle);
        assert_eq!(code, 0, "{bundle}: {report:#}");
        assert_eq!(report["schema"], 1);
        assert_eq!(report["stable"], false);
        assert_eq!(report["passed"], true);
        assert_eq!(statuses(&report, "process").len(), 6);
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
        assert_eq!(statuses(&report, "process"), ["failed"; 6]);
        assert_eq!(statuses(&report, "reset"), ["failed"]);
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn an_overflowing_latency_fails_processing() {
    let (code, report) = report("plughost-test-latency-overflow.vst3");
    assert_eq!(code, 1);
    assert_eq!(statuses(&report, "process"), ["failed"; 6]);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_reset_that_keeps_audio_fails() {
    let (code, report) = report("plughost-test-noop-reset.clap");
    assert_eq!(code, 1);
    assert_eq!(statuses(&report, "reset"), ["failed"]);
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
        assert_eq!(statuses(&report, "process"), ["failed"; 6]);
    }
}
