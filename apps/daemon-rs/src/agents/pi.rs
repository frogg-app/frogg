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
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, watch};

use super::provider::{BoxFut, BoxHistory, Provider, ProviderEvent, TurnInput};

const RPC_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a canceled turn waits for the aborted `agent_end` before ending.
const ABORT_SETTLE: Duration = Duration::from_secs(3);
const QUESTION_HEADER: &str = "Response";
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
        }
    }

    fn is_omp(&self) -> bool {
        self.mode == "rpc-ui"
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
}

impl PiProcess {
    pub fn spawn(
        argv: &[String],
        cwd: &str,
    ) -> std::io::Result<(Arc<Self>, mpsc::UnboundedReceiver<Value>)> {
        let (bin, args) = argv
            .split_first()
            .ok_or_else(|| std::io::Error::other("empty command"))?;
        let dir = if cwd.is_empty() || !std::path::Path::new(cwd).is_dir() {
            std::env::temp_dir()
        } else {
            PathBuf::from(cwd)
        };
        let mut child = Command::new(bin)
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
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
                    let _ = tx.send(message);
                }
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
            stdin: tokio::sync::Mutex::new(stdin),
            pending,
            next_id: AtomicU64::new(1),
            child: tokio::sync::Mutex::new(child),
            exited,
        });
        Ok((process, rx))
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
        let _ = self.child.lock().await.start_kill();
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
    let mut items = Vec::new();
    let mut calls: HashMap<String, (String, Value)> = HashMap::new();
    let mut assistant_index = 0;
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
                assistant_index += 1;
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

/// An `extension_ui_request` dialog as an `AgentPermissionRequest` question
/// (`mapExtensionUiRequestToPermission`); None for non-dialog methods.
pub fn permission_request(event: &Value, flavor: &PiFlavor) -> Option<Value> {
    if flavor.is_omp() {
        if let Some(request) = omp_tool_approval(event, flavor.id) {
            return Some(request);
        }
    }
    let method = str_of(event, "method")?;
    let title = str_of(event, "title");
    let mut question = Map::new();
    let (text, options): (String, Vec<String>) = match method {
        "select" => (
            title.unwrap_or("Select an option").into(),
            event
                .get("options")
                .and_then(Value::as_array)
                .map(|o| {
                    o.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        ),
        "input" => {
            let placeholder = str_of(event, "placeholder");
            if let Some(p) = placeholder {
                question.insert("placeholder".into(), json!(p));
                if p.trim().to_lowercase().contains("optional") {
                    question.insert("allowEmpty".into(), json!(true));
                    question.insert("dismissLabel".into(), json!("Skip"));
                }
            }
            (
                title.or(placeholder).unwrap_or("Enter a response").into(),
                Vec::new(),
            )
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

/// The `extension_ui_response` fields for a client's answer
/// (`buildExtensionUiResponse` / `buildOmpRpcUiPermissionResponse`).
pub fn ui_response(request: &Value, response: &Value) -> Value {
    let metadata = request.get("metadata").unwrap_or(&Value::Null);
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

/// One turn's event mapping (the session event handler of `PiRpcAgentSession`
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

    /// The prompt was handled without an agent run (a slash command).
    pub fn no_turn(&mut self) -> Vec<Value> {
        self.done = true;
        vec![self.ev("turn_completed")]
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
            "extension_ui_request" => match permission_request(event, &self.flavor) {
                Some(request) => {
                    vec![json!({ "type": "permission_requested", "request": request })]
                }
                None => Vec::new(),
            },
            "command_output" => {
                let text = str_of(event, "text").unwrap_or("").trim();
                if self.started && !text.is_empty() {
                    vec![self.timeline(json!({ "type": "assistant_message", "text": text }))]
                } else {
                    Vec::new()
                }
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
                    Some("custom") if !self.flavor.is_omp() => {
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
                let item = tool_item(&id, &name, &args, &Value::Null, "running", Value::Null);
                self.tools.insert(id, (name, args));
                vec![self.timeline(item)]
            }
            "tool_execution_update" => {
                let id = str_of(event, "toolCallId").unwrap_or("");
                let Some((name, args)) = self.tools.get(id) else {
                    return Vec::new();
                };
                let partial = event.get("partialResult").cloned().unwrap_or(Value::Null);
                vec![self.timeline(tool_item(id, name, args, &partial, "running", Value::Null))]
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
                let item = if event.get("isError").and_then(Value::as_bool) == Some(true) {
                    tool_item(&id, &name, &args, &result, "failed", result.clone())
                } else {
                    tool_item(&id, &name, &args, &result, "completed", Value::Null)
                };
                vec![self.timeline(item)]
            }
            "compaction_start" | "compaction_end" => {
                let status = if kind == "compaction_start" {
                    "loading"
                } else {
                    "completed"
                };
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

struct Session {
    process: Arc<PiProcess>,
    events: tokio::sync::Mutex<mpsc::UnboundedReceiver<Value>>,
    session_id: Mutex<String>,
    session_file: Mutex<Option<String>>,
    model: Mutex<Option<String>>,
    thinking: Mutex<Option<String>>,
}

type Sessions = Arc<Mutex<HashMap<String, Arc<Session>>>>;

pub struct PiProvider {
    flavor: PiFlavor,
    sessions: Sessions,
    handles: Arc<Mutex<HashMap<String, Value>>>,
}

fn normalize_thinking(value: Option<&str>) -> Option<&str> {
    value.filter(|v| THINKING_LEVELS.contains(v))
}

fn launch_argv(flavor: &PiFlavor, input: &TurnInput, session_file: Option<&str>) -> Vec<String> {
    let mut argv = flavor.command.clone();
    if !argv
        .iter()
        .any(|a| a == "--mode" || a.starts_with("--mode="))
    {
        argv.extend(["--mode".into(), flavor.mode.into()]);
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
    } else if let Some(file) = session_file {
        argv.extend(["--session".into(), file.into()]);
    }
    argv
}

impl PiProvider {
    /// A configured Pi or OMP: its id, label and command.
    pub fn from_spec(spec: &super::provider::ProviderSpec) -> Self {
        let mut flavor = if spec.extends == "omp" {
            PiFlavor::omp()
        } else {
            PiFlavor::pi()
        };
        if spec.id != flavor.id {
            // Configured once at startup; the strings live for the daemon.
            flavor.id = Box::leak(spec.id.clone().into_boxed_str());
            if let Some(label) = &spec.label {
                flavor.label = Box::leak(label.clone().into_boxed_str());
            }
        }
        if let Some(command) = &spec.command {
            flavor.command = command.clone();
        }
        Self::new(flavor)
    }

    pub fn new(flavor: PiFlavor) -> Self {
        Self {
            flavor,
            sessions: Arc::default(),
            handles: Arc::default(),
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
    json!({
        "provider": flavor.id,
        "sessionId": *session.session_id.lock().unwrap(),
        "nativeHandle": *session.session_file.lock().unwrap(),
        "metadata": metadata,
    })
}

async fn refresh_state(session: &Session) -> Result<(), String> {
    let state = session
        .process
        .request(json!({ "type": "get_state" }), Some(RPC_TIMEOUT))
        .await?;
    if let Some(id) = non_empty(&state, "sessionId") {
        *session.session_id.lock().unwrap() = id.to_string();
    }
    if let Some(file) = non_empty(&state, "sessionFile") {
        *session.session_file.lock().unwrap() = Some(file.to_string());
    }
    Ok(())
}

/// The agent's live session, or a new process resuming its stored session file.
async fn open_session(
    flavor: &PiFlavor,
    sessions: &Sessions,
    input: &TurnInput,
) -> Result<Arc<Session>, String> {
    let existing = sessions.lock().unwrap().get(&input.agent_id).cloned();
    if let Some(session) = existing.filter(|s| s.process.is_alive()) {
        return Ok(session);
    }
    let stored_file = input
        .persistence
        .as_ref()
        .and_then(|p| non_empty(p, "nativeHandle"))
        .map(str::to_owned);
    let argv = launch_argv(flavor, input, stored_file.as_deref());
    let (process, events) = PiProcess::spawn(&argv, &input.cwd)
        .map_err(|e| format!("Could not start {}: {e}", flavor.command[0]))?;
    let session = Arc::new(Session {
        process,
        events: tokio::sync::Mutex::new(events),
        session_id: Mutex::new(input.session_id.clone()),
        session_file: Mutex::new(stored_file),
        model: Mutex::new(input.model.clone()),
        thinking: Mutex::new(input.thinking_option_id.clone()),
    });
    if let Err(error) = refresh_state(&session).await {
        session.process.kill().await;
        return Err(format!("{} did not start: {error}", flavor.label));
    }
    sessions
        .lock()
        .unwrap()
        .insert(input.agent_id.clone(), session.clone());
    Ok(session)
}

/// Applies model and thinking changes made since the last turn.
async fn apply_settings(session: &Session, input: &TurnInput) -> Result<(), String> {
    let model_changed = input.model.is_some() && *session.model.lock().unwrap() != input.model;
    if model_changed {
        let model = input.model.clone().unwrap_or_default();
        let (provider, model_id) = model.split_once('/').unwrap_or(("", &model));
        session
            .process
            .request(
                json!({ "type": "set_model", "provider": provider, "modelId": model_id }),
                Some(RPC_TIMEOUT),
            )
            .await?;
        *session.model.lock().unwrap() = input.model.clone();
    }
    let thinking = normalize_thinking(input.thinking_option_id.as_deref()).map(str::to_owned);
    if thinking.is_some() && *session.thinking.lock().unwrap() != thinking {
        session
            .process
            .request(
                json!({ "type": "set_thinking_level", "level": thinking }),
                Some(RPC_TIMEOUT),
            )
            .await?;
        *session.thinking.lock().unwrap() = thinking;
    }
    Ok(())
}

fn spawn_permission(process: Arc<PiProcess>, request: Value, reply: oneshot::Receiver<Value>) {
    tokio::spawn(async move {
        // A dropped reply (turn canceled) cancels the dialog.
        let fields = match reply.await {
            Ok(response) => ui_response(&request, &response),
            Err(_) => json!({ "cancelled": true }),
        };
        let mut frame = json!({ "type": "extension_ui_response", "id": request["id"] });
        if let (Some(frame), Some(fields)) = (frame.as_object_mut(), fields.as_object()) {
            frame.extend(fields.clone());
        }
        let _ = process.send(&frame).await;
    });
}

async fn run(
    flavor: PiFlavor,
    sessions: Sessions,
    handles: Arc<Mutex<HashMap<String, Value>>>,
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
    handles.lock().unwrap().insert(
        input.agent_id.clone(),
        handle_for(&flavor, &session, &input),
    );
    if let Err(error) = apply_settings(&session, &input).await {
        let _ = out.send(ProviderEvent::Stream(fail(error))).await;
        return;
    }
    let mut events = session.events.lock().await;
    // Events left over from an earlier, already-ended turn.
    while events.try_recv().is_ok() {}
    let session_id = session.session_id.lock().unwrap().clone();
    let mut mapper = TurnMapper::new(flavor.clone(), &session_id);

    let (ack_tx, mut ack_rx) = oneshot::channel();
    {
        let process = session.process.clone();
        let prompt = input.prompt.clone();
        tokio::spawn(async move {
            let ack = process
                .request(json!({ "type": "prompt", "message": prompt }), None)
                .await;
            let _ = ack_tx.send(ack);
        });
    }
    let mut acked = false;
    let mut abort_deadline: Option<tokio::time::Instant> = None;
    while !mapper.done {
        let produced = tokio::select! {
            ack = &mut ack_rx, if !acked => {
                acked = true;
                match ack {
                    Ok(Ok(data)) if data.get("agentInvoked") == Some(&json!(false)) => mapper.no_turn(),
                    Ok(Ok(_)) => Vec::new(),
                    Ok(Err(error)) if mapper.interrupted => {
                        let _ = error;
                        Vec::new()
                    }
                    Ok(Err(error)) => mapper.fail(&error),
                    Err(_) => mapper.fail("The prompt was dropped"),
                }
            }
            event = events.recv() => match event {
                Some(event) => mapper.on_event(&event),
                None => mapper.fail("The provider process exited"),
            },
            _ = cancel.changed(), if abort_deadline.is_none() => {
                if *cancel.borrow() {
                    mapper.interrupted = true;
                    // COMPAT(piClearQueueFallback): older binaries lack clear_queue.
                    let _ = session.process.request(json!({ "type": "clear_queue" }), Some(RPC_TIMEOUT)).await;
                    let _ = session.process.request(json!({ "type": "abort" }), Some(RPC_TIMEOUT)).await;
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
        for event in produced {
            if event["type"] == "permission_requested" {
                let request = event["request"].clone();
                let (reply_tx, reply_rx) = oneshot::channel();
                spawn_permission(session.process.clone(), request.clone(), reply_rx);
                if out
                    .send(ProviderEvent::Permission {
                        request,
                        reply: reply_tx,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                continue;
            }
            // An interrupted turn always ends canceled, whatever the abort produced.
            let event = if mapper.interrupted && super::provider::is_terminal(&event) {
                json!({ "type": "turn_canceled", "provider": flavor.id, "reason": "interrupted" })
            } else {
                event
            };
            if out.send(ProviderEvent::Stream(event)).await.is_err() {
                return;
            }
        }
    }
    drop(events);
    if session.process.is_alive() && refresh_state(&session).await.is_ok() {
        handles.lock().unwrap().insert(
            input.agent_id.clone(),
            handle_for(&flavor, &session, &input),
        );
    }
}

async fn read_history(flavor: PiFlavor, persistence: Value) -> Vec<Value> {
    let Some(file) = non_empty(&persistence, "nativeHandle").map(str::to_owned) else {
        return Vec::new();
    };
    let cwd = persistence
        .get("metadata")
        .and_then(|m| non_empty(m, "cwd"))
        .unwrap_or("")
        .to_string();
    let mut argv = flavor.command.clone();
    argv.extend([
        "--mode".into(),
        flavor.mode.into(),
        "--session".into(),
        file,
    ]);
    let Ok((process, _events)) = PiProcess::spawn(&argv, &cwd) else {
        return Vec::new();
    };
    let messages = process
        .request(json!({ "type": "get_messages" }), Some(RPC_TIMEOUT))
        .await;
    process.kill().await;
    let messages = messages
        .ok()
        .and_then(|d| d.get("messages").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    history_items(&messages, flavor.id)
}

impl Provider for PiProvider {
    fn id(&self) -> &str {
        self.flavor.id
    }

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

    fn assigns_session_id(&self) -> bool {
        true
    }

    fn persistence_handle(&self, agent_id: &str) -> Option<Value> {
        self.handles.lock().unwrap().get(agent_id).cloned()
    }

    fn async_history(&self) -> bool {
        true
    }

    fn load_history(&self, persistence: Value) -> BoxHistory {
        Box::pin(read_history(self.flavor.clone(), persistence))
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
            input,
            out,
            cancel,
        ))
    }
}

#[cfg(all(test, unix))]
#[path = "pi_tests.rs"]
mod tests;
