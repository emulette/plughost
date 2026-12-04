//! What `plughost run` plays into the chain, and the device callback that plays it. A WAV file is
//! read and converted to the device's rate before the stream starts, so the callback only copies.

use std::path::Path;

use plughost::{BlockContext, Event, Events, RealtimeEndpoint, Transport};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Resampler};

use crate::ToolError;
use crate::errors::{RESAMPLE, WAV_READ};

/// The tone effects hear without a file, and the instruments' note.
const PITCH: f64 = 220.0;
const KEY: u8 = 57;
/// Frames the resampler converts at a time.
const CHUNK: usize = 1024;

/// The chain's input: a file looped, a tone, or for an instrument a note held one second of every
/// two.
pub enum Source {
    File {
        audio: Vec<Vec<f32>>,
        position: usize,
    },
    Tone,
    Note,
}

/// The file's audio at `sample_rate` on `channels` channels: a channel the file lacks repeats its
/// last one.
pub fn read_wav(
    path: &Path,
    channels: usize,
    sample_rate: u32,
) -> Result<Vec<Vec<f32>>, ToolError> {
    let fail = |error: hound::Error| ToolError::new(WAV_READ, &error);
    let reader = hound::WavReader::open(path).map_err(fail)?;
    let spec = reader.spec();
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.into_samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .into_samples::<i32>()
                .map(|sample| sample.map(|sample| sample as f32 * scale))
                .collect()
        }
    }
    .map_err(fail)?;
    let file_channels = usize::from(spec.channels);
    let frames = interleaved.len() / file_channels;
    let planar: Vec<Vec<f32>> = (0..channels)
        .map(|channel| {
            let source = channel.min(file_channels - 1);
            (0..frames)
                .map(|frame| interleaved[frame * file_channels + source])
                .collect()
        })
        .collect();
    if spec.sample_rate == sample_rate || frames == 0 {
        return Ok(planar);
    }
    resample(&planar, spec.sample_rate, sample_rate)
}

fn resample(planar: &[Vec<f32>], from: u32, to: u32) -> Result<Vec<Vec<f32>>, ToolError> {
    let channels = planar.len();
    let frames = planar[0].len();
    let mut resampler = Fft::<f32>::new(
        from as usize,
        to as usize,
        CHUNK,
        channels,
        FixedSync::Input,
    )
    .map_err(|error| ToolError::new(RESAMPLE, &error))?;
    let input = SequentialSliceOfVecs::new(planar, channels, frames)
        .map_err(|error| ToolError::new(RESAMPLE, &error))?;
    let output = resampler
        .process_all(&input, frames, None)
        .map_err(|error| ToolError::new(RESAMPLE, &error))?;
    let interleaved = output.take_data();
    Ok((0..channels)
        .map(|channel| {
            interleaved
                .iter()
                .skip(channel)
                .step_by(channels)
                .copied()
                .collect()
        })
        .collect())
}

/// The audio callback's state, all reserved before the stream starts: the endpoint, the quantum
/// it played last, and the input it is fed.
pub struct Callback {
    pub endpoint: RealtimeEndpoint,
    /// Frames per quantum: each endpoint call processes one.
    pub quantum: usize,
    pub sample_rate: f64,
    pub source: Source,
    pub output: [Vec<f32>; 2],
    /// Frames of `output` already given to the device.
    pub played: usize,
    pub input: [Vec<f32>; 2],
    /// Quanta processed, which time the tone and the notes.
    pub quanta: u64,
    /// The quantum's notes and the events the chain produced, in room reserved up front.
    pub notes: Events,
    pub produced: Events,
    /// The transport at the next quantum: playing, from the first frame on.
    pub transport: Transport,
}

impl Callback {
    pub fn new(
        endpoint: RealtimeEndpoint,
        quantum: usize,
        sample_rate: f64,
        source: Source,
        transport: Transport,
    ) -> Callback {
        Callback {
            endpoint,
            quantum,
            sample_rate,
            source,
            output: [vec![0.0; quantum], vec![0.0; quantum]],
            played: quantum,
            input: [vec![0.0; quantum], vec![0.0; quantum]],
            quanta: 0,
            notes: Events::for_block(),
            produced: Events::for_block(),
            transport,
        }
    }

    /// Fills an interleaved device buffer of `channels` channels.
    pub fn fill(&mut self, data: &mut [f32], channels: usize) {
        for frame in data.chunks_mut(channels) {
            if self.played == self.quantum {
                self.next();
            }
            for (channel, sample) in frame.iter_mut().enumerate() {
                *sample = self
                    .output
                    .get(channel)
                    .map_or(0.0, |output| output[self.played]);
            }
            self.played += 1;
        }
    }

    /// Fills the next quantum's input from the source.
    fn feed(&mut self) {
        let start = self.quanta * self.quantum as u64;
        match &mut self.source {
            Source::File { audio, position } => {
                let length = audio[0].len();
                for frame in 0..self.quantum {
                    for (input, channel) in self.input.iter_mut().zip(audio.iter()) {
                        input[frame] = channel[*position];
                    }
                    *position = (*position + 1) % length;
                }
            }
            Source::Tone => {
                let [left, right] = &mut self.input;
                for (frame, sample) in left.iter_mut().enumerate() {
                    let time = (start + frame as u64) as f64 / self.sample_rate;
                    *sample = 0.1 * (time * PITCH * std::f64::consts::TAU).sin() as f32;
                }
                right.copy_from_slice(left);
            }
            Source::Note => {
                let second = (self.sample_rate / self.quantum as f64) as u64;
                let note = match self.quanta % (2 * second) {
                    0 => Some(Event::note_on(0, 0, KEY, 100)),
                    phase if phase == second => Some(Event::note_off(0, 0, KEY, 0)),
                    _ => None,
                };
                if let Some(note) = note {
                    // The notes have room for a block's events, and a quantum has one.
                    let _ = self.notes.push(note);
                }
            }
        }
    }

    /// Processes the next quantum.
    fn next(&mut self) {
        self.notes.clear();
        self.feed();
        let [left_input, right_input] = &self.input;
        let input: [&[f32]; 2] = [left_input, right_input];
        let input = if matches!(self.source, Source::Note) {
            &[][..]
        } else {
            &input[..]
        };
        let [left, right] = &mut self.output;
        let played = self.endpoint.process_audio_f32(
            &BlockContext::new(self.quantum).with_transport(self.transport),
            input,
            &mut [left, right],
            &[],
            &self.notes,
            &mut self.produced,
        );
        // Invalid buffers leave the output as it was; play silence instead.
        if played.is_err() {
            left.fill(0.0);
            right.fill(0.0);
        }
        // A transport that would leave the range plugins can represent, after many years of
        // playing, stays at its last position.
        if let Ok(next) = self.transport.advanced(self.quantum, self.sample_rate) {
            self.transport = next;
        }
        self.quanta += 1;
        self.played = 0;
    }
}
