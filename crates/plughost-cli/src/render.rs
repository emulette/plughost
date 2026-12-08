//! `plughost render`: renders a WAV file through an effect, or plays a Standard MIDI File through an
//! instrument, in a helper, into a WAV file. A WAV file is converted to the plugin's sample rate on
//! the way in and back on the way out, and the output is aligned with the input; a MIDI file's
//! notes sound at their times. The plugin's tail follows until the output falls silent.

use std::io::Write;
use std::path::{Path, PathBuf};

use plughost::file::{MidiOptions, WavFormat, WavOptions, render_midi, render_wav, wav_info};
use plughost::{Chain, ChannelAdaptation, Layout, PluginKind, RenderStatus, SpawnOptions};

use crate::errors::{
    CHAIN, EFFECT_MIDI, INPUT_CHANNELS, INPUT_FILE, INSTRUMENT_RENDER, LAYOUT_CHANNELS, NO_CLASS,
    NO_STATE_FILE, RENDER, SCAN_FAILED, UNKNOWN_LAYOUT,
};
use crate::target::{Dialogs, Discovery, Target, discover};
use crate::{Exit, ToolError, state};

/// Frames the chain processes per call.
const BLOCK: usize = 1024;
/// The rate an instrument plays a MIDI file at unless `--sample-rate` gives another.
const MIDI_SAMPLE_RATE: u32 = 44_100;

#[derive(Clone, Copy, clap::ValueEnum)]
enum Format {
    Int8,
    Int16,
    Int24,
    Int32,
    Float32,
}

#[derive(clap::Args)]
pub struct Arguments {
    /// A `.vst3`, `.clap`, or `.component` bundle, or `au:<class ID>` for a registered Audio Unit
    target: Target,
    /// The WAV file to render through an effect, or a `.mid` or `.midi` Standard MIDI File to
    /// play through an instrument
    input: PathBuf,
    /// The WAV file to write, which may be the input
    output: PathBuf,
    /// Render with the class with this ID; the first class otherwise
    #[arg(long, value_name = "ID")]
    class: Option<String>,
    /// A state file, as `plughost run` saves, to restore the plugin from before rendering
    #[arg(long, value_name = "FILE")]
    state: Option<PathBuf>,
    /// The sample rate the plugin runs at; the WAV input's, or 44100 Hz for a MIDI file, by
    /// default
    #[arg(long, value_name = "HZ", value_parser = clap::value_parser!(u32).range(1..))]
    sample_rate: Option<u32>,
    /// The output's sample rate; the WAV input's, or the plugin's for a MIDI file, by default
    #[arg(long, value_name = "HZ", value_parser = clap::value_parser!(u32).range(1..))]
    output_rate: Option<u32>,
    /// The output's sample format; the WAV input's, or int24 for a MIDI file, by default. Integer
    /// formats round without dither
    #[arg(long, value_enum)]
    format: Option<Format>,
    /// The plugin's main input and output layout, such as `mono`, `stereo` or `surround51`; by
    /// default stereo for a mono, stereo or MIDI input, and otherwise the first layout with the
    /// WAV input's channels
    #[arg(long, value_name = "NAME", value_parser = layout)]
    layout: Option<Layout>,
}

/// A layout with channels, named as [`Layout::name`] gives it.
fn layout(name: &str) -> Result<Layout, String> {
    Layout::from_name(name)
        .filter(|layout| *layout != Layout::None)
        .ok_or_else(|| {
            let names: Vec<&str> = Layout::ALL
                .iter()
                .filter(|layout| **layout != Layout::None)
                .map(|layout| layout.name())
                .collect();
            format!("{UNKNOWN_LAYOUT} {}", names.join(", "))
        })
}

/// How a WAV file of `channels` channels feeds a plugin in `layout`, if it can.
fn adaptation(channels: usize, layout: Layout) -> Option<ChannelAdaptation> {
    match (channels, layout.channels()) {
        (file, plugin) if file == plugin => Some(ChannelAdaptation::Exact),
        (1, 2) => Some(ChannelAdaptation::MonoToStereo),
        (2, 1) => Some(ChannelAdaptation::StereoToMono),
        _ => None,
    }
}

pub fn render(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let midi = arguments
        .input
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("mid") || extension.eq_ignore_ascii_case("midi")
        });
    // A WAV input's rate and channels; a MIDI file has neither, and is read once the plugin is
    // ready, so one that cannot be opened is reported before the plugin loads.
    let wav = if midi {
        std::fs::File::open(&arguments.input)
            .map_err(|error| ToolError::new(INPUT_FILE, &error))?;
        None
    } else {
        let info =
            wav_info(&arguments.input).map_err(|error| ToolError::new(INPUT_FILE, &error))?;
        let channels = info.channels;
        // A file of more channels names its layout in its channel mask, if it names one.
        let layout = arguments.layout.or(match channels {
            1 | 2 => Some(Layout::Stereo),
            other => info.layout.or(Layout::for_channels(other)),
        });
        let Some(layout) = layout else {
            return Err(ToolError::message(format!("{INPUT_CHANNELS} {channels}")));
        };
        let Some(adaptation) = adaptation(channels, layout) else {
            return Err(ToolError::message(format!(
                "{LAYOUT_CHANNELS} {layout} has {}, the file {channels}",
                layout.channels()
            )));
        };
        Some((info.sample_rate, layout, adaptation))
    };
    let layout = wav.map_or(
        arguments.layout.unwrap_or(Layout::Stereo),
        |(_, layout, _)| layout,
    );
    let discovery = discover(
        helper,
        &arguments.target,
        arguments.class.as_deref(),
        None,
        Dialogs::Answered,
    )?;
    let classes = match discovery {
        Discovery::Found(classes) => classes,
        Discovery::Failed(detail) => {
            return Err(ToolError::message(format!("{SCAN_FAILED}: {detail}")));
        }
    };
    let (plugin, plugin_info) = classes
        .into_iter()
        .next()
        .ok_or_else(|| ToolError::message(NO_CLASS.to_owned()))?;
    match (midi, plugin_info.kind) {
        (false, PluginKind::Instrument) => {
            return Err(ToolError::message(INSTRUMENT_RENDER.to_owned()));
        }
        (true, PluginKind::Effect) => return Err(ToolError::message(EFFECT_MIDI.to_owned())),
        _ => {}
    }
    let slot = match &arguments.state {
        Some(path) => match state::slot(&plugin, path)? {
            (slot, true) => slot,
            (_, false) => {
                return Err(ToolError::message(format!(
                    "{NO_STATE_FILE} {}",
                    path.display()
                )));
            }
        },
        None => plughost::ChainSlot::new(plugin.clone()),
    };

    let chain_error = |error: plughost::Error| ToolError::new(CHAIN, &error);
    let mut chain = Chain::spawn(helper, &[slot], &SpawnOptions::default()).map_err(chain_error)?;
    let sample_rate = arguments
        .sample_rate
        .unwrap_or(wav.map_or(MIDI_SAMPLE_RATE, |(rate, _, _)| rate));
    let config = chain
        .main_bus_config(
            f64::from(sample_rate),
            BLOCK,
            if midi { Layout::None } else { layout },
            &[layout],
        )
        .map_err(chain_error)?;
    chain.prepare_audio(&config).map_err(chain_error)?;
    let format = arguments.format.map(|format| match format {
        Format::Int8 => WavFormat::Int8,
        Format::Int16 => WavFormat::Int16,
        Format::Int24 => WavFormat::Int24,
        Format::Int32 => WavFormat::Int32,
        Format::Float32 => WavFormat::Float32,
    });
    let rendered = match wav {
        Some((_, _, channels)) => {
            let mut options = WavOptions::default();
            options.channels = channels;
            options.sample_rate = arguments.output_rate;
            options.format = format;
            options.layout = Some(layout);
            render_wav(&mut chain, &arguments.input, &arguments.output, &options)
        }
        None => {
            let mut options = MidiOptions::default();
            options.sample_rate = arguments.output_rate;
            options.layout = Some(layout);
            if let Some(format) = format {
                options.format = format;
            }
            render_midi(&mut chain, &arguments.input, &arguments.output, &options)
        }
    }
    .map_err(|error| ToolError::new(RENDER, &error))?;

    let mut line = format!(
        "{} | {} | {}\nrendered {} frames at {} Hz to {}, through the plugin at {sample_rate} Hz with its latency of {} frames removed",
        plugin_info.name,
        plugin_info.vendor,
        plugin.id().class_id(),
        rendered.frames,
        rendered.sample_rate,
        arguments.output.display(),
        rendered.latency,
    );
    if rendered.status == RenderStatus::TailLimit {
        line.push_str("; the tail was cut at its maximum length before the output fell silent");
    }
    let _ = writeln!(out, "{line}");
    Ok(Exit::Passed)
}
