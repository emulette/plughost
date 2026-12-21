//! Sample rate conversion of audio that arrives in pieces of any length.

use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Indexing, Resampler};

use super::FileError;

/// Input frames the resampler converts at a time.
const CHUNK: usize = 1024;

/// Converts planar audio from one rate to another. The output starts with the input's first frame,
/// without the converter's delay, and has `ceil(input frames × to / from)` frames once finished.
pub(super) struct Resample {
    converter: Option<Converter>,
    from: u64,
    to: u64,
    /// Input frames pushed, and output frames delivered.
    consumed: u64,
    delivered: u64,
}

/// The rubato converter, for rates that differ, and the audio it holds between calls.
struct Converter {
    resampler: Fft<f32>,
    /// Input not yet converted: less than a chunk between calls.
    pending: Vec<Vec<f32>>,
    /// One chunk's output.
    output: Vec<Vec<f32>>,
    /// Output frames still to drop at the start: the converter's delay.
    trim: usize,
}

impl Resample {
    pub(super) fn new(from: u32, to: u32, channels: usize) -> Result<Resample, FileError> {
        if from == 0 || to == 0 {
            return Err(FileError::SampleRate(0.0));
        }
        let converter = if from == to {
            None
        } else {
            let resampler = Fft::<f32>::new(
                from as usize,
                to as usize,
                CHUNK,
                channels,
                FixedSync::Input,
            )
            .map_err(|_| FileError::SampleRate(f64::from(to)))?;
            Some(Converter {
                trim: resampler.output_delay(),
                output: vec![vec![0.0; resampler.output_frames_max()]; channels],
                pending: vec![Vec::with_capacity(CHUNK); channels],
                resampler,
            })
        };
        Ok(Resample {
            converter,
            from: u64::from(from),
            to: u64::from(to),
            consumed: 0,
            delivered: 0,
        })
    }

    /// The input frames pushed so far.
    pub(super) fn consumed(&self) -> u64 {
        self.consumed
    }

    /// The output frames that `frames` of input convert to, as [`finish`](Self::finish) completes
    /// the output: rounded up.
    pub(super) fn at_output(&self, frames: u64) -> u64 {
        (frames * self.to).div_ceil(self.from)
    }

    /// Converts `input`, one slice per channel, all of one length, and gives the output to
    /// `deliver` in pieces as it becomes available.
    pub(super) fn push(
        &mut self,
        input: &[&[f32]],
        deliver: &mut impl FnMut(&[&[f32]]) -> Result<(), FileError>,
    ) -> Result<(), FileError> {
        let frames = input.first().map_or(0, |channel| channel.len());
        self.consumed += frames as u64;
        let Some(converter) = &mut self.converter else {
            self.delivered += frames as u64;
            return deliver(input);
        };
        for (pending, channel) in converter.pending.iter_mut().zip(input) {
            pending.extend_from_slice(channel);
        }
        let mut offset = 0;
        while converter.pending[0].len() - offset >= CHUNK {
            offset += converter.convert(offset, None, None, &mut self.delivered, deliver)?;
        }
        for pending in &mut converter.pending {
            pending.drain(..offset);
        }
        Ok(())
    }

    /// Converts what remains of the input, padded with silence, until the output is complete.
    pub(super) fn finish(
        &mut self,
        deliver: &mut impl FnMut(&[&[f32]]) -> Result<(), FileError>,
    ) -> Result<(), FileError> {
        let Some(converter) = &mut self.converter else {
            return Ok(());
        };
        let total = (self.consumed * self.to).div_ceil(self.from);
        let mut partial = converter.pending[0].len();
        while self.delivered < total {
            converter.convert(0, Some(partial), Some(total), &mut self.delivered, deliver)?;
            for pending in &mut converter.pending {
                pending.clear();
            }
            partial = 0;
        }
        Ok(())
    }
}

impl Converter {
    /// Converts one chunk of the pending input from `offset`, or the `partial` frames left there
    /// padded with silence, delivers its output after the delay and up to `total` frames, and
    /// returns the input frames it consumed.
    fn convert(
        &mut self,
        offset: usize,
        partial: Option<usize>,
        total: Option<u64>,
        delivered: &mut u64,
        deliver: &mut impl FnMut(&[&[f32]]) -> Result<(), FileError>,
    ) -> Result<usize, FileError> {
        let channels = self.pending.len();
        let available = self.pending[0].len();
        let input = SequentialSliceOfVecs::new(&self.pending, channels, available)
            .expect("every pending channel holds the same frames");
        let capacity = self.output[0].len();
        let mut output = SequentialSliceOfVecs::new_mut(&mut self.output, channels, capacity)
            .expect("every output channel holds the chunk's largest output");
        let mut indexing = Indexing::new().input_offset(offset);
        if let Some(partial) = partial {
            indexing = indexing.partial_len(partial);
        }
        let (consumed, produced) = self
            .resampler
            .process_into_buffer(&input, &mut output, Some(&indexing))
            .expect("the buffers hold the chunk the resampler asks for");
        let skip = self.trim.min(produced);
        self.trim -= skip;
        let mut end = produced;
        if let Some(total) = total {
            let left = usize::try_from(total - *delivered).unwrap_or(usize::MAX);
            end = end.min(skip + left);
        }
        if end > skip {
            let piece: Vec<&[f32]> = self
                .output
                .iter()
                .map(|channel| &channel[skip..end])
                .collect();
            *delivered += (end - skip) as u64;
            deliver(&piece)?;
        }
        Ok(consumed)
    }
}
