//! Opt-in scheduled self-update (`daemon-auto-updater.ts`): `daemon.autoUpdate`, or
//! `FROGG_AUTO_UPDATE=1`.
//!
//! Checks the release channel on the configured interval and, when a newer version
//! exists, starts the same run a client would ([`daemon_update::Service`]). While agents
//! run or in quiet hours the attempt waits instead of interrupting them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::daemon_update::{self, Service};
use crate::workspaces::archive_bundle::parse_iso_ms;
use crate::workspaces::worktrees::iso_millis;

const INITIAL_DELAY: Duration = Duration::from_secs(5 * 60);
const DEFER: Duration = Duration::from_secs(15 * 60);
const HOUR_MS: f64 = 3_600_000.0;
/// Longest wait between automatic attempts at the same unapplied version.
const MAX_BACKOFF_MS: f64 = 7.0 * 24.0 * HOUR_MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Disabled,
    NotUpdatable,
    QuietHours,
    UpToDate,
    Busy,
    AlreadyRunning,
    Started,
    BackedOff,
    CheckFailed,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::NotUpdatable => "not_updatable",
            Self::QuietHours => "quiet_hours",
            Self::UpToDate => "up_to_date",
            Self::Busy => "busy",
            Self::AlreadyRunning => "already_running",
            Self::Started => "started",
            Self::BackedOff => "backed_off",
            Self::CheckFailed => "check_failed",
        }
    }
}

/// Automatic attempts at one version. Persisted, because a failed attempt restarts the
/// daemon (and rolls back), so a counter in memory would reset.
#[derive(Debug, Clone, PartialEq)]
struct Attempts {
    version: String,
    attempts: u32,
    last_at: String,
}

fn read_attempts(file: &Path) -> Option<Attempts> {
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let attempts = raw["attempts"].as_f64().filter(|n| *n >= 1.0)?;
    Some(Attempts {
        version: raw["version"].as_str()?.into(),
        attempts: attempts as u32,
        last_at: raw["lastAttemptAt"].as_str()?.into(),
    })
}

fn write_attempts(file: &Path, state: Option<&Attempts>) {
    let result = match state {
        None => match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
        Some(s) => (|| {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = file.with_extension(format!("json.{}.tmp", std::process::id()));
            let body = json!({
                "version": s.version, "attempts": s.attempts, "lastAttemptAt": s.last_at,
            });
            std::fs::write(&tmp, format!("{body}\n"))?;
            std::fs::rename(&tmp, file)
        })(),
    };
    if let Err(error) = result {
        tracing::warn!(%error, "auto-update: could not persist attempt state");
    }
}

/// `autoUpdateBackoffMs`: one check interval after the first failure, doubling per
/// failure, capped.
fn backoff_ms(attempts: u32, interval_hours: f64) -> f64 {
    let base = interval_hours.max(1.0) * HOUR_MS;
    let exponent = attempts.saturating_sub(1).min(20);
    (base * 2f64.powi(exponent as i32)).min(base.max(MAX_BACKOFF_MS))
}

/// `isInQuietHours`: `[start, end)` in local hours, over midnight when start > end.
fn in_quiet_hours(hour: u32, quiet: &Value) -> bool {
    let (Some(start), Some(end)) = (quiet[0].as_f64(), quiet[1].as_f64()) else {
        return false;
    };
    let hour = f64::from(hour);
    if start < end {
        hour >= start && hour < end
    } else {
        start > end && (hour >= start || hour < end)
    }
}

fn interval_hours(config: &Value) -> f64 {
    config["checkIntervalHours"]
        .as_f64()
        .unwrap_or(24.0)
        .max(1.0)
}

fn next_delay(outcome: Outcome, config: &Value) -> Duration {
    match outcome {
        Outcome::Busy | Outcome::QuietHours => DEFER,
        _ => Duration::try_from_secs_f64(interval_hours(config) * 3600.0)
            .unwrap_or(Duration::from_secs(24 * 3600)),
    }
}

/// The hour of day on this host's clock.
#[cfg(unix)]
fn local_hour() -> u32 {
    // SAFETY: `localtime_r` only writes the zeroed `tm` it is given.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm.tm_hour as u32
    }
}

#[cfg(windows)]
fn local_hour() -> u32 {
    // SAFETY: `GetLocalTime` only writes the zeroed struct it is given.
    unsafe {
        let mut time = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut time);
        u32::from(time.wHour)
    }
}

type Read<T> = Box<dyn Fn() -> T + Send + Sync>;

pub struct AutoUpdater {
    service: Arc<Service>,
    attempts: PathBuf,
    /// `daemon.autoUpdate` as it is now.
    config: Read<Value>,
    agents_running: Read<bool>,
    now_ms: Read<i64>,
    local_hour: Read<u32>,
}

impl AutoUpdater {
    pub fn new(service: Arc<Service>, home: &Path, agents_running: Read<bool>) -> Self {
        let config_home = home.to_path_buf();
        Self {
            service,
            attempts: home.join("daemon-update").join("auto-update-attempts.json"),
            config: Box::new(move || {
                crate::daemon_config_store::get(&config_home)["autoUpdate"].take()
            }),
            agents_running,
            now_ms: Box::new(daemon_update::now_ms),
            local_hour: Box::new(local_hour),
        }
    }

    pub fn spawn(self) {
        tokio::spawn(self.run(INITIAL_DELAY));
    }

    async fn run(self, first: Duration) {
        let mut delay = first;
        loop {
            tokio::time::sleep(delay).await;
            let outcome = self.tick().await;
            let config = (self.config)();
            delay = next_delay(outcome, &config);
            // Every check leaves a line, so an old version can be told from a dead scheduler.
            tracing::info!(
                outcome = outcome.name(),
                channel = config["channel"].as_str().unwrap_or(""),
                nextCheckAt = %iso_millis((self.now_ms)() + delay.as_millis() as i64),
                "auto-update checked"
            );
        }
    }

    /// Automatic attempts at `version` that have not (yet) applied.
    fn prior_attempts(&self, version: &str, last: &Value) -> Option<Attempts> {
        let mut prior = read_attempts(&self.attempts);
        if prior.as_ref().is_some_and(|p| p.version != version) {
            // A different release replaces the one that kept failing.
            prior = None;
            write_attempts(&self.attempts, None);
        }
        if last["to"] == version {
            if last["status"] == "applied" {
                return None;
            }
            // Tried by hand, or by a daemon that kept no attempt file.
            return prior.or_else(|| {
                Some(Attempts {
                    version: version.into(),
                    attempts: 1,
                    last_at: last["at"].as_str()?.into(),
                })
            });
        }
        prior
    }

    async fn tick(&self) -> Outcome {
        let config = (self.config)();
        if config["enabled"] != true {
            return Outcome::Disabled;
        }
        let status = self.service.status();
        if status["updatable"] != true {
            return Outcome::NotUpdatable;
        }
        if in_quiet_hours((self.local_hour)(), &config["quietHours"]) {
            return Outcome::QuietHours;
        }
        if !status["run"].is_null() {
            return Outcome::AlreadyRunning;
        }
        let channel = config["channel"].as_str().unwrap_or("stable");
        let check = self.service.check(Some(channel)).await;
        if let Some(error) = check["error"].as_str() {
            tracing::warn!(error, "auto-update check failed");
            return Outcome::CheckFailed;
        }
        let version = check["latestVersion"].as_str();
        let Some(version) = version.filter(|_| check["updateAvailable"] == true) else {
            // Up to date, including after a successful attempt: start fresh.
            write_attempts(&self.attempts, None);
            return Outcome::UpToDate;
        };
        let now = (self.now_ms)();
        let last = &status["lastResult"];
        let prior = self.prior_attempts(version, last);
        let attempt = prior.as_ref().map_or(0, |p| p.attempts) + 1;
        if let Some(prior) = prior {
            let retry_at = parse_iso_ms(&prior.last_at).map(|at| {
                at.saturating_add(backoff_ms(prior.attempts, interval_hours(&config)) as i64)
            });
            if let Some(retry_at) = retry_at.filter(|at| now < *at) {
                tracing::info!(
                    version, attempts = prior.attempts, retry_at = %iso_millis(retry_at),
                    reason = last["reason"].as_str().unwrap_or(""),
                    "auto-update backed off: earlier attempts at this version did not apply"
                );
                return Outcome::BackedOff;
            }
        }
        if (self.agents_running)() {
            tracing::info!(version, "auto-update deferred: agents are running");
            return Outcome::Busy;
        }
        tracing::info!(from = %check["currentVersion"], to = version, attempt, "auto-update starting");
        let started = self.service.start(Some(version), Some(channel));
        if started["accepted"] != true {
            tracing::warn!(error = %started["error"], "auto-update could not start");
            return Outcome::AlreadyRunning;
        }
        // Cleared once a check finds the daemon up to date.
        write_attempts(
            &self.attempts,
            Some(&Attempts {
                version: version.into(),
                attempts: attempt,
                last_at: iso_millis(now),
            }),
        );
        Outcome::Started
    }
}

#[cfg(test)]
#[path = "daemon_auto_update_tests.rs"]
mod tests;
