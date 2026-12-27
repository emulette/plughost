//! Remote editors: editors a chain started in remote mode ([`SpawnOptions::remote`]) shows in a
//! region of a display that the application reads, for someone who is not in front of the
//! machine (macOS only). The application owns the display, reading the region, and sending what it
//! reads.
//!
//! [`SpawnOptions::remote`]: crate::SpawnOptions::remote

pub use plughost_core::remote::*;

#[cfg(target_os = "macos")]
pub(crate) use session::pipe;
#[cfg(target_os = "macos")]
pub use session::{Sender, Session};

#[cfg(target_os = "macos")]
mod session {
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::sync::mpsc::{self, SyncSender, TrySendError};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use plughost_core::ipc::{CommandMessage, FrameDecoder, MessageWriter, NoticeMessage};
    use rustix::event::{PollFd, PollFlags, Timespec};

    use super::{Command, Notice};
    use crate::Error;

    /// How many commands wait for the helper before [`Sender::send`] refuses more.
    const BACKLOG: usize = 1024;
    /// The longest wait one `poll` takes.
    const LONGEST_POLL: Duration = Duration::from_millis(i32::MAX as u64);

    /// A pipe for a session, both ends closed on exec. A session's channel is a pair of pipes,
    /// not a socket pair: macOS's collection of Unix sockets in flight between processes flushed
    /// a socket sent to the helper while another Unix socket closed, and the session read as
    /// ended at once.
    pub(crate) fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
        let (read, write) = rustix::pipe::pipe()?;
        for end in [&read, &write] {
            rustix::io::fcntl_setfd(end, rustix::io::FdFlags::CLOEXEC)?;
        }
        Ok((read, write))
    }

    /// A pipe end written to fails rather than raising `SIGPIPE` once its reader is gone.
    fn no_sigpipe(end: &OwnedFd) {
        // SAFETY: the descriptor is open; the flag changes only how writes to it fail.
        unsafe { libc::fcntl(end.as_raw_fd(), libc::F_SETNOSIGPIPE, 1) };
    }

    /// A remote session: the channel on which the chain's helper tells the application what
    /// happens to its remote editors as it happens, including while the helper's main thread is
    /// in a dialog's, a menu's or a panel's loop and the chain's requests wait. It starts with the
    /// current state. Dropping it closes the channel.
    pub struct Session {
        notices: File,
        /// The commands' write end, taken to end the session for the helper while senders are
        /// still held.
        commands: Arc<Mutex<Option<File>>>,
        decoder: FrameDecoder,
        sender: Mutex<Option<Sender>>,
    }

    /// Sends commands on a remote session, from any thread, without waiting for the helper. A
    /// writer thread hands them to the helper in order.
    #[derive(Clone, Debug)]
    pub struct Sender {
        queue: Result<SyncSender<Command>, io::ErrorKind>,
    }

    impl Sender {
        fn queue(&self) -> Result<&SyncSender<Command>, Error> {
            self.queue
                .as_ref()
                .map_err(|&kind| Error::RemoteChannel(kind.into()))
        }

        /// Queues `command` for the helper. The helper takes commands as they come and runs them
        /// on its main thread; while that thread is held up outside any loop it keeps 1024,
        /// merging moves and dropping the oldest moves and wheel commands first.
        ///
        /// # Errors
        ///
        /// Fails with [`Error::RemoteChannel`] if the writer could not start. Ask the session
        /// for a new sender to try again.
        ///
        /// Fails with [`Error::RemoteBacklog`] when the helper has not taken the commands before
        /// it, and with [`Error::RemoteSessionEnded`] once the writer found the session ended:
        /// the command queued first after the end is accepted and dropped, and the ones after it
        /// fail.
        pub fn send(&self, command: Command) -> Result<(), Error> {
            self.queue()?
                .try_send(command)
                .map_err(|error| match error {
                    TrySendError::Full(_) => Error::RemoteBacklog,
                    TrySendError::Disconnected(_) => Error::RemoteSessionEnded,
                })
        }
    }

    /// The commands' write end as the writer thread holds it, which the session may close.
    struct Commands(Arc<Mutex<Option<File>>>);

    impl Write for Commands {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            match &mut *self.0.lock().unwrap_or_else(PoisonError::into_inner) {
                Some(file) => file.write(bytes),
                None => Err(io::ErrorKind::BrokenPipe.into()),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for Session {
        /// Ends the session for the helper and for the senders still held.
        fn drop(&mut self) {
            self.commands
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
        }
    }

    impl std::fmt::Debug for Session {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Session").finish_non_exhaustive()
        }
    }

    impl Session {
        pub(crate) fn new(notices: OwnedFd, commands: OwnedFd) -> Session {
            no_sigpipe(&commands);
            Session {
                notices: File::from(notices),
                commands: Arc::new(Mutex::new(Some(File::from(commands)))),
                decoder: FrameDecoder::default(),
                sender: Mutex::new(None),
            }
        }

        /// A sender of commands to the helper; its clones send on the same session.
        /// If the writer cannot start, this sender reports the failure on [`Sender::send`].
        /// Use [`Self::try_sender`] to handle the failure immediately.
        pub fn sender(&self) -> Sender {
            self.sender_with(|mut writer, commands| {
                std::thread::Builder::new()
                    .spawn(move || {
                        for command in commands {
                            if writer.write(&CommandMessage(command)).is_err() {
                                break;
                            }
                        }
                    })
                    .map(drop)
            })
        }

        /// A sender of commands to the helper, sharing the writer with other senders.
        ///
        /// # Errors
        ///
        /// Fails with [`Error::RemoteChannel`] if the writer thread cannot start. The session
        /// remains open and a later call retries starting the writer.
        pub fn try_sender(&self) -> Result<Sender, Error> {
            let sender = self.sender();
            sender.queue()?;
            Ok(sender)
        }

        fn sender_with(
            &self,
            start: impl FnOnce(MessageWriter<Commands>, mpsc::Receiver<Command>) -> io::Result<()>,
        ) -> Sender {
            let mut shared = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(sender) = shared.as_ref() {
                return sender.clone();
            }
            let writer = MessageWriter::new(Commands(Arc::clone(&self.commands)));
            let (queue, commands) = mpsc::sync_channel(BACKLOG);
            let sender = Sender {
                queue: start(writer, commands)
                    .map(|()| queue)
                    .map_err(|error| error.kind()),
            };
            if sender.queue.is_ok() {
                *shared = Some(sender.clone());
            }
            sender
        }

        /// The next notice, waiting up to `timeout` for it; `None` when none came in time.
        ///
        /// # Errors
        ///
        /// Fails with [`Error::RemoteSessionEnded`] once the helper exits or a later session
        /// replaces this one, and with [`Error::Protocol`] for a notice that does not decode.
        pub fn recv(&mut self, timeout: Duration) -> Result<Option<Notice>, Error> {
            // A timeout past any instant, such as `Duration::MAX`, waits without a deadline.
            let deadline = Instant::now().checked_add(timeout);
            loop {
                if let Some(message) = self.decoder.message::<NoticeMessage>() {
                    return match message {
                        Ok(NoticeMessage(notice)) => Ok(Some(notice)),
                        Err(_) => Err(Error::Protocol),
                    };
                }
                let left =
                    deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
                if left.is_some_and(|left| left.is_zero()) {
                    return Ok(None);
                }
                // macOS `poll` takes milliseconds in a C `int`; a longer wait polls again.
                let timeout = left.map(|left| {
                    let left = left.min(LONGEST_POLL);
                    Timespec {
                        tv_sec: left.as_secs() as i64,
                        tv_nsec: i64::from(left.subsec_nanos()),
                    }
                });
                let mut ready = [PollFd::new(&self.notices, PollFlags::IN)];
                match rustix::event::poll(&mut ready, timeout.as_ref()) {
                    Ok(0) => continue,
                    Ok(_) => {}
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(_) => return Err(Error::RemoteSessionEnded),
                }
                let space = self.decoder.unfilled().map_err(|_| Error::Protocol)?;
                match self.notices.read(space) {
                    Ok(0) => return Err(Error::RemoteSessionEnded),
                    Ok(count) => self.decoder.advance(count),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return Err(Error::RemoteSessionEnded),
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use plughost_core::ipc::{MessageWriter, NoticeMessage};

        use super::*;

        #[test]
        fn a_failed_writer_start_leaves_the_session_open_for_another_attempt() {
            let (notices, _helper_notices) = pipe().unwrap();
            let (_helper_commands, commands) = pipe().unwrap();
            let session = Session::new(notices, commands);
            let failed = session.sender_with(|_, _| Err(io::ErrorKind::WouldBlock.into()));
            let release = || Command::ReleaseAll(crate::remote::EditorId(1));
            assert!(matches!(
                failed.send(release()),
                Err(Error::RemoteChannel(error)) if error.kind() == io::ErrorKind::WouldBlock
            ));
            session.try_sender().unwrap().send(release()).unwrap();
        }

        #[test]
        fn a_wait_past_any_instant_or_any_poll_takes_the_notice_that_came() {
            let (notices, helper_notices) = pipe().unwrap();
            let (_helper_commands, commands) = pipe().unwrap();
            let mut session = Session::new(notices, commands);
            let mut helper = MessageWriter::new(File::from(helper_notices));
            for timeout in [Duration::MAX, Duration::from_secs(30 * 86_400)] {
                helper.write(&NoticeMessage(Notice::nested(1))).unwrap();
                assert_eq!(session.recv(timeout).unwrap(), Some(Notice::nested(1)));
            }
            assert_eq!(session.recv(Duration::from_millis(10)).unwrap(), None);
        }
    }
}
