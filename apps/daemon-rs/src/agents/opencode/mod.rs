//! The OpenCode provider (phase 4 of docs/plans/rust-daemon-full-port.md), the
//! Rust side of `providers/opencode-agent.ts` and `opencode/server-manager.ts`.
//!
//! One `opencode serve --port <port>` process per provider, spawned on the first
//! turn (or history load) and respawned if it exits; it is ready once its stdout
//! says `listening on`. A turn reuses the agent's OpenCode session (the stored
//! `sessionId` when the server knows it) or creates one, reports its id through
//! `thread_started`, opens `/global/event`, sends `prompt_async` and maps the
//! session's events to timeline items until it goes idle or errors. Permission
//! and question prompts become [`ProviderEvent::Permission`]; cancel posts
//! `session/{id}/abort`.
//!
//! Binary: `FROGG_OPENCODE_BIN` when set, else `opencode` on PATH.
//!
//! Not ported yet: sub-agent (child session) presentation, MCP server
//! injection, slash commands, the Frogg bridge plugin, steering, dynamic mode
//! and model listing from the server, image attachments, rewind, importable
//! sessions, and server generations rotated per runtime env.

pub mod mapper;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch};

use super::provider::{BoxFut, BoxHistory, Provider, ProviderEvent, TurnInput};
use mapper::{Action, Translator};

pub const PROVIDER: &str = "opencode";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const STREAM_READY_TIMEOUT: Duration = Duration::from_secs(45);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// `interrupt` caps its wait for `session.abort` at 2s.
const ABORT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a canceled turn waits for OpenCode's own terminal event.
const CANCEL_GRACE: Duration = Duration::from_secs(5);
const AUTO_ACCEPT: &str = "auto_accept";

#[derive(Debug, Clone)]
pub struct OpenCodeLaunch {
    pub command: String,
    pub args: Vec<String>,
    /// The server's cwd: a neutral directory so OpenCode does not index $HOME.
    pub home: PathBuf,
}

impl OpenCodeLaunch {
    pub fn from_env() -> Self {
        let command = std::env::var("FROGG_OPENCODE_BIN")
            .ok()
            .filter(|b| !b.trim().is_empty())
            .unwrap_or_else(|| "opencode".into());
        let home = std::env::var("FROGG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("opencode");
        Self {
            command,
            args: Vec::new(),
            home,
        }
    }
}

// ---------------------------------------------------------------------------
// HTTP

#[derive(Clone)]
struct Http {
    base: String,
    client: Client<HttpConnector, Full<Bytes>>,
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

impl Http {
    fn new(base: String) -> Self {
        Self {
            base,
            client: Client::builder(TokioExecutor::new()).build_http(),
        }
    }

    fn url(&self, path: &str, directory: Option<&str>) -> String {
        match directory {
            Some(d) if !d.is_empty() => format!("{}{path}?directory={}", self.base, encode(d)),
            _ => format!("{}{path}", self.base),
        }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        directory: Option<&str>,
        body: Option<Value>,
    ) -> Result<(u16, Value), String> {
        let mut req = hyper::Request::builder()
            .method(method)
            .uri(self.url(path, directory));
        let bytes = match &body {
            Some(b) => {
                req = req.header("content-type", "application/json");
                Bytes::from(b.to_string())
            }
            None => Bytes::new(),
        };
        let req = req.body(Full::new(bytes)).map_err(|e| e.to_string())?;
        let work = async {
            let res = self
                .client
                .request(req)
                .await
                .map_err(|e| format!("OpenCode request {method} {path} failed: {e}"))?;
            let status = res.status().as_u16();
            let raw = res
                .into_body()
                .collect()
                .await
                .map_err(|e| e.to_string())?
                .to_bytes();
            let value = serde_json::from_slice(&raw).unwrap_or_else(|_| {
                let text = String::from_utf8_lossy(&raw).trim().to_string();
                if text.is_empty() {
                    Value::Null
                } else {
                    json!(text)
                }
            });
            Ok((status, value))
        };
        tokio::time::timeout(REQUEST_TIMEOUT, work)
            .await
            .map_err(|_| format!("OpenCode request {method} {path} timed out"))?
    }

    /// `call` that fails on a non-2xx status.
    async fn ok(
        &self,
        method: &str,
        path: &str,
        directory: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, String> {
        let (status, value) = self.call(method, path, directory, body).await?;
        if (200..300).contains(&status) {
            Ok(value)
        } else {
            Err(format!(
                "OpenCode {method} {path} returned {status}: {}",
                mapper::error_message(&value)
            ))
        }
    }

    /// Opens an SSE stream; each `data:` record arrives parsed. The channel
    /// closes when the stream ends or fails.
    async fn sse(&self, path: &str) -> Result<mpsc::Receiver<Value>, String> {
        let req = hyper::Request::get(self.url(path, None))
            .header("accept", "text/event-stream")
            .body(Full::new(Bytes::new()))
            .map_err(|e| e.to_string())?;
        let res = tokio::time::timeout(REQUEST_TIMEOUT, self.client.request(req))
            .await
            .map_err(|_| "OpenCode event stream timed out".to_string())?
            .map_err(|e| format!("OpenCode event stream failed: {e}"))?;
        if !res.status().is_success() {
            return Err(format!("OpenCode event stream returned {}", res.status()));
        }
        let (tx, rx) = mpsc::channel(256);
        let mut body = res.into_body();
        tokio::spawn(async move {
            let mut buf = String::new();
            while let Some(Ok(frame)) = body.frame().await {
                let Ok(chunk) = frame.into_data() else {
                    continue;
                };
                buf.push_str(&String::from_utf8_lossy(&chunk).replace("\r\n", "\n"));
                while let Some(end) = buf.find("\n\n") {
                    let record: String = buf.drain(..end + 2).collect();
                    let data: Vec<&str> = record
                        .lines()
                        .filter_map(|l| l.strip_prefix("data:"))
                        .map(|l| l.strip_prefix(' ').unwrap_or(l))
                        .collect();
                    if data.is_empty() {
                        continue;
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(&data.join("\n")) {
                        if tx.send(v).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Ok(rx)
    }
}

// ---------------------------------------------------------------------------
// Server

struct Server {
    http: Http,
    child: tokio::sync::Mutex<Child>,
}

impl Server {
    async fn alive(&self) -> bool {
        matches!(self.child.lock().await.try_wait(), Ok(None))
    }
}

/// A free loopback port, never the daemon's well-known ones.
fn free_port() -> Result<u16, String> {
    for _ in 0..16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        if port != 9999 && port != 9969 {
            return Ok(port);
        }
    }
    Err("No free port for the OpenCode server".into())
}

async fn start_server(launch: &OpenCodeLaunch) -> Result<Server, String> {
    let port = free_port()?;
    let _ = std::fs::create_dir_all(&launch.home);
    let mut args = launch.args.clone();
    args.extend(["serve".into(), "--port".into(), port.to_string()]);
    let mut child = Command::new(&launch.command)
        .args(&args)
        .current_dir(&launch.home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Failed to start OpenCode ({}): {e}", launch.command))?;
    let stdout = child.stdout.take().ok_or("OpenCode stdout unavailable")?;
    let mut stderr = child.stderr.take().ok_or("OpenCode stderr unavailable")?;
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    {
        let stderr_buf = stderr_buf.clone();
        tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                let mut b = stderr_buf.lock().unwrap();
                if b.len() < 16_384 {
                    b.push_str(&String::from_utf8_lossy(&chunk[..n]));
                }
            }
        });
    }
    let (ready_tx, ready_rx) = oneshot::channel();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        let mut ready = Some(ready_tx);
        while let Ok(Some(line)) = lines.next_line().await {
            if line.contains("listening on") {
                if let Some(tx) = ready.take() {
                    let _ = tx.send(());
                }
            }
        }
    });
    let failed = |headline: &str| {
        let tail = stderr_buf.lock().unwrap().trim().to_string();
        if tail.is_empty() {
            headline.to_string()
        } else {
            format!("{headline}\nstderr: {tail}")
        }
    };
    match tokio::time::timeout(STARTUP_TIMEOUT, ready_rx).await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => {
            let status = child
                .wait()
                .await
                .map(|s| s.to_string())
                .unwrap_or_default();
            return Err(failed(&format!("OpenCode server exited ({status})")));
        }
        Err(_) => {
            let _ = child.kill().await;
            return Err(failed("OpenCode server startup timeout"));
        }
    }
    Ok(Server {
        http: Http::new(format!("http://127.0.0.1:{port}")),
        child: tokio::sync::Mutex::new(child),
    })
}

type ServerSlot = Arc<tokio::sync::Mutex<Option<Arc<Server>>>>;

async fn ensure_server(slot: &ServerSlot, launch: &OpenCodeLaunch) -> Result<Arc<Server>, String> {
    let mut guard = slot.lock().await;
    if let Some(s) = guard.as_ref() {
        if s.alive().await {
            return Ok(s.clone());
        }
    }
    let server = Arc::new(start_server(launch).await?);
    *guard = Some(server.clone());
    Ok(server)
}

// ---------------------------------------------------------------------------
// Provider

pub struct OpenCodeProvider {
    launch: OpenCodeLaunch,
    server: ServerSlot,
    /// Agent id to its OpenCode session id.
    sessions: Arc<Mutex<HashMap<String, String>>>,
}

impl OpenCodeProvider {
    /// A configured OpenCode: `command` replaces the binary.
    pub fn from_spec(spec: &crate::agents::provider::ProviderSpec) -> Self {
        let mut launch = OpenCodeLaunch::from_env();
        if let Some(command) = &spec.command {
            launch.command = command[0].clone();
            launch.args = command[1..].to_vec();
        }
        Self::new(launch)
    }

    pub fn new(launch: OpenCodeLaunch) -> Self {
        Self {
            launch,
            server: Arc::new(tokio::sync::Mutex::new(None)),
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

/// `parseModel`: `provider/model`, else an `opencode` model.
fn parse_model(model: &str) -> Value {
    match model.split_once('/') {
        Some((p, m)) => json!({ "providerID": p, "modelID": m }),
        None => json!({ "providerID": "opencode", "modelID": model }),
    }
}

/// `resolveOpenCodeRuntimeAgentId`.
fn runtime_agent(mode: Option<&str>) -> Option<String> {
    let mode = mode
        .map(str::trim)
        .filter(|m| !m.is_empty() && *m != "default")?;
    Some(if mode == "full-access" { "build" } else { mode }.to_string())
}

fn prompt_body(input: &TurnInput) -> Value {
    let mut body = Map::new();
    body.insert(
        "parts".into(),
        json!([{ "type": "text", "text": input.prompt }]),
    );
    if let Some(m) = input.model.as_deref().filter(|m| !m.trim().is_empty()) {
        body.insert("model".into(), parse_model(m));
    }
    if let Some(a) = runtime_agent(input.mode_id.as_deref()) {
        body.insert("agent".into(), json!(a));
    }
    if let Some(v) = input
        .thinking_option_id
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "default")
    {
        body.insert("variant".into(), json!(v));
    }
    if let Some(sp) = input
        .config
        .get("systemPrompt")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        body.insert("system".into(), json!(sp));
    }
    Value::Object(body)
}

fn auto_accept(input: &TurnInput) -> bool {
    input
        .config
        .pointer(&format!("/featureValues/{AUTO_ACCEPT}"))
        .and_then(Value::as_bool)
        == Some(true)
}

async fn ensure_session(
    http: &Http,
    sessions: &Mutex<HashMap<String, String>>,
    input: &TurnInput,
) -> Result<String, String> {
    let known = sessions.lock().unwrap().get(&input.agent_id).cloned();
    let candidate = known.or_else(|| {
        // Ids the manager made up are UUIDs; OpenCode's start with `ses`.
        input
            .session_id
            .starts_with("ses")
            .then(|| input.session_id.clone())
    });
    if let Some(id) = candidate {
        let (status, _) = http
            .call(
                "GET",
                &format!("/session/{}", encode(&id)),
                Some(&input.cwd),
                None,
            )
            .await?;
        if (200..300).contains(&status) {
            sessions
                .lock()
                .unwrap()
                .insert(input.agent_id.clone(), id.clone());
            return Ok(id);
        }
    }
    let created = http
        .ok("POST", "/session", Some(&input.cwd), Some(json!({})))
        .await?;
    let id = created
        .get("id")
        .and_then(Value::as_str)
        .ok_or("OpenCode did not return a session id")?
        .to_string();
    sessions
        .lock()
        .unwrap()
        .insert(input.agent_id.clone(), id.clone());
    Ok(id)
}

/// Asks the client, then answers OpenCode.
fn spawn_permission(
    http: Http,
    out: mpsc::Sender<ProviderEvent>,
    directory: String,
    request: Value,
) {
    tokio::spawn(async move {
        let (tx, rx) = oneshot::channel();
        let asked = out
            .send(ProviderEvent::Permission {
                request: request.clone(),
                reply: tx,
            })
            .await;
        let answer = match asked {
            Ok(()) => rx.await.ok(),
            Err(_) => None,
        }
        .unwrap_or_else(|| json!({ "behavior": "deny", "interrupt": true }));
        let id = encode(request["id"].as_str().unwrap_or(""));
        let deny = answer.get("behavior").and_then(Value::as_str) != Some("allow");
        if request["kind"] == "question" {
            let _ = if deny {
                http.call(
                    "POST",
                    &format!("/question/{id}/reject"),
                    Some(&directory),
                    None,
                )
                .await
            } else {
                let answers = mapper::question_answers(&request, &answer);
                http.call(
                    "POST",
                    &format!("/question/{id}/reply"),
                    Some(&directory),
                    Some(json!({ "answers": answers })),
                )
                .await
            };
            return;
        }
        let mut body = json!({ "reply": mapper::permission_reply(&answer) });
        if deny {
            if let Some(m) = answer.get("message").and_then(Value::as_str) {
                body["message"] = json!(m);
            }
        }
        let _ = http
            .call(
                "POST",
                &format!("/permission/{id}/reply"),
                Some(&directory),
                Some(body),
            )
            .await;
    });
}

async fn until_canceled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await.map(|_| ());
}

fn canceled() -> Value {
    json!({ "type": "turn_canceled", "provider": PROVIDER, "reason": "interrupted" })
}

async fn run(
    launch: OpenCodeLaunch,
    slot: ServerSlot,
    sessions: Arc<Mutex<HashMap<String, String>>>,
    input: TurnInput,
    out: mpsc::Sender<ProviderEvent>,
    mut cancel: watch::Receiver<bool>,
) {
    let fail = |message: String| {
        let out = out.clone();
        async move {
            let _ = out
                .send(ProviderEvent::Stream(json!({
                    "type": "turn_failed", "provider": PROVIDER, "error": message,
                })))
                .await;
        }
    };
    let server = match ensure_server(&slot, &launch).await {
        Ok(s) => s,
        Err(e) => return fail(e).await,
    };
    let http = server.http.clone();
    let session = match ensure_session(&http, &sessions, &input).await {
        Ok(s) => s,
        Err(e) => return fail(e).await,
    };
    let _ = out
        .send(ProviderEvent::Stream(json!({
            "type": "thread_started", "provider": PROVIDER, "sessionId": session,
        })))
        .await;
    if *cancel.borrow() {
        let _ = out.send(ProviderEvent::Stream(canceled())).await;
        return;
    }

    let mut events = match http.sse("/global/event").await {
        Ok(rx) => rx,
        Err(e) => return fail(e).await,
    };
    // Wait for `server.connected` so no event of this turn is missed.
    let connected = tokio::time::timeout(STREAM_READY_TIMEOUT, async {
        while let Some(record) = events.recv().await {
            if mapper::unwrap_global(&record).is_some_and(|e| e["type"] == "server.connected") {
                return true;
            }
        }
        false
    })
    .await;
    if connected != Ok(true) {
        return fail("OpenCode event stream did not connect".into()).await;
    }

    let directory = input.cwd.clone();
    let session_path = format!("/session/{}", encode(&session));
    if let Err(e) = http
        .ok(
            "POST",
            &format!("{session_path}/prompt_async"),
            Some(&directory),
            Some(prompt_body(&input)),
        )
        .await
    {
        return fail(e).await;
    }

    let auto = auto_accept(&input);
    let mut translator = Translator::new(&session);
    let mut interrupted = false;
    let grace = tokio::time::sleep(Duration::from_secs(365 * 24 * 3600));
    tokio::pin!(grace);
    loop {
        let record = tokio::select! {
            r = events.recv() => r,
            _ = until_canceled(&mut cancel), if !interrupted => {
                interrupted = true;
                grace.as_mut().reset(tokio::time::Instant::now() + CANCEL_GRACE);
                let abort_path = format!("{session_path}/abort");
                let abort = http.call("POST", &abort_path, Some(&directory), None);
                let _ = tokio::time::timeout(ABORT_TIMEOUT, abort).await;
                continue;
            }
            _ = &mut grace, if interrupted => {
                let _ = out.send(ProviderEvent::Stream(canceled())).await;
                return;
            }
        };
        let Some(record) = record else {
            if interrupted {
                let _ = out.send(ProviderEvent::Stream(canceled())).await;
                return;
            }
            // The server may have died; the next turn starts a new one.
            if !server.alive().await {
                let mut guard = slot.lock().await;
                if guard.as_ref().is_some_and(|s| Arc::ptr_eq(s, &server)) {
                    *guard = None;
                }
            }
            return fail("OpenCode event stream closed".into()).await;
        };
        let Some(ev) = mapper::unwrap_global(&record) else {
            continue;
        };
        for action in translator.translate(&ev) {
            match action {
                Action::Stream(mut e) => {
                    let terminal = super::provider::is_terminal(&e);
                    if terminal && interrupted {
                        e = canceled();
                    }
                    if out.send(ProviderEvent::Stream(e)).await.is_err() || terminal {
                        return;
                    }
                }
                Action::Permission(request) => {
                    if auto && request["kind"] == "tool" {
                        let id = encode(request["id"].as_str().unwrap_or(""));
                        let _ = http
                            .call(
                                "POST",
                                &format!("/permission/{id}/reply"),
                                Some(&directory),
                                Some(json!({ "reply": "once" })),
                            )
                            .await;
                    } else {
                        spawn_permission(http.clone(), out.clone(), directory.clone(), request);
                    }
                }
            }
        }
    }
}

impl Provider for OpenCodeProvider {
    fn id(&self) -> &str {
        PROVIDER
    }

    /// `OPENCODE_CAPABILITIES`, less what is not ported (MCP, rewind, listing,
    /// dynamic modes).
    fn capabilities(&self) -> Value {
        json!({
            "supportsStreaming": true,
            "supportsSessionPersistence": true,
            "supportsDynamicModes": false,
            "supportsMcpServers": false,
            "supportsReasoningStream": true,
            "supportsToolInvocations": true,
            "supportsRewindConversation": false,
            "supportsRewindFiles": false,
            "supportsRewindBoth": false,
        })
    }

    /// OpenCode's built-in primary agents.
    fn modes(&self) -> Value {
        json!([
            { "id": "build", "label": "Build", "description": "The default agent with all tools enabled." },
            { "id": "plan", "label": "Plan", "description": "Read-only agent for analysis and planning." },
        ])
    }

    fn async_history(&self) -> bool {
        true
    }

    fn load_history(&self, persistence: Value) -> BoxHistory {
        let (slot, launch) = (self.server.clone(), self.launch.clone());
        Box::pin(async move {
            let Some(session) = persistence
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("ses"))
                .map(str::to_owned)
            else {
                return Vec::new();
            };
            let directory = persistence
                .pointer("/metadata/cwd")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let Ok(server) = ensure_server(&slot, &launch).await else {
                return Vec::new();
            };
            server
                .http
                .ok(
                    "GET",
                    &format!("/session/{}/message", encode(&session)),
                    directory.as_deref(),
                    None,
                )
                .await
                .map(|m| mapper::history_items(&m))
                .unwrap_or_default()
        })
    }

    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFut {
        let (launch, slot, sessions) = (
            self.launch.clone(),
            self.server.clone(),
            self.sessions.clone(),
        );
        Box::pin(async move {
            let agent = input.agent_id.clone();
            run(launch, slot, sessions.clone(), input, out, cancel).await;
            if agent.starts_with("internal-") {
                sessions.lock().unwrap().remove(&agent);
            }
        })
    }
}

#[cfg(test)]
mod tests;
