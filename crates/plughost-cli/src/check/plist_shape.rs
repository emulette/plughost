//! Whether a property list a plugin gave is small and shallow enough to build, read from its bytes
//! before it is built. The plist crate builds a value without recursion, but drops one it fails to
//! finish recursively, through every level, and expands a binary property list's shared objects
//! into copies, so a few hundred bytes can build billions of values. Breaking and dropping a built
//! value recurse once a level too.

/// The deepest arrays and dictionaries may nest: Audio Unit states nest a few levels.
pub const MAX_DEPTH: usize = 128;
/// The most values a property list may hold, counting a shared object each time it is referred
/// to: far more than an Audio Unit's state holds, and far fewer than would take the memory of a
/// shared-object expansion.
pub const MAX_VALUES: usize = 1 << 20;

const BINARY_MAGIC: &[u8] = b"bplist00";
const TRAILER_BYTES: usize = 32;

/// Whether `payload` is a binary or XML property list that nests arrays and dictionaries no
/// deeper than [`MAX_DEPTH`] and holds no more than [`MAX_VALUES`] values. Anything else, a
/// malformed or old-style text property list among them, is not.
pub fn fits(payload: &[u8]) -> bool {
    if payload.starts_with(BINARY_MAGIC) {
        return binary_fits(payload).unwrap_or(false);
    }
    let text = payload.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(payload);
    match text.iter().find(|byte| !byte.is_ascii_whitespace()) {
        Some(b'<') => xml_fits(text),
        _ => false,
    }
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
    let mut values = 0usize;
    while let Some((object, depth)) = pending.pop() {
        values += 1;
        if values > MAX_VALUES {
            return Some(false);
        }
        let at = offset(object)?;
        let marker = *bytes.get(at)?;
        // Arrays, sets and dictionaries; every other kind holds no objects.
        let per_entry = match marker >> 4 {
            0xA | 0xC => 1,
            0xD => 2,
            _ => continue,
        };
        if depth >= MAX_DEPTH {
            return Some(false);
        }
        let (count, references) = match marker & 0xF {
            // The count follows as an integer object: a marker 0x1n, then 2^n bytes.
            0xF => {
                let size_marker = *bytes.get(at + 1)?;
                if size_marker >> 4 != 0x1 {
                    return None;
                }
                let size = 1usize.checked_shl(u32::from(size_marker & 0xF))?;
                let count = usize::try_from(integer(bytes, at + 2, size)?).ok()?;
                (count, at.checked_add(2)?.checked_add(size)?)
            }
            count => (usize::from(count), at.checked_add(1)?),
        };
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

/// Counts the elements of an XML property list and the depth of its arrays and dictionaries. It
/// reads tags alone, so text that looks like a tag only inside a comment, a processing
/// instruction or a CDATA section is skipped, and an element it miscounts is counted against the
/// limits rather than past them.
fn xml_fits(text: &[u8]) -> bool {
    let (mut depth, mut values, mut at) = (0usize, 0usize, 0usize);
    let find = |from: usize, needle: &[u8]| -> Option<usize> {
        text.get(from..)?
            .windows(needle.len())
            .position(|window| window == needle)
            .map(|position| from + position + needle.len())
    };
    while let Some(start) = text
        .get(at..)
        .and_then(|rest| rest.iter().position(|&b| b == b'<'))
    {
        let tag = at + start;
        let rest = &text[tag..];
        let end = if rest.starts_with(b"<!--") {
            find(tag, b"-->")
        } else if rest.starts_with(b"<![CDATA[") {
            find(tag, b"]]>")
        } else if rest.starts_with(b"<?") {
            find(tag, b"?>")
        } else {
            find(tag, b">")
        };
        let Some(end) = end else {
            // An unclosed tag ends the text; the parser refuses it.
            return true;
        };
        let inside = &text[tag + 1..end - 1];
        let closing = inside.first() == Some(&b'/');
        let name: &[u8] = inside
            .strip_prefix(b"/")
            .unwrap_or(inside)
            .split(|byte| byte.is_ascii_whitespace() || *byte == b'/')
            .next()
            .unwrap_or_default();
        let container = name == b"array" || name == b"dict";
        if closing {
            if container {
                depth = depth.saturating_sub(1);
            }
        } else if !rest.starts_with(b"<!") && !rest.starts_with(b"<?") {
            values += 1;
            if values > MAX_VALUES {
                return false;
            }
            if container && inside.last() != Some(&b'/') {
                depth += 1;
                if depth > MAX_DEPTH {
                    return false;
                }
            }
        }
        at = end;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested_xml(levels: usize, closed: bool) -> Vec<u8> {
        format!(
            "<?xml version=\"1.0\"?>\n<plist version=\"1.0\">{}<data>AAAA</data>{}</plist>",
            "<array>".repeat(levels),
            if closed {
                "</array>".repeat(levels)
            } else {
                String::new()
            }
        )
        .into_bytes()
    }

    /// A binary property list of `objects`, each its encoded bytes with references of 4 bytes,
    /// whose top object is the first.
    fn binary(objects: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = BINARY_MAGIC.to_vec();
        let mut offsets = Vec::new();
        for object in objects {
            offsets.push(bytes.len() as u32);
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

    /// An array of the objects `children` names.
    fn array(children: &[u32]) -> Vec<u8> {
        let mut object = vec![0xA0 | children.len() as u8];
        for child in children {
            object.extend(child.to_be_bytes());
        }
        object
    }

    #[test]
    fn xml_nested_to_the_limit_fits_and_past_it_does_not_finished_or_not() {
        assert!(fits(&nested_xml(MAX_DEPTH, true)));
        assert!(!fits(&nested_xml(MAX_DEPTH + 1, true)));
        assert!(!fits(&nested_xml(MAX_DEPTH + 1, false)));
        // Empty containers nest nothing.
        assert!(fits(
            format!("<plist><array>{}</array></plist>", "<array/>".repeat(1000)).as_bytes()
        ));
    }

    #[test]
    fn binary_nested_to_the_limit_fits_and_past_it_does_not() {
        let chain = |levels: u32| {
            let mut objects: Vec<_> = (1..levels).map(|next| array(&[next])).collect();
            objects.push(array(&[]));
            binary(&objects)
        };
        assert!(fits(&chain(MAX_DEPTH as u32)));
        assert!(!fits(&chain(MAX_DEPTH as u32 + 1)));
    }

    #[test]
    fn binary_objects_shared_past_the_value_count_do_not_fit() {
        // Each array refers twice to the next: 2^24 values from 25 objects.
        let mut objects: Vec<_> = (1..25).map(|next| array(&[next, next])).collect();
        objects.push(vec![0x08]);
        assert!(!fits(&binary(&objects)));
    }

    #[test]
    fn malformed_and_old_style_property_lists_do_not_fit() {
        assert!(!fits(b"bplist00"));
        assert!(!fits(b"(1, 2)"));
        let mut referring_past = binary(&[array(&[5])]);
        assert!(!fits(&referring_past));
        referring_past.truncate(20);
        assert!(!fits(&referring_past));
    }
}
