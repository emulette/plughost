//! A PCM opened and set up: what it runs at, a period of its samples, and where it is.

use std::ffi::CString;
use std::time::{Duration, Instant};

use alsa::pcm::{Access, Format, Frames, HwParams, PCM, State, TstampType};
use alsa::poll::{Descriptors, Flags, poll, pollfd};
use alsa::{Error, ValueOr};
use rustix::io::Errno;
use rustix::time::{ClockId, clock_gettime};

use super::worker::Shared;
use super::{EINVAL, ENODEV, code, is_hw, refused};
use crate::AudioError;
use crate::audio::block::shift;
use crate::audio::format::{MAX_CHANNELS, MAX_FRAMES};
use crate::audio::sample::SampleFormat;
use crate::audio::{BufferFrames, ChannelFormat, Direction, StreamChange, StreamFormat};

const EAGAIN: i32 = Errno::AGAIN.raw_os_error();
const EINTR: i32 = Errno::INTR.raw_os_error();
const EPIPE: i32 = Errno::PIPE.raw_os_error();
const ESTRPIPE: i32 = Errno::STRPIPE.raw_os_error();

/// The rate of a stream that asks for none, as a PCM has none of its own.
const RATE: u32 = 48_000;
/// The periods in a second of a stream that asks for no number of frames: 10 ms each.
const PERIODS: u32 = 100;
/// The most periods in a second that are asked of a PCM. A driver takes any period its hardware
/// could count, down to a frame, which no thread keeps up with. PipeWire's plug-in takes at least 64
/// frames at 48 kHz at a time, the two periods of an output, but says that it has shorter buffers.
const MOST_PERIODS: u32 = RATE / 32;
/// The channels taken of a plug-in, which claims to have any number of them.
const CHANNELS: u32 = 2;
/// The periods an output keeps queued: one that plays, and one for while the system holds the
/// thread up, which now and then takes longer than a period.
const QUEUED: usize = 2;
/// The periods an input's buffer is near to. What waits in it during a hold-up costs no latency.
const RECORDED: usize = 4;
/// How long a device may leave its thread waiting, in milliseconds, before the thread looks whether
/// it is still there: many periods, and short enough to tell people of a device that left.
const CHECK: i32 = 500;
/// How old a time told by a device may be: more than the latency and buffer of any that works.
const OLDEST: Duration = Duration::from_secs(1);

/// The formats taken, the best first.
const FORMATS: [(Format, SampleFormat); 5] = [
    (Format::FloatLE, SampleFormat::F32),
    (Format::S32LE, SampleFormat::I32),
    (Format::S243LE, SampleFormat::I24),
    (Format::S24LE, SampleFormat::I24In32),
    (Format::S16LE, SampleFormat::I16),
];

/// Why a PCM does not go on.
#[derive(Clone, Copy)]
pub(super) enum Fault {
    /// It ran dry or full, and goes on once it is started anew.
    Lost,
    /// The system slept.
    Suspended,
    /// It takes more at a time than it can have queued.
    Short,
    /// It is gone, or refuses with this `errno`.
    Failed(i32),
}

impl From<Error> for Fault {
    fn from(error: Error) -> Fault {
        match code(&error) {
            // A transfer that finds no room, though there was some, took part of a period.
            EPIPE | EAGAIN => Fault::Lost,
            ESTRPIPE => Fault::Suspended,
            code => Fault::Failed(code),
        }
    }
}

impl Fault {
    pub(super) fn code(self) -> i32 {
        match self {
            Fault::Lost | Fault::Short => EPIPE,
            Fault::Suspended => ESTRPIPE,
            Fault::Failed(code) => code,
        }
    }
}

/// Where a running PCM is.
pub(super) struct Look {
    /// When it was looked at.
    pub now: Instant,
    /// The time the rest is of, by the device's clock.
    at: Instant,
    /// Frames in the buffer: those still to be played, or those ready to be read.
    pub waiting: usize,
    /// Frames between the application and the device's connector.
    pub delay: usize,
}

impl Look {
    /// When a frame written now plays, at `sample_rate`.
    pub(super) fn plays(&self, sample_rate: u32) -> Instant {
        shift(self.at, self.delay as f64, f64::from(sample_rate))
    }

    /// When the input frame came in that is `read` after the first that waited; `None` when that is
    /// too long ago to be true.
    pub(super) fn arrived(&self, read: usize, sample_rate: u32) -> Option<Instant> {
        let after = read as f64 - self.delay as f64;
        let arrived = shift(self.at, after, f64::from(sample_rate));
        (self.now.saturating_duration_since(arrived) <= OLDEST).then_some(arrived)
    }
}

/// The time on the clock that a PCM's stamps are of.
fn clock() -> Duration {
    Duration::try_from(clock_gettime(ClockId::Monotonic)).unwrap_or_default()
}

/// The moment of a stamp `told`, when the clock it is of is at `clock` and it is `now`; `now` for a
/// stamp that cannot be one of a device that has run since it was `readied`.
fn stamped(told: Duration, readied: Duration, clock: Duration, now: Instant) -> Instant {
    (clock.checked_sub(told))
        .filter(|ago| told >= readied && *ago <= OLDEST)
        .and_then(|ago| now.checked_sub(ago))
        .unwrap_or(now)
}

/// What a PCM has, as far as it is the same for every number of frames.
pub(super) struct Has {
    interleaved: bool,
    format: SampleFormat,
    pub sample_rate: u32,
    pub channels: u32,
}

/// What it means that a PCM does not take a parameter.
fn unsatisfied(error: Error) -> AudioError {
    match code(&error) {
        EINVAL => AudioError::Format,
        _ => refused(&error),
    }
}

/// Opens a PCM without waiting for one that is busy, which would take until it no longer is.
fn open(name: &str, direction: Direction) -> Result<PCM, AudioError> {
    let name = CString::new(name).map_err(|_| AudioError::NoDevice)?;
    let direction = match direction {
        Direction::Input => alsa::Direction::Capture,
        Direction::Output => alsa::Direction::Playback,
    };
    PCM::open(&name, direction, true).map_err(|error| refused(&error))
}

/// Narrows what `pcm` can do to its best format, the rate nearest to `rate` and its channels.
fn narrow(pcm: &PCM, hw: bool, rate: Option<f64>) -> Result<(HwParams<'_>, Has), Error> {
    let params = HwParams::any(pcm)?;
    let interleaved = params.set_access(Access::RWInterleaved).is_ok();
    if !interleaved {
        params.set_access(Access::RWNonInterleaved)?;
    }
    let (_, format) = (FORMATS.into_iter())
        .find(|(format, _)| params.set_format(*format).is_ok())
        .ok_or(Error::new("snd_pcm_hw_params_set_format", EINVAL))?;
    // Or alsa-lib would convert to any rate, and a rate that the card lacks look like one it has.
    params.set_rate_resample(false)?;
    let asked = (rate.map(f64::round))
        .filter(|rate| (1.0..=f64::from(u32::MAX)).contains(rate))
        .map(|rate| rate as u32)
        .filter(|rate| params.set_rate(*rate, ValueOr::Nearest).is_ok());
    let sample_rate = match asked {
        Some(rate) => rate,
        None => params.set_rate_near(RATE, ValueOr::Nearest)?,
    };
    let channels = if hw {
        let most = params.get_channels_max()?;
        params.set_channels(most)?;
        most
    } else {
        params.set_channels_near(CHANNELS)?
    };
    let has = Has {
        interleaved,
        format,
        sample_rate,
        channels,
    };
    Ok((params, has))
}

/// What the PCM `name` opens at in `direction`.
pub(super) fn probe(name: &str, direction: Direction) -> Result<Has, AudioError> {
    let pcm = open(name, direction)?;
    let (_, has) = narrow(&pcm, is_hw(name), None).map_err(unsatisfied)?;
    Ok(has)
}

/// What a PCM was set up with.
struct Setup {
    channels: usize,
    sample_rate: u32,
    period: usize,
    buffer: usize,
    /// The frames an output keeps in its buffer.
    queued: usize,
}

/// Sets `pcm` up as `params` say, with a period near to `period` frames and a buffer near to
/// `periods` of them. A PCM that was set up before must have stopped.
fn set_up(
    pcm: &PCM,
    params: HwParams<'_>,
    hw: bool,
    direction: Direction,
    period: usize,
    periods: usize,
) -> Result<Setup, Error> {
    // One that has a single period for its whole buffer keeps it.
    let _ = params.set_periods_min(QUEUED as u32, ValueOr::Nearest);
    params.set_period_size_max(MAX_FRAMES as Frames, ValueOr::Nearest)?;
    let period = params.set_period_size_near(period as Frames, ValueOr::Nearest)?;
    params.set_buffer_size_near(period.saturating_mul(periods as Frames))?;
    pcm.hw_params(&params)?;
    drop(params);

    let params = pcm.hw_params_current()?;
    let period = frames(params.get_period_size()?);
    let buffer = frames(params.get_buffer_size()?);
    let channels = params.get_channels()? as usize;
    let sample_rate = params.get_rate()?;
    drop(params);
    let usable = (1..=MAX_FRAMES).contains(&period)
        && buffer >= period
        && sample_rate > 0
        && (1..=MAX_CHANNELS).contains(&channels);
    if !usable {
        return Err(Error::new("snd_pcm_hw_params_current", EINVAL));
    }
    let whole = buffer / period * period;
    let queued = if hw {
        whole.min(periods * period)
    } else {
        // The server behind a plug-in takes them at a pace of its own.
        whole
    };

    let params = pcm.sw_params_current()?;
    if direction == Direction::Output {
        // All that is written before a start. The PulseAudio plug-in waits for that much again
        // after it ran dry, and would for good if it were more than is queued.
        params.set_start_threshold(queued as Frames)?;
    }
    let ready = match direction {
        Direction::Input => period,
        Direction::Output => buffer - queued + period,
    };
    params.set_avail_min(ready as Frames)?;
    params.set_tstamp_mode(true)?;
    // One that keeps to another clock is read without its stamps.
    let _ = params.set_tstamp_type(TstampType::Monotonic);
    pcm.sw_params(&params)?;
    drop(params);
    Ok(Setup {
        channels,
        sample_rate,
        period,
        buffer,
        queued,
    })
}

/// A PCM ready to start.
pub(super) struct Device {
    pub pcm: PCM,
    direction: Direction,
    hw: bool,
    interleaved: bool,
    format: SampleFormat,
    pub channels: usize,
    pub sample_rate: u32,
    pub period: usize,
    buffer: usize,
    /// The frames an output keeps in its buffer.
    pub queued: usize,
    /// Whether the PCM's stamps are of the monotonic clock.
    stamped: bool,
    /// When the device was last made ready to start, on that clock. The kernel keeps the stamp of
    /// the run before for as long as the device is where that one ended.
    readied: Duration,
    /// A period in the PCM's format: frame by frame, or channel by channel where it is not
    /// interleaved.
    samples: Vec<u8>,
    /// What a wait is for: the PCM's own descriptors, and a place for the stream's end.
    descriptors: Vec<pollfd>,
    /// The last wait has ended, and no period was read or written since.
    woken: bool,
}

/// Lets `time` pass on this thread.
#[expect(
    clippy::disallowed_methods,
    reason = "the callers want the time itself to pass, which no event of a device tells"
)]
pub(super) fn rest(time: Duration) {
    std::thread::sleep(time);
}

/// A number of frames that a PCM told.
fn frames(told: Frames) -> usize {
    usize::try_from(told).unwrap_or(0)
}

impl Device {
    /// Opens the PCM `name`, at the rate `rate` if it has it and with periods of the number of
    /// frames nearest to `asked`.
    pub(super) fn open(
        name: &str,
        direction: Direction,
        rate: Option<f64>,
        asked: Option<usize>,
    ) -> Result<Device, AudioError> {
        let hw = is_hw(name);
        let pcm = open(name, direction)?;
        let (params, has) = narrow(&pcm, hw, rate).map_err(unsatisfied)?;
        let least = has.sample_rate.div_ceil(MOST_PERIODS) as usize;
        let asked = asked.unwrap_or((has.sample_rate / PERIODS) as usize);
        let asked = asked.max(least).min(MAX_FRAMES);
        let periods = match direction {
            Direction::Input => RECORDED,
            Direction::Output => QUEUED,
        };
        let setup = set_up(&pcm, params, hw, direction, asked, periods).map_err(unsatisfied)?;
        let stamped = (pcm.sw_params_current())
            .and_then(|params| params.get_tstamp_type())
            .is_ok_and(|clock| clock == TstampType::Monotonic);

        let mut descriptors = pcm.get().map_err(|error| refused(&error))?;
        descriptors.push(pollfd {
            fd: -1,
            events: Flags::IN.bits(),
            revents: 0,
        });
        Ok(Device {
            pcm,
            direction,
            hw,
            interleaved: has.interleaved,
            format: has.format,
            channels: setup.channels,
            sample_rate: setup.sample_rate,
            period: setup.period,
            buffer: setup.buffer,
            queued: setup.queued,
            stamped,
            readied: clock(),
            samples: vec![0; setup.period * setup.channels * has.format.bytes()],
            descriptors,
            woken: false,
        })
    }

    /// The format of a stream on the device alone.
    pub(super) fn format(&self) -> Result<StreamFormat, AudioError> {
        let has = |direction, latency| {
            (self.direction == direction).then(|| ChannelFormat::new(self.channels, latency))
        };
        StreamFormat::new(
            f64::from(self.sample_rate),
            BufferFrames::Fixed(self.period),
            has(Direction::Input, self.period),
            has(Direction::Output, self.queued),
        )
    }

    /// How long `periods` periods take.
    pub(super) fn length(&self, periods: f64) -> Duration {
        Duration::from_secs_f64(periods * self.period as f64 / f64::from(self.sample_rate))
    }

    /// What it means to the application that the device ended with `fault`.
    pub(super) fn change(&self, fault: Fault) -> StreamChange {
        match fault {
            // Another stream on the device would end there again.
            Fault::Short => StreamChange::Stopped,
            // What else ends a plug-in's PCM is that its server went.
            fault if self.hw && fault.code() != ENODEV => StreamChange::Stopped,
            _ => StreamChange::Disconnected(self.direction),
        }
    }

    /// Starts the device, unless what was written or the device linked to it has.
    pub(super) fn start(&self) -> Result<(), Fault> {
        if self.pcm.state() == State::Prepared {
            self.pcm.start()?;
        }
        Ok(())
    }

    /// Stops the device after `fault`, if it can be started again.
    pub(super) fn halt(&self, fault: Fault) -> Result<(), Fault> {
        match fault {
            Fault::Lost => {}
            Fault::Suspended => self.pcm.recover(ESTRPIPE, true)?,
            Fault::Short | Fault::Failed(_) => return Err(fault),
        }
        // One that stopped by itself need not be.
        let _ = self.pcm.drop();
        Ok(())
    }

    /// Whether as much waits as there is room for in an input that stopped.
    pub(super) fn is_full(&self) -> bool {
        (self.pcm.status()).is_ok_and(|status| frames(status.get_avail()) >= self.buffer)
    }

    /// Sets the stopped device up with twice as many periods, queued for an output and as the
    /// buffer of an input, for one that takes or brings more at a time than it had: a server with a
    /// long cycle, or a card whose position moves in long steps. The latency that the stream's
    /// format told is too small from then on, while the times of the calls stay right.
    pub(super) fn lengthen(&mut self) -> Result<(), Fault> {
        let length = |buffer, queued| match self.direction {
            Direction::Input => buffer,
            Direction::Output => queued,
        };
        let before = length(self.buffer, self.queued);
        let periods = before / self.period * 2;
        if periods * self.period > MAX_FRAMES {
            return Err(Fault::Short);
        }
        let refused = |error| match code(&error) {
            EINVAL => Fault::Short,
            _ => error.into(),
        };
        let rate = Some(f64::from(self.sample_rate));
        let (params, has) = narrow(&self.pcm, self.hw, rate).map_err(refused)?;
        let setup = set_up(
            &self.pcm,
            params,
            self.hw,
            self.direction,
            self.period,
            periods,
        )
        .map_err(refused)?;
        // What was made for the device's samples must still fit them.
        let same = (has.interleaved, has.format) == (self.interleaved, self.format)
            && (setup.channels, setup.sample_rate, setup.period)
                == (self.channels, self.sample_rate, self.period);
        if !same || length(setup.buffer, setup.queued) <= before {
            return Err(Fault::Short);
        }
        (self.buffer, self.queued) = (setup.buffer, setup.queued);
        Ok(())
    }

    /// Makes the device ready to start again.
    pub(super) fn prepare(&mut self) -> Result<(), Fault> {
        self.woken = false;
        self.pcm.prepare()?;
        self.readied = clock();
        Ok(())
    }

    pub(super) fn look(&self) -> Result<Look, Fault> {
        let status = self.pcm.status()?;
        let (now, clock) = (Instant::now(), clock());
        match status.get_state() {
            State::Running => {}
            State::Suspended => return Err(Fault::Suspended),
            State::Disconnected => return Err(Fault::Failed(ENODEV)),
            // A driver may also stop a device that another program set up anew.
            _ => return Err(Fault::Lost),
        }
        let told = status.get_htstamp();
        let told = (u64::try_from(told.tv_sec).ok())
            .zip(u32::try_from(told.tv_nsec).ok())
            .filter(|_| self.stamped)
            .map(|(seconds, nanos)| Duration::new(seconds, nanos));
        let at = told.map_or(now, |told| stamped(told, self.readied, clock, now));
        let free = frames(status.get_avail()).min(self.buffer);
        let waiting = match self.direction {
            // A driver stops there, as the rest is lost. PipeWire's plug-in drops it without telling.
            Direction::Input if free == self.buffer => return Err(Fault::Lost),
            Direction::Input => free,
            Direction::Output => self.buffer - free,
        };
        Ok(Look {
            now,
            at,
            waiting,
            // A plug-in tells less until its server has answered.
            delay: frames(status.get_delay()).max(waiting),
        })
    }

    /// Waits until the device may have a period, or `stream` is over. The device was looked at
    /// since the last wait and had none.
    pub(super) fn wait(&mut self, stream: &Shared) -> Result<(), Fault> {
        // Some drivers and plug-ins wake their program too early, again and again.
        if self.woken {
            self.woken = false;
            rest(self.length(0.25));
            return Ok(());
        }
        if let [own @ .., end] = &mut self.descriptors[..] {
            end.fd = stream.descriptor();
            let own = own.len();
            match poll(&mut self.descriptors, CHECK) {
                Err(error) if code(&error) != EINTR => return Err(error.into()),
                _ => {}
            }
            // A plug-in takes back its wake here. What it was for shows in the PCM's state.
            let _ = self.pcm.revents(&self.descriptors[..own]);
        }
        self.woken = true;
        Ok(())
    }

    /// Where a channel's frame is in `samples`, and the bytes from there to its next.
    fn place(&self, channel: usize, frame: usize) -> (usize, usize) {
        let bytes = self.format.bytes();
        if self.interleaved {
            let stride = self.channels * bytes;
            (frame * stride + channel * bytes, stride)
        } else {
            ((channel * self.period + frame) * bytes, bytes)
        }
    }

    /// Fills `into` with a channel of the period last read, from the frame `first` on.
    pub(super) fn get(&self, channel: usize, first: usize, into: &mut [f32]) {
        let (at, stride) = self.place(channel, first);
        self.format.decode(&self.samples[at..], stride, into);
    }

    /// Puts `from` into a channel of the period to be written, from the frame `first` on.
    pub(super) fn put(&mut self, channel: usize, first: usize, from: &[f32]) {
        let (at, stride) = self.place(channel, first);
        self.format.encode(from, &mut self.samples[at..], stride);
    }

    /// Reads a period, which must be waiting.
    pub(super) fn read(&mut self) -> Result<(), Fault> {
        self.woken = false;
        let io = self.pcm.io_bytes();
        let mut done = 0;
        while done < self.period {
            done += if self.interleaved {
                let frame = self.channels * self.format.bytes();
                io.readi(&mut self.samples[done * frame..])?
            } else {
                let mut planes = [std::ptr::null_mut(); MAX_CHANNELS];
                let plane = self
                    .samples
                    .chunks_exact_mut(self.period * self.format.bytes());
                for (place, plane) in planes.iter_mut().zip(plane) {
                    *place = plane[done * self.format.bytes()..].as_mut_ptr();
                }
                // SAFETY: the PCM has as many channels as there are planes, and each plane has room
                // for the frames of a period after the first `done`.
                unsafe { io.readn(&mut planes[..self.channels], self.period - done) }?
            };
        }
        Ok(())
    }

    /// Writes the period that was put together, for which there must be room.
    pub(super) fn write(&mut self) -> Result<(), Fault> {
        self.woken = false;
        let io = self.pcm.io_bytes();
        let mut done = 0;
        while done < self.period {
            done += if self.interleaved {
                let frame = self.channels * self.format.bytes();
                io.writei(&self.samples[done * frame..])?
            } else {
                let mut planes = [std::ptr::null(); MAX_CHANNELS];
                let plane = self.samples.chunks_exact(self.period * self.format.bytes());
                for (place, plane) in planes.iter_mut().zip(plane) {
                    *place = plane[done * self.format.bytes()..].as_ptr();
                }
                // SAFETY: the PCM has as many channels as there are planes, and each plane has the
                // frames of a period after the first `done`.
                unsafe { io.writen(&planes[..self.channels], self.period - done) }?
            };
        }
        Ok(())
    }

    /// Writes the silence that an output keeps queued as it starts.
    pub(super) fn fill(&mut self) -> Result<(), Fault> {
        // Zero is silence in every format taken.
        self.samples.fill(0);
        for _ in 0..self.queued / self.period {
            self.write()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stamp_counts_when_a_running_device_can_have_made_it() {
        let now = Instant::now();
        let (readied, clock) = (Duration::from_millis(99_500), Duration::from_secs(100));
        let ago = |millis| now.checked_sub(Duration::from_millis(millis)).unwrap();
        for (told, at) in [
            (Duration::from_millis(99_990), ago(10)),
            (clock, now),
            // Of a device that does not stamp, of the time of day, and of the run before.
            (Duration::ZERO, now),
            (Duration::from_secs(1_700_000_000), now),
            (Duration::from_millis(99_400), now),
        ] {
            assert_eq!(stamped(told, readied, clock, now), at, "{told:?}");
        }
        let still = Duration::from_millis(98_900);
        assert_eq!(stamped(still, Duration::ZERO, clock, now), now);
    }

    #[test]
    fn a_frame_plays_after_the_delay_and_came_in_before_it() {
        let now = Instant::now();
        let look = |delay| Look {
            now,
            at: now.checked_sub(Duration::from_millis(1)).unwrap(),
            waiting: 0,
            delay,
        };
        let millis = Duration::from_millis;
        assert_eq!(look(480).plays(48_000), now + millis(9));
        for (delay, read, ago) in [
            (480, 0, Some(11)),
            (480, 240, Some(6)),
            // Longer ago than any device's latency.
            (96_000, 0, None),
        ] {
            let arrived = ago.map(|ago| now.checked_sub(millis(ago)).unwrap());
            assert_eq!(
                look(delay).arrived(read, 48_000),
                arrived,
                "{delay}, {read}"
            );
        }
    }
}
