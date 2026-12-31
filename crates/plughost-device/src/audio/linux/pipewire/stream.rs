//! A stream on one or two devices of the graph: the library's streams, and the call they make.

use std::cell::UnsafeCell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rustix::io::Errno;

use super::library::{
    ANY, ASYNC, AUTOCONNECT, Data, Hook, Library, MAP_BUFFERS, PARAM_FORMAT, PARAM_LATENCY,
    RT_PROCESS, STATE_ERROR, STATE_UNCONNECTED, Stream, StreamBuffer, StreamEvents, TRIGGER, Time,
};
use super::pod::{self, Latency};
use super::server::{Connection, Graph, Settings};
use super::system_sound::{self, Programs, Taker};
use crate::AudioError;
use crate::audio::backend::{Call, Driver, Opened, Reporter, Running};
use crate::audio::block::shift;
use crate::audio::device::{DeviceChoice, StreamRequest};
use crate::audio::format::MAX_FRAMES;
use crate::audio::linux::monotonic::{clock, stamped};
use crate::audio::{
    BufferFrames, ChannelFormat, Direction, OpenStream, StreamChange, StreamFormat,
};

/// How long the graph may take until it calls a new stream evenly, which a device that was asleep
/// takes a part of.
const SETTLES: Duration = Duration::from_secs(5);
/// How often it is looked at meanwhile.
const CHECK: Duration = Duration::from_millis(2);

const SAMPLE: usize = size_of::<f32>();

/// What a direction of the stream is opened on.
struct Target {
    direction: Direction,
    /// The positions of its channels.
    positions: Vec<u32>,
    on: On,
}

enum On {
    Device {
        node: u32,
        serial: u64,
        /// The name of the system's default device last told, where the stream is on that.
        default: Option<String>,
    },
    /// What other programs play.
    SystemSound { muted: bool },
}

impl Target {
    fn find(
        graph: &Graph,
        choice: &DeviceChoice,
        direction: Direction,
    ) -> Result<Target, AudioError> {
        if let (DeviceChoice::SystemSound { muted }, Direction::Input) = (choice, direction) {
            return Ok(Target {
                direction,
                positions: system_sound::CHANNELS.map(pod::position).to_vec(),
                on: On::SystemSound { muted: *muted },
            });
        }
        let (node, positions) = graph.find(choice, direction)?;
        let default = (graph.default(direction)).filter(|_| *choice == DeviceChoice::Default);
        Ok(Target {
            direction,
            positions,
            on: On::Device {
                node,
                serial: graph.node(node).ok_or(AudioError::NoDevice)?.serial,
                default: default.map(str::to_owned),
            },
        })
    }

    /// The node of its device, if it is on one.
    fn node(&self) -> Option<u32> {
        match self.on {
            On::Device { node, .. } => Some(node),
            On::SystemSound { .. } => None,
        }
    }
}

/// What the streams ask the graph for.
#[derive(Clone, Copy, Debug)]
struct Asked {
    frames: u32,
    /// The rate that the frames are of.
    rate: u32,
    /// Whether the graph is to run at that rate.
    sets_rate: bool,
}

impl Asked {
    fn new(request: &StreamRequest, settings: &Settings) -> Asked {
        let rate = (request.sample_rate)
            .filter(|rate| (1.0..=f64::from(i32::MAX)).contains(rate))
            .map(|rate| rate.round() as u32);
        let frames = (request.frames).map(|frames| frames.clamp(1, MAX_FRAMES) as u32);
        Asked {
            frames: frames.unwrap_or(settings.quantum),
            rate: rate.unwrap_or_else(|| settings.sample_rate()),
            sets_rate: rate.is_some(),
        }
    }

    /// The most frames of a call at `rate`, where the graph runs with `now` frames a cycle. Other
    /// programs that ask for less make the cycles shorter while they run, so it is not `now` but
    /// what the graph makes of these frames alone, unless a device or a person asks for more.
    fn most(self, settings: &Settings, rate: u32, now: usize) -> usize {
        let at_rate = |frames: u32, of: u32| u64::from(frames) * u64::from(rate) / u64::from(of);
        let frames = at_rate(self.frames, self.rate)
            .max(at_rate(settings.least_quantum, settings.rate))
            .min(at_rate(settings.most_quantum, settings.rate))
            .max(1);
        now.max(1 << frames.ilog2())
    }
}

/// How the graph runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Runs {
    frames: usize,
    rate: u32,
    /// Frames to the connector of each direction the stream has.
    input_delay: Option<i64>,
    output_delay: Option<i64>,
}

/// The latency last told of a direction. A call that reads it while it changes may find a part of it
/// new and the rest as before, for that one time.
#[derive(Default)]
struct Told {
    quanta: AtomicU32,
    frames: AtomicI32,
    nanoseconds: AtomicI64,
}

impl Told {
    fn set(&self, latency: Latency) {
        let quanta = latency.quanta.to_bits();
        self.quanta.store(quanta, Ordering::Relaxed);
        self.frames.store(latency.frames, Ordering::Relaxed);
        (self.nanoseconds).store(latency.nanoseconds, Ordering::Relaxed);
    }

    fn get(&self) -> Latency {
        Latency {
            quanta: f32::from_bits(self.quanta.load(Ordering::Relaxed)),
            frames: self.frames.load(Ordering::Relaxed),
            nanoseconds: self.nanoseconds.load(Ordering::Relaxed),
        }
    }
}

/// What the callbacks and the stream share.
struct Shared {
    /// What the call works with. The call only tries the lock: the stream takes it to take this out,
    /// once, as it ends, after which a call touches nothing.
    playing: Mutex<Option<Playing>>,
    /// Cleared when a device of the stream is no longer what was opened.
    calling: AtomicBool,
    /// How the graph runs, once two calls in a row agreed.
    settled: OnceLock<Runs>,
    /// The rates agreed on, 0 before that.
    input_rate: AtomicU32,
    output_rate: AtomicU32,
    input_latency: Told,
    output_latency: Told,
    /// Locked before `playing` where both are, and never by the call.
    changes: Mutex<Changes>,
}

/// Where the changes of the devices go.
enum Changes {
    /// Before the start: what happened so far.
    Kept(Vec<StreamChange>),
    Told(Reporter),
}

impl Changes {
    fn tell(&mut self, change: StreamChange) {
        match self {
            Changes::Kept(kept) if kept.contains(&change) => {}
            Changes::Kept(kept) => kept.push(change),
            Changes::Told(reporter) => reporter.change(change),
        }
    }
}

impl Shared {
    fn new() -> Shared {
        Shared {
            playing: Mutex::new(None),
            calling: AtomicBool::new(true),
            settled: OnceLock::new(),
            input_rate: AtomicU32::new(0),
            output_rate: AtomicU32::new(0),
            input_latency: Told::default(),
            output_latency: Told::default(),
            changes: Mutex::new(Changes::Kept(Vec::new())),
        }
    }

    fn playing(&self) -> MutexGuard<'_, Option<Playing>> {
        self.playing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn changes(&self) -> MutexGuard<'_, Changes> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn rate(&self, direction: Direction) -> &AtomicU32 {
        match direction {
            Direction::Input => &self.input_rate,
            Direction::Output => &self.output_rate,
        }
    }

    fn latency(&self, direction: Direction) -> &Told {
        match direction {
            Direction::Input => &self.input_latency,
            Direction::Output => &self.output_latency,
        }
    }

    fn is_calling(&self) -> bool {
        self.calling.load(Ordering::Relaxed)
    }

    /// Ends the calls for `change`, unless another ended them before.
    fn end(&self, change: StreamChange) {
        // Locked first, so that a start that finds the calls ended finds why too.
        let mut changes = self.changes();
        if self.calling.swap(false, Ordering::Relaxed) {
            changes.tell(change);
        }
    }

    /// Has the call run `driver` from now on, unless a device changed since it was opened.
    fn start(&self, driver: Box<Driver>) -> Result<(), (AudioError, Box<Driver>)> {
        let mut changes = self.changes();
        let mut playing = self.playing();
        let kept = match &*changes {
            Changes::Kept(kept) => kept.as_slice(),
            Changes::Told(_) => &[],
        };
        // The call ends itself under the lock of `playing`, so it did so before this look or tells
        // of it through the driver.
        let playing = match &mut *playing {
            Some(playing) if self.is_calling() => playing,
            _ => {
                let left = |change: &StreamChange| matches!(change, StreamChange::Disconnected(_));
                let error = match kept.iter().any(left) {
                    true => AudioError::Disconnected,
                    false => AudioError::Changed,
                };
                return Err((error, driver));
            }
        };
        let reporter = driver.reporter();
        for change in kept {
            reporter.change(*change);
        }
        playing.last = None;
        playing.runs = Some((driver, reporter.clone()));
        *changes = Changes::Told(reporter);
        Ok(())
    }

    /// Takes the driver out, after which a call finds nothing. A call under way ends first. What
    /// happens to the streams from here on is no change of the device.
    fn take(&self) -> Option<Box<Driver>> {
        self.calling.store(false, Ordering::Relaxed);
        let playing = self.playing().take()?;
        playing.runs.map(|(driver, _)| driver)
    }

    fn cycle(&self) {
        if let Ok(mut playing) = self.playing.try_lock()
            && let Some(playing) = &mut *playing
        {
            playing.cycle(self);
        }
    }
}

/// What the call works with.
struct Playing {
    library: &'static Library,
    input: Option<*mut Stream>,
    output: Option<*mut Stream>,
    /// The most frames of a call and the rate, once the stream is open.
    opened: Option<(usize, u32)>,
    /// How the call before ran, until the stream is open.
    before: Option<Runs>,
    /// The driver, once the stream started.
    runs: Option<(Box<Driver>, Reporter)>,
    /// Where the last call ended.
    last: Option<End>,
}

/// Where a call ended, and the next one follows.
#[derive(Clone, Copy, Debug)]
struct End {
    /// The graph's position.
    ticks: u64,
    /// The time, in nanoseconds of the monotonic clock.
    time: i64,
}

impl End {
    fn of(time: &Time, frames: usize, rate: u32) -> End {
        let length = frames as i64 * 1_000_000_000 / i64::from(rate.max(1));
        End {
            ticks: time.ticks.saturating_add(frames as u64),
            time: time.now.saturating_add(length),
        }
    }

    /// The frames that went by without a call before that of `time`, which is of `frames`.
    fn lost(self, time: &Time, frames: usize, rate: u32) -> Option<u64> {
        let moved = i128::from(time.ticks) - i128::from(self.ticks);
        let passed = i128::from(time.now) - i128::from(self.time);
        let passed = passed * i128::from(rate) / 1_000_000_000;
        // Another device may drive the graph now, as when a person moves a stream, or a program on
        // it is linked to one. Its position has nothing to do with the one before: it is behind
        // that, or further from where the time says than any cycle comes late. The time tells then,
        // but for the cycle that two devices may be apart.
        let is_another = moved < 0 || (moved - passed).abs() > i128::from(rate) / 10;
        let lost = match is_another {
            false => moved,
            true if passed > frames as i128 => passed,
            true => 0,
        };
        u64::try_from(lost).ok().filter(|lost| *lost > 0)
    }
}

// SAFETY: a stream's buffers and time may be used on any thread, one at a time, which the lock
// around this sees to.
unsafe impl Send for Playing {}

impl Playing {
    /// One cycle of the graph.
    fn cycle(&mut self, shared: &Shared) {
        let output = (self.output).and_then(|stream| Taken::next(self.library, stream));
        let input = (self.input).and_then(|stream| Taken::newest(self.library, stream));
        let frames = match self.output {
            Some(_) => output.as_ref().map_or(0, Taken::requested),
            None => input.as_ref().map_or(0, Taken::recorded),
        };
        if let Some(output) = &output {
            output.silence(frames);
        }
        if frames == 0 || !shared.is_calling() {
            return;
        }
        let time = |stream, direction| self.time(stream, shared.latency(direction).get(), frames);
        let played = self.output.map(|stream| time(stream, Direction::Output));
        let recorded = self.input.map(|stream| time(stream, Direction::Input));
        let Some(time) = played.as_ref().or(recorded.as_ref()) else {
            return;
        };
        let [part, rate] = time.rate;
        let Some((most, opened_rate)) = self.opened else {
            let agreed = [(Direction::Input, &recorded), (Direction::Output, &played)]
                .into_iter()
                .filter(|(_, time)| time.is_some())
                .all(|(direction, _)| shared.rate(direction).load(Ordering::Relaxed) == rate);
            let runs = Runs {
                frames,
                rate,
                input_delay: recorded.as_ref().map(|input| {
                    // What the input brought in the cycle before is one older.
                    let before = if input.now < time.now { frames } else { 0 };
                    input.delay.saturating_add(before as i64)
                }),
                output_delay: played.as_ref().map(|time| time.delay),
            };
            let runs = (agreed && part == 1 && rate > 0).then_some(runs);
            if let Some(runs) = runs.filter(|_| self.before == runs) {
                // Set by the first two that agree.
                let _ = shared.settled.set(runs);
            }
            self.before = runs;
            return;
        };
        // A graph whose device was just changed may have no clock yet.
        if rate == 0 {
            return;
        }
        if frames > most || (part, rate) != (1, opened_rate) {
            if shared.calling.swap(false, Ordering::Relaxed)
                && let Some((_, reporter)) = &self.runs
            {
                reporter.change(StreamChange::FormatChanged);
            }
            return;
        }
        let Some((driver, _)) = &mut self.runs else {
            return;
        };
        let lost = (self.last).and_then(|last| last.lost(time, frames, rate));
        self.last = Some(End::of(time, frames, rate));
        let (now, clock) = (Instant::now(), clock());
        let started = |time: &Time| {
            let told = Duration::from_nanos(u64::try_from(time.now).unwrap_or(0));
            stamped(told, Duration::ZERO, clock, now)
        };
        let beyond = |time: &Time| time.delay.max(0) as f64;
        let rate = f64::from(rate);
        let call = Call {
            frames,
            now: started(time),
            input: (recorded.as_ref()).map(|time| shift(started(time), -beyond(time), rate)),
            output: (played.as_ref()).map(|time| shift(started(time), beyond(time), rate)),
            lost,
        };
        driver.run(
            &call,
            |channel, first, samples| {
                let read = (input.as_ref()).map_or(0, |input| input.read(channel, first, samples));
                samples[read..].fill(0.0);
            },
            |channel, first, samples| {
                if let Some(output) = &output {
                    output.write(channel, first, samples);
                }
            },
        );
    }

    /// The time of `stream` in a cycle of `frames`.
    fn time(&self, stream: *mut Stream, latency: Latency, frames: usize) -> Time {
        let mut time = Time::default();
        // SAFETY: the streams are valid as long as this is in its place, and the time has the size
        // told. It fails for a stream that is just being paused, of which it tells the last time.
        unsafe {
            (self.library.functions.pw_stream_get_time_n)(stream, &raw mut time, size_of::<Time>())
        };
        // The library tells the mean of the least and the most, which is half a quantum off as soon
        // as a program records the stream.
        time.delay = latency.delay(frames, time.rate[1]);
        time
    }
}

/// A buffer taken from a stream, which goes back into its queue as this is dropped.
struct Taken {
    library: &'static Library,
    stream: *mut Stream,
    /// Valid until it is queued.
    buffer: *mut StreamBuffer,
}

impl Taken {
    /// The next buffer of `stream`, which is one of a [`Playing`] in its place.
    fn next(library: &'static Library, stream: *mut Stream) -> Option<Taken> {
        // SAFETY: the stream is valid as long as the `Playing` is in its place.
        let buffer = unsafe { (library.functions.pw_stream_dequeue_buffer)(stream) };
        (!buffer.is_null()).then(|| Taken {
            library,
            stream,
            buffer,
        })
    }

    /// The last buffer there is, once the ones before it went back.
    fn newest(library: &'static Library, stream: *mut Stream) -> Option<Taken> {
        std::iter::from_fn(|| Taken::next(library, stream)).last()
    }

    /// The memory of each channel.
    fn planes(&self) -> &[Data] {
        // SAFETY: the buffer is valid until it is queued, and has as many planes as it says.
        unsafe {
            match (*self.buffer).buffer.as_ref() {
                Some(buffer) if !buffer.datas.is_null() => {
                    std::slice::from_raw_parts(buffer.datas, buffer.datas_count as usize)
                }
                _ => &[],
            }
        }
    }

    /// Frames the graph asks for, as far as all channels hold them.
    fn requested(&self) -> usize {
        // SAFETY: the buffer is valid until it is queued.
        let requested = unsafe { (*self.buffer).requested };
        let holds = (self.planes().iter())
            .map(
                |plane| match plane.data.is_null() || plane.chunk.is_null() {
                    true => 0,
                    false => plane.most as usize / SAMPLE,
                },
            )
            .min();
        usize::try_from(requested)
            .unwrap_or(usize::MAX)
            .min(holds.unwrap_or(0))
    }

    /// Where the samples of a channel begin, and how many there are.
    fn samples(plane: &Data) -> Option<(*const u8, usize)> {
        if plane.data.is_null() {
            return None;
        }
        // SAFETY: a plane's chunk is null or valid as long as its buffer.
        let chunk = unsafe { plane.chunk.as_ref() }?;
        let offset = chunk.offset.min(plane.most);
        let size = chunk.size.min(plane.most - offset);
        // SAFETY: the plane has `most` bytes, and the offset is within them.
        let first = unsafe { plane.data.cast::<u8>().add(offset as usize) };
        Some((first, size as usize / SAMPLE))
    }

    /// Frames of an input's buffer.
    fn recorded(&self) -> usize {
        let samples = self.planes().first().and_then(Taken::samples);
        samples.map_or(0, |(_, frames)| frames)
    }

    /// Copies what `channel` has from frame `first` on, and returns how much of `into` that is.
    fn read(&self, channel: usize, first: usize, into: &mut [f32]) -> usize {
        let Some((samples, frames)) = self.planes().get(channel).and_then(Taken::samples) else {
            return 0;
        };
        let count = frames.saturating_sub(first).min(into.len());
        if count > 0 {
            // SAFETY: the channel has `frames` samples, of which `count` follow `first`. They are
            // copied as bytes, since nothing says that they are aligned.
            unsafe {
                let from = samples.add(first * SAMPLE);
                from.copy_to_nonoverlapping(into.as_mut_ptr().cast(), count * SAMPLE);
            }
        }
        count
    }

    /// Makes an output's buffer one of `frames` silent frames, which are no more than
    /// [`Taken::requested`] tells.
    fn silence(&self, frames: usize) {
        for plane in self.planes() {
            if plane.data.is_null() || plane.chunk.is_null() {
                continue;
            }
            let size = frames * SAMPLE;
            // SAFETY: the plane holds that many frames, and its chunk is valid as long as its
            // buffer.
            unsafe {
                plane.data.cast::<u8>().write_bytes(0, size);
                (*plane.chunk).offset = 0;
                (*plane.chunk).stride = SAMPLE as i32;
                (*plane.chunk).size = size as u32;
            }
        }
        // SAFETY: the buffer is valid until it is queued.
        unsafe { (*self.buffer).size = frames as u64 };
    }

    /// Copies `samples` to `channel` from frame `first` on.
    fn write(&self, channel: usize, first: usize, samples: &[f32]) {
        let Some(plane) = self
            .planes()
            .get(channel)
            .filter(|plane| !plane.data.is_null())
        else {
            return;
        };
        let holds = plane.most as usize / SAMPLE;
        let count = holds.saturating_sub(first).min(samples.len());
        if count > 0 {
            // SAFETY: the plane holds that many samples, of which `count` follow `first`. They are
            // copied as bytes, since nothing says that the plane is aligned.
            unsafe {
                let to = plane.data.cast::<u8>().add(first * SAMPLE);
                to.copy_from_nonoverlapping(samples.as_ptr().cast(), count * SAMPLE);
            }
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        // SAFETY: the buffer was taken from this stream and goes back once.
        unsafe { (self.library.functions.pw_stream_queue_buffer)(self.stream, self.buffer) };
    }
}

/// What the call of a stream does.
#[derive(Clone, Copy)]
enum Role {
    /// The work of the whole stream.
    Works,
    /// Has the output of the pair, whose call does the work, follow it in the same cycle.
    Triggers(*mut Stream),
    /// Nothing: the output's call takes what is there by then.
    Leaves,
}

/// What the callbacks of one of the library's streams work with.
struct Side {
    shared: Arc<Shared>,
    library: &'static Library,
    direction: Direction,
    role: Role,
    hook: UnsafeCell<Hook>,
}

// SAFETY: the hook is only written by the library, where the loop is locked, which one thread at a
// time has. The stream of the role may be triggered on any thread.
unsafe impl Send for Side {}
// SAFETY: as above.
unsafe impl Sync for Side {}

/// One of the library's streams, which the [`Streams`] that has it destroys.
struct Connected {
    stream: *mut Stream,
    /// Outlives the stream, which has its address.
    _side: Arc<Side>,
}

// SAFETY: a stream belongs to no thread: any may call it while it holds the loop's lock.
unsafe impl Send for Connected {}

impl Connected {
    /// A stream for `target`, not connected yet.
    fn new(
        connection: &Connection,
        shared: &Arc<Shared>,
        target: &Target,
        asked: Asked,
        groups: &Groups,
        role: Role,
    ) -> Result<Connected, AudioError> {
        // Of numbers and of names given here, none of which holds a zero.
        let string = |text: String| CString::new(text).unwrap_or_default();
        let (name, category) = match target.direction {
            Direction::Input => (c"Recording", c"Capture"),
            Direction::Output => (c"Playback", c"Playback"),
        };
        let latency = string(format!("{}/{}", asked.frames, asked.rate));
        let rate = string(format!("1/{}", asked.rate));
        let group = string(groups.cycles.clone());
        let link_group = string(groups.link(target.direction));
        let mut properties: Vec<(&CStr, &CStr)> = vec![
            (c"media.type", c"Audio"),
            (c"media.category", category),
            (c"node.latency", &latency),
            // The streams of a pair run in the same cycles.
            (c"node.group", &group),
            // Keeps WirePlumber from moving the stream along when the default device changes. A
            // person can still move it.
            (c"node.link-group", &link_group),
        ];
        if asked.sets_rate {
            properties.push((c"node.rate", &rate));
        }
        let (serial, sink);
        match target.on {
            On::Device { serial: of, .. } => {
                serial = string(of.to_string());
                properties.extend([
                    // Also for the default device, which the application decides whether to follow.
                    // By its serial, as names may repeat.
                    (c"target.object", &*serial),
                    // WirePlumber 0.5 then refuses rather than take the default device where the
                    // target is gone. 0.4 does not know it, so a device that left is told by the
                    // registry, not by the stream.
                    (c"node.dont-fallback", c"true"),
                    (c"stream.dont-remix", c"true"),
                ]);
            }
            On::SystemSound { muted } => {
                // Called while nothing is linked to it too.
                properties.push((c"node.always-process", c"true"));
                if muted {
                    sink = string(format!("{}{}", system_sound::SINK, unique()));
                    properties.extend([
                        (c"media.class", c"Audio/Sink"),
                        (c"node.name", &*sink),
                        (c"node.description", c"plughost system sound"),
                        (c"node.virtual", c"true"),
                        // Below every other sink, so that it does not become the default one.
                        (c"priority.session", c"-1"),
                    ]);
                }
            }
        }
        let library = connection.library;
        let properties = library.properties(&properties);
        if properties.is_null() {
            return Err(last_error());
        }
        let locked = connection.lock();
        // SAFETY: the core is connected and its loop locked; the call takes the properties.
        let stream =
            unsafe { (library.functions.pw_stream_new)(locked.core(), name.as_ptr(), properties) };
        if stream.is_null() {
            return Err(last_error());
        }
        let side = Arc::new(Side {
            shared: Arc::clone(shared),
            library,
            direction: target.direction,
            role,
            hook: UnsafeCell::new(Hook::new()),
        });
        // SAFETY: the stream is valid and its loop locked. The side has the hook, and both stay
        // until the stream is destroyed.
        unsafe {
            (library.functions.pw_stream_add_listener)(
                stream,
                side.hook.get(),
                &raw const EVENTS,
                Arc::as_ptr(&side).cast_mut().cast(),
            );
        }
        Ok(Connected {
            stream,
            _side: side,
        })
    }

    /// Connects the stream, which is called from now on.
    fn connect(
        &self,
        connection: &Connection,
        target: &Target,
        flags: c_int,
    ) -> Result<(), AudioError> {
        let format = pod::offer(&target.positions);
        let mut formats = [format.as_ptr().cast::<c_void>()];
        let direction = match target.direction {
            Direction::Input => 0,
            Direction::Output => 1,
        };
        let connects = match target.on {
            On::Device { .. } => AUTOCONNECT,
            On::SystemSound { .. } => 0,
        };
        let flags = flags | connects | MAP_BUFFERS | RT_PROCESS;
        let connect = connection.library.functions.pw_stream_connect;
        let _locked = connection.lock();
        // SAFETY: the stream is valid and its loop locked, and the one format is a whole value that
        // the call copies.
        let result =
            unsafe { connect(self.stream, direction, ANY, flags, formats.as_mut_ptr(), 1) };
        match result {
            0.. => Ok(()),
            _ => Err(AudioError::System(result.saturating_neg())),
        }
    }
}

/// The code of a call that gave null.
fn last_error() -> AudioError {
    AudioError::System(io::Error::last_os_error().raw_os_error().unwrap_or(0))
}

static EVENTS: StreamEvents = StreamEvents {
    version: 0,
    destroy: None,
    state_changed: Some(state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(param_changed),
    add_buffer: None,
    remove_buffer: None,
    process: Some(process),
    drained: None,
};

/// The side that `data` is.
///
/// # Safety
///
/// `data` is the [`Side`] that a stream was given, during a callback.
unsafe fn side<'a>(data: *mut c_void) -> &'a Side {
    // SAFETY: by this function's contract; the side outlives the stream.
    unsafe { &*data.cast::<Side>() }
}

/// # Safety
///
/// `data` must satisfy [`side`] for the duration of this callback.
unsafe extern "C" fn state_changed(
    data: *mut c_void,
    _before: c_int,
    state: c_int,
    _error: *const c_char,
) {
    // Unconnected is a stream whose node was taken away.
    if matches!(state, STATE_ERROR | STATE_UNCONNECTED) {
        // SAFETY: the library gives the data it was given.
        let side = unsafe { side(data) };
        // Where the device left or the connection was lost, that was told before.
        side.shared.end(StreamChange::Stopped);
    }
}

/// # Safety
///
/// `data` must satisfy [`side`]. A non-null format or latency `value` must be a readable SPA pod
/// for the duration of this callback.
unsafe extern "C" fn param_changed(data: *mut c_void, id: u32, value: *const c_void) {
    if !matches!(id, PARAM_FORMAT | PARAM_LATENCY) || value.is_null() {
        return;
    }
    // SAFETY: the library gives the data it was given and a value that is valid during the call.
    let (side, value) = unsafe { (side(data), pod::bytes(value)) };
    if id == PARAM_FORMAT {
        let rate = value.and_then(pod::rate).unwrap_or(0);
        (side.shared.rate(side.direction)).store(rate, Ordering::Relaxed);
    } else if let Some((direction, latency)) = value.and_then(pod::latency)
        && direction == side.direction
    {
        side.shared.latency(direction).set(latency);
    }
}

/// A stream's call in each cycle, on the graph's thread.
///
/// # Safety
///
/// `data` must satisfy [`side`]. The stream and any output it triggers must stay live
/// for the duration of this cycle.
unsafe extern "C" fn process(data: *mut c_void) {
    // SAFETY: the library gives the data it was given.
    let side = unsafe { side(data) };
    match side.role {
        Role::Works => side.shared.cycle(),
        Role::Triggers(output) => {
            // SAFETY: the output is destroyed only after the input, whose call this is.
            unsafe { (side.library.functions.pw_stream_trigger_process)(output) };
        }
        Role::Leaves => {}
    }
}

/// The streams of the library, open and maybe started. Dropping them closes the devices.
struct Streams {
    input: Option<Connected>,
    output: Option<Connected>,
    /// Whether what other programs play is the input, and whether they are muted.
    sound: Option<bool>,
    shared: Arc<Shared>,
    /// Dropped after the streams were destroyed.
    connection: Connection,
}

impl Drop for Streams {
    fn drop(&mut self) {
        // From here on a call touches neither stream.
        self.shared.take();
        // Before the sink they play on goes.
        self.connection.let_go();
        let _locked = self.connection.lock();
        // The input first, after which nothing triggers the output any more.
        for side in [&self.input, &self.output].into_iter().flatten() {
            // SAFETY: the stream is valid and destroyed once, with its loop locked, which waits for
            // a call of it that is under way.
            unsafe { (self.connection.library.functions.pw_stream_destroy)(side.stream) };
        }
    }
}

impl Opened for Streams {
    fn start(
        self: Box<Self>,
        driver: Box<Driver>,
    ) -> Result<Box<dyn Running>, (AudioError, Box<Driver>)> {
        self.shared.start(driver)?;
        self.take_programs();
        Ok(self)
    }
}

impl Running for Streams {
    fn stop(self: Box<Self>) -> Box<Driver> {
        let driver = self.shared.take();
        drop(self);
        driver.expect("a stream keeps its driver until it stops")
    }
}

impl Streams {
    /// Takes the sound of other programs, where that is the input.
    fn take_programs(&self) {
        let node = |side: &Connected| {
            let _locked = self.connection.lock();
            // SAFETY: the stream is valid and its loop locked.
            unsafe { (self.connection.library.functions.pw_stream_get_node_id)(side.stream) }
        };
        // Without a client the connection was lost.
        if let (Some(muted), Some(input), Some(client)) =
            (self.sound, &self.input, self.connection.client())
        {
            self.connection.take(Programs::new(Taker {
                client,
                input: node(input),
                output: self.output.as_ref().map(node),
                muted,
            }));
        }
    }

    /// Waits until the graph calls the streams evenly. `nodes` are those of the devices they are on.
    fn settle(&self, nodes: &[u32]) -> Result<Runs, AudioError> {
        let limit = Instant::now() + SETTLES;
        loop {
            if !self.shared.is_calling() {
                return Err(self.connection.read(|graph| {
                    if nodes.iter().any(|node| graph.node(*node).is_none()) {
                        AudioError::Disconnected
                    } else {
                        AudioError::System(graph.error.unwrap_or(Errno::IO.raw_os_error()))
                    }
                }));
            }
            if let Some(runs) = self.shared.settled.get() {
                return Ok(*runs);
            }
            if Instant::now() > limit {
                return Err(AudioError::System(Errno::TIMEDOUT.raw_os_error()));
            }
            std::thread::park_timeout(CHECK);
        }
    }
}

/// Tells `shared` of what the graph says of the devices in `targets`, the output's first.
fn look(shared: &Shared, targets: &mut [Target], graph: &Graph) {
    for target in targets {
        let direction = target.direction;
        let gone = (target.node()).is_some_and(|node| graph.node(node).is_none());
        if graph.lost || gone {
            shared.end(StreamChange::Disconnected(direction));
        }
        if let On::Device {
            default: Some(before),
            ..
        } = &mut target.on
            && let Some(now) = graph.default(direction)
            && now != before
        {
            now.clone_into(before);
            (shared.changes()).tell(StreamChange::DefaultChanged(direction));
        }
    }
}

/// A name that no other program has. The number of the process alone is not one, as containers
/// count theirs apart.
fn unique() -> String {
    format!(
        "plughost-{:016x}",
        RandomState::new().hash_one(std::process::id())
    )
}

/// The groups that the streams of a pair are in.
struct Groups {
    /// Has them run in the same cycles.
    cycles: String,
    /// Whether the input's device may wait for the output of the same cycle ([`Graph::feeds`]).
    apart: bool,
}

impl Groups {
    /// The link group of the stream of `direction`.
    ///
    /// One link group says that what goes into one of its nodes comes out of the others in the same
    /// cycle, which session managers and [`Graph::feeds`] of other programs go by. It is right for
    /// a pair whose input triggers the output. Where the output's device feeds the input's, that
    /// would close a circle, and WirePlumber does not link such a pair to its devices.
    fn link(&self, direction: Direction) -> String {
        match (self.apart, direction) {
            (false, _) => self.cycles.clone(),
            (true, Direction::Input) => format!("{}-Recording", self.cycles),
            (true, Direction::Output) => format!("{}-Playback", self.cycles),
        }
    }
}

/// Opens the devices of `request` on `connection`. The streams run and play silence from here on, as
/// only a running graph says what it runs at.
pub(in crate::audio::linux) fn open(
    connection: Connection,
    request: &StreamRequest,
) -> Result<OpenStream, AudioError> {
    let (output, input, apart, settings) = connection.read(|graph| {
        let find = |choice: &Option<DeviceChoice>, direction| {
            (choice.as_ref())
                .map(|choice| Target::find(graph, choice, direction))
                .transpose()
        };
        let output = find(&request.output, Direction::Output)?;
        let input = find(&request.input, Direction::Input)?;
        let node = |target: &Option<Target>| target.as_ref().and_then(Target::node);
        let apart = match (node(&output), node(&input)) {
            (Some(output), Some(input)) => graph.feeds(output, input),
            // Programs that the output feeds are left out.
            _ => false,
        };
        Ok((output, input, apart, graph.settings))
    })?;
    let asked = Asked::new(request, &settings);
    let groups = Groups {
        cycles: unique(),
        apart,
    };
    let sound = match input.as_ref().map(|input| &input.on) {
        Some(On::SystemSound { muted }) => Some(*muted),
        _ => None,
    };
    let mut streams = Streams {
        input: None,
        output: None,
        sound,
        shared: Arc::new(Shared::new()),
        connection,
    };
    let new = |streams: &Streams, target: &Option<Target>, role| {
        (target.as_ref())
            .map(|target| {
                let Streams {
                    connection, shared, ..
                } = streams;
                Connected::new(connection, shared, target, asked, &groups, role)
            })
            .transpose()
    };
    streams.output = new(&streams, &output, Role::Works)?;
    // An output that waits for an input whose device waits for that output would wait for ever. The
    // server cannot tell, as it does not know that the one triggers the other.
    let role = match &streams.output {
        None => Role::Works,
        Some(_) if apart => Role::Leaves,
        Some(output) => Role::Triggers(output.stream),
    };
    streams.input = new(&streams, &input, role)?;
    *streams.shared.playing() = Some(Playing {
        library: streams.connection.library,
        input: streams.input.as_ref().map(|input| input.stream),
        output: streams.output.as_ref().map(|output| output.stream),
        opened: None,
        before: None,
        runs: None,
        last: None,
    });
    let pair = streams.output.is_some() && streams.input.is_some();
    // The output first, which the input's calls may trigger.
    if let (Some(stream), Some(target)) = (&streams.output, &output) {
        let flags = if pair && !apart { TRIGGER } else { 0 };
        stream.connect(&streams.connection, target, flags)?;
    }
    if let (Some(stream), Some(target)) = (&streams.input, &input) {
        // The input's buffer goes back after its own call, in the output's. Without the flag the
        // library waits for it, and calls every other cycle.
        let flags = if pair { ASYNC } else { 0 };
        stream.connect(&streams.connection, target, flags)?;
    }

    let channels = |target: &Option<Target>| target.as_ref().map(|target| target.positions.len());
    let (inputs, outputs) = (channels(&input), channels(&output));
    let mut targets: Vec<_> = [output, input].into_iter().flatten().collect();
    let nodes: Vec<_> = targets.iter().filter_map(Target::node).collect();
    let shared = Arc::clone(&streams.shared);
    // Looks at once too, so that nothing is missed since the devices were found.
    (streams.connection).watch(Box::new(move |graph| look(&shared, &mut targets, graph)));

    let runs = streams.settle(&nodes)?;
    let most = asked.most(&settings, runs.rate, runs.frames);
    let direction = |channels: Option<usize>, delay: Option<i64>| {
        let latency = usize::try_from(delay.unwrap_or(0)).unwrap_or(0);
        channels.map(|channels| ChannelFormat::new(channels, latency))
    };
    let format = StreamFormat::new(
        f64::from(runs.rate),
        BufferFrames::UpTo(most),
        direction(inputs, runs.input_delay),
        direction(outputs, runs.output_delay),
    )?;
    if let Some(playing) = &mut *streams.shared.playing() {
        playing.opened = Some((most, runs.rate));
    }
    Ok(OpenStream::new(format, Box::new(streams)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_has_at_most_the_frames_the_graph_makes_of_those_asked_for() {
        let settings = Settings::default();
        for (frames, rate, runs_at, now, most) in [
            (256, 48_000, 48_000, 256, 256),
            // Another program asks for less now.
            (1024, 48_000, 48_000, 64, 1024),
            // A person set the graph to more.
            (256, 48_000, 48_000, 2048, 2048),
            (480, 48_000, 48_000, 256, 256),
            (1, 48_000, 48_000, 32, 32),
            (65_536, 48_000, 48_000, 2048, 2048),
            // At another rate than asked for, and with the limits, which are of 48 kHz.
            (256, 48_000, 96_000, 512, 512),
            (256, 96_000, 48_000, 128, 128),
            (65_536, 96_000, 96_000, 4096, 4096),
        ] {
            let asked = Asked {
                frames,
                rate,
                sets_rate: false,
            };
            let found = asked.most(&settings, runs_at, now);
            assert_eq!(found, most, "{frames} at {rate}, which runs at {runs_at}");
        }
        // Limits that a person set the wrong way round.
        let limits = Settings {
            least_quantum: 4096,
            most_quantum: 512,
            ..settings
        };
        let asked = Asked::new(&StreamRequest::output(DeviceChoice::Default), &limits);
        assert_eq!(asked.most(&limits, 48_000, 256), 512);
    }

    #[test]
    fn what_was_lost_is_told_by_the_position_or_by_the_time_where_the_device_changed() {
        const END: u64 = 48_000;
        for (what, ticks, milliseconds, lost) in [
            ("the next call", END, 0, None),
            ("the next call, late", END, 8, None),
            ("lost cycles", END + 1920, 40, Some(1920)),
            ("lost cycles, a little late", END + 1920, 43, Some(1920)),
            ("another device, behind", 256, 3, None),
            ("another device, ahead", 100 * END, 3, None),
            ("another device, behind and later", 256, 40, Some(1920)),
            ("another device, ahead and later", 100 * END, 40, Some(1920)),
        ] {
            let end = End {
                ticks: END,
                time: 1_000_000_000,
            };
            let mut time = Time::default();
            time.ticks = ticks;
            time.now = end.time + milliseconds * 1_000_000;
            assert_eq!(end.lost(&time, 256, 48_000), lost, "{what}");
        }
    }
}
