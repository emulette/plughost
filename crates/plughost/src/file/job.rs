//! Render jobs: a chain definition with the files it renders and how, in a file that the command
//! line and an agent share.

mod errors;
mod stored;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use plughost_core::{
    AudioBusRole, AudioDirection, AutomationEvent, ChainLayout, Event, EventData, Layout,
    ParameterChange, ParameterInfo,
};

use super::{
    FileInputs, FileOptions, OutputEvents, WavFormat, WavRendered, midi::Song, render_files,
    render_files_with_events, wav_info,
};
use crate::{Chain, ChainDefinition, ChannelAdaptation, ParameterAddress, RenderOptions};
pub use errors::JobError;

/// The schema [`RenderJob::parse`] reads at newest. A job of a later schema is refused, so that
/// a newer version's fields are not dropped unread.
pub const RENDER_JOB_SCHEMA: u32 = 2;

/// The sample rate a chain renders at without one given or an audio file to take it from.
const DEFAULT_SAMPLE_RATE: u32 = 44_100;
/// The longest job file read: room for an inline chain definition's largest states, in base64.
const MAX_JOB_BYTES: usize = 1 << 30;
/// Frames the chain processes per call.
const BLOCK: usize = 1024;
/// The tempo, in quarter notes a minute, of a job that gives none.
const DEFAULT_TEMPO: f64 = 120.0;

/// A render of files through a chain, as [`render_files`] renders them: the chain's definition,
/// the audio and MIDI files it plays, automation, the output and how it is written.
///
/// It is stored as JSON, read as JSON5 by [`Self::parse`] and [`Self::read`]: a file written by
/// hand can have comments. A job needs its `schema`, `chain` and `output`; other fields it leaves
/// out take their defaults, and fields it has that this version does not know are refused.
/// `chain` is the path of a chain definition file, or the definition itself as an object.
///
/// Two jobs are equal when their fields and the directories their relative paths count from are.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct RenderJob {
    /// The chain. Without a layout of its own, the chain takes a stereo input when its first
    /// slot has a main audio input, and each slot gives a stereo
    /// main output if it has one and the next slot, if any, has a main input to take it, and
    /// none otherwise: a MIDI effect before an instrument gives the instrument only events.
    pub chain: ChainDefinition,
    /// The WAV file whose audio feeds the chain, as [`FileInputs::audio`]; a mono or stereo file
    /// feeds a mono or stereo input, a mono file both channels of a stereo one. `None`, the
    /// default, for silence at the chain's input.
    pub audio: Option<PathBuf>,
    /// The Standard MIDI File the chain plays, as [`FileInputs::midi`]; `None` by default.
    pub midi: Option<PathBuf>,
    /// Automation points and modulations, in any order; at one time, in the order given. None by
    /// default.
    pub automation: Vec<AutomationPoint>,
    /// Events played into the chain's event input ports with the MIDI file's messages, in any
    /// order; at one time, after the MIDI file's and in the order given. The render lasts at
    /// least until the last of them. None by default; a job of schema 1 has none.
    pub input_events: Vec<InputEvent>,
    /// The WAV file written.
    pub output: PathBuf,
    /// A Standard MIDI File to write output events to; `None`, the default, for none.
    pub events: Option<JobEvents>,
    /// The chain's sample rate; `None`, the default, for the audio file's, or 44 100 Hz without
    /// one.
    pub sample_rate: Option<u32>,
    /// The output's sample rate, as [`FileOptions::sample_rate`].
    pub output_rate: Option<u32>,
    /// The output's sample format, as [`FileOptions::format`].
    pub format: Option<WavFormat>,
    /// The tail rendered after the input, as [`FileOptions::render`].
    pub render: RenderOptions,
    /// The tempo, in quarter notes a minute, as [`FileOptions::tempo`]; 120 by default.
    pub tempo: f64,
    /// The directory relative paths count from.
    directory: PathBuf,
}

/// Where a [`RenderJob`] writes output events.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct JobEvents {
    /// The Standard MIDI File written, as [`render_files_with_events`] writes it.
    pub file: PathBuf,
    /// The slot whose output events are written, such as a MIDI effect before an instrument;
    /// `None`, the default, for the chain's, the last slot's.
    pub slot: Option<usize>,
}

impl JobEvents {
    /// The chain's output events, written to `file`.
    #[must_use]
    pub fn new(file: impl Into<PathBuf>) -> JobEvents {
        JobEvents {
            file: file.into(),
            slot: None,
        }
    }

    /// Writes the output events of `slot` instead of the chain's.
    #[must_use]
    pub fn with_slot(mut self, slot: usize) -> JobEvents {
        self.slot = Some(slot);
        self
    }
}

/// A parameter's value from a time on, until the parameter's next point, or its modulation from
/// a time on, until its next modulation.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct AutomationPoint {
    /// The slot.
    pub slot: usize,
    /// The parameter, by ID or title as in a chain definition.
    pub parameter: ParameterAddress,
    /// The normalized value, in `0..=1`, or with `modulation` the amount, in `-1..=1`.
    pub value: f64,
    /// When the value is set.
    pub time: AutomationTime,
    /// Whether `value` is an amount the parameter is modulated by, as
    /// [`ParameterChange::modulation`] gives it, rather than its value.
    pub modulation: bool,
}

impl AutomationPoint {
    /// `value` for `parameter` of `slot` from `time` on.
    #[must_use]
    pub fn new(
        slot: usize,
        parameter: ParameterAddress,
        value: f64,
        time: AutomationTime,
    ) -> AutomationPoint {
        AutomationPoint {
            slot,
            parameter,
            value,
            time,
            modulation: false,
        }
    }

    /// `parameter` of `slot` modulated by `amount` from `time` on, as
    /// [`ParameterChange::modulation`] modulates it: only a parameter that takes modulation
    /// does, as a CLAP plugin's may.
    #[must_use]
    pub fn modulation(
        slot: usize,
        parameter: ParameterAddress,
        amount: f64,
        time: AutomationTime,
    ) -> AutomationPoint {
        AutomationPoint {
            modulation: true,
            ..AutomationPoint::new(slot, parameter, amount, time)
        }
    }
}

/// An event a [`RenderJob`] plays into one of the chain's event input ports.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct InputEvent {
    /// When the event is played, timed as an automation point is.
    pub time: AutomationTime,
    /// The chain's event input port; 0 by default.
    pub port: usize,
    data: InputData,
}

/// What an [`InputEvent`] plays: system exclusive bytes it owns, or other data.
#[derive(Clone, Debug, PartialEq)]
enum InputData {
    Event(EventData<'static>),
    SysEx(Vec<u8>),
}

impl InputEvent {
    /// `data` played at `time` on port 0.
    #[must_use]
    pub fn new(time: AutomationTime, data: EventData<'static>) -> InputEvent {
        let data = match data {
            // Held as `sysex` holds it, so that the two are equal.
            EventData::SysEx(bytes) => InputData::SysEx(bytes.to_vec()),
            data => InputData::Event(data),
        };
        InputEvent {
            time,
            port: 0,
            data,
        }
    }

    /// The system exclusive message `bytes`, from its F0 to its F7, played at `time` on port 0.
    #[must_use]
    pub fn sysex(time: AutomationTime, bytes: impl Into<Vec<u8>>) -> InputEvent {
        InputEvent {
            time,
            port: 0,
            data: InputData::SysEx(bytes.into()),
        }
    }

    /// The same event on `port`.
    #[must_use]
    pub fn on_port(self, port: usize) -> InputEvent {
        InputEvent { port, ..self }
    }

    /// What the event plays.
    #[must_use]
    pub fn data(&self) -> EventData<'_> {
        match &self.data {
            InputData::Event(data) => *data,
            InputData::SysEx(bytes) => EventData::SysEx(bytes),
        }
    }
}

/// When an automation point sets its value, counted from the start of the render.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum AutomationTime {
    /// A sample at the chain's rate.
    Sample(u64),
    /// Quarter notes, by the MIDI file's tempo map, or at [`RenderJob::tempo`] without one, and
    /// rounded to the nearest sample.
    Beat(f64),
}

impl RenderJob {
    /// A job rendering through `chain` into `output`, with no inputs and defaults otherwise. Its
    /// relative paths count from the current directory.
    #[must_use]
    pub fn new(chain: ChainDefinition, output: impl Into<PathBuf>) -> RenderJob {
        RenderJob {
            chain,
            audio: None,
            midi: None,
            automation: Vec::new(),
            input_events: Vec::new(),
            output: output.into(),
            events: None,
            sample_rate: None,
            output_rate: None,
            format: None,
            render: RenderOptions::default(),
            tempo: DEFAULT_TEMPO,
            directory: PathBuf::new(),
        }
    }

    /// Reads the JSON5 job `text`, whose relative paths count from `directory`, and the chain
    /// definition file it names, if it names one.
    ///
    /// # Errors
    ///
    /// [`JobError::Syntax`] for text that is not a job: not JSON5, without `schema`, `chain` or
    /// `output`, with a field this version does not know, a `null` one or a value of the wrong
    /// kind, an automation point or events of a slot the chain does not have, a point without
    /// exactly one address, one of a value and a modulation, and one time, with a value outside
    /// `0..=1`, a modulation outside `-1..=1` or a negative beat, an
    /// unknown tail policy or sample format, a tempo not above 0, a negative maximum tail or a
    /// sample rate of 0; for `input_events` in a job of schema 1, and for an input event without
    /// exactly one time, with a negative beat, of an unknown kind or expression, with a field its
    /// kind does not take or without one it needs, or with values outside their ranges. [`JobError::Schema`] for a schema later than
    /// [`RENDER_JOB_SCHEMA`], and [`JobError::Chain`] for a chain definition that cannot be read.
    pub fn parse(text: &str, directory: &Path) -> Result<RenderJob, JobError> {
        stored::parse(text, directory)
    }

    /// Reads the job file at `path`, whose relative paths count from the file's directory.
    ///
    /// # Errors
    ///
    /// [`JobError::Read`] for a file that cannot be read or is longer than 1 GiB, and as
    /// [`Self::parse`].
    pub fn read(path: &Path) -> Result<RenderJob, JobError> {
        let text = crate::read::text_within(path, MAX_JOB_BYTES).map_err(JobError::Read)?;
        RenderJob::parse(&text, path.parent().unwrap_or(Path::new("")))
    }

    /// Adds an automation point.
    #[must_use]
    pub fn with_automation(mut self, point: AutomationPoint) -> RenderJob {
        self.automation.push(point);
        self
    }

    /// Adds an input event.
    #[must_use]
    pub fn with_input_event(mut self, event: InputEvent) -> RenderJob {
        self.input_events.push(event);
        self
    }

    /// The path the job's `path` names, counted from the job's directory when relative.
    fn path(&self, path: &Path) -> PathBuf {
        self.directory.join(path)
    }

    /// Prepares `chain`, opened from the job's chain definition, for the job and renders it:
    /// at the job's sample rate in the chain definition's layout or the job's, with the
    /// events slot among the chain's event output slots, and its automation points found by
    /// one listing of each slot's parameters and timed at the chain's rate.
    ///
    /// # Errors
    ///
    /// [`JobError::Audio`] for an audio file whose header cannot be read or whose channels fit
    /// no stereo or chain input, [`JobError::Parameter`] for a title that no parameter or more
    /// than one has, [`JobError::Prepare`] when the chain cannot list its buses or parameters or
    /// refuses its layout, rate or event output slot, and [`JobError::File`] as [`render_files`]
    /// and [`render_files_with_events`] fail, among them for a beat past the samples a render
    /// counts or one that is not finite or is negative.
    pub fn render(&self, chain: &mut Chain) -> Result<WavRendered, JobError> {
        let audio = self.audio.as_deref().map(|path| self.path(path));
        let midi = self.midi.as_deref().map(|path| self.path(path));
        let info = audio
            .as_deref()
            .map(wav_info)
            .transpose()
            .map_err(JobError::Audio)?;
        let rate = self
            .sample_rate
            .or(info.map(|info| info.sample_rate))
            .unwrap_or(DEFAULT_SAMPLE_RATE);
        let layout = match &self.chain.layout {
            Some(layout) => layout.clone(),
            None => default_layout(chain, self.chain.slots.len())?,
        };
        let channels = match info {
            Some(info) => adaptation(info.channels, layout.input).ok_or(JobError::Audio(
                super::FileError::Channels {
                    file: info.channels,
                    chain: layout.input.channels(),
                },
            ))?,
            None => ChannelAdaptation::Exact,
        };
        let mut config = chain
            .main_bus_config(f64::from(rate), BLOCK, layout.input, &layout.outputs)
            .map_err(chain_error)?;
        let source = match self.events.as_ref().and_then(|events| events.slot) {
            Some(slot) => {
                config = config.with_event_output_slots(vec![slot]);
                OutputEvents::Slot(slot)
            }
            None => OutputEvents::Chain,
        };
        chain.prepare_audio(&config).map_err(chain_error)?;
        let (automation, events) = match self.song(midi.as_deref(), rate)? {
            Some(song) => (
                self.automation_events(chain, &song)?,
                self.timed_events(&song)?,
            ),
            None => (Vec::new(), Vec::new()),
        };

        let inputs = FileInputs {
            audio: audio.as_deref(),
            midi: midi.as_deref(),
            automation: &automation,
            events: &events,
        };
        let options = FileOptions {
            channels,
            sample_rate: self.output_rate,
            format: self.format,
            render: self.render,
            layout: layout.outputs.last().copied(),
            tempo: self.tempo,
            ..FileOptions::default()
        };
        let output = self.path(&self.output);
        match &self.events {
            Some(events) => render_files_with_events(
                chain,
                &inputs,
                &output,
                &self.path(&events.file),
                source,
                &options,
            ),
            None => render_files(chain, &inputs, &output, &options),
        }
        .map_err(JobError::File)
    }

    /// The song that times beats at `rate`: the MIDI file's tempo map, or the job's tempo. None
    /// for a job that times nothing.
    fn song(&self, midi: Option<&Path>, rate: u32) -> Result<Option<Song>, JobError> {
        if self.automation.is_empty() && self.input_events.is_empty() {
            return Ok(None);
        }
        let tempo = super::combined::quarter_length(self.tempo).map_err(JobError::File)?;
        match midi {
            Some(path) => {
                let bytes = crate::read::within(path, super::MAX_MIDI_FILE_BYTES)
                    .map_err(|error| JobError::File(super::FileError::Midi(Box::new(error))))?;
                Song::read(&bytes, rate, tempo)
            }
            None => Song::fixed(rate, tempo),
        }
        .map(Some)
        .map_err(JobError::File)
    }

    /// The sample at which `time` falls, by `song`'s tempo map.
    fn sample(time: AutomationTime, song: &Song) -> Result<u64, JobError> {
        match time {
            AutomationTime::Sample(sample) => Ok(sample),
            AutomationTime::Beat(beat) => song.beat_sample(beat).map_err(JobError::File),
        }
    }

    /// The job's input events, each at its sample by `song`, in time order.
    fn timed_events(&self, song: &Song) -> Result<Vec<Event<'_>>, JobError> {
        let mut timed = Vec::with_capacity(self.input_events.len());
        for event in &self.input_events {
            let sample = Self::sample(event.time, song)?;
            let offset = usize::try_from(sample).map_err(|_| {
                JobError::File(super::FileError::Render(crate::Error::Input {
                    slot: None,
                    error: crate::InputError::Events,
                }))
            })?;
            timed.push(Event::new(offset, event.data()).on_port(event.port));
        }
        // Stable, so events at one time keep the order they were given in.
        timed.sort_by_key(|event| event.offset);
        Ok(timed)
    }

    /// The job's automation for `chain`, timed by `song`, in time order.
    fn automation_events(
        &self,
        chain: &mut Chain,
        song: &Song,
    ) -> Result<Vec<AutomationEvent>, JobError> {
        let mut listings: HashMap<usize, Vec<ParameterInfo>> = HashMap::new();
        let mut timed = Vec::with_capacity(self.automation.len());
        for point in &self.automation {
            let id = match &point.parameter {
                ParameterAddress::Id(id) => *id,
                ParameterAddress::Title(title) => {
                    let listing = match listings.entry(point.slot) {
                        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::hash_map::Entry::Vacant(entry) => entry.insert(
                            chain
                                .parameters(point.slot)
                                .map_err(chain_error)?
                                .into_iter()
                                .map(|(info, _)| info)
                                .collect(),
                        ),
                    };
                    ParameterInfo::find_by_title(listing.iter(), title)
                        .map_err(|error| JobError::Parameter {
                            slot: point.slot,
                            title: title.clone(),
                            error,
                        })?
                        .id
                }
            };
            let sample = Self::sample(point.time, song)?;
            timed.push((sample, point.slot, id, point.value, point.modulation));
        }
        // Stable, so points at one time keep the order they were given in.
        timed.sort_by_key(|(sample, ..)| *sample);
        timed
            .into_iter()
            .map(|(sample, slot, id, value, modulation)| {
                let offset = usize::try_from(sample).map_err(|_| {
                    JobError::File(super::FileError::Render(crate::Error::Input {
                        slot: Some(slot),
                        error: crate::InputError::Automation,
                    }))
                })?;
                let change = if modulation {
                    ParameterChange::modulation(id, offset, value)
                } else {
                    ParameterChange::new(id, offset, value)
                };
                Ok(AutomationEvent::new(slot, change))
            })
            .collect()
    }
}

fn chain_error(error: crate::Error) -> JobError {
    JobError::Prepare(error)
}

/// A stereo input when the first slot has a main audio input, and for each
/// slot a stereo main output if it has one and the next slot, if any, a main input to take it.
fn default_layout(chain: &mut Chain, slots: usize) -> Result<ChainLayout, JobError> {
    let mut mains = Vec::with_capacity(slots);
    for slot in 0..slots {
        let buses = chain.audio_buses(slot).map_err(chain_error)?;
        let main = |direction| {
            buses
                .iter()
                .any(|bus| bus.direction == direction && bus.role == AudioBusRole::Main)
        };
        mains.push((main(AudioDirection::Input), main(AudioDirection::Output)));
    }
    let stereo = |on: bool| if on { Layout::Stereo } else { Layout::None };
    let input = stereo(mains.first().is_some_and(|(input, _)| *input));
    let mut layout = ChainLayout::uniform(input, 0);
    layout.outputs = (0..slots)
        .map(|slot| {
            let taken = mains.get(slot + 1).is_none_or(|(input, _)| *input);
            stereo(mains[slot].1 && taken)
        })
        .collect();
    Ok(layout)
}

/// How a file of `channels` channels feeds an input in `layout`, if it can.
fn adaptation(channels: usize, layout: Layout) -> Option<ChannelAdaptation> {
    match (channels, layout.channels()) {
        (file, chain) if file == chain => Some(ChannelAdaptation::Exact),
        (1, 2) => Some(ChannelAdaptation::MonoToStereo),
        (2, 1) => Some(ChannelAdaptation::StereoToMono),
        _ => None,
    }
}
