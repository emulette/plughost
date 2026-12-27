//! `plughost params`, `plughost state` and `plughost preset` on the repository's test plugins,
//! with the command serving as its own helper. Build the test plugins with
//! `scripts/build-test-plugins.sh` (`.ps1` on Windows) first.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

mod schema;
mod support;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

/// The JSON `plughost <arguments> --json` prints, after it succeeds.
fn plughost(arguments: &[&OsStr]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .args(arguments)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    schema::parsed(arguments[0].to_str().unwrap(), &output.stdout)
}

/// The normalized value of the parameter titled `title` in `params --json`'s output.
fn value(listing: &Value, title: &str) -> f64 {
    listing["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|parameter| parameter["title"] == title)
        .unwrap()["value"]
        .as_f64()
        .unwrap()
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn params_writes_stay_in_the_state_file() {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("delay.plughost-state");
    let delay = plugins().join("plughost-test-delay.clap");
    let written = plughost(&[
        "params".as_ref(),
        delay.as_os_str(),
        "--set".as_ref(),
        "Gain=text:0.3".as_ref(),
        "--state".as_ref(),
        state.as_os_str(),
    ]);
    assert_eq!(written["kept"]["state"], state.display().to_string());
    assert!((value(&written, "Gain") - 0.3).abs() < 1e-6);

    let read = plughost(&[
        "params".as_ref(),
        delay.as_os_str(),
        "--state".as_ref(),
        state.as_os_str(),
        "--get".as_ref(),
        "0".as_ref(),
    ]);
    let parameters = read["parameters"].as_array().unwrap();
    assert_eq!(parameters.len(), 1);
    assert_eq!(parameters[0]["title"], "Gain");
    assert!((parameters[0]["value"].as_f64().unwrap() - 0.3).abs() < 1e-6);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn params_lists_the_functions_and_remote_controls_a_plugin_names() {
    let vst3 = plughost(&[
        "params".as_ref(),
        plugins().join("plughost-test-semantics.vst3").as_os_str(),
    ]);
    assert_eq!(vst3["class"]["email"], "delay@example.org");
    assert!(
        vst3["parameters"][9]["flags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|flag| flag == "wrapping")
    );
    let named: Vec<&Value> = vst3["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|parameter| parameter["functions"] != Value::Array(Vec::new()))
        .collect();
    assert_eq!(named.len(), 1);
    assert_eq!(named[0]["title"], "Low latency");
    assert_eq!(named[0]["functions"], serde_json::json!(["LowLatencyMode"]));

    let clap = plughost(&[
        "params".as_ref(),
        plugins().join("plughost-test-semantics.clap").as_os_str(),
    ]);
    assert_eq!(clap["class"]["manual_url"], "https://example.org/manual");
    assert_eq!(clap["class"]["support_url"], "https://example.org/support");
    assert_eq!(
        clap["remote_controls"][1],
        serde_json::json!({
            "section": "Main",
            "id": 11,
            "name": "Sparse",
            "parameters": [null, null, null, 1, null, null, null, null],
            "for_preset": false,
        })
    );

    #[cfg(target_os = "macos")]
    {
        let au = plughost(&[
            "params".as_ref(),
            plugins().join("plughost-test-au.component").as_os_str(),
            "--get".as_ref(),
            "Gain".as_ref(),
        ]);
        let gain = &au["parameters"][0];
        assert!(gain["native_unit"].is_u64());
        assert!(gain["native_flags"].is_u64());
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn params_lists_the_notes_a_parameter_takes_changes_for() {
    let synth = plughost(&[
        "params".as_ref(),
        plugins().join("plughost-test-synth.clap").as_os_str(),
    ]);
    assert_eq!(
        synth["parameters"][0]["flags"],
        serde_json::json!([
            "automatable",
            "modulatable",
            "automatable-per-note-id",
            "automatable-per-key",
            "modulatable-per-note-id",
            "modulatable-per-key",
        ])
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_title_two_parameters_share_is_refused() {
    // The delay gives two parameters the title "plughost".
    let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("params")
        .arg(plugins().join("plughost-test-delay.clap"))
        .args(["--get", "plughost"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_saved_preset_state_restores_the_project_state_s_values() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.plughost-state");
    let preset = directory.path().join("preset.plughost-state");
    let delay = plugins().join("plughost-test-delay.vst3");
    plughost(&[
        "params".as_ref(),
        delay.as_os_str(),
        "--set".as_ref(),
        "Gain=0.5".as_ref(),
        "--state".as_ref(),
        project.as_os_str(),
    ]);
    let stated = plughost(&[
        "state".as_ref(),
        delay.as_os_str(),
        "--load".as_ref(),
        project.as_os_str(),
        "--save".as_ref(),
        preset.as_os_str(),
        "--purpose".as_ref(),
        "preset".as_ref(),
    ]);
    assert_eq!(stated["saved"], preset.display().to_string());
    let read = plughost(&[
        "params".as_ref(),
        delay.as_os_str(),
        "--state".as_ref(),
        preset.as_os_str(),
    ]);
    assert_eq!(value(&read, "Gain"), 0.5);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn params_writes_replace_the_chain_definition_s_values_of_the_same_parameter() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("plugins");
    std::fs::create_dir(&folder).unwrap();
    support::copy(
        &plugins().join("plughost-test-delay.clap"),
        &folder.join("plughost-test-delay.clap"),
    );
    let cache = directory.path().join("scan-cache.json");
    let chain = directory.path().join("chain.json");
    std::fs::write(
        &chain,
        r#"{schema: 1, slots: [{
            plugin: {format: "clap", class_id: "com.studio.plughost.test-delay.79000001"},
            state: {file: "states/first.plughost-state"},
        }, {
            plugin: {format: "clap", class_id: "com.studio.plughost.test-delay.79000001"},
            parameters: [{title: "Gain", normalized: 0.25}],
        }], layout: {input: "stereo", outputs: ["stereo", "stereo"]}}"#,
    )
    .unwrap();
    std::fs::create_dir(directory.path().join("states")).unwrap();
    plughost(&[
        "params".as_ref(),
        folder.join("plughost-test-delay.clap").as_os_str(),
        "--set".as_ref(),
        "Gain=0.5".as_ref(),
        "--state".as_ref(),
        directory
            .path()
            .join("states/first.plughost-state")
            .as_os_str(),
    ]);
    let folders = [
        "--folder".as_ref(),
        folder.as_os_str(),
        "--cache".as_ref(),
        cache.as_os_str(),
    ];
    plughost(&[&["scan".as_ref()][..], &folders].concat());
    let written = plughost(
        &[
            &[
                "params".as_ref(),
                "--chain".as_ref(),
                chain.as_os_str(),
                "--slot".as_ref(),
                "1".as_ref(),
                "--set".as_ref(),
                "Gain=0.75".as_ref(),
            ][..],
            &folders,
        ]
        .concat(),
    );
    assert_eq!(written["kept"]["chain"], chain.display().to_string());
    assert_eq!(value(&written, "Gain"), 0.75);

    let definition: Value =
        serde_json::from_str(&std::fs::read_to_string(&chain).unwrap()).unwrap();
    assert_eq!(
        definition["slots"][1]["parameters"],
        serde_json::json!([{"id": 0, "normalized": 0.75}])
    );
    assert_eq!(
        definition["slots"][0]["state"],
        serde_json::json!({"file": "states/first.plughost-state"})
    );
    assert_eq!(
        definition["layout"],
        serde_json::json!({"input": "stereo", "outputs": ["stereo", "stereo"]})
    );
    // The first slot's value came from its state file.
    let first = plughost(
        &[
            &["params".as_ref(), "--chain".as_ref(), chain.as_os_str()][..],
            &folders,
        ]
        .concat(),
    );
    assert_eq!(value(&first, "Gain"), 0.5);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_factory_preset_exported_and_imported_again_gives_the_state_its_values() {
    let directory = tempfile::tempdir().unwrap();
    let preset = directory.path().join("quarter.vstpreset");
    let state = directory.path().join("delay.plughost-state");
    let delay = plugins().join("plughost-test-delay.vst3");
    let exported = plughost(&[
        "preset".as_ref(),
        delay.as_os_str(),
        "--factory".as_ref(),
        "Quarter".as_ref(),
        "--export".as_ref(),
        preset.as_os_str(),
    ]);
    let names: Vec<&str> = exported["factory"]
        .as_array()
        .unwrap()
        .iter()
        .map(|preset| preset["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Unity", "Quarter", "Half"]);
    assert_eq!(exported["factory"][1]["creator"], "Écho");
    assert_eq!(
        exported["factory"][1]["characters"],
        serde_json::json!(["Soft", "Warm"])
    );

    plughost(&[
        "preset".as_ref(),
        delay.as_os_str(),
        "--import".as_ref(),
        preset.as_os_str(),
        "--state".as_ref(),
        state.as_os_str(),
    ]);
    let read = plughost(&[
        "params".as_ref(),
        delay.as_os_str(),
        "--state".as_ref(),
        state.as_os_str(),
    ]);
    assert_eq!(value(&read, "Gain"), 0.25);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_preset_that_cannot_be_exported_writes_no_state_file_either() {
    let directory = tempfile::tempdir().unwrap();
    let preset = directory.path().join("delay.vstpreset");
    let state = directory.path().join("delay.plughost-state");
    // A CLAP plugin exports no native preset file.
    let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .args([
            "preset".as_ref(),
            plugins().join("plughost-test-delay.clap").as_os_str(),
        ])
        .args(["--state".as_ref(), state.as_os_str()])
        .args(["--export".as_ref(), preset.as_os_str()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!state.exists() && !preset.exists());
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_without_user_presets_lists_none_and_has_none_to_select() {
    let delay = plugins().join("plughost-test-delay.vst3");
    let listed = plughost(&["preset".as_ref(), delay.as_os_str()]);
    assert_eq!(listed["user"], Value::Array(Vec::new()));
    let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .args(["preset".as_ref(), delay.as_os_str()])
        .args(["--user", "Mine"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_program_s_data_is_saved_and_replaced_by_name() {
    // The delay keeps each program's gain as eight bytes of a little-endian `f64`.
    let directory = tempfile::tempdir().unwrap();
    let delay = plugins().join("plughost-test-delay.vst3");
    let (given, saved) = (
        directory.path().join("given.bin"),
        directory.path().join("saved.bin"),
    );
    std::fs::write(&given, 0.75f64.to_le_bytes()).unwrap();
    let preset = plughost(&[
        "preset".as_ref(),
        delay.as_os_str(),
        "--program".as_ref(),
        "Half".as_ref(),
        "--save-program".as_ref(),
        saved.as_os_str(),
    ]);
    assert_eq!(preset["program_saved"], saved.to_str().unwrap());
    assert_eq!(std::fs::read(&saved).unwrap(), 0.5f64.to_le_bytes());
    let preset = plughost(&[
        "preset".as_ref(),
        delay.as_os_str(),
        "--program".as_ref(),
        "Half".as_ref(),
        "--load-program".as_ref(),
        given.as_os_str(),
        "--save-program".as_ref(),
        saved.as_os_str(),
    ]);
    assert_eq!(preset["program_loaded"], given.to_str().unwrap());
    assert_eq!(std::fs::read(&saved).unwrap(), 0.75f64.to_le_bytes());
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_without_program_data_writes_no_file() {
    let directory = tempfile::tempdir().unwrap();
    let saved = directory.path().join("saved.bin");
    // The VST3 delay names its programs; the CLAP build has none and gives no program data.
    for (bundle, program) in [
        ("plughost-test-delay.vst3", "Missing"),
        ("plughost-test-delay.clap", "Unity"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
            .args(["preset".as_ref(), plugins().join(bundle).as_os_str()])
            .args(["--program", program, "--save-program"])
            .arg(&saved)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{bundle}");
        assert!(!saved.exists());
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn params_finds_the_parameters_that_take_the_place_of_a_replaced_class_s() {
    // The gain, parameter 0, takes the place of parameter 7 of the first class it replaces only.
    let (first, second) = (
        "56535432706C676864656C6179000000",
        "706C7567686F737444656C61790000FF",
    );
    let compatibility = plugins().join("plughost-test-compatibility.vst3");
    let mut arguments: Vec<&OsStr> = vec!["params".as_ref(), compatibility.as_os_str()];
    // A class ID is read in either case.
    let named = [
        format!("{}:7", first.to_ascii_lowercase()),
        format!("{first}:8"),
        format!("{second}:7"),
    ];
    for replaced in &named {
        arguments.extend([OsStr::new("--compatible"), OsStr::new(replaced)]);
    }
    let listed = plughost(&arguments);
    assert_eq!(
        listed["compatible"],
        serde_json::json!([
            {"class": first, "parameter": 7, "id": 0},
            {"class": first, "parameter": 8, "id": null},
            {"class": second, "parameter": 7, "id": null},
        ])
    );
    let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .args(["params".as_ref(), compatibility.as_os_str()])
        .args(["--compatible", "7"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_that_waits_for_an_answer_fails_a_command_no_one_attends() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut silence = hound::WavWriter::create(&input, spec).unwrap();
    for _ in 0..2 {
        silence.write_sample(0i16).unwrap();
    }
    silence.finalize().unwrap();
    let output = directory.path().join("out.wav");
    let hangs = plugins().join("plughost-test-hang-on-scan.clap");
    let commands = [
        vec!["params".as_ref(), hangs.as_os_str()],
        vec![
            "render".as_ref(),
            hangs.as_os_str(),
            input.as_os_str(),
            output.as_os_str(),
        ],
    ];
    // At once, as each takes the scan's whole time without progress.
    let (send, ended) = std::sync::mpsc::channel();
    for arguments in &commands {
        let mut command = Command::new(env!("CARGO_BIN_EXE_plughost"));
        command.args(arguments);
        let send = send.clone();
        std::thread::spawn(move || send.send(command.output().unwrap()));
    }
    for _ in &commands {
        // The scan gives up after 30 seconds; one that waits for someone would take a day.
        let output = ended.recv_timeout(Duration::from_secs(180)).unwrap();
        assert_eq!(output.status.code(), Some(2));
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("plughost edit"), "{error}");
    }
}
