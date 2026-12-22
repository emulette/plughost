//! A port of another process that comes back after the input opened: CoreMIDI tells a process of
//! other processes' ports only through the run loop of the thread that made its first client. So
//! this test is alone in its executable, where the crate makes that client. The other process is
//! this executable again, which makes a virtual source when `SOURCE` names it.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use midir::os::unix::VirtualOutput;
use plughost_device::{MidiInput, PortChange};

const SOURCE: &str = "PLUGHOST_DEVICE_TEST_SOURCE";
const TEST: &str = "an_input_connects_again_to_a_port_another_process_brings_back";
/// What the other process prints once its source is there.
const READY: &str = "source ready";
/// How long the test waits for what it expects before it fails.
const WAIT: Duration = Duration::from_secs(10);

/// This executable as another process with a virtual source named `name`, once it says so. It
/// sends a note on for each line it reads, and ends when its input does.
fn source(name: &str) -> Child {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST, "--nocapture", "--test-threads", "1"])
        .env(SOURCE, name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Read on a thread of its own, which reads to the end, so that a process that stalls fails
    // the test.
    let stdout = child.stdout.take().unwrap();
    let (ready, readied) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            // The test harness may have begun the line with the test's name.
            if line.ends_with(READY) {
                let _ = ready.send(());
            }
        }
    });
    if readied.recv_timeout(WAIT).is_err() {
        let _ = child.kill();
        panic!("the other process did not make its source");
    }
    child
}

/// The other process's part.
fn be_the_source(name: &str) {
    let mut source = midir::MidiOutput::new("test")
        .unwrap()
        .create_virtual(name)
        .unwrap();
    #[expect(
        clippy::disallowed_methods,
        reason = "the child process tells the test it is ready on its standard output"
    )]
    let mut stdout = std::io::stdout();
    writeln!(stdout, "{READY}").unwrap();
    stdout.flush().unwrap();
    for line in std::io::stdin().lock().lines() {
        line.unwrap();
        source.send(&[0x90, 60, 100]).unwrap();
    }
}

#[test]
fn an_input_connects_again_to_a_port_another_process_brings_back() {
    if let Ok(name) = std::env::var(SOURCE) {
        be_the_source(&name);
        return;
    }
    let name = format!("plughost-device other process {}", std::process::id());
    // ALSA lists a port with its client's name before its own.
    let listed = if cfg!(target_os = "linux") {
        format!("test:{name}")
    } else {
        name.clone()
    };
    let mut first = source(&name);
    let (input, mut receiver) = MidiInput::open(&listed).unwrap();
    drop(first.stdin.take());
    first.wait().unwrap();
    assert_eq!(input.next_change(WAIT), Some(PortChange::Disconnected));
    let mut second = source(&name);
    assert_eq!(input.next_change(WAIT), Some(PortChange::Connected));
    writeln!(second.stdin.as_mut().unwrap()).unwrap();
    let deadline = Instant::now() + WAIT;
    let message = loop {
        if let Some(message) = receiver.pop_before(Instant::now()) {
            break message;
        }
        assert!(
            Instant::now() < deadline,
            "no message from the other process"
        );
        std::thread::yield_now();
    };
    assert_eq!(message.bytes(), [0x90, 60, 100]);
    drop(second.stdin.take());
    second.wait().unwrap();
}
