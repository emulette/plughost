//! One class's chain for the check items, started again after an item that failed, and the
//! signals the items render through it.

use std::path::Path;

use crate::errors::LATENCY_TOO_LONG;

use plughost::{
    AudioBusRole, AudioDirection, AutomationEvent, BlockContext, Chain, Error, Event, Events,
    FailureKind, Layout, PluginKind, PluginRef, ProcessMode, RenderOptions, SpawnOptions,
    TailPolicy, render,
};

pub(super) const BLOCK: usize = 1024;
/// The rate the items that need only one run at, where the plugin takes it.
const USUAL_RATE: f64 = 48_000.0;
/// The longest latency a render makes up for; a plugin reporting more fails the item instead of
/// rendering for hours.
pub(crate) const MAX_LATENCY_SECONDS: f64 = 10.0;

/// Why an item ended early: a chain error, or a latency too long to render, of the checked class
/// or of the class it is compared with.
pub(super) enum ItemError {
    Chain(Error),
    Latency(u32),
    Compared(Box<ItemError>),
}

impl From<Error> for ItemError {
    fn from(error: Error) -> ItemError {
        ItemError::Chain(error)
    }
}

impl ItemError {
    pub(super) fn describe(&self) -> String {
        match self {
            ItemError::Chain(error) => crate::describe(error),
            ItemError::Latency(samples) => format!("{LATENCY_TOO_LONG} ({samples} samples)"),
            ItemError::Compared(error) => format!("the class compared with: {}", error.describe()),
        }
    }
}

pub(super) struct Session<'a> {
    helper: &'a Path,
    plugin: &'a PluginRef,
    options: SpawnOptions,
    chain: Option<Chain>,
    /// Main input and output layouts, as the plugin declares them; `None` for a main bus it does
    /// not have, for the input of instruments, and for both of a plugin checked by the events it
    /// outputs.
    pub buses: (Layout, Layout),
    /// Whether the plugin plays notes, as an instrument or a plugin without audio does, rather
    /// than process tones.
    pub instrument: bool,
    /// Whether the plugin is checked by the events it outputs: it has no audio buses, or it is a
    /// MIDI effect without an audio input and with at most one output, as an Audio Unit MIDI
    /// processor (`aumi`) has to tell its sample rate by, whose audio means nothing.
    pub events_only: bool,
    /// Offline, or realtime once the plugin turned out not to run offline.
    pub mode: ProcessMode,
    /// The first rate the plugin was prepared at, or [`USUAL_RATE`] once it was.
    taken_rate: Option<f64>,
    midi_effect: bool,
}

impl<'a> Session<'a> {
    pub(super) fn new(
        helper: &'a Path,
        plugin: &'a PluginRef,
        options: SpawnOptions,
        kind: PluginKind,
    ) -> Session<'a> {
        Session {
            helper,
            plugin,
            options,
            chain: None,
            buses: (Layout::Stereo, Layout::Stereo),
            instrument: kind == PluginKind::Instrument,
            events_only: false,
            mode: ProcessMode::Offline,
            taken_rate: None,
            midi_effect: kind == PluginKind::MidiEffect,
        }
    }

    /// A session of `plugin`, in helpers started as this session's are.
    pub(super) fn of<'b>(&self, plugin: &'b PluginRef, kind: PluginKind) -> Session<'b>
    where
        'a: 'b,
    {
        Session::new(self.helper, plugin, self.options.clone(), kind)
    }

    /// The plugin the session checks.
    pub(super) fn plugin(&self) -> &'a PluginRef {
        self.plugin
    }

    /// What the plugin takes and gives, once loaded.
    pub(super) fn shape(&self) -> Shape {
        Shape {
            buses: self.buses,
            instrument: self.instrument,
            events_only: self.events_only,
        }
    }

    /// The rate an item that needs only one runs at: 48 kHz, or for a plugin that refused it, the
    /// first one it took.
    pub(super) fn rate(&self) -> f64 {
        self.taken_rate.unwrap_or(USUAL_RATE)
    }

    /// A new chain of the class in a helper of its own.
    pub(super) fn spawn(&self) -> Result<Chain, Error> {
        Chain::spawn(self.helper, &[self.plugin.clone().into()], &self.options)
    }

    /// Starts the session's chain and reads the main layouts the plugin declares. A main bus whose
    /// layout the plugin leaves undeclared is tried as stereo; a plugin checked by its events plays
    /// notes and takes no audio buses.
    pub(super) fn load(&mut self) -> Result<(Layout, Layout), Error> {
        let mut chain = self.spawn()?;
        let buses = chain.audio_buses(0)?;
        let count = |direction| {
            buses
                .iter()
                .filter(|bus| bus.direction == direction)
                .count()
        };
        let audio_free_midi_effect = self.midi_effect
            && count(AudioDirection::Input) == 0
            && count(AudioDirection::Output) <= 1;
        if buses.is_empty() || audio_free_midi_effect {
            self.events_only = true;
            self.instrument = true;
            self.buses = (Layout::None, Layout::None);
        } else {
            self.buses = layouts_of(&buses, self.instrument);
        }
        self.chain = Some(chain);
        Ok(self.buses)
    }

    /// The session's chain, prepared at `sample_rate`; a new one when an earlier item failed.
    pub(super) fn prepare(&mut self, sample_rate: f64) -> Result<&mut Chain, ItemError> {
        let mut chain = match self.chain.take() {
            Some(chain) => chain,
            None => self.spawn()?,
        };
        self.prepare_instance(&mut chain, sample_rate)?;
        if self.taken_rate.is_none() || sample_rate == USUAL_RATE {
            self.taken_rate = Some(sample_rate);
        }
        Ok(self.chain.insert(chain))
    }

    /// Prepares `chain`, an instance of the class, at `sample_rate`, and refuses a latency too long
    /// to render. A plugin that cannot run offline, as a CLAP plugin with a hard realtime
    /// requirement, is prepared for realtime, which only changes what the plugin is told.
    pub(super) fn prepare_instance(
        &mut self,
        chain: &mut Chain,
        sample_rate: f64,
    ) -> Result<(), ItemError> {
        let mut config =
            chain.main_bus_config(sample_rate, BLOCK, self.buses.0, &[self.buses.1])?;
        config.mode = self.mode;
        match chain.prepare_audio(&config) {
            Err(error)
                if self.mode == ProcessMode::Offline
                    && error.kind() == FailureKind::Unsupported =>
            {
                config.mode = ProcessMode::Realtime;
                chain.prepare_audio(&config)?;
                self.mode = ProcessMode::Realtime;
            }
            prepared => {
                prepared?;
            }
        }
        if f64::from(chain.latency()) > MAX_LATENCY_SECONDS * sample_rate {
            return Err(ItemError::Latency(chain.latency()));
        }
        Ok(())
    }

    /// Drops the chain, so that the next item prepares a new one: after a failed item, whose helper
    /// may have crashed or hung, or for an item that needs a fresh instance.
    pub(super) fn discard(&mut self) {
        self.chain = None;
    }
}

/// The main input and output layouts the plugin of the chain's first slot declares, `None` for a
/// main bus it does not have and for the input of an instrument. A main bus whose layout the plugin
/// leaves undeclared is taken as stereo.
pub(crate) fn main_layouts(chain: &mut Chain, instrument: bool) -> Result<(Layout, Layout), Error> {
    Ok(layouts_of(&chain.audio_buses(0)?, instrument))
}

/// The main input and output layouts among `buses`, as [`main_layouts`] gives them.
fn layouts_of(buses: &[plughost::AudioBusInfo], instrument: bool) -> (Layout, Layout) {
    let main = |direction| {
        buses
            .iter()
            .find(|bus| bus.direction == direction && bus.role == AudioBusRole::Main)
            .map_or(Layout::None, |bus| bus.layout.unwrap_or(Layout::Stereo))
    };
    let input = if instrument {
        Layout::None
    } else {
        main(AudioDirection::Input)
    };
    (input, main(AudioDirection::Output))
}

/// Tones of different pitches on each input channel.
pub(super) fn tones(channels: usize, sample_rate: f64, frames: usize) -> Vec<Vec<f32>> {
    (0..channels)
        .map(|channel| {
            let pitch = 440.0 + 110.0 * channel as f64;
            (0..frames)
                .map(|i| {
                    0.25 * (i as f64 * pitch / sample_rate * std::f64::consts::TAU).sin() as f32
                })
                .collect()
        })
        .collect()
}

/// Renders `input`, or for an instrument middle C for the first half, without a tail.
pub(super) fn render_input(
    chain: &mut Chain,
    input: &[Vec<f32>],
    frames: usize,
    instrument: bool,
) -> Result<Vec<Vec<f32>>, Error> {
    Ok(render_all(chain, input, frames, instrument)?.channels)
}

/// Renders middle C for the first half of `frames`, without a tail, and returns the output
/// events.
pub(super) fn render_events(chain: &mut Chain, frames: usize) -> Result<Events, Error> {
    Ok(render_all(chain, &[], frames, true)?.events)
}

/// Renders `input`, or for an instrument middle C for the first half, without a tail, and
/// returns the output audio and events.
fn render_all(
    chain: &mut Chain,
    input: &[Vec<f32>],
    frames: usize,
    instrument: bool,
) -> Result<plughost::Rendered<f32>, Error> {
    let notes = if instrument {
        Events::from_iter([
            Event::note_on(0, 0, 60, 100),
            Event::note_off(frames / 2, 0, 60, 0),
        ])
    } else {
        Events::new()
    };
    let slices: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let options = RenderOptions::new(TailPolicy::Reported, 0.0);
    render(chain, &slices, frames, &notes, &options)
}

/// A second of a plugin's output: its audio, or for a plugin checked by the events it outputs,
/// those events.
#[derive(PartialEq)]
pub(super) enum Output {
    Audio(Vec<Vec<f32>>),
    Events(Events),
}

/// What a session's plugin takes and gives, which says how to render and compare its output.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    buses: (Layout, Layout),
    instrument: bool,
    events_only: bool,
}

/// Renders a second of tones, or of a note, at `sample_rate` into what the plugin's output is
/// compared by.
pub(super) fn render_output(
    chain: &mut Chain,
    shape: Shape,
    sample_rate: f64,
) -> Result<Output, Error> {
    if shape.events_only {
        Ok(Output::Events(render_events(chain, sample_rate as usize)?))
    } else {
        Ok(Output::Audio(render_signal(
            chain,
            shape.buses,
            shape.instrument,
            sample_rate,
            1.0,
        )?))
    }
}

/// Renders `seconds` of tones, or of the instrument's note, at `sample_rate`.
fn render_signal(
    chain: &mut Chain,
    buses: (Layout, Layout),
    instrument: bool,
    sample_rate: f64,
    seconds: f64,
) -> Result<Vec<Vec<f32>>, Error> {
    let frames = (sample_rate * seconds) as usize;
    let input = tones(buses.0.channels(), sample_rate, frames);
    render_input(chain, &input, frames, instrument)
}

/// Processes `seconds` of tones, or of a held note, or of silence, block by block as a stream
/// does, without aligning latency, and returns the output's peak.
pub(super) fn stream(
    chain: &mut Chain,
    buses: (Layout, Layout),
    instrument: bool,
    sample_rate: f64,
    seconds: f64,
    silent: bool,
) -> Result<f64, Error> {
    let input = if silent {
        vec![vec![0.0; BLOCK]; buses.0.channels()]
    } else {
        tones(buses.0.channels(), sample_rate, BLOCK)
    };
    let inputs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
    let mut output = vec![vec![0.0f32; BLOCK]; buses.1.channels()];
    let blocks = (sample_rate * seconds) as usize / BLOCK;
    let mut loudest = 0.0f64;
    for block in 0..blocks {
        let notes = if instrument && !silent && block == 0 {
            Events::from_iter([Event::note_on(0, 0, 60, 100)])
        } else {
            Events::new()
        };
        let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
        chain.process_audio_f32(
            &BlockContext::new(BLOCK),
            &inputs,
            &mut outputs,
            &[],
            &notes,
            &mut Events::for_block(),
        )?;
        loudest = loudest.max(peak(&output));
    }
    Ok(loudest)
}

/// Processes `frames` of `input`, or for an instrument middle C for the first half, block by
/// block in the sizes of `sizes` over and over, without aligning latency, and returns the output.
/// The notes, and `automation`, whose offsets count from the first frame, fall in the blocks that
/// hold their frames, at offsets within those blocks.
pub(crate) fn process_blocks(
    chain: &mut Chain,
    buses: (Layout, Layout),
    instrument: bool,
    input: &[Vec<f32>],
    frames: usize,
    sizes: &[usize],
    automation: &[AutomationEvent],
) -> Result<Vec<Vec<f32>>, Error> {
    let mut output = vec![vec![0.0f32; frames]; buses.1.channels()];
    let mut start = 0;
    for &size in sizes.iter().cycle() {
        if start == frames {
            break;
        }
        let end = (start + size).min(frames);
        let inputs: Vec<&[f32]> = input.iter().map(|channel| &channel[start..end]).collect();
        let mut outputs: Vec<&mut [f32]> = output
            .iter_mut()
            .map(|channel| &mut channel[start..end])
            .collect();
        let mut notes = Vec::new();
        if instrument && start == 0 {
            notes.push(Event::note_on(0, 0, 60, 100));
        }
        if instrument && (start..end).contains(&(frames / 2)) {
            notes.push(Event::note_off(frames / 2 - start, 0, 60, 0));
        }
        let notes = Events::from_iter(notes);
        let changes: Vec<AutomationEvent> = automation
            .iter()
            .filter(|event| (start..end).contains(&event.change.offset))
            .map(|event| {
                let mut change = event.change;
                change.offset -= start;
                AutomationEvent::new(event.slot, change)
            })
            .collect();
        chain.process_audio_f32(
            &BlockContext::new(end - start),
            &inputs,
            &mut outputs,
            &changes,
            &notes,
            &mut Events::for_block(),
        )?;
        start = end;
    }
    Ok(output)
}

pub(crate) fn peak(channels: &[Vec<f32>]) -> f64 {
    channels
        .iter()
        .flatten()
        .map(|sample| f64::from(sample.abs()))
        .fold(0.0, f64::max)
}

/// The largest difference between two renders.
pub(super) fn difference(a: &[Vec<f32>], b: &[Vec<f32>]) -> f64 {
    a.iter()
        .zip(b)
        .flat_map(|(a, b)| a.iter().zip(b).map(|(a, b)| f64::from((a - b).abs())))
        .fold(0.0, f64::max)
}

#[cfg(test)]
mod tests {
    use plughost::AudioBusInfo;

    use super::*;

    #[test]
    fn a_missing_main_bus_has_no_layout_and_an_undeclared_one_is_stereo() {
        let bus = |direction, role, layout| {
            let mut bus = AudioBusInfo::new(0, 0, "bus".to_owned(), direction, role, 2);
            bus.layout = layout;
            bus
        };
        let undeclared = bus(AudioDirection::Input, AudioBusRole::Main, None);
        let sidechain = bus(
            AudioDirection::Input,
            AudioBusRole::Auxiliary,
            Some(Layout::Stereo),
        );
        let mono = bus(
            AudioDirection::Output,
            AudioBusRole::Main,
            Some(Layout::Mono),
        );
        assert_eq!(
            layouts_of(std::slice::from_ref(&undeclared), false),
            (Layout::Stereo, Layout::None)
        );
        assert_eq!(
            layouts_of(&[sidechain, mono], false),
            (Layout::None, Layout::Mono)
        );
    }
}
