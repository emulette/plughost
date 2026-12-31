//! Entry points shared by parser corpus tests and coverage-guided fuzzing.
use std::io::Cursor;

use super::BLOCK;
use super::midi::{DEFAULT_TEMPO, Message, Song};
use super::wav::Reader;
use crate::{Event, EventData};

/// Reads a RIFF or RF64 WAV file's header and every frame through the production reader, and
/// returns the frames its header gives and the frames read; `None` for a file it refuses.
pub fn wav(bytes: &[u8]) -> Option<(u64, u64)> {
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

/// Reads a Standard MIDI File into the song a chain plays; whether it is taken. The events of a
/// song that is are in time order, within its length and valid, and its transports valid, from
/// sample 0 on and in increasing sample order: what the render takes without a check.
pub fn midi(bytes: &[u8]) -> bool {
    let Ok(song) = Song::read(bytes, 48_000, DEFAULT_TEMPO) else {
        return false;
    };
    assert_eq!(song.events.len(), song.tracks.len());
    assert!(song.events.is_sorted_by_key(|(sample, _)| *sample));
    assert!(
        song.events
            .last()
            .is_none_or(|(sample, _)| *sample < song.frames)
    );
    for (_, message) in &song.events {
        let data = match message {
            Message::Midi(bytes) => EventData::Midi(*bytes),
            Message::SysEx(bytes) => EventData::SysEx(bytes),
        };
        assert!(Event::new(0, data).is_valid());
    }
    assert_eq!(song.transport.first().map(|(sample, _)| *sample), Some(0));
    assert!(song.transport.is_sorted_by(|(a, _), (b, _)| a < b));
    for (_, transport) in &song.transport {
        assert!(transport.validate().is_ok());
    }
    true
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
        // A RIFF file written before its length was known is read to its end, up to its last
        // whole frame.
        let mut streamed = include_bytes!("corpus/wav/riff-int24-quad.wav").to_vec();
        let data_at = (streamed.windows(4)).position(|id| id == b"data").unwrap();
        for size_at in [4, data_at + 4] {
            streamed[size_at..size_at + 4].fill(0xff);
        }
        assert_eq!(decoded(&streamed), quad);
        streamed.pop();
        assert_eq!(wav(&streamed), Some((100, 100)));
        for bytes in [
            // No ds64 chunk to give the data chunk's size.
            &include_bytes!("corpus/wav/rf64-no-ds64.wav")[..],
            // Data cut short of the size the ds64 chunk gives.
            include_bytes!("corpus/wav/rf64-truncated.wav"),
        ] {
            assert_eq!(wav(bytes), None);
        }
    }

    #[test]
    fn corpus_midi_reads_songs_by_quarter_notes_or_frames_and_in_an_rmid_file() {
        for bytes in [
            &include_bytes!("corpus/midi/tracks.mid")[..],
            include_bytes!("corpus/midi/smpte.mid"),
            include_bytes!("corpus/midi/rmid.rmi"),
        ] {
            assert!(midi(bytes));
        }
        // The first header's division is one midly reads; the next header's is not.
        assert!(!midi(include_bytes!(
            "corpus/midi/second-header-minus-128-frames.mid"
        )));
    }
}
