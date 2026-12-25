//! `plughost analyze`: measures a WAV file's loudness and peaks, compares it with another to
//! null them, and measures a plugin's latency, its aliasing, and the time it takes to process
//! silence with subnormal numbers kept.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use ebur128::{Channel, EbuR128, Mode};
use plughost::file::{read_wav, wav_info};
use plughost::{Layout, SpawnOptions};
use serde::Serialize;

use crate::check::{MAX_LATENCY_SECONDS, peak, process_blocks};
use crate::errors::{FOLDERS_WITHOUT_PLUGIN, INPUT_FILE, LATENCY_TOO_LONG, WRITE};
use crate::json::{self, Class, Output};
use crate::open::{BLOCK, Opened, Plugin};
use crate::{Exit, ToolError};

/// The schema of `analyze --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub(crate) const OUTPUT: Output = Output {
    schema: 1,
    stable: false,
};

/// The rate a plugin is measured at.
const RATE: u32 = 48_000;
/// The two tones the aliasing measurement plays, in Hz, each at [`TONE_LEVEL`]: their second
/// harmonics and their sum lie past the Nyquist frequency, and every product of them falls on a
/// whole multiple of 500 Hz.
const TONES: [u32; 2] = [18_500, 19_500];
const TONE_LEVEL: f64 = 0.5;
/// The highest order of the tones' products the aliasing measurement tells apart.
const ORDER: i32 = 9;
/// The seconds of signal, and then of silence, the silence measurement processes.
const SILENCE_SECONDS: u32 = 10;
/// The silence measurement's signal for an effect: a 1 kHz sine at a quarter of full scale.
const SIGNAL_HZ: f64 = 1000.0;
const SIGNAL_LEVEL: f64 = 0.25;

#[derive(clap::Args)]
pub(crate) struct Arguments {
    #[command(flatten)]
    plugin: Plugin,
    /// Measure this WAV file's loudness and peaks
    #[arg(long, value_name = "FILE")]
    file: Option<PathBuf>,
    /// Compare `--file` with this WAV file, sample by sample, to null them
    #[arg(long, value_name = "FILE", requires = "file")]
    against: Option<PathBuf>,
    /// Measure the plugin's aliasing: what it folds back below the Nyquist frequency of two
    /// tones at 18.5 and 19.5 kHz
    #[arg(long)]
    aliasing: bool,
    /// Measure the time the plugin takes to process 10 seconds of silence after 10 seconds of
    /// signal, with subnormal numbers kept rather than flushed to zero
    #[arg(long)]
    silence: bool,
    /// Print the result as JSON
    #[arg(long)]
    json: bool,
}

impl Arguments {
    pub(crate) fn json(&self) -> bool {
        self.json
    }
}

/// A WAV file's measurements.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Measured {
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
pub(crate) struct Compared {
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
pub(crate) struct Latency {
    pub class: Class,
    pub slot: usize,
    pub sample_rate: u32,
    /// The latency the chain reports, in samples.
    pub reported: u32,
    /// Where an impulse comes out loudest, in samples; `null` for a chain without a main input
    /// and output, such as an instrument, or one that gives no output for it.
    pub measured: Option<usize>,
}

/// A plugin's aliasing: what it makes of two tones at 18.5 and 19.5 kHz, each at half scale, at
/// 48 kHz.
/// The levels are of sines, in dBFS, from the second second of output after the latency, through
/// a Hann window, on the output channel that folds the most. Each is `null` for a chain without
/// a main input and output, as an instrument, or one that outputs none of it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Aliasing {
    pub class: Class,
    pub slot: usize,
    pub sample_rate: u32,
    /// The tones played, in Hz.
    pub tones_hz: [u32; 2],
    /// The two tones in the output, together.
    pub tones_db: Option<f64>,
    /// The products of the tones, up to the ninth order, that lie past the Nyquist frequency and
    /// fold back below it, together, leaving out those that fall where a product below it lies.
    pub folded_db: Option<f64>,
    /// The loudest of them, in Hz.
    pub loudest_folded_hz: Option<u32>,
    /// The loudest of them.
    pub loudest_folded_db: Option<f64>,
}

/// The time a plugin takes to process silence after a signal, with subnormal numbers kept: the
/// tails of filters and reverbs decay into them, which costs a plugin that does not flush them
/// itself. Times are in milliseconds of wall-clock time, the helper's round trips included.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Silence {
    pub class: Class,
    pub slot: usize,
    pub sample_rate: u32,
    /// Frames in each block processed.
    pub block: usize,
    /// The seconds of signal, and then of silence.
    pub seconds: u32,
    /// The time the signal took: a 1 kHz sine at a quarter of full scale, or for an instrument a
    /// note held for half of it.
    pub signal_ms: f64,
    /// The time the silence after it took.
    pub silence_ms: f64,
    /// `silence_ms` over `signal_ms`; `null` when the signal took no time the clock could tell.
    pub ratio: Option<f64>,
}

/// What `analyze` measured: each part `None` when not asked for.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Analysis {
    pub file: Option<Measured>,
    pub compared: Option<Compared>,
    pub latency: Option<Latency>,
    pub aliasing: Option<Aliasing>,
    pub silence: Option<Silence>,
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
            "the file has NaN or infinite samples: {}",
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

/// How loud a stretch of audio is.
#[derive(Clone, Copy, Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Levels {
    /// The integrated loudness (EBU R 128) in LUFS; null for audio with no part above the absolute
    /// gate, as silence and audio shorter than 400 ms.
    pub loudness: Option<f64>,
    /// The true peak in dBTP; null for silence.
    pub true_peak: Option<f64>,
    /// The highest sample in dBFS; null for silence.
    pub sample_peak: Option<f64>,
}

/// Measures planar `channels` at `sample_rate`. Channels past the sixth, which EBU R 128 does not place, count as surround
/// channels, as the back and side channels of 7.1 are.
pub(crate) fn levels(channels: &[Vec<f32>], sample_rate: u32) -> Result<Levels, ToolError> {
    let loudness_error = |error: ebur128::Error| {
        ToolError::new("could not measure the loudness or the true peak", &error)
    };
    let count = channels.len() as u32;
    let mut meter =
        EbuR128::new(count, sample_rate, Mode::I | Mode::TRUE_PEAK).map_err(loudness_error)?;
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
    let planar: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
    meter
        .add_frames_planar_f32(&planar)
        .map_err(loudness_error)?;
    let loudness = meter.loudness_global().map_err(loudness_error)?;
    let mut true_peak = 0.0f64;
    for channel in 0..count {
        true_peak = true_peak.max(meter.true_peak(channel).map_err(loudness_error)?);
    }
    Ok(Levels {
        loudness: loudness.is_finite().then_some(loudness),
        true_peak: decibels(true_peak),
        sample_peak: decibels(peak(channels)),
    })
}

fn measure(audio: &Audio) -> Result<Measured, ToolError> {
    let levels = levels(&audio.channels, audio.sample_rate)?;
    Ok(Measured {
        path: audio.path.display().to_string(),
        sample_rate: audio.sample_rate,
        channels: audio.channels.len(),
        frames: audio.frames,
        loudness: levels.loudness,
        true_peak: levels.true_peak,
        sample_peak: levels.sample_peak,
    })
}

/// Compares `audio` with `against`, which must have the same channels and rate.
fn compare(audio: &Audio, mut against: Audio) -> Result<Compared, ToolError> {
    if audio.sample_rate != against.sample_rate || audio.channels.len() != against.channels.len() {
        return Err(ToolError::message(format!(
            "the files differ in channels or rate: {} channels at {} Hz and {} channels at {} Hz",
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
pub(crate) fn latency(helper: &Path, plugin: &Plugin) -> Result<Latency, ToolError> {
    let mut opened = plugin.find(helper)?.open(helper, None, &[])?;
    let layout = opened.prepare(f64::from(RATE))?;
    let reported = checked_latency(&opened)?;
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

/// The chain's main input and output layouts, the output `None` for a chain without one.
fn main_buses(layout: &plughost::ChainLayout) -> (Layout, Layout) {
    let output = layout.outputs.last().copied().unwrap_or(Layout::None);
    (layout.input, output)
}

/// The chain's latency, refused when it is longer than a measurement makes up for.
fn checked_latency(opened: &Opened) -> Result<u32, ToolError> {
    let reported = opened.chain.latency();
    if f64::from(reported) > MAX_LATENCY_SECONDS * f64::from(RATE) {
        return Err(ToolError::message(format!(
            "{LATENCY_TOO_LONG} ({reported} samples)"
        )));
    }
    Ok(reported)
}

/// Measures the aliasing of the chain `plugin` names.
pub(crate) fn aliasing(helper: &Path, plugin: &Plugin) -> Result<Aliasing, ToolError> {
    let mut opened = plugin.find(helper)?.open(helper, None, &[])?;
    let buses = main_buses(&opened.prepare(f64::from(RATE))?);
    let latency = checked_latency(&opened)? as usize;
    let mut measured = Aliasing {
        class: opened.class.clone(),
        slot: opened.slot,
        sample_rate: RATE,
        tones_hz: TONES,
        tones_db: None,
        folded_db: None,
        loudest_folded_hz: None,
        loudest_folded_db: None,
    };
    if buses.0.channels() == 0 || buses.1.channels() == 0 {
        return Ok(measured);
    }
    let rate = RATE as usize;
    let frames = latency + 2 * rate;
    let tones: Vec<f32> = (0..frames)
        .map(|frame| {
            TONES
                .iter()
                .map(|&tone| {
                    let phase = (frame as u64 * u64::from(tone)) % u64::from(RATE);
                    TONE_LEVEL * (std::f64::consts::TAU * phase as f64 / f64::from(RATE)).sin()
                })
                .sum::<f64>() as f32
        })
        .collect();
    let input = vec![tones; buses.0.channels()];
    let rendered = process_blocks(
        &mut opened.chain,
        buses,
        false,
        &input,
        frames,
        &[BLOCK],
        &[],
    )
    .map_err(|error| ToolError::new(crate::errors::CHAIN, &error))?;
    let windows: Vec<&[f32]> = rendered
        .iter()
        .map(|channel| &channel[latency + rate..])
        .collect();
    if let Some(folded) = most_folded(&windows)? {
        measured.tones_db = power_db(folded.tones_power);
        measured.folded_db = power_db(folded.power);
        measured.loudest_folded_hz = (folded.loudest > 0.0).then_some(folded.loudest_hz);
        measured.loudest_folded_db = decibels(folded.loudest);
    }
    Ok(measured)
}

/// What one output channel made of the tones: the power of the tones and of their folded
/// products, and the loudest of those, as amplitudes.
#[derive(Debug)]
struct Folded {
    tones_power: f64,
    power: f64,
    loudest_hz: u32,
    loudest: f64,
}

/// The channel of `windows`, each a second of output, that folds the most, `None` for no
/// channel; refused when any sample is NaN or infinite, which leaves nothing to compare.
fn most_folded(windows: &[&[f32]]) -> Result<Option<Folded>, ToolError> {
    if windows
        .iter()
        .flat_map(|window| window.iter())
        .any(|sample| !sample.is_finite())
    {
        return Err(ToolError::message(
            "the plugin output NaN or infinite samples".to_owned(),
        ));
    }
    let (genuine, folded) = products();
    let mut most = None::<Folded>;
    for window in windows {
        let tones_power: f64 = TONES
            .iter()
            .map(|&tone| amplitude(window, tone).powi(2))
            .sum();
        let mut power = 0.0;
        let mut loudest = (0, 0.0f64);
        for &frequency in folded.difference(&genuine) {
            let level = amplitude(window, frequency);
            power += level * level;
            if level > loudest.1 {
                loudest = (frequency, level);
            }
        }
        if most.as_ref().is_none_or(|most| power > most.power) {
            most = Some(Folded {
                tones_power,
                power,
                loudest_hz: loudest.0,
                loudest: loudest.1,
            });
        }
    }
    Ok(most)
}

/// The frequencies, in Hz, of the products of [`TONES`] up to [`ORDER`] that lie below the
/// Nyquist frequency, and of those past it where they fold back below it.
fn products() -> (BTreeSet<u32>, BTreeSet<u32>) {
    let rate = i64::from(RATE);
    let [first, second] = TONES.map(i64::from);
    let (mut genuine, mut folded) = (BTreeSet::new(), BTreeSet::new());
    for m in -ORDER..=ORDER {
        for n in -ORDER..=ORDER {
            let order = m.abs() + n.abs();
            let frequency = i64::from(m) * first + i64::from(n) * second;
            if order == 0 || order > ORDER || frequency <= 0 {
                continue;
            }
            if 2 * frequency < rate {
                genuine.insert(frequency as u32);
                continue;
            }
            let wrapped = frequency % rate;
            let alias = wrapped.min(rate - wrapped);
            if alias > 0 && 2 * alias < rate {
                folded.insert(alias as u32);
            }
        }
    }
    (genuine, folded)
}

/// The amplitude of the sine at `frequency` Hz in `samples`, one second at [`RATE`], through a
/// Hann window, which reads a whole number of cycles exactly.
fn amplitude(samples: &[f32], frequency: u32) -> f64 {
    let count = samples.len();
    let step = std::f64::consts::TAU * f64::from(frequency) / count as f64;
    let (mut real, mut imaginary) = (0.0, 0.0);
    for (index, &sample) in samples.iter().enumerate() {
        let window = 0.5 - 0.5 * (std::f64::consts::TAU * index as f64 / count as f64).cos();
        let value = f64::from(sample) * window;
        let angle = step * index as f64;
        real += value * angle.cos();
        imaginary -= value * angle.sin();
    }
    4.0 * (real * real + imaginary * imaginary).sqrt() / count as f64
}

fn power_db(power: f64) -> Option<f64> {
    (power > 0.0).then(|| 10.0 * power.log10())
}

/// Measures the time the chain `plugin` names takes to process silence after a signal, with
/// subnormal numbers kept.
pub(crate) fn silence(helper: &Path, plugin: &Plugin) -> Result<Silence, ToolError> {
    let mut options = SpawnOptions::default();
    options.keep_subnormals = true;
    let mut opened = plugin
        .find(helper)?
        .open_with(helper, None, &[], &options)?;
    let buses = main_buses(&opened.prepare(f64::from(RATE))?);
    let instrument = buses.0.channels() == 0;
    let frames = (SILENCE_SECONDS * RATE) as usize;
    let sine: Vec<f32> = (0..frames)
        .map(|frame| {
            let phase = frame as f64 * SIGNAL_HZ / f64::from(RATE);
            (SIGNAL_LEVEL * (std::f64::consts::TAU * phase).sin()) as f32
        })
        .collect();
    let signal = vec![sine; buses.0.channels()];
    // A block first, so that the plugin's first call, and the first touch of the buffers, are
    // timed with neither the signal nor the silence.
    process_blocks(
        &mut opened.chain,
        buses,
        false,
        &signal,
        BLOCK,
        &[BLOCK],
        &[],
    )
    .map_err(|error| ToolError::new(crate::errors::CHAIN, &error))?;
    let mut time = |input: &[Vec<f32>], note: bool| {
        let started = Instant::now();
        process_blocks(&mut opened.chain, buses, note, input, frames, &[BLOCK], &[])
            .map_err(|error| ToolError::new(crate::errors::CHAIN, &error))?;
        Ok::<f64, ToolError>(started.elapsed().as_secs_f64() * 1000.0)
    };
    let signal_ms = time(&signal, instrument)?;
    let silence_ms = time(&vec![vec![0.0; frames]; buses.0.channels()], false)?;
    Ok(Silence {
        class: opened.class.clone(),
        slot: opened.slot,
        sample_rate: RATE,
        block: BLOCK,
        seconds: SILENCE_SECONDS,
        signal_ms,
        silence_ms,
        ratio: (signal_ms > 0.0).then(|| silence_ms / signal_ms),
    })
}

/// What to measure besides a file: the plugin's latency, and its aliasing and silence time when
/// asked for.
pub(crate) struct Measurements<'a> {
    pub plugin: &'a Plugin,
    pub aliasing: bool,
    pub silence: bool,
}

/// Measures `file`, compares it with `against`, and measures `plugin`, each when given.
pub(crate) fn analysis(
    helper: &Path,
    file: Option<&Path>,
    against: Option<&Path>,
    plugin: Option<Measurements<'_>>,
) -> Result<Analysis, ToolError> {
    let audio = file.map(read).transpose()?;
    let asked = |wanted: fn(&Measurements<'_>) -> bool| {
        plugin.as_ref().filter(|measurements| wanted(measurements))
    };
    Ok(Analysis {
        file: audio.as_ref().map(measure).transpose()?,
        compared: match (&audio, against) {
            (Some(audio), Some(against)) => Some(compare(audio, read(against)?)?),
            _ => None,
        },
        latency: plugin
            .as_ref()
            .map(|measurements| latency(helper, measurements.plugin))
            .transpose()?,
        aliasing: asked(|measurements| measurements.aliasing)
            .map(|measurements| aliasing(helper, measurements.plugin))
            .transpose()?,
        silence: asked(|measurements| measurements.silence)
            .map(|measurements| silence(helper, measurements.plugin))
            .transpose()?,
    })
}

pub(crate) fn analyze(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let plugin = &arguments.plugin;
    let selection = &plugin.selection;
    let named = selection.target.is_some() || selection.chain.is_some();
    if !named {
        if arguments.aliasing || arguments.silence {
            return Err(ToolError::message(
                "--aliasing and --silence measure a plugin: give a target or --chain".to_owned(),
            ));
        }
        if arguments.file.is_none() {
            return Err(ToolError::message(
                "give --file, a target or --chain".to_owned(),
            ));
        }
        if selection.class.is_some() {
            return Err(ToolError::message(FOLDERS_WITHOUT_PLUGIN.to_owned()));
        }
        selection.folders.unused(FOLDERS_WITHOUT_PLUGIN)?;
    }
    let analysis = analysis(
        helper,
        arguments.file.as_deref(),
        arguments.against.as_deref(),
        named.then_some(Measurements {
            plugin,
            aliasing: arguments.aliasing,
            silence: arguments.silence,
        }),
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
    if let Some(aliasing) = &analysis.aliasing {
        let [first, second] = aliasing.tones_hz;
        match aliasing.tones_db {
            None => writeln!(
                out,
                "  aliasing not measured: no main input and output, or no output"
            )?,
            Some(tones) => {
                let loudest = match (aliasing.loudest_folded_hz, aliasing.loudest_folded_db) {
                    (Some(hz), Some(db)) => format!(", loudest {db:.2} dBFS at {hz} Hz"),
                    _ => String::new(),
                };
                writeln!(
                    out,
                    "  aliasing of {first} and {second} Hz at {} Hz: tones {tones:.2} dBFS, folded {}{loudest}",
                    aliasing.sample_rate,
                    level(aliasing.folded_db, "dBFS", "nothing"),
                )?;
            }
        }
    }
    if let Some(silence) = &analysis.silence {
        let ratio = silence.ratio.map_or(String::new(), |ratio| {
            format!(", {ratio:.2} times the signal's")
        });
        writeln!(
            out,
            "  {} s of silence after {} s of signal, subnormal numbers kept: {:.1} ms, signal {:.1} ms{ratio}",
            silence.seconds, silence.seconds, silence.silence_ms, silence.signal_ms
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_with_a_nan_sample_refuses_the_aliasing_rather_than_hiding_the_others() {
        let clean = vec![0.0f32; RATE as usize];
        let mut broken = clean.clone();
        broken[100] = f32::NAN;
        for windows in [[&broken[..], &clean[..]], [&clean[..], &broken[..]]] {
            assert!(most_folded(&windows).is_err());
        }
        assert!(most_folded(&[&clean[..], &clean[..]]).unwrap().is_some());
    }
}
