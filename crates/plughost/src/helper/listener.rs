//! One helper connection, waited on by the OS while the supervisor keeps its deadline.
use std::io;
use std::time::Duration;

#[cfg(target_os = "linux")]
use interprocess::local_socket::GenericFilePath;
#[cfg(not(target_os = "linux"))]
use interprocess::local_socket::GenericNamespaced;
use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{ListenerNonblockingMode, ListenerOptions, Stream};

#[cfg(unix)]
pub(super) struct Listener {
    socket: interprocess::local_socket::Listener,
    address: String,
    // Declared after `socket`, so the socket file goes before its directory.
    #[cfg(target_os = "linux")]
    _directory: tempfile::TempDir,
}

#[cfg(unix)]
impl Listener {
    /// A socket named `name` that the helper reaches at [`Listener::address`]. On Linux a
    /// namespaced name is an abstract socket, which any process in the network namespace can
    /// connect to, so the socket is a file in a new directory that only this user can enter.
    pub fn new(name: &str) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        let (directory, address) = {
            use std::os::unix::fs::PermissionsExt;
            let base = std::env::var_os("XDG_RUNTIME_DIR")
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(std::env::temp_dir);
            let directory = tempfile::Builder::new()
                .prefix("plughost-")
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir_in(base)?;
            let address = directory
                .path()
                .join(name)
                .into_os_string()
                .into_string()
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidFilename))?;
            (directory, address)
        };
        #[cfg(not(target_os = "linux"))]
        let address = name.to_owned();
        let socket = ListenerOptions::new()
            .name(name_of(&address)?)
            .nonblocking(ListenerNonblockingMode::Accept)
            .create_sync()?;
        Ok(Self {
            socket,
            address,
            #[cfg(target_os = "linux")]
            _directory: directory,
        })
    }

    /// What the helper connects to, given as its socket argument.
    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn wait(&mut self, timeout: Duration) -> io::Result<bool> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let interprocess::local_socket::Listener::UdSocket(listener) = &self.socket;
        let timeout = Timespec::try_from(timeout).map_err(io::Error::other)?;
        let mut descriptors = [PollFd::new(listener, PollFlags::IN)];
        match poll(&mut descriptors, Some(&timeout)) {
            Ok(count) => Ok(count != 0),
            Err(rustix::io::Errno::INTR) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub fn accept(self) -> io::Result<Stream> {
        self.socket.accept()
    }
}

/// The socket name the helper's socket argument stands for.
#[cfg(target_os = "linux")]
pub(super) fn name_of(address: &str) -> io::Result<interprocess::local_socket::Name<'_>> {
    address.to_fs_name::<GenericFilePath>()
}

#[cfg(not(target_os = "linux"))]
pub(super) fn name_of(address: &str) -> io::Result<interprocess::local_socket::Name<'_>> {
    address.to_ns_name::<GenericNamespaced>()
}

#[cfg(target_os = "windows")]
mod windows {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    use windows_sys::Win32::Foundation::{
        ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GetLastError, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::IO::{
        CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
    };
    use windows_sys::Win32::System::Pipes::ConnectNamedPipe;
    use windows_sys::Win32::System::Threading::CreateEventW;

    use super::*;

    pub(in crate::helper) struct Listener {
        handle: Option<OwnedHandle>,
        // Stable until completion, including if the listener moves or its deadline passes.
        overlapped: Box<OVERLAPPED>,
        pending: bool,
        _event: OwnedHandle,
        address: String,
    }

    impl Listener {
        pub fn new(name: &str) -> io::Result<Self> {
            let socket = ListenerOptions::new()
                .name(name.to_ns_name::<GenericNamespaced>()?)
                .nonblocking(ListenerNonblockingMode::Neither)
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
                handle: Some(handle),
                overlapped,
                pending,
                _event: event,
                address: name.to_owned(),
            })
        }

        /// What the helper connects to, given as its socket argument.
        pub fn address(&self) -> &str {
            &self.address
        }

        pub fn wait(&mut self, timeout: Duration) -> io::Result<bool> {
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
                    self.handle.as_ref().unwrap().as_raw_handle(),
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

        pub fn accept(mut self) -> io::Result<Stream> {
            debug_assert!(!self.pending);
            interprocess::os::windows::named_pipe::local_socket::Stream::try_from(
                self.handle.take().unwrap(),
            )
            .map(Stream::NamedPipe)
            .map_err(io::Error::from)
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            if self.pending {
                let handle = self.handle.as_ref().unwrap().as_raw_handle();
                // SAFETY: cancellation is followed by completion before the OVERLAPPED is freed.
                unsafe {
                    CancelIoEx(handle, &*self.overlapped);
                    let mut transferred = 0;
                    GetOverlappedResult(handle, &*self.overlapped, &mut transferred, 1);
                }
            }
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
        let name = format!("plughost-listener-test-{:016x}", super::super::random());
        let mut listener = Listener::new(&name).unwrap();
        for _ in 0..3 {
            assert!(!listener.wait(Duration::ZERO).unwrap());
        }
        let mut client = Stream::connect(name_of(listener.address()).unwrap()).unwrap();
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
        let name = format!("plughost-listener-test-{:016x}", super::super::random());
        let mut listener = Listener::new(&name).unwrap();
        assert!(!listener.wait(Duration::ZERO).unwrap());
        drop(listener);
        let mut replacement = Listener::new(&name).unwrap();
        let _client = Stream::connect(name_of(replacement.address()).unwrap()).unwrap();
        assert!(replacement.wait(Duration::from_secs(2)).unwrap());
        replacement.accept().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_socket_is_a_file_only_its_user_can_reach_and_goes_once_connected() {
        use std::os::unix::fs::PermissionsExt;
        let name = format!("plughost-listener-test-{:016x}", super::super::random());
        let mut listener = Listener::new(&name).unwrap();
        let socket = std::path::PathBuf::from(listener.address());
        let directory = socket.parent().unwrap().to_owned();
        assert!(socket.exists());
        let mode = std::fs::metadata(&directory).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let _client = Stream::connect(name_of(listener.address()).unwrap()).unwrap();
        assert!(listener.wait(Duration::from_secs(2)).unwrap());
        listener.accept().unwrap();
        assert!(!directory.exists());
    }
}
