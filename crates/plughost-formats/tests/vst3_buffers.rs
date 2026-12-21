//! Processing the real VST3 routing fixture allocates nothing once prepared.
#![cfg(feature = "vst3")]

mod processing;
mod support;

use std::path::Path;

use plughost_core::{AudioBusConfig, AudioConfig, HostIdentity, Layout, SampleFormat};
use plughost_formats::HostedPlugin;
use plughost_formats::vst3::{Module, Plugin};
use processing::{Buses, blocks};

#[test]
#[ignore = "needs routing test plugin"]
fn prepared_native_audio_reuses_storage_across_blocks_and_reconfiguration() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-plugins/plughost-test-routing.vst3");
    // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
    let module = unsafe { Module::load(&path) }.unwrap();
    let mut plugin = Plugin::new(
        &module,
        module.classes()[0].id.class_id().as_str(),
        &HostIdentity::default(),
    )
    .unwrap();
    // A moved processor uses the same prepared storage. Every call supplies fresh output storage.
    for (format, multiple) in [
        (SampleFormat::F32, false),
        (SampleFormat::F64, true),
        (SampleFormat::F32, true),
        (SampleFormat::F64, false),
    ] {
        let bus = |id, layout, active| AudioBusConfig::new(id, layout, active);
        plugin
            .prepare_audio(&AudioConfig::new(
                48_000.0,
                512,
                format,
                vec![bus(0, Layout::Mono, multiple), bus(1, Layout::Stereo, true)],
                vec![
                    bus(0, Layout::Stereo, multiple),
                    bus(1, Layout::Stereo, true),
                ],
            ))
            .unwrap();
        let buses = if multiple {
            Buses::AuxFirst
        } else {
            Buses::Main
        };
        let processor = plugin.processor();
        std::thread::spawn(move || match format {
            SampleFormat::F32 => blocks(processor.as_ref(), buses, 1.0f32),
            SampleFormat::F64 => blocks(processor.as_ref(), buses, 1.0 + f64::EPSILON),
            _ => unreachable!(),
        })
        .join()
        .unwrap();
    }
}
