//! What the tests of commands ended by a signal share.

use std::process::Child;

/// Asks `child` to end, as a service manager does.
pub(crate) fn terminate(child: &Child) {
    // SAFETY: the call takes no pointer, and the child was not waited for, so its ID is its own.
    let sent = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    assert_eq!(sent, 0);
}
