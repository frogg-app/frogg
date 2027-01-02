//! Work that goes on after an agent's turn: provider sub-agents, background shells and
//! monitors, and the agents it started. While any of it runs the agent is working, and nothing
//! that cleans up idle agents may touch it.
//!
//! `status` stays the turn's own: a prompt sent meanwhile still starts a turn at once.

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{json, Value};

use super::{lifecycle, now, Agent, EventKind, Hub, State};

/// How long after its background work ended an agent that archives itself is given to start the
/// turn that reads the results.
const RESULTS_GRACE: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 10_000 });

#[derive(Default)]
pub(super) struct Work {
    /// Provider sub-agents the live session reported running. Not the ones read back from
    /// history, whose end may never have been written down.
    subagents: BTreeSet<String>,
    /// Background shells and monitors of the live session.
    tasks: u64,
    /// When the oldest of `tasks` started (ms), if the provider said.
    tasks_since: Option<i64>,
    /// Agents it started that are working.
    children: BTreeSet<String>,
    /// The parent whose `children` this agent is in.
    counted_by: Option<String>,
    /// `autoArchive` is due once the work is done.
    archive_held: bool,
}

impl Work {
    /// The provider's session is gone, and what ran in it.
    pub(super) fn session_closed(&mut self) {
        self.subagents.clear();
        self.tasks = 0;
        self.tasks_since = None;
    }
}

/// What a session runs besides its turn, taken down before a clean cut closes it.
#[derive(Default)]
pub(super) struct SessionWork {
    pub(super) subagents: Vec<String>,
    tasks: u64,
}

impl SessionWork {
    /// What the summary says of it: the new conversation would otherwise wait for its results.
    pub(super) fn note(&self) -> Option<String> {
        let count = |n: u64, what: &str| {
            (n > 0).then(|| format!("{n} {what}{}", if n == 1 { "" } else { "s" }))
        };
        let parts: Vec<String> = [
            count(self.subagents.len() as u64, "sub-agent"),
            count(self.tasks, "background command"),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| {
            format!(
                "\n\nStopped by the clean cut: {}. No results will arrive from this work; start \
                 it again if it is still needed.",
                parts.join(" and ")
            )
        })
    }
}

impl Agent {
    pub(super) fn session_work(&self) -> SessionWork {
        if !self.process_live {
            return SessionWork::default();
        }
        SessionWork {
            subagents: self.work.subagents.iter().cloned().collect(),
            tasks: self.work.tasks,
        }
    }

    pub(super) fn in_turn(&self) -> bool {
        self.status == "running" || self.active_turn.is_some()
    }

    /// Whether its provider session runs something that closing the session would kill.
    pub(super) fn has_session_work(&self) -> bool {
        self.process_live && (self.work.tasks > 0 || !self.work.subagents.is_empty())
    }

    pub(super) fn has_running_subagents(&self) -> bool {
        self.process_live && !self.work.subagents.is_empty()
    }

    /// Whether it, or anything it started, is still at work.
    pub(super) fn is_working(&self) -> bool {
        self.in_turn()
            || (!self.is_archived() && (self.has_session_work() || !self.work.children.is_empty()))
    }

    /// `backgroundWork` in the snapshot.
    pub(super) fn background_work(&self) -> Value {
        let live = self.process_live;
        let mut work = json!({
            "subagents": if live { self.work.subagents.len() } else { 0 },
            "tasks": if live { self.work.tasks } else { 0 },
            "agents": self.work.children.len(),
        });
        let since = self
            .work
            .tasks_since
            .filter(|_| live && self.work.tasks > 0);
        if let Some(at) = since {
            work["tasksSince"] = json!(lifecycle::iso(at));
        }
        work
    }

    /// Refuses what would close a session that still runs something.
    pub(super) fn check_session_work(&self, what: &str) -> Result<(), String> {
        if self.has_session_work() {
            return Err(format!(
                "This agent still has background work running, which {what} would stop. \
                 Wait for it to finish, or ask the agent to stop it."
            ));
        }
        Ok(())
    }

    /// Changes what is known to run, and starts the idle clock when that was the last of it.
    fn change_work(&mut self, change: impl FnOnce(&mut Work)) -> bool {
        let (before, working) = (self.background_work(), self.is_working());
        change(&mut self.work);
        if working && !self.is_working() {
            if self.process_live {
                self.idle_since_ms = Some(lifecycle::now_ms());
            }
            self.record.insert("lastActivityAt".into(), json!(now()));
        }
        self.background_work() != before
    }
}

impl Hub {
    /// Whether an agent in `cwd` or below it is working.
    pub fn working_in(&self, cwd: &str) -> bool {
        let state = self.state.lock().unwrap();
        state.agents.values().any(|a| {
            a.is_working()
                && a.str("cwd")
                    .is_some_and(|c| std::path::Path::new(c).starts_with(cwd))
        })
    }

    /// A live session's sub-agent started or settled.
    pub(super) fn note_subagent(&self, state: &mut State, id: &str, event: &Value) {
        let Some(sub) = event.get("id").and_then(Value::as_str) else {
            return;
        };
        let kind = event.get("type").and_then(Value::as_str);
        let running = match (kind, event.get("status").and_then(Value::as_str)) {
            (Some("remove"), _) => false,
            (Some("upsert"), Some(status)) => status == "running",
            // Declared without a status: running, as its descriptor then says.
            (Some("upsert"), None) => {
                let key = (id.to_string(), sub.to_string());
                state
                    .subagents
                    .get(&key)
                    .is_some_and(|s| s.descriptor["status"] == "running")
            }
            _ => return,
        };
        self.change_work(state, id, |work| {
            if running {
                work.subagents.insert(sub.to_string());
            } else {
                work.subagents.remove(sub);
            }
        });
    }

    /// Shows sub-agents that were stopped with their session as canceled: nothing else would.
    pub(super) fn cancel_subagents(&self, state: &mut State, id: &str, subagents: &[String]) {
        for sub in subagents {
            let key = (id.to_string(), sub.clone());
            let Some(provider) = state
                .subagents
                .get(&key)
                .filter(|s| s.descriptor["status"] == "running")
                .map(|s| s.descriptor["provider"].clone())
            else {
                continue;
            };
            let event = json!({ "type": "upsert", "id": sub, "status": "canceled" });
            if let Some(payload) = Self::apply_subagent(state, id, &provider, &event) {
                self.emit(
                    id,
                    EventKind::Subagents,
                    json!({ "type": "agent.provider_subagents.update", "payload": payload }),
                );
            }
        }
    }

    /// How many background shells and monitors the live session has; `closed` when it died
    /// with everything it ran.
    pub(super) fn note_background_tasks(&self, state: &mut State, id: &str, event: &Value) {
        if event.get("closed") == Some(&json!(true)) {
            return self.change_work(state, id, Work::session_closed);
        }
        let count = event.get("count").and_then(Value::as_u64).unwrap_or(0);
        let since = event.get("since").and_then(Value::as_i64);
        self.change_work(state, id, |work| {
            work.tasks = count;
            work.tasks_since = since;
        });
    }

    fn change_work(&self, state: &mut State, id: &str, change: impl FnOnce(&mut Work)) {
        let changed = state
            .agents
            .get_mut(id)
            .is_some_and(|a| a.change_work(change));
        if changed {
            self.publish(state, id);
        }
    }

    /// Holds `autoArchive` back until the work is done.
    pub(super) fn hold_auto_archive(agent: &mut Agent) {
        agent.work.archive_held = agent.auto_archive.is_some();
    }

    /// After every change of an agent: its parent counts it while it works, and an archive
    /// that waited for the work goes ahead.
    pub(super) fn follow_work(&self, state: &mut State, id: &str) {
        self.count_in_parent(state, id);
        let Some(agent) = state.agents.get_mut(id) else {
            return;
        };
        if !agent.work.archive_held || agent.is_working() {
            return;
        }
        agent.work.archive_held = false;
        let archived = agent.is_archived();
        let due = agent.auto_archive.take().filter(|_| !archived);
        let runtime = tokio::runtime::Handle::try_current();
        if let (Some(worktree), Some(hub), Ok(runtime)) = (due, self.me.upgrade(), runtime) {
            let id = id.to_string();
            runtime.spawn(async move { hub.auto_archive(&id, worktree, RESULTS_GRACE).await });
        }
    }

    fn count_in_parent(&self, state: &mut State, id: &str) {
        let (counted_by, parent) = match state.agents.get(id) {
            Some(a) => (
                a.work.counted_by.clone(),
                a.parent().filter(|_| a.is_working()).map(str::to_owned),
            ),
            None => return,
        };
        let parent = parent.filter(|p| !Self::is_within(state, p, id));
        if parent == counted_by {
            return;
        }
        if let Some(agent) = state.agents.get_mut(id) {
            agent.work.counted_by = parent.clone();
        }
        if let Some(old) = counted_by {
            self.uncount(state, &old, id);
        }
        if let Some(new) = parent {
            self.change_work(state, &new, |work| {
                work.children.insert(id.to_string());
            });
        }
    }

    /// Whether `agent` is unknown, is `root`, or descends from it: counting `root` in it would
    /// keep a loop of parents working for ever.
    fn is_within(state: &State, agent: &str, root: &str) -> bool {
        let mut seen = BTreeSet::new();
        let mut at = agent;
        if !state.agents.contains_key(agent) {
            return true;
        }
        while seen.insert(at) {
            if at == root {
                return true;
            }
            match state.agents.get(at).and_then(|a| a.parent()) {
                Some(parent) => at = parent,
                None => return false,
            }
        }
        true
    }

    fn uncount(&self, state: &mut State, parent: &str, id: &str) {
        self.change_work(state, parent, |work| {
            work.children.remove(id);
        });
    }

    /// An agent was deleted.
    pub(super) fn forget_work(&self, state: &mut State, id: &str, agent: &Agent) {
        if let Some(parent) = &agent.work.counted_by {
            self.uncount(state, parent, id);
        }
    }
}

#[cfg(test)]
mod tests;
