//! Parent death and connection loss must not depend on a responsive plugin/main thread.
use std::io;

/// Waits on a pidfd of the parent, which becomes readable when the parent ends and, unlike its
/// PID, cannot come to name another process.
#[cfg(target_os = "linux")]
pub(crate) fn watch_parent(parent: u32) -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::process::{Pid, PidfdFlags, getpgrp, getpid, getppid, pidfd_open};
    let scope = || io::Error::other(crate::errors::PROCESS_SCOPE);
    let parent = i32::try_from(parent)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(scope)?;
    // Opened before the checks below: a parent that ends after them still wakes the wait.
    let pidfd = pidfd_open(parent, PidfdFlags::empty())?;
    if getpgrp() != getpid() || getppid() != Some(parent) {
        return Err(scope());
    }
    std::thread::spawn(move || {
        let mut descriptors = [PollFd::new(&pidfd, PollFlags::IN)];
        // Only an interruption retries: any other result is the parent's end, or a wait that
        // can no longer see it, and a helper must not outlive its application.
        while let Err(rustix::io::Errno::INTR) = poll(&mut descriptors, None) {}
        disconnected();
    });
    Ok(())
}

/// Has a crash end the process at once. The connection closes only once the core dump is written,
/// which a crash reporter such as apport or systemd-coredump may take longer for than the
/// application waits: it would see a timeout for the crash.
#[cfg(target_os = "linux")]
pub(crate) fn skip_core_dumps() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    // Where the kernel hands dumps to a program it ignores a limit of 0 and skips the dump at 1. A
    // file of 1 byte is not written either.
    const SKIPPED: u64 = 1;
    let maximum = getrlimit(Resource::Core).maximum;
    let _ = setrlimit(
        Resource::Core,
        Rlimit {
            current: Some(maximum.map_or(SKIPPED, |maximum| maximum.min(SKIPPED))),
            maximum,
        },
    );
}

#[cfg(target_os = "macos")]
pub(crate) fn watch_parent(parent: u32) -> io::Result<()> {
    use rustix::process::{getpgrp, getpid, getppid};
    if getpgrp() != getpid() || getppid().map(|pid| pid.as_raw_pid() as u32) != Some(parent) {
        return Err(io::Error::other(crate::errors::PROCESS_SCOPE));
    }
    std::thread::spawn(move || {
        loop {
            if getppid().map(|pid| pid.as_raw_pid() as u32) != Some(parent) {
                disconnected();
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "a parent's exit is polled: the child gets no event for it"
            )]
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    });
    Ok(())
}

#[cfg(unix)]
pub(crate) fn disconnected() -> ! {
    use rustix::process::{Signal, getpid, kill_process_group};
    // Startup checked ownership. Never inspect/terminate unrelated licensing services.
    let _ = kill_process_group(getpid(), Signal::KILL);
    std::process::exit(1)
}

#[cfg(target_os = "windows")]
pub(crate) fn watch_parent(parent: u32) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{
        INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: OpenProcess takes plain values; a null result is checked below.
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, parent) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is the new non-null process handle, owned by nothing else.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    std::thread::spawn(move || {
        // SAFETY: `handle` is owned by the thread and outlives the wait.
        unsafe { WaitForSingleObject(handle.as_raw_handle(), INFINITE) };
        disconnected();
    });
    Ok(())
}

/// Terminates at once, without running exit handlers or plugin DLL detach code, which could wait
/// on locks a hung main thread holds. The application's kill-on-close job ends the rest.
#[cfg(target_os = "windows")]
pub(crate) fn disconnected() -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: the pseudo handle always refers to this process.
    unsafe { TerminateProcess(GetCurrentProcess(), 1) };
    unreachable!()
}
