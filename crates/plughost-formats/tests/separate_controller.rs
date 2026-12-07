//! State and messages must cross two distinct native VST3 objects.
#![cfg(feature = "vst3")]

use plughost_core::{
    BlockContext, Events, HostIdentity, Layout, ParameterChange, PluginRef, ProcessConfig,
    SampleFormat, StatePurpose,
};
use plughost_formats::{BlockProcessor, HostedPlugin};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

/// Runs this binary's tests one at a time: the fixture's seed probe is one per process, and a
/// gain point another test's block brings would end the wait one test arms.
fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(|error| error.into_inner())
}

fn value(plugin: &mut dyn HostedPlugin, id: u64) -> f64 {
    plugin
        .parameters()
        .into_iter()
        .find(|(p, _)| p.id == id)
        .unwrap()
        .1
        .unwrap()
}

#[test]
#[ignore = "needs routing VST3 fixture"]
fn component_state_and_connection_messages_reach_a_separate_controller() {
    let _serial = serial();
    let reference = PluginRef::vst3(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-plugins/plughost-test-routing.vst3"),
        "706C7567686F7374526F7574696E6701",
    );
    // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
    let mut plugin =
        unsafe { plughost_formats::load(&reference, &HostIdentity::default()) }.unwrap();
    // The controller starts with opposite defaults until setComponentState copies the DSP state.
    assert_eq!(value(&mut *plugin, 0), 1.0);
    assert_eq!(value(&mut *plugin, 1), 0.0);
    plugin
        .prepare(&ProcessConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            Layout::Stereo,
            Layout::Stereo,
        ))
        .unwrap();
    let processor = plugin.processor();
    let input = [1.0f32; 8];
    let (mut left, mut right) = ([0.0f32; 8], [0.0f32; 8]);
    let mut block = |changes: &[ParameterChange]| {
        processor
            .process_audio_f32(
                &BlockContext::new(8),
                &[&input, &input],
                &mut [&mut left, &mut right],
                changes,
                &Events::new(),
                &mut Events::for_block(),
            )
            .unwrap();
        assert_eq!(right, left);
        left
    };
    plugin.set_parameter(0, 0.25).unwrap();
    assert_eq!(
        block(&[ParameterChange::new(0, 3, 0.75)]),
        [0.25, 0.25, 0.25, 0.75, 0.75, 0.75, 0.75, 0.75]
    );
    // The block contains the initial anchor, pending edit, and explicit point.
    // The controller reads this count by sending an IMessage through IConnectionPoint.
    assert_eq!(value(&mut *plugin, 2), 0.03);
    assert_eq!(value(&mut *plugin, 0), 0.75);
    let state = plugin.save_state(StatePurpose::Project).unwrap();
    assert_eq!(&state.component()[..8], &0.75f64.to_le_bytes());
    assert_eq!(&state.controller().unwrap()[..8], &0.75f64.to_le_bytes());
    plugin.set_parameter(0, 0.5).unwrap();
    assert_eq!(block(&[]), [0.5; 8]);
    plugin.restore_state(&state, StatePurpose::Project).unwrap();
    assert_eq!(value(&mut *plugin, 0), 0.75);
    assert_eq!(block(&[]), [0.75; 8]);
}

/// One 8-frame block of a constant 1 through the main bus; the left output.
fn block(processor: &dyn BlockProcessor, changes: &[ParameterChange]) -> [f32; 8] {
    let input = [1.0f32; 8];
    let (mut left, mut right) = ([0.0f32; 8], [0.0f32; 8]);
    processor
        .process_audio_f32(
            &BlockContext::new(8),
            &[&input, &input],
            &mut [&mut left, &mut right],
            changes,
            &Events::new(),
            &mut Events::for_block(),
        )
        .unwrap();
    left
}

#[test]
#[ignore = "needs routing VST3 fixture"]
fn a_block_that_runs_while_restored_values_are_read_keeps_the_value_it_sent() {
    let _serial = serial();
    let reference = PluginRef::vst3(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-plugins/plughost-test-routing.vst3"),
        "706C7567686F7374526F7574696E6701",
    );
    // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
    let mut plugin =
        unsafe { plughost_formats::load(&reference, &HostIdentity::default()) }.unwrap();
    plugin
        .prepare(&ProcessConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            Layout::Stereo,
            Layout::Stereo,
        ))
        .unwrap();
    let processor = plugin.processor();
    // A state whose gain makes the fixture's controller wait, as it reads the gain after the
    // state is restored, for a block that brings a gain point.
    block(&*processor, &[ParameterChange::new(0, 0, 0.375)]);
    let state = plugin.save_state(StatePurpose::Project).unwrap();
    block(&*processor, &[ParameterChange::new(0, 0, 1.0)]);
    let worker = std::thread::spawn({
        let processor = plugin.processor();
        move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            // Blocks without points leave the values the host holds alone; the fixture outputs
            // -1 from them once its controller waits.
            while block(&*processor, &[])[0] != -1.0 {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            block(&*processor, &[ParameterChange::new(0, 0, 0.5)]);
        }
    });
    plugin.restore_state(&state, StatePurpose::Project).unwrap();
    worker.join().unwrap();
    // The processor has the gain the block sent while the restored values were read. A later
    // point holds that value right before it, not the restored one.
    assert_eq!(
        block(&*processor, &[ParameterChange::new(0, 4, 0.75)]),
        [0.5, 0.5, 0.5, 0.5, 0.75, 0.75, 0.75, 0.75]
    );
}
