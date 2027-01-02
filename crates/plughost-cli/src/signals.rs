//! What a terminal or a service manager asks of a command on Linux and macOS: to end, by a signal,
//! and to leave the terminal's input alone while it runs in the background.

use std::io;

use crate::ToolError;

/// Takes the signals that ask the process to end, SIGINT, SIGTERM and SIGHUP, in place of their
/// ending it at once, until dropped: hold it until what they would interrupt is done. On Windows
/// it takes none.
pub(crate) struct Signals {
    #[cfg(unix)]
    runtime: Option<tokio::runtime::Runtime>,
}

impl Signals {
    /// Has the first signal call `end`, on a thread of its own, and the next end the process, as
    /// for a command that hangs. A signal the process was started to ignore, as `nohup` and a
    /// shell's background jobs are, stays ignored.
    #[cfg(unix)]
    pub(crate) fn listen(end: impl FnOnce() + Send + 'static) -> Result<Signals, ToolError> {
        use tokio::signal::unix::{SignalKind, signal};

        let failed =
            |error: io::Error| ToolError::new("could not listen for signals to end", &error);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(failed)?;
        let mut signals = Vec::new();
        for kind in [
            SignalKind::interrupt(),
            SignalKind::terminate(),
            SignalKind::hangup(),
        ] {
            if !ignored(kind.as_raw_value()) {
                let _entered = runtime.enter();
                signals.push((kind, signal(kind).map_err(failed)?));
            }
        }
        runtime.spawn(async move {
            next(&mut signals).await;
            tokio::task::spawn_blocking(end);
            loop {
                let kind = next(&mut signals).await;
                // A terminal that closes sends more than one, the system's and its shell's.
                if kind != SignalKind::hangup() {
                    std::process::exit(128 + kind.as_raw_value());
                }
            }
        });
        Ok(Signals {
            runtime: Some(runtime),
        })
    }

    #[cfg(not(unix))]
    pub(crate) fn listen(_end: impl FnOnce() + Send + 'static) -> Result<Signals, ToolError> {
        Ok(Signals {})
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        // Without waiting for `end`, which a runtime does as it drops.
        #[cfg(unix)]
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// The next of `signals` to come; never, when there are none.
#[cfg(unix)]
async fn next(
    signals: &mut [(tokio::signal::unix::SignalKind, tokio::signal::unix::Signal)],
) -> tokio::signal::unix::SignalKind {
    use std::task::Poll;
    std::future::poll_fn(|context| {
        for (kind, signal) in signals.iter_mut() {
            if signal.poll_recv(context).is_ready() {
                return Poll::Ready(*kind);
            }
        }
        Poll::Pending
    })
    .await
}

/// Has the process learn how its children end. One started with SIGCHLD ignored, as by a program
/// that wants to hear of no child of its own, would not, and could not tell how a helper ended.
#[cfg(unix)]
pub(crate) fn follow_children() {
    // SAFETY: the default action is no handler that could run.
    unsafe { libc::signal(libc::SIGCHLD, libc::SIG_DFL) };
}

/// Has a helper go on at the signals that [`Signals`] takes. A service manager sends them to every
/// process of a service, and the command still asks the helper for its plugins' state then; the
/// helper ends with the command.
#[cfg(unix)]
pub(crate) fn leave_to_command() {
    extern "C" fn nothing(_signal: libc::c_int) {}
    // A handler, as the programs that plugins start would inherit that a signal is ignored.
    let handler = nothing as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        if !ignored(signal) {
            // SAFETY: the handler does nothing, which it may at any time.
            unsafe { libc::signal(signal, handler) };
        }
    }
}

/// Whether the process ignores `signal`.
#[cfg(unix)]
fn ignored(signal: i32) -> bool {
    let mut action = std::mem::MaybeUninit::<libc::sigaction>::uninit();
    // SAFETY: with no new action the call changes nothing; it writes `action`, which is large
    // enough, and it is read only once the call succeeded.
    unsafe {
        libc::sigaction(signal, std::ptr::null(), action.as_mut_ptr()) == 0
            && action.assume_init().sa_sigaction == libc::SIG_IGN
    }
}

/// Reads a line of the standard input, as [`io::Stdin::read_line`] does. In a job of the terminal
/// that runs in the background it waits until the job is in the foreground, as the terminal would
/// otherwise stop the whole job for reading. Call it on a thread that only reads.
pub(crate) fn read_line(line: &mut String) -> io::Result<usize> {
    #[cfg(unix)]
    {
        /// The time between two looks at whether the job is in the foreground.
        const LOOK: std::time::Duration = std::time::Duration::from_secs(1);
        // For this thread alone, as a helper started meanwhile would inherit it from the process.
        let blocked = block_background_read();
        loop {
            match io::stdin().read_line(line) {
                Err(error)
                    if blocked && error.raw_os_error() == Some(libc::EIO) && in_background() => {}
                read => return read,
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "nothing signals that the job came to the foreground"
            )]
            std::thread::sleep(LOOK);
        }
    }
    #[cfg(not(unix))]
    io::stdin().read_line(line)
}

/// Blocks SIGTTIN for this thread, whose reads of the terminal then fail in the background with
/// EIO in place of stopping the job; whether it did.
#[cfg(unix)]
fn block_background_read() -> bool {
    let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: `sigemptyset` initializes `set`, which the other calls take initialized; the old
    // mask is not asked for.
    unsafe {
        libc::sigemptyset(set.as_mut_ptr()) == 0
            && libc::sigaddset(set.as_mut_ptr(), libc::SIGTTIN) == 0
            && libc::pthread_sigmask(libc::SIG_BLOCK, set.as_ptr(), std::ptr::null_mut()) == 0
    }
}

/// Whether another job is in the foreground of the terminal on the standard input.
#[cfg(unix)]
fn in_background() -> bool {
    // SAFETY: neither call takes a pointer; a descriptor that is no terminal gives -1.
    let (foreground, own) = unsafe { (libc::tcgetpgrp(libc::STDIN_FILENO), libc::getpgrp()) };
    foreground != -1 && foreground != own
}
