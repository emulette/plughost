//! Audio through CoreAudio devices, which plays nothing but silence on those people hear: the default
//! output, an aggregate of it that the test makes, changes and takes away, and a loopback device,
//! which gives back what it plays.
#![cfg(all(feature = "audio", target_os = "macos"))]

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

use objc2_core_audio::{
    AudioHardwareCreateAggregateDevice, AudioHardwareDestroyAggregateDevice, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectSetPropertyData, kAudioDevicePropertyBufferFrameSize,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFString, CFType};
use plughost_device::AudioError;
use plughost_device::audio::{
    AudioBlock, BufferFrames, DeviceChoice, DeviceId, DeviceInfo, OpenStream, StreamChange,
    StreamRequest, devices,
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
        let limit = std::time::Instant::now() + WAIT;
        loop {
            match request.open() {
                Ok(opened) => return opened,
                Err(error) => assert!(std::time::Instant::now() < limit, "{error}"),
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

/// The input of a loopback device is what its output played, as late as the format's latencies
/// say. `PLUGHOST_TEST_LOOPBACK` names the device by its ID, one whose output nobody hears.
#[test]
#[ignore = "needs a loopback device, named by PLUGHOST_TEST_LOOPBACK"]
fn what_a_loopback_plays_comes_back_after_the_latency_told() {
    /// Where the pulse is, past the device's start.
    const PULSE: u64 = 10_010;
    let id = std::env::var("PLUGHOST_TEST_LOOPBACK").expect("the loopback device's ID");
    let device = DeviceChoice::Id(DeviceId::new(id));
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
        assert_eq!(stream.next_change(WAIT), Some(StreamChange::Disconnected));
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
