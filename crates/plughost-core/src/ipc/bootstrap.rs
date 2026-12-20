//! How a helper finds the application that started it: the application listens on a local socket
//! whose name it passes as an argument, and hands the helper the token of its hello on standard
//! input, where only the helper reads it, rather than in its arguments, which other users of the
//! machine can list.

use std::io::{self, Read, Write};
use std::process::Stdio;

/// Standard input for a helper whose token is all it reads there: a pipe holding the token, whose
/// writing end is closed, so the helper then reads the end of the input.
///
/// # Errors
///
/// The pipe cannot be made or written.
pub fn token_input(token: u64) -> io::Result<Stdio> {
    let (reader, mut writer) = io::pipe()?;
    // Far less than any pipe's buffer, so the write completes with no one reading yet, before
    // the helper exists.
    writer.write_all(&token.to_le_bytes())?;
    Ok(Stdio::from(reader))
}

/// Reads the token the application put first on this helper's standard input, by
/// [`token_input`] or, on Unix, as the first datagram of the handle-transfer socket. It reads the
/// input without a buffer, so nothing after the token is taken from it.
///
/// # Errors
///
/// Standard input ends or fails before the token's 8 bytes.
pub fn read_token() -> io::Result<u64> {
    #[cfg(unix)]
    let input = std::os::fd::AsFd::as_fd(&io::stdin()).try_clone_to_owned()?;
    #[cfg(windows)]
    let input = std::os::windows::io::AsHandle::as_handle(&io::stdin()).try_clone_to_owned()?;
    let mut bytes = [0; 8];
    std::fs::File::from(input).read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}
