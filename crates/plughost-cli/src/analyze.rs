//! `plughost analyze`: measures a WAV file's loudness and peaks, compares it with another to
//! null them, and measures a plugin's latency.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ebur128::{Channel, EbuR128, Mode};
use plughost::file::{read_wav, wav_info};
use serde::Serialize;

use crate::check::{MAX_LATENCY_SECONDS, peak, process_blocks};
use crate::errors::{
    ANALYZE_NOTHING, FOLDERS_WITHOUT_PLUGIN, INPUT_FILE, LATENCY_TOO_LONG, LOUDNESS,
    NOT_FINITE_FILE, NULL_AND, NULL_CHANNELS, NULL_MISMATCH, WRITE,
};
use crate::json::{self, Class, Output};
use crate::open::{BLOCK, Plugin};
use crate::{Exit, ToolError};

/// The schema of `analyze --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

/// The rate the plugin's latency is measured at.
const RATE: u32 = 48_000;

#[derive(clap::Args)]
pub struct Arguments {
    #[command(flatten)]
    plugin: Plugin,
    /// Measure this WAV file's loudness and peaks
    #[arg(long, value_name = "FILE")]
    file: Option<PathBuf>,
    /// Compare `--file` with this WAV file, sample by sample, to null them
    #[arg(long, value_name = "FILE", requires = "file")]
    against: Option<PathBuf>,
    /// Print the result as JSON
    #[arg(long)]
    json: bool,
}

impl Arguments {
    pub fn json(&self) -> bool {
        self.json
    }
}

/// A WAV file's measurements.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Measured {
    pub path: String,
    pub sample_rate: u32,
    pub channels: usize,
    pub frames: u64,
    /// Integrated loudness, EBU R 128, in LUFS; `null` for a file too quiet or shorter than
    /// 400 ms.
    pub loudness: Option<f64>,
    /// The largest true peak of any channel, in dBTP; `null` for silence.
    pub true_peak: Option<f64>,
    /// The largest sample of any channel, in dBFS; `null` for silence.
    pub sample_peak: Option<f64>,
}

/// Two files compared sample by sample.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Compared {
    pub against: String,
    /// The largest difference between two samples at the same frame of a channel, the shorter
    /// file taken as silent past its end, linear.
    pub difference: f64,
    /// `difference` in dBFS; `null` when it is 0.
    pub difference_db: Option<f64>,
    /// Whether every sample is the same, bit for bit.
    pub null: bool,
}

/// A plugin's latency.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Latency {
    pub class: Class,
    pub slot: usize,
    pub sample_rate: u32,
    /// The latency the chain reports, in samples.
    pub reported: u32,
    /// Where an impulse comes out loudest, in samples; `null` for a chain without a main input
    /// and output, such as an instrument, or one that gives no output for it.
    pub measured: Option<usize>,
}

/// What `analyze` measured: each part `None` when not asked for.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Analysis {
    pub file: Option<Measured>,
    pub compared: Option<Compared>,
    pub latency: Option<Latency>,
}

fn decibels(linear: f64) -> Option<f64> {
    (linear > 0.0).then(|| 20.0 * linear.log10())
}

/// A WAV file's rate, channels and frames.
struct Audio {
    path: PathBuf,
    sample_rate: u32,
    channels: Vec<Vec<f32>>,
    frames: u64,
}

fn read(path: &Path) -> Result<Audio, ToolError> {
    let info = wav_info(path).map_err(|error| ToolError::new(INPUT_FILE, &error))?;
    let channels =
        read_wav(path, info.sample_rate).map_err(|error| ToolError::new(INPUT_FILE, &error))?;
    if channels.iter().flatten().any(|sample| !sample.is_finite()) {
        return Err(ToolError::message(format!(
            "{NOT_FINITE_FILE}: {}",
            path.display()
        )));
    }
    Ok(Audio {
        path: path.to_owned(),
        sample_rate: info.sample_rate,
        channels,
        frames: info.frames,
    })
}

/// Measures `audio`. Channels past the sixth, which EBU R 128 does not place, count as surround
/// channels, as the back and side channels of 7.1 are.
fn measure(audio: &Audio) -> Result<Measured, ToolError> {
    let loudness_error = |error: ebur128::Error| ToolError::new(LOUDNESS, &error);
    let count = audio.channels.len() as u32;
    let mut meter = EbuR128::new(count, audio.sample_rate, Mode::I | Mode::TRUE_PEAK)
        .map_err(loudness_error)?;
    for channel in 6..count {
        let surround = if channel % 2 == 0 {
            Channel::LeftSurround
        } else {
            Channel::RightSurround
        };
        meter
            .set_channel(channel, surround)
            .map_err(loudness_error)?;
    }
    let planar: Vec<&[f32]> = audio.channels.iter().map(Vec::as_slice).collect();
    meter
        .add_frames_planar_f32(&planar)
        .map_err(loudness_error)?;
    let loudness = meter.loudness_global().map_err(loudness_error)?;
    let mut true_peak = 0.0f64;
    for channel in 0..count {
        true_peak = true_peak.max(meter.true_peak(channel).map_err(loudness_error)?);
    }
    Ok(Measured {
        path: audio.path.display().to_string(),
        sample_rate: audio.sample_rate,
        channels: audio.channels.len(),
        frames: audio.frames,
        loudness: loudness.is_finite().then_some(loudness),
        true_peak: decibels(true_peak),
        sample_peak: decibels(peak(&audio.channels)),
    })
}

/// Compares `audio` with `against`, which must have the same channels and rate.
fn compare(audio: &Audio, mut against: Audio) -> Result<Compared, ToolError> {
    if audio.sample_rate != against.sample_rate || audio.channels.len() != against.channels.len() {
        return Err(ToolError::message(format!(
            "{NULL_MISMATCH}: {} {NULL_CHANNELS} {} {NULL_AND} {} {NULL_CHANNELS} {} Hz",
            audio.channels.len(),
            audio.sample_rate,
            against.channels.len(),
            against.sample_rate
        )));
    }
    let frames = audio
        .channels
        .iter()
        .chain(&against.channels)
        .map(Vec::len)
        .max()
        .unwrap_or(0);
    for channel in &mut against.channels {
        channel.resize(frames, 0.0);
    }
    let mut difference = 0.0f64;
    let mut null = true;
    for (mine, theirs) in audio.channels.iter().zip(&against.channels) {
        let padded = mine.iter().copied().chain(std::iter::repeat(0.0));
        for (mine, theirs) in padded.zip(theirs) {
            null &= mine.to_bits() == theirs.to_bits();
            difference = difference.max(f64::from((mine - theirs).abs()));
        }
    }
    Ok(Compared {
        against: against.path.display().to_string(),
        difference,
        difference_db: decibels(difference),
        null,
    })
}

/// Measures the latency of the chain `plugin` names, from its input to its output: an impulse
/// one block in, so that a plugin that fades in when it starts processing passes it whole.
pub fn latency(helper: &Path, plugin: &Plugin) -> Result<Latency, ToolError> {
    let mut opened = plugin.find(helper)?.open(helper, None, &[])?;
    let layout = opened.prepare(f64::from(RATE))?;
    let reported = opened.chain.latency();
    if f64::from(reported) > MAX_LATENCY_SECONDS * f64::from(RATE) {
        return Err(ToolError::message(format!(
            "{LATENCY_TOO_LONG} ({reported} samples)"
        )));
    }
    let output = layout
        .outputs
        .last()
        .copied()
        .unwrap_or(plughost::Layout::None);
    let measured = if layout.input.channels() == 0 || output.channels() == 0 {
        None
    } else {
        let frames = BLOCK + reported as usize + RATE as usize;
        let mut input = vec![vec![0.0f32; frames]; layout.input.channels()];
        for channel in &mut input {
            channel[BLOCK] = 1.0;
        }
        let rendered = process_blocks(
            &mut opened.chain,
            (layout.input, output),
            false,
            &input,
            frames,
            &[BLOCK],
            &[],
        )
        .map_err(|error| ToolError::new(crate::errors::CHAIN, &error))?;
        let loudest = rendered
            .iter()
            .flat_map(|channel| channel.iter().map(|sample| sample.abs()).enumerate())
            .fold((0, 0.0f32), |loudest, (frame, level)| {
                if level > loudest.1 {
                    (frame, level)
                } else {
                    loudest
                }
            });
        (loudest.1 > 0.0).then(|| loudest.0.saturating_sub(BLOCK))
    };
    Ok(Latency {
        class: opened.class.clone(),
        slot: opened.slot,
        sample_rate: RATE,
        reported,
        measured,
    })
}

/// Measures `file`, compares it with `against`, and measures the latency of `plugin`, each
/// when given.
pub fn analysis(
    helper: &Path,
    file: Option<&Path>,
    against: Option<&Path>,
    plugin: Option<&Plugin>,
) -> Result<Analysis, ToolError> {
    let audio = file.map(read).transpose()?;
    Ok(Analysis {
        file: audio.as_ref().map(measure).transpose()?,
        compared: match (&audio, against) {
            (Some(audio), Some(against)) => Some(compare(audio, read(against)?)?),
            _ => None,
        },
        latency: plugin.map(|plugin| latency(helper, plugin)).transpose()?,
    })
}

pub fn analyze(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let plugin = &arguments.plugin;
    let named = plugin.target.is_some() || plugin.chain.is_some();
    if !named {
        if arguments.file.is_none() {
            return Err(ToolError::message(ANALYZE_NOTHING.to_owned()));
        }
        if plugin.class.is_some() {
            return Err(ToolError::message(FOLDERS_WITHOUT_PLUGIN.to_owned()));
        }
        plugin.folders.unused(FOLDERS_WITHOUT_PLUGIN)?;
    }
    let analysis = analysis(
        helper,
        arguments.file.as_deref(),
        arguments.against.as_deref(),
        named.then_some(plugin),
    )?;
    let written = if arguments.json {
        json::write(OUTPUT, &analysis, out)
    } else {
        write_analysis(&analysis, out)
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

fn level(value: Option<f64>, unit: &str, none: &str) -> String {
    value.map_or(none.to_owned(), |value| format!("{value:.2} {unit}"))
}

fn write_analysis(analysis: &Analysis, out: &mut dyn Write) -> io::Result<()> {
    if let Some(file) = &analysis.file {
        writeln!(
            out,
            "{}: {} channel{} at {} Hz, {} frames",
            file.path,
            file.channels,
            if file.channels == 1 { "" } else { "s" },
            file.sample_rate,
            file.frames
        )?;
        let loudness = level(file.loudness, "LUFS", "not measured, too quiet or short");
        writeln!(out, "  loudness     {loudness}")?;
        writeln!(
            out,
            "  true peak    {}",
            level(file.true_peak, "dBTP", "silent")
        )?;
        writeln!(
            out,
            "  sample peak  {}",
            level(file.sample_peak, "dBFS", "silent")
        )?;
    }
    if let Some(compared) = &analysis.compared {
        if compared.null {
            writeln!(out, "nulls with {}", compared.against)?;
        } else {
            writeln!(
                out,
                "differs from {} by up to {}",
                compared.against,
                level(compared.difference_db, "dBFS", "nothing")
            )?;
        }
    }
    if let Some(latency) = &analysis.latency {
        writeln!(
            out,
            "{} | {} | {}",
            latency.class.name, latency.class.vendor, latency.class.id
        )?;
        let measured = latency
            .measured
            .map_or("not measured".to_owned(), |frames| {
                format!("{frames} samples measured")
            });
        writeln!(
            out,
            "  latency {} samples reported, {measured}, at {} Hz",
            latency.reported, latency.sample_rate
        )?;
    }
    Ok(())
}
