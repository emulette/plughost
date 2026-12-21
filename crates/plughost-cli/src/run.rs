//! `plughost run`: plays a plugin through the default output device, with the plugin in a helper.
//! Effects process a WAV file, looped, or a tone; instruments play a repeating note, or a MIDI input
//! port plays either, and a MIDI output port takes the events the plugin outputs. The editor
//! opens in the helper's window. Enter ends the run and saves the plugin's state to a file, which
//! the next run with that file restores. A helper that crashes or stalls is replaced by a new one
//! from the last snapshot while the device keeps playing; one that cannot be replaced ends the
//! run with the last snapshot's state saved, and the run fails. An output device that stops ends
//! the run as Enter does, and the run fails. While it plays, it reports how long the helper takes
//! to process each quantum and to complete it, and how much CPU time it uses, and on macOS with
//! `--frames`, how often the editor's window changes. With `--json` the reports go to stderr, the
//! time alone ends the run, and one JSON object of what the run did follows its end.

mod audio;
mod histogram;
mod measure;
mod midi;

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use plughost::{
    BarPosition, Chain, ChainDefinition, ChainSlot, ChainSnapshot, Layout, PluginKind, ProcessMode,
    RealtimeConfig, SlotState, SpawnOptions, TimeSignature, Transport,
};
use serde::Serialize;

use crate::catalog::{Folders, not_found};
use crate::errors::{
    CHAIN, CHAIN_FILE, CHAIN_SLOTS, DEVICE, DEVICE_REPORTED, DEVICE_SILENT, DEVICE_XRUNS,
    FOLDERS_WITHOUT_CHAIN, NO_CLASS, NO_DEVICE, NO_EDITOR, NO_TARGET_OR_CHAIN, RECOVERY,
    SCAN_FAILED, TEMPO, TIME_SIGNATURE, WRITE,
};
use crate::json::{self, Class, Output};
use crate::target::{Dialogs, Discovery, Target, discover};
use crate::{Exit, ToolError, describe, state};
use audio::{Callback, ResyncSignal, Source};
use histogram::Histogram;
use measure::{Measure, Measurements};
use midi::Ports;

/// The schema of `run --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub const OUTPUT: Output = Output {
    schema: 2,
    stable: true,
};

/// Seconds between snapshots of a chain that is well.
const SNAPSHOT_EVERY: u32 = 3;
/// Seconds between reports of the measurements.
const REPORT_EVERY: u32 = 5;
/// How long the helper may go without completing a quantum before the processing counts as hung:
/// many quanta, and long enough not to mistake a slow moment for a hang.
const HANG_AFTER: Duration = Duration::from_millis(500);
/// How long the helper is given, once the endpoint asks to be resynchronized, to finish the quanta
/// submitted before: a tenth of [`HANG_AFTER`], the stall a helper that counts as well stays under.
const DRAIN: Duration = Duration::from_millis(50);
/// Room for a line from the standard input and a resynchronization: the loop takes each as it
/// comes, and one that finds no room is taken up by the loop's next check.
const WAKES: usize = 2;
/// The largest `--quantum`, in frames, which the callback's buffers are reserved for: as long as
/// the longest buffers audio devices are commonly asked for.
const MAX_QUANTUM: u32 = 8192;

/// What wakes the control loop before its next check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wake {
    /// A line on the standard input, which ends the run.
    Line,
    /// The endpoint plays its fallback until it is resynchronized.
    Resync,
}

#[derive(clap::Args)]
pub struct Arguments {
    /// A `.vst3`, `.clap`, or `.component` bundle, or `au:<class ID>` for a registered Audio Unit
    #[arg(required_unless_present = "chain")]
    target: Option<Target>,
    /// Play the class with this ID; the first class otherwise
    #[arg(long, value_name = "ID")]
    class: Option<String>,
    /// Play the one slot of this chain definition instead of a target: its plugin, found in the
    /// scan cache as `plughost list` lists it, with its parameter values and host bypass, and
    /// its state unless `--state` names a file that exists; the state is saved to the state file
    #[arg(long, value_name = "FILE", conflicts_with_all = ["target", "class"])]
    chain: Option<PathBuf>,
    #[command(flatten)]
    folders: Folders,
    /// Pass MIDI controllers that a VST3 plugin's MIDI mapping does not assign to its MIDI
    /// learn, as from a MIDI input port
    #[arg(long)]
    midi_learn: bool,
    /// Take the MIDI input's MPE as per-note expression where the plugin has it: for a VST3
    /// plugin with note expressions, each note of an MPE zone with its own bend, CC74 and
    /// pressure, for a CLAP plugin whose note input takes MIDI with MPE, the notes as MIDI, and
    /// for one whose note input takes CLAP notes and not MIDI with MPE, each note with its own
    /// tuning, brightness and pressure
    #[arg(long, requires = "midi_input")]
    mpe: bool,
    #[command(flatten)]
    track: crate::render::Track,
    /// WAV file effects process, looped; a tone without one
    #[arg(long, value_name = "WAV")]
    input: Option<PathBuf>,
    /// State file restored when it exists and saved at the end; `<class ID>.plughost-state` in
    /// the current directory by default
    #[arg(long, value_name = "FILE")]
    state: Option<PathBuf>,
    /// Frames per callback asked of the device, up to 8192
    #[arg(
        long,
        default_value_t = 256,
        value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_QUANTUM))
    )]
    quantum: u32,
    /// The plugin's main output layout, and an effect's input layout, such as `mono`, `stereo`
    /// or `surround51`. The device plays its first channels, as many as it has, and silence on
    /// any more
    #[arg(long, value_name = "NAME", default_value = "stereo", value_parser = crate::render::layout)]
    layout: Layout,
    /// Leave the editor closed
    #[arg(long)]
    no_editor: bool,
    /// Keep the editor and the windows its plugin opens in front of other applications'
    /// windows, which would stop it drawing were they to cover it
    #[cfg(target_os = "macos")]
    #[arg(long, conflicts_with = "no_editor")]
    keep_in_front: bool,
    /// Count how often the editor's window changes, which needs screen recording permission;
    /// keeps the editor in front, as `--keep-in-front` does
    #[cfg(target_os = "macos")]
    #[arg(long, conflicts_with = "no_editor")]
    frames: bool,
    /// End the run after this many seconds, as Enter does; Enter still ends it before, except with
    /// `--json`, which reads no input
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u32).range(1..))]
    seconds: Option<u32>,
    /// Tempo of the playing transport, in quarter notes per minute
    #[arg(long, value_name = "BPM", default_value = "120", value_parser = tempo)]
    tempo: f64,
    /// Time signature of the playing transport, as `<beats>/<note value>`
    #[arg(long, value_name = "N/D", default_value = "4/4", value_parser = time_signature)]
    time_signature: TimeSignature,
    /// MIDI input port whose messages go to the plugin a quantum after they arrive; an instrument
    /// then plays them in place of its note
    #[arg(long, value_name = "PORT")]
    midi_input: Option<String>,
    /// MIDI output port the events the plugin outputs go to, a quantum after the plugin produces
    /// them
    #[arg(long, value_name = "PORT")]
    midi_output: Option<String>,
    /// Print what the run did, or the failure, as JSON once it ends, with the reports on stderr;
    /// needs `--seconds`, which alone ends the run, as stdin is not read
    #[arg(long, requires = "seconds")]
    pub json: bool,
}

/// How the run starts its plugin.
enum Start {
    /// The target's class, with the state file.
    Target,
    /// The definition's one slot, with the `--state` file in place of its own state.
    Definition(ChainDefinition),
}

/// What a run did, as its JSON output says it; its lines for people say the same as it plays.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Ran {
    target: String,
    class: Class,
    /// The classes the target has, of which the run played the first; 1 with `--class`.
    classes: usize,
    state: StateFile,
    /// The device's rate, which the plugin runs at, in Hz.
    sample_rate: u32,
    /// Frames per callback of the device.
    quantum: usize,
    /// The plugin's main output layout, and an effect's input layout.
    layout: &'static str,
    /// The device's channels, which play the layout's first channels and silence on any more.
    device_channels: usize,
    /// The whole latency from the device's input to its output, in frames at `sample_rate`: the
    /// plugin's latency and the quanta the realtime endpoint holds before playing.
    latency: u32,
    tempo: f64,
    time_signature: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    editor: Option<Editor>,
    /// The measurements of the whole run, unless the chain stopped playing.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    measurements: Option<Measurements>,
    /// Helpers replaced by new ones from the last snapshot.
    recoveries: u32,
    /// The device's underruns and overruns.
    xruns: u64,
    /// The device's errors after which it played on.
    device_errors: Vec<String>,
    /// The device's error that stopped it, or that it stopped calling back, and the run with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    device_stopped: Option<String>,
    /// Why no new helper could replace one that crashed or stalled, which ended the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    recovery_failed: Option<String>,
    /// Other things the run told people, such as an editor it could not keep in front.
    notes: Vec<String>,
    passed: bool,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct StateFile {
    path: String,
    restored: bool,
    saved: bool,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Editor {
    open: bool,
    /// Why it is not open.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    detail: Option<String>,
}

/// A tempo the transport can carry.
fn tempo(text: &str) -> Result<f64, String> {
    let mut transport = Transport::new(0, true);
    transport.tempo = text.parse().ok();
    match transport.tempo {
        Some(tempo) if transport.validate().is_ok() => Ok(tempo),
        _ => Err(TEMPO.to_owned()),
    }
}

/// A time signature the transport can carry: `<beats>/<note value>`.
fn time_signature(text: &str) -> Result<TimeSignature, String> {
    let meter = text
        .split_once('/')
        .and_then(|(beats, value)| {
            Some(TimeSignature::new(beats.parse().ok()?, value.parse().ok()?))
        })
        .ok_or_else(|| TIME_SIGNATURE.to_owned())?;
    let mut transport = Transport::new(0, true);
    transport.time_signature = Some(meter);
    transport
        .validate()
        .map(|()| meter)
        .map_err(|_| TIME_SIGNATURE.to_owned())
}

/// The transport the run starts with: playing from the first frame, at bar 0 and beat 0.
fn transport(arguments: &Arguments) -> Transport {
    let mut transport = Transport::new(0, true);
    transport.tempo = Some(arguments.tempo);
    transport.time_signature = Some(arguments.time_signature);
    transport.beat_position = Some(0.0);
    transport.bar_position = Some(BarPosition::new(0.0, 0));
    transport
}

fn chain_error(error: &plughost::Error) -> ToolError {
    ToolError::new(CHAIN, error)
}

#[expect(
    clippy::disallowed_methods,
    reason = "with --json, the lines for people go to standard error"
)]
pub fn run(helper: &Path, arguments: &Arguments, out: &mut dyn Write) -> Result<Exit, ToolError> {
    // With `--json`, `out` holds the JSON alone.
    let mut stderr = std::io::stderr();
    let people: &mut dyn Write = if arguments.json {
        &mut stderr
    } else {
        &mut *out
    };
    let (start, plugin, info, count) = match (&arguments.chain, &arguments.target) {
        (Some(path), _) => {
            let definition =
                ChainDefinition::read(path).map_err(|error| ToolError::new(CHAIN_FILE, &error))?;
            if definition.slots.len() != 1 {
                return Err(ToolError::message(format!(
                    "{CHAIN_SLOTS} {}",
                    definition.slots.len()
                )));
            }
            let catalog = arguments.folders.catalog(helper)?;
            let (plugin, info) = catalog
                .plugins()
                .into_iter()
                .find(|(plugin, _)| *plugin.id() == definition.slots[0].plugin)
                .map(|(plugin, info)| (plugin, info.clone()))
                .ok_or_else(|| ToolError::message(not_found(&definition.slots[0].plugin)))?;
            (Start::Definition(definition), plugin, info, 1)
        }
        (None, Some(target)) => {
            arguments.folders.unused(FOLDERS_WITHOUT_CHAIN)?;
            let discovery = discover(
                helper,
                target,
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
            let count = classes.len();
            let (plugin, info) = classes
                .into_iter()
                .next()
                .ok_or_else(|| ToolError::message(NO_CLASS.to_owned()))?;
            (Start::Target, plugin, info, count)
        }
        // Clap requires a target without `--chain`.
        (None, None) => return Err(ToolError::message(NO_TARGET_OR_CHAIN.to_owned())),
    };
    let instrument = info.kind == PluginKind::Instrument;
    let state_path = arguments
        .state
        .clone()
        .unwrap_or_else(|| state::default_path(&info));
    // A definition keeps its own state unless `--state` names a file in its place.
    let (slot, restored) = match (&start, &arguments.state) {
        (Start::Definition(_), None) => (ChainSlot::new(plugin.clone()), false),
        _ => state::slot(&plugin, &state_path)?,
    };

    let device = cpal::default_host().default_output_device();
    let (device, device_config) = device
        .and_then(|device| {
            let config = device.default_output_config().ok()?;
            (config.sample_format() == cpal::SampleFormat::F32).then_some((device, config))
        })
        .ok_or_else(|| ToolError::message(NO_DEVICE.to_owned()))?;
    let rate = device_config.sample_rate();
    let channels = usize::from(device_config.channels());
    let mut stream_config = device_config.config();
    let mut quantum = arguments.quantum as usize;
    // The device calls back with sizes in this range only; WASAPI's shared mode has one, its
    // period.
    if let cpal::SupportedBufferSize::Range { min, max } = *device_config.buffer_size() {
        quantum = quantum.clamp(min as usize, max as usize);
        stream_config.buffer_size = cpal::BufferSize::Fixed(quantum as u32);
    }
    let (ports, midi) = Ports::open(
        arguments.midi_input.as_deref(),
        arguments.midi_output.as_deref(),
    )?;
    let source = match &arguments.input {
        _ if instrument && ports.plays() => Source::Played,
        _ if instrument => Source::Note,
        Some(path) => Source::File {
            audio: audio::read_wav(path, arguments.layout.channels(), rate)?,
            position: 0,
        },
        None => Source::Tone,
    };

    let mut chain = match start {
        Start::Target => Chain::spawn(helper, &[slot], &SpawnOptions::default())
            .map_err(|error| chain_error(&error))?,
        Start::Definition(mut definition) => {
            // The state file, when it exists, takes the place of the definition's state.
            if let Some(state) = &slot.state {
                definition.slots[0].state = Some(SlotState::Inline(state.clone()));
            }
            definition
                .open(
                    helper,
                    |id| (id == plugin.id()).then(|| plugin.clone()),
                    &SpawnOptions::default(),
                )
                .map_err(|error| ToolError::new(CHAIN, &error))?
        }
    };
    arguments
        .track
        .tell(&mut chain)
        .map_err(|error| chain_error(&error))?;
    let layout = arguments.layout;
    let input = if instrument { Layout::None } else { layout };
    let mut config = chain
        .main_bus_config(f64::from(rate), quantum, input, &[layout])
        .map_err(|error| chain_error(&error))?;
    config.mode = ProcessMode::Realtime;
    chain
        .prepare_audio(&config)
        .map_err(|error| chain_error(&error))?;
    let endpoint = chain
        .realtime_endpoint(
            &RealtimeConfig::new(quantum)
                .with_midi_learn(arguments.midi_learn)
                .with_mpe(arguments.mpe),
        )
        .map_err(|error| chain_error(&error))?;
    let latency = chain
        .start_realtime()
        .map_err(|error| chain_error(&error))?;
    let processed = Arc::new(Histogram::new());
    let (wake, wakes) = mpsc::sync_channel(WAKES);
    let mut callback = Callback::new(
        endpoint,
        (Arc::clone(&processed), ResyncSignal::new(wake.clone())),
        (quantum, f64::from(rate)),
        layout,
        source,
        transport(arguments),
        midi,
    );
    // A device that stops calling back leaves the endpoint's status as it was, so the stream's
    // callbacks are counted and its errors go to the control loop, which tells those that stopped
    // the device from those after which it plays on. cpal may call both on the audio thread, so
    // nothing there allocates or waits: errors other than underruns go through a bounded channel
    // the control loop empties every second, which drops them when full rather than block.
    let reports = Arc::new(StreamReports::default());
    let (called, reporting) = (Arc::clone(&reports), Arc::clone(&reports));
    let (device_errors, stream_errors) = mpsc::sync_channel(16);
    let stream = device
        .build_output_stream::<f32, _, _>(
            stream_config,
            move |data, _| {
                callback.fill(data, channels, Instant::now());
                called.callbacks.fetch_add(1, Ordering::Relaxed);
            },
            move |error: cpal::Error| reporting.error(error, &device_errors),
            None,
        )
        .and_then(|stream| stream.play().map(|()| stream))
        .map_err(|error| ToolError::new(DEVICE, &error))?;

    let mut ran = Ran {
        target: match (&arguments.chain, &arguments.target) {
            (Some(path), _) => path.display().to_string(),
            (None, target) => target.as_ref().map(ToString::to_string).unwrap_or_default(),
        },
        class: Class::new(&plugin, &info),
        classes: count,
        state: StateFile {
            path: state_path.display().to_string(),
            restored,
            saved: false,
        },
        sample_rate: rate,
        quantum,
        layout: layout.name(),
        device_channels: channels,
        latency,
        tempo: arguments.tempo,
        time_signature: format!(
            "{}/{}",
            arguments.time_signature.numerator, arguments.time_signature.denominator
        ),
        seconds: arguments.seconds,
        editor: None,
        measurements: None,
        recoveries: 0,
        xruns: 0,
        device_errors: Vec::new(),
        device_stopped: None,
        recovery_failed: None,
        notes: Vec::new(),
        passed: false,
    };
    let mut lines = vec![format!(
        "{} | {} | {}",
        info.name,
        info.vendor,
        plugin.id().class_id()
    )];
    if count > 1 {
        lines.push(format!(
            "the first of {count} classes; choose another with --class"
        ));
    }
    if restored {
        lines.push(format!("state restored from {}", state_path.display()));
    }
    lines.push(format!(
        "playing at {rate} Hz in quanta of {quantum} frames, latency {latency} frames, at {} BPM in {}",
        arguments.tempo, ran.time_signature
    ));
    let mut layout_line = format!("in {layout}, on {channels} device channels");
    if channels < layout.channels() {
        layout_line.push_str(&format!(
            "; the device plays the first {channels} of the layout's {}",
            layout.channels()
        ));
    }
    lines.push(layout_line);
    lines.extend(ports.lines());
    if !arguments.no_editor {
        #[cfg(target_os = "macos")]
        if (arguments.keep_in_front || arguments.frames)
            && let Err(error) = chain.keep_editors_in_front()
        {
            let note = format!("{}: {}", crate::errors::NOT_IN_FRONT, describe(&error));
            lines.push(note.clone());
            ran.notes.push(note);
        }
        let editor = match chain.open_editor(0) {
            Ok(()) => {
                lines.push("editor open".to_owned());
                Editor {
                    open: true,
                    detail: None,
                }
            }
            Err(error) => {
                let detail = describe(&error);
                lines.push(format!("{NO_EDITOR}: {detail}"));
                Editor {
                    open: false,
                    detail: Some(detail),
                }
            }
        };
        ran.editor = Some(editor);
    }
    lines.push(match arguments.seconds {
        Some(seconds) if arguments.json => format!(
            "stopping after {seconds} seconds and saving the state to {}",
            state_path.display()
        ),
        Some(seconds) => format!(
            "stopping after {seconds} seconds, or on Enter, and saving the state to {}",
            state_path.display()
        ),
        None => format!(
            "press Enter to stop and save the state to {}",
            state_path.display()
        ),
    });
    #[cfg(target_os = "macos")]
    let frames = arguments.frames;
    #[cfg(not(target_os = "macos"))]
    let frames = false;
    let quantum_time = Duration::from_secs_f64(quantum as f64 / f64::from(rate));
    let mut notes = Vec::new();
    let measure = Measure::start(&mut chain, quantum_time, processed, frames, &mut notes);
    lines.extend(notes.iter().cloned());
    ran.notes.extend(notes);
    lines.push(format!(
        "reporting every {REPORT_EVERY} seconds; a quantum is late after one quantum"
    ));
    for line in lines {
        let _ = writeln!(people, "{line}");
    }
    let _ = people.flush();

    let (mut chain, snapshot) = play(
        chain,
        measure,
        (&reports, &stream_errors, &wakes),
        &ports,
        (arguments.seconds, (!arguments.json).then_some(wake)),
        &mut ran,
        people,
    )?;
    for line in ports.dropped() {
        let _ = writeln!(people, "{line}");
        ran.notes.push(line);
    }
    let recovered = ran.recovery_failed.is_none();
    ran.state.saved = if recovered {
        state::save(&mut chain, &state_path)?
    } else {
        // The chain's helper died or hung, so the state is the one it last saved.
        let state = snapshot.slots.first().and_then(|slot| slot.state.as_ref());
        state::write(state, &state_path)?
    };
    let saved = if ran.state.saved && recovered {
        format!("state saved to {}", state_path.display())
    } else if ran.state.saved {
        format!(
            "the last snapshot's state saved to {}",
            state_path.display()
        )
    } else {
        "the plugin saves no state; no state file written".to_owned()
    };
    let _ = writeln!(people, "{saved}");
    // The stream owns the endpoint; dropping it stops the callbacks before the chain stops.
    drop(stream);
    // A helper that died or hung would fail or hold up the stop; dropping the chain ends it.
    if recovered {
        chain.stop_realtime().map_err(|error| chain_error(&error))?;
    }
    ran.passed = ran.device_stopped.is_none() && recovered;
    if arguments.json {
        json::write(OUTPUT, &ran, out).map_err(|error| ToolError::new(WRITE, &error))?;
    }
    Ok(if ran.passed {
        Exit::Passed
    } else {
        Exit::Failed
    })
}

/// What the output stream reported since the last look, of the errors it plays on after: their
/// descriptions, and its underruns and overruns.
#[derive(Debug)]
struct DeviceReport {
    errors: Vec<String>,
    xruns: usize,
}

impl DeviceReport {
    /// The report as lines for people.
    fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .errors
            .iter()
            .map(|error| format!("{DEVICE_REPORTED}: {error}"))
            .collect();
        if self.xruns > 0 {
            lines.push(format!("{DEVICE_XRUNS} {}", self.xruns));
        }
        lines
    }
}

/// The kinds of error cpal documents as ending a stream.
const STOPPING: [cpal::ErrorKind; 2] = [
    cpal::ErrorKind::DeviceNotAvailable,
    cpal::ErrorKind::StreamInvalidated,
];

/// What the output stream's callbacks leave for the control loop: counts and an index, which the
/// audio thread stores without allocating or waiting.
#[derive(Debug, Default)]
struct StreamReports {
    /// The output callbacks so far.
    callbacks: AtomicU64,
    /// Underruns and overruns since the control loop last looked.
    xruns: AtomicUsize,
    /// One more than the index in [`STOPPING`] of the first error that stopped the stream; 0
    /// before one.
    stopped: AtomicUsize,
}

impl StreamReports {
    /// Takes an error of the stream: counts an underrun or overrun, and sends the others through
    /// `others`, which drops them when full. One that stopped the stream is also recorded apart,
    /// so that the control loop finds it however many errors came before it.
    fn error(&self, error: cpal::Error, others: &mpsc::SyncSender<cpal::Error>) {
        if error.kind() == cpal::ErrorKind::Xrun {
            self.xruns.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if let Some(index) = STOPPING.iter().position(|kind| *kind == error.kind()) {
            let _ =
                self.stopped
                    .compare_exchange(0, index + 1, Ordering::Relaxed, Ordering::Relaxed);
        }
        let _ = others.try_send(error);
    }

    /// What the stream reported since the last look, `others` being the errors [`Self::error`]
    /// sent, as [`device_errors`] takes it.
    fn take(&self, others: &mpsc::Receiver<cpal::Error>) -> Result<DeviceReport, cpal::Error> {
        let stopped = self
            .stopped
            .load(Ordering::Relaxed)
            .checked_sub(1)
            .and_then(|index| STOPPING.get(index))
            .copied();
        device_errors(
            self.xruns.swap(0, Ordering::Relaxed),
            stopped,
            others.try_iter(),
        )
    }
}

/// The output stream's `xruns`, underruns or overruns, and other `errors` since the last look,
/// as the run takes them: the first that says the stream stopped, else the kind of the error that
/// `stopped` it when the errors no longer hold that error, or a report of the others. cpal
/// documents only an unavailable device and an invalidated stream as ending it. It reports others
/// after which it plays on, such as a change of default device the stream followed, a refused
/// real-time priority, and the `Other` errors CoreAudio reports for a buffer it fills with silence
/// in place of the plugin's audio. After some errors of any kind it stops calling back, as WASAPI
/// does after one in getting or releasing a buffer, which [`Liveness`] finds instead.
fn device_errors(
    xruns: usize,
    stopped: Option<cpal::ErrorKind>,
    errors: impl IntoIterator<Item = cpal::Error>,
) -> Result<DeviceReport, cpal::Error> {
    let mut reported = Vec::new();
    for error in errors {
        if STOPPING.contains(&error.kind()) {
            return Err(error);
        }
        reported.push(describe(&error));
    }
    if let Some(kind) = stopped {
        return Err(cpal::Error::new(kind));
    }
    Ok(DeviceReport {
        errors: reported,
        xruns,
    })
}

/// How long the output stream may go without calling back before the run takes the device as
/// stopped. The device calls back every quantum, a fraction of a second even for the largest
/// quanta at low rates, and a CoreAudio stream that moves to a new default device pauses for
/// less, so a stream silent this long has stopped.
const SILENT_AFTER: Duration = Duration::from_secs(2);

/// Watches the count of the output stream's callbacks at the control loop's checks.
#[derive(Debug)]
struct Liveness {
    /// The count at the check that last saw it move.
    callbacks: u64,
    /// When that check was.
    since: Instant,
    /// The checks since, at which the count stood still.
    still: u32,
}

impl Liveness {
    /// Watching from a check at `now` that saw `callbacks`.
    fn new(callbacks: u64, now: Instant) -> Liveness {
        Liveness {
            callbacks,
            since: now,
            still: 0,
        }
    }

    /// Whether the stream stopped calling back, given the count of its `callbacks` at a check at
    /// `now`: the count stood still at this check and the one before, and [`SILENT_AFTER`] or
    /// more after the check that last saw it move. Two checks keep the first one after the whole
    /// process was paused, as by the system sleeping, from mistaking the pause for a stop.
    fn stopped(&mut self, callbacks: u64, now: Instant) -> bool {
        if callbacks != self.callbacks {
            *self = Liveness::new(callbacks, now);
            return false;
        }
        self.still += 1;
        self.still >= 2 && now.saturating_duration_since(self.since) >= SILENT_AFTER
    }
}

/// Keeps the chain playing until Enter, when `stdin` gives a sender to wake it with, or for
/// `seconds`, or until the output device stops, by an error or by no longer calling back:
/// resynchronizes the endpoint once the callback says through `wakes` that it asks to be and the
/// helper has finished what was submitted, snapshots the chain while it is well, moves the
/// endpoint to a new helper from the last snapshot when the helper exits or its processing
/// stalls, or until no new helper can take its place, and reports the device's `errors` and the MIDI `ports`' changes
/// each second and the measurements every [`REPORT_EVERY`] seconds and at the end, to `out` and
/// into `ran`. Returns the chain with the last snapshot taken of it.
fn play(
    mut chain: Chain,
    mut measure: Measure,
    (reports, errors, wakes): (
        &StreamReports,
        &mpsc::Receiver<cpal::Error>,
        &mpsc::Receiver<Wake>,
    ),
    ports: &Ports,
    (seconds, stdin): (Option<u32>, Option<mpsc::SyncSender<Wake>>),
    ran: &mut Ran,
    out: &mut dyn Write,
) -> Result<(Chain, ChainSnapshot), ToolError> {
    if let Some(wake) = stdin {
        std::thread::spawn(move || {
            let read = std::io::stdin().lock().read_line(&mut String::new());
            // Input that ends without a line, as from a script, ends only a run with no time set.
            if seconds.is_none() || matches!(read, Ok(length) if length > 0) {
                let _ = wake.send(Wake::Line);
            }
        });
    }
    let mut snapshot = chain.snapshot().map_err(|error| chain_error(&error))?;
    // From the start of playing, however long the checks below take.
    let end = seconds.map(|seconds| Instant::now() + Duration::from_secs(seconds.into()));
    let mut liveness = Liveness::new(reports.callbacks.load(Ordering::Relaxed), Instant::now());
    let mut second = 0u32;
    let mut check = Instant::now() + Duration::from_secs(1);
    while end.is_none_or(|end| Instant::now() < end) {
        let stop = match wait(wakes, end.map_or(check, |end| end.min(check))) {
            Some(Wake::Line) => true,
            // The endpoint plays its fallback until then, so this is not left to the next check.
            // A helper still processing what was submitted may be held up in a plugin, which would
            // hold up the resynchronization until the control timeout: the check sees to that one.
            Some(Wake::Resync) => {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the endpoint is given DRAIN to play out what it holds; nothing signals that"
                )]
                std::thread::sleep(DRAIN);
                if chain
                    .realtime_status()
                    .is_some_and(|status| status.resync && status.stalled.is_zero())
                {
                    let _ = chain.resync_realtime();
                }
                continue;
            }
            None => false,
        };
        check = Instant::now() + Duration::from_secs(1);
        let stopped = match reports.take(errors) {
            Ok(reported) => {
                for line in reported.lines() {
                    let _ = writeln!(out, "{line}");
                }
                ran.xruns += reported.xruns as u64;
                ran.device_errors.extend(reported.errors);
                liveness
                    .stopped(reports.callbacks.load(Ordering::Relaxed), Instant::now())
                    .then(|| DEVICE_SILENT.to_owned())
            }
            Err(error) => Some(describe(&error)),
        };
        for line in ports.changes() {
            let _ = writeln!(out, "{line}");
            ran.notes.push(line);
        }
        if let Some(stopped) = stopped {
            let _ = writeln!(out, "{DEVICE}: {stopped}");
            ran.device_stopped = Some(stopped);
            break;
        }
        if stop {
            break;
        }
        second += 1;
        let exit = chain.helper_monitor().exit_status();
        let Some(status) = chain.realtime_status() else {
            break;
        };
        let mut recover = exit.is_some() || status.stalled > HANG_AFTER;
        // A helper that hung or died since the check above fails the resynchronization.
        if status.resync && !recover && chain.resync_realtime().is_err() {
            recover = true;
        }
        if recover {
            let _ = writeln!(out, "the helper stopped; recovering from the last snapshot");
            let mut notes = Vec::new();
            measure.replacing(&chain, &mut notes);
            for note in &notes {
                let _ = writeln!(out, "{note}");
            }
            ran.notes.extend(notes);
            // The endpoint moves to the new chain; the callback keeps it. On a failure it stays
            // with this chain, playing its fallback.
            match chain.recover_realtime(&snapshot.slots) {
                Ok(recovered) => {
                    chain = recovered;
                    ran.recoveries += 1;
                }
                Err(error) => {
                    let failed = describe(&error);
                    let _ = writeln!(out, "{RECOVERY}: {failed}");
                    ran.recovery_failed = Some(failed);
                    break;
                }
            }
        } else if second.is_multiple_of(SNAPSHOT_EVERY)
            && !status.resync
            && status.stalled < HANG_AFTER / 10
        {
            // A helper that died since the check above fails the snapshot; the next check finds
            // its exit and recovers from the previous one.
            if let Ok(taken) = chain.snapshot() {
                snapshot = taken;
            }
        }
        if second.is_multiple_of(REPORT_EVERY) {
            let _ = writeln!(out, "{}", measure.report(&chain, &status));
        }
    }
    if let Some(status) = chain.realtime_status() {
        let summary = measure.summary(&chain, &status);
        let _ = writeln!(out, "{}", summary.summary_line());
        ran.measurements = Some(summary);
    }
    Ok((chain, snapshot))
}

/// Waits until `until` for what wakes the control loop sooner, and answers `None` at `until`.
fn wait(wakes: &mpsc::Receiver<Wake>, until: Instant) -> Option<Wake> {
    let wait = until.saturating_duration_since(Instant::now());
    match wakes.recv_timeout(wait) {
        Ok(wake) => Some(wake),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
        // The callback keeps a sender while the stream plays.
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            #[expect(
                clippy::disallowed_methods,
                reason = "with the senders gone, the wait goes on as the timeout would have"
            )]
            std::thread::sleep(wait);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::ErrorKind::{
        BackendError, DeviceChanged, DeviceNotAvailable, Other, RealtimeDenied, StreamInvalidated,
        Xrun,
    };

    #[test]
    fn a_resynchronization_ends_the_wait_before_the_next_check() {
        let (wake, wakes) = mpsc::sync_channel(WAKES);
        let _ = wake.try_send(Wake::Resync);
        let check = Instant::now() + Duration::from_secs(60);
        assert_eq!(wait(&wakes, check), Some(Wake::Resync));
        assert!(Instant::now() < check);
    }

    #[test]
    fn an_error_that_stopped_the_stream_fails_the_run() {
        for (errors, stopped) in [
            (
                [Other, DeviceNotAvailable, DeviceChanged],
                DeviceNotAvailable,
            ),
            (
                [DeviceChanged, BackendError, StreamInvalidated],
                StreamInvalidated,
            ),
        ] {
            let error = device_errors(3, None, errors.map(cpal::Error::new)).unwrap_err();
            assert_eq!(error.kind(), stopped);
        }
    }

    #[test]
    fn xruns_and_errors_after_which_the_stream_plays_let_the_run_play_on() {
        let errors = [DeviceChanged, RealtimeDenied, Other].map(cpal::Error::new);
        let reported = device_errors(2, None, errors).unwrap();
        assert_eq!((reported.errors.len(), reported.xruns), (3, 2));
        let notes = reported.lines();
        assert_eq!(notes.len(), 4);
        for note in &notes[..3] {
            assert!(note.starts_with(DEVICE_REPORTED), "{notes:?}");
        }
        assert_eq!(notes[3], format!("{DEVICE_XRUNS} 2"));
        assert!(device_errors(0, None, []).unwrap().lines().is_empty());
    }

    #[test]
    fn a_stop_after_more_errors_than_the_channel_holds_still_fails_the_run() {
        let reports = StreamReports::default();
        let (others, received) = mpsc::sync_channel(16);
        for _ in 0..16 {
            reports.error(cpal::Error::new(Other), &others);
        }
        reports.error(cpal::Error::new(Xrun), &others);
        reports.error(cpal::Error::new(StreamInvalidated), &others);
        reports.error(cpal::Error::new(DeviceNotAvailable), &others);
        let error = reports.take(&received).unwrap_err();
        assert_eq!(error.kind(), StreamInvalidated);
        assert!(received.try_iter().next().is_none());

        let reports = StreamReports::default();
        reports.error(cpal::Error::new(Xrun), &others);
        reports.error(cpal::Error::new(Other), &others);
        let reported = reports.take(&received).unwrap();
        assert_eq!((reported.errors.len(), reported.xruns), (1, 1));
        assert_eq!(reports.take(&received).unwrap().xruns, 0);
    }

    #[test]
    fn a_stream_that_stops_calling_back_fails_the_run_whatever_it_reported() {
        let start = Instant::now();
        let at = |seconds: f64| start + Duration::from_secs_f64(seconds);
        let mut liveness = Liveness::new(10, start);
        assert!(!liveness.stopped(200, at(1.0)));
        assert!(!liveness.stopped(200, at(2.0)));
        assert!(!liveness.stopped(200, at(2.9)));
        assert!(liveness.stopped(200, at(3.0)));
    }

    #[test]
    fn a_stream_that_calls_back_or_paused_with_the_process_lets_the_run_play_on() {
        let start = Instant::now();
        let at = |seconds: f64| start + Duration::from_secs_f64(seconds);
        // A stream that calls back, however few times between checks.
        let mut liveness = Liveness::new(0, start);
        for (second, callbacks) in (1..10).zip([1, 2, 3, 3, 4, 4, 5, 5, 6]) {
            assert!(!liveness.stopped(callbacks, at(f64::from(second))));
        }
        // The first check after the process slept, before the stream called back again.
        let mut liveness = Liveness::new(5, start);
        assert!(!liveness.stopped(5, at(3600.0)));
        assert!(!liveness.stopped(6, at(3601.0)));
        // The first checks of the run, however short the last one.
        let mut liveness = Liveness::new(0, start);
        assert!(!liveness.stopped(0, at(1.0)));
        assert!(!liveness.stopped(0, at(1.1)));
    }

    #[test]
    fn the_json_output_keeps_the_shape_of_its_schema() {
        let ran = Ran {
            target: "plugin.clap".to_owned(),
            class: Class {
                id: "class".to_owned(),
                format: "clap",
                name: "Name".to_owned(),
                vendor: "Vendor".to_owned(),
                version: "1.0".to_owned(),
                kind: "instrument",
                replaces: Vec::new(),
            },
            classes: 2,
            state: StateFile {
                path: "class.plughost-state".to_owned(),
                restored: true,
                saved: false,
            },
            sample_rate: 48_000,
            quantum: 256,
            layout: "surround51",
            device_channels: 2,
            latency: 480,
            tempo: 90.0,
            time_signature: "7/8".to_owned(),
            seconds: Some(10),
            editor: Some(Editor {
                open: false,
                detail: Some("no editor".to_owned()),
            }),
            measurements: Some(Measurements {
                seconds: 10.0,
                quanta: 1875,
                processing: measure::Processing {
                    times: measure::Times {
                        mean_ms: Some(0.5),
                        mean_percent: Some(9.375),
                        longest_ms: 1.0,
                        longest_percent: 18.75,
                    },
                    p99_ms: Some(0.75),
                    p99_percent: Some(14.0625),
                    p99_9_ms: Some(0.9),
                    p99_9_percent: Some(16.875),
                },
                completion: measure::Times {
                    mean_ms: Some(0.6),
                    mean_percent: Some(11.25),
                    longest_ms: 2.0,
                    longest_percent: 37.5,
                },
                late: 0,
                missed: 3,
                overflows: 0,
                dropped_events: 0,
                late_events: 1,
                helper_cpu_percent: 2.5,
                editor_frames: None,
            }),
            recoveries: 1,
            xruns: 4,
            device_errors: vec!["the default device changed".to_owned()],
            device_stopped: Some("the device is no longer available".to_owned()),
            recovery_failed: Some("the plugin refused its state".to_owned()),
            notes: vec!["a note".to_owned()],
            passed: false,
        };
        let mut written = Vec::new();
        json::write(OUTPUT, &ran, &mut written).unwrap();
        let written: serde_json::Value = serde_json::from_slice(&written).unwrap();
        assert_eq!(
            written,
            serde_json::json!({
                "schema": 2,
                "stable": true,
                "target": "plugin.clap",
                "class": {
                    "id": "class",
                    "format": "clap",
                    "name": "Name",
                    "vendor": "Vendor",
                    "version": "1.0",
                    "kind": "instrument",
                    "replaces": [],
                },
                "classes": 2,
                "state": {"path": "class.plughost-state", "restored": true, "saved": false},
                "sample_rate": 48000,
                "quantum": 256,
                "layout": "surround51",
                "device_channels": 2,
                "latency": 480,
                "tempo": 90.0,
                "time_signature": "7/8",
                "seconds": 10,
                "editor": {"open": false, "detail": "no editor"},
                "measurements": {
                    "seconds": 10.0,
                    "quanta": 1875,
                    "processing": {
                        "mean_ms": 0.5,
                        "mean_percent": 9.375,
                        "longest_ms": 1.0,
                        "longest_percent": 18.75,
                        "p99_ms": 0.75,
                        "p99_percent": 14.0625,
                        "p99_9_ms": 0.9,
                        "p99_9_percent": 16.875,
                    },
                    "completion": {
                        "mean_ms": 0.6,
                        "mean_percent": 11.25,
                        "longest_ms": 2.0,
                        "longest_percent": 37.5,
                    },
                    "late": 0,
                    "missed": 3,
                    "overflows": 0,
                    "dropped_events": 0,
                    "late_events": 1,
                    "helper_cpu_percent": 2.5,
                },
                "recoveries": 1,
                "xruns": 4,
                "device_errors": ["the default device changed"],
                "device_stopped": "the device is no longer available",
                "recovery_failed": "the plugin refused its state",
                "notes": ["a note"],
                "passed": false,
            })
        );
    }
}
