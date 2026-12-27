//! CLAP hosting against the `plughost-test-delay` plugin, whose delay is 10 ms at every sample
//! rate, and the `plughost-test-synth` instrument. Build them with
//! `scripts/build-test-plugins.ps1` or `.sh`, then run
//! `cargo test -p plughost-formats -- --ignored`.
//!
//! The tests share one module and run one at a time, each from a single thread, as a host's owning
//! thread would.

mod support;

use std::path::PathBuf;

use plughost_core::{
    Event, Events, FailureKind, InputError, Layout, PluginKind, ProcessConfig, SampleFormat,
    StatePurpose,
};
use plughost_formats::clap::Plugin;
use plughost_formats::{BlockProcessor, HostedPlugin};

const SYNTH: &str = "com.studio.plughost.test-synth";
const GAIN: u64 = 0;
/// Set while inactive, the test delay doubles its gain range.
const RANGE: u64 = 1;
/// The tail the test delay reports, in samples.
const TAIL: u64 = 9;
/// Setting it makes the test delay ask for a restart and add 32 samples of latency per step.
const RESTART_MODE: u64 = 10;
/// Set to the purpose of the last state the test delay saved, when it supports state contexts.
const SAVED_CONTEXT: u64 = 11;
const BLOCK: usize = 512;
const RATES: [f64; 6] = [44_100.0, 48_000.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0];

fn bundle() -> PathBuf {
    test_plugin("plughost-test-delay")
}

fn test_plugin(name: &str) -> PathBuf {
    support::test_plugin(&format!("{name}.clap"))
}

fn plugin() -> Plugin {
    Plugin::new(
        &support::clap_entry(&bundle()),
        &support::delay_variant("delay").clap_id(),
        &plughost_core::HostIdentity::default(),
    )
    .unwrap_or_else(|error| panic!("{}: {error}", bundle().display()))
}

#[test]
#[ignore = "needs delay CLAP fixture"]
fn render_preflight_rejects_unprepared_and_late_invalid_ports() {
    let _serial = support::serial();
    let mut plugin = plugin();
    let input = [1.0f32; 32];
    let options =
        plughost_core::render::RenderOptions::new(plughost_core::render::TailPolicy::Reported, 0.0);
    assert_eq!(
        plughost_core::render::render(&mut plugin, &[&input, &input], 32, &Events::new(), &options)
            .unwrap_err()
            .kind(),
        FailureKind::NotPrepared
    );
    let mut config = config(48_000.0);
    config.max_block_size = 16;
    plugin.prepare(&config).unwrap();
    assert_eq!(
        plughost_core::render::render(
            &mut plugin,
            &[&input, &input],
            32,
            &Events::from_iter([Event::note_on(24, 0, 60, 100).on_port(99)]),
            &options,
        )
        .unwrap_err()
        .input_error(),
        Some(InputError::EventPort { port: 99 })
    );
    assert_eq!(
        plugin
            .parameters()
            .iter()
            .find(|(p, _)| p.id == 8)
            .unwrap()
            .1,
        Some(0.0)
    );
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 (or .sh)"]
fn unhandled_gui_requests_are_rejected_through_native_callbacks() {
    let _serial = support::serial();
    let mut plugin = plugin();
    // This fixture has no GUI; it records the host callback results as read-only parameters.
    assert_eq!(
        plugin.capabilities().unwrap().embedded_editor,
        plughost_core::Support::Unsupported
    );
    let parameters = plugin.parameters();
    for id in [5, 6] {
        let (info, value) = parameters.iter().find(|(p, _)| p.id == id).unwrap();
        assert!(info.flags.read_only);
        assert_eq!(*value, Some(0.0));
    }
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 (or .sh)"]
fn native_logs_can_be_drained_without_an_application_callback() {
    let _serial = support::serial();
    let mut plugin = plugin();
    let initial = plugin.take_diagnostics();
    assert!(!initial.records.is_empty());
    assert!(initial.records.iter().all(|record| {
        record.slot.is_none()
            && record
                .plugin
                .as_ref()
                .is_some_and(|p| p.class_id().as_str() == support::delay_variant("delay").clap_id())
    }));
    plugin.prepare(&config(48_000.0)).unwrap();
    let input = [0.0f32; BLOCK];
    let (mut left, mut right) = ([0.0; BLOCK], [0.0; BLOCK]);
    plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(left.len()),
            &[&input, &input],
            &mut [&mut left, &mut right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    assert!(!plugin.take_diagnostics().records.is_empty());
    assert_eq!(
        plugin.take_diagnostics(),
        plughost_core::DiagnosticBatch::default()
    );
}

fn synth() -> Plugin {
    let mut synth = Plugin::new(
        &support::clap_entry(&test_plugin("plughost-test-synth")),
        SYNTH,
        &plughost_core::HostIdentity::default(),
    )
    .unwrap();
    synth
        .prepare(&{
            let mut value = config(48_000.0);
            value.input = Layout::None;
            value
        })
        .unwrap();
    synth
}

#[test]
#[ignore = "needs synth CLAP fixture"]
fn a_synth_can_ask_to_open_its_closed_editor() {
    let _serial = support::serial();
    let mut synth = synth();
    play(
        &mut synth,
        &Events::from_iter([Event::note_on(0, 0, 1, 127)]),
    );
    synth.idle();
    assert_eq!(
        synth.take_editor_request(),
        Some(plughost_formats::EditorRequest::Open)
    );
    assert_eq!(synth.take_editor_request(), None);

    for key in [1, 0] {
        play(
            &mut synth,
            &Events::from_iter([Event::note_on(0, 0, key, 127)]),
        );
        synth.idle();
    }
    assert_eq!(synth.take_editor_request(), None);
}

/// One block of the synth's first output channel.
fn play(synth: &mut Plugin, events: &Events) -> Vec<f32> {
    let mut output = vec![vec![1.0f32; BLOCK]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    synth
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(outputs.first().map_or(0, |channel| channel.len())),
            &[],
            &mut outputs,
            &[],
            events,
            &mut Events::for_block(),
        )
        .unwrap();
    assert_eq!(output[0], output[1]);
    output.swap_remove(0)
}

fn config(sample_rate: f64) -> ProcessConfig {
    ProcessConfig::new(
        sample_rate,
        BLOCK,
        SampleFormat::F32,
        Layout::Stereo,
        Layout::Stereo,
    )
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn invalid_parameter_edits_preserve_pending_value_and_state() {
    let _serial = support::serial();
    let mut plugin = plugin();
    plugin.prepare(&config(48_000.0)).unwrap();
    plugin.set_parameter(GAIN, 0.25).unwrap();
    assert_eq!(
        plugin
            .set_parameter(GAIN, f64::NAN)
            .unwrap_err()
            .input_error(),
        Some(InputError::ParameterValue)
    );
    assert!(matches!(
        plugin
            .set_parameter(u64::MAX, 0.5)
            .unwrap_err()
            .input_error(),
        Some(InputError::UnknownParameter { .. })
    ));
    let read_only = plugin
        .parameters()
        .into_iter()
        .find(|(parameter, _)| parameter.flags.read_only)
        .unwrap()
        .0;
    assert_eq!(
        plugin
            .set_parameter(read_only.id, 0.5)
            .unwrap_err()
            .input_error(),
        Some(InputError::ReadOnlyParameter { id: read_only.id })
    );
    let state = plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    assert_eq!(
        plugin
            .parameters()
            .into_iter()
            .find(|(p, _)| p.id == GAIN)
            .unwrap()
            .1,
        Some(0.25)
    );
    assert_eq!(plugin.parameter_value(GAIN).unwrap(), Some(0.25));
    assert!(matches!(
        plugin.parameter_value(u64::MAX).unwrap_err().input_error(),
        Some(InputError::UnknownParameter { .. })
    ));
    assert_eq!(
        plugin
            .save_state(plughost_core::StatePurpose::Project)
            .unwrap(),
        state
    );
    let output = run(&mut plugin, &vec![vec![1.0; BLOCK * 2]; 2]);
    assert_eq!(output[0][BLOCK], 0.25);
}

fn signal(frames: usize) -> Vec<Vec<f32>> {
    (0..2)
        .map(|ch| {
            (0..frames)
                .map(|i| 0.5 * ((i as f32) * 0.013 * (ch + 1) as f32).sin())
                .collect()
        })
        .collect()
}

/// Processes `input` block by block, without latency compensation.
fn run(plugin: &mut Plugin, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
    run_processor(plugin.processor().as_ref(), input)
}

fn run_processor(processor: &dyn BlockProcessor, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
    let frames = input[0].len();
    let mut output = vec![vec![0.0f32; frames]; 2];
    for start in (0..frames).step_by(BLOCK) {
        let end = (start + BLOCK).min(frames);
        let inputs: Vec<&[f32]> = input.iter().map(|c| &c[start..end]).collect();
        let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(|c| &mut c[start..end]).collect();
        processor
            .process_audio_f32(
                &plughost_core::BlockContext::new(
                    outputs.first().map_or(0, |channel| channel.len()),
                ),
                &inputs,
                &mut outputs,
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
    }
    output
}

/// The largest difference between `output` and `input` delayed by `latency` and scaled by `gain`.
fn delay_error(output: &[Vec<f32>], input: &[Vec<f32>], latency: usize, gain: f32) -> f32 {
    assert_eq!(output.len(), input.len(), "channel count");
    output
        .iter()
        .zip(input)
        .flat_map(|(out, inp)| {
            assert_eq!(out.len(), inp.len(), "frame count");
            assert!(out.len() > latency, "the input must extend past latency");
            assert!(out[..latency].iter().all(|sample| *sample == 0.0));
            out[latency..]
                .iter()
                .zip(&inp[..inp.len() - latency])
                .map(move |(o, i)| (o - gain * i).abs())
        })
        .fold(0.0, f32::max)
}

fn parameter_value(plugin: &mut Plugin, id: u64) -> f64 {
    plugin
        .parameters()
        .into_iter()
        .find(|(parameter, _)| parameter.id == id)
        .map(|(_, value)| value)
        .unwrap()
        .unwrap()
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_without_selectable_configurations_lists_none() {
    let _serial = support::serial();
    // The delay fixture has no audio-ports-config extension.
    assert_eq!(plugin().audio_configurations().unwrap(), Vec::new());
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn reset_before_preparation_succeeds_as_in_the_other_formats() {
    let _serial = support::serial();
    let mut plugin = plugin();
    plugin.reset().unwrap();
    plugin.prepare(&config(48_000.0)).unwrap();
    plugin.reset().unwrap();
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn classes_are_listed_with_their_plugin_ids() {
    let _serial = support::serial();
    let classes = support::clap_entry(&bundle()).classes().unwrap();
    assert_eq!(classes.len(), 1);
    assert_eq!(
        classes[0].id.class_id().as_str(),
        support::delay_variant("delay").clap_id()
    );
    assert_eq!(classes[0].name, "plughost test delay");
    assert_eq!(classes[0].metadata.url, "https://example.org/delay");
    assert_eq!(classes[0].metadata.manual_url, "https://example.org/manual");
    assert_eq!(
        classes[0].metadata.support_url,
        "https://example.org/support"
    );
    assert_eq!(classes[0].metadata.description, "A test delay");
    assert_eq!(classes[0].kind, PluginKind::Effect);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn latency_is_read_for_the_prepared_sample_rate() {
    let _serial = support::serial();
    let mut plugin = plugin();
    for rate in RATES {
        plugin.prepare(&config(rate)).unwrap();
        let latency = (rate / 100.0) as usize;
        assert_eq!(
            plugin.timing().unwrap().latency,
            latency as u32,
            "{rate} Hz"
        );
        let input = signal(latency + 4 * BLOCK);
        let output = run(&mut plugin, &input);
        assert!(
            delay_error(&output, &input, latency, 1.0) < 1e-6,
            "{rate} Hz"
        );
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn values_read_right_after_an_edit_include_it() {
    let _serial = support::serial();
    let mut plugin = plugin();
    plugin.set_parameter(GAIN, 0.25).unwrap();
    assert_eq!(parameter_value(&mut plugin, GAIN), 0.25);
    plugin.prepare(&config(48_000.0)).unwrap();
    plugin.set_parameter(GAIN, 0.5).unwrap();
    assert_eq!(parameter_value(&mut plugin, GAIN), 0.5);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn edits_reach_the_next_block() {
    let _serial = support::serial();
    let mut plugin = plugin();
    plugin.prepare(&config(48_000.0)).unwrap();
    plugin.set_parameter(GAIN, 0.5).unwrap();
    let input = signal(480 + 4 * BLOCK);
    let output = run(&mut plugin, &input);
    assert!(delay_error(&output, &input, 480, 0.5) < 1e-6);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn edit_saved_right_after_it_is_made_survives_in_a_fresh_instance() {
    let _serial = support::serial();
    let mut original = plugin();
    original.prepare(&config(48_000.0)).unwrap();
    // As an editor does: the edit is made and saved with no audio in between.
    original.set_parameter(GAIN, 0.25).unwrap();
    let state = original
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();

    let mut fresh = plugin();
    fresh
        .restore_state(&state, plughost_core::StatePurpose::Project)
        .unwrap();
    assert!((parameter_value(&mut fresh, GAIN) - 0.25).abs() < 1e-9);
    fresh.prepare(&config(48_000.0)).unwrap();
    let input = signal(480 + 4 * BLOCK);
    let output = run(&mut fresh, &input);
    assert!(delay_error(&output, &input, 480, 0.25) < 1e-6);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn reset_keeps_the_state_and_clears_internal_audio() {
    let _serial = support::serial();
    let mut plugin = plugin();
    plugin.prepare(&config(48_000.0)).unwrap();
    plugin.set_parameter(GAIN, 0.5).unwrap();
    run(&mut plugin, &signal(4 * BLOCK));
    plugin.reset().unwrap();
    assert!((parameter_value(&mut plugin, GAIN) - 0.5).abs() < 1e-9);
    let silence = vec![vec![0.0f32; 2 * BLOCK]; 2];
    assert_eq!(run(&mut plugin, &silence), silence);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn reset_without_state_extension_stops_notes_and_keeps_controls() {
    let _serial = support::serial();
    let mut synth = synth();
    play(
        &mut synth,
        &Events::from_iter([
            Event::control_change(0, 0, 7, 64),
            Event::note_on(0, 0, 69, 127),
        ]),
    );
    synth.reset().unwrap();
    assert!(
        play(&mut synth, &Events::new())
            .iter()
            .all(|&sample| sample == 0.0)
    );
    assert_eq!(
        play(
            &mut synth,
            &Events::from_iter([Event::note_on(0, 0, 69, 127)])
        )[0],
        64.0 / 127.0
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_without_state_contexts_saves_project_state_and_refuses_the_others() {
    let _serial = support::serial();
    let mut plugin = Plugin::new(
        &support::clap_entry(&test_plugin("plughost-test-noop-reset")),
        &support::delay_variant("noop-reset").clap_id(),
        &plughost_core::HostIdentity::default(),
    )
    .unwrap();
    plugin.set_parameter(GAIN, 0.5).unwrap();
    let original = plugin.save_state(StatePurpose::Project).unwrap();
    plugin
        .restore_state(&original, StatePurpose::Project)
        .unwrap();
    assert_eq!(parameter_value(&mut plugin, SAVED_CONTEXT), 0.0);
    for purpose in [StatePurpose::Preset, StatePurpose::Duplicate] {
        assert_eq!(
            plugin.save_state(purpose).unwrap_err().kind(),
            FailureKind::Unsupported
        );
        assert_eq!(
            plugin.restore_state(&original, purpose).unwrap_err().kind(),
            FailureKind::Unsupported
        );
    }
    assert_eq!(plugin.save_state(StatePurpose::Project).unwrap(), original);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn layouts_the_plugin_refuses_are_errors() {
    let _serial = support::serial();
    let mono = {
        let mut value = config(48_000.0);
        value.input = Layout::Mono;
        value.output = Layout::Mono;
        value
    };
    assert_eq!(
        plugin().prepare(&mono).unwrap_err().kind(),
        FailureKind::Configuration
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn instruments_are_listed_as_instruments() {
    let _serial = support::serial();
    let classes = support::clap_entry(&test_plugin("plughost-test-synth"))
        .classes()
        .unwrap();
    assert_eq!(classes[0].kind, PluginKind::Instrument);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn notes_start_and_stop_at_their_sample_offsets() {
    let _serial = support::serial();
    let mut synth = synth();
    let output = play(
        &mut synth,
        &Events::from_iter([
            Event::note_on(100, 0, 69, 127),
            Event::note_off(300, 0, 69, 0),
        ]),
    );
    assert!(output[..100].iter().all(|&s| s == 0.0));
    // The note's first sample is its velocity.
    assert_eq!(output[100], 1.0);
    assert!(output[101..300].iter().any(|&s| s != 0.0));
    assert!(output[300..].iter().all(|&s| s == 0.0));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn other_midi_messages_reach_a_port_that_takes_midi() {
    let _serial = support::serial();
    let mut synth = synth();
    let output = play(
        &mut synth,
        &Events::from_iter([
            Event::control_change(0, 0, 7, 64),
            Event::note_on(0, 0, 69, 127),
        ]),
    );
    assert_eq!(output[0], 64.0 / 127.0);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn edits_use_the_current_parameter_range() {
    let _serial = support::serial();
    let mut plugin = plugin();
    plugin.set_parameter(RANGE, 1.0).unwrap();
    // Saving delivers the edit; the inactive plugin doubles the gain range and rescans.
    plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    plugin.set_parameter(GAIN, 0.5).unwrap();
    plugin.prepare(&config(48_000.0)).unwrap();
    let input = signal(480 + 4 * BLOCK);
    let output = run(&mut plugin, &input);
    assert!(delay_error(&output, &input, 480, 1.0) < 1e-6);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn stepped_host_edits_reach_the_plugin_as_whole_values() {
    let _serial = support::serial();
    let mut plugin = plugin();
    plugin.prepare(&config(48_000.0)).unwrap();
    assert!(plugin.parameter_details(TAIL).unwrap().info.flags.wrapping);
    assert!(!plugin.parameter_details(GAIN).unwrap().info.flags.wrapping);
    // The tail parameter is stepped over [0, 32]; 0.3 of its range is 9.6.
    plugin.set_parameter(TAIL, 0.3).unwrap();
    run(&mut plugin, &signal(BLOCK));
    assert_eq!(
        plugin.timing().unwrap().tail,
        plughost_core::render::Tail::Samples(10)
    );
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn a_tail_change_the_plugin_announces_is_recorded() {
    let _serial = support::serial();
    let mut plugin = plugin();
    plugin.prepare(&config(48_000.0)).unwrap();
    let _ = plugin.take_parameter_events();
    plugin.set_parameter(TAIL, 1.0).unwrap();
    run(&mut plugin, &signal(BLOCK));
    assert!(
        plugin
            .take_parameter_events()
            .events
            .contains(&plughost_core::ParameterEvent::TailChanged)
    );
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn a_restart_requested_while_processing_keeps_the_block_and_fails_the_next() {
    let _serial = support::serial();
    let mut plugin = plugin();
    let config = config(48_000.0);
    plugin.prepare(&config).unwrap();
    let processor = plugin.processor();
    let input = [0.5f32; 32];
    let process = |automation: &[plughost_core::ParameterChange]| {
        let (mut left, mut right) = ([0.0f32; 32], [0.0f32; 32]);
        processor
            .process_audio_f32(
                &plughost_core::BlockContext::new(32),
                &[&input, &input],
                &mut [&mut left, &mut right],
                automation,
                &Events::new(),
                &mut Events::for_block(),
            )
            .map(|()| left)
    };
    // The plugin asks for a restart from the block that sets its restart mode.
    let automation = [plughost_core::ParameterChange::new(RESTART_MODE, 0, 0.5)];
    assert!(process(&automation).is_ok());
    assert!(plugin.processor().restart_required());
    assert_eq!(
        process(&[]).unwrap_err().kind(),
        FailureKind::RestartRequired
    );
    plugin.prepare(&config).unwrap();
    assert_eq!(plugin.timing().map(|timing| timing.latency).unwrap(), 512);
    assert!(!plugin.processor().restart_required());
    assert!(process(&[]).is_ok());
    // In its last mode the plugin asks again each time it activates: preparation gives up after
    // a limited number of activations and leaves it inactive.
    let automation = [{
        let mut value = automation[0];
        value.value = 1.0;
        value
    }];
    assert!(process(&automation).is_ok());
    assert_eq!(
        process(&[]).unwrap_err().kind(),
        FailureKind::RestartRequired
    );
    assert_eq!(
        plugin.prepare(&config).unwrap_err().kind(),
        FailureKind::Configuration
    );
    assert_eq!(process(&[]).unwrap_err().kind(), FailureKind::NotPrepared);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn values_past_the_range_are_clamped_and_those_not_finite_are_absent() {
    let _serial = support::serial();
    let mut plugin = plugin();
    let saved = plugin.save_state(StatePurpose::Project).unwrap();
    // The test delay's state is its gain, whose range is 0 to 1.
    for (gain, value) in [(3.0f64, Some(1.0)), (f64::NAN, None)] {
        let state = plughost_core::PluginState::new(
            HostedPlugin::info(&plugin),
            gain.to_le_bytes().to_vec(),
            saved.controller().map(<[u8]>::to_vec),
        );
        plugin.restore_state(&state, StatePurpose::Project).unwrap();
        let parameters = plugin.parameters();
        let (_, read) = parameters.iter().find(|(info, _)| info.id == GAIN).unwrap();
        assert_eq!(*read, value, "{gain}");
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_timer_removed_by_another_timer_is_not_called() {
    let _serial = support::serial();
    // The fixture's first timer removes its second one; it reports calls of each, normalized
    // over a range of a million.
    const TIMER_CALLS: u64 = 16;
    const REMOVED_TIMER_CALLS: u64 = 15;
    const CALLS: f64 = 1_000_000.0;
    let bundle = test_plugin("plughost-test-timers");
    let mut plugin = Plugin::new(
        &support::clap_entry(&bundle),
        &support::delay_variant("timers").clap_id(),
        &plughost_core::HostIdentity::default(),
    )
    .unwrap();
    // Two calls of the first timer span a period in which the removed one, of the same period,
    // would have come due again.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while (parameter_value(&mut plugin, TIMER_CALLS) * CALLS).round() < 2.0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the first timer was not called"
        );
        plugin.idle();
    }
    assert_eq!(parameter_value(&mut plugin, REMOVED_TIMER_CALLS), 0.0);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn timer_calls_off_the_main_thread_are_refused_and_reported() {
    let _serial = support::serial();
    // As it is created, the fixture registers and unregisters a timer from another thread; it
    // reports how many of the two calls the host accepted.
    const ACCEPTED_OFF_MAIN_THREAD: u64 = 18;
    // The fixture logs this, at each severity, as it is created.
    const FIXTURE_LOG: &str = "fixture initialized";
    let mut plugin = Plugin::new(
        &support::clap_entry(&test_plugin("plughost-test-timers")),
        &support::delay_variant("timers").clap_id(),
        &plughost_core::HostIdentity::default(),
    )
    .unwrap();
    assert_eq!(parameter_value(&mut plugin, ACCEPTED_OFF_MAIN_THREAD), 0.0);
    let refusals = plugin
        .take_diagnostics()
        .records
        .into_iter()
        .filter(|record| {
            record.severity == plughost_core::DiagnosticSeverity::PluginMisbehaving
                && record.message != FIXTURE_LOG
        })
        .count();
    assert_eq!(refusals, 2);
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn blocks_that_break_their_process_status_are_reported_as_misbehaving() {
    let _serial = support::serial();
    let bundle = test_plugin("plughost-test-sleepwalk");
    let mut plugin = Plugin::new(
        &support::clap_entry(&bundle),
        &support::delay_variant("sleepwalk").clap_id(),
        &plughost_core::HostIdentity::default(),
    )
    .unwrap();
    plugin.prepare(&config(48_000.0)).unwrap();
    let _ = plugin.take_diagnostics();
    // It hums on through silence after returning SLEEP, and returns TAIL without the tail
    // extension, in turn.
    run(&mut plugin, &vec![vec![0.0; 8 * BLOCK]; 2]);
    let misbehaving = plugin
        .take_diagnostics()
        .records
        .into_iter()
        .filter(|record| record.severity == plughost_core::DiagnosticSeverity::PluginMisbehaving)
        .map(|record| record.message)
        .collect::<Vec<_>>();
    // Each kind is reported once, with the blocks it counted, though the fixture logs more each
    // block than a batch holds.
    assert_eq!(misbehaving.len(), 2, "{misbehaving:?}");
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn a_sleeping_plugin_woken_by_a_flush_between_blocks_may_sound_again() {
    let _serial = support::serial();
    let bundle = test_plugin("plughost-test-sleepwalk");
    let mut plugin = Plugin::new(
        &support::clap_entry(&bundle),
        &support::delay_variant("sleepwalk").clap_id(),
        &plughost_core::HostIdentity::default(),
    )
    .unwrap();
    plugin.prepare(&config(48_000.0)).unwrap();
    let _ = plugin.take_diagnostics();
    // An edit reaches the plugin between each two blocks, through the flush a timing read makes.
    let silence = vec![vec![0.0; BLOCK]; 2];
    for block in 0..8 {
        run(&mut plugin, &silence);
        plugin
            .set_parameter(GAIN, if block % 2 == 0 { 0.25 } else { 0.5 })
            .unwrap();
        plugin.timing().unwrap();
    }
    let misbehaving = plugin
        .take_diagnostics()
        .records
        .into_iter()
        .filter(|record| record.severity == plughost_core::DiagnosticSeverity::PluginMisbehaving)
        .map(|record| record.message)
        .collect::<Vec<_>>();
    // It still returns TAIL without the tail extension, but humming after SLEEP is no fault of a
    // plugin woken since.
    assert_eq!(misbehaving.len(), 1, "{misbehaving:?}");
}
