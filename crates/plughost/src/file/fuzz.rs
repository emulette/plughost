//! Entry point shared by the WAV corpus tests and coverage-guided fuzzing.
use std::io::Cursor;

use super::BLOCK;
use super::wav::Reader;

/// Reads a RIFF or RF64 WAV file's header and every frame through the production reader, and
/// returns the frames its header gives and the frames read; `None` for a file it refuses.
pub(crate) fn wav(bytes: &[u8]) -> Option<(u64, u64)> {
    let mut reader = Reader::new(Cursor::new(bytes)).ok()?;
    let mut planar = vec![Vec::new(); reader.channels()];
    let mut read = 0;
    loop {
        match reader.read(BLOCK, &mut planar).ok()? {
            0 => return Some((reader.frames(), read)),
            frames => read += frames as u64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Layout;
    use crate::file::{WavFormat, WavInfo};

    /// The header of the WAV file `bytes` as a reader gives it, and all its samples.
    fn decoded(bytes: &[u8]) -> (WavInfo, Vec<Vec<f32>>) {
        let mut reader = Reader::new(Cursor::new(bytes)).unwrap();
        let header = WavInfo {
            channels: reader.channels(),
            sample_rate: reader.sample_rate(),
            format: reader.format(),
            frames: reader.frames(),
            layout: reader.layout(),
        };
        let mut planar = vec![Vec::new(); reader.channels()];
        reader.read(BLOCK, &mut planar).unwrap();
        (header, planar)
    }

    #[test]
    fn corpus_wav_reads_riff_and_rf64_files_alike_and_rejects_damaged_ones() {
        for bytes in [
            &include_bytes!("corpus/wav/riff-int8-mono.wav")[..],
            include_bytes!("corpus/wav/riff-int16-stereo.wav"),
            include_bytes!("corpus/wav/riff-int24-quad.wav"),
            include_bytes!("corpus/wav/riff-float32-surround71.wav"),
            include_bytes!("corpus/wav/riff-late-fmt.wav"),
            include_bytes!("corpus/wav/rf64-int8-mono.wav"),
            include_bytes!("corpus/wav/rf64-int24-quad.wav"),
            include_bytes!("corpus/wav/rf64-table.wav"),
        ] {
            assert_eq!(wav(bytes), Some((101, 101)));
        }
        let quad = decoded(include_bytes!("corpus/wav/riff-int24-quad.wav"));
        assert_eq!(
            quad.0,
            WavInfo {
                channels: 4,
                sample_rate: 48_000,
                format: WavFormat::Int24,
                frames: 101,
                layout: Some(Layout::Quad),
            }
        );
        // The channel mask in a `fmt ` chunk after the first 4096 bytes.
        assert_eq!(
            decoded(include_bytes!("corpus/wav/riff-late-fmt.wav")),
            quad
        );
        assert_eq!(
            decoded(include_bytes!("corpus/wav/rf64-int24-quad.wav")),
            quad
        );
        let mono = decoded(include_bytes!("corpus/wav/riff-int8-mono.wav"));
        assert_eq!(
            mono.0,
            WavInfo {
                channels: 1,
                sample_rate: 48_000,
                format: WavFormat::Int8,
                frames: 101,
                layout: None,
            }
        );
        assert_eq!(
            decoded(include_bytes!("corpus/wav/rf64-int8-mono.wav")),
            mono
        );
        // A chunk whose size the ds64 table gives is passed over.
        assert_eq!(decoded(include_bytes!("corpus/wav/rf64-table.wav")), mono);
        for bytes in [
            // No ds64 chunk to give the data chunk's size.
            &include_bytes!("corpus/wav/rf64-no-ds64.wav")[..],
            // Data cut short of the size the ds64 chunk gives.
            include_bytes!("corpus/wav/rf64-truncated.wav"),
        ] {
            assert_eq!(wav(bytes), None);
        }
    }
}
