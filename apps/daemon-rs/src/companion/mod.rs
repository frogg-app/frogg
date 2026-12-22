//! The Companion (`packages/server/src/server/companion/`), native under
//! `FROGG_RS_NATIVE_AGENTS=1`. Node then reports only the plugin gate (in `server_info`);
//! this front owns the model config, the capability, the sessions, the notebook and the
//! durable jobs, in the same files as Node.
#![allow(dead_code)]

pub mod api;
pub mod backend;
pub mod cli;
pub mod codex;
pub mod fillers;
pub mod jobs;
pub mod model;
pub mod notebook;
pub mod orchestrator;
pub mod session;
pub mod text;
pub mod tools;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::broadcast;

use self::jobs::{Jobs, Receipts};
use self::model::{Inputs, ModelConfig};
use self::notebook::Store;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn now_iso() -> String {
    crate::workspaces::worktrees::iso_millis(now_ms())
}

/// The companion message types this front serves.
pub const CLAIMED: [&str; 6] = [
    "companion.session.start.request",
    "companion.session.stop.request",
    "companion.audio.chunk",
    "companion.audio.played",
    "companion.message.send.request",
    "companion.notebook.fetch.request",
];

pub fn claims(message: &Value) -> bool {
    message
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| CLAIMED.contains(&t))
}

/// An agent MCP `tools/call` with no caller (`crate::mcp::call_tool_without_caller`).
pub type McpCall = Arc<dyn Fn(Value) -> jobs::BoxFut<Option<Value>> + Send + Sync>;

const REFRESH_TTL: Duration = Duration::from_secs(15);

/// The resolved model inputs: one snapshot of config, env and CLI sign-in.
#[derive(Clone)]
pub struct Resolved {
    pub model: Arc<ModelConfig>,
    /// The capability before the plugin gate.
    pub base: Value,
    pub native_voice_preview: bool,
}

/// The daemon-scoped half (`CompanionRuntime` in bootstrap.ts).
pub struct Runtime {
    pub home: PathBuf,
    pub hub: Arc<crate::agents::Hub>,
    pub mcp: McpCall,
    pub notebook: Arc<Store>,
    pub jobs: Arc<Jobs>,
    pub receipts: Arc<Receipts>,
    pub fillers: Arc<fillers::FillerBank>,
    resolved: Mutex<Resolved>,
    refreshed: tokio::sync::Mutex<Option<(Instant, Option<String>)>>,
    /// Node's gated capability from the last `server_info` (the plugin gate).
    gate: Mutex<Option<Value>>,
    /// The native plugin service's gate (unlocked, plugin source); it wins over Node's.
    plugin_gate: Mutex<Option<(bool, Option<Value>)>>,
    /// The connection that holds the one conversation (`activeSession`).
    pub active: Mutex<Option<String>>,
    changed: broadcast::Sender<()>,
}

static RUNTIME: OnceLock<Arc<Runtime>> = OnceLock::new();

pub fn runtime() -> Option<Arc<Runtime>> {
    RUNTIME.get().cloned()
}

/// Started once with the native agents hub.
pub fn install(home: &Path, hub: Arc<crate::agents::Hub>, mcp: McpCall) -> Arc<Runtime> {
    RUNTIME
        .get_or_init(|| {
            let rt = Arc::new(Runtime::load(home, hub, mcp));
            rt.spawn_observer();
            rt
        })
        .clone()
}

fn persisted(home: &Path) -> Value {
    crate::voice::config::read_persisted(Some(home))
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn resolve(home: &Path, claude_cli: bool, codex_cli: bool) -> Resolved {
    let persisted = persisted(home);
    let inputs = Inputs {
        persisted: &persisted,
        env: &env,
        claude_cli,
        codex_cli,
    };
    Resolved {
        model: Arc::new(inputs.model_config()),
        base: inputs.capability(),
        native_voice_preview: inputs.native_voice_available(),
    }
}

impl Runtime {
    fn load(home: &Path, hub: Arc<crate::agents::Hub>, mcp: McpCall) -> Self {
        let dir = home.join("companion");
        let runner = tools::subagent_runner(hub.clone(), home.display().to_string());
        Self {
            home: home.to_path_buf(),
            hub,
            mcp,
            notebook: Arc::new(Store::new(home)),
            jobs: Jobs::load(Some(dir.join("jobs.json")), runner),
            receipts: Arc::new(Receipts::load(dir.join("messages.json"))),
            fillers: Arc::new(fillers::FillerBank::new(home)),
            resolved: Mutex::new(resolve(home, false, false)),
            refreshed: tokio::sync::Mutex::new(None),
            gate: Mutex::new(None),
            plugin_gate: Mutex::new(None),
            active: Mutex::new(None),
            changed: broadcast::channel(16).0,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.changed.subscribe()
    }

    pub fn resolved(&self) -> Resolved {
        self.resolved.lock().unwrap().clone()
    }

    /// `companion.refresh`: the CLI probes at most every 15 s, unless the picked model
    /// changed (it should reach the next session, not wait out the cache).
    pub async fn refresh(&self) {
        self.refresh_with(true).await;
    }

    /// The boot probe, before the listener opens: like Node, which resolves the capability
    /// while it starts, the first `server_info` already carries it, so nothing is re-sent.
    pub async fn refresh_at_boot(&self) {
        self.refresh_with(false).await;
    }

    async fn refresh_with(&self, notify: bool) {
        let persisted = persisted(&self.home);
        let model_key = persisted
            .pointer("/features/companion/model")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut slot = self.refreshed.lock().await;
        if let Some((at, key)) = slot.as_ref() {
            if at.elapsed() < REFRESH_TTL && *key == model_key {
                return;
            }
        }
        let (claude, codex) = {
            let inputs = Inputs {
                persisted: &persisted,
                env: &env,
                claude_cli: false,
                codex_cli: false,
            };
            inputs.probes_needed()
        };
        let claude = claude && model::claude_signed_in().await;
        let codex = codex && model::codex_signed_in().await;
        let next = resolve(&self.home, claude, codex);
        *slot = Some((Instant::now(), model_key));
        let changed = {
            let mut current = self.resolved.lock().unwrap();
            let changed = current.base != next.base
                || *current.model != *next.model
                || current.native_voice_preview != next.native_voice_preview;
            *current = next;
            changed
        };
        if changed && notify {
            let _ = self.changed.send(());
        }
    }

    /// The plugin service's word on whether the Companion plugin is active, and where to install
    /// it. Clients hear of a change through a new `server_info`.
    pub fn set_plugin_gate(&self, unlocked: bool, source: Option<Value>) {
        let next = Some((unlocked, source));
        let changed = {
            let mut gate = self.plugin_gate.lock().unwrap();
            let changed = *gate != next;
            *gate = next;
            changed
        };
        if changed {
            let _ = self.changed.send(());
        }
    }

    /// The advertised capability: the plugin lock wins, else this runtime's own.
    pub fn capability(&self) -> Value {
        let base = self.resolved().base;
        if let Some((unlocked, source)) = self.plugin_gate.lock().unwrap().clone() {
            return model::apply_plugin_gate(base, unlocked, source);
        }
        match self.gate.lock().unwrap().as_ref() {
            Some(node) => {
                let locked = node.get("enabled") == Some(&json!(false))
                    && node.get("reason") == Some(&json!(model::PLUGIN_REQUIRED_MESSAGE));
                model::apply_plugin_gate(base, !locked, node.get("plugin").cloned())
            }
            None => base,
        }
    }

    /// `companionDetails`.
    pub fn details(&self) -> Value {
        let resolved = self.resolved();
        let speech = crate::voice::service::shared();
        json!({
            "protocolVersion": 2,
            "conversationControls": true,
            "backend": resolved.model.backend(),
            "model": resolved.model.model(),
            "localSpeechReady": crate::voice::mode::readiness_error(&speech).is_none(),
            "nativeVoicePreview": resolved.native_voice_preview,
        })
    }

    /// Rewrites a `server_info` frame from Node: records its plugin gate, then states this
    /// runtime's capability and details. None for any other frame.
    pub fn patch_server_info(&self, text: &str) -> Option<String> {
        if !text.contains("\"server_info\"") {
            return None;
        }
        let mut frame: Value = serde_json::from_str(text).ok()?;
        let payload = frame.pointer_mut("/message/payload")?;
        if payload.get("status").and_then(Value::as_str) != Some("server_info") {
            return None;
        }
        let capabilities = payload.get_mut("capabilities")?.as_object_mut()?;
        if let Some(node) = capabilities.get("companion") {
            *self.gate.lock().unwrap() = Some(node.clone());
        }
        capabilities.insert("companion".into(), self.capability());
        capabilities.insert("companionDetails".into(), self.details());
        Some(frame.to_string())
    }

    /// Every agent's state feeds the durable jobs (`observeAgent`, with replay).
    fn spawn_observer(self: &Arc<Self>) {
        let rt = self.clone();
        tokio::spawn(async move {
            let mut events = rt.hub.subscribe();
            for snapshot in rt.hub.agent_snapshots() {
                rt.jobs.observe_agent(&snapshot);
            }
            loop {
                match events.recv().await {
                    Ok(event) => {
                        if let Some(snapshot) = rt.hub.agent_snapshot(&event.agent_id) {
                            rt.jobs.observe_agent(&snapshot);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    /// `watchCompanionAgent`: the launcher's running worker becomes a job once.
    pub fn watch_agent(
        self: &Arc<Self>,
        agent_id: String,
        conversation_id: String,
        workspace_id: Option<String>,
    ) -> tokio::task::JoinHandle<()> {
        let rt = self.clone();
        tokio::spawn(async move {
            let mut events = rt.hub.subscribe();
            let check = |rt: &Arc<Runtime>| {
                let Some(agent) = rt
                    .hub
                    .agent_snapshot(&agent_id)
                    .filter(|_| !rt.hub.agent_internal(&agent_id))
                else {
                    return;
                };
                if workspace_id
                    .as_ref()
                    .is_some_and(|w| agent.get("workspaceId").and_then(Value::as_str) != Some(w))
                {
                    return;
                }
                let pending = agent["pendingPermissions"]
                    .as_array()
                    .is_some_and(|p| !p.is_empty());
                if agent["status"] != "running" && !pending {
                    return;
                }
                if rt
                    .jobs
                    .list_running()
                    .iter()
                    .any(|j| j.get("agentId") == Some(&json!(agent_id)))
                {
                    return;
                }
                let mut request = serde_json::Map::new();
                request.insert("kind".into(), json!("agent"));
                request.insert("agentId".into(), json!(agent_id));
                if let Some(ws) = agent.get("workspaceId").filter(|w| w.is_string()) {
                    request.insert("workspaceId".into(), ws.clone());
                }
                request.insert("conversationId".into(), json!(conversation_id));
                request.insert(
                    "label".into(),
                    json!(agent["title"].as_str().unwrap_or("Current task")),
                );
                request.insert(
                    "question".into(),
                    json!(
                        "Report the result of the task already running when Companion was opened."
                    ),
                );
                let jobs = rt.jobs.clone();
                let _ = rt.jobs.start(
                    request,
                    Some(Box::new(move |job_id: String| {
                        Box::pin(async move {
                            jobs.attach_agent(&job_id, &agent);
                            Ok(())
                        })
                    })),
                );
            };
            check(&rt);
            loop {
                match events.recv().await {
                    Ok(event) if event.agent_id == agent_id => check(&rt),
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_only_companion_requests() {
        assert!(claims(&json!({"type":"companion.audio.played","id":"x"})));
        assert!(!claims(&json!({"type":"companion.reply"})));
        assert!(!claims(&json!({"type":"set_voice_mode"})));
    }
}
