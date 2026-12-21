//! MIDI files, and audio and automation with them, played through real helper processes and
//! plugins into WAV files and output event files. Build the helper and the test plugins first.

use std::path::Path;

use midly::MetaMessage;
use midly::num::u4;
use midly::{MidiMessage, Smf, TrackEventKind};
use plughost::file::{
    AutomationPoint, AutomationTime, FileError, FileInputs, FileOptions, InputEvent, JobError,
    JobEvents, MidiOptions, MidiPorts, OutputEvents, RenderJob, WavFormat, WavOptions,
    render_files_with_events, render_midi, render_midi_with_events, render_wav,
};
use plughost::{
    AudioBusConfig, AudioDirection, AudioInputRoute, AudioSource, AutomationEvent, BlockContext,
    Chain, ChainDefinition, DefinitionError, Event, EventData, EventInputRoute, EventSource,
    Events, ExpressionKind, InputError, Layout, Note, NoteExpression, NoteParameter,
    ParameterAddress, ParameterChange, PluginFormat, PluginId, RenderOptions, RoutedChainConfig,
    SampleFormat, SlotAudioConfig, SlotDefinition, SlotEventConfig, SpawnOptions, TailPolicy,
};

mod support;

use support::{delay, delay_variant, routing, spawn, synth};

/// The latency the delay fixture reports at 48 kHz.
const LATENCY: u32 = 480;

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
fn the_transport_reaches_the_plugin_by_a_midi_file_s_tempo_map_or_at_120_with_audio_alone() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("conductor.mid");
    let output = directory.path().join("conductor.wav");
    write_midi(&input, &[conductor()]);
    let mut chain = spawn(&[delay_variant(PluginFormat::Clap, "transport")]);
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

    // An audio file alone plays at 120 quarter notes a minute in 4/4.
    let audio = directory.path().join("silence.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&audio, spec).unwrap();
    for _ in 0..2 * 4_800 {
        writer.write_sample(0.0f32).unwrap();
    }
    writer.finalize().unwrap();
    let mut options = WavOptions::default();
    options.render = RenderOptions::new(TailPolicy::Reported, 0.0);
    render_wav(&mut chain, &audio, &output, &options).unwrap();
    let state = chain
        .save_state(0, plughost::StatePurpose::Project)
        .unwrap();
    let bytes = &state.component()[8..];
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let u16_at = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
    assert_eq!(f64_at(4), 120.0);
    assert_eq!((u16_at(12), u16_at(14)), (4, 4));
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
fn a_midi_render_writes_output_events_at_the_ticks_of_the_audio_they_stand_beside() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    let events = directory.path().join("events.mid");
    write_midi(&input, &[conductor(), notes()]);
    let mut options = MidiOptions::default();
    options.render = RenderOptions::new(TailPolicy::Reported, 0.0);

    // [delay → routing]: the delay's audio through the routing fixture, and the song's messages
    // to the routing fixture, whose output events are the chain's. The messages wait for the
    // delay's latency, as its audio does.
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
    // The latency is removed from the audio and from the events, which are at the song's ticks.
    assert_eq!(rendered.latency, LATENCY);
    assert_eq!(track_messages(&events, 1), routed());

    // [routing → synth → delay]: the routing fixture, a MIDI effect, plays the synth, which
    // outputs no events; the events of the routing fixture's slot are written. They wait for the
    // latency after the slot and lose it with the audio, back at the song's ticks.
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

#[test]
#[ignore = "needs helper and the routing fixture (.ps1 or .sh build scripts)"]
fn a_midi_file_s_tracks_go_to_ports_of_their_indexes_when_asked() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    let events = directory.path().join("events.mid");
    let first = vec![
        (48, vec![0x90, 57, 100]),
        (48, vec![0x80, 57, 0]),
        (0, end()),
    ];
    let second = vec![
        (200, vec![0x90, 50, 90]),
        (100, vec![0x80, 50, 0]),
        (0, end()),
    ];
    write_midi(&input, &[conductor(), first, second]);
    // Renders with the chain's external event input ports routed to the routing fixture's
    // inputs as `routes` says, as (external, input), and gives the keys its notes leave with: up
    // an octave from its first input and two from its second.
    let render = |ports: MidiPorts, external: usize, routes: &[(usize, usize)]| {
        let mut chain = spawn(&[routing(PluginFormat::Clap)]);
        let inputs: Vec<u64> = chain
            .event_ports(0)
            .unwrap()
            .into_iter()
            .filter(|port| port.direction == AudioDirection::Input)
            .map(|port| port.id)
            .collect();
        let mut config = chain
            .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
            .unwrap()
            .with_event_inputs(external);
        config.slots[0].events.inputs = routes
            .iter()
            .map(|&(external, input)| {
                EventInputRoute::new(inputs[input], EventSource::External { port: external })
            })
            .collect();
        chain.prepare_audio(&config).unwrap();
        let mut options = FileOptions::default();
        options.render = RenderOptions::new(TailPolicy::Reported, 0.0);
        options.midi_ports = ports;
        let mut files = FileInputs::default();
        files.midi = Some(&input);
        render_files_with_events(
            &mut chain,
            &files,
            &output,
            &events,
            OutputEvents::Chain,
            &options,
        )
        .map(|_| {
            track_messages(&events, 1)
                .into_iter()
                .filter_map(|(_, message)| match message {
                    MidiMessage::NoteOn { key, .. } => Some(key.as_int()),
                    _ => None,
                })
                .collect::<Vec<u8>>()
        })
    };
    // Track 0, the tempo map, would go to port 0; tracks 1 and 2 to ports 1 and 2.
    assert_eq!(
        render(MidiPorts::Tracks, 3, &[(1, 0), (2, 1)]).unwrap(),
        [69, 74]
    );
    // Every track to port 0.
    assert_eq!(render(MidiPorts::First, 1, &[(0, 0)]).unwrap(), [69, 62]);
    // Track 2 past the chain's two ports.
    assert!(matches!(
        render(MidiPorts::Tracks, 2, &[(1, 0)]),
        Err(FileError::Render(plughost::Error::Input {
            error: InputError::EventPort { port: 2 },
            ..
        }))
    ));
}

/// The chain's audio input through the CLAP routing fixture and its event input to it: alone,
/// so that its audio and events are the chain's, or before the synth, which it plays, so that
/// its audio goes nowhere and its events are its slot's.
fn routing_chain(with_synth: bool) -> Chain {
    let plugins = if with_synth {
        vec![routing(PluginFormat::Clap), synth(PluginFormat::Clap)]
    } else {
        vec![routing(PluginFormat::Clap)]
    };
    let mut chain = spawn(&plugins);
    let effect_output = event_port(&mut chain, 0, AudioDirection::Output);
    // The CLAP routing fixture's main buses.
    let (main_in, main_out) = (
        AudioBusConfig::new(21, Layout::Stereo, true),
        AudioBusConfig::new(31, Layout::Stereo, true),
    );
    let mut slots = vec![
        SlotAudioConfig::new(
            vec![AudioInputRoute::new(
                main_in,
                AudioSource::External { bus: 0 },
            )],
            vec![main_out],
        )
        .with_events(SlotEventConfig::new(
            vec![EventInputRoute::new(
                event_port(&mut chain, 0, AudioDirection::Input),
                EventSource::External { port: 0 },
            )],
            vec![effect_output],
        )),
    ];
    if with_synth {
        slots.push(
            SlotAudioConfig::new(
                Vec::new(),
                vec![AudioBusConfig::new(0, Layout::Stereo, true)],
            )
            .with_events(SlotEventConfig::new(
                vec![EventInputRoute::new(
                    event_port(&mut chain, 1, AudioDirection::Input),
                    EventSource::Previous {
                        port: effect_output,
                    },
                )],
                Vec::new(),
            )),
        );
    }
    let config = RoutedChainConfig::new(
        48_000.0,
        512,
        SampleFormat::F32,
        vec![Layout::Stereo],
        slots,
    )
    .with_event_inputs(1)
    .with_event_output_slots(if with_synth { vec![0] } else { Vec::new() });
    chain.prepare_audio(&config).unwrap();
    chain
}

/// The tick of `conductor`'s tempo map nearest `sample` at 48 kHz.
fn conductor_tick(sample: u64) -> u64 {
    let nearest = |samples: u64, per_tick: u64| (2 * samples + per_tick) / (2 * per_tick);
    match sample {
        ..48_000 => nearest(sample, 250),
        48_000..156_000 => 192 + nearest(sample - 48_000, 375),
        _ => 480 + nearest(sample - 156_000, 150),
    }
}

/// The ID and value of the parameter titled `title` of the plugin in `slot`.
fn parameter(chain: &mut Chain, slot: usize, title: &str) -> (u64, f64) {
    let (info, value) = chain
        .parameters(slot)
        .unwrap()
        .into_iter()
        .find(|(info, _)| info.title == title)
        .unwrap();
    (info.id, value.unwrap())
}

#[test]
#[ignore = "needs helper, the routing and synth fixtures (.ps1 or .sh build scripts)"]
fn audio_a_midi_file_and_automation_render_as_the_same_inputs_block_by_block() {
    let directory = tempfile::tempdir().unwrap();
    let audio = directory.path().join("in.wav");
    let midi = directory.path().join("song.mid");
    let output = directory.path().join("out.wav");
    let events = directory.path().join("events.mid");
    // A 440 Hz tone, longer than the song, which ends at sample 159_001.
    const FRAMES: usize = 170_000;
    let tone: Vec<f32> = (0..FRAMES)
        .map(|frame| {
            (0.25 * (std::f64::consts::TAU * 440.0 * frame as f64 / 48_000.0).sin()) as f32
        })
        .collect();
    let inverted: Vec<f32> = tone.iter().map(|sample| -sample).collect();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&audio, spec).unwrap();
    for sample in &tone {
        writer.write_sample(*sample).unwrap();
        writer.write_sample(-sample).unwrap();
    }
    writer.finalize().unwrap();
    write_midi(&midi, &[conductor(), notes()]);
    // The song's messages at their samples.
    let messages: [(usize, [u8; 3]); 4] = [
        (12_000, [0x90, 57, 100]),
        (24_000, [0x80, 57, 0]),
        (51_000, [0x90, 50, 90]),
        (159_000, [0x80, 50, 0]),
    ];
    let mut options = FileOptions::default();
    options.format = Some(WavFormat::Float32);
    options.render = RenderOptions::new(TailPolicy::Reported, 0.0);

    for with_synth in [false, true] {
        let mut chain = routing_chain(with_synth);
        let (gain, initial) = parameter(&mut chain, 0, "Gain");
        let automation = [
            AutomationEvent::new(0, ParameterChange::new(gain, 30_000, 0.5)),
            AutomationEvent::new(0, ParameterChange::new(gain, 100_000, 0.25)),
        ];
        let inputs = {
            let mut inputs = FileInputs::default();
            inputs.audio = Some(&audio);
            inputs.midi = Some(&midi);
            inputs.automation = &automation;
            inputs
        };
        let source = if with_synth {
            OutputEvents::Slot(0)
        } else {
            OutputEvents::Chain
        };
        let rendered =
            render_files_with_events(&mut chain, &inputs, &output, &events, source, &options)
                .unwrap();
        assert_eq!(rendered.frames, FRAMES as u64);
        assert_eq!(rendered.latency, 0);
        let rendered_audio = plughost::file::read_wav(&output, 48_000).unwrap();

        // The same audio, messages and automation, 512 frames at a time through a new chain.
        let mut chain = routing_chain(with_synth);
        let mut expected = [Vec::new(), Vec::new()];
        let mut produced_at = Vec::new();
        for start in (0..FRAMES).step_by(512) {
            let frames = (FRAMES - start).min(512);
            let block_events = Events::from_iter(
                messages
                    .iter()
                    .filter(|(sample, _)| (start..start + frames).contains(sample))
                    .map(|(sample, bytes)| Event::midi(sample - start, *bytes)),
            );
            let block_automation: Vec<AutomationEvent> = automation
                .iter()
                .filter(|point| (start..start + frames).contains(&point.change.offset))
                .map(|point| {
                    AutomationEvent::new(
                        0,
                        ParameterChange::new(gain, point.change.offset - start, point.change.value),
                    )
                })
                .collect();
            let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
            let mut produced = Events::for_block();
            chain
                .process_audio_f32(
                    &BlockContext::new(frames),
                    &[
                        &tone[start..start + frames],
                        &inverted[start..start + frames],
                    ],
                    &mut [&mut left, &mut right],
                    &block_automation,
                    &block_events,
                    &mut produced,
                )
                .unwrap();
            expected[0].extend(left);
            expected[1].extend(right);
            let block_produced = if with_synth {
                &chain.slot_events()[0]
            } else {
                &produced
            };
            for event in block_produced {
                produced_at.push((start + event.offset) as u64);
            }
        }
        assert_eq!(rendered_audio, expected, "with the synth: {with_synth}");
        if with_synth {
            assert!(expected[0][12_000] != 0.0);
        } else {
            // The routing fixture's audio is the tone times its gain, which the automation sets
            // from its samples.
            assert!(initial > 0.9, "the gain starts at {initial}");
            for (frame, sample) in rendered_audio[0].iter().enumerate() {
                let gain = match frame {
                    ..30_000 => initial,
                    30_000..100_000 => 0.5,
                    _ => 0.25,
                };
                let wanted = f64::from(tone[frame]) * gain;
                assert!(
                    (f64::from(*sample) - wanted).abs() < 1e-6,
                    "frame {frame}: {sample} instead of {wanted}"
                );
            }
        }

        // The routing fixture's events at the ticks of their samples, by the song's tempo map,
        // which the events file has.
        let ticks: Vec<u64> = track_messages(&events, 1)
            .iter()
            .map(|(tick, _)| *tick)
            .collect();
        assert_eq!(
            ticks,
            produced_at
                .iter()
                .map(|sample| conductor_tick(*sample))
                .collect::<Vec<_>>()
        );
        assert_eq!(track_messages(&events, 1), routed());
        let bytes = std::fs::read(&events).unwrap();
        let smf = Smf::parse(&bytes).unwrap();
        let mut tick = 0;
        let metas: Vec<(u64, MetaMessage<'_>)> = smf.tracks[0]
            .iter()
            .filter_map(|event| {
                tick += u64::from(event.delta.as_int());
                match event.kind {
                    TrackEventKind::Meta(
                        meta @ (MetaMessage::Tempo(_) | MetaMessage::TimeSignature(..)),
                    ) => Some((tick, meta)),
                    _ => None,
                }
            })
            .collect();
        assert_eq!(
            metas,
            [
                (0, MetaMessage::Tempo(500_000.into())),
                (0, MetaMessage::TimeSignature(4, 2, 24, 8)),
                (192, MetaMessage::Tempo(750_000.into())),
                (384, MetaMessage::TimeSignature(3, 2, 24, 8)),
                (480, MetaMessage::Tempo(300_000.into())),
            ]
        );
    }
}

#[test]
fn a_render_job_reads_its_chain_paths_and_automation_and_refuses_what_it_does_not_know() {
    let directory = tempfile::tempdir().unwrap();
    let delay = PluginId::new(
        PluginFormat::Clap,
        "com.studio.plughost.test-delay.79000001",
    );
    ChainDefinition::new(vec![SlotDefinition::new(delay.clone())])
        .write(&directory.path().join("chain.json"))
        .unwrap();
    let job = RenderJob::parse(
        r#"{
            // A job written by hand.
            schema: 1,
            chain: "chain.json",
            midi: "song.mid",
            automation: [
                {slot: 0, title: "Gain", value: 0, beat: 2.5},
                {slot: 0, id: 0, value: 1, sample: 0},
                {slot: 0, id: 0, modulation: -0.5, sample: 10},
            ],
            output: "song.wav",
            events: {file: "events.mid", slot: 0},
            tail: "reported",
            max_tail_seconds: 2,
            format: "float32",
            tempo: 90,
        }"#,
        directory.path(),
    )
    .unwrap();
    assert_eq!(job.chain.slots, [SlotDefinition::new(delay.clone())]);
    assert_eq!(job.midi.as_deref(), Some(Path::new("song.mid")));
    assert_eq!(
        job.automation,
        [
            AutomationPoint::new(
                0,
                ParameterAddress::Title("Gain".to_owned()),
                0.0,
                AutomationTime::Beat(2.5)
            ),
            AutomationPoint::new(0, ParameterAddress::Id(0), 1.0, AutomationTime::Sample(0)),
            AutomationPoint::modulation(
                0,
                ParameterAddress::Id(0),
                -0.5,
                AutomationTime::Sample(10)
            ),
        ]
    );
    assert_eq!(job.events, Some(JobEvents::new("events.mid").with_slot(0)));
    assert_eq!(job.render, RenderOptions::new(TailPolicy::Reported, 2.0));
    assert_eq!(
        (job.format, job.tempo, job.audio),
        (Some(WavFormat::Float32), 90.0, None)
    );

    // The chain inline, and defaults for what the job leaves out.
    let inline = RenderJob::parse(
        r#"{schema: 1, output: "out.wav", chain: {schema: 1, slots: [
            {plugin: {format: "clap", class_id: "com.studio.plughost.test-delay.79000001"}},
        ]}}"#,
        Path::new(""),
    )
    .unwrap();
    assert_eq!(
        (
            inline.automation,
            inline.events,
            inline.render,
            inline.tempo
        ),
        (Vec::new(), None, RenderOptions::default(), 120.0)
    );

    let refused = |text: &str| RenderJob::parse(text, directory.path());
    // Nesting deep enough to overflow the stack, were it not bounded.
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(matches!(refused(&deep), Err(JobError::Syntax(_))));
    let chain = r#"chain: "chain.json", output: "out.wav""#;
    assert!(matches!(
        refused(&format!("{{schema: 3, {chain}, mix: true}}")),
        Err(JobError::Schema(3))
    ));
    assert!(matches!(
        refused(r#"{schema: 1, chain: "missing.json", output: "out.wav"}"#),
        Err(JobError::Chain(DefinitionError::Read(_)))
    ));
    for text in [
        format!("{{schema: 1, {chain}, mix: true}}"),
        r#"{schema: 1, chain: "chain.json"}"#.to_owned(),
        format!("{{schema: 1, {chain}, events: {{file: \"e.mid\", slot: 1}}}}"),
        format!("{{schema: 1, {chain}, automation: [{{slot: 1, id: 0, value: 0, sample: 0}}]}}"),
        format!("{{schema: 1, {chain}, automation: [{{slot: 0, id: 0, value: 0}}]}}"),
        format!(
            "{{schema: 1, {chain}, automation: [{{slot: 0, id: 0, value: 0, sample: 0, beat: 0}}]}}"
        ),
        format!("{{schema: 1, {chain}, automation: [{{slot: 0, value: 0, sample: 0}}]}}"),
        format!("{{schema: 1, {chain}, tail: \"forever\"}}"),
        format!("{{schema: 1, {chain}, format: \"int12\"}}"),
        format!("{{schema: 1, {chain}, tempo: NaN}}"),
        format!("{{schema: 1, {chain}, tempo: -1}}"),
        format!("{{schema: 1, {chain}, sample_rate: 0}}"),
        format!("{{schema: 1, {chain}, max_tail_seconds: -1}}"),
        format!("{{schema: 1, {chain}, automation: [{{slot: 0, id: 0, value: 2, sample: 0}}]}}"),
        format!("{{schema: 1, {chain}, automation: [{{slot: 0, id: 0, value: 0, beat: -1}}]}}"),
        format!("{{schema: 1, {chain}, automation: [{{slot: 0, id: 0, sample: 0}}]}}"),
        format!(
            "{{schema: 1, {chain}, automation: [{{slot: 0, id: 0, value: 0, modulation: 0, sample: 0}}]}}"
        ),
        format!(
            "{{schema: 1, {chain}, automation: [{{slot: 0, id: 0, modulation: -2, sample: 0}}]}}"
        ),
    ] {
        assert!(matches!(refused(&text), Err(JobError::Syntax(_))), "{text}");
    }
}

#[test]
fn a_render_job_of_schema_2_reads_input_events_of_every_kind() {
    let directory = tempfile::tempdir().unwrap();
    ChainDefinition::new(vec![SlotDefinition::new(PluginId::new(
        PluginFormat::Clap,
        "com.studio.plughost.test-synth",
    ))])
    .write(&directory.path().join("chain.json"))
    .unwrap();
    let job = RenderJob::parse(
        r#"{
            schema: 2,
            chain: "chain.json",
            output: "out.wav",
            input_events: [
                {beat: 1, kind: "note_on", channel: 1, key: 60, velocity: 0.5, note_id: 7},
                {sample: 10, port: 1, kind: "note_off", key: 60, velocity: 0},
                {sample: 0, kind: "choke", key: 61},
                {sample: 0, kind: "expression", key: 60, expression: "tuning", value: -2},
                {sample: 0, kind: "expression", key: 60, expression: 100001, value: 0.5},
                {sample: 0, kind: "midi", bytes: [0xC2, 5]},
                {sample: 0, kind: "sysex", bytes: [0xF0, 0x7D, 0xF7]},
                {sample: 0, kind: "ump", words: [0x40903C00, 0x80000000]},
                {sample: 0, kind: "note_parameter", id: 3, key: 60, modulation: -0.5},
            ],
        }"#,
        directory.path(),
    )
    .unwrap();
    let sample = AutomationTime::Sample;
    assert_eq!(
        job.input_events,
        [
            InputEvent::new(
                AutomationTime::Beat(1.0),
                EventData::NoteOn(Note::new(1, 60, 0.5).with_id(7))
            ),
            InputEvent::new(sample(10), EventData::NoteOff(Note::new(0, 60, 0.0))).on_port(1),
            InputEvent::new(sample(0), EventData::Choke(Note::new(0, 61, 0.0))),
            InputEvent::new(
                sample(0),
                EventData::Expression(NoteExpression::new(0, 60, ExpressionKind::Tuning, -2.0))
            ),
            InputEvent::new(
                sample(0),
                EventData::Expression(NoteExpression::new(
                    0,
                    60,
                    ExpressionKind::Custom(100_001),
                    0.5
                ))
            ),
            InputEvent::new(sample(0), EventData::Midi([0xC2, 5, 0])),
            InputEvent::sysex(sample(0), [0xF0, 0x7D, 0xF7]),
            InputEvent::new(sample(0), EventData::Ump([0x4090_3C00, 0x8000_0000, 0, 0])),
            InputEvent::new(
                sample(0),
                EventData::NoteParameter(NoteParameter::modulation(3, 0, 60, -0.5))
            ),
        ]
    );
    assert_eq!(
        job.input_events[6].data(),
        EventData::SysEx(&[0xF0, 0x7D, 0xF7])
    );
    assert_eq!(
        InputEvent::new(sample(0), EventData::SysEx(&[0xF0, 0x7D, 0xF7])),
        job.input_events[6]
    );

    let chain = r#"chain: "chain.json", output: "out.wav""#;
    for events in [
        // A job of schema 1 has none.
        "schema: 1, input_events: []",
        "schema: 2, input_events: [{kind: \"note_on\", key: 60, velocity: 1}]",
        "schema: 2, input_events: [{sample: 0, beat: 0, kind: \"choke\", key: 60}]",
        "schema: 2, input_events: [{beat: -1, kind: \"choke\", key: 60}]",
        "schema: 2, input_events: [{sample: 0, kind: \"tap\", key: 60}]",
        "schema: 2, input_events: [{sample: 0, kind: \"choke\", key: 60, velocity: 1}]",
        "schema: 2, input_events: [{sample: 0, kind: \"note_on\", key: 60}]",
        "schema: 2, input_events: [{sample: 0, kind: \"note_on\", key: 128, velocity: 1}]",
        "schema: 2, input_events: [{sample: 0, kind: \"note_on\", key: 60, velocity: 2}]",
        "schema: 2, input_events: [{sample: 0, kind: \"expression\", key: 60, expression: \"wah\", value: 0}]",
        "schema: 2, input_events: [{sample: 0, kind: \"midi\", bytes: [0x90, 60, 1, 2]}]",
        "schema: 2, input_events: [{sample: 0, kind: \"midi\", bytes: [0xF6]}]",
        // A note on without its velocity, and a MIDI 2.0 note on without its second word.
        "schema: 2, input_events: [{sample: 0, kind: \"midi\", bytes: [0x90, 60]}]",
        "schema: 2, input_events: [{sample: 0, kind: \"ump\", words: [0x40903C00]}]",
        "schema: 2, input_events: [{sample: 0, kind: \"sysex\", bytes: [0xF0, 0x80, 0xF7]}]",
        "schema: 2, input_events: [{sample: 0, kind: \"ump\", words: [0, 0, 0, 0, 0]}]",
        "schema: 2, input_events: [{sample: 0, kind: \"ump\", words: [0x00100000]}]",
        "schema: 2, input_events: [{sample: 0, kind: \"note_parameter\", id: 0, key: 60}]",
        "schema: 2, input_events: [{sample: 0, kind: \"note_parameter\", id: 0, key: 60, value: 0, modulation: 0}]",
    ] {
        let text = format!("{{{events}, {chain}}}");
        assert!(
            matches!(
                RenderJob::parse(&text, directory.path()),
                Err(JobError::Syntax(_))
            ),
            "{text}"
        );
    }
}

#[test]
#[ignore = "needs helper, the delay, routing and synth fixtures (.ps1 or .sh build scripts)"]
fn a_render_job_plays_a_midi_effect_into_an_instrument_with_automation_at_beats() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name: &str| directory.path().join(name);
    write_midi(&path("song.mid"), &[conductor(), notes()]);
    let effect = support::fixture(
        PluginFormat::Clap,
        "plughost-test-routing-note-effect",
        "com.studio.plughost.test-routing",
    );
    let plugins = [effect, synth(PluginFormat::Clap), delay(PluginFormat::Clap)];
    ChainDefinition::new(
        plugins
            .iter()
            .map(|plugin| SlotDefinition::new(plugin.id().clone()))
            .collect(),
    )
    .write(&path("chain.json"))
    .unwrap();
    // The delay's gain to 0 at beat 3: tick 288, sample 84 000 by `conductor`'s tempo map, and
    // 72 000 at its first tempo alone, while the second note sounds.
    std::fs::write(
        path("job.json"),
        r#"{
            schema: 1,
            chain: "chain.json",
            midi: "song.mid",
            automation: [{slot: 2, title: "Gain", value: 0, beat: 3}],
            output: "song.wav",
            events: {file: "events.mid", slot: 0},
            sample_rate: 48000,
            tail: "reported",
            max_tail_seconds: 0,
        }"#,
    )
    .unwrap();
    let job = RenderJob::read(&path("job.json")).unwrap();
    let mut chain = job
        .chain
        .open(
            &support::helper(),
            |id| plugins.iter().find(|plugin| plugin.id() == id).cloned(),
            &SpawnOptions::default(),
        )
        .unwrap();
    let rendered = job.render(&mut chain).unwrap();
    assert_eq!(rendered.latency, LATENCY);
    // The effect's events, its slot's, as it plays them into the synth.
    assert_eq!(track_messages(&path("events.mid"), 1), routed());
    let left = &plughost::file::read_wav(&path("song.wav"), 48_000).unwrap()[0];
    assert!(left[..12_000].iter().all(|sample| *sample == 0.0));
    assert!(left[12_000] != 0.0);
    // The delay's gain applies after its delay line, so with its latency removed the change is
    // heard that much earlier.
    assert!(left[80_000..83_000].iter().any(|sample| *sample != 0.0));
    assert!(
        left[84_000 - LATENCY as usize..]
            .iter()
            .all(|sample| *sample == 0.0)
    );
}

#[test]
#[ignore = "needs helper and the modulation fixture (.ps1 or .sh build scripts)"]
fn a_render_job_s_modulations_move_a_clap_plugin_s_output_from_their_samples() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name: &str| directory.path().join(name);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path("in.wav"), spec).unwrap();
    for _ in 0..2 * 8_000 {
        writer.write_sample(1.0f32).unwrap();
    }
    writer.finalize().unwrap();
    let plugin = delay_variant(PluginFormat::Clap, "modulation");
    // The gain's range doubles, from 0 to 2, and the gain is at 1 in it, half its range.
    std::fs::write(
        path("job.json"),
        format!(
            r#"{{
                schema: 1,
                chain: {{schema: 1, slots: [{{
                    plugin: {{format: "clap", class_id: "{}"}},
                    parameters: [{{id: 1, normalized: 1}}, {{id: 0, normalized: 0.5}}],
                }}]}},
                audio: "in.wav",
                automation: [
                    {{slot: 0, id: 0, modulation: -0.25, sample: 3000}},
                    {{slot: 0, id: 0, modulation: 0, sample: 5000}},
                ],
                output: "out.wav",
                tail: "reported",
                max_tail_seconds: 0,
            }}"#,
            plugin.id().class_id().as_str()
        ),
    )
    .unwrap();
    let job = RenderJob::read(&path("job.json")).unwrap();
    let mut chain = job
        .chain
        .open(
            &support::helper(),
            |id| (id == plugin.id()).then(|| plugin.clone()),
            &SpawnOptions::default(),
        )
        .unwrap();
    let rendered = job.render(&mut chain).unwrap();
    // The fixture applies its gain after its delay, which the render takes off its output.
    let latency = rendered.latency as usize;
    let left = &plughost::file::read_wav(&path("out.wav"), 48_000).unwrap()[0];
    assert_eq!(left.len(), 8_000);
    for (frame, &sample) in left.iter().enumerate() {
        let expected = if (3000 - latency..5000 - latency).contains(&frame) {
            0.5
        } else {
            1.0
        };
        assert_eq!(sample, expected, "sample {frame}");
    }
}

#[test]
#[ignore = "needs helper, the routing and synth fixtures (.ps1 or .sh build scripts)"]
fn a_midi_render_ends_the_notes_a_midi_effect_s_events_still_hold() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let events = directory.path().join("events.mid");
    // Key 57 from tick 48, never released, in a song of one beat: 24 000 samples.
    write_midi(
        &input,
        &[
            vec![(0, tempo(500_000)), (0, end())],
            vec![(48, vec![0x90, 57, 100]), (48, end())],
        ],
    );
    // The MIDI effect plays the synth; its slot's events are written.
    let mut chain = spawn(&[
        support::fixture(
            PluginFormat::Clap,
            "plughost-test-routing-note-effect",
            "com.studio.plughost.test-routing",
        ),
        synth(PluginFormat::Clap),
    ]);
    let effect_output = event_port(&mut chain, 0, AudioDirection::Output);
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
            SlotAudioConfig::new(
                Vec::new(),
                vec![AudioBusConfig::new(0, Layout::Stereo, true)],
            )
            .with_events(SlotEventConfig::new(
                vec![EventInputRoute::new(
                    event_port(&mut chain, 1, AudioDirection::Input),
                    EventSource::Previous {
                        port: effect_output,
                    },
                )],
                Vec::new(),
            )),
        ],
    )
    .with_event_inputs(1)
    .with_event_output_slots(vec![0]);
    chain.prepare_audio(&config).unwrap();
    let mut options = MidiOptions::default();
    options.render = RenderOptions::new(TailPolicy::Reported, 0.0);
    render_midi_with_events(
        &mut chain,
        &input,
        &directory.path().join("song.wav"),
        &events,
        OutputEvents::Slot(0),
        &options,
    )
    .unwrap();
    let messages = track_messages(&events, 1);
    assert_eq!(
        messages,
        [
            (
                48,
                MidiMessage::NoteOn {
                    key: 69.into(),
                    vel: 100.into()
                }
            ),
            (
                48,
                MidiMessage::Controller {
                    controller: 20.into(),
                    value: 57.into()
                }
            ),
            (
                96,
                MidiMessage::NoteOff {
                    key: 69.into(),
                    vel: 0.into()
                }
            )
        ]
    );
}

#[test]
#[ignore = "needs helper and the routing fixture (.ps1 or .sh build scripts)"]
fn a_midi_render_ends_the_notes_its_output_events_still_hold_at_its_end() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let events = directory.path().join("events.mid");
    // Key 57 from tick 48, never released, in a song of one beat: 24 000 samples.
    write_midi(
        &input,
        &[
            vec![(0, tempo(500_000)), (0, end())],
            vec![(48, vec![0x90, 57, 100]), (48, end())],
        ],
    );
    let mut options = MidiOptions::default();
    options.render = RenderOptions::new(TailPolicy::Reported, 0.0);
    let mut chain = spawn(&[routing(PluginFormat::Clap)]);
    let mut config = chain
        .main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])
        .unwrap();
    config.slots[0].events.inputs = vec![EventInputRoute::new(
        event_port(&mut chain, 0, AudioDirection::Input),
        EventSource::External { port: 0 },
    )];
    chain.prepare_audio(&config).unwrap();
    render_midi_with_events(
        &mut chain,
        &input,
        &directory.path().join("song.wav"),
        &events,
        OutputEvents::Chain,
        &options,
    )
    .unwrap();
    let messages = track_messages(&events, 1);
    assert_eq!(
        messages[..2],
        [
            (
                48,
                MidiMessage::NoteOn {
                    key: 69.into(),
                    vel: 100.into()
                }
            ),
            (
                48,
                MidiMessage::Controller {
                    controller: 20.into(),
                    value: 57.into()
                }
            )
        ]
    );
    let [(tick, MidiMessage::NoteOff { key, .. })] = messages[2..] else {
        panic!("{messages:?}");
    };
    // Without latency or tail, the render's last call processes nothing, and the release falls
    // at its start: the end of the song.
    assert_eq!((key, tick), (69.into(), 96));
}
