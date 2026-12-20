use super::*;
use plughost::{HoldReason, ScanAction, ScanControl, ScanEvent, ScanPolicy, ScanStage, ScanTarget};
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs helper and SDK-generated moduleinfo fixtures"]
fn sdk_metadata_matches_the_native_factory() {
    let directory = tempfile::tempdir().unwrap();
    for name in ["again", "adelay", "note-expression-synth"] {
        let path = plugins().join(format!("{name}.vst3"));
        let scanner = Scanner::new(&helper(), &directory.path().join(format!("{name}.json")))
            .directories(vec![plugins()])
            .policy(ScanPolicy::new(ScanAction::Block).bundle(&path, ScanAction::Allow));
        let discovered = scanner.discover();
        let metadata = discovered
            .bundles
            .iter()
            .find(|scan| scan.path == path)
            .unwrap();
        assert_eq!(metadata.source, Source::ModuleInfo);
        let loaded = scanner.retry(&path).unwrap();
        assert_eq!(loaded.source, Source::Loaded);
        assert_eq!(
            classes(&metadata.outcome),
            classes(&loaded.outcome),
            "{name}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs helper and Apple AU registry; no instantiation"]
fn audio_unit_policy_filters_both_progress_and_catalog() {
    use std::sync::Mutex;
    let directory = tempfile::tempdir().unwrap();
    let selected = "6175667864656C796170706C";
    let policy = ScanPolicy::new(ScanAction::Block)
        .audio_unit(selected, ScanAction::Block)
        .audio_unit(selected.to_ascii_lowercase(), ScanAction::Allow);
    let scanner = Scanner::new(&helper(), &directory.path().join("cache.json"))
        .directories(Vec::new())
        .policy(policy);
    let notified = Mutex::new(Vec::new());
    let catalog = scanner.discover_controlled(&ScanControl::default(), &|event| {
        if let ScanEvent::Progress {
            stage: ScanStage::ClassFound(class),
            ..
        } = event
        {
            notified
                .lock()
                .unwrap()
                .push(class.id.class_id().to_string());
        }
    });
    assert_eq!(*notified.lock().unwrap(), [selected]);
    let units = classes(&catalog.audio_units);
    assert_eq!(units.len(), 1);
    assert_eq!(units[0].id.class_id().as_str(), selected);
    assert_eq!(catalog.plugins().len(), 1);
    let blocked = scanner.policy(ScanPolicy::default().audio_unit(selected, ScanAction::Block));
    assert!(
        !classes(&blocked.discover().audio_units)
            .iter()
            .any(|unit| unit.id.class_id().as_str() == selected)
    );
    assert!(!directory.path().join("cache.json").exists());
}

#[test]
#[ignore = "needs helper and repository crash/routing fixtures"]
fn explicit_policy_blocks_scan_and_retry() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("plughost-test-crash-on-scan.vst3");
    copy(&plugins().join("plughost-test-crash-on-scan.vst3"), &bundle);
    let cache = directory.path().join("cache.json");
    let scanner = Scanner::new(&helper(), &cache).directories(vec![directory.path().to_owned()]);
    for _ in 0..2 {
        scanner.scan(&|_| {}).unwrap();
    }
    let saved = fs::read(&cache).unwrap();
    let blocked = scanner.policy(ScanPolicy::default().bundle(&bundle, ScanAction::Block));
    let native = AtomicUsize::new(0);
    let events = |event: &ScanEvent| {
        if let ScanEvent::Progress {
            item,
            stage: ScanStage::StartingHelper,
        } = event
            && matches!(item.target, ScanTarget::Bundle(_))
        {
            native.fetch_add(1, Ordering::Relaxed);
        }
    };
    let control = ScanControl::default();
    for scan in [
        blocked
            .discover_controlled(&control, &events)
            .bundles
            .remove(0),
        blocked
            .scan_controlled(&control, &events)
            .unwrap()
            .bundles
            .remove(0),
        blocked
            .retry_controlled(&bundle, &control, &events)
            .unwrap(),
    ] {
        assert_eq!(scan.outcome, ScanOutcome::Blocked);
        assert_eq!((scan.failures, scan.excluded), (2, true));
    }
    assert_eq!(native.load(Ordering::Relaxed), 0);
    assert_eq!(fs::read(&cache).unwrap(), saved);
    let allowed =
        blocked.policy(ScanPolicy::new(ScanAction::Block).bundle(&bundle, ScanAction::Allow));
    assert_eq!(
        allowed.scan(&|_| {}).unwrap().bundles[0].source,
        Source::Cache
    );
    let retried = allowed.retry(&bundle).unwrap();
    assert_eq!(retried.source, Source::Loaded);
    assert_eq!(retried.failures, 3);
}

#[test]
#[ignore = "needs helper and repository fixtures"]
fn allow_only_selection_keeps_unselected_modules_unloaded() {
    let directory = tempfile::tempdir().unwrap();
    let plugins = plugins();
    let selected = plugins.join("plughost-test-routing.vst3");
    let policy = ScanPolicy::new(ScanAction::Block)
        .bundle(&selected, ScanAction::Block)
        .bundle(&selected, ScanAction::Allow);
    let catalog = Scanner::new(&helper(), &directory.path().join("cache.json"))
        .directories(vec![plugins])
        .policy(policy)
        .scan(&|_| {})
        .unwrap();
    assert!(catalog.bundles.len() > 2);
    for scan in &catalog.bundles {
        if scan.path == selected {
            assert_eq!(scan.source, Source::Loaded);
            assert_eq!(classes(&scan.outcome)[0].vendor, "plughost");
        } else {
            assert_eq!(scan.outcome, ScanOutcome::Blocked);
            assert_eq!((scan.failures, scan.excluded), (0, false));
        }
    }
    assert_eq!(catalog.plugins().len(), 1);
    assert!(matches!(catalog.audio_units, ScanOutcome::Found(ref items) if items.is_empty()));
}

#[cfg(target_os = "windows")]
#[test]
fn a_bundle_only_for_other_architectures_is_unsupported_rather_than_invalid() {
    let directory = tempfile::tempdir().unwrap();
    // A PE header: the `MZ` stub, the PE header's offset, and the machine.
    let pe = |machine: u16| {
        let mut header = vec![0; 0x80];
        header[..2].copy_from_slice(b"MZ");
        header[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        header[0x40..0x44].copy_from_slice(b"PE\0\0");
        header[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
        header
    };
    // An ARM64EC binary's header names x64, but it is not in the folder the host loads.
    for (name, folder, binary) in [
        ("arm64.vst3", "arm64-win", pe(0xAA64)),
        ("arm64ec.vst3", "arm64ec-win", pe(0x8664)),
        ("text.vst3", "arm64-win", b"not a binary".to_vec()),
    ] {
        let folder = directory.path().join(name).join("Contents").join(folder);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(name), binary).unwrap();
    }
    let scanner = Scanner::new(
        &directory.path().join("no helper"),
        &directory.path().join("cache.json"),
    )
    .directories(vec![directory.path().to_owned()]);
    let outcomes: Vec<_> = scanner
        .discover()
        .bundles
        .into_iter()
        .map(|scan| scan.outcome)
        .collect();
    assert_eq!(
        outcomes,
        [
            ScanOutcome::UnsupportedArchitecture,
            ScanOutcome::UnsupportedArchitecture,
            ScanOutcome::InvalidBundle
        ]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_bundle_only_for_other_architectures_is_unsupported_rather_than_invalid() {
    let directory = tempfile::tempdir().unwrap();
    // A 64-bit little-endian ELF header: the magic, the class, the data encoding, and the
    // machine at offset 18.
    let elf = |machine: u16| {
        let mut header = vec![0; 0x40];
        header[..4].copy_from_slice(b"\x7fELF");
        header[4] = 2;
        header[5] = 1;
        header[18..20].copy_from_slice(&machine.to_le_bytes());
        header
    };
    // Only the host's folder is loaded, so a binary in another does not run here whatever its
    // header says.
    #[cfg(target_arch = "x86_64")]
    let other = "aarch64-linux";
    #[cfg(target_arch = "aarch64")]
    let other = "x86_64-linux";
    for (name, folder, binary) in [
        ("other.vst3", other, elf(183)),
        ("riscv.vst3", "riscv64-linux", elf(243)),
        ("text.vst3", other, b"not a binary".to_vec()),
    ] {
        let folder = directory.path().join(name).join("Contents").join(folder);
        fs::create_dir_all(&folder).unwrap();
        let stem = name.trim_end_matches(".vst3");
        fs::write(folder.join(format!("{stem}.so")), binary).unwrap();
    }
    let scanner = Scanner::new(
        &directory.path().join("no helper"),
        &directory.path().join("cache.json"),
    )
    .directories(vec![directory.path().to_owned()]);
    let outcomes: Vec<_> = scanner
        .discover()
        .bundles
        .into_iter()
        .map(|scan| scan.outcome)
        .collect();
    assert_eq!(
        outcomes,
        [
            ScanOutcome::UnsupportedArchitecture,
            ScanOutcome::UnsupportedArchitecture,
            ScanOutcome::InvalidBundle
        ]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_vst3_that_is_one_file_is_invalid() {
    let directory = tempfile::tempdir().unwrap();
    // A 64-bit little-endian ELF header for the host's machine, as a VST3 module's binary has.
    let mut header = vec![0; 0x40];
    header[..4].copy_from_slice(b"\x7fELF");
    header[4] = 2;
    header[5] = 1;
    #[cfg(target_arch = "x86_64")]
    let machine: u16 = 62;
    #[cfg(target_arch = "aarch64")]
    let machine: u16 = 183;
    header[18..20].copy_from_slice(&machine.to_le_bytes());
    fs::write(directory.path().join("single.vst3"), header).unwrap();
    let scanner = Scanner::new(
        &directory.path().join("no helper"),
        &directory.path().join("cache.json"),
    )
    .directories(vec![directory.path().to_owned()]);
    let outcomes: Vec<_> = scanner
        .discover()
        .bundles
        .into_iter()
        .map(|scan| scan.outcome)
        .collect();
    assert_eq!(outcomes, [ScanOutcome::InvalidBundle]);
}

#[test]
#[ignore = "needs helper and routing VST3 fixture"]
fn file_changes_invalidate_native_results_without_rewriting_discovery_cache() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("routing.vst3");
    let original = plugins().join("plughost-test-routing.vst3");
    #[cfg(target_os = "macos")]
    copy(&original, &bundle);
    #[cfg(target_os = "windows")]
    {
        let native = bundle.join("Contents/x86_64-win/routing.vst3");
        fs::create_dir_all(native.parent().unwrap()).unwrap();
        copy(&original, &native);
    }
    #[cfg(target_os = "linux")]
    {
        // The module takes its bundle's name, so it is renamed with the bundle.
        let architecture = format!("Contents/{}-linux", std::env::consts::ARCH);
        let native = bundle.join(&architecture).join("routing.so");
        fs::create_dir_all(native.parent().unwrap()).unwrap();
        copy(
            &original
                .join(&architecture)
                .join("plughost-test-routing.so"),
            &native,
        );
    }
    let cache = directory.path().join("cache.json");
    let scanner = Scanner::new(&helper(), &cache).directories(vec![directory.path().to_owned()]);
    scanner.scan(&|_| {}).unwrap();
    #[cfg(target_os = "macos")]
    let executable = bundle.join("Contents/MacOS/plughost-test-routing");
    #[cfg(target_os = "windows")]
    let executable = bundle.join("Contents/x86_64-win/routing.vst3");
    #[cfg(target_os = "linux")]
    let executable = bundle.join(format!(
        "Contents/{}-linux/routing.so",
        std::env::consts::ARCH
    ));
    let plist = bundle.join("Contents/Info.plist");
    let metadata = bundle.join("Contents/Resources/moduleinfo.json");
    fs::create_dir_all(metadata.parent().unwrap()).unwrap();
    for file in [&executable, &plist, &metadata] {
        let before = fs::read(&cache).unwrap();
        if file.exists() {
            let modified = fs::metadata(file).unwrap().modified().unwrap() + Duration::from_secs(2);
            fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(modified)
                .unwrap();
        } else {
            fs::write(
                file,
                if file == &metadata {
                    METADATA
                } else {
                    "fixture"
                },
            )
            .unwrap();
        }
        assert_ne!(scanner.discover().bundles[0].source, Source::Cache);
        assert_eq!(fs::read(&cache).unwrap(), before);
        let scan = scanner.scan(&|_| {}).unwrap().bundles.remove(0);
        assert_eq!(scan.source, Source::Loaded);
        assert_eq!(classes(&scan.outcome)[0].id.class_id().as_str(), ROUTING_ID);
        assert_eq!(scanner.discover().bundles[0].source, Source::Cache);
    }
    fs::remove_file(&metadata).unwrap();
    assert_eq!(
        scanner.discover().bundles[0].outcome,
        ScanOutcome::NotInspected
    );
    assert_eq!(
        scanner.scan(&|_| {}).unwrap().bundles[0].source,
        Source::Loaded
    );
    fs::remove_file(&executable).unwrap();
    assert_eq!(
        scanner.scan(&|_| {}).unwrap().bundles[0].outcome,
        ScanOutcome::InvalidBundle
    );
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
    assert!(saved["bundles"].as_object().unwrap().is_empty());
}

#[test]
#[ignore = "needs helper and crash-on-scan fixture"]
fn changed_binary_resets_automatic_failure_exclusion() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("plughost-test-crash-on-scan.vst3");
    copy(&plugins().join("plughost-test-crash-on-scan.vst3"), &bundle);
    let scanner = Scanner::new(&helper(), &directory.path().join("cache.json"))
        .directories(vec![directory.path().to_owned()]);
    // Two failures, which exclude the bundle.
    for _ in 0..2 {
        scanner.scan(&|_| {}).unwrap();
    }
    #[cfg(target_os = "macos")]
    let executable = bundle.join("Contents/MacOS/plughost-test-crash-on-scan");
    #[cfg(target_os = "windows")]
    let executable = bundle;
    #[cfg(target_os = "linux")]
    let executable = bundle.join(format!(
        "Contents/{}-linux/plughost-test-crash-on-scan.so",
        std::env::consts::ARCH
    ));
    let modified = fs::metadata(&executable).unwrap().modified().unwrap() + Duration::from_secs(2);
    fs::File::options()
        .write(true)
        .open(&executable)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let changed = scanner.scan(&|_| {}).unwrap().bundles.remove(0);
    assert_eq!(changed.source, Source::Loaded);
    assert_eq!((changed.failures, changed.excluded), (1, false));
}

#[test]
#[ignore = "needs helper and hang-on-scan fixture"]
fn an_unresponsive_bundle_is_held_after_one_scan_until_it_changes() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("plughost-test-hang-on-scan.vst3");
    copy(&plugins().join("plughost-test-hang-on-scan.vst3"), &bundle);
    let scanner = Scanner::new(&helper(), &directory.path().join("cache.json"))
        .directories(vec![directory.path().to_owned()])
        .stall_timeout(Duration::from_secs(1));
    let started = AtomicUsize::new(0);
    let events = |event: &ScanEvent| {
        if let ScanEvent::Progress {
            item,
            stage: ScanStage::StartingHelper,
        } = event
            && matches!(item.target, ScanTarget::Bundle(_))
        {
            started.fetch_add(1, Ordering::Relaxed);
        }
    };
    let control = ScanControl::default();
    let scan = || {
        scanner
            .scan_controlled(&control, &events)
            .unwrap()
            .bundles
            .remove(0)
    };
    let first = scan();
    assert_eq!(first.outcome, ScanOutcome::TimedOut);
    assert_eq!(first.source, Source::Loaded);
    for held in [&first, &scan()] {
        assert_eq!(held.held, Some(HoldReason::Unresponsive));
        assert_eq!((held.failures, held.excluded), (0, false));
    }
    assert_eq!(started.load(Ordering::Relaxed), 1);
    // A scan that does not run keeps the hold.
    let cancelled = ScanControl::default();
    cancelled.cancel();
    let interrupted = scanner
        .retry_controlled(&bundle, &cancelled, &events)
        .unwrap();
    assert_eq!(interrupted.outcome, ScanOutcome::Cancelled);
    assert_eq!(interrupted.held, Some(HoldReason::Unresponsive));
    // Stopping responding keeps the failures before it.
    let cache = directory.path().join("cache.json");
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
    for entry in saved["bundles"].as_object_mut().unwrap().values_mut() {
        entry["failures"] = 1.into();
    }
    fs::write(&cache, serde_json::to_vec(&saved).unwrap()).unwrap();
    let inspected = scanner.inspect(&bundle).unwrap();
    assert_eq!(inspected.outcome, ScanOutcome::TimedOut);
    assert_eq!(inspected.held, Some(HoldReason::Unresponsive));
    assert_eq!((inspected.failures, inspected.excluded), (1, false));

    #[cfg(target_os = "macos")]
    let executable = bundle.join("Contents/MacOS/plughost-test-hang-on-scan");
    #[cfg(target_os = "windows")]
    let executable = bundle;
    #[cfg(target_os = "linux")]
    let executable = bundle.join(format!(
        "Contents/{}-linux/plughost-test-hang-on-scan.so",
        std::env::consts::ARCH
    ));
    let modified = fs::metadata(&executable).unwrap().modified().unwrap() + Duration::from_secs(2);
    fs::File::options()
        .write(true)
        .open(&executable)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let changed = scan();
    assert_eq!(changed.source, Source::Loaded);
    assert_eq!(changed.held, Some(HoldReason::Unresponsive));
    assert_eq!(started.load(Ordering::Relaxed), 2);
}
