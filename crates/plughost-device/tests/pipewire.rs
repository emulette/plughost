//! Audio through PipeWire, on devices that each test makes and takes away: a cable, whose output
//! nobody hears.
#![cfg(all(feature = "audio", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use plughost_device::AudioError;
use plughost_device::audio::{
    AudioBlock, AudioCallback, DeviceChoice, DeviceId, Direction, OpenStream, Stream, StreamChange,
    StreamRequest,
};

/// How long a test waits for what it expects before it fails.
const WAIT: Duration = Duration::from_secs(10);

mod pipewire_device {
    use super::*;

    /// A program, which runs until it is dropped.
    struct Program(Child);

    impl Drop for Program {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A cable of two channels, there until it is dropped.
    struct Cable {
        output: DeviceId,
        /// Where what the output plays comes back.
        input: DeviceId,
        _program: Program,
    }

    impl Cable {
        fn new(name: &str) -> Cable {
            let name = format!("plughost-device-{name}-{}", std::process::id());
            let (output, input) = (format!("{name}-in"), format!("{name}-out"));
            let program = Command::new("pw-loopback")
                .args(["--channels", "2", "--name", &name])
                .arg(format!(
                    "--capture-props=media.class=Audio/Sink node.name={output}"
                ))
                .arg(format!(
                    "--playback-props=media.class=Audio/Source node.name={input}"
                ))
                .stdin(Stdio::null())
                .spawn()
                .unwrap();
            Cable {
                output: DeviceId::new(output),
                input: DeviceId::new(input),
                _program: Program(program),
            }
        }

        fn open(&self, frames: usize) -> OpenStream {
            let output = DeviceChoice::Id(self.output.clone());
            Cable::open_as(&StreamRequest::output(output).with_frames(frames))
        }

        /// Opens `request` once the session lists its devices, which it does a moment after they
        /// are made.
        fn open_as(request: &StreamRequest) -> OpenStream {
            let limit = Instant::now() + WAIT;
            loop {
                match request.open() {
                    Ok(opened) => return opened,
                    Err(error) => {
                        assert_eq!(error, AudioError::NoDevice);
                        assert!(Instant::now() < limit, "the cable is not listed");
                    }
                }
                std::thread::park_timeout(Duration::from_millis(10));
            }
        }
    }

    #[test]
    #[ignore = "needs PipeWire, WirePlumber and their command line tools"]
    fn a_device_that_leaves_calls_no_more_and_gives_the_callback_back() {
        let cable = Cable::new("leaves");
        let (called, running) = mpsc::sync_channel(1);
        let count = move |block: &mut AudioBlock<'_>| {
            let _ = called.try_send(block.generation());
        };
        let stream = cable.open(256).start(count).unwrap();
        running.recv_timeout(WAIT).unwrap();
        let opened = cable.open(256);
        drop(cable);
        assert_eq!(
            stream.next_change(WAIT),
            Some(StreamChange::Disconnected(Direction::Output))
        );
        // A call under way as the device left may still end.
        std::thread::park_timeout(Duration::from_millis(100));
        let calls = stream.callbacks();
        assert_eq!(stream.next_change(Duration::from_millis(100)), None);
        assert_eq!(stream.callbacks(), calls);
        let refused = opened.start(stream.stop()).unwrap_err();
        assert_eq!(*refused.error(), AudioError::Disconnected);
    }

    #[test]
    #[ignore = "needs PipeWire, WirePlumber and their command line tools"]
    fn an_input_that_the_output_feeds_hears_it_at_the_time_told() {
        const EVERY: u64 = 12_000;
        let cable = Cable::new("both-ends");
        let output = DeviceChoice::Id(cable.output.clone());
        let input = DeviceChoice::Id(cable.input.clone());
        let request = StreamRequest::output(output).with_input(input);
        let (heard, pulses) = mpsc::sync_channel(1);
        let mut played = None;
        let stream = Cable::open_as(&request.with_frames(256))
            .start(move |block: &mut AudioBlock<'_>| {
                let rate = block.sample_rate();
                let at = |start: Instant, frame: usize| {
                    start + Duration::from_secs_f64(frame as f64 / rate)
                };
                let input = block.input().unwrap();
                let mut samples = input.channel(0).unwrap().iter();
                if let Some(frame) = samples.position(|sample| *sample > 0.25)
                    && let Some(played) = played.take()
                {
                    let _ = heard.try_send((played, at(input.time().instant(), frame), rate));
                }
                let before = (block.position() % EVERY) as usize;
                if before < block.frames() {
                    let frame = block.frames() - 1 - before;
                    let output = block.output().unwrap();
                    output.channel_mut(0).unwrap()[frame] = 0.5;
                    played = Some(at(output.time().instant(), frame));
                }
            })
            .unwrap();
        let (played, came, rate) = pulses.recv_timeout(WAIT).unwrap();
        let off = came.max(played) - came.min(played);
        assert!(off.as_secs_f64() * rate < 4.0, "{off:?} off");
        drop(stream.stop());
    }

    /// The other stream has a connection of its own, which is all the graph knows a program by.
    #[test]
    #[ignore = "needs PipeWire, WirePlumber and their command line tools"]
    fn calls_are_shorter_while_another_stream_asks_for_it() {
        const FRAMES: usize = 1024;
        const FEWER: usize = 128;
        let cable = Cable::new("shares");
        let opened = cable.open(FRAMES);
        let (seen, blocks) = mpsc::channel();
        let stream = opened
            .start(move |block: &mut AudioBlock<'_>| {
                let _ = seen.send(block.frames());
            })
            .unwrap();
        let wait_for = |shorter: bool| {
            let limit = Instant::now() + WAIT;
            while (blocks.recv_timeout(WAIT).unwrap() <= FEWER) != shorter {
                assert!(Instant::now() < limit, "shorter calls: {}", !shorter);
            }
        };
        wait_for(false);
        let other = cable.open(FEWER);
        wait_for(true);
        drop(other);
        wait_for(false);
        assert_eq!(stream.next_change(Duration::ZERO), None);
        drop(stream.stop());
    }

    #[test]
    #[ignore = "needs PipeWire, WirePlumber and their command line tools"]
    fn what_a_held_up_call_misses_is_left_out_of_the_position() {
        const HELD: usize = 20;
        const PERIODS: f64 = 4.0;
        let cable = Cable::new("held-up");
        let (seen, blocks) = mpsc::sync_channel(2);
        let mut calls = 0;
        let stream = cable
            .open(256)
            .start(move |block: &mut AudioBlock<'_>| {
                let began = Instant::now();
                calls += 1;
                if calls == HELD || calls == HELD + 1 {
                    let plays = block.output().unwrap().time().instant();
                    let _ = seen.try_send((block.position(), plays, block.is_discontinuity()));
                }
                let period = block.frames() as f64 / block.sample_rate();
                while calls == HELD && began.elapsed().as_secs_f64() < PERIODS * period {
                    std::hint::spin_loop();
                }
            })
            .unwrap();
        let rate = stream.format().sample_rate;
        let (position, plays, _) = blocks.recv_timeout(WAIT).unwrap();
        let (next, later, lost) = blocks.recv_timeout(WAIT).unwrap();
        assert!(lost);
        // A busy machine may hold up others.
        assert!(stream.xruns() >= 1);
        drop(stream.stop());
        let moved = (next - position) as f64;
        // The cycle that is due as the held up call ends may not have begun yet.
        assert!(moved >= (PERIODS - 1.0) * 256.0, "{moved} frames");
        let played = later.duration_since(plays).as_secs_f64() * rate;
        assert!((played - moved).abs() < 26.0, "{moved} in {played} frames");
    }

    /// Writes a tone at half of full scale that lasts longer than the test, and returns its path.
    fn tone() -> PathBuf {
        const RATE: u32 = 8_000;
        const SECONDS: u32 = 60;
        let samples = (0..RATE * SECONDS).map(|frame| match frame % 8 < 4 {
            true => i16::MAX / 2,
            false => -i16::MAX / 2,
        });
        let samples: Vec<u8> = samples.flat_map(i16::to_le_bytes).collect();
        let length = samples.len() as u32;
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + length).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend(RATE.to_le_bytes());
        wav.extend((2 * RATE).to_le_bytes());
        wav.extend(b"\x02\0\x10\0data");
        wav.extend(length.to_le_bytes());
        wav.extend(samples);
        let path =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tone-{}.wav", std::process::id()));
        std::fs::write(&path, wav).unwrap();
        path
    }

    /// The devices that streams were told to be on.
    fn targets() -> Vec<String> {
        let told = Command::new("pw-metadata").output().unwrap();
        assert!(told.status.success());
        let told = String::from_utf8(told.stdout).unwrap();
        let targets = told.lines().filter(|line| line.contains("target.object"));
        targets.map(str::to_owned).collect()
    }

    /// Records from `request`, and tells of each call whether it had a loud sample.
    fn record(request: &StreamRequest) -> (Stream<impl AudioCallback>, mpsc::Receiver<bool>) {
        let (sent, heard) = mpsc::channel();
        let stream = Cable::open_as(request)
            .start(move |block: &mut AudioBlock<'_>| {
                let samples = block.input().unwrap().channel(0).unwrap();
                let _ = sent.send(samples.iter().any(|sample| sample.abs() > 0.25));
            })
            .unwrap();
        (stream, heard)
    }

    /// Waits until enough calls in a row for a tenth of a second were loud, or silent.
    fn wait_until(heard: &mpsc::Receiver<bool>, loud: bool, what: &str) {
        const CALLS: usize = 20;
        let limit = Instant::now() + WAIT;
        let mut row = 0;
        while row < CALLS {
            assert!(Instant::now() < limit, "{what} is not loud: {loud}");
            let is = heard.recv_timeout(WAIT).unwrap() == loud;
            row = if is { row + 1 } else { 0 };
        }
    }

    /// The player's session manager is told not to store where it plays, nor to restore it from
    /// what a person did.
    #[test]
    #[ignore = "needs PipeWire, WirePlumber and their command line tools"]
    fn a_program_that_comes_while_others_are_muted_is_heard_on_its_device_only_after() {
        let cable = Cable::new("muted");
        let input = DeviceChoice::Id(cable.input.clone());
        let (listening, played) = record(&StreamRequest::input(input).with_frames(256));
        let sound = DeviceChoice::SystemSound { muted: true };
        let (tone, before) = (tone(), targets());
        let (stream, heard) = record(&StreamRequest::input(sound).with_frames(256));
        let player = Command::new("pw-play")
            .args(["--target", cable.output.as_str()])
            .args(["--properties", "{ state.restore-target = false }"])
            .arg(&tone)
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let _player = Program(player);
        wait_until(&heard, true, "the program in the stream");
        std::fs::remove_file(tone).unwrap();
        wait_until(&played, false, "its device");
        assert_ne!(targets(), before);
        drop(stream.stop());
        wait_until(&played, true, "its device after the stream");
        assert_eq!(targets(), before);
        drop(listening.stop());
    }
}
