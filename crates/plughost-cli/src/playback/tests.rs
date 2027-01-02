//! Sessions on a virtual device, whose clock a thread runs, with the test plugins in the helper that
//! `scripts/build-helper.sh` and `scripts/build-test-plugins.sh` (`.ps1` on Windows) build.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use plughost::{ParameterAddress, ParameterSetting, ParameterValue, SpawnOptions, Transport};
use plughost_device::AudioError;
use plughost_device::audio::{BufferFrames, DeviceChoice, Direction, VirtualCall, VirtualDevice};

use super::*;

#[path = "../../../../test-support/allocator.rs"]
mod allocator;

pub(crate) const QUANTUM: usize = 256;
/// What plays: a plugin that passes it on gives the same, so any gap shows.
pub(crate) const LEVEL: f32 = 0.5;
/// How far a sample may be off after a fade between two equal ones.
const ROUNDING: f32 = 1e-6;
/// The least time between the device's calls: twice what their frames last, so that the helper of a
/// busy machine has a quantum ready.
const PACE: Duration = Duration::from_millis(10);
/// How long a test waits for a state before it fails.
pub(crate) const WAIT: Duration = Duration::from_secs(30);

pub(crate) fn target() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")
}

pub(crate) fn helper() -> PathBuf {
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
pub(crate) fn session(bundle: &str) -> Session {
    session_of(&[plugin(bundle)])
}

/// A session with a chain of `plugins` open.
fn session_of(plugins: &[PluginRef]) -> Session {
    let slots: Vec<ChainSlot> = plugins.iter().cloned().map(ChainSlot::new).collect();
    let chain = Chain::spawn(&helper(), &slots, &SpawnOptions::default()).unwrap();
    let classes = (plugins.iter().zip(chain.plugins()))
        .map(|(plugin, info)| Class::new(plugin, info))
        .collect();
    Session::new(
        helper(),
        None,
        chain,
        classes,
        plugins.to_vec(),
        Arc::new(|_| Ok(())),
    )
    .unwrap()
}

/// A device whose clock runs until it is dropped, and the first channel of what it played.
pub(crate) struct Running {
    pub(crate) device: VirtualDevice,
    played: Arc<Mutex<Vec<f32>>>,
    /// Requests of the heap in the device's calls.
    requests: Arc<AtomicU64>,
    end: Arc<AtomicBool>,
    clock: Option<JoinHandle<()>>,
}

impl Running {
    pub(crate) fn new() -> Running {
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
                    next = next.max(Instant::now()) + PACE;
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
        let ports = Ports::open(None, None).unwrap();
        session
            .play(settings(source), self.opener(), ports)
            .unwrap()
    }

    /// Opens the device, which has no input to open.
    pub(crate) fn opener(&self) -> Opener {
        let device = self.device.clone();
        Box::new(move |request| match request.input {
            Some(_) => Err(AudioError::NoDevice),
            None => device.open(),
        })
    }

    pub(crate) fn played(&self) -> Vec<f32> {
        self.played.lock().unwrap().clone()
    }

    /// Waits until `done` of what was played since the call, for as long as the last `frames`.
    #[track_caller]
    pub(crate) fn wait_for(&self, frames: usize, done: impl Fn(&[f32]) -> bool) {
        self.wait(frames, done, || ());
    }

    /// [`Running::wait_for`] while it resynchronizes the endpoint of `session` as a control loop
    /// does, which a machine too busy for its helper needs.
    #[track_caller]
    fn wait_on(&self, session: &mut Session, frames: usize, done: impl Fn(&[f32]) -> bool) {
        self.wait(frames, done, || {
            if (session.chain.realtime_status()).is_some_and(|status| status.resync) {
                session.attend(Some(Wake::Resync));
            }
        });
    }

    #[track_caller]
    fn wait(&self, frames: usize, done: impl Fn(&[f32]) -> bool, mut look_after: impl FnMut()) {
        let from = self.played.lock().unwrap().len();
        let until = Instant::now() + WAIT;
        loop {
            let played = self.played();
            if played.len() >= from + frames && done(&played[played.len() - frames..]) {
                return;
            }
            assert!(Instant::now() < until, "not played in time");
            look_after();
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
pub(crate) fn file(ramp: bool) -> tempfile::NamedTempFile {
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

pub(crate) fn level(expected: f32) -> impl Fn(&[f32]) -> bool {
    move |samples| {
        samples
            .iter()
            .all(|sample| (sample - expected).abs() <= ROUNDING)
    }
}

/// Asserts that `session` played as expected but for `off` frames of the quanta its helper was too
/// late with, on a busy machine: each leaves its own quantum and the fade after it.
fn assert_late_alone(session: &mut Session, off: usize) {
    let status = session.chain.realtime_status().unwrap();
    let measure = &mut session.player.as_mut().unwrap().measure;
    let measured = measure.summary(&session.chain, &status);
    if measured.overflows == 0 {
        let late = 2 * QUANTUM * measured.missed as usize;
        assert!(off <= late, "{off} frames off, {measured:?}");
    }
}

/// How a test plays `source`.
pub(crate) fn settings(source: Choice) -> Settings {
    Settings {
        output: DeviceChoice::Default,
        input: None,
        quantum: QUANTUM,
        layout: None,
        source,
        midi_learn: false,
        mpe: false,
        transport: Transport::new(0, true),
    }
}

/// Asserts that `session` played [`LEVEL`] without a gap from frame `from` on.
fn assert_no_gap(running: &Running, session: &mut Session, from: usize) {
    let off = (running.played()[from..].iter())
        .filter(|sample| (*sample - LEVEL).abs() > ROUNDING)
        .count();
    assert_late_alone(session, off);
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
fn a_reload_does_not_open_with_a_snapshot_the_helper_cannot_refresh() {
    let mut session = session("plughost-test-unrecoverable.clap");
    assert!(session.rebuild().is_err());
    assert_eq!(session.reloads[0].result, SwapResult::StateRefused);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_reload_takes_a_late_bypass_change_the_unit_does_not_save() {
    let mut session = session("plughost-test-au-instrument.component");
    let built = session.rebuild().unwrap().open();
    session.chain.set_bypass(0, true).unwrap();
    assert_eq!(session.take(built).result, SwapResult::Swapped);
    assert_eq!(session.chain.bypass(0).unwrap().enabled, Some(true));
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_reload_checks_the_current_state_again_before_switching() {
    let mut session = session("plughost-test-delay.clap");
    let built = session.rebuild().unwrap().open();
    session.chain.canceller().cancel();
    let reloaded = session.take(built);
    assert_eq!(
        (reloaded.generation, reloaded.result),
        (1, SwapResult::StateRefused)
    );
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_reload_that_finishes_late_cannot_replace_the_newer_build() {
    let mut session = session("plughost-test-delay.clap");
    session.watch(true);
    let watching = session.rebuild().unwrap();
    let requested = session.rebuild().unwrap().open();
    assert_eq!(session.take(requested).result, SwapResult::Swapped);
    let late = session.take(watching.open());
    assert_eq!((late.generation, late.result), (2, SwapResult::NotOpened));
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_reload_reports_the_replaced_classes_of_the_new_build() {
    let mut session = session("plughost-test-compatibility.vst3");
    let built = session.rebuild().unwrap().open();
    assert_eq!(session.take(built).result, SwapResult::Swapped);
    assert_eq!(session.classes[0].replaces.len(), 2);
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_plugin_is_worked_on_and_stopped_and_played_again_as_it_plays() {
    let (running, dc) = (Running::new(), file(false));
    let mut session = session("plughost-test-delay.clap");
    let _wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
    let half = ParameterSetting::new(
        ParameterAddress::Title("Gain".to_owned()),
        ParameterValue::Normalized(0.5),
    );
    crate::params::write(&mut session.chain, 0, &[half]).unwrap();
    running.wait_on(&mut session, QUANTUM, |samples| {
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
    running.wait_on(&mut session, QUANTUM, level(quieter));

    // Another source takes over while it plays.
    let player = session.player.as_mut().unwrap();
    player
        .change_source(&mut session.chain, Choice::Silence)
        .unwrap();
    running.wait_on(&mut session, QUANTUM, level(0.0));
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_build_takes_over_without_a_gap_and_one_that_fails_leaves_the_old_one_playing() {
    let (running, dc) = (Running::new(), file(false));
    let mut session = session("plughost-test-delay.clap");
    let _wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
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
        // The folder of the copies of a build that made a chain.
        let folder = (built.made.as_ref().ok())
            .and_then(|(_, copies, _)| copies.plugins[0].bundle()?.ancestors().nth(2))
            .map(Path::to_owned);
        let reloaded = session.take(built);
        assert_eq!((reloaded.generation, reloaded.result), (2, result));
        assert!(reloaded.reason.is_some());
        assert!(folder.is_none_or(|folder| !folder.exists()), "{result:?}");
    }
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
    assert_no_gap(&running, &mut session, from);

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
    running.wait_on(&mut session, QUANTUM, level(0.0));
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
    running.wait_on(&mut session, 20 * QUANTUM, |samples| samples[0] > 0.0);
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
    let off = (output[latency..].iter().zip(&input))
        .filter(|(output, input)| output != input)
        .count();
    assert_late_alone(&mut session, off);
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_device_that_changes_its_format_is_opened_again_and_plays_on() {
    let (running, dc) = (Running::new(), file(false));
    let mut session = session("plughost-test-delay.clap");
    let _wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
    (running.device)
        .set_format(44_100.0, BufferFrames::UpTo(2 * QUANTUM))
        .unwrap();
    let lines = session.attend(None);
    let player = session.player.as_ref().unwrap();
    assert_eq!(player.history.device_stopped, None, "{lines:?}");
    assert!(player.history.device_errors.is_empty());
    assert_eq!(player.callback_frames(), QUANTUM);
    assert_eq!(player.format.frames.max(), 2 * QUANTUM);
    assert_eq!(player.history.device_changes.len(), 1);
    assert_eq!(
        (player.shape.sample_rate, player.shape.quantum),
        (44_100.0, QUANTUM)
    );
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
    // The system's default is another device.
    running.device.change_default(Direction::Output);
    let lines = session.attend(None);
    let player = session.player.as_ref().unwrap();
    assert_eq!(player.history.device_stopped, None, "{lines:?}");
    assert!(player.history.device_errors.is_empty());
    assert_eq!(player.history.device_changes.len(), 2);
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
    // The counts of the endpoint before stay in the measurements.
    let status = session.chain.realtime_status().unwrap();
    let player = session.player.as_mut().unwrap();
    let measured = player.measure.summary(&session.chain, &status);
    assert!(measured.quanta > status.completions);

    // A disconnect recovered before the next check is still an error.
    running.device.disconnect();
    running.device.connect();
    session.attend(None);
    let player = session.player.as_ref().unwrap();
    assert_eq!(player.history.device_errors.len(), 1);
    assert_eq!(player.history.device_changes.len(), 2);
    running.wait_on(&mut session, QUANTUM, level(LEVEL));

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
    running.wait_on(&mut session, 3_000, |_| true);
    let lines = session.attend(None);
    let player = session.player.as_ref().unwrap();
    assert!(player.latency > before, "{lines:?}");
    assert_eq!(player.history.notes, lines);
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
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
        Some(copies),
        chain,
        vec![class],
        vec![source],
        Arc::new(|_| Ok(())),
    )
    .unwrap();
    session.watch(true);
    let mut wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
    let start = running.played().len();
    session.attend(None);
    remove(&bundle);
    session.attend(None);
    session.attend(None);
    assert!(session.reloads.is_empty());
    copy(&from, &bundle);
    session.attend(None);
    session.attend(None);
    attend_build(&mut session, &wakes);
    assert_eq!(session.reloads.len(), 1);
    assert_eq!(session.reloads[0].result, SwapResult::Swapped);
    assert_no_gap(&running, &mut session, start);

    // A build that is still being opened as playing stops takes over all the same, and does not
    // keep the next one from it.
    for reloads in 2..=3 {
        remove(&bundle);
        copy(&from, &bundle);
        session.attend(None);
        session.attend(None);
        if reloads == 2 {
            session.stop().unwrap();
        }
        attend_build(&mut session, &wakes);
        assert_eq!(session.reloads.len(), reloads);
        assert_eq!(session.reloads[reloads - 1].result, SwapResult::Swapped);
        if reloads == 2 {
            wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
        }
        running.wait_on(&mut session, QUANTUM, level(LEVEL));
    }

    let generation = session.generation;
    let outdated = session.rebuild().unwrap().open();
    remove(&bundle);
    copy(&from, &bundle);
    let late = session.take(outdated);
    assert_eq!(
        (late.generation, late.result),
        (generation, SwapResult::NotOpened)
    );
    session.attend(None);
    session.attend(None);
    attend_build(&mut session, &wakes);
    assert_eq!(session.generation, generation + 1);

    // Two explicit reloads can overlap even with the watch off.
    session.watch(false);
    let outdated = session.rebuild().unwrap().open();
    remove(&bundle);
    copy(&from, &bundle);
    let latest = session.rebuild().unwrap().open();
    assert_eq!(session.take(outdated).result, SwapResult::NotOpened);
    assert_eq!(session.take(latest).result, SwapResult::Swapped);
}

/// Looks after `session` until the build it opens is, or is not.
fn attend_build(session: &mut Session, wakes: &Receiver<Wake>) {
    loop {
        let wake = wait(wakes, Instant::now() + WAIT).unwrap();
        assert!(wake.is_some(), "no build in time");
        session.attend(wake);
        if wake == Some(Wake::Built) {
            return;
        }
    }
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

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_device_that_changes_again_as_it_opens_is_opened_until_it_settled() {
    let (running, dc) = (Running::new(), file(false));
    let mut session = session("plughost-test-delay.clap");
    let changes = Arc::new(AtomicU32::new(0));
    let opener: Opener = Box::new({
        let (device, changes) = (running.device.clone(), Arc::clone(&changes));
        move |_| {
            let opened = device.open();
            let left = changes.load(Ordering::Relaxed);
            if left > 0 {
                changes.store(left - 1, Ordering::Relaxed);
                let rate = if left.is_multiple_of(2) {
                    24_000.0
                } else {
                    44_100.0
                };
                device
                    .set_format(rate, BufferFrames::Fixed(QUANTUM))
                    .unwrap();
            }
            opened
        }
    });
    let ports = Ports::open(None, None).unwrap();
    let settings = settings(Choice::File(dc.path().to_owned()));
    let _wakes = session.play(settings, opener, ports).unwrap();
    changes.store(3, Ordering::Relaxed);
    (running.device)
        .set_format(16_000.0, BufferFrames::Fixed(QUANTUM))
        .unwrap();
    let lines = session.attend(None);
    let player = session.player.as_ref().unwrap();
    assert_eq!(player.history.device_stopped, None, "{lines:?}");
    assert_eq!(player.shape.sample_rate, 44_100.0);
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn an_input_that_does_not_open_leaves_the_source_before_playing() {
    let (running, dc) = (Running::new(), file(false));
    let mut session = session("plughost-test-delay.clap");
    let _wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
    let player = session.player.as_mut().unwrap();
    // What a request with an input is refused for.
    player.settings.input = Some(DeviceChoice::Default);
    (player.change_source(&mut session.chain, Choice::Input)).unwrap_err();
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
    assert!(!session.ended());

    // The device before is gone too.
    running.device.disconnect();
    let player = session.player.as_mut().unwrap();
    (player.change_source(&mut session.chain, Choice::Input)).unwrap_err();
    assert!(player.history.device_stopped.is_some());
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn plugins_that_ask_together_to_be_prepared_again_are() {
    let (running, dc) = (Running::new(), file(false));
    let delay = plugin("plughost-test-delay.clap");
    let mut session = session_of(&[delay.clone(), delay]);
    let _wakes = running.play(&mut session, Choice::File(dc.path().to_owned()));
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
    let before = session.player.as_ref().unwrap().latency;
    let later = ParameterSetting::new(
        ParameterAddress::Title("Restart mode".to_owned()),
        ParameterValue::Plain(1.0),
    );
    for slot in 0..2 {
        crate::params::write(&mut session.chain, slot, std::slice::from_ref(&later)).unwrap();
    }
    let until = Instant::now() + WAIT;
    while !(session.chain.realtime_status()).is_some_and(|status| status.restart_required) {
        assert!(Instant::now() < until, "no restart asked for");
        std::thread::park_timeout(PACE);
    }
    running.wait_on(&mut session, 4 * QUANTUM, |_| true);
    let mut lines = Vec::new();
    while session.player.as_ref().unwrap().latency < before + 64 {
        assert!(Instant::now() < until, "{lines:?}");
        lines.extend(session.attend(None));
    }
    running.wait_on(&mut session, QUANTUM, level(LEVEL));
    assert!(!session.chain.realtime_status().unwrap().restart_required);
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn a_note_that_is_held_sounds_in_a_new_build_and_ends_with_its_source() {
    let running = Running::new();
    let sounds = |samples: &[f32]| samples.iter().all(|sample| *sample != 0.0);
    let mut session = session("plughost-test-synth.clap");
    let _wakes = running.play(&mut session, Choice::Note);
    let built = session.rebuild().unwrap().open();
    // The note lasts a second of audio, in which the build takes over.
    running.wait_on(&mut session, 20 * QUANTUM, |samples| {
        samples[0] == 0.0 && sounds(&samples[19 * QUANTUM..])
    });
    let reloaded = session.take(built);
    assert_eq!(
        reloaded.result,
        SwapResult::Swapped,
        "{:?}",
        reloaded.reason
    );
    let from = reloaded.from.unwrap() as usize;
    running.wait_on(&mut session, QUANTUM, |_| {
        running.played().len() >= from + 10 * QUANTUM
    });
    // After the fade, in which the build before sounds.
    let played = running.played();
    assert!(
        played[from + QUANTUM..from + 10 * QUANTUM]
            .iter()
            .any(|sample| *sample != 0.0)
    );

    let player = session.player.as_mut().unwrap();
    (player.change_source(&mut session.chain, Choice::Silence)).unwrap();
    running.wait_on(&mut session, QUANTUM, level(0.0));
}

#[test]
#[ignore = "needs helper and the test plugins (.ps1 or .sh build scripts)"]
fn playing_silence_after_a_device_was_lost_does_not_replay_the_old_source_s_note() {
    let running = Running::new();
    let mut session = session("plughost-test-synth.clap");
    let _wakes = running.play(&mut session, Choice::Note);
    running.wait_on(&mut session, QUANTUM, |samples| samples[0] != 0.0);
    running.device.disconnect();
    session.attend(None);
    assert!(session.ended());
    let at = running.played().len();
    running.device.connect();
    let player = session.player.as_mut().unwrap();
    player
        .play_again(&mut session.chain, Some(Choice::Silence))
        .unwrap();
    running.wait_on(&mut session, 8 * QUANTUM, |_| true);
    assert!(level(0.0)(&running.played()[at..]));
    let player = session.player.as_mut().unwrap();
    player
        .change_source(&mut session.chain, Choice::Note)
        .unwrap();
    running.wait_on(&mut session, QUANTUM, |samples| samples[0] != 0.0);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "needs helper, the test plugins and a virtual MIDI port"]
fn losing_the_keyboard_ends_its_note_while_the_audio_device_plays_on() {
    use midir::os::unix::VirtualOutput;

    let running = Running::new();
    let mut session = session("plughost-test-synth.clap");
    let name = format!("plughost lost keyboard {}", std::process::id());
    let mut keyboard = midir::MidiOutput::new("test")
        .unwrap()
        .create_virtual(&name)
        .unwrap();
    let listed = if cfg!(target_os = "linux") {
        format!("test:{name}")
    } else {
        name
    };
    let ports = Ports::open(Some(&listed), None).unwrap();
    let _wakes = session
        .play(settings(Choice::Silence), running.opener(), ports)
        .unwrap();
    keyboard.send(&[0xB0, 64, 127]).unwrap();
    keyboard.send(&[0x90, 60, 90]).unwrap();
    running.wait_on(&mut session, QUANTUM, |samples| samples[0] != 0.0);
    drop(keyboard);
    let disconnected = format!("MIDI input {listed:?} disconnected");
    let deadline = Instant::now() + WAIT;
    while !session.attend(None).contains(&disconnected) {
        assert!(Instant::now() < deadline);
        std::thread::park_timeout(PACE);
    }
    running.wait_on(&mut session, 8 * QUANTUM, |_| true);
    let played = running.played();
    assert!(level(0.0)(&played[played.len() - QUANTUM..]));
}
