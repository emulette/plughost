//! The CPU time a process has used, read by its ID from the OS.
use std::io;
use std::time::Duration;

/// The user and system CPU time process `pid` has used so far.
#[cfg(target_os = "macos")]
pub(super) fn time(pid: u32) -> io::Result<Duration> {
    let info = usage(pid)?;
    // The times are in Mach absolute time units, which are not nanoseconds on Apple Silicon.
    Ok(plughost_core::ipc::shared::clock::duration(
        info.ri_user_time + info.ri_system_time,
    ))
}

/// The resource usage the OS keeps for process `pid`.
#[cfg(target_os = "macos")]
pub(super) fn usage(pid: u32) -> io::Result<libc::rusage_info_v2> {
    let pid = i32::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: the buffer is a `rusage_info_v2`, the flavor asked for.
    let result = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr().cast::<libc::rusage_info_t>(),
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded and filled the buffer.
    Ok(unsafe { info.assume_init() })
}

/// The user and system CPU time process `pid` has used so far.
#[cfg(target_os = "linux")]
pub(super) fn time(pid: u32) -> io::Result<Duration> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    // Field 2 is parenthesised and may hold spaces, so count from the last `)`: field 3 comes next.
    let rest = stat.rsplit_once(')').ok_or_else(invalid)?.1;
    let mut fields = rest.split_whitespace().skip(11);
    let user: u64 = fields
        .next()
        .and_then(|field| field.parse().ok())
        .ok_or_else(invalid)?;
    let system: u64 = fields
        .next()
        .and_then(|field| field.parse().ok())
        .ok_or_else(invalid)?;
    // SAFETY: sysconf takes a plain constant.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let ticks = u64::try_from(ticks)
        .ok()
        .filter(|&ticks| ticks > 0)
        .ok_or_else(invalid)?;
    Ok(Duration::from_nanos(
        user.saturating_add(system)
            .saturating_mul(1_000_000_000 / ticks),
    ))
}

/// The user and system CPU time process `pid` has used so far.
#[cfg(target_os = "windows")]
pub(super) fn time(pid: u32) -> io::Result<Duration> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: opens a handle the function closes before returning.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the handle is open with query rights, and each time is a `FILETIME` to fill.
    let read =
        unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) };
    let error = io::Error::last_os_error();
    // SAFETY: the handle was opened above and is not used again.
    unsafe { CloseHandle(process) };
    if read == 0 {
        return Err(error);
    }
    // Both are counts of 100 ns intervals.
    let hundreds =
        |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    Ok(Duration::from_nanos(
        (hundreds(kernel) + hundreds(user)).saturating_mul(100),
    ))
}
