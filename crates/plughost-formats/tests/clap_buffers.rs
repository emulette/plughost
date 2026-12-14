//! Processing, edits and output event reports of the real CLAP fixtures allocate nothing once
//! prepared.
#![cfg(feature = "clap")]

mod processing;
mod support;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use plughost_core::{
    AudioBusConfig, AudioConfig, BlockContext, Events, HostIdentity, Layout, ProcessConfig,
    SampleFormat,
};
use plughost_formats::clap::Plugin;
use plughost_formats::{AudioThread, BlockProcessor, HostedPlugin};
use processing::ProcessSample;

/// Loads a fixture's CLAP module.
fn entry(bundle: &std::path::Path) -> plughost_formats::clap::Entry {
    // SAFETY: the tests load only the repository's fixture and SDK sample plugins.
    unsafe { plughost_formats::clap::Entry::load(bundle) }.unwrap()
}

#[test]
#[ignore = "needs routing test plugin"]
fn prepared_native_audio_reuses_storage_across_blocks_and_reconfiguration() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-plugins/plughost-test-routing.clap");
    let mut plugin = Plugin::new(
        &entry(&path),
        "com.studio.plughost.test-routing",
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
            .prepare_audio(
                &AudioConfig::new(
                    48_000.0,
                    512,
                    format,
                    vec![
                        bus(20, Layout::Mono, multiple),
                        bus(21, Layout::Stereo, true),
                    ],
                    vec![
                        bus(30, Layout::Stereo, multiple),
                        bus(31, Layout::Stereo, true),
                    ],
                )
                .with_configuration(101),
            )
            .unwrap();
        let processor = plugin.processor();
        std::thread::spawn(move || match format {
            SampleFormat::F32 => blocks(processor.as_ref(), multiple, 1.0f32),
            SampleFormat::F64 => blocks(processor.as_ref(), multiple, 1.0 + f64::EPSILON),
            _ => unreachable!(),
        })
        .join()
        .unwrap();
    }
}

/// An audio thread that runs each call on the calling thread and counts its heap requests.
#[derive(Default)]
struct Counted {
    calls: AtomicU64,
    requests: AtomicU64,
}

impl AudioThread for Counted {
    fn run(&self, call: &mut (dyn FnMut() + Send)) {
        let ((), requests) = support::heap_requests(call);
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.requests.fetch_add(requests, Ordering::Relaxed);
    }
}

#[test]
#[ignore = "needs delay test plugin"]
fn flushing_host_edits_to_an_active_plugin_allocates_nothing_on_its_audio_thread() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-plugins/plughost-test-delay.clap");
    let mut plugin = Plugin::new(
        &entry(&path),
        "com.studio.plughost.test-delay.79000001",
        &HostIdentity::default(),
    )
    .unwrap();
    plugin
        .prepare(&ProcessConfig::new(
            48_000.0,
            512,
            SampleFormat::F32,
            Layout::Stereo,
            Layout::Stereo,
        ))
        .unwrap();
    let thread = Arc::new(Counted::default());
    plugin.set_audio_thread(Arc::clone(&thread) as Arc<dyn AudioThread>);
    for value in [0.25, 0.5] {
        plugin.set_parameter(0, value).unwrap();
        // Reading the parameters flushes the queued edit first.
        let (_, read) = plugin
            .parameters()
            .into_iter()
            .find(|(info, _)| info.id == 0)
            .unwrap();
        assert_eq!(read, Some(value));
    }
    assert_eq!(thread.calls.load(Ordering::Relaxed), 2);
    assert_eq!(thread.requests.load(Ordering::Relaxed), 0);
}

#[test]
#[ignore = "needs routing CLAP fixture"]
fn output_events_with_no_midi_form_are_counted_without_allocating() {
    // Makes the fixture send a note on and a parameter value that have no portable form.
    const MALFORMED: [u8; 4] = [0xF0, 0x7D, 0x7C, 0xF7];
    const FRAMES: usize = 32;
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-plugins/plughost-test-routing-faults.clap");
    let mut plugin = Plugin::new(
        &entry(&path),
        "com.studio.plughost.test-routing",
        &HostIdentity::default(),
    )
    .unwrap();
    plugin
        .prepare(&ProcessConfig::new(
            48_000.0,
            FRAMES,
            SampleFormat::F32,
            Layout::Stereo,
            Layout::Stereo,
        ))
        .unwrap();
    let processor = plugin.processor();
    let events = Events::from_iter([plughost_core::Event::sysex(0, &MALFORMED)]);
    let input = [0.0f32; FRAMES];
    let (mut left, mut right) = ([0.0f32; FRAMES], [0.0f32; FRAMES]);
    let mut produced = Events::for_block();
    let mut block = || {
        produced.clear();
        support::heap_requests(|| {
            processor.process_audio_f32(
                &BlockContext::new(FRAMES),
                &[&input, &input],
                &mut [&mut left, &mut right],
                &[],
                &events,
                &mut produced,
            )
        })
    };
    // Starting native processing is outside the measurement.
    block().0.unwrap();
    let _ = plugin.take_diagnostics();
    for _ in 0..2 {
        let (result, requests) = block();
        result.unwrap();
        assert_eq!(requests, 0);
    }
    // One report counts the events of both blocks.
    let diagnostics = plugin.take_diagnostics().records;
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(
        diagnostics[0]
            .message
            .strip_prefix(plughost_core::messages::UNCONVERTIBLE_OUTPUT_EVENTS)
            .map(str::trim),
        Some("4"),
        "{diagnostics:?}"
    );
}

fn blocks<S: ProcessSample>(processor: &dyn BlockProcessor, multiple: bool, value: S) {
    // Starting native processing and thread-local runtime state is outside steady-state measurement.
    for (index, frames) in [512, 512, 1, 127, 0, 511, 512].into_iter().enumerate() {
        let key = vec![S::default(); frames];
        let input = vec![value; frames];
        let inputs = if multiple {
            vec![input.as_slice(), &input, &key]
        } else {
            vec![input.as_slice(); 2]
        };
        let mut output = vec![vec![S::default(); frames]; if multiple { 4 } else { 2 }];
        let mut outputs: Vec<_> = output.iter_mut().map(Vec::as_mut_slice).collect();
        let changes = vec![
            plughost_core::ParameterChange::new(0, frames.saturating_sub(1), 1.0);
            if frames == 0 {
                0
            } else {
                plughost_core::MAX_BLOCK_EVENTS
            }
        ];
        let mut produced = Events::for_block();
        let (result, requests) = support::heap_requests(|| {
            S::process(
                processor,
                &BlockContext::new(frames),
                &inputs,
                &mut outputs,
                &changes,
                &Events::new(),
                &mut produced,
            )
        });
        result.unwrap();
        if index != 0 {
            assert_eq!(requests, 0);
        }
        for channel in &output[..2] {
            assert!(
                channel
                    .iter()
                    .all(|sample| sample.to_f64() == value.to_f64())
            );
        }
        if multiple {
            assert!(
                output[2]
                    .iter()
                    .all(|sample| sample.to_f64() == value.to_f64())
            );
            assert!(output[3].iter().all(|sample| sample.to_f64() == 0.0));
        }
        assert!(input.iter().all(|sample| sample.to_f64() == value.to_f64()));
    }
}
