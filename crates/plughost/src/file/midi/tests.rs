use super::*;
use crate::{BlockContext, EventData, RenderOptions, RenderStatus, Tail, TailPolicy};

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
    let song = Song::read(&song(), 48_000).unwrap();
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
    let song = Song::read(&smf(0, 480, &[track]), 44_100).unwrap();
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
    let song = Song::read(&file, 1000).unwrap();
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
    let song = Song::read(&smf(0, 0xE728, std::slice::from_ref(&track)), 44_100).unwrap();
    assert_eq!(song.events[0].0, 44_100);
    let song = Song::read(&smf(0, 0xE364, &[track]), 48_000).unwrap();
    // 1000 ticks of 1001 / 3_000_000 seconds.
    assert_eq!(song.events[0].0, 16_016);
    assert_eq!(song.transport[0].1.beat_position, Some(0.0));
}

#[test]
fn smpte_quarter_notes_follow_the_tempo() {
    // 1000 ticks a second: 2 quarter notes in the first at 120 a minute, 1 in the next at 60.
    let track = vec![(1000, tempo(1_000_000)), (1000, meter(3, 2)), (0, end())];
    let song = Song::read(&smf(0, 0xE728, &[track]), 1000).unwrap();
    let quarters: Vec<Option<f64>> = song
        .transport
        .iter()
        .map(|(_, transport)| transport.beat_position)
        .collect();
    assert_eq!(quarters, [Some(0.0), Some(2.0), Some(3.0)]);
}

#[test]
fn a_file_that_holds_no_one_song_is_refused() {
    let track = vec![(0, end())];
    let refused = |file: Vec<u8>| match Song::read(&file, 48_000) {
        Err(FileError::Midi(error)) => error.to_string(),
        other => panic!("read {other:?}"),
    };
    assert!(refused(smf(2, 96, std::slice::from_ref(&track))).contains("type 2"));
    assert!(refused(smf(0, 0, std::slice::from_ref(&track))).contains("division"));
    assert!(refused(smf(0, 96, &[vec![(0, tempo(0)), (0, end())]])).contains("tempo"));
    assert!(refused(smf(0, 96, &[vec![(0, meter(4, 16)), (0, end())]])).contains("4 and 16"));
    assert!(matches!(
        Song::read(b"RIFF", 48_000),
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
    let song = Song::read(&smf(1, 1, &[damaged, whole]), 1000).unwrap();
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
    let rendered = render(&mut instrument, &input, &output, &options).unwrap();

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
        match Song::read(&file, 48_000) {
            Err(FileError::Midi(error)) => {
                assert!(error.to_string().contains("frame rate"), "{error}");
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
    assert_eq!(Song::read(&file, 1000).unwrap().events[0].0, 1000);
}

#[test]
fn a_song_past_the_quarter_notes_or_bars_a_transport_counts_is_refused() {
    let refused = |file: Vec<u8>| match Song::read(&file, 1000) {
        Err(FileError::Midi(error)) => error.to_string(),
        other => panic!("read {other:?}"),
    };
    // One tick a quarter note: 2^32 quarter notes of a microsecond, past any change.
    let mut track = vec![(0, tempo(1))];
    track.extend((0..16).map(|_| (0x1000_0000 - 1, vec![0xB0, 1, 0])));
    track.push((16, end()));
    assert!(refused(smf(0, 1, &[track])).contains("quarter notes"));
    // Bars of an 8192th of a quarter note: 2^31 of them in 262_144 quarter notes.
    let track = vec![(0, meter(1, 15)), (262_144, end())];
    assert!(refused(smf(0, 1, &[track])).contains("bars"));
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
    let rendered = render(&mut instrument, &input, &output, &options).unwrap();

    assert_eq!(
        rendered,
        WavRendered {
            frames: 174_400 + 1000,
            tail: 1000,
            sample_rate: 48_000,
            format: super::super::WavFormat::Float32,
            latency: 100,
            status: RenderStatus::Complete,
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
    let song = Song::read(&song(), 48_000).unwrap();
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
    let rendered = render(&mut instrument, &input, &output, &options).unwrap();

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
    match render(&mut instrument, &input, &output, &options) {
        Err(FileError::Midi(error)) => assert!(error.to_string().contains("RF64 file")),
        other => panic!("rendered {other:?}"),
    }
    assert_eq!(instrument.processed, 0);
    assert!(!output.exists());
}
