//! WAV files read and written a block at a time, as planar `f32` audio: RIFF files, whose sizes
//! are counted in 32 bits, and RF64 files, whose `ds64` chunk counts them in 64.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::errors::{HeaderProblem, OutputLength};
use super::{FileError, WavFormat};
use crate::Layout;

/// Header bytes a WAV file's 32-bit RIFF size counts with the data: at most those of the
/// WAVEFORMATEXTENSIBLE header hound writes for more than two channels or 16 bits.
const HEADER_BYTES: u32 = 60;

/// Data bytes a writer leaves in a RIFF file, the pad byte after data of odd length included;
/// past them, it writes an RF64 file.
#[cfg(not(test))]
const RIFF_DATA: u64 = (u32::MAX - HEADER_BYTES) as u64;
/// Lowered so that a unit test renders past it quickly; the other unit tests' outputs stay below.
/// Odd, as the limit outside tests is, so that a pad byte takes data of this length past it.
#[cfg(test)]
pub(super) const RIFF_DATA: u64 = (1 << 20) + 1;

/// An RF64 file's `ds64` chunk with an empty table, its header included: what an RF64 file adds
/// to the header of the RIFF file it was written as.
const DS64_CHUNK: u64 = 8 + DS64_SIZES;
/// The fixed part of a `ds64` chunk's data: the RIFF, data and sample counts and the table length.
const DS64_SIZES: u64 = 28;
/// Where a written RF64 file's `ds64` data starts: after the RF64 header and the chunk's header.
const DS64_AT: u64 = 20;
/// A `ds64` table entry: a chunk ID and the chunk's 64-bit size.
const DS64_ENTRY: u64 = 12;
/// `ds64` table entries kept: enough for the few chunks besides `data` a file sizes there, and
/// few enough that a damaged table length allocates nothing much.
const DS64_KEPT: u64 = 16;
/// The 32-bit size of an RF64 file's chunk whose size its `ds64` chunk gives.
const IN_DS64: u32 = u32::MAX;
/// The size of a RIFF file's `data` chunk whose length was not known as its header was written,
/// as by a program that writes to a pipe: the samples go on to the end of the file.
const TO_THE_END: u32 = u32::MAX;
/// Bytes an RF64 file's 64-bit RIFF size counts with the data: the header, a `ds64` chunk and the
/// pad byte after data of odd length.
const RF64_OVERHEAD: u64 = HEADER_BYTES as u64 + DS64_CHUNK + 1;
/// Data bytes moved at a time to make room for a `ds64` chunk.
const MOVE_BLOCK: u64 = 1 << 20;

/// WAVE_FORMAT_PCM, integer samples; also the first bytes of the matching SubFormat GUID.
const PCM: u16 = 1;
/// WAVE_FORMAT_IEEE_FLOAT, float samples; also the first bytes of the matching SubFormat GUID.
const IEEE_FLOAT: u16 = 3;
/// WAVE_FORMAT_EXTENSIBLE, the format tag of a `fmt ` chunk with a channel mask.
const EXTENSIBLE: u16 = 0xfffe;
/// The bytes of the PCM and IEEE float SubFormat GUIDs after their first two.
const GUID_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];
/// Bytes of a WAVEFORMATEXTENSIBLE `fmt ` chunk's data.
const EXTENSIBLE_BYTES: usize = 40;
/// Where a WAVEFORMATEXTENSIBLE `fmt ` chunk holds its channel mask, from the chunk's data.
const MASK_AT: u64 = 20;

fn read_error(error: hound::Error) -> FileError {
    FileError::Read(Box::new(error))
}

fn write_error(error: hound::Error) -> FileError {
    FileError::Write(Box::new(error))
}

fn io_read(error: io::Error) -> FileError {
    FileError::Read(Box::new(error))
}

fn io_write(error: io::Error) -> FileError {
    FileError::Write(Box::new(error))
}

fn read_u16(file: &mut impl Read) -> io::Result<u16> {
    let mut bytes = [0; 2];
    file.read_exact(&mut bytes)?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32(file: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    file.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(file: &mut impl Read) -> io::Result<u64> {
    let mut bytes = [0; 8];
    file.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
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
    const FRONT_CENTERS: u32 = 0x40 | 0x80;
    const BACK_CENTER: u32 = 0x100;
    const SIDE: u32 = 0x200 | 0x400;
    const TOP_FRONT: u32 = 0x1000 | 0x4000;
    const TOP_BACK: u32 = 0x8000 | 0x20000;
    match layout {
        Layout::Mono => CENTER,
        Layout::Stereo => FRONT,
        Layout::Lcr => FRONT | CENTER,
        Layout::Lcrs => FRONT | CENTER | BACK_CENTER,
        Layout::Quad => FRONT | BACK,
        Layout::Surround60 => FRONT | CENTER | BACK | BACK_CENTER,
        Layout::Surround61 => FRONT | CENTER | LFE | BACK | BACK_CENTER,
        Layout::Surround70Sdds => FRONT | CENTER | BACK | FRONT_CENTERS,
        Layout::Surround71Sdds => FRONT | CENTER | LFE | BACK | FRONT_CENTERS,
        Layout::Surround504 => FRONT | CENTER | BACK | TOP_FRONT | TOP_BACK,
        Layout::Surround704 => FRONT | CENTER | BACK | SIDE | TOP_FRONT | TOP_BACK,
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

/// Where a WAV file's `fmt ` and `data` chunks are: the offset and size of each one's data.
#[derive(Debug, Default, PartialEq)]
struct Chunks {
    /// Whether the file is an RF64 file rather than a RIFF one.
    rf64: bool,
    /// Whether the size of the `data` chunk is [`TO_THE_END`] in the file.
    to_the_end: bool,
    fmt: Option<(u64, u64)>,
    data: Option<(u64, u64)>,
}

impl Chunks {
    /// Follows the chunks of the RIFF or RF64 file `file` from its start until it has found both,
    /// or to its end. A chunk that starts past the end ends the search, as does, in an RF64 file,
    /// a chunk whose size its `ds64` chunk does not give. A file of neither kind has neither chunk.
    fn read(file: &mut (impl Read + Seek)) -> io::Result<Chunks> {
        let end = file.seek(SeekFrom::End(0))?;
        let mut chunks = Chunks::default();
        if end < 12 {
            return Ok(chunks);
        }
        let mut riff = [0; 12];
        file.seek(SeekFrom::Start(0))?;
        file.read_exact(&mut riff)?;
        chunks.rf64 = match (&riff[..4], &riff[8..]) {
            (b"RIFF", b"WAVE") => false,
            (b"RF64", b"WAVE") => true,
            _ => return Ok(chunks),
        };
        let mut ds64 = Ds64::default();
        let mut at: u64 = 12;
        while chunks.fmt.is_none() || chunks.data.is_none() {
            let Some(data) = at.checked_add(8).filter(|data| *data <= end) else {
                break;
            };
            let mut id = [0; 4];
            file.seek(SeekFrom::Start(at))?;
            file.read_exact(&mut id)?;
            let size = match read_u32(file)? {
                TO_THE_END if !chunks.rf64 && &id == b"data" => {
                    chunks.to_the_end = true;
                    end - data
                }
                IN_DS64 if chunks.rf64 => match ds64.size(id) {
                    Some(size) => size,
                    None => break,
                },
                size => u64::from(size),
            };
            match &id {
                b"ds64" if chunks.rf64 && at == 12 => ds64 = Ds64::read(file, size, end - data)?,
                b"fmt " if chunks.fmt.is_none() => chunks.fmt = Some((data, size)),
                b"data" if chunks.data.is_none() => chunks.data = Some((data, size)),
                _ => {}
            }
            // Chunks are padded to an even length.
            match data
                .checked_add(size)
                .and_then(|next| next.checked_add(size % 2))
            {
                Some(next) => at = next,
                None => break,
            }
        }
        Ok(chunks)
    }
}

/// The sizes an RF64 file's `ds64` chunk gives: the `data` chunk's and those in its table.
#[derive(Default)]
struct Ds64 {
    data: Option<u64>,
    table: Vec<([u8; 4], u64)>,
}

impl Ds64 {
    /// Reads, from the file's position, a `ds64` chunk of `size` bytes, of which the file holds
    /// `present`. A chunk too short for its sizes gives none; its table is read as far as the
    /// chunk and the file hold it, up to its first [`DS64_KEPT`] entries.
    fn read(file: &mut impl Read, size: u64, present: u64) -> io::Result<Ds64> {
        let size = size.min(present);
        if size < DS64_SIZES {
            return Ok(Ds64::default());
        }
        let _riff = read_u64(file)?;
        let data = read_u64(file)?;
        let _samples = read_u64(file)?;
        let entries = u64::from(read_u32(file)?)
            .min((size - DS64_SIZES) / DS64_ENTRY)
            .min(DS64_KEPT);
        let mut table = Vec::new();
        for _ in 0..entries {
            let mut id = [0; 4];
            file.read_exact(&mut id)?;
            table.push((id, read_u64(file)?));
        }
        Ok(Ds64 {
            data: Some(data),
            table,
        })
    }

    fn size(&self, id: [u8; 4]) -> Option<u64> {
        if &id == b"data" {
            return self.data;
        }
        self.table
            .iter()
            .find(|(entry, _)| *entry == id)
            .map(|(_, size)| *size)
    }
}

/// Where the channel mask of the `fmt ` chunk `fmt` is, if it is WAVEFORMATEXTENSIBLE.
fn mask_at(file: &mut (impl Read + Seek), fmt: Option<(u64, u64)>) -> io::Result<Option<u64>> {
    let Some((at, size)) = fmt else {
        return Ok(None);
    };
    if size < MASK_AT + 4 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(at))?;
    Ok((read_u16(file)? == EXTENSIBLE).then_some(at + MASK_AT))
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

    /// Bytes a sample takes in a file this crate writes.
    fn bytes(self) -> u64 {
        u64::from(self.spec(1, 1).bits_per_sample / 8)
    }

    /// Whether `frames` of `channels` fit an RF64 file, whose sizes are counted in 64 bits.
    pub(super) fn holds(self, channels: usize, frames: u64) -> bool {
        u128::from(frames) * channels as u128 * u128::from(self.bytes())
            <= u128::from(u64::MAX - RF64_OVERHEAD)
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

/// How a file's samples are stored, as its `fmt ` chunk says.
struct Fmt {
    channels: u16,
    sample_rate: u32,
    format: WavFormat,
    /// Bytes a sample takes: a 24-bit sample may take four.
    container: usize,
}

impl Fmt {
    /// Reads, from the file's position, a `fmt ` chunk of `size` bytes.
    ///
    /// Fails with [`FileError::Read`] for a chunk that is damaged or cut short and
    /// [`FileError::Format`] for samples in none of the [`WavFormat`]s.
    fn read(file: &mut impl Read, size: u64) -> Result<Fmt, FileError> {
        let damaged = || FileError::Read(Box::new(HeaderProblem::Fmt));
        if size < 16 {
            return Err(damaged());
        }
        let length = size.min(EXTENSIBLE_BYTES as u64) as usize;
        let mut bytes = [0; EXTENSIBLE_BYTES];
        file.read_exact(&mut bytes[..length]).map_err(io_read)?;
        let u16_at = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        let channels = u16_at(2);
        let sample_rate = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let block_align = u16_at(12);
        let mut bits = u16_at(14);
        if channels == 0 || block_align % channels != 0 {
            return Err(damaged());
        }
        let kind = match u16_at(0) {
            EXTENSIBLE if length < EXTENSIBLE_BYTES => return Err(damaged()),
            EXTENSIBLE if bytes[26..] == GUID_TAIL => {
                // A valid bit count of zero leaves the container's.
                bits = Some(u16_at(18)).filter(|valid| *valid > 0).unwrap_or(bits);
                u16_at(24)
            }
            EXTENSIBLE => return Err(FileError::Format),
            tag => tag,
        };
        let container = usize::from(block_align / channels);
        let format = match (kind, bits, container) {
            (PCM, 8, 1) => WavFormat::Int8,
            (PCM, 16, 2) => WavFormat::Int16,
            (PCM, 24, 3 | 4) => WavFormat::Int24,
            (PCM, 32, 4) => WavFormat::Int32,
            (IEEE_FLOAT, 32, 4) => WavFormat::Float32,
            _ => return Err(FileError::Format),
        };
        Ok(Fmt {
            channels,
            sample_rate,
            format,
            container,
        })
    }
}

/// One sample of `format`, stored in `bytes`, its container, as a fraction of full scale: as
/// hound reads it for a RIFF file.
fn decode(format: WavFormat, bytes: &[u8]) -> f32 {
    let value = match format {
        WavFormat::Float32 => return f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        WavFormat::Int8 => i32::from(bytes[0]) - 128,
        WavFormat::Int16 => i32::from(i16::from_le_bytes([bytes[0], bytes[1]])),
        // The 24 bits of a four-byte container are its low ones.
        WavFormat::Int24 => i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) >> 8,
        WavFormat::Int32 => i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
    };
    let scale = format.full_scale().map_or(1.0, |scale| 1.0 / scale);
    value as f32 * scale as f32
}

/// An integer format's sample value of `sample`, with full scale `scale`: rounded to the nearest
/// step and clipped at full scale.
fn quantize(sample: f32, scale: f64) -> i32 {
    (f64::from(sample) * scale)
        .round()
        .clamp(-scale, scale - 1.0) as i32
}

/// Appends `sample` to `out` as `format` stores it, as hound writes it into a RIFF file.
fn encode(format: WavFormat, sample: f32, out: &mut impl Write) -> io::Result<()> {
    let Some(scale) = format.full_scale() else {
        return out.write_all(&sample.to_le_bytes());
    };
    let value = quantize(sample, scale);
    let bytes = value.to_le_bytes();
    match format {
        // Eight-bit samples are stored unsigned.
        WavFormat::Int8 => out.write_all(&[(value + 128) as u8]),
        WavFormat::Int16 => out.write_all(&bytes[..2]),
        WavFormat::Int24 => out.write_all(&bytes[..3]),
        _ => out.write_all(&bytes),
    }
}

/// A WAV file open for reading from its first frame.
pub(super) struct Reader<R = BufReader<File>> {
    samples: Samples<R>,
    channels: usize,
    sample_rate: u32,
    format: WavFormat,
    frames: u64,
    layout: Option<Layout>,
}

/// Where a reader's samples come from.
enum Samples<R> {
    /// A RIFF file, which hound reads.
    Riff(hound::WavReader<R>),
    /// The data of a file whose data size hound does not take, an RF64 file or a RIFF file whose
    /// data goes on [`TO_THE_END`]: `container` bytes a sample, with `left` frames still to read
    /// into `bytes`.
    Data {
        file: R,
        container: usize,
        left: u64,
        bytes: Vec<u8>,
    },
}

impl Reader {
    pub(super) fn open(path: &Path) -> Result<Reader, FileError> {
        Reader::new(BufReader::new(File::open(path).map_err(io_read)?))
    }
}

impl<R: Read + Seek> Reader<R> {
    /// A reader of the RIFF or RF64 file `file`.
    pub(super) fn new(mut file: R) -> Result<Reader<R>, FileError> {
        let chunks = Chunks::read(&mut file).map_err(io_read)?;
        let mask = match mask_at(&mut file, chunks.fmt).map_err(io_read)? {
            Some(at) => {
                file.seek(SeekFrom::Start(at)).map_err(io_read)?;
                Some(read_u32(&mut file).map_err(io_read)?)
            }
            None => None,
        };
        let mut reader = if chunks.rf64 || chunks.to_the_end {
            let (Some((fmt_at, fmt_size)), Some((data_at, data_size))) = (chunks.fmt, chunks.data)
            else {
                return Err(FileError::Read(Box::new(HeaderProblem::Chunks)));
            };
            file.seek(SeekFrom::Start(fmt_at)).map_err(io_read)?;
            let fmt = Fmt::read(&mut file, fmt_size)?;
            file.seek(SeekFrom::Start(data_at)).map_err(io_read)?;
            let frame = fmt.container as u64 * u64::from(fmt.channels);
            Reader {
                channels: usize::from(fmt.channels),
                sample_rate: fmt.sample_rate,
                format: fmt.format,
                frames: data_size / frame,
                layout: None,
                samples: Samples::Data {
                    file,
                    container: fmt.container,
                    left: data_size / frame,
                    bytes: Vec::new(),
                },
            }
        } else {
            file.seek(SeekFrom::Start(0)).map_err(io_read)?;
            let reader = hound::WavReader::new(file).map_err(read_error)?;
            let spec = reader.spec();
            Reader {
                channels: usize::from(spec.channels),
                sample_rate: spec.sample_rate,
                format: WavFormat::of(spec).ok_or(FileError::Format)?,
                frames: u64::from(reader.duration()),
                layout: None,
                samples: Samples::Riff(reader),
            }
        };
        reader.layout = mask.and_then(|mask| layout_of_mask(mask, reader.channels));
        Ok(reader)
    }

    /// The layout the file's channel mask names, if it has one that names a layout's speakers.
    pub(super) fn layout(&self) -> Option<Layout> {
        self.layout
    }

    pub(super) fn channels(&self) -> usize {
        self.channels
    }

    pub(super) fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub(super) fn format(&self) -> WavFormat {
        self.format
    }

    pub(super) fn frames(&self) -> u64 {
        self.frames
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
        match (&mut self.samples, self.format.full_scale()) {
            (Samples::Riff(reader), None) => {
                for sample in reader.samples::<f32>().take(wanted) {
                    planar[read % channels].push(sample.map_err(read_error)?);
                    read += 1;
                }
            }
            (Samples::Riff(reader), Some(scale)) => {
                let scale = (1.0 / scale) as f32;
                for sample in reader.samples::<i32>().take(wanted) {
                    planar[read % channels].push(sample.map_err(read_error)? as f32 * scale);
                    read += 1;
                }
            }
            (
                Samples::Data {
                    file,
                    container,
                    left,
                    bytes,
                },
                _,
            ) => {
                let frames = (frames as u64).min(*left);
                // At most `frames` frames, so a usize.
                let length = (frames * (channels * *container) as u64) as usize;
                bytes.clear();
                // Read to the end rather than into a buffer of the claimed length, so that a
                // damaged size allocates no more than the file holds.
                file.take(length as u64)
                    .read_to_end(bytes)
                    .map_err(io_read)?;
                if bytes.len() < length {
                    return Err(io_read(io::ErrorKind::UnexpectedEof.into()));
                }
                for sample in bytes.chunks_exact(*container) {
                    planar[read % channels].push(decode(self.format, sample));
                    read += 1;
                }
                *left -= frames;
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

/// Where a writer's samples go.
enum Data<'a> {
    /// A RIFF file, which hound writes.
    Riff(hound::WavWriter<BufWriter<&'a File>>),
    /// The `data` chunk of an RF64 file, at its end.
    Rf64(BufWriter<&'a File>),
}

/// A WAV file being written into `file`, a frame at a time: a RIFF file, as hound writes it with
/// the pad byte after data of odd length added, for data that fits its 32-bit sizes, and an RF64
/// file for longer data.
pub(super) struct Writer<'a> {
    data: Data<'a>,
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
            data: Data::Riff(writer),
            file,
            format,
            channels,
            frames: 0,
            mask,
        })
    }

    /// Bytes a frame takes.
    fn frame_bytes(&self) -> u64 {
        self.channels as u64 * self.format.bytes()
    }

    /// Appends planar audio, one slice per channel, all of one length. Integer formats round to
    /// the nearest step and clip at full scale. Audio that takes the data past what a RIFF file
    /// counts moves the file to RF64 first.
    ///
    /// Fails with [`FileError::Write`] for audio past what an RF64 file holds.
    pub(super) fn write(&mut self, audio: &[&[f32]]) -> Result<(), FileError> {
        let frames = audio.first().map_or(0, |channel| channel.len());
        let total = self.frames + frames as u64;
        if !self.format.holds(self.channels, total) {
            return Err(FileError::Write(Box::new(OutputLength)));
        }
        if matches!(self.data, Data::Riff(_)) && padded(total * self.frame_bytes()) > RIFF_DATA {
            self.move_to_rf64()?;
        }
        let format = self.format;
        for frame in 0..frames {
            for channel in audio {
                let sample = channel[frame];
                match &mut self.data {
                    Data::Riff(writer) => match format.full_scale() {
                        None => writer.write_sample(sample),
                        Some(scale) => writer.write_sample(quantize(sample, scale)),
                    }
                    .map_err(write_error)?,
                    Data::Rf64(writer) => encode(format, sample, writer).map_err(io_write)?,
                }
            }
        }
        self.frames = total;
        Ok(())
    }

    /// Moves the file from RIFF to RF64: completes hound's file, moves its data on to make room
    /// for a `ds64` chunk, and puts an RF64 header before hound's chunks. Writing continues at
    /// the end of the data; the `ds64` chunk's sizes are written when the file is complete.
    fn move_to_rf64(&mut self) -> Result<(), FileError> {
        let Data::Riff(riff) =
            std::mem::replace(&mut self.data, Data::Rf64(BufWriter::new(self.file)))
        else {
            return Ok(());
        };
        riff.finalize().map_err(write_error)?;
        let mut file = self.file;
        let data = Chunks::read(&mut file)
            .map_err(io_write)?
            .data
            .ok_or_else(|| FileError::Write(Box::new(HeaderProblem::Chunks)))?
            .0;
        insert_ds64(file, data).map_err(io_write)
    }

    /// Completes the file's header, with the layout's channel mask where it has one, and returns
    /// the frames written. hound writes the mask of the lowest speakers, which names the speakers
    /// of few layouts.
    pub(super) fn finalize(self) -> Result<u64, FileError> {
        let bytes = self.frames * self.frame_bytes();
        match self.data {
            Data::Riff(writer) => {
                writer.finalize().map_err(write_error)?;
                if bytes % 2 == 1 {
                    pad_riff(self.file).map_err(io_write)?;
                }
            }
            Data::Rf64(writer) => {
                let sized = writer
                    .into_inner()
                    .map_err(io::IntoInnerError::into_error)
                    .and_then(|file| complete_rf64(file, self.frames, bytes));
                sized.map_err(io_write)?;
            }
        }
        let mut file = self.file;
        let written = Chunks::read(&mut file)
            .and_then(|chunks| mask_at(&mut file, chunks.fmt))
            .and_then(|at| match at {
                Some(at) => {
                    file.seek(SeekFrom::Start(at))?;
                    file.write_all(&self.mask.to_le_bytes())
                }
                None => Ok(()),
            });
        written.map_err(io_write)?;
        Ok(self.frames)
    }
}

/// Bytes data of `bytes` bytes takes in its chunk: a chunk of odd length is followed by a pad
/// byte.
fn padded(bytes: u64) -> u64 {
    bytes + bytes % 2
}

/// Follows the data of odd length of the RIFF file hound wrote into `file` with the pad byte,
/// which hound leaves out, and counts it in the file's RIFF size.
fn pad_riff(mut file: &File) -> io::Result<()> {
    let end = file.seek(SeekFrom::End(0))?;
    file.write_all(&[0])?;
    // A writer keeps data in a RIFF file only while its padded length fits the 32-bit size.
    let size = u32::try_from(end + 1 - 8).map_err(io::Error::other)?;
    file.seek(SeekFrom::Start(4))?;
    file.write_all(&size.to_le_bytes())
}

/// Turns the RIFF file hound wrote into `file`, whose data starts at `data`, into an RF64 file
/// with an empty `ds64` chunk, and leaves the file's position at its end.
fn insert_ds64(mut file: &File, data: u64) -> io::Result<()> {
    let end = file.seek(SeekFrom::End(0))?;
    // Within hound's header, before its data, so a usize.
    let mut header = vec![0; data as usize];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut header)?;
    // From the end back, so that each block is read before it is written over.
    let mut block = vec![0; MOVE_BLOCK as usize];
    let mut left = end;
    while left > data {
        let length = (left - data).min(MOVE_BLOCK);
        left -= length;
        let block = &mut block[..length as usize];
        file.seek(SeekFrom::Start(left))?;
        file.read_exact(block)?;
        file.seek(SeekFrom::Start(left + DS64_CHUNK))?;
        file.write_all(block)?;
    }
    let mut rf64 = Vec::with_capacity(header.len() + DS64_CHUNK as usize);
    rf64.extend_from_slice(b"RF64");
    rf64.extend_from_slice(&IN_DS64.to_le_bytes());
    rf64.extend_from_slice(b"WAVE");
    rf64.extend_from_slice(b"ds64");
    rf64.extend_from_slice(&(DS64_SIZES as u32).to_le_bytes());
    rf64.resize(rf64.len() + DS64_SIZES as usize, 0);
    // hound's chunks after its RIFF header, up to the data chunk's size.
    rf64.extend_from_slice(&header[12..header.len() - 4]);
    rf64.extend_from_slice(&IN_DS64.to_le_bytes());
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&rf64)?;
    file.seek(SeekFrom::End(0))?;
    Ok(())
}

/// Pads the RF64 file `file`'s data of `bytes` bytes, `frames` frames, to an even length and
/// writes its sizes into its `ds64` chunk.
fn complete_rf64(mut file: &File, frames: u64, bytes: u64) -> io::Result<()> {
    file.seek(SeekFrom::End(0))?;
    // A chunk of odd length is followed by a pad byte, which the RIFF size counts.
    if bytes % 2 == 1 {
        file.write_all(&[0])?;
    }
    let end = file.stream_position()?;
    let mut sizes = [0; 24];
    sizes[..8].copy_from_slice(&(end - 8).to_le_bytes());
    sizes[8..16].copy_from_slice(&bytes.to_le_bytes());
    sizes[16..].copy_from_slice(&frames.to_le_bytes());
    file.seek(SeekFrom::Start(DS64_AT))?;
    file.write_all(&sizes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_writer_refuses_frames_past_what_an_rf64_file_holds() {
        let file = tempfile::tempfile().unwrap();
        let mut writer = Writer::new(&file, 2, None, 48_000, WavFormat::Int16).unwrap();
        // An RF64 file's 64-bit size counts its data, up to 96 bytes of headers and a pad byte.
        let most = (u64::MAX - 97) / 4;
        assert!(WavFormat::Int16.holds(2, most));
        assert!(!WavFormat::Int16.holds(2, most + 1));
        let frame: [&[f32]; 2] = [&[0.0], &[0.0]];
        writer.frames = most - 1;
        writer.write(&frame).unwrap();
        assert!(matches!(writer.data, Data::Rf64(_)));
        match writer.write(&frame) {
            Err(FileError::Write(error)) => {
                assert!(error.is::<OutputLength>(), "{error:?}");
            }
            other => panic!("wrote {other:?}"),
        }
    }

    /// A file open for reading and writing at `path`.
    fn create(path: &Path) -> File {
        File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap()
    }

    #[test]
    fn data_past_riff_sizes_moves_to_rf64_with_its_sizes_and_a_pad_byte() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out.wav");
        let file = create(&path);
        let mut writer = Writer::new(&file, 1, None, 48_000, WavFormat::Int8).unwrap();
        // An odd number of one-byte samples past the limit, in pieces that cross it inside one.
        let frames = RIFF_DATA as usize + 1000;
        let samples: Vec<f32> = (0..frames)
            .map(|frame| (frame % 256) as f32 / 128.0 - 1.0)
            .collect();
        for piece in samples.chunks(3000) {
            writer.write(&[piece]).unwrap();
            assert_eq!(
                matches!(writer.data, Data::Rf64(_)),
                padded(writer.frames) > RIFF_DATA
            );
        }
        assert_eq!(writer.finalize().unwrap(), frames as u64);

        let bytes = std::fs::read(&path).unwrap();
        let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        // The header hound writes for mono 8-bit, after a ds64 chunk, then the padded data.
        let data = 12 + 36 + 24 + 8;
        assert_eq!(bytes.len(), data + frames + 1);
        assert_eq!(&bytes[..16], b"RF64\xff\xff\xff\xffWAVEds64");
        assert_eq!(
            (u64_at(20), u64_at(28), u64_at(36)),
            ((bytes.len() - 8) as u64, frames as u64, frames as u64)
        );
        assert_eq!(&bytes[data - 8..data], b"data\xff\xff\xff\xff");
        assert_eq!(bytes.last(), Some(&0));

        let mut reader = Reader::open(&path).unwrap();
        assert_eq!(
            (reader.channels(), reader.format(), reader.frames()),
            (1, WavFormat::Int8, frames as u64)
        );
        let mut read = Vec::new();
        let mut block = vec![Vec::new()];
        while reader.read(4096, &mut block).unwrap() > 0 {
            read.extend_from_slice(&block[0]);
        }
        assert_eq!(read, samples);
    }

    #[test]
    fn data_whose_pad_byte_takes_it_past_riff_sizes_moves_to_rf64() {
        assert_eq!(RIFF_DATA % 2, 1);
        let file = tempfile::tempfile().unwrap();
        let mut writer = Writer::new(&file, 1, None, 48_000, WavFormat::Int8).unwrap();
        let silence = vec![0.0; RIFF_DATA as usize - 1];
        writer.write(&[&silence]).unwrap();
        assert!(matches!(writer.data, Data::Riff(_)));
        writer.write(&[&[0.0]]).unwrap();
        assert!(matches!(writer.data, Data::Rf64(_)));
    }

    #[test]
    fn integer_samples_past_riff_sizes_come_back_as_written() {
        for format in [WavFormat::Int16, WavFormat::Int24, WavFormat::Int32] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("out.wav");
            let file = create(&path);
            let mut writer = Writer::new(&file, 2, None, 48_000, format).unwrap();
            // Ramps from negative full scale up, in steps every format holds exactly.
            let frames = (RIFF_DATA / (2 * format.bytes())) as usize + 1001;
            let ramp = |offset: usize| -> Vec<f32> {
                (0..frames)
                    .map(|frame| ((frame + offset) % 512) as f32 / 256.0 - 1.0)
                    .collect()
            };
            let (left, right) = (ramp(0), ramp(100));
            for (left, right) in left.chunks(3000).zip(right.chunks(3000)) {
                writer.write(&[left, right]).unwrap();
            }
            assert!(matches!(writer.data, Data::Rf64(_)));
            writer.finalize().unwrap();

            let mut reader = Reader::open(&path).unwrap();
            assert_eq!((reader.format(), reader.frames()), (format, frames as u64));
            let mut read = [Vec::new(), Vec::new()];
            let mut block = vec![Vec::new(); 2];
            while reader.read(4096, &mut block).unwrap() > 0 {
                for (read, block) in read.iter_mut().zip(&block) {
                    read.extend_from_slice(block);
                }
            }
            assert_eq!(read, [left, right], "{format:?}");
        }
    }

    /// The channel mask of the WAV file `layout` and `format` write `channels` channels in, and
    /// the layout a reader takes from it; written as RF64 when `rf64` says.
    fn written(
        channels: usize,
        layout: Option<Layout>,
        format: WavFormat,
        rf64: bool,
    ) -> (Option<u32>, Option<Layout>) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out.wav");
        let file = create(&path);
        let mut writer = Writer::new(&file, channels, layout, 48_000, format).unwrap();
        let silence = vec![0.0; 8];
        writer.write(&vec![silence.as_slice(); channels]).unwrap();
        if rf64 {
            writer.move_to_rf64().unwrap();
            writer.write(&vec![silence.as_slice(); channels]).unwrap();
        }
        writer.finalize().unwrap();
        let mut file = File::open(&path).unwrap();
        let chunks = Chunks::read(&mut file).unwrap();
        assert_eq!(chunks.rf64, rf64);
        let mask = mask_at(&mut file, chunks.fmt).unwrap().map(|at| {
            file.seek(SeekFrom::Start(at)).unwrap();
            read_u32(&mut file).unwrap()
        });
        (mask, Reader::open(&path).unwrap().layout())
    }

    #[test]
    fn a_file_names_its_layouts_speakers_and_is_read_back_in_that_layout() {
        for rf64 in [false, true] {
            assert_eq!(
                written(4, Some(Layout::Quad), WavFormat::Int24, rf64),
                (Some(0x33), Some(Layout::Quad))
            );
            assert_eq!(
                written(8, Some(Layout::Surround71), WavFormat::Float32, rf64),
                (Some(0x63f), Some(Layout::Surround71))
            );
            for (layout, mask) in [
                (Layout::Lcrs, 0x107),
                (Layout::Surround60, 0x137),
                (Layout::Surround61, 0x13f),
                (Layout::Surround70Sdds, 0xf7),
                (Layout::Surround71Sdds, 0xff),
                (Layout::Surround504, 0x2d037),
                (Layout::Surround704, 0x2d637),
            ] {
                assert_eq!(
                    written(layout.channels(), Some(layout), WavFormat::Float32, rf64),
                    (Some(mask), Some(layout))
                );
            }
            assert_eq!(
                written(1, Some(Layout::Mono), WavFormat::Int24, rf64),
                (Some(0x4), Some(Layout::Mono))
            );
        }
    }

    #[test]
    fn a_layout_of_channels_no_speakers_name_writes_none_and_reads_as_no_layout() {
        assert_eq!(
            written(64, Some(Layout::Ambisonics7), WavFormat::Float32, false),
            (Some(0), None)
        );
        assert_eq!(
            written(4, Some(Layout::Ambisonics1), WavFormat::Int24, false),
            (Some(0), None)
        );
        assert_eq!(
            written(8, Some(Layout::Surround512), WavFormat::Int24, false),
            (Some(0), None)
        );
    }

    #[test]
    fn without_a_layout_a_file_names_the_first_layout_of_its_channels() {
        assert_eq!(
            written(4, None, WavFormat::Int24, false),
            (Some(0x33), Some(Layout::Quad))
        );
        assert_eq!(written(2, None, WavFormat::Int16, false), (None, None));
    }
}
