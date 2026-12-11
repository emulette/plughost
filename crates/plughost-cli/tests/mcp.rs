//! `plughost mcp` driven as an agent drives it, over its stdin and stdout, on the repository's
//! test plugins, with the command serving as its own helper. Build the test plugins with
//! `scripts/build-test-plugins.sh` (`.ps1` on Windows) first. On macOS the editor's picture
//! needs screen recording permission for the process that runs the test.

#![cfg(any(target_os = "macos", windows))]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

mod schema;
mod support;

fn plugins() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins")
}

/// A client of one `plughost mcp` server.
struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u64,
}

impl Client {
    fn start() -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_plughost"))
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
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
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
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

    let checked = client.command("check", &[&folder.join("plughost-test-delay.clap")]);
    assert_eq!(checked["passed"], true, "{checked:#}");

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
    let opened = client.call(
        "open",
        json!({"arguments": ["--chain", chain, "--folder", folder, "--cache", cache]}),
    );
    let handle = opened["handle"].clone();
    let read = client.call("params", json!({"handle": handle, "get": ["0"]}));
    assert_eq!(read["parameters"][0]["value"], 0.25);
    client.call("close", json!({"handle": handle}));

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
    assert!(analysis["file"]["loudness"].is_f64(), "{analysis:#}");
    assert_eq!(analysis["compared"]["null"], true, "{analysis:#}");

    let opened = client.call(
        "open",
        json!({"arguments": [folder.join("plughost-test-editor.clap")]}),
    );
    let picture = path("editor.png");
    let taken = client.call(
        "screenshot",
        json!({"handle": opened["handle"], "out": picture, "wait": 500}),
    );
    schema::parsed("screenshot", &serde_json::to_vec(&taken).unwrap());
    assert!(taken["width"].as_u64().unwrap() > 0);
    assert!(picture.exists());
}
