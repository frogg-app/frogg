//! The OpenCode provider (phase 4 of docs/plans/rust-daemon-full-port.md), the
//! Rust side of `providers/opencode-agent.ts` and `opencode/server-manager.ts`.
//!
//! One `opencode serve --port <port>` process per provider, spawned on the first
//! turn (or history load) and respawned if it exits; it is ready once its stdout
//! says `listening on`. A turn reuses the agent's OpenCode session (the stored
//! `sessionId` when the server knows it) or creates one, reports its id through
//! `thread_started`, reads `/global/event`, sends `prompt_async` and maps the
//! session's events to timeline items until it goes idle or errors; between
//! turns the session is still read, and a dropped stream is caught up with (see
//! [`events`]). Permission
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
mod events;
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

use super::features;
use super::provider::{
    handle_account, Background, BoxFut, BoxHistory, BoxResult, BoxSteer, BoxValue, ImageInput,
    Provider, ProviderEvent, TurnInput,
};
use events::{Followed, FollowedAgents, TurnGuard};
use mapper::{Action, ContextWindows, Presentation, Translator};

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
    /// Where the sign-in accounts are read.
    pub frogg_home: Option<PathBuf>,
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
            frogg_home: crate::daemon_config::resolve_home(),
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
pub(crate) struct SseRecords {
    buf: Vec<u8>,
    /// How far `buf` was searched for the end of a record.
    searched: usize,
}

impl SseRecords {
    /// The JSON `data:` of each record `chunk` completes.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<Value> {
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
            Some(d) if !d.is_empty() => {
                let join = if path.contains('?') { '&' } else { '?' };
                format!("{}{path}{join}directory={}", self.base, encode(d))
            }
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
    windows: ContextWindows,
    /// Folders whose providers were read for `windows`.
    windows_read: Mutex<HashSet<String>>,
}

impl Server {
    async fn alive(&self) -> bool {
        matches!(self.child.lock().await.try_wait(), Ok(None))
    }

    /// The providers and their models as a folder's configuration has them.
    async fn providers(&self, directory: &str) -> Result<Value, String> {
        let providers = self
            .http
            .ok("GET", "/provider", Some(directory), None)
            .await
            .map_err(|e| format!("Failed to fetch OpenCode providers: {e}"))?;
        let mut windows = self.windows.lock().unwrap();
        for provider in providers["all"].as_array().into_iter().flatten() {
            let id = provider["id"].as_str().unwrap_or("");
            for (model_id, model) in provider["models"].as_object().into_iter().flatten() {
                if let Some(max) = context_window(model) {
                    windows.insert(format!("{id}/{model_id}"), max);
                }
            }
        }
        Ok(providers)
    }

    /// `populateModelContextWindowCache`, once per folder and beside the turn.
    fn learn_windows(self: &Arc<Self>, directory: &str) {
        if !self.windows_read.lock().unwrap().insert(directory.into()) {
            return;
        }
        let (server, directory) = (self.clone(), directory.to_string());
        tokio::spawn(async move {
            if server.providers(&directory).await.is_err() {
                server.windows_read.lock().unwrap().remove(&directory);
            }
        });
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
    let mut command = crate::command::agent_for(&launch.command, &launch.env);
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
    // One server serves agents in many folders: their builds are capped by `agent_env`.
    let mut child = crate::resources::spawn_low(command, super::procs::spawn)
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
        windows: ContextWindows::default(),
        windows_read: Mutex::default(),
    })
}

type ServerSlot = Arc<tokio::sync::Mutex<Option<Arc<Server>>>>;

/// The running servers. Chats share one, but each sign-in account has its own.
#[derive(Default)]
struct Servers {
    /// By the account's environment, empty for OpenCode's own sign-in.
    slots: Mutex<HashMap<Vec<(String, String)>, ServerSlot>>,
    /// The slot each agent's last turn ran on.
    agents: Mutex<HashMap<String, ServerSlot>>,
}

impl Servers {
    /// The slot for `account`, with `launch` set to sign in as it. The provider's own env setting
    /// wins over the account.
    fn slot(
        &self,
        launch: &mut OpenCodeLaunch,
        id: &str,
        account: &Option<Option<String>>,
    ) -> Result<ServerSlot, String> {
        let home = launch.frogg_home.as_deref();
        let account = crate::agents::provider_rpc::account_env(home, id, account)?;
        launch.env = [account.clone(), std::mem::take(&mut launch.env)].concat();
        Ok(self
            .slots
            .lock()
            .unwrap()
            .entry(account)
            .or_default()
            .clone())
    }

    /// The slots no agent uses.
    fn unused(&self) -> Vec<ServerSlot> {
        let agents = self.agents.lock().unwrap();
        let slots = self.slots.lock().unwrap();
        let used = |slot: &ServerSlot| agents.values().any(|s| Arc::ptr_eq(s, slot));
        slots.values().filter(|s| !used(s)).cloned().collect()
    }
}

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
    servers: Arc<Servers>,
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
    /// The sessions read between turns, by agent id.
    followed: FollowedAgents,
    /// Where what happens between turns goes ([`Provider::watch_background`]).
    background: Sink,
}

type Sink = Arc<Mutex<Option<mpsc::UnboundedSender<Background>>>>;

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

    /// The server for `account`, started when needed.
    fn server(
        &self,
        account: &Option<Option<String>>,
    ) -> impl std::future::Future<Output = Result<Arc<Server>, String>> + Send + 'static {
        let (mut launch, modes) = (self.launch.clone(), self.modes.clone());
        let slot = self.servers.slot(&mut launch, &self.id, account);
        async move { server_with_modes(&slot?, &launch, &modes).await }
    }

    pub fn new(launch: OpenCodeLaunch) -> Self {
        Self {
            id: PROVIDER.into(),
            launch,
            servers: Arc::default(),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            modes: Arc::default(),
            active: Arc::default(),
            children: Arc::default(),
            running: Arc::default(),
            followed: Arc::default(),
            background: Arc::default(),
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
        { "id": "build", "label": "Build", "icon": "Shield", "colorTier": "moderate", "description": "The default agent with all tools enabled." },
        { "id": "plan", "label": "Plan", "icon": "ShieldEllipsis", "colorTier": "planning", "description": "Read-only agent for analysis and planning." },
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
            if name == LEGACY_FULL_ACCESS {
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
            // The agent's own colour, else the built-in mode's.
            let own = a.get("color").and_then(Value::as_str).filter(|c| {
                c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
            });
            let known = defaults.iter().find(|m| m["id"] == name);
            let color = own.or_else(|| known.and_then(|m| m["colorTier"].as_str()));
            if let Some(color) = color {
                mode["colorTier"] = json!(color);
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

fn context_window(model: &Value) -> Option<f64> {
    let context = model.pointer("/limit/context")?.as_f64()?;
    (context > 0.0).then_some(context)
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
            if let Some(context) = context_window(model) {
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
    Some(
        if mode == LEGACY_FULL_ACCESS {
            "build"
        } else {
            mode
        }
        .to_string(),
    )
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
    if let Some(schema) = &input.output_schema {
        let format = json!({ "type": "json_schema", "schema": schema });
        body.insert("format".into(), format);
    }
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
    body.insert(
        "system".into(),
        json!(super::agent_system_prompt(&input.config)),
    );
    Value::Object(body)
}

/// `OPENCODE_PERSISTED_SESSION_LIMIT`: the fewest sessions of one folder to ask for.
const LISTED_SESSIONS: usize = 200;

/// `normalizeOpenCodeSessionTitle`.
fn session_title(session: &Value) -> Option<&str> {
    let title = session["title"].as_str()?.trim();
    (!title.is_empty()).then_some(title)
}

/// `importSession`: the title, agent and model of a session, else what its messages ran with.
fn import_config(session: &Value, messages: &Value) -> Value {
    let text = |v: &Value| Some(v.as_str()?.trim().to_string()).filter(|t| !t.is_empty());
    let model = |provider: &Value, id: &Value| Some(format!("{}/{}", text(provider)?, text(id)?));
    let infos = || {
        messages
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| &m["info"])
    };
    let said = |info: &Value| match info["role"].as_str() {
        Some("user") => model(&info["model"]["providerID"], &info["model"]["modelID"]),
        _ => model(&info["providerID"], &info["modelID"]),
    };
    let ran = &session["model"];
    let model = model(&ran["providerID"], &ran["id"]).or_else(|| infos().find_map(said));
    let mode = text(&session["agent"]).or_else(|| infos().find_map(|i| text(&i["agent"])));
    let mut out = json!({});
    let title = session_title(session).map(str::to_owned);
    for (key, value) in [("title", title), ("model", model), ("modeId", mode)] {
        if let Some(value) = value {
            out[key] = json!(value);
        }
    }
    out
}

/// The former name of the Build agent with Auto Accept on.
const LEGACY_FULL_ACCESS: &str = "full-access";

/// `isOpenCodeAutoAcceptEnabled`; an agent still stored with the "full-access" mode has it on
/// until the toggle says otherwise.
fn auto_accept(config: &Value, mode: Option<&str>) -> bool {
    if config.get("toolPolicy").is_some_and(|p| !p.is_null()) {
        return false;
    }
    let legacy = mode.map(str::trim) == Some(LEGACY_FULL_ACCESS);
    features::auto_accept(config).unwrap_or(legacy)
}

fn auto_accept_feature(config: &Value) -> Value {
    let mode = config.get("modeId").and_then(Value::as_str);
    json!([features::auto_accept_feature(
        "OpenCode tool",
        auto_accept(config, mode)
    )])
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
    asked: Arc<Mutex<HashMap<String, bool>>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (tx, rx) = oneshot::channel();
        let sent = out
            .send(ProviderEvent::Permission {
                request: request.clone(),
                reply: tx,
            })
            .await;
        let answer = match sent {
            Ok(()) => rx.await.ok(),
            Err(_) => None,
        }
        .unwrap_or_else(|| json!({ "behavior": "deny", "interrupt": true }));
        let id = request["id"].as_str().unwrap_or("");
        // Not there: answered elsewhere.
        if asked.lock().unwrap().remove(id).is_none() {
            return;
        }
        let id = encode(id);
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
    })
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
    servers: Arc<Servers>,
    sessions: Arc<Mutex<HashMap<String, String>>>,
    modes: Arc<Mutex<Option<Value>>>,
    children: Children,
    running: Arc<Mutex<HashMap<String, Running>>>,
    followed: FollowedAgents,
    background: Sink,
}

/// How a turn's prompt is sent.
enum Dispatch {
    Prompt,
    Command(String, String),
    Summarize,
}

/// Stamps `provider_id` on what leaves a turn for `out`. It lasts for permission tasks still
/// answering after the turn; the receiver resolves once the terminal event is through.
fn forward(
    provider_id: String,
    out: mpsc::Sender<ProviderEvent>,
) -> (mpsc::Sender<ProviderEvent>, oneshot::Receiver<()>) {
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
    (tx, done_rx)
}

async fn run(
    ctx: TurnCtx,
    input: TurnInput,
    out: mpsc::Sender<ProviderEvent>,
    mut cancel: watch::Receiver<bool>,
) {
    let agent_id = input.agent_id.clone();
    let (tx, done) = forward(ctx.id.clone(), out);
    if let Err(error) = run_inner(&ctx, input, tx.clone(), &mut cancel).await {
        let failed = json!({ "type": "turn_failed", "provider": PROVIDER, "error": error });
        let _ = tx.send(ProviderEvent::Stream(failed)).await;
    }
    drop(tx);
    ctx.running.lock().unwrap().remove(&agent_id);
    let _ = done.await;
}

/// Err when the turn could not begin.
async fn run_inner(
    ctx: &TurnCtx,
    input: TurnInput,
    out: mpsc::Sender<ProviderEvent>,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let mut launch = ctx.launch.clone();
    let slot = ctx
        .servers
        .slot(&mut launch, &ctx.id, &input.provider_account_id)?;
    let agents = || ctx.servers.agents.lock().unwrap();
    agents().insert(input.agent_id.clone(), slot.clone());
    let server = server_with_modes(&slot, &launch, &ctx.modes).await?;
    let http = server.http.clone();
    server.learn_windows(&input.cwd);
    let session = ensure_session(&http, &ctx.sessions, &input).await?;
    let mut env = input.agent_env();
    let set = [launch.env.as_slice(), env.as_slice()].concat();
    env.extend(crate::resources::build_env(input.cwd.as_ref(), &set));
    if let Err(error) = agent_env::bind(&ctx.launch.home, &session, env) {
        tracing::warn!(%error, "commands of this OpenCode session will not know their agent");
    }
    let _ = out
        .send(ProviderEvent::Stream(json!({
            "type": "thread_started", "provider": PROVIDER, "sessionId": session,
        })))
        .await;
    if *cancel.borrow() {
        let _ = out.send(ProviderEvent::Stream(canceled())).await;
        return Ok(());
    }

    let known = ctx.followed.lock().unwrap().get(&input.agent_id).cloned();
    let known = known.filter(|f| f.session == session && Arc::ptr_eq(&f.server, &server));
    let is_new = known.is_none();
    let followed = known.unwrap_or_else(|| {
        Followed::new(
            server.clone(),
            session.clone(),
            &input,
            ctx.children.clone(),
        )
    });
    *followed.input.lock().unwrap() = input.clone();
    let _turn = TurnGuard::new(&followed);
    // OpenCode may be at work by itself; a cancel must not wait for that.
    let mut feed = tokio::select! {
        biased;
        _ = until_canceled(cancel) => {
            let _ = out.send(ProviderEvent::Stream(canceled())).await;
            return Ok(());
        }
        feed = followed.feed.lock() => feed,
    };
    // Before the prompt, so no event of this turn is missed.
    followed.connect(&mut feed).await?;
    let sink = ctx.background.lock().unwrap().clone();
    if let Some(sink) = sink.filter(|_| is_new && !input.is_internal()) {
        let (agents, running) = (&ctx.followed, &ctx.running);
        events::keep(&followed, agents, running, sink, &ctx.id, &input.agent_id);
    }
    followed.catch_up(&mut feed, &out).await;

    register_mcp(&server, &input).await?;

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
    feed.translator.next_turn();
    if let Some(model) = &input.model {
        feed.translator.model = Some(model.clone());
    }
    if matches!(dispatch, Dispatch::Prompt) {
        feed.translator.pending_user_text = Some(input.prompt.clone());
    }
    // Children of earlier turns: discovered once per session, then followed
    // across turns, with a fresh status snapshot each turn.
    for event in followed.find_children(&mut feed).await {
        if out.send(ProviderEvent::Stream(event)).await.is_err() {
            return Ok(());
        }
    }
    // Command endpoints answer when the work ends, so they run beside the
    // event loop; a failure they report ends the turn.
    let (dispatch_tx, dispatch_rx) = mpsc::channel::<String>(1);
    let model = input.model.as_deref().filter(|m| !m.trim().is_empty());
    // Names this turn's messages, should the events be interrupted.
    let mut message = Some(events::new_message_id());
    match dispatch {
        Dispatch::Prompt => {
            let mut body = prompt_body(&input);
            body["messageID"] = json!(message);
            http.ok(
                "POST",
                &format!("{session_path}/prompt_async"),
                Some(&directory),
                Some(body),
            )
            .await?;
            ctx.running.lock().unwrap().insert(
                input.agent_id.clone(),
                Running {
                    http: http.clone(),
                    session: session.clone(),
                    // A steered prompt is not bound to this one's schema.
                    input: TurnInput {
                        output_schema: None,
                        ..input.clone()
                    },
                },
            );
        }
        Dispatch::Summarize => {
            message = None;
            feed.translator.suppress_assistant = true;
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
            let mut body = json!({ "command": name, "arguments": args, "messageID": message });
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
    followed
        .drive(
            &mut feed,
            message.as_deref(),
            false,
            dispatch_rx,
            &out,
            cancel,
        )
        .await;
    Ok(())
}

impl Provider for OpenCodeProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn launch_command(&self) -> Option<String> {
        Some(self.launch.command.clone())
    }
    fn available(&self) -> bool {
        crate::agents::provider::on_path(&self.launch.command)
    }

    /// `OPENCODE_CAPABILITIES`, less what is not ported (dynamic modes).
    fn capabilities(&self) -> Value {
        json!({
            "supportsStreaming": true,
            "supportsSessionPersistence": true,
            "supportsSessionListing": true,
            "supportsDynamicModes": false,
            "supportsMcpServers": true,
            "supportsReasoningStream": true,
            "supportsToolInvocations": true,
            "supportsRewindConversation": false,
            "supportsRewindFiles": false,
            "supportsRewindBoth": true,
        })
    }

    fn features(&self, _agent_id: &str, config: &Value) -> Option<Value> {
        Some(auto_accept_feature(config))
    }

    fn check_feature(&self, _config: &Value, id: &str, _value: &Value) -> Result<(), String> {
        if id != features::AUTO_ACCEPT {
            return Err(format!("Unsupported OpenCode feature '{id}'"));
        }
        Ok(())
    }

    fn draft_features(&self, _cwd: &str, config: &Value) -> Option<BoxValue> {
        let features = auto_accept_feature(config);
        Some(Box::pin(async move { Ok(features) }))
    }

    /// The next permission prompt reads these; the rest counts from the next turn on.
    fn configure(&self, agent_id: &str, changes: Value) -> BoxValue {
        if let Some(followed) = self.followed.lock().unwrap().get(agent_id) {
            let mut input = followed.input.lock().unwrap();
            if let Some(mode) = changes.get("modeId") {
                input.mode_id = mode.as_str().map(str::to_owned);
            }
            if let Some(on) = features::auto_accept(&changes) {
                if !input.config["featureValues"].is_object() {
                    input.config["featureValues"] = json!({});
                }
                input.config["featureValues"][features::AUTO_ACCEPT] = json!(on);
            }
        }
        Box::pin(async { Ok(Value::Null) })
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

    fn knows_modes(&self) -> bool {
        self.modes.lock().unwrap().is_some()
    }

    /// `setNativeSessionArchived`; 0 marks an active session.
    fn archive_native(&self, persistence: Value, archived: bool) -> Option<BoxResult> {
        let server = self.server(&handle_account(&persistence));
        Some(Box::pin(async move {
            let session = persistence["sessionId"].as_str().unwrap_or("");
            let cwd = persistence.pointer("/metadata/cwd").and_then(Value::as_str);
            let cwd = cwd.ok_or("the conversation has no folder")?;
            let at = if archived {
                crate::agents::lifecycle::now_ms()
            } else {
                0
            };
            let body = json!({ "time": { "archived": at } });
            let path = format!("/session/{}", encode(session));
            let server = server.await?;
            server
                .http
                .ok("PATCH", &path, Some(cwd), Some(body))
                .await?;
            Ok(())
        }))
    }

    fn models(&self, cwd: &str) -> BoxValue {
        let (server, id) = (self.server(&None), self.id.clone());
        let directory = if cwd.is_empty() {
            self.launch.home.to_string_lossy().into_owned()
        } else {
            cwd.to_string()
        };
        Box::pin(async move {
            let server = server.await?;
            let providers = server.providers(&directory).await?;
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
        let server = self.server(&handle_account(&config));
        let cwd = cwd.to_string();
        Box::pin(async move {
            let server = server.await?;
            Ok(list_server_commands(&server.http, &cwd).await)
        })
    }

    /// Aborts the agent's session (deleting an internal one-shot agent's),
    /// then stops the servers no agent or turn holds.
    fn close(&self, agent_id: &str) -> BoxResult {
        let (servers, sessions, active) = (
            self.servers.clone(),
            self.sessions.clone(),
            self.active.clone(),
        );
        let agent_id = agent_id.to_string();
        let home = self.launch.home.clone();
        self.followed.lock().unwrap().remove(&agent_id);
        Box::pin(async move {
            let session = sessions.lock().unwrap().remove(&agent_id);
            if let Some(session) = &session {
                agent_env::unbind(&home, session);
            }
            let slot = servers.agents.lock().unwrap().remove(&agent_id);
            let server = match slot {
                Some(slot) => slot.lock().await.clone(),
                None => None,
            };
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
            for slot in servers.unused() {
                let mut guard = slot.lock().await;
                let used = || servers.unused().iter().all(|s| !Arc::ptr_eq(s, &slot));
                if active.load(Ordering::SeqCst) > 0 || used() {
                    continue;
                }
                if let Some(server) = guard.take() {
                    let mut child = server.child.lock().await;
                    crate::agents::procs::kill(&mut child).await;
                    let _ = child.wait().await;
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
        let server = self.server(&agent.provider_account_id);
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
            let server = server.await?;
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

    /// `collectOpenCodeImportableSessionsFromSdk`.
    fn importable_sessions(&self, cwd: Option<String>, limit: usize) -> BoxValue {
        let server = self.server(&None);
        Box::pin(async move {
            let server = server.await?;
            // The server filters by folder as it is spelled there; the caller checks again.
            let limit = limit.max(cwd.as_ref().map_or(0, |_| LISTED_SESSIONS));
            let path = format!("/experimental/session?archived=true&roots=true&limit={limit}");
            let listed = server.http.ok("GET", &path, cwd.as_deref(), None).await;
            let listed = listed.map_err(|e| format!("Failed to list OpenCode sessions: {e}"))?;
            let rows = listed.as_array().into_iter().flatten().filter_map(|s| {
                let updated = s.pointer("/time/updated").and_then(Value::as_f64);
                let at = updated.or_else(|| s.pointer("/time/created")?.as_f64());
                Some(json!({
                    "providerHandleId": s["id"].as_str()?,
                    "cwd": s["directory"].as_str()?,
                    "title": session_title(s),
                    "lastActivityMs": at.unwrap_or(0.0) as i64,
                }))
            });
            Ok(json!(rows.collect::<Vec<_>>()))
        })
    }

    fn import_config(&self, handle: &str, cwd: &str) -> BoxValue {
        let server = self.server(&None);
        let (path, cwd) = (format!("/session/{}", encode(handle)), cwd.to_string());
        let missing = format!("Failed to load OpenCode session {handle}");
        Box::pin(async move {
            let server = server.await?;
            let get = |path: String| {
                let (http, cwd) = (server.http.clone(), cwd.clone());
                async move { http.ok("GET", &path, Some(&cwd), None).await }
            };
            let session = get(path.clone()).await.map_err(|_| missing)?;
            let messages = get(format!("{path}/message")).await.unwrap_or_default();
            Ok(import_config(&session, &messages))
        })
    }

    fn load_history(&self, persistence: Value) -> BoxHistory {
        let server = self.server(&handle_account(&persistence));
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
            let server = server.await?;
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

    fn watch_background(&self, sink: mpsc::UnboundedSender<Background>) {
        *self.background.lock().unwrap() = Some(sink);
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
            servers: self.servers.clone(),
            sessions: self.sessions.clone(),
            modes: self.modes.clone(),
            children: self.children.clone(),
            running: self.running.clone(),
            followed: self.followed.clone(),
            background: self.background.clone(),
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
