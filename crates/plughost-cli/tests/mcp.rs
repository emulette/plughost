//! `plughost mcp` driven as an agent drives it, over its stdin and stdout, on the repository's
//! test plugins, with the command serving as its own helper. Build the test plugins with
//! `scripts/build-test-plugins.sh` (`.ps1` on Windows) first. On macOS the editor's picture
//! needs screen recording permission for the process that runs the test.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

mod schema;
#[cfg(unix)]
mod signals;
mod support;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

/// A client of one `plughost mcp` server.
struct Client {
    child: Child,
    /// `None` once the client left.
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    next: u64,
}

impl Client {
    fn start() -> Client {
        Client::of(&mut Command::new(env!("CARGO_BIN_EXE_plughost")))
    }

    /// A client of the server `command` runs.
    fn of(command: &mut Command) -> Client {
        let mut child = command
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut client = Client {
            child,
            input,
            output,
            next: 0,
        };
        let initialized = client.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "plughost-test", "version": "0"},
            }),
        );
        assert_eq!(initialized["serverInfo"]["name"], "plughost");
        client.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        client
    }

    fn send(&mut self, message: &Value) {
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
    }

    /// Ends the connection and waits until the server has ended.
    fn leave(&mut self) {
        self.input = None;
        assert!(self.child.wait().unwrap().success());
    }

    /// The result of the request `method`.
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(
                self.output.read_line(&mut line).unwrap() > 0,
                "the server ended"
            );
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["id"] == id {
                return message["result"].clone();
            }
        }
    }

    /// What the tool `name` returned, after it succeeded.
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert_ne!(result["isError"], true, "{name}: {result:#}");
        result["structuredContent"].clone()
    }

    /// The `error` object the tool `name` failed with, its output held to the schema `schema`.
    fn fail(&mut self, name: &str, arguments: Value, schema: &str) -> Value {
        let result = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert_eq!(result["isError"], true, "{name}: {result:#}");
        let output = serde_json::to_vec(&result["structuredContent"]).unwrap();
        schema::parsed(schema, &output)["error"].clone()
    }

    /// What the session tool `name` returned, held to the schema `schema`.
    fn session(&mut self, name: &str, arguments: Value, schema: &str) -> Value {
        let output = self.call(name, arguments);
        schema::parsed(schema, &serde_json::to_vec(&output).unwrap())
    }

    /// What the command tool `name` returned for `arguments`, held to the command's schema.
    fn command(&mut self, name: &str, arguments: &[&Path]) -> Value {
        let arguments: Vec<String> = arguments
            .iter()
            .map(|argument| argument.to_str().unwrap().to_owned())
            .collect();
        let output = self.call(name, json!({"arguments": arguments}));
        schema::parsed(name, &serde_json::to_vec(&output).unwrap())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_copied_bundle_is_in_the_user_s_cache_folder_while_it_is_open() {
    let cache = tempfile::tempdir().unwrap();
    let mut client = Client::of(
        Command::new(env!("CARGO_BIN_EXE_plughost")).env("XDG_CACHE_HOME", cache.path()),
    );
    let bundle = plugins().join("plughost-test-delay.clap");
    client.call("open", json!({"arguments": [bundle, "--copy"]}));
    let own = cache.path().join("plughost");
    let copies = || std::fs::read_dir(&own).unwrap().count();
    assert!(copies() > 0);
    client.leave();
    assert_eq!(copies(), 0);

    // One that takes no files is passed over.
    let closed = std::os::unix::fs::PermissionsExt::from_mode(0o500);
    std::fs::set_permissions(&own, closed).unwrap();
    let mut client = Client::of(
        Command::new(env!("CARGO_BIN_EXE_plughost")).env("XDG_CACHE_HOME", cache.path()),
    );
    client.call("open", json!({"arguments": [bundle, "--copy"]}));
    client.leave();
}

#[cfg(unix)]
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_signal_ends_the_server_as_the_client_leaving_does() {
    let mut client = Client::start();
    let bundle = plugins().join("plughost-test-delay.clap");
    client.call("open", json!({"arguments": [bundle]}));
    signals::terminate(client.child.id());
    assert!(client.child.wait().unwrap().success());
}

#[cfg(unix)]
#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_signal_ends_the_server_once_its_render_left_no_partial_file() {
    let directory = tempfile::tempdir().unwrap();
    let (input, output) = (
        directory.path().join("in.wav"),
        directory.path().join("out.wav"),
    );
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 8,
        sample_format: hound::SampleFormat::Int,
    };
    // The fixture takes a millisecond for each block, so ten minutes render for a while.
    let mut writer = hound::WavWriter::create(&input, spec).unwrap();
    for _ in 0..600 * spec.sample_rate {
        writer.write_sample(0_i8).unwrap();
    }
    writer.finalize().unwrap();
    let mut client = Client::start();
    let bundle = plugins().join("plughost-test-busy-process.clap");
    client.send(&json!({
        "jsonrpc": "2.0",
        "id": "render",
        "method": "tools/call",
        "params": {"name": "render", "arguments": {"arguments": [bundle, input, output]}},
    }));
    let files = || std::fs::read_dir(directory.path()).unwrap().count();
    // The file being written is beside the input.
    while files() < 2 {
        assert!(
            client.child.try_wait().unwrap().is_none(),
            "the server ended"
        );
        std::thread::yield_now();
    }
    signals::terminate(client.child.id());
    assert!(client.child.wait().unwrap().success());
    assert_eq!(files(), 1);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs the test plugins (.sh build script)"]
fn a_server_whose_executable_was_replaced_still_starts_its_own_helpers() {
    // On the executable's file system, for a second name of it.
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let executable = directory.path().join("plughost");
    std::fs::hard_link(env!("CARGO_BIN_EXE_plughost"), &executable).unwrap();
    let mut client = Client::of(&mut Command::new(&executable));
    std::fs::remove_file(&executable).unwrap();
    std::fs::write(&executable, "another version").unwrap();
    client.command("params", &[&plugins().join("plughost-test-delay.clap")]);
    client.leave();
}

/// A second of a quarter-scale 1 kHz sine, in stereo at 48 kHz.
fn write_input(path: &Path) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for frame in 0..48_000 {
        let sample = 0.25 * (std::f32::consts::TAU * 1000.0 * frame as f32 / 48_000.0).sin();
        writer.write_sample(sample).unwrap();
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
}

#[test]
fn arguments_that_are_not_the_command_s_and_handles_never_opened_fail_in_the_tool_s_frame() {
    let mut client = Client::start();
    client.fail("list", json!({"arguments": ["--nope"]}), "list");
    // `open` keeps the whole chain open, so it takes no slot of it.
    let arguments = json!({"arguments": ["--chain", "chain.json", "--slot", "1"]});
    client.fail("open", arguments, "mcp-open");
    for (tool, schema) in [("close", "mcp-close"), ("recover", "mcp-open")] {
        client.fail(tool, json!({"handle": 7}), schema);
    }
    client.fail("params", json!({"handle": 7, "get": ["0"]}), "params");
    client.fail("edit", json!({"handle": 7, "open": true}), "mcp-edit");
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts), a display and, on macOS, screen recording permission"]
fn an_agent_scans_checks_sets_renders_measures_and_pictures_plugins_through_mcp_alone() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name: &str| directory.path().join(name);
    let folder = path("plugins");
    std::fs::create_dir(&folder).unwrap();
    for bundle in ["plughost-test-delay.clap", "plughost-test-editor.clap"] {
        support::copy(&plugins().join(bundle), &folder.join(bundle));
    }
    let cache = path("scan-cache.json");
    let mut client = Client::start();
    let cached: [&Path; 4] = ["--folder".as_ref(), &folder, "--cache".as_ref(), &cache];

    client.command("scan", &cached);
    let listed = client.command("list", &cached);
    let delay = listed["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|listed| listed["class"]["name"] == "plughost test delay")
        .expect("the scan found the delay")["class"]["id"]
        .clone();

    client.command("check", &[&folder.join("plughost-test-delay.clap")]);

    // The delay's gain, parameter 0, written by ID into a chain definition, then read back from
    // the chain opened from it.
    let chain = path("chain.json");
    std::fs::write(
        &chain,
        json!({"schema": 1, "slots": [{"plugin": {"format": "clap", "class_id": delay}}]})
            .to_string(),
    )
    .unwrap();
    client.command(
        "params",
        &[
            "--chain".as_ref(),
            &chain,
            "--folder".as_ref(),
            &folder,
            "--cache".as_ref(),
            &cache,
            "--set".as_ref(),
            "0=0.25".as_ref(),
        ],
    );
    let opened = client.session(
        "open",
        json!({"arguments": ["--chain", chain, "--folder", folder, "--cache", cache]}),
        "mcp-open",
    );
    let handle = opened["handle"].clone();
    let gain = |client: &mut Client| {
        let read = client.call("params", json!({"handle": handle, "get": ["0"]}));
        read["parameters"][0]["value"].as_f64().unwrap()
    };
    assert_eq!(gain(&mut client), 0.25);

    // A handle keeps what a tool changed: a recovered chain has it, and a state file saved from
    // it restores it.
    let state = path("gain.plughost-state");
    client.call("params", json!({"handle": handle, "set": ["0=0.5"]}));
    client.call("state", json!({"handle": handle, "save": state}));
    client.call("params", json!({"handle": handle, "set": ["0=0.75"]}));
    client.session("recover", json!({"handle": handle}), "mcp-open");
    assert_eq!(gain(&mut client), 0.75);
    client.call("state", json!({"handle": handle, "load": state}));
    assert_eq!(gain(&mut client), 0.5);

    // A call either works on a handle with the tool's fields or runs the command with its
    // arguments; one that mixes them is refused before it does anything, not left half read.
    let delay_bundle = folder.join("plughost-test-delay.clap");
    let written = path("mixed.out");
    let other = path("mixed.png");
    let mixed = [
        (
            "state",
            json!({"handle": handle, "arguments": [delay_bundle, "--save", written]}),
        ),
        (
            "state",
            json!({"arguments": [delay_bundle], "save": written}),
        ),
        (
            "preset",
            json!({"arguments": [delay_bundle], "export": written}),
        ),
        (
            "preset",
            json!({"arguments": [delay_bundle], "program": "Unity", "save_program": written}),
        ),
        (
            "screenshot",
            json!({"arguments": [delay_bundle, "--out", other], "out": written}),
        ),
    ];
    for (tool, arguments) in mixed {
        client.fail(tool, arguments, tool);
        assert!(!written.exists() && !other.exists(), "{tool}");
    }
    let unread = json!({"handle": handle, "arguments": [delay_bundle], "set": ["0=0.9"]});
    client.fail("params", unread, "params");
    assert_eq!(gain(&mut client), 0.5);

    // A handle's program data is saved by the program's name, which loading or saving it needs.
    let vst3 = client.call(
        "open",
        json!({"arguments": [plugins().join("plughost-test-delay.vst3")]}),
    );
    let program = path("half.bin");
    let saved = client.session(
        "preset",
        json!({"handle": vst3["handle"], "program": "Half", "save_program": program}),
        "preset",
    );
    assert_eq!(saved["program_saved"], program.to_str().unwrap());
    assert_eq!(std::fs::read(&program).unwrap(), 0.5f64.to_le_bytes());
    std::fs::remove_file(&program).unwrap();
    let unnamed = json!({"handle": vst3["handle"], "save_program": program});
    client.fail("preset", unnamed, "preset");
    assert!(!program.exists());
    client.session("close", json!({"handle": vst3["handle"]}), "mcp-close");

    // No more than 8 chains are open at once, and a closed handle is gone.
    let mut handles = vec![handle.clone()];
    for _ in 1..8 {
        let opened = client.call(
            "open",
            json!({"arguments": [folder.join("plughost-test-delay.clap")]}),
        );
        handles.push(opened["handle"].clone());
    }
    let ninth = json!({"arguments": [folder.join("plughost-test-delay.clap")]});
    client.fail("open", ninth.clone(), "mcp-open");
    for handle in &handles {
        client.session("close", json!({"handle": handle}), "mcp-close");
    }
    client.fail("params", json!({"handle": handle, "get": ["0"]}), "params");
    client.call("open", ninth);

    // The same render job, rendered by the tool and by the command line, nulls.
    write_input(&path("in.wav"));
    for (job, output) in [("mcp.json", "mcp.wav"), ("cli.json", "cli.wav")] {
        std::fs::write(
            path(job),
            json!({"schema": 1, "chain": "chain.json", "audio": "in.wav", "output": output})
                .to_string(),
        )
        .unwrap();
    }
    client.command(
        "render",
        &[
            "--job".as_ref(),
            &path("mcp.json"),
            "--folder".as_ref(),
            &folder,
            "--cache".as_ref(),
            &cache,
        ],
    );
    let rendered = Command::new(env!("CARGO_BIN_EXE_plughost"))
        .arg("render")
        .arg("--job")
        .arg(path("cli.json"))
        .arg("--folder")
        .arg(&folder)
        .arg("--cache")
        .arg(&cache)
        .output()
        .unwrap();
    assert!(rendered.status.success(), "{rendered:?}");
    let analysis = client.command(
        "analyze",
        &[
            "--file".as_ref(),
            &path("mcp.wav"),
            "--against".as_ref(),
            &path("cli.wav"),
        ],
    );
    assert_eq!(analysis["compared"]["null"], true, "{analysis:#}");
    let square = plugins().join("plughost-test-square.clap");
    let measured = client.command("analyze", &[&square, "--aliasing".as_ref()]);
    assert_eq!(
        measured["aliasing"]["loudest_folded_hz"], 10_000,
        "{measured:#}"
    );

    let opened = client.call(
        "open",
        json!({"arguments": [folder.join("plughost-test-editor.clap")]}),
    );
    let picture = path("editor.png");
    let taken = client.session(
        "screenshot",
        json!({"handle": opened["handle"], "out": picture, "wait": 500}),
        "screenshot",
    );
    assert_eq!(taken["path"], picture.to_str().unwrap());
    assert!(picture.exists());
}

/// What plays through a loopback device, whose output nobody hears; `PLUGHOST_TEST_LOOPBACK` is its
/// ID.
mod loopback_device {
    use super::*;

    #[test]
    #[ignore = "needs the test plugins (.ps1 or .sh build scripts) and a loopback device, named by PLUGHOST_TEST_LOOPBACK"]
    fn an_agent_plays_changes_reloads_and_hears_a_plugin() {
        let device = std::env::var("PLUGHOST_TEST_LOOPBACK").expect("the loopback device's ID");
        let directory = tempfile::tempdir().unwrap();
        let path = |name: &str| directory.path().join(name);
        let bundle = path("plughost-test-delay.clap");
        support::copy(&plugins().join("plughost-test-delay.clap"), &bundle);
        write_input(&path("in.wav"));
        let mut client = Client::start();
        let listed = client.command("devices", &[]);
        let listed = listed["audio"].as_array().unwrap();
        assert!(listed.iter().any(|listed| listed["id"] == device));

        let opened = client.call("open", json!({"arguments": [bundle, "--copy"]}));
        let handle = opened["handle"].clone();
        client.fail("playing", json!({"handle": handle}), "mcp-play");
        client.fail("listen", json!({"handle": handle}), "mcp-listen");
        let play = json!({"handle": handle, "file": path("in.wav"), "output_device": device});
        let playing = client.session("play", play, "mcp-play");
        assert_eq!(playing["playing"], true);

        // The peak of a stretch that holds only what plays now.
        let peak = |client: &mut Client, expected: f64| {
            let started = Instant::now();
            loop {
                let arguments = json!({"handle": handle, "seconds": 0.5, "out": path("out.wav")});
                let heard = client.session("listen", arguments, "mcp-listen");
                let peak = heard["output"]["sample_peak"].as_f64();
                if peak.is_some_and(|peak| (peak - expected).abs() < 0.1) {
                    return heard;
                }
                assert!(started.elapsed() < Duration::from_secs(20), "{heard:#}");
            }
        };
        let quarter = 20.0 * 0.25f64.log10();
        let heard = peak(&mut client, quarter);
        assert_eq!(heard["generation"], 1);
        let written = hound::WavReader::open(path("out.wav")).unwrap();
        let frames = heard["to"].as_u64().unwrap() - heard["from"].as_u64().unwrap();
        assert_eq!(u64::from(written.duration()), frames);

        client.call("params", json!({"handle": handle, "set": ["0=0.5"]}));
        peak(&mut client, quarter - 20.0 * 2f64.log10());

        // The build replaces the bundle, and keeps the gain.
        let reloaded = client.session("reload", json!({"handle": handle}), "mcp-reload");
        assert_eq!(reloaded["result"], "swapped", "{reloaded:#}");
        let heard = peak(&mut client, quarter - 20.0 * 2f64.log10());
        assert_eq!(heard["generation"], 2);

        client.session("recover", json!({"handle": handle}), "mcp-open");
        let playing = client.session("playing", json!({"handle": handle}), "mcp-play");
        assert_eq!(playing["playing"], true, "{playing:#}");
        assert_eq!(playing["recoveries"], 1);

        // Stopped, the handle is open with its state, and plays again.
        let stopped = client.session("stop", json!({"handle": handle}), "mcp-play");
        assert_eq!(stopped["playing"], false);
        let read = client.call("params", json!({"handle": handle, "get": ["0"]}));
        assert_eq!(read["parameters"][0]["value"], 0.5);
        let port = "plughost-test no such port";
        let play = json!({"handle": handle, "output_device": device, "midi_input": port});
        client.fail("play", play, "mcp-play");
        client.call(
            "state",
            json!({"handle": handle, "save": path("stopped.state")}),
        );
        let play = json!({"handle": handle, "source": "tone", "output_device": device});
        let playing = client.session("play", play, "mcp-play");
        // macOS would ask for a permission, and mute the other programs of whoever runs the test.
        #[cfg(windows)]
        let playing = {
            assert_eq!(playing["notes"], json!([]), "{playing:#}");
            let play = json!({"handle": handle, "input_device": "system", "output_device": device});
            let playing = client.session("play", play, "mcp-play");
            assert_eq!(playing["input_device"], "system", "{playing:#}");
            assert_eq!(playing["notes"].as_array().unwrap().len(), 1, "{playing:#}");
            playing
        };

        // The client leaves: the state that played is kept in the file told.
        let state = PathBuf::from(playing["state_files"][0].as_str().unwrap());
        assert!(!state.exists());
        client.leave();
        assert!(state.exists());
        std::fs::remove_file(state).unwrap();
    }
}
