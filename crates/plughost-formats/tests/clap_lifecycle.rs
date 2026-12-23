//! The native CLAP lifecycle: activation, edits, ports and reports of the delay fixture variants,
//! which must be built.

mod support;

use plughost_core::{
    BlockContext, Events, FailureKind, HostIdentity, Layout, ParameterChange, ParameterEvent,
    ProcessConfig, SampleFormat, Support,
};
use plughost_formats::clap::Plugin;
use plughost_formats::{Error, HostedPlugin};

fn plugin(variant: &str) -> Plugin {
    let bundle = support::test_plugin(&format!("plughost-test-{variant}.clap"));
    Plugin::new(
        &support::clap_entry(&bundle),
        &support::delay_variant(variant).clap_id(),
        &HostIdentity::default(),
    )
    .unwrap()
}

fn prepare(plugin: &mut Plugin) {
    plugin
        .prepare(&ProcessConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            Layout::Stereo,
            Layout::Stereo,
        ))
        .unwrap();
}

fn process(plugin: &mut Plugin) -> Result<[Vec<f32>; 2], Error> {
    let input = [1.0f32; 512];
    let (mut left, mut right) = (vec![0.0; 512], vec![0.0; 512]);
    plugin.processor().process_audio_f32(
        &BlockContext::new(512),
        &[&input, &input],
        &mut [&mut left, &mut right],
        &[],
        &Events::new(),
        &mut Events::for_block(),
    )?;
    Ok([left, right])
}

fn value(plugin: &mut Plugin, id: u64) -> f64 {
    plugin
        .parameters()
        .into_iter()
        .find(|(info, _)| info.id == id)
        .unwrap()
        .1
        .unwrap()
}

#[test]
#[ignore = "needs start-failure CLAP fixture"]
fn failed_start_keeps_host_edits_for_the_next_block() {
    let mut plugin = plugin("start-failure");
    prepare(&mut plugin);
    plugin.set_parameter(0, 0.25).unwrap();
    let error = process(&mut plugin).unwrap_err();
    assert_eq!(error.kind(), FailureKind::Processing);
    // The native start failure is kept as the cause.
    assert!(std::error::Error::source(&error).is_some());
    let output = process(&mut plugin).unwrap();
    for channel in output {
        assert_eq!(&channel[..480], &[0.0; 480]);
        assert_eq!(&channel[480..], &[0.25; 32]);
    }
    assert_eq!(value(&mut plugin, 8), 512.0 / 1_000_000.0);
}

#[test]
#[ignore = "needs flush-request CLAP fixture"]
fn processing_consumes_a_flush_request_without_an_extra_idle_flush() {
    let mut unprocessed = plugin("flush-request");
    prepare(&mut unprocessed);
    assert_eq!(value(&mut unprocessed, 15), 0.0);
    unprocessed.idle();
    assert_eq!(value(&mut unprocessed, 15), 0.001);

    let mut processed = plugin("flush-request");
    prepare(&mut processed);
    process(&mut processed).unwrap();
    processed.idle();
    assert_eq!(value(&mut processed, 15), 0.0);
}

#[test]
#[ignore = "needs mpe-ports CLAP fixture"]
fn mpe_only_ports_advertise_note_input_and_output() {
    let mut plugin = plugin("mpe-ports");
    let ports = plugin.event_ports().unwrap();
    assert_eq!(ports.len(), 2);
    for port in ports {
        assert_eq!(port.midi, Support::Supported);
        assert_eq!(port.mpe, Support::Supported);
    }
    let caps = plugin.capabilities().unwrap();
    assert_eq!(caps.note_input, Support::Supported);
    assert_eq!(caps.note_output, Support::Supported);
}

#[test]
#[ignore = "needs juce-events CLAP fixture"]
fn parameter_events_carry_the_cookie_the_plugin_last_gave() {
    const GAIN: u64 = 0;
    const RANGE: u64 = 1;
    let mut plugin = plugin("juce-events");
    // Reading a value flushes the edits, on the main thread while inactive.
    plugin.set_parameter(GAIN, 0.25).unwrap();
    assert_eq!(value(&mut plugin, GAIN), 0.25);
    // Changing the range rescans every parameter, which ends the cookies given before.
    plugin.set_parameter(RANGE, 1.0).unwrap();
    assert_eq!(value(&mut plugin, RANGE), 1.0);
    plugin.set_parameter(GAIN, 0.5).unwrap();
    assert_eq!(value(&mut plugin, GAIN), 0.5);
    prepare(&mut plugin);
    // While active, on the audio thread.
    plugin.set_parameter(GAIN, 0.75).unwrap();
    assert_eq!(value(&mut plugin, GAIN), 0.75);

    let input = [1.0f32; 512];
    let mut last = |edit: Option<f64>, changes: &[ParameterChange]| {
        if let Some(edit) = edit {
            plugin.set_parameter(GAIN, edit).unwrap();
        }
        let (mut left, mut right) = ([0.0; 512], [0.0; 512]);
        plugin
            .processor()
            .process_audio_f32(
                &BlockContext::new(512),
                &[&input, &input],
                &mut [&mut left, &mut right],
                changes,
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
        left[511]
    };
    // The gain's plain range is 0 to 2 now, and the last sample is past the latency.
    assert_eq!(last(Some(0.25), &[]), 0.5);
    assert_eq!(last(None, &[ParameterChange::new(GAIN, 0, 0.5)]), 1.0);
    assert_eq!(
        last(None, &[ParameterChange::modulation(GAIN, 0, 0.25)]),
        1.5
    );
}

/// Whether the plugin reported taking an edit of `id`: the delay fixture reports every gain edit
/// it receives back as its own gesture.
fn took_edit(plugin: &mut Plugin, id: u64) -> bool {
    plugin
        .take_parameter_events()
        .events
        .contains(&ParameterEvent::BeginEdit { id })
}

#[test]
#[ignore = "needs delay CLAP fixture"]
fn an_inactive_plugin_takes_a_host_edit_right_away() {
    let mut plugin = plugin("delay");
    let _ = plugin.take_parameter_events();
    plugin.set_parameter(0, 0.25).unwrap();
    assert!(took_edit(&mut plugin, 0));
}

#[test]
#[ignore = "needs delay CLAP fixture"]
fn an_active_plugin_without_blocks_takes_a_host_edit_from_idle() {
    let mut plugin = plugin("delay");
    prepare(&mut plugin);
    let _ = plugin.take_parameter_events();
    plugin.set_parameter(0, 0.25).unwrap();
    plugin.idle();
    // The first idle that finds the edit leaves it for a block that may still come.
    assert!(!took_edit(&mut plugin, 0));
    // Once it has waited two of the longest blocks (512 frames at 48 kHz) with none, an idle
    // passes it on.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        plugin.idle();
        if took_edit(&mut plugin, 0) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no idle passed the edit on"
        );
    }
}

#[test]
#[ignore = "needs skip-empty-blocks CLAP fixture"]
fn an_edit_the_plugin_ignores_in_a_flush_reaches_it_with_audio() {
    // Reading the timing or the values flushes the edit, which this plugin takes with audio alone.
    let mut processed = plugin("skip-empty-blocks");
    processed.set_parameter(0, 0.25).unwrap();
    prepare(&mut processed);
    processed.timing().unwrap();
    assert_eq!(value(&mut processed, 0), 1.0);
    for channel in process(&mut processed).unwrap() {
        assert_eq!(&channel[480..], &[0.25; 32]);
    }

    let mut saved = plugin("skip-empty-blocks");
    prepare(&mut saved);
    saved.set_parameter(0, 0.25).unwrap();
    saved.timing().unwrap();
    let state = saved
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    let mut restored = plugin("skip-empty-blocks");
    restored
        .restore_state(&state, plughost_core::StatePurpose::Project)
        .unwrap();
    assert_eq!(value(&mut restored, 0), 0.25);
}

#[test]
#[ignore = "needs delay CLAP fixture"]
fn an_edit_the_plugin_takes_in_a_flush_is_not_sent_again() {
    // Sent again, it would undo what the user changed in the plugin's editor since.
    let mut plugin = plugin("delay");
    prepare(&mut plugin);
    plugin.set_parameter(0, 0.25).unwrap();
    assert_eq!(value(&mut plugin, 0), 0.25);
    assert!(took_edit(&mut plugin, 0));
    process(&mut plugin).unwrap();
    assert!(!took_edit(&mut plugin, 0));
}

#[test]
#[ignore = "needs meters CLAP fixture"]
fn meters_that_report_every_block_take_one_record_each() {
    // 200 meters report their values in every block; eight blocks come before the events are
    // drained, as small blocks between two helper ticks do.
    let mut plugin = plugin("meters");
    prepare(&mut plugin);
    let _ = plugin.take_parameter_events();
    let input = [1.0f32; 64];
    for _ in 0..8 {
        let (mut left, mut right) = (vec![0.0; 64], vec![0.0; 64]);
        plugin
            .processor()
            .process_audio_f32(
                &BlockContext::new(64),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
    }
    let batch = plugin.take_parameter_events();
    assert_eq!(batch.dropped, 0);
    assert!(!batch.resync_required);
    assert_eq!(batch.events.len(), 200);
}
