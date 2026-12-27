//! File ranges declared by a module in the first page of its header.

fn bytes<const N: usize>(header: &[u8], at: usize) -> Option<[u8; N]> {
    header.get(at..)?.first_chunk().copied()
}

/// Defer only when a file-backed range extends past EOF. Leave unknown formats and tables
/// beyond the sampled page to the loader.
pub(super) fn truncated(header: &[u8], length: u64) -> Option<bool> {
    let le16 = |at| Some(u16::from_le_bytes(bytes(header, at)?));
    let le32 = |at| Some(u32::from_le_bytes(bytes(header, at)?));
    let le64 = |at| Some(u64::from_le_bytes(bytes(header, at)?));
    let missing = |start: u64, size: u64| size != 0 && start.saturating_add(size) > length;

    match u32::from_be_bytes(bytes(header, 0)?) {
        // In a universal Mach-O each architecture occupies its own slice of the file.
        magic @ (0xcafe_babe | 0xcafe_babf) => {
            let wide = magic == 0xcafe_babf;
            let count = u32::from_be_bytes(bytes(header, 4)?) as usize;
            let size = if wide { 32 } else { 20 };
            let table = header.get(8..)?.chunks_exact(size);
            if count > table.len() {
                return None;
            }
            for arch in table.take(count) {
                let field = |at| {
                    Some(if wide {
                        u64::from_be_bytes(bytes(arch, at)?)
                    } else {
                        u64::from(u32::from_be_bytes(bytes(arch, at)?))
                    })
                };
                if missing(field(8)?, field(if wide { 16 } else { 12 })?) {
                    return Some(true);
                }
            }
        }
        // Little-endian Mach-O 64. LC_SEGMENT_64 includes the file range of __LINKEDIT.
        0xcffa_edfe => {
            let mut at = 32usize;
            for _ in 0..le32(16)? {
                let command = le32(at)?;
                let size = le32(at + 4)? as usize;
                if size < 8 {
                    return None;
                }
                if command == 0x19 && size >= 72 && missing(le64(at + 40)?, le64(at + 48)?) {
                    return Some(true);
                }
                at = at.checked_add(size)?;
            }
        }
        // Little-endian ELF64. Only PT_LOAD ranges need to be present for loading.
        _ if header.starts_with(b"\x7fELF\x02\x01") => {
            let size = usize::from(le16(54)?);
            if size < 56 {
                return None;
            }
            let table = header.get(usize::try_from(le64(32)?).ok()?..)?;
            for entry in table.chunks_exact(size).take(usize::from(le16(56)?)) {
                if u32::from_le_bytes(bytes(entry, 0)?) == 1
                    && missing(
                        u64::from_le_bytes(bytes(entry, 8)?),
                        u64::from_le_bytes(bytes(entry, 32)?),
                    )
                {
                    return Some(true);
                }
            }
        }
        // PE sections follow the signature, COFF header and optional header.
        _ if header.starts_with(b"MZ") => {
            let pe = le32(0x3c)? as usize;
            if !header.get(pe..)?.starts_with(b"PE\0\0") {
                return None;
            }
            let table = pe + 24 + usize::from(le16(pe + 20)?);
            for i in 0..usize::from(le16(pe + 6)?) {
                let at = table + 40 * i;
                let start = le32(at + 20)?;
                if start != 0 && missing(u64::from(start), u64::from(le32(at + 16)?)) {
                    return Some(true);
                }
            }
        }
        _ => return None,
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_missing_file_bytes_defer_a_build() {
        // The second slice, load segment and raw section each end at byte 512.
        let mut fat = [0; 48];
        fat[..4].copy_from_slice(&0xcafe_babeu32.to_be_bytes());
        fat[4..8].copy_from_slice(&2u32.to_be_bytes());
        fat[36..40].copy_from_slice(&384u32.to_be_bytes());
        fat[40..44].copy_from_slice(&128u32.to_be_bytes());

        let mut wide = [0; 72];
        wide[..4].copy_from_slice(&0xcafe_babfu32.to_be_bytes());
        wide[4..8].copy_from_slice(&2u32.to_be_bytes());
        wide[48..56].copy_from_slice(&384u64.to_be_bytes());
        wide[56..64].copy_from_slice(&128u64.to_be_bytes());

        let mut elf = [0; 120];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[32..40].copy_from_slice(&64u64.to_le_bytes());
        elf[54..56].copy_from_slice(&56u16.to_le_bytes());
        elf[56..58].copy_from_slice(&1u16.to_le_bytes());
        elf[64..68].copy_from_slice(&1u32.to_le_bytes());
        elf[72..80].copy_from_slice(&384u64.to_le_bytes());
        elf[96..104].copy_from_slice(&128u64.to_le_bytes());
        elf[104..112].copy_from_slice(&4096u64.to_le_bytes()); // In memory only.

        let mut pe = [0; 128];
        pe[..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&64u32.to_le_bytes());
        pe[64..68].copy_from_slice(b"PE\0\0");
        pe[70..72].copy_from_slice(&1u16.to_le_bytes());
        pe[104..108].copy_from_slice(&128u32.to_le_bytes());
        pe[108..112].copy_from_slice(&384u32.to_le_bytes());

        for header in [&fat[..], &wide, &elf, &pe] {
            assert_eq!(truncated(header, 511), Some(true));
            assert_eq!(truncated(header, 512), Some(false));
            assert_ne!(truncated(&header[..7], 7), Some(true));
        }
        assert_eq!(truncated(b"", 0), None);
        assert_eq!(truncated(b"unknown", 7), None);
    }
}
