//! `plughost run` on the repository's test plugins, through the default output device, with the
//! command serving as its own helper. Build the test plugins with `scripts/build-test-plugins.sh`
//! (`.ps1` on Windows) first.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use plughost::PluginState;

mod messages;
mod schema;
mod support;

/// Whether there is an audio output device for `plughost run` to play through, as hosted Windows
/// runners have none. A test that plays returns without judging where there is none, and says so
/// on the standard error itself, which the test harness does not capture, so that every run shows
/// it.
fn plays() -> bool {
    static PRESENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let present = *PRESENT.get_or_init(output_device);
    if !present {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "skipped: no audio output device");
    }
    present
}

/// Whether Windows has an active render endpoint. The registry is read in a child process: the
/// audio API, asked from the test threads at once, crashes the test process.
#[cfg(windows)]
fn output_device() -> bool {
    Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
            "/s",
            "/v",
            "DeviceState",
        ])
        .output()
        .is_ok_and(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|line| line.split_whitespace().last() == Some("0x1"))
        })
}

/// A Mac has a built-in output device.
#[cfg(not(windows))]
fn output_device() -> bool {
    true
}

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
    run_with(bundle, &[&["--no-editor"], arguments].concat(), state)
}

/// Runs `bundle` with `arguments` and input that ends at once.
fn run_with(bundle: &str, arguments: &[&str], state: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("run")
        .arg(plugins().join(bundle))
        .args(arguments)
        .arg("--state")
        .arg(state)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// The run's summary of its measurements, which it prints last before saving the state.
fn summary(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find(|line| line.starts_with("over "))
        .unwrap_or_else(|| panic!("no summary in {}", String::from_utf8_lossy(&output.stdout)))
        .to_owned()
}

/// The number in `summary` just after `before`, as in `longest 8.16 ms`.
fn measured(summary: &str, before: &str) -> f64 {
    summary
        .split(before)
        .nth(1)
        .and_then(|rest| rest.split([' ', ',', ';', '%']).next())
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("no {before:?} in {summary}"))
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
    if !plays() {
        return;
    }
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
    if !plays() {
        return;
    }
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
fn a_quantum_of_no_frames_or_longer_than_a_device_offers_is_a_usage_error() {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("unused.plughost-state");
    for quantum in ["0", "8193"] {
        let output = run(
            "plughost-test-transport.clap",
            &["--quantum", quantum],
            &state,
        );
        assert_eq!(output.status.code(), Some(2), "{quantum}");
        assert!(!state.exists());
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
            message.contains(messages::message("TEMPO"))
                || message.contains(messages::message("TIME_SIGNATURE")),
            "{arguments:?}: {message}"
        );
        assert!(!state.exists());
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and an output device"]
fn the_run_reports_the_processing_time_of_a_plugin_that_takes_long() {
    if !plays() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("slow.plughost-state");
    // The fixture sleeps 25 ms in every eighth process call, more than a quantum of 256 frames
    // and than the 10 ms period WASAPI's shared mode keeps to.
    let slow = summary(&run(
        "plughost-test-slow-process.clap",
        &["--seconds", "2"],
        &state,
    ));
    assert!(measured(&slow, "longest ") >= 25.0, "{slow}");
    assert!(measured(&slow, "late ") > 0.0, "{slow}");
    let delay = summary(&run(
        "plughost-test-delay.clap",
        &["--seconds", "2"],
        &directory.path().join("delay.plughost-state"),
    ));
    assert!(
        measured(&delay, "mean ") < measured(&slow, "mean "),
        "{delay} against {slow}"
    );
}

/// A timed run reports the plugin's processing time apart from the completion time, which adds
/// the helper's wake-up.
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and an output device"]
fn a_timed_run_ends_after_its_seconds_and_saves_the_state_and_reports_the_processing_time() {
    if !plays() {
        return;
    }
    /// The fixture spins this long in every process call, well within a quantum of 256 frames.
    const BUSY_MS: f64 = 1.0;
    let directory = tempfile::tempdir().unwrap();
    let output = run(
        "plughost-test-busy-process.clap",
        &["--seconds", "2", "--json"],
        &directory.path().join("busy.plughost-state"),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = schema::parsed("run", &output.stdout);
    let measurements = &json["measurements"];
    let number = |times: &str, field: &str| measurements[times][field].as_f64().unwrap();
    // The percentiles are within 1% of the times they stand for, so no lower than the fixture
    // spins. A loaded machine can hold up any quantum, so nothing bounds them from above.
    let mean = number("processing", "mean_ms");
    assert!(mean >= BUSY_MS, "{measurements}");
    let p99 = number("processing", "p99_ms");
    let p99_9 = number("processing", "p99_9_ms");
    let longest = number("processing", "longest_ms");
    assert!(
        0.99 * BUSY_MS <= p99 && p99 <= p99_9 && p99_9 <= longest,
        "{measurements}"
    );
    assert!(longest >= BUSY_MS, "{measurements}");
    // The completion adds the helper's wake-up to the processing of each quantum.
    assert!(number("completion", "mean_ms") > mean, "{measurements}");
    assert!(
        number("completion", "longest_ms") >= longest,
        "{measurements}"
    );
    // Windows counts CPU time in ticks of 15.6 ms, which a plugin that takes little may not fill
    // in the whole run; the fixture spins for many of them.
    let cpu = measurements["helper_cpu_percent"].as_f64().unwrap();
    assert!(cpu > 0.0, "{measurements}");
}

/// A timed run with `--json` reads no input and prints one JSON object on standard output, with
/// the lines for people on standard error: the object says what the lines say.
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and an output device"]
fn a_timed_run_ends_after_its_seconds_and_saves_the_state_and_reports_it_as_json() {
    if !plays() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("delay.plughost-state");
    let output = run(
        "plughost-test-delay.clap",
        &["--seconds", "2", "--json"],
        &state,
    );
    let people = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{people}");
    // Standard output holds the JSON alone, and standard error the lines for people.
    let json: serde_json::Value = schema::parsed("run", &output.stdout);
    let class = &json["class"];
    assert_eq!(
        people.lines().next().unwrap(),
        format!(
            "{} | {} | {}",
            class["name"].as_str().unwrap(),
            class["vendor"].as_str().unwrap(),
            class["id"].as_str().unwrap()
        )
    );
    assert_eq!(
        (&class["format"], &class["kind"]),
        (&"clap".into(), &"effect".into())
    );
    assert_eq!(json["classes"], 1);
    assert!(
        people.contains(&format!(
            "playing at {} Hz in quanta of {} frames, latency {} frames, at 120 BPM in 4/4\n",
            json["sample_rate"], json["quantum"], json["latency"]
        )),
        "{people}"
    );
    assert_eq!(
        (&json["tempo"], &json["time_signature"], &json["seconds"]),
        (&120.0.into(), &"4/4".into(), &2.into())
    );
    // The editor stayed closed.
    assert_eq!(json.get("editor"), None);
    assert_eq!(
        json["state"],
        serde_json::json!({
            "path": state.display().to_string(),
            "restored": false,
            "saved": true,
        })
    );
    assert!(people.contains(&format!("state saved to {}", state.display())));
    assert!(state.exists());
    assert_eq!(
        (&json["recoveries"], &json["passed"]),
        (&0.into(), &true.into())
    );

    let summary = people
        .lines()
        .find(|line| line.starts_with("over "))
        .unwrap_or_else(|| panic!("no summary in {people}"));
    let measurements = &json["measurements"];
    let number = |field: &str| {
        field
            .split('.')
            .fold(measurements, |value, key| &value[key])
            .as_f64()
            .unwrap()
    };
    let (processing, completion) = summary.split_once("; completion").unwrap();
    // The lines round to the digits they show.
    for (field, line, before, step) in [
        ("seconds", processing, "over ", 0.1),
        ("processing.mean_ms", processing, "mean ", 0.01),
        ("processing.mean_percent", processing, " ms (", 1.0),
        ("processing.p99_ms", processing, "p99 ", 0.01),
        ("processing.p99_9_ms", processing, "p99.9 ", 0.01),
        ("processing.longest_ms", processing, "longest ", 0.01),
        ("completion.mean_ms", completion, "mean ", 0.01),
        ("completion.longest_ms", completion, "longest ", 0.01),
        ("helper_cpu_percent", completion, "helper CPU ", 0.1),
    ] {
        assert!(
            (number(field) - measured(line, before)).abs() <= step / 2.0 + 1e-9,
            "{field}: {measurements} against {summary}"
        );
    }
    for field in ["late", "missed", "overflows"] {
        assert_eq!(
            number(field),
            measured(summary, &format!("{field} ")),
            "{measurements} against {summary}"
        );
    }
    assert!(number("quanta") > 0.0, "{measurements}");
}

/// A run in a layout of more channels than the device may have plays on it all the same.
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and an output device"]
fn a_timed_run_ends_after_its_seconds_and_saves_the_state_in_the_layout_given() {
    if !plays() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("routing.plughost-state");
    let output = run(
        "plughost-test-routing.clap",
        &["--layout", "surround51", "--seconds", "1", "--json"],
        &state,
    );
    let people = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{people}");
    let json: serde_json::Value = schema::parsed("run", &output.stdout);
    assert_eq!(json["layout"], "surround51");
    let channels = json["device_channels"].as_u64().unwrap();
    assert!(channels > 0, "{json}");
    let mut line = format!("in surround51, on {channels} device channels");
    if channels < 6 {
        line.push_str(&format!(
            "; the device plays the first {channels} of the layout's 6"
        ));
    }
    assert!(people.contains(&format!("{line}\n")), "{people}");
    assert_eq!(json["passed"], true);
    assert!(
        json["measurements"]["quanta"].as_u64().unwrap() > 0,
        "{json}"
    );
}

/// A timed run whose helper crashes and is lost, as no new helper can replace it, ends then, saves
/// the state of the last snapshot and fails.
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and an output device"]
fn a_timed_run_ends_after_its_seconds_and_saves_the_state_or_fails_on_a_lost_helper() {
    if !plays() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("unrecoverable.plughost-state");
    // The fixture saves its state for the snapshot the run takes as it starts playing, crashes in
    // the next snapshot, and refuses the first one's state in the new helper.
    let output = run(
        "plughost-test-unrecoverable.clap",
        &["--seconds", "30", "--json"],
        &state,
    );
    let people = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{people}");
    let json: serde_json::Value = schema::parsed("run", &output.stdout);
    assert_eq!(
        (&json["recoveries"], &json["passed"]),
        (&0.into(), &false.into())
    );
    assert!(json["recovery_failed"].is_string(), "{json}");
    assert_eq!(json.get("device_stopped"), None);
    assert_eq!(json["state"]["saved"], true);
    assert!(
        people.contains(&format!(
            "the last snapshot's state saved to {}",
            state.display()
        )),
        "{people}"
    );
    let saved = PluginState::from_bytes(&std::fs::read(&state).unwrap()).unwrap();
    assert_eq!(
        saved.id().class_id().as_str(),
        json["class"]["id"].as_str().unwrap()
    );
}

/// A run of the `routing` fixture, which sends each note it takes back an octave up, from a
/// virtual source the test makes to a virtual destination it makes, whose source leaves while it
/// plays.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and an output device"]
fn midi_from_an_input_port_plays_the_plugin_and_its_output_goes_to_an_output_port() {
    if !plays() {
        return;
    }
    use std::io::BufRead;

    use midir::os::unix::{VirtualInput, VirtualOutput};

    const WAIT: Duration = Duration::from_secs(10);
    let name = |direction: &str| format!("plughost run {direction} {}", std::process::id());
    let mut source = midir::MidiOutput::new("test")
        .unwrap()
        .create_virtual(&name("input"))
        .unwrap();
    let (received, receiving) = std::sync::mpsc::channel();
    let _destination = midir::MidiInput::new("test")
        .unwrap()
        .create_virtual(
            &name("output"),
            move |_, bytes, ()| {
                let _ = received.send(bytes.to_vec());
            },
            (),
        )
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("routing.plughost-state");
    let mut run = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("run")
        .arg(plugins().join("plughost-test-routing.clap"))
        .args(["--no-editor", "--seconds", "4", "--json"])
        .args([
            "--midi-input",
            &name("input"),
            "--midi-output",
            &name("output"),
        ])
        .arg("--state")
        .arg(&state)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The lines for people go to stderr; the last before playing says how the run reports.
    let mut people = std::io::BufReader::new(run.stderr.take().unwrap()).lines();
    let mut opening = Vec::new();
    while !opening
        .last()
        .is_some_and(|line: &String| line.starts_with("reporting every"))
    {
        opening.push(people.next().unwrap().unwrap());
    }
    assert!(
        opening.contains(&format!(
            "playing MIDI from {:?}, a quantum after it arrives",
            name("input")
        )),
        "{opening:?}"
    );
    source.send(&[0x90, 60, 100]).unwrap();
    let deadline = Instant::now() + WAIT;
    let mut echoed = Vec::new();
    while !echoed.contains(&vec![0x90, 72, 100]) {
        let left = deadline.saturating_duration_since(Instant::now());
        echoed.push(receiving.recv_timeout(left).unwrap());
    }
    drop(source);
    let rest: Vec<String> = people.map(Result::unwrap).collect();
    let output = run.wait_with_output().unwrap();
    assert!(output.status.success(), "{rest:?}");
    let json: serde_json::Value = schema::parsed("run", &output.stdout);
    let disconnected = format!("MIDI input {:?} disconnected", name("input"));
    assert!(
        json["notes"]
            .as_array()
            .unwrap()
            .contains(&disconnected.clone().into()),
        "{json}"
    );
    assert!(rest.contains(&disconnected), "{rest:?}");
}

#[test]
fn a_json_run_needs_its_seconds() {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("unused.plughost-state");
    let output = run("plughost-test-delay.clap", &["--json"], &state);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains("--seconds"), "{message}");
    assert!(!state.exists());
}

#[test]
fn a_json_run_s_failure_is_an_error_object_on_standard_output() {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("unused.plughost-state");
    let output = run(
        "plughost-test-missing.clap",
        &["--json", "--seconds", "1"],
        &state,
    );
    assert_eq!(output.status.code(), Some(2));
    let json: serde_json::Value = schema::parsed("run", &output.stdout);
    let message = json["error"]["message"].as_str().unwrap();
    assert!(message.starts_with("no plugin bundle at"), "{message}");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the test plugins, an output device, a desktop session and screen recording permission"]
fn the_run_counts_how_often_the_editor_window_changes() {
    if !plays() {
        return;
    }
    // The editor presents a frame through a Metal layer at every frame of the display while the
    // layer has a drawable free, and saves how many frames were due and how many it presented. A
    // capture that holds the layer's drawables back makes it skip frames.
    let alone = presenting(&["--keep-in-front"]);
    assert!(alone.due > 20.0, "{} frames/s due", alone.due);
    let counted = presenting(&["--frames"]);
    let rate = measured(&counted.summary, "editor ");
    // Half a frame a second for the frames at the edges of the run, a fifth of the rate where the
    // editor presents a few frames a second.
    assert!(
        (rate - counted.presented).abs() < 0.3 * counted.presented + 0.5,
        "{rate} frames/s counted, {} presented",
        counted.presented
    );
    // A capture that holds the drawables back drops the editor from tens of frames a second to a
    // few. Where Metal reports frames shown late, as in virtual machines, the editor presents a
    // few frames a second even without a capture, and such a drop cannot be told from that.
    if alone.presented > 20.0 {
        assert!(
            counted.presented > 0.7 * alone.presented,
            "{} frames/s presented while counted, {} without",
            counted.presented,
            alone.presented
        );
    }
}

/// The frames a second the `repaint` fixture's editor had due and presented, and the run's
/// summary.
#[cfg(target_os = "macos")]
struct Presenting {
    due: f64,
    presented: f64,
    summary: String,
}

/// What the `repaint` fixture's editor did in a run of 4 seconds with `arguments`.
#[cfg(target_os = "macos")]
fn presenting(arguments: &[&str]) -> Presenting {
    let directory = tempfile::tempdir().unwrap();
    let state = directory.path().join("repaint.plughost-state");
    let output = run_with(
        "plughost-test-repaint.clap",
        &[arguments, &["--seconds", "4"]].concat(),
        &state,
    );
    let summary = summary(&output);
    let state = PluginState::from_bytes(&std::fs::read(&state).unwrap()).unwrap();
    // The gain comes first, then the frames due, the seconds since the first, a little longer
    // than the run counted them, and the frames presented.
    let at = |offset: usize| state.component()[offset..offset + 8].try_into().unwrap();
    let seconds = f64::from_le_bytes(at(16));
    Presenting {
        due: u64::from_le_bytes(at(8)) as f64 / seconds,
        presented: u64::from_le_bytes(at(24)) as f64 / seconds,
        summary,
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts) and an output device"]
fn a_chain_definition_s_values_play_and_stay_in_the_saved_state() {
    if !plays() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("plugins");
    std::fs::create_dir(&folder).unwrap();
    support::copy(
        &plugins().join("plughost-test-delay.clap"),
        &folder.join("plughost-test-delay.clap"),
    );
    let state = directory.path().join("delay.plughost-state");
    let chain = directory.path().join("chain.json");
    std::fs::write(
        &chain,
        r#"{schema: 1, slots: [{
            plugin: {format: "clap", class_id: "com.studio.plughost.test-delay.79000001"},
            parameters: [{title: "Gain", normalized: 0.25}],
        }]}"#,
    )
    .unwrap();
    let plughost = |arguments: &[&std::ffi::OsStr]| {
        let output = Command::new(env!("CARGO_BIN_EXE_plughost"))
            .args(arguments)
            .arg("--folder")
            .arg(&folder)
            .arg("--cache")
            .arg(directory.path().join("scan-cache.json"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    plughost(&["scan".as_ref()]);
    plughost(&[
        "run".as_ref(),
        "--chain".as_ref(),
        chain.as_os_str(),
        "--state".as_ref(),
        state.as_os_str(),
        "--no-editor".as_ref(),
        "--seconds".as_ref(),
        "1".as_ref(),
    ]);

    // The saved state restores the definition's value.
    let saved = PluginState::from_bytes(&std::fs::read(&state).unwrap()).unwrap();
    let plugin = plughost::PluginRef::clap(
        folder.join("plughost-test-delay.clap"),
        "com.studio.plughost.test-delay.79000001",
    );
    let mut restored = plughost::Chain::spawn(
        Path::new(env!("CARGO_BIN_EXE_plughost")),
        &[plughost::ChainSlot::new(plugin).with_state(saved)],
        &plughost::SpawnOptions::default(),
    )
    .unwrap();
    let gain = restored
        .parameters(0)
        .unwrap()
        .into_iter()
        .find(|(info, _)| info.title == "Gain")
        .and_then(|(_, value)| value);
    assert_eq!(gain, Some(0.25));
}
