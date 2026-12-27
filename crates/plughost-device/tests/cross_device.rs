//! Measure the two-device stream in its own process. Another test can reconfigure
//! the loopback buffer or play on the default output whose clock we measure.
#![cfg(all(
    feature = "audio",
    any(target_os = "linux", target_os = "macos", windows)
))]

mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use plughost_device::audio::{AudioBlock, DeviceChoice, StreamRequest};
use support::{WAIT, default_output, loopback};

mod loopback_device {
    use super::*;

    /// A stream on two devices gets what the other device's input hears, at the time told of it, which
    /// a loopback makes the time it was played. The other output is the system's default, played
    /// silently. A loopback on Windows, or of a sound server on Linux, adds a delay it does not
    /// tell.
    #[test]
    #[ignore = "needs a loopback device, named by PLUGHOST_TEST_LOOPBACK"]
    fn the_input_of_another_device_than_the_output_comes_at_the_time_told() {
        let loopback = loopback();
        let output = DeviceChoice::Id(default_output().id);
        let opened = (StreamRequest::output(output).with_input(loopback.input.clone()))
            .with_frames(256)
            .open()
            .unwrap();
        let latency = opened.format().input.unwrap().latency;
        let rate = opened.format().sample_rate;
        let frames = opened.format().frames.max();
        let (heard, back) = mpsc::sync_channel(16);
        // A loopback may keep the end of what an earlier stream played and give it to the next one,
        // so what is loud before the pulse was written is not the pulse.
        let written = Arc::new(AtomicBool::new(false));
        let pulsed = Arc::clone(&written);
        let listening = opened
            .start(move |block: &mut AudioBlock<'_>| {
                if !pulsed.load(Ordering::Relaxed) {
                    return;
                }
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
                    let beside = input.channel(0).unwrap()[frame].abs();
                    let _ = heard.try_send((at, ago, input.time().is_measured(), beside));
                }
            })
            .unwrap();

        // Well past the start of the other stream's input.
        const PULSE: u64 = 24_010;
        let (sent, played) = mpsc::sync_channel(1);
        let playing = (StreamRequest::output(loopback.output.clone())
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
                written.store(true, Ordering::Relaxed);
                let _ = sent.try_send(output.time().instant() + length * frame as u32);
            }
        })
        .unwrap();
        let played = played.recv_timeout(WAIT).unwrap();
        let (arrived, ago, measured, beside) = back.recv_timeout(WAIT).unwrap();
        assert!(measured);
        assert!(beside < 0.01, "{beside} on the channel beside the pulse's");
        if !cfg!(target_os = "macos") {
            let after = arrived.saturating_duration_since(played);
            let before = played.saturating_duration_since(arrived);
            // A sound server's loopback hands on a period at once, which its input takes to have
            // come in while the period before played.
            let early = if cfg!(target_os = "linux") { frames } else { 0 };
            let before = before.as_secs_f64() * rate;
            assert!(before < early as f64 + 2.0, "{before} frames too early");
            assert!(after < Duration::from_millis(100), "{after:?} late");
            assert_eq!(listening.xruns(), 0);
            drop((listening.stop(), playing.stop()));
            return;
        }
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
}
