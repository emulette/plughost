//! One helper connection, waited on by the OS while the supervisor keeps its deadline.
//!
//! On macOS and Linux the socket is a file in a directory of its own that only the user opens, so another
//! user of the machine cannot connect first, whatever the application's umask. On Windows it is a
//! named pipe that only its owner opens, the default owner of the application's token: the user who
//! started the application or, when it runs elevated, usually the Administrators group. The default
//! security lets other users open it to read, which takes the helper's place and keeps it from
//! starting.
use std::ffi::OsStr;
use std::io;
use std::time::Duration;

use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{ListenerNonblockingMode, ListenerOptions, Stream};

/// Connects to the socket `name` a listener gave, as the helper does.
#[cfg(test)]
pub(super) fn connect(name: &OsStr) -> io::Result<Stream> {
    #[cfg(unix)]
    let name = name.to_fs_name::<interprocess::local_socket::GenericFilePath>()?;
    #[cfg(target_os = "windows")]
    let name = name.to_ns_name::<interprocess::local_socket::GenericNamespaced>()?;
    Stream::connect(name)
}

#[cfg(unix)]
pub(super) struct Listener {
    listener: interprocess::local_socket::Listener,
    path: std::path::PathBuf,
}

/// How many directory names are tried before the listener gives up, in case one was taken.
#[cfg(unix)]
const DIRECTORY_ATTEMPTS: usize = 8;

#[cfg(unix)]
impl Listener {
    /// A listener on a socket in a new directory of its own: on Linux in the user's runtime
    /// directory, which only the user enters and the system empties as the user logs out, when
    /// `XDG_RUNTIME_DIR` names it with an absolute path, as the XDG Base Directory specification
    /// has a relative one ignored; in the temporary directory otherwise, and where the runtime
    /// directory takes no socket, as when `su` or a container leaves the variable of another user.
    pub(super) fn new() -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from)
            && runtime.is_absolute()
            && let Ok(listener) = Self::in_directory(&runtime)
        {
            return Ok(listener);
        }
        Self::in_directory(&std::env::temp_dir())
    }

    /// A listener on a socket in a new directory of `base`. The names are short because a
    /// socket's path takes at most 104 bytes on macOS, and the temporary directory takes about 50
    /// of them, more in a sandboxed application's container.
    fn in_directory(base: &std::path::Path) -> io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let mut attempt = 0;
        let directory = loop {
            let directory = base.join(format!("plughost-{:08x}", super::random() as u32));
            // Made only by this listener, so no other user can have put anything in it, and only
            // the user opens it: 0700 holds whatever the umask, which can only take bits away.
            match std::fs::DirBuilder::new().mode(0o700).create(&directory) {
                Ok(()) => break directory,
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists
                        && attempt + 1 < DIRECTORY_ATTEMPTS =>
                {
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        };
        let path = directory.join("s");
        let listener = path
            .as_path()
            .to_fs_name::<interprocess::local_socket::GenericFilePath>()
            .and_then(|name| {
                ListenerOptions::new()
                    .name(name)
                    .nonblocking(ListenerNonblockingMode::Accept)
                    // `Drop` removes the socket while the directory is still this listener's;
                    // interprocess would unlink the path again once the directory is gone, when
                    // another user could have put a link to elsewhere in its place.
                    .reclaim_name(false)
                    .create_sync()
            });
        match listener {
            Ok(listener) => Ok(Self { listener, path }),
            Err(error) => {
                // A socket bound but not listening is left behind by a failure too.
                let _ = std::fs::remove_file(&path);
                let _ = std::fs::remove_dir(&directory);
                Err(error)
            }
        }
    }

    /// The socket's name, for the helper to connect to.
    pub(super) fn name(&self) -> &OsStr {
        self.path.as_os_str()
    }

    pub(super) fn wait(&mut self, timeout: Duration) -> io::Result<bool> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let interprocess::local_socket::Listener::UdSocket(listener) = &self.listener;
        let timeout = Timespec::try_from(timeout).map_err(io::Error::other)?;
        let mut descriptors = [PollFd::new(listener, PollFlags::IN)];
        match poll(&mut descriptors, Some(&timeout)) {
            Ok(count) => Ok(count != 0),
            Err(rustix::io::Errno::INTR) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// The connection, after which the socket and its directory are removed: the connection
    /// needs neither.
    pub(super) fn accept(self) -> io::Result<Stream> {
        self.listener.accept()
    }
}

/// Removes the socket and its directory, so neither outlives the helper's start. One left by an
/// application that ended while its helper started stays until the system clears the temporary
/// directory.
#[cfg(unix)]
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        if let Some(directory) = self.path.parent() {
            let _ = std::fs::remove_dir(directory);
        }
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use interprocess::os::windows::security_descriptor::{
        AsSecurityDescriptorExt, BorrowedSecurityDescriptor, SecurityDescriptor,
    };
    use windows_sys::Win32::Foundation::{
        ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GetLastError, LocalFree,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::System::IO::{
        CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
    };
    use windows_sys::Win32::System::Pipes::ConnectNamedPipe;
    use windows_sys::Win32::System::Threading::CreateEventW;

    use super::*;

    /// A protected DACL whose one entry gives all access to the owner rights SID: the pipe's
    /// owner opens it, and no one else does.
    const OWNER_ONLY: &str = "D:P(A;;GA;;;OW)";

    /// The security descriptor of [`OWNER_ONLY`].
    fn owner_only() -> io::Result<SecurityDescriptor> {
        let text: Vec<u16> = OWNER_ONLY.encode_utf16().chain([0]).collect();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: `text` is nul-terminated UTF-16, `descriptor` receives the converted
        // descriptor, and the size is not asked for.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if converted == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the conversion gave a valid self-relative descriptor that nothing else
        // refers to, which is copied before it is freed.
        let owned = unsafe { BorrowedSecurityDescriptor::from_ptr(descriptor) }.to_owned_sd();
        // SAFETY: the conversion allocated the descriptor with LocalAlloc, for the caller to free.
        unsafe { LocalFree(descriptor) };
        owned
    }

    pub(in crate::helper) struct Listener {
        name: std::ffi::OsString,
        handle: Option<OwnedHandle>,
        // Stable until completion, including if the listener moves or its deadline passes.
        overlapped: Box<OVERLAPPED>,
        pending: bool,
        _event: OwnedHandle,
    }

    impl Listener {
        /// A listener on a new named pipe.
        pub(crate) fn new() -> io::Result<Self> {
            let name = format!(
                "plughost-{:016x}{:016x}.sock",
                super::super::random(),
                super::super::random()
            );
            let socket = ListenerOptions::new()
                .name(
                    name.as_str()
                        .to_ns_name::<interprocess::local_socket::GenericNamespaced>()?,
                )
                .nonblocking(ListenerNonblockingMode::Neither)
                .security_descriptor(owner_only()?)
                .create_sync()?;
            let interprocess::local_socket::Listener::NamedPipe(socket) = socket;
            // interprocess creates its pipe instances with FILE_FLAG_OVERLAPPED.
            let handle: OwnedHandle = socket.into();
            // SAFETY: an unnamed manual-reset event with default security; ownership passes to
            // OwnedHandle below.
            let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if event.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: this is a new event handle; OVERLAPPED is plain C data kept in a Box.
            let event = unsafe { OwnedHandle::from_raw_handle(event) };
            // SAFETY: OVERLAPPED is plain C data, for which all zeros is a valid value.
            let mut overlapped: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
            overlapped.hEvent = event.as_raw_handle();
            // SAFETY: `handle` is the overlapped pipe instance and `overlapped` is boxed, so it
            // stays in place while the connection is pending.
            let connected = unsafe { ConnectNamedPipe(handle.as_raw_handle(), &mut *overlapped) };
            let pending = if connected != 0 {
                false
            } else {
                // SAFETY: GetLastError reads only the thread's last error.
                match unsafe { GetLastError() } {
                    ERROR_PIPE_CONNECTED => false,
                    ERROR_IO_PENDING => true,
                    error => return Err(io::Error::from_raw_os_error(error as i32)),
                }
            };
            Ok(Self {
                name: name.into(),
                handle: Some(handle),
                overlapped,
                pending,
                _event: event,
            })
        }

        /// The pipe's name, for the helper to connect to.
        pub(crate) fn name(&self) -> &OsStr {
            &self.name
        }

        pub(crate) fn wait(&mut self, timeout: Duration) -> io::Result<bool> {
            if !self.pending {
                return Ok(true);
            }
            let millis = u32::try_from(timeout.as_micros().div_ceil(1000))
                .unwrap_or(u32::MAX - 1)
                .min(u32::MAX - 1);
            let mut transferred = 0;
            // SAFETY: the listener owns the handle, event and stable OVERLAPPED until completion.
            let completed = unsafe {
                GetOverlappedResultEx(
                    self.handle
                        .as_ref()
                        .expect("a listener holds its pipe until it accepts")
                        .as_raw_handle(),
                    &*self.overlapped,
                    &mut transferred,
                    millis,
                    0,
                )
            };
            if completed != 0 {
                self.pending = false;
                return Ok(true);
            }
            // SAFETY: GetLastError reads only the thread's last error.
            match unsafe { GetLastError() } {
                WAIT_TIMEOUT | ERROR_IO_INCOMPLETE => Ok(false),
                error => Err(io::Error::from_raw_os_error(error as i32)),
            }
        }

        pub(crate) fn accept(mut self) -> io::Result<Stream> {
            debug_assert!(!self.pending);
            interprocess::os::windows::named_pipe::local_socket::Stream::try_from(
                self.handle
                    .take()
                    .expect("a listener holds its pipe until it accepts"),
            )
            .map(Stream::NamedPipe)
            .map_err(io::Error::from)
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            if self.pending {
                let handle = self
                    .handle
                    .as_ref()
                    .expect("a listener holds its pipe until it accepts")
                    .as_raw_handle();
                // SAFETY: cancellation is followed by completion before the OVERLAPPED is freed.
                unsafe {
                    CancelIoEx(handle, &*self.overlapped);
                    let mut transferred = 0;
                    GetOverlappedResult(handle, &*self.overlapped, &mut transferred, 1);
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
        };
        use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

        use super::*;

        #[test]
        fn the_pipe_opens_only_for_its_owner() {
            let listener = Listener::new().unwrap();
            let handle = listener.handle.as_ref().unwrap().as_raw_handle();
            let mut descriptor = std::ptr::null_mut();
            // SAFETY: `handle` is the listener's open pipe instance; only the descriptor is asked
            // for, and it is freed below.
            let error = unsafe {
                GetSecurityInfo(
                    handle,
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut descriptor,
                )
            };
            assert_eq!(error, 0);
            let mut text = std::ptr::null_mut();
            let mut length = 0;
            // SAFETY: `descriptor` is the valid descriptor read above; `text` receives a string
            // of `length` UTF-16 units, freed below.
            let converted = unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    descriptor,
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION,
                    &mut text,
                    &mut length,
                )
            };
            assert_ne!(converted, 0);
            // SAFETY: the conversion wrote `length` units at `text`, the last of them the nul.
            let units = unsafe { std::slice::from_raw_parts(text, length as usize) };
            let sddl = String::from_utf16_lossy(units)
                .trim_end_matches('\0')
                .to_owned();
            // SAFETY: both were allocated with LocalAlloc for the caller to free.
            unsafe {
                LocalFree(text.cast());
                LocalFree(descriptor);
            }
            // Protected from inherited entries, with one entry, for the owner rights SID.
            assert!(sddl.starts_with("D:P("), "{sddl}");
            assert_eq!(sddl.matches('(').count(), 1, "{sddl}");
            assert!(sddl.ends_with(";;;OW)"), "{sddl}");
        }
    }
}

#[cfg(target_os = "windows")]
pub(super) use windows::Listener;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn readiness_keeps_timeouts_resumable_and_preserves_the_connected_stream() {
        let mut listener = Listener::new().unwrap();
        for _ in 0..3 {
            assert!(!listener.wait(Duration::ZERO).unwrap());
        }
        let mut client = connect(listener.name()).unwrap();
        client.write_all(b"hello").unwrap();
        assert!(listener.wait(Duration::from_secs(2)).unwrap());
        let mut server = listener.accept().unwrap();
        let mut bytes = [0; 5];
        server.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"hello");
        server.write_all(b"reply").unwrap();
        client.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"reply");
    }

    #[test]
    fn an_unconnected_listener_can_be_cancelled_and_replaced() {
        let mut listener = Listener::new().unwrap();
        assert!(!listener.wait(Duration::ZERO).unwrap());
        #[cfg(unix)]
        let name = listener.name().to_owned();
        drop(listener);
        let mut replacement = Listener::new().unwrap();
        #[cfg(unix)]
        assert!(!std::path::Path::new(&name).parent().unwrap().exists());
        let _client = connect(replacement.name()).unwrap();
        assert!(replacement.wait(Duration::from_secs(2)).unwrap());
        replacement.accept().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_socket_is_alone_in_a_directory_only_the_user_opens_until_the_helper_connects() {
        use std::os::unix::fs::PermissionsExt;
        let mut listener = Listener::new().unwrap();
        let directory = std::path::Path::new(listener.name())
            .parent()
            .unwrap()
            .to_owned();
        let mode = std::fs::metadata(&directory).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let _client = connect(listener.name()).unwrap();
        assert!(listener.wait(Duration::from_secs(2)).unwrap());
        listener.accept().unwrap();
        assert!(!directory.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_runtime_directory_that_takes_no_socket_leaves_the_temporary_one() {
        // In a process of its own, as the variable is the process's.
        let test = "helper::listener::tests::the_socket_is_alone_in_a_directory_only_the_user_opens_until_the_helper_connects";
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            // A directory no one makes another in, not even root.
            .env("XDG_RUNTIME_DIR", "/proc")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{said}");
        assert!(said.contains("1 passed"), "{said}");
    }
}
