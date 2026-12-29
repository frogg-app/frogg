//! Pi (`pi --mode rpc`) and Oh My Pi (`omp --mode rpc-ui`), the Rust side of
//! `providers/pi/` and `providers/omp/`. Both speak the same JSONL protocol on
//! stdio: commands `{id, type, ...}`, replies `{type: "response", id, success,
//! data | error}`, and session events (`agent_start`, `message_update`,
//! `tool_execution_*`, `agent_end`, `extension_ui_request`, ...) without an id.
//!
//! One process per agent hosts its conversation and stays up across turns. The
//! provider assigns the session id (`get_state`), reported through
//! `thread_started` and the persistence handle, whose `nativeHandle` is the
//! session file that `--session` resumes after a restart.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{mpsc, oneshot, watch};

use super::omp_tools;
use super::pi_sessions;
use super::provider::{
    Background, BoxFut, BoxHistory, BoxResult, BoxSteer, BoxValue, ImageInput, Provider,
    ProviderEvent, TurnInput,
};

const RPC_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a canceled turn waits for the aborted `agent_end` before ending.
const ABORT_SETTLE: Duration = Duration::from_secs(3);
const QUESTION_HEADER: &str = "Response";
const COMMENT_HEADER: &str = "Comment";
const ASK_USER_FREEFORM: &str = "\u{270f}\u{fe0f} Type custom response...";
const COMBINED_ASK_USER: &str = "ask_user_select_optional_comment";
/// Notify messages of the Frogg extension, consumed by the daemon.
const EXTENSION_MARKERS: [&str; 3] = [
    "FROGG_ENTRY_CAPTURE",
    "FROGG_SUBMITTED_USER_ENTRY",
    "FROGG_COMMAND_RESULT",
];
/// The JSON after an extension `marker` (`parseExtensionMarkerPayload`).
fn marker_payload(message: &str, marker: &str) -> Option<Value> {
    let rest = message.strip_prefix(marker)?;
    serde_json::from_str(rest.trim()).ok()
}

/// How long an answer (`params.rpcTimeoutMs`) and the result of an extension command
/// (`params.extensionTimeoutMs`, such as a Pi tree navigation) may take.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeouts {
    rpc: Duration,
    extension: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            rpc: RPC_TIMEOUT,
            extension: Duration::from_secs(30),
        }
    }
}

/// How often usage is polled while a turn runs (`PiUsagePoller`).
const USAGE_POLL: Duration = Duration::from_secs(3);
const USAGE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SUBAGENT_LINES: usize = 200;
const MAX_SUBAGENT_LINE_CHARS: usize = 240;
const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
const OMP_TOOL_APPROVAL: &str = "omp_rpc_ui_tool_approval";

/// What separates Pi from OMP.
#[derive(Debug, Clone)]
pub struct PiFlavor {
    pub id: &'static str,
    pub label: &'static str,
    /// Command prefix (binary plus fixed args).
    pub command: Vec<String>,
    /// `rpc` (Pi) or `rpc-ui` (OMP, which routes tool approvals through UI requests).
    pub mode: &'static str,
    /// Thinking level passed when the agent has none.
    pub default_thinking: Option<&'static str>,
    /// Extra process environment (`agents.providers.<id>.env`).
    pub env: Vec<(String, String)>,
    /// Where the sign-in accounts are read.
    pub frogg_home: Option<PathBuf>,
    pub timeouts: Timeouts,
    /// `--smol`, `--slow` and `--plan` with their models (Oh My Pi's `params`).
    pub role_args: Vec<String>,
}

impl PiFlavor {
    pub fn pi() -> Self {
        let bin = std::env::var("PI_COMMAND")
            .or_else(|_| std::env::var("PI_ACP_PI_COMMAND"))
            .unwrap_or_else(|_| "pi".into());
        Self {
            id: "pi",
            label: "Pi",
            command: vec![bin],
            mode: "rpc",
            default_thinking: Some("medium"),
            env: Vec::new(),
            frogg_home: crate::daemon_config::resolve_home(),
            timeouts: Timeouts::default(),
            role_args: Vec::new(),
        }
    }

    pub fn omp() -> Self {
        let bin = std::env::var("OMP_COMMAND").unwrap_or_else(|_| "omp".into());
        Self {
            id: "omp",
            label: "OMP",
            command: vec![bin],
            mode: "rpc-ui",
            default_thinking: None,
            env: Vec::new(),
            frogg_home: crate::daemon_config::resolve_home(),
            timeouts: Timeouts::default(),
            role_args: Vec::new(),
        }
    }

    /// This one signed in with `account`. The provider's own env setting wins over it.
    fn for_account(&self, account: &Option<Option<String>>) -> Result<Self, String> {
        let home = self.frogg_home.as_deref();
        let mut env = super::provider_rpc::account_env(home, self.id, account)?;
        env.extend(self.env.iter().cloned());
        Ok(Self {
            env,
            ..self.clone()
        })
    }

    /// `PiProviderParamsSchema` and `OmpProviderParamsSchema`. The folder for sessions goes
    /// into the environment, where the program, the import list and the history all look.
    fn apply_params(&mut self, params: &Value) {
        let text = |key: &str| non_empty(params, key).map(str::to_owned);
        let ms = |key: &str| {
            let ms = params.get(key).and_then(Value::as_u64).filter(|ms| *ms > 0);
            ms.map(Duration::from_millis)
        };
        if let Some(dir) = text("sessionDir") {
            let layout = self.layout();
            let dir = super::expand_home(&dir).to_string_lossy().into_owned();
            self.env.retain(|(k, _)| k != layout.session_dir_env);
            self.env.push((layout.session_dir_env.into(), dir));
        }
        if let Some(timeout) = ms("rpcTimeoutMs") {
            self.timeouts.rpc = timeout;
        }
        if self.is_omp() {
            for (key, flag) in [
                ("smolModel", "--smol"),
                ("slowModel", "--slow"),
                ("planModel", "--plan"),
            ] {
                if let Some(model) = text(key) {
                    self.role_args.extend([flag.into(), model]);
                }
            }
        } else if let Some(timeout) = ms("extensionTimeoutMs") {
            self.timeouts.extension = timeout;
        }
    }

    /// Where it keeps its session files.
    fn layout(&self) -> &'static pi_sessions::Layout {
        if self.is_omp() {
            &pi_sessions::OMP
        } else {
            &pi_sessions::PI
        }
    }

    fn is_omp(&self) -> bool {
        self.mode == "rpc-ui"
    }

    /// The RPC that lists slash commands.
    fn commands_rpc(&self) -> &'static str {
        if self.is_omp() {
            "get_available_commands"
        } else {
            "get_commands"
        }
    }

    /// A bare `--mode` process, for probes (commands, models, MCP adapter).
    fn probe_argv(&self) -> Vec<String> {
        let mut argv = self.command.clone();
        if !argv
            .iter()
            .any(|a| a == "--mode" || a.starts_with("--mode="))
        {
            argv.extend(["--mode".into(), self.mode.into()]);
        }
        argv
    }
}

// ---------------------------------------------------------------- transport

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>;

/// A Pi RPC child: requests correlated by id, everything else is an event.
pub struct PiProcess {
    stdin: tokio::sync::Mutex<ChildStdin>,
    pending: Pending,
    next_id: AtomicU64,
    child: tokio::sync::Mutex<Child>,
    exited: Arc<AtomicBool>,
    pid: Option<u32>,
    timeouts: Timeouts,
    /// `host_tool_*` frames, until [`omp_tools::register`] takes them.
    host_calls: Mutex<Option<mpsc::UnboundedReceiver<Value>>>,
}

impl PiProcess {
    pub fn spawn(
        argv: &[String],
        cwd: &str,
        env: &[(String, String)],
        timeouts: Timeouts,
    ) -> std::io::Result<(Arc<Self>, mpsc::UnboundedReceiver<Value>)> {
        let (bin, args) = argv
            .split_first()
            .ok_or_else(|| std::io::Error::other("empty command"))?;
        let dir = if cwd.is_empty() || !std::path::Path::new(cwd).is_dir() {
            std::env::temp_dir()
        } else {
            PathBuf::from(cwd)
        };
        let mut command = crate::command::agent_for(bin, env);
        crate::command::args(&mut command, args);
        command
            .current_dir(dir)
            .envs(env.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        crate::command::without_daemon_env(&mut command);
        let mut child = crate::resources::spawn(command)?;
        let pid = child.id();
        super::procs::track(pid, bin);
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let tail = Arc::new(Mutex::new(String::new()));
        {
            let tail = tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut tail = tail.lock().unwrap();
                    tail.push_str(&line);
                    tail.push('\n');
                    if tail.len() > 4096 {
                        let mut cut = tail.len() - 4096;
                        while !tail.is_char_boundary(cut) {
                            cut += 1;
                        }
                        tail.drain(..cut);
                    }
                }
            });
        }
        let pending: Pending = Arc::default();
        let exited = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::unbounded_channel();
        // Apart from the rest: a call can come while nobody reads a turn.
        let (host_tx, host_calls) = mpsc::unbounded_channel();
        {
            let (pending, exited) = (pending.clone(), exited.clone());
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Ok(message) = serde_json::from_str::<Value>(line.trim()) else {
                        continue;
                    };
                    if message.get("type").and_then(Value::as_str) == Some("response") {
                        let id = message.get("id").and_then(Value::as_str).unwrap_or("");
                        let waiter = pending.lock().unwrap().remove(id);
                        if let Some(waiter) = waiter {
                            let result =
                                if message.get("success").and_then(Value::as_bool) == Some(false) {
                                    Err(message
                                        .get("error")
                                        .and_then(Value::as_str)
                                        .unwrap_or("request failed")
                                        .to_string())
                                } else {
                                    Ok(message.get("data").cloned().unwrap_or(Value::Null))
                                };
                            let _ = waiter.send(result);
                        }
                        continue;
                    }
                    let kind = message.get("type").and_then(Value::as_str);
                    if kind.is_some_and(|k| k.starts_with("host_tool_")) {
                        let _ = host_tx.send(message);
                        continue;
                    }
                    let _ = tx.send(message);
                }
                drop(host_tx);
                exited.store(true, Ordering::SeqCst);
                for (_, waiter) in pending.lock().unwrap().drain() {
                    let _ = waiter.send(Err("process exited".into()));
                }
                let stderr = tail.lock().unwrap().trim().to_string();
                let error = if stderr.is_empty() {
                    "The provider process exited".to_string()
                } else {
                    format!("The provider process exited: {stderr}")
                };
                let _ = tx.send(json!({ "type": "process_exit", "error": error }));
            });
        }
        let process = Arc::new(Self {
            timeouts,
            stdin: tokio::sync::Mutex::new(stdin),
            pending,
            next_id: AtomicU64::new(1),
            child: tokio::sync::Mutex::new(child),
            exited,
            pid,
            host_calls: Mutex::new(Some(host_calls)),
        });
        Ok((process, rx))
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn is_alive(&self) -> bool {
        !self.exited.load(Ordering::SeqCst)
    }

    pub async fn send(&self, frame: &Value) -> Result<(), String> {
        let mut line = frame.to_string();
        line.push('\n');
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())
    }

    /// Sends `command` (an object with `type`) and waits for its response data.
    pub async fn request(
        &self,
        mut command: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, String> {
        let id = format!("frogg-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        command["id"] = json!(id);
        let kind = command["type"].as_str().unwrap_or("").to_string();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        if let Err(error) = self.send(&command).await {
            self.pending.lock().unwrap().remove(&id);
            return Err(error);
        }
        let result = match timeout {
            Some(limit) => match tokio::time::timeout(limit, rx).await {
                Ok(r) => r,
                Err(_) => {
                    self.pending.lock().unwrap().remove(&id);
                    return Err(format!("{kind} timed out"));
                }
            },
            None => rx.await,
        };
        result.map_err(|_| "process exited".to_string())?
    }

    pub async fn kill(&self) {
        super::procs::kill(&mut *self.child.lock().await).await;
    }
}

// ---------------------------------------------------------------- mapping

fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn non_empty<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    str_of(value, key).map(str::trim).filter(|s| !s.is_empty())
}

/// Text of a tool result (`extractTextFromToolResult`).
pub fn result_text(result: &Value) -> Option<String> {
    match result {
        Value::String(s) => Some(s.clone()),
        Value::Object(_) => {
            for key in ["output", "stdout", "text"] {
                if let Some(s) = str_of(result, key).filter(|s| !s.is_empty()) {
                    return Some(s.to_string());
                }
            }
            let parts: Vec<&str> = result
                .get("content")
                .and_then(Value::as_array)?
                .iter()
                .filter(|b| str_of(b, "type") == Some("text"))
                .filter_map(|b| str_of(b, "text"))
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

fn edit_args(args: &Value) -> Option<(String, Option<String>, Option<String>)> {
    let path = str_of(args, "path")?.to_string();
    if let Some(first) = args.get("edits").and_then(Value::as_array) {
        let first = first.first();
        return Some((
            path,
            first.and_then(|e| str_of(e, "oldText")).map(str::to_owned),
            first.and_then(|e| str_of(e, "newText")).map(str::to_owned),
        ));
    }
    let old = str_of(args, "old_string").or_else(|| str_of(args, "oldString"))?;
    let new = str_of(args, "new_string").or_else(|| str_of(args, "newString"))?;
    Some((path, Some(old.into()), Some(new.into())))
}

fn is_task_tool(name: &str, args: &Value) -> bool {
    name == "task"
        || (name == "subagent"
            && args.get("action").is_none()
            && (non_empty(args, "agent").is_some() || non_empty(args, "task").is_some()))
}

/// `ToolCallDetail` for a Pi tool call (`mapToolDetail`).
pub fn tool_detail(name: &str, args: &Value, result: &Value) -> Value {
    let unknown = || json!({ "type": "unknown", "input": args, "output": result });
    let text = result_text(result);
    if is_task_tool(name, args) {
        return json!({ "type": "sub_agent", "subAgentType": non_empty(args, "agent"),
            "description": non_empty(args, "task"),
            "log": text.map(|t| t.trim().to_string()).unwrap_or_default() });
    }
    let searched = || result.as_str().map(str::to_owned);
    match name {
        "bash" => {
            let Some(command) = str_of(args, "command") else {
                return unknown();
            };
            let exit = result
                .get("exitCode")
                .or_else(|| result.get("code"))
                .filter(|v| v.is_number())
                .cloned()
                .unwrap_or(Value::Null);
            json!({ "type": "shell", "command": command, "output": text, "exitCode": exit })
        }
        "read" => match str_of(args, "path") {
            Some(path) => json!({ "type": "read", "filePath": path, "content": text,
                "offset": args.get("offset"), "limit": args.get("limit") }),
            None => unknown(),
        },
        "edit" => match edit_args(args) {
            Some((path, old, new)) => json!({ "type": "edit", "filePath": path,
                "oldString": old, "newString": new,
                "unifiedDiff": result.get("details").and_then(|d| d.get("diff")) }),
            None => unknown(),
        },
        "write" => match (str_of(args, "path"), str_of(args, "content")) {
            (Some(path), Some(content)) => {
                json!({ "type": "write", "filePath": path, "content": content })
            }
            _ => unknown(),
        },
        "find" | "grep" => match str_of(args, "pattern") {
            Some(pattern) => json!({ "type": "search", "query": pattern,
                "toolName": if name == "find" { "search" } else { "grep" }, "content": searched() }),
            None => unknown(),
        },
        "ls" if args.is_object() || args.is_null() => json!({ "type": "search",
            "query": str_of(args, "path").unwrap_or("ls"), "content": searched() }),
        _ => unknown(),
    }
}

/// Display name of a tool call (`resolveToolCallName`): MCP calls become `server.tool`.
pub fn tool_name(name: &str, args: &Value, result: &Value) -> String {
    if name != "mcp" {
        return name.to_string();
    }
    let details = result.get("details").unwrap_or(&Value::Null);
    if let (Some(server), Some(tool)) = (non_empty(details, "server"), non_empty(details, "tool")) {
        return format!("{server}.{tool}");
    }
    match (non_empty(args, "server"), non_empty(args, "tool")) {
        (Some(server), Some(tool)) => {
            let tool = tool.strip_prefix(&format!("{server}_")).unwrap_or(tool);
            format!("{server}.{tool}")
        }
        (None, Some(tool)) => match tool.split_once('_') {
            Some((server, rest)) if !server.is_empty() && !rest.is_empty() => {
                format!("{server}.{rest}")
            }
            _ => name.to_string(),
        },
        _ => name.to_string(),
    }
}

fn tool_item(
    call_id: &str,
    name: &str,
    args: &Value,
    result: &Value,
    status: &str,
    error: Value,
) -> Value {
    json!({ "type": "tool_call", "callId": call_id, "name": tool_name(name, args, result),
        "status": status, "detail": tool_detail(name, args, result), "error": error })
}

fn message_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| str_of(b, "type") == Some("text"))
            .filter_map(|b| str_of(b, "text"))
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

fn last_assistant(messages: &[Value]) -> Option<&Value> {
    messages
        .iter()
        .rev()
        .find(|m| str_of(m, "role") == Some("assistant"))
}

/// The failure text of a turn whose last assistant message carries an error
/// (`latestPiErrorMessage`).
pub fn error_message(messages: &[Value]) -> Option<String> {
    let message = last_assistant(messages)?;
    let headline = non_empty(message, "errorMessage")?;
    let mut details = Vec::new();
    if let Some(stop) = str_of(message, "stopReason") {
        details.push(format!("stopReason={stop}"));
    }
    if let (Some(provider), Some(model)) = (str_of(message, "provider"), str_of(message, "model")) {
        details.push(format!("model={provider}/{model}"));
    }
    for key in ["responseModel", "responseId"] {
        if let Some(v) = str_of(message, key) {
            details.push(format!("{key}={v}"));
        }
    }
    let partial: Vec<&str> = message
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| match str_of(b, "type") {
                    Some("text") => str_of(b, "text"),
                    Some("thinking") => str_of(b, "thinking"),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let partial = partial.join("\n\n");
    let partial = partial.trim();
    if !partial.is_empty() {
        let cut: String = partial.chars().take(500).collect();
        details.push(format!("partial={}", json!(cut)));
    }
    Some(if details.is_empty() {
        headline.to_string()
    } else {
        format!("{headline} ({})", details.join(", "))
    })
}

fn is_aborted(messages: &[Value]) -> bool {
    last_assistant(messages)
        .and_then(|m| str_of(m, "stopReason"))
        .is_some_and(|s| s.eq_ignore_ascii_case("aborted"))
}

/// Timeline items of a stored conversation (`PiHistoryMapper`).
pub fn history_items(messages: &[Value], provider: &str) -> Vec<Value> {
    let mut calls = HashMap::new();
    let mut assistant_index = 0;
    map_messages(messages, provider, &mut calls, &mut assistant_index)
}

/// `OmpHistoryMapper.mapMessages`: like [`history_items`], keeping tool calls
/// and the assistant count across calls so results pair with their calls.
fn map_messages(
    messages: &[Value],
    provider: &str,
    calls: &mut HashMap<String, (String, Value)>,
    assistant_index: &mut usize,
) -> Vec<Value> {
    let mut items = Vec::new();
    for message in messages {
        match str_of(message, "role") {
            Some("user") => {
                let text = message_text(message.get("content").unwrap_or(&Value::Null));
                if !text.is_empty() {
                    items.push(json!({ "type": "user_message", "text": text }));
                }
            }
            Some("custom") => {
                let text = message_text(message.get("content").unwrap_or(&Value::Null));
                if !text.is_empty() {
                    items.push(json!({ "type": "assistant_message", "text": text }));
                }
            }
            Some("assistant") => {
                *assistant_index += 1;
                let message_id = non_empty(message, "responseId")
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{provider}-history-assistant-{assistant_index}"));
                for block in message
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    match str_of(block, "type") {
                        Some("text") => {
                            if let Some(text) = str_of(block, "text").filter(|t| !t.is_empty()) {
                                items.push(json!({ "type": "assistant_message", "text": text,
                                    "messageId": message_id }));
                            }
                        }
                        Some("thinking") => {
                            if let Some(text) = str_of(block, "thinking").filter(|t| !t.is_empty())
                            {
                                items.push(json!({ "type": "reasoning", "text": text }));
                            }
                        }
                        Some("toolCall") => {
                            let id = str_of(block, "id").unwrap_or("").to_string();
                            let name = str_of(block, "name").unwrap_or("").to_string();
                            let args = block.get("arguments").cloned().unwrap_or(Value::Null);
                            items.push(tool_item(
                                &id,
                                &name,
                                &args,
                                &Value::Null,
                                "running",
                                Value::Null,
                            ));
                            calls.insert(id, (name, args));
                        }
                        _ => {}
                    }
                }
            }
            Some("toolResult") => {
                let id = str_of(message, "toolCallId").unwrap_or("").to_string();
                let (name, args) = calls.remove(&id).unwrap_or_else(|| {
                    (
                        str_of(message, "toolName").unwrap_or("").to_string(),
                        Value::Null,
                    )
                });
                let result =
                    json!({ "content": message.get("content"), "details": message.get("details") });
                let item = if message.get("isError").and_then(Value::as_bool) == Some(true) {
                    let error = result_text(&result).unwrap_or_else(|| "Tool call failed".into());
                    tool_item(&id, &name, &args, &result, "failed", json!(error))
                } else {
                    tool_item(&id, &name, &args, &result, "completed", Value::Null)
                };
                items.push(item);
            }
            Some("bashExecution") => {
                let status = if message.get("cancelled").and_then(Value::as_bool) == Some(true) {
                    "canceled"
                } else {
                    "completed"
                };
                items.push(json!({ "type": "tool_call",
                    "callId": format!("pi-bash-{}", message.get("timestamp").cloned().unwrap_or(Value::Null)),
                    "name": "bash", "status": status, "error": null,
                    "detail": { "type": "shell", "command": str_of(message, "command"),
                        "output": str_of(message, "output"),
                        "exitCode": message.get("exitCode").cloned().unwrap_or(Value::Null) } }));
            }
            _ => {}
        }
    }
    items
}

/// OMP's `rpc-ui` tool approval (`classifyOmpRpcUiPermissionRequest`): a select
/// titled `Allow tool: <bash|edit|write>` with exactly Approve / Deny.
fn omp_tool_approval(event: &Value, provider: &str) -> Option<Value> {
    if str_of(event, "method") != Some("select")
        || event.get("options") != Some(&json!(["Approve", "Deny"]))
    {
        return None;
    }
    let title = str_of(event, "title")?;
    let (first, body) = title.split_once('\n').unwrap_or((title, ""));
    let tool = first.trim().strip_prefix("Allow tool: ")?.trim();
    let body = body.trim_start_matches('\r');
    let lines: Vec<&str> = body.lines().collect();
    let prefixed = |prefix: &str| {
        lines.iter().find_map(|l| {
            l.trim()
                .strip_prefix(prefix)
                .map(str::trim)
                .filter(|v| !v.is_empty())
        })
    };
    let (args, description, detail) = match tool {
        "bash" => {
            let at = body.find("Command:")?;
            let command = body[at + "Command:".len()..].trim_start_matches([' ', '\t']);
            if command.is_empty() {
                return None;
            }
            (
                json!({ "command": command }),
                format!("Command: {command}"),
                json!({ "type": "shell", "command": command }),
            )
        }
        "edit" => {
            let path = prefixed("File:")?;
            (
                json!({ "path": path }),
                format!("File: {path}"),
                json!({ "type": "edit", "filePath": path }),
            )
        }
        "write" => {
            let at = lines.iter().position(|l| l.trim().starts_with("Path:"))?;
            let path = lines[at].trim().strip_prefix("Path:")?.trim();
            let content_at = lines
                .iter()
                .skip(at + 1)
                .position(|l| l.trim() == "Content:")?
                + at
                + 1;
            let content = lines[content_at + 1..].join("\n");
            if path.is_empty() {
                return None;
            }
            (
                json!({ "path": path, "content": content }),
                format!("Path: {path}"),
                json!({ "type": "write", "filePath": path, "content": content }),
            )
        }
        _ => return None,
    };
    Some(json!({
        "id": event["id"], "provider": provider, "name": tool, "kind": "tool",
        "title": format!("Allow tool: {tool}"), "description": description, "detail": detail,
        "actions": [
            { "id": "deny", "label": "Deny", "behavior": "deny", "variant": "danger", "intent": "dismiss" },
            { "id": "approve", "label": "Approve", "behavior": "allow", "variant": "primary" },
        ],
        "metadata": { "extensionUiMethod": "select", "toolApproval": OMP_TOOL_APPROVAL,
            "toolName": tool, "toolArgs": args, "approveValue": "Approve", "denyValue": "Deny" },
    }))
}

/// The `ask_user` tool call a dialog belongs to (`ActiveAskUserDialog`).
#[derive(Debug, Clone, Copy)]
pub struct AskUser {
    pub allow_comment: bool,
    pub allow_freeform: bool,
    pub allow_multiple: bool,
}

impl AskUser {
    fn from_args(args: &Value) -> Self {
        let flag =
            |key: &str, default: bool| args.get(key).and_then(Value::as_bool).unwrap_or(default);
        Self {
            allow_comment: flag("allowComment", false),
            allow_freeform: flag("allowFreeform", true),
            allow_multiple: flag("allowMultiple", false),
        }
    }
}

/// The answer of a combined `ask_user` dialog still owed to the follow-up
/// `input` requests (`PendingCombinedAskUserResponse`): the comment and the
/// free-form text when the user typed one.
type PendingAnswer = Arc<Mutex<Option<(String, Option<String>)>>>;

/// `\boptional\b|\bskip\b`, case-insensitive (`isOptionalInputPlaceholder`).
fn is_optional_placeholder(placeholder: Option<&str>) -> bool {
    placeholder.is_some_and(|p| {
        p.to_lowercase()
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|w| w == "optional" || w == "skip")
    })
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|o| {
            o.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The select of an `ask_user` with `allowComment`, shown as one dialog with
/// the choice and an optional comment (`buildCombinedAskUserQuestionPermission`).
fn combined_ask_user(event: &Value, flavor: &PiFlavor, allow_freeform: bool) -> Value {
    let question = str_of(event, "title").unwrap_or("Select an option");
    let options = string_list(event.get("options"));
    let visible: Vec<&String> = options.iter().filter(|o| *o != ASK_USER_FREEFORM).collect();
    let allow_other = allow_freeform || visible.len() != options.len();
    let mut first = json!({ "question": question, "header": QUESTION_HEADER,
        "options": visible.iter().map(|l| json!({ "label": l })).collect::<Vec<_>>(),
        "multiSelect": false });
    let mut metadata = json!({ "extensionUiMethod": str_of(event, "method"),
        "answerHeader": QUESTION_HEADER, "commentHeader": COMMENT_HEADER,
        "combinedAskUser": COMBINED_ASK_USER, "selectOptions": visible });
    if allow_other {
        first["allowOther"] = json!(true);
        metadata["freeformSentinel"] = json!(ASK_USER_FREEFORM);
    }
    json!({
        "id": event["id"], "provider": flavor.id, "name": format!("{} ask_user", flavor.label),
        "kind": "question", "title": question,
        "input": { "questions": [first, {
            "question": "Optional comment", "header": COMMENT_HEADER, "options": [],
            "multiSelect": false, "placeholder": "Optional comment (press Enter to skip)...",
            "allowEmpty": true }] },
        "metadata": metadata,
    })
}

/// An `extension_ui_request` dialog as an `AgentPermissionRequest` question
/// (`mapExtensionUiRequestToPermission`); None for non-dialog methods. `ask`
/// is the running `ask_user` tool call, whose select may combine a comment.
pub fn permission_request(event: &Value, flavor: &PiFlavor, ask: Option<AskUser>) -> Option<Value> {
    if flavor.is_omp() {
        if let Some(request) = omp_tool_approval(event, flavor.id) {
            return Some(request);
        }
    }
    let method = str_of(event, "method")?;
    let title = str_of(event, "title");
    if method == "select" {
        if let Some(ask) = ask.filter(|a| a.allow_comment && !a.allow_multiple) {
            return Some(combined_ask_user(event, flavor, ask.allow_freeform));
        }
    }
    let mut question = Map::new();
    let (text, options): (String, Vec<String>) = match method {
        "select" => (
            title.unwrap_or("Select an option").into(),
            string_list(event.get("options")),
        ),
        "input" => {
            let placeholder = str_of(event, "placeholder");
            if let Some(p) = placeholder {
                question.insert("placeholder".into(), json!(p));
            }
            let optional = is_optional_placeholder(placeholder);
            if optional {
                question.insert("allowEmpty".into(), json!(true));
                question.insert("dismissLabel".into(), json!("Skip"));
            }
            let text = if !optional {
                title.unwrap_or("Enter a value")
            } else if format!("{}\n{}", title.unwrap_or(""), placeholder.unwrap_or(""))
                .to_lowercase()
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|w| w == "comment")
            {
                "Optional comment"
            } else {
                "Optional response"
            };
            (text.into(), Vec::new())
        }
        "editor" => (title.unwrap_or("Edit text").into(), Vec::new()),
        "confirm" => (
            [title, str_of(event, "message")]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n"),
            vec!["Yes".into(), "No".into()],
        ),
        _ => return None,
    };
    question.insert("question".into(), json!(text));
    question.insert("header".into(), json!(QUESTION_HEADER));
    question.insert(
        "options".into(),
        json!(options
            .iter()
            .map(|l| json!({ "label": l }))
            .collect::<Vec<_>>()),
    );
    question.insert("multiSelect".into(), json!(false));
    Some(json!({
        "id": event["id"], "provider": flavor.id, "name": format!("{} {method}", flavor.label),
        "kind": "question", "title": text, "input": { "questions": [question] },
        "metadata": { "extensionUiMethod": method, "answerHeader": QUESTION_HEADER },
    }))
}

fn answer_for<'a>(response: &'a Value, header: &str) -> Option<&'a str> {
    response
        .get("updatedInput")
        .and_then(|i| i.get("answers"))
        .and_then(|a| a.get(header))
        .and_then(Value::as_str)
}

/// The select answer of a combined `ask_user` dialog and what its follow-up
/// inputs get (`buildCombinedAskUserSelectionResponse`).
pub fn combined_response(
    request: &Value,
    response: &Value,
) -> (Value, Option<(String, Option<String>)>) {
    let cancelled = (json!({ "cancelled": true }), None);
    if str_of(response, "behavior") != Some("allow") {
        return cancelled;
    }
    let Some(answer) = answer_for(response, QUESTION_HEADER) else {
        return cancelled;
    };
    let metadata = &request["metadata"];
    let options = string_list(metadata.get("selectOptions"));
    let sentinel = str_of(metadata, "freeformSentinel");
    let freeform = sentinel.is_some() && !options.iter().any(|o| o == answer);
    let comment = answer_for(response, COMMENT_HEADER)
        .unwrap_or("")
        .to_string();
    let value = if freeform {
        sentinel.unwrap_or(answer)
    } else {
        answer
    };
    (
        json!({ "value": value }),
        Some((comment, freeform.then(|| answer.to_string()))),
    )
}

/// The `extension_ui_response` fields for a client's answer
/// (`buildExtensionUiResponse` / `buildOmpRpcUiPermissionResponse`).
pub fn ui_response(request: &Value, response: &Value) -> Value {
    let metadata = request.get("metadata").unwrap_or(&Value::Null);
    if str_of(metadata, "combinedAskUser") == Some(COMBINED_ASK_USER) {
        return combined_response(request, response).0;
    }
    let allowed = str_of(response, "behavior") == Some("allow");
    if str_of(metadata, "toolApproval") == Some(OMP_TOOL_APPROVAL) {
        let key = if allowed { "approveValue" } else { "denyValue" };
        return json!({ "value": str_of(metadata, key).unwrap_or(if allowed { "Approve" } else { "Deny" }) });
    }
    if !allowed {
        return json!({ "cancelled": true });
    }
    let answer = response
        .get("updatedInput")
        .and_then(|i| i.get("answers"))
        .and_then(Value::as_object)
        .and_then(|a| a.values().find_map(Value::as_str));
    match answer {
        None => json!({ "cancelled": true }),
        Some(answer) if str_of(metadata, "extensionUiMethod") == Some("confirm") => {
            json!({ "confirmed": answer.trim().eq_ignore_ascii_case("yes") })
        }
        Some(answer) => json!({ "value": answer }),
    }
}

/// `/name args` of a prompt (`parseSlashCommandInput`).
pub fn parse_slash(text: &str) -> Option<(String, Option<String>)> {
    let rest = text.trim().strip_prefix('/')?;
    let (name, args) = match rest.find(char::is_whitespace) {
        Some(at) => (&rest[..at], rest[at..].trim()),
        None => (rest, ""),
    };
    if name.is_empty() || name.contains('/') {
        return None;
    }
    Some((
        name.to_string(),
        (!args.is_empty()).then(|| args.to_string()),
    ))
}

/// Commands the provider runs itself rather than through the prompt
/// (`PI_HANDLED_BUILTIN_SLASH_COMMANDS` / `OMP_HANDLED_BUILTIN_SLASH_COMMANDS`).
fn handled_commands(omp: bool) -> Vec<(&'static str, &'static str, &'static str)> {
    let mut commands = vec![
        (
            "compact",
            "Manually compact the session context",
            "[instructions]",
        ),
        (
            "autocompact",
            "Toggle automatic context compaction",
            "[on|off|toggle]",
        ),
    ];
    if omp {
        commands.extend([
            (
                "handoff",
                "Hand off from planning to implementation",
                "[instructions]",
            ),
            ("steer", "Steer the active OMP turn", "<message>"),
            (
                "follow-up",
                "Queue a follow-up message for OMP",
                "<message>",
            ),
        ]);
    }
    commands
}

/// `AgentSlashCommand[]` from the RPC command list (`mapPiSlashCommands` /
/// `mapOmpRuntimeSlashCommands`): the handled built-ins, then the provider's.
pub fn map_commands(raw: &[Value], omp: bool) -> Value {
    let mut out: Vec<(String, Value)> = handled_commands(omp)
        .into_iter()
        .map(|(name, description, hint)| {
            (
                name.to_string(),
                json!({ "name": name, "description": description, "argumentHint": hint,
                    "kind": "command" }),
            )
        })
        .collect();
    for command in raw {
        let Some(name) = str_of(command, "name") else {
            continue;
        };
        let source = str_of(command, "source");
        let known = out
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, c)| str_of(c, "argumentHint"))
            .map(str::to_owned);
        let hint = if omp {
            command
                .get("input")
                .and_then(|i| str_of(i, "hint"))
                .map(str::to_owned)
                .or(known)
        } else {
            known
        };
        let description =
            str_of(command, "description")
                .or(source)
                .unwrap_or(if omp { "command" } else { "" });
        let mapped = json!({ "name": name, "description": description,
            "argumentHint": hint.unwrap_or_default(),
            "kind": if source == Some("skill") { "skill" } else { "command" } });
        match out.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = mapped,
            None => out.push((name.to_string(), mapped)),
        }
    }
    Value::Array(out.into_iter().map(|(_, c)| c).collect())
}

/// Pi's MCP adapter extension (`isPiMcpAdapterCommand`).
fn is_mcp_adapter(command: &Value) -> bool {
    let name = str_of(command, "name").unwrap_or("");
    let numbered = name
        .strip_prefix("mcp:")
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    if str_of(command, "source") != Some("extension") || !(name == "mcp" || numbered) {
        return false;
    }
    match command.get("sourceInfo") {
        None | Some(Value::Null) => true,
        Some(info) => info.to_string().contains("pi-mcp-adapter"),
    }
}

const THINKING_OPTIONS: [(&str, &str, &str); 7] = [
    ("off", "Off", "No extra reasoning"),
    ("minimal", "Minimal", "Light reasoning"),
    ("low", "Low", "Faster reasoning"),
    ("medium", "Medium", "Balanced reasoning"),
    ("high", "High", "Deeper reasoning"),
    ("xhigh", "XHigh", "Very deep reasoning"),
    ("max", "Max", "Extreme reasoning"),
];

/// An `AgentModelDefinition` for a `get_available_models` entry (`mapPiModel`
/// then `transformPiModels`).
pub fn map_model(model: &Value, provider: &str) -> Option<Value> {
    let vendor = str_of(model, "provider")?;
    let id = str_of(model, "id")?;
    let name = str_of(model, "name").unwrap_or(id);
    let full = format!("{vendor}/{id}");
    let mut out = json!({ "provider": provider, "id": full, "label": format!("{vendor}/{name}"),
        "description": full, "metadata": { "provider": vendor, "modelId": id } });
    if let Some(last) = name.split('/').rfind(|s| !s.is_empty()) {
        let label = last
            .trim()
            .split(|c: char| c == '_' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let label = match label.find(": ") {
            Some(at) => label[at + 2..].trim().to_string(),
            None => label,
        };
        out["label"] = json!(label);
    }
    if model.get("reasoning").and_then(Value::as_bool) == Some(true) {
        out["thinkingOptions"] = THINKING_OPTIONS
            .iter()
            .map(|(id, label, description)| {
                let mut o = json!({ "id": id, "label": label, "description": description });
                if *id == "medium" {
                    o["isDefault"] = json!(true);
                }
                o
            })
            .collect();
        out["defaultThinkingOptionId"] = json!("medium");
    }
    Some(out)
}

/// `AgentUsage` from `get_session_stats` (`toAgentUsage`); None when empty.
pub fn to_usage(stats: &Value) -> Option<Value> {
    let tokens = stats.get("tokens").unwrap_or(&Value::Null);
    let num = |v: Option<&Value>| v.and_then(Value::as_f64);
    let input = num(tokens.get("input")).unwrap_or(0.0);
    let cached = num(tokens.get("cacheRead")).unwrap_or(0.0);
    let output = num(tokens.get("output")).unwrap_or(0.0);
    let cost = num(stats.get("cost")).unwrap_or(0.0);
    let context = stats.get("contextUsage").unwrap_or(&Value::Null);
    let max = num(context.get("contextWindow"));
    let used = num(context.get("tokens"));
    if input == 0.0
        && cached == 0.0
        && output == 0.0
        && cost == 0.0
        && max.is_none()
        && used.is_none()
    {
        return None;
    }
    let mut usage = json!({ "inputTokens": input as u64, "cachedInputTokens": cached as u64,
        "outputTokens": output as u64, "totalCostUsd": cost });
    if let Some(max) = max {
        usage["contextWindowMaxTokens"] = json!(max as u64);
    }
    if let Some(used) = used {
        usage["contextWindowUsedTokens"] = json!(used as u64);
    }
    Some(usage)
}

/// A `todo` item from OMP todos (`mapOmpTodoItems`); None when empty.
pub fn todo_item(todos: &[Value]) -> Option<Value> {
    let items: Vec<Value> = todos
        .iter()
        .filter_map(|t| {
            let text = str_of(t, "content")?;
            let status = match str_of(t, "status")? {
                "completed" => "completed",
                "in_progress" => "in_progress",
                _ => "pending",
            };
            Some(json!({ "text": text, "status": status, "completed": status == "completed" }))
        })
        .collect();
    (!items.is_empty()).then(|| json!({ "type": "todo", "items": items }))
}

fn todo_phases(phases: &Value) -> Option<Value> {
    let todos: Vec<Value> = phases
        .as_array()?
        .iter()
        .filter_map(|p| p.get("tasks").and_then(Value::as_array))
        .flatten()
        .cloned()
        .collect();
    todo_item(&todos)
}

fn short_hash(parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    hash.finalize()
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An OMP `<system-notice>` custom message as a tool card
/// (`mapOmpSystemNoticeToToolCall`).
pub fn system_notice(text: &str) -> Option<Value> {
    const OPEN: &str = "<system-notice>";
    if !text.trim_start().starts_with(OPEN) {
        return None;
    }
    let attribute = |name: &str| -> Option<String> {
        let tag = text.find("<task-result")?;
        let tag = &text[tag..text[tag..].find('>').map_or(text.len(), |e| tag + e)];
        let at = tag.find(&format!("{name}="))? + name.len() + 1;
        let rest = &tag[at..];
        let mut chars = rest.chars();
        let quote = chars
            .next()
            .filter(|c| "\"'\u{201c}\u{2018}".contains(*c))?;
        let body = &rest[quote.len_utf8()..];
        let end = body.find(|c: char| "\"'\u{201d}\u{2019}".contains(c))?;
        Some(body[..end].trim().to_string()).filter(|v| !v.is_empty())
    };
    let has_result = text.contains("<task-result");
    let (id, agent, status) = if has_result {
        (attribute("id"), attribute("agent"), attribute("status"))
    } else {
        (None, None, None)
    };
    let label = match &id {
        Some(id) => format!(
            "Background job {id} {}",
            status.as_deref().unwrap_or("completed")
        ),
        None => {
            let open = text.find(OPEN).map_or(0, |i| i + OPEN.len());
            let body = &text[open..];
            let body = &body[..body.find("</system-notice>").unwrap_or(body.len())];
            body.lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && !l.starts_with('<'))
                .unwrap_or("System notice")
                .to_string()
        }
    };
    let call_id = match &id {
        Some(id) => format!("omp-notice:{id}"),
        None => format!("omp-notice:{}", short_hash(&[text.trim()])),
    };
    let mut metadata = json!({ "synthetic": true, "source": "omp_system_notice" });
    for (key, value) in [
        ("taskId", &id),
        ("subagentType", &agent),
        ("status", &status),
    ] {
        if let Some(v) = value {
            metadata[key] = json!(v);
        }
    }
    let (state, error) = match status.as_deref().map(str::to_lowercase).as_deref() {
        Some("failed" | "error") => ("failed", json!(label)),
        Some("canceled" | "cancelled" | "stopped") => ("canceled", Value::Null),
        _ => ("completed", Value::Null),
    };
    Some(
        json!({ "type": "tool_call", "callId": call_id, "name": "task_notification",
        "status": state, "error": error,
        "detail": { "type": "plain_text", "label": label, "text": text, "icon": "wrench" },
        "metadata": metadata }),
    )
}

/// An OMP `notice` event as a status card (`mapNoticeEvent`).
pub fn notice_item(event: &Value) -> Option<Value> {
    let level = str_of(event, "level").filter(|l| ["info", "warning", "error"].contains(l))?;
    let message = str_of(event, "message")?;
    let source = str_of(event, "source");
    let label = match source {
        Some(s) => format!("OMP {level} notice from {s}"),
        None => format!("OMP {level} notice"),
    };
    let mut metadata = json!({ "synthetic": true, "source": "omp_notice", "level": level });
    if let Some(s) = source {
        metadata["eventSource"] = json!(s);
    }
    let failed = level == "error";
    Some(json!({ "type": "tool_call",
        "callId": format!("omp-notice:{}", short_hash(&[level, source.unwrap_or(""), message])),
        "name": "omp_notice", "status": if failed { "failed" } else { "completed" },
        "error": if failed { json!(message) } else { Value::Null },
        "detail": { "type": "plain_text", "label": label, "text": message, "icon": "sparkles" },
        "metadata": metadata }))
}

pub(super) fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn normalize_line(value: &str) -> Option<String> {
    let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= MAX_SUBAGENT_LINE_CHARS {
        return Some(line);
    }
    Some(format!(
        "{}...",
        line.chars()
            .take(MAX_SUBAGENT_LINE_CHARS)
            .collect::<String>()
    ))
}

#[derive(Default)]
struct SubagentItem {
    description: Option<String>,
    child_session: Option<String>,
    lines: Vec<(String, String)>,
}

impl SubagentItem {
    fn update(&mut self, description: Option<&str>, child: Option<&str>) {
        let trimmed = |v: Option<&str>| {
            v.map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        if let Some(d) = trimmed(description) {
            self.description = Some(d);
        }
        if let Some(c) = trimmed(child) {
            self.child_session = Some(c);
        }
    }

    fn push(&mut self, key: String, text: &str) {
        let Some(text) = normalize_line(text) else {
            return;
        };
        if self.lines.iter().any(|(k, _)| *k == key) {
            return;
        }
        self.lines.push((key, text));
        if self.lines.len() > MAX_SUBAGENT_LINES {
            self.lines.remove(0);
        }
    }
}

/// A `[tool] args` line of a subagent's progress (`summarizeTool`).
fn tool_line(tool: &Value) -> Option<(String, String)> {
    let name = non_empty(tool, "tool").or_else(|| non_empty(tool, "name"))?;
    let args = non_empty(tool, "args")
        .map(str::to_owned)
        .or_else(|| match tool.get("input") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
            Some(v) => normalize_line(&v.to_string()),
        });
    let end = tool
        .get("endMs")
        .filter(|v| v.is_number())
        .map(|v| format!(":{v}"))
        .unwrap_or_default();
    let key = format!("{name}:{}{end}", args.as_deref().unwrap_or(""));
    let text = match args {
        Some(a) => format!("[{name}] {a}"),
        None => format!("[{name}]"),
    };
    Some((key, text))
}

/// One OMP subagent's descriptor and transcript mapper (`OmpSubagentState`).
struct OmpSubagent {
    title: String,
    description: Value,
    resolved_model: Option<String>,
    tool_call_id: Value,
    status: &'static str,
    calls: HashMap<String, (String, Value)>,
    assistant_index: usize,
}

/// `formatOmpSubagentTitle`.
pub fn omp_subagent_title(title: &str, resolved_model: Option<&str>) -> String {
    let name = match title.trim() {
        "" => "OMP subagent",
        t => t,
    };
    let Some(model) = resolved_model.map(str::trim).filter(|m| !m.is_empty()) else {
        return name.to_string();
    };
    match model.find('/') {
        Some(at) if at > 0 && at < model.len() - 1 => {
            format!("{name} · {} ({})", &model[at + 1..], &model[..at])
        }
        _ => format!("{name} · {model}"),
    }
}

/// A session's event mapping (the session event handler of `PiRpcAgentSession`
/// / `OmpAgentSession`). Each step returns stream events; a
/// `permission_requested` pseudo-event carries a permission request.
pub struct TurnMapper {
    flavor: PiFlavor,
    pub session_id: String,
    started: bool,
    turn_started: bool,
    assistant_id: Option<String>,
    saw_assistant: bool,
    pending_settled: Option<Vec<Value>>,
    tools: HashMap<String, (String, Value)>,
    pub interrupted: bool,
    pub done: bool,
    /// Command output and notices before the agent started, shown when the
    /// prompt ends without a turn (`pendingNoTurnOutputs`).
    no_turn_outputs: Vec<String>,
    ask_user: Option<AskUser>,
    /// Shared with the permission reply task.
    pub pending_answer: PendingAnswer,
    /// A compaction began and did not end yet.
    compacting: Arc<AtomicBool>,
    /// OMP subagent progress per parent tool call (`OmpSubagentCardTracker`).
    subagents: HashMap<String, std::collections::BTreeMap<u64, SubagentItem>>,
    /// OMP subagent descriptors by subagent id (`OmpSubagentIndex`).
    subagent_index: HashMap<String, OmpSubagent>,
    /// The last todo list shown, to drop repeats.
    pub last_todo: Option<Value>,
    saw_user_message: bool,
    /// Native user entry ids already surfaced (`emittedUserMessageIds`).
    user_ids: std::collections::HashSet<String>,
}

impl TurnMapper {
    pub fn new(flavor: PiFlavor, session_id: &str) -> Self {
        Self {
            flavor,
            session_id: session_id.to_string(),
            started: false,
            turn_started: false,
            assistant_id: None,
            saw_assistant: false,
            pending_settled: None,
            tools: HashMap::new(),
            interrupted: false,
            done: false,
            no_turn_outputs: Vec::new(),
            ask_user: None,
            pending_answer: Arc::default(),
            compacting: Arc::default(),
            subagents: HashMap::new(),
            subagent_index: HashMap::new(),
            last_todo: None,
            saw_user_message: false,
            user_ids: Default::default(),
        }
    }

    /// Forgets the last turn. Tools and subagents stay: they can outlive it.
    fn next_turn(&mut self, session_id: &str) {
        self.session_id = session_id.to_string();
        (self.started, self.turn_started) = (false, false);
        (self.saw_assistant, self.saw_user_message) = (false, false);
        (self.interrupted, self.done) = (false, false);
        self.assistant_id = None;
        self.pending_settled = None;
        self.no_turn_outputs.clear();
    }

    /// What an event outside any turn still brings: nothing here ends a turn.
    fn idle_event(&mut self, event: &Value) -> Vec<Value> {
        let mut events = self.on_event(event);
        self.done = false;
        self.no_turn_outputs.clear();
        events.retain(|e| {
            matches!(
                str_of(e, "type"),
                Some("timeline" | "provider_subagent" | "permission_requested" | "ui_reply")
            )
        });
        events
    }

    /// The echo of a submitted user message with its native entry id, which the
    /// manager records on the sent row so a rewind can name it.
    fn user_entry(&mut self, id: Option<&str>, text: Option<&str>) -> Vec<Value> {
        let (Some(id), Some(text)) = (id, text.filter(|t| !t.is_empty())) else {
            return Vec::new();
        };
        if !self.user_ids.insert(id.to_string()) {
            return Vec::new();
        }
        vec![self.timeline(json!({ "type": "user_message", "text": text, "messageId": id }))]
    }

    pub fn started(&self) -> bool {
        self.started
    }

    fn buffer_no_turn(&mut self, text: &str) {
        if !self.started {
            self.no_turn_outputs.push(text.to_string());
        }
    }

    fn todo(&mut self, item: Option<Value>) -> Vec<Value> {
        let Some(item) = item else {
            return Vec::new();
        };
        let same = |a: &Value, b: &Value| {
            let (a, b) = (a["items"].as_array(), b["items"].as_array());
            match (a, b) {
                (Some(a), Some(b)) => {
                    a.len() == b.len()
                        && a.iter().zip(b).all(|(x, y)| {
                            x["text"] == y["text"] && x["completed"] == y["completed"]
                        })
                }
                _ => false,
            }
        };
        if self
            .last_todo
            .as_ref()
            .is_some_and(|last| same(last, &item))
        {
            return Vec::new();
        }
        self.last_todo = Some(item.clone());
        vec![self.timeline(item)]
    }

    /// A tool card, with a subagent card's progress log merged into its
    /// `sub_agent` detail (`detailFor`).
    fn tool(
        &self,
        id: &str,
        name: &str,
        args: &Value,
        result: &Value,
        status: &str,
        error: Value,
    ) -> Value {
        let mut item = tool_item(id, name, args, result, status, error);
        let Some(items) = self.subagents.get(id).filter(|i| !i.is_empty()) else {
            return item;
        };
        if item["detail"]["type"] != "sub_agent" {
            return item;
        }
        let count = items.keys().max().map_or(1, |m| m + 1);
        let lines: Vec<String> = items
            .iter()
            .flat_map(|(index, it)| {
                it.lines.iter().map(move |(_, text)| {
                    if count > 1 {
                        format!("[{}/{count}] {text}", index + 1)
                    } else {
                        text.clone()
                    }
                })
            })
            .collect();
        let first = items.values().next();
        let detail = &mut item["detail"];
        if !lines.is_empty() {
            detail["log"] = json!(lines.join("\n"));
        }
        if detail["description"].is_null() {
            if let Some(d) = first.and_then(|f| f.description.clone()) {
                detail["description"] = json!(d);
            }
        }
        if let Some(child) = first.and_then(|f| f.child_session.clone()) {
            detail["childSessionId"] = json!(child);
        }
        item
    }

    fn subagent_state(&mut self, id: &str, title: &str) -> &mut OmpSubagent {
        self.subagent_index
            .entry(id.to_string())
            .or_insert_with(|| OmpSubagent {
                title: title.to_string(),
                description: Value::Null,
                resolved_model: None,
                tool_call_id: Value::Null,
                status: "running",
                calls: HashMap::new(),
                assistant_index: 0,
            })
    }

    fn subagent_upsert(&self, id: &str) -> Value {
        let state = &self.subagent_index[id];
        json!({ "type": "provider_subagent", "provider": self.flavor.id, "event": {
            "type": "upsert", "id": id,
            "title": omp_subagent_title(&state.title, state.resolved_model.as_deref()),
            "description": state.description, "status": state.status,
            "toolCallId": state.tool_call_id,
        } })
    }

    /// `OmpSubagentIndex.handleLifecycle` / `handleProgress`: the subagent's
    /// descriptor as a `provider_subagent` upsert.
    fn subagent_descriptor(&mut self, kind: &str, payload: &Value) -> Option<Value> {
        let progress = payload.get("progress").unwrap_or(&Value::Null);
        let id = if kind == "subagent_lifecycle" {
            non_empty(payload, "id")
        } else {
            non_empty(progress, "id")
        }?
        .to_string();
        let agent = str_of(payload, "agent").unwrap_or("").to_string();
        let state = self.subagent_state(&id, &agent);
        if !agent.is_empty() {
            state.title = agent;
        }
        if let Some(parent) = payload.get("parentToolCallId").filter(|v| v.is_string()) {
            state.tool_call_id = parent.clone();
        }
        let status = if kind == "subagent_lifecycle" {
            if let Some(d) = payload.get("description").filter(|v| v.is_string()) {
                state.description = d.clone();
            }
            match str_of(payload, "status").unwrap_or("") {
                "started" => "running",
                "aborted" => "canceled",
                "completed" => "completed",
                "failed" => "failed",
                _ => "running",
            }
        } else {
            if let Some(d) = progress
                .get("description")
                .filter(|v| v.is_string())
                .or_else(|| payload.get("assignment").filter(|v| v.is_string()))
            {
                state.description = d.clone();
            }
            if let Some(model) = non_empty(progress, "resolvedModel") {
                state.resolved_model = Some(model.to_string());
            }
            match str_of(progress, "status").unwrap_or("") {
                "completed" => "completed",
                "failed" => "failed",
                "aborted" => "canceled",
                _ => "running",
            }
        };
        state.status = status;
        Some(self.subagent_upsert(&id))
    }

    /// `OmpSubagentIndex.handleEvent`: a finished message of the subagent's
    /// session as `provider_subagent` timeline rows.
    fn subagent_event(&mut self, payload: &Value) -> Vec<Value> {
        let Some(id) = non_empty(payload, "id").map(str::to_owned) else {
            return Vec::new();
        };
        let event = payload.get("event").unwrap_or(&Value::Null);
        if str_of(event, "type") != Some("message_end") {
            return Vec::new();
        }
        let Some(message) = event.get("message") else {
            return Vec::new();
        };
        let provider = self.flavor.id;
        let state = self.subagent_state(&id, "OMP subagent");
        map_messages(
            std::slice::from_ref(message),
            provider,
            &mut state.calls,
            &mut state.assistant_index,
        )
        .into_iter()
        .map(|item| {
            json!({ "type": "provider_subagent", "provider": provider,
                "event": { "type": "timeline", "id": id, "item": item } })
        })
        .collect()
    }

    /// `OmpSubagentIndex.terminalizeRunning`: running subagents of an
    /// interrupted turn end canceled.
    pub fn terminalize_subagents(&mut self) -> Vec<Value> {
        let mut running: Vec<String> = self
            .subagent_index
            .iter()
            .filter(|(_, s)| s.status == "running")
            .map(|(id, _)| id.clone())
            .collect();
        running.sort();
        running
            .into_iter()
            .map(|id| {
                if let Some(s) = self.subagent_index.get_mut(&id) {
                    s.status = "canceled";
                }
                self.subagent_upsert(&id)
            })
            .collect()
    }

    /// OMP `subagent_lifecycle` / `subagent_progress`: updates the parent task
    /// card's log and re-emits it.
    fn subagent(&mut self, kind: &str, payload: &Value) -> Vec<Value> {
        let Some(parent) = non_empty(payload, "parentToolCallId").map(str::to_owned) else {
            return Vec::new();
        };
        let index = payload.get("index").and_then(Value::as_u64).unwrap_or(0);
        let item = self
            .subagents
            .entry(parent.clone())
            .or_default()
            .entry(index)
            .or_default();
        let child = str_of(payload, "sessionFile");
        if kind == "subagent_lifecycle" {
            item.update(str_of(payload, "description"), child);
            let (id, status) = (
                str_of(payload, "id").unwrap_or(""),
                str_of(payload, "status").unwrap_or(""),
            );
            item.push(
                format!("lifecycle:{status}:{id}"),
                &format!("{id} {status}"),
            );
        } else {
            let progress = payload.get("progress").unwrap_or(&Value::Null);
            item.update(str_of(progress, "description"), child);
            if let Some((key, text)) = progress.get("currentTool").and_then(tool_line) {
                item.push(format!("current:{key}"), &text);
            }
            for tool in progress
                .get("recentTools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some((key, text)) = tool_line(tool) {
                    item.push(format!("tool:{key}"), &text);
                }
            }
            for output in progress
                .get("recentOutput")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let text = output.as_str().map(str::to_owned).or_else(|| {
                    ["text", "output", "content"]
                        .iter()
                        .find_map(|k| non_empty(output, k).map(str::to_owned))
                });
                if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
                    let text = text.trim().to_string();
                    item.push(format!("output:{text}"), &text);
                }
            }
            let status = str_of(progress, "status").unwrap_or("");
            if status != "running" {
                let id = str_of(progress, "id").unwrap_or("");
                item.push(format!("status:{status}:{id}"), &format!("{id} {status}"));
            }
        }
        match self.tools.get(&parent) {
            Some((name, args)) => {
                let item = self.tool(&parent, name, args, &Value::Null, "running", Value::Null);
                vec![self.timeline(item)]
            }
            None => Vec::new(),
        }
    }

    fn ev(&self, kind: &str) -> Value {
        json!({ "type": kind, "provider": self.flavor.id })
    }

    fn timeline(&self, item: Value) -> Value {
        json!({ "type": "timeline", "provider": self.flavor.id, "item": item })
    }

    fn complete(&mut self, messages: &[Value]) -> Vec<Value> {
        self.done = true;
        if is_aborted(messages) && self.interrupted {
            let mut e = self.ev("turn_canceled");
            e["reason"] = json!("interrupted");
            return vec![e];
        }
        if let Some(error) = error_message(messages) {
            let mut e = self.ev("turn_failed");
            e["error"] = json!(error);
            return vec![e];
        }
        vec![self.ev("turn_completed")]
    }

    /// The prompt was handled without an agent run (a slash command): its
    /// buffered output, then the end (`emitBufferedNoTurnOutputs`).
    pub fn no_turn(&mut self) -> Vec<Value> {
        self.done = true;
        let mut out: Vec<Value> = std::mem::take(&mut self.no_turn_outputs)
            .into_iter()
            .map(|text| self.timeline(json!({ "type": "assistant_message", "text": text })))
            .collect();
        out.push(self.ev("turn_completed"));
        out
    }

    pub fn fail(&mut self, error: &str) -> Vec<Value> {
        self.done = true;
        let mut e = self.ev("turn_failed");
        e["error"] = json!(error);
        vec![e]
    }

    pub fn on_event(&mut self, event: &Value) -> Vec<Value> {
        let kind = str_of(event, "type").unwrap_or("");
        let messages = || -> Vec<Value> {
            event
                .get("messages")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        match kind {
            "process_exit" => {
                self.fail(str_of(event, "error").unwrap_or("The provider process exited"))
            }
            "extension_ui_request" => {
                let method = str_of(event, "method").unwrap_or("");
                if method == "notify" {
                    if let Some(message) = non_empty(event, "message") {
                        if let Some(entry) = marker_payload(message, "FROGG_SUBMITTED_USER_ENTRY")
                            .and_then(|p| p.get("entry").cloned())
                        {
                            return self
                                .user_entry(non_empty(&entry, "id"), str_of(&entry, "text"));
                        }
                        if EXTENSION_MARKERS.iter().any(|m| message.starts_with(m)) {
                            return Vec::new();
                        }
                        let message = message.to_string();
                        self.buffer_no_turn(&message);
                    }
                }
                // The follow-up inputs of a combined ask_user dialog are answered
                // from the one reply (`respondToCombinedAskUserFollowUp`).
                if method == "input" {
                    let placeholder = str_of(event, "placeholder");
                    let mut pending = self.pending_answer.lock().unwrap();
                    if let Some((comment, freeform)) = pending.as_mut() {
                        let optional = is_optional_placeholder(placeholder);
                        let value = if freeform.is_some() && !optional {
                            freeform.take()
                        } else if optional {
                            let comment = comment.clone();
                            *pending = None;
                            Some(comment)
                        } else {
                            None
                        };
                        if let Some(value) = value {
                            return vec![json!({ "type": "ui_reply", "id": event["id"],
                                "fields": { "value": value } })];
                        }
                    }
                }
                match permission_request(event, &self.flavor, self.ask_user) {
                    Some(request) => {
                        vec![json!({ "type": "permission_requested", "request": request })]
                    }
                    None => Vec::new(),
                }
            }
            "prompt_result" => {
                if event.get("agentInvoked") == Some(&json!(false)) && !self.started {
                    return self.no_turn();
                }
                Vec::new()
            }
            "command_output" => {
                let text = strip_ansi(str_of(event, "text").unwrap_or(""));
                let text = text.trim();
                if text.is_empty() {
                    Vec::new()
                } else if self.started {
                    vec![self.timeline(json!({ "type": "assistant_message", "text": text }))]
                } else {
                    self.buffer_no_turn(text);
                    Vec::new()
                }
            }
            "todo_reminder" if self.flavor.is_omp() => {
                let todos = event.get("todos").and_then(Value::as_array).cloned();
                let item = todos.and_then(|t| todo_item(&t));
                self.todo(item)
            }
            "notice" if self.flavor.is_omp() => match notice_item(event) {
                Some(item) => vec![self.timeline(item)],
                None => Vec::new(),
            },
            "subagent_lifecycle" | "subagent_progress" if self.flavor.is_omp() => {
                let payload = event.get("payload").cloned().unwrap_or(Value::Null);
                let mut out = self.subagent(kind, &payload);
                out.extend(self.subagent_descriptor(kind, &payload));
                out
            }
            "subagent_event" if self.flavor.is_omp() => {
                let payload = event.get("payload").cloned().unwrap_or(Value::Null);
                self.subagent_event(&payload)
            }
            "agent_start" => {
                self.started = true;
                let mut e = self.ev("thread_started");
                e["sessionId"] = json!(self.session_id);
                vec![e]
            }
            "turn_start" => {
                self.started = true;
                if self.turn_started {
                    return Vec::new();
                }
                self.turn_started = true;
                vec![self.ev("turn_started")]
            }
            "message_start" => {
                let message = event.get("message").unwrap_or(&Value::Null);
                if str_of(message, "role") == Some("assistant") {
                    self.assistant_id = non_empty(message, "responseId").map(str::to_owned);
                }
                Vec::new()
            }
            "message_update" => {
                if let Some(role) = event.get("message").and_then(|m| str_of(m, "role")) {
                    if role != "assistant" {
                        return Vec::new();
                    }
                }
                let update = event.get("assistantMessageEvent").unwrap_or(&Value::Null);
                let delta = str_of(update, "delta").unwrap_or("");
                match str_of(update, "type") {
                    Some("text_delta") => {
                        self.saw_assistant = true;
                        let id = self
                            .assistant_id
                            .get_or_insert_with(|| {
                                event
                                    .get("message")
                                    .and_then(|m| non_empty(m, "responseId"))
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
                            })
                            .clone();
                        vec![self.timeline(
                            json!({ "type": "assistant_message", "text": delta, "messageId": id }),
                        )]
                    }
                    Some("thinking_delta") => {
                        vec![self.timeline(json!({ "type": "reasoning", "text": delta }))]
                    }
                    _ => Vec::new(),
                }
            }
            "message_end" => {
                let message = event.get("message").unwrap_or(&Value::Null);
                match str_of(message, "role") {
                    Some("assistant") => {
                        self.saw_assistant = true;
                        self.assistant_id = None;
                        Vec::new()
                    }
                    Some("user") => {
                        self.saw_user_message = true;
                        if !self.flavor.is_omp() {
                            return Vec::new();
                        }
                        // `readNativeMessageId`: OMP names the entry on the message.
                        let id = non_empty(message, "id").or_else(|| non_empty(message, "entryId"));
                        let text = message_text(message.get("content").unwrap_or(&Value::Null));
                        self.user_entry(id, Some(&text))
                    }
                    Some("custom") if self.flavor.is_omp() => {
                        let mut out = Vec::new();
                        if message.get("display") != Some(&json!(false)) {
                            let text = message_text(message.get("content").unwrap_or(&Value::Null));
                            if !text.is_empty() {
                                let item = system_notice(&text).unwrap_or_else(
                                    || json!({ "type": "assistant_message", "text": text }),
                                );
                                out.push(self.timeline(item));
                            }
                        }
                        if !self.saw_user_message {
                            out.extend(self.complete(&[]));
                        }
                        out
                    }
                    Some("custom") => {
                        let text = message_text(message.get("content").unwrap_or(&Value::Null));
                        let mut out = Vec::new();
                        if !text.is_empty() {
                            out.push(
                                self.timeline(json!({ "type": "assistant_message", "text": text })),
                            );
                        }
                        out.extend(self.complete(&[]));
                        out
                    }
                    _ => Vec::new(),
                }
            }
            "tool_execution_start" => {
                let id = str_of(event, "toolCallId").unwrap_or("").to_string();
                let name = str_of(event, "toolName").unwrap_or("").to_string();
                let args = event.get("args").cloned().unwrap_or(Value::Null);
                if name == "ask_user" && args.is_object() {
                    self.ask_user = Some(AskUser::from_args(&args));
                }
                let item = self.tool(&id, &name, &args, &Value::Null, "running", Value::Null);
                self.tools.insert(id, (name, args));
                vec![self.timeline(item)]
            }
            "tool_execution_update" => {
                let id = str_of(event, "toolCallId").unwrap_or("");
                let Some((name, args)) = self.tools.get(id) else {
                    return Vec::new();
                };
                let partial = event.get("partialResult").cloned().unwrap_or(Value::Null);
                let item = self.tool(id, name, args, &partial, "running", Value::Null);
                vec![self.timeline(item)]
            }
            "tool_execution_end" => {
                let id = str_of(event, "toolCallId").unwrap_or("").to_string();
                let (name, args) = self.tools.remove(&id).unwrap_or_else(|| {
                    (
                        str_of(event, "toolName").unwrap_or("").to_string(),
                        Value::Null,
                    )
                });
                let result = event.get("result").cloned().unwrap_or(Value::Null);
                if name == "ask_user" {
                    self.ask_user = None;
                    *self.pending_answer.lock().unwrap() = None;
                }
                let failed = event.get("isError").and_then(Value::as_bool) == Some(true);
                let item = if failed {
                    self.tool(&id, &name, &args, &result, "failed", result.clone())
                } else {
                    self.tool(&id, &name, &args, &result, "completed", Value::Null)
                };
                self.subagents.remove(&id);
                let mut out = vec![self.timeline(item)];
                if self.flavor.is_omp() && name == "todo" && !failed {
                    let item = result
                        .get("details")
                        .and_then(|d| d.get("phases"))
                        .and_then(todo_phases);
                    out.extend(self.todo(item));
                }
                out
            }
            "compaction_start" | "compaction_end" => {
                let began = kind == "compaction_start";
                self.compacting.store(began, Ordering::SeqCst);
                let status = if began { "loading" } else { "completed" };
                let trigger = if str_of(event, "reason") == Some("manual") {
                    "manual"
                } else {
                    "auto"
                };
                vec![self.timeline(
                    json!({ "type": "compaction", "status": status, "trigger": trigger }),
                )]
            }
            "auto_retry_start" => vec![self.timeline(json!({ "type": "error",
                "message": format!("Provider retry (attempt {}): {}",
                    event.get("attempt").cloned().unwrap_or(Value::Null),
                    str_of(event, "errorMessage").unwrap_or("")) }))],
            "agent_end" => {
                let messages = messages();
                if self.flavor.is_omp() {
                    // OMP can end an extension-notice cycle before the model turn
                    // for the same prompt; only an assistant message ends the turn.
                    if messages
                        .iter()
                        .any(|m| str_of(m, "role") == Some("assistant"))
                        || self.saw_assistant
                    {
                        return self.complete(&messages);
                    }
                    return Vec::new();
                }
                // Pi >= 0.85 announces retries and settles with agent_settled.
                if event.get("willRetry").is_none() {
                    return self.complete(&messages);
                }
                self.pending_settled = Some(messages);
                Vec::new()
            }
            "agent_settled" => {
                let messages = self.pending_settled.take().unwrap_or_default();
                self.complete(&messages)
            }
            _ => Vec::new(),
        }
    }
}

// ---------------------------------------------------------------- provider

const FROGG_EXTENSION: &str = r#"function decodePayload(encoded) {
	  return JSON.parse(Buffer.from(encoded, "base64url").toString("utf8"));
	}

	function readTextContent(content) {
	  if (typeof content === "string") {
	    return content;
	  }
	  if (!Array.isArray(content)) {
	    return "";
	  }
	  return content
	    .filter((part) => part && part.type === "text" && typeof part.text === "string")
	    .map((part) => part.text)
	    .join("\n\n");
	}

	function getCapturedUserEntries(ctx) {
	  return ctx.sessionManager
	    .getEntries()
	    .filter((entry) => entry.type === "message" && entry.message?.role === "user")
	    .map(toCapturedUserEntry);
	}

	function toCapturedUserEntry(entry) {
	  return {
	      id: entry.id,
	      parentId: entry.parentId ?? null,
	      text: readTextContent(entry.message.content),
	    };
	}

	function emitEntryCapture(ctx, reason, requestId) {
	  ctx.ui.notify(
	    "FROGG_ENTRY_CAPTURE " +
	      JSON.stringify({ reason, requestId, entries: getCapturedUserEntries(ctx) }),
	    "info",
	  );
	}

	function emitCommandResult(ctx, requestId, result) {
	  ctx.ui.notify(
	    "FROGG_COMMAND_RESULT " + JSON.stringify({ requestId, ...result }),
	    result.ok ? "info" : "error",
	  );
	}

	export default function froggIntegration(pi) {
	  const submittedUserMessages = [];

	  function emitSubmittedUserEntries(ctx) {
	    const entries = ctx.sessionManager.getEntries();
	    for (let index = 0; index < submittedUserMessages.length; index += 1) {
	      const message = submittedUserMessages[index];
	      // Pi assigns the entry ID after message_end, then persists this same message object.
	      // Reference equality preserves the exact association even when another extension edits it.
	      const entry = entries.find(
	        (candidate) => candidate.type === "message" && candidate.message === message,
	      );
	      if (!entry) {
	        continue;
	      }
	      submittedUserMessages.splice(index, 1);
	      index -= 1;
	      ctx.ui.notify(
	        "FROGG_SUBMITTED_USER_ENTRY " +
	          JSON.stringify({ entry: toCapturedUserEntry(entry) }),
	        "info",
	      );
	    }
	  }

	  __FROGG_SYSTEM_PROMPT__

	  pi.on("session_start", async (_event, ctx) => {
	    emitEntryCapture(ctx, "session_start");
	  });

	  pi.on("message_end", async (event) => {
	    if (event.message?.role === "user") {
	      submittedUserMessages.push(event.message);
	    }
	  });

	  pi.on("message_start", async (event, ctx) => {
	    if (event.message?.role === "assistant") {
	      emitSubmittedUserEntries(ctx);
	    }
	  });

	  pi.on("turn_end", async (_event, ctx) => {
	    emitSubmittedUserEntries(ctx);
	    emitEntryCapture(ctx, "turn_end");
	  });

	  pi.registerCommand("frogg_capture_entries", {
	    description: "Internal entry capture bridge",
	    handler: async (args, ctx) => {
	      const payload = decodePayload(args.trim());
	      emitEntryCapture(ctx, "command", payload.requestId);
	    },
	  });

	  pi.registerCommand("frogg_tree", {
	    description: "Internal tree navigation bridge",
	    handler: async (args, ctx) => {
	      const payload = decodePayload(args.trim());
	      try {
	        const result = await ctx.navigateTree(payload.targetId, { summarize: false });
	        emitEntryCapture(ctx, "tree_navigation");
	        emitCommandResult(ctx, payload.requestId, { ok: true, result });
	      } catch (error) {
	        const message = error instanceof Error ? error.message : String(error);
	        emitCommandResult(ctx, payload.requestId, { ok: false, error: message });
	        throw error;
	      }
	    },
	  });
	}
"#;

/// A session's events and what they mean, held by whoever reads them.
struct Reader {
    events: mpsc::UnboundedReceiver<Value>,
    mapper: TurnMapper,
}

struct Session {
    process: Arc<PiProcess>,
    /// Read by the turn that runs, else by [`BetweenTurns`].
    reader: Arc<tokio::sync::Mutex<Reader>>,
    /// The turns that run or wait for `reader`.
    turns: watch::Sender<usize>,
    /// [`BetweenTurns`] reads for this session.
    watched: AtomicBool,
    session_id: Mutex<String>,
    session_file: Mutex<Option<String>>,
    model: Mutex<Option<String>>,
    /// The `model` object of `get_state` / `set_model` (its `input` says
    /// whether images can be sent).
    model_info: Mutex<Value>,
    thinking: Mutex<Option<String>>,
    last_usage: Mutex<Option<Value>>,
    pending_answer: PendingAnswer,
    /// [`TurnMapper::compacting`].
    compacting: Arc<AtomicBool>,
    /// True while a prompt's turn runs (what [`Provider::steer`] may join).
    turn_active: AtomicBool,
    /// The MCP config and Frogg extension written for this process.
    temp_dir: Option<PathBuf>,
    /// The mode the process was started in ([`approval_mode`]).
    mode: Option<&'static str>,
    /// The branch leaf after a rewind, until the next prompt appends to it
    /// (`currentLeafOverrideId`; Some(None) is the empty conversation).
    leaf: Mutex<Option<Option<String>>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(dir) = &self.temp_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Counts one reader that is not [`BetweenTurns`] in [`Session::turns`].
struct TurnGuard<'a>(&'a Session);

impl<'a> TurnGuard<'a> {
    fn new(session: &'a Session) -> Self {
        session.turns.send_modify(|n| *n += 1);
        Self(session)
    }
}

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        self.0.turns.send_modify(|n| *n -= 1);
    }
}

type Sink = Arc<Mutex<Option<mpsc::UnboundedSender<Background>>>>;

type Sessions = Arc<Mutex<HashMap<String, Arc<Session>>>>;

pub struct PiProvider {
    flavor: PiFlavor,
    sessions: Sessions,
    handles: Arc<Mutex<HashMap<String, Value>>>,
    /// Where what happens between turns goes ([`Provider::watch_background`]).
    background: Sink,
}

fn normalize_thinking(value: Option<&str>) -> Option<&str> {
    value.filter(|v| THINKING_LEVELS.contains(v))
}

/// What a new process is launched with besides the agent's settings.
#[derive(Default)]
struct Launch {
    session_file: Option<String>,
    mcp_config: Option<String>,
    extension: Option<String>,
    system_prompt: Option<String>,
    /// `--approval-mode`.
    approval: Option<&'static str>,
}

/// `resolveOmpLaunchMode`: the mode Oh My Pi runs in and its `--approval-mode`. It is fixed for
/// the life of the process. None for Pi, which has no modes.
fn approval_mode(
    flavor: &PiFlavor,
    mode: Option<&str>,
) -> Result<Option<(&'static str, &'static str)>, String> {
    if !flavor.is_omp() {
        return Ok(None);
    }
    match mode.unwrap_or("full") {
        "full" => Ok(Some(("full", "yolo"))),
        "write" => Ok(Some(("write", "write"))),
        "ask" => Ok(Some(("ask", "always-ask"))),
        other => Err(format!("Unsupported {} mode '{other}'", flavor.label)),
    }
}

/// `OMP_MODES`.
fn omp_modes() -> Value {
    json!([
        { "id": "full", "label": "Full Access", "icon": "ShieldOff", "colorTier": "dangerous",
          "description": "Launches OMP with yolo approval mode so tools run without prompts." },
        { "id": "write", "label": "Write Approval", "icon": "ShieldAlert", "colorTier": "moderate",
          "description": "Launches OMP with write approval mode — reads are free, writes require approval." },
        { "id": "ask", "label": "Always Ask", "icon": "ShieldCheck", "colorTier": "safe",
          "description": "Launches OMP with always-ask approval mode for write and exec tools." },
    ])
}

fn launch_argv(flavor: &PiFlavor, input: &TurnInput, launch: &Launch) -> Vec<String> {
    let mut argv = flavor.probe_argv();
    if let Some(approval) = launch.approval {
        argv.extend(["--approval-mode".into(), approval.into()]);
        argv.extend(flavor.role_args.iter().cloned());
    }
    if let Some(model) = &input.model {
        argv.extend(["--model".into(), model.clone()]);
    }
    if let Some(thinking) =
        normalize_thinking(input.thinking_option_id.as_deref()).or(flavor.default_thinking)
    {
        argv.extend(["--thinking".into(), thinking.into()]);
    }
    if input.config.get("internal").and_then(Value::as_bool) == Some(true) {
        argv.push("--no-session".into());
    } else if let Some(file) = &launch.session_file {
        argv.extend(["--session".into(), file.clone()]);
    }
    if let Some(path) = &launch.mcp_config {
        argv.extend(["--mcp-config".into(), path.clone()]);
    }
    if let Some(path) = &launch.extension {
        argv.extend(["--extension".into(), path.clone()]);
    }
    if let Some(prompt) = &launch.system_prompt {
        argv.extend(["--append-system-prompt".into(), prompt.clone()]);
    }
    argv
}

/// The Frogg Pi extension (`createPiFroggExtensionFile`).
fn extension_source(system_prompt: Option<&str>) -> String {
    let hook = match system_prompt {
        Some(prompt) => format!(
            "pi.on(\"before_agent_start\", async (event) => ({{\n\t    systemPrompt: event.systemPrompt + \"\\n\\n\" + {},\n\t  }}));",
            json!(prompt)
        ),
        None => String::new(),
    };
    FROGG_EXTENSION.replace("__FROGG_SYSTEM_PROMPT__", &hook)
}

/// Pi's agent dir (`resolvePiAgentDir`).
fn pi_agent_dir(env: &[(String, String)]) -> PathBuf {
    let home = PathBuf::from(super::user_home());
    let configured = env
        .iter()
        .rev()
        .find(|(k, _)| k == "PI_CODING_AGENT_DIR")
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| {
            std::env::var("PI_CODING_AGENT_DIR")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        });
    match configured.as_deref() {
        None => home.join(".pi").join("agent"),
        Some("~") => home,
        Some(dir) => match dir.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(dir),
        },
    }
}

/// A `McpServerConfig` in Pi's `mcp.json` shape (`toPiMcpConfig`).
fn pi_mcp_server(config: &Value) -> Value {
    if str_of(config, "type") == Some("stdio") {
        let mut out = json!({ "command": config.get("command") });
        for key in ["args", "env"] {
            if let Some(v) = config.get(key).filter(|v| !v.is_null()) {
                out[key] = v.clone();
            }
        }
        return out;
    }
    let mut out = json!({ "url": config.get("url"), "auth": false, "oauth": false });
    if let Some(v) = config.get("headers").filter(|v| !v.is_null()) {
        out["headers"] = v.clone();
    }
    out
}

/// The global Pi `mcp.json` with the agent's servers merged in
/// (`createPiMcpConfigFile`).
pub fn pi_mcp_config(
    servers: &Map<String, Value>,
    env: &[(String, String)],
) -> Result<Value, String> {
    let path = pi_agent_dir(env).join("mcp.json");
    let mut global = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let value: Value = serde_json::from_str(&text)
                .map_err(|_| format!("Failed to parse Pi MCP config: {}", path.display()))?;
            if !value.is_object() {
                return Err(format!(
                    "Pi MCP config must contain a JSON object: {}",
                    path.display()
                ));
            }
            value
        }
        Err(_) => json!({}),
    };
    let mut merged = global
        .get("mcpServers")
        .or_else(|| global.get("mcp-servers"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (name, config) in servers {
        merged.insert(name.clone(), pi_mcp_server(config));
    }
    let object = global.as_object_mut().expect("object");
    object.remove("mcp-servers");
    object.insert("mcpServers".into(), Value::Object(merged));
    Ok(global)
}

/// Runs one request on a short-lived bare process (command lists, models,
/// the MCP adapter probe).
async fn probe(
    flavor: &PiFlavor,
    cwd: &str,
    command: Value,
    timeout: Duration,
) -> Result<Value, String> {
    let (process, _events) =
        PiProcess::spawn(&flavor.probe_argv(), cwd, &flavor.env, flavor.timeouts)
            .map_err(|e| format!("Could not start {}: {e}", flavor.command[0]))?;
    let result = process.request(command, Some(timeout)).await;
    process.kill().await;
    result
}

/// Whether Pi has its MCP adapter extension (`detectMcpAdapter`); Pi only
/// reads `--mcp-config` through it.
async fn has_mcp_adapter(flavor: &PiFlavor, cwd: &str) -> bool {
    match probe(
        flavor,
        cwd,
        json!({ "type": "get_commands" }),
        flavor.timeouts.rpc,
    )
    .await
    {
        Ok(data) => data
            .get("commands")
            .and_then(Value::as_array)
            .is_some_and(|c| c.iter().any(is_mcp_adapter)),
        Err(_) => false,
    }
}

/// The MCP config and Frogg extension of a new Pi process, in a temp dir the
/// session removes. OMP takes the system prompt as a flag instead.
async fn prepare_launch(
    flavor: &PiFlavor,
    input: &TurnInput,
) -> Result<(Launch, Option<PathBuf>), String> {
    let mut launch = Launch {
        session_file: input
            .persistence
            .as_ref()
            .and_then(|p| non_empty(p, "nativeHandle"))
            .map(str::to_owned),
        ..Launch::default()
    };
    let prompt = Some(super::agent_system_prompt(&input.config));
    if flavor.is_omp() {
        launch.system_prompt = prompt;
        return Ok((launch, None));
    }
    let servers = input
        .mcp_servers
        .as_ref()
        .and_then(Value::as_object)
        .filter(|s| !s.is_empty());
    let mcp = match servers {
        Some(servers) if has_mcp_adapter(flavor, &input.cwd).await => {
            Some(pi_mcp_config(servers, &flavor.env)?)
        }
        _ => None,
    };
    let dir = std::env::temp_dir().join(format!("frogg-pi-{}", uuid::Uuid::new_v4()));
    let mut write = || -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        let extension = dir.join("frogg-integration.mjs");
        std::fs::write(&extension, extension_source(prompt.as_deref()))?;
        launch.extension = Some(extension.to_string_lossy().into_owned());
        if let Some(mcp) = &mcp {
            let path = dir.join("mcp.json");
            let mut file = std::fs::OpenOptions::new();
            file.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
            let mut file = file.open(&path)?;
            std::io::Write::write_all(
                &mut file,
                format!(
                    "{}\n",
                    serde_json::to_string_pretty(mcp).unwrap_or_default()
                )
                .as_bytes(),
            )?;
            launch.mcp_config = Some(path.to_string_lossy().into_owned());
        }
        Ok(())
    };
    if let Err(error) = write() {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("Could not prepare {}: {error}", flavor.label));
    }
    Ok((launch, Some(dir)))
}

impl PiProvider {
    /// A configured Pi or OMP: its id, label, command and environment.
    pub fn from_spec(spec: &super::provider::ProviderSpec) -> Self {
        let mut flavor = if spec.extends == "omp" {
            PiFlavor::omp()
        } else {
            PiFlavor::pi()
        };
        if spec.id != flavor.id {
            // Leaked once per change of the provider's config; the strings live for the daemon.
            flavor.id = Box::leak(spec.id.clone().into_boxed_str());
            if let Some(label) = &spec.label {
                flavor.label = Box::leak(label.clone().into_boxed_str());
            }
        }
        if let Some(command) = spec.command.as_ref().filter(|c| !c.is_empty()) {
            flavor.command = command.clone();
        }
        flavor.env = spec
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        flavor.apply_params(&spec.params);
        Self::new(flavor)
    }

    pub fn new(flavor: PiFlavor) -> Self {
        Self {
            flavor,
            sessions: Arc::default(),
            handles: Arc::default(),
            background: Arc::default(),
        }
    }
}

fn handle_for(flavor: &PiFlavor, session: &Session, input: &TurnInput) -> Value {
    let mut metadata = json!({ "cwd": input.cwd });
    if let Some(model) = &input.model {
        metadata["model"] = json!(model);
    }
    if let Some(thinking) = &input.thinking_option_id {
        metadata["thinkingOptionId"] = json!(thinking);
    }
    if let Some(mode) = session.mode {
        metadata["modeId"] = json!(mode);
    }
    json!({
        "provider": flavor.id,
        "sessionId": *session.session_id.lock().unwrap(),
        "nativeHandle": *session.session_file.lock().unwrap(),
        "metadata": metadata,
    })
}

async fn refresh_state(session: &Session) -> Result<Value, String> {
    let state = session
        .process
        .request(
            json!({ "type": "get_state" }),
            Some(session.process.timeouts.rpc),
        )
        .await?;
    if let Some(id) = non_empty(&state, "sessionId") {
        *session.session_id.lock().unwrap() = id.to_string();
    }
    if let Some(file) = non_empty(&state, "sessionFile") {
        *session.session_file.lock().unwrap() = Some(file.to_string());
    }
    if let Some(model) = state.get("model").filter(|m| m.is_object()) {
        *session.model_info.lock().unwrap() = model.clone();
    }
    Ok(state)
}

/// The agent's live session, or a new process resuming its stored session file.
async fn open_session(
    flavor: &PiFlavor,
    sessions: &Sessions,
    input: &TurnInput,
) -> Result<Arc<Session>, String> {
    let existing = sessions.lock().unwrap().get(&input.agent_id).cloned();
    let approval = approval_mode(flavor, input.mode_id.as_deref())?;
    let mode = approval.map(|(mode, _)| mode);
    let existing = existing.filter(|s| s.process.is_alive());
    let mut resumed = None;
    if let Some(session) = existing {
        if session.mode == mode {
            return Ok(session);
        }
        // Another mode takes another process, which goes on with the same conversation.
        if session.turn_active.load(Ordering::SeqCst) {
            return Err(format!(
                "{} is still working in the previous permission mode. Send this again once it is done.",
                flavor.label
            ));
        }
        resumed = session.session_file.lock().unwrap().clone();
        sessions.lock().unwrap().remove(&input.agent_id);
        session.process.kill().await;
    }
    let flavor = &flavor.for_account(&input.provider_account_id)?;
    let (mut launch, temp_dir) = prepare_launch(flavor, input).await?;
    launch.approval = approval.map(|(_, flag)| flag);
    launch.session_file = resumed.or(launch.session_file);
    let argv = launch_argv(flavor, input, &launch);
    let mut env = flavor.env.clone();
    env.extend(input.agent_env());
    let spawned = PiProcess::spawn(&argv, &input.cwd, &env, flavor.timeouts);
    let (process, events) = match spawned {
        Ok(p) => p,
        Err(e) => {
            if let Some(dir) = temp_dir {
                let _ = std::fs::remove_dir_all(dir);
            }
            return Err(format!("Could not start {}: {e}", flavor.command[0]));
        }
    };
    let pending_answer = PendingAnswer::default();
    let mut mapper = TurnMapper::new(flavor.clone(), &input.session_id);
    mapper.pending_answer = pending_answer.clone();
    let compacting = mapper.compacting.clone();
    let session = Arc::new(Session {
        process,
        reader: Arc::new(tokio::sync::Mutex::new(Reader { events, mapper })),
        turns: watch::channel(0).0,
        watched: AtomicBool::new(false),
        session_id: Mutex::new(input.session_id.clone()),
        session_file: Mutex::new(launch.session_file),
        model: Mutex::new(input.model.clone()),
        model_info: Mutex::new(Value::Null),
        thinking: Mutex::new(input.thinking_option_id.clone()),
        last_usage: Mutex::new(None),
        pending_answer,
        compacting,
        turn_active: AtomicBool::new(false),
        temp_dir,
        mode,
        leaf: Mutex::new(None),
    });
    if let Err(error) = refresh_state(&session).await {
        session.process.kill().await;
        return Err(format!("{} did not start: {error}", flavor.label));
    }
    if flavor.is_omp() {
        let calls = session.process.host_calls.lock().unwrap().take();
        if let Some(calls) = calls {
            let servers = input.mcp_servers.as_ref();
            if let Err(error) = omp_tools::register(&session.process, servers, calls).await {
                tracing::warn!(agent = %input.agent_id, %error, "Oh My Pi runs without the Frogg tools");
            }
        }
        // Subagent transcripts and progress (`setSubagentSubscription`):
        // `events` where supported, else `progress` for the task cards.
        for level in ["events", "progress"] {
            let subscribed = session
                .process
                .request(
                    json!({ "type": "set_subagent_subscription", "level": level }),
                    Some(session.process.timeouts.rpc),
                )
                .await;
            if subscribed.is_ok() {
                break;
            }
        }
    }
    let replaced = sessions
        .lock()
        .unwrap()
        .insert(input.agent_id.clone(), session.clone());
    if let Some(old) = replaced {
        old.process.kill().await;
    }
    Ok(session)
}

/// Applies model and thinking changes made since the last turn.
async fn apply_settings(session: &Session, input: &TurnInput) -> Result<(), String> {
    let model_changed = input.model.is_some() && *session.model.lock().unwrap() != input.model;
    if model_changed {
        let model = input.model.clone().unwrap_or_default();
        let (provider, model_id) = model.split_once('/').unwrap_or(("", &model));
        let info = session
            .process
            .request(
                json!({ "type": "set_model", "provider": provider, "modelId": model_id }),
                Some(session.process.timeouts.rpc),
            )
            .await?;
        if info.is_object() {
            *session.model_info.lock().unwrap() = info;
        }
        *session.model.lock().unwrap() = input.model.clone();
    }
    let thinking = normalize_thinking(input.thinking_option_id.as_deref()).map(str::to_owned);
    if thinking.is_some() && *session.thinking.lock().unwrap() != thinking {
        session
            .process
            .request(
                json!({ "type": "set_thinking_level", "level": thinking }),
                Some(session.process.timeouts.rpc),
            )
            .await?;
        *session.thinking.lock().unwrap() = thinking;
    }
    Ok(())
}

/// The `prompt` command (`convertPromptInput`): images go along when the model
/// takes image input, otherwise as a pointer to the saved file.
fn prompt_frame(kind: &str, text: &str, images: &[ImageInput], model_info: &Value) -> Value {
    let vision = model_info
        .get("input")
        .and_then(Value::as_array)
        .is_some_and(|i| i.iter().any(|v| v == "image"));
    let mut parts = vec![text.to_string()];
    let mut attached = Vec::new();
    for image in images {
        if vision {
            attached
                .push(json!({ "type": "image", "data": image.data, "mimeType": image.mime_type }));
            continue;
        }
        parts.push(match &image.path {
            Some(path) => format!("[Image available at: {path}]"),
            None => "[Image attachment omitted: failed to write local file (no saved copy)]".into(),
        });
    }
    let mut frame = json!({ "type": kind, "message": parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n") });
    if !attached.is_empty() {
        frame["images"] = json!(attached);
    }
    frame
}

fn spawn_permission(
    process: Arc<PiProcess>,
    request: Value,
    reply: oneshot::Receiver<Value>,
    pending: PendingAnswer,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // A dropped reply (turn canceled) cancels the dialog.
        let fields = match reply.await {
            Ok(response) if request["metadata"]["combinedAskUser"] == json!(COMBINED_ASK_USER) => {
                let (fields, owed) = combined_response(&request, &response);
                *pending.lock().unwrap() = owed;
                fields
            }
            Ok(response) => ui_response(&request, &response),
            Err(_) => json!({ "cancelled": true }),
        };
        send_ui_response(&process, &request["id"], &fields).await;
    })
}

/// Puts an extension's question to the user; the task passes the answer on.
async fn ask(
    session: &Session,
    out: &mpsc::Sender<ProviderEvent>,
    request: Value,
) -> (bool, tokio::task::JoinHandle<()>) {
    let (reply, answer) = oneshot::channel();
    let answered = spawn_permission(
        session.process.clone(),
        request.clone(),
        answer,
        session.pending_answer.clone(),
    );
    let sent = out.send(ProviderEvent::Permission { request, reply }).await;
    (sent.is_ok(), answered)
}

/// Passes on one event of a [`TurnMapper`]; false when nobody listens any more.
async fn deliver(session: &Session, out: &mpsc::Sender<ProviderEvent>, event: Value) -> bool {
    match event["type"].as_str() {
        Some("permission_requested") => ask(session, out, event["request"].clone()).await.0,
        Some("ui_reply") => {
            send_ui_response(&session.process, &event["id"], &event["fields"]).await;
            true
        }
        _ => out.send(ProviderEvent::Stream(event)).await.is_ok(),
    }
}

async fn send_ui_response(process: &PiProcess, id: &Value, fields: &Value) {
    let mut frame = json!({ "type": "extension_ui_response", "id": id });
    if let (Some(frame), Some(fields)) = (frame.as_object_mut(), fields.as_object()) {
        frame.extend(fields.clone());
    }
    let _ = process.send(&frame).await;
}

/// `get_session_stats`, or the context usage of `get_state` on binaries
/// without it (COMPAT(piGetStateFallback)).
async fn read_usage(process: &PiProcess) -> Option<Value> {
    let stats = process
        .request(json!({ "type": "get_session_stats" }), Some(USAGE_TIMEOUT))
        .await
        .unwrap_or(Value::Null);
    let empty = ["tokens", "cost", "contextUsage"]
        .iter()
        .all(|k| stats.get(k).map_or(true, Value::is_null));
    if !empty {
        return to_usage(&stats);
    }
    let state = process
        .request(json!({ "type": "get_state" }), Some(USAGE_TIMEOUT))
        .await
        .ok()?;
    let context = state.get("contextUsage").filter(|c| c.is_object())?;
    to_usage(&json!({ "contextUsage": context }))
}

/// A `usage_updated` event when usage changed since the last one.
async fn usage_event(flavor: &PiFlavor, session: &Session) -> Option<Value> {
    let usage = read_usage(&session.process).await?;
    let mut last = session.last_usage.lock().unwrap();
    if last.as_ref() == Some(&usage) {
        return None;
    }
    *last = Some(usage.clone());
    Some(json!({ "type": "usage_updated", "provider": flavor.id, "usage": usage }))
}

fn assistant_text(flavor: &PiFlavor, text: String) -> Value {
    json!({ "type": "timeline", "provider": flavor.id,
        "item": { "type": "assistant_message", "text": text } })
}

fn compact_frame(args: Option<String>) -> Value {
    let mut command = json!({ "type": "compact" });
    if let Some(args) = args {
        command["customInstructions"] = json!(args);
    }
    command
}

/// Slash commands the provider runs itself (`tryHandleOutOfBand`); None when
/// the prompt goes to the agent.
async fn run_command(
    flavor: &PiFlavor,
    session: &Session,
    (events, mapper): (&mut mpsc::UnboundedReceiver<Value>, &mut TurnMapper),
    sink: &mpsc::Sender<ProviderEvent>,
    name: &str,
    args: Option<String>,
) -> Option<Vec<Value>> {
    let process = &session.process;
    let mut out = Vec::new();
    match name.to_lowercase().as_str() {
        "compact" => {
            let request = process.request(compact_frame(args), None);
            tokio::pin!(request);
            let (mut started, mut completed) = (false, false);
            let compaction = |status: &str| {
                json!({ "type": "timeline", "provider": flavor.id,
                    "item": { "type": "compaction", "status": status, "trigger": "manual" } })
            };
            let result = loop {
                tokio::select! {
                    // Events first: they precede the reply on the wire.
                    biased;
                    Some(event) = events.recv() => match str_of(&event, "type") {
                        Some("compaction_start") => {
                            started = true;
                            out.push(compaction("loading"));
                        }
                        Some("compaction_end") => {
                            completed = true;
                            out.push(compaction("completed"));
                        }
                        // An extension may ask before it lets the compaction go on.
                        _ => {
                            for event in mapper.idle_event(&event) {
                                deliver(session, sink, event).await;
                            }
                        }
                    },
                    result = &mut request => break result,
                }
            };
            // Events sent just before the reply.
            while let Ok(event) = events.try_recv() {
                if str_of(&event, "type") == Some("compaction_end") {
                    if !completed {
                        completed = true;
                        out.push(compaction("completed"));
                    }
                    continue;
                }
                for event in mapper.idle_event(&event) {
                    deliver(session, sink, event).await;
                }
            }
            if let Err(error) = result {
                if started && !completed {
                    out.push(compaction("completed"));
                }
                out.push(assistant_text(
                    flavor,
                    format!("[Error] Failed to compact context: {error}"),
                ));
            }
        }
        _ => return side_command(flavor, session, name, args).await,
    }
    Some(out)
}

/// The ones among them that Pi answers whether or not a turn reads its events.
async fn side_command(
    flavor: &PiFlavor,
    session: &Session,
    name: &str,
    args: Option<String>,
) -> Option<Vec<Value>> {
    let process = &session.process;
    let mut out = Vec::new();
    match name.to_lowercase().as_str() {
        "autocompact" => {
            let mode = args.as_deref().unwrap_or("toggle").trim().to_lowercase();
            let enabled = match mode.as_str() {
                "on" | "true" | "enable" | "enabled" => Some(true),
                "off" | "false" | "disable" | "disabled" => Some(false),
                "toggle" => None,
                _ => {
                    out.push(assistant_text(
                        flavor,
                        "[Error] Usage: /autocompact [on|off|toggle]".into(),
                    ));
                    return Some(out);
                }
            };
            let enabled = match enabled {
                Some(e) => e,
                None => match refresh_state(session)
                    .await
                    .ok()
                    .and_then(|s| s.get("autoCompactionEnabled").and_then(Value::as_bool))
                {
                    Some(current) => !current,
                    None => {
                        out.push(assistant_text(flavor, "[Error] Auto-compaction state is unavailable. Use /autocompact on or /autocompact off.".into()));
                        return Some(out);
                    }
                },
            };
            let set = process
                .request(
                    json!({ "type": "set_auto_compaction", "enabled": enabled }),
                    Some(process.timeouts.rpc),
                )
                .await;
            out.push(assistant_text(
                flavor,
                match set {
                    Ok(_) => format!(
                        "Auto-compaction {}.",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    Err(error) => format!("[Error] Failed to set auto-compaction: {error}"),
                },
            ));
        }
        "steer" | "follow-up" if flavor.is_omp() => {
            let message = args.filter(|a| !a.trim().is_empty())?;
            let kind = if name.eq_ignore_ascii_case("steer") {
                "steer"
            } else {
                "follow_up"
            };
            let _ = process
                .send(&json!({ "type": kind, "message": message.trim() }))
                .await;
        }
        "handoff" if flavor.is_omp() => {
            let mut command = json!({ "type": "handoff" });
            if let Some(args) = &args {
                command["customInstructions"] = json!(args);
            }
            if let Err(error) = process.request(command, None).await {
                out.push(assistant_text(
                    flavor,
                    format!("[Error] Failed to hand off turn: {error}"),
                ));
            }
        }
        _ => return None,
    }
    Some(out)
}

/// `/compact` while a turn runs: the turn shows the compaction, this only a refusal.
async fn compact_beside(flavor: &PiFlavor, session: &Session, args: Option<String>) -> Vec<Value> {
    let Err(error) = session.process.request(compact_frame(args), None).await else {
        return Vec::new();
    };
    // The turn may still have to read what came just before the refusal.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut out = Vec::new();
    if session.compacting.swap(false, Ordering::SeqCst) {
        out.push(json!({ "type": "timeline", "provider": flavor.id,
            "item": { "type": "compaction", "status": "completed", "trigger": "manual" } }));
    }
    out.push(assistant_text(
        flavor,
        format!("[Error] Failed to compact context: {error}"),
    ));
    out
}

/// The outcome of the `prompt` command: its data, and for a slash command
/// without `agentInvoked`, whether the agent is idle afterwards.
type Ack = Result<(Value, Option<bool>), String>;

async fn run(
    flavor: PiFlavor,
    sessions: Sessions,
    handles: Arc<Mutex<HashMap<String, Value>>>,
    background: Sink,
    input: TurnInput,
    out: mpsc::Sender<ProviderEvent>,
    mut cancel: watch::Receiver<bool>,
) {
    let fail =
        |error: String| json!({ "type": "turn_failed", "provider": flavor.id, "error": error });
    let session = match open_session(&flavor, &sessions, &input).await {
        Ok(s) => s,
        Err(e) => {
            let _ = out.send(ProviderEvent::Stream(fail(e))).await;
            return;
        }
    };
    let _reading = TurnGuard::new(&session);
    let sink = background.lock().unwrap().clone();
    if let Some(sink) = sink.filter(|_| !input.is_internal()) {
        if !session.watched.swap(true, Ordering::SeqCst) {
            let idle = BetweenTurns {
                flavor: flavor.clone(),
                sink,
                session: Arc::downgrade(&session),
                agent_id: input.agent_id.clone(),
            };
            tokio::spawn(idle.run(session.reader.clone(), session.turns.subscribe()));
        }
    }
    handles.lock().unwrap().insert(
        input.agent_id.clone(),
        handle_for(&flavor, &session, &input),
    );
    if let Err(error) = apply_settings(&session, &input).await {
        let _ = out.send(ProviderEvent::Stream(fail(error))).await;
        return;
    }
    let slash = if input.images.is_empty() {
        parse_slash(&input.prompt)
    } else {
        None
    };
    // Pi may be at work by itself; a cancel must not wait for that.
    let mut reader = tokio::select! {
        biased;
        _ = async { let _ = cancel.wait_for(|c| *c).await.map(|_| ()); } => {
            let canceled = json!({ "type": "turn_canceled", "provider": flavor.id, "reason": "interrupted" });
            let _ = out.send(ProviderEvent::Stream(canceled)).await;
            return;
        }
        reader = session.reader.lock() => reader,
    };
    let Reader { events, mapper } = &mut *reader;
    let session_id = session.session_id.lock().unwrap().clone();
    mapper.next_turn(&session_id);
    // What came since the last turn ended.
    while let Ok(event) = events.try_recv() {
        for event in mapper.idle_event(&event) {
            deliver(&session, &out, event).await;
        }
    }
    if let Some((name, args)) = &slash {
        if let Some(events) = run_command(
            &flavor,
            &session,
            (&mut *events, &mut *mapper),
            &out,
            name,
            args.clone(),
        )
        .await
        {
            for event in events {
                let _ = out.send(ProviderEvent::Stream(event)).await;
            }
            let done = json!({ "type": "turn_completed", "provider": flavor.id });
            let _ = out.send(ProviderEvent::Stream(done)).await;
            return;
        }
    }
    let (ack_tx, ack_rx) = oneshot::channel::<Ack>();
    {
        let process = session.process.clone();
        let frame = prompt_frame(
            "prompt",
            &input.prompt,
            &input.images,
            &session.model_info.lock().unwrap(),
        );
        let probe_idle = slash.is_some();
        tokio::spawn(async move {
            let ack = match process.request(frame, None).await {
                Ok(data) if data.get("agentInvoked").is_none() && probe_idle => {
                    // A slash command may finish without a turn and without saying
                    // so (`completePromptIfHandledWithoutTurn`).
                    let state = process
                        .request(json!({ "type": "get_state" }), Some(process.timeouts.rpc))
                        .await;
                    let idle = state
                        .ok()
                        .map(|s| s.get("isStreaming").and_then(Value::as_bool) != Some(true));
                    Ok((data, idle))
                }
                Ok(data) => Ok((data, None)),
                Err(error) => Err(error),
            };
            let _ = ack_tx.send(ack);
        });
    }
    drive(
        &flavor,
        &session,
        events,
        mapper,
        &out,
        &mut cancel,
        Some(ack_rx),
    )
    .await;
    drop(reader);
    if session.process.is_alive() && refresh_state(&session).await.is_ok() {
        handles.lock().unwrap().insert(
            input.agent_id.clone(),
            handle_for(&flavor, &session, &input),
        );
    }
}

/// Runs a turn to its end; `ack` is the reply to the prompt that began it, if one did.
async fn drive(
    flavor: &PiFlavor,
    session: &Session,
    events: &mut mpsc::UnboundedReceiver<Value>,
    mapper: &mut TurnMapper,
    out: &mpsc::Sender<ProviderEvent>,
    cancel: &mut watch::Receiver<bool>,
    mut ack: Option<oneshot::Receiver<Ack>>,
) {
    /// Clears `turn_active` however the turn loop ends.
    struct Active<'a>(&'a AtomicBool);
    impl Drop for Active<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }
    session.turn_active.store(true, Ordering::SeqCst);
    let _active = Active(&session.turn_active);
    *session.leaf.lock().unwrap() = None;
    let mut abort_deadline: Option<tokio::time::Instant> = None;
    let mut poll = tokio::time::interval_at(tokio::time::Instant::now() + USAGE_POLL, USAGE_POLL);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    while !mapper.done {
        let mut produced = tokio::select! {
            reply = async { ack.as_mut().unwrap().await }, if ack.is_some() => {
                ack = None;
                match reply {
                    Ok(Ok((data, idle))) => {
                        let no_turn = data.get("agentInvoked") == Some(&json!(false))
                            || idle == Some(true);
                        if no_turn && !mapper.started() {
                            // Output the command sent before its reply.
                            let mut produced = Vec::new();
                            while let Ok(event) = events.try_recv() {
                                produced.extend(mapper.on_event(&event));
                            }
                            if !mapper.done && !mapper.started() {
                                produced.extend(mapper.no_turn());
                            }
                            produced
                        } else {
                            Vec::new()
                        }
                    }
                    Ok(Err(_)) if mapper.interrupted => Vec::new(),
                    Ok(Err(error)) => mapper.fail(&error),
                    Err(_) => mapper.fail("The prompt was dropped"),
                }
            }
            event = events.recv() => match event {
                Some(event) => mapper.on_event(&event),
                None => mapper.fail("The provider process exited"),
            },
            _ = poll.tick(), if mapper.started() && abort_deadline.is_none() => {
                usage_event(flavor, session).await.into_iter().collect()
            }
            _ = cancel.changed(), if abort_deadline.is_none() => {
                if *cancel.borrow() {
                    mapper.interrupted = true;
                    // COMPAT(piClearQueueFallback): older binaries lack clear_queue.
                    let _ = session.process.request(json!({ "type": "clear_queue" }), Some(session.process.timeouts.rpc)).await;
                    let _ = session.process.request(json!({ "type": "abort" }), Some(session.process.timeouts.rpc)).await;
                    abort_deadline = Some(tokio::time::Instant::now() + ABORT_SETTLE);
                }
                Vec::new()
            }
            _ = tokio::time::sleep_until(abort_deadline.unwrap_or_else(tokio::time::Instant::now)),
                if abort_deadline.is_some() => {
                mapper.done = true;
                vec![json!({ "type": "turn_canceled", "provider": flavor.id, "reason": "interrupted" })]
            }
        };
        // Final usage of a turn that ran, before it ends (`completeTurn`).
        if mapper.done && mapper.started() && !mapper.interrupted && session.process.is_alive() {
            if let Some(at) = produced.iter().position(super::provider::is_terminal) {
                if let Some(usage) = usage_event(flavor, session).await {
                    produced.insert(at, usage);
                }
            }
        }
        for event in produced {
            if mapper.interrupted && super::provider::is_terminal(&event) {
                for e in mapper.terminalize_subagents() {
                    if out.send(ProviderEvent::Stream(e)).await.is_err() {
                        return;
                    }
                }
            }
            // An interrupted turn always ends canceled, whatever the abort produced.
            let event = if mapper.interrupted && super::provider::is_terminal(&event) {
                json!({ "type": "turn_canceled", "provider": flavor.id, "reason": "interrupted" })
            } else {
                event
            };
            if !deliver(session, out, event).await {
                return;
            }
        }
    }
}

/// Reads a session while no turn does: what Pi or an extension still says reaches the chat, its
/// questions get an answer, and a run that Pi starts by itself is a turn.
struct BetweenTurns {
    flavor: PiFlavor,
    sink: mpsc::UnboundedSender<Background>,
    /// Weak, so a session nobody keeps still goes away.
    session: std::sync::Weak<Session>,
    agent_id: String,
}

impl BetweenTurns {
    async fn run(self, reader: Arc<tokio::sync::Mutex<Reader>>, mut turns: watch::Receiver<usize>) {
        loop {
            if turns.wait_for(|n| *n == 0).await.map(|_| ()).is_err() {
                return;
            }
            let mut reader = reader.lock().await;
            let Reader { events, mapper } = &mut *reader;
            let event = tokio::select! {
                biased;
                wanted = async { turns.wait_for(|n| *n > 0).await.map(|_| ()) } => match wanted {
                    Ok(()) => continue,
                    Err(_) => return,
                },
                event = events.recv() => event,
            };
            let (Some(event), Some(session)) = (event, self.session.upgrade()) else {
                // Its sub-agents went with it.
                let event = json!({ "type": "background_tasks", "closed": true });
                let agent_id = self.agent_id;
                let _ = self.sink.send(Background::Event { agent_id, event });
                return;
            };
            if matches!(str_of(&event, "type"), Some("agent_start" | "turn_start")) {
                let session_id = session.session_id.lock().unwrap().clone();
                mapper.next_turn(&session_id);
                let (out, mut cancel) = self.open();
                for event in mapper.on_event(&event) {
                    deliver(&session, &out, event).await;
                }
                drive(
                    &self.flavor,
                    &session,
                    events,
                    mapper,
                    &out,
                    &mut cancel,
                    None,
                )
                .await;
                mapper.next_turn(&session_id);
                continue;
            }
            for event in mapper.idle_event(&event) {
                match str_of(&event, "type") {
                    // Asking the user is a turn of its own, so the chat shows it is waiting.
                    Some("permission_requested") => {
                        let (out, canceled) = self.open();
                        let (_, answered) = ask(&session, &out, event["request"].clone()).await;
                        let provider = self.flavor.id;
                        tokio::spawn(async move {
                            let _ = answered.await;
                            let end = if *canceled.borrow() {
                                json!({ "type": "turn_canceled", "provider": provider, "reason": "interrupted" })
                            } else {
                                json!({ "type": "turn_completed", "provider": provider })
                            };
                            let _ = out.send(ProviderEvent::Stream(end)).await;
                        });
                    }
                    Some("ui_reply") => {
                        send_ui_response(&session.process, &event["id"], &event["fields"]).await;
                    }
                    _ => {
                        let agent_id = self.agent_id.clone();
                        let _ = self.sink.send(Background::Event { agent_id, event });
                    }
                }
            }
        }
    }

    /// Opens a turn the manager runs like its own.
    fn open(&self) -> (mpsc::Sender<ProviderEvent>, watch::Receiver<bool>) {
        // Roomy: the manager may have to settle its own turn before it reads this one.
        let (out, events) = mpsc::channel(4096);
        let (cancel, canceled) = watch::channel(false);
        let _ = self.sink.send(Background::Turn {
            agent_id: self.agent_id.clone(),
            events,
            cancel,
        });
        (out, canceled)
    }
}

/// The user message entries (`{ id, parentId, text }`) on a session file's
/// branch ending at `leaf`, oldest first (`getCapturedUserEntries`).
fn user_entries(file: &std::path::Path, leaf: Option<Option<&str>>) -> Vec<Value> {
    entry_chain(file, leaf)
        .into_iter()
        .filter(|e| {
            str_of(e, "type") == Some("message")
                && e.get("message").and_then(|m| str_of(m, "role")) == Some("user")
        })
        .map(|e| {
            let text = message_text(e["message"].get("content").unwrap_or(&Value::Null));
            json!({ "id": e["id"], "parentId": e.get("parentId").cloned().unwrap_or(Value::Null),
                "text": text })
        })
        .collect()
}

/// Names each `user_message` item by its session entry (`messageId`), so a
/// rewind can target it. Pairs from the end: compaction drops early messages.
fn attach_user_ids(items: &mut [Value], entries: &[Value]) {
    let ids = entries
        .iter()
        .filter(|e| !str_of(e, "text").unwrap_or("").is_empty())
        .filter_map(|e| non_empty(e, "id"));
    let users = items
        .iter_mut()
        .filter(|i| str_of(i, "type") == Some("user_message"));
    for (item, id) in users.rev().zip(ids.rev()) {
        item["messageId"] = json!(id);
    }
}

async fn read_history(
    flavor: PiFlavor,
    sessions: Sessions,
    persistence: Value,
) -> Result<Vec<Value>, String> {
    let Some(file) = non_empty(&persistence, "nativeHandle").map(str::to_owned) else {
        return Ok(Vec::new());
    };
    // A live process holds the branch a rewind moved to (`getMessages`).
    let live = sessions
        .lock()
        .unwrap()
        .values()
        .find(|s| s.process.is_alive() && s.session_file.lock().unwrap().as_deref() == Some(&file))
        .cloned();
    if let Some(session) = live {
        let leaf = session.leaf.lock().unwrap().clone();
        if let Ok(data) = session
            .process
            .request(
                json!({ "type": "get_messages" }),
                Some(session.process.timeouts.rpc),
            )
            .await
        {
            let messages = data
                .get("messages")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            return Ok(history_with_ids(&flavor, &messages, &file, leaf));
        }
    }
    let cwd = persistence
        .get("metadata")
        .and_then(|m| non_empty(m, "cwd"))
        .unwrap_or("")
        .to_string();
    let flavor = flavor.for_account(&super::provider::handle_account(&persistence))?;
    let mut argv = flavor.probe_argv();
    argv.extend(["--session".into(), file.clone()]);
    let (process, _events) =
        PiProcess::spawn(&argv, &cwd, &flavor.env, flavor.timeouts).map_err(|e| e.to_string())?;
    let messages = process
        .request(
            json!({ "type": "get_messages" }),
            Some(process.timeouts.rpc),
        )
        .await;
    process.kill().await;
    let messages = messages?
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(history_with_ids(&flavor, &messages, &file, None))
}

fn history_with_ids(
    flavor: &PiFlavor,
    messages: &[Value],
    file: &str,
    leaf: Option<Option<String>>,
) -> Vec<Value> {
    let mut items = history_items(messages, flavor.id);
    let entries = user_entries(
        std::path::Path::new(file),
        leaf.as_ref().map(Option::as_deref),
    );
    attach_user_ids(&mut items, &entries);
    if flavor.is_omp() {
        let parent = PathBuf::from(file);
        let mut visited = std::collections::HashSet::from([parent.clone()]);
        items.extend(omp_subagent_history(
            messages,
            &parent,
            flavor.id,
            &mut visited,
        ));
    }
    items
}

async fn rewind_session(
    flavor: &PiFlavor,
    session: &Session,
    message_id: &str,
) -> Result<(), String> {
    if session.turn_active.load(Ordering::SeqCst) {
        return Err(format!(
            "Cannot rewind the {} conversation while a turn is active",
            flavor.label
        ));
    }
    let _ = refresh_state(session).await;
    let file = session
        .session_file
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| format!("{} session has no session file", flavor.label))?;
    let leaf = session.leaf.lock().unwrap().clone();
    let entries = user_entries(
        std::path::Path::new(&file),
        leaf.as_ref().map(Option::as_deref),
    );
    let target = entries
        .iter()
        .find(|e| str_of(e, "id") == Some(message_id))
        .ok_or_else(|| {
            format!(
                "{} rewind target {message_id} was not found in captured tree entries",
                flavor.label
            )
        })?;
    let parent = non_empty(target, "parentId").map(str::to_owned);
    if flavor.is_omp() {
        let data = session
            .process
            .request(
                json!({ "type": "branch", "entryId": message_id }),
                Some(session.process.timeouts.rpc),
            )
            .await?;
        if data.get("cancelled") == Some(&json!(true)) {
            return Err("OMP branch was cancelled".into());
        }
    } else {
        navigate_tree(session, message_id).await?;
    }
    *session.leaf.lock().unwrap() = Some(parent);
    Ok(())
}

/// `runPiTreeExtensionCommand`: `/frogg_tree <payload>`, answered by the
/// extension's `FROGG_COMMAND_RESULT` notify.
async fn navigate_tree(session: &Session, target: &str) -> Result<(), String> {
    use base64::Engine;
    let request_id = uuid::Uuid::new_v4().to_string();
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(json!({ "targetId": target, "requestId": request_id }).to_string());
    let _reading = TurnGuard::new(session);
    let mut reader = session.reader.lock().await;
    let events = &mut reader.events;
    while events.try_recv().is_ok() {}
    let frame = json!({ "type": "prompt", "message": format!("/frogg_tree {payload}") });
    session
        .process
        .request(frame, Some(session.process.timeouts.rpc))
        .await?;
    let wait = async {
        while let Some(event) = events.recv().await {
            if str_of(&event, "type") == Some("process_exit") {
                return Err("Pi session closed".to_string());
            }
            if str_of(&event, "type") != Some("extension_ui_request") {
                continue;
            }
            let Some(result) = str_of(&event, "message")
                .and_then(|m| marker_payload(m, "FROGG_COMMAND_RESULT"))
                .filter(|r| str_of(r, "requestId") == Some(request_id.as_str()))
            else {
                continue;
            };
            if result.get("ok") == Some(&json!(true)) {
                return Ok(());
            }
            return Err(str_of(&result, "error")
                .unwrap_or("Pi tree navigation failed")
                .to_string());
        }
        Err("Pi session closed".to_string())
    };
    tokio::time::timeout(session.process.timeouts.extension, wait)
        .await
        .map_err(|_| format!("Pi extension result timed out for request {request_id}"))?
}

/// `normalizeProviderReplayTimestamp`.
fn replay_timestamp(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => {
            let text = text.trim();
            crate::push::time::parse_iso_ms(text).map(|_| text.to_string())
        }
        Value::Number(n) => {
            let n = n.as_f64().filter(|n| n.is_finite())?;
            let ms = if n > 1_000_000_000_000.0 {
                n
            } else {
                n * 1000.0
            };
            Some(crate::push::time::format_iso_ms(ms as i64))
        }
        _ => None,
    }
}

/// `readActiveOmpEntryChain`: the entries of an OMP session file (JSONL) on the
/// branch ending at its last leaf, oldest first. Empty when unreadable.
fn omp_entry_chain(file: &std::path::Path) -> Vec<Value> {
    entry_chain(file, None)
}

/// The entries of a Pi / OMP session file on the branch ending at `leaf`
/// (`activeBranchEntryId`; Some(None) is the empty branch), else at its last
/// leaf, oldest first.
fn entry_chain(file: &std::path::Path, leaf: Option<Option<&str>>) -> Vec<Value> {
    if leaf == Some(None) {
        return Vec::new();
    }
    let Ok(content) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    let entries: Vec<Value> = content
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .filter(|e| e.get("id").is_some_and(Value::is_string))
        .collect();
    let by_id: HashMap<&str, &Value> = entries
        .iter()
        .map(|e| (e["id"].as_str().unwrap_or(""), e))
        .collect();
    let parents: std::collections::HashSet<&str> = entries
        .iter()
        .filter_map(|e| non_empty(e, "parentId"))
        .collect();
    let mut current = match leaf.flatten() {
        Some(leaf) => by_id.get(leaf).copied(),
        None => entries
            .iter()
            .rfind(|e| !parents.contains(e["id"].as_str().unwrap_or("")))
            .or(entries.last()),
    };
    let mut chain = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while let Some(entry) = current {
        let id = entry["id"].as_str().unwrap_or("");
        if id.is_empty() || !seen.insert(id) {
            break;
        }
        chain.push(entry.clone());
        current = non_empty(entry, "parentId").and_then(|p| by_id.get(p).copied());
    }
    chain.reverse();
    chain
}

/// `mapEntryMessage`: the message a session entry shows, if any.
fn omp_entry_message(entry: &Value) -> Option<Value> {
    let fallback = |role: &str, value: &Value| {
        let text = str_of(value, "content")
            .or_else(|| str_of(value, "text"))
            .unwrap_or("Unsupported history record");
        json!({ "role": "custom", "content": format!("[{role}] {text}") })
    };
    if let Some(message) = entry.get("message") {
        if let Some(role) = str_of(message, "role") {
            return match role {
                "system" => None,
                "user" | "assistant" | "toolResult" | "custom" | "bashExecution" => {
                    Some(message.clone())
                }
                _ => Some(fallback(role, message)),
            };
        }
    }
    let kind = non_empty(entry, "type")?;
    let control = matches!(
        kind,
        "session"
            | "session_init"
            | "system"
            | "title"
            | "title_change"
            | "custom"
            | "system_prompt"
            | "model_change"
            | "thinking_level_change"
            | "tool_execution"
    ) || kind.starts_with("tool_execution_");
    (!control).then(|| fallback(kind, entry))
}

/// `extractOmpSubagentModel`: the last `provider/model` a session used.
fn omp_session_model(entries: &[Value]) -> Option<String> {
    let model_id = |provider: Option<&Value>, model: Option<&Value>| {
        let provider = provider?.as_str()?.trim();
        let model = model?.as_str()?.trim();
        (!provider.is_empty() && !model.is_empty()).then(|| format!("{provider}/{model}"))
    };
    let mut resolved = None;
    for entry in entries {
        let candidate = match str_of(entry, "type") {
            Some("model_change") => model_id(entry.get("provider"), entry.get("modelId")),
            Some("message") if entry["message"]["role"] == "assistant" => {
                let m = &entry["message"];
                model_id(
                    m.get("provider"),
                    m.get("responseModel").or_else(|| m.get("model")),
                )
            }
            _ => None,
        };
        resolved = candidate.or(resolved);
    }
    resolved
}

/// `OmpSubagentTranscript`: a finished task's child session.
struct OmpTranscript {
    id: String,
    title: String,
    tool_call_id: String,
    file: PathBuf,
    status: &'static str,
}

/// `readSubagentTranscripts`: the child sessions the `task` results name. They
/// live next to the parent, in `<parent without extension>/<id>.jsonl`.
fn omp_transcripts(messages: &[Value], parent: &std::path::Path) -> Vec<OmpTranscript> {
    let mut titles = HashMap::new();
    for message in messages
        .iter()
        .filter(|m| str_of(m, "role") == Some("assistant"))
    {
        for block in message["content"].as_array().into_iter().flatten() {
            if str_of(block, "type") == Some("toolCall") && str_of(block, "name") == Some("task") {
                if let Some(id) = str_of(block, "id") {
                    let title = block["arguments"]["agent"]
                        .as_str()
                        .unwrap_or("OMP subagent");
                    titles.insert(id.to_string(), title.to_string());
                }
            }
        }
    }
    let dir = parent.with_extension("");
    let mut transcripts = Vec::new();
    for message in messages {
        if str_of(message, "role") != Some("toolResult")
            || str_of(message, "toolName") != Some("task")
        {
            continue;
        }
        let call_id = str_of(message, "toolCallId").unwrap_or("").to_string();
        let Some(title) = titles.get(&call_id) else {
            continue;
        };
        let is_error = message.get("isError").and_then(Value::as_bool) == Some(true);
        let details = message
            .get("details")
            .filter(|d| !d.is_null())
            .or_else(|| message["content"].get("details"));
        let results: Vec<&Value> = details
            .and_then(|d| d.get("results"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|r| non_empty(r, "id").is_some())
            .collect();
        for result in &results {
            let id = non_empty(result, "id").unwrap_or_default();
            let failed = is_error
                || result.get("error").is_some_and(|e| !e.is_null())
                || result
                    .get("exitCode")
                    .and_then(Value::as_f64)
                    .is_some_and(|c| c != 0.0);
            let status = if failed {
                "failed"
            } else if result.get("aborted").and_then(Value::as_bool) == Some(true) {
                "canceled"
            } else {
                "completed"
            };
            let name = std::path::Path::new(id)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            transcripts.push(OmpTranscript {
                id: id.to_string(),
                title: str_of(result, "agent").unwrap_or(title).to_string(),
                tool_call_id: call_id.clone(),
                file: dir.join(format!("{name}.jsonl")),
                status,
            });
        }
        if !results.is_empty() {
            continue;
        }
        // `readLegacyTranscript`: a session path in the result text.
        let text = message["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| str_of(b, "type") == Some("text"))
            .filter_map(|b| str_of(b, "text"))
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(file) = legacy_session_path(&text) {
            let path = PathBuf::from(&file);
            transcripts.push(OmpTranscript {
                id: path
                    .file_stem()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                title: title.clone(),
                tool_call_id: call_id.clone(),
                file: path,
                status: if is_error { "failed" } else { "completed" },
            });
        }
    }
    transcripts
}

/// The `/abs/path.jsonl` after `session:`, `transcript:` or `session file:`.
fn legacy_session_path(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    for key in [
        "session file:",
        "transcript file:",
        "session:",
        "transcript:",
    ] {
        let mut from = 0;
        while let Some(at) = lower[from..].find(key) {
            let start = from + at + key.len();
            let rest = text[start..].trim_start();
            let path: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
            if path.starts_with('/') && path.ends_with(".jsonl") && path.len() > 7 {
                return Some(path);
            }
            from = start;
        }
    }
    None
}

/// `streamOmpHistory`'s sub-agent replay: for each finished task's child
/// session, a running upsert, its transcript as `provider_subagent` timeline
/// rows (with its own children, flattened, as TS does) and a final upsert.
fn omp_subagent_history(
    messages: &[Value],
    parent: &std::path::Path,
    provider: &str,
    visited: &mut std::collections::HashSet<PathBuf>,
) -> Vec<Value> {
    let mut out = Vec::new();
    for transcript in omp_transcripts(messages, parent) {
        let entries = omp_entry_chain(&transcript.file);
        let model = omp_session_model(&entries);
        let title = omp_subagent_title(&transcript.title, model.as_deref());
        let upsert = |status: &str, timestamp: Option<String>| {
            let mut event = json!({ "type": "upsert", "id": transcript.id, "title": title,
                "status": status, "toolCallId": transcript.tool_call_id });
            if let Some(t) = timestamp {
                event["timestamp"] = json!(t);
            }
            json!({ "type": "provider_subagent", "provider": provider, "event": event })
        };
        out.push(upsert(
            "running",
            replay_timestamp(entries.first().and_then(|e| e.get("timestamp"))),
        ));
        if visited.insert(transcript.file.clone()) {
            let mut child_messages = Vec::new();
            let mut calls = HashMap::new();
            let mut assistant_index = 0;
            for entry in &entries {
                let Some(message) = omp_entry_message(entry) else {
                    continue;
                };
                let timestamp = replay_timestamp(entry.get("timestamp"));
                for item in map_messages(
                    std::slice::from_ref(&message),
                    provider,
                    &mut calls,
                    &mut assistant_index,
                ) {
                    let mut event =
                        json!({ "type": "timeline", "id": transcript.id, "item": item });
                    if let Some(t) = &timestamp {
                        event["timestamp"] = json!(t);
                    }
                    out.push(json!({ "type": "provider_subagent", "provider": provider, "event": event }));
                }
                child_messages.push(message);
            }
            out.extend(omp_subagent_history(
                &child_messages,
                &transcript.file,
                provider,
                visited,
            ));
        }
        out.push(upsert(
            transcript.status,
            replay_timestamp(entries.last().and_then(|e| e.get("timestamp"))),
        ));
    }
    out
}

async fn list_commands(
    flavor: PiFlavor,
    live: Option<Arc<Session>>,
    cwd: String,
    account: Option<Option<String>>,
) -> Result<Value, String> {
    let command = json!({ "type": flavor.commands_rpc() });
    let data = match live {
        Some(session) => {
            session
                .process
                .request(command, Some(session.process.timeouts.rpc))
                .await?
        }
        None => {
            let flavor = flavor.for_account(&account)?;
            probe(&flavor, &cwd, command, flavor.timeouts.rpc).await?
        }
    };
    let raw = data
        .get("commands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(map_commands(&raw, flavor.is_omp()))
}

async fn list_models(flavor: PiFlavor, cwd: String) -> Result<Value, String> {
    let flavor = flavor.for_account(&None)?;
    let data = probe(
        &flavor,
        &cwd,
        json!({ "type": "get_available_models" }),
        Duration::from_secs(120),
    )
    .await?;
    Ok(Value::Array(
        data.get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| map_model(m, flavor.id))
            .collect(),
    ))
}

impl Provider for PiProvider {
    fn id(&self) -> &str {
        self.flavor.id
    }

    fn launch_command(&self) -> Option<String> {
        self.flavor.command.first().cloned()
    }
    fn available(&self) -> bool {
        self.flavor
            .command
            .first()
            .is_some_and(|c| super::provider::on_path(c))
    }

    fn capabilities(&self) -> Value {
        json!({
            "supportsStreaming": true,
            "supportsSessionPersistence": true,
            "supportsSessionListing": true,
            "supportsDynamicModes": self.flavor.is_omp(),
            "supportsMcpServers": false,
            "supportsReasoningStream": true,
            "supportsToolInvocations": true,
            "supportsRewindConversation": true,
            "supportsRewindFiles": false,
            "supportsRewindBoth": false,
        })
    }

    fn modes(&self) -> Value {
        if self.flavor.is_omp() {
            omp_modes()
        } else {
            json!([])
        }
    }

    /// Settings are read before each turn; only a mode that does not exist is refused at once.
    fn configure(&self, _agent_id: &str, changes: Value) -> BoxValue {
        let mode = changes.get("modeId").and_then(Value::as_str);
        let known = approval_mode(&self.flavor, mode).map(|_| Value::Null);
        Box::pin(async move { known })
    }

    fn assigns_session_id(&self) -> bool {
        true
    }

    fn persistence_handle(&self, agent_id: &str) -> Option<Value> {
        self.handles.lock().unwrap().get(agent_id).cloned()
    }

    fn importable_sessions(&self, cwd: Option<String>, limit: usize) -> BoxValue {
        let layout = self.flavor.layout();
        let env = self.flavor.env.clone();
        Box::pin(async move {
            let read = move || pi_sessions::list(layout, &env, cwd.as_deref(), limit);
            let found = tokio::task::spawn_blocking(read).await;
            found.map(Value::Array).map_err(|e| e.to_string())
        })
    }

    fn import_config(&self, handle: &str, _cwd: &str) -> BoxValue {
        let file = handle.to_string();
        Box::pin(async move {
            let read = tokio::task::spawn_blocking(move || pi_sessions::config(&file));
            read.await.map_err(|e| e.to_string())
        })
    }

    fn async_history(&self) -> bool {
        true
    }

    fn stored_history(&self, persistence: Value) -> BoxHistory {
        self.load_history(persistence)
    }

    fn load_history(&self, persistence: Value) -> BoxHistory {
        Box::pin(read_history(
            self.flavor.clone(),
            self.sessions.clone(),
            persistence,
        ))
    }

    /// `revertConversation`: Pi navigates its session tree through the Frogg
    /// extension's `frogg_tree` command, OMP branches with its `branch` RPC.
    /// Either moves the branch leaf to the parent of the user message
    /// `message_id`; the reloaded history then ends just before it.
    fn rewind(
        &self,
        _session_id: &str,
        message_id: &str,
        mode: &str,
        agent: &TurnInput,
    ) -> BoxResult {
        let (flavor, sessions) = (self.flavor.clone(), self.sessions.clone());
        let (message_id, mode) = (message_id.trim().to_string(), mode.to_string());
        let mut input = agent.clone();
        if input.persistence.is_none() {
            input.persistence = self.handles.lock().unwrap().get(&agent.agent_id).cloned();
        }
        Box::pin(async move {
            if mode != "conversation" {
                return Err(format!("{} can only rewind the conversation", flavor.label));
            }
            if message_id.is_empty() {
                return Err(format!(
                    "{} rewind requires a user message id",
                    flavor.label
                ));
            }
            let live = sessions
                .lock()
                .unwrap()
                .get(&input.agent_id)
                .is_some_and(|s| s.process.is_alive());
            let stored = input
                .persistence
                .as_ref()
                .is_some_and(|p| non_empty(p, "nativeHandle").is_some());
            if !live && !stored {
                return Err(format!("{} session is not ready for rewind", flavor.label));
            }
            let session = open_session(&flavor, &sessions, &input).await?;
            rewind_session(&flavor, &session, &message_id).await
        })
    }

    fn supports_steer(&self) -> bool {
        true
    }

    /// `steerActiveTurn`: a `steer` command into the running turn. Pi answers
    /// it (an `Unknown command: steer` reply means it cannot); OMP takes it
    /// without a reply, as its `/steer` does. Slash commands are not steered:
    /// Pi rejects extension commands as steers.
    fn steer(
        &self,
        agent_id: &str,
        prompt: String,
        images: Vec<ImageInput>,
        _message_id: Option<String>,
        _clear_permissions: bool,
    ) -> BoxSteer {
        let session = self
            .sessions
            .lock()
            .unwrap()
            .get(agent_id)
            .cloned()
            .filter(|s| s.process.is_alive());
        let omp = self.flavor.is_omp();
        Box::pin(async move {
            let Some(session) = session else {
                return Ok(false);
            };
            if !session.turn_active.load(Ordering::SeqCst)
                || (images.is_empty() && parse_slash(&prompt).is_some())
            {
                return Ok(false);
            }
            let frame = prompt_frame(
                "steer",
                &prompt,
                &images,
                &session.model_info.lock().unwrap(),
            );
            if omp {
                session.process.send(&frame).await?;
            } else {
                match session
                    .process
                    .request(frame, Some(session.process.timeouts.rpc))
                    .await
                {
                    Err(error) if error == "Unknown command: steer" => return Ok(false),
                    Err(error) => return Err(error),
                    Ok(_) => {}
                }
            }
            // Pi has queued it; a turn that ended meanwhile leaves its fate
            // ambiguous, so the manager falls back rather than lose it.
            Ok(session.turn_active.load(Ordering::SeqCst))
        })
    }

    fn out_of_band(&self, agent_id: &str, prompt: &str) -> Option<BoxHistory> {
        let (name, args) = parse_slash(prompt)?;
        let command = name.to_lowercase();
        let known = handled_commands(self.flavor.is_omp());
        let steers = matches!(command.as_str(), "steer" | "follow-up");
        if !known.iter().any(|(n, ..)| *n == command) || steers && args.is_none() {
            return None;
        }
        let (flavor, sessions) = (self.flavor.clone(), self.sessions.clone());
        let agent_id = agent_id.to_string();
        Some(Box::pin(async move {
            // A turn that just began may still be starting its process.
            let deadline = tokio::time::Instant::now() + flavor.timeouts.rpc;
            let session = loop {
                let session = sessions.lock().unwrap().get(&agent_id).cloned();
                if let Some(session) = session.filter(|s| s.process.is_alive()) {
                    break session;
                }
                if tokio::time::Instant::now() > deadline {
                    return Err(format!("{} is not running", flavor.label));
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            if command == "compact" {
                return Ok(compact_beside(&flavor, &session, args).await);
            }
            let events = side_command(&flavor, &session, &command, args).await;
            Ok(events.unwrap_or_default())
        }))
    }

    fn process_id(&self, agent_id: &str) -> Option<u32> {
        self.sessions.lock().unwrap().get(agent_id)?.process.pid()
    }

    fn close(&self, agent_id: &str) -> BoxResult {
        let session = self.sessions.lock().unwrap().remove(agent_id);
        // The manager keeps the handle; a closed session's must not outlive a clean cut.
        self.handles.lock().unwrap().remove(agent_id);
        Box::pin(async move {
            if let Some(session) = session {
                session.process.kill().await;
            }
            Ok(())
        })
    }

    fn list_commands(&self, agent_id: Option<&str>, cwd: &str, config: Value) -> BoxValue {
        let live = agent_id
            .and_then(|id| self.sessions.lock().unwrap().get(id).cloned())
            .filter(|s| s.process.is_alive());
        let account = super::provider::handle_account(&config);
        let (flavor, cwd) = (self.flavor.clone(), cwd.to_string());
        Box::pin(list_commands(flavor, live, cwd, account))
    }

    fn models(&self, cwd: &str) -> BoxValue {
        Box::pin(list_models(self.flavor.clone(), cwd.to_string()))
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
        Box::pin(run(
            self.flavor.clone(),
            self.sessions.clone(),
            self.handles.clone(),
            self.background.clone(),
            input,
            out,
            cancel,
        ))
    }
}

#[cfg(all(test, unix))]
#[path = "pi_tests.rs"]
mod tests;
