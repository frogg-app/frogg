//! The inotify limits: reading them, and raising them once the owner approved it.
//!
//! Everything run here is built in. A request only names the fix, and the values are whole
//! numbers this module computes, so no text from a client reaches the shell.

use std::time::Duration;

use serde_json::{json, Value};

pub const INOTIFY: &str = "inotify-limits";
pub const TARGET_WATCHES: u64 = 1_048_576;
pub const TARGET_INSTANCES: u64 = 1024;
const CONF: &str = "/etc/sysctl.d/60-frogg.conf";
/// Long enough to answer a system password dialog.
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub watches: u64,
    pub instances: u64,
}

impl Limits {
    pub fn read() -> Option<Self> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let get = |name: &str| -> Option<u64> {
            std::fs::read_to_string(format!("/proc/sys/fs/inotify/{name}"))
                .ok()?
                .trim()
                .parse()
                .ok()
        };
        Some(Self {
            watches: get("max_user_watches")?,
            instances: get("max_user_instances")?,
        })
    }

    /// The limits to set: the targets, and never less than now.
    pub fn raised(self) -> Self {
        Self {
            watches: self.watches.max(TARGET_WATCHES),
            instances: self.instances.max(TARGET_INSTANCES),
        }
    }

    pub fn low(self) -> bool {
        self != self.raised()
    }
}

/// Writes the file and loads only that file: `sysctl --system` would also reapply settings of
/// others that were changed since boot.
fn script(to: Limits) -> String {
    format!(
        "umask 022; printf '%s\\n' 'fs.inotify.max_user_watches={}' \
         'fs.inotify.max_user_instances={}' > {CONF} && sysctl -p {CONF}",
        to.watches, to.instances
    )
}

/// The same change for a terminal.
pub fn command(now: Limits) -> String {
    let to = now.raised();
    format!(
        "printf '%s\\n' 'fs.inotify.max_user_watches={}' 'fs.inotify.max_user_instances={}' \
         | sudo tee {CONF} && sudo sysctl -p {CONF}",
        to.watches, to.instances
    )
}

/// What the owner approves, line by line.
pub fn changes(now: Limits) -> Vec<String> {
    let to = now.raised();
    let line = |name: &str, from: u64, to: u64| {
        if from == to {
            format!("fs.inotify.{name} = {to} (unchanged)")
        } else {
            format!("fs.inotify.{name} = {to} (now {from})")
        }
    };
    vec![
        format!("Write {CONF}:"),
        line("max_user_watches", now.watches, to.watches),
        line("max_user_instances", now.instances, to.instances),
        format!("Load it now: sysctl -p {CONF}"),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Via {
    Direct,
    Sudo,
    /// The system's own password dialog, on the host's screen.
    Pkexec,
}

/// How this daemon may become root without ever handling a password.
fn privilege(root: bool, sudo: bool, graphical: bool, pkexec: bool) -> Option<Via> {
    if root {
        Some(Via::Direct)
    } else if sudo {
        Some(Via::Sudo)
    } else if graphical && pkexec {
        Some(Via::Pkexec)
    } else {
        None
    }
}

async fn run(program: &str, args: &[&str], limit: Duration) -> Result<(), String> {
    let mut command = crate::command::hidden(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(limit, command.output()).await {
        Err(_) => Err("It took too long and was stopped.".into()),
        Ok(Err(e)) => Err(format!("{program}: {e}")),
        Ok(Ok(out)) if out.status.success() => Ok(()),
        Ok(Ok(out)) => {
            let text = String::from_utf8_lossy(&out.stderr);
            let line = text.lines().rfind(|l| !l.trim().is_empty());
            Err(line.unwrap_or("The command failed.").trim().to_string())
        }
    }
}

fn is_root() -> bool {
    #[cfg(unix)]
    // SAFETY: geteuid has no preconditions.
    return unsafe { libc::geteuid() } == 0;
    #[cfg(not(unix))]
    false
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|dir| dir.join(program).is_file()))
}

fn graphical() -> bool {
    ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

/// `daemon.host.apply_fix`, without `requestId`. The caller's role was checked by then.
pub async fn apply(fix: &str) -> Value {
    let reply = |applied: bool, reason: Option<String>, command: Option<String>| json!({ "applied": applied, "reason": reason, "command": command, "error": null });
    if fix != INOTIFY {
        return json!({ "applied": false, "reason": null, "command": null,
                       "error": "This host does not know that fix." });
    }
    let Some(now) = Limits::read() else {
        return json!({ "applied": false, "reason": null, "command": null,
                       "error": "This host has no inotify limits." });
    };
    if !now.low() {
        return reply(true, None, None);
    }
    let sudo = !is_root()
        && run("sudo", &["-n", "true"], Duration::from_secs(10))
            .await
            .is_ok();
    let script = script(now.raised());
    let done = match privilege(is_root(), sudo, graphical(), on_path("pkexec")) {
        Some(Via::Direct) => run("/bin/sh", &["-c", &script], TIMEOUT).await,
        Some(Via::Sudo) => run("sudo", &["-n", "/bin/sh", "-c", &script], TIMEOUT).await,
        Some(Via::Pkexec) => run("pkexec", &["/bin/sh", "-c", &script], TIMEOUT).await,
        None => Err("Frogg has no administrator rights on this host.".into()),
    };
    let after = Limits::read();
    if after.is_some_and(|l| !l.low()) {
        tracing::info!(?now, ?after, "raised the inotify limits");
        return reply(true, None, None);
    }
    let reason = done
        .err()
        .unwrap_or_else(|| "The limits did not change.".into());
    tracing::warn!(%reason, "the inotify limits were not raised");
    reply(false, Some(reason), Some(command(now)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_raised_and_never_lowered() {
        let low = Limits {
            watches: 65_536,
            instances: 4096,
        };
        assert!(low.low());
        assert_eq!(
            low.raised(),
            Limits {
                watches: TARGET_WATCHES,
                instances: 4096
            }
        );
        let high = Limits {
            watches: TARGET_WATCHES * 2,
            instances: TARGET_INSTANCES,
        };
        assert!(!high.low());
        assert_eq!(high.raised(), high);
    }

    #[test]
    fn the_command_holds_the_raised_values() {
        let now = Limits {
            watches: 5_000_000,
            instances: 128,
        };
        for text in [script(now.raised()), command(now)] {
            assert!(text.contains("max_user_watches=5000000"), "{text}");
            assert!(text.contains("max_user_instances=1024"), "{text}");
            assert!(text.contains(CONF) && !text.contains("--system"), "{text}");
        }
        let shown = changes(now).join("\n");
        assert!(shown.contains("max_user_watches = 5000000 (unchanged)"));
        assert!(shown.contains("max_user_instances = 1024 (now 128)"));
    }

    #[test]
    fn privilege_path() {
        assert_eq!(privilege(true, false, false, false), Some(Via::Direct));
        assert_eq!(privilege(false, true, true, true), Some(Via::Sudo));
        assert_eq!(privilege(false, false, true, true), Some(Via::Pkexec));
        // A dialog nobody can see is no way.
        assert_eq!(privilege(false, false, false, true), None);
        assert_eq!(privilege(false, false, true, false), None);
    }

    #[tokio::test]
    async fn unknown_fixes_run_nothing() {
        let out = apply("inotify-limits; reboot").await;
        assert_eq!(out["applied"], false);
        assert!(out["error"].is_string());
    }
}
