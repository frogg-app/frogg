//! A post whose owner stopped (idle, errored, archived or gone) without `triage done`, and with no
//! worker of its still running, has been left silent. The watchdog says so in its thread once and
//! wakes the owner to finish it (`watchdogAt` on the ledger entry, so it fires once per item).

use serde_json::Value;

use crate::agents::busy_parents;
use crate::ctx::Ctx;
use crate::ledger::has;
use crate::reply::ReplyOpts;
use crate::state::{now_iso, State};

pub(crate) const NOTE: &str = "-# The agent on this stopped before replying. Waking it to finish.";

pub(crate) fn wake(root: &str) -> String {
    format!(
        "[watchdog] Your turn on post {root} ended without `triage done`. Finish the item and answer with `scripts/discord/triage done --item {root} -` (or `hold` if a worker still owns it)."
    )
}

/// Open, unanswered items with an owner the watchdog hasn't fired for: (root, owner, thread).
pub(crate) fn candidates(state: &State) -> Vec<(String, String, Option<String>)> {
    state
        .ledger
        .iter()
        .filter(|(_, e)| {
            e.open == Some(true)
                && e.status.is_none()
                && e.closed != Some(true)
                && !e.extra.get("watchdogAt").is_some_and(has)
        })
        .filter_map(|(id, e)| Some((id.clone(), e.agent_id.clone()?, e.thread_id.clone())))
        .collect()
}

impl Ctx {
    /// Wakes the owners of silent items. Errors are logged; returns what it did.
    pub async fn watchdog(&self) -> Vec<String> {
        let Ok(state) = self.store.load() else {
            return vec![];
        };
        let items = candidates(&state);
        if items.is_empty() {
            return vec![];
        }
        let all: Vec<Value> = match self.daemon().await {
            Ok(d) => match d.fetch_agents().await {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("watchdog: {e}");
                    return vec![];
                }
            },
            Err(e) => {
                eprintln!("watchdog: {e}");
                return vec![];
            }
        };
        let busy = busy_parents(&all);
        let mut report = Vec::new();
        for (root, owner, thread) in items {
            let a = all
                .iter()
                .find(|a| a["id"].as_str() == Some(owner.as_str()));
            let running = a.is_some_and(|a| {
                !has(&a["archivedAt"])
                    && matches!(a["status"].as_str(), Some("running" | "initializing"))
            });
            if running || busy.contains(&owner) {
                continue;
            }
            let id = root.clone();
            if self
                .store
                .mutate(move |s| {
                    s.entry(&id)
                        .extra
                        .insert("watchdogAt".into(), Value::String(now_iso()));
                })
                .is_err()
            {
                continue;
            }
            eprintln!("watchdog: {root} owner {owner} stopped without a reply");
            if thread.is_some() {
                let note = ReplyOpts {
                    msg_id: root.clone(),
                    body: NOTE.into(),
                    ..Default::default()
                };
                if let Err(e) = self.reply(note).await {
                    eprintln!("watchdog note {root}: {e}");
                }
            }
            match self.steer(&owner, &wake(&root), &[]).await {
                Ok(()) => report.push(format!("watchdog woke {owner} ({root})")),
                Err(e) => eprintln!("watchdog wake {owner}: {e}"),
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_open_unanswered_unfired_items_with_an_owner() {
        let s: State = serde_json::from_value(serde_json::json!({
            "cursor": null,
            "ledger": {
                "1": { "open": true, "agentId": "a" },
                "2": { "open": true, "agentId": "a", "status": "done" },
                "3": { "open": true, "agentId": "a", "watchdogAt": "2026-01-01T00:00:00.000Z" },
                "4": { "open": true },
                "5": { "open": true, "agentId": "b", "closed": true, "threadId": "5" },
                "6": { "agentId": "a" }
            }
        }))
        .unwrap();
        let c = candidates(&s);
        assert_eq!(c, vec![("1".to_owned(), "a".to_owned(), None)]);
    }
}
