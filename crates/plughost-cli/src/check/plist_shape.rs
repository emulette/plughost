//! Whether an Audio Unit state's property list is small and shallow enough to build, read from
//! its bytes before it is built. The plist crate builds a value without recursion, but drops one
//! it fails to finish recursively, through every level, and copies a binary property list's
//! shared objects each time they are referred to, so a small file can build gigabytes. Breaking
//! and dropping a built value recurse once a level too.
//!
//! plughost encodes an Audio Unit's state as a binary property list, so only that form is read.

/// The deepest arrays and dictionaries may nest: Audio Unit states nest a few levels.
pub(super) const MAX_DEPTH: usize = 128;
/// The most values a property list may hold, counting a shared object each time it is referred
/// to: far more than an Audio Unit's state holds.
pub(super) const MAX_VALUES: usize = 1 << 20;
/// The most bytes of data and strings a property list may hold, counting a shared one each time
/// it is referred to: the most state plughost takes, which a state that holds each of its data
/// and strings once cannot pass.
pub(super) const MAX_LEAF_BYTES: usize = plughost::MAX_STATE_BYTES;

const BINARY_MAGIC: &[u8] = b"bplist00";
const TRAILER_BYTES: usize = 32;

/// Whether `payload` is a binary property list that nests arrays and dictionaries no deeper than
/// [`MAX_DEPTH`] and holds no more than [`MAX_VALUES`] values and [`MAX_LEAF_BYTES`] bytes of
/// data and strings. A malformed one, or one in another form, is not.
pub(super) fn fits(payload: &[u8]) -> bool {
    payload.starts_with(BINARY_MAGIC) && binary_fits(payload).unwrap_or(false)
}

/// A big-endian unsigned integer of 1 to 8 bytes at `at`.
fn integer(bytes: &[u8], at: usize, size: usize) -> Option<u64> {
    if !(1..=8).contains(&size) {
        return None;
    }
    let field = bytes.get(at..at.checked_add(size)?)?;
    Some(
        field
            .iter()
            .fold(0, |value, &byte| (value << 8) | u64::from(byte)),
    )
}

/// The count the object at `at` holds, and where what follows the count starts. A count of 15 or
/// more follows the marker as an integer object: a marker 0x1n, then 2^n bytes.
fn count(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let marker = *bytes.get(at)?;
    if marker & 0xF != 0xF {
        return Some((usize::from(marker & 0xF), at.checked_add(1)?));
    }
    let size_marker = *bytes.get(at.checked_add(1)?)?;
    if size_marker >> 4 != 0x1 {
        return None;
    }
    let size = 1usize.checked_shl(u32::from(size_marker & 0xF))?;
    let count = usize::try_from(integer(bytes, at.checked_add(2)?, size)?).ok()?;
    Some((count, at.checked_add(2)?.checked_add(size)?))
}

/// Walks the object graph from the top object with a stack of its own, counting each object
/// every time it is reached. `None` for a malformed property list.
fn binary_fits(bytes: &[u8]) -> Option<bool> {
    let trailer = bytes.len().checked_sub(TRAILER_BYTES)?;
    let offset_size = usize::from(*bytes.get(trailer + 6)?);
    let reference_size = usize::from(*bytes.get(trailer + 7)?);
    let objects = usize::try_from(integer(bytes, trailer + 8, 8)?).ok()?;
    let top = usize::try_from(integer(bytes, trailer + 16, 8)?).ok()?;
    let table = usize::try_from(integer(bytes, trailer + 24, 8)?).ok()?;
    if objects > bytes.len() || top >= objects {
        return None;
    }
    let offset = |object: usize| -> Option<usize> {
        let at = table.checked_add(object.checked_mul(offset_size)?)?;
        usize::try_from(integer(bytes, at, offset_size)?).ok()
    };
    let mut pending = vec![(top, 0usize)];
    let (mut values, mut leaf_bytes) = (0usize, 0usize);
    while let Some((object, depth)) = pending.pop() {
        values += 1;
        if values > MAX_VALUES {
            return Some(false);
        }
        let at = offset(object)?;
        let per_entry = match *bytes.get(at)? >> 4 {
            // Data and ASCII strings, counted in bytes, and UTF-16 strings, in two-byte units.
            kind @ 0x4..=0x6 => {
                let (units, _) = count(bytes, at)?;
                let length = if kind == 0x6 {
                    units.saturating_mul(2)
                } else {
                    units
                };
                leaf_bytes = leaf_bytes.saturating_add(length);
                if leaf_bytes > MAX_LEAF_BYTES {
                    return Some(false);
                }
                continue;
            }
            // Arrays, sets and dictionaries; every other kind holds no objects.
            0xA | 0xC => 1,
            0xD => 2,
            _ => continue,
        };
        if depth >= MAX_DEPTH {
            return Some(false);
        }
        let (count, references) = count(bytes, at)?;
        let entries = count.checked_mul(per_entry)?;
        // A count past what the file could hold is malformed, and caps what is pushed below.
        if entries.checked_mul(reference_size)? > bytes.len() {
            return None;
        }
        for entry in 0..entries {
            let at = references.checked_add(entry * reference_size)?;
            let child = usize::try_from(integer(bytes, at, reference_size)?).ok()?;
            if child >= objects {
                return None;
            }
            pending.push((child, depth + 1));
        }
        if pending.len() > MAX_VALUES {
            return Some(false);
        }
    }
    Some(true)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A binary property list of `objects`, each its encoded bytes with references of 4 bytes,
    /// whose top object is the first.
    fn binary(objects: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = BINARY_MAGIC.to_vec();
        let mut offsets = Vec::new();
        for object in objects {
            offsets.push(u32::try_from(bytes.len()).unwrap());
            bytes.extend(object);
        }
        let table = bytes.len() as u64;
        for offset in offsets {
            bytes.extend(offset.to_be_bytes());
        }
        bytes.extend([0; 6]);
        bytes.extend([4, 4]);
        bytes.extend((objects.len() as u64).to_be_bytes());
        bytes.extend(0u64.to_be_bytes());
        bytes.extend(table.to_be_bytes());
        bytes
    }

    /// An array of the objects `children` names, its count following as an integer object.
    fn array(children: &[u32]) -> Vec<u8> {
        let mut object = vec![0xAF, 0x12];
        object.extend(u32::try_from(children.len()).unwrap().to_be_bytes());
        for child in children {
            object.extend(child.to_be_bytes());
        }
        object
    }

    /// Data of `length` bytes, its count following as an integer object.
    fn data(length: u32) -> Vec<u8> {
        let mut object = vec![0x4F, 0x12];
        object.extend(length.to_be_bytes());
        object.resize(object.len() + length as usize, 0);
        object
    }

    /// Arrays nested `levels` deep, the innermost holding four bytes of data.
    pub fn chain(levels: u32) -> Vec<u8> {
        let mut objects: Vec<_> = (1..=levels).map(|next| array(&[next])).collect();
        objects.push(data(4));
        binary(&objects)
    }

    #[test]
    fn nested_to_the_limit_fits_and_past_it_does_not() {
        assert!(fits(&chain(MAX_DEPTH as u32)));
        assert!(!fits(&chain(MAX_DEPTH as u32 + 1)));
    }

    #[test]
    fn objects_shared_past_the_value_count_do_not_fit() {
        // Each array refers twice to the next: 2^24 values from 25 objects.
        let mut objects: Vec<_> = (1..25).map(|next| array(&[next, next])).collect();
        objects.push(vec![0x08]);
        assert!(!fits(&binary(&objects)));
    }

    #[test]
    fn data_shared_past_the_byte_count_does_not_fit() {
        let block = 1 << 16;
        let blocks = u32::try_from(MAX_LEAF_BYTES / block as usize).unwrap();
        // An array that refers `references` times to one block of data.
        let shared = |references| binary(&[array(&vec![1; references]), data(block)]);
        assert!(fits(&shared(blocks as usize)));
        assert!(!fits(&shared(blocks as usize + 1)));
    }

    #[test]
    fn a_utf16_string_counts_two_bytes_a_unit() {
        let string = |units: usize| {
            let mut object = vec![0x6F, 0x13];
            object.extend((units as u64).to_be_bytes());
            object.resize(object.len() + units * 2, 0);
            binary(&[object])
        };
        assert!(fits(&string(MAX_LEAF_BYTES / 2)));
        assert!(!fits(&string(MAX_LEAF_BYTES / 2 + 1)));
    }

    #[test]
    fn malformed_and_other_property_lists_do_not_fit() {
        assert!(!fits(b"bplist00"));
        assert!(!fits(b"(1, 2)"));
        assert!(!fits(
            b"<plist version=\"1.0\"><array><data>AAAA</data></array></plist>"
        ));
        assert!(!fits(&binary(&[array(&[5])])));
    }
}
