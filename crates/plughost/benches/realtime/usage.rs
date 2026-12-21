//! A process's CPU time and memory, read with the platform's process tools: `ps` and the physical
//! footprint on macOS (resident size there also counts mapped plugin binaries), the processor
//! time and working set on Windows, and on Linux `/proc`: the user and system time, and the
//! anonymous memory, resident or swapped out, which leaves the mapped plugin binaries out as the
//! macOS footprint does.

#[cfg(any(target_os = "macos", windows))]
use std::process::Command;
use std::time::Duration;

/// What a process used so far.
pub(crate) struct Usage {
    pub cpu: Duration,
    pub memory_mib: f64,
}

#[cfg(target_os = "linux")]
pub(crate) fn usage(pid: u32) -> Option<Usage> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is parenthesised and may hold spaces; utime and stime are fields 14 and 15.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace().skip(11);
    let user: u64 = fields.next()?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    // SAFETY: sysconf takes a plain constant.
    let ticks = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) })
        .ok()
        .filter(|&ticks| ticks > 0)?;
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    // "RssAnon:\t    4744 kB"; no "VmSwap" line counts as none swapped.
    let kib = |name: &str| -> Option<f64> {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))?
            .trim()
            .trim_end_matches(" kB")
            .parse()
            .ok()
    };
    let kib = kib("RssAnon:")? + kib("VmSwap:").unwrap_or(0.0);
    Some(Usage {
        cpu: Duration::from_secs_f64(user.saturating_add(system) as f64 / ticks as f64),
        memory_mib: kib / 1024.0,
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn usage(pid: u32) -> Option<Usage> {
    let pid = pid.to_string();
    // "MM:SS.ss" or "HH:MM:SS.ss"
    let time = Command::new("ps")
        .args(["-o", "time=", "-p", &pid])
        .output()
        .ok()?;
    let seconds = String::from_utf8_lossy(&time.stdout)
        .trim()
        .split(':')
        .try_fold(0.0, |total, part| {
            Some(total * 60.0 + part.parse::<f64>().ok()?)
        })?;
    let footprint = Command::new("footprint")
        .args(["-f", "bytes", &pid])
        .output()
        .ok()?;
    // "phys_footprint: 13896640 B"
    let bytes: f64 = String::from_utf8_lossy(&footprint.stdout)
        .lines()
        .find_map(|line| line.trim().strip_prefix("phys_footprint: "))?
        .trim_end_matches(" B")
        .parse()
        .ok()?;
    Some(Usage {
        cpu: Duration::from_secs_f64(seconds),
        memory_mib: bytes / 1_048_576.0,
    })
}

#[cfg(windows)]
pub(crate) fn usage(pid: u32) -> Option<Usage> {
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "$p = Get-Process -Id {pid}; \"$($p.TotalProcessorTime.TotalSeconds) $($p.WorkingSet64)\""
            ),
        ])
        .output()
        .ok()?;
    let output = String::from_utf8_lossy(&output.stdout);
    let mut values = output.split_whitespace().map(str::parse::<f64>);
    let (Some(Ok(seconds)), Some(Ok(bytes))) = (values.next(), values.next()) else {
        return None;
    };
    Some(Usage {
        cpu: Duration::from_secs_f64(seconds),
        memory_mib: bytes / 1_048_576.0,
    })
}
