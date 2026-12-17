//! MIDI learn against the test delay, whose `midi-learn` variant implements `IMidiLearn` and saves
//! the live MIDI controllers it was given as its controller state. Build it with
//! `scripts/build-test-plugins.sh` or `.ps1`.
#![cfg(feature = "vst3")]

mod support;

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use plughost_core::{
    BlockContext, Event, Events, HostIdentity, Layout, ProcessConfig, SampleFormat, StatePurpose,
};
use plughost_formats::vst3::{Module, Plugin};
use plughost_formats::{BlockProcessor, HostedPlugin};

const FRAMES: usize = 512;
/// The controller the delay maps to its gain.
const VOLUME: u8 = 7;

/// VST3 modules keep process-wide state that is not safe to load from several threads at once.
fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn plugin(name: &str) -> Plugin {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-plugins")
        .join(format!("{name}.vst3"));
    // SAFETY: the tests load only the repository's fixture plugins.
    let module = unsafe { Module::load(&path) }.unwrap();
    let class = module.classes()[0].id.class_id().to_string();
    let mut plugin = Plugin::new(&module, &class, &HostIdentity::default()).unwrap();
    plugin
        .prepare(&ProcessConfig::new(
            48_000.0,
            FRAMES,
            SampleFormat::F32,
            Layout::Stereo,
            Layout::Stereo,
        ))
        .unwrap();
    plugin
}

/// Processes one block of input 0.5 with `events`, and returns its last output sample and the
/// heap requests the processing thread made.
fn block(processor: &dyn BlockProcessor, events: &Events) -> (f32, u64) {
    let input = vec![vec![0.5f32; FRAMES]; 2];
    let inputs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let mut output = vec![vec![0.0f32; FRAMES]; 2];
    let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
    let mut produced = Events::for_block();
    let (result, requests) = support::heap_requests(|| {
        processor.process_audio_f32(
            &BlockContext::new(FRAMES),
            &inputs,
            &mut outputs,
            &[],
            events,
            &mut produced,
        )
    });
    result.unwrap();
    (output[0][FRAMES - 1], requests)
}

/// The controllers the `midi-learn` variant was given: event bus, channel, controller number,
/// and whether on the thread that created it.
fn learned(plugin: &mut Plugin) -> Vec<(i32, i16, i16, bool)> {
    let state = plugin.save_state(StatePurpose::Project).unwrap();
    state
        .controller()
        .unwrap_or_default()
        .as_chunks::<9>()
        .0
        .iter()
        .map(|record| {
            (
                i32::from_le_bytes(record[..4].try_into().unwrap()),
                i16::from_le_bytes(record[4..6].try_into().unwrap()),
                i16::from_le_bytes(record[6..8].try_into().unwrap()),
                record[8] == 1,
            )
        })
        .collect()
}

/// A mapped controller, an unassigned one twice, pitch bend, another unassigned one and a
/// program change, which MIDI learn does not take.
fn controllers() -> Events {
    Events::from_iter([
        Event::control_change(0, 0, VOLUME, 64),
        Event::control_change(1, 3, 20, 10),
        Event::control_change(2, 3, 20, 11),
        Event::midi(3, [0xE1, 0, 0x40]),
        Event::control_change(4, 0, 21, 1),
        Event::midi(5, [0xC2, 1, 0]),
    ])
}

#[test]
#[ignore = "needs the delay and midi-learn VST3 fixtures"]
fn unassigned_controllers_reach_midi_learn_on_the_owning_thread_only_once_enabled() {
    let _serial = serial();
    let mut plugin = plugin("plughost-test-midi-learn");
    let processor = plugin.processor();
    let (gain, unlearned, learning) = std::thread::spawn(move || {
        // COM interface tables and thread-local runtime state may initialize on the first call.
        block(processor.as_ref(), &Events::new());
        let (_, unlearned) = block(processor.as_ref(), &controllers());
        processor.set_midi_learn(true);
        let (gain, learning) = block(processor.as_ref(), &controllers());
        (gain, unlearned, learning)
    })
    .join()
    .unwrap();
    // The delay's own processing allocates; queueing the controllers adds nothing to it.
    assert_eq!(learning, unlearned);
    assert!((gain - 0.5 * 64.0 / 127.0).abs() < 1e-6);
    assert!(learned(&mut plugin).is_empty());
    plugin.idle();
    // Each unassigned controller once, in the order it came; pitch bend by its VST3 number, and
    // no program change.
    assert_eq!(
        learned(&mut plugin),
        [(0, 3, 20, true), (0, 1, 129, true), (0, 0, 21, true)]
    );
    assert!(plugin.take_diagnostics().records.is_empty());

    // Controllers beyond the queue's room until the next idle call are counted and dropped.
    let processor = plugin.processor();
    std::thread::spawn(move || {
        let flood = Events::from_iter((0..300).map(|index| {
            Event::control_change(index % FRAMES, (index % 16) as u8, 30, index as u8)
        }));
        block(processor.as_ref(), &flood);
        processor.set_midi_learn(false);
        block(processor.as_ref(), &controllers());
    })
    .join()
    .unwrap();
    plugin.idle();
    assert_eq!(learned(&mut plugin).len(), 3 + 16);
    assert_eq!(plugin.take_diagnostics().records.len(), 1);
}

#[test]
#[ignore = "needs the delay VST3 fixture"]
fn a_plugin_without_midi_learn_processes_as_without_it() {
    let _serial = serial();
    let mut plugin = plugin("plughost-test-delay");
    let processor = plugin.processor();
    processor.set_midi_learn(true);
    block(processor.as_ref(), &Events::new());
    let (gain, _) = block(processor.as_ref(), &controllers());
    plugin.idle();
    assert!((gain - 0.5 * 64.0 / 127.0).abs() < 1e-6);
    assert!(plugin.take_diagnostics().records.is_empty());
}
