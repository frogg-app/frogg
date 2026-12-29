//! Port of `auto-archive-idle/index.ts` for native agents: every hour, archive agents that are
//! not archived, not internal, not running, and whose last activity (else `updatedAt`) is older
//! than config.json `daemon.autoArchiveIdleAgentsAfterDays` (0 or unset: off).

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::Hub;

pub const SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);
const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

/// `daemon.autoArchiveIdleAgentsAfterDays` from config.json.
pub fn configured_days(home: &std::path::Path) -> Option<f64> {
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(home.join("config.json")).ok()?).ok()?;
    doc.pointer("/daemon/autoArchiveIdleAgentsAfterDays")?
        .as_f64()
}

/// `Date.parse` for the UTC ISO times the daemon writes (`YYYY-MM-DDTHH:MM:SS[.mmm]Z`).
pub(super) fn parse_iso_ms(t: &str) -> Option<i64> {
    let t = t.strip_suffix('Z')?;
    let (date, time) = t.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut h = hms.split(':').map(|p| p.parse::<i64>().ok());
    let (hh, mm, ss) = (h.next()??, h.next()??, h.next()??);
    let ms: i64 = format!("{frac:0<3}")[..3].parse().ok()?;
    // Days from civil (Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + hh) * 60 + mm) * 60_000 + ss * 1000 + ms)
}

/// What the forgotten-work check (`workspaces/forgotten.rs`) reads of an open agent.
#[derive(Clone, Debug, Default)]
pub struct Activity {
    pub id: String,
    pub title: Option<String>,
    pub cwd: String,
    pub workspace_id: Option<String>,
    /// In a turn. A task left running in the background does not count: it can be forgotten too.
    pub working: bool,
    /// When it began waiting for an answer, if it is.
    pub waiting_since: Option<i64>,
    /// Its latest message, output or status change.
    pub last_ms: i64,
}

impl Hub {
    /// Every agent that is neither archived nor internal.
    pub fn activity(&self) -> Vec<Activity> {
        let parse = crate::push::time::parse_iso_ms;
        let state = self.state.lock().unwrap();
        let open = state.agents.iter().filter(|(_, a)| {
            !a.record.get("archivedAt").is_some_and(Value::is_string)
                && a.record.get("internal").and_then(Value::as_bool) != Some(true)
        });
        open.map(|(id, a)| {
            let recorded = a
                .str("lastActivityAt")
                .or_else(|| a.str("updatedAt"))
                .and_then(parse);
            let row = a.timeline.rows.last().and_then(|r| parse(&r.timestamp));
            let last_ms = recorded.max(row).unwrap_or(0);
            Activity {
                id: id.clone(),
                title: a.str("title").map(str::to_owned),
                cwd: a.str("cwd").unwrap_or_default().to_owned(),
                workspace_id: a.str("workspaceId").map(str::to_owned),
                working: a.in_turn(),
                waiting_since: (!a.permissions.is_empty()).then(|| {
                    a.str("attentionTimestamp")
                        .and_then(parse)
                        .unwrap_or(last_ms)
                }),
                last_ms,
            }
        })
        .collect()
    }

    /// `selectIdleAgentsToArchive`.
    pub fn idle_agents(&self, days: f64, now_ms: i64) -> Vec<String> {
        if !days.is_finite() || days <= 0.0 {
            return Vec::new();
        }
        let cutoff = now_ms as f64 - days * DAY_MS;
        let state = self.state.lock().unwrap();
        state
            .agents
            .iter()
            .filter(|(_, a)| {
                let r = &a.record;
                let archived = r.get("archivedAt").is_some_and(|v| !v.is_null());
                let internal = r.get("internal").and_then(Value::as_bool) == Some(true);
                let last = r
                    .get("lastActivityAt")
                    .and_then(Value::as_str)
                    .or_else(|| r.get("updatedAt").and_then(Value::as_str))
                    .and_then(parse_iso_ms);
                !archived
                    && !internal
                    && !a.is_working()
                    && last.is_some_and(|l| (l as f64) < cutoff)
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// One sweep; returns the ids archived.
    pub fn sweep_idle(&self, days: f64, now_ms: i64) -> Vec<String> {
        let mut archived = Vec::new();
        for id in self.idle_agents(days, now_ms) {
            // Re-check under the lock `archive` takes: an agent may have started since.
            let busy = self
                .state
                .lock()
                .unwrap()
                .agents
                .get(&id)
                .is_some_and(|a| a.is_working());
            if busy {
                continue;
            }
            match self.archive(&id) {
                Ok(_) => archived.push(id),
                Err(e) => {
                    tracing::warn!(agent_id = %id, error = %e, "Auto-archive of idle agent failed")
                }
            }
        }
        if !archived.is_empty() {
            tracing::info!(count = archived.len(), days, "Auto-archived idle agents");
        }
        archived
    }

    /// Sweeps at start and then hourly, reading the setting each time.
    pub fn spawn_idle_sweep(self: &Arc<Self>) {
        let hub = Arc::downgrade(self);
        let home = self.home.clone();
        tokio::spawn(async move {
            loop {
                let Some(h) = hub.upgrade() else { return };
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                h.sweep_side_chats(now);
                if let Some(days) = configured_days(&home) {
                    h.sweep_idle(days, now);
                }
                drop(h);
                tokio::time::sleep(SWEEP_INTERVAL).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_like_date_parse() {
        assert_eq!(
            parse_iso_ms("2026-12-16T10:20:30.456Z"),
            Some(1_797_416_430_456)
        );
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_ms("nope"), None);
    }
}
