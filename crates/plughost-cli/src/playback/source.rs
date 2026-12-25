//! What a chain plays: its input audio and the notes it is given.

use std::path::{Path, PathBuf};

use plughost::{Event, Events};
use plughost_device::audio::AudioInput;

use crate::ToolError;
use crate::errors::INPUT_FILE;

/// The tone effects hear without a file, and the instruments' note.
const PITCH: f64 = 220.0;
const KEY: u8 = 57;

/// What to play, which [`Choice::load`] makes a [`Source`] of at the device's rate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    /// A WAV file, looped.
    File(PathBuf),
    /// A tone.
    Tone,
    /// A note held one second of every two.
    Note,
    /// The device's input.
    Input,
    /// Silence, with the notes of a MIDI input port where there is one.
    Silence,
}

/// What the callback plays.
pub(super) enum Source {
    File {
        audio: Vec<Vec<f32>>,
        position: usize,
    },
    Tone,
    Note,
    Input,
    Silence,
}

impl Choice {
    /// The source at `sample_rate`: a file is read and converted whole, so that the callback only
    /// copies.
    pub(super) fn load(&self, sample_rate: f64) -> Result<Source, ToolError> {
        Ok(match self {
            Choice::File(path) => Source::File {
                audio: read_wav(path, sample_rate as u32)?,
                position: 0,
            },
            Choice::Tone => Source::Tone,
            Choice::Note => Source::Note,
            Choice::Input => Source::Input,
            Choice::Silence => Source::Silence,
        })
    }
}

/// The file's audio at `sample_rate`. A file without a frame is refused, as the callback loops at
/// least one.
fn read_wav(path: &Path, sample_rate: u32) -> Result<Vec<Vec<f32>>, ToolError> {
    let audio = plughost::file::read_wav(path, sample_rate)
        .map_err(|error| ToolError::new(INPUT_FILE, &error))?;
    if audio.first().is_none_or(Vec::is_empty) {
        return Err(ToolError::message(format!(
            "the input file has no audio to play: {}",
            path.display()
        )));
    }
    Ok(audio)
}

impl Source {
    /// Adds the notes of the quantum that starts `quanta` quanta after the first.
    pub(super) fn notes(&self, quanta: u64, quantum: usize, sample_rate: f64, notes: &mut Events) {
        if !matches!(self, Source::Note) {
            return;
        }
        let second = quanta_per_second(sample_rate, quantum);
        let note = match quanta % (2 * second) {
            0 => Event::note_on(0, 0, KEY, 100),
            phase if phase == second => Event::note_off(0, 0, KEY, 0),
            _ => return,
        };
        // The notes have room for a block's events, and a quantum has one.
        let _ = notes.push(note);
    }

    /// Fills `channels` with the quantum that starts at `frame`: a channel the source lacks repeats
    /// its last one. `device` is the device's input.
    pub(super) fn fill(
        &self,
        frame: u64,
        sample_rate: f64,
        device: Option<AudioInput<'_>>,
        channels: &mut [Vec<f32>],
    ) {
        for (index, channel) in channels.iter_mut().enumerate() {
            match self {
                Source::File { audio, position } => {
                    let audio = &audio[index.min(audio.len() - 1)];
                    for (after, sample) in channel.iter_mut().enumerate() {
                        *sample = audio[(position + after) % audio.len()];
                    }
                }
                Source::Tone => {
                    for (after, sample) in channel.iter_mut().enumerate() {
                        let time = (frame + after as u64) as f64 / sample_rate;
                        *sample = 0.1 * (time * PITCH * std::f64::consts::TAU).sin() as f32;
                    }
                }
                Source::Input => {
                    let samples = device.and_then(|device| {
                        device.channel(index.min(device.channel_count().saturating_sub(1)))
                    });
                    match samples.filter(|samples| samples.len() == channel.len()) {
                        Some(samples) => channel.copy_from_slice(samples),
                        None => channel.fill(0.0),
                    }
                }
                Source::Note | Source::Silence => channel.fill(0.0),
            }
        }
    }

    /// Moves on by a quantum.
    pub(super) fn advance(&mut self, quantum: usize) {
        if let Source::File { audio, position } = self {
            *position = (*position + quantum) % audio[0].len();
        }
    }
}

/// The whole quanta of `quantum` frames in a second at `sample_rate`, and at least one, so that a
/// device rate below the quantum still times the note.
fn quanta_per_second(sample_rate: f64, quantum: usize) -> u64 {
    ((sample_rate / quantum as f64) as u64).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quantum_longer_than_a_second_still_times_the_note() {
        assert_eq!(quanta_per_second(4_000.0, 8_192), 1);
    }

    #[test]
    fn an_input_file_without_frames_is_refused() {
        let file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        hound::WavWriter::create(file.path(), spec)
            .unwrap()
            .finalize()
            .unwrap();
        assert!(read_wav(file.path(), 48_000).is_err());
    }
}
