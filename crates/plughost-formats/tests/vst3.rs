//! Behavior against real VST3 modules: the VST3 SDK examples `again`, `again-simple`, `adelay`,
//! `note-expression-synth`, and `utf16-name` and the `plughost-test-delay` plugin. Build them with
//! `scripts/build-test-plugins.ps1` or `.sh`, then run
//! `cargo test -p plughost-formats -- --ignored`.
//!
//! VST3 modules keep process-wide state that is not safe to load or unload from several threads
//! at once, and the in-process API is used from one thread, so the tests run one at a time.

mod support;

use std::path::PathBuf;
use std::rc::Rc;

use plughost_core::render::{RenderOptions, TailPolicy, render};
use plughost_core::{
    Event, Events, FailureKind, InputError, Layout, PluginKind, ProcessConfig, Sample, SampleFormat,
};
use plughost_formats::HostedPlugin;
use plughost_formats::vst3::{Module, Plugin, Preset};

const NEEDS_PLUGINS: &str = "needs scripts/build-test-plugins.sh";
#[path = "vst3/audio.rs"]
mod audio;
#[path = "vst3/factory_programs.rs"]
mod factory_programs;
#[path = "vst3/lifecycle.rs"]
mod lifecycle;
#[path = "vst3/sdk_samples.rs"]
mod sdk_samples;
const AGAIN_CLASS: &str = "84E8DE5F92554F5396FAE4133C935A18";
const AGAIN_GAIN: u64 = 0;
const AGAIN_BYPASS: u64 = 2;
const ADELAY_DELAY: u64 = 100;
const TEST_DELAY_LATENCY: u32 = 480;
const RATES: [f64; 6] = [44_100.0, 48_000.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0];

fn module(name: &str) -> Rc<Module> {
    let path: PathBuf = support::test_plugin(&format!("{name}.vst3"));
    // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
    unsafe { Module::load(&path) }.unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Auto traits are part of the public API, and a private field can take them away.
#[test]
fn a_module_is_send_and_sync() {
    fn require<T: Send + Sync>() {}
    require::<Module>();
}

/// Where the `no-factory` fixture marks that its module was exited.
const EXIT_MARKER: &str = "PLUGHOST_TEST_EXIT_MARKER";

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn a_module_without_a_factory_is_exited_after_its_entry() {
    let path = support::test_plugin("plughost-test-no-factory.vst3");
    // The module is loaded in a process of its own, this test run again, which alone sees the
    // marker's location.
    if std::env::var_os(EXIT_MARKER).is_some() {
        assert_eq!(
            // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
            unsafe { Module::load(&path) }.unwrap_err().kind(),
            FailureKind::Load
        );
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let marker = directory.path().join("exited");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "--ignored",
            "a_module_without_a_factory_is_exited_after_its_entry",
        ])
        .env(EXIT_MARKER, &marker)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(marker.exists());
}

#[test]
#[ignore = "needs routing VST3 fixture"]
fn factory_receives_a_live_host_before_class_enumeration() {
    let _serial = support::serial();
    let module = module("plughost-test-routing");
    assert_eq!(module.classes()[0].vendor, "plughost");
    let instance = Plugin::new(
        &module,
        module.classes()[0].id.class_id().as_str(),
        &plughost_core::HostIdentity::default(),
    )
    .unwrap();
    drop(module);
    assert_eq!(instance.info().vendor, "plughost");
}

#[test]
#[ignore = "needs routing VST3 fixture"]
fn hosted_factory_uses_the_callers_identity() {
    let _serial = support::serial();
    let path = support::test_plugin("plughost-test-routing.vst3");
    let identity = {
        let mut value = plughost_core::HostIdentity::default();
        value.name = "Factory identity fixture".into();
        value
    };
    // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
    let plugin = unsafe {
        plughost_formats::load(
            &plughost_core::PluginRef::vst3(path, "706C7567686F7374526F7574696E6701"),
            &identity,
        )
    }
    .unwrap();
    assert_eq!(plugin.info().vendor, identity.name);
}

fn plugin(name: &str) -> Plugin {
    let module = module(name);
    let class = module.classes()[0].id.class_id().to_string();
    Plugin::new(&module, &class, &plughost_core::HostIdentity::default()).unwrap()
}

#[test]
#[ignore = "needs delay VST3 fixture"]
fn render_preflight_rejects_unprepared_and_late_invalid_ports() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-delay");
    let input = [1.0f32; 32];
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    assert_eq!(
        render(&mut plugin, &[&input, &input], 32, &Events::new(), &options)
            .unwrap_err()
            .kind(),
        FailureKind::NotPrepared
    );
    let mut config = config(48_000.0, SampleFormat::F32);
    config.max_block_size = 16;
    plugin.prepare(&config).unwrap();
    assert_eq!(
        render(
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
            .find(|(p, _)| p.id == 5)
            .unwrap()
            .1,
        Some(0.0)
    );
}

fn config(sample_rate: f64, sample_format: SampleFormat) -> ProcessConfig {
    ProcessConfig::new(
        sample_rate,
        512,
        sample_format,
        Layout::Stereo,
        Layout::Stereo,
    )
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn invalid_prepare_keeps_the_existing_processor_usable() {
    let _serial = support::serial();
    let mut plugin = plugin("again");
    let valid = config(48_000.0, SampleFormat::F32);
    plugin.prepare(&valid).unwrap();
    plugin.set_parameter(AGAIN_GAIN, 0.5).unwrap();
    let state = plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    // Which values are invalid is plughost-core's to test; one of each kind is refused here.
    let mut no_frames = valid;
    no_frames.max_block_size = 0;
    let mut no_rate = valid;
    no_rate.sample_rate = f64::NAN;
    for (invalid, error) in [
        (no_frames, InputError::BlockSize),
        (no_rate, InputError::SampleRate),
    ] {
        assert_eq!(
            plugin.prepare(&invalid).unwrap_err().input_error(),
            Some(error)
        );
        assert_eq!(plugin.config(), Some(valid));
    }
    assert_eq!(
        plugin
            .save_state(plughost_core::StatePurpose::Project)
            .unwrap(),
        state
    );
    let input = vec![1.0f32; 64];
    let mut output = vec![0.0f32; 64];
    let mut right = vec![0.0f32; 64];
    plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(output.len()),
            &[&input, &input],
            &mut [&mut output, &mut right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    assert!(output.iter().all(|value| (*value - 0.5).abs() < 1e-6));
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn invalid_parameter_edits_preserve_pending_value_and_state() {
    let _serial = support::serial();
    let mut plugin = plugin("again");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    plugin.set_parameter(AGAIN_GAIN, 0.25).unwrap();
    assert_eq!(
        plugin
            .set_parameter(AGAIN_GAIN, f64::NAN)
            .unwrap_err()
            .input_error(),
        Some(InputError::ParameterValue)
    );
    for id in [u64::MAX, 0xFFFF] {
        assert!(matches!(
            plugin.set_parameter(id, 0.5).unwrap_err().input_error(),
            Some(InputError::UnknownParameter { .. })
        ));
    }
    let meter = plugin
        .parameters()
        .into_iter()
        .find(|p| p.0.flags.read_only)
        .unwrap();
    assert!(matches!(
        plugin
            .set_parameter(meter.0.id, 0.5)
            .unwrap_err()
            .input_error(),
        Some(InputError::ReadOnlyParameter { .. })
    ));
    let state = plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    assert_eq!(
        HostedPlugin::parameter_value(&mut plugin, AGAIN_GAIN).unwrap(),
        Some(0.25)
    );
    assert!(matches!(
        HostedPlugin::parameter_value(&mut plugin, 0xFFFF)
            .unwrap_err()
            .input_error(),
        Some(InputError::UnknownParameter { .. })
    ));
    assert_eq!(
        plugin
            .save_state(plughost_core::StatePurpose::Project)
            .unwrap(),
        state
    );
    let output = run(&mut plugin, &vec![vec![1.0f32; 64]; 2]);
    assert!(output[0].iter().all(|value| (*value - 0.25).abs() < 1e-6));
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn malformed_parameter_changes_do_not_touch_audio_or_pending_edits() {
    use plughost_core::ParameterChange;
    let _serial = support::serial();
    let mut plugin = plugin("again");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    plugin.set_parameter(AGAIN_GAIN, 0.5).unwrap();
    let input = [1.0f32; 64];
    let mut output = [42.0f32; 64];
    let mut right = [42.0f32; 64];
    let change = |offset, value| ParameterChange::new(AGAIN_GAIN, offset, value);
    for changes in [
        vec![change(0, f64::NAN)],
        vec![change(32, 0.2), change(0, 0.3)],
    ] {
        assert_eq!(
            plugin
                .processor()
                .process_audio_f32(
                    &plughost_core::BlockContext::new(output.len()),
                    &[&input, &input],
                    &mut [&mut output, &mut right],
                    &changes,
                    &Events::new(),
                    &mut Events::for_block(),
                )
                .unwrap_err()
                .input_error(),
            Some(InputError::Automation)
        );
        assert_eq!(output, [42.0; 64]);
        assert_eq!(right, [42.0; 64]);
    }
    plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(output.len()),
            &[&input, &input],
            &mut [&mut output, &mut right],
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    assert!(output.iter().all(|value| (*value - 0.5).abs() < 1e-6));
}

fn signal<S: Sample>(frames: usize, from_f64: fn(f64) -> S) -> Vec<Vec<S>> {
    (0..2)
        .map(|ch| {
            (0..frames)
                .map(|i| from_f64(0.5 * ((i as f64) * 0.013 * (ch + 1) as f64).sin()))
                .collect()
        })
        .collect()
}

fn run<S: Sample>(plugin: &mut Plugin, input: &[Vec<S>]) -> Vec<Vec<S>> {
    let slices: Vec<&[S]> = input.iter().map(Vec::as_slice).collect();
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    render(plugin, &slices, input[0].len(), &Events::new(), &options)
        .unwrap()
        .channels
}

fn max_difference<S: Sample>(a: &[Vec<S>], b: &[Vec<S>], gain: f64) -> f64 {
    assert_eq!(a.len(), b.len(), "channel count");
    a.iter()
        .zip(b)
        .flat_map(|(x, y)| {
            assert_eq!(x.len(), y.len(), "frame count");
            x.iter()
                .zip(y)
                .map(move |(p, q)| (p.to_f64() - gain * q.to_f64()).abs())
        })
        .fold(0.0, f64::max)
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn classes_are_listed_with_their_sdk_class_ids() {
    let _serial = support::serial();
    let classes = module("again").classes();
    let names: Vec<&str> = classes.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        ["AGain VST3", "AGain SideChain VST3"],
        "{NEEDS_PLUGINS}"
    );
    assert_eq!(classes[0].id.class_id().as_str(), AGAIN_CLASS);
    assert_eq!(classes[0].kind, PluginKind::Effect);
    assert!(classes[0].categories.iter().any(|c| c == "Fx"));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn processes_at_every_guaranteed_sample_rate() {
    let _serial = support::serial();
    let mut plugin = plugin("again");
    for rate in RATES {
        plugin.prepare(&config(rate, SampleFormat::F32)).unwrap();
        let input = signal(rate as usize / 10, |v| v as f32);
        let output = run(&mut plugin, &input);
        assert!(max_difference(&output, &input, 1.0) < 1e-6, "{rate} Hz");
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn processes_64_bit_samples() {
    let _serial = support::serial();
    let mut plugin = plugin("again");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F64))
        .unwrap();
    let input = signal(4800, |v| v);
    let output = run(&mut plugin, &input);
    assert!(max_difference(&output, &input, 1.0) < 1e-12);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn latency_is_removed_when_rendering() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-delay");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    assert_eq!(plugin.timing().unwrap().latency, TEST_DELAY_LATENCY);
    let input = signal(4800, |v| v as f32);
    assert_eq!(run(&mut plugin, &input), input);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn edit_saved_right_after_it_is_made_survives_in_a_fresh_instance() {
    let _serial = support::serial();
    let input = signal(4800, |v| v as f32);
    let mut original = plugin("again");
    original
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    run(&mut original, &input);
    // As an editor does: the controller takes the value and reports it; no audio follows.
    original.set_parameter(AGAIN_GAIN, 0.25).unwrap();
    let state = original
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();

    let mut fresh = plugin("again");
    fresh
        .restore_state(&state, plughost_core::StatePurpose::Project)
        .unwrap();
    fresh.prepare(&config(48_000.0, SampleFormat::F32)).unwrap();
    assert!((fresh.parameter_value(AGAIN_GAIN).unwrap().unwrap() - 0.25).abs() < 1e-6);
    let output = run(&mut fresh, &input);
    assert!(max_difference(&output, &input, 0.25) < 1e-6);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn edit_saved_before_preparing_survives_a_fresh_instance() {
    let _serial = support::serial();
    let input = signal(4800, |v| v as f32);
    let mut original = plugin("again");
    original.set_parameter(AGAIN_GAIN, 0.25).unwrap();
    let state = original
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();

    let mut fresh = plugin("again");
    fresh
        .restore_state(&state, plughost_core::StatePurpose::Project)
        .unwrap();
    fresh.prepare(&config(48_000.0, SampleFormat::F32)).unwrap();
    assert!(max_difference(&run(&mut fresh, &input), &input, 0.25) < 1e-6);
    // The original stays unprepared, and processes with the edit once prepared.
    assert_eq!(original.config(), None);
    original
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    assert!(max_difference(&run(&mut original, &input), &input, 0.25) < 1e-6);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn reset_keeps_the_state_and_clears_internal_audio() {
    let _serial = support::serial();
    let mut plugin = plugin("adelay");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    plugin.set_parameter(ADELAY_DELAY, 0.1).unwrap();
    run(&mut plugin, &signal(24_000, |v| v as f32));
    plugin.reset().unwrap();
    assert!((plugin.parameter_value(ADELAY_DELAY).unwrap().unwrap() - 0.1).abs() < 1e-6);
    let silence = vec![vec![0.0f32; 12_000]; 2];
    assert_eq!(run(&mut plugin, &silence), silence);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn vstpreset_files_restore_the_state() {
    let _serial = support::serial();
    let mut original = plugin("again");
    original
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    original.set_parameter(AGAIN_GAIN, 0.4).unwrap();
    let bytes = Preset::from_state(
        &original
            .save_state(plughost_core::StatePurpose::Project)
            .unwrap(),
    )
    .to_bytes()
    .unwrap();

    let preset = Preset::from_bytes(&bytes).unwrap();
    assert_eq!(preset.class_id, AGAIN_CLASS);
    let mut fresh = plugin("again");
    fresh.restore_preset(&preset).unwrap();
    assert!((fresh.parameter_value(AGAIN_GAIN).unwrap().unwrap() - 0.4).abs() < 1e-6);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn layouts_the_plugin_refuses_are_errors() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-delay");
    let mono = {
        let mut value = config(48_000.0, SampleFormat::F32);
        value.input = Layout::Mono;
        value.output = Layout::Mono;
        value
    };
    assert_eq!(
        plugin.prepare(&mono).unwrap_err().kind(),
        FailureKind::Configuration
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn other_speakers_with_the_same_channel_count_are_refused() {
    let _serial = support::serial();
    // The test delay answers a 5.1 proposal with 6.0.
    let surround = {
        let mut value = config(48_000.0, SampleFormat::F32);
        value.input = Layout::Surround51;
        value.output = Layout::Surround51;
        value
    };
    assert_eq!(
        plugin("plughost-test-delay")
            .prepare(&surround)
            .unwrap_err()
            .kind(),
        FailureKind::Configuration
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_main_input_the_caller_does_not_use_gets_silence() {
    let _serial = support::serial();
    // The test delay keeps its stereo input, as instruments that also process audio do.
    let mut plugin = plugin("plughost-test-delay");
    plugin
        .prepare(&{
            let mut value = config(48_000.0, SampleFormat::F32);
            value.input = Layout::None;
            value
        })
        .unwrap();
    let mut output = vec![vec![1.0f32; 512]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(outputs.first().map_or(0, |c| c.len())),
            &[],
            &mut outputs,
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    assert!(output.iter().flatten().all(|&s| s == 0.0));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn buffers_must_match_the_prepared_sample_format() {
    let _serial = support::serial();
    let mut plugin = plugin("again");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    let input = signal(64, |v| v);
    let mut output = vec![vec![0.0f64; 64]; 2];
    let inputs: Vec<&[f64]> = input.iter().map(Vec::as_slice).collect();
    let mut outputs: Vec<&mut [f64]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    assert_eq!(
        plugin
            .processor()
            .process_audio_f64(
                &plughost_core::BlockContext::new(
                    outputs.first().map_or(0, |channel| channel.len())
                ),
                &inputs,
                &mut outputs,
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap_err()
            .input_error(),
        Some(InputError::AudioSampleFormat)
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn state_from_another_class_is_rejected() {
    let _serial = support::serial();
    let state = plugin("again")
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    assert_eq!(
        plugin("plughost-test-delay")
            .restore_state(&state, plughost_core::StatePurpose::Project)
            .unwrap_err()
            .kind(),
        FailureKind::StateMismatch
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn edits_reach_a_processor_running_on_another_thread() {
    let _serial = support::serial();
    let mut plugin = plugin("again");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    let processor = plugin.processor();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (done, finished) = std::sync::mpsc::channel::<f32>();
    let worker = std::thread::spawn(move || {
        let input = signal(512, |v| v as f32);
        let inputs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
        while wait.recv().is_ok() {
            let mut output = vec![vec![0.0f32; 512]; 2];
            let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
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
            let ratio = output[0][100] / input[0][100];
            done.send(ratio).unwrap();
        }
    });
    go.send(()).unwrap();
    assert!((finished.recv().unwrap() - 1.0).abs() < 1e-5);
    // The owning thread edits, as an editor does; the processing thread picks it up.
    plugin.set_parameter(AGAIN_GAIN, 0.5).unwrap();
    go.send(()).unwrap();
    assert!((finished.recv().unwrap() - 0.5).abs() < 1e-5);
    drop(go);
    worker.join().unwrap();
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn automation_reaches_the_controller_on_the_owning_thread_only() {
    use plughost_core::ParameterChange;
    let _serial = support::serial();
    // The test delay asks to be reloaded when its controller is called from another thread.
    let mut plugin = plugin("plughost-test-delay");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    let processor = plugin.processor();
    std::thread::spawn(move || {
        let input = [0.0f32; 64];
        let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
        for value in [0.5, 0.25] {
            processor
                .process_audio_f32(
                    &plughost_core::BlockContext::new(64),
                    &[&input, &input],
                    &mut [&mut left, &mut right],
                    &[ParameterChange::new(0, 0, value)],
                    &Events::new(),
                    &mut Events::for_block(),
                )
                .unwrap();
        }
    })
    .join()
    .unwrap();
    assert_eq!(plugin.parameter_value(0).unwrap(), Some(0.25));
    assert!(!plugin.processor().restart_required());
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn buses_announced_while_activating_do_not_ask_for_another_preparation() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-restart-on-activate");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    assert!(!plugin.processor().restart_required());
    let input = signal(512, |v| v as f32);
    run(&mut plugin, &input);
    plugin.reset().unwrap();
    assert!(!plugin.processor().restart_required());
    run(&mut plugin, &input);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn reset_keeps_a_restart_requested_before_it() {
    const RESTART_PROBE: u64 = 8;
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-delay");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    plugin.set_parameter(RESTART_PROBE, 1.0).unwrap();
    assert!(plugin.processor().restart_required());
    plugin.reset().unwrap();
    assert!(plugin.processor().restart_required());
    assert!(plugin.timing().unwrap().restart_required);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn processors_fail_once_the_plugin_is_dropped() {
    let _serial = support::serial();
    let mut plugin = plugin("again");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    let processor = plugin.processor();
    drop(plugin);
    let input = signal(64, |v| v as f32);
    let inputs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let mut output = vec![vec![0.0f32; 64]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    assert_eq!(
        processor
            .process_audio_f32(
                &plughost_core::BlockContext::new(
                    outputs.first().map_or(0, |channel| channel.len())
                ),
                &inputs,
                &mut outputs,
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap_err()
            .kind(),
        FailureKind::Closed
    );
}

/// One block of `again` with `events`; again applies note velocity and gain per block.
fn again_block(plugin: &mut Plugin, input: &[Vec<f32>], events: &Events) -> Vec<Vec<f32>> {
    let inputs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let mut output = vec![vec![0.0f32; input[0].len()]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(outputs.first().map_or(0, |channel| channel.len())),
            &inputs,
            &mut outputs,
            &[],
            events,
            &mut Events::for_block(),
        )
        .unwrap();
    output
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn notes_reach_the_event_input() {
    let _serial = support::serial();
    let mut plugin = plugin("again");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    let input = signal(512, |v| v as f32);
    // again lowers its gain by the velocity of the held note.
    let held = again_block(
        &mut plugin,
        &input,
        &Events::from_iter([Event::note_on(0, 0, 60, 64)]),
    );
    assert!(max_difference(&held, &input, 1.0 - 64.0 / 127.0) < 1e-6);
    let released = again_block(
        &mut plugin,
        &input,
        &Events::from_iter([Event::note_off(0, 0, 60, 0)]),
    );
    assert!(max_difference(&released, &input, 1.0) < 1e-6);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn midi_controllers_reach_the_parameters_the_controller_maps() {
    let _serial = support::serial();
    let mut plugin = plugin("again");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    let input = signal(512, |v| v as f32);
    // again maps MIDI volume (controller 7) to its gain.
    let output = again_block(
        &mut plugin,
        &input,
        &Events::from_iter([Event::control_change(0, 0, 7, 32)]),
    );
    assert!(max_difference(&output, &input, 32.0 / 127.0) < 1e-6);
    assert!((plugin.parameter_value(AGAIN_GAIN).unwrap().unwrap() - 32.0 / 127.0).abs() < 1e-6);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn instruments_start_notes_at_their_sample_offsets() {
    let _serial = support::serial();
    let module = module("note-expression-synth");
    let class = module
        .classes()
        .into_iter()
        .find(|c| c.kind == PluginKind::Instrument)
        .unwrap();
    let mut plugin = Plugin::new(
        &module,
        class.id.class_id().as_str(),
        &plughost_core::HostIdentity::default(),
    )
    .unwrap();
    plugin
        .prepare(&{
            let mut value = config(48_000.0, SampleFormat::F32);
            value.input = Layout::None;
            value
        })
        .unwrap();
    let mut output = vec![vec![1.0f32; 512]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    plugin
        .processor()
        .process_audio_f32(
            &plughost_core::BlockContext::new(outputs.first().map_or(0, |c| c.len())),
            &[],
            &mut outputs,
            &[],
            &Events::from_iter([Event::note_on(100, 0, 60, 127)]),
            &mut Events::for_block(),
        )
        .unwrap();
    // The synth's sine starts at zero on the note's first sample.
    let first = output[0].iter().position(|s| *s != 0.0);
    assert_eq!(first, Some(101));
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn event_buses_report_the_note_expressions_their_controller_lists() {
    let _serial = support::serial();
    let module = module("note-expression-synth");
    let class = module
        .classes()
        .into_iter()
        .find(|c| c.kind == PluginKind::Instrument)
        .unwrap();
    let mut plugin = Plugin::new(
        &module,
        class.id.class_id().as_str(),
        &plughost_core::HostIdentity::default(),
    )
    .unwrap();
    let input = plugin
        .event_ports()
        .unwrap()
        .into_iter()
        .find(|port| port.direction == plughost_core::AudioDirection::Input)
        .unwrap();
    assert_eq!(input.note_expression, plughost_core::Support::Supported);
    assert_eq!(input.mpe, plughost_core::Support::Unknown);
}

/// The test delay's parameters: gain, the state type the last restored state was marked with
/// (none, then project, default and track preset, at steps of a third), and the MIDI
/// controller mapped to the gain (0: volume, 1: expression).
const TEST_DELAY_STATE_TYPE: u64 = 1;
const TEST_DELAY_GAIN_CONTROLLER: u64 = 2;

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn controller_values_clamp_and_drop_non_finite() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-delay");
    let saved = plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    // The test delay's state is its gain, which its controller takes as the gain's value.
    for (gain, value) in [(3.0f64, Some(1.0)), (f64::NAN, None)] {
        let state = plughost_core::PluginState::new(
            plugin.info(),
            gain.to_le_bytes().to_vec(),
            saved.controller().map(<[u8]>::to_vec),
        );
        plugin
            .restore_state(&state, plughost_core::StatePurpose::Project)
            .unwrap();
        assert_eq!(plugin.parameter_value(0).unwrap(), value, "{gain}");
        assert_eq!(HostedPlugin::parameters(&mut plugin)[0].1, value, "{gain}");
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn restored_state_is_marked_with_its_purpose() {
    use plughost_core::StatePurpose;
    let _serial = support::serial();
    let state = plugin("plughost-test-delay")
        .save_state(StatePurpose::Project)
        .unwrap();
    let mut target = plugin("plughost-test-delay");
    for (purpose, step) in [
        (StatePurpose::Project, 1.0),
        (StatePurpose::Preset, 0.0),
        (StatePurpose::DefaultPreset, 2.0),
        (StatePurpose::TrackPreset, 3.0),
    ] {
        target.restore_state(&state, purpose).unwrap();
        assert_eq!(
            target.parameter_value(TEST_DELAY_STATE_TYPE).unwrap(),
            Some(step / 3.0),
            "{purpose:?}"
        );
    }
    target.restore_preset(&Preset::from_state(&state)).unwrap();
    assert_eq!(
        target.parameter_value(TEST_DELAY_STATE_TYPE).unwrap(),
        Some(0.0)
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn changed_midi_controller_assignments_are_followed() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-delay");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    // The plugin maps its gain to controller 11 instead of 7 and reports the change.
    plugin
        .set_parameter(TEST_DELAY_GAIN_CONTROLLER, 1.0)
        .unwrap();
    plugin.idle();
    let input = vec![vec![0.5f32; 512]; 2];
    let inputs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let mut output = vec![vec![0.0f32; 512]; 2];
    for events in [
        Events::from_iter([Event::control_change(0, 0, 11, 64)]),
        Events::new(),
    ] {
        let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
        plugin
            .processor()
            .process_audio_f32(
                &plughost_core::BlockContext::new(
                    outputs.first().map_or(0, |channel| channel.len()),
                ),
                &inputs,
                &mut outputs,
                &[],
                &events,
                &mut Events::for_block(),
            )
            .unwrap();
    }
    assert!((output[0][511] - 0.5 * 64.0 / 127.0).abs() < 1e-6);
}

#[test]
#[ignore = "needs scripts/build-test-plugins.ps1 or .sh"]
fn processor_context_requirements_are_read_after_setup() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-delay");
    assert_eq!(
        plugin.process_context_requirements().unwrap_err().kind(),
        FailureKind::NotPrepared
    );
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    assert_eq!(
        plugin.process_context_requirements().unwrap(),
        Some((1 << 1) | (1 << 2) | (1 << 6) | (1 << 7) | (1 << 10))
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_cyclic_unit_hierarchy_is_an_error_and_recovers() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-delay");
    let good = plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    // The fixture makes a unit its own parent after a state with a negative gain is restored.
    let broken = plughost_core::PluginState::new(
        plugin.info(),
        (-1.0f64).to_le_bytes().to_vec(),
        good.controller().map(<[u8]>::to_vec),
    );
    assert!(
        plugin
            .restore_state(&broken, plughost_core::StatePurpose::Project)
            .is_err()
    );
    assert_eq!(
        plugin.parameter_details(0).unwrap_err().kind(),
        FailureKind::Host
    );
    plugin
        .restore_state(&good, plughost_core::StatePurpose::Project)
        .unwrap();
    assert!(plugin.parameter_details(0).unwrap().groups.is_some());
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn note_events_without_an_id_that_overflow_the_event_list_refuse_the_block() {
    use plughost_core::{EventData, ExpressionKind, InputError, Note, NoteExpression};
    const KEY: u8 = 60;
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-synth");
    plugin
        .prepare(&{
            let mut value = config(48_000.0, SampleFormat::F32);
            value.input = Layout::None;
            value
        })
        .unwrap();
    let block = |events: &Events| {
        let mut output = vec![vec![0.0f32; 512]; 2];
        let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
        plugin
            .processor()
            .process_audio_f32(
                &plughost_core::BlockContext::new(512),
                &[],
                &mut outputs,
                &[],
                events,
                &mut Events::for_block(),
            )
            .map(|()| output)
    };
    let notes: Events = (1..=3)
        .map(|id| Event::new(0, EventData::NoteOn(Note::new(0, KEY, 1.0).with_id(id))))
        .collect();
    block(&notes).unwrap();
    // Each tuning without an ID reaches all three notes: 9,000 native events, and the note off
    // after them three more.
    let tuning = NoteExpression::new(0, KEY, ExpressionKind::Tuning, 0.0);
    let mut events = Events::from_iter([Event::new(0, EventData::Expression(tuning)); 3000]);
    events
        .push(Event::new(511, EventData::NoteOff(Note::new(0, KEY, 0.0))))
        .unwrap();
    assert_eq!(
        block(&events).unwrap_err().input_error(),
        Some(InputError::EventCapacity)
    );
    // The refused block changed nothing: its note off alone still ends all three notes.
    let ended = block(&events.iter().skip(3000).collect()).unwrap();
    assert!(
        ended
            .iter()
            .flatten()
            .take(511)
            .any(|&sample| sample != 0.0)
    );
    assert!(
        block(&Events::new())
            .unwrap()
            .iter()
            .flatten()
            .all(|&sample| sample == 0.0)
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_render_does_not_start_on_a_latency_the_plugin_changed() {
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-latency-change");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    // The fixture announces a new latency once it has processed 2,400 frames.
    let input = signal(4800, |v| v as f32);
    assert_eq!(run(&mut plugin, &input), input);
    assert!(plugin.timing().unwrap().latency_changed);
    let slices: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    let error = render(&mut plugin, &slices, 4800, &Events::new(), &options).unwrap_err();
    assert_eq!(error.kind(), FailureKind::RestartRequired);
    assert_eq!(
        std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<plughost_core::RenderError>()),
        Some(&plughost_core::RenderError::LatencyNotApplied)
    );
    plugin.reset().unwrap();
    assert_eq!(plugin.timing().unwrap().latency, 2 * TEST_DELAY_LATENCY);
    assert_eq!(run(&mut plugin, &input), input);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_failed_block_keeps_host_edits_for_the_next_one() {
    let _serial = support::serial();
    // The `start-failure` variant fails its first block before taking its parameter changes.
    let mut plugin = plugin("plughost-test-start-failure");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    plugin.set_parameter(0, 0.25).unwrap();
    let block = |plugin: &mut Plugin| {
        let input = [1.0f32; 512];
        let (mut left, mut right) = (vec![0.0f32; 512], vec![0.0f32; 512]);
        plugin
            .processor()
            .process_audio_f32(
                &plughost_core::BlockContext::new(512),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .map(|()| [left, right])
    };
    assert_eq!(
        block(&mut plugin).unwrap_err().kind(),
        FailureKind::Processing
    );
    for channel in block(&mut plugin).unwrap() {
        let latency = TEST_DELAY_LATENCY as usize;
        assert_eq!(&channel[..latency], &[0.0; 480]);
        assert_eq!(&channel[latency..], &[0.25; 32]);
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn an_edit_sent_without_audio_reaches_a_plugin_that_reads_edits_only_with_audio() {
    let _serial = support::serial();
    let input = signal(4800, |v| v as f32);
    for edited_before_preparing in [true, false] {
        let mut plugin = plugin("plughost-test-skip-empty-blocks");
        // Saving the state and reading the timing each send the edits so far without audio.
        if edited_before_preparing {
            plugin.set_parameter(0, 0.25).unwrap();
            plugin
                .save_state(plughost_core::StatePurpose::Project)
                .unwrap();
        }
        plugin
            .prepare(&config(48_000.0, SampleFormat::F32))
            .unwrap();
        if !edited_before_preparing {
            plugin.set_parameter(0, 0.25).unwrap();
            plugin.timing().unwrap();
        }
        let output = run(&mut plugin, &input);
        assert!(
            max_difference(&output, &input, 0.25) < 1e-6,
            "edited before preparing: {edited_before_preparing}"
        );
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn an_edit_after_a_restored_state_outlasts_the_values_the_plugin_reports_for_that_state() {
    let _serial = support::serial();
    let gain = |plugin: &mut Plugin| {
        let parameters = plugin.parameters();
        let (_, value) = parameters.iter().find(|(info, _)| info.id == 0).unwrap();
        value.unwrap()
    };
    let mut plugin = plugin("plughost-test-skip-empty-blocks");
    let state = plugin
        .save_state(plughost_core::StatePurpose::Project)
        .unwrap();
    plugin
        .restore_state(&state, plughost_core::StatePurpose::Project)
        .unwrap();
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    plugin.set_parameter(0, 0.25).unwrap();
    // Reading the timing sends the edit without audio, and the plugin answers with the gain of the
    // restored state.
    plugin.timing().unwrap();
    assert_eq!(gain(&mut plugin), 0.25);
    let input = signal(4800, |v| v as f32);
    let output = run(&mut plugin, &input);
    assert!(max_difference(&output, &input, 0.25) < 1e-6);
    assert_eq!(gain(&mut plugin), 0.25);
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn a_saved_state_has_the_edits_a_plugin_reads_only_with_audio() {
    let _serial = support::serial();
    let input = signal(4800, |v| v as f32);
    for (prepared, flushed) in [(false, false), (true, false), (true, true)] {
        let mut edited = plugin("plughost-test-skip-empty-blocks");
        if prepared {
            edited
                .prepare(&config(48_000.0, SampleFormat::F32))
                .unwrap();
        }
        edited.set_parameter(0, 0.25).unwrap();
        // Reading the timing sends the edit without audio first.
        if flushed {
            edited.timing().unwrap();
        }
        let state = edited
            .save_state(plughost_core::StatePurpose::Project)
            .unwrap();
        let mut restored = plugin("plughost-test-skip-empty-blocks");
        restored
            .restore_state(&state, plughost_core::StatePurpose::Project)
            .unwrap();
        restored
            .prepare(&config(48_000.0, SampleFormat::F32))
            .unwrap();
        let output = run(&mut restored, &input);
        assert!(
            max_difference(&output, &input, 0.25) < 1e-6,
            "prepared: {prepared}, flushed: {flushed}"
        );
    }
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn saving_during_a_realtime_stream_leaves_no_gap_in_it() {
    let _serial = support::serial();
    let mut edited = plugin("plughost-test-skip-empty-blocks");
    // Saving waits for blocks as long as two of the longest take, far longer than they are apart.
    let mut longest = config(48_000.0, SampleFormat::F32);
    longest.max_block_size = 480_000;
    edited.prepare(&longest).unwrap();
    let processor = edited.processor();
    // A realtime stream goes on while a restart request waits.
    processor.defer_restart(true);
    let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let keep_running = std::sync::Arc::clone(&running);
    let stream = std::thread::spawn(move || {
        let input = [1.0f32; 64];
        let mut heard = Vec::new();
        while keep_running.load(std::sync::atomic::Ordering::Relaxed) {
            let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
            processor
                .process_audio_f32(
                    &plughost_core::BlockContext::new(64),
                    &[&input, &input],
                    &mut [&mut left, &mut right],
                    &[],
                    &Events::new(),
                    &mut Events::for_block(),
                )
                .unwrap();
            heard.extend_from_slice(&left);
        }
        heard
    });
    for gain in [0.25, 0.5, 0.25, 0.5] {
        edited.set_parameter(0, gain).unwrap();
        edited
            .save_state(plughost_core::StatePurpose::Project)
            .unwrap();
    }
    running.store(false, std::sync::atomic::Ordering::Relaxed);
    let heard = stream.join().unwrap();
    assert!(
        heard
            .iter()
            .skip(TEST_DELAY_LATENCY as usize)
            .all(|&sample| sample > 0.0)
    );
}

#[test]
#[ignore = "needs the test plugins (.ps1 or .sh build scripts)"]
fn owning_thread_avoids_forbidden_queries_during_processing() {
    /// The thread-check fixture counts here the bus, sample size and tail queries it took while
    /// in `process`.
    const QUERIES_WHILE_PROCESSING: u64 = 10;
    let _serial = support::serial();
    let mut plugin = plugin("plughost-test-thread-check");
    plugin
        .prepare(&config(48_000.0, SampleFormat::F32))
        .unwrap();
    let processor = plugin.processor();
    let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let keep_running = std::sync::Arc::clone(&running);
    let worker = std::thread::spawn(move || {
        let input = [0.0f32; 64];
        let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
        while keep_running.load(std::sync::atomic::Ordering::Relaxed) {
            processor
                .process_audio_f32(
                    &plughost_core::BlockContext::new(64),
                    &[&input, &input],
                    &mut [&mut left, &mut right],
                    &[],
                    &Events::new(),
                    &mut Events::for_block(),
                )
                .unwrap();
        }
    });
    for index in 0..200 {
        // Changing the assignment also invalidates the bus titles on this fixture. The
        // component descriptor reads must be serialized with the processing thread.
        plugin.set_parameter(2, f64::from(index % 2)).unwrap();
        plugin.audio_buses().unwrap();
        plugin.event_ports().unwrap();
        plugin.capabilities().unwrap();
        plugin.timing().unwrap();
    }
    running.store(false, std::sync::atomic::Ordering::Relaxed);
    worker.join().unwrap();
    assert_eq!(
        plugin.parameter_value(QUERIES_WHILE_PROCESSING).unwrap(),
        Some(0.0)
    );
}
