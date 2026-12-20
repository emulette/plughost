use std::path::Path;

use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};

use super::*;
use crate::file::OutputEvents;
use crate::{
    BlockContext, EventData, ParameterChange, RenderOptions, RenderStatus, Tail, TailPolicy,
    TimeSignature, Transport,
};

/// A mono effect that adds an impulse of each note on's velocity to its input times a gain,
/// parameter 0 of slot 0, after its latency, and outputs each event it receives at the sample it
/// received it, then the events of `sends` at their samples. It keeps each block's transport at its
/// sample and each note on's sample.
struct Mixer {
    latency: u32,
    sends: Vec<(u64, EventData<'static>)>,
    gain: f32,
    line: Vec<f32>,
    processed: u64,
    transports: Vec<(u64, Transport)>,
    notes: Vec<u64>,
}

impl Mixer {
    fn new(latency: u32) -> Mixer {
        Mixer {
            latency,
            sends: Vec::new(),
            gain: 1.0,
            line: Vec::new(),
            processed: 0,
            transports: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// The transport of the block that starts at `sample`.
    fn transport_at(&self, sample: u64) -> Transport {
        self.transports
            .iter()
            .find(|(start, _)| *start == sample)
            .unwrap_or_else(|| panic!("no block starts at {sample}"))
            .1
    }
}

impl Process<f32> for Mixer {
    type Error = Error;
    fn sample_rate(&self) -> f64 {
        48_000.0
    }
    fn max_block_size(&self) -> usize {
        512
    }
    fn input_channels(&self) -> usize {
        1
    }
    fn output_channels(&self) -> usize {
        1
    }
    fn latency(&self) -> Result<u32, Error> {
        Ok(self.latency)
    }
    fn tail(&self) -> Result<Tail, Error> {
        Ok(Tail::Samples(0))
    }
    fn validate_automation(&mut self, automation: &[AutomationEvent]) -> Result<(), Error> {
        match automation
            .iter()
            .find(|point| point.slot != 0 || point.change.id != 0)
        {
            Some(point) => Err(Error::Input {
                slot: Some(point.slot),
                error: InputError::Slot,
            }),
            None => Ok(()),
        }
    }
    fn process(
        &mut self,
        context: &BlockContext,
        input: &[&[f32]],
        output: &mut [&mut [f32]],
        automation: &[AutomationEvent],
        events: &Events,
        produced: &mut Events,
    ) -> Result<(), Error> {
        if let Some(transport) = context.transport {
            self.transports.push((self.processed, transport));
        }
        let latency = self.latency as usize;
        self.line.resize(latency + context.frames, 0.0);
        let mut points = automation.iter().peekable();
        for (frame, sample) in input[0].iter().enumerate() {
            while let Some(point) = points.next_if(|point| point.change.offset == frame) {
                self.gain = point.change.value as f32;
            }
            self.line[latency + frame] = sample * self.gain;
        }
        produced.clear();
        for event in events {
            if let EventData::Midi(bytes) = event.data
                && bytes[0] & 0xF0 == 0x90
            {
                self.line[latency + event.offset] += f32::from(bytes[2]) / 128.0;
                self.notes.push(self.processed + event.offset as u64);
            }
            produced.push(event).unwrap();
        }
        let end = self.processed + context.frames as u64;
        for (sample, data) in &self.sends {
            if (self.processed..end).contains(sample) {
                let offset = (sample - self.processed) as usize;
                produced.push(Event::new(offset, *data)).unwrap();
            }
        }
        output[0].copy_from_slice(&self.line[..context.frames]);
        self.line.drain(..context.frames);
        self.processed += context.frames as u64;
        Ok(())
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
/// of `tracks`' (delta, bytes) events; the end of each track is the last event given.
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

fn end() -> Vec<u8> {
    vec![0xFF, 0x2F, 0x00]
}

/// Writes `frames` of `value` as a mono 48 kHz WAV file of 32-bit floats to `path`.
fn write_audio(path: &Path, frames: usize, value: f32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for _ in 0..frames {
        writer.write_sample(value).unwrap();
    }
    writer.finalize().unwrap();
}

fn read_audio(path: &Path) -> Vec<f32> {
    hound::WavReader::open(path)
        .unwrap()
        .samples::<f32>()
        .map(Result::unwrap)
        .collect()
}

/// Tempo and time signature events at their ticks.
type Metas = Vec<(u64, MetaMessage<'static>)>;

/// The tempo and time signature events of the first track of the Standard MIDI File at `path`,
/// and the keys of the note ons of its second, at their ticks, after checking its division.
fn read_events(path: &Path, division: u16) -> (Metas, Vec<(u64, u8)>) {
    let bytes = std::fs::read(path).unwrap();
    let smf = Smf::parse(&bytes).unwrap();
    assert_eq!(smf.header.timing, Timing::Metrical(division.into()));
    let timed = |track: usize| {
        let mut tick = 0;
        smf.tracks[track]
            .iter()
            .map(move |event| {
                tick += u64::from(event.delta.as_int());
                (tick, event.kind)
            })
            .collect::<Vec<_>>()
    };
    let metas = timed(0)
        .into_iter()
        .filter_map(|(tick, kind)| match kind {
            TrackEventKind::Meta(MetaMessage::Tempo(tempo)) => {
                Some((tick, MetaMessage::Tempo(tempo)))
            }
            TrackEventKind::Meta(MetaMessage::TimeSignature(a, b, c, d)) => {
                Some((tick, MetaMessage::TimeSignature(a, b, c, d)))
            }
            _ => None,
        })
        .collect();
    let notes = timed(1)
        .into_iter()
        .filter_map(|(tick, kind)| match kind {
            TrackEventKind::Midi {
                message: MidiMessage::NoteOn { key, .. },
                ..
            } => Some((tick, key.as_int())),
            _ => None,
        })
        .collect();
    (metas, notes)
}

fn point(offset: usize, value: f64) -> AutomationEvent {
    AutomationEvent::new(0, ParameterChange::new(0, offset, value))
}

fn options() -> FileOptions {
    FileOptions {
        render: RenderOptions::new(TailPolicy::Reported, 0.0),
        ..FileOptions::default()
    }
}

/// The output events of `render`'s processor, one port of them.
fn events_file(path: &Path) -> EventFile<'_> {
    EventFile {
        path,
        source: OutputEvents::Chain,
        chosen: &[],
        ports: 1,
    }
}

#[test]
fn audio_a_song_and_automation_play_together_at_their_samples() {
    let directory = tempfile::tempdir().unwrap();
    let audio = directory.path().join("in.wav");
    let midi = directory.path().join("song.mid");
    let output = directory.path().join("out.wav");
    let events = directory.path().join("events.mid");
    write_audio(&audio, 20_000, 0.5);
    // At 120 a minute a tick is 250 samples, and at 240 from tick 48, sample 12_000, 125. The
    // song ends at tick 120, sample 21_000, after the audio.
    write_midi(
        &midi,
        &[
            vec![
                (0, tempo(500_000)),
                (48, tempo(250_000)),
                (0, vec![0xFF, 0x58, 0x04, 3, 2, 24, 8]),
                (0, end()),
            ],
            vec![
                (8, vec![0x90, 60, 64]),
                (32, vec![0x90, 62, 32]),
                (56, vec![0x90, 64, 96]),
                (24, end()),
            ],
        ],
    );
    let automation = [point(5000, 0.25), point(15_000, 0.75)];
    let inputs = FileInputs {
        audio: Some(&audio),
        midi: Some(&midi),
        automation: &automation,
        events: &[],
    };
    let mut mixer = Mixer::new(100);
    let mut options = options();
    options.format = Some(WavFormat::Float32);
    let rendered = render(
        &mut mixer,
        &inputs,
        &output,
        Some(&events_file(&events)),
        &options,
        None,
    )
    .unwrap();

    assert_eq!(
        rendered,
        WavRendered {
            frames: 21_000,
            tail: 0,
            sample_rate: 48_000,
            format: WavFormat::Float32,
            latency: 100,
            chain_rate: 48_000,
            status: RenderStatus::Complete,
            early_events: 0,
            events_left_out: 0,
        }
    );
    let notes: [(u64, u8); 3] = [(2000, 64), (10_000, 32), (18_000, 96)];
    assert_eq!(mixer.notes, notes.map(|(sample, _)| sample));
    let expected: Vec<f32> = (0..21_000)
        .map(|sample| {
            let gain = match sample {
                ..5000 => 1.0,
                5000..15_000 => 0.25,
                _ => 0.75,
            };
            let audio = if sample < 20_000 { 0.5 * gain } else { 0.0 };
            let note = notes
                .iter()
                .find(|(at, _)| *at == sample)
                .map_or(0.0, |(_, velocity)| f32::from(*velocity) / 128.0);
            if note == 0.0 { audio } else { audio + note }
        })
        .collect();
    assert_eq!(read_audio(&output), expected);
    let transport = mixer.transport_at(12_000);
    assert_eq!(transport.tempo, Some(240.0));
    assert_eq!(transport.time_signature, Some(TimeSignature::new(3, 4)));
    assert_eq!(transport.beat_position, Some(0.5));

    // The events stand beside the output audio the mixer produced with them, 100 samples before
    // the samples it produced them at, its input's, by the song's tempo map: the last one at
    // tick 95.2.
    let (metas, notes) = read_events(&events, 96);
    assert_eq!(
        metas,
        [
            (0, MetaMessage::Tempo(500_000.into())),
            (48, MetaMessage::Tempo(250_000.into())),
            (48, MetaMessage::TimeSignature(3, 2, 24, 8)),
        ]
    );
    assert_eq!(notes, [(8, 60), (40, 62), (95, 64)]);
}

#[test]
fn without_a_tempo_map_the_render_runs_at_the_options_tempo() {
    let directory = tempfile::tempdir().unwrap();
    let audio = directory.path().join("in.wav");
    let midi = directory.path().join("song.mid");
    let output = directory.path().join("out.wav");
    let events = directory.path().join("events.mid");
    let mut options = options();
    // 600_000 microseconds a quarter note: 300 samples a tick of 96 a quarter note.
    options.tempo = 100.0;

    // A song that sets no tempo, over silence.
    write_midi(&midi, &[vec![(10, vec![0x90, 60, 64]), (10, end())]]);
    let inputs = FileInputs {
        midi: Some(&midi),
        ..FileInputs::default()
    };
    let mut mixer = Mixer::new(0);
    let rendered = render(
        &mut mixer,
        &inputs,
        &output,
        Some(&events_file(&events)),
        &options,
        None,
    )
    .unwrap();
    assert_eq!(rendered.frames, 6000);
    assert_eq!(mixer.notes, [3000]);
    assert_eq!(mixer.transport_at(0).tempo, Some(100.0));
    let (metas, notes) = read_events(&events, 96);
    assert_eq!(metas, [(0, MetaMessage::Tempo(600_000.into()))]);
    assert_eq!(notes, [(10, 60)]);

    // Audio without a song: the transport plays at the tempo in 4/4, and events are written at
    // 960 ticks a quarter note.
    write_audio(&audio, 30_000, 0.5);
    let inputs = FileInputs {
        audio: Some(&audio),
        ..FileInputs::default()
    };
    let mut mixer = Mixer::new(0);
    let rendered = render(
        &mut mixer,
        &inputs,
        &output,
        Some(&events_file(&events)),
        &options,
        None,
    )
    .unwrap();
    assert_eq!(rendered.frames, 30_000);
    let mut first = Transport::new(0, true);
    first.beat_position = Some(0.0);
    first.bar_position = Some(crate::BarPosition::new(0.0, 0));
    first.tempo = Some(100.0);
    first.time_signature = Some(TimeSignature::new(4, 4));
    assert_eq!(mixer.transport_at(0), first);
    // A quarter note is 28_800 samples.
    let later = mixer.transport_at(28_672);
    assert!((later.beat_position.unwrap() - 28_672.0 / 28_800.0).abs() < 1e-9);
    assert_eq!(later.tempo, Some(100.0));
    let (metas, notes) = read_events(&events, 960);
    assert_eq!(metas, [(0, MetaMessage::Tempo(600_000.into()))]);
    assert!(notes.is_empty());
}

#[test]
fn input_events_play_with_the_song_after_its_messages_and_carry_the_render_past_it() {
    let directory = tempfile::tempdir().unwrap();
    let midi = directory.path().join("song.mid");
    let output = directory.path().join("out.wav");
    let events = directory.path().join("events.mid");
    // At 120 quarter notes a minute, 250 samples a tick: a note on at sample 2500, and the song's
    // end at 5000.
    write_midi(&midi, &[vec![(10, vec![0x90, 60, 64]), (10, end())]]);
    let played = [
        Event::note_on(2500, 0, 61, 100),
        Event::note_on(9000, 0, 62, 100),
    ];
    let inputs = FileInputs {
        midi: Some(&midi),
        events: &played,
        ..FileInputs::default()
    };
    let mut mixer = Mixer::new(0);
    let rendered = render(
        &mut mixer,
        &inputs,
        &output,
        Some(&events_file(&events)),
        &options(),
        None,
    )
    .unwrap();
    assert_eq!(rendered.frames, 9001);
    assert_eq!(mixer.notes, [2500, 2500, 9000]);
    let (_, notes) = read_events(&events, 96);
    assert_eq!(notes, [(10, 60), (10, 61), (36, 62)]);
    assert_eq!(rendered.events_left_out, 0);

    // The events file holds what of the output has a MIDI 1.0 form: a packet of group 0 as its
    // MIDI 1.0 messages, four controller changes for a registered controller. The others are
    // counted.
    let output_events = [
        Event::new(100, EventData::Ump([0x4091_3E00, 0x8000_0000, 0, 0])),
        Event::new(150, EventData::Ump([0x4021_0000, 0x8000_0000, 0, 0])),
        // A controller change on group 3.
        Event::new(200, EventData::Ump([0x43B1_0700, 0x8000_0000, 0, 0])),
        Event::new(
            300,
            EventData::Expression(crate::NoteExpression::new(
                0,
                60,
                crate::ExpressionKind::Brightness,
                0.5,
            )),
        ),
    ];
    let inputs = FileInputs {
        events: &output_events,
        ..FileInputs::default()
    };
    // The processor also sends active sensing, which a file does not hold.
    let mut mixer = Mixer::new(0);
    mixer.sends = vec![(300, EventData::Ump([0x10FE_0000, 0, 0, 0]))];
    let rendered = render(
        &mut mixer,
        &inputs,
        &output,
        Some(&events_file(&events)),
        &options(),
        None,
    )
    .unwrap();
    assert_eq!(rendered.events_left_out, 3);
    let (_, notes) = read_events(&events, 960);
    assert_eq!(notes.iter().map(|(_, key)| *key).collect::<Vec<_>>(), [62]);

    let unordered = [played[1], played[0]];
    let inputs = FileInputs {
        events: &unordered,
        ..FileInputs::default()
    };
    let mut mixer = Mixer::new(0);
    match render(&mut mixer, &inputs, &output, None, &options(), None) {
        Err(FileError::Render(Error::Input {
            slot: None,
            error: InputError::Events,
        })) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(mixer.processed, 0);

    // An input event on a port the processor does not have fails before anything renders.
    let on_port = [Event::note_on(0, 0, 60, 100).on_port(1)];
    let inputs = FileInputs {
        events: &on_port,
        ..FileInputs::default()
    };
    let mut mixer = Mixer::new(0);
    match render(&mut mixer, &inputs, &output, None, &options(), Some(1)) {
        Err(FileError::Render(Error::Input {
            slot: None,
            error: InputError::EventPort { port: 1 },
        })) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(mixer.processed, 0);

    // An event at the last sample there is makes a render too long to write.
    let last = [Event::note_on(usize::MAX, 0, 60, 100)];
    let inputs = FileInputs {
        events: &last,
        ..FileInputs::default()
    };
    match render(&mut Mixer::new(0), &inputs, &output, None, &options(), None) {
        Err(FileError::Midi(error)) => assert!(matches!(
            *error.downcast::<MidiProblem>().unwrap(),
            MidiProblem::WavLength
        )),
        other => panic!("{other:?}"),
    }
}

#[test]
fn automation_tempos_and_lengths_a_render_cannot_play_are_refused_before_it_starts() {
    let directory = tempfile::tempdir().unwrap();
    let audio = directory.path().join("in.wav");
    let long = directory.path().join("long.wav");
    let midi = directory.path().join("song.mid");
    let output = directory.path().join("out.wav");
    write_audio(&audio, 1000, 0.5);
    let refused_with = |audio: &Path,
                        midi: Option<&Path>,
                        automation: &[AutomationEvent],
                        options: &FileOptions| {
        let inputs = FileInputs {
            audio: Some(audio),
            midi,
            automation,
            events: &[],
        };
        let mut mixer = Mixer::new(0);
        let result = render(&mut mixer, &inputs, &output, None, options, None);
        assert_eq!(mixer.processed, 0);
        assert!(!output.exists());
        match result {
            Err(error) => error,
            Ok(rendered) => panic!("rendered {rendered:?}"),
        }
    };
    let refused = |automation: &[AutomationEvent], options: &FileOptions| {
        refused_with(&audio, None, automation, options)
    };

    for automation in [
        vec![point(500, 0.5), point(400, 0.5)],
        vec![point(500, 0.5), point(1000, 0.5)],
    ] {
        match refused(&automation, &options()) {
            FileError::Render(Error::Input {
                slot: None,
                error: InputError::Automation,
            }) => {}
            other => panic!("{automation:?}: {other:?}"),
        }
    }
    let elsewhere = [AutomationEvent::new(1, ParameterChange::new(0, 0, 0.5))];
    match refused(&elsewhere, &options()) {
        FileError::Render(Error::Input {
            slot: Some(1),
            error: InputError::Slot,
        }) => {}
        other => panic!("{other:?}"),
    }
    for tempo in [0.0, -1.0, f64::NAN, f64::INFINITY, 3.5, 1e9] {
        let mut options = options();
        options.tempo = tempo;
        match refused(&[], &options) {
            FileError::Tempo(refused) if refused.to_bits() == tempo.to_bits() => {}
            other => panic!("{tempo}: {other:?}"),
        }
    }
    // Bars of an 8192th of a quarter note, a quarter note a microsecond: 2^31 bars in 262_144
    // microseconds, 12_583 samples, which audio longer than the song reaches.
    write_midi(
        &midi,
        &[vec![
            (0, tempo(1)),
            (0, vec![0xFF, 0x58, 0x04, 1, 15, 24, 8]),
            (0, end()),
        ]],
    );
    write_audio(&long, 13_000, 0.5);
    match refused_with(&long, Some(&midi), &[], &options()) {
        FileError::Render(Error::Input {
            slot: None,
            error: InputError::Transport,
        }) => {}
        other => panic!("{other:?}"),
    }
}
