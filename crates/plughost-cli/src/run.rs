//! `plughost run`: plays a plugin through the default output device, with the plugin in a helper.
//! Effects process a WAV file, looped, or a tone; instruments play a repeating note. The editor
//! opens in the helper's window. Enter ends the run and saves the plugin's state to a file, which
//! the next run with that file restores. A helper that crashes or stalls is replaced by a new one
//! from the last snapshot while the device keeps playing. An output device that stops ends the
//! run as Enter does, and the run fails. While it plays, it reports how long the
//! helper takes to process each quantum and how much CPU time it uses, and on macOS with
//! `--frames`, how often the editor's window changes.

mod audio;
mod measure;

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use plughost::{
    BarPosition, Chain, Layout, PluginKind, ProcessMode, RealtimeConfig, SpawnOptions,
    TimeSignature, Transport,
};

use crate::errors::{
    CHAIN, DEVICE, DEVICE_REPORTED, DEVICE_XRUNS, NO_CLASS, NO_DEVICE, RECOVERY, SCAN_FAILED,
    TEMPO, TIME_SIGNATURE,
};
use crate::target::{Dialogs, Discovery, Target, discover};
use crate::{Exit, ToolError, describe, state};
use audio::{Callback, Source};
use measure::Measure;

/// Seconds between snapshots of a chain that is well.
const SNAPSHOT_EVERY: u32 = 3;
/// Seconds between reports of the measurements.
const REPORT_EVERY: u32 = 5;
/// How long the helper may go without completing a quantum before the processing counts as hung:
/// many quanta, and long enough not to mistake a slow moment for a hang.
const HANG_AFTER: Duration = Duration::from_millis(500);

#[derive(clap::Args)]
pub struct Arguments {
    /// A `.vst3`, `.clap`, or `.component` bundle, or `au:<class ID>` for a registered Audio Unit
    target: Target,
    /// Play the class with this ID; the first class otherwise
    #[arg(long, value_name = "ID")]
    class: Option<String>,
    /// WAV file effects process, looped; a tone without one
    #[arg(long, value_name = "WAV")]
    input: Option<PathBuf>,
    /// State file restored when it exists and saved at the end; `<class ID>.plughost-state` in
    /// the current directory by default
    #[arg(long, value_name = "FILE")]
    state: Option<PathBuf>,
    /// Frames per callback asked of the device
    #[arg(long, default_value_t = 256)]
    quantum: usize,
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
    /// End the run after this many seconds, as Enter does; Enter still ends it before
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u32).range(1..))]
    seconds: Option<u32>,
    /// Tempo of the playing transport, in quarter notes per minute
    #[arg(long, value_name = "BPM", default_value = "120", value_parser = tempo)]
    tempo: f64,
    /// Time signature of the playing transport, as `<beats>/<note value>`
    #[arg(long, value_name = "N/D", default_value = "4/4", value_parser = time_signature)]
    time_signature: TimeSignature,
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

pub fn run(helper: &Path, arguments: &Arguments, out: &mut dyn Write) -> Result<Exit, ToolError> {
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
    let count = classes.len();
    let (plugin, info) = classes
        .into_iter()
        .next()
        .ok_or_else(|| ToolError::message(NO_CLASS.to_owned()))?;
    let instrument = info.kind == PluginKind::Instrument;
    let state_path = arguments
        .state
        .clone()
        .unwrap_or_else(|| state::default_path(&info));
    let (slot, restored) = state::slot(&plugin, &state_path)?;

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
    let mut quantum = arguments.quantum;
    // The device calls back with sizes in this range only; WASAPI's shared mode has one, its
    // period.
    if let cpal::SupportedBufferSize::Range { min, max } = *device_config.buffer_size() {
        quantum = quantum.clamp(min as usize, max as usize);
        stream_config.buffer_size = cpal::BufferSize::Fixed(quantum as u32);
    }
    let source = match &arguments.input {
        _ if instrument => Source::Note,
        Some(path) => Source::File {
            audio: audio::read_wav(path, 2, rate)?,
            position: 0,
        },
        None => Source::Tone,
    };

    let mut chain = Chain::spawn(helper, &[slot], &SpawnOptions::default())
        .map_err(|error| chain_error(&error))?;
    let input = if instrument {
        Layout::None
    } else {
        Layout::Stereo
    };
    let mut config = chain
        .main_bus_config(f64::from(rate), quantum, input, &[Layout::Stereo])
        .map_err(|error| chain_error(&error))?;
    config.mode = ProcessMode::Realtime;
    chain
        .prepare_audio(&config)
        .map_err(|error| chain_error(&error))?;
    let endpoint = chain
        .realtime_endpoint(&RealtimeConfig::new(quantum))
        .map_err(|error| chain_error(&error))?;
    let latency = chain
        .start_realtime()
        .map_err(|error| chain_error(&error))?;
    let mut callback = Callback::new(
        endpoint,
        quantum,
        f64::from(rate),
        source,
        transport(arguments),
    );
    // A device that stops calling back leaves the endpoint's status as it was, so the stream's
    // errors go to the control loop, which tells those that stopped the device from those after
    // which it plays on. cpal may call this on the audio thread, so nothing here allocates or
    // waits: underruns, which can come every quantum, are counted, and other errors go through a
    // bounded channel the control loop empties every second. A full channel drops the error
    // rather than block the audio thread: a second of more than 16 errors loses the rest, a stop
    // among them included, which cpal's errors, each reported once, do not come near.
    let xruns = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&xruns);
    let (device_errors, stream_errors) = mpsc::sync_channel(16);
    let stream = device
        .build_output_stream::<f32, _, _>(
            stream_config,
            move |data, _| callback.fill(data, channels),
            move |error: cpal::Error| {
                if error.kind() == cpal::ErrorKind::Xrun {
                    counted.fetch_add(1, Ordering::Relaxed);
                } else {
                    let _ = device_errors.try_send(error);
                }
            },
            None,
        )
        .and_then(|stream| stream.play().map(|()| stream))
        .map_err(|error| ToolError::new(DEVICE, &error))?;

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
        "playing at {rate} Hz in quanta of {quantum} frames, latency {latency} frames, at {} BPM in {}/{}",
        arguments.tempo,
        arguments.time_signature.numerator,
        arguments.time_signature.denominator
    ));
    if !arguments.no_editor {
        #[cfg(target_os = "macos")]
        if (arguments.keep_in_front || arguments.frames)
            && let Err(error) = chain.keep_editors_in_front()
        {
            lines.push(format!("editor not kept in front: {}", describe(&error)));
        }
        lines.push(match chain.open_editor(0) {
            Ok(()) => "editor open".to_owned(),
            Err(error) => format!("no editor: {}", describe(&error)),
        });
    }
    lines.push(match arguments.seconds {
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
    let measure = Measure::start(&mut chain, quantum_time, frames, &mut lines);
    lines.push(format!(
        "reporting every {REPORT_EVERY} seconds; a quantum is late after one quantum"
    ));
    for line in lines {
        let _ = writeln!(out, "{line}");
    }
    let _ = out.flush();

    let (mut chain, exit) = play(
        chain,
        measure,
        (&xruns, &stream_errors),
        arguments.seconds,
        out,
    )?;
    let saved = if state::save(&mut chain, &state_path)? {
        format!("state saved to {}", state_path.display())
    } else {
        "the plugin saves no state; no state file written".to_owned()
    };
    let _ = writeln!(out, "{saved}");
    // The stream owns the endpoint; dropping it stops the callbacks before the chain stops.
    drop(stream);
    chain.stop_realtime().map_err(|error| chain_error(&error))?;
    Ok(exit)
}

/// The output stream's `xruns`, underruns or overruns, and other `errors` since the last look,
/// as the run takes them: the first that says the stream stopped, or notes on the others. cpal
/// documents only an unavailable device and an invalidated stream as ending it; it keeps playing
/// after the others, such as a change of default device the stream followed, a refused real-time
/// priority, and the `Other` errors CoreAudio reports for a buffer it then plays.
fn device_errors(
    xruns: usize,
    errors: impl IntoIterator<Item = cpal::Error>,
) -> Result<Vec<String>, cpal::Error> {
    let mut notes = Vec::new();
    for error in errors {
        match error.kind() {
            cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated => {
                return Err(error);
            }
            _ => notes.push(format!("{DEVICE_REPORTED}: {}", describe(&error))),
        }
    }
    if xruns > 0 {
        notes.push(format!("{DEVICE_XRUNS} {xruns}"));
    }
    Ok(notes)
}

/// Keeps the chain playing until Enter, or for `seconds`, or until the output device stops:
/// resynchronizes the endpoint after a resynchronization, snapshots the chain while it is well,
/// moves the endpoint to a new helper from the last snapshot when the helper exits or its
/// processing stalls, and reports the device's `errors` each second and the measurements every
/// [`REPORT_EVERY`] seconds and at the end. The run fails when the device stopped.
fn play(
    mut chain: Chain,
    mut measure: Measure,
    (xruns, errors): (&AtomicUsize, &mpsc::Receiver<cpal::Error>),
    seconds: Option<u32>,
    out: &mut dyn Write,
) -> Result<(Chain, Exit), ToolError> {
    let (enter, entered) = mpsc::channel();
    std::thread::spawn(move || {
        let read = std::io::stdin().lock().read_line(&mut String::new());
        // Input that ends without a line, as from a script, ends only a run with no time set.
        if seconds.is_none() || matches!(read, Ok(length) if length > 0) {
            let _ = enter.send(());
        }
    });
    let mut snapshot = chain.snapshot().map_err(|error| chain_error(&error))?;
    // From the start of playing, however long the checks below take.
    let end = seconds.map(|seconds| Instant::now() + Duration::from_secs(seconds.into()));
    let mut second = 0u32;
    let mut outcome = Exit::Passed;
    while end.is_none_or(|end| Instant::now() < end) {
        let wait = end.map_or(Duration::from_secs(1), |end| {
            end.saturating_duration_since(Instant::now())
                .min(Duration::from_secs(1))
        });
        let stop = match entered.recv_timeout(wait) {
            Ok(()) => true,
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            // The input ended without a line and the time ends the run.
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(wait);
                false
            }
        };
        match device_errors(xruns.swap(0, Ordering::Relaxed), errors.try_iter()) {
            Ok(notes) => {
                for note in notes {
                    let _ = writeln!(out, "{note}");
                }
            }
            Err(error) => {
                let _ = writeln!(out, "{}", ToolError::new(DEVICE, &error));
                outcome = Exit::Failed;
                break;
            }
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
            for note in notes {
                let _ = writeln!(out, "{note}");
            }
            // The endpoint moves to the new chain; the callback keeps it.
            chain = chain
                .recover_realtime(&snapshot.slots)
                .map_err(|error| ToolError::new(RECOVERY, &error))?;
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
        let _ = writeln!(out, "{}", measure.summary(&chain, &status));
    }
    Ok((chain, outcome))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::ErrorKind::{
        BackendError, DeviceChanged, DeviceNotAvailable, Other, RealtimeDenied, StreamInvalidated,
    };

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
            let error = device_errors(3, errors.map(cpal::Error::new)).unwrap_err();
            assert_eq!(error.kind(), stopped);
        }
    }

    #[test]
    fn xruns_and_errors_after_which_the_stream_plays_let_the_run_play_on() {
        let errors = [DeviceChanged, RealtimeDenied, Other].map(cpal::Error::new);
        let notes = device_errors(2, errors).unwrap();
        assert_eq!(notes.len(), 4);
        for note in &notes[..3] {
            assert!(note.starts_with(DEVICE_REPORTED), "{notes:?}");
        }
        assert_eq!(notes[3], format!("{DEVICE_XRUNS} 2"));
        assert!(device_errors(0, []).unwrap().is_empty());
    }
}
