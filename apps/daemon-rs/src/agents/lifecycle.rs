//! Agent provider process lifecycle: idle unload, the live-process warning, the process
//! list and unload RPCs, and interrupted-turn resume across a planned daemon restart.
//!
//! An agent is `live` once a turn has started its provider session (a process, or a session
//! on a shared server) and `unloaded` before that and after the session is closed. Unloading
//! keeps the agent: its record, timeline and session id stay, and the next prompt resumes the
//! provider session from the persisted id.
//!
//! config.json:
//! - `daemon.agentProcessIdleUnloadMinutes` (default 0 = off): close an idle agent's
//!   provider session after this long. Idle: no running turn, no pending permission, nothing
//!   queued. Internal agents are never unloaded.
//! - `daemon.agentProcessWarnThreshold` (default 10, 0 = off): when more provider sessions
//!   than this are live, `agent.processes.warning` goes to every client, once per crossing.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::auto_cut::Trigger;
use super::{now, Agent, EventKind, Hub};

pub const DEFAULT_IDLE_UNLOAD_MINUTES: f64 = 0.0;
pub const DEFAULT_WARN_THRESHOLD: u64 = 10;
/// How often idle agents are checked.
const CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// `INTERRUPTED_TURN_MAX_AGE_MS`: an older interrupted turn is not resumed.
pub const INTERRUPTED_TURN_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;
pub const DAEMON_RESTART_INTERRUPT_REASON: &str = "daemon_restart";
/// `INTERRUPTED_TURN_CONTINUATION_PROMPT`.
pub fn continuation_prompt() -> String {
    format!(
        "The {} daemon restarted while you were mid-turn, so your last tool call was killed. \
         Re-check the current state and continue the task where you left off.",
        crate::branding::NAME
    )
}

/// Hub-wide lifecycle state.
#[derive(Default)]
pub struct LifecycleState {
    /// Set while the live count is above the threshold, so the warning goes once per crossing.
    warned: bool,
}

fn daemon_setting(home: &std::path::Path, key: &str) -> Option<Value> {
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(home.join("config.json")).ok()?).ok()?;
    doc.get("daemon")?.get(key).cloned()
}

/// `daemon.agentProcessIdleUnloadMinutes`; 0 or negative turns idle unload off.
pub fn idle_unload_minutes(home: &std::path::Path) -> f64 {
    daemon_setting(home, "agentProcessIdleUnloadMinutes")
        .and_then(|v| v.as_f64())
        .filter(|m| m.is_finite())
        .unwrap_or(DEFAULT_IDLE_UNLOAD_MINUTES)
}

/// `daemon.agentProcessWarnThreshold`; 0 turns the warning off.
pub fn warn_threshold(home: &std::path::Path) -> u64 {
    daemon_setting(home, "agentProcessWarnThreshold")
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| n as u64)
        .unwrap_or(DEFAULT_WARN_THRESHOLD)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(super) fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

impl Hub {
    /// Whether any agent is working, in a turn or in the background (a scheduled daemon update
    /// waits for it).
    pub fn any_running(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.agents.values().any(|a| a.is_working())
    }

    /// Folders of the agents at work, in a turn or in the background.
    pub fn working_cwds(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        let working = state.agents.values().filter(|a| a.is_working());
        working
            .filter_map(|a| a.record.get("cwd")?.as_str().map(str::to_owned))
            .collect()
    }

    /// Folders of the agents that are not archived or still have a process.
    pub fn held_cwds(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        state
            .agents
            .values()
            .filter(|a| {
                a.process_live
                    || a.active_turn.is_some()
                    || !a.record.get("archivedAt").is_some_and(Value::is_string)
            })
            .filter_map(|a| a.record.get("cwd")?.as_str().map(str::to_owned))
            .collect()
    }
}

/// Why an agent cannot be unloaded now, if it cannot.
fn busy_reason(agent: &Agent) -> Option<&'static str> {
    if !agent.process_live {
        return Some("not_live");
    }
    if agent.record.get("internal") == Some(&Value::Bool(true)) {
        return Some("internal");
    }
    if !agent.permissions.is_empty() {
        return Some("pending_permission");
    }
    if agent.in_turn() {
        return Some("running");
    }
    if agent.is_working() {
        return Some("background_work");
    }
    if !agent.queue.is_empty() {
        return Some("queued");
    }
    None
}

impl Hub {
    /// A provider session went live for this agent (a turn is starting).
    pub(super) fn note_process_live(&self, agent: &mut Agent) {
        agent.idle_since_ms = None;
        if !agent.process_live {
            agent.held_provider = None;
            agent.process_live = true;
            agent.process_since_ms = Some(now_ms());
        }
    }

    fn live_count(&self) -> usize {
        let state = self.state.lock().unwrap();
        state.agents.values().filter(|a| a.process_live).count()
    }

    /// Sends `agent.processes.warning` when the live count first goes above the threshold.
    pub(super) fn check_process_threshold(&self) {
        let threshold = warn_threshold(&self.home);
        let live = self.live_count() as u64;
        let mut lc = self.lifecycle.lock().unwrap();
        if threshold == 0 || live <= threshold {
            lc.warned = false;
            return;
        }
        if lc.warned {
            return;
        }
        lc.warned = true;
        drop(lc);
        tracing::warn!(
            live,
            threshold,
            "live agent provider processes above the threshold"
        );
        self.emit(
            "",
            EventKind::All,
            json!({ "type": "agent.processes.warning", "payload": {
                "liveCount": live, "threshold": threshold,
                "idleUnloadMinutes": idle_unload_minutes(&self.home),
            }}),
        );
    }

    /// Closes the provider sessions of idle agents. `only` limits it to those ids;
    /// `min_idle_ms` to agents idle at least that long. Returns (unloaded, skipped with why).
    pub fn unload_idle(
        &self,
        only: Option<&[String]>,
        min_idle_ms: Option<i64>,
        now: i64,
    ) -> (Vec<String>, Vec<(String, &'static str)>) {
        let mut unloaded = Vec::new();
        let mut skipped = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            let ids: Vec<String> = match only {
                Some(ids) => ids.to_vec(),
                None => state
                    .agents
                    .iter()
                    .filter(|(_, a)| a.process_live)
                    .map(|(id, _)| id.clone())
                    .collect(),
            };
            for key in ids {
                let Ok(id) = Self::resolve(&state, &key) else {
                    skipped.push((key, "not_found"));
                    continue;
                };
                let agent = state.agents.get_mut(&id).unwrap();
                let lost = || {
                    self.provider_of(agent)
                        .is_some_and(|p| !p.can_reopen(&id))
                        .then_some("not_resumable")
                };
                if let Some(reason) = busy_reason(agent).or_else(lost) {
                    if only.is_some() {
                        skipped.push((id, reason));
                    }
                    continue;
                }
                if let Some(min) = min_idle_ms {
                    let since = agent
                        .idle_since_ms
                        .or(agent.process_since_ms)
                        .unwrap_or(now);
                    if now - since < min {
                        continue;
                    }
                }
                self.release(agent);
                agent.process_closed();
                self.publish(&mut state, &id);
                unloaded.push(id);
            }
        }
        if !unloaded.is_empty() {
            tracing::info!(count = unloaded.len(), agents = ?unloaded, "unloaded idle agent provider processes");
            self.check_process_threshold();
        }
        (unloaded, skipped)
    }

    /// The live provider sessions, for `agent.processes.list`.
    pub fn live_processes(&self) -> Vec<Value> {
        let state = self.state.lock().unwrap();
        state
            .agents
            .iter()
            .filter(|(_, a)| a.process_live)
            .map(|(id, a)| {
                let provider = a.str("provider").unwrap_or("");
                let pid = self.provider_of(a).and_then(|p| p.process_id(id));
                json!({
                    "agentId": id,
                    "provider": provider,
                    "title": a.record.get("title").cloned().unwrap_or(Value::Null),
                    "status": a.status,
                    "liveSince": a.process_since_ms.map(iso),
                    "idleSince": a.idle_since_ms.map(iso),
                    "pid": pid,
                    "memoryBytes": pid.and_then(super::procs::rss_bytes),
                    "unloadable": busy_reason(a).is_none(),
                })
            })
            .collect()
    }

    pub(super) fn processes_list_reply(&self, request_id: &str) -> Value {
        let processes = self.live_processes();
        json!({ "type": "agent.processes.list.response", "payload": {
            "requestId": request_id,
            "liveCount": processes.len(),
            "processes": processes,
            "threshold": warn_threshold(&self.home),
            "idleUnloadMinutes": idle_unload_minutes(&self.home),
            "error": null,
        }})
    }

    pub(super) fn processes_unload_reply(&self, message: &Value, request_id: &str) -> Value {
        let only: Option<Vec<String>> =
            message.get("agentIds").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });
        let (unloaded, skipped) = self.unload_idle(only.as_deref(), None, now_ms());
        json!({ "type": "agent.processes.unload_idle.response", "payload": {
            "requestId": request_id,
            "unloaded": unloaded,
            "skipped": skipped.iter().map(|(id, reason)| json!({ "agentId": id, "reason": reason }))
                .collect::<Vec<_>>(),
            "error": null,
        }})
    }

    /// Unloads idle agents past `daemon.agentProcessIdleUnloadMinutes`, reading it each pass.
    pub fn spawn_process_lifecycle(self: &Arc<Self>) {
        let hub = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(CHECK_INTERVAL).await;
                let Some(h) = hub.upgrade() else { return };
                let minutes = idle_unload_minutes(&h.home);
                if minutes > 0.0 {
                    h.unload_idle(None, Some((minutes * 60_000.0) as i64), now_ms());
                }
            }
        });
    }

    // ---- planned restarts ---------------------------------------------------

    /// Flags every agent with a turn in flight (`interruptedTurn`), so the next daemon
    /// continues it. Called on a planned stop (signal, CLI stop, update). Returns the ids.
    pub fn mark_interrupted_turns(&self) -> Vec<String> {
        let at = now();
        let mut marked = Vec::new();
        let mut state = self.state.lock().unwrap();
        for (id, agent) in state.agents.iter_mut() {
            // Its sub-agents stop with the daemon, and it would wait for them for ever.
            let mid_turn = agent.in_turn() || agent.has_running_subagents();
            let has_session = agent
                .record
                .get("persistence")
                .and_then(|p| p.get("sessionId"))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            if !mid_turn || !has_session || agent.record.get("internal") == Some(&Value::Bool(true))
            {
                continue;
            }
            agent.record.insert(
                "interruptedTurn".into(),
                json!({ "at": at, "reason": DAEMON_RESTART_INTERRUPT_REASON }),
            );
            self.persist(agent);
            marked.push(id.clone());
        }
        if !marked.is_empty() {
            tracing::info!(agents = ?marked, "marked mid-turn agents for resume on restart");
        }
        marked
    }

    /// `resumeInterruptedAgents`: clears each `interruptedTurn` flag and, when it is at most
    /// a day old and the agent is neither archived nor internal, prompts it to continue once
    /// its history is loaded. The flag is cleared before prompting, so a crash loop cannot
    /// re-prompt forever.
    pub async fn resume_interrupted(self: &Arc<Self>, now: i64) -> Vec<String> {
        let mut due = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            for (id, agent) in state.agents.iter_mut() {
                let Some(flag) = agent.record.get("interruptedTurn") else {
                    continue;
                };
                let at = flag
                    .get("at")
                    .and_then(Value::as_str)
                    .and_then(super::idle::parse_iso_ms);
                let archived = agent.record.get("archivedAt").is_some_and(|v| !v.is_null());
                let internal = agent.record.get("internal") == Some(&Value::Bool(true));
                let fresh = at.is_some_and(|at| {
                    now - at <= INTERRUPTED_TURN_MAX_AGE_MS && now - at >= -60_000
                });
                if fresh && !archived && !internal {
                    due.push(id.clone());
                } else {
                    agent.record.remove("interruptedTurn");
                    self.persist(agent);
                }
            }
        }
        // Together, so one provider that does not answer holds up only its own agents.
        let resumed = due.into_iter().map(|id| self.resume_turn(id));
        futures_util::future::join_all(resumed)
            .await
            .into_iter()
            .flatten()
            .collect()
    }

    async fn resume_turn(self: &Arc<Self>, id: String) -> Option<String> {
        self.ensure_history(&id).await;
        let interrupted_at = {
            let state = self.state.lock().unwrap();
            let flag = state.agents.get(&id)?.record.get("interruptedTurn")?;
            flag["at"].as_str().and_then(super::idle::parse_iso_ms)
        };
        self.auto_clean_cut(&id, interrupted_at, Trigger::DaemonRestart)
            .await;
        {
            let mut state = self.state.lock().unwrap();
            let agent = state.agents.get_mut(&id)?;
            // Gone when a prompt sent meanwhile already started a turn.
            agent.record.remove("interruptedTurn")?;
            self.persist(agent);
        }
        match self.send_system(&id, &continuation_prompt(), true) {
            Ok(_) => {
                tracing::info!(agent = %id, "resumed agent interrupted by daemon restart");
                Some(id)
            }
            Err(error) => {
                tracing::warn!(agent = %id, %error, "interrupted-turn resume failed");
                None
            }
        }
    }
}

/// `FROGG_RESUME_INTERRUPTED_TURNS=0` turns resume off (a dev daemon sharing provider
/// sessions with the real one must never drive them).
pub fn resume_enabled() -> bool {
    std::env::var(crate::branding::env_key("RESUME_INTERRUPTED_TURNS")).as_deref() != Ok("0")
}

#[cfg(test)]
mod tests {
    use super::super::provider::{self, Provider, ProviderEvent, TurnInput};
    use super::super::{Conn, ConnRef};
    use super::*;
    use std::sync::Mutex;
    use tokio::sync::{mpsc, oneshot, watch};

    #[test]
    fn iso_round_trips_with_parse() {
        let ms = 1_797_416_430_456;
        assert_eq!(iso(ms), "2026-12-16T10:20:30.456Z");
        assert_eq!(super::super::idle::parse_iso_ms(&iso(ms)), Some(ms));
    }

    /// Turns: "block" runs until canceled, "ask" waits on a permission, else completes.
    #[derive(Default)]
    struct Lc {
        prompts: Mutex<Vec<(String, String)>>,
        closed: Mutex<Vec<String>>,
        configured: Mutex<Vec<Value>>,
    }

    impl Provider for Lc {
        fn id(&self) -> &str {
            "lc"
        }
        fn persistence_handle(&self, agent_id: &str) -> Option<Value> {
            Some(json!({ "provider": "lc", "sessionId": format!("s-{agent_id}") }))
        }
        fn configure(&self, _agent_id: &str, changes: Value) -> provider::BoxValue {
            self.configured.lock().unwrap().push(changes.clone());
            Box::pin(async move {
                if changes["modeId"] == "nope" {
                    return Err("Invalid mode".into());
                }
                if changes["modeId"] == "slow" {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    return Err("No answer".into());
                }
                Ok(Value::Null)
            })
        }
        fn close(&self, agent_id: &str) -> provider::BoxResult {
            self.closed.lock().unwrap().push(agent_id.to_string());
            Box::pin(async { Ok(()) })
        }
        fn run_turn(
            &self,
            input: TurnInput,
            out: mpsc::Sender<ProviderEvent>,
            mut cancel: watch::Receiver<bool>,
        ) -> provider::BoxFut {
            self.prompts
                .lock()
                .unwrap()
                .push((input.prompt.clone(), input.session_id.clone()));
            Box::pin(async move {
                if input.prompt == "block" {
                    let _ = cancel.wait_for(|c| *c).await;
                    let _ = out
                        .send(ProviderEvent::Stream(
                            json!({ "type": "turn_canceled", "reason": "interrupted" }),
                        ))
                        .await;
                    return;
                }
                if input.prompt == "ask" {
                    let (reply, answer) = oneshot::channel();
                    let request = json!({ "id": "p1", "kind": "tool", "name": "Bash" });
                    let _ = out.send(ProviderEvent::Permission { request, reply }).await;
                    tokio::select! {
                        _ = answer => {}
                        _ = cancel.wait_for(|c| *c) => {}
                    }
                }
                let _ = out
                    .send(ProviderEvent::Stream(json!({ "type": "turn_completed" })))
                    .await;
            })
        }
    }

    fn home() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-lifecycle-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn conn() -> ConnRef {
        Arc::new(Mutex::new(Conn::default()))
    }

    async fn call(hub: &Arc<Hub>, message: Value) -> Value {
        let mut frames = hub.handle(&message, &conn()).await;
        frames.remove(0)["message"].clone()
    }

    async fn agent(hub: &Arc<Hub>, cwd: &std::path::Path) -> String {
        let reply = call(
            hub,
            json!({ "type": "create_agent_request", "requestId": "c",
                "config": { "provider": "lc", "cwd": cwd.to_str().unwrap() } }),
        )
        .await;
        reply["payload"]["agentId"].as_str().unwrap().to_string()
    }

    async fn send(hub: &Arc<Hub>, id: &str, text: &str) {
        let r = call(
            hub,
            json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id, "text": text }),
        )
        .await;
        assert_eq!(r["payload"]["accepted"], true, "{r}");
    }

    async fn settle(hub: &Arc<Hub>, id: &str) {
        let r = call(
            hub,
            json!({ "type": "wait_for_finish_request", "requestId": "w", "agentId": id, "timeoutMs": 5000 }),
        )
        .await;
        assert_eq!(r["payload"]["status"], "idle", "{r}");
    }

    async fn until(mut check: impl FnMut() -> bool) {
        for _ in 0..200 {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("condition not reached");
    }

    async fn process_state(hub: &Arc<Hub>, id: &str) -> Value {
        let r = call(
            hub,
            json!({ "type": "fetch_agent_request", "requestId": "f", "agentId": id }),
        )
        .await;
        r["payload"]["agent"]["processState"].clone()
    }

    #[tokio::test]
    async fn attachments_reach_the_provider_on_create_and_send() {
        let home = home();
        let provider = Arc::new(Lc::default());
        let hub = Hub::load_with(&home, vec![provider.clone()]);
        let file = json!([{ "type": "uploaded_file", "id": "u", "fileName": "a.txt",
            "mimeType": "text/plain", "size": 1, "path": "/p/a.txt" }]);
        // No typed text: the attachment alone starts the turn.
        let reply = call(
            &hub,
            json!({ "type": "create_agent_request", "requestId": "c", "attachments": file,
                "config": { "provider": "lc", "cwd": home.to_str().unwrap() } }),
        )
        .await;
        let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
        settle(&hub, &id).await;
        call(
            &hub,
            json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id,
                "text": "read it", "attachments": file }),
        )
        .await;
        settle(&hub, &id).await;
        let rendered = "Uploaded file: a.txt\nPath: /p/a.txt\nMIME: text/plain\nSize: 1 bytes";
        let sent: Vec<String> = provider
            .prompts
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.0.clone())
            .collect();
        assert_eq!(
            sent,
            [rendered.to_string(), format!("read it\n\n{rendered}")]
        );
        std::fs::remove_dir_all(home).ok();
    }

    #[tokio::test]
    async fn changed_settings_are_applied_to_the_live_session() {
        let home = home();
        let lc = Arc::new(Lc::default());
        let hub = Hub::load_with(&home, vec![lc.clone()]);
        let id = agent(&hub, &home).await;
        let set = |mode: &str| {
            json!({ "type": "set_agent_mode_request", "requestId": "m", "agentId": id,
                "modeId": mode })
        };
        // No session yet: the stored mode is enough.
        assert_eq!(
            call(&hub, set("bypassPermissions")).await["payload"]["accepted"],
            true
        );
        assert!(lc.configured.lock().unwrap().is_empty());
        send(&hub, &id, "block").await;
        until(|| !lc.prompts.lock().unwrap().is_empty()).await;

        assert_eq!(call(&hub, set("plan")).await["payload"]["accepted"], true);
        call(
            &hub,
            json!({ "type": "agent.config.apply.request", "requestId": "a", "agentId": id,
                "config": { "modelId": "m2", "thinkingOptionId": null,
                    "featureValues": { "fast": true } } }),
        )
        .await;
        assert_eq!(
            *lc.configured.lock().unwrap(),
            [
                json!({ "modeId": "plan" }),
                json!({ "model": "m2", "thinkingOptionId": null, "featureValues": { "fast": true } }),
            ]
        );
        // Refused by the session: the request fails and the stored mode goes back.
        let refused = call(&hub, set("nope")).await;
        assert_eq!(refused["payload"]["accepted"], false);
        assert_eq!(refused["payload"]["error"], "Invalid mode");
        let config = hub.state.lock().unwrap().agents[&id].record["config"].clone();
        assert_eq!(config["modeId"], "plan");
        assert_eq!(config["model"], "m2");
        std::fs::remove_dir_all(home).ok();
    }

    #[tokio::test]
    async fn an_unconfirmed_mode_is_not_shown() {
        let home = home();
        let lc = Arc::new(Lc::default());
        let hub = Hub::load_with(&home, vec![lc.clone()]);
        let id = agent(&hub, &home).await;
        let set = |mode: &str| {
            json!({ "type": "set_agent_mode_request", "requestId": "m", "agentId": id,
                "modeId": mode })
        };
        let shown = || {
            let state = hub.state.lock().unwrap();
            hub.snapshot(&state.agents[&id])["currentModeId"].clone()
        };
        call(&hub, set("ask")).await;
        send(&hub, &id, "block").await;
        until(|| !lc.prompts.lock().unwrap().is_empty()).await;
        // Two changes the session refuses, one on top of the other.
        let (a, b) = (set("slow"), set("nope"));
        let first = call(&hub, a);
        let second = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(shown(), "ask");
            let refused = call(&hub, b).await;
            assert_eq!(shown(), "ask");
            refused
        };
        let (first, second) = tokio::join!(first, second);
        assert_eq!(first["payload"]["accepted"], false);
        assert_eq!(second["payload"]["accepted"], false);
        let stored = |hub: &Hub| hub.state.lock().unwrap().agents[&id].record["config"].clone();
        assert_eq!(stored(&hub)["modeId"], "ask");
        assert_eq!(shown(), "ask");
        call(&hub, set("plan")).await;
        assert_eq!(shown(), "plan");
        std::fs::remove_dir_all(home).ok();
    }

    #[tokio::test]
    async fn the_mode_before_plan_mode_is_known_without_a_session() {
        let home = home();
        let hub = Hub::load_with(&home, vec![Arc::new(Lc::default())]);
        let id = agent(&hub, &home).await;
        let set = |mode: &str| {
            json!({ "type": "set_agent_mode_request", "requestId": "m", "agentId": id,
                "modeId": mode })
        };
        let before = || {
            let state = hub.state.lock().unwrap();
            hub.launch_input(&state.agents[&id], &id).mode_before_plan
        };
        call(&hub, set("plan")).await;
        assert_eq!(before(), None);
        for mode in ["bypassPermissions", "plan", "plan"] {
            call(&hub, set(mode)).await;
        }
        assert_eq!(before().as_deref(), Some("bypassPermissions"));
        std::fs::remove_dir_all(home).ok();
    }

    #[tokio::test]
    async fn idle_unload_closes_the_session_and_the_next_prompt_resumes_it() {
        let home = home();
        let lc = Arc::new(Lc::default());
        let hub = Hub::load_with(&home, vec![lc.clone()]);
        let id = agent(&hub, &home).await;
        assert_eq!(process_state(&hub, &id).await, "unloaded");
        send(&hub, &id, "hello").await;
        settle(&hub, &id).await;
        assert_eq!(process_state(&hub, &id).await, "live");

        // Not idle long enough yet.
        let (none, _) = hub.unload_idle(None, Some(60_000), now_ms());
        assert!(none.is_empty());
        let (unloaded, _) = hub.unload_idle(None, Some(60_000), now_ms() + 61_000);
        assert_eq!(unloaded, vec![id.clone()]);
        until(|| lc.closed.lock().unwrap().contains(&id)).await;
        assert_eq!(process_state(&hub, &id).await, "unloaded");
        let tl = call(
            &hub,
            json!({ "type": "fetch_agent_timeline_request", "requestId": "t", "agentId": id }),
        )
        .await;
        assert!(
            !tl["payload"]["entries"].as_array().unwrap().is_empty(),
            "timeline kept"
        );

        send(&hub, &id, "again").await;
        settle(&hub, &id).await;
        let prompts = lc.prompts.lock().unwrap().clone();
        assert_eq!(
            prompts[1],
            ("again".to_string(), format!("s-{id}")),
            "resumed the same session"
        );
        assert_eq!(process_state(&hub, &id).await, "live");
        std::fs::remove_dir_all(home).ok();
    }

    #[tokio::test]
    async fn idle_unload_config_key_defaults_and_off() {
        let home = home();
        assert_eq!(idle_unload_minutes(&home), DEFAULT_IDLE_UNLOAD_MINUTES);
        assert_eq!(warn_threshold(&home), DEFAULT_WARN_THRESHOLD);
        std::fs::write(
            home.join("config.json"),
            r#"{"daemon":{"agentProcessIdleUnloadMinutes":0,"agentProcessWarnThreshold":3}}"#,
        )
        .unwrap();
        assert_eq!(idle_unload_minutes(&home), 0.0);
        assert_eq!(warn_threshold(&home), 3);
        std::fs::remove_dir_all(home).ok();
    }

    #[tokio::test]
    async fn warning_goes_out_once_when_live_processes_pass_the_threshold() {
        let home = home();
        std::fs::write(
            home.join("config.json"),
            r#"{"daemon":{"agentProcessWarnThreshold":1}}"#,
        )
        .unwrap();
        let lc = Arc::new(Lc::default());
        let hub = Hub::load_with(&home, vec![lc.clone()]);
        let mut events = hub.subscribe();
        let warnings = |events: &mut tokio::sync::broadcast::Receiver<Arc<super::super::Event>>| {
            let mut found = Vec::new();
            while let Ok(e) = events.try_recv() {
                let frame: Value = serde_json::from_str(&e.frame).unwrap();
                if frame["message"]["type"] == "agent.processes.warning" {
                    assert_eq!(e.kind, EventKind::All);
                    found.push(frame["message"]["payload"].clone());
                }
            }
            found
        };
        let a = agent(&hub, &home).await;
        send(&hub, &a, "hi").await;
        settle(&hub, &a).await;
        assert!(
            warnings(&mut events).is_empty(),
            "one live process is at the threshold"
        );
        let b = agent(&hub, &home).await;
        send(&hub, &b, "hi").await;
        settle(&hub, &b).await;
        let w = warnings(&mut events);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0]["liveCount"], 2);
        assert_eq!(w[0]["threshold"], 1);
        // Still above: no repeat.
        send(&hub, &b, "again").await;
        settle(&hub, &b).await;
        assert!(warnings(&mut events).is_empty());
        std::fs::remove_dir_all(home).ok();
    }

    #[tokio::test]
    async fn unload_rpc_skips_busy_agents_and_list_reports_them() {
        let home = home();
        let lc = Arc::new(Lc::default());
        let hub = Hub::load_with(&home, vec![lc.clone()]);
        let idle = agent(&hub, &home).await;
        send(&hub, &idle, "hi").await;
        settle(&hub, &idle).await;
        let running = agent(&hub, &home).await;
        send(&hub, &running, "block").await;
        let asking = agent(&hub, &home).await;
        send(&hub, &asking, "ask").await;
        until(|| {
            let state = hub.state.lock().unwrap();
            !state.agents[&asking].permissions.is_empty() && state.agents[&running].process_live
        })
        .await;

        let list = call(
            &hub,
            json!({ "type": "agent.processes.list.request", "requestId": "l" }),
        )
        .await;
        assert_eq!(list["type"], "agent.processes.list.response");
        assert_eq!(list["payload"]["requestId"], "l");
        assert_eq!(list["payload"]["liveCount"], 3, "{list}");
        let unloadable: Vec<_> = list["payload"]["processes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["unloadable"] == true)
            .map(|p| p["agentId"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(unloadable, vec![idle.clone()]);

        let named = call(
            &hub,
            json!({ "type": "agent.processes.unload_idle.request", "requestId": "u",
                "agentIds": [running, asking, "nope"] }),
        )
        .await;
        assert_eq!(named["payload"]["unloaded"], json!([]));
        assert_eq!(
            named["payload"]["skipped"],
            json!([{ "agentId": running, "reason": "running" },
                   { "agentId": asking, "reason": "pending_permission" },
                   { "agentId": "nope", "reason": "not_found" }])
        );
        let all = call(
            &hub,
            json!({ "type": "agent.processes.unload_idle.request", "requestId": "u2" }),
        )
        .await;
        assert_eq!(all["payload"]["unloaded"], json!([idle]));
        assert_eq!(all["payload"]["error"], Value::Null);
        // The running turn was never touched.
        assert_eq!(hub.state.lock().unwrap().agents[&running].status, "running");
        until(|| lc.closed.lock().unwrap().len() == 1).await;
        assert_eq!(*lc.closed.lock().unwrap(), vec![idle]);
        call(
            &hub,
            json!({ "type": "cancel_agent_request", "requestId": "x", "agentId": running }),
        )
        .await;
        std::fs::remove_dir_all(home).ok();
    }

    #[tokio::test]
    async fn a_planned_restart_resumes_the_interrupted_turn() {
        let home = home();
        let lc = Arc::new(Lc::default());
        let hub = Hub::load_with(&home, vec![lc.clone()]);
        let busy = agent(&hub, &home).await;
        // A first turn persists the session id; the second is in flight at the stop.
        send(&hub, &busy, "hello").await;
        settle(&hub, &busy).await;
        send(&hub, &busy, "block").await;
        let quiet = agent(&hub, &home).await;
        send(&hub, &quiet, "hello").await;
        settle(&hub, &quiet).await;
        until(|| hub.state.lock().unwrap().agents[&busy].status == "running").await;
        assert_eq!(hub.mark_interrupted_turns(), vec![busy.clone()]);
        drop(hub);

        // The next daemon: same home, a fresh hub.
        let lc2 = Arc::new(Lc::default());
        let hub2 = Hub::load_with(&home, vec![lc2.clone()]);
        assert!(hub2.state.lock().unwrap().agents[&busy]
            .record
            .contains_key("interruptedTurn"));
        assert_eq!(hub2.resume_interrupted(now_ms()).await, vec![busy.clone()]);
        settle(&hub2, &busy).await;
        let prompts = lc2.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].0, continuation_prompt());
        assert_eq!(prompts[0].1, format!("s-{busy}"));
        // The flag is cleared on disk, so a third start does not resume again.
        let hub3 = Hub::load_with(&home, vec![Arc::new(Lc::default())]);
        assert!(hub3.resume_interrupted(now_ms()).await.is_empty());
        std::fs::remove_dir_all(home).ok();
    }

    /// Assigns its own session ids, like Claude: reports one, then runs until canceled.
    struct Assigning;

    impl Provider for Assigning {
        fn id(&self) -> &str {
            "assigning"
        }
        fn assigns_session_id(&self) -> bool {
            true
        }
        fn run_turn(
            &self,
            _input: TurnInput,
            out: mpsc::Sender<ProviderEvent>,
            mut cancel: watch::Receiver<bool>,
        ) -> provider::BoxFut {
            Box::pin(async move {
                let started = json!({ "type": "thread_started", "sessionId": "real-1" });
                let _ = out.send(ProviderEvent::Stream(started)).await;
                let _ = cancel.wait_for(|c| *c).await;
            })
        }
    }

    #[tokio::test]
    async fn a_restart_during_the_first_turn_keeps_the_session() {
        let home = home();
        let hub = Hub::load_with(&home, vec![Arc::new(Assigning)]);
        let reply = call(
            &hub,
            json!({ "type": "create_agent_request", "requestId": "c", "initialPrompt": "go",
                "config": { "provider": "assigning", "cwd": home.to_str().unwrap() } }),
        )
        .await;
        let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
        let session =
            |hub: &Arc<Hub>| hub.state.lock().unwrap().agents[&id].record["persistence"].clone();
        until(|| session(&hub).is_object()).await;
        // On disk already, so a crash keeps it too.
        let crashed = Hub::load_with(&home, vec![Arc::new(Assigning)]);
        let handle = session(&crashed);
        assert_eq!(handle["sessionId"], "real-1");
        assert_eq!(handle["metadata"]["cwd"], home.to_str().unwrap());
        assert_eq!(hub.mark_interrupted_turns(), vec![id.clone()]);
        std::fs::remove_dir_all(home).ok();
    }

    #[tokio::test]
    async fn a_stale_interrupted_turn_is_cleared_but_not_resumed() {
        let home = home();
        let lc = Arc::new(Lc::default());
        let hub = Hub::load_with(&home, vec![lc.clone()]);
        let id = agent(&hub, &home).await;
        send(&hub, &id, "hello").await;
        settle(&hub, &id).await;
        send(&hub, &id, "block").await;
        until(|| hub.state.lock().unwrap().agents[&id].status == "running").await;
        hub.mark_interrupted_turns();
        drop(hub);
        let hub2 = Hub::load_with(&home, vec![Arc::new(Lc::default())]);
        let later = now_ms() + INTERRUPTED_TURN_MAX_AGE_MS + 60_000;
        assert!(hub2.resume_interrupted(later).await.is_empty());
        assert!(!hub2.state.lock().unwrap().agents[&id]
            .record
            .contains_key("interruptedTurn"));
        std::fs::remove_dir_all(home).ok();
    }
}
