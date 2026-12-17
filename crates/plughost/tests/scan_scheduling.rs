//! Scanner scheduling against a real external helper boundary with controlled completion gates.
#[path = "scan_scheduling/cache.rs"]
mod cache;
#[path = "scan_scheduling/control.rs"]
mod control;
#[path = "scan_scheduling/regressions.rs"]
mod regressions;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use interprocess::local_socket::Stream;
use interprocess::local_socket::prelude::*;
use plughost::{ScanControl, ScanEvent, ScanOutcome, ScanStage, ScanTarget, Scanner};
use plughost_core::ipc::{
    HELPER_VARIABLE, Hello, MessageReader, MessageWriter, PROTOCOL_VERSION, Request, Response,
};

/// How long a helper may take to reach a gate or marker before the test fails: long enough for a
/// loaded machine to start a freshly copied executable.
const REACH: Duration = Duration::from_secs(30);

fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("cache-child") {
        cache::child(&args[2], Path::new(&args[3]));
        return;
    }
    // A chain starts its helper in host mode; only the protocol fault is used there.
    if matches!(args.get(1).map(String::as_str), Some("scan" | "host")) {
        peer(
            &args[2],
            plughost_core::ipc::bootstrap::read_token().unwrap(),
        );
        return;
    }
    if args.get(1).map(String::as_str) == Some("--regression") {
        regressions::run(Some(&args[2]));
        return;
    }
    for jobs in [None, Some(0), Some(2)] {
        scheduling(jobs);
    }
    control::run();
    cache::run();
    regressions::run(None);
}

/// Connects to the application's socket `name`, as the helper does: a file on macOS, a named pipe
/// on Windows.
fn connect(name: &str) -> Stream {
    #[cfg(target_os = "macos")]
    let name = name
        .to_fs_name::<interprocess::local_socket::GenericFilePath>()
        .unwrap();
    #[cfg(target_os = "windows")]
    let name = name
        .to_ns_name::<interprocess::local_socket::GenericNamespaced>()
        .unwrap();
    Stream::connect(name).unwrap()
}

fn peer(name: &str, token: u64) {
    let executable = std::env::current_exe().unwrap();
    let root = executable.parent().unwrap();
    let fault = fs::read_to_string(root.join("fault")).unwrap_or_default();
    if fault == "variable" {
        let value = std::env::var(HELPER_VARIABLE).unwrap_or_default();
        fs::write(root.join("variable"), value).unwrap();
    }
    if fault == "exit-before-connect" {
        return;
    }
    if fault == "connect" {
        fs::write(root.join("boot.started"), std::process::id().to_string()).unwrap();
        loop {
            thread::park();
        }
    }
    let mut stream = connect(name);
    if fault == "hello" {
        use std::io::Write;
        stream.write_all(&[1]).unwrap();
        fs::write(root.join("boot.started"), std::process::id().to_string()).unwrap();
        loop {
            thread::park();
        }
    }
    let mut read = MessageReader::new(&stream);
    let mut write = MessageWriter::new(&stream);
    write
        .write(&Hello {
            protocol: if fault == "protocol" {
                "0.0.0".to_owned()
            } else {
                PROTOCOL_VERSION.to_owned()
            },
            token: if fault == "wrong-hello" {
                token ^ 1
            } else {
                token
            },
        })
        .unwrap();
    if fault == "wrong-hello" || fault == "protocol" {
        return;
    }
    if fault == "closed" {
        drop(read);
        drop(write);
        fs::write(root.join("boot.started"), std::process::id().to_string()).unwrap();
        loop {
            thread::park();
        }
    }
    while let Ok(request) = read.read::<Request>() {
        match request {
            Request::Scan { bundle, .. } => {
                if fault == "crash-scan" {
                    std::process::exit(1);
                }
                let gate = bundle.parent().unwrap();
                fs::write(
                    bundle.with_extension("started"),
                    std::process::id().to_string(),
                )
                .unwrap();
                // Outlasts the test's own waits, and ends a helper whose test failed before
                // releasing it.
                let deadline = Instant::now() + 2 * REACH;
                while !gate.join("release").exists() && !bundle.with_extension("release").exists() {
                    assert!(
                        Instant::now() < deadline,
                        "completion gate was never released"
                    );
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "polls until the deadline; nothing signals the change"
                    )]
                    thread::sleep(Duration::from_millis(5));
                }
                write.write(&Response::ModuleLoaded).unwrap();
                write.write(&Response::Done).unwrap();
            }
            Request::ListAudioUnits => {
                if fault == "registry" {
                    fs::write(
                        root.join("registry.started"),
                        std::process::id().to_string(),
                    )
                    .unwrap();
                    loop {
                        thread::park();
                    }
                }
                write.write(&Response::Done).unwrap();
            }
            Request::Shutdown => return,
            _ => panic!("unexpected request"),
        }
    }
}

fn bundle(root: &Path, name: &str) -> PathBuf {
    let path = root.join(format!("{name}.clap"));
    #[cfg(target_os = "macos")]
    {
        let contents = path.join("Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::write(contents.join("Info.plist"),
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>fixture</string><key>CFBundlePackageType</key><string>BNDL</string></dict></plist>").unwrap();
        fs::copy(
            std::env::current_exe().unwrap(),
            contents.join("MacOS/fixture"),
        )
        .unwrap();
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
    path
}

/// A temporary directory that holds bundles, gates, and a scan cache.
struct Directory(tempfile::TempDir);
impl Directory {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self) -> &Path {
        self.0.path()
    }
    fn scanner(&self) -> Scanner {
        Scanner::new(
            &std::env::current_exe().unwrap(),
            &self.path().join("cache.json"),
        )
        .directories(vec![self.path().to_owned()])
    }
}

fn scheduling(jobs: Option<usize>) {
    let directory = Directory::new();
    let root = directory.path();
    let first = bundle(root, "a");
    let second = bundle(root, "b");
    let mut scanner = directory.scanner();
    if let Some(jobs) = jobs {
        scanner = scanner.jobs(jobs);
    }
    // Each bundle's helper start and its outcome, in the order the scan reported them.
    let reported = Arc::new(Mutex::new(Vec::new()));
    let recorded = reported.clone();
    let worker = thread::spawn(move || {
        scanner
            .scan_controlled(&ScanControl::default(), &|event| {
                let entry = match event {
                    ScanEvent::Progress {
                        item,
                        stage: ScanStage::StartingHelper,
                    } => match &item.target {
                        ScanTarget::Bundle(path) => (path.clone(), "started"),
                        _ => return,
                    },
                    ScanEvent::BundleFinished(scan) => (scan.path.clone(), "finished"),
                    _ => return,
                };
                recorded.lock().unwrap().push(entry);
            })
            .unwrap()
    });
    let reached = |path: &Path| {
        let deadline = Instant::now() + REACH;
        while !path.exists() {
            assert!(
                Instant::now() < deadline,
                "{} was never reached",
                path.display()
            );
            #[expect(
                clippy::disallowed_methods,
                reason = "polls until the deadline; nothing signals the change"
            )]
            thread::sleep(Duration::from_millis(5));
        }
    };
    reached(&first.with_extension("started"));
    // With two jobs, the second helper starts while the first one is held.
    if jobs == Some(2) {
        reached(&second.with_extension("started"));
    }
    fs::write(root.join("release"), []).unwrap();
    let catalog = worker.join().unwrap();
    assert_eq!(catalog.bundles.len(), 2);
    assert!(
        catalog
            .bundles
            .iter()
            .all(|s| matches!(&s.outcome, ScanOutcome::Found(classes) if classes.is_empty()))
    );
    let reported = reported.lock().unwrap();
    let position = |path: &Path, what: &str| {
        reported
            .iter()
            .position(|(reported, kind)| reported == path && *kind == what)
            .unwrap()
    };
    assert_eq!(
        position(&second, "started") < position(&first, "finished"),
        jobs == Some(2),
        "jobs={jobs:?}: native helper admissions overlapped: {reported:?}"
    );
}
