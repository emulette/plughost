//! The memory a process owns, read by its ID from the OS.
use std::io;

/// The physical footprint of process `pid` in bytes: its dirty private memory, resident or
/// compressed, without the pages its allocator freed for the OS to reclaim.
#[cfg(target_os = "macos")]
pub(super) fn footprint(pid: u32) -> io::Result<u64> {
    Ok(super::cpu::usage(pid)?.ri_phys_footprint)
}

/// The private memory of process `pid` in bytes: its anonymous memory, resident or swapped out,
/// as `RssAnon` and `VmSwap` in `/proc/<pid>/status` give it. File pages, as the mapped plugin
/// binaries' and shared libraries', and shared memory are left out, as the macOS and Windows
/// figures leave them out.
#[cfg(target_os = "linux")]
pub(super) fn footprint(pid: u32) -> io::Result<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    private_bytes(&status).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
}

/// `RssAnon` and `VmSwap` of a process's `status`, in bytes; `None` without `RssAnon`. A missing
/// `VmSwap`, as without swap support in the kernel, counts as none.
#[cfg(target_os = "linux")]
fn private_bytes(status: &str) -> Option<u64> {
    // "RssAnon:\t    4744 kB"
    let kib = |name: &str| -> Option<Option<u64>> {
        let Some(value) = status.lines().find_map(|line| line.strip_prefix(name)) else {
            return Some(None);
        };
        let value = value.trim().strip_suffix(" kB")?.trim();
        Some(Some(value.parse().ok()?))
    };
    let anonymous = kib("RssAnon:")??;
    let swapped = kib("VmSwap:")?.unwrap_or(0);
    Some(anonymous.saturating_add(swapped).saturating_mul(1024))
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
    use super::{footprint, private_bytes};

    #[test]
    fn a_process_footprint_counts_the_memory_it_touches_and_not_the_file_pages_it_maps() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        // Both measure this whole process, so they run one after the other in one test rather than
        // in two tests whose 64 MiB could land in each other's measurement.
        const LENGTH: usize = 64 << 20;
        let pid = std::process::id();

        let before = footprint(pid).unwrap();
        let block = std::hint::black_box(vec![1u8; LENGTH]);
        let during = footprint(pid).unwrap();
        drop(block);
        assert!(
            during >= before + (LENGTH as u64) * 3 / 4,
            "touched: {before} then {during}"
        );

        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&vec![1u8; LENGTH]).unwrap();
        let before = footprint(pid).unwrap();
        // SAFETY: maps the open file read-only and shared, unmapped below before the file closes.
        let mapping = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                LENGTH,
                libc::PROT_READ,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        assert_ne!(mapping, libc::MAP_FAILED);
        // SAFETY: the mapping is `LENGTH` bytes long and readable.
        let bytes = unsafe { std::slice::from_raw_parts(mapping.cast::<u8>(), LENGTH) };
        // One byte a page makes every page resident.
        let sum: u64 = bytes
            .iter()
            .step_by(4096)
            .map(|&byte| u64::from(byte))
            .sum();
        let during = footprint(pid).unwrap();
        // SAFETY: the mapping above, not used again.
        unsafe { libc::munmap(mapping, LENGTH) };
        assert_eq!(sum, (LENGTH / 4096) as u64);
        assert!(
            during < before + (LENGTH as u64) / 4,
            "mapped: {before} then {during}"
        );
    }

    #[test]
    fn a_status_without_swap_counts_none_and_without_anonymous_memory_is_unreadable() {
        let status = "Name:\thelper\nRssAnon:\t    4744 kB\nRssFile:\t   9000 kB\n";
        assert_eq!(private_bytes(status), Some(4744 * 1024));
        let status = "RssAnon:\t 10 kB\nVmSwap:\t 6 kB\n";
        assert_eq!(private_bytes(status), Some(16 * 1024));
        assert_eq!(private_bytes("RssFile:\t 10 kB\n"), None);
        assert_eq!(private_bytes("RssAnon:\t many kB\n"), None);
    }

    #[test]
    fn a_process_that_does_not_exist_is_an_error() {
        assert!(footprint(u32::MAX).is_err());
    }
}
