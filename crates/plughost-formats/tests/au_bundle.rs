//! Audio Units loaded from the repository's `.component` test bundle, which is not installed.
//! Build it with `scripts/build-test-plugins.sh` first.

#![cfg(target_os = "macos")]

use std::path::PathBuf;
use std::ptr::NonNull;

use objc2_audio_toolbox::{
    AudioComponentDescription, AudioComponentPlugInInterface, AudioComponentRegister,
    kAudioUnitType_Effect,
};
use objc2_core_foundation::CFString;
use plughost_core::{
    BlockContext, Events, HostIdentity, Layout, PluginKind, PluginRef, ProcessConfig, SampleFormat,
    StatePurpose,
};
use plughost_formats::HostedPlugin;
use plughost_formats::au::{self, Plugin};

/// 'aufx' 'ptau' 'Plgh'
const CLASS_ID: &str = "6175667870746175506C6768";
/// The unit's parameters: gain, from 0 to 2, and latency in samples.
const GAIN: u64 = 0;
const BLOCK: usize = 256;

fn bundle() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-plugins/plughost-test-au.component")
}

fn load() -> Plugin {
    // SAFETY: the tests load only the repository's fixtures.
    unsafe { Plugin::from_bundle(&bundle(), CLASS_ID) }.unwrap()
}

fn prepare(plugin: &mut Plugin) {
    let config = ProcessConfig::new(
        48_000.0,
        BLOCK,
        SampleFormat::F32,
        Layout::Stereo,
        Layout::Stereo,
    );
    plugin.prepare(&config).unwrap();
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
        .process(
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
fn the_bundle_unit_is_made_in_place_of_another_registered_with_its_class_id() {
    unsafe extern "C-unwind" fn nothing(
        _: NonNull<AudioComponentDescription>,
    ) -> *mut AudioComponentPlugInInterface {
        std::ptr::null_mut()
    }
    let mut description = AudioComponentDescription {
        componentType: kAudioUnitType_Effect,
        componentSubType: u32::from_be_bytes(*b"ptau"),
        componentManufacturer: u32::from_be_bytes(*b"Plgh"),
        componentFlags: 0,
        componentFlagsMask: 0,
    };
    // A unit with the same class ID, as an installed copy would be, whose factory makes nothing:
    // loading fails if it is the one made.
    // SAFETY: the description and name are valid, and the factory has the factory's signature.
    unsafe {
        AudioComponentRegister(
            NonNull::from(&mut description),
            &CFString::from_str("plughost: installed test AU"),
            1,
            Some(nothing),
        )
    };
    let plugin = PluginRef::audio_unit_bundle(bundle(), CLASS_ID);
    // SAFETY: the tests load only the repository's fixtures.
    let loaded = unsafe { plughost_formats::load(&plugin, &HostIdentity::default()) }.unwrap();
    assert_eq!(loaded.info().name, "test AU");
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
    restored
        .restore_state(&state, StatePurpose::Project)
        .unwrap();
    prepare(&mut restored);
    assert!((value(&mut restored, GAIN) - 0.25).abs() < 1e-6);
    let (input, output) = process(&mut restored);
    for (input, output) in input.iter().flatten().zip(output.iter().flatten()) {
        assert!((output - 0.5 * input).abs() < 1e-6);
    }
}
