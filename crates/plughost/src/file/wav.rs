//! WAV files read and written a block at a time, as planar `f32` audio.

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

use super::errors::OutputLength;
use super::{FileError, WavFormat};

/// Header bytes a WAV file's 32-bit RIFF size counts with the data: at most those of the
/// WAVEFORMATEXTENSIBLE header hound writes for more than two channels or 16 bits.
const HEADER_BYTES: u32 = 60;

fn read_error(error: hound::Error) -> FileError {
    FileError::Read(Box::new(error))
}

fn write_error(error: hound::Error) -> FileError {
    FileError::Write(Box::new(error))
}

impl WavFormat {
    fn of(spec: hound::WavSpec) -> Option<WavFormat> {
        match (spec.sample_format, spec.bits_per_sample) {
            (hound::SampleFormat::Int, 8) => Some(WavFormat::Int8),
            (hound::SampleFormat::Int, 16) => Some(WavFormat::Int16),
            (hound::SampleFormat::Int, 24) => Some(WavFormat::Int24),
            (hound::SampleFormat::Int, 32) => Some(WavFormat::Int32),
            (hound::SampleFormat::Float, 32) => Some(WavFormat::Float32),
            _ => None,
        }
    }

    fn spec(self, channels: u16, sample_rate: u32) -> hound::WavSpec {
        let (bits_per_sample, sample_format) = match self {
            WavFormat::Int8 => (8, hound::SampleFormat::Int),
            WavFormat::Int16 => (16, hound::SampleFormat::Int),
            WavFormat::Int24 => (24, hound::SampleFormat::Int),
            WavFormat::Int32 => (32, hound::SampleFormat::Int),
            WavFormat::Float32 => (32, hound::SampleFormat::Float),
        };
        hound::WavSpec {
            channels,
            sample_rate,
            bits_per_sample,
            sample_format,
        }
    }

    /// Whether `frames` of `channels` fit a WAV file, whose size is counted in 32 bits.
    pub(super) fn holds(self, channels: usize, frames: u64) -> bool {
        let bytes = u128::from(self.spec(1, 1).bits_per_sample / 8);
        u128::from(frames) * channels as u128 * bytes <= u128::from(u32::MAX - HEADER_BYTES)
    }

    /// Full scale of an integer format: the sample value of +1.0.
    fn full_scale(self) -> Option<f64> {
        match self {
            WavFormat::Int8 => Some(f64::from(1u32 << 7)),
            WavFormat::Int16 => Some(f64::from(1u32 << 15)),
            WavFormat::Int24 => Some(f64::from(1u32 << 23)),
            WavFormat::Int32 => Some(f64::from(1u32 << 31)),
            WavFormat::Float32 => None,
        }
    }
}

/// A WAV file open for reading from its first frame.
pub(super) struct Reader {
    reader: hound::WavReader<BufReader<File>>,
    format: WavFormat,
}

impl Reader {
    pub(super) fn open(path: &Path) -> Result<Reader, FileError> {
        let reader = hound::WavReader::open(path).map_err(read_error)?;
        let format = WavFormat::of(reader.spec()).ok_or(FileError::Format)?;
        Ok(Reader { reader, format })
    }

    pub(super) fn channels(&self) -> usize {
        usize::from(self.reader.spec().channels)
    }

    pub(super) fn sample_rate(&self) -> u32 {
        self.reader.spec().sample_rate
    }

    pub(super) fn format(&self) -> WavFormat {
        self.format
    }

    pub(super) fn frames(&self) -> u64 {
        u64::from(self.reader.duration())
    }

    /// Reads up to `frames` frames into `planar`, one vector per channel, replacing what it held,
    /// and returns how many it read: zero at the end of the file.
    pub(super) fn read(
        &mut self,
        frames: usize,
        planar: &mut [Vec<f32>],
    ) -> Result<usize, FileError> {
        let channels = planar.len();
        for channel in planar.iter_mut() {
            channel.clear();
        }
        let wanted = frames * channels;
        let mut read = 0;
        match self.format.full_scale() {
            None => {
                for sample in self.reader.samples::<f32>().take(wanted) {
                    planar[read % channels].push(sample.map_err(read_error)?);
                    read += 1;
                }
            }
            Some(scale) => {
                let scale = (1.0 / scale) as f32;
                for sample in self.reader.samples::<i32>().take(wanted) {
                    planar[read % channels].push(sample.map_err(read_error)? as f32 * scale);
                    read += 1;
                }
            }
        }
        // A file that ends inside a frame has its partial frame dropped.
        let frames = read / channels;
        for channel in planar.iter_mut() {
            channel.truncate(frames);
        }
        Ok(frames)
    }
}

/// A WAV file being written into `file`, a frame at a time.
pub(super) struct Writer<'a> {
    writer: hound::WavWriter<BufWriter<&'a File>>,
    format: WavFormat,
    channels: usize,
    frames: u64,
}

impl<'a> Writer<'a> {
    pub(super) fn new(
        file: &'a File,
        channels: usize,
        sample_rate: u32,
        format: WavFormat,
    ) -> Result<Writer<'a>, FileError> {
        let spec_channels =
            u16::try_from(channels).map_err(|error| FileError::Write(Box::new(error)))?;
        let writer = hound::WavWriter::new(
            BufWriter::new(file),
            format.spec(spec_channels, sample_rate),
        )
        .map_err(write_error)?;
        Ok(Writer {
            writer,
            format,
            channels,
            frames: 0,
        })
    }

    /// Appends planar audio, one slice per channel, all of one length. Integer formats round to
    /// the nearest step and clip at full scale.
    ///
    /// Fails with [`FileError::Write`] for audio past what a WAV file holds, which hound would
    /// count past its 32-bit sizes.
    pub(super) fn write(&mut self, audio: &[&[f32]]) -> Result<(), FileError> {
        let frames = audio.first().map_or(0, |channel| channel.len());
        if !self
            .format
            .holds(self.channels, self.frames + frames as u64)
        {
            return Err(FileError::Write(Box::new(OutputLength)));
        }
        for frame in 0..frames {
            for channel in audio {
                let sample = channel[frame];
                match self.format.full_scale() {
                    None => self.writer.write_sample(sample),
                    Some(scale) => self.writer.write_sample(
                        (f64::from(sample) * scale)
                            .round()
                            .clamp(-scale, scale - 1.0) as i32,
                    ),
                }
                .map_err(write_error)?;
            }
        }
        self.frames += frames as u64;
        Ok(())
    }

    /// Completes the file's header and returns the frames written.
    pub(super) fn finalize(self) -> Result<u64, FileError> {
        self.writer.finalize().map_err(write_error)?;
        Ok(self.frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_writer_refuses_frames_past_what_a_wav_file_holds() {
        let file = tempfile::tempfile().unwrap();
        let mut writer = Writer::new(&file, 2, 48_000, WavFormat::Int16).unwrap();
        // A WAV file's 32-bit size counts its data and up to 60 bytes of headers.
        let most = (u64::from(u32::MAX) - 60) / 4;
        assert!(WavFormat::Int16.holds(2, most));
        assert!(!WavFormat::Int16.holds(2, most + 1));
        let frame: [&[f32]; 2] = [&[0.0], &[0.0]];
        writer.frames = most - 1;
        writer.write(&frame).unwrap();
        match writer.write(&frame) {
            Err(FileError::Write(error)) => {
                assert!(error.to_string().contains("WAV file"), "{error}");
            }
            other => panic!("wrote {other:?}"),
        }
    }
}
