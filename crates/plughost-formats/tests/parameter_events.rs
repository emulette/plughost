use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use plughost_core::{
    BlockContext, Events, HostIdentity, Layout, ParameterEvent, ProcessConfig, SampleFormat,
};
use plughost_formats::HostedPlugin;

/// Loads a fixture's CLAP module.
#[cfg(feature = "clap")]
fn entry(bundle: &std::path::Path) -> plughost_formats::clap::Entry {
    // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
    unsafe { plughost_formats::clap::Entry::load(bundle) }.unwrap()
}

fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(|error| error.into_inner())
}

fn bundle(extension: &str) -> PathBuf {
    variant("delay", extension)
}

fn variant(name: &str, extension: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-plugins")
        .join(format!("plughost-test-{name}.{extension}"))
}

fn config() -> ProcessConfig {
    ProcessConfig::new(
        48_000.0,
        512,
        SampleFormat::F32,
        Layout::Stereo,
        Layout::Stereo,
    )
}

#[cfg(feature = "clap")]
#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 (or .sh)"]
fn clap_flush_reports_native_gestures_dirty_and_parameter_rescans() {
    let _serial = serial();
    let mut plugin = plughost_formats::clap::Plugin::new(
        &entry(&bundle("clap")),
        "com.studio.plughost.test-delay.79000001",
        &HostIdentity::default(),
    )
    .unwrap();
    assert!(plugin.take_parameter_events().events.is_empty());
    plugin.set_parameter(0, 0.25).unwrap();
    plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    assert_eq!(
        plugin.take_parameter_events().events,
        vec![
            ParameterEvent::BeginEdit { id: 0 },
            ParameterEvent::Value {
                id: 0,
                normalized: 0.25
            },
            ParameterEvent::EndEdit { id: 0 },
            ParameterEvent::Dirty { dirty: true },
        ]
    );
    plugin.set_parameter(1, 1.0).unwrap();
    plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    let batch = plugin.take_parameter_events();
    assert!(batch.events.contains(&ParameterEvent::MetadataChanged));
    assert!(batch.events.contains(&ParameterEvent::ValuesChanged));
    assert_eq!(plugin.parameter_details(0).unwrap().plain_at_one, 2.0);
    plugin.set_parameter(0, 0.375).unwrap();
    plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    assert!(
        plugin
            .take_parameter_events()
            .events
            .contains(&ParameterEvent::Value {
                id: 0,
                normalized: 0.375
            })
    );
    assert!(plugin.take_parameter_events().events.is_empty());
}

#[cfg(feature = "clap")]
#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 (or .sh)"]
fn clap_process_events_preserve_order_and_bound_overflow() {
    let _serial = serial();
    let mut plugin = plughost_formats::clap::Plugin::new(
        &entry(&bundle("clap")),
        "com.studio.plughost.test-delay.79000001",
        &HostIdentity::default(),
    )
    .unwrap();
    plugin.prepare(&config()).unwrap();
    let _ = plugin.take_parameter_events();
    let input = [0.0f32; 4];
    let (mut left, mut right) = ([0.0; 4], [0.0; 4]);
    for _ in 0..100 {
        plugin.set_parameter(0, 0.5).unwrap();
        plugin
            .processor()
            .process_audio_f32(
                &BlockContext::new(4),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
    }
    let batch = plugin.take_parameter_events();
    assert_eq!(batch.events.len(), plughost_core::PARAMETER_EVENT_CAPACITY);
    assert_eq!(batch.dropped, 44);
    assert!(batch.resync_required);
    assert_eq!(
        &batch.events[batch.events.len() - 3..],
        &[
            ParameterEvent::BeginEdit { id: 0 },
            ParameterEvent::Value {
                id: 0,
                normalized: 0.5
            },
            ParameterEvent::EndEdit { id: 0 },
        ]
    );
    assert!(plugin.take_parameter_events().events.is_empty());
}

#[cfg(feature = "clap")]
#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 (or .sh)"]
fn clap_latency_announcements_are_recorded() {
    let _serial = serial();
    let mut plugin = plughost_formats::clap::Plugin::new(
        &entry(&bundle("clap")),
        "com.studio.plughost.test-delay.79000001",
        &HostIdentity::default(),
    )
    .unwrap();
    assert!(plugin.take_parameter_events().events.is_empty());
    // The fixture announces the latency it activates with, which follows the sample rate.
    plugin.prepare(&config()).unwrap();
    assert!(
        plugin
            .take_parameter_events()
            .events
            .contains(&ParameterEvent::LatencyChanged)
    );
}

#[cfg(feature = "vst3")]
#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 (or .sh)"]
fn vst3_latency_announcements_are_recorded() {
    let _serial = serial();
    let bundle = variant("latency-change", "vst3");
    // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
    let module = unsafe { plughost_formats::vst3::Module::load(&bundle) }.unwrap();
    let mut plugin = plughost_formats::vst3::Plugin::new(
        &module,
        module.classes()[0].id.class_id().as_str(),
        &HostIdentity::default(),
    )
    .unwrap();
    plugin.prepare(&config()).unwrap();
    let _ = plugin.take_parameter_events();
    let input = [0.0f32; 512];
    let (mut left, mut right) = ([0.0; 512], [0.0; 512]);
    // The fixture announces a new latency from the process call that reaches 2,400 frames.
    for blocks in 1..=5 {
        plugin
            .processor()
            .process_audio_f32(
                &BlockContext::new(512),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
        let announced = plugin
            .take_parameter_events()
            .events
            .contains(&ParameterEvent::LatencyChanged);
        assert_eq!(announced, blocks * 512 >= 2400, "after {blocks} blocks");
    }
}

#[cfg(feature = "vst3")]
#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 (or .sh)"]
fn vst3_callbacks_and_processor_output_reach_the_consumer() {
    let _serial = serial();
    // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
    let module = unsafe { plughost_formats::vst3::Module::load(&bundle("vst3")) }.unwrap();
    let mut plugin = plughost_formats::vst3::Plugin::new(
        &module,
        module.classes()[0].id.class_id().as_str(),
        &HostIdentity::default(),
    )
    .unwrap();
    plugin.prepare(&config()).unwrap();
    let _ = plugin.take_parameter_events();
    plugin.set_parameter(7, 1.0).unwrap();
    let batch = plugin.take_parameter_events();
    assert_eq!(
        &batch.events[..6],
        &[
            ParameterEvent::BeginEdit { id: 0 },
            ParameterEvent::Value {
                id: 0,
                normalized: 0.25
            },
            ParameterEvent::EndEdit { id: 0 },
            ParameterEvent::MetadataChanged,
            ParameterEvent::ValuesChanged,
            ParameterEvent::Dirty { dirty: true },
        ]
    );
    let input = [0.0f32; 4];
    let (mut left, mut right) = ([0.0; 4], [0.0; 4]);
    plugin
        .processor()
        .process_audio_f32(
            &BlockContext::new(4),
            &[&input, &input],
            &mut [&mut left, &mut right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    assert!(
        plugin
            .take_parameter_events()
            .events
            .contains(&ParameterEvent::Value {
                id: 0,
                normalized: 0.375
            })
    );
    assert_eq!(plugin.parameter_value(0).unwrap(), Some(0.375));
}
