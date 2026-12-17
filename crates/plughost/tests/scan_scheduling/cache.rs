//! Persistence is observed through scanner callbacks and separate scanner processes.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn run() {
    completion_is_persisted_before_notification();
    abrupt_exit_keeps_progress_and_releases_writer_lock();
    parallel_completions_publish_valid_snapshots();
    another_process_cannot_overwrite_an_active_writer();
    #[cfg(unix)]
    inaccessible_bundles_keep_their_cache_entries();
    removed_bundles_leave_the_cache();
    bundles_under_a_missing_directory_keep_their_cache_entries();
    removed_bundles_keep_their_failures();
    a_failure_count_at_its_largest_stays_there();
    #[cfg(target_os = "macos")]
    failed_save_aborts_active_helpers_without_losing_previous_results();
}

fn completion_is_persisted_before_notification() {
    let directory = Directory::new();
    let root = directory.path();
    let plugins = root.join("plugins");
    fs::create_dir(&plugins).unwrap();
    let old = bundle(root, "old");
    fs::write(old.with_extension("release"), []).unwrap();
    let first = bundle(&plugins, "a");
    let second = bundle(&plugins, "b");
    fs::write(first.with_extension("release"), []).unwrap();
    let cache = root.join("cache.json");
    let scanner =
        Scanner::new(&std::env::current_exe().unwrap(), &cache).directories(vec![plugins]);
    scanner.retry(&old).unwrap();
    let durable = AtomicBool::new(false);
    let control = ScanControl::default();
    let result = scanner
        .scan_controlled(&control, &|event| {
            if let ScanEvent::BundleFinished(scan) = event
                && scan.path == first
            {
                let saved: serde_json::Value =
                    serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
                durable.store(
                    saved["bundles"].get(first.to_str().unwrap()).is_some()
                        && saved["bundles"].get(old.to_str().unwrap()).is_some(),
                    Ordering::Relaxed,
                );
                control.cancel();
            }
        })
        .unwrap();
    let has_unwanted_work = second.with_extension("started").exists();
    assert_eq!(result.bundles.len(), 1);
    assert!(!has_unwanted_work);
    assert!(
        durable.load(Ordering::Relaxed),
        "completed entry must reach the cache before its notification"
    );
}

impl Directory {
    fn read(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.path().join("cache.json")).unwrap()).unwrap()
    }
}
fn wait(path: &Path) -> u32 {
    let until = Instant::now() + REACH;
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && let Ok(pid) = text.parse()
        {
            return pid;
        }
        assert!(
            Instant::now() < until,
            "helper did not reach its controlled gate"
        );
        #[expect(
            clippy::disallowed_methods,
            reason = "polls until the deadline; nothing signals the change"
        )]
        thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn child(mode: &str, root: &Path) {
    let scanner = Scanner::new(&std::env::current_exe().unwrap(), &root.join("cache.json"))
        .directories(vec![root.to_path_buf()]);
    match mode {
        "exit" => {
            scanner.scan(&|_| std::process::exit(23)).unwrap();
            panic!("expected completion callback");
        }
        "busy" => {
            let result = scanner.retry(&root.join("b.clap"));
            assert!(
                matches!(result, Err(plughost::Error::Cache(error)) if error.kind() == std::io::ErrorKind::WouldBlock)
            );
        }
        _ => panic!("unknown cache child mode"),
    }
}

fn child_command(mode: &str, root: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.arg("cache-child").arg(mode).arg(root);
    command
}
fn abrupt_exit_keeps_progress_and_releases_writer_lock() {
    let directory = Directory::new();
    let first = bundle(directory.path(), "a");
    let second = bundle(directory.path(), "b");
    fs::write(first.with_extension("release"), []).unwrap();
    let output = child_command("exit", directory.path()).output().unwrap();
    assert_eq!(output.status.code(), Some(23), "{output:?}");
    let saved = directory.read();
    assert!(saved["bundles"].get(first.to_str().unwrap()).is_some());
    assert!(saved["bundles"].get(second.to_str().unwrap()).is_none());
    assert!(!second.with_extension("started").exists());
    // The abrupt exit ran no Rust destructors. A new process can still acquire the cache lock.
    fs::write(second.with_extension("release"), []).unwrap();
    let retried = directory.scanner().retry(&second).unwrap();
    assert!(matches!(retried.outcome, ScanOutcome::Found(_)));
    assert_eq!(directory.read()["bundles"].as_object().unwrap().len(), 2);
    assert_eq!(
        directory.scanner().discover().bundles[0].source,
        plughost::Source::Cache
    );
}
fn parallel_completions_publish_valid_snapshots() {
    use std::sync::atomic::AtomicUsize;
    let directory = Directory::new();
    for index in 0..8 {
        bundle(directory.path(), &format!("{index}"));
    }
    fs::write(directory.path().join("release"), []).unwrap();
    let completed = AtomicUsize::new(0);
    let catalog = directory
        .scanner()
        .jobs(4)
        .scan(&|scan| {
            let snapshot = directory.read();
            assert!(
                snapshot["bundles"]
                    .get(scan.path.to_str().unwrap())
                    .is_some()
            );
            assert_eq!(snapshot["schema"], 6);
            completed.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
    assert_eq!(catalog.bundles.len(), 8);
    assert_eq!(completed.load(Ordering::Relaxed), 8);
    assert_eq!(directory.read()["bundles"].as_object().unwrap().len(), 8);
    assert!(!fs::read_dir(directory.path()).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".plughost-cache-")
    }));
}
fn another_process_cannot_overwrite_an_active_writer() {
    let directory = Directory::new();
    let first = bundle(directory.path(), "a");
    let second = bundle(directory.path(), "b");
    fs::write(second.with_extension("release"), []).unwrap();
    let control = ScanControl::default();
    let worker_control = control.clone();
    let scanner = directory.scanner();
    let worker = thread::spawn(move || scanner.scan_controlled(&worker_control, &|_| {}).unwrap());
    wait(&first.with_extension("started"));
    // The writer holds the cache until the cancellation below, which comes only after the
    // competing process returned, so that process was refused without waiting for the lock.
    let competing = child_command("busy", directory.path()).output().unwrap();
    let started_second = second.with_extension("started").exists();
    // Read-only discovery remains available while the native writer is in a stalled plugin.
    let discovered = directory.scanner().discover();
    control.cancel();
    worker.join().unwrap();
    assert!(competing.status.success(), "{competing:?}");
    assert!(!started_second);
    assert!(
        discovered
            .bundles
            .iter()
            .all(|scan| scan.outcome == ScanOutcome::NotInspected)
    );
    assert!(!directory.path().join("cache.json").exists());
    directory.scanner().retry(&second).unwrap();
}
#[cfg(target_os = "macos")]
fn failed_save_aborts_active_helpers_without_losing_previous_results() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    let directory = Directory::new();
    let plugins = directory.path().join("plugins");
    fs::create_dir(&plugins).unwrap();
    for name in ["a", "b", "c", "d"] {
        bundle(&plugins, name);
    }
    for name in ["a", "c", "d"] {
        fs::write(plugins.join(format!("{name}.release")), []).unwrap();
    }
    let snapshot = Mutex::new(Vec::new());
    let notified = Mutex::new(Vec::new());
    let control = ScanControl::default();
    let permissions = fs::metadata(directory.path()).unwrap().permissions();
    // The registry helper never answers; without the abort, the scan would wait this long.
    let stall_timeout = Duration::from_secs(30);
    let scanner = directory
        .fault("registry")
        .directories(vec![plugins.clone()])
        .jobs(3)
        .stall_timeout(stall_timeout);
    let start = Instant::now();
    let result = scanner.scan_controlled(&control, &|event| {
        if let ScanEvent::BundleFinished(scan) = event {
            notified.lock().unwrap().push(scan.path.clone());
            if scan.path == plugins.join("a.clap") {
                wait(&plugins.join("b.started"));
                wait(&directory.path().join("registry.started"));
                *snapshot.lock().unwrap() = fs::read(directory.path().join("cache.json")).unwrap();
                fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o500)).unwrap();
            }
        }
    });
    fs::set_permissions(directory.path(), permissions).unwrap();
    assert!(
        matches!(result, Err(plughost::Error::Cache(_))),
        "{result:?}"
    );
    assert!(start.elapsed() < stall_timeout);
    assert!(
        !control.is_cancelled(),
        "internal cache abort must not mutate the caller's control"
    );
    assert_eq!(
        fs::read(directory.path().join("cache.json")).unwrap(),
        *snapshot.lock().unwrap()
    );
    assert_eq!(*notified.lock().unwrap(), [plugins.join("a.clap")]);
    assert!(!plugins.join("d.started").exists());
    for pid in [
        wait(&plugins.join("b.started")),
        wait(&directory.path().join("registry.started")),
    ] {
        assert!(
            !std::process::Command::new("/bin/kill")
                .args(["-0", &pid.to_string()])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    // Only the failed item is retried; the earlier cached result is preserved.
    let retried = scanner.retry(&plugins.join("c.clap")).unwrap();
    assert!(matches!(retried.outcome, ScanOutcome::Found(_)));
    assert_eq!(directory.read()["bundles"].as_object().unwrap().len(), 2);
}

fn removed_bundles_leave_the_cache() {
    let directory = Directory::new();
    let root = directory.path();
    let kept = bundle(root, "kept");
    let removed = bundle(root, "removed");
    fs::write(root.join("release"), []).unwrap();
    let scanner = directory.scanner();
    scanner.scan(&|_| {}).unwrap();
    assert!(directory.read()["bundles"][removed.to_str().unwrap()].is_object());
    if removed.is_dir() {
        fs::remove_dir_all(&removed).unwrap();
    } else {
        fs::remove_file(&removed).unwrap();
    }
    // The bundle that is left has not changed, so this scan has no result of its own to save.
    scanner.scan(&|_| {}).unwrap();
    let saved = directory.read();
    assert!(saved["bundles"].get(removed.to_str().unwrap()).is_none());
    assert!(saved["bundles"][kept.to_str().unwrap()].is_object());
    if kept.is_dir() {
        fs::remove_dir_all(&kept).unwrap();
    } else {
        fs::remove_file(&kept).unwrap();
    }
    let catalog = scanner.scan(&|_| {}).unwrap();
    assert!(catalog.bundles.is_empty());
    assert!(directory.read()["bundles"].as_object().unwrap().is_empty());
}

fn bundles_under_a_missing_directory_keep_their_cache_entries() {
    let directory = Directory::new();
    let volume = directory.path().join("volume");
    fs::create_dir(&volume).unwrap();
    let away = bundle(&volume, "away");
    fs::write(volume.join("release"), []).unwrap();
    let scanner = Scanner::new(
        &std::env::current_exe().unwrap(),
        &directory.path().join("cache.json"),
    )
    .directories(vec![volume.clone()]);
    scanner.scan(&|_| {}).unwrap();
    let before = directory.read()["bundles"][away.to_str().unwrap()].clone();
    assert!(before.is_object());
    // The volume is disconnected, and its directory with it.
    let unmounted = directory.path().join("unmounted");
    fs::rename(&volume, &unmounted).unwrap();
    assert!(scanner.scan(&|_| {}).unwrap().bundles.is_empty());
    assert_eq!(directory.read()["bundles"][away.to_str().unwrap()], before);
    // Connected again, the bundle is a cache hit rather than loaded again.
    fs::rename(&unmounted, &volume).unwrap();
    fs::remove_file(volume.join("release")).unwrap();
    let catalog = scanner.scan(&|_| {}).unwrap();
    assert_eq!(catalog.bundles.len(), 1);
    assert_eq!(catalog.bundles[0].source, plughost::Source::Cache);
}

fn removed_bundles_keep_their_failures() {
    let directory = Directory::new();
    let failed = directory.path().join("failed.clap");
    let found = directory.path().join("found.clap");
    let cache = serde_json::json!({
        "schema": 6,
        "architecture": std::env::consts::ARCH,
        "bundles": {
            failed.to_str().unwrap(): {"fingerprint": [], "outcome": "TimedOut", "failures": 2},
            found.to_str().unwrap(): {"fingerprint": [], "outcome": {"Found": []}, "failures": 0},
        },
    });
    fs::write(
        directory.path().join("cache.json"),
        serde_json::to_vec(&cache).unwrap(),
    )
    .unwrap();
    // Neither bundle is on disk under the scanned directory, which exists.
    directory.scanner().scan(&|_| {}).unwrap();
    let saved = directory.read();
    assert_eq!(saved["bundles"][failed.to_str().unwrap()]["failures"], 2);
    assert!(saved["bundles"].get(found.to_str().unwrap()).is_none());
}

fn a_failure_count_at_its_largest_stays_there() {
    let directory = Directory::new();
    let crashing = bundle(directory.path(), "crashing");
    let scanner = directory.fault("crash-scan");
    assert_eq!(scanner.retry(&crashing).unwrap().failures, 1);
    let mut cache = directory.read();
    cache["bundles"][crashing.to_str().unwrap()]["failures"] = u32::MAX.into();
    fs::write(
        directory.path().join("cache.json"),
        serde_json::to_vec(&cache).unwrap(),
    )
    .unwrap();
    assert_eq!(scanner.retry(&crashing).unwrap().failures, u32::MAX);
}

#[cfg(unix)]
fn inaccessible_bundles_keep_their_cache_entries() {
    use std::os::unix::fs::PermissionsExt;

    let directory = Directory::new();
    let restricted = directory.path().join("restricted");
    fs::create_dir(&restricted).unwrap();
    let hidden = bundle(&restricted, "hidden");
    let visible = bundle(directory.path(), "visible");
    fs::write(restricted.join("release"), []).unwrap();
    fs::write(directory.path().join("release"), []).unwrap();
    let scanner = directory.scanner();
    scanner.retry(&hidden).unwrap();
    let before = directory.read()["bundles"][hidden.to_str().unwrap()].clone();
    assert!(before.is_object());

    let permissions = fs::metadata(&restricted).unwrap().permissions();
    fs::set_permissions(&restricted, fs::Permissions::from_mode(0o000)).unwrap();
    let exists = hidden.try_exists();
    let result = scanner.retry(&visible);
    fs::set_permissions(&restricted, permissions).unwrap();

    assert!(matches!(exists, Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied));
    assert!(matches!(result.unwrap().outcome, ScanOutcome::Found(_)));
    assert_eq!(
        directory.read()["bundles"][hidden.to_str().unwrap()],
        before
    );
}
