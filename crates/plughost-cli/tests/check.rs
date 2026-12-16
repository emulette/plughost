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
    // without a display skips, is left to the editor tests.
    for (bundle, skipped) in [
        (
            "plughost-test-delay.vst3",
            &["bypass persistence", "process status"][..],
        ),
        ("plughost-test-delay.clap", &["bypass persistence"]),
        (
            "plughost-test-synth.vst3",
            &[
                "corrupt state",
                "host bypass",
                "bypass persistence",
                "block automation",
                "process status",
                "parameters",
            ],
        ),
        (
            "plughost-test-synth.clap",
            &[
                "state (project)",
                "state (preset)",
                "corrupt state",
                "host bypass",
                "bypass persistence",
                "block automation",
                "parameters",
            ],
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
        assert_eq!(statuses(&report, "reset"), ["failed"]);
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

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_whose_state_loses_its_bypass_fails_bypass_persistence() {
    let (_, kept) = report("plughost-test-routing.vst3");
    assert_eq!(
        statuses(&kept, "bypass persistence"),
        ["passed"],
        "{kept:#}"
    );
    // This build saves its bypass as off.
    let (code, lost) = report("plughost-test-routing-forgets-bypass.vst3");
    assert_eq!(code, 1, "{lost:#}");
    assert_eq!(statuses(&lost, "bypass persistence"), ["failed"]);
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
    assert_eq!(statuses(&report, "determinism"), ["passed"]);
    assert_eq!(statuses(&report, "host bypass"), ["skipped"]);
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

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the test plugins (.sh build script)"]
fn an_audio_unit_that_takes_values_outside_their_ranges_from_a_state_fails() {
    // The unit takes the state whose data has a byte flipped without a refusal, and keeps the
    // state's values, one outside its range, in its parameters.
    let (code, report) = report("plughost-test-au-keep.component");
    assert_eq!(code, 1, "{report:#}");
    assert_eq!(statuses(&report, "corrupt state"), ["failed"]);
    let detail = detail(&report, "corrupt state");
    assert!(
        detail.contains("property list data with bytes flipped") && detail.contains("outside"),
        "{report:#}"
    );
}

#[cfg(any(target_os = "macos", windows))]
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and a display"]
fn an_editor_that_reports_another_size_than_it_took_warns() {
    // This editor takes any size and reports it, in a window the screen keeps smaller than the
    // largest size asked.
    let (code, honest) = report("plughost-test-resizable.clap");
    assert_eq!(code, 0, "{honest:#}");
    assert_eq!(statuses(&honest, "editor"), ["passed"]);
    assert!(
        detail(&honest, "editor").contains("asked 1x1"),
        "{honest:#}"
    );
    let (code, refusing) = report("plughost-test-editor.clap");
    assert_eq!(code, 0, "{refusing:#}");
    assert_eq!(statuses(&refusing, "editor"), ["passed"]);
    // The test plugins' VST3 builds have no editor.
    let (code, without) = report("plughost-test-editor.vst3");
    assert_eq!(code, 0, "{without:#}");
    assert_eq!(statuses(&without, "editor"), ["skipped"]);
    let (code, lying) = report("plughost-test-lying-size.clap");
    assert_eq!(code, 0, "{lying:#}");
    assert_eq!(statuses(&lying, "editor"), ["warning"]);
}

#[cfg(any(target_os = "macos", windows))]
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and a display"]
fn the_editor_item_closes_a_resized_editor_at_its_initial_size() {
    let (code, report) = report("plughost-test-resizable.clap");
    assert_eq!(code, 0, "{report:#}");
    let detail = detail(&report, "editor");
    let after = |label: &str| {
        let start = detail.find(label).map(|at| at + label.len());
        start.map(|start| detail[start..].split([',', ';']).next().unwrap().to_owned())
    };
    let size = |label: &str| {
        let text = after(label).unwrap_or_else(|| panic!("no {label:?} in {detail}"));
        let (width, height) = text.split_once('x').unwrap();
        (
            width.parse::<u32>().unwrap(),
            height.parse::<u32>().unwrap(),
        )
    };
    // The Windows build of the editor starts narrower than a captioned window can be, so the
    // initial size comes back as far as the system lets a window shrink: the size it took for 1x1.
    let initial = size("initial size ");
    let smallest = size("asked 1x1, took ");
    let expected = (initial.0.max(smallest.0), initial.1.max(smallest.1));
    assert_eq!(size("restored to "), expected, "{detail}");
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
fn output_that_depends_on_block_sizes_or_harms_ears_is_reported() {
    // `faint-steps` differs between block sizes by 2^-16 of its level, as rounding amplified by a
    // recursive path may.
    let (_, faint) = report("plughost-test-faint-steps.clap");
    assert_eq!(statuses(&faint, "block sizes"), ["passed"], "{faint:#}");
    // `ringing` reports the tail in which it falls 60 dB, and rings on below that after it.
    let (_, ringing) = report("plughost-test-ringing.clap");
    assert_eq!(statuses(&ringing, "output"), ["passed"], "{ringing:#}");
    // Warnings leave the check passed.
    for (bundle, name, warned) in [
        (
            "plughost-test-block-steps.clap",
            "block sizes",
            "block sizes",
        ),
        ("plughost-test-dc.clap", "output", "DC offset"),
        (
            "plughost-test-endless.clap",
            "output",
            "after the reported tail",
        ),
    ] {
        let (code, report) = report(bundle);
        assert_eq!(code, 0, "{bundle}: {report:#}");
        assert_eq!(report["passed"], true);
        assert_eq!(statuses(&report, name), ["warning"], "{bundle}: {report:#}");
        assert!(
            detail(&report, name).contains(warned),
            "{bundle}: {report:#}"
        );
    }
    let (code, hot) = report("plughost-test-hot.clap");
    assert_eq!(code, 1, "{hot:#}");
    assert_eq!(statuses(&hot, "output"), ["failed"]);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn output_that_depends_on_block_sizes_only_under_automation_is_reported() {
    // Output that depends on the block sizes without automation warns once, in `block sizes`.
    let (_, steps) = report("plughost-test-block-steps.clap");
    assert_eq!(statuses(&steps, "block sizes"), ["warning"], "{steps:#}");
    assert_eq!(
        statuses(&steps, "block automation"),
        ["skipped"],
        "{steps:#}"
    );
    let (code, report) = report("plughost-test-block-start-automation.clap");
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(statuses(&report, "block sizes"), ["passed"], "{report:#}");
    assert_eq!(
        statuses(&report, "block automation"),
        ["warning"],
        "{report:#}"
    );
    assert!(
        detail(&report, "block automation").contains("\"Gain\""),
        "{report:#}"
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn output_that_differs_between_renders_after_a_reset_is_reported() {
    // A latency announced while processing applies at the reset, which the render removes.
    let (_, changing) = report("plughost-test-latency-change.vst3");
    assert_eq!(
        statuses(&changing, "determinism"),
        ["passed"],
        "{changing:#}"
    );
    // A reset that failed fails once, in `reset`.
    let (_, failing) = report("plughost-test-reset-failure.vst3");
    assert_eq!(statuses(&failing, "reset"), ["failed"], "{failing:#}");
    assert_eq!(
        statuses(&failing, "determinism"),
        ["skipped"],
        "{failing:#}"
    );
    // `lfo`, without latency, moves its gain at 1 Hz from where the last render left it.
    for bundle in [
        "plughost-test-unseeded-noise.clap",
        "plughost-test-lfo.clap",
    ] {
        let (code, report) = report(bundle);
        assert_eq!(code, 0, "{bundle}: {report:#}");
        assert_eq!(
            statuses(&report, "determinism"),
            ["warning"],
            "{bundle}: {report:#}"
        );
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn strict_fails_a_check_with_a_warning_and_keeps_the_item_a_warning() {
    let (code, strict) = report_with("plughost-test-block-steps.clap", &["--strict"]);
    assert_eq!(code, 1, "{strict:#}");
    assert_eq!(strict["passed"], false);
    assert_eq!(statuses(&strict, "block sizes"), ["warning"], "{strict:#}");
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_that_crashes_on_a_broken_state_fails_and_names_it() {
    let (code, report) = report("plughost-test-crash-on-truncated-state.clap");
    assert_eq!(code, 1, "{report:#}");
    assert_eq!(statuses(&report, "corrupt state"), ["failed"]);
    assert!(
        detail(&report, "corrupt state").contains("component state emptied"),
        "{report:#}"
    );
    assert_eq!(statuses(&report, "reset"), ["passed"]);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_clap_plugin_that_breaks_its_process_status_fails() {
    // `sleepwalk` hums on after it returned SLEEP, and returns TAIL without the tail extension.
    let (code, sleepwalk) = report("plughost-test-sleepwalk.clap");
    assert_eq!(code, 1, "{sleepwalk:#}");
    assert_eq!(
        statuses(&sleepwalk, "process status"),
        ["failed"],
        "{sleepwalk:#}"
    );
    let detail = detail(&sleepwalk, "process status");
    assert!(
        detail.contains("CLAP_PROCESS_SLEEP") && detail.contains("CLAP_PROCESS_TAIL"),
        "{detail}"
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn parameters_are_read_back_by_their_steps_text_up_to_the_last_one() {
    // `slotted-choice` reads a slot past its last choice as the last, and after its levels has a
    // choice that ignores writes and stays on its last.
    let (code, report) = report("plughost-test-slotted-choice.clap");
    assert_eq!(code, 1, "{report:#}");
    assert_eq!(statuses(&report, "parameters"), ["failed"], "{report:#}");
    let detail = detail(&report, "parameters");
    assert!(
        detail.contains("\"Ignored\"")
            && !detail.contains("\"Mode\"")
            && !detail.contains("\"Level\""),
        "{detail}"
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_that_keeps_its_first_rate_s_latency_through_rate_changes_warns() {
    let (code, report) = report("plughost-test-sticky-latency.clap");
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(statuses(&report, "rate changes"), ["warning"]);
    let detail = detail(&report, "rate changes");
    assert!(
        detail.contains("at 96 kHz after 48 kHz: latency 480 samples")
            && detail.contains("a fresh instance reports 960")
            && detail.contains("at 44.1 kHz after 96 kHz: latency 480 samples"),
        "{detail}"
    );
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
