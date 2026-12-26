//! `child-oom-score.ts`: raises the kernel's OOM score of what the daemon starts, so a build
//! that uses up the memory is killed and not the daemon. Children of those processes inherit
//! it. Linux only; raising needs no privilege.

#[cfg(target_os = "linux")]
use std::sync::OnceLock;

const DEFAULT: i32 = 500;

/// `resolveChildOomScoreAdj`: None when switched off.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn resolve(raw: Option<&str>) -> Option<i32> {
    match raw.map(str::trim) {
        None | Some("") => Some(DEFAULT),
        Some("off" | "0") => None,
        Some(value) => match value.parse() {
            Ok(score @ 1..=1000) => Some(score),
            _ => Some(DEFAULT),
        },
    }
}

/// The value to write for a child; None when it is off, or the daemon's own is as high.
#[cfg(target_os = "linux")]
fn target() -> Option<&'static [u8]> {
    static TARGET: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let target = TARGET.get_or_init(|| {
        let raw = std::env::var("FROGG_CHILD_OOM_SCORE_ADJ").ok();
        let score = resolve(raw.as_deref())?;
        let own = std::fs::read_to_string("/proc/self/oom_score_adj").ok()?;
        let own: i32 = own.trim().parse().ok()?;
        (own < score).then(|| score.to_string().into_bytes())
    });
    target.as_deref()
}

/// [`target`] as text, for `launch`.
#[cfg(target_os = "linux")]
pub fn wanted() -> Option<&'static str> {
    std::str::from_utf8(target()?).ok()
}

/// Sets the score in the child between fork and exec, so nothing it starts can miss it.
pub fn raise(command: &mut std::process::Command) {
    #[cfg(target_os = "linux")]
    if let Some(value) = target() {
        use std::os::unix::process::CommandExt;
        // SAFETY: open, write and close are async-signal-safe, and nothing allocates.
        unsafe {
            command.pre_exec(move || {
                let path = c"/proc/self/oom_score_adj";
                let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
                if fd >= 0 {
                    // Best effort, as in Node.
                    libc::write(fd, value.as_ptr().cast(), value.len());
                    libc::close(fd);
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

/// The same for a process that was started another way (a terminal's shell).
pub fn raise_pid(pid: Option<u32>) {
    #[cfg(target_os = "linux")]
    if let (Some(pid), Some(value)) = (pid, target()) {
        let _ = std::fs::write(format!("/proc/{pid}/oom_score_adj"), value);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = pid;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_reads_as_in_node() {
        for (raw, score) in [
            (None, Some(500)),
            (Some(" "), Some(500)),
            (Some("off"), None),
            (Some("0"), None),
            (Some("900"), Some(900)),
            (Some("1001"), Some(500)),
            (Some("-5"), Some(500)),
            (Some("lots"), Some(500)),
        ] {
            assert_eq!(resolve(raw), score, "{raw:?}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn children_are_killed_before_the_daemon() {
        let read = |mut command: std::process::Command| {
            let out = command.arg("/proc/self/oom_score_adj").output().unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        let own = std::fs::read_to_string("/proc/self/oom_score_adj").unwrap();
        let own = own.trim();
        let expected = target().map(|t| String::from_utf8(t.to_vec()).unwrap());
        let expected = expected.unwrap_or_else(|| own.to_string());
        assert_eq!(read(crate::command::hidden_std("cat")), expected);
        // Quick questions are not worth the fork; the daemon starting itself again keeps its own.
        assert_eq!(read(crate::command::quick_std("cat")), own);
        assert_eq!(read(crate::command::daemon_std("cat")), own);
    }
}
