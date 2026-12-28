//! Standard MIDI Files as a chain plays them: [`Song`] reads a file's tracks into events and
//! transport changes at samples, [`render`] plays them through a chain into a WAV file, and
//! [`Recorder`] writes the chain's output events as a Standard MIDI File by the song's ticks.

use std::io::Write;
use std::path::{Path, PathBuf};

use midly::num::{u4, u7, u14, u15, u24, u28};
use midly::{
    Format, Fps, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind,
};

use plughost_core::internal::{Midi1, midi_length, to_midi1};

use super::errors::MidiProblem;
use super::{FileError, FileInputs, FileOptions, MidiOptions, OutputEvents, WavRendered};
use crate::{
    BarPosition, ChannelAdaptation, Delivery, Error, EventData, Process, TimeSignature, Transport,
};

/// Microseconds per quarter note before a Standard MIDI File's first tempo: 120 quarter notes a
/// minute.
pub(super) const DEFAULT_TEMPO: u32 = 500_000;
/// The division of the events file of a render without a Standard MIDI File, in ticks per quarter
/// note.
const FIXED_DIVISION: u16 = 960;
/// Quarter notes within which a position is on a bar line. Positions fall on ticks, which are
/// never shorter than a 32767th of a quarter note, or with SMPTE frames, a 128000th at the
/// slowest tempo, so a position this close to a bar line is on it and only the rounding of the
/// quarter notes put it off.
const ON_BAR_LINE: f64 = 1e-6;

/// A message a chain takes from the file.
#[derive(Debug, PartialEq)]
pub(super) enum Message {
    /// A channel message, its status byte and two data bytes; the second is 0 for a message with
    /// one.
    Midi([u8; 3]),
    /// A system exclusive message, from its F0 to its F7.
    SysEx(Vec<u8>),
}

/// A file's song at a sample rate.
#[derive(Debug)]
pub(super) struct Song {
    /// The messages of every track, at their samples, in time order and, at one time, in the
    /// order of their tracks and then of the track.
    pub events: Vec<(u64, Message)>,
    /// The track of each of `events`, counted from 0 in the file's order.
    pub tracks: Vec<usize>,
    /// The transport from each sample on, in increasing sample order, the first at sample 0.
    pub transport: Vec<(u64, Transport)>,
    /// Samples from the start to the end of the track that ends last, and past the last message.
    pub frames: u64,
    /// The file's division and tempo map, which output events are written with.
    pub map: TempoMap,
}

/// What a song's ticks are: a file's division, its tempos and time signatures, and the clock
/// they make.
#[derive(Debug)]
pub(super) struct TempoMap {
    timing: Timing,
    /// Every track's tempo and time signature events at their ticks, in time order.
    metas: Vec<(u64, MetaMessage<'static>)>,
    clock: Clock,
}

impl Song {
    /// Reads the Standard MIDI File `bytes` at `rate` samples a second, at `tempo` microseconds
    /// per quarter note before its first tempo. The tempo map of a `tempo` other than
    /// [`DEFAULT_TEMPO`] holds it at tick 0 unless the file sets a tempo there.
    pub(super) fn read(bytes: &[u8], rate: u32, tempo: u32) -> Result<Song, FileError> {
        // midly reads an SMPTE division's frame rate by negating its byte as an `i8`, which
        // overflows for -128 and panics where overflow checks are on. It reads every header
        // chunk of the file, though it takes the first alone.
        if division_bytes(bytes).any(|byte| byte == 0x80) {
            return Err(MidiProblem::FrameRate.into());
        }
        let smf = Smf::parse(bytes).map_err(|error| FileError::Midi(Box::new(error)))?;
        if smf.header.format == Format::Sequential {
            return Err(MidiProblem::Sequential.into());
        }
        let mut timed = Vec::new();
        let mut end = 0;
        for (index, track) in smf.tracks.iter().enumerate() {
            let mut tick = 0u64;
            for event in track {
                tick += u64::from(event.delta.as_int());
                timed.push((tick, event.kind, index));
            }
            end = end.max(tick);
        }
        // Stable, so events at one tick keep the order of their tracks and within them.
        timed.sort_by_key(|(tick, _, _)| *tick);
        let tempos: Vec<(u64, u32)> = timed
            .iter()
            .filter_map(|(tick, kind, _)| match kind {
                TrackEventKind::Meta(MetaMessage::Tempo(tempo)) => Some((*tick, tempo.as_int())),
                _ => None,
            })
            .collect();
        let mut metas: Vec<(u64, MetaMessage<'static>)> = timed
            .iter()
            .filter_map(|(tick, kind, _)| match *kind {
                TrackEventKind::Meta(MetaMessage::Tempo(tempo)) => {
                    Some((*tick, MetaMessage::Tempo(tempo)))
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(a, b, c, d)) => {
                    Some((*tick, MetaMessage::TimeSignature(a, b, c, d)))
                }
                _ => None,
            })
            .collect();
        if tempo != DEFAULT_TEMPO && tempos.first().is_none_or(|(tick, _)| *tick > 0) {
            metas.insert(0, (0, MetaMessage::Tempo(u24::new(tempo))));
        }
        let clock = Clock::new(smf.header.timing, rate, tempo, &tempos)?;

        let mut events = Vec::new();
        let mut tracks = Vec::new();
        for (tick, kind, track) in &timed {
            let message = match *kind {
                TrackEventKind::Midi { channel, message } => {
                    Message::Midi(channel_message(channel.as_int(), message))
                }
                // A message divided into packets ends with F7 only in its last, and one with a
                // status byte inside is damaged; both are left out.
                TrackEventKind::SysEx(data)
                    if data.split_last().is_some_and(|(last, inner)| {
                        *last == 0xF7 && inner.iter().all(|byte| *byte < 0x80)
                    }) =>
                {
                    let mut bytes = Vec::with_capacity(data.len() + 1);
                    bytes.push(0xF0);
                    bytes.extend_from_slice(data);
                    Message::SysEx(bytes)
                }
                _ => continue,
            };
            events.push((clock.sample(*tick)?, message));
            tracks.push(*track);
        }
        let after_last = match events.last() {
            Some((sample, _)) => sample.checked_add(1).ok_or(MidiProblem::Length)?,
            None => 0,
        };
        let frames = clock.sample(end)?.max(after_last);
        let transport = transport(&timed, &clock, tempo, end)?;
        Ok(Song {
            events,
            tracks,
            transport,
            frames,
            map: TempoMap {
                timing: smf.header.timing,
                metas,
                clock,
            },
        })
    }

    /// The sample `beat` quarter notes from the start falls on by the song's tempo map.
    pub(super) fn beat_sample(&self, beat: f64) -> Result<u64, FileError> {
        Ok(self.map.clock.beat_sample(beat)?)
    }

    /// A song without messages or length at `rate` samples a second, at `tempo` microseconds per
    /// quarter note in 4/4 throughout, whose tempo map has [`FIXED_DIVISION`] ticks a quarter
    /// note and holds a `tempo` other than [`DEFAULT_TEMPO`] at tick 0.
    pub(super) fn fixed(rate: u32, tempo: u32) -> Result<Song, FileError> {
        let timing = Timing::Metrical(u15::new(FIXED_DIVISION));
        let clock = Clock::new(timing, rate, tempo, &[])?;
        let metas = if tempo == DEFAULT_TEMPO {
            Vec::new()
        } else {
            vec![(0, MetaMessage::Tempo(u24::new(tempo)))]
        };
        Ok(Song {
            events: Vec::new(),
            tracks: Vec::new(),
            transport: transport(&[], &clock, tempo, 0)?,
            frames: 0,
            map: TempoMap {
                timing,
                metas,
                clock,
            },
        })
    }
}

/// The first byte of the division in each header chunk midly reads from `bytes`, found as midly
/// finds them: in a Standard MIDI File, or in an RMID file's data chunk.
fn division_bytes(bytes: &[u8]) -> impl Iterator<Item = u8> {
    let mut chunks = if bytes.starts_with(b"RIFF") {
        riff_chunks(bytes)
            .next()
            .and_then(|(_, riff)| riff.strip_prefix(b"RMID"))
            .and_then(|rmid| riff_chunks(rmid).find(|(id, _)| *id == b"data"))
            .map_or(&[][..], |(_, data)| data)
    } else {
        bytes
    };
    std::iter::from_fn(move || {
        loop {
            let (id, rest) = chunks.split_first_chunk::<4>()?;
            let (length, rest) = rest.split_first_chunk::<4>()?;
            let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
            // A chunk that runs past the end holds the rest.
            let (data, rest) = rest.split_at(length.min(rest.len()));
            chunks = rest;
            if id == b"MThd"
                && let Some(division) = data.get(4..6)
            {
                return Some(division[0]);
            }
        }
    })
}

/// The chunks of a RIFF list, as midly reads them: an id, a little-endian length and its data,
/// padded to an even length; a chunk that runs past the end holds the rest.
fn riff_chunks(mut bytes: &[u8]) -> impl Iterator<Item = (&[u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let (id, rest) = bytes.split_first_chunk::<4>()?;
        let (length, rest) = rest.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_le_bytes(*length)).ok()?;
        let (data, rest) = rest.split_at(length.min(rest.len()));
        bytes = if length % 2 == 1 {
            rest.get(1..).unwrap_or(rest)
        } else {
            rest
        };
        Some((id, data))
    })
}

/// Quarter notes from the start that a transport holds: [`Transport::validate`] refuses a
/// position of 2^32 or more.
const MAX_QUARTERS: f64 = 4_294_967_296.0;

/// The bar of `meter` that holds `quarters`, counted on from `bar`, which starts at or before it.
fn bar_holding(
    bar: BarPosition,
    meter: TimeSignature,
    quarters: f64,
) -> Result<BarPosition, MidiProblem> {
    if quarters >= MAX_QUARTERS {
        return Err(MidiProblem::Length);
    }
    let length = f64::from(meter.numerator) * 4.0 / f64::from(meter.denominator);
    let bars = ((quarters - bar.start + ON_BAR_LINE) / length).floor();
    let number = f64::from(bar.number) + bars;
    if number > f64::from(i32::MAX) {
        return Err(MidiProblem::Length);
    }
    Ok(BarPosition::new(
        (bar.start + bars * length).min(quarters),
        number as i32,
    ))
}

/// The transport at the start and at each tempo or time signature change: playing, at the
/// change's sample and quarter note, in the bar that holds it, at `tempo` microseconds per
/// quarter note before the first tempo change. A time signature change starts a bar; bars count
/// from 0. Changes that fall on one sample give the last of them. The song's blocks carry the
/// transport on to the song's `end` tick, which a transport must hold too.
fn transport(
    timed: &[(u64, TrackEventKind<'_>, usize)],
    clock: &Clock,
    tempo: u32,
    end: u64,
) -> Result<Vec<(u64, Transport)>, FileError> {
    let mut points: Vec<u64> = timed
        .iter()
        .filter(|(_, kind, _)| {
            matches!(
                kind,
                TrackEventKind::Meta(MetaMessage::Tempo(_) | MetaMessage::TimeSignature(..))
            )
        })
        .map(|(tick, _, _)| *tick)
        .collect();
    points.insert(0, 0);
    points.dedup();

    let mut tempo = tempo;
    let mut meter = TimeSignature::new(4, 4);
    let mut bar = BarPosition::new(0.0, 0);
    let mut metas = timed.iter().peekable();
    let mut changes: Vec<(u64, Transport)> = Vec::with_capacity(points.len());
    for point in points {
        let quarters = clock.quarters(point);
        bar = bar_holding(bar, meter, quarters)?;
        let mut new_meter = false;
        while let Some((_, kind, _)) = metas.next_if(|(tick, _, _)| *tick <= point) {
            match *kind {
                TrackEventKind::Meta(MetaMessage::Tempo(value)) => tempo = value.as_int(),
                TrackEventKind::Meta(MetaMessage::TimeSignature(numerator, power, ..)) => {
                    let denominator = 1u16
                        .checked_shl(u32::from(power))
                        .filter(|_| numerator > 0)
                        .ok_or(MidiProblem::Meter { numerator, power })?;
                    meter = TimeSignature::new(u16::from(numerator), denominator);
                    new_meter = true;
                }
                _ => {}
            }
        }
        if new_meter && quarters - bar.start > ON_BAR_LINE {
            let number = bar.number.checked_add(1).ok_or(MidiProblem::Length)?;
            bar = BarPosition::new(quarters, number);
        }
        let sample = clock.sample(point)?;
        let mut snapshot = Transport::new(
            i64::try_from(sample).map_err(|_| MidiProblem::Length)?,
            true,
        );
        snapshot.beat_position = Some(quarters);
        snapshot.bar_position = Some(bar);
        snapshot.tempo = Some(60e6 / f64::from(tempo));
        snapshot.time_signature = Some(meter);
        if changes.last().is_some_and(|(last, _)| *last == sample) {
            changes.pop();
        }
        changes.push((sample, snapshot));
    }
    bar_holding(bar, meter, clock.quarters(end))?;
    Ok(changes)
}

/// The bytes of a channel message.
fn channel_message(channel: u8, message: MidiMessage) -> [u8; 3] {
    let (status, first, second) = match message {
        MidiMessage::NoteOff { key, vel } => (0x80, key.as_int(), vel.as_int()),
        MidiMessage::NoteOn { key, vel } => (0x90, key.as_int(), vel.as_int()),
        MidiMessage::Aftertouch { key, vel } => (0xA0, key.as_int(), vel.as_int()),
        MidiMessage::Controller { controller, value } => {
            (0xB0, controller.as_int(), value.as_int())
        }
        MidiMessage::ProgramChange { program } => (0xC0, program.as_int(), 0),
        MidiMessage::ChannelAftertouch { vel } => (0xD0, vel.as_int(), 0),
        MidiMessage::PitchBend { bend } => {
            let value = bend.0.as_int();
            (0xE0, (value & 0x7F) as u8, (value >> 7) as u8)
        }
    };
    [status | channel, first, second]
}

/// Ticks per second: a file's division, as a fraction.
#[derive(Debug)]
enum Ticks {
    /// Ticks per quarter note, whose length the tempo gives.
    PerQuarter(u128),
    /// `numerator / denominator` ticks per second, from SMPTE frames.
    PerSecond { numerator: u128, denominator: u128 },
}

/// A tempo from its tick on, with the time and quarter notes before it.
#[derive(Debug)]
struct Segment {
    tick: u64,
    /// Microseconds per quarter note.
    tempo: u32,
    /// The sum, over the earlier segments, of their ticks times their tempo: with
    /// [`Ticks::PerQuarter`], microseconds times ticks per quarter note.
    elapsed: u128,
    /// Quarter notes before the segment.
    quarters: f64,
}

/// Ticks to samples and quarter notes, by a file's division and tempos.
#[derive(Debug)]
struct Clock {
    ticks: Ticks,
    rate: u128,
    /// From tick 0, in increasing tick order.
    segments: Vec<Segment>,
}

impl Clock {
    /// The clock of `timing` at `rate`, at `tempo` microseconds per quarter note before the
    /// first of `tempos`.
    fn new(
        timing: Timing,
        rate: u32,
        tempo: u32,
        tempos: &[(u64, u32)],
    ) -> Result<Clock, FileError> {
        let ticks = match timing {
            Timing::Metrical(ticks) if ticks.as_int() > 0 => {
                Ticks::PerQuarter(u128::from(ticks.as_int()))
            }
            Timing::Timecode(fps, subframes) if subframes > 0 => {
                let (frames, denominator) = match fps {
                    Fps::Fps29 => (30_000, 1001),
                    other => (u128::from(other.as_int()), 1),
                };
                Ticks::PerSecond {
                    numerator: frames * u128::from(subframes),
                    denominator,
                }
            }
            _ => return Err(MidiProblem::Division.into()),
        };
        let mut clock = Clock {
            ticks,
            rate: u128::from(rate),
            segments: vec![Segment {
                tick: 0,
                tempo,
                elapsed: 0,
                quarters: 0.0,
            }],
        };
        for &(tick, tempo) in tempos {
            if tempo == 0 {
                return Err(MidiProblem::Tempo.into());
            }
            let last = clock
                .segments
                .last_mut()
                .expect("the segments start at tick 0");
            if last.tick == tick {
                last.tempo = tempo;
                continue;
            }
            let elapsed = last.elapsed + u128::from(tick - last.tick) * u128::from(last.tempo);
            let quarters = clock.quarters(tick);
            clock.segments.push(Segment {
                tick,
                tempo,
                elapsed,
                quarters,
            });
        }
        Ok(clock)
    }

    /// The segment that holds `tick`.
    fn segment(&self, tick: u64) -> &Segment {
        &self.segments[self
            .segments
            .partition_point(|segment| segment.tick <= tick)
            - 1]
    }

    /// The sample `tick` falls on, rounded to the nearest, counted exactly from the start.
    fn sample(&self, tick: u64) -> Result<u64, MidiProblem> {
        let (time, unit) = match self.ticks {
            Ticks::PerQuarter(per_quarter) => {
                let segment = self.segment(tick);
                (
                    segment.elapsed + u128::from(tick - segment.tick) * u128::from(segment.tempo),
                    per_quarter * 1_000_000,
                )
            }
            Ticks::PerSecond {
                numerator,
                denominator,
            } => (u128::from(tick) * denominator, numerator),
        };
        let samples = time * self.rate;
        u64::try_from((2 * samples + unit) / (2 * unit)).map_err(|_| MidiProblem::Length)
    }

    /// The tick nearest `sample`, counted exactly from the start: [`Clock::sample`]'s inverse,
    /// to within the rounding of either.
    fn tick(&self, sample: u64) -> Result<u64, MidiProblem> {
        let rate = self.rate;
        let (first, within, length) = match self.ticks {
            Ticks::PerQuarter(per_quarter) => {
                // Microseconds times ticks per quarter note, as `Segment::elapsed`, times the
                // rate.
                let time = u128::from(sample) * per_quarter * 1_000_000;
                let segment = &self.segments[self
                    .segments
                    .partition_point(|segment| segment.elapsed * rate <= time)
                    - 1];
                (
                    segment.tick,
                    time - segment.elapsed * rate,
                    u128::from(segment.tempo) * rate,
                )
            }
            Ticks::PerSecond {
                numerator,
                denominator,
            } => (0, u128::from(sample) * numerator, rate * denominator),
        };
        u64::try_from((2 * within + length) / (2 * length))
            .ok()
            .and_then(|ticks| first.checked_add(ticks))
            .ok_or(MidiProblem::Length)
    }

    /// The sample `beat` quarter notes from the start falls on, rounded to the nearest; a beat
    /// past the last tempo change keeps its tempo.
    fn beat_sample(&self, beat: f64) -> Result<u64, MidiProblem> {
        let segment = &self.segments[self
            .segments
            .partition_point(|segment| segment.quarters <= beat)
            .max(1)
            - 1];
        let start = match self.ticks {
            Ticks::PerQuarter(per_quarter) => segment.elapsed as f64 / (per_quarter as f64 * 1e6),
            Ticks::PerSecond {
                numerator,
                denominator,
            } => segment.tick as f64 * denominator as f64 / numerator as f64,
        };
        let seconds = start + (beat - segment.quarters) * f64::from(segment.tempo) / 1e6;
        let sample = (seconds * self.rate as f64).round();
        // A float past `u64::MAX` saturates in the cast, so it is refused before.
        if sample.is_finite() && (0.0..u64::MAX as f64).contains(&sample) {
            Ok(sample as u64)
        } else {
            Err(MidiProblem::Length)
        }
    }

    /// The quarter notes before `tick`.
    fn quarters(&self, tick: u64) -> f64 {
        match self.ticks {
            Ticks::PerQuarter(per_quarter) => tick as f64 / per_quarter as f64,
            Ticks::PerSecond {
                numerator,
                denominator,
            } => {
                let segment = self.segment(tick);
                segment.quarters
                    + (tick - segment.tick) as f64 * denominator as f64 * 1e6
                        / (numerator as f64 * f64::from(segment.tempo))
            }
        }
    }
}

impl Message {
    /// The message as a track event: a channel message, a system exclusive message, or a system
    /// message in an escape, which is how a Standard MIDI File holds one. `None` for bytes that
    /// begin no message [`EventData::Midi`] carries.
    fn track_event(&self) -> Option<TrackEventKind<'_>> {
        let bytes = match self {
            Message::SysEx(bytes) => return bytes.get(1..).map(TrackEventKind::SysEx),
            Message::Midi(bytes) => bytes,
        };
        let [status, first, second] = *bytes;
        let (first7, second7) = (u7::from_int_lossy(first), u7::from_int_lossy(second));
        let message = match status >> 4 {
            0x8 => MidiMessage::NoteOff {
                key: first7,
                vel: second7,
            },
            0x9 => MidiMessage::NoteOn {
                key: first7,
                vel: second7,
            },
            0xA => MidiMessage::Aftertouch {
                key: first7,
                vel: second7,
            },
            0xB => MidiMessage::Controller {
                controller: first7,
                value: second7,
            },
            0xC => MidiMessage::ProgramChange { program: first7 },
            0xD => MidiMessage::ChannelAftertouch { vel: first7 },
            0xE => MidiMessage::PitchBend {
                bend: midly::PitchBend(u14::from_int_lossy(
                    u16::from(first & 0x7F) | u16::from(second & 0x7F) << 7,
                )),
            },
            _ => {
                return plughost_core::internal::midi_length(status)
                    .map(|length| TrackEventKind::Escape(&bytes[..length]));
            }
        };
        Some(TrackEventKind::Midi {
            channel: u4::from_int_lossy(status),
            message,
        })
    }
}

/// Where a render writes output events as a Standard MIDI File, and which.
pub(super) struct EventFile<'a> {
    pub path: &'a Path,
    pub source: OutputEvents,
    /// The slots whose output events the processor delivers apart from its own, in the order of
    /// [`Delivery::slot_events`]: a chain's prepared
    /// [`RoutedChainConfig::event_output_slots`](crate::RoutedChainConfig::event_output_slots).
    pub chosen: &'a [usize],
    /// The output ports `source` collects, each of which has a track.
    pub ports: usize,
}

/// The output events of one source a render delivers, at their samples on the processing
/// timeline from the start of the song.
pub(super) struct Recorder {
    /// The index of the recorded events in [`Delivery::slot_events`], or `None` for
    /// [`Delivery::events`].
    slot: Option<usize>,
    /// The ports the source collects.
    ports: usize,
    /// Each event's sample, port and message, in time order.
    events: Vec<(u64, usize, Message)>,
    /// The events that have no MIDI 1.0 form, which the file leaves out.
    left_out: usize,
}

impl Recorder {
    pub(super) fn new(file: &EventFile<'_>) -> Result<Recorder, FileError> {
        let slot = match file.source {
            OutputEvents::Chain => None,
            OutputEvents::Slot(slot) => Some(
                file.chosen
                    .iter()
                    .position(|chosen| *chosen == slot)
                    .ok_or(FileError::EventSlot(slot))?,
            ),
        };
        Ok(Recorder {
            slot,
            ports: file.ports,
            events: Vec::new(),
            left_out: 0,
        })
    }

    /// Records the delivery's events, whose offsets count from `start`: a packet as the messages
    /// of its MIDI 1.0 form, which only packets of group 0 have. Events without a MIDI 1.0 form
    /// are left out, and counted.
    pub(super) fn record(&mut self, start: u64, delivery: &Delivery<'_, f32>) {
        let events = match self.slot {
            None => Some(delivery.events),
            Some(index) => delivery.slot_events.get(index),
        };
        for event in events.into_iter().flatten() {
            let (sample, port) = (start + event.offset as u64, event.port);
            let message = match event.data {
                EventData::SysEx(bytes) => Message::SysEx(bytes.to_vec()),
                EventData::Ump(words) => {
                    let recorded = to_midi1(&words, |message| match message {
                        Midi1::Message(bytes) if midi_length(bytes[0]).is_some() => {
                            self.events.push((sample, port, Message::Midi(bytes)))
                        }
                        Midi1::Message(_) => self.left_out += 1,
                        Midi1::SysEx(bytes) => {
                            self.events
                                .push((sample, port, Message::SysEx(bytes.to_vec())));
                        }
                    });
                    self.left_out += usize::from(!recorded);
                    continue;
                }
                data => match data.to_midi() {
                    // A file holds the system messages of a length, as a track's escapes.
                    Some(bytes) if midi_length(bytes[0]).is_some() => Message::Midi(bytes),
                    _ => {
                        self.left_out += 1;
                        continue;
                    }
                },
            };
            self.events.push((sample, port, message));
        }
    }

    /// The events recorded so far that have no MIDI 1.0 form, which the file leaves out.
    pub(super) fn left_out(&self) -> usize {
        self.left_out
    }

    /// The tracks of a type 1 file of `map`'s division: a first track of its tempos and time
    /// signatures, then a track for each port the source collects.
    fn tracks(&self, map: &TempoMap) -> Result<Vec<Track<'_>>, FileError> {
        let end = (
            0,
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            },
        );
        let mut last = 0;
        let mut conductor = Vec::with_capacity(map.metas.len() + 1);
        for (tick, meta) in &map.metas {
            conductor.push(track_event(&mut last, *tick, TrackEventKind::Meta(*meta)));
        }
        conductor.push(end);
        // A processor delivers events on the ports it collects only; one that names another port
        // gets a track for it too rather than losing the event.
        let ports = self
            .events
            .iter()
            .map(|(_, port, _)| port + 1)
            .fold(self.ports, usize::max);
        let mut tracks = vec![conductor];
        tracks.resize_with(ports + 1, Vec::new);
        let mut lasts = vec![0; ports];
        for (sample, port, message) in &self.events {
            let Some(kind) = message.track_event() else {
                continue;
            };
            let tick = map.clock.tick(*sample)?;
            tracks[port + 1].push(track_event(&mut lasts[*port], tick, kind));
        }
        for track in &mut tracks[1..] {
            track.push(end);
        }
        Ok(tracks)
    }

    /// Writes the events to `file`, making each filler as it is written rather than holding them
    /// all.
    pub(super) fn write(&self, map: &TempoMap, file: &std::fs::File) -> Result<(), FileError> {
        let tracks = self.tracks(map)?;
        let header = Header::new(Format::Parallel, map.timing);
        let mut writer = std::io::BufWriter::new(file);
        midly::write_std(
            &header,
            tracks.iter().map(|track| {
                track.iter().flat_map(|(fillers, event)| {
                    (0..*fillers).map(|_| &FILLER).chain(std::iter::once(event))
                })
            }),
            &mut writer,
        )
        .and_then(|()| writer.flush())
        .map_err(|error| FileError::Write(Box::new(error)))
    }
}

/// The most ticks a track event's delta, a variable-length quantity of at most four bytes,
/// counts.
const MAX_DELTA: u64 = (1 << 28) - 1;

/// What a track holds, for every [`MAX_DELTA`] ticks between two of its events, before the later
/// of them: an empty text event, a meta event that sets nothing.
static FILLER: TrackEvent<'static> = TrackEvent {
    delta: u28::max_value(),
    kind: TrackEventKind::Meta(MetaMessage::Text(&[])),
};

/// A track's events, each with the [`FILLER`]s that come before it.
type Track<'a> = Vec<(u64, TrackEvent<'a>)>;

/// `kind` at `tick`, the next event after `last`, which becomes `tick`: the fillers between them
/// and the event, whose delta is the ticks from `last` the fillers leave.
fn track_event<'a>(last: &mut u64, tick: u64, kind: TrackEventKind<'a>) -> (u64, TrackEvent<'a>) {
    let ticks = tick.saturating_sub(*last);
    *last = tick.max(*last);
    let event = TrackEvent {
        // Below MAX_DELTA, so in a u28.
        delta: u28::new((ticks % MAX_DELTA) as u32),
        kind,
    };
    (ticks / MAX_DELTA, event)
}

/// Whether `a` and `b`, whose directories exist, name one file: the same existing file, or, where
/// neither exists, the same name in the same directory, without regard to case where file systems
/// usually ignore it.
pub(super) fn one_file(a: &Path, b: &Path) -> bool {
    if let (Ok(a), Ok(b)) = (a.canonicalize(), b.canonicalize()) {
        return a == b;
    }
    let entry = |path: &Path| -> Option<(PathBuf, String)> {
        let directory = match path.parent() {
            Some(directory) if !directory.as_os_str().is_empty() => directory,
            _ => Path::new("."),
        };
        let name = path.file_name()?.to_string_lossy().into_owned();
        #[cfg(any(windows, target_os = "macos"))]
        let name = name.to_lowercase();
        Some((directory.canonicalize().ok()?, name))
    };
    match (entry(a), entry(b)) {
        (Some(a_entry), Some(b_entry)) => a_entry == b_entry,
        _ => a == b,
    }
}

/// [`render_midi`](super::render_midi) for any processor with plughost's error, writing the
/// output events `events` names too.
pub(super) fn render<P: Process<f32, Error = Error>>(
    processor: &mut P,
    input: &Path,
    output: &Path,
    events: Option<&EventFile<'_>>,
    options: &MidiOptions,
    event_inputs: Option<usize>,
) -> Result<WavRendered, FileError> {
    let inputs = FileInputs {
        audio: None,
        midi: Some(input),
        automation: &[],
        events: &[],
    };
    let options = FileOptions {
        channels: ChannelAdaptation::Exact,
        sample_rate: options.sample_rate,
        format: Some(options.format),
        render: options.render,
        layout: options.layout,
        tempo: 60e6 / f64::from(DEFAULT_TEMPO),
        midi_ports: super::MidiPorts::First,
    };
    super::combined::render(processor, &inputs, output, events, &options, event_inputs)
}

#[cfg(test)]
mod tests;
