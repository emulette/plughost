//! `plughost render`: renders a WAV file through a plugin, in a helper, into another WAV file. The
//! file is converted to the plugin's sample rate on the way in and back on the way out; the output
//! is aligned with the input, and the plugin's tail follows it until the output falls silent.

use std::io::Write;
use std::path::{Path, PathBuf};

use plughost::file::{WavFormat, WavOptions, render_wav, wav_info};
use plughost::{Chain, ChannelAdaptation, Layout, PluginKind, RenderStatus, SpawnOptions};

use crate::errors::{
    CHAIN, INPUT_CHANNELS, INPUT_FILE, INSTRUMENT_RENDER, NO_CLASS, NO_STATE_FILE, RENDER,
    SCAN_FAILED,
};
use crate::target::{Dialogs, Discovery, Target, discover};
use crate::{Exit, ToolError, state};

/// Frames the chain processes per call.
const BLOCK: usize = 1024;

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
    /// The mono or stereo WAV file to render
    input: PathBuf,
    /// The WAV file to write, which may be the input
    output: PathBuf,
    /// Render with the class with this ID; the first class otherwise
    #[arg(long, value_name = "ID")]
    class: Option<String>,
    /// A state file, as `plughost run` saves, to restore the plugin from before rendering
    #[arg(long, value_name = "FILE")]
    state: Option<PathBuf>,
    /// The sample rate the plugin runs at; the input's by default
    #[arg(long, value_name = "HZ", value_parser = clap::value_parser!(u32).range(1..))]
    sample_rate: Option<u32>,
    /// The output's sample rate; the input's by default
    #[arg(long, value_name = "HZ", value_parser = clap::value_parser!(u32).range(1..))]
    output_rate: Option<u32>,
    /// The output's sample format; the input's by default. Integer formats round without dither
    #[arg(long, value_enum)]
    format: Option<Format>,
}

pub fn render(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let info = wav_info(&arguments.input).map_err(|error| ToolError::new(INPUT_FILE, &error))?;
    let channels = match info.channels {
        1 => ChannelAdaptation::MonoToStereo,
        2 => ChannelAdaptation::Exact,
        other => return Err(ToolError::message(format!("{INPUT_CHANNELS} {other}"))),
    };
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
    if plugin_info.kind == PluginKind::Instrument {
        return Err(ToolError::message(INSTRUMENT_RENDER.to_owned()));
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
    let sample_rate = arguments.sample_rate.unwrap_or(info.sample_rate);
    let config = chain
        .main_bus_config(
            f64::from(sample_rate),
            BLOCK,
            Layout::Stereo,
            &[Layout::Stereo],
        )
        .map_err(chain_error)?;
    chain.prepare_audio(&config).map_err(chain_error)?;
    let mut options = WavOptions::default();
    options.channels = channels;
    options.sample_rate = arguments.output_rate;
    options.format = arguments.format.map(|format| match format {
        Format::Int8 => WavFormat::Int8,
        Format::Int16 => WavFormat::Int16,
        Format::Int24 => WavFormat::Int24,
        Format::Int32 => WavFormat::Int32,
        Format::Float32 => WavFormat::Float32,
    });
    let rendered = render_wav(&mut chain, &arguments.input, &arguments.output, &options)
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
