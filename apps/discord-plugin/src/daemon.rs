//! A small Frogg daemon client over the WebSocket protocol in packages/protocol (which the Node
//! daemon and apps/daemon-rs both speak): `hello` → `server_info`, then correlated session
//! requests. Authenticates as a direct client does: `Authorization: Bearer <credential>` plus the
//! `frogg.bearer.<credential>` subprotocol.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frogg_protocol::inbound;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

type Matcher = Box<dyn Fn(&str, &Value) -> bool + Send>;

struct Waiter {
    request_id: String,
    matches: Matcher,
    tx: oneshot::Sender<Result<Value, String>>,
}

#[derive(Clone)]
pub struct Daemon {
    out: mpsc::UnboundedSender<Message>,
    waiters: Arc<Mutex<HashMap<u64, Waiter>>>,
    next: Arc<Mutex<u64>>,
    closed: Arc<AtomicBool>,
    pub server_id: Option<String>,
    pub server_info: Value,
}

/// An agent as the daemon reports it (the fields triage reads).
pub type Agent = Value;

impl Daemon {
    pub async fn connect(
        url: &str,
        credential: Option<&str>,
        device_name: &str,
    ) -> Result<Daemon, String> {
        let mut req = url
            .into_client_request()
            .map_err(|e| format!("daemon {url}: {e}"))?;
        if let Some(c) = credential.map(str::trim).filter(|c| !c.is_empty()) {
            let h = req.headers_mut();
            h.insert(
                "Authorization",
                HeaderValue::from_str(&format!("Bearer {c}")).map_err(|e| e.to_string())?,
            );
            h.insert(
                "Sec-WebSocket-Protocol",
                HeaderValue::from_str(&format!("frogg.bearer.{c}")).map_err(|e| e.to_string())?,
            );
        }
        let (ws, _) = tokio::time::timeout(
            Duration::from_secs(15),
            tokio_tungstenite::connect_async(req),
        )
        .await
        .map_err(|_| format!("daemon {url}: connect timed out"))?
        .map_err(|e| format!("daemon {url}: {e}"))?;
        let (mut sink, mut stream) = ws.split();
        let (out, mut rx) = mpsc::unbounded_channel::<Message>();
        let waiters: Arc<Mutex<HashMap<u64, Waiter>>> = Arc::default();
        let closed = Arc::new(AtomicBool::new(false));

        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                if sink.send(m).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let (info_tx, info_rx) = oneshot::channel::<Value>();
        {
            let waiters = waiters.clone();
            let closed = closed.clone();
            let out = out.clone();
            tokio::spawn(async move {
                let mut info_tx = Some(info_tx);
                while let Some(msg) = stream.next().await {
                    let text = match msg {
                        Ok(Message::Text(t)) => t,
                        Ok(Message::Ping(p)) => {
                            let _ = out.send(Message::Pong(p));
                            continue;
                        }
                        Ok(Message::Close(_)) | Err(_) => break,
                        Ok(_) => continue,
                    };
                    let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if frame["type"] != "session" {
                        continue;
                    }
                    let msg = &frame["message"];
                    let kind = msg["type"].as_str().unwrap_or_default();
                    if kind == "status" && msg["payload"]["status"] == "server_info" {
                        if let Some(tx) = info_tx.take() {
                            let _ = tx.send(msg["payload"].clone());
                        }
                        continue;
                    }
                    let rid = msg["payload"]["requestId"]
                        .as_str()
                        .or_else(|| msg["requestId"].as_str());
                    let Some(rid) = rid else { continue };
                    let mut w = waiters.lock().unwrap();
                    let hit = w
                        .iter()
                        .find(|(_, x)| {
                            x.request_id == rid
                                && (kind == "rpc_error" || (x.matches)(kind, &msg["payload"]))
                        })
                        .map(|(k, _)| *k);
                    if let Some(k) = hit {
                        let x = w.remove(&k).unwrap();
                        let r = if kind == "rpc_error" {
                            Err(msg["payload"]["error"]
                                .as_str()
                                .unwrap_or("rpc error")
                                .to_owned())
                        } else {
                            Ok(msg.clone())
                        };
                        let _ = x.tx.send(r);
                    }
                }
                closed.store(true, Ordering::SeqCst);
                for (_, x) in waiters.lock().unwrap().drain() {
                    let _ = x.tx.send(Err("daemon connection closed".into()));
                }
            });
        }

        let client_id = format!("discord-plugin-{}", uuid::Uuid::new_v4().simple());
        let hello = json!({
            "type": "hello",
            "clientId": client_id,
            "clientType": "cli",
            "protocolVersion": 1,
            "appVersion": env!("CARGO_PKG_VERSION"),
            "deviceName": device_name,
            "capabilities": {},
        });
        // Checked against the generated schema, so a protocol change shows up here.
        debug_assert!(serde_json::from_value::<inbound::WsInboundMessage>(hello.clone()).is_ok());
        out.send(Message::Text(hello.to_string()))
            .map_err(|_| "daemon connection closed".to_owned())?;
        let info = tokio::time::timeout(Duration::from_secs(15), info_rx)
            .await
            .map_err(|_| format!("daemon {url}: no server_info after hello"))?
            .map_err(|_| format!("daemon {url}: closed during hello (check the credential)"))?;
        Ok(Daemon {
            out,
            waiters,
            next: Arc::default(),
            closed,
            server_id: info["serverId"]
                .as_str()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            server_info: info,
        })
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Sends a session message (`type` and `requestId` are set here) and waits for the first
    /// frame with the same `requestId` that `matches` accepts, or its `rpc_error`.
    async fn request(
        &self,
        req_type: &str,
        mut fields: Value,
        matches: Matcher,
        timeout: Duration,
    ) -> Result<Value, String> {
        let rid = uuid::Uuid::new_v4().to_string();
        fields["type"] = req_type.into();
        fields["requestId"] = rid.clone().into();
        let (tx, rx) = oneshot::channel();
        let key = {
            let mut n = self.next.lock().unwrap();
            *n += 1;
            *n
        };
        self.waiters.lock().unwrap().insert(
            key,
            Waiter {
                request_id: rid,
                matches,
                tx,
            },
        );
        let frame = json!({ "type": "session", "message": fields });
        if self.out.send(Message::Text(frame.to_string())).is_err() {
            self.waiters.lock().unwrap().remove(&key);
            return Err("daemon connection closed".into());
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("daemon connection closed".into()),
            Err(_) => {
                self.waiters.lock().unwrap().remove(&key);
                Err(format!("{req_type}: timed out"))
            }
        }
    }

    async fn rpc(
        &self,
        req_type: &str,
        fields: Value,
        resp_type: &'static str,
    ) -> Result<Value, String> {
        let m = self
            .request(
                req_type,
                fields,
                Box::new(move |kind, _| kind == resp_type),
                REQUEST_TIMEOUT,
            )
            .await?;
        Ok(m["payload"].clone())
    }

    /// `fetchAgent`: the agent, or `None` when the daemon doesn't know it.
    pub async fn fetch_agent(&self, agent_id: &str) -> Result<Option<Agent>, String> {
        let p = self
            .rpc(
                "fetch_agent_request",
                json!({ "agentId": agent_id }),
                "fetch_agent_response",
            )
            .await?;
        if let Some(e) = p["error"].as_str() {
            return Err(e.to_owned());
        }
        Ok(p["agent"].is_object().then(|| p["agent"].clone()))
    }

    /// Every agent, page by page.
    pub async fn fetch_agents(&self) -> Result<Vec<Agent>, String> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..50 {
            let mut fields = json!({});
            if let Some(c) = &cursor {
                fields["page"] = json!({ "limit": 200, "cursor": c });
            }
            let p = self
                .rpc("fetch_agents_request", fields, "fetch_agents_response")
                .await?;
            let entries = p["entries"]
                .as_array()
                .or_else(|| p["agents"].as_array())
                .cloned()
                .unwrap_or_default();
            out.extend(entries.into_iter().map(|e| {
                if e["agent"].is_object() {
                    e["agent"].clone()
                } else {
                    e
                }
            }));
            match (
                p["pageInfo"]["hasMore"].as_bool(),
                p["pageInfo"]["nextCursor"].as_str(),
            ) {
                (Some(true), Some(c)) if Some(c) != cursor.as_deref() => cursor = Some(c.into()),
                _ => break,
            }
        }
        Ok(out)
    }

    pub async fn fetch_workspaces(&self) -> Result<Vec<Value>, String> {
        let p = self
            .rpc(
                "fetch_workspaces_request",
                json!({}),
                "fetch_workspaces_response",
            )
            .await?;
        Ok(p["entries"].as_array().cloned().unwrap_or_default())
    }

    /// The daemon's providers with their models, thinking options, modes and accounts.
    pub async fn providers_snapshot(&self) -> Result<Value, String> {
        self.rpc(
            "get_providers_snapshot_request",
            json!({}),
            "get_providers_snapshot_response",
        )
        .await
    }

    pub async fn archive_agent(&self, agent_id: &str) -> Result<(), String> {
        self.rpc(
            "archive_agent_request",
            json!({ "agentId": agent_id }),
            "agent_archived",
        )
        .await
        .map(|_| ())
    }

    pub async fn archive_workspace(&self, workspace_id: &str) -> Result<(), String> {
        let p = self
            .request(
                "archive_workspace_request",
                json!({ "workspaceId": workspace_id }),
                Box::new(|k, _| k == "archive_workspace_response"),
                Duration::from_secs(120),
            )
            .await?;
        match p["payload"]["error"].as_str() {
            Some(e) => Err(e.to_owned()),
            None => Ok(()),
        }
    }

    pub async fn update_agent_name(&self, agent_id: &str, name: &str) -> Result<(), String> {
        let p = self
            .rpc(
                "update_agent_request",
                json!({ "agentId": agent_id, "name": name }),
                "update_agent_response",
            )
            .await?;
        accepted(&p, "updateAgent rejected")
    }

    pub async fn set_workspace_title(&self, workspace_id: &str, title: &str) -> Result<(), String> {
        let p = self
            .rpc(
                "workspace.title.set.request",
                json!({ "workspaceId": workspace_id, "title": title }),
                "workspace.title.set.response",
            )
            .await?;
        accepted(&p, "setWorkspaceTitle rejected")
    }

    /// `sendAgentMessage` with `activeTurnBehavior: "steer"`: into the running turn if the agent
    /// is working, a new turn if idle, and an archived agent is unarchived and resumed.
    pub async fn steer(
        &self,
        agent_id: &str,
        text: &str,
        images: &[Value],
        on_behalf_of: Option<&Value>,
    ) -> Result<(), String> {
        let mut fields = json!({
            "agentId": agent_id,
            "text": text,
            "messageId": uuid::Uuid::new_v4().to_string(),
            "activeTurnBehavior": "steer",
        });
        if !images.is_empty() {
            fields["images"] = Value::Array(images.to_vec());
        }
        if let Some(o) = on_behalf_of {
            fields["onBehalfOf"] = o.clone();
        }
        let p = self
            .rpc(
                "send_agent_message_request",
                fields,
                "send_agent_message_response",
            )
            .await?;
        accepted(&p, "sendAgentMessage rejected")
    }

    /// `createAgent`; returns the created agent snapshot.
    pub async fn create_agent(&self, req: &inbound::CreateAgentRequest) -> Result<Agent, String> {
        let mut fields = serde_json::to_value(req).map_err(|e| e.to_string())?;
        fields.as_object_mut().map(|o| o.remove("requestId"));
        let m = self
            .request(
                "create_agent_request",
                fields,
                Box::new(|kind, p| {
                    kind == "status"
                        && matches!(
                            p["status"].as_str(),
                            Some("agent_created") | Some("agent_create_failed")
                        )
                }),
                Duration::from_secs(180),
            )
            .await?;
        let p = &m["payload"];
        if p["status"] == "agent_create_failed" {
            return Err(p["error"]
                .as_str()
                .unwrap_or("Agent creation failed")
                .to_owned());
        }
        Ok(p["agent"].clone())
    }
}

fn accepted(p: &Value, fallback: &str) -> Result<(), String> {
    if p["accepted"] == Value::Bool(false) {
        return Err(p["error"].as_str().unwrap_or(fallback).to_owned());
    }
    if let Some(e) = p["error"].as_str() {
        return Err(e.to_owned());
    }
    Ok(())
}
