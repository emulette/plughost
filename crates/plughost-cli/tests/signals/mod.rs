//! What the tests of commands ended by a signal share.

/// Asks the process `id`, which was not waited for, to end, as a service manager does.
pub(crate) fn terminate(id: u32) {
    // SAFETY: the call takes no pointer.
    let sent = unsafe { libc::kill(id as libc::pid_t, libc::SIGTERM) };
    assert_eq!(sent, 0);
}
