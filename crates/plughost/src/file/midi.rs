//! Standard MIDI Files as a chain plays them: [`Song`] reads a file's tracks into events and
//! transport changes at samples, and [`render`] plays them through a chain into a WAV file.

use std::cell::RefCell;
use std::path::Path;

use midly::{Format, Fps, MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};

use super::errors::MidiProblem;
use super::resample::Resample;
use super::{BLOCK, FileError, MidiOptions, Sink, WavRendered, complete, temporary_beside, wav};
use crate::{
    BarPosition, Error, Event, Events, Process, RenderInput, RenderSchedule, RenderSession,
    TimeSignature, Transport, TransportChange,
};

/// Microseconds per quarter note before a file's first tempo: 120 quarter notes a minute.
const DEFAULT_TEMPO: u32 = 500_000;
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
    /// The transport from each sample on, in increasing sample order, the first at sample 0.
    pub transport: Vec<(u64, Transport)>,
    /// Samples from the start to the end of the track that ends last, and past the last message.
    pub frames: u64,
}

impl Song {
    /// Reads the Standard MIDI File `bytes` at `rate` samples a second.
    pub fn read(bytes: &[u8], rate: u32) -> Result<Song, FileError> {
        // midly reads an SMPTE division's frame rate by negating its byte as an `i8`, which
        // overflows for -128 and panics where overflow checks are on.
        if division_byte(bytes) == Some(0x80) {
            return Err(MidiProblem::FrameRate.into());
        }
        let smf = Smf::parse(bytes).map_err(|error| FileError::Midi(Box::new(error)))?;
        if smf.header.format == Format::Sequential {
            return Err(MidiProblem::Sequential.into());
        }
        let mut timed = Vec::new();
        let mut end = 0;
        for track in &smf.tracks {
            let mut tick = 0u64;
            for event in track {
                tick += u64::from(event.delta.as_int());
                timed.push((tick, event.kind));
            }
            end = end.max(tick);
        }
        // Stable, so events at one tick keep the order of their tracks and within them.
        timed.sort_by_key(|(tick, _)| *tick);
        let tempos: Vec<(u64, u32)> = timed
            .iter()
            .filter_map(|(tick, kind)| match kind {
                TrackEventKind::Meta(MetaMessage::Tempo(tempo)) => Some((*tick, tempo.as_int())),
                _ => None,
            })
            .collect();
        let clock = Clock::new(smf.header.timing, rate, &tempos)?;

        let mut events = Vec::new();
        for (tick, kind) in &timed {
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
        }
        let after_last = match events.last() {
            Some((sample, _)) => sample.checked_add(1).ok_or(MidiProblem::Length)?,
            None => 0,
        };
        let frames = clock.sample(end)?.max(after_last);
        let transport = transport(&timed, &clock, end)?;
        Ok(Song {
            events,
            transport,
            frames,
        })
    }
}

/// The first byte of the division in the header midly reads from `bytes`, found as midly finds
/// it: in the first chunk of a Standard MIDI File, or in the first header chunk of an RMID file's
/// data chunk. `None` where midly reads no division.
fn division_byte(bytes: &[u8]) -> Option<u8> {
    let mut chunks = if bytes.starts_with(b"RIFF") {
        let (_, riff) = riff_chunks(bytes).next()?;
        let rmid = riff.strip_prefix(b"RMID")?;
        riff_chunks(rmid).find(|(id, _)| *id == b"data")?.1
    } else if bytes.starts_with(b"MThd") {
        bytes
    } else {
        return None;
    };
    loop {
        let (id, rest) = chunks.split_first_chunk::<4>()?;
        let (length, rest) = rest.split_first_chunk::<4>()?;
        let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
        // A chunk that runs past the end holds the rest.
        let (data, rest) = rest.split_at(length.min(rest.len()));
        match id {
            b"MThd" => return data.get(4..6).map(|division| division[0]),
            b"MTrk" => return None,
            _ => chunks = rest,
        }
    }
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
/// change's sample and quarter note, in the bar that holds it. A time signature change starts a
/// bar; bars count from 0. Changes that fall on one sample give the last of them. The song's
/// blocks carry the transport on to the song's `end` tick, which a transport must hold too.
fn transport(
    timed: &[(u64, TrackEventKind<'_>)],
    clock: &Clock,
    end: u64,
) -> Result<Vec<(u64, Transport)>, FileError> {
    let mut points: Vec<u64> = timed
        .iter()
        .filter(|(_, kind)| {
            matches!(
                kind,
                TrackEventKind::Meta(MetaMessage::Tempo(_) | MetaMessage::TimeSignature(..))
            )
        })
        .map(|(tick, _)| *tick)
        .collect();
    points.insert(0, 0);
    points.dedup();

    let mut tempo = DEFAULT_TEMPO;
    let mut meter = TimeSignature::new(4, 4);
    let mut bar = BarPosition::new(0.0, 0);
    let mut metas = timed.iter().peekable();
    let mut changes: Vec<(u64, Transport)> = Vec::with_capacity(points.len());
    for point in points {
        let quarters = clock.quarters(point);
        bar = bar_holding(bar, meter, quarters)?;
        let mut new_meter = false;
        while let Some((_, kind)) = metas.next_if(|(tick, _)| *tick <= point) {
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
enum Ticks {
    /// Ticks per quarter note, whose length the tempo gives.
    PerQuarter(u128),
    /// `numerator / denominator` ticks per second, from SMPTE frames.
    PerSecond { numerator: u128, denominator: u128 },
}

/// A tempo from its tick on, with the time and quarter notes before it.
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
struct Clock {
    ticks: Ticks,
    rate: u128,
    /// From tick 0, in increasing tick order.
    segments: Vec<Segment>,
}

impl Clock {
    fn new(timing: Timing, rate: u32, tempos: &[(u64, u32)]) -> Result<Clock, FileError> {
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
                tempo: DEFAULT_TEMPO,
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

/// [`render_midi`](super::render_midi) for any processor with plughost's error.
pub(super) fn render<P: Process<f32, Error = Error>>(
    processor: &mut P,
    input: &Path,
    output: &Path,
    options: &MidiOptions,
) -> Result<WavRendered, FileError> {
    processor.begin_render().map_err(FileError::Render)?;
    let outputs = processor.output_channels();
    if outputs == 0 {
        return Err(FileError::NoOutput);
    }
    super::output_layout(options.layout, outputs)?;
    let chain_rate = super::whole_rate(processor.sample_rate())?;
    let inputs = processor.input_channels();
    let bytes = std::fs::read(input).map_err(|error| FileError::Midi(Box::new(error)))?;
    let song = Song::read(&bytes, chain_rate)?;
    let sample_rate = options.sample_rate.unwrap_or(chain_rate);
    let at_output = u128::from(song.frames) * u128::from(sample_rate) / u128::from(chain_rate);
    if !u64::try_from(at_output).is_ok_and(|frames| options.format.holds(outputs, frames)) {
        return Err(MidiProblem::WavLength.into());
    }
    let temporary = temporary_beside(output)?;
    let sink = RefCell::new(Sink {
        resample: Resample::new(chain_rate, sample_rate, outputs)?,
        writer: wav::Writer::new(
            temporary.as_file(),
            outputs,
            options.layout,
            sample_rate,
            options.format,
        )?,
        failure: None,
    });

    let mut session = RenderSession::new(processor).map_err(FileError::Render)?;
    let silence = vec![0.0; BLOCK];
    let mut events = Events::new();
    let mut changes = Vec::new();
    let (mut next_event, mut next_change, mut start) = (0, 0, 0);
    loop {
        // At most BLOCK, so a usize.
        let frames = (song.frames - start).min(BLOCK as u64) as usize;
        let end = start + frames as u64;
        let last = end == song.frames;
        events.clear();
        while let Some((sample, message)) = song.events.get(next_event)
            && *sample < end
        {
            let offset = (sample - start) as usize;
            let event = match message {
                Message::Midi(bytes) => Event::midi(offset, *bytes),
                Message::SysEx(bytes) => Event::sysex(offset, bytes),
            };
            events
                .push(event)
                .map_err(|error| FileError::Render(Error::Input { slot: None, error }))?;
            next_event += 1;
        }
        changes.clear();
        // A change at the end of the song is the tail's transport.
        while let Some((sample, transport)) = song.transport.get(next_change)
            && (*sample < end || last && *sample == end)
        {
            changes.push(TransportChange::new(
                (sample - start) as usize,
                Some(*transport),
            ));
            next_change += 1;
        }
        let audio = vec![&silence[..frames]; inputs];
        let schedule = RenderSchedule::default().with_transport(&changes);
        session
            .push(
                RenderInput::new(&audio, frames, &events).with_schedule(schedule),
                |delivery| sink.borrow_mut().accept(delivery.audio),
                || sink.borrow().failure.is_some(),
            )
            .map_err(FileError::Render)?;
        sink.borrow_mut().check()?;
        start = end;
        if last {
            break;
        }
    }
    let (frames, tail, progress) = complete(session, sink, &options.render)?;
    temporary
        .persist(output)
        .map_err(|error| FileError::Write(Box::new(error.error)))?;
    Ok(WavRendered {
        frames,
        tail,
        sample_rate,
        format: options.format,
        latency: progress.latency,
        status: progress.status,
    })
}

#[cfg(test)]
mod tests;
