use plughost::*;
use std::path::PathBuf;
use std::time::Duration;

mod support;

use support::{fixture, helper, plugins, spawn_with};

// Provider queries include helper startup and native loading on a cold runner.
const TIMEOUT: Duration = Duration::from_secs(10);
const HANG_TIMEOUT: Duration = Duration::from_secs(1);

fn bundle() -> PathBuf {
    plugins().join("plughost-test-presets.clap")
}
fn options() -> PresetQueryOptions {
    PresetQueryOptions::default().with_timeout(TIMEOUT)
}
fn query(location: PresetLocation) -> PresetDiscoveryTarget {
    PresetDiscoveryTarget::new("com.studio.plughost.presets", location)
}
#[test]
fn an_invalid_target_is_refused_before_a_helper_starts() {
    // No helper exists at this path: reaching it would fail differently.
    let missing = PathBuf::from("no-such-helper");
    for target in [
        query(PresetLocation::File {
            path: "relative.phcp".into(),
        }),
        PresetDiscoveryTarget::new("bad\0id", PresetLocation::Plugin),
    ] {
        assert!(matches!(
            discover_presets(&missing, &bundle(), &target, &options()),
            Err(Error::Input {
                slot: None,
                error: InputError::PresetDiscoveryTarget,
            })
        ));
    }
}
fn make_chain() -> Chain {
    let mut chain = spawn_with(
        &[fixture(
            PluginFormat::Clap,
            "plughost-test-presets",
            "com.studio.plughost.test-presets",
        )],
        &HostIdentity::default(),
        {
            let mut timeouts = Timeouts::default();
            // Startup and recovery include native loading, which can exceed the short
            // provider-fault deadline on a cold runner. Bound a hanging preset load too.
            timeouts.load = Duration::from_secs(10);
            timeouts
        },
    );
    let config = chain
        .main_bus_config(48000.0, 32, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    chain
}
fn output(chain: &mut Chain) -> Vec<f32> {
    let mut left = vec![0.0; 32];
    let mut right = vec![0.0; 32];
    chain
        .process_audio_f32(
            &BlockContext::new(32),
            &[],
            &mut [&mut left, &mut right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    left
}
#[test]
#[ignore = "needs helper and test plugins"]
fn provider_queries_are_isolated_and_failure_does_not_affect_live_chain() {
    let mut chain = make_chain();
    let providers = preset_providers(&helper(), &bundle(), &options()).unwrap();
    assert_eq!(providers.len(), 1);
    let presets = discover_presets(
        &helper(),
        &bundle(),
        &query(PresetLocation::Plugin),
        &options(),
    )
    .unwrap();
    assert_eq!(presets.presets.len(), 2);
    for (suffix, kind) in [
        ("fail", FailureKind::State),
        ("duplicate", FailureKind::State),
        ("crash", FailureKind::Crashed),
        ("hang", FailureKind::TimedOut),
    ] {
        let query = query(PresetLocation::File {
            path: plugins().join(format!("{suffix}.phcp")),
        });
        let timeout = if suffix == "hang" {
            HANG_TIMEOUT
        } else {
            TIMEOUT
        };
        let options = options().with_timeout(timeout);
        let error = discover_presets(&helper(), &bundle(), &query, &options).unwrap_err();
        assert_eq!(error.kind(), kind, "{suffix}");
        if kind == FailureKind::State {
            // A provider query has no chain slot to name.
            assert!(
                matches!(error, Error::Operation { slot: None, .. }),
                "{suffix}: {error:?}"
            );
        }
        assert_eq!(output(&mut chain), vec![1.0; 32]);
    }
}
#[test]
#[ignore = "needs helper and test plugins"]
fn a_provider_finds_its_support_folder_in_the_environment_given() {
    let home = tempfile::tempdir().unwrap();
    let (name, support) = if cfg!(windows) {
        ("APPDATA", home.path().to_path_buf())
    } else {
        ("HOME", home.path().join("Library/Application Support"))
    };
    let options = options().with_environment(vec![(name.into(), home.path().into())]);
    let providers = preset_providers(&helper(), &bundle(), &options).unwrap();
    let user = PresetLocation::File {
        path: support.join("plughost-test/presets"),
    };
    assert!(
        providers[0]
            .locations
            .iter()
            .any(|location| location.location == user),
        "{:?}",
        providers[0].locations
    );
}
/// A path the helper protocol cannot carry: invalid UTF-8, or a lone UTF-16 surrogate.
fn unencodable() -> PathBuf {
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(b"invalid-\xFF.phcp".to_vec())
    };
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xD800, 46, 112, 104, 99, 112])
    };
    plugins().join(name)
}
#[test]
#[ignore = "needs helper and test plugins"]
fn unencodable_preset_paths_are_rejected_without_stopping_the_chain() {
    let mut chain = make_chain();
    let location = PresetLocation::File {
        path: unencodable(),
    };
    let rejected = |result: Result<(), Error>, slot| {
        matches!(
            result,
            Err(Error::Input { slot: s, error: InputError::PathEncoding }) if s == slot
        )
    };
    assert!(rejected(
        chain.load_discovered_preset(0, &location, None),
        Some(0)
    ));
    assert!(chain.helper_monitor().exit_status().is_none());
    assert_eq!(output(&mut chain), vec![1.0; 32]);
    assert!(rejected(
        preset_providers(&helper(), &unencodable(), &options()).map(|_| ()),
        None
    ));
    assert!(rejected(
        discover_presets(&helper(), &bundle(), &query(location), &options()).map(|_| ()),
        None
    ));
}
#[test]
#[ignore = "needs helper and test plugins"]
fn crawled_presets_load_through_the_file_they_were_found_in() {
    let directory = tempfile::tempdir().unwrap();
    for file in ["a.phcp", "fail.phcp"] {
        std::fs::write(directory.path().join(file), []).unwrap();
    }
    let discovery = discover_presets(
        &helper(),
        &bundle(),
        &query(PresetLocation::File {
            path: directory.path().to_owned(),
        }),
        &options(),
    )
    .unwrap();
    assert_eq!(discovery.presets.len(), 2);
    assert_eq!(
        discovery.failed_files[0].path,
        directory.path().join("fail.phcp")
    );
    let quarter = discovery
        .presets
        .iter()
        .find(|preset| preset.load_key.as_deref() == Some("quarter"))
        .unwrap();
    assert_eq!(
        quarter.location,
        PresetLocation::File {
            path: directory.path().join("a.phcp")
        }
    );
    let mut chain = make_chain();
    chain
        .load_discovered_preset(0, &quarter.location, quarter.load_key.as_deref())
        .unwrap();
    assert_eq!(output(&mut chain), vec![0.25; 32]);
}
#[test]
#[ignore = "needs helper and test plugins"]
fn failed_preset_loads_keep_prepared_output() {
    let mut chain = make_chain();
    for key in ["fail", "callback-error"] {
        assert_eq!(
            chain
                .load_discovered_preset(0, &PresetLocation::Plugin, Some(key))
                .unwrap_err()
                .kind(),
            FailureKind::State
        );
        assert_eq!(output(&mut chain), vec![1.0; 32]);
    }
    assert!(
        chain
            .take_diagnostics()
            .unwrap()
            .records
            .iter()
            .any(|r| r.message.contains("fixture preset callback failure"))
    );
    chain
        .load_discovered_preset(0, &PresetLocation::Plugin, Some("quarter"))
        .unwrap();
    assert_eq!(output(&mut chain), vec![0.25; 32]);
    let state = chain
        .save_state(0, plughost::StatePurpose::Project)
        .unwrap();
    let mut fresh = make_chain();
    fresh
        .restore_state(0, &state, plughost::StatePurpose::Project)
        .unwrap();
    assert_eq!(output(&mut fresh), vec![0.25; 32]);
}
#[test]
#[ignore = "needs helper and test plugins"]
fn preset_load_crash_and_timeout_are_reported_and_chain_can_recover() {
    for (key, kind) in [
        ("crash", FailureKind::Crashed),
        ("hang", FailureKind::TimedOut),
    ] {
        let mut chain = make_chain();
        assert_eq!(
            chain
                .load_discovered_preset(0, &PresetLocation::Plugin, Some(key))
                .unwrap_err()
                .kind(),
            kind
        );
        chain = chain.recover(&support::initial(&chain)).unwrap();
        assert_eq!(output(&mut chain), vec![1.0; 32]);
    }
}
