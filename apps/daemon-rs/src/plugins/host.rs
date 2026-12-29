//! The JS plugin host (`packages/server/src/server/plugins/plugin-host.ts`), spawned by the
//! front under `FROGG_RS_NATIVE_PLUGINS` and spoken to over newline JSON-RPC on stdio. Every
//! `plugins.*` session request goes to it; its `plugins.changed`, `plugins.notify` and
//! `plugins.event` notifications are broadcast to every connection. The host is started at
//! boot (installed plugins activate without a client), restarted after it exits with a
//! backoff, and stopped with the front.
//!
//! Found through `FROGG_RS_PLUGIN_HOST` (the built `plugin-host.js`, or a test fake) and
//! `FROGG_RS_NODE` (`FROGG_RS_PLUGIN_HOST_NODE` overrides it), or next to the supervised worker (`dist/server/server/plugins/`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::agents::rpc::{Incoming, Launch, RpcProcess};

/// Installs download and unpack inside one request; leave room for a slow repo.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
const RESTART_BACKOFF: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct HostLaunch {
    pub node: PathBuf,
    pub script: PathBuf,
}

static SUPERVISED: OnceLock<HostLaunch> = OnceLock::new();

/// Called by `main` when it supervises the worker.
pub fn set_supervised(node: PathBuf, worker: &Path) {
    let script = worker
        .parent()
        .map(|dir| dir.join("plugins").join("plugin-host.js"));
    if let Some(script) = script.filter(|s| s.exists()) {
        let _ = SUPERVISED.set(HostLaunch { node, script });
    }
}

pub fn launch() -> Option<HostLaunch> {
    if let Ok(script) = std::env::var("FROGG_RS_PLUGIN_HOST") {
        // A test harness runs the TypeScript source through its own loader (tsx).
        let node = std::env::var("FROGG_RS_PLUGIN_HOST_NODE")
            .or_else(|_| std::env::var("FROGG_RS_NODE"))
            .unwrap_or_else(|_| "node".into());
        return Some(HostLaunch {
            node: node.into(),
            script: script.into(),
        });
    }
    SUPERVISED.get().cloned()
}

pub struct PluginHost {
    launch: HostLaunch,
    frogg_home: PathBuf,
    slot: tokio::sync::Mutex<Option<Arc<RpcProcess>>>,
    last_start: Mutex<Option<Instant>>,
    stopping: std::sync::atomic::AtomicBool,
    /// Session messages (`plugins.changed` and friends) for every connection.
    events: broadcast::Sender<Value>,
    services: OnceLock<super::bridge::Services>,
    /// The host asked for agent frames (a plugin subscribed); off until then.
    watch_agents: std::sync::atomic::AtomicBool,
    watch_todos: std::sync::atomic::AtomicBool,
    /// Tokens of the providers and environments plugins in this host registered.
    registered: Mutex<std::collections::BTreeSet<String>>,
    /// Host calls the owning service answers first (`plugins.claim`, `features.report`);
    /// `None` from it falls through to the bridge.
    intercept: OnceLock<Intercept>,
}

/// Answers a host call before the bridge does; `None` passes it on.
pub type Intercept = Arc<
    dyn Fn(String, Value) -> futures_util::future::BoxFuture<'static, Option<Value>> + Send + Sync,
>;

impl PluginHost {
    pub fn new(launch: HostLaunch, frogg_home: &Path) -> Arc<Self> {
        Arc::new(Self {
            launch,
            frogg_home: frogg_home.to_path_buf(),
            slot: tokio::sync::Mutex::new(None),
            last_start: Mutex::new(None),
            stopping: Default::default(),
            events: broadcast::channel(256).0,
            services: OnceLock::new(),
            watch_agents: Default::default(),
            watch_todos: Default::default(),
            registered: Default::default(),
            intercept: OnceLock::new(),
        })
    }

    /// The services host calls are answered from; set once, before `start`. Starts forwarding
    /// agent frames (when the host watches) and attention to the host.
    pub fn set_services(self: &Arc<Self>, services: super::bridge::Services) {
        let hub = services.agents.clone();
        if self.services.set(services).is_err() {
            return;
        }
        let Some(hub) = hub else { return };
        let me = Arc::downgrade(self);
        let mut frames = hub.subscribe();
        tokio::spawn(async move {
            loop {
                let event = match frames.recv().await {
                    Ok(e) => e,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return,
                };
                let Some(me) = me.upgrade() else { return };
                if !me.watch_agents.load(std::sync::atomic::Ordering::Relaxed)
                    || event.kind == crate::agents::EventKind::Subagents
                {
                    continue;
                }
                let Some(p) = me.current().await else {
                    continue;
                };
                for frame in event.frames() {
                    if let Ok(frame) = serde_json::from_str::<Value>(frame) {
                        let _ = p.notify("agents.frame", json!({ "frame": frame })).await;
                    }
                }
            }
        });
        let me = Arc::downgrade(self);
        let mut attention = hub.attention();
        tokio::spawn(async move {
            while let Some(a) = crate::agents::next_user_attention(&mut attention).await {
                let Some(me) = me.upgrade() else { return };
                if let Some(p) = me.current().await {
                    let message = if a.reason == "permission" {
                        None
                    } else {
                        a.last_message
                    };
                    let active = me
                        .services
                        .get()
                        .is_some_and(|s| s.client_active(&a.agent_id));
                    let _ = p
                        .notify(
                            "attention",
                            json!({ "agentId": a.agent_id, "reason": a.reason,
                                "message": message, "clientActive": active }),
                        )
                        .await;
                }
            }
        });
    }

    async fn current(&self) -> Option<Arc<RpcProcess>> {
        self.slot.lock().await.clone()
    }

    /// Long-polls to-do changes for the host once it subscribes.
    fn watch_todos(self: &Arc<Self>) {
        if self
            .watch_todos
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut after = Value::Null;
            loop {
                let Some(host) = me.upgrade() else { return };
                let Some(svc) = host.services.get().cloned() else {
                    return;
                };
                let reply =
                    super::bridge::answer(&svc, "todos.changes", &json!({ "after": after })).await;
                let Some(result) = reply.get("result") else {
                    drop(host);
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                };
                after = result.get("seq").cloned().unwrap_or(Value::Null);
                let changes = result.get("changes").and_then(Value::as_array).cloned();
                if let (Some(p), Some(changes)) = (host.current().await, changes) {
                    for change in changes {
                        let _ = p.notify("todos.change", change).await;
                    }
                }
            }
        });
    }

    pub fn set_intercept(&self, f: Intercept) {
        let _ = self.intercept.set(f);
    }

    /// Whether the host process is up now.
    pub async fn running(&self) -> bool {
        self.slot.lock().await.is_some()
    }

    /// A host method (`sync`, `maintenance`, `session`), starting the host when it is down.
    pub async fn call(self: &Arc<Self>, method: &str, params: Value) -> Result<Value, String> {
        let p = self.process().await?;
        p.request(method, params, Some(REQUEST_TIMEOUT)).await
    }

    /// Like `call`, but only when the host is already up.
    pub async fn call_if_running(
        &self,
        method: &str,
        params: Value,
    ) -> Option<Result<Value, String>> {
        let p = self.current().await?;
        Some(p.request(method, params, Some(REQUEST_TIMEOUT)).await)
    }

    async fn host_call(self: &Arc<Self>, method: &str, params: &Value) -> Value {
        if let Some(f) = self.intercept.get() {
            if let Some(v) = f(method.to_string(), params.clone()).await {
                return v;
            }
        }
        let svc = self.services.get().cloned().unwrap_or_default();
        match method {
            "host.availability" => json!({ "result": super::bridge::availability(&svc) }),
            "agents.watch" => {
                self.watch_agents
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                json!({ "result": {} })
            }
            "todos.watch" => {
                self.watch_todos();
                json!({ "result": {} })
            }
            "providers.register" | "environment.register" => {
                if let Some(token) = params.get("token").and_then(Value::as_str) {
                    self.registered.lock().unwrap().insert(token.to_string());
                }
                super::bridge::answer(&svc, method, params).await
            }
            _ => super::bridge::answer(&svc, method, params).await,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    /// Starts the host now so installed plugins activate without waiting for a client.
    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.process().await {
                tracing::warn!(error = %e, "plugin host failed to start");
            }
        });
    }

    async fn process(self: &Arc<Self>) -> Result<Arc<RpcProcess>, String> {
        let mut slot = self.slot.lock().await;
        if let Some(p) = slot.as_ref() {
            return Ok(p.clone());
        }
        if self.stopping.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("Plugins are stopping".into());
        }
        let wait = self
            .last_start
            .lock()
            .unwrap()
            .map(|at| RESTART_BACKOFF.saturating_sub(at.elapsed()))
            .unwrap_or_default();
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        *self.last_start.lock().unwrap() = Some(Instant::now());
        let spec = Launch {
            command: self.launch.node.to_string_lossy().into_owned(),
            args: vec![self.launch.script.to_string_lossy().into_owned()],
            cwd: self
                .launch
                .script
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(".")),
            env: vec![(
                "FROGG_HOME".into(),
                self.frogg_home.to_string_lossy().into_owned(),
            )],
            tagged: false,
            own: true,
        };
        let (process, mut incoming) = RpcProcess::spawn(&spec)
            .map_err(|e| format!("Failed to start the plugin host: {e}"))?;
        tracing::info!(script = %self.launch.script.display(), "plugin host started");
        let me = Arc::downgrade(self);
        let current = process.clone();
        tokio::spawn(async move {
            while let Some(message) = incoming.recv().await {
                let Some(me) = me.upgrade() else { return };
                match message {
                    Incoming::Notification { method, params } if method == "event" => {
                        let _ = me.events.send(params);
                    }
                    Incoming::Request { id, method, params } => {
                        let process = current.clone();
                        let me = me.clone();
                        tokio::spawn(async move {
                            let reply = me.host_call(&method, &params).await;
                            let _ = process.respond(id, reply).await;
                        });
                    }
                    Incoming::Notification { .. } => {}
                    Incoming::Exit { status, stderr } => {
                        tracing::warn!(%status, stderr = %stderr.trim_end(), "plugin host exited");
                        // Its plugins register their providers again when it is back.
                        if let Some(hub) = me.services.get().and_then(|s| s.agents.clone()) {
                            let mine = std::mem::take(&mut *me.registered.lock().unwrap());
                            hub.unregister_plugin_providers(|p| mine.contains(&p.token));
                            hub.unregister_plugin_env(|token, _| mine.contains(token));
                        }
                        let mut slot = me.slot.lock().await;
                        if slot.as_ref().is_some_and(|p| Arc::ptr_eq(p, &current)) {
                            *slot = None;
                        }
                        drop(slot);
                        // Bring active plugins back without waiting for a client request.
                        if !me.stopping.load(std::sync::atomic::Ordering::Relaxed) {
                            me.start();
                        }
                        return;
                    }
                }
            }
        });
        *slot = Some(process.clone());
        Ok(process)
    }

    /// Runs one `plugins.*` session message; returns the session messages to send back.
    pub async fn session(self: &Arc<Self>, client_id: &str, message: &Value) -> Vec<Value> {
        let result = match self.process().await {
            Ok(p) => {
                p.request(
                    "session",
                    json!({ "clientId": client_id, "message": message }),
                    Some(REQUEST_TIMEOUT),
                )
                .await
            }
            Err(e) => Err(e),
        };
        match result {
            Ok(v) => v
                .get("messages")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            Err(e) => vec![failure_reply(message, &e)],
        }
    }

    pub async fn stop(self: &Arc<Self>) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let process = self.slot.lock().await.take();
        if let Some(p) = process {
            let _ = p
                .request("stop", json!({}), Some(Duration::from_secs(10)))
                .await;
            p.kill().await;
        }
    }
}

/// The typed `plugins.*.response` with an error, when the host could not answer at all.
/// Carries the same required empty fields as `plugins-session.ts`'s `emptyFields`.
pub fn failure_reply(message: &Value, error: &str) -> Value {
    error_reply(message, "not_active", error)
}

/// The typed `plugins.*.response` carrying `{ code, message }` and the required empty fields.
pub fn error_reply(message: &Value, code: &str, error: &str) -> Value {
    let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    let policy = json!({
        "enabled": false, "allowUserRepos": false, "developerMode": "forbidden",
        "developerModeEnabled": false, "apiVersions": [],
    });
    let mut payload = match kind {
        "plugins.list.request" => json!({ "plugins": [], "policy": policy }),
        "plugins.repos.list.request" => json!({ "repos": [] }),
        "plugins.get_catalog.request" => json!({ "plugins": [], "repos": [] }),
        "plugins.repos.add.request" => json!({ "repo": null }),
        "plugins.install.request"
        | "plugins.set_enabled.request"
        | "plugins.set_remote_control.request"
        | "plugins.update.request"
        | "plugins.dev.link.request" => json!({ "plugin": null }),
        "plugins.dev.set_enabled.request" | "plugins.policy.set.request" => {
            json!({ "policy": policy })
        }
        "plugins.get_contributions.request" => json!({ "contributions": [] }),
        "plugins.dev.get_client.request" => json!({ "client": null }),
        "plugins.get_logs.request" => json!({ "entries": [], "next": 0 }),
        "plugins.settings.get.request" => json!({ "fields": [], "values": {} }),
        "plugins.rpc.call.request" => json!({}),
        _ => json!({ "success": false }),
    };
    payload["requestId"] = request_id;
    payload["error"] = json!({ "code": code, "message": error });
    json!({
        "type": kind.strip_suffix(".request").map(|b| format!("{b}.response")).unwrap_or_default(),
        "payload": payload,
    })
}

/// Whether a session message is one the plugin host answers.
pub fn claims(kind: &str) -> bool {
    kind.starts_with("plugins.") && kind.ends_with(".request")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_host(dir: &Path) -> HostLaunch {
        // A stand-in that answers `session` by echoing a typed response and emits one event.
        let script = dir.join("fake-host.mjs");
        std::fs::write(
            &script,
            r#"
import readline from "node:readline";
const w = (m) => process.stdout.write(JSON.stringify(m) + "\n");
w({ method: "event", params: { type: "plugins.changed", payload: { pluginId: null, reason: "boot:" + process.env.FROGG_HOME } } });
readline.createInterface({ input: process.stdin }).on("line", (line) => {
  const f = JSON.parse(line);
  if (f.method === "session") {
    const m = f.params.message;
    if (m.type === "plugins.crash.request") process.exit(3);
    w({ id: f.id, result: { messages: [{ type: m.type.replace(/\.request$/, ".response"), payload: { requestId: m.requestId, error: null, repos: [], client: f.params.clientId } }] } });
  } else w({ id: f.id, result: {} });
});
"#,
        )
        .unwrap();
        HostLaunch {
            node: "node".into(),
            script,
        }
    }

    #[tokio::test]
    async fn routes_sessions_events_and_restarts() {
        let dir = std::env::temp_dir().join(format!("frogg-phost-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let host = PluginHost::new(fake_host(&dir), &dir);
        let mut events = host.subscribe();
        host.start();
        let ev = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev["type"], "plugins.changed");
        assert!(ev["payload"]["reason"]
            .as_str()
            .unwrap()
            .ends_with(dir.to_str().unwrap()));

        let msg = json!({ "type": "plugins.repos.list.request", "requestId": "r1" });
        let out = host.session("c1", &msg).await;
        assert_eq!(out[0]["type"], "plugins.repos.list.response");
        assert_eq!(out[0]["payload"]["client"], "c1");

        // A crash fails the in-flight request with a typed reply, then the host comes back.
        let crash = json!({ "type": "plugins.crash.request", "requestId": "r2" });
        let out = host.session("c1", &crash).await;
        assert_eq!(out[0]["type"], "plugins.crash.response");
        assert_eq!(out[0]["payload"]["error"]["code"], "not_active");
        let ev = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev["type"], "plugins.changed");
        let out = host.session("c2", &msg).await;
        assert_eq!(out[0]["payload"]["client"], "c2");
        host.stop().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failure_reply_has_required_fields() {
        let r = failure_reply(
            &json!({ "type": "plugins.list.request", "requestId": "x" }),
            "down",
        );
        assert_eq!(r["type"], "plugins.list.response");
        assert_eq!(r["payload"]["plugins"], json!([]));
        assert_eq!(r["payload"]["policy"]["developerMode"], "forbidden");
        assert_eq!(r["payload"]["requestId"], "x");
    }
}
