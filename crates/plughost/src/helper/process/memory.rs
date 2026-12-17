//! The memory a process owns, read by its ID from the OS.
use std::io;

/// The physical footprint of process `pid` in bytes: its dirty private memory, resident or
/// compressed, without the pages its allocator freed for the OS to reclaim.
#[cfg(target_os = "macos")]
pub(super) fn footprint(pid: u32) -> io::Result<u64> {
    Ok(super::cpu::usage(pid)?.ri_phys_footprint)
}

/// The resident memory of process `pid` in bytes.
#[cfg(target_os = "linux")]
pub(super) fn footprint(pid: u32) -> io::Result<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm"))?;
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let pages: u64 = statm
        .split_whitespace()
        .nth(1)
        .and_then(|field| field.parse().ok())
        .ok_or_else(invalid)?;
    // SAFETY: sysconf takes a plain constant.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page = u64::try_from(page)
        .ok()
        .filter(|&page| page > 0)
        .ok_or_else(invalid)?;
    Ok(pages.saturating_mul(page))
}

/// The private commit of process `pid` in bytes: the memory it allocated for itself, resident or
/// paged out.
#[cfg(target_os = "windows")]
pub(super) fn footprint(pid: u32) -> io::Result<u64> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: opens a handle the function closes before returning.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the counters are plain integers, for which zero is valid.
    let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: the handle is open with query rights, and `size` is the size of the counters the
    // function fills, which begin with a `PROCESS_MEMORY_COUNTERS`.
    let read = unsafe {
        GetProcessMemoryInfo(
            process,
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        )
    };
    let error = io::Error::last_os_error();
    // SAFETY: the handle was opened above and is not used again.
    unsafe { CloseHandle(process) };
    if read == 0 {
        return Err(error);
    }
    Ok(counters.PrivateUsage as u64)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::footprint;

    #[test]
    fn a_process_footprint_grows_with_the_memory_it_touches() {
        let pid = std::process::id();
        let before = footprint(pid).unwrap();
        let block = std::hint::black_box(vec![1u8; 64 << 20]);
        let during = footprint(pid).unwrap();
        drop(block);
        assert!(during >= before + (48 << 20), "{before} then {during}");
    }

    #[test]
    fn a_process_that_does_not_exist_is_an_error() {
        assert!(footprint(u32::MAX).is_err());
    }
}
