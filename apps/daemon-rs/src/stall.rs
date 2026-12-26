//! Says in the log what the daemon was doing when its runtime stopped running tasks. After 30
//! seconds of that systemd kills the daemon (`sdnotify.rs`), and without this nothing tells why.
//!
//! A task counts beats; a plain thread, which a stuck runtime cannot hold up, watches them.

use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BEAT: Duration = Duration::from_secs(1);
/// Reports of one stall, by how long no beat came. The last is well before systemd's limit.
const REPORT_AT: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(12)];

#[derive(Debug, PartialEq)]
enum Seen {
    Nothing,
    /// No beat for this long.
    Stalled(Duration),
    /// Beats again, after this long.
    Recovered(Duration),
}

struct Watch {
    beats: u64,
    since: Instant,
    reported: usize,
}

impl Watch {
    fn new(now: Instant) -> Self {
        Self {
            beats: 0,
            since: now,
            reported: 0,
        }
    }

    fn look(&mut self, beats: u64, now: Instant) -> Seen {
        let quiet = now.duration_since(self.since);
        if beats != self.beats {
            let was_reported = self.reported > 0;
            *self = Self {
                beats,
                since: now,
                reported: 0,
            };
            return if was_reported {
                Seen::Recovered(quiet)
            } else {
                Seen::Nothing
            };
        }
        let due = REPORT_AT.iter().filter(|at| quiet >= **at).count();
        if due > self.reported {
            self.reported = due;
            return Seen::Stalled(quiet);
        }
        Seen::Nothing
    }
}

/// Watches the runtime this is called on for as long as the daemon runs.
pub fn spawn() {
    let beats = Arc::new(AtomicU64::new(0));
    let beating = Arc::clone(&beats);
    let runtime = tokio::spawn(async move {
        loop {
            beating.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(BEAT).await;
        }
    });
    let watch = move || {
        let mut watch = Watch::new(Instant::now());
        // The task ends only with the runtime: the daemon is stopping.
        while !runtime.is_finished() {
            let asleep = Instant::now();
            std::thread::sleep(BEAT);
            let now = Instant::now();
            // This thread was held up too: the host is short of CPU or memory.
            let late = now.duration_since(asleep).saturating_sub(BEAT);
            match watch.look(beats.load(Ordering::Relaxed), now) {
                Seen::Nothing => {}
                Seen::Recovered(quiet) => {
                    tracing::warn!(stalled_ms = ms(quiet), "the runtime runs again");
                }
                Seen::Stalled(quiet) => {
                    let doing = snapshot();
                    // First past the log, whose lock the stuck thread may hold.
                    let _ = writeln!(
                        std::io::stderr(),
                        "the runtime has not run for {} ms (watcher late by {} ms): {doing}",
                        ms(quiet),
                        ms(late)
                    );
                    tracing::error!(
                        stalled_ms = ms(quiet),
                        watcher_late_ms = ms(late),
                        doing,
                        "the runtime has stopped running tasks"
                    );
                }
            }
        }
    };
    if let Err(error) = std::thread::Builder::new()
        .name("stall-watch".into())
        .spawn(watch)
    {
        tracing::warn!(%error, "cannot watch for stalls");
    }
}

fn ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Memory, pressure, what each thread waits for in the kernel, and children that were forked but
/// do not run their own program yet (the daemon's threads wait for those).
#[cfg(target_os = "linux")]
fn snapshot() -> String {
    use std::collections::BTreeMap;
    use std::fs::read_to_string;

    let line = |path: &str, key: &str| {
        read_to_string(path).ok().and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix(key).map(|v| v.trim().to_owned()))
        })
    };
    let mut out = Vec::new();
    if let Some(rss) = line("/proc/self/status", "VmRSS:") {
        out.push(format!("memory {rss}"));
    }
    for what in ["cpu", "memory", "io"] {
        if let Some(p) = line(&format!("/proc/pressure/{what}"), "some") {
            let avg = p.split_whitespace().next().unwrap_or_default().to_owned();
            out.push(format!("{what} pressure {avg}"));
        }
    }

    // `pid (comm) state ppid ...`; the name may hold spaces and brackets.
    let stat = |dir: &std::path::Path| {
        let text = read_to_string(dir.join("stat")).ok()?;
        let (head, rest) = text.rsplit_once(") ")?;
        let name = head.split_once('(')?.1.to_owned();
        let mut rest = rest.split(' ');
        let state = rest.next()?.to_owned();
        Some((name, state, rest.next()?.parse::<u32>().ok()?))
    };
    let mut threads: BTreeMap<String, usize> = BTreeMap::new();
    for task in std::fs::read_dir("/proc/self/task")
        .into_iter()
        .flatten()
        .flatten()
    {
        let Some((name, state, _)) = stat(&task.path()) else {
            continue;
        };
        let wait = read_to_string(task.path().join("wchan")).unwrap_or_default();
        let wait = if wait.is_empty() || wait == "0" {
            "-"
        } else {
            &wait
        };
        *threads.entry(format!("{name} {state} {wait}")).or_default() += 1;
    }
    let threads: Vec<_> = threads.iter().map(|(t, n)| format!("{n}x {t}")).collect();
    out.push(format!("threads [{}]", threads.join(", ")));

    let own = std::fs::read_link("/proc/self/exe").ok();
    let forks: Vec<_> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
        })
        .filter_map(|e| {
            let (name, state, parent) = stat(&e.path())?;
            let same = own.is_some() && std::fs::read_link(e.path().join("exe")).ok() == own;
            (parent == std::process::id() && same)
                .then(|| format!("{} {name} {state}", e.file_name().to_string_lossy()))
        })
        .collect();
    out.push(format!("unstarted children [{}]", forks.join(", ")));
    out.join("; ")
}

#[cfg(not(target_os = "linux"))]
fn snapshot() -> String {
    "no details on this system".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stall_is_reported_twice_and_then_its_end() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut w = Watch::new(start);
        assert_eq!(w.look(1, at(1)), Seen::Nothing);
        assert_eq!(w.look(1, at(5)), Seen::Nothing);
        assert_eq!(w.look(1, at(6)), Seen::Stalled(Duration::from_secs(5)));
        assert_eq!(w.look(1, at(7)), Seen::Nothing);
        assert_eq!(w.look(1, at(13)), Seen::Stalled(Duration::from_secs(12)));
        assert_eq!(w.look(1, at(20)), Seen::Nothing);
        assert_eq!(w.look(2, at(21)), Seen::Recovered(Duration::from_secs(20)));
        assert_eq!(w.look(3, at(22)), Seen::Nothing);
        // Held up so long that both are due: one report.
        assert_eq!(w.look(3, at(50)), Seen::Stalled(Duration::from_secs(28)));
        assert_eq!(w.look(3, at(51)), Seen::Nothing);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_snapshot_names_waiting_threads() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let waiting = std::thread::Builder::new()
            .name("held up".into())
            .spawn(move || rx.recv())
            .unwrap();
        // The name is set by the thread itself.
        std::thread::sleep(Duration::from_millis(100));
        let text = snapshot();
        drop(tx);
        let _ = waiting.join().unwrap();
        assert!(text.contains("memory "), "{text}");
        assert!(text.contains("1x held up S"), "{text}");
        assert!(text.contains("unstarted children ["), "{text}");
    }
}
