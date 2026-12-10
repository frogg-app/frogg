//! Durable check-backs for held threads. A thread put on hold (`triage hold`) while delegated work
//! runs gets its owning triage agent woken every `EVERY_MINS`, so the thread shows progress even
//! when a worker's finish notice never arrives. Timing lives in `state.json` (`checkedAt`,
//! `checkBacks` on the ledger entry), so it survives the triage session shutting down between
//! messages.

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::ctx::Ctx;
use crate::state::{now_iso, State};

pub const EVERY_MINS: i64 = 20;
/// Stop nudging after this many check-backs (12 hours): the thread then waits for a human.
pub const MAX_CHECKS: u64 = 36;

pub(crate) fn prompt(item: &str) -> String {
    format!(
        "Check-back on held thread item {item}: it has been on hold (in-progress) for {EVERY_MINS}+ minutes \
with no update. Check the delegated work (the worker agent's status, its branch or to-do). Then post one short \
progress line with `scripts/discord/triage say --item {item} -`, or close it with `triage done --item {item} -` \
if it finished. If nothing changed, say what it is waiting on. Keep it to one line; end your turn."
    )
}

fn ts(v: Option<&str>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v?)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// Held items due a check-back at `now`, with their owning agent.
pub fn due(state: &State, now: DateTime<Utc>) -> Vec<(String, String)> {
    held(state)
        .into_iter()
        .filter(|(_, _, last)| now - *last >= chrono::Duration::minutes(EVERY_MINS))
        .map(|(id, owner, _)| (id, owner))
        .collect()
}

/// How long until the next held item is due (zero if one is due now); `None` with none held.
/// The service sleeps until then, so check-backs need no polling.
pub fn next_in(state: &State, now: DateTime<Utc>) -> Option<std::time::Duration> {
    held(state)
        .into_iter()
        .map(|(_, _, last)| last + chrono::Duration::minutes(EVERY_MINS) - now)
        .min()
        .map(|d| d.to_std().unwrap_or_default())
}

/// Held items still being nudged: id, owner, and the last status or check-back.
fn held(state: &State) -> Vec<(String, String, DateTime<Utc>)> {
    let mut out = Vec::new();
    for (id, e) in &state.ledger {
        if e.status.as_deref() != Some("in-progress") {
            continue;
        }
        let checks = e
            .extra
            .get("checkBacks")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if checks >= MAX_CHECKS {
            continue;
        }
        let owner = e.agent_id.clone().or_else(|| {
            state
                .items
                .as_ref()
                .and_then(|i| i.get(id))
                .and_then(|i| i.agent_id.clone())
        });
        let Some(owner) = owner else { continue };
        let last = [
            ts(e.at.as_deref()),
            ts(e.extra.get("checkedAt").and_then(Value::as_str)),
        ]
        .into_iter()
        .flatten()
        .max();
        let Some(last) = last else { continue };
        out.push((id.clone(), owner, last));
    }
    out
}

impl Ctx {
    /// Wakes the owner of each held item that is due. A busy owner is left alone (it will post
    /// when its turn ends) and checked again next interval.
    pub async fn check_back(&self) -> Vec<String> {
        let Ok(state) = self.store.load() else {
            return vec![];
        };
        let mut report = Vec::new();
        for (item, owner) in due(&state, Utc::now()) {
            let status = self.agent_status(&owner).await;
            let busy = matches!(status.as_deref(), Some("running" | "initializing"));
            let sent = match status {
                None => false,
                Some(_) if busy => false,
                Some(_) => match self.steer(&owner, &prompt(&item), &[]).await {
                    Ok(()) => true,
                    Err(e) => {
                        eprintln!("check-back {item}: {e}");
                        false
                    }
                },
            };
            let id = item.clone();
            let _ = self.store.mutate(move |s| {
                let e = s.entry(&id);
                e.extra.insert("checkedAt".into(), Value::String(now_iso()));
                if sent {
                    let n = e
                        .extra
                        .get("checkBacks")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    e.extra.insert("checkBacks".into(), Value::from(n + 1));
                }
            });
            if sent {
                report.push(format!("checked back {owner} ({item})"));
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Ledger;
    use serde_json::json;

    fn held(at: &str, extra: Value) -> Ledger {
        Ledger {
            status: Some("in-progress".into()),
            at: Some(at.into()),
            agent_id: Some("a1".into()),
            extra: extra.as_object().cloned().unwrap_or_default(),
            ..Default::default()
        }
    }

    #[test]
    fn due_after_interval_since_hold_or_last_check() {
        let now = ts(Some("2026-12-08T01:00:00Z")).unwrap();
        let mut s = State::default();
        s.ledger
            .insert("old".into(), held("2026-12-08T00:30:00Z", json!({})));
        s.ledger
            .insert("fresh".into(), held("2026-12-08T00:50:00Z", json!({})));
        s.ledger.insert(
            "checked".into(),
            held(
                "2026-12-08T00:00:00Z",
                json!({ "checkedAt": "2026-12-08T00:45:00Z" }),
            ),
        );
        s.ledger.insert(
            "capped".into(),
            held("2026-12-08T00:00:00Z", json!({ "checkBacks": MAX_CHECKS })),
        );
        let mut done = held("2026-12-08T00:00:00Z", json!({}));
        done.status = Some("done".into());
        s.ledger.insert("done".into(), done);
        assert_eq!(due(&s, now), vec![("old".to_owned(), "a1".to_owned())]);
        assert_eq!(next_in(&s, now), Some(std::time::Duration::ZERO));
        s.ledger.shift_remove("old");
        // "fresh" was held at 00:50, so it is due at 01:10.
        assert_eq!(
            next_in(&s, now),
            Some(std::time::Duration::from_secs(5 * 60))
        );
        assert_eq!(next_in(&State::default(), now), None);
    }
}
