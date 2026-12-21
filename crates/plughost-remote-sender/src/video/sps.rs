//! Rewrites the sequence parameter sets of an `avcC` record to say that no frame is reordered. VideoToolbox writes no
//! bitstream restriction, and a decoder that finds no `max_num_reorder_frames` (Chromium's, for one) holds back as many
//! frames as the level's picture buffer takes before it shows one: about five at the editors' sizes. A VUI the encoder
//! wrote, as for a picture tagged with its colours, keeps its fields and gets the restriction.

use std::sync::Once;

/// The `avcC` record with each SPS saying that no frame is reordered. A record or an SPS this cannot read stays as it
/// is, and is logged once, since the viewers' decoders then hold frames back.
pub(crate) fn without_reordering(record: &[u8]) -> Vec<u8> {
    rewritten(record).unwrap_or_else(|| {
        static LOGGED: Once = Once::new();
        LOGGED.call_once(|| {
            tracing::warn!(
                "an SPS of the stream was not read, so it does not say that no frame is \
     reordered: viewers' decoders may hold frames back"
            )
        });
        record.to_vec()
    })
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
        let sps = sps_without_reordering(sps)?;
        out.extend_from_slice(&u16::try_from(sps.len()).ok()?.to_be_bytes());
        out.extend_from_slice(&sps);
        at += 2 + length;
    }
    out.extend_from_slice(record.get(at..)?);
    Some(out)
}

/// An SPS NAL unit whose VUI says that no frame is reordered: the VUI it has with `bitstream_restriction` in place of
/// any it had, or one that holds only that.
fn sps_without_reordering(nal: &[u8]) -> Option<Vec<u8>> {
    let header = *nal.first()?;
    let payload = rbsp(&nal[1..]);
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
    let mut writer = if reader.bits(1)? == 1 {
        skip_vui_before_restriction(&mut reader)?;
        BitWriter::new_with_bits(&payload, reader.at)
    } else {
        let mut writer = BitWriter::new_with_bits(&payload, vui_flag);
        writer.put(1, 1);
        // No aspect ratio, overscan, video signal, chroma location, timing, HRD or picture structure.
        writer.put(0, 8);
        writer
    };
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
    out.extend(escaped(&writer.out));
    Some(out)
}

/// A NAL unit's payload without its emulation prevention bytes.
fn rbsp(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len());
    let mut zeros = 0;
    for &byte in payload {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// An RBSP as a NAL unit's payload, with emulation prevention bytes where two zeros come before a byte of 3 or less.
fn escaped(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len() + rbsp.len() / 64);
    let mut zeros = 0;
    for &byte in rbsp {
        if zeros >= 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// Reads a VUI up to its `bitstream_restriction_flag`.
fn skip_vui_before_restriction(reader: &mut BitReader<'_>) -> Option<()> {
    // aspect_ratio_info: an Extended_SAR's width and height follow 255.
    if reader.bits(1)? == 1 && reader.bits(8)? == 255 {
        reader.bits(32)?;
    }
    // overscan_info
    if reader.bits(1)? == 1 {
        reader.bits(1)?;
    }
    // video_signal_type: format and range, then any colour primaries, transfer and matrix.
    if reader.bits(1)? == 1 {
        reader.bits(4)?;
        if reader.bits(1)? == 1 {
            reader.bits(24)?;
        }
    }
    // chroma_loc_info
    if reader.bits(1)? == 1 {
        reader.ue()?;
        reader.ue()?;
    }
    // timing_info: units in a tick, time scale, fixed frame rate.
    if reader.bits(1)? == 1 {
        reader.bits(32)?;
        reader.bits(32)?;
        reader.bits(1)?;
    }
    let nal_hrd = reader.bits(1)? == 1;
    if nal_hrd {
        skip_hrd(reader)?;
    }
    let vcl_hrd = reader.bits(1)? == 1;
    if vcl_hrd {
        skip_hrd(reader)?;
    }
    if nal_hrd || vcl_hrd {
        // low_delay_hrd_flag
        reader.bits(1)?;
    }
    // pic_struct_present_flag
    reader.bits(1)?;
    Some(())
}

/// Reads `hrd_parameters`.
fn skip_hrd(reader: &mut BitReader<'_>) -> Option<()> {
    let cpb_count = reader.ue()?.checked_add(1)?;
    // bit_rate_scale, cpb_size_scale
    reader.bits(8)?;
    for _ in 0..cpb_count {
        reader.ue()?;
        reader.ue()?;
        reader.bits(1)?;
    }
    // The four lengths of the delays and offset.
    reader.bits(20)?;
    Some(())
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
            *self
                .out
                .last_mut()
                .expect("a byte is pushed before a bit is set in it") |= bit << (7 - self.bits % 8);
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

    /// Reads the fields of an SPS like `sps`'s before its VUI flag.
    fn before_vui(reader: &mut BitReader<'_>) -> Option<()> {
        reader.bits(24)?;
        for _ in 0..4 {
            reader.ue()?;
        }
        reader.bits(1)?;
        reader.ue()?;
        reader.ue()?;
        reader.bits(3)?;
        Some(())
    }

    /// A Constrained Baseline SPS whose VUI holds the colours the encoder writes for a tagged picture (BT.709, limited
    /// range) and timing, and no bitstream restriction.
    fn sps_with_colours() -> Vec<u8> {
        let without = sps();
        let mut reader = BitReader {
            data: &without[1..],
            at: 0,
        };
        before_vui(&mut reader).expect("the fields before the VUI flag");
        let mut writer = BitWriter::new_with_bits(&without[1..], reader.at);
        writer.put(1, 1);
        // No aspect ratio or overscan; video signal: unspecified format, limited range, BT.709 colours.
        writer.put(0, 2);
        writer.put(1, 1);
        writer.put(5, 3);
        writer.put(0, 1);
        writer.put(1, 1);
        for value in [1, 1, 1] {
            writer.put(value, 8);
        }
        // No chroma location; timing at 60 fields a second, not fixed.
        writer.put(0, 1);
        writer.put(1, 1);
        writer.put(1, 32);
        writer.put(120, 32);
        writer.put(0, 1);
        // No HRD, no picture structure, no bitstream restriction, the stop bit.
        writer.put(0, 4);
        writer.put(1, 1);
        let mut nal = vec![0x67];
        nal.extend(escaped(&writer.out));
        nal
    }

    /// `max_num_reorder_frames` and `max_dec_frame_buffering` of an SPS like `sps`'s with a VUI, if it has them.
    fn restriction_after_vui(nal: &[u8]) -> Option<(u32, u32)> {
        let payload = rbsp(&nal[1..]);
        let mut reader = BitReader {
            data: &payload,
            at: 0,
        };
        before_vui(&mut reader)?;
        if reader.bits(1)? == 0 {
            return None;
        }
        skip_vui_before_restriction(&mut reader)?;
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
    fn an_sps_with_a_vui_keeps_its_fields_and_gains_a_restriction_that_reorders_no_frame() {
        let colours = sps_with_colours();
        let rewritten = sps_without_reordering(&colours).expect("the SPS is read");

        assert_eq!(restriction_after_vui(&colours), None);
        assert_eq!(restriction_after_vui(&rewritten), Some((0, 1)));
        let fields = |nal: &[u8]| {
            let payload = rbsp(&nal[1..]);
            let mut reader = BitReader {
                data: &payload,
                at: 0,
            };
            before_vui(&mut reader).expect("the fields before the VUI flag");
            reader.bits(1).expect("the VUI flag");
            let start = reader.at;
            skip_vui_before_restriction(&mut reader).expect("the VUI");
            let end = reader.at;
            let mut bits = BitReader {
                data: &payload,
                at: start,
            };
            (start..end)
                .map(|_| bits.bit().expect("a bit"))
                .collect::<Vec<u32>>()
        };
        assert_eq!(
            fields(&rewritten),
            fields(&colours),
            "the colours and timing stay"
        );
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
