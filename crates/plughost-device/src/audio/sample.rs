//! The sample formats of devices that do not take `f32` alone, all little-endian.

/// How a device writes a sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFormat {
    /// 32-bit floats, 1.0 at full scale.
    F32,
    /// 32-bit integers.
    I32,
    /// 24 bits in three bytes.
    I24,
    /// 24 bits in the low three of four bytes, the fourth of which means nothing.
    I24In32,
    /// 16-bit integers.
    I16,
}

/// Full scale of the integers, which their largest value is one step short of.
const FULL_16: f32 = 32_768.0;
const FULL_24: f32 = 8_388_608.0;
const FULL_32: f32 = 2_147_483_648.0;

impl SampleFormat {
    /// Bytes from one sample to the next where they are side by side.
    pub fn bytes(self) -> usize {
        match self {
            SampleFormat::F32 | SampleFormat::I32 | SampleFormat::I24In32 => 4,
            SampleFormat::I24 => 3,
            SampleFormat::I16 => 2,
        }
    }

    /// Fills `into` with the samples of `from`, the first at its start and each `stride` bytes
    /// after the one before.
    pub fn decode(self, from: &[u8], stride: usize, into: &mut [f32]) {
        match self {
            SampleFormat::F32 => read(from, stride, into, f32::from_le_bytes),
            SampleFormat::I32 => read(from, stride, into, |bytes| {
                i32::from_le_bytes(bytes) as f32 / FULL_32
            }),
            SampleFormat::I24 => read(from, stride, into, |[low, middle, high]| {
                (i32::from_le_bytes([0, low, middle, high]) >> 8) as f32 / FULL_24
            }),
            SampleFormat::I24In32 => read(from, stride, into, |[low, middle, high, _]| {
                (i32::from_le_bytes([0, low, middle, high]) >> 8) as f32 / FULL_24
            }),
            SampleFormat::I16 => read(from, stride, into, |bytes| {
                f32::from(i16::from_le_bytes(bytes)) / FULL_16
            }),
        }
    }

    /// Writes the samples of `from` into `into`, the first at its start and each `stride` bytes
    /// after the one before. An integer format takes what is beyond full scale as full scale, and
    /// what is not a number as silence.
    pub fn encode(self, from: &[f32], into: &mut [u8], stride: usize) {
        match self {
            SampleFormat::F32 => write(from, into, stride, f32::to_le_bytes),
            SampleFormat::I32 => write(from, into, stride, |sample| {
                // The cast stays within the integer's range and makes 0 of what is not a number.
                ((sample * FULL_32).round() as i32).to_le_bytes()
            }),
            SampleFormat::I24 => write(from, into, stride, |sample| {
                let [low, middle, high, _] = integer_24(sample).to_le_bytes();
                [low, middle, high]
            }),
            SampleFormat::I24In32 => {
                write(from, into, stride, |sample| {
                    integer_24(sample).to_le_bytes()
                });
            }
            SampleFormat::I16 => write(from, into, stride, |sample| {
                ((sample * FULL_16).round() as i16).to_le_bytes()
            }),
        }
    }
}

fn integer_24(sample: f32) -> i32 {
    ((sample * FULL_24).round() as i32).clamp(-(1 << 23), (1 << 23) - 1)
}

fn read<const BYTES: usize>(
    from: &[u8],
    stride: usize,
    into: &mut [f32],
    decode: impl Fn([u8; BYTES]) -> f32,
) {
    for (sample, place) in into.iter_mut().zip(from.chunks(stride)) {
        if let Some(bytes) = place.first_chunk() {
            *sample = decode(*bytes);
        }
    }
}

fn write<const BYTES: usize>(
    from: &[f32],
    into: &mut [u8],
    stride: usize,
    encode: impl Fn(f32) -> [u8; BYTES],
) {
    for (sample, place) in from.iter().zip(into.chunks_mut(stride)) {
        if let Some(bytes) = place.first_chunk_mut() {
            *bytes = encode(*sample);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_format_returns_what_it_was_given_within_half_a_step_and_stays_at_full_scale() {
        const SAMPLES: [f32; 7] = [0.0, 0.3, -0.7, 1e-6, -1.0, 1.0, 0.999_999];
        const BEYOND: [f32; 5] = [1.0, 1.5, -1.5, f32::INFINITY, f32::NAN];
        const UNTOUCHED: u8 = 0xa5;
        for (format, bits) in [
            (SampleFormat::F32, None),
            (SampleFormat::I32, Some(32)),
            (SampleFormat::I24, Some(24)),
            (SampleFormat::I24In32, Some(24)),
            (SampleFormat::I16, Some(16)),
        ] {
            let step = bits.map_or(0.0, |bits| f64::powi(2.0, 1 - bits));
            for stride in [format.bytes(), format.bytes() + 3] {
                let through = |samples: &[f32]| {
                    let mut bytes = vec![UNTOUCHED; samples.len() * stride];
                    format.encode(samples, &mut bytes, stride);
                    for place in bytes.chunks(stride) {
                        let beside = &place[format.bytes()..];
                        assert!(beside.iter().all(|byte| *byte == UNTOUCHED), "{format:?}");
                    }
                    if format == SampleFormat::I24In32 {
                        for place in bytes.chunks_mut(stride) {
                            place[3] = UNTOUCHED;
                        }
                    }
                    let mut back = vec![9.0; samples.len()];
                    format.decode(&bytes, stride, &mut back);
                    back
                };
                for (given, back) in SAMPLES.iter().zip(through(&SAMPLES)) {
                    // The largest integer is a step below full scale.
                    let most = if *given > 1.0 - step as f32 {
                        step
                    } else {
                        step / 2.0
                    };
                    let off = (f64::from(back) - f64::from(*given)).abs();
                    // An `f32` holds 24 bits of what a wider integer does.
                    let most = most.max(f64::from(given.abs() * f32::EPSILON));
                    assert!(off <= most, "{format:?} at {stride}: {back} for {given}");
                }
                if bits.is_some() {
                    let [full, over, under, infinite, not_a_number] = through(&BEYOND)[..] else {
                        unreachable!()
                    };
                    assert!(full > 0.99, "{format:?}: {full}");
                    assert_eq!([over, infinite], [full; 2], "{format:?}");
                    assert_eq!([under, not_a_number], [-1.0, 0.0], "{format:?}");
                }
            }
        }
    }
}
