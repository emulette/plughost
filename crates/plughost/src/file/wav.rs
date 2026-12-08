//! WAV files read and written a block at a time, as planar `f32` audio.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::errors::OutputLength;
use super::{FileError, WavFormat};
use crate::Layout;

/// Header bytes a WAV file's 32-bit RIFF size counts with the data: at most those of the
/// WAVEFORMATEXTENSIBLE header hound writes for more than two channels or 16 bits.
const HEADER_BYTES: u32 = 60;

/// WAVE_FORMAT_EXTENSIBLE, the format tag of a `fmt ` chunk with a channel mask.
const EXTENSIBLE: u16 = 0xfffe;
/// Where a WAVEFORMATEXTENSIBLE `fmt ` chunk holds its channel mask, from the chunk's data.
const MASK_AT: usize = 20;
/// How far into a file its `fmt ` chunk is looked for.
const HEADER_SEARCH: u64 = 4096;

fn read_error(error: hound::Error) -> FileError {
    FileError::Read(Box::new(error))
}

fn write_error(error: hound::Error) -> FileError {
    FileError::Write(Box::new(error))
}

/// The speakers of `layout`'s channels, in its channel order, as a WAV file's channel mask names
/// them; 0, no speakers, for a layout whose channels are not all WAV speakers in that order, as
/// top middle, wide and ambisonic channels are not. Ls and Rs are the back speakers, Lss and Rss
/// the side ones.
pub(super) fn speaker_mask(layout: Layout) -> u32 {
    const FRONT: u32 = 0x1 | 0x2;
    const CENTER: u32 = 0x4;
    const LFE: u32 = 0x8;
    const BACK: u32 = 0x10 | 0x20;
    const SIDE: u32 = 0x200 | 0x400;
    const TOP_FRONT: u32 = 0x1000 | 0x4000;
    const TOP_BACK: u32 = 0x8000 | 0x20000;
    match layout {
        Layout::Mono => CENTER,
        Layout::Stereo => FRONT,
        Layout::Lcr => FRONT | CENTER,
        Layout::Quad => FRONT | BACK,
        Layout::Surround50 => FRONT | CENTER | BACK,
        Layout::Surround51 => FRONT | CENTER | LFE | BACK,
        Layout::Surround70 => FRONT | CENTER | BACK | SIDE,
        Layout::Surround71 => FRONT | CENTER | LFE | BACK | SIDE,
        Layout::Surround514 => FRONT | CENTER | LFE | BACK | TOP_FRONT | TOP_BACK,
        Layout::Surround714 => FRONT | CENTER | LFE | BACK | SIDE | TOP_FRONT | TOP_BACK,
        _ => 0,
    }
}

/// The layout of `channels` channels whose speakers a WAV file's channel mask names.
fn layout_of_mask(mask: u32, channels: usize) -> Option<Layout> {
    Layout::ALL
        .into_iter()
        .find(|layout| layout.channels() == channels && mask != 0 && speaker_mask(*layout) == mask)
}

/// Where the channel mask of the WAV file that begins with `header` is, if its `fmt ` chunk is
/// WAVEFORMATEXTENSIBLE.
fn mask_offset(header: &[u8]) -> Option<usize> {
    let mut at = 12;
    while let Some(chunk) = header.get(at..at + 8) {
        let size = u32::from_le_bytes(chunk[4..8].try_into().ok()?) as usize;
        let data = at + 8;
        if &chunk[..4] == b"fmt " {
            let tag = u16::from_le_bytes(header.get(data..data + 2)?.try_into().ok()?);
            let offset = data + MASK_AT;
            return (tag == EXTENSIBLE && size >= MASK_AT + 4).then_some(offset);
        }
        // Chunks are padded to an even length.
        at = data + size + size % 2;
    }
    None
}

/// The first bytes of the WAV file `file`, where its `fmt ` chunk is.
fn header(file: &mut (impl Read + Seek)) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(0))?;
    let mut header = Vec::new();
    file.take(HEADER_SEARCH).read_to_end(&mut header)?;
    Ok(header)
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
    layout: Option<Layout>,
}

impl Reader {
    pub(super) fn open(path: &Path) -> Result<Reader, FileError> {
        let mut file = File::open(path).map_err(|error| FileError::Read(Box::new(error)))?;
        let header = header(&mut file).map_err(|error| FileError::Read(Box::new(error)))?;
        file.seek(SeekFrom::Start(0))
            .map_err(|error| FileError::Read(Box::new(error)))?;
        let reader = hound::WavReader::new(BufReader::new(file)).map_err(read_error)?;
        let format = WavFormat::of(reader.spec()).ok_or(FileError::Format)?;
        let channels = usize::from(reader.spec().channels);
        let layout = mask_offset(&header)
            .and_then(|at| header.get(at..at + 4))
            .and_then(|mask| mask.try_into().ok())
            .and_then(|mask| layout_of_mask(u32::from_le_bytes(mask), channels));
        Ok(Reader {
            reader,
            format,
            layout,
        })
    }

    /// The layout the file's channel mask names, if it has one that names a layout's speakers.
    pub(super) fn layout(&self) -> Option<Layout> {
        self.layout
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
    file: &'a File,
    format: WavFormat,
    channels: usize,
    frames: u64,
    mask: u32,
}

impl<'a> Writer<'a> {
    /// A writer of `channels` channels in `layout`, which the file's channel mask names when its
    /// header has one; without a layout, the first layout of as many channels
    /// ([`Layout::for_channels`]).
    pub(super) fn new(
        file: &'a File,
        channels: usize,
        layout: Option<Layout>,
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
        let mask = layout
            .or_else(|| Layout::for_channels(channels))
            .map_or(0, speaker_mask);
        Ok(Writer {
            writer,
            file,
            format,
            channels,
            frames: 0,
            mask,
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

    /// Completes the file's header, with the layout's channel mask where it has one, and returns
    /// the frames written. hound writes the mask of the lowest speakers, which names the speakers
    /// of few layouts.
    pub(super) fn finalize(self) -> Result<u64, FileError> {
        self.writer.finalize().map_err(write_error)?;
        let mut file = self.file;
        let written = header(&mut file).and_then(|header| match mask_offset(&header) {
            Some(at) => {
                file.seek(SeekFrom::Start(at as u64))?;
                file.write_all(&self.mask.to_le_bytes())
            }
            None => Ok(()),
        });
        written.map_err(|error| FileError::Write(Box::new(error)))?;
        Ok(self.frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_writer_refuses_frames_past_what_a_wav_file_holds() {
        let file = tempfile::tempfile().unwrap();
        let mut writer = Writer::new(&file, 2, None, 48_000, WavFormat::Int16).unwrap();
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

    /// The channel mask of the WAV file `layout` and `format` write `channels` channels in, and
    /// the layout a reader takes from it.
    fn written(
        channels: usize,
        layout: Option<Layout>,
        format: WavFormat,
    ) -> (Option<u32>, Option<Layout>) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out.wav");
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let mut writer = Writer::new(&file, channels, layout, 48_000, format).unwrap();
        let silence = vec![0.0; 8];
        writer.write(&vec![silence.as_slice(); channels]).unwrap();
        writer.finalize().unwrap();
        let header = std::fs::read(&path).unwrap();
        let mask = mask_offset(&header)
            .map(|at| u32::from_le_bytes(header[at..at + 4].try_into().unwrap()));
        (mask, Reader::open(&path).unwrap().layout())
    }

    #[test]
    fn a_file_names_its_layouts_speakers_and_is_read_back_in_that_layout() {
        assert_eq!(
            written(4, Some(Layout::Quad), WavFormat::Int24),
            (Some(0x33), Some(Layout::Quad))
        );
        assert_eq!(
            written(8, Some(Layout::Surround71), WavFormat::Float32),
            (Some(0x63f), Some(Layout::Surround71))
        );
        assert_eq!(
            written(1, Some(Layout::Mono), WavFormat::Int24),
            (Some(0x4), Some(Layout::Mono))
        );
    }

    #[test]
    fn a_layout_of_channels_no_speakers_name_writes_none_and_reads_as_no_layout() {
        assert_eq!(
            written(4, Some(Layout::Ambisonics1), WavFormat::Int24),
            (Some(0), None)
        );
        assert_eq!(
            written(8, Some(Layout::Surround512), WavFormat::Int24),
            (Some(0), None)
        );
    }

    #[test]
    fn without_a_layout_a_file_names_the_first_layout_of_its_channels() {
        assert_eq!(
            written(4, None, WavFormat::Int24),
            (Some(0x33), Some(Layout::Quad))
        );
        assert_eq!(written(2, None, WavFormat::Int16), (None, None));
    }
}
