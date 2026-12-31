//! The file descriptors a CLAP plugin has the main thread wait on, with `posix-fd-support`.

use std::os::fd::RawFd;

use clack_extensions::posix_fd::FdFlags;

use super::Plugin;

/// The `poll` events for what a plugin waits for on a descriptor. Errors come unasked.
fn events(flags: FdFlags) -> i16 {
    let mut events = 0;
    if flags.contains(FdFlags::READ) {
        events |= libc::POLLIN;
    }
    if flags.contains(FdFlags::WRITE) {
        events |= libc::POLLOUT;
    }
    events
}

/// What a descriptor with the `poll` events `ready` has of what the plugin waits for. One closed
/// by its other end is readable: a read tells the plugin so.
fn flags(ready: i16, waited: FdFlags) -> FdFlags {
    let mut flags = FdFlags::empty();
    if ready & (libc::POLLIN | libc::POLLHUP) != 0 {
        flags |= FdFlags::READ;
    }
    if ready & libc::POLLOUT != 0 {
        flags |= FdFlags::WRITE;
    }
    if ready & (libc::POLLERR | libc::POLLHUP) != 0 {
        flags |= FdFlags::ERROR;
    }
    flags & waited
}

impl Plugin {
    /// The descriptors the plugin registered, each with the `poll` events it waits for.
    pub(super) fn watched_descriptors(&mut self) -> Vec<(RawFd, i16)> {
        self.instance.access_handler(|main| {
            main.descriptors
                .borrow()
                .iter()
                .map(|&(fd, waited)| (fd, events(waited)))
                .collect()
        })
    }

    /// Calls the plugin for each descriptor that has what it waits for. One an earlier call
    /// unregistered is passed over.
    pub(super) fn serve_descriptors(&mut self) {
        let Some(posix_fd) = self.shared().extensions().posix_fd else {
            return;
        };
        for (fd, ready) in crate::descriptors::ready(self.watched_descriptors()) {
            let waited = self.instance.access_handler(|main| {
                main.descriptors
                    .borrow()
                    .iter()
                    .find(|(known, _)| *known == fd)
                    .map(|&(_, waited)| waited)
            });
            let Some(waited) = waited else {
                continue;
            };
            let flags = flags(ready, waited);
            if !flags.is_empty() {
                posix_fd.on_fd(&self.instance.plugin_handle(), fd, flags);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_descriptor_has_only_what_the_plugin_waits_for() {
        let both = FdFlags::READ | FdFlags::WRITE;
        assert_eq!(events(both), libc::POLLIN | libc::POLLOUT);
        assert_eq!(events(FdFlags::ERROR), 0);
        assert_eq!(flags(libc::POLLIN | libc::POLLOUT, both), both);
        assert_eq!(flags(libc::POLLIN, FdFlags::WRITE), FdFlags::empty());
        assert_eq!(flags(libc::POLLHUP, FdFlags::READ), FdFlags::READ);
        assert_eq!(flags(libc::POLLERR, FdFlags::all()), FdFlags::ERROR);
    }
}
