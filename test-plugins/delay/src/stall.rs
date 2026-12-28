//! The barrier the stall variants hold a call at, which the test releases.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};

/// Announces entry to the test's barrier at `address` and holds up the calling thread until the
/// test explicitly releases or disconnects. No timer can end it prematurely.
pub(crate) fn stall(address: Option<SocketAddr>) {
    let address = address.expect("the stall fixture needs a barrier address as its host name");
    let mut connection = TcpStream::connect(address).expect(crate::errors::STALL_CONNECT);
    connection
        .write_all(&[1])
        .expect(crate::errors::STALL_CONNECT);
    let _ = connection.read_exact(&mut [0]);
}

/// As [`stall`], but runs the calling thread's run loop in its default mode meanwhile, as a host
/// does that waits for a plugin's listeners.
#[cfg(target_os = "macos")]
pub(crate) fn stall_running(address: Option<SocketAddr>) {
    use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};

    let address = address.expect("the stall fixture needs a barrier address as its host name");
    let mut connection = TcpStream::connect(address).expect(crate::errors::STALL_CONNECT);
    connection
        .write_all(&[1])
        .and_then(|()| connection.set_nonblocking(true))
        .expect(crate::errors::STALL_CONNECT);
    while connection
        .read(&mut [0])
        .is_err_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
    {
        // SAFETY: the mode is a constant Core Foundation defines.
        unsafe { CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, 0.01, true) };
    }
}
