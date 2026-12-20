use super::*;
use crate::file::errors::EventsOverOutput;
use crate::{
    BlockContext, Event, EventData, Events, RenderOptions, RenderStatus, Tail, TailPolicy,
};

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

/// A Standard MIDI File of `format` with `division` and the track chunks of `tracks`, each its
/// events as (delta, bytes) pairs; the end of each track is the last event given.
fn smf(format: u16, division: u16, tracks: &[Vec<(u32, Vec<u8>)>]) -> Vec<u8> {
    let mut file = b"MThd".to_vec();
    file.extend_from_slice(&6u32.to_be_bytes());
    file.extend_from_slice(&format.to_be_bytes());
    file.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
    file.extend_from_slice(&division.to_be_bytes());
    for track in tracks {
        let mut chunk = Vec::new();
        for (delta, bytes) in track {
            chunk.extend(varlen(*delta));
            chunk.extend_from_slice(bytes);
        }
        file.extend_from_slice(b"MTrk");
        file.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        file.extend(chunk);
    }
    file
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

/// 480 ticks a quarter note: 3/4 at 120, 150 a minute from bar 1, and 7/8 from the middle of it.
/// Notes on two channels in a second track, with running status and a note on of velocity 0, and
/// a third track with system exclusive messages, whole, divided and with a status byte inside, a
/// text event, and an end after its last note.
fn song() -> Vec<u8> {
    smf(
        1,
        480,
        &[
            vec![
                (0, tempo(500_000)),
                (0, meter(3, 2)),
                (1440, tempo(400_000)),
                (960, meter(7, 3)),
                (0, end()),
            ],
            vec![
                (0, vec![0x90, 60, 100]),
                (960, vec![60, 0]),
                (540, vec![0x93, 64, 90]),
                (0, vec![0xE3, 0x00, 0x40]),
                (0, end()),
            ],
            vec![
                (2400, vec![0xC1, 5]),
                (0, vec![0xF0, 0x03, 0x7E, 0x09, 0xF7]),
                (100, vec![0xF0, 0x02, 0x7E, 0x09]),
                (0, vec![0xF0, 0x03, 0x41, 0x90, 0xF7]),
                (0, vec![0xFF, 0x01, 0x02, b'h', b'i']),
                (1500, end()),
            ],
        ],
    )
}

/// The transport `Song` gives at `sample`.
fn snapshot(
    sample: i64,
    quarters: f64,
    bar: (f64, i32),
    tempo: f64,
    meter: (u16, u16),
) -> Transport {
    let mut transport = Transport::new(sample, true);
    transport.beat_position = Some(quarters);
    transport.bar_position = Some(BarPosition::new(bar.0, bar.1));
    transport.tempo = Some(tempo);
    transport.time_signature = Some(TimeSignature::new(meter.0, meter.1));
    transport
}

#[test]
fn a_song_puts_every_track_s_messages_at_the_samples_of_its_tempo_map() {
    // At 48 kHz a tick is 50 samples at 120 a minute and 40 at 150.
    let song = Song::read(&song(), 48_000, DEFAULT_TEMPO).unwrap();
    assert_eq!(
        song.events,
        vec![
            (0, Message::Midi([0x90, 60, 100])),
            (48_000, Message::Midi([0x90, 60, 0])),
            (74_400, Message::Midi([0x93, 64, 90])),
            (74_400, Message::Midi([0xE3, 0x00, 0x40])),
            (110_400, Message::Midi([0xC1, 5, 0])),
            (110_400, Message::SysEx(vec![0xF0, 0x7E, 0x09, 0xF7])),
        ]
    );
    assert_eq!(song.tracks, [1, 1, 1, 1, 2, 2]);
    // The third track ends at tick 4000, after its last note.
    assert_eq!(song.frames, 174_400);
    assert_eq!(
        song.transport,
        vec![
            (0, snapshot(0, 0.0, (0.0, 0), 120.0, (3, 4))),
            (72_000, snapshot(72_000, 3.0, (3.0, 1), 150.0, (3, 4))),
            (110_400, snapshot(110_400, 5.0, (5.0, 2), 150.0, (7, 8))),
        ]
    );
}

#[test]
fn ticks_round_to_the_nearest_sample_without_drift() {
    // At 44.1 kHz and 120 a minute a tick of 480 a quarter note is 45.9375 samples.
    let mut track: Vec<(u32, Vec<u8>)> = (0..4800).map(|_| (1, vec![0xB0, 1, 0])).collect();
    track.push((0, end()));
    let song = Song::read(&smf(0, 480, &[track]), 44_100, DEFAULT_TEMPO).unwrap();
    let samples: Vec<u64> = song.events.iter().map(|(sample, _)| *sample).collect();
    assert_eq!(samples[..3], [46, 92, 138]);
    // Tick 8 is 367.5 samples.
    assert_eq!(samples[7], 368);
    assert_eq!(samples[4799], 220_500);
    assert_eq!(song.frames, 220_501);
}

#[test]
fn a_time_signature_on_a_bar_line_continues_the_count_and_the_last_tempo_at_a_tick_wins() {
    let file = smf(
        1,
        96,
        &[
            vec![
                (0, tempo(1_000_000)),
                (384, meter(2, 2)),
                (192, meter(6, 3)),
                (0, end()),
            ],
            vec![(0, tempo(600_000)), (0, end())],
        ],
    );
    let song = Song::read(&file, 1000, DEFAULT_TEMPO).unwrap();
    assert_eq!(
        song.transport,
        vec![
            (0, snapshot(0, 0.0, (0.0, 0), 100.0, (4, 4))),
            (2400, snapshot(2400, 4.0, (4.0, 1), 100.0, (2, 4))),
            (3600, snapshot(3600, 6.0, (6.0, 2), 100.0, (6, 8))),
        ]
    );
}

#[test]
fn smpte_ticks_are_lengths_of_frames() {
    // 25 frames of 40 ticks a second, and 29.97 of 100.
    let track = vec![(1000, vec![0x90, 60, 1]), (0, end())];
    let song = Song::read(
        &smf(0, 0xE728, std::slice::from_ref(&track)),
        44_100,
        DEFAULT_TEMPO,
    )
    .unwrap();
    assert_eq!(song.events[0].0, 44_100);
    let song = Song::read(&smf(0, 0xE364, &[track]), 48_000, DEFAULT_TEMPO).unwrap();
    // 1000 ticks of 1001 / 3_000_000 seconds.
    assert_eq!(song.events[0].0, 16_016);
    assert_eq!(song.transport[0].1.beat_position, Some(0.0));
}

#[test]
fn smpte_quarter_notes_follow_the_tempo() {
    // 1000 ticks a second: 2 quarter notes in the first at 120 a minute, 1 in the next at 60.
    let track = vec![(1000, tempo(1_000_000)), (1000, meter(3, 2)), (0, end())];
    let song = Song::read(&smf(0, 0xE728, &[track]), 1000, DEFAULT_TEMPO).unwrap();
    let quarters: Vec<Option<f64>> = song
        .transport
        .iter()
        .map(|(_, transport)| transport.beat_position)
        .collect();
    assert_eq!(quarters, [Some(0.0), Some(2.0), Some(3.0)]);
}

/// The problem a [`FileError::Midi`] carries.
fn problem(error: Box<dyn std::error::Error + Send + Sync>) -> MidiProblem {
    *error
        .downcast::<MidiProblem>()
        .unwrap_or_else(|error| panic!("not a MIDI problem: {error:?}"))
}

#[test]
fn a_file_that_holds_no_one_song_is_refused() {
    let track = vec![(0, end())];
    let refused = |file: Vec<u8>| match Song::read(&file, 48_000, DEFAULT_TEMPO) {
        Err(FileError::Midi(error)) => problem(error),
        other => panic!("read {other:?}"),
    };
    assert!(matches!(
        refused(smf(2, 96, std::slice::from_ref(&track))),
        MidiProblem::Sequential
    ));
    assert!(matches!(
        refused(smf(0, 0, std::slice::from_ref(&track))),
        MidiProblem::Division
    ));
    assert!(matches!(
        refused(smf(0, 96, &[vec![(0, tempo(0)), (0, end())]])),
        MidiProblem::Tempo
    ));
    assert!(matches!(
        refused(smf(0, 96, &[vec![(0, meter(4, 16)), (0, end())]])),
        MidiProblem::Meter {
            numerator: 4,
            power: 16
        }
    ));
    assert!(matches!(
        Song::read(b"RIFF", 48_000, DEFAULT_TEMPO),
        Err(FileError::Midi(_))
    ));
}

#[test]
fn a_track_damaged_partway_plays_up_to_the_damage_and_escapes_are_left_out() {
    let damaged = vec![
        (0, vec![0x90, 60, 1]),
        // An escape that carries a whole system exclusive message.
        (10, vec![0xF7, 0x04, 0xF0, 0x7E, 0x09, 0xF7]),
        (10, vec![0x90, 62, 1]),
        // A note on cut off by the end of the chunk.
        (10, vec![0x90, 64]),
    ];
    let whole = vec![(40, vec![0x91, 67, 1]), (0, end())];
    // At one tick a quarter note, a tick is half a second.
    let song = Song::read(&smf(1, 1, &[damaged, whole]), 1000, DEFAULT_TEMPO).unwrap();
    assert_eq!(
        song.events,
        vec![
            (0, Message::Midi([0x90, 60, 1])),
            (10_000, Message::Midi([0x90, 62, 1])),
            (20_000, Message::Midi([0x91, 67, 1])),
        ]
    );
}

#[test]
fn a_song_without_length_renders_its_tail() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    std::fs::write(&input, smf(1, 96, &[vec![(0, end())], vec![(0, end())]])).unwrap();
    let mut instrument = impulses();
    let options = MidiOptions {
        render: RenderOptions::new(TailPolicy::Reported, 1.0),
        ..MidiOptions::default()
    };
    let rendered = render(&mut instrument, &input, &output, None, &options, None).unwrap();

    assert_eq!(rendered.frames, 1000);
    assert_eq!(hound::WavReader::open(&output).unwrap().duration(), 1000);
    let first = instrument.transports.first().unwrap();
    assert_eq!(first.sample_position, 0);
    assert_eq!(first.tempo, Some(120.0));
}

/// `smf` wrapped in an RMID file's data chunk.
fn rmid(smf: &[u8]) -> Vec<u8> {
    let padded = smf.len() + smf.len() % 2;
    let mut file = b"RIFF".to_vec();
    file.extend_from_slice(&(12 + padded as u32).to_le_bytes());
    file.extend_from_slice(b"RMIDdata");
    file.extend_from_slice(&(smf.len() as u32).to_le_bytes());
    file.extend_from_slice(smf);
    file.resize(8 + 12 + padded, 0);
    file
}

#[test]
fn a_division_of_minus_128_frames_a_second_is_refused() {
    let file = smf(0, 0x8001, &[vec![(0, end())]]);
    for file in [rmid(&file), file] {
        match Song::read(&file, 48_000, DEFAULT_TEMPO) {
            Err(FileError::Midi(error)) => {
                assert!(matches!(problem(error), MidiProblem::FrameRate));
            }
            other => panic!("read {other:?}"),
        }
    }
    // The same song at 25 frames a second, wrapped, plays.
    let file = rmid(&smf(
        0,
        0xE701,
        &[vec![(25, vec![0x90, 60, 1]), (0, end())]],
    ));
    assert_eq!(
        Song::read(&file, 1000, DEFAULT_TEMPO).unwrap().events[0].0,
        1000
    );
}

#[test]
fn a_song_past_the_quarter_notes_or_bars_a_transport_counts_is_refused() {
    let refused = |file: Vec<u8>| match Song::read(&file, 1000, DEFAULT_TEMPO) {
        Err(FileError::Midi(error)) => problem(error),
        other => panic!("read {other:?}"),
    };
    // One tick a quarter note: 2^32 quarter notes of a microsecond, past any change.
    let mut track = vec![(0, tempo(1))];
    track.extend((0..16).map(|_| (0x1000_0000 - 1, vec![0xB0, 1, 0])));
    track.push((16, end()));
    assert!(matches!(refused(smf(0, 1, &[track])), MidiProblem::Length));
    // Bars of an 8192th of a quarter note: 2^31 of them in 262_144 quarter notes.
    let track = vec![(0, meter(1, 15)), (262_144, end())];
    assert!(matches!(refused(smf(0, 1, &[track])), MidiProblem::Length));
}

fn impulses() -> Impulses {
    Impulses {
        latency: 100,
        tail: 1000,
        line: Vec::new(),
        processed: 0,
        transports: Vec::new(),
        notes: Vec::new(),
    }
}

/// An instrument without audio inputs that sounds each note on as an impulse of its velocity,
/// after its latency, and keeps each block's transport and each note on's sample.
struct Impulses {
    latency: u32,
    tail: u32,
    line: Vec<f32>,
    processed: u64,
    transports: Vec<Transport>,
    notes: Vec<u64>,
}

impl Process<f32> for Impulses {
    type Error = Error;
    fn sample_rate(&self) -> f64 {
        48_000.0
    }
    fn max_block_size(&self) -> usize {
        512
    }
    fn input_channels(&self) -> usize {
        0
    }
    fn output_channels(&self) -> usize {
        1
    }
    fn latency(&self) -> Result<u32, Error> {
        Ok(self.latency)
    }
    fn tail(&self) -> Result<Tail, Error> {
        Ok(Tail::Samples(self.tail))
    }
    fn process(
        &mut self,
        context: &BlockContext,
        _input: &[&[f32]],
        output: &mut [&mut [f32]],
        _automation: &[crate::AutomationEvent],
        events: &Events,
        _produced: &mut Events,
    ) -> Result<(), Error> {
        self.transports.extend(context.transport);
        self.line
            .resize(self.latency as usize + context.frames, 0.0);
        for event in events {
            if let EventData::Midi([status, _, velocity]) = event.data
                && status & 0xF0 == 0x90
            {
                self.line[self.latency as usize + event.offset] = f32::from(velocity) / 128.0;
                self.notes.push(self.processed + event.offset as u64);
            }
        }
        output[0].copy_from_slice(&self.line[..context.frames]);
        self.line.drain(..context.frames);
        self.processed += context.frames as u64;
        Ok(())
    }
}

#[test]
fn a_render_sounds_each_note_at_its_sample_with_the_transport_of_its_tempo_map() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    std::fs::write(&input, song()).unwrap();
    let mut instrument = impulses();
    let options = MidiOptions {
        format: super::super::WavFormat::Float32,
        render: RenderOptions::new(TailPolicy::Reported, 1.0),
        ..MidiOptions::default()
    };
    let rendered = render(&mut instrument, &input, &output, None, &options, None).unwrap();

    assert_eq!(
        rendered,
        WavRendered {
            frames: 174_400 + 1000,
            tail: 1000,
            sample_rate: 48_000,
            format: super::super::WavFormat::Float32,
            latency: 100,
            chain_rate: 48_000,
            status: RenderStatus::Complete,
            early_events: 0,
            events_left_out: 0,
        }
    );
    let samples: Vec<f32> = hound::WavReader::open(&output)
        .unwrap()
        .samples::<f32>()
        .map(Result::unwrap)
        .collect();
    let sounding: Vec<(usize, f32)> = samples
        .iter()
        .enumerate()
        .filter(|(_, sample)| **sample != 0.0)
        .map(|(frame, sample)| (frame, *sample))
        .collect();
    assert_eq!(sounding, [(0, 100.0 / 128.0), (74_400, 90.0 / 128.0)]);
    assert_eq!(instrument.notes, [0, 48_000, 74_400]);
    let song = Song::read(&song(), 48_000, DEFAULT_TEMPO).unwrap();
    for (sample, transport) in &song.transport {
        let block = instrument
            .transports
            .iter()
            .find(|block| block.sample_position == *sample as i64)
            .unwrap();
        assert_eq!(block, transport);
    }
    assert!(instrument.transports.iter().all(|block| block.playing));
    assert_eq!(
        instrument.transports.last().unwrap().time_signature,
        Some(TimeSignature::new(7, 8))
    );
}

#[test]
fn a_tempo_change_at_the_end_of_the_song_is_the_tail_s_tempo() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    // A quarter note at 120 a minute, then 240 from the end of the track.
    let track = vec![(0, vec![0x90, 60, 1]), (96, tempo(250_000)), (0, end())];
    std::fs::write(&input, smf(0, 96, &[track])).unwrap();
    let mut instrument = impulses();
    let options = MidiOptions {
        render: RenderOptions::new(TailPolicy::Reported, 1.0),
        ..MidiOptions::default()
    };
    let rendered = render(&mut instrument, &input, &output, None, &options, None).unwrap();

    assert_eq!(rendered.frames, 24_000 + 1000);
    let tail = instrument
        .transports
        .iter()
        .find(|block| block.sample_position == 24_000)
        .unwrap();
    assert_eq!(tail.tempo, Some(240.0));
    assert_eq!(tail.beat_position, Some(1.0));
}

#[test]
fn a_song_longer_than_a_wav_file_holds_is_refused_before_it_renders() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    // One tick a quarter note of 16.8 seconds: a note 2^28 - 1 quarter notes, 143 years, in,
    // which takes more than 2^64 bytes at the highest output rate.
    let track = vec![
        (0, tempo(0xFF_FFFF)),
        (0x0FFF_FFFF, vec![0x90, 60, 1]),
        (0, end()),
    ];
    std::fs::write(&input, smf(0, 1, &[track])).unwrap();
    let mut instrument = impulses();
    let options = MidiOptions {
        sample_rate: Some(u32::MAX),
        ..MidiOptions::default()
    };
    match render(&mut instrument, &input, &output, None, &options, None) {
        Err(FileError::Midi(error)) => assert!(matches!(problem(error), MidiProblem::WavLength)),
        other => panic!("rendered {other:?}"),
    }
    assert_eq!(instrument.processed, 0);
    assert!(!output.exists());
}

#[test]
fn a_song_for_a_processor_without_its_event_port_is_refused_before_it_renders() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    let track = vec![(96, vec![0x90, 60, 100]), (0, end())];
    std::fs::write(&input, smf(0, 96, &[track])).unwrap();
    let mut instrument = impulses();
    // Every message goes to port 0, which a processor without event inputs does not have.
    match render(
        &mut instrument,
        &input,
        &output,
        None,
        &MidiOptions::default(),
        Some(0),
    ) {
        Err(FileError::Render(crate::Error::Input {
            slot: None,
            error: crate::InputError::EventPort { port: 0 },
        })) => {}
        other => panic!("rendered {other:?}"),
    }
    assert_eq!(instrument.processed, 0);
    assert!(!output.exists());
}

#[test]
fn a_sample_comes_back_to_the_tick_nearest_it() {
    // At 44.1 kHz and 120 a minute a tick of 480 a quarter note is 45.9375 samples, and at 150,
    // from tick 1440, 36.75.
    let track = vec![(1440, tempo(400_000)), (1000, end())];
    let song = Song::read(&smf(0, 480, &[track]), 44_100, DEFAULT_TEMPO).unwrap();
    let clock = &song.map.clock;
    for tick in 0..3000 {
        assert_eq!(clock.tick(clock.sample(tick).unwrap()).unwrap(), tick);
    }
    // Sample 68 is 1.48 ticks in, and 69 1.502.
    assert_eq!(clock.tick(68).unwrap(), 1);
    assert_eq!(clock.tick(69).unwrap(), 2);
    // 29.97 frames of 100 ticks a second.
    let track = vec![(1000, vec![0x90, 60, 1]), (0, end())];
    let song = Song::read(&smf(0, 0xE364, &[track]), 48_000, DEFAULT_TEMPO).unwrap();
    assert_eq!(song.map.clock.tick(16_016).unwrap(), 1000);
}

/// An instrument that sounds nothing and sends each message it receives back `delay` samples
/// later, a channel message on its first event output port and a system exclusive message on its
/// second, with a clock in its one chosen slot's events at the same time.
struct Echo {
    delay: u64,
    processed: u64,
    pending: Vec<(u64, Message)>,
    slot: Vec<Events>,
}

impl Echo {
    fn new(delay: u64) -> Echo {
        Echo {
            delay,
            processed: 0,
            pending: Vec::new(),
            slot: vec![Events::new()],
        }
    }
}

impl Process<f32> for Echo {
    type Error = Error;
    fn sample_rate(&self) -> f64 {
        48_000.0
    }
    fn max_block_size(&self) -> usize {
        512
    }
    fn input_channels(&self) -> usize {
        0
    }
    fn output_channels(&self) -> usize {
        1
    }
    fn latency(&self) -> Result<u32, Error> {
        Ok(480)
    }
    fn tail(&self) -> Result<Tail, Error> {
        Ok(Tail::Samples(10_000))
    }
    fn process(
        &mut self,
        context: &BlockContext,
        _input: &[&[f32]],
        _output: &mut [&mut [f32]],
        _automation: &[crate::AutomationEvent],
        events: &Events,
        produced: &mut Events,
    ) -> Result<(), Error> {
        for event in events {
            let message = match event.data {
                EventData::Midi(bytes) => Message::Midi(bytes),
                EventData::SysEx(bytes) => Message::SysEx(bytes.to_vec()),
                _ => continue,
            };
            let at = self.processed + event.offset as u64 + self.delay;
            self.pending.push((at, message));
        }
        produced.clear();
        self.slot[0].clear();
        let end = self.processed + context.frames as u64;
        let due = self.pending.partition_point(|(at, _)| *at < end);
        for (at, message) in self.pending.drain(..due) {
            let offset = (at - self.processed) as usize;
            let event = match &message {
                Message::Midi(bytes) => Event::midi(offset, *bytes),
                Message::SysEx(bytes) => Event::sysex(offset, bytes).on_port(1),
            };
            produced.push(event).unwrap();
            self.slot[0]
                .push(Event::midi(offset, [0xF8, 0, 0]))
                .unwrap();
        }
        self.processed = end;
        Ok(())
    }
    fn slot_events(&self) -> &[Events] {
        &self.slot
    }
}

/// Each track's events at their ticks.
fn timed<'a>(smf: &Smf<'a>) -> Vec<Vec<(u64, TrackEventKind<'a>)>> {
    smf.tracks
        .iter()
        .map(|track| {
            let mut tick = 0;
            track
                .iter()
                .map(|event| {
                    tick += u64::from(event.delta.as_int());
                    (tick, event.kind)
                })
                .collect()
        })
        .collect()
}

fn channel(channel: u8, message: MidiMessage) -> TrackEventKind<'static> {
    TrackEventKind::Midi {
        channel: u4::new(channel),
        message,
    }
}

fn end_of_track() -> TrackEventKind<'static> {
    TrackEventKind::Meta(MetaMessage::EndOfTrack)
}

#[test]
fn output_events_are_written_at_the_ticks_of_their_samples_aligned_with_the_audio() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    let events = directory.path().join("events.mid");
    std::fs::write(&input, song()).unwrap();
    let options = MidiOptions {
        render: RenderOptions::new(TailPolicy::Reported, 1.0),
        ..MidiOptions::default()
    };
    // 70_000 samples later: past the segments the song is pushed in, and for the last messages
    // into the latency and tail flushed after it.
    // A third port that the echo collects but sends nothing on has its track too.
    let mut echo = Echo::new(70_000);
    let file = EventFile {
        path: &events,
        source: OutputEvents::Chain,
        chosen: &[2],
        ports: 3,
    };
    let rendered = render(&mut echo, &input, &output, Some(&file), &options, None).unwrap();
    assert_eq!(rendered.latency, 480);
    assert!(output.exists());

    let bytes = std::fs::read(&events).unwrap();
    let smf = Smf::parse(&bytes).unwrap();
    assert_eq!(smf.header.format, Format::Parallel);
    assert_eq!(smf.header.timing, Timing::Metrical(480.into()));
    // A tick is 50 samples to tick 1440, sample 72_000, and 40 after it. The latency removed
    // from the audio moves the events with it, 480 samples: 9.6 ticks before tick 1440 and 12
    // after it.
    let pitch_bend = midly::PitchBend(u14::new(0x2000));
    let note_on = |channel_number, key: u8, vel: u8| {
        channel(
            channel_number,
            MidiMessage::NoteOn {
                key: key.into(),
                vel: vel.into(),
            },
        )
    };
    assert_eq!(
        timed(&smf),
        [
            vec![
                (0, TrackEventKind::Meta(MetaMessage::Tempo(500_000.into()))),
                (
                    0,
                    TrackEventKind::Meta(MetaMessage::TimeSignature(3, 2, 24, 8))
                ),
                (
                    1440,
                    TrackEventKind::Meta(MetaMessage::Tempo(400_000.into()))
                ),
                (
                    2400,
                    TrackEventKind::Meta(MetaMessage::TimeSignature(7, 3, 24, 8))
                ),
                (2400, end_of_track()),
            ],
            vec![
                (1390, note_on(0, 60, 100)),
                (2578, note_on(0, 60, 0)),
                (3238, note_on(3, 64, 90)),
                (
                    3238,
                    channel(3, MidiMessage::PitchBend { bend: pitch_bend })
                ),
                // Sample 179_920 of the output, 6000 into the flush.
                (
                    4138,
                    channel(1, MidiMessage::ProgramChange { program: 5.into() }),
                ),
                // The key still held ends on the render's last frame.
                (
                    4250,
                    channel(
                        3,
                        MidiMessage::NoteOff {
                            key: 64.into(),
                            vel: 0.into(),
                        },
                    ),
                ),
                (4250, end_of_track()),
            ],
            vec![
                (4138, TrackEventKind::SysEx(&[0x7E, 0x09, 0xF7])),
                (4138, end_of_track()),
            ],
            vec![(0, end_of_track())],
        ]
    );

    // A chosen slot's events, the system messages among them in escapes.
    let mut echo = Echo::new(70_000);
    let file = EventFile {
        path: &events,
        source: OutputEvents::Slot(2),
        chosen: &[2],
        ports: 1,
    };
    render(&mut echo, &input, &output, Some(&file), &options, None).unwrap();
    let bytes = std::fs::read(&events).unwrap();
    let smf = Smf::parse(&bytes).unwrap();
    let clocks: Vec<(u64, TrackEventKind<'_>)> = [1390, 2578, 3238, 3238, 4138, 4138]
        .into_iter()
        .map(|tick| (tick, TrackEventKind::Escape(&[0xF8])))
        .chain([(4138, end_of_track())])
        .collect();
    assert_eq!(timed(&smf)[1..], [clocks]);
}

#[test]
fn events_files_that_cannot_be_written_are_refused_before_the_render() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("song.mid");
    let output = directory.path().join("song.wav");
    let events = directory.path().join("events.mid");
    std::fs::write(&input, song()).unwrap();
    let refused = |path: &Path, source| {
        let mut echo = Echo::new(0);
        let file = EventFile {
            path,
            source,
            chosen: &[2],
            ports: 1,
        };
        let result = render(
            &mut echo,
            &input,
            &output,
            Some(&file),
            &MidiOptions::default(),
            None,
        );
        assert_eq!(echo.processed, 0);
        assert!(!output.exists());
        match result {
            Err(error) => error,
            Ok(rendered) => panic!("rendered {rendered:?}"),
        }
    };

    // A slot whose output events the processor does not deliver.
    match refused(&events, OutputEvents::Slot(0)) {
        FileError::EventSlot(0) => {}
        other => panic!("{other:?}"),
    }
    assert!(!events.exists());
    // The output's own path, also spelled through another directory and, where file systems
    // usually ignore case, in other case.
    std::fs::create_dir(directory.path().join("other")).unwrap();
    let mut same = vec![
        output.clone(),
        directory.path().join("other").join("..").join("song.wav"),
    ];
    if cfg!(any(windows, target_os = "macos")) {
        same.push(directory.path().join("SONG.wav"));
    }
    for path in same {
        match refused(&path, OutputEvents::Chain) {
            FileError::Write(error) => assert!(error.is::<EventsOverOutput>(), "{error:?}"),
            other => panic!("{path:?}: {other:?}"),
        }
    }
    // A directory that does not exist.
    let nowhere = directory.path().join("missing").join("events.mid");
    match refused(&nowhere, OutputEvents::Chain) {
        FileError::Write(_) => {}
        other => panic!("{other:?}"),
    }
    // An output that exists, spelled through another directory, is left as it is.
    std::fs::write(&output, b"kept").unwrap();
    let mut echo = Echo::new(0);
    let file = EventFile {
        path: &directory.path().join("other").join("..").join("song.wav"),
        source: OutputEvents::Chain,
        chosen: &[2],
        ports: 1,
    };
    match render(
        &mut echo,
        &input,
        &output,
        Some(&file),
        &MidiOptions::default(),
        None,
    ) {
        Err(FileError::Write(error)) => assert!(error.is::<EventsOverOutput>(), "{error:?}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(echo.processed, 0);
    assert_eq!(std::fs::read(&output).unwrap(), b"kept");
}

#[test]
fn events_further_apart_than_a_track_event_counts_have_empty_text_events_between_them() {
    // 32767 ticks a quarter note of a microsecond, at 1000 samples a second: 32_767_000 ticks a
    // sample. A time signature on the second track is 2^28 - 1 + 1000 ticks in.
    let max = 0x0FFF_FFFF;
    let input = smf(
        1,
        0x7FFF,
        &[
            vec![(0, tempo(1)), (0, end())],
            vec![(max, vec![0x90, 60, 1]), (1000, meter(3, 2)), (0, end())],
        ],
    );
    let song = Song::read(&input, 1000, DEFAULT_TEMPO).unwrap();
    // Sample 20 is tick 655_340_000: twice 2^28 - 1 and 118_469_090.
    let recorder = Recorder {
        slot: None,
        ports: 1,
        events: vec![(20, 0, Message::Midi([0x91, 64, 90]))],
        left_out: 0,
    };
    let file = tempfile::NamedTempFile::new().unwrap();
    recorder.write(&song.map, file.as_file()).unwrap();

    let bytes = std::fs::read(file.path()).unwrap();
    let smf = Smf::parse(&bytes).unwrap();
    let filler = TrackEventKind::Meta(MetaMessage::Text(&[]));
    let max = u64::from(max);
    assert_eq!(
        timed(&smf),
        [
            vec![
                (0, TrackEventKind::Meta(MetaMessage::Tempo(1.into()))),
                (max, filler),
                (
                    max + 1000,
                    TrackEventKind::Meta(MetaMessage::TimeSignature(3, 2, 24, 8))
                ),
                (max + 1000, end_of_track()),
            ],
            vec![
                (max, filler),
                (2 * max, filler),
                (
                    655_340_000,
                    channel(
                        1,
                        MidiMessage::NoteOn {
                            key: 64.into(),
                            vel: 90.into()
                        }
                    )
                ),
                (655_340_000, end_of_track()),
            ],
        ]
    );
}
