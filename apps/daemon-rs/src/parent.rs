//! The small process above a daemon that was started by hand. It starts the daemon again after
//! a crash or an out-of-memory kill, which the Node supervisor did in 1.7 and a daemon with no
//! worker has nobody for. A service manager does this itself, so there is none under one.
//!
//! The PID lock names the parent (`pidlock::PidLock::acquire`), as it named the Node supervisor:
//! what stops, force-stops or updates "the daemon" acts on this process. It passes signals on,
//! and a daemon whose parent is gone stops ([`orphaned`]), so nothing brings back a daemon
//! somebody stopped.
//!
//! Unix only: a daemon on Windows restarts by starting a successor and leaving.

#[cfg(unix)]
use std::time::Duration;

/// The parent's pid, set for the daemon it starts. A restart in place keeps it.
const MARKER: &str = "FROGG_RS_PARENT_PID";
/// `<PREFIX>_RS_PARENT=0` runs the daemon without one.
const SWITCH: &str = "RS_PARENT";

/// A daemon that fails sooner than this on its first start never worked: whoever started it
/// hears so, and it is not tried again.
#[cfg(unix)]
const SETTLED: Duration = Duration::from_secs(10);
/// A daemon that ran this long starts over at the shortest delay (`BACKOFF_RESET_AFTER`).
#[cfg(unix)]
const BACKOFF_RESET_AFTER: Duration = Duration::from_secs(60);

/// The pid of the parent this daemon runs under. A marker inherited by some other program down
/// the line does not count.
pub fn pid() -> Option<u32> {
    let marked = std::env::var(MARKER).ok()?.parse::<u32>().ok()?;
    #[cfg(unix)]
    {
        (std::os::unix::process::parent_id() == marked).then_some(marked)
    }
    #[cfg(not(unix))]
    {
        let _ = marked;
        None
    }
}

/// The pid other programs know this daemon by.
pub fn daemon_pid() -> u32 {
    static PID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *PID.get_or_init(|| pid().unwrap_or_else(std::process::id))
}

/// Resolves when the parent this daemon started under is gone; never without one.
pub async fn orphaned() {
    // Whether it had one at the start: the parent may have gone since, before this first ran.
    if daemon_pid() == std::process::id() {
        return std::future::pending().await;
    }
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        tick.tick().await;
        if pid().is_none() {
            return;
        }
    }
}

/// Whether something else already starts this daemon again: systemd (our units are
/// `Type=notify`), launchd, or a container whose first process this is.
fn has_manager(env: impl Fn(&str) -> Option<String>, pid: u32) -> bool {
    env("NOTIFY_SOCKET").is_some_and(|v| !v.is_empty())
        || env("XPC_SERVICE_NAME").as_deref() == Some(crate::branding::LAUNCHD_LABEL)
        || pid == 1
}

fn switched_off(value: Option<String>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        )
    })
}

/// Whether this process should be the parent rather than the daemon. Call it after
/// `startup_env::prepare` and before anything takes `NOTIFY_SOCKET` out of the environment.
pub fn wanted() -> bool {
    // `daemon_pid` remembers the parent from here on.
    if !cfg!(unix) || daemon_pid() != std::process::id() {
        return false;
    }
    let Ok(cli) = crate::cli::Cli::parse(std::env::args().skip(1)) else {
        // The daemon itself says what is wrong with its arguments.
        return false;
    };
    let Some(spec) = cli.supervise else {
        return false;
    };
    let home = crate::daemon_config::resolve_home();
    crate::standalone::resolve_no_worker(
        spec.no_worker,
        crate::branding::env_value("RS_NO_WORKER"),
        crate::branding::env_value("RS_LEGACY_WORKER"),
        crate::standalone::legacy_worker_configured(home.as_deref()),
        crate::standalone::NO_WORKER_DEFAULT,
    ) && !switched_off(crate::branding::env_value(SWITCH))
        && !has_manager(|k| std::env::var(k).ok(), std::process::id())
}

/// What to do after the daemon left.
#[cfg(unix)]
#[derive(Debug, PartialEq)]
enum Next {
    /// Leave with this exit code.
    Leave(i32),
    /// Start it again after this delay.
    Again(Duration),
}

/// Decides after each run of the daemon.
#[cfg(unix)]
#[derive(Default)]
struct Restarts {
    settled: bool,
    crashes: u32,
}

#[cfg(unix)]
impl Restarts {
    /// `code` is None when a signal ended the daemon.
    fn after(&mut self, code: Option<i32>, signal: Option<i32>, ran: Duration) -> Next {
        // It leaves with 0 when it was asked to, and handles the signals that ask; one of those
        // ends it only before it listens for them.
        let asked = matches!(signal, Some(libc::SIGTERM | libc::SIGINT | libc::SIGHUP));
        self.settled |= ran >= SETTLED;
        if code == Some(0) || asked || !self.settled {
            return Next::Leave(code.unwrap_or(128 + signal.unwrap_or(0)));
        }
        if ran >= BACKOFF_RESET_AFTER {
            self.crashes = 0;
        }
        self.crashes += 1;
        Next::Again(crate::supervisor::crash_delay(self.crashes))
    }
}

/// Runs the daemon under this process until it is asked to stop; the exit code.
#[cfg(unix)]
pub fn run() -> anyhow::Result<i32> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(watch())
}

#[cfg(not(unix))]
pub fn run() -> anyhow::Result<i32> {
    anyhow::bail!("the daemon has no parent process here")
}

#[cfg(unix)]
async fn watch() -> anyhow::Result<i32> {
    use std::os::unix::process::ExitStatusExt;
    use tokio::signal::unix::{signal, SignalKind};

    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let mut hup = signal(SignalKind::hangup())?;
    // An update replaces the files, not the path.
    let exe = std::env::current_exe()?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut restarts = Restarts::default();
    loop {
        let mut command = crate::command::daemon_std(&exe);
        command
            .args(&args)
            .env(MARKER, std::process::id().to_string());
        let started = std::time::Instant::now();
        let mut child = tokio::process::Command::from(command).spawn()?;
        let mut stopping = false;
        let status = loop {
            let sent = tokio::select! {
                status = child.wait() => break status?,
                _ = term.recv() => libc::SIGTERM,
                _ = int.recv() => libc::SIGINT,
                _ = hup.recv() => libc::SIGHUP,
            };
            stopping = true;
            if let Some(pid) = child.id() {
                // SAFETY: a plain signal to our own child, which has not been waited for.
                unsafe { libc::kill(pid as libc::pid_t, sent) };
            }
        };
        let next = restarts.after(status.code(), status.signal(), started.elapsed());
        let delay = match next {
            Next::Again(delay) if !stopping => delay,
            Next::Again(_) => {
                release();
                return Ok(status.code().unwrap_or(1));
            }
            Next::Leave(code) => {
                release();
                // Stopped before it listened for signals: still a stop that worked.
                let stopped = stopping && status.signal().is_some();
                return Ok(if stopped { 0 } else { code });
            }
        };
        report(&status, delay);
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = term.recv() => { release(); return Ok(0) }
            _ = int.recv() => { release(); return Ok(0) }
            _ = hup.recv() => { release(); return Ok(0) }
        }
    }
}

/// Removes the PID lock a crashed daemon left. One held by another daemon stays.
#[cfg(unix)]
fn release() {
    if let Some(home) = crate::daemon_config::resolve_home() {
        crate::pidlock::release_stale(&home, std::process::id());
    }
}

/// The daemon cannot log its own crash. Nothing else writes to the log until it is back.
#[cfg(unix)]
fn report(status: &std::process::ExitStatus, delay: Duration) {
    eprintln!(
        "the daemon stopped unexpectedly ({status}); starting it again in {}s",
        delay.as_secs()
    );
    if let Some(home) = crate::daemon_config::resolve_home() {
        crate::open_log(&home).lifecycle(
            "Daemon stopped unexpectedly; starting it again",
            serde_json::json!({ "status": status.to_string(), "delayMs": delay.as_millis() as u64 }),
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(300);
    const SHORT: Duration = Duration::from_secs(1);

    #[test]
    fn a_crash_starts_it_again_and_a_stop_does_not() {
        let mut r = Restarts::default();
        assert_eq!(r.after(Some(0), None, LONG), Next::Leave(0));
        assert_eq!(r.after(None, Some(libc::SIGTERM), LONG), Next::Leave(143));
        for signal in [libc::SIGKILL, libc::SIGABRT, libc::SIGSEGV] {
            let mut r = Restarts::default();
            assert!(matches!(r.after(None, Some(signal), LONG), Next::Again(_)));
        }
        // A panic on the main thread.
        assert!(matches!(r.after(Some(101), None, LONG), Next::Again(_)));
    }

    #[test]
    fn a_daemon_that_never_worked_is_not_tried_again() {
        let mut r = Restarts::default();
        assert_eq!(r.after(Some(1), None, SHORT), Next::Leave(1));
        assert_eq!(
            r.after(None, Some(libc::SIGKILL), SHORT),
            Next::Leave(128 + libc::SIGKILL)
        );
    }

    #[test]
    fn repeated_crashes_wait_longer_until_it_runs_well_again() {
        let mut r = Restarts::default();
        let mut wait = |ran| match r.after(None, Some(libc::SIGKILL), ran) {
            Next::Again(delay) => delay.as_secs(),
            next => panic!("{next:?}"),
        };
        assert_eq!(wait(LONG), 1);
        assert_eq!([wait(SHORT), wait(SHORT), wait(SHORT)], [2, 4, 8]);
        for _ in 0..5 {
            wait(SHORT);
        }
        assert_eq!(wait(SHORT), 30);
        assert_eq!(wait(LONG), 1);
    }

    #[test]
    fn a_service_manager_or_container_needs_no_parent() {
        let env = |key: &'static str, value: &'static str| {
            move |k: &str| (k == key).then(|| value.to_string())
        };
        assert!(has_manager(env("NOTIFY_SOCKET", "/run/x"), 50));
        assert!(has_manager(
            env("XPC_SERVICE_NAME", crate::branding::LAUNCHD_LABEL),
            50
        ));
        assert!(has_manager(|_| None, 1));
        assert!(!has_manager(|_| None, 50));
        // What launchd sets for a program started from a terminal.
        assert!(!has_manager(env("XPC_SERVICE_NAME", "0"), 50));
        // Set for every program below a systemd session, a terminal's too.
        assert!(!has_manager(env("INVOCATION_ID", "abc"), 50));
    }

    #[test]
    fn an_inherited_marker_does_not_count() {
        // No test process is started by a daemon's parent.
        assert_eq!(pid(), None);
        assert_eq!(daemon_pid(), std::process::id());
        assert!(switched_off(Some("off".into())));
        assert!(!switched_off(None));
    }
}
