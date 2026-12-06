//! Native point delivery, including queue reuse after control-only flushes.
#![cfg(all(feature = "clap", feature = "vst3"))]

use plughost_core::{
    BlockContext, Events, FailureKind, HostIdentity, Layout, ParameterChange, PluginFormat,
    PluginRef, ProcessConfig, SampleFormat,
};
use plughost_formats::HostedPlugin;
use std::path::Path;
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());

fn routing(format: PluginFormat) -> PluginRef {
    let (extension, class) = match format {
        PluginFormat::Vst3 => ("vst3", "706C7567686F7374526F7574696E6701"),
        PluginFormat::Clap => ("clap", "com.studio.plughost.test-routing"),
        _ => unreachable!(),
    };
    let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/test-plugins/plughost-test-routing.{extension}"
    ));
    match format {
        PluginFormat::Vst3 => PluginRef::vst3(bundle, class),
        _ => PluginRef::clap(bundle, class),
    }
}

fn prepared(reference: &PluginRef) -> Box<dyn HostedPlugin> {
    // SAFETY: the tests load only the repository's fixtures and Apple's own units.
    let mut plugin =
        unsafe { plughost_formats::load(reference, &HostIdentity::default()) }.unwrap();
    plugin
        .prepare(&ProcessConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            Layout::Stereo,
            Layout::Stereo,
        ))
        .unwrap();
    plugin
}

fn point(id: u64, offset: usize, value: f64) -> ParameterChange {
    ParameterChange::new(id, offset, value)
}

#[test]
#[ignore = "needs routing VST3 and CLAP fixtures"]
fn rejected_points_and_control_flushes_do_not_leave_stale_native_queues() {
    let _serial = SERIAL.lock().unwrap();
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let mut plugin = prepared(&routing(format));
        let processor = plugin.processor();
        let input = [1.0f32; 32];
        let mut left = [7.0f32; 32];
        let mut right = left;
        let invalid = [point(0, 0, 0.5), point(u64::MAX, 31, 0.0)];
        let error = processor
            .process_audio_f32(
                &BlockContext::new(32),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &invalid,
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap_err();
        assert_eq!(error.kind(), FailureKind::InvalidInput);
        assert_eq!(left, [7.0; 32]);
        assert_eq!(right, left);
        processor
            .process_audio_f32(
                &BlockContext::new(32),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
        assert_eq!(left, input, "invalid automation reached DSP");
        assert_eq!(right, input);
        for (id, value) in [(0, 0.25), (1, 1.0)] {
            plugin.set_parameter(id, value).unwrap();
            plugin.timing().unwrap(); // Flushes without advancing the audio position.
        }
        for edits in [
            [point(0, 0, 0.5), point(1, 0, 0.0)],
            [point(1, 0, 0.0), point(0, 0, 0.5)],
        ] {
            processor
                .process_audio_f32(
                    &BlockContext::new(32),
                    &[&input, &input],
                    &mut [&mut left, &mut right],
                    &edits,
                    &Events::new(),
                    &mut Events::for_block(),
                )
                .unwrap();
            assert_eq!(left, [0.5; 32]);
            assert_eq!(right, left);
        }
    }
}
