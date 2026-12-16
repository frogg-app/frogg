//! The Codex app-server provider (phase 4 of docs/plans/rust-daemon-full-port.md),
//! the Rust side of `providers/codex-app-server-agent.ts`.
//!
//! One `codex app-server` process per agent, spawned on the first turn and kept
//! for the agent's later turns (killed when the provider is dropped). A turn
//! resumes the agent's thread (`session_id`), or starts one when the app-server
//! does not know it, reports the real thread id through `thread_started`, then
//! sends `turn/start` and maps the app-server's notifications to timeline items
//! until `turn/completed`. Approval requests become permission prompts.
//!
//! Binary: `FROGG_CODEX_BIN` when set, else `codex` on PATH.
//!
//! Not ported yet: plan mode and its synthetic approval, slash commands and
//! skills, goals, sub-agent thread routing (child-thread notifications are
//! dropped), terminal interactions, the legacy `codex/event/*` channel, MCP
//! server injection, custom providers, model listing and rewind.

pub mod mapper;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, oneshot, watch};

use super::provider::{BoxFut, Provider, ProviderEvent, TurnInput};
use super::rpc::{Incoming, Launch, RpcProcess};

const PROVIDER: &str = "codex";
const TURN_START_TIMEOUT: Duration = Duration::from_secs(90);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a canceled turn waits for Codex to confirm the interrupt.
const INTERRUPT_GRACE: Duration = Duration::from_secs(5);
const ASSISTANT_BOUNDARY: &str = "\n\n---\n\n";

/// `MODE_PRESETS`: (approval policy, sandbox, approvals reviewer).
fn mode_preset(mode: &str) -> (&'static str, &'static str, Option<&'static str>) {
    match mode {
        "read-only" => ("on-request", "read-only", None),
        "auto-review" => ("on-request", "workspace-write", Some("auto_review")),
        "full-access" => ("never", "danger-full-access", None),
        _ => ("on-request", "workspace-write", None),
    }
}

/// `toSandboxPolicy`.
fn sandbox_policy(kind: &str, workspace_write: &Value) -> Value {
    let pick = |snake: &str, camel: &str| {
        workspace_write
            .get(snake)
            .or_else(|| workspace_write.get(camel))
            .cloned()
    };
    match kind {
        "read-only" => json!({ "type": "readOnly" }),
        "danger-full-access" => json!({ "type": "dangerFullAccess" }),
        _ => json!({
            "type": "workspaceWrite",
            "networkAccess": pick("network_access", "networkAccess").unwrap_or(json!(false)),
            "writableRoots": pick("writable_roots", "writableRoots").unwrap_or(json!([])),
            "excludeSlashTmp": pick("exclude_slash_tmp", "excludeSlashTmp").unwrap_or(json!(false)),
            "excludeTmpdirEnvVar": pick("exclude_tmpdir_env_var", "excludeTmpdirEnvVar").unwrap_or(json!(false)),
        }),
    }
}

/// The parts of `TurnInput` that shape `thread/start` and `turn/start`.
struct Policy {
    approval: Option<&'static str>,
    sandbox: Option<String>,
    reviewer: Option<&'static str>,
    /// `buildCodexInnerConfig`: the provider options passed through as `config`.
    config: Option<Value>,
    workspace_write: Value,
}

fn policy(input: &TurnInput) -> Policy {
    let options = input
        .provider_options
        .clone()
        .filter(|o| o.as_object().is_some_and(|m| !m.is_empty()));
    let opt = |k: &str| options.as_ref().and_then(|o| o.get(k)).cloned();
    // `hasWorkflowModeOverride`: only an explicit mode sets approval and sandbox.
    let preset = input.mode_id.as_deref().map(mode_preset);
    let approval = preset
        .map(|p| p.0)
        .filter(|_| opt("approval_policy").is_none());
    let sandbox = opt("sandbox_mode")
        .and_then(|v| v.as_str().map(str::to_owned))
        .or_else(|| preset.map(|p| p.1.to_string()));
    Policy {
        approval,
        sandbox,
        reviewer: preset.and_then(|p| p.2),
        workspace_write: opt("sandbox_workspace_write").unwrap_or(json!({})),
        config: options,
    }
}

fn thread_start_params(input: &TurnInput, policy: &Policy) -> Value {
    let mut p = Map::new();
    if let Some(m) = &input.model {
        p.insert("model".into(), json!(m));
    }
    p.insert("cwd".into(), json!(input.cwd));
    if let Some(a) = policy.approval {
        p.insert("approvalPolicy".into(), json!(a));
    }
    let explicit_sandbox = input
        .provider_options
        .as_ref()
        .and_then(|o| o.get("sandbox_mode"))
        .is_some();
    if let (Some(mode), false) = (input.mode_id.as_deref(), explicit_sandbox) {
        p.insert("sandbox".into(), json!(mode_preset(mode).1));
    }
    if let Some(c) = &policy.config {
        p.insert("config".into(), c.clone());
    }
    if let Some(r) = policy.reviewer {
        p.insert("approvalsReviewer".into(), json!(r));
    }
    Value::Object(p)
}

fn turn_start_params(input: &TurnInput, policy: &Policy, thread_id: &str) -> Value {
    let mut p = Map::new();
    p.insert("threadId".into(), json!(thread_id));
    p.insert(
        "input".into(),
        json!([{ "type": "text", "text": input.prompt, "text_elements": [] }]),
    );
    if let Some(a) = policy.approval {
        p.insert("approvalPolicy".into(), json!(a));
    }
    if let Some(sb) = &policy.sandbox {
        p.insert(
            "sandboxPolicy".into(),
            sandbox_policy(sb, &policy.workspace_write),
        );
    }
    if let Some(r) = policy.reviewer {
        p.insert("approvalsReviewer".into(), json!(r));
    }
    if let Some(m) = &input.model {
        p.insert("model".into(), json!(m));
    }
    let effort = input
        .thinking_option_id
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != "default");
    if let Some(e) = effort {
        p.insert("effort".into(), json!(e));
    }
    p.insert("cwd".into(), json!(input.cwd));
    if let Some(c) = &policy.config {
        p.insert("config".into(), c.clone());
    }
    Value::Object(p)
}

fn event(kind: &str) -> Value {
    json!({ "type": kind, "provider": PROVIDER })
}

fn timeline(item: Value) -> Value {
    json!({ "type": "timeline", "provider": PROVIDER, "item": item })
}

/// Maps one turn's app-server notifications to stream events
/// (`handleNotification` and the `handle*Notification` methods in TS).
pub struct TurnMapper {
    pub thread_id: String,
    pub turn_id: Option<String>,
    cwd: Option<String>,
    agent_messages: HashMap<String, String>,
    reasoning: HashMap<String, String>,
    boundary: bool,
    started: HashSet<String>,
    usage: Option<Value>,
}

/// What a notification did to the turn.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Continue,
    /// `turn/completed` arrived; the last event is the terminal one.
    Done,
}

impl TurnMapper {
    pub fn new(thread_id: &str, cwd: Option<&str>) -> Self {
        Self {
            thread_id: thread_id.into(),
            turn_id: None,
            cwd: cwd.map(str::to_owned),
            agent_messages: HashMap::new(),
            reasoning: HashMap::new(),
            boundary: false,
            started: HashSet::new(),
            usage: None,
        }
    }

    fn reset(&mut self) {
        self.agent_messages.clear();
        self.reasoning.clear();
        self.boundary = false;
        self.started.clear();
    }

    pub fn on_notification(
        &mut self,
        method: &str,
        params: &Value,
        out: &mut Vec<Value>,
    ) -> Outcome {
        // Child threads belong to sub-agents, which are not routed yet.
        if let Some(thread) = params.get("threadId").and_then(Value::as_str) {
            if thread != self.thread_id && method != "thread/started" {
                return Outcome::Continue;
            }
        }
        match method {
            "thread/started" => {
                if let Some(id) = params.pointer("/thread/id").and_then(Value::as_str) {
                    if id == self.thread_id {
                        let mut e = event("thread_started");
                        e["sessionId"] = json!(id);
                        out.push(e);
                    }
                }
            }
            "turn/started" => {
                if let Some(id) = params.pointer("/turn/id").and_then(Value::as_str) {
                    self.turn_id = Some(id.into());
                }
                self.reset();
                out.push(event("turn_started"));
            }
            "turn/completed" => {
                let status = params
                    .pointer("/turn/status")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let e = match status {
                    "failed" => {
                        let message = params
                            .pointer("/turn/error/message")
                            .and_then(Value::as_str)
                            .unwrap_or("Codex turn failed");
                        json!({ "type": "turn_failed", "provider": PROVIDER, "error": message })
                    }
                    "interrupted" => {
                        json!({ "type": "turn_canceled", "provider": PROVIDER, "reason": "interrupted" })
                    }
                    _ => {
                        let mut e = event("turn_completed");
                        if let Some(u) = &self.usage {
                            e["usage"] = u.clone();
                        }
                        e
                    }
                };
                self.reset();
                out.push(e);
                return Outcome::Done;
            }
            "turn/plan/updated" => {
                let plan = params
                    .get("plan")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                out.push(timeline(mapper::plan_update_to_todo(&plan)));
            }
            "thread/tokenUsage/updated" => {
                self.usage = params.get("tokenUsage").and_then(mapper::to_agent_usage);
                if let Some(u) = &self.usage {
                    let mut e = event("usage_updated");
                    e["usage"] = u.clone();
                    out.push(e);
                }
            }
            "item/agentMessage/delta" => {
                let (Some(item), Some(delta)) = (
                    params.get("itemId").and_then(Value::as_str),
                    params.get("delta").and_then(Value::as_str),
                ) else {
                    return Outcome::Continue;
                };
                let prev = self.agent_messages.entry(item.into()).or_default();
                let first = prev.is_empty();
                prev.push_str(delta);
                let text = if first && self.boundary {
                    format!("{ASSISTANT_BOUNDARY}{delta}")
                } else {
                    delta.to_string()
                };
                if first {
                    self.boundary = false;
                }
                out.push(timeline(
                    json!({ "type": "assistant_message", "messageId": item, "text": text }),
                ));
            }
            "item/reasoning/summaryTextDelta" => {
                let (Some(item), Some(delta)) = (
                    params.get("itemId").and_then(Value::as_str),
                    params.get("delta").and_then(Value::as_str),
                ) else {
                    return Outcome::Continue;
                };
                self.reasoning
                    .entry(item.into())
                    .or_default()
                    .push_str(delta);
                out.push(timeline(json!({ "type": "reasoning", "text": delta })));
            }
            "item/started" => self.item_started(params, out),
            "item/completed" => self.item_completed(params, out),
            _ => {}
        }
        Outcome::Continue
    }

    fn item_started(&mut self, params: &Value, out: &mut Vec<Value>) {
        let Some(item) = params.get("item") else {
            return;
        };
        let kind =
            mapper::normalize_item_type(item.get("type").and_then(Value::as_str).unwrap_or(""));
        let id = item.get("id").and_then(Value::as_str);
        if kind == "contextCompaction" {
            out.push(timeline(
                json!({ "type": "compaction", "status": "loading" }),
            ));
            return;
        }
        let Some(row) = mapper::thread_item_to_timeline(item, false, self.cwd.as_deref()) else {
            return;
        };
        if row.get("type").and_then(Value::as_str) != Some("tool_call") {
            return;
        }
        if let Some(id) = id {
            if !self.started.insert(id.to_string()) {
                return;
            }
        }
        out.push(timeline(row));
    }

    fn item_completed(&mut self, params: &Value, out: &mut Vec<Value>) {
        let Some(item) = params.get("item") else {
            return;
        };
        let Some(mut row) = mapper::thread_item_to_timeline(item, false, self.cwd.as_deref())
        else {
            return;
        };
        let id = item.get("id").and_then(Value::as_str).map(str::to_owned);
        let kind = row
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(id) = &id {
            self.started.remove(id);
            // `consumeStreamedTextCompletion`: deltas already streamed the text;
            // emit only a suffix they missed.
            let streamed = match kind.as_str() {
                "assistant_message" => self.agent_messages.remove(id),
                "reasoning" => self.reasoning.remove(id),
                _ => None,
            };
            if let Some(streamed) = streamed {
                let full = row
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(suffix) = full.strip_prefix(streamed.as_str()) {
                    if !suffix.is_empty() {
                        row["text"] = json!(suffix);
                        out.push(timeline(row));
                    }
                } else {
                    out.push(timeline(row));
                }
                if kind == "assistant_message" {
                    self.boundary = true;
                }
                return;
            }
        }
        out.push(timeline(row));
        if kind == "assistant_message" {
            self.boundary = true;
        }
    }
}

/// One agent's app-server.
struct Session {
    rpc: Arc<RpcProcess>,
    incoming: tokio::sync::Mutex<mpsc::UnboundedReceiver<Incoming>>,
    /// The thread loaded in this process, once resumed or started.
    thread_id: Mutex<Option<String>>,
    /// The account overlay this process was launched with.
    env: Vec<(String, String)>,
}

#[derive(Clone)]
pub struct CodexLaunch {
    pub command: String,
    pub args: Vec<String>,
    /// `$FROGG_HOME`, for `config.json`'s `providerAccounts.codex`.
    pub frogg_home: Option<PathBuf>,
}

/// `resolveAgentProviderAccountEnv` for Codex (an env-mode capability on
/// `CODEX_HOME`, primary dir `~/.codex`): `None` is the daemon-wide active
/// account, `Some(None)` the primary dir, `Some(Some(id))` that account. A
/// deleted account falls back to the active one.
pub fn account_env(
    frogg_home: Option<&std::path::Path>,
    account: &Option<Option<String>>,
) -> Vec<(String, String)> {
    let config = frogg_home
        .and_then(|h| std::fs::read_to_string(h.join("config.json")).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or(Value::Null);
    let entry = config
        .pointer("/providerAccounts/codex")
        .cloned()
        .unwrap_or(Value::Null);
    if entry.get("enabled") == Some(&Value::Bool(false)) {
        return Vec::new();
    }
    let accounts = entry
        .get("accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let dir_of = |id: &str| {
        accounts
            .iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(id))
            .filter(|a| {
                a.get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or(PROVIDER)
                    == PROVIDER
            })
            .and_then(|a| a.get("configDir").and_then(Value::as_str))
            .map(str::to_owned)
    };
    let active = || {
        entry
            .get("activeAccountId")
            .and_then(Value::as_str)
            .and_then(dir_of)
    };
    let dir = match account {
        None => active(),
        Some(None) => std::env::var("HOME").ok().map(|h| {
            PathBuf::from(h)
                .join(".codex")
                .to_string_lossy()
                .into_owned()
        }),
        Some(Some(id)) => dir_of(id).or_else(active),
    };
    dir.map(|d| vec![("CODEX_HOME".to_string(), d)])
        .unwrap_or_default()
}

impl CodexLaunch {
    /// `FROGG_CODEX_BIN`, else `codex` on PATH.
    pub fn from_env() -> Self {
        let command = std::env::var("FROGG_CODEX_BIN")
            .ok()
            .filter(|c| !c.trim().is_empty())
            .unwrap_or_else(|| "codex".into());
        Self {
            command,
            args: vec!["app-server".into()],
            frogg_home: crate::daemon_config::resolve_home(),
        }
    }
}

pub struct CodexProvider {
    launch: CodexLaunch,
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
}

impl CodexProvider {
    /// A configured Codex: `command` replaces the binary, `app-server` follows.
    pub fn from_spec(spec: &crate::agents::provider::ProviderSpec) -> Self {
        let mut launch = CodexLaunch::from_env();
        if let Some(command) = &spec.command {
            launch.command = command[0].clone();
            launch.args = command[1..].to_vec();
            launch.args.push("app-server".into());
        }
        Self::new(launch)
    }

    pub fn new(launch: CodexLaunch) -> Self {
        Self {
            launch,
            sessions: Arc::default(),
        }
    }
}

impl Drop for CodexProvider {
    fn drop(&mut self) {
        // `kill_on_drop` reaps each child once its last handle goes.
        self.sessions.lock().unwrap().clear();
    }
}

async fn connect(
    launch: &CodexLaunch,
    cwd: &str,
    env: Vec<(String, String)>,
) -> Result<Session, String> {
    let dir = PathBuf::from(cwd);
    let launch = Launch {
        command: launch.command.clone(),
        args: launch.args.clone(),
        cwd: if dir.is_dir() {
            dir
        } else {
            std::env::temp_dir()
        },
        env: env.clone(),
        tagged: false,
    };
    let (rpc, incoming) = RpcProcess::spawn(&launch).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "Codex binary not found. Install the Codex CLI (https://github.com/openai/codex) and ensure it is available in your shell PATH.".to_string()
        } else {
            format!("Failed to start Codex app-server: {e}")
        }
    })?;
    // `buildCodexAppServerInitializeParams`: the non-originating client identity.
    let init = json!({
        "clientInfo": { "name": "codex_app_server_daemon", "title": "Codex App Server Daemon", "version": "0.0.0" },
        "capabilities": { "experimentalApi": true, "mcpServerOpenaiFormElicitation": true },
    });
    if let Err(e) = rpc.request("initialize", init, Some(REQUEST_TIMEOUT)).await {
        rpc.kill().await;
        return Err(format!("Codex app-server initialize failed: {e}"));
    }
    rpc.notify("initialized", json!({})).await?;
    Ok(Session {
        rpc,
        incoming: tokio::sync::Mutex::new(incoming),
        thread_id: Mutex::new(None),
        env,
    })
}

fn is_archived_error(message: &str, thread: &str) -> bool {
    message
        == format!(
            "session {thread} is archived. Run `codex unarchive {thread}` to unarchive it first."
        )
}

/// Resumes `session_id`, or starts a thread when the app-server does not know it.
async fn ensure_thread(
    session: &Session,
    input: &TurnInput,
    policy: &Policy,
) -> Result<String, String> {
    if let Some(id) = session.thread_id.lock().unwrap().clone() {
        return Ok(id);
    }
    let rpc = &session.rpc;
    let mut resume = json!({ "threadId": input.session_id });
    if let Some(c) = &policy.config {
        resume["config"] = c.clone();
    }
    let resumed = if input.session_id.is_empty() {
        Err(String::new())
    } else {
        match rpc
            .request("thread/resume", resume.clone(), Some(REQUEST_TIMEOUT))
            .await
        {
            Err(e) if is_archived_error(&e, &input.session_id) => {
                rpc.request(
                    "thread/unarchive",
                    json!({ "threadId": input.session_id }),
                    Some(REQUEST_TIMEOUT),
                )
                .await?;
                rpc.request("thread/resume", resume, Some(REQUEST_TIMEOUT))
                    .await
            }
            other => other,
        }
    };
    let id = match resumed {
        Ok(response) => response
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .unwrap_or(&input.session_id)
            .to_string(),
        Err(_) => {
            let response = rpc
                .request(
                    "thread/start",
                    thread_start_params(input, policy),
                    Some(REQUEST_TIMEOUT),
                )
                .await?;
            response
                .pointer("/thread/id")
                .and_then(Value::as_str)
                .ok_or("Codex app-server did not return thread id")?
                .to_string()
        }
    };
    *session.thread_id.lock().unwrap() = Some(id.clone());
    Ok(id)
}

/// `resolvePermissionDecision`.
fn decision(answer: &Value) -> &'static str {
    if answer.get("behavior").and_then(Value::as_str) == Some("allow") {
        "accept"
    } else if answer.get("interrupt").and_then(Value::as_bool) == Some(true) {
        "cancel"
    } else {
        "decline"
    }
}

enum PermissionKind {
    Command,
    File,
    Question(Vec<Value>),
    Elicitation,
}

/// The `AgentPermissionRequest` for a server request, or `None` for methods
/// answered directly.
fn permission_request(method: &str, params: &Value, cwd: &str) -> Option<(Value, PermissionKind)> {
    let str_of = |k: &str| params.get(k).and_then(Value::as_str);
    let item = str_of("itemId").unwrap_or("");
    let metadata =
        json!({ "itemId": item, "threadId": str_of("threadId"), "turnId": str_of("turnId") });
    match method {
        "item/commandExecution/requestApproval" => {
            let command = str_of("command");
            let call_cwd = str_of("cwd").unwrap_or(cwd);
            let detail = match command {
                Some(c) => json!({ "type": "shell", "command": c, "cwd": call_cwd }),
                None => json!({ "type": "unknown",
                    "input": { "command": null, "cwd": str_of("cwd") }, "output": null }),
            };
            let mut input = Map::new();
            if let Some(c) = command {
                input.insert("command".into(), json!(c));
            }
            if let Some(c) = str_of("cwd") {
                input.insert("cwd".into(), json!(c));
            }
            let mut request = json!({
                "id": format!("permission-{item}"), "provider": PROVIDER, "name": "CodexBash",
                "kind": "tool",
                "title": command.map(|c| format!("Run command: {c}")).unwrap_or_else(|| "Run command".into()),
                "input": input, "detail": detail, "metadata": metadata,
            });
            if let Some(r) = str_of("reason") {
                request["description"] = json!(r);
            }
            Some((request, PermissionKind::Command))
        }
        "item/fileChange/requestApproval" => {
            let mut request = json!({
                "id": format!("permission-{item}"), "provider": PROVIDER, "name": "CodexFileChange",
                "kind": "tool", "title": "Apply file changes",
                "detail": { "type": "unknown", "input": { "reason": str_of("reason") }, "output": null },
                "metadata": metadata,
            });
            if let Some(r) = str_of("reason") {
                request["description"] = json!(r);
            }
            Some((request, PermissionKind::File))
        }
        "item/tool/requestUserInput" | "tool/requestUserInput" => {
            let questions =
                mapper::normalize_questions(params.get("questions").unwrap_or(&Value::Null));
            let mut metadata = metadata;
            metadata["questions"] = json!(questions);
            let request = json!({
                "id": format!("permission-{item}"), "provider": PROVIDER, "name": "request_user_input",
                "kind": "question", "title": "Question",
                "detail": { "type": "plain_text", "text": mapper::format_questions(&questions), "icon": "brain" },
                "input": { "questions": questions }, "metadata": metadata,
            });
            Some((request, PermissionKind::Question(questions)))
        }
        "mcpServer/elicitation/request" => {
            let request = json!({
                "id": format!("permission-{}", uuid::Uuid::new_v4()), "provider": PROVIDER,
                "name": "CodexMcpElicitation", "kind": "tool",
                "title": format!("MCP approval: {}", str_of("serverName").unwrap_or("")),
                "description": str_of("message"),
                "input": { "mode": str_of("mode"), "requestedSchema": params.get("requestedSchema").cloned().unwrap_or(Value::Null), "url": str_of("url") },
                "metadata": { "threadId": str_of("threadId"), "turnId": str_of("turnId"),
                              "serverName": str_of("serverName"), "elicitationId": str_of("elicitationId") },
            });
            Some((request, PermissionKind::Elicitation))
        }
        _ => None,
    }
}

/// A server request answered without asking the user.
fn auto_response(method: &str, params: &Value) -> Option<Value> {
    if method != "mcpServer/elicitation/request" {
        return None;
    }
    let url = params.get("mode").and_then(Value::as_str) == Some("url");
    let required = params
        .pointer("/requestedSchema/required")
        .and_then(Value::as_array)
        .is_some_and(|r| !r.is_empty());
    (url || required).then(|| json!({ "action": "decline", "content": null, "_meta": null }))
}

/// Asks the client, then answers Codex (and records denials and answers).
fn spawn_permission(
    rpc: Arc<RpcProcess>,
    out: mpsc::Sender<ProviderEvent>,
    id: Value,
    request: Value,
    kind: PermissionKind,
) {
    tokio::spawn(async move {
        let (tx, rx) = oneshot::channel();
        let request_id = request["id"].as_str().unwrap_or("").to_string();
        let item_id = request
            .pointer("/metadata/itemId")
            .and_then(Value::as_str)
            .filter(|i| !i.is_empty())
            .unwrap_or(&request_id)
            .to_string();
        if let PermissionKind::Question(questions) = &kind {
            let row = mapper::question_tool_call(&item_id, questions, "running", None, None);
            let _ = out.send(ProviderEvent::Stream(timeline(row))).await;
        }
        let asked = out
            .send(ProviderEvent::Permission {
                request: request.clone(),
                reply: tx,
            })
            .await;
        // A dropped reply means the turn was canceled.
        let answer = match asked {
            Ok(()) => rx.await.ok(),
            Err(_) => None,
        }
        .unwrap_or_else(|| json!({ "behavior": "deny", "interrupt": true }));
        let allowed = answer.get("behavior").and_then(Value::as_str) == Some("allow");
        if !allowed && matches!(kind, PermissionKind::Command | PermissionKind::File) {
            // `emitDeniedToolCallTimelineEvent`.
            let name = if matches!(kind, PermissionKind::Command) {
                "shell"
            } else {
                "apply_patch"
            };
            let message = answer
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Permission denied");
            let row = json!({
                "type": "tool_call", "callId": request_id, "name": name, "status": "failed",
                "error": { "message": message }, "detail": request["detail"],
                "metadata": { "permissionRequestId": request_id, "denied": true },
            });
            let _ = out.send(ProviderEvent::Stream(timeline(row))).await;
        }
        let result = match &kind {
            PermissionKind::Command | PermissionKind::File => {
                json!({ "decision": decision(&answer) })
            }
            PermissionKind::Elicitation => json!({
                "action": decision(&answer),
                "content": if allowed { json!({}) } else { Value::Null },
                "_meta": null,
            }),
            PermissionKind::Question(questions) => {
                if allowed {
                    let answers =
                        mapper::question_answers(questions, &answer).unwrap_or_else(|| {
                            questions
                                .iter()
                                .filter_map(|q| {
                                    let label = q.pointer("/options/0/label")?.as_str()?.trim();
                                    (!label.is_empty()).then(|| {
                                        (q["id"].as_str().unwrap_or("").to_string(), json!([label]))
                                    })
                                })
                                .collect()
                        });
                    let row = mapper::question_tool_call(
                        &item_id,
                        questions,
                        "completed",
                        Some(&answers),
                        None,
                    );
                    let _ = out.send(ProviderEvent::Stream(timeline(row))).await;
                    let wire: Map<String, Value> = answers
                        .into_iter()
                        .map(|(k, v)| (k, json!({ "answers": v })))
                        .collect();
                    json!({ "answers": wire })
                } else {
                    let interrupt = answer.get("interrupt").and_then(Value::as_bool) == Some(true);
                    let message = answer
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Question dismissed");
                    let row = mapper::question_tool_call(
                        &item_id,
                        questions,
                        if interrupt { "canceled" } else { "failed" },
                        None,
                        Some(json!({ "message": message })),
                    );
                    let _ = out.send(ProviderEvent::Stream(timeline(row))).await;
                    json!({ "answers": {} })
                }
            }
        };
        let _ = rpc.respond(id, result).await;
    });
}

/// Resolves once the turn is canceled (the watch guard never crosses an await).
async fn until_canceled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await.map(|_| ());
}

async fn run(
    launch: CodexLaunch,
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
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
    let env = account_env(launch.frogg_home.as_deref(), &input.provider_account_id);
    // A switched account needs a process launched on its CODEX_HOME.
    let existing = sessions
        .lock()
        .unwrap()
        .get(&input.agent_id)
        .filter(|s| s.env == env)
        .cloned();
    let session = match existing {
        Some(s) => s,
        None => match connect(&launch, &input.cwd, env).await {
            Ok(s) => {
                let s = Arc::new(s);
                sessions
                    .lock()
                    .unwrap()
                    .insert(input.agent_id.clone(), s.clone());
                s
            }
            Err(e) => return fail(e).await,
        },
    };
    let drop_session = || {
        sessions.lock().unwrap().remove(&input.agent_id);
    };
    let policy = policy(&input);
    let thread_id = match ensure_thread(&session, &input, &policy).await {
        Ok(id) => id,
        Err(e) => {
            drop_session();
            session.rpc.kill().await;
            return fail(e).await;
        }
    };
    let mut started = event("thread_started");
    started["sessionId"] = json!(thread_id);
    let _ = out.send(ProviderEvent::Stream(started)).await;

    if *cancel.borrow() {
        let _ = out
            .send(ProviderEvent::Stream(
                json!({ "type": "turn_canceled", "provider": PROVIDER, "reason": "interrupted" }),
            ))
            .await;
        return;
    }
    let mut incoming = session.incoming.lock().await;
    let mut mapper = TurnMapper::new(&thread_id, Some(&input.cwd));
    let response = session
        .rpc
        .request(
            "turn/start",
            turn_start_params(&input, &policy, &thread_id),
            Some(TURN_START_TIMEOUT),
        )
        .await;
    match response {
        Ok(r) => {
            if let Some(id) = r.pointer("/turn/id").and_then(Value::as_str) {
                mapper.turn_id = Some(id.into());
            }
        }
        Err(e) => return fail(e).await,
    }

    let mut interrupted = false;
    let grace = tokio::time::sleep(Duration::from_secs(365 * 24 * 3600));
    tokio::pin!(grace);
    loop {
        let message = tokio::select! {
            m = incoming.recv() => m,
            _ = until_canceled(&mut cancel), if !interrupted => {
                interrupted = true;
                grace.as_mut().reset(tokio::time::Instant::now() + INTERRUPT_GRACE);
                if let Some(turn) = mapper.turn_id.clone() {
                    let _ = session.rpc.request(
                        "turn/interrupt",
                        json!({ "threadId": thread_id, "turnId": turn }),
                        Some(INTERRUPT_TIMEOUT),
                    ).await;
                }
                continue;
            }
            _ = &mut grace, if interrupted => {
                let _ = out.send(ProviderEvent::Stream(json!({
                    "type": "turn_canceled", "provider": PROVIDER, "reason": "interrupted",
                }))).await;
                return;
            }
        };
        match message {
            Some(Incoming::Notification { method, params }) => {
                let mut events = Vec::new();
                let outcome = mapper.on_notification(&method, &params, &mut events);
                for mut e in events {
                    if outcome == Outcome::Done && interrupted && super::provider::is_terminal(&e) {
                        e = json!({ "type": "turn_canceled", "provider": PROVIDER, "reason": "interrupted" });
                    }
                    if out.send(ProviderEvent::Stream(e)).await.is_err() {
                        return;
                    }
                }
                if outcome == Outcome::Done {
                    return;
                }
            }
            Some(Incoming::Request { id, method, params }) => {
                if let Some(result) = auto_response(&method, &params) {
                    let _ = session.rpc.respond(id, result).await;
                } else if let Some((request, kind)) =
                    permission_request(&method, &params, &input.cwd)
                {
                    spawn_permission(session.rpc.clone(), out.clone(), id, request, kind);
                } else {
                    let _ = session
                        .rpc
                        .respond_error(id, -32601, &format!("Unsupported request: {method}"))
                        .await;
                }
            }
            Some(Incoming::Exit { status, stderr }) => {
                drop(incoming);
                drop_session();
                let tail = stderr.trim();
                let message = if tail.is_empty() {
                    format!("Codex app-server exited ({status})")
                } else {
                    format!("Codex app-server exited ({status}): {tail}")
                };
                return fail(message).await;
            }
            None => {
                drop(incoming);
                drop_session();
                return fail("Codex app-server closed".into()).await;
            }
        }
    }
}

/// `thread/read` through a short-lived app-server, on its own thread so the
/// synchronous `history` never blocks the caller's runtime.
fn read_history(launch: CodexLaunch, thread_id: String) -> Vec<Value> {
    let worker = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        runtime.block_on(async move {
            let session = connect(
                &launch,
                "",
                account_env(launch.frogg_home.as_deref(), &None),
            )
            .await
            .ok()?;
            let response = session
                .rpc
                .request(
                    "thread/read",
                    json!({ "threadId": thread_id, "includeTurns": true }),
                    Some(Duration::from_secs(15)),
                )
                .await;
            session.rpc.kill().await;
            Some(history_items(&response.ok()?))
        })
    });
    worker.join().ok().flatten().unwrap_or_default()
}

/// `loadCodexThreadHistoryTimeline` without sub-agent folding.
pub fn history_items(response: &Value) -> Vec<Value> {
    let turns = response
        .pointer("/thread/turns")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    turns
        .iter()
        .flat_map(|turn| {
            turn.get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|item| mapper::thread_item_to_timeline(&item, true, None))
        .collect()
}

impl Provider for CodexProvider {
    fn id(&self) -> &str {
        PROVIDER
    }

    /// `CODEX_APP_SERVER_CAPABILITIES`, less rewind (not ported).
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
            "supportsRewindBoth": false,
        })
    }

    /// `CODEX_MODES`.
    fn modes(&self) -> Value {
        json!([
            { "id": "auto", "label": "Default Permissions",
              "description": "Edit files and run commands with Codex's default approval flow." },
            { "id": "auto-review", "label": "Auto-review",
              "description": "Same workspace-write permissions as Default, but eligible `on-request` approvals are routed through the auto-reviewer subagent." },
            { "id": "full-access", "label": "Full Access",
              "description": "Edit files, run commands, and access the network without additional prompts." },
        ])
    }

    fn history(&self, session_id: &str) -> Vec<Value> {
        // Ids the manager made up for agents that never ran are v4 UUIDs; Codex
        // thread ids are v7, so only those are worth an app-server round trip.
        let fresh = uuid::Uuid::parse_str(session_id)
            .map(|u| u.get_version_num() == 4)
            .unwrap_or(false);
        if session_id.is_empty() || fresh {
            return Vec::new();
        }
        read_history(self.launch.clone(), session_id.to_string())
    }

    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFut {
        let sessions = self.sessions.clone();
        let launch = self.launch.clone();
        Box::pin(async move {
            let agent = input.agent_id.clone();
            run(launch, sessions.clone(), input, out, cancel).await;
            // One-shot internal turns get a fresh agent id each time: reap them.
            if agent.starts_with("internal-") {
                let session = sessions.lock().unwrap().remove(&agent);
                if let Some(s) = session {
                    s.rpc.kill().await;
                }
            }
        })
    }
}

#[cfg(test)]
mod tests;
