//! Audio Units loaded from the repository's `.component` test bundle, which is not installed.
//! Build it with `scripts/build-test-plugins.sh` first.
#![cfg(target_os = "macos")]

mod support;

use std::path::PathBuf;

use plughost_core::{
    BlockContext, Events, FailureKind, Layout, ParameterEvent, PluginKind, PluginState,
    ProcessConfig, SampleFormat, StatePurpose, Support,
};
use plughost_formats::HostedPlugin;
use plughost_formats::au::{self, Plugin};

/// 'aufx' 'ptau' 'Plgh'
const CLASS_ID: &str = "6175667870746175506C6768";
/// The unit's parameters: gain, from 0 to 2, and latency in samples.
const GAIN: u64 = 0;
const BLOCK: usize = 256;

fn bundle() -> PathBuf {
    bundle_named("plughost-test-au")
}

fn bundle_named(name: &str) -> PathBuf {
    support::test_plugin(&format!("{name}.component"))
}

fn load() -> Plugin {
    // SAFETY: the tests load only the repository's fixtures.
    unsafe { Plugin::from_bundle(&bundle(), CLASS_ID) }.unwrap()
}

/// Loads the unit of bundle `name`, registered as `kind` under `subtype`.
fn load_variant(name: &str, kind: &[u8; 4], subtype: &[u8; 4]) -> Plugin {
    let id: String = [kind, subtype, b"Plgh"]
        .iter()
        .flat_map(|code| code.iter())
        .map(|byte| format!("{byte:02X}"))
        .collect();
    // SAFETY: the tests load only the repository's fixtures.
    unsafe { Plugin::from_bundle(&bundle_named(name), &id) }.unwrap()
}

fn prepare(plugin: &mut Plugin) {
    prepare_with(plugin, Layout::Stereo);
}

fn prepare_with(plugin: &mut Plugin, input: Layout) {
    let config = ProcessConfig::new(48_000.0, BLOCK, SampleFormat::F32, input, Layout::Stereo);
    plugin.prepare(&config).unwrap();
}

/// One block of an instrument's output.
fn play(plugin: &mut Plugin) -> Vec<Vec<f32>> {
    let mut output = vec![vec![0.5f32; BLOCK]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    plugin
        .processor()
        .process_audio_f32(
            &BlockContext::new(BLOCK),
            &[],
            &mut outputs,
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    output
}

/// One block of a tone through the plugin.
fn process(plugin: &mut Plugin) -> (Vec<Vec<f32>>, Vec<Vec<f32>>) {
    let input: Vec<Vec<f32>> = (0..2)
        .map(|channel| {
            (0..BLOCK)
                .map(|i| 0.5 * ((i as f32) * 0.02 * (channel + 1) as f32).sin())
                .collect()
        })
        .collect();
    let inputs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let mut output = vec![vec![0.0f32; BLOCK]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    plugin
        .processor()
        .process_audio_f32(
            &BlockContext::new(BLOCK),
            &inputs,
            &mut outputs,
            &[],
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    (input, output)
}

fn value(plugin: &mut Plugin, id: u64) -> f64 {
    plugin
        .parameters()
        .into_iter()
        .find(|(parameter, _)| parameter.id == id)
        .and_then(|(_, value)| value)
        .unwrap()
}

#[test]
fn a_bundle_lists_its_units_with_their_registered_classes() {
    let classes = au::bundle_classes(&bundle()).unwrap();
    assert_eq!(classes.len(), 1);
    let class = &classes[0];
    assert_eq!(class.id.class_id().as_str(), CLASS_ID);
    assert_eq!(
        (class.vendor.as_str(), class.name.as_str()),
        ("plughost", "test AU")
    );
    assert_eq!(class.kind, PluginKind::Effect);
    assert_eq!(class.version, "1.0.0");
}

#[test]
fn a_bundle_unit_processes_and_restores_its_state() {
    let mut plugin = load();
    prepare(&mut plugin);
    let (input, output) = process(&mut plugin);
    assert_eq!(
        output, input,
        "unity gain and no latency pass the input through"
    );

    plugin.set_parameter(GAIN, 0.25).unwrap();
    let state = plugin.save_state(StatePurpose::Project).unwrap();
    let mut restored = load();
    let _ = restored.take_parameter_events();
    restored
        .restore_state(&state, StatePurpose::Project)
        .unwrap();
    // The unit announces its present preset as it takes the state, which changes its values.
    let events = restored.take_parameter_events().events;
    assert!(
        events.contains(&ParameterEvent::ValuesChanged),
        "{events:?}"
    );
    prepare(&mut restored);
    assert!((value(&mut restored, GAIN) - 0.25).abs() < 1e-6);
    let (input, output) = process(&mut restored);
    for (input, output) in input.iter().flatten().zip(output.iter().flatten()) {
        assert!((output - 0.5 * input).abs() < 1e-6);
    }
}

#[test]
fn a_state_of_another_unit_is_refused_and_the_parameters_stay() {
    let mut music = load_variant("plughost-test-au-music", b"aumf", b"ptmf");
    music.set_parameter(GAIN, 0.25).unwrap();
    let saved = music.save_state(StatePurpose::Project).unwrap();
    let mut plugin = load();
    let before = value(&mut plugin, GAIN);
    let foreign = PluginState::new(plugin.info(), saved.component().to_vec(), None);
    let error = plugin
        .restore_state(&foreign, StatePurpose::Project)
        .unwrap_err();
    assert_eq!(error.kind(), FailureKind::State);
    assert_eq!(value(&mut plugin, GAIN), before);
}

#[test]
fn an_instrument_with_the_bypass_property_is_bypassed_to_silence() {
    let mut plugin = load_variant("plughost-test-au-instrument", b"aumu", b"ptin");
    assert_eq!(plugin.info().kind, PluginKind::Instrument);
    assert_eq!(plugin.bypass().unwrap().support, Support::Supported);
    prepare_with(&mut plugin, Layout::None);
    assert!(
        play(&mut plugin)
            .iter()
            .flatten()
            .all(|&sample| sample == 1.0)
    );
    plugin.set_bypass(true).unwrap();
    assert_eq!(plugin.bypass().unwrap().enabled, Some(true));
    assert!(
        play(&mut plugin)
            .iter()
            .flatten()
            .all(|&sample| sample == 0.0)
    );
}

#[test]
fn an_instrument_without_the_bypass_property_has_no_bypass() {
    let mut plugin = load_variant("plughost-test-au-instrument-no-bypass", b"aumu", b"ptnb");
    assert_eq!(plugin.bypass().unwrap().support, Support::Unsupported);
    assert_eq!(
        plugin.set_bypass(true).unwrap_err().kind(),
        FailureKind::Unsupported
    );
}

#[test]
fn a_unit_is_given_the_render_quality() {
    // The unit's read-only parameter: its render quality, of up to 127, which starts at 64.
    const RENDER_QUALITY: u64 = 4;
    let mut plugin = load_variant("plughost-test-au-render-quality", b"aufx", b"ptrq");
    plugin.set_render_quality(32);
    assert_eq!((value(&mut plugin, RENDER_QUALITY) * 127.0).round(), 32.0);
}
