//! systemd `sd_notify` over `NOTIFY_SOCKET`, with no libsystemd dependency.
//!
//! The unit is `Type=notify` with `WatchdogSec`: the daemon sends `READY=1` once its listener
//! is bound and then `WATCHDOG=1` every half watchdog period from a tokio task, so a wedged
//! runtime stops pinging and systemd restarts the service. Without `NOTIFY_SOCKET` (launchd,
//! Windows, a terminal) every call is a no-op.

use std::ffi::OsString;
use std::sync::OnceLock;
use std::time::Duration;

const KEYS: [&str; 3] = ["NOTIFY_SOCKET", "WATCHDOG_USEC", "WATCHDOG_PID"];

/// What [`Notifier::from_env`] took out of the environment, for [`restore_to`].
static TAKEN: OnceLock<Vec<(&'static str, OsString)>> = OnceLock::new();

/// Gives `command` the variables `from_env` cleared. Only for re-executing the daemon in its
/// own pid: the new image must keep pinging, or systemd's watchdog kills it.
#[cfg(unix)]
pub fn restore_to(command: &mut std::process::Command) {
    if let Some(taken) = TAKEN.get() {
        command.envs(taken.iter().map(|(k, v)| (k, v)));
    }
}

pub struct Notifier {
    #[cfg(unix)]
    socket: Option<std::os::unix::net::SocketAddr>,
    watchdog: Option<Duration>,
}

impl Notifier {
    /// Reads and clears `NOTIFY_SOCKET`/`WATCHDOG_*` so the worker and agents never inherit
    /// them: with `NotifyAccess=all` any process in the unit could otherwise speak for us.
    /// Call before spawning anything.
    pub fn from_env() -> Self {
        let path = std::env::var_os("NOTIFY_SOCKET");
        let watchdog = std::env::var("WATCHDOG_USEC")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|usec| *usec > 0)
            .map(Duration::from_micros);
        let taken: Vec<_> = KEYS
            .iter()
            .filter_map(|key| Some((*key, std::env::var_os(key)?)))
            .collect();
        if path.is_some() {
            let _ = TAKEN.set(taken);
        }
        for key in KEYS {
            std::env::remove_var(key);
        }
        #[cfg(unix)]
        {
            let socket = path.and_then(|p| socket_addr(&p));
            let watchdog = if socket.is_some() { watchdog } else { None };
            Self { socket, watchdog }
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            let _ = watchdog;
            Self { watchdog: None }
        }
    }

    pub fn enabled(&self) -> bool {
        #[cfg(unix)]
        return self.socket.is_some();
        #[cfg(not(unix))]
        false
    }

    /// Best effort: a failed notify is logged, never fatal.
    pub fn notify(&self, state: &str) {
        #[cfg(unix)]
        if let Some(addr) = self.socket.as_ref() {
            let sent = std::os::unix::net::UnixDatagram::unbound()
                .and_then(|sock| sock.send_to_addr(state.as_bytes(), addr));
            if let Err(error) = sent {
                tracing::warn!(%error, state, "sd_notify failed");
            }
        }
        #[cfg(not(unix))]
        let _ = state;
    }

    /// Never `MAINPID`: under the CLI systemd is not this process's parent, and it does not wait
    /// for such a main process. A stop would SIGKILL the daemon before it marked the turns in
    /// flight for the next one. The CLI stays the main process and passes the stop on.
    const READY: &'static str = "READY=1";

    /// `READY=1` now, then `WATCHDOG=1` every half period from the runtime for as long as it
    /// keeps scheduling tasks.
    pub fn ready_and_watch(self) {
        if !self.enabled() {
            return;
        }
        self.notify(Self::READY);
        let Some(period) = self.watchdog else { return };
        let interval = (period / 2).max(Duration::from_millis(500));
        tracing::info!(
            interval_ms = interval.as_millis() as u64,
            "systemd watchdog enabled"
        );
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                self.notify("WATCHDOG=1");
            }
        });
    }
}

#[cfg(unix)]
fn socket_addr(path: &std::ffi::OsStr) -> Option<std::os::unix::net::SocketAddr> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_bytes();
    match bytes.first()? {
        b'/' => std::os::unix::net::SocketAddr::from_pathname(path).ok(),
        #[cfg(any(target_os = "linux", target_os = "android"))]
        b'@' => {
            use std::os::linux::net::SocketAddrExt;
            std::os::unix::net::SocketAddr::from_abstract_name(&bytes[1..]).ok()
        }
        _ => None,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixDatagram;

    #[test]
    fn sends_state_to_a_pathname_socket() {
        let dir = std::env::temp_dir().join(format!("sdnotify-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notify.sock");
        let server = UnixDatagram::bind(&path).unwrap();
        let notifier = Notifier {
            socket: socket_addr(path.as_os_str()),
            watchdog: None,
        };
        assert!(notifier.enabled());
        notifier.notify("WATCHDOG=1");
        let mut buf = [0u8; 64];
        let n = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"WATCHDOG=1");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn ready_does_not_claim_the_units_main_process() {
        let dir = std::env::temp_dir().join(format!("sdnotify-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notify.sock");
        let server = UnixDatagram::bind(&path).unwrap();
        Notifier {
            socket: socket_addr(path.as_os_str()),
            watchdog: None,
        }
        .ready_and_watch();
        let mut buf = [0u8; 64];
        let n = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_reexec_keeps_the_variables_children_do_not_get() {
        let set = [
            ("NOTIFY_SOCKET", "/tmp/frogg-test-missing/notify.sock"),
            ("WATCHDOG_USEC", "30000000"),
            ("WATCHDOG_PID", "4242"),
        ];
        for (key, value) in set {
            std::env::set_var(key, value);
        }
        let first = Notifier::from_env();
        assert!(first.enabled());
        assert_eq!(first.watchdog, Some(Duration::from_secs(30)));

        let output = |command: &mut std::process::Command| {
            let out = command
                .args(["-c", "echo $NOTIFY_SOCKET,$WATCHDOG_USEC,$WATCHDOG_PID"])
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        // Ordinary children do not see them.
        assert_eq!(output(&mut std::process::Command::new("sh")), ",,");
        let mut reexec = crate::standalone::reexec_command("sh".as_ref(), &[]);
        assert_eq!(
            output(&mut reexec),
            "/tmp/frogg-test-missing/notify.sock,30000000,4242"
        );
    }

    #[test]
    fn rejects_relative_paths() {
        assert!(socket_addr(std::ffi::OsStr::new("relative.sock")).is_none());
        assert!(socket_addr(std::ffi::OsStr::new("")).is_none());
    }
}
