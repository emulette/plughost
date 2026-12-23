mod support;

use std::path::PathBuf;

use plughost_core::{
    BlockContext, Events, HostIdentity, Layout, ParameterEvent, ProcessConfig, SampleFormat,
};
use plughost_formats::HostedPlugin;

/// Loads a fixture's CLAP module.
#[cfg(feature = "clap")]
fn bundle(extension: &str) -> PathBuf {
    variant("delay", extension)
}

fn variant(name: &str, extension: &str) -> PathBuf {
    support::test_plugin(&format!("plughost-test-{name}.{extension}"))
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
    let _serial = support::serial();
    let mut plugin = plughost_formats::clap::Plugin::new(
        &support::clap_entry(&bundle("clap")),
        &support::delay_variant("delay").clap_id(),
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
fn clap_values_addressed_to_a_note_are_global_unless_the_parameter_takes_changes_per_note() {
    /// The fixture's parameter that takes changes for the notes on a key.
    const NOTE_LEVEL: u64 = 15;
    let _serial = support::serial();
    let mut plugin = plughost_formats::clap::Plugin::new(
        &support::clap_entry(&variant("juce-events", "clap")),
        &support::delay_variant("juce-events").clap_id(),
        &HostIdentity::default(),
    )
    .unwrap();
    for id in [0, NOTE_LEVEL] {
        plugin.set_parameter(id, 0.25).unwrap();
        plugin
            .save_state(plughost_core::StatePurpose::Project)
            .unwrap();
        let events = plugin.take_parameter_events().events;
        assert!(events.contains(&ParameterEvent::BeginEdit { id }), "{id}");
        assert_eq!(
            events.contains(&ParameterEvent::Value {
                id,
                normalized: 0.25
            }),
            id != NOTE_LEVEL,
            "{id}"
        );
    }
}

#[cfg(feature = "clap")]
#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 (or .sh)"]
fn clap_native_edits_come_as_a_gesture_in_order() {
    let _serial = support::serial();
    let mut plugin = plughost_formats::clap::Plugin::new(
        &support::clap_entry(&bundle("clap")),
        &support::delay_variant("delay").clap_id(),
        &HostIdentity::default(),
    )
    .unwrap();
    plugin.prepare(&config()).unwrap();
    let _ = plugin.take_parameter_events();
    let input = [0.0f32; 4];
    let (mut left, mut right) = ([0.0; 4], [0.0; 4]);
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
    let batch = plugin.take_parameter_events();
    assert_eq!(
        batch.events.as_slice(),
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
    let _serial = support::serial();
    let mut plugin = plughost_formats::clap::Plugin::new(
        &support::clap_entry(&bundle("clap")),
        &support::delay_variant("delay").clap_id(),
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
    let _serial = support::serial();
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
    let _serial = support::serial();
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
