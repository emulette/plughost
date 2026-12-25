//! Plays a plugin through the default output device with a realtime endpoint. The control thread
//! prints the endpoint's status each second, resynchronizes it as soon as the callback says a
//! failure asks for it, and recovers it in a new helper from a periodic snapshot when the helper
//! exits or stalls. A failed recovery ends the example.
//!
//! usage: realtime <helper executable> <bundle.vst3 | bundle.clap | Audio Unit class ID> [class index] [seconds] [quantum]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, SyncSender};
use std::time::{Duration, Instant};

use plughost::{
    BlockContext, Chain, Error, Event, Events, FallbackReason, Layout, PluginFormat, PluginId,
    PluginKind, PluginRef, RealtimeConfig, RealtimeEndpoint, RealtimeOutput, Scanner, SpawnOptions,
};
use plughost_device::audio::{
    AudioBlock, AudioCallback, BufferFrames, DeviceChoice, FixedQuantum, StreamRequest,
};

const USAGE: &str = "usage: realtime <helper executable> <bundle.vst3 | bundle.clap | Audio Unit class ID> [class index] [seconds] [quantum]";
const NO_CLASS: &str = "no plugin class found for that bundle and index or class ID";
/// The most quanta of latency an endpoint takes, and so the most a device's call may hold.
const MOST_QUANTA: usize = 3;
/// The tone effects hear, and the instruments' note.
const PITCH: f64 = 220.0;
const KEY: u8 = 57;
/// Seconds between snapshots of a chain that is well.
const SNAPSHOT_EVERY: u64 = 3;
/// How long the helper may go without completing a quantum before the processing counts as hung:
/// many quanta, and long enough not to mistake a slow moment for a hang.
const HANG_AFTER: Duration = Duration::from_millis(500);

macro_rules! out {
    ($($arg:tt)*) => {{
        #[expect(clippy::disallowed_methods, reason = "the example's report is its output")]
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

/// Finds class `index` of a `.vst3` or `.clap` bundle, or a registered Audio Unit by class ID.
fn find(helper: &Path, target: &Path, index: usize) -> Result<Option<(PluginRef, bool)>, Error> {
    let cache = std::env::temp_dir().join(format!("plughost-realtime-{}.json", std::process::id()));
    let scanner = Scanner::new(helper, &cache);
    let found = if target
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("vst3") || e.eq_ignore_ascii_case("clap"))
    {
        let scanned = scanner.retry(target)?;
        let found = scanned
            .plugins()
            .into_iter()
            .nth(index)
            .map(|(plugin, class)| (plugin, class.kind == PluginKind::Instrument));
        if found.is_none() {
            out!("scan: {:?}", scanned.outcome);
        }
        found
    } else {
        let id = PluginId::new(PluginFormat::AudioUnit, target.to_string_lossy());
        scanner
            .directories(Vec::new())
            .scan(&|_| {})?
            .plugins()
            .into_iter()
            .find(|(plugin, _)| plugin.id() == &id)
            .map(|(plugin, info)| (plugin, info.kind == PluginKind::Instrument))
    };
    let _ = std::fs::remove_file(&cache);
    Ok(found)
}

/// The audio callback's state, all reserved before the stream starts. It is called with blocks of
/// one quantum.
struct Callback {
    endpoint: RealtimeEndpoint,
    instrument: bool,
    output: [Vec<f32>; 2],
    tone: [Vec<f32>; 2],
    /// Quanta processed, which time the tone and the notes.
    quanta: u64,
    /// The quantum's notes and the events the chain produced, in room reserved up front.
    notes: Events,
    produced: Events,
    /// Wakes the control thread, which resynchronizes the endpoint, and whether the endpoint
    /// already asked for that.
    resync: SyncSender<()>,
    asking: bool,
}

impl AudioCallback for Callback {
    fn process(&mut self, block: &mut AudioBlock<'_>) {
        let (quantum, rate) = (block.frames(), block.sample_rate());
        let start = self.quanta * quantum as u64;
        for (frame, sample) in self.tone[0].iter_mut().enumerate() {
            let time = (start + frame as u64) as f64 / rate;
            *sample = 0.1 * (time * PITCH * std::f64::consts::TAU).sin() as f32;
        }
        let [left_tone, right_tone] = &mut self.tone;
        right_tone.copy_from_slice(left_tone);
        // Instruments play the note for one second of every two.
        let second = ((rate / quantum as f64) as u64).max(1);
        self.notes.clear();
        let note = match self.quanta % (2 * second) {
            0 if self.instrument => Some(Event::note_on(0, 0, KEY, 100)),
            phase if self.instrument && phase == second => Some(Event::note_off(0, 0, KEY, 0)),
            _ => None,
        };
        if let Some(note) = note {
            self.notes.push(note).unwrap();
        }
        let input: [&[f32]; 2] = [left_tone, right_tone];
        let input = if self.instrument { &[][..] } else { &input[..] };
        let [left, right] = &mut self.output;
        let played = self.endpoint.process_audio_f32(
            &BlockContext::new(quantum),
            input,
            &mut [left, right],
            &[],
            &self.notes,
            &mut self.produced,
        );
        // The device's output is silent until written, so invalid buffers play silence.
        if let Some(output) = block.output().filter(|_| played.is_ok()) {
            for (channel, samples) in output.channels_mut().zip(&self.output) {
                channel.copy_from_slice(samples);
            }
        }
        // The endpoint plays its fallback until it is resynchronized. The control thread is woken
        // once for it, through a channel the audio thread never waits on; when that is full, the
        // next second's check resynchronizes.
        let asking = matches!(played, Ok(RealtimeOutput::Fallback(FallbackReason::Resync)));
        if asking && !self.asking {
            let _ = self.resync.try_send(());
        }
        self.asking = asking;
        self.quanta += 1;
    }
}

fn run(
    helper: &Path,
    target: &Path,
    index: usize,
    seconds: u64,
    quantum: usize,
) -> Result<bool, Error> {
    let Some((plugin, instrument)) = find(helper, target, index)? else {
        out!("{NO_CLASS}");
        return Ok(false);
    };
    // Opening the device tells what it runs at, which the chain is prepared for.
    let opened = match StreamRequest::output(DeviceChoice::Default)
        .with_frames(quantum)
        .open()
    {
        Ok(opened) => opened,
        Err(error) => {
            out!("device: {error}");
            return Ok(false);
        }
    };
    let format = *opened.format();
    let rate = format.sample_rate;
    // A device whose calls are all alike is played a quantum a call. A call that holds several needs
    // as many quanta of latency.
    let quantum = match format.frames {
        BufferFrames::Fixed(frames) => frames,
        frames => quantum.max(frames.max().div_ceil(MOST_QUANTA)),
    };
    let quanta = format.frames.quanta(quantum);

    let mut chain = Chain::spawn(helper, &[plugin.into()], &SpawnOptions::default())?;
    let input = if instrument {
        Layout::None
    } else {
        Layout::Stereo
    };
    let mut config = chain.main_bus_config(rate, quantum, input, &[Layout::Stereo])?;
    config.mode = plughost::ProcessMode::Realtime;
    chain.prepare_audio(&config)?;
    let endpoint = chain.realtime_endpoint(&RealtimeConfig::new(quantum).with_latency(quanta))?;
    let latency = chain.start_realtime()?;
    out!("playing at {rate} Hz in quanta of {quantum} frames, latency {latency} frames");

    let (resync, resyncs) = mpsc::sync_channel(1);
    let callback = Callback {
        endpoint,
        instrument,
        output: [vec![0.0; quantum], vec![0.0; quantum]],
        tone: [vec![0.0; quantum], vec![0.0; quantum]],
        quanta: 0,
        notes: Events::for_block(),
        produced: Events::for_block(),
        resync,
        asking: false,
    };
    let stream = match FixedQuantum::new(quantum, &format, callback) {
        Ok(blocks) => opened.start(blocks).map_err(|error| describe(&error)),
        Err(error) => Err(describe(&error)),
    };
    let stream = match stream {
        Ok(stream) => stream,
        Err(error) => {
            out!("device: {error}");
            return Ok(false);
        }
    };

    // Snapshots restore the plugins' settings in a new helper, so take them while the chain is
    // well.
    let mut snapshot = chain.snapshot()?;
    let (mut second, mut check) = (0, Instant::now() + Duration::from_secs(1));
    while second < seconds {
        if resyncs
            .recv_timeout(check.saturating_duration_since(Instant::now()))
            .is_ok()
        {
            // A helper still processing what was submitted may be held up in a plugin, which
            // would hold up the resynchronization until the control timeout: the next check
            // recovers that one.
            #[expect(
                clippy::disallowed_methods,
                reason = "the example lets a held-up helper finish before it checks"
            )]
            std::thread::sleep(HANG_AFTER / 10);
            let status = chain.realtime_status();
            if let Some(status) = status.filter(|status| status.resync && status.stalled.is_zero())
            {
                out!("resynchronizing after {:?}", status.last_failure);
                if let Err(error) = chain.resync_realtime() {
                    out!("resynchronization failed: {}", describe(&error));
                }
            }
            continue;
        }
        (second, check) = (second + 1, Instant::now() + Duration::from_secs(1));
        let exit = chain.helper_monitor().exit_status();
        let Some(status) = chain.realtime_status() else {
            break;
        };
        out!(
            "{second} s: {} processed, {} missed, {} late, stalled {:?}, latency {} frames",
            status.processed,
            status.missed,
            status.late,
            status.stalled,
            status.latency
        );
        let mut recover = exit.is_some() || status.stalled > HANG_AFTER;
        if status.resync && !recover {
            out!("resynchronizing after {:?}", status.last_failure);
            // A helper that hung or died since the check above fails the resynchronization.
            if let Err(error) = chain.resync_realtime() {
                out!("resynchronization failed: {}", describe(&error));
                recover = true;
            }
        }
        if recover {
            out!(
                "recovering: helper exit {exit:?}, stalled {:?}",
                status.stalled
            );
            // The endpoint moves to the new chain; the callback keeps it. The old chain, whose
            // helper may hang on, is dropped as the new one replaces it.
            match chain.recover_realtime(&snapshot.slots) {
                Ok(recovered) => chain = recovered,
                Err(error) => {
                    out!("recovery failed: {}", describe(&error));
                    return Ok(false);
                }
            }
        } else if second % SNAPSHOT_EVERY == 0 && !status.resync && status.stalled < HANG_AFTER / 10
        {
            // A helper that died since the check above fails the snapshot; the next second's
            // check finds its exit and recovers from the previous one.
            match chain.snapshot() {
                Ok(taken) => snapshot = taken,
                Err(error) => out!("snapshot failed: {}", describe(&error)),
            }
        }
    }
    // The callback, and the endpoint in it, comes back from the stream, which calls it no more.
    drop(stream.stop());
    chain.stop_realtime()?;
    Ok(true)
}

fn main() -> ExitCode {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let (Some(helper), Some(target)) = (args.first(), args.get(1)) else {
        out!("{USAGE}");
        return ExitCode::from(2);
    };
    let number = |index: usize, default: u64| {
        args.get(index)
            .and_then(|value| value.to_str()?.parse().ok())
            .unwrap_or(default)
    };
    let (index, seconds, quantum) = (number(2, 0), number(3, 10), number(4, 256));
    match run(helper, target, index as usize, seconds, quantum as usize) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            out!("{}", describe(&error));
            ExitCode::FAILURE
        }
    }
}

/// The error followed by each cause; plughost errors keep the native reason in `source()`.
fn describe(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text = format!("{text}: {error}");
        cause = error.source();
    }
    text
}
