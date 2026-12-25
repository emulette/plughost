//! Sessions on a virtual device, whose clock a thread runs, with the test plugins in the helper that
//! `scripts/build-helper.sh` and `scripts/build-test-plugins.sh` (`.ps1` on Windows) build.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use plughost::{ParameterAddress, ParameterSetting, ParameterValue, Transport};
use plughost_device::audio::{BufferFrames, DeviceChoice, VirtualCall, VirtualDevice};

use super::*;

#[path = "../../../../test-support/allocator.rs"]
mod allocator;

const QUANTUM: usize = 256;
/// What plays: a plugin that passes it on gives the same, so any gap shows.
const LEVEL: f32 = 0.5;
/// How far a sample may be off after a fade between two equal ones.
const ROUNDING: f32 = 1e-6;
/// The time between the device's calls: twice what their frames last, so that the helper of a busy
/// machine has a quantum ready.
const PACE: Duration = Duration::from_millis(10);
/// How long a test waits for a state before it fails.
const WAIT: Duration = Duration::from_secs(30);

fn target() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")
}

fn helper() -> PathBuf {
    target().join(if cfg!(target_os = "macos") {
        "helper/PlughostHelper.app/Contents/MacOS/plughost-helper"
    } else if cfg!(target_os = "windows") {
        "helper/plughost-helper.exe"
    } else {
        "helper/plughost-helper"
    })
}

/// A test plugin's first class, by its bundle's file name.
fn plugin(bundle: &str) -> PluginRef {
    let scanned = plughost::Scanner::without_cache(&helper())
        .retry(&target().join("test-plugins").join(bundle))
        .unwrap();
    scanned.plugins().remove(0).0
}

/// A session with the plugin of `bundle` open.
fn session(bundle: &str) -> Session {
    let plugin = plugin(bundle);
    let chain = Chain::spawn(
        &helper(),
        &[plugin.clone().into()],
        &SpawnOptions::default(),
    )
    .unwrap();
    let class = Class::new(&plugin, &chain.plugins()[0]);
    Session::new(
        helper(),
        chain,
        vec![class],
        vec![plugin],
        None,
        Arc::new(|_| Ok(())),
    )
    .unwrap()
}

/// A device whose clock runs until it is dropped, and the first channel of what it played.
struct Running {
    device: VirtualDevice,
    played: Arc<Mutex<Vec<f32>>>,
    /// Requests of the heap in the device's calls.
    requests: Arc<AtomicU64>,
    end: Arc<AtomicBool>,
    clock: Option<JoinHandle<()>>,
}

impl Running {
    fn new() -> Running {
        let device = VirtualDevice::new(48_000.0, BufferFrames::Fixed(QUANTUM), 0, 2).unwrap();
        let played = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(AtomicU64::new(0));
        let end = Arc::new(AtomicBool::new(false));
        let clock = std::thread::spawn({
            let (device, played) = (device.clone(), Arc::clone(&played));
            let (end, requests) = (Arc::clone(&end), Arc::clone(&requests));
            move || {
                let mut output: Vec<_> = (0..2).map(|_| Vec::with_capacity(2 * QUANTUM)).collect();
                let mut next = Instant::now();
                while !end.load(Ordering::Relaxed) {
                    next += PACE;
                    std::thread::park_timeout(next.saturating_duration_since(Instant::now()));
                    let frames = device.format().frames.max();
                    let call = VirtualCall::new(frames);
                    let (ran, heap) =
                        allocator::measure(|| device.call_into(&call, &[], &mut output));
                    requests.fetch_add(heap.requests(), Ordering::Relaxed);
                    if ran {
                        played.lock().unwrap().extend_from_slice(&output[0]);
                    }
                }
            }
        });
        Running {
            device,
            played,
            requests,
            end,
            clock: Some(clock),
        }
    }

    /// Plays `session` with `source`.
    fn play(&self, session: &mut Session, source: Choice) -> Receiver<Wake> {
        let settings = Settings {
            output: DeviceChoice::Default,
            input: None,
            quantum: QUANTUM,
            layout: None,
            source,
            midi_learn: false,
            mpe: false,
            transport: Transport::new(0, true),
        };
        let device = self.device.clone();
        let ports = Ports::open(None, None).unwrap();
        session
            .play(settings, Box::new(move |_| device.open()), ports)
            .unwrap()
    }

    fn played(&self) -> Vec<f32> {
        self.played.lock().unwrap().clone()
    }

    /// Waits until `done` of what was played since the call, for as long as the last `frames`.
    fn wait_for(&self, frames: usize, done: impl Fn(&[f32]) -> bool) {
        let from = self.played.lock().unwrap().len();
        let until = Instant::now() + WAIT;
        loop {
            let played = self.played();
            if played.len() >= from + frames && done(&played[played.len() - frames..]) {
                return;
            }
            assert!(Instant::now() < until, "not played in time");
            std::thread::park_timeout(PACE);
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.end.store(true, Ordering::Relaxed);
        if let Some(clock) = self.clock.take() {
            let _ = clock.join();
        }
    }
}

/// A WAV file that holds [`LEVEL`] or, as a `ramp`, a sample of its own at each frame.
fn file(ramp: bool) -> tempfile::NamedTempFile {
    let file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(file.path(), spec).unwrap();
    for frame in 0..48_000u32 {
        let sample = if ramp { frame as f32 / 48_000.0 } else { LEVEL };
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    file
}

fn level(expected: f32) -> impl Fn(&[f32]) -> bool {
    move |samples| {
        samples
            .iter()
            .all(|sample| (sample - expected).abs() <= ROUNDING)
    }
}

/// Opens `bundle` as a build that takes over with the state it holds itself, as the variants of the
/// test plugin have class IDs of their own.
fn build(session: &mut Session, bundle: &str) -> Built {
    let rebuild = session.rebuild().unwrap();
    let plugin = plugin(bundle);
    let mut built = Rebuild {
        slots: vec![ChainSlot::new(plugin.clone())],
        plugins: vec![plugin],
        ..rebuild
    }
    .open();
    built.slots = session.snapshot.slots.clone();
    built
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_is_worked_on_and_stopped_and_played_again_as_it_plays() {
    let (running, dc) = (Running::new(), file(false));
    let mut session = session("plughost-test-delay.clap");
    let _wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_for(QUANTUM, level(LEVEL));
    let half = ParameterSetting::new(
        ParameterAddress::Title("Gain".to_owned()),
        ParameterValue::Normalized(0.5),
    );
    crate::params::write(&mut session.chain, 0, &[half]).unwrap();
    running.wait_for(QUANTUM, |samples| {
        samples[0] < 0.9 * LEVEL && level(samples[0])(samples)
    });
    let quieter = *running.played().last().unwrap();

    let (history, _) = session.stop().unwrap();
    assert_eq!(history.recoveries, 0);
    // A build takes over while nothing plays too, with what was set.
    let built = session.rebuild().unwrap().open();
    let reloaded = session.take(built);
    assert_eq!(
        (reloaded.result, reloaded.from),
        (SwapResult::Swapped, None)
    );
    let _wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_for(QUANTUM, level(quieter));

    // Another source takes over while it plays.
    let player = session.player.as_mut().unwrap();
    player
        .change_source(&mut session.chain, Choice::Silence)
        .unwrap();
    running.wait_for(QUANTUM, level(0.0));
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_build_takes_over_without_a_gap_and_one_that_fails_leaves_the_old_one_playing() {
    let (running, dc) = (Running::new(), file(false));
    let mut session = session("plughost-test-delay.clap");
    let _wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_for(QUANTUM, level(LEVEL));
    let from = running.played().len();

    let built = session.rebuild().unwrap().open();
    let reloaded = session.take(built);
    assert_eq!(
        (reloaded.generation, reloaded.result),
        (2, SwapResult::Swapped),
        "{:?}",
        reloaded.reason
    );
    // The old class's state in another class.
    let mut other = session.rebuild().unwrap();
    other.plugins = vec![plugin("plughost-test-hot.clap")];
    let mut missing = session.rebuild().unwrap();
    missing.plugins = vec![PluginRef::clap(target().join("no-such.clap"), "none")];
    for (built, result) in [
        (other.open(), SwapResult::StateRefused),
        (missing.open(), SwapResult::NotOpened),
        (
            build(&mut session, "plughost-test-crash-in-process.clap"),
            SwapResult::Crashed,
        ),
        (
            build(&mut session, "plughost-test-hang-in-process.clap"),
            SwapResult::Crashed,
        ),
    ] {
        let reloaded = session.take(built);
        assert_eq!((reloaded.generation, reloaded.result), (2, result));
        assert!(reloaded.reason.is_some());
    }
    running.wait_for(QUANTUM, level(LEVEL));
    let played = running.played();
    let gap = (played[from..].iter()).position(|sample| (sample - LEVEL).abs() > ROUNDING);
    assert_eq!(gap, None, "of {}", played.len() - from);

    // One with other buses, which takes no audio and plays none without a note.
    let built = build(&mut session, "plughost-test-synth.clap");
    let reloaded = session.take(built);
    assert_eq!(
        reloaded.result,
        SwapResult::Swapped,
        "{:?}",
        reloaded.reason
    );
    assert_eq!(session.classes[0].kind, "instrument");
    running.wait_for(QUANTUM, level(0.0));
    let heard = session.heard(1.0).unwrap();
    assert!(heard.levels(true).unwrap().is_none());
    assert_eq!(
        (heard.generation, heard.frames().0),
        (3, reloaded.from.unwrap())
    );
    // Through every order the callback took.
    assert_eq!(running.requests.load(Ordering::Relaxed), 0);
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn what_played_is_heard_and_written_as_it_was() {
    let (running, ramp) = (Running::new(), file(true));
    let mut session = session("plughost-test-delay.clap");
    let _wakes = running.play(&mut session, Choice::File(ramp.path().to_owned()));
    running.wait_for(20 * QUANTUM, |samples| samples[0] > 0.0);
    let latency = session.player.as_ref().unwrap().latency as usize;
    let heard = session.heard(1.0).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let read = |input: bool| {
        let path = folder.path().join("heard.wav");
        heard.write(input, &path).unwrap();
        plughost::file::read_wav(&path, 48_000).unwrap().remove(0)
    };
    let (input, output) = (read(true), read(false));
    let (from, to) = heard.frames();
    assert_eq!((to - from) as usize, input.len());
    // The ramp starts with the playing, so each sample tells its frame.
    let last = (input[input.len() - 1] * 48_000.0).round() as u64;
    assert_eq!(last, (to - 1) % 48_000);
    assert_eq!(output[latency..], input[..input.len() - latency]);
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_device_that_changes_its_format_is_opened_again_and_plays_on() {
    let (running, dc) = (Running::new(), file(false));
    let mut session = session("plughost-test-delay.clap");
    let _wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_for(QUANTUM, level(LEVEL));
    (running.device)
        .set_format(44_100.0, BufferFrames::UpTo(2 * QUANTUM))
        .unwrap();
    let lines = session.attend(None);
    let player = session.player.as_ref().unwrap();
    assert_eq!(player.history.device_stopped, None, "{lines:?}");
    assert_eq!(player.history.device_errors.len(), 1);
    assert_eq!(
        (player.shape.sample_rate, player.shape.quantum),
        (44_100.0, QUANTUM)
    );
    running.wait_for(QUANTUM, level(LEVEL));
    // The counts of the endpoint before stay in the measurements.
    let status = session.chain.realtime_status().unwrap();
    let player = session.player.as_mut().unwrap();
    let measured = player.measure.summary(&session.chain, &status);
    assert!(measured.quanta > status.completions);

    running.device.disconnect();
    session.attend(None);
    assert!(session.ended());
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_s_new_latency_is_taken_and_told() {
    let (running, dc) = (Running::new(), file(false));
    // It announces twice its latency after 2,400 frames.
    let mut session = session("plughost-test-latency-change.vst3");
    let _wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    let before = session.player.as_ref().unwrap().latency;
    running.wait_for(3_000, |_| true);
    let lines = session.attend(None);
    let player = session.player.as_ref().unwrap();
    assert!(player.latency > before, "{lines:?}");
    assert_eq!(player.history.notes, lines);
    running.wait_for(QUANTUM, level(LEVEL));
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_bundle_opened_from_a_copy_may_change_while_it_plays_and_is_reloaded_once_built() {
    let (running, dc) = (Running::new(), file(false));
    let folder = tempfile::tempdir().unwrap();
    let from = target().join("test-plugins/plughost-test-delay.clap");
    let bundle = folder.path().join("plughost-test-delay.clap");
    copy(&from, &bundle);
    let source = PluginRef::clap(
        &bundle,
        plugin("plughost-test-delay.clap").id().class_id().as_str(),
    );
    let copies = Copies::new(std::slice::from_ref(&source)).unwrap();
    let chain = Chain::spawn(
        &helper(),
        &[copies.plugins[0].clone().into()],
        &SpawnOptions::default(),
    )
    .unwrap();
    let class = Class::new(&source, &chain.plugins()[0]);
    let mut session = Session::new(
        helper(),
        chain,
        vec![class],
        vec![source],
        Some(copies),
        Arc::new(|_| Ok(())),
    )
    .unwrap();
    session.watch(true);
    let wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_for(QUANTUM, level(LEVEL));
    let start = running.played().len();
    session.attend(None);
    remove(&bundle);
    session.attend(None);
    session.attend(None);
    assert!(session.reloads.is_empty());
    copy(&from, &bundle);
    session.attend(None);
    session.attend(None);
    let built = wait(&wakes, Instant::now() + WAIT).unwrap();
    assert_eq!(built, Some(Wake::Built));
    session.attend(built);
    assert_eq!(session.reloads.len(), 1);
    assert_eq!(session.reloads[0].result, SwapResult::Swapped);
    assert!(level(LEVEL)(&running.played()[start..]));
}

fn copy(from: &Path, to: &Path) {
    if from.is_dir() {
        std::fs::create_dir(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            copy(&entry.path(), &to.join(entry.file_name()));
        }
    } else {
        std::fs::copy(from, to).unwrap();
        // A copy may keep the time of what it is of; a build has its own.
        let file = std::fs::File::options().write(true).open(to).unwrap();
        file.set_modified(std::time::SystemTime::now()).unwrap();
    }
}

fn remove(bundle: &Path) {
    if bundle.is_dir() {
        std::fs::remove_dir_all(bundle).unwrap();
    } else {
        std::fs::remove_file(bundle).unwrap();
    }
}
