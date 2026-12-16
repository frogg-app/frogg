//! Port of `usage-stats/reporter.ts`: opt-in usage statistics (config.json `daemon.usageStats`).
//! With it on and a brand collector set, sends `daemon_started` at boot and `daemon_active` at
//! most once a day (version, OS, enabled provider count; nothing about sessions or users). Each
//! sent batch is appended to `usage-stats.log` (last 50). Off or no collector: nothing at all,
//! and turning it off deletes the install id (`usage-stats.json`).

use crate::workspaces::worktrees::iso_millis;
use serde_json::{json, Value};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

pub const STATE_FILE: &str = "usage-stats.json";
pub const LOG_FILE: &str = "usage-stats.log";
const LOG_KEEP: usize = 50;
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const CONFIG_POLL: Duration = Duration::from_secs(30);

/// `usageStatsEndpoint`.
pub fn endpoint(collector: &str) -> Option<String> {
    let base = collector.trim().trim_end_matches('/');
    (!base.is_empty()).then(|| format!("{base}/v1/events"))
}

/// `mapUsageOs` for this build's target.
pub fn usage_os() -> &'static str {
    match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "darwin",
        "windows" => "win32",
        "android" => "android",
        "ios" => "ios",
        _ => "other",
    }
}

/// Settings read from `$FROGG_HOME/config.json` on every tick (live, like the config store).
pub fn read_config(home: &Path) -> (bool, u64) {
    let doc: Value = std::fs::read_to_string(home.join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let enabled = doc.pointer("/daemon/usageStats") == Some(&Value::Bool(true));
    let providers = doc
        .pointer("/agents/providers")
        .and_then(Value::as_object)
        .map(|m| {
            m.values()
                .filter(|p| p.get("enabled") != Some(&Value::Bool(false)))
                .count() as u64
        })
        .unwrap_or(0);
    (enabled, providers)
}

type Post = Arc<dyn Fn(String, Value) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

pub struct Reporter {
    pub home: PathBuf,
    pub version: String,
    pub product: String,
    pub endpoint: Option<String>,
    post: Post,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

fn slug_ok(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(c))
}

fn version_ok(s: &str) -> bool {
    (1..=40).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".+-".contains(&c))
}

impl Reporter {
    pub fn new(home: &Path, version: &str, product: &str, collector: &str) -> Self {
        Self {
            home: home.to_path_buf(),
            version: version.into(),
            product: product.into(),
            endpoint: endpoint(collector),
            post: Arc::new(|url, body| {
                Box::pin(async move {
                    matches!(super::post_json(&url, &body, SEND_TIMEOUT).await, Ok(s) if (200..300).contains(&s))
                })
            }),
            now_ms: Arc::new(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0)
            }),
        }
    }

    fn state(&self) -> (String, Option<String>) {
        let doc: Option<Value> = std::fs::read_to_string(self.home.join(STATE_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        match doc
            .as_ref()
            .and_then(|d| d.get("installId"))
            .and_then(Value::as_str)
        {
            Some(id) => (
                id.to_string(),
                doc.as_ref()
                    .and_then(|d| d.get("lastActiveDay"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            ),
            None => (uuid::Uuid::new_v4().to_string(), None),
        }
    }

    /// Sends what is due; returns the batch that left the host.
    pub async fn tick(&self, boot: bool) -> Option<Value> {
        let endpoint = self.endpoint.clone()?;
        let (enabled, providers) = read_config(&self.home);
        if !enabled {
            return None;
        }
        let (install_id, last_day) = self.state();
        let now = (self.now_ms)();
        let sent_at = iso_millis(now);
        let at = iso_millis(now - now.rem_euclid(60_000));
        let day = sent_at[..10].to_string();
        let providers = providers.min(100_000);
        let mut events = Vec::new();
        if boot {
            events.push(
                json!({ "name": "daemon_started", "at": at, "props": { "providers": providers } }),
            );
        }
        if last_day.as_deref() != Some(day.as_str()) {
            events.push(
                json!({ "name": "daemon_active", "at": at, "props": { "providers": providers } }),
            );
        }
        if events.is_empty() {
            return None;
        }
        if !slug_ok(&self.product) || !version_ok(&self.version) {
            tracing::warn!("usage statistics batch failed its schema; not sent");
            return None;
        }
        let batch = json!({
            "schema": 1,
            "installId": install_id,
            "source": "daemon",
            "client": { "product": self.product, "version": self.version, "os": usage_os() },
            "sentAt": sent_at,
            "events": events,
        });
        if !(self.post)(endpoint, batch.clone()).await {
            tracing::debug!("usage statistics not sent");
            return None;
        }
        // The setting may have been turned off while the request was in flight.
        if !read_config(&self.home).0 {
            return None;
        }
        let _ = std::fs::create_dir_all(&self.home);
        let state = json!({ "installId": install_id, "lastActiveDay": day });
        let _ = std::fs::write(
            self.home.join(STATE_FILE),
            format!("{}\n", serde_json::to_string_pretty(&state).unwrap()),
        );
        let log = self.home.join(LOG_FILE);
        let mut lines: Vec<String> = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect();
        lines.push(batch.to_string());
        let keep = lines.split_off(lines.len().saturating_sub(LOG_KEEP));
        let _ = std::fs::write(&log, keep.join("\n") + "\n");
        Some(batch)
    }

    /// Boot send, then a check every 6 h. The setting is polled so turning it on sends at once
    /// and turning it off deletes the install id, like `setEnabled`.
    pub fn spawn(self: Arc<Self>) {
        if self.endpoint.is_none() {
            return;
        }
        tokio::spawn(async move {
            let mut booted = false;
            let mut was_on = false;
            let mut last_check = std::time::Instant::now();
            loop {
                let on = read_config(&self.home).0;
                if on && (!was_on || last_check.elapsed() >= CHECK_INTERVAL) {
                    self.tick(!booted).await;
                    booted = true;
                    last_check = std::time::Instant::now();
                } else if !on && was_on {
                    let _ = std::fs::remove_file(self.home.join(STATE_FILE));
                }
                was_on = on;
                tokio::time::sleep(CONFIG_POLL).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn reporter(
        home: &Path,
        sent: Arc<Mutex<Vec<(String, Value)>>>,
        ok: bool,
        now: i64,
    ) -> Reporter {
        let mut r = Reporter::new(home, "1.7.3-next.6", "frogg-daemon", "https://c.test/");
        r.post = Arc::new(move |url, body| {
            sent.lock().unwrap().push((url, body));
            Box::pin(async move { ok })
        });
        r.now_ms = Arc::new(move || now);
        r
    }

    #[tokio::test]
    async fn sends_boot_and_daily_batches_like_node() {
        let home = std::env::temp_dir().join(format!("frogg-usage-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let sent = Arc::new(Mutex::new(Vec::new()));
        // 2026-12-16T10:20:30.456Z
        let now = 1_797_416_430_456;
        let r = reporter(&home, sent.clone(), true, now);
        assert!(r.tick(true).await.is_none(), "off by default");
        std::fs::write(
            home.join("config.json"),
            r#"{"daemon":{"usageStats":true},"agents":{"providers":{"claude":{},"codex":{"enabled":false},"pi":{"enabled":true}}}}"#,
        )
        .unwrap();
        let batch = r.tick(true).await.unwrap();
        assert_eq!(sent.lock().unwrap()[0].0, "https://c.test/v1/events");
        assert_eq!(batch["events"][0]["name"], "daemon_started");
        assert_eq!(batch["events"][1]["name"], "daemon_active");
        assert_eq!(batch["events"][0]["at"], "2026-12-16T10:20:00.000Z");
        assert_eq!(batch["events"][0]["props"]["providers"], 2);
        assert_eq!(batch["sentAt"], "2026-12-16T10:20:30.456Z");
        assert_eq!(batch["client"]["product"], "frogg-daemon");
        let state: Value =
            serde_json::from_str(&std::fs::read_to_string(home.join(STATE_FILE)).unwrap()).unwrap();
        assert_eq!(state["installId"], batch["installId"]);
        assert_eq!(state["lastActiveDay"], "2026-12-16");
        // Same day, not boot: nothing due.
        assert!(r.tick(false).await.is_none());
        assert_eq!(
            std::fs::read_to_string(home.join(LOG_FILE))
                .unwrap()
                .lines()
                .count(),
            1
        );
        // A rejected send leaves state alone.
        let failing = reporter(&home, sent.clone(), false, now + 86_400_000);
        assert!(failing.tick(false).await.is_none());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn endpoint_and_slugs() {
        assert_eq!(
            endpoint(" https://x/// "),
            Some("https://x/v1/events".into())
        );
        assert_eq!(endpoint(""), None);
        assert!(slug_ok("frogg-daemon") && !slug_ok("Frogg") && !slug_ok(""));
        assert!(version_ok("1.7.3-next.6") && !version_ok("1 2"));
    }
}
