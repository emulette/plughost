//! What `plughost run` plays into the chain, and the device callback that plays it. A WAV file is
//! read and converted to the device's rate before the stream starts, so the callback only copies.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use plughost::{BlockContext, Event, Events, RealtimeEndpoint, Transport};

use super::histogram::Histogram;
use super::midi::Midi;
use crate::ToolError;
use crate::errors::INPUT_FILE;

/// The tone effects hear without a file, and the instruments' note.
const PITCH: f64 = 220.0;
const KEY: u8 = 57;

/// The chain's input: a file looped, a tone, or for an instrument a note held one second of every
/// two, or nothing but what a MIDI input port plays.
pub enum Source {
    File {
        audio: Vec<Vec<f32>>,
        position: usize,
    },
    Tone,
    Note,
    Played,
}

/// The file's audio at `sample_rate` on `channels` channels: a channel the file lacks repeats its
/// last one.
pub fn read_wav(
    path: &Path,
    channels: usize,
    sample_rate: u32,
) -> Result<Vec<Vec<f32>>, ToolError> {
    let audio = plughost::file::read_wav(path, sample_rate)
        .map_err(|error| ToolError::new(INPUT_FILE, &error))?;
    Ok((0..channels)
        .map(|channel| audio[channel.min(audio.len() - 1)].clone())
        .collect())
}

/// The audio callback's state, all reserved before the stream starts: the endpoint, the quantum
/// it played last, the input it is fed, and the processing times of the quanta it played.
pub struct Callback {
    pub endpoint: RealtimeEndpoint,
    pub processed: Arc<Histogram>,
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
    /// The MIDI ports' messages in and out.
    pub midi: Midi,
}

impl Callback {
    pub fn new(
        endpoint: RealtimeEndpoint,
        processed: Arc<Histogram>,
        quantum: usize,
        sample_rate: f64,
        source: Source,
        transport: Transport,
        midi: Midi,
    ) -> Callback {
        Callback {
            endpoint,
            processed,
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
            midi,
        }
    }

    /// Fills an interleaved device buffer of `channels` channels, from a callback that started at
    /// `start`. A quantum that starts within the buffer starts as many frames after `start`.
    pub fn fill(&mut self, data: &mut [f32], channels: usize, start: Instant) {
        for (index, frame) in data.chunks_mut(channels).enumerate() {
            if self.played == self.quantum {
                let after = Duration::from_secs_f64(index as f64 / self.sample_rate);
                self.next(start + after);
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
            Source::Played => {}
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

    /// Processes the next quantum, which starts at `start`.
    fn next(&mut self, start: Instant) {
        self.notes.clear();
        self.feed();
        self.midi
            .take(start, self.quantum, self.sample_rate, &mut self.notes);
        let [left_input, right_input] = &self.input;
        let input: [&[f32]; 2] = [left_input, right_input];
        let input = if matches!(self.source, Source::Note | Source::Played) {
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
        } else {
            self.midi
                .give(start, self.quantum, self.sample_rate, &self.produced);
        }
        if let Some(processing) = self.endpoint.last_processing() {
            self.processed.record(processing);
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
