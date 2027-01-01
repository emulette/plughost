//! OS containment is owned only by the application; no global process/service enumeration.
use std::io;
use std::process::{Child, Command, ExitStatus};

#[cfg(unix)]
pub(super) fn configure(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(target_os = "windows")]
pub(super) fn configure(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
}

#[cfg(unix)]
pub(super) struct Scope(rustix::process::Pid);

#[cfg(unix)]
impl Scope {
    pub(super) fn attach(child: &Child) -> io::Result<Self> {
        Ok(Self(rustix::process::Pid::from_child(child)))
    }
    pub(super) fn exited(&self, _: &Child) -> io::Result<bool> {
        use rustix::process::{WaitId, WaitIdOptions, waitid};
        waitid(
            WaitId::Pid(self.0),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
        )
        .map(|status| status.is_some())
        .or_else(reaped)
    }
    pub(super) fn terminate(&self) {
        let _ = rustix::process::kill_process_group(self.0, rustix::process::Signal::KILL);
    }
}

/// Blocks until the child has exited, without reaping it.
#[cfg(unix)]
pub(super) struct Exit(rustix::process::Pid);

#[cfg(unix)]
impl Exit {
    pub(super) fn of(child: &Child) -> Self {
        Self(rustix::process::Pid::from_child(child))
    }
    pub(super) fn wait(&self) -> io::Result<()> {
        use rustix::process::{WaitId, WaitIdOptions, waitid};
        loop {
            match waitid(
                WaitId::Pid(self.0),
                WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
            ) {
                Err(rustix::io::Errno::INTR) => continue,
                result => return result.map(|_| true).or_else(reaped).map(|_| ()),
            }
        }
    }
}

/// Whether a wait that failed with `error` found that the child has ended: the system reaps it
/// itself where the application ignores SIGCHLD.
#[cfg(unix)]
fn reaped(error: rustix::io::Errno) -> io::Result<bool> {
    match error {
        rustix::io::Errno::CHILD => Ok(true),
        error => Err(error.into()),
    }
}

/// Waits for the child and reaps it.
#[cfg(unix)]
pub(super) fn reap(child: &mut Child) -> io::Result<ExitStatus> {
    use std::os::unix::process::ExitStatusExt;
    /// What `wait` gives for the exit code 1, in place of a status that the system kept to itself.
    const LOST: i32 = 1 << 8;
    child.wait().or_else(|error| {
        if error.raw_os_error() == Some(libc::ECHILD) {
            Ok(ExitStatus::from_raw(LOST))
        } else {
            Err(error)
        }
    })
}

#[cfg(target_os = "windows")]
pub(super) fn reap(child: &mut Child) -> io::Result<ExitStatus> {
    child.wait()
}

#[cfg(target_os = "windows")]
pub(super) struct Scope(std::os::windows::io::OwnedHandle);

#[cfg(target_os = "windows")]
impl Scope {
    pub(super) fn attach(child: &Child) -> io::Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: unnamed, non-inheritable job; ownership transfers once to OwnedHandle.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is the new job handle, owned by nothing else.
        let scope = Self(unsafe { OwnedHandle::from_raw_handle(raw) });
        // SAFETY: the limit information is plain C data, for which all zeros is a valid value.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: structures and process/job handles remain live; no breakaway is enabled.
        if unsafe {
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        } == 0
            // SAFETY: `raw` is the live job and `child` a running child process this scope owns.
            || unsafe { AssignProcessToJobObject(raw, child.as_raw_handle()) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(scope)
    }
    pub(super) fn exited(&self, child: &Child) -> io::Result<bool> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0};
        // SAFETY: `child` owns its process handle; a zero timeout only polls it.
        let result = unsafe {
            windows_sys::Win32::System::Threading::WaitForSingleObject(child.as_raw_handle(), 0)
        };
        if result == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(result == WAIT_OBJECT_0)
    }
    pub(super) fn terminate(&self) {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: `self.0` is the job handle this scope owns.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0.as_raw_handle(), 1)
        };
    }
}

/// Blocks until the child has exited. The process handle belongs to the `Child`, which its owner
/// keeps alive while any `Exit` for it is waiting.
#[cfg(target_os = "windows")]
pub(super) struct Exit(usize);

#[cfg(target_os = "windows")]
impl Exit {
    pub(super) fn of(child: &Child) -> Self {
        use std::os::windows::io::AsRawHandle;
        Self(child.as_raw_handle() as usize)
    }
    pub(super) fn wait(&self) -> io::Result<()> {
        use windows_sys::Win32::Foundation::WAIT_FAILED;
        use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
        // SAFETY: the handle stays open while this waits, as documented on the type.
        if unsafe { WaitForSingleObject(self.0 as _, INFINITE) } == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
