//! What a Linux PC is doing. There is no one way to ask it: input and fullscreen come from the desktop,
//! where it says so. What can't be known counts as someone using the PC.
use super::Snapshot;
use std::{
    fs,
    process::{Command, Stdio},
    sync::{Mutex, Once},
    time::{Duration, Instant},
};

/// Asking the desktop starts a program, so a thread does it now and then.
const EVERY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
struct Desktop {
    at: Instant,
    idle: Duration,
    game: bool,
}
static DESKTOP: Mutex<Option<Desktop>> = Mutex::new(None);

#[derive(Default)]
pub struct Monitor {
    last: Option<(u64, u64, Option<u64>)>,
}

impl Monitor {
    pub fn read(&mut self, _bare: bool) -> Snapshot {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            std::thread::spawn(|| loop {
                let (idle, game) = (idle(), game());
                *DESKTOP.lock().unwrap() = Some(Desktop {
                    at: Instant::now(),
                    idle,
                    game,
                });
                std::thread::sleep(EVERY);
            });
        });
        let mut s = Snapshot {
            battery: battery(),
            ..Snapshot::default()
        };
        if let Some(d) = *DESKTOP.lock().unwrap() {
            // Someone who came back is noticed at the next look.
            if !d.idle.is_zero() {
                s.idle = d.idle + d.at.elapsed();
            }
            s.fullscreen = d.game;
        }
        if let Some((all, free)) = fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|t| times(&t))
        {
            let now = (all, free, crate::sandbox::cpu_time());
            if let Some(last) = self.last {
                let all = now.0.saturating_sub(last.0).max(1) as f64;
                s.cpu = (100.0 - 100.0 * now.1.saturating_sub(last.1) as f64 / all).max(0.0);
                if let (Some(a), Some(b)) = (last.2, now.2) {
                    // Those times are in ticks, this one is in microseconds.
                    let tick = 1e6 / unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
                    s.sandbox_cpu = Some(100.0 * b.saturating_sub(a) as f64 / tick / all);
                }
            }
            self.last = Some(now);
        }
        s
    }
}

/// All time and idle time of all processors, in ticks.
fn times(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().next()?.strip_prefix("cpu ")?;
    let t: Vec<u64> = line
        .split_whitespace()
        .map_while(|n| n.parse().ok())
        .collect();
    // The two after these eight are already part of the first two.
    (t.len() >= 8).then(|| (t[..8].iter().sum(), t[3] + t[4]))
}

fn battery() -> bool {
    let read = |p: std::path::PathBuf| fs::read_to_string(p).unwrap_or_default();
    fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let p = e.path();
            // A mouse's battery has the scope "Device".
            read(p.join("type")).trim() == "Battery"
                && read(p.join("scope")).trim() != "Device"
                && read(p.join("status")).trim() == "Discharging"
        })
}

fn ask(program: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Since the last input. Zero when someone may be there.
fn idle() -> Duration {
    let mutter = "org.gnome.Mutter.IdleMonitor";
    let said = ask(
        "busctl",
        &[
            "--user",
            "--auto-start=no",
            "--timeout=2",
            "call",
            mutter,
            "/org/gnome/Mutter/IdleMonitor/Core",
            mutter,
            "GetIdletime",
        ],
    );
    if let Some(ms) = said.and_then(|s| s.strip_prefix("t ")?.parse().ok()) {
        return Duration::from_millis(ms);
    }
    let Some(list) = ask("loginctl", &["list-sessions", "--no-legend"]) else {
        return Duration::ZERO;
    };
    let mut least = uptime();
    for id in list.lines().filter_map(|l| l.split_whitespace().next()) {
        let names = [
            "Class",
            "Type",
            "Remote",
            "State",
            "IdleHint",
            "IdleSinceHintMonotonic",
        ];
        let mut args = vec!["show-session", id];
        let names = names.map(|n| format!("--property={n}"));
        args.extend(names.iter().map(String::as_str));
        least = least.min(ask("loginctl", &args).map_or(Duration::ZERO, |s| session(&s, uptime())));
    }
    least
}

/// How long one session has had no input, by what logind says of it.
fn session(shown: &str, now: Duration) -> Duration {
    let get = |name: &str| {
        shown
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_default()
    };
    // The worker's own, a login screen, or a terminal: nobody at the desktop.
    if get("Class") != "user"
        || !["x11", "wayland", "mir"].contains(&get("Type"))
        || get("State") == "closing"
    {
        return now;
    }
    if get("IdleHint") != "yes" {
        return Duration::ZERO;
    }
    let since = get("IdleSinceHintMonotonic")
        .parse()
        .map_or(now, Duration::from_micros);
    now.saturating_sub(since)
}

fn uptime() -> Duration {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    Duration::from_secs(t.tv_sec as u64)
}

/// Whether a game told Feral's GameMode that it runs. Steam and Lutris can do that for every game.
fn game() -> bool {
    let name = "com.feralinteractive.GameMode";
    ask(
        "busctl",
        &[
            "--user",
            "--auto-start=no",
            "--timeout=2",
            "get-property",
            name,
            "/com/feralinteractive/GameMode",
            name,
            "ClientCount",
        ],
    )
    .is_some_and(|s| s.strip_prefix("i ").is_some_and(|n| n != "0"))
}

/// Free and all, in MB.
pub fn memory() -> Option<(u32, u32)> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let get = |name: &str| {
        let line = text.lines().find_map(|l| l.strip_prefix(name))?;
        let kb: u64 = line.split_whitespace().next()?.parse().ok()?;
        u32::try_from(kb >> 10).ok()
    };
    Some((get("MemAvailable:")?, get("MemTotal:")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processor_times_leave_out_what_is_counted_twice() {
        let all = times("cpu  10 1 5 80 4 0 0 0 7 7\ncpu0 1 1 1 1 1 1 1 1\n");
        assert_eq!(all, Some((100, 84)));
        assert_eq!(times("nope"), None);
    }

    #[test]
    fn only_a_desktop_someone_uses_counts_as_in_use() {
        let now = Duration::from_secs(1000);
        let of = |class: &str, kind: &str, idle: &str| {
            let s = format!("Class={class}\nType={kind}\nState=active\nIdleHint={idle}\nIdleSinceHintMonotonic=400000000");
            session(&s, now)
        };
        assert_eq!(of("user", "wayland", "no"), Duration::ZERO);
        assert_eq!(of("user", "x11", "yes"), Duration::from_secs(600));
        assert_eq!(of("greeter", "wayland", "no"), now);
        assert_eq!(of("user", "tty", "no"), now);
    }

    #[test]
    fn reads_this_pc() {
        let (free, all) = memory().unwrap();
        assert!(free > 0 && free < all);
        let mut m = Monitor::default();
        m.read(false);
        std::thread::sleep(Duration::from_millis(300));
        assert!((0.0..=100.0).contains(&m.read(false).cpu));
    }
}
