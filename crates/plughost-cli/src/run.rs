//! `plughost run`: plays a plugin through an audio device, with the plugin in a helper. Effects
//! process a device's input, a WAV file, looped, or a tone; instruments play a repeating note, or a
//! MIDI input port plays either, and a MIDI output port takes the events the plugin outputs. The
//! editor opens in the helper's window. Enter, or a signal to end, ends the run and saves the plugin's state to a file,
//! which the next run with that file restores; a line `r`, or with `--watch` a build that changes the
//! bundle, reloads the plugin while it plays. A helper that cannot be replaced once it failed ends
//! the run with the last snapshot's state saved, and the run fails. An output device that stops ends
//! the run as Enter does, and the run fails. While it plays, it reports how long the helper takes
//! to process each quantum and to complete it, and how much CPU time it uses, and on macOS with
//! `--frames`, how often the editor's window changes. With `--json` the reports go to stderr, the
//! time alone ends the run, and one JSON object of what the run did follows its end.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender};
use std::time::{Duration, Instant};

use plughost::{
    BarPosition, Chain, ChainDefinition, ChainLayout, ChainSlot, Layout, PluginKind, SlotState,
    SpawnOptions, TimeSignature, Transport,
};
use serde::Serialize;

use crate::catalog::{Folders, not_found};
use crate::errors::{
    CHAIN, CHAIN_FILE, FOLDERS_WITHOUT_CHAIN, NO_CLASS, NO_TARGET_OR_CHAIN, SCAN_FAILED,
    TIME_SIGNATURE, WRITE,
};
use crate::json::{self, Class, Output};
use crate::playback::{
    Choice, Copies, Dress, MAX_QUANTUM, Measurements, Opener, Ports, Reloaded, Session, Settings,
    Wake, wait,
};
use crate::signals::{Signals, read_line};
use crate::target::{Dialogs, Discovery, Target, discover};
use crate::{Exit, ToolError, describe, devices, state};

/// The schema of `run --json`'s output, counted apart from the other commands'
/// schemas, and whether it keeps to it.
pub(crate) const OUTPUT: Output = Output {
    schema: 2,
    stable: true,
};

/// Seconds between reports of the measurements.
const REPORT_EVERY: u32 = 5;
/// The line on the standard input that reloads the plugin.
const RELOAD: &str = "r";

#[derive(clap::Args)]
pub(crate) struct Arguments {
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
    /// Take the MIDI input's MPE as per-note expression where the plugin has it
    #[arg(long, requires = "midi_input")]
    mpe: bool,
    #[command(flatten)]
    track: crate::render::Track,
    /// WAV file effects process, looped; a tone without one. An instrument takes none
    #[arg(long, value_name = "WAV")]
    input: Option<PathBuf>,
    /// Audio device to play on, by the name or the ID `plughost devices` lists; the system's
    /// default otherwise, which the run follows when it changes
    #[arg(long, value_name = "DEVICE")]
    output_device: Option<String>,
    /// Audio device whose input effects process, by its name or ID, `default` for the system's
    /// default input, or `system` for what other programs play, on Linux through PipeWire
    #[arg(long, value_name = "DEVICE", conflicts_with = "input")]
    input_device: Option<String>,
    /// Play a copy of the plugin's bundle, and reload it, with its state and without a gap, when a
    /// build has changed the bundle; a line `r` on the standard input reloads it at any time
    #[arg(long)]
    watch: bool,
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
    /// MIDI output port the events the plugin outputs go to, as the audio they come with plays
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
pub(crate) struct Ran {
    /// The target as given, or the `--chain` file.
    target: String,
    /// The class played.
    class: Class,
    /// The classes the target has, of which the run played the first; 1 with `--class` or
    /// `--chain`.
    classes: usize,
    state: StateFile,
    /// The device's rate, which the plugin runs at, in Hz. This and what follows of the device is
    /// as the run ended.
    sample_rate: u32,
    /// Frames per device callback. For variable callbacks, the processing quantum.
    quantum: usize,
    /// Frames the plugin processes at once, including when a callback spans several blocks.
    processing_quantum: usize,
    /// The most frames a callback of the device has.
    device_frames: usize,
    /// The name of the device played on, as the run ended, while the system has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    output_device: Option<String>,
    /// The name of the device whose input the plugin processed, with `--input-device`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    input_device: Option<String>,
    /// `--layout`: the plugin's main output layout, and an effect's input layout.
    layout: &'static str,
    /// The device's channels, which play the layout's first channels and silence on any more.
    device_channels: usize,
    /// Chain latency in frames at `sample_rate`, including the plugin and the processing
    /// quanta held by the realtime endpoint.
    latency: u32,
    /// Additional frames from the device's reported input and output latencies and the
    /// buffering needed for fixed processing blocks.
    device_latency: usize,
    /// `--tempo`.
    tempo: f64,
    /// `--time-signature`, as `"<beats>/<note value>"`.
    time_signature: String,
    /// `--seconds`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    seconds: Option<u32>,
    /// Whether the editor opened; absent with `--no-editor`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    editor: Option<Editor>,
    /// The measurements of the whole run, unless the chain stopped playing.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    measurements: Option<Measurements>,
    /// Helpers replaced by new ones from the last snapshot.
    recoveries: u32,
    /// The reloads of the plugin's bundle, in order.
    reloads: Vec<Reloaded>,
    /// The device's underruns and overruns.
    xruns: u64,
    /// Changes of default device or format after which it played on, as texts for people.
    device_changes: Vec<String>,
    /// The device's errors after which it played on, as texts for people.
    device_errors: Vec<String>,
    /// The device's error that stopped it, or that it stopped calling back, and the run with it,
    /// as a text for people.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    device_stopped: Option<String>,
    /// Why no new helper could replace one that crashed or stalled, which ended the run, as a
    /// text for people.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(transform = crate::schema::never_null))]
    recovery_failed: Option<String>,
    /// Other things the run told people, such as an editor it could not keep in front.
    notes: Vec<String>,
    /// Whether the device played to the end and every helper that failed was replaced, as exit
    /// code 0 says.
    passed: bool,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct StateFile {
    /// The state file.
    path: String,
    /// Whether the run started from it.
    restored: bool,
    /// Whether the run saved the plugin's state to it.
    saved: bool,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
struct Editor {
    /// Whether the editor opened.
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
        _ => Err("the tempo must be a positive number of quarter notes per minute".to_owned()),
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

pub(crate) fn run(
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
    run_on(Box::new(devices::open), helper, arguments, out)
}

/// Runs on the devices `opener` opens.
#[expect(
    clippy::disallowed_methods,
    reason = "with --json, the lines for people go to standard error"
)]
fn run_on(
    opener: Opener,
    helper: &Path,
    arguments: &Arguments,
    out: &mut dyn Write,
) -> Result<Exit, ToolError> {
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
                    "run plays a chain definition of one slot, not {}",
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

    let source = match (&arguments.input, &arguments.input_device) {
        (Some(_), _) | (_, Some(_)) if instrument => {
            return Err(ToolError::message(
                "an instrument takes no audio: leave --input and --input-device out".to_owned(),
            ));
        }
        _ if instrument && arguments.midi_input.is_some() => Choice::Silence,
        _ if instrument => Choice::Note,
        (_, Some(_)) => Choice::Input,
        (Some(path), _) => Choice::File(path.clone()),
        (None, None) => Choice::Tone,
    };
    let output = devices::choice(arguments.output_device.as_deref(), false)?;
    let input = (arguments.input_device.as_deref())
        .map(|name| devices::choice(Some(name), true))
        .transpose()?;
    let ports = Ports::open(
        arguments.midi_input.as_deref(),
        arguments.midi_output.as_deref(),
    )?;
    // Dropped after the chain and the copies.
    let _signals;
    let copies = (arguments.watch)
        .then(|| Copies::new(std::slice::from_ref(&plugin)))
        .transpose()
        .map_err(|error| ToolError::new("could not copy the bundle", &error))?;
    let opened = (copies.as_ref()).map_or(&plugin, |copies| &copies.plugins[0]);

    let mut chain = match start {
        Start::Target => {
            let mut slot = slot;
            slot.plugin = opened.clone();
            Chain::spawn(helper, &[slot], &SpawnOptions::default())
                .map_err(|error| chain_error(&error))?
        }
        Start::Definition(mut definition) => {
            // The state file, when it exists, takes the place of the definition's state.
            if let Some(state) = &slot.state {
                definition.slots[0].state = Some(SlotState::Inline(state.clone()));
            }
            definition
                .open(
                    helper,
                    |id| (id == plugin.id()).then(|| opened.clone()),
                    &SpawnOptions::default(),
                )
                .map_err(|error| ToolError::new(CHAIN, &error))?
        }
    };
    arguments
        .track
        .tell(&mut chain)
        .map_err(|error| chain_error(&error))?;
    let mut session = Session::new(
        helper.to_owned(),
        copies,
        chain,
        vec![Class::new(&plugin, &info)],
        vec![plugin.clone()],
        dress(arguments),
    )?;
    session.watch(arguments.watch);
    let layout = arguments.layout;
    let port_lines = ports.0.lines();
    let settings = Settings {
        output,
        input,
        quantum: arguments.quantum as usize,
        layout: Some({
            let mut chain = ChainLayout::uniform(layout, 1);
            if instrument {
                chain.input = Layout::None;
            }
            chain
        }),
        source,
        midi_learn: arguments.midi_learn,
        mpe: arguments.mpe,
        transport: transport(arguments),
    };
    // From before the device plays, so that no signal ends the run without the end below.
    let (ask, asked) = std::sync::mpsc::channel();
    _signals = Signals::listen(move || {
        let _ = ask.send(());
    })?;
    let wakes = session.play(settings, opener, ports)?;
    let Some(player) = &mut session.player else {
        return Err(ToolError::message(CHAIN.to_owned()));
    };
    let waker = player.waker();
    std::thread::spawn(move || {
        if asked.recv().is_ok() {
            let _ = waker.send(Wake::End);
        }
    });
    let (rate, quantum, latency) = (
        player.shape.sample_rate,
        player.shape.quantum,
        player.latency,
    );
    let channels = player.format.output.map_or(0, |output| output.channels);
    let output_device = devices::name(&player.settings.output, false);
    let input_device =
        (player.settings.input.as_ref()).and_then(|input| devices::name(input, true));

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
        sample_rate: rate as u32,
        quantum: player.callback_frames(),
        processing_quantum: quantum,
        device_frames: player.format.frames.max(),
        output_device: output_device.clone(),
        input_device: input_device.clone(),
        layout: layout.name(),
        device_channels: channels,
        latency,
        device_latency: player.device_latency(),
        tempo: arguments.tempo,
        time_signature: format!(
            "{}/{}",
            arguments.time_signature.numerator, arguments.time_signature.denominator
        ),
        seconds: arguments.seconds,
        editor: None,
        measurements: None,
        recoveries: 0,
        reloads: Vec::new(),
        xruns: 0,
        device_changes: Vec::new(),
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
        "playing at {rate} Hz in quanta of {quantum} frames, chain latency {latency} frames, device latency {} frames, at {} BPM in {}",
        ran.device_latency, arguments.tempo, ran.time_signature
    ));
    let mut layout_line = format!("in {layout}, on {channels} device channels");
    if let Some(name) = &output_device {
        layout_line.push_str(&format!(" of {name:?}"));
    }
    if channels < layout.channels() {
        layout_line.push_str(&format!(
            "; the device plays the first {channels} of the layout's {}",
            layout.channels()
        ));
    }
    lines.push(layout_line);
    if let Some(name) = &input_device {
        lines.push(format!("processing the input of {name:?}"));
    }
    lines.extend(player.history.notes.iter().cloned());
    lines.extend(port_lines);
    if !arguments.no_editor {
        #[cfg(target_os = "macos")]
        if keeps_in_front(arguments)
            && let Err(error) = session.chain.keep_editors_in_front()
        {
            let note = format!("{}: {}", crate::errors::NOT_IN_FRONT, describe(&error));
            lines.push(note.clone());
            player.history.notes.push(note);
        }
        let editor = match session.chain.open_editor(0) {
            Ok(()) => {
                lines.push("editor open".to_owned());
                Editor {
                    open: true,
                    detail: None,
                }
            }
            Err(error) => {
                let detail = describe(&error);
                lines.push(format!("no editor: {detail}"));
                Editor {
                    open: false,
                    detail: Some(detail),
                }
            }
        };
        ran.editor = Some(editor);
    }
    let reloads = if arguments.watch {
        "; a build that changes the bundle is reloaded"
    } else {
        ""
    };
    lines.push(match arguments.seconds {
        Some(seconds) if arguments.json => format!(
            "stopping after {seconds} seconds and saving the state to {}{reloads}",
            state_path.display()
        ),
        Some(seconds) => format!(
            "stopping after {seconds} seconds, or on Enter, and saving the state to {}{reloads}",
            state_path.display()
        ),
        None => format!(
            "press Enter to stop and save the state to {}, or type r to reload the plugin{reloads}",
            state_path.display()
        ),
    });
    #[cfg(target_os = "macos")]
    if arguments.frames {
        let notes = player.count_frames(&mut session.chain);
        lines.extend(notes.iter().cloned());
        player.history.notes.extend(notes);
    }
    lines.push(format!(
        "reporting every {REPORT_EVERY} seconds; a quantum is late after one quantum"
    ));
    for line in lines {
        let _ = writeln!(people, "{line}");
    }
    let _ = people.flush();

    if !arguments.json {
        listen_for_lines(player.waker(), arguments.seconds.is_some());
    }
    attend(&mut session, &wakes, arguments.seconds, people);
    if let Some(player) = &mut session.player {
        if let Some(status) = session.chain.realtime_status() {
            let summary = player.measure.summary(&session.chain, &status);
            let _ = writeln!(people, "{}", summary.summary_line());
            ran.measurements = Some(summary);
        }
        // The devices may be others than those it began on, or have another format.
        ran.latency = player.latency;
        ran.sample_rate = player.shape.sample_rate as u32;
        ran.quantum = player.callback_frames();
        ran.processing_quantum = player.shape.quantum;
        ran.device_latency = player.device_latency();
        ran.device_frames = player.format.frames.max();
        ran.device_channels = player.format.output.map_or(0, |output| output.channels);
        ran.output_device = devices::name(&player.settings.output, false);
        ran.input_device =
            (player.settings.input.as_ref()).and_then(|input| devices::name(input, true));
    }
    let recovered =
        (session.player.as_ref()).is_none_or(|player| player.history.recovery_failed.is_none());
    ran.state.saved = if recovered {
        state::save(&mut session.chain, &state_path)?
    } else {
        // The chain's helper died or hung, so the state is the one it last saved.
        let state = (session.snapshot.slots.first()).and_then(|slot| slot.state.as_ref());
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
    ran.reloads = std::mem::take(&mut session.reloads);
    if let Some((history, _)) = session.stop() {
        for line in &history.dropped {
            let _ = writeln!(people, "{line}");
        }
        ran.recoveries = history.recoveries;
        ran.xruns = history.xruns;
        ran.device_changes = history.device_changes;
        ran.device_errors = history.device_errors;
        ran.device_stopped = history.device_stopped;
        ran.recovery_failed = history.recovery_failed;
        ran.notes = history.notes;
        ran.notes.extend(history.dropped);
    }
    let _ = writeln!(people, "{saved}");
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

#[cfg(target_os = "macos")]
fn keeps_in_front(arguments: &Arguments) -> bool {
    arguments.keep_in_front || arguments.frames
}

/// What a chain is told before it plays in place of the one the run opened.
fn dress(arguments: &Arguments) -> Dress {
    let track = arguments.track.clone();
    #[cfg(target_os = "macos")]
    let in_front = keeps_in_front(arguments);
    Arc::new(move |chain| {
        // An editor that cannot be kept in front opens all the same, as the run said of the first.
        #[cfg(target_os = "macos")]
        if in_front {
            let _ = chain.keep_editors_in_front();
        }
        track.tell(chain)
    })
}

/// Wakes the run for the lines of the standard input: one that asks for a reload, or any other,
/// which ends it.
fn listen_for_lines(wake: SyncSender<Wake>, timed: bool) {
    std::thread::spawn(move || {
        let mut line = String::new();
        // Input that ends without a line, as from a script, ends only a run with no time set.
        while !matches!(read_line(&mut line), Ok(0)) {
            let reload = line.trim() == RELOAD;
            let asked = if reload { Wake::Reload } else { Wake::End };
            if wake.send(asked).is_err() || !reload {
                return;
            }
            line.clear();
        }
        if !timed {
            let _ = wake.send(Wake::End);
        }
    });
}

/// Keeps the chain playing until Enter, or a signal to end, or for `seconds`, or until it cannot play on, and reports
/// what [`Session::attend`] says, and the measurements every [`REPORT_EVERY`] seconds, to `out`.
fn attend(
    session: &mut Session,
    wakes: &Receiver<Wake>,
    seconds: Option<u32>,
    out: &mut dyn Write,
) {
    const SECOND: Duration = Duration::from_secs(1);
    // From the start of playing, however long the checks below take.
    let end = seconds.map(|seconds| Instant::now() + SECOND * seconds);
    let mut check = Instant::now() + SECOND;
    let mut second = 0u32;
    while end.is_none_or(|end| Instant::now() < end) {
        let wake = match wait(wakes, end.map_or(check, |end| end.min(check))) {
            Ok(Some(Wake::End)) | Err(()) => return,
            Ok(wake) => wake,
        };
        if wake.is_none() {
            check = Instant::now() + SECOND;
            second += 1;
        }
        for line in session.attend(wake) {
            let _ = writeln!(out, "{line}");
        }
        if session.ended() {
            return;
        }
        if wake.is_none()
            && second.is_multiple_of(REPORT_EVERY)
            && let Some(player) = &mut session.player
            && let Some(status) = session.chain.realtime_status()
        {
            let _ = writeln!(out, "{}", player.measure.report(&session.chain, &status));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resynchronization_ends_the_wait_before_the_next_check() {
        let (wake, wakes) = std::sync::mpsc::sync_channel(1);
        let _ = wake.try_send(Wake::Resync);
        let check = Instant::now() + Duration::from_secs(60);
        assert_eq!(wait(&wakes, check), Ok(Some(Wake::Resync)));
        assert!(Instant::now() < check);
    }

    #[test]
    #[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
    fn an_instrument_refuses_an_input_file() {
        use crate::playback::tests::{Running, helper, target};
        use clap::Parser;

        let folder = tempfile::tempdir().unwrap();
        let plugin = target().join("test-plugins/plughost-test-synth.clap");
        let line = [
            "plughost".as_ref(),
            "run".as_ref(),
            plugin.as_os_str(),
            "--no-editor".as_ref(),
            "--json".as_ref(),
            "--seconds=1".as_ref(),
            "--input=unused.wav".as_ref(),
            "--state".as_ref(),
            folder.path().join("state").as_os_str(),
        ]
        .map(std::ffi::OsStr::to_owned);
        let crate::Command::Run(arguments) = crate::Cli::parse_from(line).command else {
            unreachable!("the line is a run's");
        };
        let running = Running::new();
        let refused = run_on(running.opener(), &helper(), &arguments, &mut Vec::new());
        assert!(refused.is_err());
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
    fn a_signal_ends_a_run_as_its_time_does() {
        use crate::playback::tests::{QUANTUM, Running, helper, target};
        use clap::Parser;

        const CHILD: &str = "PLUGHOST_SIGNALLED_RUN_TEST";
        if std::env::var_os(CHILD).is_none() {
            // In a process of its own, as the signal ends every run of the process.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--include-ignored"])
                .arg("run::tests::a_signal_ends_a_run_as_its_time_does")
                .env(CHILD, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{said}");
            assert!(said.contains("1 passed"), "{said}");
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let state = folder.path().join("state");
        let plugin = target().join("test-plugins/plughost-test-delay.clap");
        let line = [
            "plughost".as_ref(),
            "run".as_ref(),
            plugin.as_os_str(),
            "--no-editor".as_ref(),
            "--json".as_ref(),
            "--seconds=600".as_ref(),
            "--state".as_ref(),
            state.as_os_str(),
        ]
        .map(std::ffi::OsStr::to_owned);
        let crate::Command::Run(arguments) = crate::Cli::parse_from(line).command else {
            unreachable!("the line is a run's");
        };
        let running = Running::new();
        let mut out = Vec::new();
        std::thread::scope(|threads| {
            threads.spawn(|| {
                running.wait_for(QUANTUM, |_| true);
                // SAFETY: the run that plays takes the signal, whose handler is then installed.
                assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
            });
            run_on(running.opener(), &helper(), &arguments, &mut out).unwrap();
        });
        let ran: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            (&ran["passed"], &ran["state"]["saved"]),
            (&true.into(), &true.into())
        );
        assert!(state.exists());
    }

    #[test]
    #[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
    fn a_run_tells_of_the_device_as_it_was_at_the_end() {
        use crate::playback::tests::{QUANTUM, Running, helper, target};
        use clap::Parser;
        use plughost_device::audio::BufferFrames;

        let folder = tempfile::tempdir().unwrap();
        let plugin = target().join("test-plugins/plughost-test-delay.clap");
        let line = [
            "plughost".as_ref(),
            "run".as_ref(),
            plugin.as_os_str(),
            "--no-editor".as_ref(),
            "--json".as_ref(),
            "--seconds=3".as_ref(),
            "--state".as_ref(),
            folder.path().join("state").as_os_str(),
        ]
        .map(std::ffi::OsStr::to_owned);
        let crate::Command::Run(arguments) = crate::Cli::parse_from(line).command else {
            unreachable!("the line is a run's");
        };
        // An oversized device callback spans several processing quanta.
        for callback_frames in [MAX_QUANTUM as usize + 1, 2 * QUANTUM] {
            let running = Running::new();
            let mut out = Vec::new();
            std::thread::scope(|threads| {
                threads.spawn(|| {
                    running.wait_for(QUANTUM, |_| true);
                    let frames = BufferFrames::Fixed(callback_frames);
                    running.device.set_format(44_100.0, frames).unwrap();
                });
                run_on(running.opener(), &helper(), &arguments, &mut out).unwrap();
            });
            let ran: serde_json::Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(ran["passed"], true, "{ran:#}");
            assert_eq!(ran["sample_rate"], 44_100);
            assert_eq!(
                (&ran["quantum"], &ran["device_frames"]),
                (&callback_frames.into(), &callback_frames.into())
            );
            assert_eq!(ran["schema"], 2);
            assert_eq!(ran["device_latency"], callback_frames);
            assert_eq!(ran["device_errors"], serde_json::json!([]));
            assert_eq!(ran["device_changes"].as_array().unwrap().len(), 1);
            let block = ran["processing_quantum"].as_u64().unwrap() as usize;
            if callback_frames > MAX_QUANTUM as usize {
                assert!(block < callback_frames);
            } else {
                assert_eq!(block, callback_frames);
            }
        }
    }
}
