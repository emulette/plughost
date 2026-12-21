//! The preview: the target's file being listened to, played through the session's chain at real-time pace as a plugin
//! processing processes it. A thread stands in for an audio device: each quantum (10 ms at the file's rate) it hands
//! the realtime endpoint the next stretch of the file, or silence while stopped, and passes what the chain gives on as
//! 16-bit interleaved stereo at 48 kHz, two channels averaged when the audio asks for a mono output; a mono output
//! plays on both sides. Nothing
//! here waits for the helper's main thread, so dialogs, menus and panels in the editor do not stop the sound.
//!
//! What plays (the file and where in it, playing, loop, the whole chain's bypass) is the session's [`Playback`],
//! which outlives each thread: a chain change ends the thread and starts another for the chain it then has, and
//! playing goes on where it was.
//!
//! The chain's output trails its input by the endpoint's whole latency. So after the file's end the thread hands on
//! that much silence before the pass ends, the bypassed sound is the input delayed as much, and the position told is
//! what is heard. Playing from the file's start, and each loop back to it, resets the plugins first, so no tail of
//! an earlier pass is heard; the chain's thread does the reset when the thread asks for it.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use plughost::{BlockContext, Events, RealtimeEndpoint};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Indexing, Resampler};

use crate::errors::{self, ChangeError};
use crate::locks;
use crate::wire::{ToViewer, TransportTold};

/// The rate the viewer plays at.
pub const BROWSER_RATE: u32 = 48_000;
/// The first byte of a preview block on the `audio` channel.
const AUDIO_BLOCK: u8 = 2;
/// Quanta a second.
const QUANTA_PER_SECOND: u32 = 100;
/// How many quanta the thread may fall behind before it starts its pace again from now.
const MOST_QUANTA_BEHIND: u32 = 10;
/// How often the position is told while playing, in quanta.
const TELL_EVERY: u32 = 25;

/// The frames of a quantum at `rate`: 10 ms, rounded.
pub fn quantum(rate: u32) -> usize {
    (rate as usize).div_ceil(QUANTA_PER_SECOND as usize)
}

/// What a session's preview plays: one file, at the rate and in the channels the chain is prepared with for it.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewAudio {
    /// What the file is to the application, which viewers are told.
    pub(crate) id: String,
    pub(crate) rate: u32,
    /// The file, then any room for the plugins' tail, each channel as long.
    pub(crate) channels: Vec<Vec<f32>>,
    /// The frames of the file itself.
    pub(crate) end: usize,
    /// Whether two channels out are heard averaged to one.
    pub(crate) mono_output: bool,
}

impl PreviewAudio {
    /// The file `id` at `rate` frames a second, whose first `end` frames are the file itself and the rest room for
    /// the plugins' tail. `id` is what the file is to the application, which viewers are told. The chain is prepared
    /// for its channels: one or two, which a session refuses others of when it plays the file.
    ///
    /// # Errors
    ///
    /// Fails with [`ChangeError::Audio`] when there is no channel, the channels are of different lengths, `rate` is
    /// 0, or `end` is past the channels' end.
    pub fn new(
        id: String,
        rate: u32,
        channels: Vec<Vec<f32>>,
        end: usize,
    ) -> Result<Self, ChangeError> {
        let length = channels.first().map(Vec::len).ok_or(ChangeError::Audio)?;
        if rate == 0 || end > length || channels.iter().any(|channel| channel.len() != length) {
            return Err(ChangeError::Audio);
        }
        Ok(Self {
            id,
            rate,
            channels,
            end,
            mono_output: false,
        })
    }

    /// The same audio, with two channels out heard averaged to one when `mono_output` is set.
    #[must_use]
    pub fn with_mono_output(mut self, mono_output: bool) -> Self {
        self.mono_output = mono_output;
        self
    }

    /// The frames the preview plays of it: the file and the room for the tail.
    pub fn length(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }
}

/// What the preview plays and how; the session's, shared with the preview thread.
#[derive(Debug)]
pub struct Playback {
    pub audio: Arc<PreviewAudio>,
    /// Which file of the target it is, and how many files the target holds.
    pub index: usize,
    pub files: usize,
    /// The next frame of the file to hand the chain.
    position: usize,
    /// The frame being heard.
    heard: usize,
    playing: bool,
    looping: bool,
    bypass: bool,
    /// Frames of silence still to hand the chain after the file's end before its output has played out.
    draining: Option<usize>,
    /// The plugins are to be reset before the file is handed on.
    reset: bool,
}

impl Playback {
    /// `audio` stopped at its start, without loop or bypass.
    pub fn new(audio: Arc<PreviewAudio>, index: usize, files: usize) -> Self {
        Self {
            audio,
            index,
            files,
            position: 0,
            heard: 0,
            playing: false,
            looping: false,
            bypass: false,
            draining: None,
            reset: false,
        }
    }

    /// Plays from the position; from the file's start, after a reset.
    pub fn play(&mut self) {
        if !self.playing {
            self.playing = true;
            self.reset = self.position == 0;
        }
    }

    /// Stops where it is heard, which playing goes on from.
    pub fn stop(&mut self) {
        self.playing = false;
        self.draining = None;
        self.reset = false;
        self.position = self.heard;
    }

    /// Moves to `seconds` into the file, its start or the end of what plays at most.
    pub fn seek(&mut self, seconds: f64) {
        let frame = (seconds.max(0.0) * f64::from(self.audio.rate)) as usize;
        self.position = frame.min(self.audio.length());
        self.heard = self.position;
        self.draining = None;
        self.reset = self.playing && self.position == 0;
    }

    pub fn set_loop(&mut self, looping: bool) {
        self.looping = looping;
    }

    pub fn set_bypass(&mut self, bypass: bool) {
        self.bypass = bypass;
    }

    /// Plays `audio` from its start from now on, playing or stopped as before.
    pub fn replace(&mut self, audio: Arc<PreviewAudio>, index: usize, files: usize) {
        self.audio = audio;
        self.index = index;
        self.files = files;
        self.position = 0;
        self.heard = 0;
        self.draining = None;
        self.reset = self.playing;
    }

    /// Notes that the file is now the file `index` of a target of `files`.
    pub fn moved(&mut self, index: usize, files: usize) {
        self.index = index;
        self.files = files;
    }

    /// The `transport` message that tells viewers where the preview stands, in seconds of the file.
    pub fn message(&self) -> ToViewer {
        let rate = f64::from(self.audio.rate);
        ToViewer::Transport {
            transport: TransportTold {
                file: self.index,
                id: self.audio.id.clone(),
                files: self.files,
                position: self.heard as f64 / rate,
                length: self.audio.length() as f64 / rate,
                end: self.audio.end as f64 / rate,
                playing: self.playing,
                looping: self.looping,
                bypass: self.bypass,
            },
        }
    }

    /// Fills `input` with the next quantum to hand the chain and moves on, given the endpoint's whole `latency`.
    /// Returns whether the pass ended, which stops the preview or loops it back to the start.
    fn advance(&mut self, input: &mut [Vec<f32>], latency: usize) -> bool {
        for channel in input.iter_mut() {
            channel.fill(0.0);
        }
        if !self.playing || self.reset {
            return false;
        }
        let quantum = input.first().map_or(0, Vec::len);
        let length = self.audio.length();
        let ended = match self.draining {
            None => {
                let end = (self.position + quantum).min(length);
                for (channel, source) in input.iter_mut().zip(&self.audio.channels) {
                    channel[..end - self.position].copy_from_slice(&source[self.position..end]);
                }
                self.position = end;
                if end == length {
                    self.draining = Some(latency);
                }
                self.heard = end.saturating_sub(latency);
                false
            }
            Some(left) => {
                let left = left.saturating_sub(quantum);
                self.draining = Some(left);
                self.heard = length - left.min(length);
                left == 0
            }
        };
        if ended {
            self.position = 0;
            self.heard = 0;
            self.draining = None;
            if self.looping {
                self.reset = true;
            } else {
                self.playing = false;
            }
        }
        ended
    }
}

pub type SharedPlayback = Arc<Mutex<Playback>>;

/// What the preview thread and the chain's thread share about the endpoint: its whole latency in frames, which the
/// chain's thread sets on each start and reset, and the preview thread's ask for a reset, which the chain's thread
/// clears once the plugins are reset.
#[derive(Debug, Default)]
pub struct Timing {
    pub latency: AtomicUsize,
    pub reset_wanted: AtomicBool,
}

/// The chain as prepared for the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prepared {
    pub rate: u32,
    pub inputs: usize,
    pub outputs: usize,
}

/// The preview's sound on its way to the viewer: stereo, resampled to 48 kHz when the chain runs at another rate.
struct ToBrowser {
    resampler: Option<Fft<f32>>,
    pending: Vec<Vec<f32>>,
}

/// Why the preview's sound could not be resampled for the viewer.
#[derive(Debug)]
pub struct ResampleError(String);

impl fmt::Display for ResampleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ResampleError {}

impl ToBrowser {
    fn new(rate: u32, quantum: usize) -> Result<Self, ResampleError> {
        let resampler = if rate == BROWSER_RATE {
            None
        } else {
            let made = Fft::<f32>::new(
                rate as usize,
                BROWSER_RATE as usize,
                quantum,
                2,
                FixedSync::Input,
            );
            Some(made.map_err(|error| ResampleError(error.to_string()))?)
        };
        Ok(Self {
            resampler,
            pending: vec![Vec::new(), Vec::new()],
        })
    }

    /// The 16-bit interleaved stereo at 48 kHz of `stereo`, as much as is ready.
    fn pcm(&mut self, stereo: &[Vec<f32>]) -> Result<Vec<u8>, ResampleError> {
        let Some(resampler) = &mut self.resampler else {
            return Ok(interleaved(stereo, stereo[0].len()));
        };
        for (pending, channel) in self.pending.iter_mut().zip(stereo) {
            pending.extend_from_slice(channel);
        }
        let error = |error: &dyn fmt::Display| ResampleError(error.to_string());
        let mut pcm = Vec::new();
        while self.pending[0].len() >= resampler.input_frames_next() {
            let frames = self.pending[0].len();
            let capacity = resampler.output_frames_next();
            let mut output = vec![vec![0.0f32; capacity]; 2];
            let input =
                SequentialSliceOfVecs::new(&self.pending, 2, frames).map_err(|e| error(&e))?;
            let mut adapter =
                SequentialSliceOfVecs::new_mut(&mut output, 2, capacity).map_err(|e| error(&e))?;
            let (read, written) = resampler
                .process_into_buffer(&input, &mut adapter, Some(&Indexing::default()))
                .map_err(|e| error(&e))?;
            for pending in &mut self.pending {
                pending.drain(..read);
            }
            pcm.extend(interleaved(&output, written));
        }
        Ok(pcm)
    }
}

/// A message on the `audio` channel: its kind, then the preview's sound as `pcm` holds it, 16-bit little-endian
/// interleaved stereo at 48 kHz. The channel is unordered and never retransmits, and blocks carry no sequence
/// number: a viewer plays them as they come.
pub fn audio_block(pcm: &[u8]) -> Vec<u8> {
    let mut block = Vec::with_capacity(pcm.len() + 1);
    block.push(AUDIO_BLOCK);
    block.extend_from_slice(pcm);
    block
}

/// The first `frames` frames of two channels as 16-bit little-endian interleaved samples.
fn interleaved(stereo: &[Vec<f32>], frames: usize) -> Vec<u8> {
    let mut pcm = Vec::with_capacity(frames * 4);
    for frame in 0..frames {
        for channel in stereo {
            let sample = (channel[frame].clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
            pcm.extend_from_slice(&sample.to_le_bytes());
        }
    }
    pcm
}

/// `channels` as `audio` asks them heard: two averaged to one for a mono output, and one on both sides.
fn heard_as(channels: &[Vec<f32>], audio: &PreviewAudio) -> Vec<Vec<f32>> {
    match channels {
        [mono] => vec![mono.clone(), mono.clone()],
        [left, right] if audio.mono_output => {
            let averaged: Vec<f32> = left
                .iter()
                .zip(right)
                .map(|(left, right)| (left + right) / 2.0)
                .collect();
            vec![averaged.clone(), averaged]
        }
        _ => channels.to_vec(),
    }
}

/// The frames of a delay of `latency` on `channels` channels that fit in the chain's alignment
/// budget, [`plughost::MAX_ALIGNMENT_BYTES`].
fn held(channels: usize, latency: usize) -> usize {
    latency.min(plughost::MAX_ALIGNMENT_BYTES / size_of::<f32>() / channels.max(1))
}

/// The input as it was the endpoint's whole latency ago, for the bypassed sound.
struct Delay {
    channels: Vec<VecDeque<f32>>,
}

impl Delay {
    /// A delay of `latency` frames on `channels` channels. The plugins report the latency, so the
    /// storage is held to the chain's own alignment budget: a longer latency delays the bypassed
    /// sound by less.
    fn new(channels: usize, latency: usize) -> Self {
        let latency = held(channels, latency);
        Self {
            channels: (0..channels)
                .map(|_| std::iter::repeat_n(0.0, latency).collect())
                .collect(),
        }
    }

    /// Takes `input` in and gives what came in the latency before.
    fn delayed(&mut self, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
        self.channels
            .iter_mut()
            .zip(input)
            .map(|(line, channel)| {
                line.extend(channel);
                line.drain(..channel.len()).collect()
            })
            .collect()
    }
}

/// The preview thread; dropping it stops and joins the thread.
pub struct Preview {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Where the preview thread sends what it makes.
pub struct Sinks {
    /// Each stretch of 16-bit interleaved stereo at 48 kHz.
    pub audio: Box<dyn Fn(Vec<u8>) + Send>,
    /// The `transport` message, when the preview stopped or looped by itself and every so often while it plays.
    pub transport: Box<dyn Fn(ToViewer) + Send>,
}

impl Preview {
    /// Plays the session's playback through `endpoint`, whose chain is `prepared`.
    pub fn start(
        endpoint: RealtimeEndpoint,
        prepared: Prepared,
        playback: SharedPlayback,
        timing: Arc<Timing>,
        sinks: Sinks,
    ) -> io::Result<Self> {
        let quantum = quantum(prepared.rate);
        let browser = ToBrowser::new(prepared.rate, quantum)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("preview".to_owned())
            .spawn(move || {
                let player = Player {
                    endpoint,
                    prepared,
                    quantum,
                    playback,
                    timing,
                    browser,
                    sinks,
                };
                player.run(&stopping);
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("{}", errors::PREVIEW_PANICKED);
        }
    }
}

/// What a quantum sends the viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sound {
    Nothing,
    Silence,
    /// The chain's output, or the bypassed input.
    Chain,
}

struct Player {
    endpoint: RealtimeEndpoint,
    prepared: Prepared,
    quantum: usize,
    playback: SharedPlayback,
    timing: Arc<Timing>,
    browser: ToBrowser,
    sinks: Sinks,
}

impl Player {
    fn run(mut self, stop: &AtomicBool) {
        let quantum = self.quantum;
        let mut input = vec![vec![0.0f32; quantum]; self.prepared.inputs];
        let mut output = vec![vec![0.0f32; quantum]; self.prepared.outputs];
        let none = Events::new();
        let mut produced = Events::for_block();
        let mut delay = self.timing.latency.load(Ordering::Relaxed);
        let mut dry = Delay::new(self.prepared.inputs, delay);
        let mut wet = 1.0f32;
        let mut quanta = 0u32;
        // Whether a reset was asked for that the chain's thread has not done yet.
        let mut asked = false;
        let period = Duration::from_secs_f64(quantum as f64 / f64::from(self.prepared.rate));
        let mut next = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            // The chain's thread sets the latency before it clears the ask.
            let done = asked && !self.timing.reset_wanted.load(Ordering::Acquire);
            if done {
                asked = false;
            }
            let latency = self.timing.latency.load(Ordering::Relaxed);
            if latency != delay {
                // A reset applied a latency a plugin announced.
                delay = latency;
                dry = Delay::new(self.prepared.inputs, delay);
            }
            let (audio, sound, bypass, told) = {
                let mut playback = locks::lock(&self.playback);
                if playback.reset {
                    if done {
                        playback.reset = false;
                        dry = Delay::new(self.prepared.inputs, latency);
                    } else if !asked {
                        self.timing.reset_wanted.store(true, Ordering::Relaxed);
                        asked = true;
                    }
                }
                let ended = playback.advance(&mut input, latency);
                quanta = quanta.wrapping_add(1);
                let told = (ended || (playback.playing && quanta.is_multiple_of(TELL_EVERY)))
                    .then(|| playback.message());
                // Waiting for a reset, silence keeps the viewer's sound going without what the plugins still hold.
                let sound = match (playback.playing, playback.reset) {
                    (true, true) => Sound::Silence,
                    (true, false) => Sound::Chain,
                    (false, _) if ended => Sound::Chain,
                    (false, _) => Sound::Nothing,
                };
                (Arc::clone(&playback.audio), sound, playback.bypass, told)
            };
            if let Some(message) = told {
                (self.sinks.transport)(message);
            }
            let inputs: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
            let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
            produced.clear();
            let processed = self.endpoint.process_audio_f32(
                &BlockContext::new(quantum),
                &inputs,
                &mut outputs,
                &[],
                &none,
                &mut produced,
            );
            if processed.is_err() {
                for channel in &mut output {
                    channel.fill(0.0);
                }
            }
            let delayed = dry.delayed(&input);
            let to = if bypass { 0.0 } else { 1.0 };
            let mixed = match sound {
                Sound::Nothing => None,
                Sound::Silence => Some(vec![vec![0.0f32; quantum]; 2]),
                Sound::Chain => {
                    let mut mixed = heard_as(&output, &audio);
                    let original = heard_as(&delayed, &audio);
                    for frame in 0..quantum {
                        let gain = wet + (to - wet) * (frame + 1) as f32 / quantum as f32;
                        for (side, original) in mixed.iter_mut().zip(&original) {
                            side[frame] = side[frame] * gain + original[frame] * (1.0 - gain);
                        }
                    }
                    Some(mixed)
                }
            };
            wet = to;
            if let Some(mixed) = mixed {
                match self.browser.pcm(&mixed) {
                    Ok(pcm) if !pcm.is_empty() => (self.sinks.audio)(pcm),
                    Ok(_) => {}
                    Err(error) => tracing::warn!(%error, "{}", errors::NOT_RESAMPLED),
                }
            }
            next += period;
            let now = Instant::now();
            if next > now {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the preview is paced at the audio rate"
                )]
                thread::sleep(next - now);
            } else if now - next > period * MOST_QUANTA_BEHIND {
                // The Mac stalled: the pace starts again from now.
                next = now;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::contract;

    fn audio(frames: usize, padding: usize) -> Arc<PreviewAudio> {
        audio_as(frames, padding, false)
    }

    /// A mono file at 100 Hz of `frames` frames, each frame its own index, with `padding` frames of tail room.
    fn audio_as(frames: usize, padding: usize, mono_output: bool) -> Arc<PreviewAudio> {
        let mut samples: Vec<f32> = (0..frames).map(|frame| frame as f32).collect();
        samples.resize(frames + padding, 0.0);
        Arc::new(
            PreviewAudio::new("a".to_owned(), 100, vec![samples], frames)
                .expect("preview audio")
                .with_mono_output(mono_output),
        )
    }

    fn quanta(playback: &mut Playback, latency: usize) -> Vec<(Vec<f32>, bool)> {
        let mut handed = Vec::new();
        for _ in 0..8 {
            let mut input = vec![vec![0.0; 4]];
            let ended = playback.advance(&mut input, latency);
            handed.push((input.remove(0), ended));
            if ended {
                break;
            }
        }
        handed
    }

    #[test]
    fn the_viewer_gets_blocks_of_16_bit_little_endian_interleaved_stereo() {
        let mut browser = ToBrowser::new(BROWSER_RATE, 2).expect("no resampler");
        let pcm = browser
            .pcm(&[vec![0.5, -1.0], vec![-0.5, 2.0]])
            .expect("the sound");

        let samples = [16_383_i16, -16_383, -32_767, 32_767];
        let mut expected = vec![2];
        expected.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        assert_eq!(audio_block(&pcm), expected);
    }

    #[test]
    fn sound_at_another_rate_reaches_the_viewer_at_48_khz() {
        let mut browser = ToBrowser::new(44_100, 441).expect("a resampler");
        let mut frames = 0;
        for _ in 0..100 {
            let pcm = browser
                .pcm(&[vec![0.25; 441], vec![-0.25; 441]])
                .expect("the sound");
            frames += pcm.len() / 4;
        }
        assert_eq!(frames, 48_000);
    }

    #[test]
    fn a_pass_hands_on_the_file_then_silence_for_the_latency_and_stops() {
        let mut playback = Playback::new(audio(6, 0), 0, 1);
        playback.play();
        // The reset a pass from the start asks for is done.
        playback.reset = false;

        let handed = quanta(&mut playback, 4);

        assert_eq!(
            handed,
            vec![
                (vec![0.0, 1.0, 2.0, 3.0], false),
                (vec![4.0, 5.0, 0.0, 0.0], false),
                (vec![0.0; 4], true),
            ]
        );
        assert!(!playback.playing);
        assert_eq!(playback.position, 0);
    }

    #[test]
    fn a_looped_pass_starts_again_from_a_reset() {
        let mut playback = Playback::new(audio(4, 0), 0, 1);
        playback.set_loop(true);
        playback.play();
        playback.reset = false;

        let handed = quanta(&mut playback, 0);

        assert_eq!(handed.last().map(|(_, ended)| *ended), Some(true));
        assert!(playback.playing);
        assert!(playback.reset);
        assert_eq!(playback.position, 0);
    }

    #[test]
    fn nothing_is_handed_on_until_the_plugins_are_reset() {
        let mut playback = Playback::new(audio(4, 0), 0, 1);
        playback.play();
        let mut input = vec![vec![9.0; 4]];

        playback.advance(&mut input, 0);

        assert_eq!(input, vec![vec![0.0; 4]]);
        assert_eq!(playback.position, 0);
    }

    #[test]
    fn playing_on_from_a_position_needs_no_reset_and_the_tail_room_plays() {
        let mut playback = Playback::new(audio(2, 2), 0, 1);
        playback.seek(0.01);

        playback.play();
        assert!(!playback.reset);
        let handed = quanta(&mut playback, 0);

        assert_eq!(handed[0], (vec![1.0, 0.0, 0.0, 0.0], false));
    }

    #[test]
    fn the_position_told_is_what_is_heard() {
        let mut playback = Playback::new(audio(8, 0), 0, 1);
        playback.play();
        playback.reset = false;
        let mut input = vec![vec![0.0; 4]];

        playback.advance(&mut input, 3);

        assert_eq!(contract::json(&playback.message())["position"], json!(0.01));
    }

    #[test]
    fn a_latency_longer_than_the_alignment_budget_is_held_to_it() {
        let frames = held(2, usize::MAX);
        assert!(2 * frames * size_of::<f32>() <= plughost::MAX_ALIGNMENT_BYTES);
        assert_eq!(held(2, 480), 480);
    }

    #[test]
    fn the_bypassed_sound_is_the_input_the_latency_before() {
        let mut delay = Delay::new(1, 3);

        let first = delay.delayed(&[vec![1.0, 2.0, 3.0, 4.0]]);
        let second = delay.delayed(&[vec![5.0, 6.0, 7.0, 8.0]]);

        assert_eq!(first, vec![vec![0.0, 0.0, 0.0, 1.0]]);
        assert_eq!(second, vec![vec![2.0, 3.0, 4.0, 5.0]]);
    }

    #[test]
    fn a_mono_output_is_heard_on_both_sides_and_stereo_averaged_when_asked() {
        let mono = audio(1, 0);
        let averaging = audio_as(1, 0, true);

        assert_eq!(heard_as(&[vec![0.5]], &mono), vec![vec![0.5], vec![0.5]]);
        assert_eq!(
            heard_as(&[vec![1.0], vec![0.0]], &averaging),
            vec![vec![0.5], vec![0.5]]
        );
    }

    #[test]
    fn the_transport_message_is_a_server_message_of_the_contract() {
        let mut playback = Playback::new(audio(8, 4), 0, 2);
        playback.play();

        contract::assert_matches(
            &contract::viewer("serverMessage"),
            &contract::json(&playback.message()),
        );
    }
}
