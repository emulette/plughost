//! Audio through the system's devices, which plays nothing but silence on those people hear: the
//! default output, and a loopback device, which gives back what it plays.
#![cfg(all(
    feature = "audio",
    any(target_os = "linux", target_os = "macos", windows)
))]

#[cfg(windows)]
#[path = "support/held_up.rs"]
mod held_up;
mod support;

use std::sync::mpsc;

use plughost_device::AudioError;
use plughost_device::audio::{AudioBlock, BufferFrames, DeviceChoice, DeviceId, StreamRequest};
use support::{WAIT, alone, default_output, loopback};

mod loopback_device {
    use super::*;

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
        use std::time::Instant;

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

    /// The program that records is this test again, which `PLUGHOST_TEST_RECORD` tells to. The one
    /// that plays has to be the first, as Windows leaves out what a process's children play too.
    #[test]
    #[ignore = "needs a loopback device, named by PLUGHOST_TEST_LOOPBACK, and permission to record the system's sound"]
    fn the_system_s_sound_is_what_other_programs_play_without_this_one_s() {
        use plughost_device::audio::devices;
        use std::process::Command;

        const RECORD: &str = "PLUGHOST_TEST_RECORD";
        const THEIRS: f64 = 1_000.0;
        const OURS: f64 = 3_000.0;
        let loopback = loopback();
        if std::env::var_os(RECORD).is_none() {
            let stream = (StreamRequest::output(loopback.output.clone())
                .open()
                .unwrap())
            .start(|block: &mut AudioBlock<'_>| play_tone(block, THEIRS))
            .unwrap();
            let recorded = Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact"])
                .arg("loopback_device::the_system_s_sound_is_what_other_programs_play_without_this_one_s")
                .env(RECORD, "1")
                .status()
                .unwrap();
            let _ = stream.stop();
            assert!(recorded.success(), "the program that records failed");
            return;
        }
        // The names of ALSA's PCMs have their arguments after a colon. It does not have the sound.
        let alsa = cfg!(target_os = "linux")
            && matches!(&loopback.output, DeviceChoice::Id(id) if id.as_str().contains(':'));
        for muted in [false, true] {
            let sound = DeviceChoice::SystemSound { muted };
            let opened = (StreamRequest::output(loopback.output.clone()).with_input(sound))
                .with_frames(256)
                .open();
            if alsa || muted && cfg!(windows) {
                assert_eq!(opened.unwrap_err(), AudioError::Unsupported);
                continue;
            }
            let opened = opened.unwrap();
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
            let played = (StreamRequest::input(loopback.input.clone()).open().unwrap())
                .start(move |block: &mut AudioBlock<'_>| {
                    let _ = sent.send(block.input().unwrap().channel(0).unwrap().to_vec());
                })
                .unwrap();
            let (ours, theirs) = wait_for(&heard, OURS, THEIRS);
            assert!(ours > 0.2, "{ours} of this program's tone");
            assert_eq!(theirs < 0.01, muted, "{theirs} of the other program's tone");
            drop((played.stop(), stream.stop()));
        }
    }

    /// The loopback, as the other tests of it wait while its calls have other frames than theirs.
    #[test]
    #[ignore = "needs a loopback device, named by PLUGHOST_TEST_LOOPBACK"]
    fn a_device_asked_for_too_few_or_too_many_frames_calls_with_the_nearest_it_can() {
        let loopback = loopback();
        let [fewest, most] = [1, 65_536].map(|asked| {
            let opened = (StreamRequest::output(loopback.output.clone()).with_frames(asked))
                .open()
                .unwrap();
            let frames = opened.format().frames;
            let (seen, blocks) = mpsc::sync_channel(64);
            let stream = opened
                .start(move |block: &mut AudioBlock<'_>| {
                    let _ = seen.try_send(block.frames());
                })
                .unwrap();
            // The longest take more than a second each.
            for _ in 0..4 {
                let seen = blocks.recv_timeout(WAIT).unwrap();
                match frames {
                    BufferFrames::Fixed(fixed) => assert_eq!(seen, fixed),
                    most => assert!(seen <= most.max(), "{seen} frames of {most:?}"),
                }
            }
            drop(stream.stop());
            frames.max()
        });
        assert!(fewest <= most, "{fewest} and {most} frames");
    }
}

mod output_device {
    use super::*;

    #[test]
    fn a_device_that_is_not_there_does_not_open() {
        let missing = DeviceChoice::Id(DeviceId::new("plughost-device no such device"));
        let opened = StreamRequest::output(missing).open();
        assert_eq!(opened.unwrap_err(), AudioError::NoDevice);
    }

    #[test]
    #[ignore = "needs an audio output device"]
    fn the_default_output_calls_at_the_format_it_was_opened_with_and_follows_its_clock() {
        // With PipeWire, the times of an output shift as another stream starts to record what the
        // system plays.
        let _alone = alone();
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
        // ALSA's plug-in for PulseAudio may tell a period too much delay in the first call, which the
        // times give back bit by bit in those that follow. On Windows a driver's clock may run ahead as
        // the stream starts and slow until it is right: a Focusrite interface's was within 5% after
        // some 40 calls and within about 2% after 100.
        let settled = if cfg!(target_os = "linux") {
            16
        } else if cfg!(windows) {
            100
        } else {
            0
        };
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
                time.is_measured() && time.instant() >= *start,
                "block {index}"
            );
            if !lost {
                assert_eq!(*next, position + *frames as u64);
            }
            if !lost && index >= settled {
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

    /// Windows now and then holds up the audio threads of all programs for longer than a period.
    #[test]
    #[cfg(windows)]
    #[ignore = "needs an audio output device"]
    fn a_call_held_up_for_longer_than_a_period_loses_nothing_until_the_device_has_no_more() {
        // The engine holds a period beside those queued, so nearly two are still to play as a call
        // begins.
        held_up::loses_only_past_what_is_queued(
            &DeviceChoice::Id(default_output().id),
            256,
            [(1.7, false), (4.0, true)],
        );
    }
}
