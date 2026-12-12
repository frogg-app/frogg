//! Daemon-internal client to the Node daemon: one persistent WS (local token, `hello`), requests
//! matched by `requestId`. The worker and activity poller depend on [`NodeApi`] so tests can
//! substitute a fake.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch, Mutex};

use crate::proxy;

/// Agent status as the worker sees it (`frogg agent inspect` → lowercased Status).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentState {
    Running,
    Initializing,
    Idle,
    Closed,
    Missing,
    Unknown,
    Other(String),
}

impl AgentState {
    pub fn from_snapshot(agent: Option<&Value>) -> Self {
        let Some(a) = agent.filter(|a| !a.is_null()) else {
            return Self::Missing;
        };
        if a.get("archivedAt").is_some_and(|v| !v.is_null()) {
            return Self::Closed;
        }
        match a
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_lowercase()
            .as_str()
        {
            "running" => Self::Running,
            "initializing" => Self::Initializing,
            "idle" => Self::Idle,
            "closed" => Self::Closed,
            "unknown" => Self::Unknown,
            o => Self::Other(o.to_string()),
        }
    }
    pub fn busy(&self) -> bool {
        matches!(self, Self::Running | Self::Initializing | Self::Unknown)
    }
    pub fn label(&self) -> String {
        match self {
            Self::Running => "running".into(),
            Self::Initializing => "initializing".into(),
            Self::Idle => "idle".into(),
            Self::Closed => "closed".into(),
            Self::Missing => "missing".into(),
            Self::Unknown => "unknown".into(),
            Self::Other(s) => s.clone(),
        }
    }
}

/// What the feedback loop needs from the Node daemon.
pub trait NodeApi: Send + Sync + 'static {
    fn request(&self, kind: &str, fields: Value) -> impl Future<Output = Result<Value>> + Send;

    fn create_agent(
        &self,
        config: Value,
        labels: Value,
        initial_prompt: Option<String>,
    ) -> impl Future<Output = Result<Value>> + Send {
        async move {
            let mut f = json!({"config": config, "labels": labels});
            if let Some(p) = initial_prompt {
                f["initialPrompt"] = p.into();
            }
            let r = self.request("create_agent_request", f).await?;
            r.get("agent")
                .cloned()
                .ok_or_else(|| anyhow!("create_agent: no agent"))
        }
    }
    fn resume_agent(
        &self,
        session_id: &str,
        overrides: Value,
    ) -> impl Future<Output = Result<Value>> + Send {
        let handle =
            json!({"provider": "claude", "sessionId": session_id, "nativeHandle": session_id});
        async move {
            let r = self
                .request(
                    "resume_agent_request",
                    json!({"handle": handle, "overrides": overrides}),
                )
                .await?;
            r.get("agent")
                .cloned()
                .ok_or_else(|| anyhow!("resume_agent: no agent"))
        }
    }
    fn update_agent(
        &self,
        agent_id: &str,
        name: Option<&str>,
        labels: Value,
    ) -> impl Future<Output = Result<()>> + Send {
        let mut f = json!({"agentId": agent_id, "labels": labels});
        if let Some(n) = name {
            f["name"] = n.into();
        }
        async move { self.request("update_agent_request", f).await.map(|_| ()) }
    }
    fn send_message(&self, agent_id: &str, text: &str) -> impl Future<Output = Result<()>> + Send {
        let f = json!({"agentId": agent_id, "text": text, "messageId": uuid::Uuid::new_v4().to_string()});
        async move {
            self.request("send_agent_message_request", f)
                .await
                .map(|_| ())
        }
    }
    fn cancel_agent(&self, agent_id: &str) -> impl Future<Output = Result<()>> + Send {
        let f = json!({"agentId": agent_id});
        async move { self.request("cancel_agent_request", f).await.map(|_| ()) }
    }
    fn archive_agent(&self, agent_id: &str) -> impl Future<Output = Result<()>> + Send {
        let f = json!({"agentId": agent_id});
        async move { self.request("archive_agent_request", f).await.map(|_| ()) }
    }
    fn fetch_agent(&self, agent_id: &str) -> impl Future<Output = Result<Option<Value>>> + Send {
        let f = json!({"agentId": agent_id});
        async move {
            let r = self.request("fetch_agent_request", f).await?;
            Ok(r.get("agent").filter(|a| !a.is_null()).cloned())
        }
    }
    fn agent_state(&self, agent_id: &str) -> impl Future<Output = AgentState> + Send {
        async move {
            match self.fetch_agent(agent_id).await {
                Ok(a) => AgentState::from_snapshot(a.as_ref()),
                Err(_) => AgentState::Missing,
            }
        }
    }
    fn timeline(&self, agent_id: &str, limit: u64) -> impl Future<Output = Result<Value>> + Send {
        let f = json!({"agentId": agent_id, "direction": "tail", "limit": limit, "projection": "projected"});
        async move { self.request("fetch_agent_timeline_request", f).await }
    }
    fn open_project(&self, cwd: &str) -> impl Future<Output = Result<Value>> + Send {
        let f = json!({"cwd": cwd});
        async move { self.request("open_project_request", f).await }
    }
}

type Pending = HashMap<String, oneshot::Sender<Result<Value>>>;

struct Cmd {
    frame: String,
    request_id: String,
    reply: oneshot::Sender<Result<Value>>,
}

/// The real link. Dials lazily; a dropped connection fails in-flight requests and the next
/// request redials.
pub struct NodeLink {
    upstream: watch::Receiver<Option<String>>,
    home: Option<PathBuf>,
    tx: Mutex<Option<mpsc::Sender<Cmd>>>,
}

impl NodeLink {
    pub fn new(upstream: watch::Receiver<Option<String>>, home: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            upstream,
            home,
            tx: Mutex::new(None),
        })
    }

    async fn sender(&self) -> Result<mpsc::Sender<Cmd>> {
        let mut g = self.tx.lock().await;
        if let Some(tx) = g.as_ref().filter(|t| !t.is_closed()) {
            return Ok(tx.clone());
        }
        let url = self
            .upstream
            .borrow()
            .clone()
            .ok_or_else(|| anyhow!("no Node daemon"))?;
        let token = self
            .home
            .as_deref()
            .and_then(|h| crate::local_token::ensure(h).ok());
        let mut up = proxy::Upstream::connect(&url, token.as_deref(), "127.0.0.1", false).await?;
        let hello = json!({"type": "hello", "clientId": format!("frogg-feedback-loop-{}", std::process::id()),
            "clientType": "cli", "protocolVersion": 1, "appVersion": env!("CARGO_PKG_VERSION"),
            "deviceName": "Feedback Loop"});
        if !matches!(
            up.send(proxy::Frame::Text(hello.to_string())).await,
            proxy::SendOutcome::Delivered
        ) {
            bail!("hello to Node failed");
        }
        let (tx, rx) = mpsc::channel::<Cmd>(64);
        tokio::spawn(pump(up, rx));
        *g = Some(tx.clone());
        Ok(tx)
    }
}

async fn pump(mut up: proxy::Upstream, mut rx: mpsc::Receiver<Cmd>) {
    let mut pending: Pending = HashMap::new();
    loop {
        tokio::select! {
            cmd = rx.recv() => {
                let Some(cmd) = cmd else { break };
                if matches!(up.send(proxy::Frame::Text(cmd.frame)).await, proxy::SendOutcome::Delivered) {
                    pending.insert(cmd.request_id, cmd.reply);
                } else {
                    let _ = cmd.reply.send(Err(anyhow!("Node link closed")));
                    break;
                }
            }
            got = up.recv() => match got {
                proxy::Received::Frame(proxy::Frame::Text(t)) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    if let Some((rid, res)) = parse_reply(&v) {
                        if let Some(tx) = pending.remove(&rid) {
                            let _ = tx.send(res);
                        }
                    }
                }
                proxy::Received::Frame(_) => {}
                proxy::Received::Closed(_) => break,
            }
        }
    }
    for (_, tx) in pending {
        let _ = tx.send(Err(anyhow!("Node link closed")));
    }
}

/// `(requestId, payload or error)` for a session reply frame.
pub fn parse_reply(v: &Value) -> Option<(String, Result<Value>)> {
    let m = if v.get("type").and_then(Value::as_str) == Some("session") {
        v.get("message")?
    } else {
        v
    };
    let kind = m.get("type").and_then(Value::as_str).unwrap_or_default();
    let p = m.get("payload")?;
    let rid = p.get("requestId").and_then(Value::as_str)?.to_string();
    let status = p.get("status").and_then(Value::as_str).unwrap_or_default();
    let err = p.get("error").filter(|e| !e.is_null()).map(|e| {
        e.as_str()
            .map(str::to_string)
            .unwrap_or_else(|| e.to_string())
    });
    let res = if kind == "rpc_error" || status.ends_with("_failed") || err.is_some() {
        Err(anyhow!(
            "{}",
            err.unwrap_or_else(|| format!("{kind} {status}"))
        ))
    } else {
        Ok(p.clone())
    };
    Some((rid, res))
}

impl NodeApi for NodeLink {
    fn request(&self, kind: &str, mut fields: Value) -> impl Future<Output = Result<Value>> + Send {
        let kind = kind.to_string();
        async move {
            let rid = format!("fl-{}", uuid::Uuid::new_v4().simple());
            fields["type"] = kind.clone().into();
            fields["requestId"] = rid.clone().into();
            let frame = json!({"type": "session", "message": fields}).to_string();
            let (reply, rx) = oneshot::channel();
            let tx = self.sender().await?;
            tx.send(Cmd {
                frame,
                request_id: rid,
                reply,
            })
            .await
            .map_err(|_| anyhow!("Node link closed"))?;
            match tokio::time::timeout(Duration::from_secs(120), rx).await {
                Ok(Ok(r)) => r,
                Ok(Err(_)) => Err(anyhow!("Node link closed")),
                Err(_) => Err(anyhow!("{kind} timed out")),
            }
        }
    }
}

#[cfg(test)]
pub mod fake {
    //! In-memory Node for tests: records calls, answers from a status table.
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[derive(Default)]
    pub struct FakeNode {
        pub calls: StdMutex<Vec<(String, Value)>>,
        pub states: StdMutex<HashMap<String, String>>,
        pub next_id: StdMutex<u32>,
        pub fail: StdMutex<Vec<String>>,
    }

    impl FakeNode {
        pub fn set(&self, id: &str, st: &str) {
            self.states.lock().unwrap().insert(id.into(), st.into());
        }
        pub fn kinds(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .map(|c| c.0.clone())
                .collect()
        }
    }

    impl NodeApi for FakeNode {
        fn request(&self, kind: &str, fields: Value) -> impl Future<Output = Result<Value>> + Send {
            self.calls
                .lock()
                .unwrap()
                .push((kind.into(), fields.clone()));
            let failing = self.fail.lock().unwrap().iter().any(|k| k == kind);
            let out = if failing {
                Err(anyhow!("{kind} failed"))
            } else {
                match kind {
                    "create_agent_request" | "resume_agent_request" => {
                        let mut n = self.next_id.lock().unwrap();
                        *n += 1;
                        let id = format!("{:08x}-0000-0000-0000-000000000000", *n);
                        self.set(&id, "idle");
                        Ok(
                            json!({"agent": {"id": id, "status": "idle", "persistence": {"sessionId": format!("s{n}")}}}),
                        )
                    }
                    "fetch_agent_request" => {
                        let id = fields["agentId"].as_str().unwrap_or_default();
                        Ok(match self.states.lock().unwrap().get(id) {
                            Some(st) => {
                                json!({"agent": {"id": id, "status": st, "persistence": {"sessionId": format!("s-{id}")}}})
                            }
                            None => json!({"agent": null}),
                        })
                    }
                    _ => Ok(json!({})),
                }
            };
            async move { out }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replies() {
        let v = json!({"type":"session","message":{"type":"status","payload":{"status":"agent_created","requestId":"r1","agentId":"a","agent":{"id":"a"}}}});
        let (rid, r) = parse_reply(&v).unwrap();
        assert_eq!(rid, "r1");
        assert_eq!(r.unwrap()["agent"]["id"], "a");
        let v = json!({"type":"session","message":{"type":"status","payload":{"status":"agent_create_failed","requestId":"r2","error":"nope"}}});
        assert!(parse_reply(&v).unwrap().1.is_err());
        let v = json!({"type":"session","message":{"type":"fetch_agent_response","payload":{"requestId":"r3","agent":null,"error":null}}});
        assert!(parse_reply(&v).unwrap().1.is_ok());
    }

    #[test]
    fn agent_states() {
        assert_eq!(AgentState::from_snapshot(None), AgentState::Missing);
        assert_eq!(
            AgentState::from_snapshot(Some(&json!({"status":"idle"}))),
            AgentState::Idle
        );
        assert_eq!(
            AgentState::from_snapshot(Some(&json!({"status":"idle","archivedAt":"x"}))),
            AgentState::Closed
        );
        assert!(AgentState::Running.busy());
        assert!(!AgentState::Idle.busy());
    }
}
