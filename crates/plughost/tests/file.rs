//! A WAV file rendered through a real helper process into another WAV file, converted to the
//! chain's rate and back, and a MIDI file played through real plugins into a WAV file. Build the
//! helper and the test plugins first (see `support`).

use std::path::Path;

use midly::num::u4;
use midly::{MidiMessage, Smf, TrackEventKind};
use plughost::file::{
    MidiOptions, OutputEvents, WavFormat, WavOptions, render_midi, render_midi_with_events,
    render_wav,
};
use plughost::{
    AudioBusConfig, AudioDirection, AudioInputRoute, AudioSource, Chain, EventInputRoute,
    EventSource, Layout, PluginFormat, RenderOptions, RenderStatus, RoutedChainConfig,
    SampleFormat, SlotAudioConfig, SlotEventConfig, Tail, TailPolicy,
};

mod support;

use support::{delay, delay_variant, routing, spawn, synth};

/// The latency the delay fixture reports at 48 kHz, and the tail its tail parameter sets at 1.
const LATENCY: u32 = 480;
const TAIL: u32 = 32;

#[test]
#[ignore = "needs helper and the delay fixture (.ps1 or .sh build scripts)"]
fn a_44_1_khz_file_through_a_48_khz_delay_comes_back_at_44_1_khz_aligned_with_its_tail() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("in.wav");
    let output = directory.path().join("out.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    // A one-second 997 Hz burst at half scale on the left, inverted on the right, faded in and
    // out so that resampling it rings only at the resampler's own error.
    let frames: u32 = 44_100;
    let left: Vec<f64> = (0..frames)
        .map(|frame| {
            let time = f64::from(frame) / 44_100.0;
            let window = (std::f64::consts::PI * time).sin().powi(2);
            0.5 * window * (std::f64::consts::TAU * 997.0 * time).sin()
        })
        .collect();
    let mut writer = hound::WavWriter::create(&input, spec).unwrap();
    for sample in &left {
        let step = (sample * 8_388_608.0).round() as i32;
        writer.write_sample(step).unwrap();
        writer.write_sample(-step).unwrap();
    }
    writer.finalize().unwrap();

    let mut chain = spawn(&[delay(PluginFormat::Vst3)]);
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let tail = chain
        .parameters(0)
        .unwrap()
        .into_iter()
        .find(|(info, _)| info.title == "Tail samples")
        .unwrap()
        .0
        .id;
    chain.set_parameter(0, tail, 1.0).unwrap();
    assert_eq!(chain.tail(), Tail::Samples(TAIL));
    let mut options = WavOptions::default();
    options.render = RenderOptions::new(TailPolicy::Reported, 1.0);
    let rendered = render_wav(&mut chain, &input, &output, &options).unwrap();

    let at_chain = (u64::from(frames) * 48_000).div_ceil(44_100);
    let expected = ((at_chain + u64::from(TAIL)) * 44_100).div_ceil(48_000);
    assert_eq!(rendered.frames, expected);
    assert_eq!(
        rendered.tail,
        expected - (at_chain * 44_100).div_ceil(48_000)
    );
    assert_eq!(rendered.sample_rate, 44_100);
    assert_eq!(rendered.latency, LATENCY);
    assert_eq!(rendered.status, RenderStatus::Complete);
    let mut reader = hound::WavReader::open(&output).unwrap();
    assert_eq!(reader.spec(), spec);
    let samples: Vec<i32> = reader.samples::<i32>().map(Result::unwrap).collect();
    assert_eq!(samples.len() as u64, expected * 2);
    for (frame, pair) in samples.chunks(2).enumerate() {
        let expected = left.get(frame).copied().unwrap_or_default();
        for (sample, expected) in pair.iter().zip([expected, -expected]) {
            let sample = f64::from(*sample) / 8_388_608.0;
            assert!(
                (sample - expected).abs() < 1e-3,
                "frame {frame}: {sample} instead of {expected}"
            );
        }
    }
}

/// `value` as a variable-length quantity.
fn varlen(value: u32) -> Vec<u8> {
    let mut bytes = vec![(value & 0x7F) as u8];
    let mut rest = value >> 7;
    while rest > 0 {
        bytes.insert(0, 0x80 | (rest & 0x7F) as u8);
        rest >>= 7;
    }
    bytes
}

/// Writes a type 1 Standard MIDI File of 96 ticks a quarter note to `path`, with a track of each
/// of `tracks`' (delta, bytes) events; the end of each track is its last event.
fn write_midi(path: &Path, tracks: &[Vec<(u32, Vec<u8>)>]) {
    let mut file = b"MThd\0\0\0\x06\0\x01".to_vec();
    file.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
    file.extend_from_slice(&96u16.to_be_bytes());
    for track in tracks {
        let chunk: Vec<u8> = track
            .iter()
            .flat_map(|(delta, bytes)| varlen(*delta).into_iter().chain(bytes.iter().copied()))
            .collect();
        file.extend_from_slice(b"MTrk");
        file.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        file.extend(chunk);
    }
    std::fs::write(path, file).unwrap();
}

fn tempo(microseconds: u32) -> Vec<u8> {
    let [_, a, b, c] = microseconds.to_be_bytes();
    vec![0xFF, 0x51, 0x03, a, b, c]
}

fn meter(numerator: u8, power: u8) -> Vec<u8> {
    vec![0xFF, 0x58, 0x04, numerator, power, 24, 8]
}

fn end() -> Vec<u8> {
    vec![0xFF, 0x2F, 0x00]
}

/// 120 quarter notes a minute in 4/4, 80 from tick 192, 3/4 from tick 384, and 200 from tick
/// 480: at 48 kHz a tick is 250 samples, then 375, then 150.
fn conductor() -> Vec<(u32, Vec<u8>)> {
    vec![
        (0, tempo(500_000)),
        (0, meter(4, 2)),
        (192, tempo(750_000)),
        (192, meter(3, 2)),
        (96, tempo(300_000)),
        (0, end()),
    ]
}

#[test]
#[ignore = "needs helper and the synth fixture (.ps1 or .sh build scripts)"]
fn a_midi_file_plays_each_note_of_every_track_and_channel_at_the_sample_of_its_tempo_map() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    write_midi(
        &input,
        &[
            conductor(),
            vec![
                (48, vec![0x90, 60, 100]),
                (48, vec![0x80, 60, 0]),
                // The synth's volume to 64 / 127.
                (204, vec![0xF0, 0x04, 0x7D, 0x01, 64, 0xF7]),
                (100, vec![0x90, 62, 80]),
                (20, vec![0x80, 62, 0]),
                (0, end()),
            ],
            vec![
                (200, vec![0x95, 67, 127]),
                (50, vec![0x85, 67, 0]),
                (250, vec![0x95, 72, 40]),
                // Running status: a note on of velocity 0 ends the note.
                (20, vec![72, 0]),
                (680, end()),
            ],
        ],
    );
    let mut chain = spawn(&[synth(PluginFormat::Clap)]);
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::None, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let mut options = MidiOptions::default();
    options.format = WavFormat::Float32;
    options.render = RenderOptions::new(TailPolicy::Reported, 0.0);
    let rendered = render_midi(&mut chain, &input, &output, &options).unwrap();

    // The second song track ends last, at tick 1200.
    assert_eq!(rendered.frames, 156_000 + 720 * 150);
    assert_eq!(rendered.tail, 0);
    assert_eq!(rendered.sample_rate, 48_000);
    let mut reader = hound::WavReader::open(&output).unwrap();
    assert_eq!(reader.spec().channels, 2);
    let left: Vec<f32> = reader
        .samples::<f32>()
        .step_by(2)
        .map(Result::unwrap)
        .collect();
    // Each note's first sample is its velocity times the volume; the notes do not overlap.
    let notes = [
        (12_000, 100.0 / 127.0),
        (48_000 + 8 * 375, 1.0),
        (48_000 + 208 * 375, 80.0 / 127.0 * 64.0 / 127.0),
        (156_000 + 20 * 150, 40.0 / 127.0 * 64.0 / 127.0),
    ];
    for (start, first) in notes {
        assert_eq!(left[start - 1], 0.0, "before the note at {start}");
        assert!(
            (f64::from(left[start]) - first).abs() < 1e-6,
            "the note at {start} starts at {}, not {first}",
            left[start]
        );
    }
    // The last note ends at tick 520.
    assert!(
        left[156_000 + 40 * 150..]
            .iter()
            .all(|sample| *sample == 0.0)
    );
}

#[test]
#[ignore = "needs helper and the delay fixture's transport variant (.ps1 or .sh build scripts)"]
fn a_midi_file_s_tempo_and_time_signature_reach_the_plugin_through_the_tail() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("conductor.mid");
    let output = directory.path().join("conductor.wav");
    write_midi(&input, &[conductor()]);
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "transport", 0x1E)]);
    let config = chain
        .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    chain.prepare_audio(&config).unwrap();
    let mut options = MidiOptions::default();
    options.render = RenderOptions::new(TailPolicy::Reported, 0.0);
    let rendered = render_midi(&mut chain, &input, &output, &options).unwrap();
    assert_eq!(rendered.frames, 156_000);
    assert_eq!(rendered.format, WavFormat::Int24);

    // The last block the plugin processed, in the latency flushed after the song: its tempo,
    // meter, and song position, little-endian after the gain.
    let state = chain
        .save_state(0, plughost::StatePurpose::Project)
        .unwrap();
    let bytes = &state.component()[8..];
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let u16_at = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
    assert_eq!(f64_at(4), 200.0);
    assert_eq!((u16_at(12), u16_at(14)), (3, 4));
    let seconds = f64_at(16);
    let sample = seconds * 48_000.0;
    assert!(
        (156_000.0 - 512.0..156_000.0 + f64::from(LATENCY)).contains(&sample),
        "the last block starts at {sample}"
    );
    // 2 quarter notes at 120 and 3 at 80 take 3.25 seconds; then 200 a minute.
    let beats = 5.0 + (seconds - 3.25) * 200.0 / 60.0;
    assert!((f64_at(24) - beats).abs() < 1e-6, "{} beats", f64_at(24));
}

/// The first event port of `slot` in `direction`.
fn event_port(chain: &mut Chain, slot: usize, direction: AudioDirection) -> u64 {
    chain
        .event_ports(slot)
        .unwrap()
        .into_iter()
        .find(|port| port.direction == direction)
        .unwrap()
        .id
}

/// Notes of keys 57 and 50 from ticks 48 and 200 to ticks 96 and 500 of `conductor`'s tempo map:
/// samples 12_000, 24_000, 51_000 and 159_000 at 48 kHz.
fn notes() -> Vec<(u32, Vec<u8>)> {
    vec![
        (48, vec![0x90, 57, 100]),
        (48, vec![0x80, 57, 0]),
        (104, vec![0x90, 50, 90]),
        (300, vec![0x80, 50, 0]),
        (0, end()),
    ]
}

/// The routing fixture's output for `notes`, each message an octave up with a controller 20 of
/// the key it received, at the ticks of the notes: a track of the file the render wrote.
fn routed() -> Vec<(u64, MidiMessage)> {
    let on = |key: u8, vel: u8| MidiMessage::NoteOn {
        key: key.into(),
        vel: vel.into(),
    };
    let off = |key: u8| MidiMessage::NoteOff {
        key: key.into(),
        vel: 0.into(),
    };
    let key = |key: u8| MidiMessage::Controller {
        controller: 20.into(),
        value: key.into(),
    };
    vec![
        (48, on(69, 100)),
        (48, key(57)),
        (96, off(69)),
        (200, on(62, 90)),
        (200, key(50)),
        (500, off(62)),
    ]
}

/// The channel messages of `track` of the Standard MIDI File at `path`, at their ticks, after
/// checking that it has the tempo track and one for the one port its source collects.
fn track_messages(path: &Path, track: usize) -> Vec<(u64, MidiMessage)> {
    let bytes = std::fs::read(path).unwrap();
    let smf = Smf::parse(&bytes).unwrap();
    assert_eq!(smf.header.timing, midly::Timing::Metrical(96.into()));
    assert_eq!(smf.tracks.len(), 2);
    let mut tick = 0;
    smf.tracks[track]
        .iter()
        .filter_map(|event| {
            tick += u64::from(event.delta.as_int());
            match event.kind {
                TrackEventKind::Midi { channel, message } => {
                    assert_eq!(channel, u4::new(0));
                    Some((tick, message))
                }
                _ => None,
            }
        })
        .collect()
}

#[test]
#[ignore = "needs helper, the delay, routing and synth fixtures (.ps1 or .sh build scripts)"]
fn a_midi_render_writes_output_events_at_the_ticks_of_their_processing_time_past_the_latency() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    let events = directory.path().join("events.mid");
    write_midi(&input, &[conductor(), notes()]);
    let mut options = MidiOptions::default();
    options.render = RenderOptions::new(TailPolicy::Reported, 0.0);

    // [delay → routing]: the delay's audio through the routing fixture, and the song's messages
    // to the routing fixture, whose output events are the chain's.
    let mut chain = spawn(&[delay(PluginFormat::Vst3), routing(PluginFormat::Clap)]);
    let mut config = chain
        .main_bus_config(
            48_000.0,
            512,
            Layout::Stereo,
            &[Layout::Stereo, Layout::Stereo],
        )
        .unwrap();
    config.slots[1].events.inputs = vec![EventInputRoute::new(
        event_port(&mut chain, 1, AudioDirection::Input),
        EventSource::External { port: 0 },
    )];
    chain.prepare_audio(&config).unwrap();
    let rendered = render_midi_with_events(
        &mut chain,
        &input,
        &output,
        &events,
        OutputEvents::Chain,
        &options,
    )
    .unwrap();
    // The latency is removed from the audio, but the events stay at the samples the routing
    // fixture produced them at, its input's.
    assert_eq!(rendered.latency, LATENCY);
    assert_eq!(track_messages(&events, 1), routed());

    // [routing → synth → delay]: the routing fixture, a MIDI effect, plays the synth, which
    // outputs no events; the events of the routing fixture's slot are written.
    let mut chain = spawn(&[
        routing(PluginFormat::Clap),
        synth(PluginFormat::Clap),
        delay(PluginFormat::Vst3),
    ]);
    let effect_output = event_port(&mut chain, 0, AudioDirection::Output);
    let stereo = AudioBusConfig::new(0, Layout::Stereo, true);
    let config = RoutedChainConfig::new(
        48_000.0,
        512,
        SampleFormat::F32,
        Vec::new(),
        vec![
            SlotAudioConfig::new(Vec::new(), Vec::new()).with_events(SlotEventConfig::new(
                vec![EventInputRoute::new(
                    event_port(&mut chain, 0, AudioDirection::Input),
                    EventSource::External { port: 0 },
                )],
                vec![effect_output],
            )),
            SlotAudioConfig::new(Vec::new(), vec![stereo]).with_events(SlotEventConfig::new(
                vec![EventInputRoute::new(
                    event_port(&mut chain, 1, AudioDirection::Input),
                    EventSource::Previous {
                        port: effect_output,
                    },
                )],
                Vec::new(),
            )),
            SlotAudioConfig::new(
                vec![AudioInputRoute::new(
                    stereo,
                    AudioSource::Previous { bus: 0 },
                )],
                vec![stereo],
            ),
        ],
    )
    .with_event_inputs(1)
    .with_event_output_slots(vec![0]);
    chain.prepare_audio(&config).unwrap();
    let rendered = render_midi_with_events(
        &mut chain,
        &input,
        &output,
        &events,
        OutputEvents::Slot(0),
        &options,
    )
    .unwrap();
    assert_eq!(rendered.latency, LATENCY);
    assert_eq!(track_messages(&events, 1), routed());
    // The synth sounds the routed notes, aligned: A4 from the first note's sample.
    let left = &plughost::file::read_wav(&output, 48_000).unwrap()[0];
    assert!(left[..12_000].iter().all(|sample| *sample == 0.0));
    assert!(left[12_000] != 0.0);
}
