//! Test doubles: a mocked Discord REST API and gateway, and a mocked Frogg daemon, all in-process
//! on loopback.
#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Multipart, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::handshake::server::{Request as WsReq, Response as WsResp};
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

use frogg_discord::config::{AgentSettings, Settings};
use frogg_discord::ctx::{Ctx, Out, Typing};
use frogg_discord::state::Store;

mod gateway;
#[allow(unused_imports)]
pub use gateway::*;

pub const BOT: &str = "999";
pub const CHANNEL: &str = "100";
pub const PAZ: &str = "501";
pub const STRANGER: &str = "502";

// ---------------------------------------------------------------------------------------------
// Discord

#[derive(Default)]
pub struct Discord {
    pub channels: HashMap<String, Channel>,
    pub calls: Vec<(String, String, Value)>,
    pub next: u64,
    pub files: HashMap<String, Vec<u8>>,
    pub uploads: Vec<(String, usize)>,
}

#[derive(Default, Clone)]
pub struct Channel {
    pub name: String,
    pub messages: Vec<Value>,
    pub archived: bool,
    pub thread: bool,
}

pub type Shared = Arc<Mutex<Discord>>;

impl Discord {
    pub fn id(&mut self) -> String {
        self.next += 1;
        format!("{}", 2_000_000 + self.next)
    }

    pub fn channel(&mut self, id: &str) -> &mut Channel {
        self.channels.entry(id.to_owned()).or_default()
    }

    /// Posts a person's message and returns its id.
    pub fn say(&mut self, channel: &str, user: &str, text: &str) -> String {
        let id = self.id();
        let m = msg(&id, channel, user, text);
        self.channel(channel).messages.push(m);
        id
    }

    pub fn find(&mut self, channel: &str, id: &str) -> Option<&mut Value> {
        self.channels
            .get_mut(channel)?
            .messages
            .iter_mut()
            .find(|m| m["id"] == id)
    }

    pub fn get(&self, channel: &str, id: &str) -> Value {
        self.channels[channel]
            .messages
            .iter()
            .find(|m| m["id"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// The bot's reacts on a message, by emoji.
    pub fn my_reacts(&self, channel: &str, id: &str) -> Vec<String> {
        self.get(channel, id)["reactions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["me"] == true)
            .map(|r| r["emoji"]["name"].as_str().unwrap().to_owned())
            .collect()
    }

    pub fn calls_to(&self, method: &str, prefix: &str) -> Vec<(String, Value)> {
        self.calls
            .iter()
            .filter(|(m, p, _)| m == method && p.starts_with(prefix))
            .map(|(_, p, b)| (p.clone(), b.clone()))
            .collect()
    }
}

pub fn msg(id: &str, channel: &str, user: &str, text: &str) -> Value {
    json!({
        "id": id,
        "channel_id": channel,
        "author": { "id": user, "username": name_of(user), "bot": user == BOT },
        "content": text,
        "timestamp": "2026-12-05T10:20:30.000000+00:00",
        "attachments": [],
        "components": [],
        "reactions": [],
        "flags": 0,
    })
}

pub fn name_of(user: &str) -> &'static str {
    match user {
        PAZ => "paz",
        STRANGER => "stranger",
        BOT => "FroggBot",
        _ => "someone",
    }
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap()
}

async fn discord_handler(State(d): State<Shared>, req: Request) -> Response {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let path = uri.path().to_owned();
    let query: HashMap<String, String> = uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let is_multipart = req
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("multipart/"));
    let mut files = 0usize;
    let body: Value = if is_multipart {
        let mut mp = Multipart::from_request_inner(req).await;
        let mut payload = Value::Null;
        while let Ok(Some(f)) = mp.next_field().await {
            if f.name() == Some("payload_json") {
                payload = serde_json::from_str(&f.text().await.unwrap()).unwrap();
            } else {
                let _ = f.bytes().await;
                files += 1;
            }
        }
        payload
    } else {
        let bytes = axum::body::to_bytes(req.into_body(), 1 << 24)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    let mut d = d.lock().unwrap();
    d.calls
        .push((method.to_string(), path.clone(), body.clone()));
    if files > 0 {
        d.uploads.push((path.clone(), files));
    }
    let seg: Vec<String> = path
        .trim_start_matches('/')
        .split('/')
        .map(decode)
        .collect();
    let seg: Vec<&str> = seg.iter().map(String::as_str).collect();
    let nf = || (StatusCode::NOT_FOUND, Json(json!({ "message": "Unknown" }))).into_response();
    match (method.clone(), seg.as_slice()) {
        (Method::POST, ["interactions", _id, _token, "callback"]) => {
            StatusCode::NO_CONTENT.into_response()
        }
        (Method::GET, ["files", name]) => match d.files.get(*name) {
            Some(b) => Bytes::from(b.clone()).into_response(),
            None => nf(),
        },
        (Method::GET, ["channels", c]) => match d.channels.get(*c) {
            Some(ch) => Json(json!({
                "id": c, "name": ch.name,
                "thread_metadata": if ch.thread { json!({ "archived": ch.archived }) } else { Value::Null },
            }))
            .into_response(),
            None => nf(),
        },
        (Method::PATCH, ["channels", c]) => {
            let ch = d.channel(c);
            if let Some(a) = body["archived"].as_bool() {
                ch.archived = a;
            }
            Json(json!({ "id": c })).into_response()
        }
        (Method::POST, ["channels", _c, "typing"]) => StatusCode::NO_CONTENT.into_response(),
        (Method::GET, ["channels", c, "messages"]) => {
            let Some(ch) = d.channels.get(*c) else { return nf() };
            let mut ms = ch.messages.clone();
            ms.sort_by_key(|m| m["id"].as_str().unwrap().parse::<u64>().unwrap());
            if let Some(after) = query.get("after") {
                let a: u64 = after.parse().unwrap();
                ms.retain(|m| m["id"].as_str().unwrap().parse::<u64>().unwrap() > a);
                let lim: usize = query.get("limit").and_then(|l| l.parse().ok()).unwrap_or(50);
                ms.truncate(lim);
            } else {
                let lim: usize = query.get("limit").and_then(|l| l.parse().ok()).unwrap_or(50);
                let n = ms.len();
                ms = ms.split_off(n.saturating_sub(lim));
            }
            // Discord returns newest first.
            ms.reverse();
            Json(Value::Array(ms)).into_response()
        }
        (Method::POST, ["channels", c, "messages"]) => {
            let id = d.id();
            let mut m = msg(&id, c, BOT, body["content"].as_str().unwrap_or(""));
            m["components"] = body.get("components").cloned().unwrap_or(json!([]));
            m["flags"] = body.get("flags").cloned().unwrap_or(json!(0));
            d.channel(c).messages.push(m.clone());
            Json(m).into_response()
        }
        (Method::GET, ["channels", c, "messages", id]) => match d.find(c, id) {
            Some(m) => Json(m.clone()).into_response(),
            None => nf(),
        },
        (Method::PATCH, ["channels", c, "messages", id]) => match d.find(c, id) {
            Some(m) => {
                for (k, v) in body.as_object().unwrap() {
                    if k != "attachments" {
                        m[k] = v.clone();
                    }
                }
                Json(m.clone()).into_response()
            }
            None => nf(),
        },
        (Method::DELETE, ["channels", c, "messages", id]) => {
            let Some(ch) = d.channels.get_mut(*c) else { return nf() };
            ch.messages.retain(|m| m["id"] != *id);
            StatusCode::NO_CONTENT.into_response()
        }
        (Method::POST, ["channels", c, "messages", id, "threads"]) => {
            let name = body["name"].as_str().unwrap_or("").to_owned();
            let tid = id.to_string();
            match d.find(c, id) {
                Some(m) => m["thread"] = json!({ "id": tid }),
                None => return nf(),
            }
            let ch = d.channel(&tid);
            ch.name = name.clone();
            ch.thread = true;
            Json(json!({ "id": tid, "name": name })).into_response()
        }
        (Method::PUT, ["channels", c, "messages", id, "reactions", e, "@me"]) => {
            let Some(m) = d.find(c, id) else { return nf() };
            let rs = m["reactions"].as_array_mut().unwrap();
            match rs.iter_mut().find(|r| r["emoji"]["name"] == *e) {
                Some(r) if r["me"] != true => {
                    r["me"] = json!(true);
                    r["count"] = json!(r["count"].as_u64().unwrap() + 1);
                }
                Some(_) => {}
                None => rs.push(json!({ "emoji": { "name": e, "id": null }, "count": 1, "me": true })),
            }
            StatusCode::NO_CONTENT.into_response()
        }
        (Method::DELETE, ["channels", c, "messages", id, "reactions", e, "@me"]) => {
            let Some(m) = d.find(c, id) else { return nf() };
            let rs = m["reactions"].as_array_mut().unwrap();
            for r in rs.iter_mut() {
                if r["emoji"]["name"] == *e && r["me"] == true {
                    r["me"] = json!(false);
                    r["count"] = json!(r["count"].as_u64().unwrap() - 1);
                }
            }
            rs.retain(|r| r["count"].as_u64().unwrap() > 0);
            StatusCode::NO_CONTENT.into_response()
        }
        (Method::GET, ["channels", c, "messages", id, "reactions", e]) => {
            let users = d.find(c, id).map(|m| {
                m["reactions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["emoji"]["name"] == *e)
                    .and_then(|r| r["users"].as_array().cloned())
                    .unwrap_or_default()
            });
            Json(json!(users.unwrap_or_default())).into_response()
        }
        _ => nf(),
    }
}

trait FromInner {
    async fn from_request_inner(req: Request) -> Multipart;
}
impl FromInner for Multipart {
    async fn from_request_inner(req: Request) -> Multipart {
        use axum::extract::FromRequest;
        Multipart::from_request(req, &()).await.unwrap()
    }
}

pub async fn spawn_router(router: Router) -> SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            l,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    addr
}

pub async fn discord() -> (Shared, String) {
    let d: Shared = Arc::default();
    d.lock().unwrap().channel(CHANNEL).name = "frogg-app".into();
    let addr = spawn_router(
        Router::new()
            .fallback(discord_handler)
            .with_state(d.clone()),
    )
    .await;
    (d, format!("http://{addr}"))
}

// ---------------------------------------------------------------------------------------------
// Daemon

#[derive(Default)]
pub struct Daemon {
    pub agents: Vec<Value>,
    pub workspaces: Vec<Value>,
    pub requests: Vec<Value>,
    pub hellos: Vec<Value>,
    pub fail_steer: bool,
    pub fail_create: bool,
    pub fail_workspace: Option<String>,
    pub credential: Option<String>,
    pub connections: usize,
    pub next: u64,
}

pub type SharedDaemon = Arc<Mutex<Daemon>>;

impl Daemon {
    pub fn agent(&mut self, id: &str, status: &str) -> &mut Value {
        self.agents.push(json!({
            "id": id, "status": status, "labels": { "role": "discord-triage" },
            "title": "DISCORD: x", "workspaceId": "wks_triage", "archivedAt": null,
        }));
        self.agents.last_mut().unwrap()
    }

    pub fn get(&self, id: &str) -> Option<&Value> {
        self.agents.iter().find(|a| a["id"] == id)
    }

    pub fn of_type(&self, t: &str) -> Vec<Value> {
        self.requests
            .iter()
            .filter(|r| r["type"] == t)
            .cloned()
            .collect()
    }
}

fn reply(d: &mut Daemon, m: &Value) -> Vec<Value> {
    let rid = m["requestId"].clone();
    let t = m["type"].as_str().unwrap_or("");
    let resp = |ty: &str, mut payload: Value| {
        payload["requestId"] = rid.clone();
        json!({ "type": ty, "payload": payload })
    };
    match t {
        "fetch_agent_request" => {
            let a = d.get(m["agentId"].as_str().unwrap()).cloned();
            vec![resp("fetch_agent_response", json!({ "agent": a }))]
        }
        "fetch_agents_request" => vec![resp(
            "fetch_agents_response",
            json!({
                "entries": d.agents.iter().map(|a| json!({ "agent": a })).collect::<Vec<_>>(),
                "pageInfo": { "hasMore": false },
            }),
        )],
        "fetch_workspaces_request" => vec![resp(
            "fetch_workspaces_response",
            json!({ "entries": d.workspaces, "pageInfo": { "hasMore": false } }),
        )],
        "create_agent_request" => {
            if d.fail_create {
                return vec![resp(
                    "status",
                    json!({ "status": "agent_create_failed", "error": "provider unavailable" }),
                )];
            }
            if let (Some(w), Some(bad)) = (m["workspaceId"].as_str(), &d.fail_workspace) {
                if w == bad {
                    return vec![resp(
                        "status",
                        json!({ "status": "agent_create_failed", "error": "workspace archived" }),
                    )];
                }
            }
            d.next += 1;
            let id = format!("agent-{}", d.next);
            let ws = m["workspaceId"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("wks_{}", d.next));
            let a = json!({
                "id": id, "status": "running", "labels": m["labels"], "title": m["config"]["title"],
                "workspaceId": ws, "archivedAt": null,
            });
            d.agents.push(a.clone());
            vec![resp(
                "status",
                json!({ "status": "agent_created", "agentId": id, "agent": a }),
            )]
        }
        "send_agent_message_request" => {
            if d.fail_steer {
                return vec![
                    json!({ "type": "rpc_error", "payload": { "requestId": rid, "error": "agent busy" } }),
                ];
            }
            let id = m["agentId"].as_str().unwrap().to_owned();
            if let Some(a) = d.agents.iter_mut().find(|a| a["id"] == id) {
                a["archivedAt"] = Value::Null;
                a["status"] = json!("running");
            }
            vec![resp(
                "send_agent_message_response",
                json!({ "agentId": id, "accepted": true }),
            )]
        }
        "archive_agent_request" => {
            let id = m["agentId"].as_str().unwrap().to_owned();
            if let Some(a) = d.agents.iter_mut().find(|a| a["id"] == id) {
                a["archivedAt"] = json!("2026-12-05T00:00:00.000Z");
            }
            vec![resp(
                "agent_archived",
                json!({ "agentId": id, "archivedAt": "2026-12-05T00:00:00.000Z" }),
            )]
        }
        "archive_workspace_request" => {
            let id = m["workspaceId"].as_str().unwrap().to_owned();
            if let Some(w) = d.workspaces.iter_mut().find(|w| w["id"] == id) {
                w["archivedAt"] = json!("2026-12-05T00:00:00.000Z");
            }
            vec![resp(
                "archive_workspace_response",
                json!({ "workspaceId": id, "archivedAt": "2026-12-05T00:00:00.000Z" }),
            )]
        }
        "update_agent_request" => {
            let id = m["agentId"].as_str().unwrap().to_owned();
            if let Some(a) = d.agents.iter_mut().find(|a| a["id"] == id) {
                a["title"] = m["name"].clone();
            }
            vec![resp(
                "update_agent_response",
                json!({ "agentId": id, "accepted": true, "error": null }),
            )]
        }
        "workspace.title.set.request" => vec![resp(
            "workspace.title.set.response",
            json!({ "workspaceId": m["workspaceId"], "accepted": true, "title": m["title"], "error": null }),
        )],
        _ => vec![
            json!({ "type": "rpc_error", "payload": { "requestId": rid, "error": format!("unknown {t}") } }),
        ],
    }
}

/// A daemon on loopback speaking the session protocol. Rejects the upgrade without the expected
/// bearer when `credential` is set.
pub async fn daemon() -> (SharedDaemon, String) {
    let d: SharedDaemon = Arc::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let d2 = d.clone();
    tokio::spawn(async move {
        loop {
            let (sock, _) = l.accept().await.unwrap();
            let d = d2.clone();
            tokio::spawn(async move {
                let want = d.lock().unwrap().credential.clone();
                let cb = |req: &WsReq, mut resp: WsResp| {
                    let proto = req
                        .headers()
                        .get("sec-websocket-protocol")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    if let Some(w) = &want {
                        if proto.as_deref() != Some(&format!("frogg.bearer.{w}")) {
                            let mut r = tokio_tungstenite::tungstenite::handshake::server::ErrorResponse::new(None);
                            *r.status_mut() = StatusCode::UNAUTHORIZED;
                            return Err(r);
                        }
                    }
                    if let Some(p) = proto {
                        resp.headers_mut()
                            .insert("sec-websocket-protocol", HeaderValue::from_str(&p).unwrap());
                    }
                    Ok(resp)
                };
                let Ok(ws) = tokio_tungstenite::accept_hdr_async(sock, cb).await else {
                    return;
                };
                d.lock().unwrap().connections += 1;
                let (mut tx, mut rx) = ws.split();
                while let Some(Ok(Message::Text(t))) = rx.next().await {
                    let frame: Value = serde_json::from_str(&t).unwrap();
                    let out: Vec<Value> = {
                        let mut d = d.lock().unwrap();
                        if frame["type"] == "hello" {
                            d.hellos.push(frame.clone());
                            vec![
                                json!({ "type": "status", "payload": { "status": "server_info", "serverId": "srv-test", "hostname": "test" } }),
                            ]
                        } else if frame["type"] == "session" {
                            d.requests.push(frame["message"].clone());
                            reply(&mut d, &frame["message"])
                        } else {
                            vec![]
                        }
                    };
                    for m in out {
                        let f = json!({ "type": "session", "message": m });
                        if tx.send(Message::Text(f.to_string())).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    (d, format!("ws://{addr}/ws"))
}

// ---------------------------------------------------------------------------------------------
// Context

pub struct Env {
    pub dir: tempfile::TempDir,
    pub discord: Shared,
    pub daemon: SharedDaemon,
    pub settings: Settings,
}

pub async fn env() -> Env {
    let (discord, api) = discord().await;
    let (daemon, url) = daemon().await;
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        token: Some("test-token".into()),
        channel_id: Some(CHANNEL.into()),
        allowed: vec![PAZ.into()],
        api_base: api,
        repo: "/repo/triage".into(),
        daemon_url: url,
        daemon_credential: None,
        device_name: "test plugin".into(),
        server_id: Some("srv-test".into()),
        frogg_home: dir.path().join("frogg-home"),
        agent: AgentSettings {
            provider: "claude".into(),
            model: "opus".into(),
            thinking_option_id: "low".into(),
            mode_id: "bypassPermissions".into(),
            provider_account_id: Some("acct-paz".into()),
            provider_account_name: None,
        },
        ui_listen: "127.0.0.1:0".into(),
        ui_key: None,
        repo_refresh: None,
        max_agents: 3,
        projects: Vec::new(),
        servers: Vec::new(),
        lanes: Vec::new(),
    };
    Env {
        dir,
        discord,
        daemon,
        settings,
    }
}

pub struct Run {
    pub ctx: Ctx,
    pub out: Arc<Mutex<Vec<String>>>,
}

impl Env {
    pub fn state_dir(&self) -> std::path::PathBuf {
        self.dir.path().join("state")
    }

    /// A context as the CLI builds it, for agent `me` (or by hand).
    pub fn ctx(&self, me: Option<&str>) -> Run {
        let mut ctx = Ctx::new(
            self.settings.clone(),
            Store::new(self.state_dir()),
            me.map(str::to_owned),
        );
        let out: Arc<Mutex<Vec<String>>> = Arc::default();
        ctx.out = Out::Capture(out.clone());
        ctx.typing = Typing::Record;
        Run { ctx, out }
    }

    pub fn state(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.state_dir().join("state.json")).unwrap())
            .unwrap()
    }

    pub fn write_state(&self, v: &Value) {
        std::fs::create_dir_all(self.state_dir()).unwrap();
        std::fs::write(
            self.state_dir().join("state.json"),
            serde_json::to_string_pretty(v).unwrap(),
        )
        .unwrap();
    }

    pub fn d(&self) -> std::sync::MutexGuard<'_, Discord> {
        self.discord.lock().unwrap()
    }

    pub fn dm(&self) -> std::sync::MutexGuard<'_, Daemon> {
        self.daemon.lock().unwrap()
    }
}

impl Run {
    pub fn lines(&self) -> Vec<String> {
        self.out.lock().unwrap().clone()
    }

    pub fn stdin(&self, s: &str) {
        *self.ctx.stdin.lock().unwrap() = Some(s.to_owned());
    }
}

/// Pairing endpoints of a daemon's HTTP side.
pub async fn pairing_server(approve_after: usize) -> (Arc<Mutex<Vec<Value>>>, String) {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
    let polls = Arc::new(Mutex::new(0usize));
    let cred = |via: &str| {
        json!({
            "serverId": "srv-remote", "principalId": "p1", "credentialId": "c1",
            "credential": format!("cred-{via}"), "role": "operator", "deviceName": "test plugin",
            "permissions": [],
        })
    };
    let s1 = seen.clone();
    let s2 = seen.clone();
    let s3 = seen.clone();
    let router = Router::new()
        .route(
            "/api/setup/claim",
            post(move |Json(b): Json<Value>| async move {
                s1.lock().unwrap().push(b.clone());
                if b["pairingCode"] == "ABCD-EFGH" {
                    Json(cred("code")).into_response()
                } else {
                    (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Invalid pairing code" }))).into_response()
                }
            }),
        )
        .route(
            "/api/auth/login",
            post(move |Json(b): Json<Value>| async move {
                s2.lock().unwrap().push(b);
                Json(cred("password"))
            }),
        )
        .route(
            "/api/setup/request",
            post(move |Json(b): Json<Value>| async move {
                s3.lock().unwrap().push(b);
                (StatusCode::CREATED, Json(json!({ "pollId": "poll-1", "matchCode": "4821", "expiresAt": "2099-01-01T00:00:00Z" })))
            }),
        )
        .route(
            "/api/setup/request/:id",
            get(move || {
                let polls = polls.clone();
                async move {
                    let mut n = polls.lock().unwrap();
                    *n += 1;
                    if *n > approve_after {
                        Json(json!({ "status": "approved", "result": cred("approval") }))
                    } else {
                        Json(json!({ "status": "pending", "expiresAt": "2099-01-01T00:00:00Z" }))
                    }
                }
            }),
        );
    let addr = spawn_router(router).await;
    (seen, format!("127.0.0.1:{}", addr.port()))
}
