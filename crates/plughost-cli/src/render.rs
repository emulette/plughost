//! `plughost render`: renders a WAV file through an effect, or plays a Standard MIDI File through an
//! instrument, in a helper, into a WAV file. A WAV file is converted to the plugin's sample rate on
//! the way in and back on the way out, and the output is aligned with the input; a MIDI file's
//! notes sound at their times. The plugin's tail follows until the output falls silent.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use plughost::file::{
    MidiOptions, OutputEvents, RenderJob, WavFormat, WavOptions, render_midi,
    render_midi_with_events, render_wav, wav_info,
};
use plughost::{
    Chain, ChainCanceller, ChannelAdaptation, Layout, PluginKind, RenderStatus, SpawnOptions,
    TrackColor, TrackInfo, TrackKind,
};
use serde::Serialize;

use crate::catalog::{Folders, slot_classes};
use crate::errors::{CHAIN, INPUT_FILE, NO_CLASS, RENDER, SCAN_FAILED, WRITE};
use crate::json::{self, Class, Output};
use crate::signals::Signals;
use crate::target::{Dialogs, Discovery, Target, discover};
use crate::{Exit, ToolError, state};

/// The schema of `render --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub(crate) const OUTPUT: Output = Output {
    schema: 2,
    stable: true,
};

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
pub(crate) struct Arguments {
    /// A `.vst3`, `.clap`, or `.component` bundle, or `au:<class ID>` for a registered Audio Unit
    #[arg(required_unless_present = "job")]
    target: Option<Target>,
    /// The WAV file to render through an effect, or a `.mid` or `.midi` Standard MIDI File to
    /// play through an instrument
    #[arg(required_unless_present = "job")]
    input: Option<PathBuf>,
    /// The WAV file to write, which may be the input
    #[arg(required_unless_present = "job")]
    output: Option<PathBuf>,
    /// Render the render job in this JSON5 file instead: a chain definition, the audio and MIDI
    /// files it plays, automation, the output and how it is written. Its plugins are found in
    /// the scan cache, as `plughost list` lists them
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with_all = [
            "target", "class", "state", "sample_rate", "output_rate", "format", "layout", "events",
            "mpe", "track", "track_color", "track_kind",
        ]
    )]
    job: Option<PathBuf>,
    #[command(flatten)]
    folders: Folders,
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
    /// default stereo for a mono, stereo or MIDI input, and otherwise the layout the WAV input's
    /// channel mask names or the first layout with its channels
    #[arg(long, value_name = "NAME", value_parser = layout)]
    layout: Option<Layout>,
    /// With a MIDI file, also write the events the plugin outputs to this Standard MIDI File,
    /// beside the audio it produced with them, by the input's tempo map
    #[arg(long, value_name = "FILE")]
    events: Option<PathBuf>,
    /// Take the MIDI file's MPE as per-note expression where the plugin has it
    #[arg(long)]
    mpe: bool,
    #[command(flatten)]
    track: Track,
    /// Give the chain's Audio Units this render quality, from 0 to 127, which a unit may trade
    /// against CPU; each keeps its own default otherwise, and other plugins have none
    #[arg(long, value_name = "QUALITY", value_parser = clap::value_parser!(u8).range(..=127))]
    render_quality: Option<u8>,
    /// Print the result, or the failure, as JSON
    #[arg(long)]
    pub json: bool,
}

impl Arguments {
    /// Gives the chain's Audio Units the `--render-quality`, when one was given.
    fn give_render_quality(&self, chain: &mut Chain) -> Result<(), ToolError> {
        match self.render_quality {
            Some(quality) => chain
                .set_render_quality(quality)
                .map_err(|error| ToolError::new(CHAIN, &error)),
            None => Ok(()),
        }
    }
}

/// What a render wrote, as the line for people and the JSON object say it. Frames are at the
/// output's rate but `latency`, which is at the plugin's.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct Rendered {
    /// The target as given.
    target: String,
    /// The class rendered with.
    class: Class,
    /// The input file as given.
    input: String,
    /// The output file as given.
    output: String,
    /// The rate the plugin ran at, in Hz.
    sample_rate: u32,
    /// The plugin's main bus layout, named as `--layout` names it.
    layout: &'static str,
    /// The plugin's latency removed from the output, in frames at `sample_rate`.
    latency: u32,
    /// The output's rate, in Hz.
    output_rate: u32,
    /// The output's sample format, named as `--format` names it, or `"other"` for a format a
    /// later plughost library writes that this command has no name for.
    format: &'static str,
    /// Frames in the output, at `output_rate`.
    frames: u64,
    /// The frames of `frames` after the input or the song.
    tail: u64,
    /// The tail was cut at its maximum length before the output fell silent.
    tail_cut: bool,
    /// The `--events` file as given, once written; absent without `--events`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    events: Option<String>,
    /// The plugin's output events the latency put before the output's start, which are at its
    /// first frame instead.
    early_events: usize,
    /// The plugin's output events the events file left out, having no form a Standard MIDI File
    /// holds: note expressions other than pressure, system messages other than song position,
    /// clock, start, continue and stop, and Universal MIDI Packets of groups other than 0, of
    /// system exclusive data split over several packets, or of MIDI 2.0 messages MIDI 1.0 lacks;
    /// 0 without `--events`.
    events_left_out: usize,
}

impl Rendered {
    fn write_line(&self, out: &mut dyn Write) -> io::Result<()> {
        let mut line = format!(
            "{} | {} | {}\nrendered {} frames at {} Hz to {}, through the plugin at {} Hz with its latency of {} frames removed",
            self.class.name,
            self.class.vendor,
            self.class.id,
            self.frames,
            self.output_rate,
            self.output,
            self.sample_rate,
            self.latency,
        );
        if let Some(events) = &self.events {
            line.push_str(&format!("; its output events to {events}"));
        }
        if self.early_events > 0 {
            line.push_str(&early(self.early_events));
        }
        if self.events_left_out > 0 {
            line.push_str(&left_out(self.events_left_out));
        }
        if self.tail_cut {
            line.push_str("; the tail was cut at its maximum length before the output fell silent");
        }
        writeln!(out, "{line}")
    }
}

/// What the result line says of `count` output events the latency put before the output.
fn early(count: usize) -> String {
    format!("; {count} output events the latency put before the start are at its start")
}

/// What the result line says of `count` output events the events file left out.
fn left_out(count: usize) -> String {
    format!("; {count} output events with no MIDI 1.0 form were left out of the events file")
}

/// The name `--format` gives `format`.
fn format_name(format: WavFormat) -> &'static str {
    match format {
        WavFormat::Int8 => "int8",
        WavFormat::Int16 => "int16",
        WavFormat::Int24 => "int24",
        WavFormat::Int32 => "int32",
        WavFormat::Float32 => "float32",
        _ => "other",
    }
}

/// The track a command tells its plugin it plays on.
#[derive(clap::Args, Clone, Debug, Default)]
pub(crate) struct Track {
    /// Tell the plugin it plays on a track of this name: a CLAP plugin through `track-info`, a
    /// VST3 plugin through `IInfoListener`, and an Audio Unit as its context name
    #[arg(long, value_name = "NAME")]
    track: Option<String>,
    /// The track's color, as `RRGGBB` or `RRGGBBAA` in hexadecimal; Audio Units are not told it
    #[arg(long, value_name = "RRGGBB[AA]", value_parser = track_color, requires = "track")]
    track_color: Option<TrackColor>,
    /// What the track is, which only CLAP plugins are told
    #[arg(long, value_enum, requires = "track")]
    track_kind: Option<Kind>,
}

/// What a track is, as `--track-kind` names it.
#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum Kind {
    Track,
    Return,
    Bus,
    Master,
}

impl Track {
    /// Tells the chain's plugins the track, when one was named.
    pub(crate) fn tell(&self, chain: &mut Chain) -> Result<(), plughost::Error> {
        let Some(name) = &self.track else {
            return Ok(());
        };
        let mut track = TrackInfo::new(name.clone()).with_kind(match self.track_kind {
            None | Some(Kind::Track) => TrackKind::Track,
            Some(Kind::Return) => TrackKind::Return,
            Some(Kind::Bus) => TrackKind::Bus,
            Some(Kind::Master) => TrackKind::Master,
        });
        if let Some(color) = self.track_color {
            track = track.with_color(color);
        }
        chain.set_track_info(Some(track))
    }
}

fn track_color(text: &str) -> Result<TrackColor, String> {
    // `from_str_radix` would take a sign, which is no digit of a color.
    let bytes: Option<Vec<u8>> = (text.bytes().all(|byte| byte.is_ascii_hexdigit())
        && matches!(text.len(), 6 | 8))
    .then(|| {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
            .collect()
    })
    .flatten();
    match bytes.as_deref() {
        Some(&[red, green, blue]) => Ok(TrackColor::rgb(red, green, blue)),
        Some(&[red, green, blue, alpha]) => Ok(TrackColor {
            alpha,
            ..TrackColor::rgb(red, green, blue)
        }),
        _ => Err("not a color: RRGGBB or RRGGBBAA in hexadecimal".to_owned()),
    }
}

/// A layout with channels, named as [`Layout::name`] gives it.
pub(crate) fn layout(name: &str) -> Result<Layout, String> {
    Layout::from_name(name)
        .filter(|layout| *layout != Layout::None)
        .ok_or_else(|| {
            let names: Vec<&str> = Layout::ALL
                .iter()
                .filter(|layout| **layout != Layout::None)
                .map(|layout| layout.name())
                .collect();
            format!("not a layout; one of {}", names.join(", "))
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

/// What a render job wrote. Frames are at the output's rate but `latency`, which is at the
/// chain's.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub(crate) struct JobRendered {
    /// The job file as given.
    job: String,
    /// The chain's slots, in order.
    slots: Vec<Class>,
    /// The output file the job names, from the job file's folder.
    output: String,
    /// The rate the chain ran at, in Hz.
    sample_rate: u32,
    /// The chain's latency removed from the output, in frames at `sample_rate`.
    latency: u32,
    /// The output's rate, in Hz.
    output_rate: u32,
    /// The output's sample format, as a render's `format` names it.
    format: &'static str,
    /// Frames in the output, at `output_rate`.
    frames: u64,
    /// The frames of `frames` after the song.
    tail: u64,
    /// The tail was cut at its maximum length before the output fell silent.
    tail_cut: bool,
    /// The events file the job names, from the job file's folder, once written; absent when it
    /// names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    events: Option<String>,
    /// The chain's output events the latency put before the output's start, which are at its
    /// first frame instead.
    early_events: usize,
    /// The chain's output events the events file left out, having no form a Standard MIDI File
    /// holds, as a render's `events_left_out` counts them.
    events_left_out: usize,
}

impl JobRendered {
    fn write_line(&self, out: &mut dyn Write) -> io::Result<()> {
        let names: Vec<&str> = self.slots.iter().map(|class| class.name.as_str()).collect();
        let mut line = format!(
            "{}\nrendered {} frames at {} Hz to {}, through the chain at {} Hz with its latency of {} frames removed",
            names.join(" -> "),
            self.frames,
            self.output_rate,
            self.output,
            self.sample_rate,
            self.latency,
        );
        if let Some(events) = &self.events {
            line.push_str(&format!("; output events to {events}"));
        }
        if self.early_events > 0 {
            line.push_str(&early(self.early_events));
        }
        if self.events_left_out > 0 {
            line.push_str(&left_out(self.events_left_out));
        }
        if self.tail_cut {
            line.push_str("; the tail was cut at its maximum length before the output fell silent");
        }
        writeln!(out, "{line}")
    }
}

/// Renders the job in the file at `path`, its plugins found in `folders`.
fn render_job(
    helper: &Path,
    path: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    let job = RenderJob::read(path)
        .map_err(|error| ToolError::new("could not read the render job", &error))?;
    let catalog = arguments.folders.catalog(helper)?;
    let slots = slot_classes(&catalog, &job.chain)?;
    let (_signals, options) = cancelled_by_signals()?;
    let mut chain = job
        .chain
        .open(helper, |id| catalog.resolve(id), &options)
        .map_err(|error| ToolError::new(CHAIN, &error))?;
    arguments.give_render_quality(&mut chain)?;
    let rendered = job
        .render(&mut chain)
        .map_err(|error| ToolError::new(RENDER, &error))?;
    let directory = path.parent().unwrap_or(Path::new(""));
    let rendered = JobRendered {
        job: path.display().to_string(),
        slots,
        output: directory.join(&job.output).display().to_string(),
        sample_rate: rendered.chain_rate,
        latency: rendered.latency,
        output_rate: rendered.sample_rate,
        format: format_name(rendered.format),
        frames: rendered.frames,
        tail: rendered.tail,
        tail_cut: rendered.status == RenderStatus::TailLimit,
        events: job
            .events
            .as_ref()
            .map(|events| directory.join(&events.file).display().to_string()),
        early_events: rendered.early_events,
        events_left_out: rendered.events_left_out,
    };
    let written = if arguments.json {
        json::write(OUTPUT, &rendered, out)
    } else {
        rendered.write_line(out)
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

/// The options of a chain that a signal to end cancels while the signals are held: the render then
/// fails, and removes the file it was writing beside its output, which a process that ends at once
/// would leave there.
fn cancelled_by_signals() -> Result<(Signals, SpawnOptions), ToolError> {
    let canceller = ChainCanceller::new();
    let mut options = SpawnOptions::default();
    options.canceller = Some(canceller.clone());
    Ok((Signals::listen(move || canceller.cancel())?, options))
}

pub(crate) fn render(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    if let Some(job) = &arguments.job {
        return render_job(helper, job, arguments, out);
    }
    arguments
        .folders
        .unused("--folder and --cache find a render job's plugins: give --job")?;
    // Clap requires the three without `--job`.
    let (Some(target), Some(input), Some(output)) =
        (&arguments.target, &arguments.input, &arguments.output)
    else {
        return Err(ToolError::message(
            "give a target, an input and an output, or --job".to_owned(),
        ));
    };
    let midi = input
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("mid") || extension.eq_ignore_ascii_case("midi")
        });
    if arguments.events.is_some() && !midi {
        return Err(ToolError::message("--events writes the events a plugin outputs while it plays a .mid or .midi file, not a WAV file".to_owned()));
    }
    if arguments.mpe && !midi {
        return Err(ToolError::message(
            "--mpe takes the MPE of a .mid or .midi file, not of a WAV file".to_owned(),
        ));
    }
    // A WAV input's rate and channels; a MIDI file has neither, and is read once the plugin is
    // ready, so one that cannot be opened is reported before the plugin loads.
    let wav = if midi {
        std::fs::File::open(input).map_err(|error| ToolError::new(INPUT_FILE, &error))?;
        None
    } else {
        let info = wav_info(input).map_err(|error| ToolError::new(INPUT_FILE, &error))?;
        let channels = info.channels;
        // A file of more channels names its layout in its channel mask, if it names one.
        let layout = arguments.layout.or(match channels {
            1 | 2 => Some(Layout::Stereo),
            other => info.layout.or(Layout::for_channels(other)),
        });
        let Some(layout) = layout else {
            return Err(ToolError::message(format!(
                "no layout has the input file's channels: {channels}"
            )));
        };
        let Some(adaptation) = adaptation(channels, layout) else {
            return Err(ToolError::message(format!(
                "the layout does not take the input file's channels: {layout} has {}, the file {channels}",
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
        target,
        arguments.class.as_deref(),
        None,
        Dialogs::Unattended,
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
            return Err(ToolError::message("an instrument has no audio input to render a WAV file through; give it a .mid or .midi file".to_owned()));
        }
        (true, kind) if kind != PluginKind::Instrument => {
            return Err(ToolError::message(
                "a MIDI file plays through an instrument, not an effect".to_owned(),
            ));
        }
        _ => {}
    }
    let slot = match &arguments.state {
        Some(path) => match state::slot(&plugin, path)? {
            (slot, true) => slot,
            (_, false) => {
                return Err(ToolError::message(format!(
                    "no state file at {}",
                    path.display()
                )));
            }
        },
        None => plughost::ChainSlot::new(plugin.clone()),
    };

    let chain_error = |error: plughost::Error| ToolError::new(CHAIN, &error);
    let (_signals, options) = cancelled_by_signals()?;
    let mut chain = Chain::spawn(helper, &[slot], &options).map_err(chain_error)?;
    arguments.track.tell(&mut chain).map_err(chain_error)?;
    arguments.give_render_quality(&mut chain)?;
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
            render_wav(&mut chain, input, output, &options)
        }
        None => {
            let mut options = MidiOptions::default();
            options.sample_rate = arguments.output_rate;
            options.layout = Some(layout);
            options.render = options.render.with_mpe(arguments.mpe);
            if let Some(format) = format {
                options.format = format;
            }
            match &arguments.events {
                Some(events) => render_midi_with_events(
                    &mut chain,
                    input,
                    output,
                    events,
                    OutputEvents::Chain,
                    &options,
                ),
                None => render_midi(&mut chain, input, output, &options),
            }
        }
    }
    .map_err(|error| ToolError::new(RENDER, &error))?;

    let rendered = Rendered {
        target: target.to_string(),
        class: Class::new(&plugin, &plugin_info),
        input: input.display().to_string(),
        output: output.display().to_string(),
        sample_rate,
        layout: layout.name(),
        latency: rendered.latency,
        output_rate: rendered.sample_rate,
        format: format_name(rendered.format),
        frames: rendered.frames,
        tail: rendered.tail,
        tail_cut: rendered.status == RenderStatus::TailLimit,
        events: arguments
            .events
            .as_ref()
            .map(|events| events.display().to_string()),
        early_events: rendered.early_events,
        events_left_out: rendered.events_left_out,
    };
    let written = if arguments.json {
        json::write(OUTPUT, &rendered, out)
    } else {
        rendered.write_line(out)
    };
    written.map_err(|error| ToolError::new(WRITE, &error))?;
    Ok(Exit::Passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_color_is_six_or_eight_hexadecimal_digits() {
        assert_eq!(track_color("ff8000"), Ok(TrackColor::rgb(0xff, 0x80, 0x00)));
        assert_eq!(
            track_color("FF800040"),
            Ok(TrackColor {
                alpha: 0x40,
                ..TrackColor::rgb(0xff, 0x80, 0x00)
            })
        );
        for text in [
            "", "ff80", "ff800", "ff80004", "gg8000", "+f8000", "ff8000é",
        ] {
            assert!(track_color(text).is_err(), "{text}");
        }
    }

    fn rendered(tail_cut: bool) -> Rendered {
        Rendered {
            target: "plugin.clap".to_owned(),
            class: Class {
                id: "class".to_owned(),
                format: "clap",
                name: "Name".to_owned(),
                vendor: "Vendor".to_owned(),
                url: String::new(),
                manual_url: String::new(),
                support_url: String::new(),
                email: String::new(),
                description: String::new(),
                version: "1.0".to_owned(),
                kind: "effect",
                replaces: Vec::new(),
            },
            input: "in.wav".to_owned(),
            output: "out.wav".to_owned(),
            sample_rate: 48_000,
            layout: "stereo",
            latency: 480,
            output_rate: 44_100,
            format: "float32",
            frames: 48_510,
            tail: 4_410,
            tail_cut,
            events: None,
            early_events: 0,
            events_left_out: 0,
        }
    }
    #[test]
    fn the_line_for_people_says_what_the_json_output_says() {
        let mut line = Vec::new();
        rendered(true).write_line(&mut line).unwrap();
        assert_eq!(
            String::from_utf8(line).unwrap(),
            "Name | Vendor | class\nrendered 48510 frames at 44100 Hz to out.wav, through the \
             plugin at 48000 Hz with its latency of 480 frames removed; the tail was cut at its \
             maximum length before the output fell silent\n"
        );
        let mut with_events = rendered(false);
        with_events.events = Some("out.mid".to_owned());
        let mut line = Vec::new();
        with_events.write_line(&mut line).unwrap();
        assert!(
            String::from_utf8(line)
                .unwrap()
                .ends_with("removed; its output events to out.mid\n")
        );
    }
}
