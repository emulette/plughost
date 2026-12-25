//! Audio through CoreAudio devices, which plays nothing but silence on those people hear: the default
//! output, an aggregate of it that the test makes, changes and takes away, and a loopback device,
//! which gives back what it plays.
#![cfg(all(feature = "audio", target_os = "macos"))]

use std::ffi::c_void;
use std::process::{Command, Stdio};
use std::ptr::NonNull;
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use objc2_core_audio::{
    AudioHardwareCreateAggregateDevice, AudioHardwareDestroyAggregateDevice, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectSetPropertyData, kAudioDevicePropertyBufferFrameSize,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFString, CFType};
use plughost_device::AudioError;
use plughost_device::audio::{
    AudioBlock, BufferFrames, DeviceChoice, DeviceId, DeviceInfo, Direction, OpenStream,
    StreamChange, StreamRequest, devices,
};

/// How long a test waits for what it expects before it fails.
const WAIT: Duration = Duration::from_secs(10);

fn default_output() -> DeviceInfo {
    let mut devices = devices().unwrap().into_iter();
    devices.find(|device| device.default_output).unwrap()
}

/// A device of this process alone that plays on another, until it is dropped.
struct Aggregate {
    object: AudioObjectID,
    id: DeviceId,
}

impl Aggregate {
    fn of(device: &DeviceId, name: &str) -> Aggregate {
        let id = format!("plughost-device {name} {}", std::process::id());
        let text = |text: &str| CFString::from_str(text);
        let part = CFDictionary::<CFString, CFType>::from_slices(
            &[&*text("uid")],
            &[text(device.as_str()).as_ref()],
        );
        let parts = CFArray::from_objects(&[&*part]);
        let description = CFDictionary::<CFString, CFType>::from_slices(
            &[
                &*text("uid"),
                &*text("name"),
                &*text("private"),
                &*text("subdevices"),
            ],
            &[
                text(&id).as_ref(),
                text(&id).as_ref(),
                CFNumber::new_i32(1).as_ref(),
                parts.as_ref(),
            ],
        );
        let mut object = 0;
        // SAFETY: the description and the ID's place outlive the call.
        let status = unsafe {
            AudioHardwareCreateAggregateDevice(description.as_opaque(), NonNull::from(&mut object))
        };
        assert_eq!(status, 0);
        let id = DeviceId::new(id);
        Aggregate { object, id }
    }

    /// Opens the output, once the system lists the device, which it does a moment after it is made.
    fn open(&self) -> OpenStream {
        let request = StreamRequest::output(DeviceChoice::Id(self.id.clone())).with_frames(512);
        let limit = Instant::now() + WAIT;
        loop {
            match request.open() {
                Ok(opened) => return opened,
                Err(error) => assert!(Instant::now() < limit, "{error}"),
            }
            std::thread::park_timeout(Duration::from_millis(10));
        }
    }

    fn set_frames(&self, frames: u32) {
        let address = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyBufferFrameSize,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        // SAFETY: the address and the value outlive the call, and the value has the size told.
        let status = unsafe {
            AudioObjectSetPropertyData(
                self.object,
                NonNull::from(&address),
                0,
                std::ptr::null(),
                size_of::<u32>() as u32,
                NonNull::from(&frames).cast::<c_void>(),
            )
        };
        assert_eq!(status, 0);
    }
}

impl Drop for Aggregate {
    fn drop(&mut self) {
        // SAFETY: the device was made by `Aggregate::of`.
        unsafe { AudioHardwareDestroyAggregateDevice(self.object) };
    }
}

mod loopback_device {
    use super::*;

    /// The device that `PLUGHOST_TEST_LOOPBACK` names by its ID, one whose output nobody hears, and
    /// the hold on it that keeps the tests from hearing each other.
    fn loopback() -> (MutexGuard<'static, ()>, DeviceChoice) {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let id = std::env::var("PLUGHOST_TEST_LOOPBACK").expect("the loopback device's ID");
        (alone, DeviceChoice::Id(DeviceId::new(id)))
    }

    /// The input of a loopback device is what its output played, as late as the format's latencies
    /// say.
    #[test]
    #[ignore = "needs a loopback device, named by PLUGHOST_TEST_LOOPBACK"]
    fn what_a_loopback_plays_comes_back_after_the_latency_told() {
        /// Where the pulse is, past the device's start.
        const PULSE: u64 = 10_010;
        let (_alone, device) = loopback();
        let opened = (StreamRequest::output(device.clone())
            .with_input(device)
            .with_frames(256))
        .open()
        .unwrap();
        let format = *opened.format();
        let latency = format.input.unwrap().latency + format.output.unwrap().latency;
        let (heard, back) = mpsc::sync_channel(16);
        let stream = opened
            .start(move |block: &mut AudioBlock<'_>| {
                let position = block.position();
                for (channel, input) in block.input().unwrap().channels().enumerate() {
                    if let Some(frame) = input.iter().position(|sample| *sample > 0.25) {
                        let _ = heard.try_send((channel, position + frame as u64, input[frame]));
                    }
                }
                let frames = position..position + block.frames() as u64;
                // On the second channel alone, which shows the channels in their places.
                if let Some(output) = block.output().and_then(|output| output.channel_mut(1))
                    && frames.contains(&PULSE)
                {
                    output[(PULSE - position) as usize] = 0.5;
                }
            })
            .unwrap();
        let pulse = back.recv_timeout(WAIT).unwrap();
        assert_eq!(pulse, (1, PULSE + latency as u64, 0.5));
        drop(stream.stop());
    }

    /// A stream on two devices gets what the other device's input hears, at the time told of it, which
    /// a loopback makes the time it was played. The other output is the system's default, played
    /// silently.
    #[test]
    #[ignore = "needs a loopback device, named by PLUGHOST_TEST_LOOPBACK"]
    fn the_input_of_another_device_than_the_output_comes_at_the_time_told() {
        let (_alone, loopback) = loopback();
        let output = DeviceChoice::Id(default_output().id);
        let opened = (StreamRequest::output(output).with_input(loopback.clone()))
            .with_frames(256)
            .open()
            .unwrap();
        let latency = opened.format().input.unwrap().latency;
        let rate = opened.format().sample_rate;
        let (heard, back) = mpsc::sync_channel(16);
        let listening = opened
            .start(move |block: &mut AudioBlock<'_>| {
                let input = block.input().unwrap();
                let loud = |samples: &[f32]| {
                    let peak = |most: usize, at: usize| {
                        if samples[at] > samples[most] {
                            at
                        } else {
                            most
                        }
                    };
                    Some((0..samples.len()).fold(0, peak)).filter(|at| samples[*at] > 0.25)
                };
                if let Some(frame) = loud(input.channel(1).unwrap()) {
                    let ago = block
                        .start()
                        .saturating_duration_since(input.time().instant());
                    let at = input.time().instant() + Duration::from_secs_f64(frame as f64 / rate);
                    let _ = heard.try_send((at, ago, input.time().is_measured()));
                }
            })
            .unwrap();

        // Well past the start of the other stream's input.
        const PULSE: u64 = 24_010;
        let (sent, played) = mpsc::sync_channel(1);
        let playing = (StreamRequest::output(loopback)
            .with_frames(256)
            .open()
            .unwrap())
        .start(move |block: &mut AudioBlock<'_>| {
            let position = block.position();
            let length = Duration::from_secs_f64(1.0 / block.sample_rate());
            if let Some(frame) = PULSE.checked_sub(position)
                && frame < block.frames() as u64
            {
                let output = block.output().unwrap();
                output.channel_mut(1).unwrap()[frame as usize] = 0.5;
                let _ = sent.try_send(output.time().instant() + length * frame as u32);
            }
        })
        .unwrap();
        let played = played.recv_timeout(WAIT).unwrap();
        let (arrived, ago, measured) = back.recv_timeout(WAIT).unwrap();
        assert!(measured);
        let off = arrived.max(played) - arrived.min(played);
        assert!(
            off.as_secs_f64() * rate < 2.0,
            "{off:?} from played to arrived"
        );
        // As much ago as told, but for the drift the ratio is still to take over.
        let off = ago.as_secs_f64() * rate - latency as f64;
        assert!(off.abs() < 256.0, "{off} frames off a latency of {latency}");
        assert_eq!(listening.xruns(), 0);
        drop((listening.stop(), playing.stop()));
    }

    /// A sine of `frequency` at a quarter of full scale on every output channel.
    fn play_tone(block: &mut AudioBlock<'_>, frequency: f64) {
        let (position, rate) = (block.position(), block.sample_rate());
        for channel in block.output().unwrap().channels_mut() {
            for (sample, frame) in channel.iter_mut().zip(position..) {
                let phase = (frame as f64 * frequency / rate).fract();
                *sample = 0.25 * (std::f64::consts::TAU * phase).sin() as f32;
            }
        }
    }

    /// How much of a sine of `frequency` is in `samples`, as its amplitude.
    fn amplitude(samples: &[f32], frequency: f64, rate: f64) -> f64 {
        let (mut sine, mut cosine) = (0.0, 0.0);
        for (frame, sample) in samples.iter().enumerate() {
            let phase = std::f64::consts::TAU * frame as f64 * frequency / rate;
            sine += f64::from(*sample) * phase.sin();
            cosine += f64::from(*sample) * phase.cos();
        }
        2.0 * f64::hypot(sine, cosine) / samples.len() as f64
    }

    /// Waits until half a second of what is `heard` has a tone of `frequency`, or [`WAIT`] is over,
    /// and returns how much of it and of one of `other` is there.
    fn wait_for(heard: &mpsc::Receiver<Vec<f32>>, frequency: f64, other: f64) -> (f64, f64) {
        /// The loopback's rate, at which the tones are played.
        const RATE: f64 = 48_000.0;
        let limit = Instant::now() + WAIT;
        let mut last = Vec::new();
        loop {
            last.extend(heard.recv_timeout(WAIT).unwrap());
            if last.len() < RATE as usize / 2 {
                continue;
            }
            let found = amplitude(&last, frequency, RATE);
            if found > 0.2 || Instant::now() > limit {
                return (found, amplitude(&last, other, RATE));
            }
            last.clear();
        }
    }

    /// The other program is this test again, which `PLUGHOST_TEST_TONE` tells to play its tone until
    /// its stdin ends.
    #[test]
    #[ignore = "needs a loopback device, named by PLUGHOST_TEST_LOOPBACK, and permission to record the system's sound"]
    fn the_system_s_sound_is_what_other_programs_play_without_this_one_s() {
        const TONE: &str = "PLUGHOST_TEST_TONE";
        const THEIRS: f64 = 1_000.0;
        const OURS: f64 = 3_000.0;
        let (_alone, loopback) = loopback();
        if std::env::var_os(TONE).is_some() {
            let stream = (StreamRequest::output(loopback).open().unwrap())
                .start(|block: &mut AudioBlock<'_>| play_tone(block, THEIRS))
                .unwrap();
            let _ = std::io::stdin().read_line(&mut String::new());
            let _ = stream.stop();
            return;
        }
        let mut other = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact"])
            .arg("loopback_device::the_system_s_sound_is_what_other_programs_play_without_this_one_s")
            .env(TONE, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        for muted in [false, true] {
            let sound = DeviceChoice::SystemSound { muted };
            let opened = (StreamRequest::output(loopback.clone()).with_input(sound))
                .with_frames(256)
                .open()
                .unwrap();
            let listed = devices().unwrap();
            assert!((listed.iter()).all(|device| !device.name.contains("plughost")));
            assert_eq!(opened.format().input.unwrap().channels, 2);
            let (sent, heard) = mpsc::channel();
            let stream = opened
                .start(move |block: &mut AudioBlock<'_>| {
                    let _ = sent.send(block.input().unwrap().channel(0).unwrap().to_vec());
                    play_tone(block, OURS);
                })
                .unwrap();
            let (theirs, ours) = wait_for(&heard, THEIRS, OURS);
            assert!(theirs > 0.2, "{theirs} of the other program's tone");
            assert!(ours < 0.01 * theirs, "{ours} of this program's tone");

            // What the loopback plays has this program's tone, and the other's unless it is muted.
            let (sent, heard) = mpsc::channel();
            let played = (StreamRequest::input(loopback.clone()).open().unwrap())
                .start(move |block: &mut AudioBlock<'_>| {
                    let _ = sent.send(block.input().unwrap().channel(0).unwrap().to_vec());
                })
                .unwrap();
            let (ours, theirs) = wait_for(&heard, OURS, THEIRS);
            assert!(ours > 0.2, "{ours} of this program's tone");
            assert_eq!(theirs < 0.01, muted, "{theirs} of the other program's tone");
            drop((played.stop(), stream.stop()));
        }
        drop(other.stdin.take());
        assert!(other.wait().unwrap().success());
    }
}

mod output_device {
    use super::*;

    #[test]
    #[ignore = "needs an audio output device"]
    fn a_device_that_changes_or_leaves_calls_no_more_and_gives_the_callback_back() {
        let device = Aggregate::of(&default_output().id, "changes");
        let (called, running) = mpsc::sync_channel(1);
        let count = move |block: &mut AudioBlock<'_>| {
            let _ = called.try_send(block.generation());
        };
        let stream = device.open().start(count).unwrap();
        let first = running.recv_timeout(WAIT).unwrap();
        device.set_frames(128);
        assert_eq!(stream.next_change(WAIT), Some(StreamChange::FormatChanged));

        let opened = device.open();
        assert_eq!(opened.format().frames, BufferFrames::Fixed(512));
        let count = stream.stop();
        while running.try_recv().is_ok() {}
        let stream = opened.start(count).unwrap();
        assert!(running.recv_timeout(WAIT).unwrap() > first);

        let opened = device.open();
        drop(device);
        assert_eq!(
            stream.next_change(WAIT),
            Some(StreamChange::Disconnected(Direction::Output))
        );
        let refused = opened.start(stream.stop()).unwrap_err();
        assert_eq!(*refused.error(), AudioError::Disconnected);
    }

    #[test]
    fn a_device_that_is_not_there_does_not_open() {
        let missing = DeviceChoice::Id(DeviceId::new("plughost-device no such device"));
        let opened = StreamRequest::output(missing).open();
        assert_eq!(opened.unwrap_err(), AudioError::NoDevice);
    }

    #[test]
    #[ignore = "needs an audio output device"]
    fn the_default_output_calls_at_the_format_it_was_opened_with_and_follows_its_clock() {
        let default = default_output();
        let opened = StreamRequest::output(DeviceChoice::Id(default.id))
            .with_frames(256)
            .open()
            .unwrap();
        let format = *opened.format();
        assert_eq!(format.sample_rate, default.sample_rate);
        assert_eq!(format.output.unwrap().channels, default.outputs);
        assert_eq!(format.input, None);

        let (seen, blocks) = mpsc::sync_channel(1024);
        let stream = opened
            .start(move |block: &mut AudioBlock<'_>| {
                let time = block.output().unwrap().time();
                let _ = seen.try_send((
                    block.frames(),
                    block.position(),
                    block.is_discontinuity(),
                    block.start(),
                    time,
                ));
            })
            .unwrap();
        let blocks: Vec<_> = (0..200)
            .map(|_| blocks.recv_timeout(WAIT).unwrap())
            .collect();
        drop(stream.stop());
        for (index, pair) in blocks.windows(2).enumerate() {
            let [
                (frames, position, _, start, time),
                (_, next, lost, _, after),
            ] = pair
            else {
                unreachable!()
            };
            match format.frames {
                BufferFrames::Fixed(fixed) => assert_eq!(*frames, fixed),
                most => assert!(*frames <= most.max()),
            }
            assert!(
                time.is_measured() && time.instant() > *start,
                "block {index}"
            );
            if !lost {
                assert_eq!(*next, position + *frames as u64);
                // The device's clock is near its nominal rate from one call to the next.
                let length = (after.instant() - time.instant()).as_secs_f64();
                let nominal = *frames as f64 / format.sample_rate;
                assert!(
                    (length / nominal - 1.0).abs() < 0.05,
                    "block {index}: {length}"
                );
            }
        }
    }
}
