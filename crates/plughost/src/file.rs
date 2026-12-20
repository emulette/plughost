//! WAV files in and out of a chain, and Standard MIDI Files played through one, with the `file`
//! feature: [`render_wav`] renders a WAV file through a prepared chain into another file,
//! [`render_midi`] plays a MIDI file through a chain, such as an instrument, into a WAV file,
//! [`render_midi_with_events`] also writes the chain's output events to another MIDI file,
//! [`render_files`] and [`render_files_with_events`] play a WAV file, a MIDI file and automation
//! through a chain together, and [`read_wav`] reads a file at the rate an application plays at.
//!
//! WAV files are read as RIFF files, whose sizes are counted in 32 bits, or as RF64 files, whose
//! `ds64` chunk counts them in 64. An output whose data fits a RIFF file, up to 4 GiB, is written
//! as one, and a longer output as an RF64 file.
//!
//! [`render_wav`] reads and writes a block at a time, so it never holds a long file whole. A file
//! whose rate differs from the chain's is converted to the chain's rate on the way in, and the
//! output to the rate asked for on the way out, with an FFT resampler whose output is aligned with
//! its input, to within half a sample for rates with few common factors.
//! The render follows the rules of [`RenderSession`]: the chain's latency is removed, so the output
//! is aligned with the input, and the tail after the input is rendered by
//! [`RenderSession::finish`]'s rules.

mod combined;
mod errors;
#[cfg(any(test, fuzzing))]
pub(crate) mod fuzz;
mod job;
mod midi;
mod resample;
mod wav;

use std::cell::RefCell;
use std::path::Path;

pub use errors::FileError;
pub use job::{
    AutomationPoint, AutomationTime, InputEvent, JobError, JobEvents, RENDER_JOB_SCHEMA, RenderJob,
};

use crate::{
    AutomationEvent, Chain, ChannelAdaptation, Delivery, Error, Event, Events, Layout, Process,
    RenderInput, RenderOptions, RenderProgress, RenderSession, RenderStatus,
};
use resample::Resample;

/// Frames read from the input at a time.
const BLOCK: usize = 4096;
/// The longest MIDI file read, refused as [`FileError::Midi`] past it. Each message of about three
/// bytes is held as some 50 bytes once read, so this bounds a song to a few GiB of memory; a whole
/// album of ordinary songs takes a few megabytes.
const MAX_MIDI_FILE_BYTES: usize = 64 << 20;

/// A WAV file's sample format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WavFormat {
    /// 8-bit integers, stored unsigned.
    Int8,
    /// 16-bit integers.
    Int16,
    /// 24-bit integers.
    Int24,
    /// 32-bit integers.
    Int32,
    /// 32-bit floats.
    Float32,
}

/// How [`render_wav`] reads, renders and writes.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct WavOptions {
    /// How the file's channels feed the chain's input channels: [`ChannelAdaptation::Exact`] for a
    /// file with as many channels as the input, [`ChannelAdaptation::MonoToStereo`] for a mono file
    /// into a stereo input, [`ChannelAdaptation::StereoToMono`] for a stereo file into a mono
    /// input. The default is `Exact`. The output file has the chain's output channels.
    pub channels: ChannelAdaptation,
    /// The output's sample rate; the input's when `None`, the default.
    pub sample_rate: Option<u32>,
    /// The output's sample format; the input's when `None`, the default. Integer formats round to
    /// the nearest step, without dither, and clip at full scale.
    pub format: Option<WavFormat>,
    /// The tail rendered after the input; [`RenderOptions::default`] by default.
    pub render: RenderOptions,
    /// The layout of the chain's output, whose speakers the output's channel mask names; when
    /// `None`, the default, the first layout with as many channels ([`Layout::for_channels`]). A
    /// layout whose channels are not all WAV speakers, such as an ambisonic one, names none.
    pub layout: Option<Layout>,
}

impl Default for WavOptions {
    fn default() -> WavOptions {
        WavOptions {
            channels: ChannelAdaptation::Exact,
            sample_rate: None,
            format: None,
            render: RenderOptions::default(),
            layout: None,
        }
    }
}

/// How [`render_midi`] and [`render_midi_with_events`] render and write.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct MidiOptions {
    /// The output's sample rate; the chain's when `None`, the default.
    pub sample_rate: Option<u32>,
    /// The output's sample format; [`WavFormat::Int24`] by default. Integer formats round to the
    /// nearest step, without dither, and clip at full scale.
    pub format: WavFormat,
    /// The tail rendered after the song; [`RenderOptions::default`] by default.
    pub render: RenderOptions,
    /// The layout of the chain's output, as [`WavOptions::layout`].
    pub layout: Option<Layout>,
}

impl Default for MidiOptions {
    fn default() -> MidiOptions {
        MidiOptions {
            sample_rate: None,
            format: WavFormat::Int24,
            render: RenderOptions::default(),
            layout: None,
        }
    }
}

/// What [`render_files`] and [`render_files_with_events`] play through a chain: a WAV file, a
/// Standard MIDI File, automation and events, each of which may be left out. The default has
/// none of them.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct FileInputs<'a> {
    /// The WAV file whose audio feeds the chain's input, read as [`render_wav`] reads it; `None`,
    /// the default, for silence.
    pub audio: Option<&'a Path>,
    /// The Standard MIDI File whose messages go to the chain's event input ports as
    /// [`FileOptions::midi_ports`] says and whose tempo map times the render, read as
    /// [`render_midi`] reads it; `None`, the default, for no messages and [`FileOptions::tempo`]
    /// throughout.
    pub midi: Option<&'a Path>,
    /// Automation points, each offset a sample at the chain's rate counted from the start of the
    /// render, in nondecreasing offset order and before the end of the longer of the audio and
    /// the song; empty by default. A point holds its value until the next point for its
    /// parameter, as in [`RenderSchedule::automation`](crate::RenderSchedule::automation).
    pub automation: &'a [AutomationEvent],
    /// Events played into the chain's event input ports with the MIDI file's messages, each
    /// offset a sample at the chain's rate counted from the start of the render, in
    /// nondecreasing offset order; empty by default. The render lasts at least until the last of
    /// them, and at one sample the MIDI file's messages come first.
    pub events: &'a [Event<'a>],
}

/// How [`render_files`] and [`render_files_with_events`] read, render and write.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct FileOptions {
    /// How the audio file's channels feed the chain's input channels, as
    /// [`WavOptions::channels`]; [`ChannelAdaptation::Exact`] by default. Without an audio file
    /// the chain's input takes silence.
    pub channels: ChannelAdaptation,
    /// The output's sample rate; when `None`, the default, the audio file's, or the chain's
    /// without one.
    pub sample_rate: Option<u32>,
    /// The output's sample format; when `None`, the default, the audio file's, or
    /// [`WavFormat::Int24`] without one. Integer formats round to the nearest step, without
    /// dither, and clip at full scale.
    pub format: Option<WavFormat>,
    /// The tail rendered after the input; [`RenderOptions::default`] by default.
    pub render: RenderOptions,
    /// The layout of the chain's output, as [`WavOptions::layout`].
    pub layout: Option<Layout>,
    /// The tempo, in quarter notes a minute, before the MIDI file's first tempo, so throughout
    /// a render without a MIDI file or with one that sets none; 120 by default. It is rounded to
    /// the nearest whole microseconds a quarter note, as a Standard MIDI File holds it, which
    /// must come to from 1 to 16 777 215, and the render plays at the tempo of those
    /// microseconds. So tempos above about 3.5763 and up to 120 000 000 quarter notes a minute
    /// are accepted, and play at from about 3.5763 to 60 000 000: 90 000 000, for instance,
    /// plays at 60 000 000.
    pub tempo: f64,
    /// Which of the chain's event input ports the MIDI file's messages go to;
    /// [`MidiPorts::First`], port 0, by default.
    pub midi_ports: MidiPorts,
}

/// Which of a chain's event input ports a MIDI file's messages go to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum MidiPorts {
    /// Port 0, from every track.
    #[default]
    First,
    /// The port of each message's track's index, counted from 0 in the file's order: track 0,
    /// which in a multitrack file usually holds the tempo map alone, to port 0, track 1 to port
    /// 1, and so on. A chain has at most [`MAX_EVENT_PORTS`](crate::MAX_EVENT_PORTS) event input
    /// ports, so with a tempo track first, that many less one tracks of messages reach it.
    Tracks,
}

impl Default for FileOptions {
    fn default() -> FileOptions {
        FileOptions {
            channels: ChannelAdaptation::Exact,
            sample_rate: None,
            format: None,
            render: RenderOptions::default(),
            layout: None,
            tempo: 120.0,
            midi_ports: MidiPorts::First,
        }
    }
}

/// Which of a chain's output events [`render_midi_with_events`] and [`render_files_with_events`]
/// write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OutputEvents {
    /// The chain's event outputs, the last slot's collected output ports: the events
    /// [`Delivery::events`] carries.
    Chain,
    /// The output events of the chain's slot of this index, which must be one of the prepared
    /// [`RoutedChainConfig::event_output_slots`](crate::RoutedChainConfig::event_output_slots):
    /// its events in [`Delivery::slot_events`]. In a chain of a MIDI effect before an instrument,
    /// the effect's events are its slot's; the instrument, the last slot, has none.
    Slot(usize),
}

/// What [`render_wav`], [`render_midi`], [`render_midi_with_events`], [`render_files`] or
/// [`render_files_with_events`] wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct WavRendered {
    /// Frames in the output file: the input's or the song's, the longer of them for
    /// [`render_files`], and the tail's, at the output's rate.
    pub frames: u64,
    /// The frames of [`frames`](Self::frames) after the input or the song ends: the tail, at the
    /// output's rate. Rounding to the output's rate counts a frame the end falls within as the
    /// input's.
    pub tail: u64,
    /// The output's sample rate.
    pub sample_rate: u32,
    /// The output's sample format.
    pub format: WavFormat,
    /// The chain's latency removed from the output, in frames at the chain's rate.
    pub latency: u32,
    /// The chain's sample rate, which [`latency`](Self::latency) counts at.
    pub chain_rate: u32,
    /// [`RenderStatus::Complete`], or [`RenderStatus::TailLimit`] when a
    /// [`TailPolicy::UntilSilence`](crate::TailPolicy::UntilSilence) tail reached its maximum.
    pub status: RenderStatus,
    /// The chain's output events, and those of its chosen slots, that the latency put before the
    /// start of the output, which are at its first frame instead, whether or not an events file
    /// was written ([`RenderProgress::early_events`](crate::RenderProgress::early_events)); 0
    /// for a render without MIDI.
    pub early_events: usize,
    /// The output events the events file left out, having no form a Standard MIDI File holds:
    /// note expressions other than pressure, note parameters, system messages other than song
    /// position, clock, start, continue and stop, and packets of groups other than 0, of system
    /// exclusive data split over several packets, or of messages MIDI 1.0 does not have. 0
    /// without an events file.
    pub events_left_out: usize,
}

/// What a WAV file holds, as [`wav_info`] reads it from its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct WavInfo {
    /// Channels per frame.
    pub channels: usize,
    /// Frames per second.
    pub sample_rate: u32,
    /// The samples' format.
    pub format: WavFormat,
    /// Frames in the file.
    pub frames: u64,
    /// The layout whose speakers the file's channel mask names; `None` for a file without one, as
    /// mono and stereo files of up to 16 bits are, or whose mask names no layout's speakers.
    pub layout: Option<Layout>,
}

/// Reads the header of the WAV file at `path`: what an application chooses the chain's layout
/// and rate from before [`render_wav`].
///
/// # Errors
///
/// [`FileError::Read`] for a file that cannot be read and [`FileError::Format`] for one in none of
/// the [`WavFormat`]s.
pub fn wav_info(path: &Path) -> Result<WavInfo, FileError> {
    let reader = wav::Reader::open(path)?;
    Ok(WavInfo {
        channels: reader.channels(),
        sample_rate: reader.sample_rate(),
        format: reader.format(),
        frames: reader.frames(),
        layout: reader.layout(),
    })
}

/// Renders the WAV file `input` through `chain` into the WAV file `output`, and returns what it
/// wrote.
///
/// The chain must be prepared for `f32` audio at a whole-number sample rate, and is not reset
/// first: reset it before rendering independent files with one chain. The input is converted to
/// the chain's rate and its channels fed to the chain's input as `options.channels` says. The
/// output, the chain's output channels, is converted to `options.sample_rate` and written in
/// `options.format`. It is written to a temporary file next to `output` that replaces `output`
/// once complete, so a failed render leaves `output` as it was, and `output` may be `input`.
///
/// # Errors
///
/// [`FileError::Read`] for an input that cannot be read, [`FileError::Format`] for one in none of
/// the [`WavFormat`]s, [`FileError::Channels`] for channels that do not fit the chain's input,
/// [`FileError::NoOutput`] for a chain without audio outputs, [`FileError::OutputLayout`] for an
/// output layout of other than the chain's output channels, [`FileError::SampleRate`] for a rate
/// that cannot be converted, [`FileError::Render`] for the chain's errors and
/// [`FileError::Write`] for an output that cannot be written or grows longer than an RF64 file,
/// whose sizes are counted in 64 bits, holds.
pub fn render_wav(
    chain: &mut Chain,
    input: &Path,
    output: &Path,
    options: &WavOptions,
) -> Result<WavRendered, FileError> {
    render_with(chain, input, output, options)
}

/// Plays the Standard MIDI File `input` through `chain` into the WAV file `output`, and returns
/// what it wrote.
///
/// The chain must be prepared for `f32` audio at a whole-number sample rate, and is not reset
/// first. A file of type 0 or 1 plays its tracks together, with its division in ticks per
/// quarter note or in SMPTE frames; a track damaged partway plays up to the damage. Every
/// track's channel messages and complete system exclusive messages go, in time order and on their
/// own channels, to the chain's event input port 0; a system exclusive message divided into
/// packets or with a status byte inside, escape events and meta events are left out. Each message
/// falls on the sample nearest its time, counted exactly from the start by the file's tempos,
/// which apply to every track, at 120 quarter notes a minute in 4/4 until the first. The
/// transport plays throughout, and gives each block its sample, quarter note, bar, tempo and
/// time signature; a time signature change starts a bar, and bars count from 0. Audio inputs the
/// chain has take silence. The song lasts until the track that ends last ends, or until just
/// after the last message, and the tail follows it by `options.render`. The chain's latency is
/// removed, so each message's sound starts at its time. The output, the chain's output channels,
/// is converted to `options.sample_rate` and written in `options.format`, to a temporary file
/// next to `output` that replaces `output` once complete.
///
/// # Errors
///
/// [`FileError::Midi`] for an input that cannot be read or is longer than 64 MiB, is not a
/// Standard MIDI File, is of type 2, has a damaged header, tempo or time signature, lasts longer
/// than the output file holds, or reaches 2^32 quarter notes or more bars than an `i32` counts,
/// [`FileError::NoOutput`] for a chain without audio outputs, [`FileError::OutputLayout`] for an
/// output layout of other than its output channels, [`FileError::SampleRate`] for a rate that
/// cannot be converted, [`FileError::Render`] with
/// [`InputError::EventPort`](crate::InputError::EventPort) for messages to a chain without an
/// event input, before the render starts, and [`FileError::Render`] for the chain's errors, among them
/// messages on one sample past
/// [`MAX_BLOCK_EVENTS`](crate::MAX_BLOCK_EVENTS) or
/// [`MAX_BLOCK_SYSEX_BYTES`](crate::MAX_BLOCK_SYSEX_BYTES) system exclusive bytes, and
/// [`FileError::Write`] for an output that cannot be written or that, with its tail, grows longer
/// than an RF64 file holds.
pub fn render_midi(
    chain: &mut Chain,
    input: &Path,
    output: &Path,
    options: &MidiOptions,
) -> Result<WavRendered, FileError> {
    let ports = event_inputs(chain);
    midi::render(chain, input, output, None, options, ports)
}

/// [`render_midi`], also writing the chain's output events that `source` names to the Standard
/// MIDI File `events`.
///
/// The events are those the chain processed through the song, the latency after it and the
/// tail, in a type 1 file with the input's division: its first track holds the input's tempo
/// and time signature events, from every track, and track `1 + port` the events of each output
/// port the source collects ([`SlotEventConfig::outputs`](crate::SlotEventConfig::outputs) of
/// its slot), empty or not; a source that collects none has the first track only. MIDI 1.0
/// messages and system exclusive messages are written as they are, song position, clock, start,
/// continue and stop in escape events, and notes and note expressions in their MIDI 1.0 form
/// ([`EventData::to_midi`](crate::EventData::to_midi)); an expression without one is left out.
/// Where two events of a track are further apart than a track event's delta of 2^28 - 1 ticks
/// counts, an empty text event falls every 2^28 - 1 ticks between them.
///
/// Events are aligned with the audio file, as [`Delivery`] gives them: each is at the sample of
/// the output the audio its slot produced with it reaches, the chain's latency removed as from
/// the audio, and one the latency would put before the start of the song is at its first sample
/// ([`WavRendered::early_events`] counts them). A message that one plugin of 480 samples'
/// latency passes straight through is written 480 samples before the message's own time, beside
/// the audio the plugin produced with it, while one the chain's input routes to a later slot
/// waits there for the latency before that slot, as audio does, and stays at its own time. Each
/// event's tick is the one nearest its sample by the input's tempo map, so a tick and a sample
/// agree only to within the rounding of either. The events end where processing ends, not where
/// the audio does: under [`TailPolicy::UntilSilence`](crate::TailPolicy::UntilSilence) the file
/// may hold events of the last processed block past the end of the audio, and events the chain
/// would produce after the cut are not rendered. The notes and pedals the events still hold end
/// on the last frame of the audio, as [`crate::render`] ends them, so the file leaves no note
/// on. Like the output, the file is written to a temporary file next to `events`, made before
/// the render starts, that replaces `events` once the render is complete, after `output` is
/// replaced.
///
/// # Errors
///
/// As [`render_midi`], also, before the render starts, [`FileError::EventSlot`] for an
/// [`OutputEvents::Slot`] that is not one of the chain's event output slots and
/// [`FileError::Write`] for an `events` that names the same file as `output`, however the paths
/// spell it, or next to which no temporary file can be made; after it, [`FileError::Midi`] for an
/// output event past 2^64 - 1 ticks, which only output of years at the shortest tempo and the
/// finest division reaches, and [`FileError::Write`] for an events file that cannot be written. A
/// failure to replace `events` leaves `output` already replaced.
pub fn render_midi_with_events(
    chain: &mut Chain,
    input: &Path,
    output: &Path,
    events: &Path,
    source: OutputEvents,
    options: &MidiOptions,
) -> Result<WavRendered, FileError> {
    let (chosen, ports) = event_sources(chain, source);
    let file = midi::EventFile {
        path: events,
        source,
        chosen: &chosen,
        ports,
    };
    let ports = event_inputs(chain);
    midi::render(chain, input, output, Some(&file), options, ports)
}

/// Plays the files and automation of `inputs` through `chain` together into the WAV file
/// `output`, and returns what it wrote.
///
/// The chain must be prepared for `f32` audio at a whole-number sample rate, and is not reset
/// first. The audio file feeds the chain's input as in [`render_wav`], converted to the chain's
/// rate and its channels fed as `options.channels` says; without one, audio inputs the chain has
/// take silence. The MIDI file's messages go to the chain's event input port 0 as in
/// [`render_midi`], or to the ports `options.midi_ports` says, each on the sample nearest its
/// time by the file's tempo map, which runs at `options.tempo` before its first tempo. The transport plays throughout, from sample 0 of the
/// audio and the song, and gives each block its sample, quarter note, bar, tempo and time
/// signature by that tempo map; without a MIDI file it is at `options.tempo` in 4/4 throughout.
/// Each automation point applies from its sample, and each of `inputs.events` plays at its
/// sample, after the song's messages at that sample. The input lasts as long as the longest of
/// the audio, the song and the events up to the last of them; the others go on as silence or
/// without messages, and the tail follows it by `options.render`. The chain's latency is removed, so the output is aligned with the
/// audio and each message's sound starts at its time. The output, the chain's output channels,
/// is converted to `options.sample_rate` and written in `options.format`, to a temporary file
/// next to `output` that replaces `output` once complete, so a failed render leaves `output` as
/// it was, and `output` may be the audio file.
///
/// # Errors
///
/// Before the render starts: [`FileError::NoOutput`] for a chain without audio outputs,
/// [`FileError::OutputLayout`] for an output layout of other than its output channels,
/// [`FileError::SampleRate`] for a rate that cannot be converted, [`FileError::Tempo`] for an
/// `options.tempo` a Standard MIDI File does not hold, [`FileError::Read`],
/// [`FileError::Format`] and [`FileError::Channels`] for an audio file [`render_wav`] refuses,
/// [`FileError::Midi`] for a MIDI file [`render_midi`] refuses, [`FileError::Render`] with
/// [`InputError::Automation`](crate::InputError::Automation) for automation out of order or
/// at or past the end of the input, [`FileError::Render`] with
/// [`InputError::Events`](crate::InputError::Events) for events out of offset order,
/// [`FileError::Render`] with [`InputError::EventPort`](crate::InputError::EventPort) for a
/// message or input event on a port the chain does not have, as from a track past its event
/// input ports with [`MidiPorts::Tracks`], [`FileError::Render`] with
/// [`InputError::Transport`](crate::InputError::Transport) for an input longer than the
/// transport counts in quarter notes or bars at its tempo map, and [`FileError::Render`] with the
/// chain's error for
/// automation it does not take, such as a parameter that is not automatable. While it renders,
/// [`FileError::Read`] for an audio file damaged past its header, [`FileError::Render`]
/// for the chain's errors, among them messages and automation points on one sample past
/// [`MAX_BLOCK_EVENTS`](crate::MAX_BLOCK_EVENTS) or
/// [`MAX_BLOCK_SYSEX_BYTES`](crate::MAX_BLOCK_SYSEX_BYTES) system exclusive bytes, and
/// [`FileError::Write`] for an output that cannot be written or grows longer than an RF64 file
/// holds.
pub fn render_files(
    chain: &mut Chain,
    inputs: &FileInputs<'_>,
    output: &Path,
    options: &FileOptions,
) -> Result<WavRendered, FileError> {
    let ports = event_inputs(chain);
    combined::render(chain, inputs, output, None, options, ports)
}

/// [`render_files`], also writing the chain's output events that `source` names to the Standard
/// MIDI File `events`.
///
/// The file is written as [`render_midi_with_events`] writes it, with the render's tempo map:
/// the MIDI file's division, its tempo and time signature events, from every track, and, for an
/// `options.tempo` other than 120 quarter notes a minute and a MIDI file that sets no tempo at
/// its start, a tempo event of `options.tempo` at tick 0. Without a MIDI file the division is
/// 960 ticks a quarter note. Events are aligned with the audio file, as [`Delivery`] gives them,
/// each at the tick nearest its sample. Like the output, the file is written to a
/// temporary file next to `events`, made before the render starts, that replaces `events` once
/// the render is complete, after `output` is replaced.
///
/// # Errors
///
/// As [`render_files`], and as [`render_midi_with_events`] for the events file and its source.
pub fn render_files_with_events(
    chain: &mut Chain,
    inputs: &FileInputs<'_>,
    output: &Path,
    events: &Path,
    source: OutputEvents,
    options: &FileOptions,
) -> Result<WavRendered, FileError> {
    let (chosen, ports) = event_sources(chain, source);
    let file = midi::EventFile {
        path: events,
        source,
        chosen: &chosen,
        ports,
    };
    let ports = event_inputs(chain);
    combined::render(chain, inputs, output, Some(&file), options, ports)
}

/// The prepared chain's event input ports, or `None` for a chain not prepared, which fails as
/// the render begins.
fn event_inputs(chain: &Chain) -> Option<usize> {
    chain.prepared_config().map(|config| config.event_inputs)
}

/// The prepared chain's event output slots, and the output ports `source` collects.
fn event_sources(chain: &Chain, source: OutputEvents) -> (Vec<usize>, usize) {
    let config = chain.prepared_config();
    let chosen = config.map_or_else(Vec::new, |config| config.event_output_slots.clone());
    let ports = config.map_or(0, |config| match source {
        OutputEvents::Chain => config.event_outputs(),
        OutputEvents::Slot(slot) => config
            .slots
            .get(slot)
            .map_or(0, |slot| slot.events.outputs.len()),
    });
    (chosen, ports)
}

/// Reads the WAV file at `path` as planar audio, one vector per channel, converted to
/// `sample_rate`.
///
/// # Errors
///
/// [`FileError::Read`] for a file that cannot be read, [`FileError::Format`] for one in none of
/// the [`WavFormat`]s, and [`FileError::SampleRate`] for a rate of zero.
pub fn read_wav(path: &Path, sample_rate: u32) -> Result<Vec<Vec<f32>>, FileError> {
    let mut reader = wav::Reader::open(path)?;
    let channels = reader.channels();
    let mut resample = Resample::new(reader.sample_rate(), sample_rate, channels)?;
    let mut block = vec![Vec::new(); channels];
    let mut audio = vec![Vec::new(); channels];
    let mut append = |piece: &[&[f32]]| {
        for (channel, samples) in audio.iter_mut().zip(piece) {
            channel.extend_from_slice(samples);
        }
        Ok(())
    };
    while reader.read(BLOCK, &mut block)? > 0 {
        let slices: Vec<&[f32]> = block.iter().map(Vec::as_slice).collect();
        resample.push(&slices, &mut append)?;
    }
    resample.finish(&mut append)?;
    Ok(audio)
}

/// Checks that a file of `file` channels feeds a chain's `chain` input channels with
/// `adaptation`.
fn fits_channels(
    adaptation: ChannelAdaptation,
    file: usize,
    chain: usize,
) -> Result<(), FileError> {
    let fits = match adaptation {
        ChannelAdaptation::Exact => file == chain,
        ChannelAdaptation::MonoToStereo => file == 1 && chain == 2,
        ChannelAdaptation::StereoToMono => file == 2 && chain == 1,
        _ => false,
    };
    if fits {
        Ok(())
    } else {
        Err(FileError::Channels { file, chain })
    }
}

/// Checks that `layout`, if any, has the chain's `outputs` channels.
fn output_layout(layout: Option<Layout>, outputs: usize) -> Result<(), FileError> {
    match layout {
        Some(layout) if layout.channels() != outputs => Err(FileError::OutputLayout {
            layout,
            chain: outputs,
        }),
        _ => Ok(()),
    }
}

/// [`render_wav`] for any processor with plughost's error, which the tests render through
/// without a helper.
fn render_with<P: Process<f32, Error = Error>>(
    processor: &mut P,
    input: &Path,
    output: &Path,
    options: &WavOptions,
) -> Result<WavRendered, FileError> {
    // An unprepared chain has no rate or channels to check the file against.
    processor.begin_render().map_err(FileError::Render)?;
    processor
        .set_mpe(options.render.mpe)
        .map_err(FileError::Render)?;
    let mut reader = wav::Reader::open(input)?;
    let file_channels = reader.channels();
    let inputs = processor.input_channels();
    fits_channels(options.channels, file_channels, inputs)?;
    let outputs = processor.output_channels();
    if outputs == 0 {
        return Err(FileError::NoOutput);
    }
    output_layout(options.layout, outputs)?;
    let chain_rate = whole_rate(processor.sample_rate())?;
    let sample_rate = options.sample_rate.unwrap_or(reader.sample_rate());
    let format = options.format.unwrap_or(reader.format());
    let mut to_chain = Resample::new(reader.sample_rate(), chain_rate, inputs)?;
    let from_chain = Resample::new(chain_rate, sample_rate, outputs)?;

    let temporary = temporary_beside(output)?;
    let sink = RefCell::new(Sink {
        resample: from_chain,
        writer: wav::Writer::new(
            temporary.as_file(),
            outputs,
            options.layout,
            sample_rate,
            format,
        )?,
        failure: None,
    });

    let mut session = RenderSession::new(processor).map_err(FileError::Render)?;
    let events = Events::new();
    let mut feed = |piece: &[&[f32]]| {
        let frames = piece.first().map_or(0, |channel| channel.len());
        session
            .push(
                RenderInput::new(piece, frames, &events),
                |delivery| sink.borrow_mut().accept(delivery.audio),
                || sink.borrow().failure.is_some(),
            )
            .map_err(FileError::Render)?;
        sink.borrow_mut().check()
    };
    let mut block = vec![Vec::new(); file_channels];
    let mut adapted = vec![Vec::new(); inputs];
    loop {
        let frames = reader.read(BLOCK, &mut block)?;
        if frames == 0 {
            break;
        }
        adapt(options.channels, &block, &mut adapted);
        let slices: Vec<&[f32]> = adapted.iter().map(Vec::as_slice).collect();
        to_chain.push(&slices, &mut feed)?;
    }
    to_chain.finish(&mut feed)?;
    // Windows replaces no file another handle has open, and `output` may be `input`.
    drop(reader);
    let (frames, tail, progress) = complete(session, sink, &options.render, |_| {})?;
    temporary
        .persist(output)
        .map_err(|error| FileError::Write(Box::new(error.error)))?;
    Ok(WavRendered {
        frames,
        tail,
        sample_rate,
        format,
        latency: progress.latency,
        chain_rate,
        status: progress.status,
        early_events: 0,
        events_left_out: 0,
    })
}

/// A chain's rate as a whole number of hertz, which the resampler converts.
fn whole_rate(rate: f64) -> Result<u32, FileError> {
    if rate.fract() != 0.0 || !(1.0..=f64::from(u32::MAX)).contains(&rate) {
        return Err(FileError::SampleRate(rate));
    }
    Ok(rate as u32)
}

/// Renders the session's tail into the sink, passing each delivery to `delivered` too, and
/// completes the output, and returns its frames and the tail's progress.
fn complete<P: Process<f32, Error = Error>>(
    mut session: RenderSession<'_, f32, P>,
    sink: RefCell<Sink<'_>>,
    render: &RenderOptions,
    mut delivered: impl FnMut(&Delivery<'_, f32>),
) -> Result<(u64, u64, RenderProgress), FileError> {
    let progress = session
        .finish(
            render,
            |delivery| {
                sink.borrow_mut().accept(delivery.audio);
                delivered(&delivery);
            },
            || sink.borrow().failure.is_some(),
        )
        .map_err(FileError::Render)?;
    sink.borrow_mut().check()?;
    let Sink {
        mut resample,
        mut writer,
        ..
    } = sink.into_inner();
    resample.finish(&mut |piece| writer.write(piece))?;
    let frames = writer.finalize()?;
    // The resampler took every aligned frame the session delivered: the input's, then the tail's.
    let body = resample.consumed().saturating_sub(progress.tail as u64);
    let tail = frames.saturating_sub(resample.at_output(body));
    Ok((frames, tail, progress))
}

/// A temporary file in `output`'s directory, with the permissions `output` has, or a new file's.
fn temporary_beside(output: &Path) -> Result<tempfile::NamedTempFile, FileError> {
    let write = |error: std::io::Error| FileError::Write(Box::new(error));
    // A temporary file is made for its owner alone; the output is an ordinary file, which the
    // umask narrows.
    #[cfg(unix)]
    let builder = {
        let mut builder = tempfile::Builder::new();
        builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
        builder
    };
    #[cfg(not(unix))]
    let builder = tempfile::Builder::new();
    let temporary = builder
        .tempfile_in(output.parent().unwrap_or(Path::new("")))
        .map_err(write)?;
    if let Ok(existing) = std::fs::metadata(output) {
        std::fs::set_permissions(temporary.path(), existing.permissions()).map_err(write)?;
    }
    Ok(temporary)
}

/// Feeds the file's channels to the chain's input channels as the adaptation says.
fn adapt(adaptation: ChannelAdaptation, file: &[Vec<f32>], chain: &mut [Vec<f32>]) {
    for channel in chain.iter_mut() {
        channel.clear();
    }
    match adaptation {
        ChannelAdaptation::StereoToMono => chain[0].extend(
            file[0]
                .iter()
                .zip(&file[1])
                .map(|(left, right)| 0.5 * (left + right)),
        ),
        ChannelAdaptation::MonoToStereo => {
            for channel in chain.iter_mut() {
                channel.extend_from_slice(&file[0]);
            }
        }
        _ => {
            for (channel, samples) in chain.iter_mut().zip(file) {
                channel.extend_from_slice(samples);
            }
        }
    }
}

/// Where the chain's output goes: converted to the output's rate and written. The render's
/// delivery cannot fail, so the first failure is kept here and stops the render.
struct Sink<'a> {
    resample: Resample,
    writer: wav::Writer<'a>,
    failure: Option<FileError>,
}

impl Sink<'_> {
    fn accept(&mut self, audio: &[&[f32]]) {
        if self.failure.is_some() {
            return;
        }
        let writer = &mut self.writer;
        if let Err(error) = self.resample.push(audio, &mut |piece| writer.write(piece)) {
            self.failure = Some(error);
        }
    }

    fn check(&mut self) -> Result<(), FileError> {
        self.failure.take().map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests;
