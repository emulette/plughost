//! The formats of a stream as PipeWire's plain old data ("POD"): the one offered is written, and the
//! rate of the one agreed on is read, as is the latency of what the stream is linked to. Each value is
//! its size in bytes and its type, then its body, padded to 8 bytes.

use std::ffi::c_void;

use crate::audio::Direction;

const ID: u32 = 3;
const INT: u32 = 4;
const LONG: u32 = 5;
const FLOAT: u32 = 6;
const ARRAY: u32 = 13;
const OBJECT: u32 = 15;
const CHOICE: u32 = 19;

/// The object that holds a format.
const FORMAT: u32 = 0x4_0003;
/// What an offered format is for.
const ENUM_FORMAT: u32 = 3;

const MEDIA_TYPE: u32 = 1;
const MEDIA_SUBTYPE: u32 = 2;
const SAMPLE_FORMAT: u32 = 0x1_0001;
const RATE: u32 = 0x1_0003;
const CHANNELS: u32 = 0x1_0004;
const POSITION: u32 = 0x1_0005;

/// The object that holds a latency.
const LATENCY: u32 = 0x4_000b;

const LATENCY_DIRECTION: u32 = 1;
const MOST_QUANTA: u32 = 3;
const MOST_FRAMES: u32 = 5;
const MOST_NANOSECONDS: u32 = 7;

const AUDIO: u32 = 1;
const RAW: u32 = 1;
/// A plane of `f32` for each channel.
const F32P: u32 = 0x206;

/// The size of a value's size and type, and what everything is padded to.
const PAIR: usize = 8;
/// The largest value there may be, as the library has it.
const LARGEST: usize = 1 << 20;

/// The channel positions that have a name of their own, in the order of their numbers, and the number
/// of the first.
const FIRST_POSITION: u32 = 2;
const POSITIONS: [&str; 36] = [
    "MONO", "FL", "FR", "FC", "LFE", "SL", "SR", "FLC", "FRC", "RC", "RL", "RR", "TC", "TFL",
    "TFC", "TFR", "TRL", "TRC", "TRR", "RLC", "RRC", "FLW", "FRW", "LFE2", "FLH", "FCH", "FRH",
    "TFLC", "TFRC", "TSL", "TSR", "LLFE", "RLFE", "BC", "BLC", "BRC",
];
/// The first of the numbered positions, and how many there are.
const AUX: u32 = 0x1000;
const AUX_COUNT: u32 = 0x1000;
/// A position that has no number here.
const UNKNOWN: u32 = 0;

/// Two words, aligned as a value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C, align(8))]
pub(super) struct Pair(u32, u32);

/// The number of the channel position that a port names as `name`.
pub(super) fn position(name: &str) -> u32 {
    if let Some(number) = name.strip_prefix("AUX") {
        let number = number
            .parse()
            .ok()
            .filter(|number: &u32| *number < AUX_COUNT);
        return number.map_or(UNKNOWN, |number| AUX + number);
    }
    (POSITIONS.iter())
        .zip(FIRST_POSITION..)
        .find(|(known, _)| **known == name)
        .map_or(UNKNOWN, |(_, position)| position)
}

/// The format of a stream with channels at `positions`, which leaves the rate open.
pub(super) fn offer(positions: &[u32]) -> Vec<Pair> {
    let mut pod = vec![Pair(0, OBJECT), Pair(FORMAT, ENUM_FORMAT)];
    let word = size_of::<u32>();
    for (key, kind, value) in [
        (MEDIA_TYPE, ID, AUDIO),
        (MEDIA_SUBTYPE, ID, RAW),
        (SAMPLE_FORMAT, ID, F32P),
        (CHANNELS, INT, positions.len() as u32),
    ] {
        pod.extend([Pair(key, 0), Pair(word as u32, kind), Pair(value, 0)]);
    }
    let size = PAIR + size_of_val(positions);
    pod.extend([
        Pair(POSITION, 0),
        Pair(size as u32, ARRAY),
        Pair(word as u32, ID),
    ]);
    let values = positions.chunks(2);
    pod.extend(values.map(|pair| Pair(pair[0], pair.get(1).copied().unwrap_or(0))));
    pod[0].0 = ((pod.len() - 1) * PAIR) as u32;
    pod
}

/// The bytes of `pod`; `None` when it is larger than one may be.
///
/// # Safety
///
/// `pod` points to a value that is valid for `'a`.
pub(super) unsafe fn bytes<'a>(pod: *const c_void) -> Option<&'a [u8]> {
    // SAFETY: a value begins with its size, by this function's contract.
    let size = unsafe { pod.cast::<u32>().read_unaligned() } as usize;
    // SAFETY: as many bytes follow its size and type as it says.
    (size < LARGEST).then(|| unsafe { std::slice::from_raw_parts(pod.cast(), PAIR + size) })
}

/// The rate of `format`; `None` when it has none that can be one, or is no format.
pub(super) fn rate(format: &[u8]) -> Option<u32> {
    let (kind, value) = property(format, FORMAT, RATE)?;
    let rate = word(value, 0).filter(|_| kind == INT)?;
    (1..=i32::MAX as u32).contains(&rate).then_some(rate)
}

/// The most latency of the links of a port, whose parts add up. The least counts for nothing here: what
/// is played is heard on the device, though a program that records it has it at once.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Latency {
    pub quanta: f32,
    pub frames: i32,
    pub nanoseconds: i64,
}

impl Latency {
    /// The frames that it is in a cycle of `quantum` frames at `rate`, below 0 where a person set it
    /// so.
    pub(super) fn delay(self, quantum: usize, rate: u32) -> i64 {
        // The cast of a value beyond the range gives the nearest in it.
        let quanta = (f64::from(self.quanta) * quantum as f64) as i64;
        let timed = i128::from(self.nanoseconds) * i128::from(rate) / 1_000_000_000;
        quanta
            .saturating_add(i64::from(self.frames))
            .saturating_add(i64::try_from(timed).unwrap_or(0))
    }
}

/// The latency that `param` tells, and the direction of the devices that it is of; `None` when it is
/// no latency. A part that is missing or no number is none.
pub(super) fn latency(param: &[u8]) -> Option<(Direction, Latency)> {
    let get = |key, is| {
        let (kind, value) = property(param, LATENCY, key)?;
        (kind == is).then_some(value)
    };
    // Of the ports it goes into: a playback is on its way to a device's inputs.
    let direction = match word(get(LATENCY_DIRECTION, ID)?, 0)? {
        0 => Direction::Output,
        1 => Direction::Input,
        _ => return None,
    };
    let quanta = get(MOST_QUANTA, FLOAT).and_then(|value| word(value, 0));
    let frames = get(MOST_FRAMES, INT).and_then(|value| word(value, 0));
    let nanoseconds = get(MOST_NANOSECONDS, LONG).and_then(|value| value.first_chunk());
    let latency = Latency {
        quanta: (quanta.map(f32::from_bits))
            .filter(|quanta| quanta.is_finite())
            .unwrap_or(0.0),
        frames: frames.map_or(0, u32::cast_signed),
        nanoseconds: nanoseconds.map_or(0, |bytes| i64::from_ne_bytes(*bytes)),
    };
    Some((direction, latency))
}

/// The type and the body of the property `key` in `object`, which is one of the type `of`.
fn property(object: &[u8], of: u32, key: u32) -> Option<(u32, &[u8])> {
    let (kind, body, _) = split(object)?;
    if kind != OBJECT || word(body, 0)? != of {
        return None;
    }
    let mut properties = body.get(PAIR..)?;
    loop {
        let found = word(properties, 0)?;
        let (kind, value, after) = split(properties.get(PAIR..)?)?;
        if found == key {
            // A value that was chosen may still be written as a choice, of itself alone.
            if kind == CHOICE && word(value, 0)? == 0 {
                return Some((word(value, 3)?, value.get(2 * PAIR..)?));
            }
            return Some((kind, value));
        }
        properties = after;
    }
}

/// The type and the body of the value that `bytes` begin with, and what follows it.
fn split(bytes: &[u8]) -> Option<(u32, &[u8], &[u8])> {
    let (size, kind) = (word(bytes, 0)? as usize, word(bytes, 1)?);
    let body = bytes.get(PAIR..)?;
    let after = body.get(size.checked_next_multiple_of(PAIR)?..);
    Some((kind, body.get(..size)?, after.unwrap_or_default()))
}

fn word(bytes: &[u8], index: usize) -> Option<u32> {
    let (words, _) = bytes.as_chunks();
    words.get(index).copied().map(u32::from_ne_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `spa_format_audio_raw_build` writes for planar `f32`: at front left, front right and
    /// the sixth numbered position without a rate, and at the first two and 48 kHz as agreed on.
    const OFFERED: [u32; 38] = [
        0x90, 15, 0x40003, 3, 1, 0, 4, 3, 1, 0, 2, 0, 4, 3, 1, 0, 0x10001, 0, 4, 3, 0x206, 0,
        0x10004, 0, 4, 4, 3, 0, 0x10005, 0, 0x14, 13, 4, 3, 3, 4, 0x1005, 0,
    ];
    const AGREED: [u32; 42] = [
        0xa0, 15, 0x40003, 4, 1, 0, 4, 3, 1, 0, 2, 0, 4, 3, 1, 0, 0x10001, 0, 4, 3, 0x206, 0,
        0x10003, 0, 4, 4, 48_000, 0, 0x10004, 0, 4, 4, 2, 0, 0x10005, 0, 0x10, 13, 4, 3, 3, 4,
    ];
    /// What `spa_latency_build` writes for a playback that a program records and a device plays: from
    /// 0 to 1 quantum, 0 to 32 frames and 0 to 2 ms.
    const LATENCY_TOLD: [u32; 46] = [
        0xb0, 15, 0x4000b, 15, 1, 0, 4, 3, 0, 0, 2, 0, 4, 6, 0, 0, 3, 0, 4, 6, 0x3f800000, 0, 4, 0,
        4, 4, 0, 0, 5, 0, 4, 4, 32, 0, 6, 0, 8, 5, 0, 0, 7, 0, 8, 5, 2_000_000, 0,
    ];
    /// Where the type of the rate is in it.
    const RATE_TYPE: usize = 25;

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }

    #[test]
    fn the_format_offered_is_what_the_library_s_builder_writes() {
        let positions = ["FL", "FR", "AUX5"].map(position);
        let written = offer(&positions);
        let written: Vec<u32> = written.iter().flat_map(|pair| [pair.0, pair.1]).collect();
        assert_eq!(written, OFFERED);
    }

    #[test]
    fn a_position_has_the_number_of_its_name() {
        for (name, number) in [
            ("MONO", 2),
            ("BRC", 37),
            ("AUX0", 0x1000),
            ("AUX4095", 0x1fff),
            ("AUX4096", 0),
            ("AUX", 0),
            ("UNK", 0),
            ("fl", 0),
        ] {
            assert_eq!(position(name), number, "{name}");
        }
    }

    #[test]
    fn the_rate_is_read_of_a_whole_format_that_has_one() {
        assert_eq!(rate(&bytes(&AGREED)), Some(48_000));
        assert_eq!(rate(&bytes(&OFFERED)), None);

        // The same rate as a choice of itself alone, and as one of a range, which is none yet.
        for (kind, read) in [(0, Some(48_000)), (1, None)] {
            let mut choice = AGREED.to_vec();
            choice.splice(RATE_TYPE - 1..RATE_TYPE + 1, [20, 19, kind, 0, 4, 4]);
            choice[0] += 16;
            assert_eq!(rate(&bytes(&choice)), read, "{kind}");
        }
        for (index, wrong) in [
            (RATE_TYPE, 6),
            (RATE_TYPE + 1, 0),
            (RATE_TYPE + 1, u32::MAX),
            (RATE_TYPE - 1, u32::MAX),
            (1, 14),
            (2, 0x40002),
        ] {
            let mut format = AGREED;
            format[index] = wrong;
            assert_eq!(rate(&bytes(&format)), None, "{wrong} at {index}");
        }
        let format = bytes(&AGREED);
        for length in 0..format.len() {
            assert_eq!(rate(&format[..length]), None, "{length} bytes");
        }
    }

    #[test]
    fn a_playback_that_is_recorded_too_is_as_late_as_its_device() {
        let (direction, told) = latency(&bytes(&LATENCY_TOLD)).unwrap();
        assert_eq!(direction, Direction::Output);
        assert_eq!(told.delay(256, 48_000), 256 + 32 + 96);
        assert_eq!(told.delay(128, 96_000), 128 + 32 + 192);

        assert_eq!(latency(&bytes(&AGREED)), None);
        // A quantum that is no number, and an advance that a person set.
        let mut odd = LATENCY_TOLD;
        odd[20] = f32::NAN.to_bits();
        odd[32] = (-48_i32).cast_unsigned();
        let (_, told) = latency(&bytes(&odd)).unwrap();
        assert_eq!(told.delay(256, 48_000), 48);
    }
}
