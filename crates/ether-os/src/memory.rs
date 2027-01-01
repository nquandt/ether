//! How much memory this computer can still give.

/// The memory that a new program can get now, in MiB. None: the OS does not
/// say it.
///
/// - Windows: what is left of the commit limit. A virtual machine takes all
///   its memory from it at its start, also what it does not use yet.
/// - Linux: `MemAvailable`, the free memory and the caches that can go.
/// - macOS: the free pages, and those that can go without a write to disk.
pub fn free_mib() -> Option<u64> {
    #[cfg(windows)]
    return crate::sys::windows::free_commit().map(|b| b >> 20);
    #[cfg(target_os = "linux")]
    return linux(&std::fs::read_to_string("/proc/meminfo").ok()?);
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/bin/vm_stat")
            .output()
            .ok()?;
        macos(&String::from_utf8_lossy(&out.stdout))
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux(meminfo: &str) -> Option<u64> {
    let v = meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))?;
    let kib: u64 = v.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kib >> 10)
}

#[cfg(any(target_os = "macos", test))]
fn macos(vm_stat: &str) -> Option<u64> {
    let (_, rest) = vm_stat.split_once("page size of ")?;
    let page: u64 = rest.split(' ').next()?.parse().ok()?;
    let pages = |name: &str| -> Option<u64> {
        let v = vm_stat.lines().find_map(|l| l.strip_prefix(name))?;
        v.trim().trim_end_matches('.').parse().ok()
    };
    let free = pages("Pages free:")?
        + pages("Pages inactive:")?
        + pages("Pages speculative:").unwrap_or(0);
    Some(free.saturating_mul(page) >> 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computer_says_it() {
        assert!(free_mib().is_some_and(|m| m > 0));
    }

    #[test]
    fn linux_counts_the_caches_that_can_go() {
        let s = "MemTotal:       16303428 kB\nMemFree:          512000 kB\n\
                 MemAvailable:    8388608 kB\nBuffers:            1024 kB\n";
        assert_eq!(linux(s), Some(8192));
        assert_eq!(linux("MemTotal: 1 kB\n"), None);
    }

    #[test]
    fn macos_counts_the_pages_that_can_go() {
        let s = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
                 Pages free:                               65536.\n\
                 Pages active:                            400000.\n\
                 Pages inactive:                          131072.\n\
                 Pages speculative:                        65536.\n";
        assert_eq!(macos(s), Some(4096));
        assert_eq!(macos("nothing"), None);
    }
}
