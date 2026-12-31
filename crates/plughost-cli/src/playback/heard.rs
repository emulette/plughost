//! What a chain that plays was given and gave back in its last seconds: how loud it was, and as WAV
//! files.

use std::path::Path;
use std::sync::Arc;

use super::tape::{Stretch, Tape};
use crate::ToolError;
use crate::analyze::{Levels, levels};
use crate::errors::WAV_WRITE;

/// A stretch of what played, to be read and written while the chain plays on.
pub(crate) struct Heard {
    /// The build it is of.
    pub(crate) generation: u32,
    pub(crate) sample_rate: u32,
    stretch: Stretch,
}

impl Heard {
    /// The last `seconds` of `tape` from frame `since` on, where the build `generation` began.
    pub(super) fn new(tape: Arc<Tape>, seconds: f64, since: u64, generation: u32) -> Heard {
        // A length that is no number of frames is none; the tape has no more than its own.
        let frames = (seconds * tape.sample_rate).max(0.0) as u64;
        Heard {
            generation,
            sample_rate: tape.sample_rate as u32,
            stretch: tape.last(frames, since),
        }
    }

    /// The first frame and the one after the last, counted from the start of playing.
    pub(crate) fn frames(&self) -> (u64, u64) {
        let length = (self.stretch.output.first())
            .or(self.stretch.input.first())
            .map_or(0, Vec::len);
        (self.stretch.from, self.stretch.from + length as u64)
    }

    fn channels(&self, input: bool) -> &[Vec<f32>] {
        if input {
            &self.stretch.input
        } else {
            &self.stretch.output
        }
    }

    /// How loud the chain's input, or its output, was; `None` for one without channels.
    pub(crate) fn levels(&self, input: bool) -> Result<Option<Levels>, ToolError> {
        let channels = self.channels(input);
        (!channels.is_empty())
            .then(|| levels(channels, self.sample_rate))
            .transpose()
    }

    /// Writes the chain's input, or its output, to a WAV file of 32-bit float samples.
    pub(crate) fn write(&self, input: bool, path: &Path) -> Result<(), ToolError> {
        let channels = self.channels(input);
        if channels.is_empty() {
            return Err(ToolError::message(format!(
                "the chain has no audio {}",
                if input { "input" } else { "output" }
            )));
        }
        let write = || {
            let spec = hound::WavSpec {
                channels: channels.len() as u16,
                sample_rate: self.sample_rate,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            };
            let mut wav = std::io::Cursor::new(Vec::new());
            let mut writer = hound::WavWriter::new(&mut wav, spec)?;
            for frame in 0..channels[0].len() {
                for channel in channels {
                    writer.write_sample(channel[frame])?;
                }
            }
            writer.finalize()?;
            Ok(plughost::write_whole(path, wav.get_ref())?)
        };
        write().map_err(|error: hound::Error| ToolError::new(WAV_WRITE, &error))
    }
}
