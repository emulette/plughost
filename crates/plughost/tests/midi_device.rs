//! A MIDI input port joined to a realtime endpoint as an application joins them, through a CoreMIDI
//! virtual source the test makes: the callback takes the messages that arrived before it started,
//! each at the offset in its quantum where it arrived in the previous one, on the clock the
//! callback reads too. Build the helper and the test plugins first.
#![cfg(target_os = "macos")]

use std::time::Instant;

use midir::os::unix::VirtualOutput;
use plughost::{BlockContext, Event, Events, Layout, PluginFormat, RealtimeConfig, RealtimeOutput};
use plughost_device::{MidiInput, quantum_offset};

mod support;

use support::realtime::{QUANTUM, WAIT, settle, silence, started};
use support::{spawn, synth};

const RATE: f64 = 48_000.0;

#[test]
#[ignore = "needs helper and the synth fixture (.ps1 or .sh build scripts)"]
fn a_note_from_a_midi_input_sounds_where_it_arrived_in_the_next_quantum_latency_quanta_later() {
    let name = format!("plughost endpoint {}", std::process::id());
    let mut source = midir::MidiOutput::new("test")
        .unwrap()
        .create_virtual(&name)
        .unwrap();
    let (_input, mut receiver) = MidiInput::open(&name).unwrap();
    let mut chain = spawn(&[synth(PluginFormat::Clap)]);
    let config = chain
        .main_bus_config(RATE, QUANTUM, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let realtime = RealtimeConfig::new(QUANTUM);
    let mut endpoint = started(&mut chain, &realtime);

    let mut previous: Option<Instant> = None;
    let mut sent = None;
    // The callback that took the note, and its offset there.
    let mut taken = None;
    let mut outputs = Vec::new();
    let mut produced = Events::for_block();
    let deadline = Instant::now() + WAIT;
    for index in 0.. {
        assert!(Instant::now() < deadline, "the note did not arrive");
        settle(&chain);
        let start = Instant::now();
        let mut events = Events::for_block();
        while let Some(message) = receiver.pop_before(start) {
            assert!(sent.is_some_and(|sent| sent <= message.arrival()));
            let offset = previous.map_or(0, |previous| {
                quantum_offset(message.arrival(), previous, QUANTUM, RATE)
            });
            let mut bytes = [0; 3];
            bytes[..message.bytes().len()].copy_from_slice(message.bytes());
            events.push(Event::midi(offset, bytes)).unwrap();
            taken = Some((index, offset));
        }
        previous = Some(start);
        let mut output = silence(QUANTUM);
        let [left, right] = &mut output;
        let played = endpoint
            .process_audio_f32(
                &BlockContext::new(QUANTUM),
                &[],
                &mut [left, right],
                &[],
                &events,
                &mut produced,
            )
            .unwrap();
        outputs.push((played, output));
        // Past the priming, just after a callback, so that the note arrives within a quantum.
        if index == 4 {
            sent = Some(Instant::now());
            source.send(&[0x90, 60, 127]).unwrap();
        }
        if taken.is_some_and(|(at, _)| index == at + realtime.latency) {
            break;
        }
    }
    let (at, offset) = taken.unwrap();
    for (played, output) in &outputs[..at + realtime.latency] {
        assert!(output[0].iter().all(|sample| *sample == 0.0), "{played:?}");
    }
    let (played, output) = &outputs[at + realtime.latency];
    assert_eq!(*played, RealtimeOutput::Processed);
    // The fixture's note starts at its velocity.
    assert!(output[0][..offset].iter().all(|sample| *sample == 0.0));
    assert!(
        (output[0][offset] - 1.0).abs() < 1e-6,
        "{}",
        output[0][offset]
    );
    chain.stop_realtime().unwrap();
}
