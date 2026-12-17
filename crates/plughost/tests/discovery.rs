//! Static discovery and native inspection through the public Scanner API.
use std::fs;
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use plughost::{ScanControl, ScanEvent, ScanOutcome, ScanStage, Scanner, Source};

mod support;

use support::{copy, helper, plugins};

#[path = "discovery/selection.rs"]
mod selection;

const ROUTING_ID: &str = "706C7567686F7374526F7574696E6701";
const STATIC_ID: &str = "00000000000000000000000000000001";
const METADATA: &str = r#"{"Classes":[{"CID":"00000000000000000000000000000001","Category":"Audio Module Class","Name":"Static only"}]}"#;

fn classes(outcome: &ScanOutcome) -> &[plughost::PluginInfo] {
    let ScanOutcome::Found(classes) = outcome else {
        panic!("{outcome:?}")
    };
    classes
}

#[test]
#[ignore = "needs repository test plugins; no native bundle loading"]
fn crashing_and_hanging_modules_stay_out_of_the_cache() {
    let directory = tempfile::tempdir().unwrap();
    let cache = directory.path().join("cache.json");
    let plugins = plugins();
    let scanner = Scanner::new(&directory.path().join("missing-helper"), &cache)
        .directories(vec![plugins.clone()]);
    let catalog = scanner.discover();
    for name in [
        "plughost-test-crash-on-scan",
        "plughost-test-hang-on-scan",
        "plughost-test-delay",
    ] {
        for extension in ["vst3", "clap"] {
            let path = plugins.join(format!("{name}.{extension}"));
            let scan = catalog
                .bundles
                .iter()
                .find(|scan| scan.path == path)
                .unwrap();
            assert_eq!(scan.outcome, ScanOutcome::NotInspected);
            assert_eq!(
                (scan.source, scan.failures, scan.excluded),
                (Source::Inspected, 0, false)
            );
        }
    }
    assert!(!cache.exists());
    // Registry errors are reported independently; they cannot force native bundle loading.
    #[cfg(target_os = "macos")]
    assert!(matches!(catalog.audio_units, ScanOutcome::Failed(_)));
}

#[test]
#[ignore = "needs helper and routing VST3 fixture"]
fn static_metadata_never_substitutes_for_native_inspection_or_native_cache() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("routing.vst3");
    let original = plugins().join("plughost-test-routing.vst3");
    #[cfg(target_os = "macos")]
    copy(&original, &bundle);
    #[cfg(target_os = "windows")]
    {
        // The Windows fixture is a single module; use the standard directory bundle layout.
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
    let metadata = bundle.join("Contents/Resources/moduleinfo.json");
    fs::create_dir_all(metadata.parent().unwrap()).unwrap();
    fs::write(&metadata, METADATA).unwrap();
    let cache = directory.path().join("cache.json");
    let scanner = Scanner::new(&helper(), &cache).directories(vec![directory.path().to_owned()]);
    let discovered = scanner.discover();
    assert_eq!(discovered.bundles[0].source, Source::ModuleInfo);
    assert_eq!(
        classes(&discovered.bundles[0].outcome)[0]
            .id
            .class_id()
            .as_str(),
        STATIC_ID
    );
    assert!(!cache.exists());
    let inspected = scanner.scan(&|_| {}).unwrap();
    assert_eq!(inspected.bundles[0].source, Source::Loaded);
    assert_eq!(
        classes(&inspected.bundles[0].outcome)[0]
            .id
            .class_id()
            .as_str(),
        ROUTING_ID
    );
    let saved = fs::read(&cache).unwrap();
    for catalog in [scanner.discover(), scanner.scan(&|_| {}).unwrap()] {
        assert_eq!(catalog.bundles[0].source, Source::Cache);
        assert_eq!(
            classes(&catalog.bundles[0].outcome)[0]
                .id
                .class_id()
                .as_str(),
            ROUTING_ID
        );
    }
    assert_eq!(fs::read(&cache).unwrap(), saved);
    // A cache of an earlier schema is not read; even successes must be rechecked.
    let mut legacy: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    legacy["schema"] = 3.into();
    fs::write(&cache, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(scanner.discover().bundles[0].source, Source::ModuleInfo);
    assert_eq!(
        scanner.scan(&|_| {}).unwrap().bundles[0].source,
        Source::Loaded
    );
    // Invalid metadata invalidates the old fingerprint and remains explicitly uninspected.
    fs::write(&metadata, "invalid metadata").unwrap();
    let before = fs::read(&cache).unwrap();
    assert_eq!(
        scanner.discover().bundles[0].outcome,
        ScanOutcome::NotInspected
    );
    assert_eq!(fs::read(&cache).unwrap(), before);
    assert_eq!(
        classes(&scanner.scan(&|_| {}).unwrap().bundles[0].outcome)[0]
            .id
            .class_id()
            .as_str(),
        ROUTING_ID
    );
    // Explicit retry also always calls native code, even when moduleinfo is valid.
    fs::write(&metadata, METADATA).unwrap();
    let retried = scanner.retry(&bundle).unwrap();
    assert_eq!(retried.source, Source::Loaded);
    assert_eq!(
        classes(&retried.outcome)[0].id.class_id().as_str(),
        ROUTING_ID
    );
}

/// Scans copies of the fixtures `expected` names and checks each class's kind as scanned and as
/// read back from the cache.
fn assert_kinds(expected: &[(&str, plughost::PluginKind)]) {
    let directory = tempfile::tempdir().unwrap();
    for (name, _) in expected {
        let bundle = directory.path().join(name);
        #[cfg(target_os = "windows")]
        if name.ends_with(".vst3") {
            // The Windows fixture is a single module; use the standard directory bundle layout.
            let native = bundle.join("Contents/x86_64-win").join(name);
            fs::create_dir_all(native.parent().unwrap()).unwrap();
            copy(&plugins().join(name), &native);
            continue;
        }
        copy(&plugins().join(name), &bundle);
    }
    let kinds = |catalog: &plughost::Catalog, source: Source| {
        for (name, kind) in expected {
            let scan = catalog
                .bundles
                .iter()
                .find(|scan| scan.path.file_name() == Some(name.as_ref()))
                .unwrap();
            assert_eq!(scan.source, source, "{name}");
            let kinds: Vec<_> = classes(&scan.outcome).iter().map(|c| c.kind).collect();
            assert_eq!(kinds, [*kind], "{name}");
        }
    };
    let scanner = Scanner::new(&helper(), &directory.path().join("cache.json"))
        .directories(vec![directory.path().to_owned()]);
    kinds(&scanner.scan(&|_| {}).unwrap(), Source::Loaded);
    kinds(&scanner.discover(), Source::Cache);
}

#[test]
#[ignore = "needs helper and routing VST3/CLAP fixtures"]
fn a_clap_note_effect_is_a_midi_effect_and_a_vst3_one_an_effect() {
    assert_kinds(&[
        (
            "plughost-test-routing-note-effect.clap",
            plughost::PluginKind::MidiEffect,
        ),
        // VST3 has no sub-category for MIDI effects.
        ("plughost-test-routing.vst3", plughost::PluginKind::Effect),
    ]);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs helper and AU fixtures"]
fn audio_unit_midi_processors_and_music_effects_have_kinds_of_their_own() {
    assert_kinds(&[
        (
            "plughost-test-au-midi.component",
            plughost::PluginKind::MidiEffect,
        ),
        (
            "plughost-test-au-music.component",
            plughost::PluginKind::MusicEffect,
        ),
    ]);
}

#[test]
#[ignore = "needs helper and hang-on-scan VST3 fixture"]
fn an_inspection_times_out_at_the_configured_stall_timeout() {
    let directory = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let scan = Scanner::new(&helper(), &directory.path().join("cache.json"))
        .stall_timeout(Duration::from_secs(1))
        .inspect(&plugins().join("plughost-test-hang-on-scan.vst3"))
        .unwrap();
    assert_eq!(scan.outcome, ScanOutcome::TimedOut);
    assert_eq!(scan.source, Source::Loaded);
    // A retry would wait a day for someone to answer the plugin.
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
#[ignore = "needs helper and crash-on-scan VST3 fixture"]
fn discovery_preserves_a_cached_failure_without_retrying_or_incrementing_it() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("plughost-test-crash-on-scan.vst3");
    copy(&plugins().join("plughost-test-crash-on-scan.vst3"), &bundle);
    let cache = directory.path().join("cache.json");
    let scanned = Scanner::new(&helper(), &cache)
        .directories(vec![directory.path().to_owned()])
        .scan(&|_| {})
        .unwrap();
    assert!(matches!(
        scanned.bundles[0].outcome,
        ScanOutcome::Crashed(_)
    ));
    let before = fs::read(&cache).unwrap();
    let scanner = Scanner::new(&directory.path().join("missing-helper"), &cache)
        .directories(vec![directory.path().to_owned()]);
    for _ in 0..2 {
        let discovered = scanner.discover();
        let result = &discovered.bundles[0];
        assert_eq!(result.source, Source::Cache);
        assert_eq!(result.outcome, scanned.bundles[0].outcome);
        assert_eq!((result.failures, result.excluded), (1, false));
        assert_eq!(fs::read(&cache).unwrap(), before);
    }
}

#[test]
#[ignore = "needs helper, the delay CLAP fixture and the crash-on-scan VST3 fixture"]
fn a_scanner_without_a_cache_finds_classes_and_keeps_no_failure() {
    let scanner = Scanner::without_cache(&helper());
    for scan in [
        scanner.inspect(&plugins().join("plughost-test-delay.clap")),
        scanner.retry(&plugins().join("plughost-test-delay.clap")),
    ] {
        assert!(!scan.unwrap().plugins().is_empty());
    }
    // With nothing kept between calls, a bundle that crashes is never excluded, and nothing is
    // written next to it.
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("plughost-test-crash-on-scan.vst3");
    copy(&plugins().join("plughost-test-crash-on-scan.vst3"), &bundle);
    let scanner = scanner.directories(vec![directory.path().to_owned()]);
    for _ in 0..2 {
        let inspected = scanner.inspect(&bundle).unwrap();
        let scanned = scanner.scan(&|_| {}).unwrap().bundles.remove(0);
        for crashed in [inspected, scanned] {
            assert!(matches!(crashed.outcome, ScanOutcome::Crashed(_)));
            assert_eq!((crashed.failures, crashed.excluded), (1, false));
        }
    }
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
#[ignore = "needs helper and crash-on-scan VST3 fixture"]
fn interrupted_rescan_drops_old_failures() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("plughost-test-crash-on-scan.vst3");
    copy(&plugins().join("plughost-test-crash-on-scan.vst3"), &bundle);
    let cache = directory.path().join("cache.json");
    let scanner = Scanner::new(&helper(), &cache).directories(vec![directory.path().to_owned()]);
    scanner.scan(&|_| {}).unwrap();
    let excluded = &scanner.scan(&|_| {}).unwrap().bundles[0];
    assert_eq!((excluded.failures, excluded.excluded), (2, true));
    // An update changes the binary; the next scan cannot start its helper.
    let executable = if cfg!(target_os = "macos") {
        bundle.join("Contents/MacOS/plughost-test-crash-on-scan")
    } else if cfg!(target_os = "linux") {
        bundle.join(format!(
            "Contents/{}-linux/plughost-test-crash-on-scan.so",
            std::env::consts::ARCH
        ))
    } else {
        bundle.clone()
    };
    fs::OpenOptions::new()
        .append(true)
        .open(executable)
        .unwrap()
        .write_all(&[0])
        .unwrap();
    let interrupted = &Scanner::new(&directory.path().join("missing-helper"), &cache)
        .directories(vec![directory.path().to_owned()])
        .scan(&|_| {})
        .unwrap()
        .bundles[0];
    assert!(
        matches!(interrupted.outcome, ScanOutcome::Failed(_)),
        "{:?}",
        interrupted.outcome
    );
    assert_eq!((interrupted.failures, interrupted.excluded), (0, false));
}

#[test]
#[ignore = "needs helper and slow-unload fixtures"]
fn module_loading_is_reported_before_the_module_unloads() {
    // The fixture takes half a second to exit its module or deinitialize its CLAP entry.
    const UNLOAD: Duration = Duration::from_millis(500);
    for extension in ["vst3", "clap"] {
        let directory = tempfile::tempdir().unwrap();
        let name = format!("plughost-test-slow-unload.{extension}");
        copy(&plugins().join(&name), &directory.path().join(&name));
        let (loaded, finished) = (Mutex::new(None), Mutex::new(None));
        let scanned = Scanner::new(&helper(), &directory.path().join("cache.json"))
            .directories(vec![directory.path().to_owned()])
            .scan_controlled(&ScanControl::default(), &|event| match event {
                ScanEvent::Progress {
                    stage: ScanStage::ModuleLoaded,
                    ..
                } => *loaded.lock().unwrap() = Some(Instant::now()),
                ScanEvent::BundleFinished(_) => *finished.lock().unwrap() = Some(Instant::now()),
                _ => {}
            })
            .unwrap();
        assert!(
            matches!(scanned.bundles[0].outcome, ScanOutcome::Found(_)),
            "{extension}"
        );
        let unloading = finished.lock().unwrap().unwrap() - loaded.lock().unwrap().unwrap();
        assert!(unloading >= UNLOAD, "{extension}: {unloading:?}");
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs routing CLAP fixture"]
fn clap_metadata_cannot_be_misreported_as_vst3_classes() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("routing.clap");
    copy(&plugins().join("plughost-test-routing.clap"), &bundle);
    let metadata = bundle.join("Contents/Resources/moduleinfo.json");
    fs::create_dir_all(metadata.parent().unwrap()).unwrap();
    fs::write(metadata, METADATA).unwrap();
    let catalog = Scanner::new(&helper(), &directory.path().join("cache.json"))
        .directories(vec![directory.path().to_owned()])
        .discover();
    assert_eq!(catalog.bundles[0].outcome, ScanOutcome::NotInspected);
}

#[test]
#[ignore = "needs helper and the compatibility VST3 fixture (.ps1 or .sh build scripts)"]
fn a_vst3_class_lists_the_classes_its_factory_says_it_replaces() {
    let scanner = Scanner::without_cache(&helper());
    let replaces = |bundle: &str| {
        let scan = scanner.inspect(&plugins().join(bundle)).unwrap();
        classes(&scan.outcome)[0].replaces.clone()
    };
    let expected = [
        "56535432706C676864656C6179000000",
        "706C7567686F737444656C61790000FF",
    ]
    .map(|id| plughost::PluginId::new(plughost::PluginFormat::Vst3, id));
    assert_eq!(replaces("plughost-test-compatibility.vst3"), expected);
    assert!(replaces("plughost-test-delay.vst3").is_empty());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs helper and the compatibility VST3 fixture (.sh build script)"]
fn a_bundle_s_module_info_lists_what_its_classes_replace_in_place_of_the_factory() {
    const OLD: &str = "0123456789ABCDEF0123456789ABCDEF";
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("plughost-test-compatibility.vst3");
    copy(&plugins().join("plughost-test-compatibility.vst3"), &bundle);
    let resources = bundle.join("Contents/Resources");
    fs::create_dir_all(&resources).unwrap();
    // The module info names the audio class by the ID the factory gives it.
    let class = Scanner::without_cache(&helper())
        .inspect(&plugins().join("plughost-test-compatibility.vst3"))
        .unwrap();
    let new = classes(&class.outcome)[0].id.class_id().to_string();
    fs::write(
        resources.join("moduleinfo.json"),
        format!(r#"{{"Compatibility": [{{"New": "{new}", "Old": ["{OLD}"]}}]}}"#),
    )
    .unwrap();
    let scan = Scanner::without_cache(&helper()).inspect(&bundle).unwrap();
    assert_eq!(
        classes(&scan.outcome)[0].replaces,
        [plughost::PluginId::new(plughost::PluginFormat::Vst3, OLD)]
    );
}
