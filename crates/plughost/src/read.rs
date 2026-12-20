//! Reads the files a caller names no further than a limit, so that a file that never ends, such as
//! a device, or one far longer than its kind ever is, is refused before it is held in memory.

use std::io::{self, Read};
use std::path::Path;

const TOO_LONG: &str = "the file is longer than the most read of its kind, in bytes:";

/// The bytes of the file at `path`, of which no more than one past `limit` are read: a longer file
/// fails with [`io::ErrorKind::FileTooLarge`].
pub(crate) fn within(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("{TOO_LONG} {limit}"),
        ));
    }
    Ok(bytes)
}

/// As [`within`], for a UTF-8 text file, as [`std::fs::read_to_string`] reads one.
pub(crate) fn text_within(path: &Path, limit: usize) -> io::Result<String> {
    String::from_utf8(within(path, limit)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_longer_than_the_limit_is_refused_and_one_as_long_is_read() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), [7; 8]).unwrap();
        assert_eq!(within(file.path(), 8).unwrap(), [7; 8]);
        assert_eq!(
            within(file.path(), 7).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
    }
}
