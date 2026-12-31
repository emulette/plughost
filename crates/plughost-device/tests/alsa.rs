//! Audio through a sound card opened directly: the kernel's `snd-aloop`, whose device 1 gives back
//! what device 0 plays, and the other way round.
#![cfg(all(feature = "audio", target_os = "linux"))]

#[path = "support/held_up.rs"]
mod held_up;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use plughost_device::AudioError;
use plughost_device::audio::{
    AudioBlock, BufferFrames, DeviceChoice, DeviceId, Direction, StreamRequest, backend, devices,
};

/// How long a test waits for what it expects before it fails.
const WAIT: Duration = Duration::from_secs(10);

mod aloop_device {
    use super::*;

    const DEVICE: &str = "hw:CARD=Loopback,DEV=0";
    const OTHER: &str = "hw:CARD=Loopback,DEV=1";
    /// Many of the system timer's ticks, in which the card moves on.
    const FRAMES: usize = 1024;

    fn choice(id: &str) -> DeviceChoice {
        DeviceChoice::Id(DeviceId::new(id))
    }

    /// Keeps the tests from hearing each other and from finding the card busy.
    fn alone() -> MutexGuard<'static, ()> {
        static ALONE: Mutex<()> = Mutex::new(());
        ALONE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[test]
    #[ignore = "needs the snd-aloop card"]
    fn both_directions_of_a_card_come_in_one_call_with_the_times_of_each() {
        let _alone = alone();
        let opened = (StreamRequest::output(choice(DEVICE)).with_input(choice(DEVICE)))
            .with_frames(FRAMES)
            .open()
            .unwrap();
        let format = *opened.format();
        let BufferFrames::Fixed(period) = format.frames else {
            panic!("{:?}", format.frames);
        };
        // No more than the card needs, where a bridge between two devices adds to it.
        assert_eq!(format.input.unwrap().latency, period);
        assert_eq!(format.output.unwrap().latency, 2 * period);

        let rate = format.sample_rate;
        let (heard, back) = mpsc::sync_channel(16);
        // The card may still hold what an earlier stream played.
        let written = Arc::new(AtomicBool::new(false));
        let pulsed = Arc::clone(&written);
        let listening = opened
            .start(move |block: &mut AudioBlock<'_>| {
                let input = block.input().unwrap();
                let pulse = (input.channel(1).unwrap().iter()).position(|sample| *sample > 0.25);
                if let Some(frame) = pulse.filter(|_| pulsed.load(Ordering::Relaxed)) {
                    let time = input.time();
                    let at = time.instant() + Duration::from_secs_f64(frame as f64 / rate);
                    let beside = input.channel(0).unwrap()[frame];
                    let _ = heard.try_send((at, time.is_measured(), beside));
                }
            })
            .unwrap();

        // Well past the start of the other stream.
        const PULSE: u64 = 24_010;
        let (sent, played) = mpsc::sync_channel(1);
        let playing = (StreamRequest::output(choice(OTHER)).with_frames(FRAMES))
            .open()
            .unwrap()
            .start(move |block: &mut AudioBlock<'_>| {
                let frame = PULSE.checked_sub(block.position());
                if let Some(frame) = frame.filter(|frame| *frame < block.frames() as u64) {
                    let after = Duration::from_secs_f64(frame as f64 / block.sample_rate());
                    let output = block.output().unwrap();
                    output.channel_mut(1).unwrap()[frame as usize] = 0.5;
                    written.store(true, Ordering::Relaxed);
                    let _ = sent.try_send(output.time().instant() + after);
                }
            })
            .unwrap();
        let played = played.recv_timeout(WAIT).unwrap();
        let (arrived, measured, beside) = back.recv_timeout(WAIT).unwrap();
        drop((listening.stop(), playing.stop()));
        assert!(measured);
        assert_eq!(beside, 0.0, "on the channel beside the pulse's");
        let off = (arrived.max(played) - arrived.min(played)).as_secs_f64() * rate;
        assert!(off < period as f64, "{off} frames from played to arrived");
    }

    #[test]
    #[ignore = "needs the snd-aloop card"]
    fn a_held_up_call_loses_nothing_until_the_card_has_no_more() {
        let _alone = alone();
        // One queued period is still to play as a call begins.
        held_up::loses_only_past_what_is_queued(
            &choice(DEVICE),
            FRAMES,
            [(0.5, false), (4.0, true)],
        );
    }

    #[test]
    #[ignore = "needs the snd-aloop card"]
    fn a_busy_card_is_listed_and_does_not_open() {
        let _alone = alone();
        let output = StreamRequest::output(choice(DEVICE));
        let listed = || {
            let mut devices = devices().unwrap().into_iter();
            devices.find(|device| device.id.as_str() == DEVICE).unwrap()
        };
        let free = listed();
        assert!(free.inputs > 0 && free.outputs > 0, "{free:?}");
        // The card's device takes several streams, 8 unless it was loaded for fewer.
        let mut streams = Vec::new();
        let refused = loop {
            match output.open() {
                Ok(opened) => streams.push(opened),
                Err(error) => break error,
            }
        };
        assert_eq!(refused, AudioError::Busy);
        assert!(!streams.is_empty());
        assert_eq!(listed(), free);
        let alone = backend::device(&choice(DEVICE), Direction::Output);
        assert_eq!(alone, Ok(Some(free)));
    }
}
