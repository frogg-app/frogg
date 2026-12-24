//! Linux session autogrouping. With it on, the kernel shares the CPU between sessions first, and
//! a process's nice value only counts among those of its own session. Claude Code, for
//! one, runs each command in a session of its own, so those would compete with the daemon and
//! the user's programs as equals however nice they are. A session has a nice value too, in
//! `/proc/<pid>/autogroup`; it starts at 0 and is not inherited, so this looks for new sessions
//! below the agents while there are any. A command that ends before it is seen was short.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use crate::agents::procs::start_time;
use crate::resources::NICE;

const EVERY: Duration = Duration::from_secs(3);
/// The kernel lets a user change one session per 100 ms.
const RETRY: Duration = Duration::from_millis(120);

/// Processes started low, with their start time.
static ROOTS: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

fn enabled() -> bool {
    std::fs::read_to_string("/proc/sys/kernel/sched_autogroup_enabled")
        .is_ok_and(|v| v.trim() == "1")
}

/// Keeps the sessions below `pid` low until it ends.
pub fn watch(pid: u32) {
    if !enabled() {
        return;
    }
    let Some(start) = start_time(pid) else { return };
    let mut roots = ROOTS.lock().unwrap_or_else(|e| e.into_inner());
    roots.push((pid, start));
    if roots.len() > 1 {
        return; // A thread is at it.
    }
    let started = std::thread::Builder::new()
        .name("frogg-autogroup".into())
        .spawn(run);
    if started.is_err() {
        roots.clear();
    }
}

fn run() {
    let mut done = HashSet::new();
    loop {
        std::thread::sleep(EVERY);
        let pids: HashSet<u32> = {
            let mut roots = ROOTS.lock().unwrap_or_else(|e| e.into_inner());
            roots.retain(|(pid, start)| start_time(*pid).as_ref() == Some(start));
            if roots.is_empty() {
                return;
            }
            roots.iter().map(|(pid, _)| *pid).collect()
        };
        sweep(&pids, &mut done);
    }
}

#[derive(Debug, Clone, Copy)]
struct Process {
    parent: u32,
    session: u32,
}

fn parse(stat: &str) -> Option<Process> {
    // The command name in field 2 may hold spaces and parens.
    let mut rest = stat.get(stat.rfind(')')? + 1..)?.split_whitespace().skip(1);
    let parent = rest.next()?.parse().ok()?;
    let session = rest.nth(1)?.parse().ok()?;
    Some(Process { parent, session })
}

fn processes() -> HashMap<u32, Process> {
    let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    entries
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(e.path().join("stat")).ok()?;
            Some((pid, parse(&stat)?))
        })
        .collect()
}

fn is_below(all: &HashMap<u32, Process>, mut pid: u32, roots: &HashSet<u32>) -> bool {
    // Bounded, as the parents were not all read at the same moment.
    for _ in 0..256 {
        if roots.contains(&pid) {
            return true;
        }
        match all.get(&pid) {
            Some(process) => pid = process.parent,
            None => return false,
        }
    }
    false
}

/// Lowers every session below `roots` that is not in `done` yet. Never the daemon's own.
fn sweep(roots: &HashSet<u32>, done: &mut HashSet<u32>) {
    let all = processes();
    let live: HashSet<u32> = all.values().map(|p| p.session).collect();
    done.retain(|session| live.contains(session));
    let Some(own) = all.get(&std::process::id()).map(|p| p.session) else {
        return;
    };
    for (pid, process) in &all {
        let session = process.session;
        if session == 0 || session == own || done.contains(&session) || !is_below(&all, *pid, roots)
        {
            continue;
        }
        if lower(*pid) {
            done.insert(session);
        }
    }
}

fn nice_of(text: &str) -> Option<i32> {
    text.trim().rsplit(' ').next()?.parse().ok()
}

fn lower(pid: u32) -> bool {
    let file = format!("/proc/{pid}/autogroup");
    let Some(now) = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| nice_of(&text))
    else {
        return false;
    };
    if now >= NICE {
        return true;
    }
    let write = || std::fs::write(&file, NICE.to_string());
    match write() {
        Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => {
            std::thread::sleep(RETRY);
            write().is_ok()
        }
        result => result.is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stat_line_reads_whatever_the_program_is_called() {
        let p = parse("42 (a) b (c) S 7 42 40 0 -1").unwrap();
        assert_eq!((p.parent, p.session), (7, 40));
        assert_eq!(nice_of("/autogroup-96 nice 10\n"), Some(10));
    }

    #[test]
    fn a_session_an_agent_starts_is_lowered_and_the_daemons_is_not() {
        use std::os::unix::process::CommandExt;
        if !enabled() || std::fs::read_to_string("/proc/self/autogroup").is_err() {
            return;
        }
        let own = std::fs::read_to_string("/proc/self/autogroup").unwrap();
        let mut command = std::process::Command::new("sleep");
        // SAFETY: setsid is async-signal-safe.
        unsafe {
            command.arg("30").pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        let mut done = HashSet::new();
        for _ in 0..20 {
            sweep(&HashSet::from([child.id()]), &mut done);
            if !done.is_empty() {
                break;
            }
            std::thread::sleep(RETRY);
        }
        let text = std::fs::read_to_string(format!("/proc/{}/autogroup", child.id())).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(nice_of(&text), Some(NICE), "{text}");
        let after = std::fs::read_to_string("/proc/self/autogroup").unwrap();
        assert_eq!(after, own);
    }
}
