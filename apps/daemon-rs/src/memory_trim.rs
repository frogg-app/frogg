//! Hands memory that was freed back to the system. glibc keeps what each thread's arena once
//! needed, so one big answer would cost its size for as long as the daemon runs.

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod trim {
    use std::time::Duration;

    const EVERY: Duration = Duration::from_secs(60);
    /// Trimming walks every arena, so it waits until there is something to gain.
    const GROWN: u64 = 128 * 1024 * 1024;

    /// The memory this process has in RAM.
    pub fn resident() -> Option<u64> {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        // SAFETY: a plain query.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        Some(pages * u64::try_from(page).ok()?)
    }

    pub fn now() {
        // SAFETY: takes the allocator's own locks and only gives back free pages.
        unsafe { libc::malloc_trim(0) };
    }

    pub async fn run() {
        let mut settled = resident().unwrap_or(0);
        loop {
            tokio::time::sleep(EVERY).await;
            let Some(before) = resident() else { return };
            if before < settled + GROWN {
                settled = settled.min(before);
                continue;
            }
            if tokio::task::spawn_blocking(now).await.is_err() {
                return;
            }
            settled = resident().unwrap_or(before);
            tracing::debug!(before, after = settled, "gave freed memory back");
        }
    }
}

/// Keeps glibc to two malloc arenas. By default it makes up to eight per core, one per
/// thread that ever contended, and each keeps the most its threads ever needed: 99 arenas
/// held about 720 MB of a 1 GB daemon. Small allocations go through per-thread caches
/// either way. Call before any thread starts.
pub fn cap_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
        // SAFETY: sets an allocator parameter; nothing else runs yet.
        unsafe { libc::mallopt(libc::M_ARENA_MAX, 2) };
    }
}

/// Trims in the background for as long as the daemon runs. Nothing to do where the allocator
/// gives memory back by itself.
pub fn spawn() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    tokio::spawn(trim::run());
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::trim::{now, resident};

    #[test]
    fn freed_memory_goes_back() {
        // Small pieces with one kept at the end, so freeing the rest does not shrink the heap.
        let mut pieces: Vec<Vec<u8>> = (0..200_000).map(|_| vec![1; 1000]).collect();
        let _last = pieces.pop();
        let full = resident().unwrap();
        drop(pieces);
        now();
        let left = resident().unwrap();
        assert!(left + 100_000_000 < full, "{full} -> {left}");
    }
}
