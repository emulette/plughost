//! The control side of the callback that plays a chain: opens the device, and opens it again when
//! it changes, and hands the callback what it is to play.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

use plughost::{
    Chain, ChainLayout, Events, ProcessMode, RealtimeConfig, RealtimeStatus, Transport,
};
use plughost_device::AudioError;
use plughost_device::audio::{
    DeviceChoice, Direction, FixedQuantum, InputAccess, OpenStream, Stream, StreamChange,
    StreamFormat, StreamRequest, input_access,
};

use super::callback::{Callback, Coming, Deck, Kept, Notes, Order, ResyncSignal, warm};
use super::histogram::Histogram;
use super::measure::Measure;
use super::midi::{Midi, Ports};
use super::source::Choice;
use super::tape::Tape;
use super::{DRAIN, HANG_AFTER, Refused, SwapResult, Wake};
use crate::devices::is_driver;
use crate::errors::{CHAIN, DEVICE, MICROPHONE_DENIED};
use crate::{ToolError, describe, open};

/// The largest quantum, in frames, which the callback's buffers are reserved for: as long as the
/// longest buffers audio devices are commonly asked for.
pub(crate) const MAX_QUANTUM: u32 = 8192;
/// The most quanta of latency a realtime endpoint takes, and so the most a device's call may hold.
const MOST_QUANTA: usize = 3;
/// Room for what wakes the control loop: it takes each as it comes, and a resynchronization that
/// finds no room is taken up by the loop's next check.
const WAKES: usize = 4;
/// Orders on their way to the callback, which takes them all in each call.
const ORDERS: usize = 4;
/// Room for what the callback gives back: two for each order, taken before the next is sent.
const KEPT: usize = 4 * ORDERS;
/// How long to keep trying after a device change. A headset may switch formats several times
/// as its microphone opens. An open already in progress can outlast this interval.
const SETTLES: Duration = Duration::from_secs(2);
/// Time to let the driver settle between opening attempts.
const RETRY: Duration = Duration::from_millis(50);
/// How long the callback is given to take an order beyond the time the order needs: many of the
/// longest calls.
const ANSWER: Duration = Duration::from_secs(2);

/// What opens a device for a request: the system, or a test's virtual device.
pub(crate) type Opener = Box<dyn Fn(&StreamRequest) -> Result<OpenStream, AudioError> + Send>;

/// What plays, and how.
pub(crate) struct Settings {
    pub(crate) output: DeviceChoice,
    /// The device whose input the source [`Choice::Input`] plays.
    pub(crate) input: Option<DeviceChoice>,
    /// The frames asked of the device for each call.
    pub(crate) quantum: usize,
    /// The chain's layout; `None` for its plugins' own main buses.
    pub(crate) layout: Option<ChainLayout>,
    pub(crate) source: Choice,
    pub(crate) midi_learn: bool,
    pub(crate) mpe: bool,
    pub(crate) transport: Transport,
}

impl Settings {
    fn request(&self) -> StreamRequest {
        let request = StreamRequest::output(self.output.clone()).with_frames(self.quantum);
        match self.recorded() {
            Some(input) => request.with_input(input.clone()),
            None => request,
        }
    }

    /// The input the chain processes, while its source is one.
    pub(crate) fn recorded(&self) -> Option<&DeviceChoice> {
        (self.input.as_ref()).filter(|_| self.source == Choice::Input)
    }

    /// Why the devices of the settings did not open, `error`, and that the system keeps the input
    /// from this program, as `access` tells, which `error` may be of without saying so.
    fn not_opened(&self, error: &AudioError, access: InputAccess) -> ToolError {
        let failed = ToolError::new(DEVICE, error);
        let system_sound = |input: &DeviceChoice| matches!(input, DeviceChoice::SystemSound { .. });
        if *error == AudioError::Unsupported {
            if is_driver(&self.output) || self.recorded().is_some_and(is_driver) {
                return ToolError::message(format!(
                    "{failed}; an ASIO driver's input goes only with its own output, so name the driver for both"
                ));
            }
            if cfg!(target_os = "linux") && self.recorded().is_some_and(system_sound) {
                return ToolError::message(format!(
                    "{failed}; what other programs play takes PipeWire 1.0 or newer, and an output device of it"
                ));
            }
        }
        let microphone = (self.recorded()).is_some_and(|input| !system_sound(input));
        if !microphone || access != InputAccess::Denied {
            return failed;
        }
        let allow = if cfg!(windows) {
            ": allow it in Settings > Privacy & security > Microphone, with \"Let desktop apps access your microphone\""
        } else if cfg!(target_os = "macos") {
            ": allow it in System Settings > Privacy & Security > Microphone"
        } else {
            // No setting of the system's denies it.
            ""
        };
        ToolError::message(format!("{failed}; {MICROPHONE_DENIED}{allow}"))
    }

    /// What people are to know as the settings start to play.
    fn notes(&self) -> Vec<String> {
        match self.recorded() {
            // Only Windows gives it unmuted.
            Some(DeviceChoice::SystemSound { muted: false }) => vec![
                "the other programs are heard beside the plugin, as Windows cannot mute them, until they are given another output device in Settings > System > Sound > Volume mixer".to_owned(),
            ],
            _ => Vec::new(),
        }
    }
}

/// The blocks a chain is prepared for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shape {
    pub(crate) sample_rate: f64,
    pub(crate) quantum: usize,
    /// The quanta the endpoint holds before it plays them.
    quanta: usize,
}

impl Shape {
    /// The blocks for a device of `format` when `quantum` frames were asked for: as long as the
    /// device's calls where they are all alike, and long enough for a call to hold no more than an
    /// endpoint has latency for.
    fn new(format: &StreamFormat, quantum: usize) -> Shape {
        use plughost_device::audio::BufferFrames;
        let most = MAX_QUANTUM as usize;
        let quantum = match format.frames {
            BufferFrames::Fixed(frames) if frames <= most => frames,
            frames => quantum.max(frames.max().div_ceil(MOST_QUANTA)),
        };
        Shape {
            sample_rate: format.sample_rate,
            quantum,
            quanta: format.frames.quanta(quantum),
        }
    }

    /// Whether a chain prepared for these blocks plays on a device that needs `other`.
    fn serves(&self, other: &Shape) -> bool {
        self.sample_rate == other.sample_rate
            && self.quantum == other.quantum
            && self.quanta >= other.quanta
    }

    pub(super) fn quantum_time(&self) -> Duration {
        Duration::from_secs_f64(self.quantum as f64 / self.sample_rate)
    }
}

/// Prepares `chain` for `shape` and starts its endpoint: the deck the callback plays, and the
/// whole latency in frames.
pub(super) fn prepare(
    chain: &mut Chain,
    settings: &Settings,
    shape: &Shape,
) -> Result<(Deck, u32), plughost::Error> {
    chain.stop_realtime()?;
    let layout = match &settings.layout {
        Some(layout) => layout.clone(),
        None => open::main_layout(chain)?,
    };
    let mut config = chain.main_bus_config(
        shape.sample_rate,
        shape.quantum,
        layout.input,
        &layout.outputs,
    )?;
    config.mode = ProcessMode::Realtime;
    let channels = (config.input_channels(), config.output_channels());
    chain.prepare_audio(&config)?;
    let endpoint = chain.realtime_endpoint(
        &RealtimeConfig::new(shape.quantum)
            .with_latency(shape.quanta)
            .with_midi_learn(settings.midi_learn)
            .with_mpe(settings.mpe),
    )?;
    let latency = chain.start_realtime()?;
    let deck = Deck::new(endpoint, channels.0, channels.1, shape.quantum);
    Ok((deck, latency))
}

/// What happened while a chain played, for people and for `--json`.
#[derive(Clone, Debug, Default)]
pub(crate) struct History {
    /// Helpers replaced by new ones.
    pub(crate) recoveries: u32,
    /// The device's underruns and overruns.
    pub(crate) xruns: u64,
    /// Changes of default device or format after which it played on.
    pub(crate) device_changes: Vec<String>,
    /// Errors, including disconnects, after which it played on.
    pub(crate) device_errors: Vec<String>,
    /// Why the device plays no more.
    pub(crate) device_stopped: Option<String>,
    /// Why no new helper could take the place of one that failed.
    pub(crate) recovery_failed: Option<String>,
    pub(crate) notes: Vec<String>,
    /// The MIDI messages dropped, by port, told as playing stops.
    pub(crate) dropped: Vec<String>,
}

/// Why the devices did not open again.
enum Unopened {
    Device(AudioError),
    /// The chain, or what it plays, was not made ready for them.
    Chain(ToolError),
}

pub(crate) struct Player {
    pub(crate) settings: Settings,
    opener: Opener,
    stream: Option<Stream<FixedQuantum<Callback>>>,
    /// The callback while no device calls it.
    idle: Option<Callback>,
    pub(crate) format: StreamFormat,
    /// Frames the blocks add to the device's latencies.
    blocks: usize,
    pub(crate) shape: Shape,
    /// The chain's whole latency in frames.
    pub(crate) latency: u32,
    orders: SyncSender<Order>,
    kept: Receiver<Kept>,
    wake: SyncSender<Wake>,
    pub(crate) tape: Arc<Tape>,
    /// The frame the chain that plays began at.
    pub(crate) began: u64,
    #[cfg(target_os = "macos")]
    processed: Arc<Histogram>,
    pub(crate) measure: Measure,
    pub(crate) ports: Ports,
    pub(crate) history: History,
    /// The underruns and overruns of the streams before this one.
    xruns_before: u64,
    liveness: Liveness,
}

impl Player {
    /// Plays `chain`, and what wakes the thread that is to look after it.
    pub(super) fn start(
        chain: &mut Chain,
        settings: Settings,
        opener: Opener,
        (ports, midi): (Ports, Midi),
    ) -> Result<(Player, Receiver<Wake>), ToolError> {
        let device = |error: &AudioError| ToolError::new(DEVICE, error);
        let opened = opener(&settings.request())
            .map_err(|error| settings.not_opened(&error, input_access()))?;
        let format = *opened.format();
        let shape = Shape::new(&format, settings.quantum);
        let source = settings.source.load(shape.sample_rate)?;
        let (deck, latency) =
            prepare(chain, &settings, &shape).map_err(|error| ToolError::new(CHAIN, &error))?;
        let (wake, wakes) = mpsc::sync_channel(WAKES);
        let (orders, ordered) = mpsc::sync_channel(ORDERS);
        let (keep, kept) = mpsc::sync_channel(KEPT);
        let processed = Arc::new(Histogram::new());
        let tape = Arc::new(tape(&deck, &shape, 0));
        let callback = Callback {
            deck,
            coming: None,
            source: Box::new(source),
            processed: Arc::clone(&processed),
            tape: Arc::clone(&tape),
            position: 0,
            quanta: 0,
            notes: Notes::new(),
            produced: Events::for_block(),
            unheard: Events::for_block(),
            transport: settings.transport,
            midi,
            resync: ResyncSignal::new(wake.clone()),
            orders: ordered,
            kept: keep,
        };
        let blocks =
            FixedQuantum::new(shape.quantum, &format, callback).map_err(|error| device(&error))?;
        let latency_of_blocks = blocks.latency();
        let stream = opened
            .start(blocks)
            .map_err(|error| device(error.error()))?;
        let measure = Measure::start(
            chain,
            shape.quantum_time(),
            Arc::clone(&processed),
            false,
            &mut Vec::new(),
        );
        let history = History {
            notes: settings.notes(),
            ..History::default()
        };
        let player = Player {
            settings,
            opener,
            stream: Some(stream),
            idle: None,
            format,
            blocks: latency_of_blocks,
            shape,
            latency,
            orders,
            kept,
            wake,
            tape,
            began: 0,
            #[cfg(target_os = "macos")]
            processed,
            measure,
            ports,
            history,
            xruns_before: 0,
            liveness: Liveness::new(0, Instant::now()),
        };
        Ok((player, wakes))
    }

    /// What wakes the thread that looks after the chain.
    pub(crate) fn waker(&self) -> SyncSender<Wake> {
        self.wake.clone()
    }

    /// Counts how often the window of the editor open in slot 0 changes, and measures from now on,
    /// or says why it cannot count.
    #[cfg(target_os = "macos")]
    pub(crate) fn count_frames(&mut self, chain: &mut Chain) -> Vec<String> {
        let mut notes = Vec::new();
        self.measure = Measure::start(
            chain,
            self.shape.quantum_time(),
            Arc::clone(&self.processed),
            true,
            &mut notes,
        );
        notes
    }

    /// The device callback size where fixed, or the processing size where calls vary.
    pub(crate) fn callback_frames(&self) -> usize {
        match self.format.frames {
            plughost_device::audio::BufferFrames::Fixed(frames) => frames,
            _ => self.shape.quantum,
        }
    }

    /// Delay outside the chain, in frames, including buffering to assemble fixed blocks.
    pub(crate) fn device_latency(&self) -> usize {
        [self.format.input, self.format.output]
            .into_iter()
            .flatten()
            .fold(self.blocks, |frames, side| {
                frames.saturating_add(side.latency)
            })
    }

    /// Frames played.
    pub(crate) fn position(&self) -> u64 {
        self.tape.position()
    }

    /// Hands the callback `order`, or gives it to the callback that waits for a device itself.
    fn order(&mut self, order: Order) -> Result<(), ToolError> {
        // What it gave back is dropped here, which makes room for more.
        self.kept.try_iter().for_each(drop);
        self.orders
            .try_send(order)
            .map_err(|_| ToolError::message(format!("{DEVICE}: it does not call for audio")))
    }

    /// Plays `source` from now on. The device opens again when that takes its input or leaves it;
    /// should it not, the source before plays on.
    pub(crate) fn change_source(
        &mut self,
        chain: &mut Chain,
        source: Choice,
    ) -> Result<(), ToolError> {
        let rate = self.shape.sample_rate;
        let mut loaded = source.load(rate)?;
        let before = std::mem::replace(&mut self.settings.source, source);
        if (before == Choice::Input) != (self.settings.source == Choice::Input) {
            if let Err(error) = self.open_again(chain, false) {
                self.settings.source = before;
                if let Err(again) = self.open_again(chain, true) {
                    self.history.device_stopped = Some(format!(
                        "{error}, and the devices before did not open again: {again}"
                    ));
                }
                return Err(error);
            }
            if self.shape.sample_rate != rate {
                loaded = self.settings.source.load(self.shape.sample_rate)?;
            }
        }
        self.order(Order::Source(Box::new(loaded)))
    }

    /// Plays `chain` again after the device or the helper failed, on the devices of the settings,
    /// with `source` where that is another.
    pub(crate) fn play_again(
        &mut self,
        chain: &mut Chain,
        source: Option<Choice>,
    ) -> Result<(), ToolError> {
        let source = source.unwrap_or_else(|| self.settings.source.clone());
        let before = std::mem::replace(&mut self.settings.source, source);
        self.interrupt();
        if let Some(callback) = &mut self.idle {
            callback.restart();
        }
        // The chain may have been prepared otherwise meanwhile, or be another one.
        self.shape.quanta = 0;
        if let Err(error) = self.open_again(chain, false) {
            self.settings.source = before;
            return Err(error);
        }
        let stopped = self.history.device_stopped.take();
        self.history.device_errors.extend(stopped);
        let failed = self.history.recovery_failed.take();
        self.history.notes.extend(failed);
        Ok(())
    }

    /// Prepares `chain` again and plays on with it.
    pub(super) fn prepare_again(&mut self, chain: &mut Chain) -> Result<(), ToolError> {
        self.shape.quanta = 0;
        self.open_again(chain, true).inspect_err(|error| {
            self.history.device_stopped = Some(error.to_string());
        })
    }

    /// Opens the devices of the settings again and plays on, with the chain as it is where it
    /// serves them, or prepared again. One that changes as it opens is given [`SETTLES`], and one
    /// that is gone too where it `returns`.
    fn open_again(&mut self, chain: &mut Chain, returns: bool) -> Result<(), ToolError> {
        let until = Instant::now() + SETTLES;
        loop {
            match self.open_once(chain) {
                Err(Unopened::Device(error)) => {
                    if retry_device(&error, returns, Instant::now(), until) {
                        std::thread::park_timeout(RETRY);
                        if Instant::now() < until {
                            continue;
                        }
                    }
                    return Err(self.settings.not_opened(&error, input_access()));
                }
                Err(Unopened::Chain(error)) => return Err(error),
                Ok(()) => return Ok(()),
            }
        }
    }

    /// Stops the callback before cancelling the MIDI it scheduled for audio that can no longer play.
    pub(super) fn interrupt(&mut self) {
        if let Some(stream) = self.stream.take() {
            self.xruns_before += stream.xruns();
            self.idle = Some(stream.stop().into_inner());
            self.ports.release();
        }
    }

    fn open_once(&mut self, chain: &mut Chain) -> Result<(), Unopened> {
        self.interrupt();
        let opened = (self.opener)(&self.settings.request()).map_err(Unopened::Device)?;
        let format = *opened.format();
        let shape = Shape::new(&format, self.settings.quantum);
        let Some(mut callback) = self.idle.take() else {
            return Err(Unopened::Chain(ToolError::message(DEVICE.to_owned())));
        };
        if !self.shape.serves(&shape) {
            let made = (self.settings.source.load(shape.sample_rate)).and_then(|source| {
                let before = chain.realtime_status();
                let (deck, latency) = prepare(chain, &self.settings, &shape)
                    .map_err(|error| ToolError::new(CHAIN, &error))?;
                Ok((source, before, deck, latency))
            });
            let (source, before, deck, latency) = match made {
                Ok(made) => made,
                Err(error) => {
                    self.idle = Some(callback);
                    // The endpoint the callback has may be gone.
                    self.shape.quanta = 0;
                    return Err(Unopened::Chain(error));
                }
            };
            self.measure.moved(before.as_ref(), shape.quantum_time());
            self.latency = latency;
            self.shape = shape;
            // The frames before are at another rate, or in other blocks.
            self.tape = Arc::new(tape(&deck, &shape, callback.position));
            self.began = callback.position;
            callback.tape = Arc::clone(&self.tape);
            callback.deck = deck;
            *callback.source = source;
        }
        let blocks = match FixedQuantum::new(self.shape.quantum, &format, callback) {
            Ok(blocks) => blocks,
            // The shape's quantum is within what blocks can have.
            Err(error) => return Err(Unopened::Device(error)),
        };
        self.blocks = blocks.latency();
        self.format = format;
        match opened.start(blocks) {
            Ok(stream) => self.stream = Some(stream),
            Err(error) => {
                let failed = Unopened::Device(error.error().clone());
                self.idle = Some(error.into_callback().into_inner());
                return Err(failed);
            }
        }
        self.liveness = Liveness::new(0, Instant::now());
        Ok(())
    }

    /// Looks after the device: follows its changes, and says in lines for people what it did. Sets
    /// [`History::device_stopped`] when no device plays any more.
    pub(super) fn check_device(&mut self, chain: &mut Chain) -> Vec<String> {
        let mut lines = Vec::new();
        let Some(stream) = &self.stream else {
            return lines;
        };
        let xruns = self.xruns_before + stream.xruns();
        if xruns > self.history.xruns {
            lines.push(format!(
                "output device underruns or overruns in the last second: {}",
                xruns - self.history.xruns
            ));
            self.history.xruns = xruns;
        }
        let (mut opens, mut disconnected, mut stopped) = (None, None, None);
        while let Some(change) = stream.next_change(Duration::ZERO) {
            match change {
                StreamChange::DefaultChanged(Direction::Input) => {
                    opens = Some("the default input device changed");
                }
                StreamChange::DefaultChanged(Direction::Output) => {
                    opens = Some("the default output device changed");
                }
                StreamChange::FormatChanged => opens = Some("the device changed its format"),
                // The system has another default by now, if it has one, and a device that was named
                // is back if it only started over.
                StreamChange::Disconnected(Direction::Input) => {
                    disconnected = Some("the input device was disconnected");
                }
                StreamChange::Disconnected(Direction::Output) => {
                    disconnected = Some("the output device was disconnected");
                }
                _ => stopped = Some("the output device stopped".to_owned()),
            }
        }
        // A new default may be reported alongside a disconnect. Keep the error in that case.
        let opens = disconnected.or(opens);
        if stopped.is_none() && opens.is_none() {
            let callbacks = stream.callbacks();
            stopped = (self.liveness.stopped(callbacks, Instant::now()))
                .then(|| "the output device stopped calling for audio".to_owned());
        }
        if let Some(why) = opens.filter(|_| stopped.is_none()) {
            match self.open_again(chain, true) {
                Ok(()) => {
                    let line = format!(
                        "{why}: playing on at {} Hz in quanta of {} frames, chain latency {} frames, device latency {} frames",
                        self.shape.sample_rate,
                        self.shape.quantum,
                        self.latency,
                        self.device_latency()
                    );
                    lines.push(line.clone());
                    if disconnected.is_some() {
                        self.history.device_errors.push(line);
                    } else {
                        self.history.device_changes.push(line);
                    }
                }
                Err(error) => stopped = Some(format!("{why}, and it did not open again: {error}")),
            }
        }
        if let Some(stopped) = stopped {
            self.interrupt();
            lines.push(format!("{DEVICE}: {stopped}"));
            self.history.device_stopped = Some(stopped);
        }
        lines
    }

    /// Resynchronizes the endpoint once the helper has finished what was submitted. The next check
    /// sees to one that has not.
    pub(super) fn resync(&mut self, chain: &mut Chain) {
        #[expect(
            clippy::disallowed_methods,
            reason = "the endpoint is given DRAIN to play out what it holds; nothing signals that"
        )]
        std::thread::sleep(DRAIN);
        if chain.realtime_status().is_some_and(asks_for_resync)
            && let Ok(latency) = chain.resync_realtime()
        {
            self.latency = latency;
        }
    }

    /// Fades from `old` to `new`, whose endpoint starts here, once `new` has given its own audio
    /// for as long as its latency and a little more, while `old` plays on.
    pub(super) fn fade(&mut self, old: &mut Chain, new: &mut Chain) -> Result<(), Refused> {
        let failed = |error: plughost::Error| {
            Refused::new(
                SwapResult::of(&error, SwapResult::NotOpened),
                describe(&error),
            )
        };
        if self.stream.is_none() {
            return Err(Refused::new(
                SwapResult::NotPlayed,
                format!("{DEVICE}: no device plays"),
            ));
        }
        let (deck, latency) = prepare(new, &self.settings, &self.shape).map_err(failed)?;
        let shape = self.shape;
        let tape = if deck.channels() == self.tape.channels() {
            Arc::clone(&self.tape)
        } else {
            Arc::new(tape(&deck, &shape, 0))
        };
        let warm = warm(latency, shape.quantum, shape.sample_rate);
        let coming = Coming {
            deck,
            warm,
            given: 0,
            tape: Arc::clone(&tape),
        };
        self.order(Order::Fade(Box::new(coming)))
            .map_err(|error| Refused::new(SwapResult::NotPlayed, error.to_string()))?;
        // Twice the time it takes, for a chain that starts over once.
        let until = Instant::now() + ANSWER + shape.quantum_time() * (2 * warm).min(1 << 20) as u32;
        let refused = loop {
            if let Ok(Kept::Faded { at, .. }) = self.kept.recv_timeout(DRAIN / 5) {
                self.faded(old, latency, at, tape);
                return Ok(());
            }
            if old.realtime_status().is_some_and(asks_for_resync) {
                let _ = old.resync_realtime();
            }
            if new.helper_monitor().exit_status().is_some() {
                break Refused::new(
                    SwapResult::Crashed,
                    "its helper ended as it began to process".to_owned(),
                );
            }
            match new.realtime_status() {
                Some(status) if status.stalled > HANG_AFTER => {
                    break Refused::new(
                        SwapResult::Crashed,
                        "it hung as it began to process".to_owned(),
                    );
                }
                Some(status) if asks_for_resync(status) => {
                    if let Err(error) = new.resync_realtime() {
                        break failed(error);
                    }
                }
                _ => {}
            }
            if Instant::now() >= until {
                break Refused::new(
                    SwapResult::NotPlayed,
                    "it gave no unbroken audio in time".to_owned(),
                );
            }
        };
        // The callback gives the chain back before it is dropped, so that it is dropped here; one
        // that no longer calls gives it back as it stops.
        if self.orders.try_send(Order::Cancel).is_ok() {
            while let Ok(kept) = self.kept.recv_timeout(ANSWER) {
                match kept {
                    // It had faded just before: the chain plays, and is looked after from now on.
                    Kept::Faded { at, .. } => {
                        self.faded(old, latency, at, tape);
                        return Ok(());
                    }
                    Kept::Cancelled { .. } => break,
                    Kept::Source { .. } => {}
                }
            }
        }
        Err(refused)
    }

    /// Notes that the chain that is to play next is no longer `old`, which no device plays.
    pub(super) fn replaced(&mut self, old: &Chain) {
        self.measure.replacing(old, &mut self.history.notes);
        (self.measure).moved(old.realtime_status().as_ref(), self.shape.quantum_time());
        self.began = self.position();
    }

    /// Notes that the callback faded from `old` at frame `at` to a chain of `latency` frames, which
    /// `tape` records.
    fn faded(&mut self, old: &Chain, latency: u32, at: u64, tape: Arc<Tape>) {
        let before = old.realtime_status();
        self.measure.replacing(old, &mut self.history.notes);
        (self.measure).moved(before.as_ref(), self.shape.quantum_time());
        self.latency = latency;
        self.began = at;
        self.tape = tape;
    }

    /// Stops the device. The chain is no longer called.
    pub(super) fn stop(mut self) -> (History, Settings) {
        self.interrupt();
        self.history.xruns = self.xruns_before;
        self.history.dropped = self.ports.dropped();
        (self.history, self.settings)
    }
}

/// A source switch retries only a format still in flux. After losing the running stream,
/// allow the device to come back, but only while a retry fits before the deadline.
fn retry_device(error: &AudioError, returns: bool, now: Instant, until: Instant) -> bool {
    (returns || *error == AudioError::Changed) && until.saturating_duration_since(now) > RETRY
}

/// Whether an endpoint of `status` is to be resynchronized. One whose helper is still at what was
/// submitted waits: a helper that hangs in it would hold up the resynchronization until the control
/// timeout.
pub(super) fn asks_for_resync(status: RealtimeStatus) -> bool {
    status.resync && status.stalled.is_zero()
}

/// A tape for what `deck` plays from frame `at` on.
fn tape(deck: &Deck, shape: &Shape, at: u64) -> Tape {
    let (inputs, outputs) = deck.channels();
    Tape::new(shape.sample_rate, inputs, outputs, at)
}

/// How long a stream may go without calling back before it is taken as stopped. A device calls
/// back every quantum, a fraction of a second even for the largest quanta at low rates.
const SILENT_AFTER: Duration = Duration::from_secs(2);

/// Watches the count of the stream's callbacks at the control loop's checks.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::SYSTEM_SOUND;
    use crate::playback::tests::settings;

    #[test]
    fn a_device_that_does_not_open_blames_the_microphone_only_where_it_was_to_record_it() {
        use InputAccess::{Denied, Granted};
        for (input, source, access, blamed) in [
            (DeviceChoice::Default, Choice::Input, Denied, true),
            (DeviceChoice::Default, Choice::Input, Granted, false),
            (DeviceChoice::Default, Choice::Tone, Denied, false),
            (SYSTEM_SOUND, Choice::Input, Denied, false),
        ] {
            let settings = Settings {
                input: Some(input),
                ..settings(source)
            };
            let error = settings.not_opened(&AudioError::Busy, access).to_string();
            assert!(error.contains(&AudioError::Busy.to_string()), "{error}");
            assert_eq!(error.contains(MICROPHONE_DENIED), blamed, "{error}");
        }
    }

    #[test]
    fn a_slow_device_open_takes_the_time_of_the_retries() {
        let start = Instant::now();
        let until = start + SETTLES;
        assert!(retry_device(&AudioError::Changed, false, start, until));
        assert!(!retry_device(&AudioError::NoDevice, false, start, until));
        assert!(retry_device(&AudioError::NoDevice, true, start, until));
        for now in [until - RETRY, until, until + RETRY] {
            assert!(!retry_device(&AudioError::Changed, false, now, until));
            assert!(!retry_device(&AudioError::NoDevice, true, now, until));
        }
    }

    #[test]
    fn a_stream_that_stops_calling_back_is_found_stopped() {
        let start = Instant::now();
        let at = |seconds: f64| start + Duration::from_secs_f64(seconds);
        let mut liveness = Liveness::new(10, start);
        assert!(!liveness.stopped(200, at(1.0)));
        assert!(!liveness.stopped(200, at(2.0)));
        assert!(!liveness.stopped(200, at(2.9)));
        assert!(liveness.stopped(200, at(3.0)));
    }

    #[test]
    fn a_stream_that_calls_back_or_paused_with_the_process_plays_on() {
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
        // The first checks, however short the last one.
        let mut liveness = Liveness::new(0, start);
        assert!(!liveness.stopped(0, at(1.0)));
        assert!(!liveness.stopped(0, at(1.1)));
    }
}
