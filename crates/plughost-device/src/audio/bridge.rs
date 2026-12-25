//! Brings the input of one device into the calls of another, whose clock runs a little faster or
//! slower. The input device feeds a queue; the output's calls take from it through a resampler,
//! whose ratio follows how the two clocks really run.

use std::f64::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use rubato::audioadapter_buffers::direct::SequentialSlice;
use rubato::{
    Adjustable, Async, FixedAsync, Resampler, Resizable, SincInterpolationParameters,
    WindowFunction,
};

use super::block::shift;
use super::clock::{Clock, seconds_between};
use super::driver::Call;
use super::format::{ChannelFormat, StreamFormat};
use crate::AudioError;
use crate::queue::{Reader, Ring, Writer};

/// Taps of the resampler: they pass a 48 kHz input up to about 22 kHz and delay it 1.3 ms.
const TAPS: usize = 128;
/// What a late call of either device may use up, in seconds: several times the lateness of audio
/// threads on a machine that keeps up.
const MARGIN: f64 = 0.002;
/// How fast the ratio follows the clocks, in hertz: slow enough that its changes are no audible
/// change of pitch, and fast enough that clocks 200 ppm apart, twice what two crystals reach,
/// move the queue by a dozen frames until it has caught up.
const BANDWIDTH: f64 = 0.05;
/// The most the ratio leaves the nominal one, well past any two working devices.
const MAX_CORRECTION: f64 = 0.005;
/// Input calls the queue remembers the times of.
const MARKS: usize = 256;

/// Where the input was after one of its calls.
#[derive(Clone, Copy)]
struct Mark {
    /// Frames fed since the start.
    fed: u64,
    /// The even time of the call.
    start: Instant,
    /// When the frame after these comes in, by the device's clock.
    next: Option<Instant>,
    /// Audio was lost before the call.
    lost: bool,
}

/// The queued samples, each channel's in a ring of its own.
struct Queue {
    samples: Box<[AtomicU32]>,
    /// Frames of each channel's ring, a power of two.
    capacity: usize,
    /// Frames the output's side is done with.
    taken: AtomicU64,
}

impl Queue {
    /// The place of a channel's frame, counted since the start.
    fn sample(&self, channel: usize, frame: u64) -> &AtomicU32 {
        let frame = (frame % self.capacity as u64) as usize;
        &self.samples[channel * self.capacity + frame]
    }
}

/// The input device's side, which its calls feed.
pub struct Feeder {
    queue: Arc<Queue>,
    marks: Writer<Mark>,
    clock: Clock,
    sample_rate: f64,
    fed: u64,
    /// Audio was lost that no mark has told of yet.
    lost: bool,
    /// One channel of a call.
    channel: Vec<f32>,
    channels: usize,
}

/// The output device's side, which gives its calls their input.
pub struct Follower {
    queue: Arc<Queue>,
    marks: Reader<Mark>,
    /// The last mark.
    mark: Option<Mark>,
    clock: Clock,
    /// Frames per second of the input, and input frames per output frame when both run at their
    /// nominal rate.
    sample_rate: f64,
    nominal: f64,
    /// Input frames between the input's even line and the place the output is at.
    target: f64,
    resampler: Async<f32>,
    /// The place in the input, in frames since its start, that the next output frame is of; `None`
    /// while there is not enough input to begin.
    at: Option<f64>,
    /// Input frames given to the resampler.
    taken: u64,
    /// Input frames per output frame at the end of the last call, and what its part that follows
    /// lasting drift adds to the nominal one, relative to it.
    step: f64,
    drift: f64,
    max_frames: usize,
    input: Vec<f32>,
    /// Frames of each channel in `input`.
    room: usize,
    output: Vec<f32>,
    channels: usize,
}

/// Joins the input of a device at `input` to the calls of one at `output`: the two sides, and the
/// input as the calls get it.
///
/// # Errors
///
/// [`AudioError::Format`] when `input` has no input, or a rate too far from the output's.
pub fn bridge(
    input: &StreamFormat,
    output: &StreamFormat,
) -> Result<(Feeder, Follower, ChannelFormat), AudioError> {
    let ChannelFormat {
        channels, latency, ..
    } = input.input.ok_or(AudioError::Format)?;
    let nominal = input.sample_rate / output.sample_rate;
    let (fed, max_frames) = (input.frames.max(), output.frames.max());
    let resampler = Async::new_sinc(
        1.0 / nominal,
        // Past the correction by more than rounding.
        1.0 + 2.0 * MAX_CORRECTION,
        &SincInterpolationParameters::new(TAPS, WindowFunction::BlackmanHarris2),
        max_frames,
        channels,
        FixedAsync::Output,
    )
    .map_err(|_| AudioError::Format)?;
    // A call takes the input up to half the taps past the place it ends at, and the parts of a frame
    // on both ends. The input has come in up to its even line, less one call of it that is still to
    // be made and the time either is late.
    let length = max_frames as f64 * nominal * (1.0 + MAX_CORRECTION);
    let taken = length.ceil() + (TAPS / 2) as f64 + 2.0;
    let ahead = taken + (MARGIN * input.sample_rate).ceil();
    let target = fed as f64 + ahead;
    // Twice what is in use, so that a pause of the output does not lose input at once.
    let capacity = (2 * (target as usize + fed)).next_power_of_two();
    let room = resampler.input_frames_max();
    let queue = Arc::new(Queue {
        samples: (0..channels * capacity)
            .map(|_| AtomicU32::new(0))
            .collect(),
        capacity,
        taken: AtomicU64::new(0),
    });
    let (ring, marks) = Ring::new(MARKS);
    let writer = ring.writer().ok_or(AudioError::Busy)?;
    let feeder = Feeder {
        queue: Arc::clone(&queue),
        marks: writer,
        clock: Clock::new(input.sample_rate),
        sample_rate: input.sample_rate,
        fed: 0,
        lost: false,
        channel: vec![0.0; fed],
        channels,
    };
    let follower = Follower {
        queue,
        marks,
        mark: None,
        clock: Clock::new(output.sample_rate),
        sample_rate: input.sample_rate,
        nominal,
        target,
        resampler,
        at: None,
        taken: 0,
        step: nominal,
        drift: 0.0,
        max_frames,
        input: vec![0.0; channels * room],
        room,
        output: vec![0.0; channels * max_frames],
        channels,
    };
    // The even line passes the end of a call's input as the call is made, so the part of the
    // target that is that input is in the device's latency already.
    let latency = ((latency as f64 + ahead) / nominal).round() as usize;
    Ok((feeder, follower, ChannelFormat::new(channels, latency)))
}

impl Feeder {
    /// Queues the input of `call`. `read` is as [`Driver::run`](super::driver::Driver::run)'s.
    pub fn feed(&mut self, call: &Call, mut read: impl FnMut(usize, usize, &mut [f32])) {
        if call.lost.is_some() {
            self.lost = true;
            self.clock.restart();
        }
        let start = self.clock.start(call.now, call.input, call.frames);
        let held = self.fed - self.queue.taken.load(Ordering::Acquire);
        if held as usize + call.frames > self.queue.capacity {
            // The output stands still.
            self.lost = true;
            return;
        }
        for channel in 0..self.channels {
            let mut first = 0;
            while first < call.frames {
                let frames = (call.frames - first).min(self.channel.len());
                let samples = &mut self.channel[..frames];
                read(channel, first, samples);
                for (frame, sample) in (self.fed + first as u64..).zip(samples) {
                    let place = self.queue.sample(channel, frame);
                    place.store(sample.to_bits(), Ordering::Relaxed);
                }
                first += frames;
            }
        }
        // Hands the samples over too: the queue publishes a mark after what was stored before it.
        let fed = self.fed + call.frames as u64;
        let told = self.marks.push(Mark {
            fed,
            start,
            next: (call.input).map(|input| shift(input, call.frames as f64, self.sample_rate)),
            lost: self.lost,
        });
        if told {
            self.fed = fed;
        }
        self.lost = !told;
    }
}

impl Follower {
    /// Prepares the input of `call`, an output's, for [`Follower::read`], and returns the call
    /// with it: when it came in, and what was lost of it. The input is silent until there is
    /// enough of it to go on without a gap.
    pub fn follow(&mut self, call: &Call) -> Call {
        let mut lost = call.lost.is_some();
        if lost {
            self.clock.restart();
        }
        let start = self.clock.start(call.now, call.output, call.frames);
        while let Some(mark) = self.marks.pop() {
            lost |= mark.lost;
            self.mark = Some(mark);
        }
        let begun = self.at.is_some();
        if lost {
            self.at = None;
        }
        let input = self.mark.and_then(|mark| self.convert(call, start, &mark));
        if input.is_none() {
            self.at = None;
            self.output.fill(0.0);
        }
        // What was not begun has nothing to lose.
        let broken = begun && (lost || input.is_none());
        Call {
            input: input.flatten(),
            lost: call.lost.or(broken.then_some(0)),
            ..*call
        }
    }

    /// The input frames of a channel from the call's frame `first` on.
    pub fn read(&self, channel: usize, first: usize, samples: &mut [f32]) {
        let ready = (channel < self.channels)
            .then(|| &self.output[channel * self.max_frames..][..self.max_frames])
            .and_then(|channel| channel.get(first..))
            .unwrap_or(&[]);
        let count = ready.len().min(samples.len());
        samples[..count].copy_from_slice(&ready[..count]);
        samples[count..].fill(0.0);
    }

    /// Resamples a call's input into `output` and returns when its first frame came in, if the
    /// device tells; `None` when the input for it is not there.
    fn convert(&mut self, call: &Call, start: Instant, mark: &Mark) -> Option<Option<Instant>> {
        if call.frames == 0 || call.frames > self.max_frames {
            return None;
        }
        // Where the input would be now if it came in frame by frame.
        let line = mark.fed as f64 + seconds_between(mark.start, start) * self.sample_rate;
        let at = match self.at {
            // Later than the queue is made for, as after one of the clocks jumped.
            Some(at) if line - at > 2.0 * self.target => return None,
            Some(at) => at,
            None => self.begin(line - self.target, call.frames, mark.fed)?,
        };
        let error = line - at - self.target;
        // A loop of the second order, critically damped: the drift takes what lasts.
        let speed = TAU * BANDWIDTH;
        let seconds = call.frames as f64 * self.nominal / self.sample_rate;
        self.drift = (self.drift + speed * speed * seconds * error / self.sample_rate)
            .clamp(-MAX_CORRECTION, MAX_CORRECTION);
        let correction = (self.drift + 2.0 * speed * error / self.sample_rate)
            .clamp(-MAX_CORRECTION, MAX_CORRECTION);
        let step = self.nominal * (1.0 + correction);
        self.resampler.set_chunk_size(call.frames).ok()?;
        self.resampler.set_resample_ratio(1.0 / step, true).ok()?;

        let frames = self.resampler.input_frames_next();
        if self.taken + frames as u64 > mark.fed || frames > self.room {
            return None;
        }
        for (channel, samples) in self.input.chunks_exact_mut(self.room).enumerate() {
            for (frame, sample) in (self.taken..).zip(&mut samples[..frames]) {
                let place = self.queue.sample(channel, frame);
                *sample = f32::from_bits(place.load(Ordering::Relaxed));
            }
        }
        self.taken += frames as u64;
        self.queue.taken.store(self.taken, Ordering::Release);
        let input = SequentialSlice::new(&self.input[..], self.channels, self.room).ok()?;
        let mut output =
            SequentialSlice::new_mut(&mut self.output[..], self.channels, self.max_frames).ok()?;
        self.resampler
            .process_into_buffer(&input, &mut output, None)
            .ok()?;
        // The resampler goes from the last step to this one evenly, the first frame a part on.
        let length = call.frames as f64;
        self.at = Some(at + length * (self.step + step) / 2.0 + (step - self.step) / 2.0);
        self.step = step;
        Some((mark.next).map(|next| shift(next, at - mark.fed as f64, self.sample_rate)))
    }

    /// Begins a whole number of input frames from the start, within a frame of `at`, with a call of
    /// `frames`, once the input `fed` has what the call takes. Returns where it begins.
    fn begin(&mut self, at: f64, frames: usize, fed: u64) -> Option<f64> {
        let step = self.nominal * (1.0 + self.drift);
        // The resampler's first output is of the place one step past half its taps before the
        // first input it gets.
        let before = (at - step).ceil();
        let first = before + (TAPS / 2) as f64;
        if first < self.taken as f64 {
            return None;
        }
        let first = first as u64;
        let takes = frames as f64 * self.nominal * (1.0 + MAX_CORRECTION);
        if first + takes.ceil() as u64 + 2 > fed {
            // Makes room for the input that is to come, which a full queue would keep out.
            self.taken = self.taken.max(first.min(fed));
            self.queue.taken.store(self.taken, Ordering::Release);
            return None;
        }
        self.taken = first;
        self.resampler.reset();
        self.resampler.set_resample_ratio(1.0 / step, false).ok()?;
        self.step = step;
        Some(before + step)
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;
    use std::time::Duration;

    use super::*;
    use crate::audio::BufferFrames;

    /// Seconds a call may come late.
    const JITTER: f64 = 0.001;

    /// A device whose calls come by a clock of its own.
    struct Device {
        rate: f64,
        /// How fast its clock runs, in parts per million.
        ppm: f64,
        /// Frames of a call.
        frames: usize,
        calls: u64,
        noise: u32,
    }

    impl Device {
        fn new(rate: f64, ppm: f64, frames: usize) -> Device {
            Device {
                rate,
                ppm,
                frames,
                calls: 0,
                noise: 1,
            }
        }

        fn format(&self, input: bool) -> StreamFormat {
            let direction = |on: bool| on.then(|| ChannelFormat::new(2, self.frames));
            let frames = BufferFrames::Fixed(self.frames);
            StreamFormat::new(self.rate, frames, direction(input), direction(!input)).unwrap()
        }

        /// Seconds a call's frames take.
        fn length(&self) -> f64 {
            self.frames as f64 / (self.rate * (1.0 + self.ppm / 1e6))
        }

        /// When the next call is due, in seconds since the test's start.
        fn due(&self) -> f64 {
            1.0 + self.calls as f64 * self.length()
        }

        /// Makes the next call, which has the input before it and the output after it.
        fn call(&mut self, base: Instant) -> Call {
            let at = |seconds: f64| base + Duration::from_secs_f64(seconds);
            let (due, length) = (self.due(), self.length());
            self.noise = (self.noise.wrapping_mul(1_664_525)).wrapping_add(1_013_904_223);
            self.calls += 1;
            Call {
                frames: self.frames,
                now: at(due + JITTER * f64::from(self.noise) / f64::from(u32::MAX)),
                input: Some(at(due - length)),
                output: Some(at(due + length)),
                lost: None,
            }
        }
    }

    /// What reaches the input's connector at `seconds`.
    fn sound(seconds: f64) -> f32 {
        ((TAU * 1000.0 * seconds).sin() * 0.5) as f32
    }

    /// An output call as its callback gets it, times in seconds since the test's start.
    struct Heard {
        due: f64,
        input: Option<f64>,
        lost: Option<u64>,
        channels: [Vec<f32>; 2],
    }

    /// Runs both devices until `end`, the input not during `pause`, and returns the input as the
    /// output's calls get it, with its format.
    fn run(
        mut input: Device,
        mut output: Device,
        end: f64,
        pause: Range<f64>,
    ) -> (ChannelFormat, Vec<Heard>) {
        let base = Instant::now();
        let (mut feeder, mut follower, format) =
            bridge(&input.format(true), &output.format(false)).unwrap();
        let mut heard = Vec::new();
        while input.due().min(output.due()) < end {
            if input.due() <= output.due() {
                let (due, length) = (input.due(), input.length());
                let call = input.call(base);
                if pause.contains(&due) {
                    continue;
                }
                let frame = length / input.frames as f64;
                feeder.feed(&call, |channel, first, samples| {
                    for (at, sample) in (first..).zip(samples) {
                        let sound = sound(due - length + at as f64 * frame);
                        *sample = if channel == 0 { sound } else { -sound };
                    }
                });
            } else {
                let due = output.due();
                let call = follower.follow(&output.call(base));
                let channels = [0, 1].map(|channel| {
                    let mut samples = vec![1.0; output.frames];
                    follower.read(channel, 0, &mut samples);
                    samples
                });
                let input = call.input.map(|at| at.duration_since(base).as_secs_f64());
                heard.push(Heard {
                    due,
                    input,
                    lost: call.lost,
                    channels,
                });
            }
        }
        (format, heard)
    }

    /// Runs an input at `from` against an output at `to` with clocks `ppm` apart, and calls of `fed`
    /// and `played` frames, and checks the input's sound against the times told of it.
    fn drift(from: f64, to: f64, ppm: f64, fed: usize, played: usize) {
        let input = Device::new(from, ppm / 2.0, fed);
        let output = Device::new(to, -ppm / 2.0, played);
        let (format, heard) = run(input, output, 9.0, 0.0..0.0);
        let silent = heard.iter().take_while(|heard| heard.input.is_none());
        let silent = silent.count();
        assert!(heard[silent].due < 1.2, "began late");
        let mut most = 0.0f64;
        let mut last = 0.0;
        for (call, heard) in heard.iter().enumerate().skip(silent) {
            let arrived = (heard.input).unwrap_or_else(|| panic!("a gap at call {call}"));
            assert_eq!(heard.lost, None, "call {call}");
            last = ((heard.due - arrived) * to - format.latency as f64).abs();
            most = most.max(last);
            // The first calls have the resampler's start, before which there is no input.
            if call < silent + 1 + TAPS / played {
                continue;
            }
            for (frame, sample) in heard.channels[0].iter().enumerate() {
                // A tenth of a frame off the time told is this much of the sound.
                let off = (sample - sound(arrived + frame as f64 / to)).abs();
                assert!(off < 0.01, "call {call}, frame {frame}: {off} off");
                assert_eq!(heard.channels[1][frame], -sample);
            }
        }
        assert!(most < fed.max(played) as f64, "{most} frames off");
        // The ratio takes over the difference of the clocks, and the latency returns to the one told.
        assert!(
            last < most / 1.5,
            "{last} frames off at the end, {most} at most"
        );
    }

    #[test]
    fn the_input_of_a_device_with_another_clock_comes_whole_at_the_latency_told() {
        std::thread::scope(|threads| {
            threads.spawn(|| drift(48_000.0, 48_000.0, 200.0, 256, 256));
            threads.spawn(|| drift(48_000.0, 48_000.0, -200.0, 512, 64));
            threads.spawn(|| drift(48_000.0, 48_000.0, 200.0, 64, 480));
            threads.spawn(|| drift(44_100.0, 48_000.0, -200.0, 441, 256));
            threads.spawn(|| drift(96_000.0, 44_100.0, 200.0, 128, 512));
        });
    }

    #[test]
    fn an_input_that_pauses_is_silent_is_told_of_once_and_comes_back() {
        for pause in [3.0..3.05, 3.0..6.0] {
            let input = Device::new(48_000.0, 0.0, 256);
            let output = Device::new(48_000.0, 0.0, 128);
            let (format, heard) = run(input, output, 8.0, pause.clone());
            let losses = heard.iter().filter(|heard| heard.lost.is_some());
            assert_eq!(losses.count(), 1, "{pause:?}");
            let silent = |heard: &Heard| {
                heard.input.is_none() && heard.channels[0].iter().all(|sample| *sample == 0.0)
            };
            let during = |heard: &&Heard| (pause.start + 0.03..pause.end).contains(&heard.due);
            assert!(heard.iter().filter(during).all(silent), "{pause:?}");
            let back = heard
                .iter()
                .find(|heard| heard.due > pause.end && heard.input.is_some());
            assert!(back.unwrap().due < pause.end + 0.05, "{pause:?}");
            let last = heard.last().unwrap();
            let off = (last.due - last.input.unwrap()) * 48_000.0 - format.latency as f64;
            assert!(off.abs() < 256.0, "{pause:?}: {off} frames off");
        }
    }
}
