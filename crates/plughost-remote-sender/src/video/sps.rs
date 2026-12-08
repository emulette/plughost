//! Rewrites the sequence parameter sets of an `avcC` record to say that no frame is reordered. VideoToolbox writes no
//! VUI, and a decoder that finds no `max_num_reorder_frames` (Chromium's, for one) holds back as many frames as the
//! level's picture buffer takes before it shows one: about five at the editors' sizes.

use crate::video::errors;

/// The `avcC` record with each SPS saying that no frame is reordered. A record or an SPS this cannot read stays as it
/// is.
pub(crate) fn without_reordering(record: &[u8]) -> Vec<u8> {
    rewritten(record).unwrap_or_else(|| record.to_vec())
}

/// `avcC`: 5 header bytes, the SPS count in the low 5 bits of the sixth, each SPS behind a 16-bit length, then the
/// PPS part, which is copied.
fn rewritten(record: &[u8]) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = record.get(..6)?.to_vec();
    let count = record[5] & 0x1f;
    let mut at = 6;
    for _ in 0..count {
        let length = usize::from(u16::from_be_bytes([*record.get(at)?, *record.get(at + 1)?]));
        let sps = record.get(at + 2..at + 2 + length)?;
        let sps = sps_without_reordering(sps).unwrap_or_else(|| sps.to_vec());
        out.extend_from_slice(&u16::try_from(sps.len()).ok()?.to_be_bytes());
        out.extend_from_slice(&sps);
        at += 2 + length;
    }
    out.extend_from_slice(record.get(at..)?);
    Some(out)
}

/// An SPS NAL unit with a VUI that holds only `bitstream_restriction`, when it has no VUI yet.
fn sps_without_reordering(nal: &[u8]) -> Option<Vec<u8>> {
    let header = *nal.first()?;
    // Emulation prevention bytes go out while reading and back in after writing.
    let mut payload = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &byte in &nal[1..] {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        payload.push(byte);
    }
    let mut reader = BitReader {
        data: &payload,
        at: 0,
    };
    let profile = reader.bits(8)?;
    reader.bits(16)?;
    reader.ue()?;
    if matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        if reader.ue()? == 3 {
            reader.bits(1)?;
        }
        reader.ue()?;
        reader.ue()?;
        reader.bits(1)?;
        // Scaling matrices are not read.
        if reader.bits(1)? == 1 {
            return None;
        }
    }
    reader.ue()?;
    match reader.ue()? {
        0 => {
            reader.ue()?;
        }
        2 => {}
        _ => return None,
    }
    let references = reader.ue()?;
    reader.bits(1)?;
    reader.ue()?;
    reader.ue()?;
    if reader.bits(1)? == 0 {
        reader.bits(1)?;
    }
    reader.bits(1)?;
    if reader.bits(1)? == 1 {
        for _ in 0..4 {
            reader.ue()?;
        }
    }
    let vui_flag = reader.at;
    if reader.bits(1)? == 1 {
        return None;
    }

    let mut writer = BitWriter::new_with_bits(&payload, vui_flag);
    writer.put(1, 1);
    // No aspect ratio, overscan, video signal, chroma location, timing, HRD or picture structure.
    writer.put(0, 8);
    // bitstream_restriction: motion vectors may cross picture edges, no byte or bit limits, the default motion vector
    // range, nothing reordered, a buffer of the reference frames.
    writer.put(1, 1);
    writer.put(1, 1);
    for value in [0, 0, 16, 16, 0, references.max(1)] {
        writer.put_ue(value);
    }
    // The stop bit; the rest of its byte stays zero.
    writer.put(1, 1);

    let mut out = vec![header];
    let mut zeros = 0;
    for byte in writer.out {
        if zeros >= 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    Some(out)
}

/// Reads the big-endian bits of an RBSP.
struct BitReader<'a> {
    data: &'a [u8],
    at: usize,
}

impl BitReader<'_> {
    fn bit(&mut self) -> Option<u32> {
        let byte = self.data.get(self.at / 8)?;
        let bit = (byte >> (7 - self.at % 8)) & 1;
        self.at += 1;
        Some(u32::from(bit))
    }

    fn bits(&mut self, count: u32) -> Option<u32> {
        let mut value = 0;
        for _ in 0..count {
            value = value << 1 | self.bit()?;
        }
        Some(value)
    }

    /// An unsigned Exp-Golomb value.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }
}

/// Writes the big-endian bits of an RBSP.
struct BitWriter {
    out: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    /// A writer that starts with the first `keep` bits of `data`.
    fn new_with_bits(data: &[u8], keep: usize) -> Self {
        let mut writer = Self {
            out: Vec::new(),
            bits: 0,
        };
        let mut reader = BitReader { data, at: 0 };
        for _ in 0..keep {
            writer.put(reader.bit().unwrap_or(0), 1);
        }
        writer
    }

    fn put(&mut self, value: u32, count: u32) {
        for shift in (0..count).rev() {
            if self.bits.is_multiple_of(8) {
                self.out.push(0);
            }
            let bit = u8::from((value >> shift) & 1 == 1);
            *self.out.last_mut().expect(errors::BYTE_PUSHED) |= bit << (7 - self.bits % 8);
            self.bits += 1;
        }
    }

    fn put_ue(&mut self, value: u32) {
        let coded = value + 1;
        let length = 32 - coded.leading_zeros();
        self.put(0, length - 1);
        self.put(coded, length);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Constrained Baseline SPS without a VUI: profile 66, level 31, one reference frame, 320x240.
    fn sps() -> Vec<u8> {
        let mut writer = BitWriter {
            out: Vec::new(),
            bits: 0,
        };
        writer.put(66, 8);
        writer.put(0xc0, 8);
        writer.put(31, 8);
        // seq_parameter_set_id, log2_max_frame_num_minus4, pic_order_cnt_type 2.
        for value in [0, 0, 2] {
            writer.put_ue(value);
        }
        // max_num_ref_frames, then gaps_in_frame_num_value_allowed_flag.
        writer.put_ue(1);
        writer.put(0, 1);
        // 20 by 15 macroblocks.
        writer.put_ue(19);
        writer.put_ue(14);
        // frame_mbs_only, direct_8x8_inference, no cropping, no VUI, the stop bit.
        writer.put(1, 1);
        writer.put(1, 1);
        writer.put(0, 1);
        writer.put(0, 1);
        writer.put(1, 1);
        let mut nal = vec![0x67];
        nal.extend_from_slice(&writer.out);
        nal
    }

    /// What a decoder reads after the fields an SPS without a VUI ends with: the VUI flag and, in a VUI that holds
    /// only the bitstream restriction, `max_num_reorder_frames` and `max_dec_frame_buffering`.
    fn restriction(nal: &[u8]) -> Option<(u32, u32)> {
        let mut reader = BitReader {
            data: &nal[1..],
            at: 0,
        };
        reader.bits(24)?;
        for _ in 0..4 {
            reader.ue()?;
        }
        reader.bits(1)?;
        reader.ue()?;
        reader.ue()?;
        reader.bits(3)?;
        if reader.bits(1)? == 0 {
            return None;
        }
        reader.bits(8)?;
        if reader.bits(1)? == 0 {
            return None;
        }
        reader.bits(1)?;
        for _ in 0..4 {
            reader.ue()?;
        }
        Some((reader.ue()?, reader.ue()?))
    }

    #[test]
    fn an_sps_without_a_vui_gains_one_that_reorders_no_frame() {
        let rewritten = sps_without_reordering(&sps()).expect("the SPS is read");

        assert_eq!(restriction(&sps()), None);
        assert_eq!(restriction(&rewritten), Some((0, 1)));
    }

    #[test]
    fn a_record_keeps_its_header_and_pps_around_the_rewritten_sps() {
        let sps = sps();
        let pps = [0x68, 0xce, 0x3c, 0x80];
        let mut record = vec![1, 66, 0xc0, 31, 0xff, 0xe1];
        record.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        record.extend_from_slice(&sps);
        record.push(1);
        record.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        record.extend_from_slice(&pps);

        let rewritten = without_reordering(&record);

        let length = usize::from(u16::from_be_bytes([rewritten[6], rewritten[7]]));
        assert_eq!(rewritten[..6], record[..6]);
        assert_eq!(restriction(&rewritten[8..8 + length]), Some((0, 1)));
        assert_eq!(rewritten[8 + length..], record[8 + sps.len()..]);
    }

    #[test]
    fn a_record_cut_short_stays_as_it_is() {
        let record = [1, 66, 0xc0, 31, 0xff, 0xe1, 0, 40, 0x67];

        assert_eq!(without_reordering(&record), record);
    }
}
