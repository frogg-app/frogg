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
//! Images go as `file` parts (data URLs). The agent's MCP servers are added
//! through `POST /mcp` before its first prompt on a server. A `/name args`
//! prompt naming a listed command runs through `session/{id}/command`
//! (`/compact` and `/summarize` through `session/{id}/summarize`). Models come
//! from `GET /provider`, modes from `GET /agent`. Closing an agent aborts its
//! session (deleting it for internal one-shot agents) and stops the shared
//! server once no agent holds it, as the TS server manager does.
//!
//! Binary: `FROGG_OPENCODE_BIN` when set, else `opencode` on PATH.
//!
//! Child sessions, grandchildren included, stream as `provider_subagent` events
//! (see [`mapper`]) with their presentation subtitle (agent, model, variant,
//! tokens). The children a session has are kept across turns; the first time a
//! session is seen (a history load after a restart or resume, or its first
//! turn) they are discovered from `GET /session/{id}/children`, with a status
//! snapshot from `GET /session/status` and their transcripts replayed
//! (`hydrateChildSessions`). Each later turn re-snapshots the status of known
//! children and picks up new ones. A prompt sent while a turn runs steers it
//! through another `prompt_async` (`steerActiveTurn`). Not ported yet: the
//! Frogg bridge plugin, rewind, importable sessions, and server generations
//! rotated per runtime env.

mod agent_env;
pub mod mapper;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Child;
use tokio::sync::{mpsc, oneshot, watch};

use super::provider::{
    BoxFut, BoxHistory, BoxResult, BoxSteer, BoxValue, ImageInput, Provider, ProviderEvent,
    TurnInput,
};
use mapper::{Action, Presentation, Translator};

pub const PROVIDER: &str = "opencode";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const STREAM_READY_TIMEOUT: Duration = Duration::from_secs(45);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// `OPENCODE_CHILD_SESSION_HYDRATION_LIMIT`.
const CHILD_LIMIT: usize = 100;
/// `interrupt` caps its wait for `session.abort` at 2s.
const ABORT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a canceled turn waits for OpenCode's own terminal event.
const CANCEL_GRACE: Duration = Duration::from_secs(5);
const AUTO_ACCEPT: &str = "auto_accept";
/// `MCP_ALREADY_PRESENT_ERROR_TOKENS`.
const MCP_ALREADY_PRESENT: [&str; 3] = ["already", "exists", "connected"];
/// `OPENCODE_DEFAULT_VARIANT_ID`.
const DEFAULT_VARIANT: &str = "default";

#[derive(Debug, Clone)]
pub struct OpenCodeLaunch {
    pub command: String,
    pub args: Vec<String>,
    /// The server's cwd: a neutral directory so OpenCode does not index $HOME.
    pub home: PathBuf,
    /// Merged over the daemon's environment (`agents.providers.<id>.env`).
    pub env: Vec<(String, String)>,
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
            env: Vec::new(),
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

/// Splits an SSE stream into records. It works on bytes: a network chunk can end inside a
/// character or a line break.
#[derive(Default)]
struct SseRecords {
    buf: Vec<u8>,
    /// How far `buf` was searched for the end of a record.
    searched: usize,
}

impl SseRecords {
    /// The JSON `data:` of each record `chunk` completes.
    fn push(&mut self, chunk: &[u8]) -> Vec<Value> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(end) = self.record_end() {
            let record: Vec<u8> = self.buf.drain(..end).collect();
            self.searched = 0;
            let record = String::from_utf8_lossy(&record);
            let data: Vec<&str> = record
                .lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(|l| l.strip_prefix(' ').unwrap_or(l))
                .collect();
            if !data.is_empty() {
                out.extend(serde_json::from_str(&data.join("\n")).ok());
            }
        }
        // The last bytes may be the start of a record's end.
        self.searched = self.buf.len().saturating_sub(2);
        out
    }

    /// Past the first empty line.
    fn record_end(&self) -> Option<usize> {
        (self.searched..self.buf.len()).find_map(|at| {
            let rest = &self.buf[at..];
            [&b"\n\n"[..], b"\n\r\n"]
                .into_iter()
                .find(|end| rest.starts_with(end))
                .map(|end| at + end.len())
        })
    }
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
            let mut records = SseRecords::default();
            while let Some(Ok(frame)) = body.frame().await {
                let Ok(chunk) = frame.into_data() else {
                    continue;
                };
                for value in records.push(&chunk) {
                    if tx.send(value).await.is_err() {
                        return;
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
    /// Agents whose MCP servers this server has registered.
    mcp_agents: Mutex<HashSet<String>>,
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
    let mut command = crate::command::tool_for(&launch.command, &launch.env);
    crate::command::args(&mut command, &args);
    command
        .current_dir(&launch.home)
        .envs(launch.env.iter().cloned())
        // Not those of whatever started the daemon: see `agent_env`.
        .env_remove("FROGG_AGENT_ID")
        .env_remove("FROGG_AGENT_CWD")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let set = launch.env.iter().rfind(|(k, _)| k == agent_env::CONFIG_ENV);
    let config = set
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var(agent_env::CONFIG_ENV).ok());
    match agent_env::install(&launch.home, config.as_deref()) {
        Ok(config) => {
            command.env(agent_env::CONFIG_ENV, config);
        }
        Err(error) => {
            tracing::warn!(%error, "commands OpenCode runs will not know which agent they belong to")
        }
    }
    crate::command::without_daemon_env(&mut command);
    let mut child = super::procs::spawn(command)
        .map_err(|e| format!("Failed to start OpenCode ({}): {e}", launch.command))?;
    super::procs::track(child.id(), &launch.command);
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
            super::procs::kill(&mut child).await;
            let _ = child.wait().await;
            return Err(failed("OpenCode server startup timeout"));
        }
    }
    Ok(Server {
        http: Http::new(format!("http://127.0.0.1:{port}")),
        child: tokio::sync::Mutex::new(child),
        mcp_agents: Mutex::default(),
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
    id: String,
    launch: OpenCodeLaunch,
    server: ServerSlot,
    /// Agent id to its OpenCode session id.
    sessions: Arc<Mutex<HashMap<String, String>>>,
    /// `AgentMode[]` the server reported (`GET /agent`).
    modes: Arc<Mutex<Option<Value>>>,
    /// Turns under way; the server is not stopped while any runs.
    active: Arc<AtomicUsize>,
    /// Child sessions followed per OpenCode session, kept across turns.
    children: Children,
    /// Running turns by agent id, for steering.
    running: Arc<Mutex<HashMap<String, Running>>>,
}

type Children = Arc<Mutex<HashMap<String, HashMap<String, Presentation>>>>;

/// What a steer needs of a running turn.
#[derive(Clone)]
struct Running {
    http: Http,
    session: String,
    input: TurnInput,
}

impl OpenCodeProvider {
    /// A configured OpenCode: `id` names its events, `command` replaces the
    /// binary and `env` is merged into the server's environment.
    pub fn from_spec(spec: &crate::agents::provider::ProviderSpec) -> Self {
        let mut launch = OpenCodeLaunch::from_env();
        if let Some(command) = spec.command.as_ref().filter(|c| !c.is_empty()) {
            launch.command = command[0].clone();
            launch.args = command[1..].to_vec();
        }
        launch
            .env
            .extend(spec.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        let mut provider = Self::new(launch);
        if !spec.id.is_empty() {
            provider.id = spec.id.clone();
        }
        provider
    }

    pub fn new(launch: OpenCodeLaunch) -> Self {
        Self {
            id: PROVIDER.into(),
            launch,
            server: Arc::new(tokio::sync::Mutex::new(None)),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            modes: Arc::default(),
            active: Arc::default(),
            children: Arc::default(),
            running: Arc::default(),
        }
    }
}

/// `isOpenCodeDefinitiveSteerRejection`'s message test: the session is gone
/// or not running.
fn steer_rejected(message: &str) -> bool {
    let lower = message.to_lowercase();
    let Some(at) = lower.find("session") else {
        return false;
    };
    let rest = lower[at + "session".len()..].trim_start();
    let rest = rest
        .strip_prefix("is ")
        .map(str::trim_start)
        .unwrap_or(rest);
    ["not found", "inactive", "not active", "not running"]
        .iter()
        .any(|p| rest.starts_with(p))
}

/// `recoverChildStatus`: busy or retrying is running; an errored last
/// assistant message failed; otherwise completed when the snapshot was read or
/// the last assistant message finished.
fn recovered_status(
    snapshot: Option<&Value>,
    child: &str,
    messages: &Value,
) -> Option<&'static str> {
    let kind = snapshot
        .and_then(|s| s.get(child))
        .and_then(|s| s.get("type"));
    if snapshot.is_none() || matches!(kind.and_then(Value::as_str), Some("busy" | "retry")) {
        return Some("running");
    }
    let last = messages
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|m| m.pointer("/info/role").and_then(Value::as_str) == Some("assistant"));
    if last
        .and_then(|m| m.pointer("/info/error"))
        .is_some_and(|e| !e.is_null())
    {
        return Some("failed");
    }
    Some("completed")
}

/// `GET /session/status` for a directory: session id to `{type}`; None when
/// it cannot be read.
async fn status_snapshot(http: &Http, directory: &str) -> Option<Value> {
    http.ok("GET", "/session/status", Some(directory), None)
        .await
        .ok()
        .filter(Value::is_object)
}

/// `hydrateChildSessions`: the child sessions of `session` (breadth first,
/// grandchildren included) that `known` does not hold yet, as descriptor
/// upserts with a status snapshot, replayed transcripts and presentation from
/// their last assistant message. Children already known get a status upsert
/// when the snapshot changes what was last sent. Updates `known`.
async fn discover_children(
    http: &Http,
    session: &str,
    directory: &str,
    known: &mut HashMap<String, Presentation>,
) -> Vec<Value> {
    let mut queue =
        std::collections::VecDeque::from([(session.to_string(), directory.to_string())]);
    let mut visited = HashSet::new();
    let mut found = Vec::new();
    while let Some((parent, dir)) = queue.pop_front() {
        if visited.len() >= CHILD_LIMIT || !visited.insert(parent.clone()) {
            continue;
        }
        let path = format!("/session/{}/children", encode(&parent));
        let Ok(list) = http.ok("GET", &path, Some(&dir), None).await else {
            continue;
        };
        for info in list.as_array().into_iter().flatten() {
            let Some(id) = info
                .get("id")
                .and_then(Value::as_str)
                .filter(|i| !i.is_empty())
            else {
                continue;
            };
            let child_dir = info
                .get("directory")
                .and_then(Value::as_str)
                .filter(|d| !d.is_empty())
                .unwrap_or(&dir)
                .to_string();
            found.push((info.clone(), child_dir.clone()));
            if visited.len() + queue.len() < CHILD_LIMIT {
                queue.push_back((id.to_string(), child_dir));
            }
        }
    }
    let mut snapshots: HashMap<String, Option<Value>> = HashMap::new();
    let mut out = Vec::new();
    for (info, dir) in found {
        let id = info["id"].as_str().unwrap_or("").to_string();
        if !snapshots.contains_key(&dir) {
            let snapshot = status_snapshot(http, &dir).await;
            snapshots.insert(dir.clone(), snapshot);
        }
        let snapshot = snapshots[&dir].as_ref();
        let messages = http
            .ok(
                "GET",
                &format!("/session/{}/message", encode(&id)),
                Some(&dir),
                None,
            )
            .await
            .unwrap_or(Value::Null);
        let status = recovered_status(snapshot, &id, &messages);
        if let Some(presentation) = known.get_mut(&id) {
            // Known from an earlier turn: only its status may have moved on.
            if let Some(status) = status.filter(|s| presentation.status.as_deref() != Some(s)) {
                presentation.status = Some(status.into());
                out.push(mapper::status_upsert(&id, status));
            }
            continue;
        }
        let mut presentation = Presentation::default();
        out.push(mapper::detected_upsert(&info, &mut presentation, status));
        // Finished messages only, as `hydrateChildSessionTimeline` replays.
        let finished: Vec<Value> = messages
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| {
                m.pointer("/info/role").and_then(Value::as_str) != Some("assistant")
                    || m.pointer("/info/time/completed").is_some()
            })
            .cloned()
            .collect();
        for item in mapper::history_items(&Value::Array(finished)) {
            out.push(json!({ "type": "provider_subagent", "provider": PROVIDER,
                "event": { "type": "timeline", "id": id, "item": item } }));
        }
        // `emitHydratedChildPresentation`.
        let last = messages
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .find(|m| m.pointer("/info/role").and_then(Value::as_str) == Some("assistant"));
        if let Some(e) = last.and_then(|m| presentation.assistant_upsert(&id, &m["info"])) {
            out.push(e);
        }
        known.insert(id, presentation);
    }
    out
}

/// The server, starting it when needed, with the mode list fetched once.
async fn server_with_modes(
    slot: &ServerSlot,
    launch: &OpenCodeLaunch,
    modes: &Mutex<Option<Value>>,
) -> Result<Arc<Server>, String> {
    let server = ensure_server(slot, launch).await?;
    if modes.lock().unwrap().is_none() {
        if let Ok(agents) = server.http.ok("GET", "/agent", None, None).await {
            *modes.lock().unwrap() = Some(server_modes(&agents));
        }
    }
    Ok(server)
}

/// `DEFAULT_MODES`.
fn default_modes() -> Value {
    json!([
        { "id": "build", "label": "Build", "description": "The default agent with all tools enabled." },
        { "id": "plan", "label": "Plan", "description": "Read-only agent for analysis and planning." },
    ])
}

/// `fetchModesFromClient`: selectable primary agents, built-ins first.
pub fn server_modes(agents: &Value) -> Value {
    let defaults = default_modes();
    let defaults = defaults.as_array().unwrap();
    let mut modes: Vec<Value> = agents
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| {
            matches!(
                a.get("mode").and_then(Value::as_str),
                Some("primary" | "all")
            ) && a.get("hidden").and_then(Value::as_bool) != Some(true)
        })
        .filter_map(|a| {
            let name = a.get("name").and_then(Value::as_str)?;
            if name == "full-access" {
                return None;
            }
            let mut label = name.to_string();
            if let Some(first) = label.get(..1) {
                label = format!("{}{}", first.to_uppercase(), &name[1..]);
            }
            let description = a
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(|d| json!(d))
                .or_else(|| {
                    defaults
                        .iter()
                        .find(|m| m["id"] == name)
                        .map(|m| m["description"].clone())
                });
            let mut mode = json!({ "id": name, "label": label, "icon": "Bot" });
            if let Some(d) = description {
                mode["description"] = d;
            }
            Some(mode)
        })
        .collect();
    let rank = |m: &Value| {
        defaults
            .iter()
            .position(|d| d["id"] == m["id"])
            .unwrap_or(usize::MAX)
    };
    modes.sort_by(|a, b| {
        rank(a).cmp(&rank(b)).then_with(|| {
            a["label"]
                .as_str()
                .unwrap_or("")
                .cmp(b["label"].as_str().unwrap_or(""))
        })
    });
    Value::Array(modes)
}

/// `fetchModelsFromClient`: the models of every connected (or API) provider.
pub fn server_models(provider_id: &str, providers: &Value) -> Result<Value, String> {
    let connected: HashSet<&str> = providers
        .get("connected")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let all = providers
        .get("all")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let accessible: Vec<&Value> = all
        .iter()
        .filter(|p| {
            p.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| connected.contains(id))
                || p.get("source").and_then(Value::as_str) == Some("api")
        })
        .collect();
    if accessible.is_empty() {
        return Err(
            "OpenCode has no connected providers. Please authenticate with at least one \
            provider (e.g., openai, anthropic), set appropriate environment variables (e.g., \
            OPENAI_API_KEY), or log in to OpenCode Go via the console."
                .into(),
        );
    }
    let mut out = Vec::new();
    for provider in accessible {
        let pid = provider.get("id").and_then(Value::as_str).unwrap_or("");
        let pname = provider.get("name").and_then(Value::as_str).unwrap_or(pid);
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        for (model_id, model) in models {
            let family = model.get("family").and_then(Value::as_str);
            let variants: Vec<&String> = model
                .get("variants")
                .and_then(Value::as_object)
                .map(|v| v.keys().collect())
                .unwrap_or_default();
            let mut metadata = json!({
                "providerId": pid,
                "providerName": pname,
                "modelId": model_id,
                "family": family,
                "releaseDate": model.get("release_date"),
                "supportsAttachments": model.get("attachment"),
                "supportsReasoning": model.get("reasoning"),
                "supportsToolCall": model.get("tool_call"),
                "cost": model.get("cost"),
            });
            if let Some(context) = model
                .pointer("/limit/context")
                .and_then(Value::as_f64)
                .filter(|n| *n > 0.0)
            {
                metadata["contextWindowMaxTokens"] = json!(context);
            }
            if let Some(limit) = model.get("limit").filter(|l| l.is_object()) {
                metadata["limit"] = limit.clone();
            }
            if let Some(m) = metadata.as_object_mut() {
                m.retain(|_, v| !v.is_null());
            }
            let mut definition = json!({
                "provider": provider_id,
                "id": format!("{pid}/{model_id}"),
                "label": model.get("name").and_then(Value::as_str).unwrap_or(model_id),
                "description": format!("{pname} - {}", family.unwrap_or("")).trim().to_string(),
                "metadata": metadata,
            });
            if !variants.is_empty() {
                let mut options =
                    vec![json!({ "id": DEFAULT_VARIANT, "label": "Default", "isDefault": true })];
                options.extend(variants.iter().map(|v| json!({ "id": v, "label": v })));
                definition["thinkingOptions"] = json!(options);
                definition["defaultThinkingOptionId"] = json!(DEFAULT_VARIANT);
            }
            out.push(definition);
        }
    }
    Ok(Value::Array(out))
}

/// `OPENCODE_HANDLED_BUILTIN_SLASH_COMMANDS` plus the server's commands
/// (`listOpenCodeCommandsFromSdk`).
pub fn merge_commands(listed: Option<&Value>) -> Value {
    let mut commands: Vec<Value> = ["compact", "summarize"]
        .iter()
        .map(|name| {
            json!({ "name": name, "description": "Compact the current session",
                    "argumentHint": "", "kind": "command" })
        })
        .collect();
    for cmd in listed.and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = cmd.get("name").and_then(Value::as_str) else {
            continue;
        };
        let hints: Vec<&str> = cmd
            .get("hints")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let entry = json!({
            "name": name,
            "description": cmd.get("description").and_then(Value::as_str).unwrap_or(""),
            "argumentHint": hints.join(" "),
            "kind": if cmd.get("source").and_then(Value::as_str) == Some("skill") { "skill" } else { "command" },
        });
        match commands.iter_mut().find(|c| c["name"] == name) {
            Some(existing) => *existing = entry,
            None => commands.push(entry),
        }
    }
    Value::Array(commands)
}

async fn list_server_commands(http: &Http, directory: &str) -> Value {
    let listed = http.ok("GET", "/command", Some(directory), None).await.ok();
    merge_commands(listed.as_ref())
}

/// `parseSlashCommandInput`: `/name args` to the name and trimmed arguments.
pub fn parse_slash_command(text: &str) -> Option<(String, String)> {
    let rest = text.trim().strip_prefix('/')?;
    let (name, args) = match rest.find(char::is_whitespace) {
        Some(at) => (&rest[..at], rest[at..].trim()),
        None => (rest, ""),
    };
    if name.is_empty() || name.contains('/') {
        return None;
    }
    Some((name.to_string(), args.to_string()))
}

/// `toOpenCodeMcpConfig`.
pub fn mcp_config(config: &Value) -> Value {
    let enabled = json!(true);
    if config.get("type").and_then(Value::as_str) == Some("stdio") {
        let mut command = vec![config.get("command").cloned().unwrap_or(Value::Null)];
        command.extend(
            config
                .get("args")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        );
        let mut out = json!({ "type": "local", "command": command, "enabled": enabled });
        if let Some(env) = config.get("env").filter(|e| e.is_object()) {
            out["environment"] = env.clone();
        }
        return out;
    }
    let mut out = json!({ "type": "remote", "url": config.get("url"), "enabled": enabled });
    if let Some(headers) = config.get("headers").filter(|h| h.is_object()) {
        out["headers"] = headers.clone();
    }
    out
}

/// `ensureMcpServersConfigured`: registers the agent's MCP servers once per
/// server. A server OpenCode already has is fine.
async fn register_mcp(server: &Server, input: &TurnInput) -> Result<(), String> {
    let Some(servers) = input
        .mcp_servers
        .as_ref()
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
    else {
        return Ok(());
    };
    if server.mcp_agents.lock().unwrap().contains(&input.agent_id) {
        return Ok(());
    }
    for (name, config) in servers {
        let body = json!({ "name": name, "config": mcp_config(config) });
        let (status, value) = server
            .http
            .call("POST", "/mcp", Some(&input.cwd), Some(body))
            .await?;
        let error = if (200..300).contains(&status) {
            value
                .get(name)
                .filter(|e| e.get("status").and_then(Value::as_str) == Some("failed"))
                .map(|e| {
                    e.get("error")
                        .map(mapper::error_message)
                        .unwrap_or_else(|| format!("OpenCode reported MCP server '{name}' failed"))
                })
        } else {
            Some(mapper::error_message(&value))
        };
        if let Some(error) = error {
            let lower = error.to_lowercase();
            if !MCP_ALREADY_PRESENT.iter().any(|t| lower.contains(t)) {
                return Err(format!(
                    "Failed to add OpenCode MCP server '{name}': {error}"
                ));
            }
        }
    }
    server
        .mcp_agents
        .lock()
        .unwrap()
        .insert(input.agent_id.clone());
    Ok(())
}

/// `toOpenCodeDataUrl` and `getOpenCodeAttachmentExtension`.
fn file_part(ordinal: usize, mime_type: &str, data: &str) -> Value {
    let (mime, url) = match data
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
    {
        Some((mime, _)) if !mime.is_empty() && !mime.contains(',') => {
            (mime.to_string(), data.to_string())
        }
        _ => (
            mime_type.to_string(),
            format!("data:{mime_type};base64,{data}"),
        ),
    };
    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        _ => "bin",
    };
    json!({ "type": "file", "mime": mime, "filename": format!("attachment-{ordinal}.{ext}"), "url": url })
}

/// Replaces the built-in provider id in an event or request.
fn stamp(mut value: Value, id: &str) -> Value {
    if id != PROVIDER {
        if let Some(obj) = value.as_object_mut() {
            if obj.contains_key("provider") {
                obj.insert("provider".into(), json!(id));
            }
        }
    }
    value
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
    // `buildOpenCodePromptParts`: the text, then each image as a file part.
    let mut parts = Vec::new();
    if !input.prompt.is_empty() || input.images.is_empty() {
        parts.push(json!({ "type": "text", "text": input.prompt }));
    }
    for (i, image) in input.images.iter().enumerate() {
        parts.push(file_part(i + 1, &image.mime_type, &image.data));
    }
    body.insert("parts".into(), Value::Array(parts));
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

/// Posts a command endpoint in the background; its error (not a timeout,
/// which only means the command is still running) is sent on `failed`.
fn spawn_dispatch(
    http: Http,
    path: String,
    directory: String,
    body: Value,
    failed: mpsc::Sender<String>,
) {
    tokio::spawn(async move {
        match http.ok("POST", &path, Some(&directory), Some(body)).await {
            Err(error) if !error.ends_with("timed out") => {
                let _ = failed.send(error).await;
            }
            _ => {}
        }
    });
}

async fn until_canceled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await.map(|_| ());
}

fn canceled() -> Value {
    json!({ "type": "turn_canceled", "provider": PROVIDER, "reason": "interrupted" })
}

/// Everything a turn needs from its provider.
#[derive(Clone)]
struct TurnCtx {
    id: String,
    launch: OpenCodeLaunch,
    slot: ServerSlot,
    sessions: Arc<Mutex<HashMap<String, String>>>,
    modes: Arc<Mutex<Option<Value>>>,
    children: Children,
    running: Arc<Mutex<HashMap<String, Running>>>,
}

/// How a turn's prompt is sent.
enum Dispatch {
    Prompt,
    Command(String, String),
    Summarize,
}

async fn run(
    ctx: TurnCtx,
    input: TurnInput,
    out: mpsc::Sender<ProviderEvent>,
    mut cancel: watch::Receiver<bool>,
) {
    let TurnCtx {
        id: provider_id,
        launch,
        slot,
        sessions,
        modes,
        children,
        running,
    } = ctx;
    let agent_id = input.agent_id.clone();
    // Stamps this provider's id on what leaves the turn. The forwarder
    // outlives the turn for permission tasks still answering; the turn waits
    // only until its terminal event is through.
    let (tx, mut rx) = mpsc::channel::<ProviderEvent>(64);
    let (done_tx, done_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let mut done = Some(done_tx);
        while let Some(event) = rx.recv().await {
            let (event, terminal) = match event {
                ProviderEvent::Stream(e) => {
                    let terminal = super::provider::is_terminal(&e);
                    (ProviderEvent::Stream(stamp(e, &provider_id)), terminal)
                }
                ProviderEvent::Permission { request, reply } => (
                    ProviderEvent::Permission {
                        request: stamp(request, &provider_id),
                        reply,
                    },
                    false,
                ),
                other => (other, false),
            };
            if out.send(event).await.is_err() {
                break;
            }
            if terminal {
                if let Some(d) = done.take() {
                    let _ = d.send(());
                }
            }
        }
    });
    let shared = Shared {
        children: &children,
        running: &running,
    };
    run_inner(
        &launch,
        &slot,
        &sessions,
        &modes,
        shared,
        input,
        tx,
        &mut cancel,
    )
    .await;
    running.lock().unwrap().remove(&agent_id);
    let _ = done_rx.await;
}

/// Provider state a turn reads and updates.
struct Shared<'a> {
    children: &'a Children,
    running: &'a Mutex<HashMap<String, Running>>,
}

#[allow(clippy::too_many_arguments)]
async fn run_inner(
    launch: &OpenCodeLaunch,
    slot: &ServerSlot,
    sessions: &Mutex<HashMap<String, String>>,
    modes: &Mutex<Option<Value>>,
    shared: Shared<'_>,
    input: TurnInput,
    out: mpsc::Sender<ProviderEvent>,
    cancel: &mut watch::Receiver<bool>,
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
    let server = match server_with_modes(slot, launch, modes).await {
        Ok(s) => s,
        Err(e) => return fail(e).await,
    };
    let http = server.http.clone();
    let session = match ensure_session(&http, sessions, &input).await {
        Ok(s) => s,
        Err(e) => return fail(e).await,
    };
    if let Err(error) = agent_env::bind(&launch.home, &session, input.agent_env()) {
        tracing::warn!(%error, "commands of this OpenCode session will not know their agent");
    }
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

    if let Err(e) = register_mcp(&server, &input).await {
        return fail(e).await;
    }

    let directory = input.cwd.clone();
    let session_path = format!("/session/{}", encode(&session));
    // `resolveSlashCommandInvocation`: a text-only `/name` naming a listed command.
    let mut dispatch = Dispatch::Prompt;
    if input.images.is_empty() {
        if let Some((name, args)) = parse_slash_command(&input.prompt) {
            let listed = list_server_commands(&http, &directory).await;
            if listed
                .as_array()
                .is_some_and(|l| l.iter().any(|c| c["name"] == name.as_str()))
            {
                dispatch = if name == "compact" || name == "summarize" {
                    Dispatch::Summarize
                } else {
                    Dispatch::Command(name, args)
                };
            }
        }
    }
    let mut translator = Translator::new(&session);
    if matches!(dispatch, Dispatch::Prompt) {
        translator.pending_user_text = Some(input.prompt.clone());
    }
    // Children of earlier turns: discovered once per session, then followed
    // across turns, with a fresh status snapshot each turn.
    let mut known = shared
        .children
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .unwrap_or_default();
    for event in discover_children(&http, &session, &directory, &mut known).await {
        if out.send(ProviderEvent::Stream(event)).await.is_err() {
            return;
        }
    }
    for (child, presentation) in &known {
        translator.adopt_child(child, presentation.clone());
    }
    shared
        .children
        .lock()
        .unwrap()
        .insert(session.clone(), known);
    // Command endpoints answer when the work ends, so they run beside the
    // event loop; a failure they report ends the turn.
    let (dispatch_tx, mut dispatch_rx) = mpsc::channel::<String>(1);
    let model = input.model.as_deref().filter(|m| !m.trim().is_empty());
    match dispatch {
        Dispatch::Prompt => {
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
            shared.running.lock().unwrap().insert(
                input.agent_id.clone(),
                Running {
                    http: http.clone(),
                    session: session.clone(),
                    input: input.clone(),
                },
            );
        }
        Dispatch::Summarize => {
            translator.suppress_assistant = true;
            let mut body = json!({});
            if let Some(m) = model {
                let parsed = parse_model(m);
                body["providerID"] = parsed["providerID"].clone();
                body["modelID"] = parsed["modelID"].clone();
            }
            spawn_dispatch(
                http.clone(),
                format!("{session_path}/summarize"),
                directory.clone(),
                body,
                dispatch_tx,
            );
        }
        Dispatch::Command(name, args) => {
            let full = prompt_body(&input);
            let mut body = json!({ "command": name, "arguments": args });
            if let Some(m) = model {
                body["model"] = json!(m);
            }
            for key in ["agent", "variant"] {
                if let Some(v) = full.get(key) {
                    body[key] = v.clone();
                }
            }
            spawn_dispatch(
                http.clone(),
                format!("{session_path}/command"),
                directory.clone(),
                body,
                dispatch_tx,
            );
        }
    }

    let auto = auto_accept(&input);
    let mut interrupted = false;
    let grace = tokio::time::sleep(Duration::from_secs(365 * 24 * 3600));
    tokio::pin!(grace);
    loop {
        let record = tokio::select! {
            r = events.recv() => r,
            Some(error) = dispatch_rx.recv(), if !interrupted => {
                return fail(error).await;
            }
            _ = until_canceled(cancel), if !interrupted => {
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
        let actions = translator.translate(&ev);
        if actions
            .iter()
            .any(|a| matches!(a, Action::Stream(e) if e["type"] == "provider_subagent"))
        {
            shared
                .children
                .lock()
                .unwrap()
                .insert(session.clone(), translator.known_children());
        }
        for action in actions {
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
        &self.id
    }

    fn available(&self) -> bool {
        crate::agents::provider::on_path(&self.launch.command)
    }

    /// `OPENCODE_CAPABILITIES`, less what is not ported (listing, dynamic
    /// modes).
    fn capabilities(&self) -> Value {
        json!({
            "supportsStreaming": true,
            "supportsSessionPersistence": true,
            "supportsDynamicModes": false,
            "supportsMcpServers": true,
            "supportsReasoningStream": true,
            "supportsToolInvocations": true,
            "supportsRewindConversation": false,
            "supportsRewindFiles": false,
            "supportsRewindBoth": true,
        })
    }

    /// The server's primary agents once it has reported them, else
    /// OpenCode's built-in ones.
    fn modes(&self) -> Value {
        self.modes
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(default_modes)
    }

    fn models(&self, cwd: &str) -> BoxValue {
        let (slot, launch, modes, id) = (
            self.server.clone(),
            self.launch.clone(),
            self.modes.clone(),
            self.id.clone(),
        );
        let directory = if cwd.is_empty() {
            launch.home.to_string_lossy().into_owned()
        } else {
            cwd.to_string()
        };
        Box::pin(async move {
            let server = server_with_modes(&slot, &launch, &modes).await?;
            let providers = server
                .http
                .ok("GET", "/provider", Some(&directory), None)
                .await
                .map_err(|e| format!("Failed to fetch OpenCode providers: {e}"))?;
            server_models(&id, &providers)
        })
    }

    fn list_commands(&self, agent_id: Option<&str>, cwd: &str, config: Value) -> BoxValue {
        // `listDraftCommands`: a draft without a model lists nothing.
        let has_model = config
            .get("model")
            .and_then(Value::as_str)
            .is_some_and(|m| !m.is_empty());
        if agent_id.is_none() && !has_model {
            return Box::pin(async { Ok(json!([])) });
        }
        let (slot, launch, modes) = (self.server.clone(), self.launch.clone(), self.modes.clone());
        let cwd = cwd.to_string();
        Box::pin(async move {
            let server = server_with_modes(&slot, &launch, &modes).await?;
            Ok(list_server_commands(&server.http, &cwd).await)
        })
    }

    /// Aborts the agent's session (deleting an internal one-shot agent's),
    /// then stops the server once no agent or turn holds it.
    fn close(&self, agent_id: &str) -> BoxResult {
        let (slot, sessions, active) = (
            self.server.clone(),
            self.sessions.clone(),
            self.active.clone(),
        );
        let agent_id = agent_id.to_string();
        let home = self.launch.home.clone();
        Box::pin(async move {
            let session = sessions.lock().unwrap().remove(&agent_id);
            if let Some(session) = &session {
                agent_env::unbind(&home, session);
            }
            let server = slot.lock().await.clone();
            if let (Some(session), Some(server)) = (session, server.as_ref()) {
                server.mcp_agents.lock().unwrap().remove(&agent_id);
                if server.alive().await {
                    let path = format!("/session/{}", encode(&session));
                    let abort_path = format!("{path}/abort");
                    let abort = server.http.call("POST", &abort_path, None, None);
                    let _ = tokio::time::timeout(ABORT_TIMEOUT, abort).await;
                    if crate::agents::provider::is_internal(&agent_id) {
                        let _ = server.http.call("DELETE", &path, None, None).await;
                    }
                }
            }
            if sessions.lock().unwrap().is_empty() && active.load(Ordering::SeqCst) == 0 {
                let mut guard = slot.lock().await;
                if sessions.lock().unwrap().is_empty() && active.load(Ordering::SeqCst) == 0 {
                    if let Some(server) = guard.take() {
                        let mut child = server.child.lock().await;
                        crate::agents::procs::kill(&mut child).await;
                        let _ = child.wait().await;
                    }
                }
            }
            Ok(())
        })
    }

    fn async_history(&self) -> bool {
        true
    }

    fn supports_steer(&self) -> bool {
        true
    }

    /// `steerActiveTurn`: another `prompt_async` on the running turn's session,
    /// which OpenCode folds into the turn. A slash command naming a listed
    /// command is not steered; a 404 or an inactive session means the turn
    /// cannot take it.
    fn steer(
        &self,
        agent_id: &str,
        prompt: String,
        images: Vec<ImageInput>,
        _message_id: Option<String>,
        _clear_permissions: bool,
    ) -> BoxSteer {
        let turn = self.running.lock().unwrap().get(agent_id).cloned();
        let running = self.running.clone();
        let agent_id = agent_id.to_string();
        Box::pin(async move {
            let Some(Running {
                http,
                session,
                mut input,
            }) = turn
            else {
                return Ok(false);
            };
            if images.is_empty() {
                if let Some((name, _)) = parse_slash_command(&prompt) {
                    let listed = list_server_commands(&http, &input.cwd).await;
                    if listed
                        .as_array()
                        .is_some_and(|l| l.iter().any(|c| c["name"] == name.as_str()))
                    {
                        return Ok(false);
                    }
                }
            }
            if !running.lock().unwrap().contains_key(&agent_id) {
                return Ok(false);
            }
            input.prompt = prompt;
            input.images = images;
            let path = format!("/session/{}/prompt_async", encode(&session));
            let (status, value) = http
                .call("POST", &path, Some(&input.cwd), Some(prompt_body(&input)))
                .await?;
            if (200..300).contains(&status) {
                return Ok(true);
            }
            let message = mapper::error_message(&value);
            if status == 404 || steer_rejected(&message) {
                return Ok(false);
            }
            Err(format!("OpenCode steer request failed: {message}"))
        })
    }

    /// `revertBoth` (`revertOpenCodeConversationAndFiles`): `session.revert`
    /// to just before the user message, undoing its file edits too. OpenCode
    /// rewinds conversation and files together only.
    fn rewind(
        &self,
        session_id: &str,
        message_id: &str,
        mode: &str,
        agent: &TurnInput,
    ) -> BoxResult {
        let (slot, launch, modes) = (self.server.clone(), self.launch.clone(), self.modes.clone());
        let (session, message, mode, cwd) = (
            session_id.to_string(),
            message_id.to_string(),
            mode.to_string(),
            agent.cwd.clone(),
        );
        Box::pin(async move {
            if mode != "both" {
                return Err("OpenCode can only rewind the conversation and files together.".into());
            }
            if session.is_empty() || message.is_empty() {
                return Err("OpenCode session is not ready for rewind".into());
            }
            let server = server_with_modes(&slot, &launch, &modes).await?;
            let path = format!("/session/{}/revert", encode(&session));
            server
                .http
                .ok(
                    "POST",
                    &path,
                    Some(&cwd),
                    Some(json!({ "messageID": message })),
                )
                .await
                .map(|_| ())
        })
    }

    fn load_history(&self, persistence: Value) -> BoxHistory {
        let (slot, launch, modes) = (self.server.clone(), self.launch.clone(), self.modes.clone());
        let children = self.children.clone();
        Box::pin(async move {
            let Some(session) = persistence
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("ses"))
                .map(str::to_owned)
            else {
                return Ok(Vec::new());
            };
            let directory = persistence
                .pointer("/metadata/cwd")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let server = server_with_modes(&slot, &launch, &modes).await?;
            // The session's revert point hides the messages it rewound.
            let revert = server
                .http
                .ok(
                    "GET",
                    &format!("/session/{}", encode(&session)),
                    directory.as_deref(),
                    None,
                )
                .await
                .ok()
                .and_then(|info| info.get("revert").cloned());
            let mut items = server
                .http
                .ok(
                    "GET",
                    &format!("/session/{}/message", encode(&session)),
                    directory.as_deref(),
                    None,
                )
                .await
                .map(|m| mapper::history_items(&mapper::unreverted(m, revert.as_ref())))?;
            // The session's sub-agents, as `provider_subagent` events the
            // manager restores beside the timeline. A fresh map: the manager's
            // subagent store is empty whenever it loads history.
            let mut known = HashMap::new();
            let dir = directory.unwrap_or_default();
            items.extend(discover_children(&server.http, &session, &dir, &mut known).await);
            children.lock().unwrap().insert(session, known);
            Ok(items)
        })
    }

    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFut {
        let ctx = TurnCtx {
            id: self.id.clone(),
            launch: self.launch.clone(),
            slot: self.server.clone(),
            sessions: self.sessions.clone(),
            modes: self.modes.clone(),
            children: self.children.clone(),
            running: self.running.clone(),
        };
        let active = self.active.clone();
        active.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            run(ctx, input, out, cancel).await;
            active.fetch_sub(1, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests;
