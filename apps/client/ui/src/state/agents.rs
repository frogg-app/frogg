//! Sessions (agents) per host, kept live from `fetch_agents` + `agent_update` pushes
//! (ui-next `daemon/store.ts`, `daemon/types.ts`).
//!
//! Agents decode into a local struct with the fields the shell reads; `raw` keeps the whole
//! snapshot so later views can read anything else without a second fetch.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use leptos::prelude::*;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Agent {
    pub id: String,
    pub provider: String,
    pub cwd: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    pub status: String,
    #[serde(rename = "createdAt", default)]
    pub created_at: String,
    #[serde(rename = "updatedAt", default)]
    pub updated_at: String,
    #[serde(rename = "pendingPermissions", default)]
    pub pending_permissions: Vec<Value>,
    #[serde(rename = "requiresAttention", default)]
    pub requires_attention: Option<bool>,
    #[serde(rename = "attentionReason", default)]
    pub attention_reason: Option<String>,
    #[serde(rename = "archivedAt", default)]
    pub archived_at: Option<String>,
    #[serde(rename = "runtimeInfo", default)]
    pub runtime_info: Option<Value>,
    /// Shared: the list views copy sessions on every push, and a snapshot runs to kilobytes.
    #[serde(skip)]
    pub raw: Arc<Value>,
}

impl Agent {
    pub fn from_value(v: &Value) -> Option<Self> {
        let mut a = Agent::deserialize(v).ok()?;
        a.raw = Arc::new(v.clone());
        Some(a)
    }

    /// The model the agent runs: the runtime's, else the requested one.
    pub fn model_label(&self) -> String {
        self.runtime_info
            .as_ref()
            .and_then(|r| r.get("model"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| self.model.clone())
            .unwrap_or_else(|| "default".into())
    }

    pub fn title_or_untitled(&self) -> String {
        self.title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Untitled session".into())
    }
}

/// Where a session's project lives (ProjectPlacementPayload), when the daemon placed it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Placement {
    #[serde(rename = "projectKey")]
    pub project_key: String,
    #[serde(rename = "projectName")]
    pub project_name: String,
    #[serde(rename = "workspaceName", default)]
    pub workspace_name: Option<String>,
    #[serde(default)]
    pub checkout: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub agent: Agent,
    pub project: Option<Arc<Placement>>,
}

impl Session {
    pub fn from_entry(agent: &Value, project: Option<&Value>) -> Option<Self> {
        Some(Self {
            agent: Agent::from_value(agent)?,
            project: project
                .filter(|p| !p.is_null())
                .and_then(|p| Placement::deserialize(p).ok())
                .map(Arc::new),
        })
    }
}

/// The status groups the session list sorts into, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bucket {
    Needs,
    Failed,
    Review,
    Working,
    Idle,
}

impl Bucket {
    pub const ORDER: [Bucket; 5] = [
        Bucket::Needs,
        Bucket::Failed,
        Bucket::Review,
        Bucket::Working,
        Bucket::Idle,
    ];

    pub fn rank(self) -> usize {
        Self::ORDER.iter().position(|b| *b == self).unwrap_or(4)
    }

    pub fn id(self) -> &'static str {
        match self {
            Bucket::Needs => "needs",
            Bucket::Failed => "failed",
            Bucket::Review => "review",
            Bucket::Working => "working",
            Bucket::Idle => "idle",
        }
    }
}

/// What still runs outside a session's turn (`backgroundWork`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackgroundWork {
    pub subagents: u64,
    /// Background shells and monitors.
    pub tasks: u64,
    /// Working sessions it started.
    pub agents: u64,
}

impl BackgroundWork {
    /// What ends when the session's provider process does.
    pub fn in_session(self) -> u64 {
        self.subagents + self.tasks
    }

    pub fn any(self) -> bool {
        self.in_session() + self.agents > 0
    }
}

/// None from a daemon that does not report it.
fn reported_work(a: &Agent) -> Option<BackgroundWork> {
    let work = a.raw.get("backgroundWork")?;
    let n = |key: &str| work.get(key).and_then(Value::as_u64).unwrap_or(0);
    Some(BackgroundWork {
        subagents: n("subagents"),
        tasks: n("tasks"),
        agents: n("agents"),
    })
}

/// A session's background work; from an older daemon, the subagents known to run.
pub fn background_work(a: &Agent) -> BackgroundWork {
    reported_work(a).unwrap_or_else(|| BackgroundWork {
        subagents: crate::state::sessions::subwork::running_subagents(&a.id) as u64,
        ..Default::default()
    })
}

/// A session whose turn is over and that only waits for its background commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub commands: u64,
    /// When the oldest started; None from an older daemon.
    pub since: Option<String>,
}

impl Waiting {
    pub fn text(&self) -> String {
        match self.commands {
            1 => "Waiting on a command".into(),
            n => format!("Waiting on {n} commands"),
        }
    }
}

pub fn waiting_on(a: &Agent) -> Option<Waiting> {
    let work = background_work(a);
    let only_commands = work.tasks > 0 && work.subagents == 0 && work.agents == 0;
    (only_commands && matches!(turn_bucket(a), Bucket::Review | Bucket::Idle)).then(|| Waiting {
        commands: work.tasks,
        since: a
            .raw
            .pointer("/backgroundWork/tasksSince")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// The group a session is shown in, everywhere. One whose turn is over but that still has
/// subagents, background commands or sessions of its own running is Working, never idle.
pub fn bucket_of(a: &Agent) -> Bucket {
    match turn_bucket(a) {
        Bucket::Review | Bucket::Idle if background_work(a).any() => Bucket::Working,
        bucket => bucket,
    }
}

/// Where the session's last turn left it, whatever still runs in the background: for what a
/// finished reply raises (alerts, the unread dot, the Inbox).
pub fn turn_bucket(a: &Agent) -> Bucket {
    let reason = a.attention_reason.as_deref();
    if !a.pending_permissions.is_empty() || reason == Some("permission") {
        Bucket::Needs
    } else if a.status == "error" || reason == Some("error") {
        Bucket::Failed
    } else if a.status == "running" || a.status == "initializing" {
        Bucket::Working
    } else if a.requires_attention == Some(true) && reason == Some("finished") {
        Bucket::Review
    } else {
        Bucket::Idle
    }
}

/// Whether a session still wants the user: it asks for something, or failed and was not opened
/// since. A failure that was read stays listed as Failed but counts on no badge.
pub fn wants_user(a: &Agent) -> bool {
    match turn_bucket(a) {
        Bucket::Needs => true,
        Bucket::Failed => a.requires_attention == Some(true),
        _ => false,
    }
}

/// Whether a push says something the user may be waiting on (a session appeared, changed state,
/// asks for something or was renamed), rather than a running one reporting progress.
fn is_news(before: Option<&Session>, now: &Session) -> bool {
    let Some(b) = before.map(|s| &s.agent) else {
        return true;
    };
    let a = &now.agent;
    b.status != a.status
        || turn_bucket(b) != turn_bucket(a)
        || reported_work(b) != reported_work(a)
        || b.requires_attention != a.requires_attention
        || b.pending_permissions != a.pending_permissions
        || b.title != a.title
}

/// The least time between two redraws for sessions merely reporting progress. A running agent
/// pushes its whole snapshot several times a second, and each redraw re-sorts the session list.
const PROGRESS_MS: f64 = 150.0;

thread_local! {
    /// When progress last went out, and whether a timer is set to send what came since.
    static PROGRESS: Cell<(f64, bool)> = const { Cell::new((0.0, false)) };
}

/// Sessions of every connected host, by host id then agent id.
#[derive(Clone, Copy)]
pub struct Agents {
    pub by_host: RwSignal<HashMap<String, HashMap<String, Session>>>,
    /// Agent ids archived optimistically whose `archive_agent_request` has not answered yet.
    /// List snapshots and upsert pushes that still carry them are filtered so they don't
    /// reappear before the daemon catches up.
    pub archiving: RwSignal<HashSet<String>>,
}

/// Drops sessions that are being archived from a host's map.
pub(crate) fn drop_archiving(sessions: &mut HashMap<String, Session>, archiving: &HashSet<String>) {
    if !archiving.is_empty() {
        sessions.retain(|id, _| !archiving.contains(id));
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Buckets {
    pub needs: usize,
    pub failed: usize,
    /// Asking for something, or failed and not opened since ([`wants_user`]).
    pub waiting: usize,
    pub review: usize,
    pub working: usize,
    pub idle: usize,
    /// Provider subagents still running under this host's sessions.
    pub subagents: usize,
}

impl Agents {
    pub fn init() -> Self {
        Self {
            by_host: RwSignal::new(HashMap::new()),
            archiving: RwSignal::new(HashSet::new()),
        }
    }

    /// Sessions of `host_id`, most recently updated first, archived dropped.
    ///
    /// The store can hold an archived session (opening a Search hit puts it there so its chat
    /// can show); it stays out of the session list and the counts until the daemon unarchives it.
    pub fn list(&self, host_id: Option<&str>) -> Vec<Session> {
        let Some(host_id) = host_id else {
            return Vec::new();
        };
        let mut out: Vec<Session> = self.by_host.with(|m| {
            m.get(host_id)
                .map(|s| {
                    s.values()
                        .filter(|s| s.agent.archived_at.is_none())
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        });
        out.sort_by(|a, b| b.agent.updated_at.cmp(&a.agent.updated_at));
        out
    }

    pub fn get(&self, host_id: &str, agent_id: &str) -> Option<Session> {
        self.by_host
            .with(|m| m.get(host_id).and_then(|s| s.get(agent_id)).cloned())
            .or_else(|| super::side_chats::store().session(agent_id))
    }

    /// Whether a session list arrived for `host_id` on its current connection (untracked).
    pub fn loaded_untracked(&self, host_id: &str) -> bool {
        self.by_host.with_untracked(|m| m.contains_key(host_id))
    }

    /// `get` for event handlers, component setup and tasks (no tracking context).
    pub fn get_untracked(&self, host_id: &str, agent_id: &str) -> Option<Session> {
        self.by_host
            .with_untracked(|m| m.get(host_id).and_then(|s| s.get(agent_id)).cloned())
            .or_else(|| super::side_chats::store().session_untracked(agent_id))
    }

    pub fn buckets(&self, host_id: Option<&str>) -> Buckets {
        self.buckets_of(host_id, |_| true)
    }

    /// [`Self::buckets`] of the sessions the main list shows (reactive).
    pub fn listed_buckets(&self, host_id: Option<&str>) -> Buckets {
        let host = host_id.unwrap_or_default();
        self.buckets_of(host_id, |id| {
            !crate::state::plugin_sessions::is_hidden(host, id)
        })
    }

    fn buckets_of(&self, host_id: Option<&str>, keep: impl Fn(&str) -> bool) -> Buckets {
        let mut b = Buckets::default();
        let Some(host_id) = host_id else {
            return b;
        };
        self.by_host.with(|m| {
            for s in m
                .get(host_id)
                .into_iter()
                .flat_map(|s| s.values())
                .filter(|s| s.agent.archived_at.is_none() && keep(&s.agent.id))
            {
                let subs = crate::state::sessions::subwork::running_subagents(&s.agent.id);
                b.subagents += subs;
                b.waiting += usize::from(wants_user(&s.agent));
                match bucket_of(&s.agent) {
                    Bucket::Needs => b.needs += 1,
                    Bucket::Failed => b.failed += 1,
                    Bucket::Review => b.review += 1,
                    Bucket::Working => b.working += 1,
                    Bucket::Idle => b.idle += 1,
                }
            }
        });
        b
    }

    pub(crate) fn replace_host(&self, host_id: &str, mut sessions: HashMap<String, Session>) {
        self.archiving
            .with_untracked(|a| drop_archiving(&mut sessions, a));
        self.by_host.update(|m| {
            m.insert(host_id.to_owned(), sessions);
        });
    }

    /// Optimistically removes a session being archived; returns it so a failure can restore it.
    pub fn begin_archive(&self, host_id: &str, agent_id: &str) -> Option<Session> {
        self.archiving.update(|a| {
            a.insert(agent_id.to_owned());
        });
        let mut taken = None;
        self.by_host.update(|m| {
            taken = m.get_mut(host_id).and_then(|s| s.remove(agent_id));
        });
        taken
    }

    /// Ends an optimistic archive. On failure the removed session (if any) is put back.
    pub fn end_archive(&self, host_id: &str, agent_id: &str, restore: Option<Session>) {
        self.archiving.update(|a| {
            a.remove(agent_id);
        });
        if let Some(s) = restore {
            self.by_host.update(|m| {
                m.entry(host_id.to_owned())
                    .or_default()
                    .entry(agent_id.to_owned())
                    .or_insert(s);
            });
        }
    }

    pub(crate) fn drop_host(&self, host_id: &str) {
        self.by_host.update(|m| {
            m.remove(host_id);
        });
    }

    /// Applies an `agent_update` / `agent_deleted` push's payload. The store is current at once;
    /// what follows it hears of progress at most every [`PROGRESS_MS`], and of news right away.
    pub(crate) fn apply_push(&self, host_id: &str, kind: &str, payload: &Value) {
        let agent = payload.get("agent").filter(|a| a.is_object());
        if let Some(side) = agent.filter(|a| super::side_chats::is_side_chat(a)) {
            // In no list: only its window shows it.
            if let Some(s) = Session::from_entry(side, payload.get("project")) {
                super::side_chats::store().put(s);
            }
            return;
        }
        if let (None, Some(id)) = (agent, payload.get("agentId").and_then(Value::as_str)) {
            super::side_chats::store().gone(id);
        }
        if self.store_push(host_id, kind, payload) {
            self.by_host.notify();
        } else {
            self.notify_progress();
        }
    }

    fn notify_progress(&self) {
        // Unit tests have neither the clock nor timers.
        if cfg!(not(target_arch = "wasm32")) {
            return self.by_host.notify();
        }
        let now = js_sys::Date::now();
        let (last, waiting) = PROGRESS.with(Cell::get);
        // By the clock too: a hidden page's timers may run only once a minute.
        if (now - last).abs() >= PROGRESS_MS {
            PROGRESS.with(|p| p.set((now, waiting)));
            self.by_host.notify();
        } else if !waiting {
            PROGRESS.with(|p| p.set((last, true)));
            let by_host = self.by_host;
            set_timeout(
                move || {
                    PROGRESS.with(|p| p.set((js_sys::Date::now(), false)));
                    by_host.notify();
                },
                std::time::Duration::from_millis(PROGRESS_MS as u64),
            );
        }
    }

    /// Stores a push without notifying; returns whether it is news.
    fn store_push(&self, host_id: &str, kind: &str, payload: &Value) -> bool {
        let agent_id = payload.get("agentId").and_then(Value::as_str);
        let archiving = self.archiving.get_untracked();
        self.by_host
            .try_update_untracked(|m| {
                let mut news = !m.contains_key(host_id);
                let sessions = m.entry(host_id.to_owned()).or_default();
                match (kind, payload.get("kind").and_then(Value::as_str)) {
                    ("agent_deleted", _) | ("agent_update", Some("remove")) => {
                        if let Some(id) = agent_id {
                            news |= sessions.remove(id).is_some();
                        }
                    }
                    ("agent_update", Some("upsert")) => {
                        let Some(agent) = payload.get("agent") else {
                            return news;
                        };
                        let project = payload.get("project");
                        let Some(mut s) = Session::from_entry(agent, project) else {
                            return news;
                        };
                        if s.agent.archived_at.is_some() || archiving.contains(&s.agent.id) {
                            return sessions.remove(&s.agent.id).is_some() || news;
                        }
                        let before = sessions.get(&s.agent.id);
                        if s.project.is_none() && project.is_none() {
                            s.project = before.and_then(|p| p.project.clone());
                        }
                        news |= is_news(before, &s);
                        sessions.insert(s.agent.id.clone(), s);
                    }
                    _ => {}
                }
                news
            })
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn agent(status: &str) -> Value {
        json!({"id":"a1","provider":"claude","cwd":"/x","status":status,"title":null,
               "createdAt":"t","updatedAt":"t","pendingPermissions":[],"capabilities":{}})
    }

    #[test]
    fn buckets() {
        let a = Agent::from_value(&agent("running")).unwrap();
        assert_eq!(bucket_of(&a), Bucket::Working);
        let mut v = agent("idle");
        v["pendingPermissions"] = json!([{"id":"p"}]);
        assert_eq!(bucket_of(&Agent::from_value(&v).unwrap()), Bucket::Needs);
        let mut v = agent("idle");
        v["requiresAttention"] = json!(true);
        v["attentionReason"] = json!("finished");
        assert_eq!(bucket_of(&Agent::from_value(&v).unwrap()), Bucket::Review);
        assert_eq!(
            bucket_of(&Agent::from_value(&agent("error")).unwrap()),
            Bucket::Failed
        );
    }

    #[test]
    fn a_failure_wants_the_user_until_it_is_read() {
        let mut v = agent("error");
        v["requiresAttention"] = json!(true);
        v["attentionReason"] = json!("error");
        assert!(wants_user(&Agent::from_value(&v).unwrap()));
        // What the daemon leaves after `clear_agent_attention`.
        v["requiresAttention"] = json!(false);
        v["attentionReason"] = Value::Null;
        let read = Agent::from_value(&v).unwrap();
        assert!(!wants_user(&read));
        assert_eq!(bucket_of(&read), Bucket::Failed);
        // A question waits until it is answered, read or not.
        let mut v = agent("idle");
        v["pendingPermissions"] = json!([{"id":"p"}]);
        v["requiresAttention"] = json!(false);
        assert!(wants_user(&Agent::from_value(&v).unwrap()));
    }

    #[test]
    fn only_commands_left_is_waiting() {
        let at = "2026-12-30T16:58:00.000Z";
        let waiting = |status: &str, s: u64, t: u64, a: u64| {
            let mut v = agent(status);
            v["backgroundWork"] =
                json!({"subagents": s, "tasks": t, "agents": a, "tasksSince": at});
            waiting_on(&Agent::from_value(&v).unwrap())
        };
        let one = waiting("idle", 0, 1, 0).unwrap();
        assert_eq!(one.text(), "Waiting on a command");
        assert_eq!(one.since.as_deref(), Some(at));
        let two = waiting("idle", 0, 2, 0).unwrap();
        assert_eq!(two.text(), "Waiting on 2 commands");
        // In a turn, done, or with something else at work too.
        assert_eq!(waiting("running", 0, 1, 0), None);
        assert_eq!(waiting("idle", 0, 0, 0), None);
        assert_eq!(waiting("idle", 1, 1, 0), None);
        assert_eq!(waiting("idle", 0, 1, 1), None);
        assert_eq!(waiting("error", 0, 1, 0), None);
    }

    #[test]
    fn background_work_keeps_a_session_working() {
        let bucket = |status: &str, reason: Option<&str>, work: Value| {
            let mut v = agent(status);
            v["backgroundWork"] = work;
            if let Some(reason) = reason {
                v["requiresAttention"] = json!(true);
                v["attentionReason"] = json!(reason);
            }
            bucket_of(&Agent::from_value(&v).unwrap())
        };
        let work = |s: u64, t: u64, a: u64| json!({"subagents": s, "tasks": t, "agents": a});
        for some in [work(1, 0, 0), work(0, 2, 0), work(0, 0, 1)] {
            assert_eq!(bucket("idle", None, some.clone()), Bucket::Working);
            assert_eq!(
                bucket("idle", Some("finished"), some.clone()),
                Bucket::Working
            );
            // What waits on the user still comes first.
            assert_eq!(
                bucket("idle", Some("permission"), some.clone()),
                Bucket::Needs
            );
            assert_eq!(bucket("error", None, some), Bucket::Failed);
        }
        assert_eq!(bucket("idle", None, work(0, 0, 0)), Bucket::Idle);
        assert_eq!(
            bucket("idle", Some("finished"), work(0, 0, 0)),
            Bucket::Review
        );
    }

    fn upsert(id: &str) -> Value {
        let mut a = agent("idle");
        a["id"] = json!(id);
        json!({"kind":"upsert","agentId":id,"agent":a})
    }

    #[test]
    fn optimistic_archive_is_not_resurrected_and_restores_on_failure() {
        let _owner = Owner::new();
        let agents = Agents::init();
        agents.apply_push("h", "agent_update", &upsert("a1"));
        agents.apply_push("h", "agent_update", &upsert("a2"));

        let removed = agents.begin_archive("h", "a1");
        assert!(removed.is_some());
        assert!(agents.get_untracked("h", "a1").is_none());

        // A stale upsert push and a stale list snapshot while the RPC is in flight.
        agents.apply_push("h", "agent_update", &upsert("a1"));
        assert!(agents.get_untracked("h", "a1").is_none());
        let mut snap = HashMap::new();
        for id in ["a1", "a2"] {
            let mut a = agent("idle");
            a["id"] = json!(id);
            snap.insert(id.to_string(), Session::from_entry(&a, None).unwrap());
        }
        agents.replace_host("h", snap);
        assert!(agents.get_untracked("h", "a1").is_none());
        assert!(agents.get_untracked("h", "a2").is_some());

        // Daemon failed: the session comes back.
        agents.end_archive("h", "a1", removed);
        assert!(agents.get_untracked("h", "a1").is_some());
        assert!(agents.archiving.get_untracked().is_empty());
    }

    #[test]
    fn only_progress_waits() {
        let _owner = Owner::new();
        let agents = Agents::init();
        let push = |change: fn(&mut Value)| {
            let mut p = upsert("a1");
            change(&mut p["agent"]);
            agents.store_push("h", "agent_update", &p)
        };
        assert!(push(|_| ()), "a new session");
        assert!(!push(|a| a["updatedAt"] = json!("t2")));
        // Stored at once all the same.
        let at = agents.get_untracked("h", "a1").unwrap().agent.updated_at;
        assert_eq!(at, "t2");
        assert!(push(|a| a["status"] = json!("running")));
        assert!(push(|a| {
            a["status"] = json!("running");
            a["pendingPermissions"] = json!([{"id":"p"}]);
        }));
        let gone = json!({"kind":"remove","agentId":"a1"});
        assert!(agents.store_push("h", "agent_update", &gone));
        assert!(!agents.store_push("h", "agent_update", &gone));
    }

    #[test]
    fn successful_archive_does_not_restore() {
        let _owner = Owner::new();
        let agents = Agents::init();
        agents.apply_push("h", "agent_update", &upsert("a1"));
        let _ = agents.begin_archive("h", "a1");
        agents.end_archive("h", "a1", None);
        assert!(agents.get_untracked("h", "a1").is_none());
        assert!(agents.archiving.get_untracked().is_empty());
    }

    #[test]
    fn archived_sessions_stay_out_of_the_list_and_counts() {
        let owner = Owner::new();
        owner.with(|| {
            let agents = Agents::init();
            let live = Session::from_entry(&agent("running"), None).unwrap();
            let mut v = agent("idle");
            v["id"] = json!("a2");
            v["archivedAt"] = json!("2026-12-01T00:00:00.000Z");
            let archived = Session::from_entry(&v, None).unwrap();
            agents.replace_host(
                "h",
                HashMap::from([("a1".into(), live), ("a2".into(), archived)]),
            );
            let ids: Vec<String> = agents
                .list(Some("h"))
                .into_iter()
                .map(|s| s.agent.id)
                .collect();
            assert_eq!(ids, vec!["a1".to_string()]);
            assert_eq!(agents.buckets(Some("h")).idle, 0);
            assert_eq!(agents.buckets(Some("h")).working, 1);
            // Still reachable for the chat that opened it.
            assert!(agents.get_untracked("h", "a2").is_some());
        });
    }
}
