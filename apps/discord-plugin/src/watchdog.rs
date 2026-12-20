//! Silent stall checks; nothing here posts to Discord. The owner is woken at most once, and its
//! own reply is the outcome.
//!
//! - **Open item:** the owner stopped without answering (no status) and no worker of its is
//!   running. Woken once (`watchdogAt`).
//! - **Held item** (`triage hold`): once the owner's worker has been seen running
//!   (`workerSeen`) and then nothing of the owner's is running any more, the owner is woken once
//!   to post the outcome (`heldWokeAt`). A hold with no worker (a to-do) is never woken.
//!
//! Any new status (`mark`) clears these keys, so a fresh hold gets its own check.

use std::collections::HashSet;

use serde_json::Value;

use crate::agents::is_triage;
use crate::ctx::Ctx;
use crate::ledger::has;
use crate::state::{now_iso, State};

pub const PARENT_LABEL: &str = "frogg.parent-agent-id";
/// Ledger keys the checks keep; a new status removes them.
pub const KEYS: [&str; 3] = ["watchdogAt", "workerSeen", "heldWokeAt"];

fn live(a: &Value) -> bool {
    !has(&a["archivedAt"]) && matches!(a["status"].as_str(), Some("running" | "initializing"))
}

/// Agents with a live child (a worker they spawned).
pub fn busy_parents(all: &[Value]) -> HashSet<String> {
    all.iter()
        .filter(|a| live(a))
        .filter_map(|a| a["labels"][PARENT_LABEL].as_str().map(str::to_owned))
        .collect()
}

#[derive(Debug, PartialEq)]
pub enum Act {
    /// Owner of an open item stopped without answering.
    Stalled(String, String),
    /// A held item's worker is running: remember it.
    WorkerSeen(String),
    /// A held item's worker finished.
    WorkerDone(String, String),
}

/// What to do for each ledger entry, given the agents' state.
pub fn plan(state: &State, running: &HashSet<String>, busy: &HashSet<String>) -> Vec<Act> {
    let mut out = Vec::new();
    for (id, e) in &state.ledger {
        let Some(owner) = e.agent_id.clone() else {
            continue;
        };
        if e.closed == Some(true) {
            continue;
        }
        let flag = |k: &str| e.extra.get(k).is_some_and(has);
        let owner_busy = running.contains(&owner) || busy.contains(&owner);
        match e.status.as_deref() {
            None if e.open == Some(true) && !owner_busy && !flag("watchdogAt") => {
                out.push(Act::Stalled(id.clone(), owner));
            }
            Some("in-progress") if busy.contains(&owner) && !flag("workerSeen") => {
                out.push(Act::WorkerSeen(id.clone()));
            }
            Some("in-progress") if flag("workerSeen") && !owner_busy && !flag("heldWokeAt") => {
                out.push(Act::WorkerDone(id.clone(), owner));
            }
            _ => {}
        }
    }
    out
}

fn stalled_prompt(item: &str) -> String {
    format!(
        "[watchdog] Your turn on post {item} ended without `triage done`. Finish the item and answer with \
`{cmd} done --item {item} -` (or `hold` if a worker still owns it).",
        cmd = crate::prompt::triage_cmd()
    )
}

fn worker_done_prompt(item: &str) -> String {
    format!(
        "[worker done] The worker on held post {item} has stopped. Check its result and close the item with \
`{cmd} done --item {item} -` (or `--card error` if it failed). One short card; end your turn.",
        cmd = crate::prompt::triage_cmd()
    )
}

impl Ctx {
    /// Runs the checks once. Reads the daemon only; posts nothing to Discord.
    pub async fn watchdog(&self) -> Vec<String> {
        let r: Result<Vec<String>, String> = async {
            let d = self.daemon().await?;
            let all = d.fetch_agents().await?;
            let state = self.store.load()?;
            let running: HashSet<String> = all
                .iter()
                .filter(|a| live(a))
                .filter_map(|a| a["id"].as_str().map(str::to_owned))
                .collect();
            let busy = busy_parents(&all);
            let mut report = Vec::new();
            for act in plan(&state, &running, &busy) {
                let (id, key, wake) = match &act {
                    Act::Stalled(id, owner) => {
                        (id, "watchdogAt", Some((owner, stalled_prompt(id))))
                    }
                    Act::WorkerSeen(id) => (id, "workerSeen", None),
                    Act::WorkerDone(id, owner) => {
                        (id, "heldWokeAt", Some((owner, worker_done_prompt(id))))
                    }
                };
                let (id2, key) = (id.clone(), key.to_owned());
                self.store.mutate(move |s| {
                    s.entry(&id2).extra.insert(key, Value::String(now_iso()));
                })?;
                if let Some((owner, text)) = wake {
                    match self.steer(owner, &text, &[], None).await {
                        Ok(()) => report.push(format!("woke {owner} ({id}): {act:?}")),
                        Err(e) => eprintln!("watchdog wake {owner}: {e}"),
                    }
                }
            }
            Ok(report)
        }
        .await;
        r.unwrap_or_else(|e| {
            eprintln!("watchdog: {e}");
            vec![]
        })
    }
}

/// Triage agents with a live worker must not be archived: archiving cascades to children.
pub fn reapable(a: &Value, busy: &HashSet<String>) -> bool {
    is_triage(a)
        && !has(&a["archivedAt"])
        && a["status"] == "idle"
        && a["id"].as_str().is_some_and(|id| !busy.contains(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Ledger;
    use serde_json::json;

    fn entry(status: Option<&str>, open: bool, extra: Value) -> Ledger {
        Ledger {
            status: status.map(str::to_owned),
            open: open.then_some(true),
            agent_id: Some("a1".into()),
            extra: extra.as_object().cloned().unwrap_or_default(),
            ..Default::default()
        }
    }

    fn set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn open_item_wakes_once_when_owner_and_workers_stopped() {
        let mut s = State::default();
        s.ledger.insert("p".into(), entry(None, true, json!({})));
        assert_eq!(
            plan(&s, &set(&[]), &set(&[])),
            vec![Act::Stalled("p".into(), "a1".into())]
        );
        assert!(
            plan(&s, &set(&["a1"]), &set(&[])).is_empty(),
            "owner running"
        );
        assert!(
            plan(&s, &set(&[]), &set(&["a1"])).is_empty(),
            "worker running"
        );
        s.ledger
            .insert("p".into(), entry(None, true, json!({ "watchdogAt": "x" })));
        assert!(plan(&s, &set(&[]), &set(&[])).is_empty(), "already woken");
    }

    #[test]
    fn held_item_wakes_once_after_its_worker_stops() {
        let mut s = State::default();
        s.ledger
            .insert("h".into(), entry(Some("in-progress"), false, json!({})));
        // A hold with no worker (a to-do) is left alone.
        assert!(plan(&s, &set(&[]), &set(&[])).is_empty());
        assert_eq!(
            plan(&s, &set(&[]), &set(&["a1"])),
            vec![Act::WorkerSeen("h".into())]
        );
        s.ledger.insert(
            "h".into(),
            entry(Some("in-progress"), false, json!({ "workerSeen": "x" })),
        );
        assert!(
            plan(&s, &set(&[]), &set(&["a1"])).is_empty(),
            "worker still running"
        );
        assert_eq!(
            plan(&s, &set(&[]), &set(&[])),
            vec![Act::WorkerDone("h".into(), "a1".into())]
        );
        s.ledger.insert(
            "h".into(),
            entry(
                Some("in-progress"),
                false,
                json!({ "workerSeen": "x", "heldWokeAt": "y" }),
            ),
        );
        assert!(plan(&s, &set(&[]), &set(&[])).is_empty(), "already woken");
    }
}
