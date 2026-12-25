//! An audio client made ready to start: its format, its period, its buffer and its event.

use std::ptr::NonNull;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Media::Audio::{
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_ENGINE_PERIODICITY_LOCKED,
    AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, IAudioClient, IAudioClient3, IMMDevice, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::{CLSCTX_ALL, CoTaskMemFree};
use windows::Win32::System::Threading::CreateEventW;
use windows::core::{Interface, Owned, PCWSTR};

use super::{active, id, refused};
use crate::AudioError;
use crate::audio::{Direction, StreamChange};

/// The 100 ns units of WASAPI's times in a second.
pub(super) const UNITS: u32 = 10_000_000;

/// The most periods an output keeps in its buffer: one for the engine to take at its next tick, and
/// one for while the system holds the thread up, which now and then takes longer than a period.
const QUEUED: u32 = 2;

/// An event that nothing has set yet. Unless it is `manual`, a wait that sees it set resets it.
pub(super) fn event(manual: bool) -> windows::core::Result<Owned<HANDLE>> {
    // SAFETY: an event without a name or attributes, which only its owner closes.
    unsafe { CreateEventW(None, manual, false, PCWSTR::null()).map(|event| Owned::new(event)) }
}

/// The frames of a time of WASAPI's at `sample_rate`, to the nearest; `None` when it is negative or
/// longer than any period.
fn frames(time: i64, sample_rate: u32) -> Option<u32> {
    let units = u64::from(UNITS);
    let frames = u64::try_from(time)
        .ok()?
        .checked_mul(u64::from(sample_rate))?;
    u32::try_from(frames.saturating_add(units / 2) / units).ok()
}

/// A format the system made, given back to it when dropped.
struct Format(NonNull<WAVEFORMATEX>);

impl Format {
    /// The one the endpoint's engine mixes in, which it takes as it gives it.
    fn mix(client: &IAudioClient) -> Result<Format, AudioError> {
        // SAFETY: the call makes the format for its caller.
        let format = unsafe { client.GetMixFormat() }.map_err(|error| refused(&error))?;
        NonNull::new(format).map(Format).ok_or(AudioError::Format)
    }

    fn plain(&self) -> WAVEFORMATEX {
        // SAFETY: the system's format begins with this structure, which has no alignment.
        unsafe { self.0.read_unaligned() }
    }

    /// The channels and the frames per second, once it is known that the samples are `f32`.
    fn float(&self) -> Result<(u16, u32), AudioError> {
        let plain = self.plain();
        let (tag, channels) = (u32::from(plain.wFormatTag), plain.nChannels);
        let extension = size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>();
        // An endpoint may give the format without the extension, past which nothing may be read.
        let float = if tag == WAVE_FORMAT_EXTENSIBLE && usize::from(plain.cbSize) >= extension {
            // SAFETY: the format says that the rest of this structure follows.
            let whole = unsafe { self.0.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned() };
            let kind = whole.SubFormat;
            kind == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            tag == WAVE_FORMAT_IEEE_FLOAT
        };
        let sample = size_of::<f32>() as u16;
        let packed = Some(plain.nBlockAlign) == channels.checked_mul(sample)
            && plain.wBitsPerSample == 8 * sample;
        if !float || !packed {
            return Err(AudioError::Format);
        }
        Ok((channels, plain.nSamplesPerSec))
    }
}

impl Drop for Format {
    fn drop(&mut self) {
        // SAFETY: the system made it for this process, and nothing uses it any more.
        unsafe { CoTaskMemFree(Some(self.0.as_ptr().cast())) };
    }
}

fn activate<T: Interface>(device: &IMMDevice) -> windows::core::Result<T> {
    // SAFETY: an audio client takes no parameters.
    unsafe { device.Activate(CLSCTX_ALL, None) }
}

/// The channels and the frames per second an endpoint is set to.
pub(super) fn mix(device: &IMMDevice) -> Result<(usize, u32), AudioError> {
    let client = activate(device).map_err(|error| refused(&error))?;
    let format = Format::mix(&client)?.plain();
    Ok((usize::from(format.nChannels), format.nSamplesPerSec))
}

/// The periods an endpoint's engine can run at, in frames.
#[derive(Clone, Copy, Debug)]
struct Periods {
    usual: u32,
    /// The others are multiples of this one.
    fundamental: u32,
    least: u32,
    most: u32,
}

impl Periods {
    /// Those of a `client` whose format is `format`: the usual one alone where the system tells no
    /// others.
    fn of(client: &IAudioClient, format: &Format, sample_rate: u32) -> Result<Periods, AudioError> {
        let mut periods = Periods {
            usual: 0,
            fundamental: 0,
            least: 0,
            most: 0,
        };
        if let Ok(client) = client.cast::<IAudioClient3>() {
            // SAFETY: the format and the numbers' places outlive the call.
            let told = unsafe {
                client.GetSharedModeEnginePeriod(
                    format.0.as_ptr(),
                    &raw mut periods.usual,
                    &raw mut periods.fundamental,
                    &raw mut periods.least,
                    &raw mut periods.most,
                )
            };
            if told.is_ok() {
                return Ok(periods);
            }
        }
        let mut usual = 0;
        // SAFETY: the number's place outlives the call.
        unsafe { client.GetDevicePeriod(Some(&raw mut usual), None) }
            .map_err(|error| refused(&error))?;
        Ok(Periods {
            usual: frames(usual, sample_rate).ok_or(AudioError::Format)?,
            fundamental: 0,
            least: 0,
            most: 0,
        })
    }

    /// The period nearest to `frames`, the shorter one between two; the usual one when nothing was
    /// asked for or the numbers name no other.
    fn nearest(self, frames: Option<usize>) -> u32 {
        let Periods {
            usual,
            fundamental,
            least,
            most,
        } = self;
        let Some(frames) = frames.filter(|_| fundamental > 0 && least > 0) else {
            return usual;
        };
        let (Some(least), most) = (
            least.checked_next_multiple_of(fundamental),
            most - most % fundamental,
        ) else {
            return usual;
        };
        if least > most {
            return usual;
        }
        let frames = u32::try_from(frames).unwrap_or(u32::MAX).clamp(least, most);
        let past = frames % fundamental;
        // `most` is a multiple, so one between two others has the next one within the range.
        if past > fundamental / 2 {
            frames - past + fundamental
        } else {
            frames - past
        }
    }
}

/// A client that is initialized and has its event, to be started.
pub(super) struct Client {
    pub client: IAudioClient,
    /// Set by the engine at each period, or with each packet of an input.
    pub ready: Owned<HANDLE>,
    /// The endpoint; `None` for the system's sound, which is of none.
    device: Option<IMMDevice>,
    pub direction: Direction,
    pub channels: usize,
    pub sample_rate: u32,
    /// Frames of a period, and those the client's buffer holds.
    pub period: u32,
    pub buffer: u32,
    /// Frames the system adds to those of a period, or to those an output keeps.
    pub latency: u32,
}

impl Client {
    /// A client of `device` in its own format, with the period nearest to `frames` it can have.
    pub(super) fn open(
        device: IMMDevice,
        direction: Direction,
        frames: Option<usize>,
    ) -> Result<Client, AudioError> {
        let failed = |error| refused(&error);
        let client: IAudioClient = activate(&device).map_err(failed)?;
        let format = Format::mix(&client)?;
        let (channels, sample_rate) = format.float()?;
        let periods = Periods::of(&client, &format, sample_rate)?;
        let wanted = periods.nearest(frames);
        let other = (wanted != periods.usual)
            .then(|| with_period(&device, &client, &format, wanted, periods.usual))
            .flatten();
        let (client, period) = match other {
            Some(opened) => opened,
            None => {
                // SAFETY: the format outlives the call.
                unsafe {
                    client.Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        0,
                        0,
                        format.0.as_ptr(),
                        None,
                    )
                }
                .map_err(failed)?;
                (client, periods.usual)
            }
        };
        Client::ready(
            client,
            Some(device),
            direction,
            channels,
            sample_rate,
            Some(period),
        )
    }

    /// Gives an initialized client its event and reads what it runs at. Without a `period` it is the
    /// whole buffer.
    pub(super) fn ready(
        client: IAudioClient,
        device: Option<IMMDevice>,
        direction: Direction,
        channels: u16,
        sample_rate: u32,
        period: Option<u32>,
    ) -> Result<Client, AudioError> {
        let failed = |error| refused(&error);
        let ready = event(false).map_err(failed)?;
        // SAFETY: only a client that was started sets the event, and one is started only within a
        // `Client`, which drops it before the event.
        unsafe { client.SetEventHandle(*ready) }.map_err(failed)?;
        // SAFETY: takes nothing.
        let buffer = unsafe { client.GetBufferSize() }.map_err(failed)?;
        let period = period.unwrap_or(buffer);
        if !(1..=buffer).contains(&period) {
            return Err(AudioError::Format);
        }
        // SAFETY: takes nothing.
        let latency = unsafe { client.GetStreamLatency() }.unwrap_or(0);
        Ok(Client {
            client,
            ready,
            device,
            direction,
            channels: usize::from(channels),
            sample_rate,
            period,
            buffer,
            latency: frames(latency, sample_rate).ok_or(AudioError::Format)?,
        })
    }

    /// Frames an output keeps in its buffer: whole periods, as many of [`QUEUED`] as it has room for.
    pub(super) fn queued(&self) -> u32 {
        self.period * (self.buffer / self.period).min(QUEUED)
    }

    pub(super) fn is_system_sound(&self) -> bool {
        self.device.is_none()
    }

    /// The endpoint's ID; `None` for one that does not tell it and for the system's sound.
    pub(super) fn id(&self) -> Option<String> {
        id(self.device.as_ref()?).ok()
    }

    /// What a call that failed while the client ran tells of its device.
    pub(super) fn change(&self, error: &windows::core::Error) -> StreamChange {
        match error.code() {
            AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_RESOURCES_INVALIDATED => {
                if self.device.as_ref().is_some_and(active) {
                    StreamChange::FormatChanged
                } else {
                    StreamChange::Disconnected(self.direction)
                }
            }
            // The service starts over, which ends its clients.
            AUDCLNT_E_SERVICE_NOT_RUNNING => StreamChange::Disconnected(self.direction),
            _ => StreamChange::Stopped,
        }
    }

    /// Why a client opened before did not start.
    pub(super) fn refused(&self, error: &windows::core::Error) -> AudioError {
        match self.change(error) {
            StreamChange::FormatChanged => AudioError::Changed,
            StreamChange::Disconnected(_) => AudioError::Disconnected,
            _ => refused(error),
        }
    }
}

/// A client initialized with another period than the usual one, and that period: `wanted`, or the
/// one the engine keeps from an earlier stream when that is nearer to it than `usual`. `None` when
/// there is no such client. `client` is one of the same device not initialized yet.
fn with_period(
    device: &IMMDevice,
    client: &IAudioClient,
    format: &Format,
    wanted: u32,
    usual: u32,
) -> Option<(IAudioClient, u32)> {
    // A client that could not be initialized takes no other period, so each gets a new one.
    let initialize = |period| {
        let client: IAudioClient3 = activate(device)?;
        // SAFETY: the format outlives the call.
        unsafe {
            client.InitializeSharedAudioStream(
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                period,
                format.0.as_ptr(),
                None,
            )
        }?;
        Ok::<_, windows::core::Error>((client.cast()?, period))
    };
    let error = match initialize(wanted) {
        Ok(opened) => return Some(opened),
        Err(error) => error,
    };
    if error.code() != AUDCLNT_E_ENGINE_PERIODICITY_LOCKED {
        return None;
    }
    let (mut its, mut period) = (std::ptr::null_mut(), 0);
    let client = client.cast::<IAudioClient3>().ok()?;
    // SAFETY: the places outlive the call, which makes a format for its caller.
    unsafe { client.GetCurrentSharedModeEnginePeriod(&raw mut its, &raw mut period) }.ok()?;
    drop(NonNull::new(its).map(Format));
    if period.abs_diff(wanted) >= usual.abs_diff(wanted) {
        return None;
    }
    initialize(period).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_period_is_the_nearest_the_engine_has_to_the_frames_asked_for() {
        let many = (480, 32, 128, 480);
        let one = (480, 480, 480, 480);
        let cases = [
            (many, None, 480),
            (many, Some(256), 256),
            (many, Some(272), 256),
            (many, Some(273), 288),
            (many, Some(1), 128),
            (many, Some(65_536), 480),
            // The ends of the range are no multiples themselves.
            ((480, 32, 100, 500), Some(1), 128),
            ((480, 32, 100, 500), Some(usize::MAX), 480),
            (one, Some(64), 480),
            (one, Some(1024), 480),
            ((480, 0, 128, 480), Some(256), 480),
            ((480, 32, 0, 480), Some(256), 480),
            ((480, 32, 480, 128), Some(256), 480),
            ((480, 32, 130, 150), Some(140), 480),
            ((480, 32, u32::MAX, u32::MAX), Some(256), 480),
        ];
        for ((usual, fundamental, least, most), frames, period) in cases {
            let periods = Periods {
                usual,
                fundamental,
                least,
                most,
            };
            assert_eq!(
                periods.nearest(frames),
                period,
                "{periods:?} for {frames:?}"
            );
        }
    }
}
