//! The mock provider: deterministic turns with no model behind them, for the
//! agent e2e suites and the `rust:agents` parity mode. Its replies follow the
//! test fake in `test-utils/fake-agent-client.ts` (`buildAssistantText`), so the
//! suites that run against the Node fakes see the same text from Rust.
//!
//! Registered as `mock` in tests and with `FROGG_NODE_ENV=development`; with
//! `FROGG_RS_FAKE_PROVIDERS=1` (test harness only) also under `claude`, `codex` and `opencode`, mirroring
//! `createTestAgentClients()`.
//!
//! Prompt hooks:
//! - "emit a turn failure": the turn fails.
//! - "emit a usage limit": the turn fails on a usage limit (auto-resume).
//! - "request permission": asks a tool permission and reports the answer.
//! - "wait for interrupt": streams nothing until canceled (30 s cap).
//! - "keep working": streams nothing and refuses to be interrupted
//!   (30 s cap), as the TS stub with `interruptError`.
//! - "emit timeline items: <json>": emits exactly the scripted timeline rows
//!   (`[{ "count"?: n, "item": {...} }]`, "{i}" = 1-based index), as the TS fake.
//!   An item `{"type":"wait","ms":80}` pauses between rows.
//! - an agent titled "Start failure agent": its turns fail to start (the TS
//!   stub's `startError`), so `create_agent` with an initial prompt fails.
//! - "sleep N" (`mock` only): a shell tool call of up to a second.
//!
//! Under the fake ids, tool calls, permission prompts per mode and file side
//! effects follow the TS fake's tool table.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};

use super::provider::{BoxFut, BoxValue, Provider, ProviderEvent, TurnInput};

pub struct MockProvider {
    id: String,
    /// Per-session memory ("remember marker ...").
    markers: Arc<Mutex<HashMap<String, String>>>,
    /// Agents whose running turn refuses interrupts ("keep working").
    uninterruptible: Arc<Mutex<HashSet<String>>>,
}

impl MockProvider {
    pub fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            markers: Arc::default(),
            uninterruptible: Arc::default(),
        }
    }
}

/// Resolves once the turn is canceled (the watch guard never crosses an await).
async fn until_canceled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await.map(|_| ());
}

/// `buildAssistantText` from the test fake.
pub fn assistant_text(prompt: &str, cwd: &str, marker: Option<&str>) -> String {
    let lower = prompt.to_lowercase();
    if lower.contains("run `pwd`") && lower.contains("respond with exactly: cwd:") {
        return format!("CWD: {cwd}");
    }
    if let Some(index) = lower.find("respond with exactly:") {
        let rest = &prompt[index + "respond with exactly:".len()..];
        let line = rest.trim_start().lines().next().unwrap_or("");
        return line.trim().to_string();
    }
    let table: &[(&[&str], &str)] = &[
        (&["state saved"], "state saved"),
        (&["timeline test"], "timeline test"),
        (
            &["quick brown fox", "lazy dog"],
            "The quick brown fox jumps over the lazy dog. Then the fox ran away.",
        ),
        (
            &["what did i ask you to say earlier"],
            "You asked me to say state saved.",
        ),
        (&["schema-valid json"], "{\"ok\":true}"),
    ];
    for (needles, reply) in table {
        if needles.iter().all(|n| lower.contains(n)) {
            return (*reply).to_string();
        }
    }
    if lower.contains("what was the marker") || lower.contains("what was the project name") {
        return marker.unwrap_or("unknown").to_string();
    }
    if lower.contains("hello world") {
        return "hello world".into();
    }
    if lower.contains("stop") {
        return "Stopped.".into();
    }
    // Same fallback as the TS fake, so prompts like "Say 'hello'" read the same on both daemons.
    "Hello world".into()
}

fn remembered_marker(prompt: &str) -> Option<String> {
    let lower = prompt.to_lowercase();
    let at = lower.find("remember ")?;
    let rest = &prompt[at..];
    let open = rest.find('"')?;
    let tail = &rest[open + 1..];
    let close = tail.find('"')?;
    let kind = &lower[at..at + open];
    if !(kind.contains("marker") || kind.contains("string") || kind.contains("project name")) {
        return None;
    }
    Some(tail[..close].to_string())
}

/// Splits at a char boundary at or before `at` bytes.
/// The rows a "emit timeline items: <json>" prompt scripts (see the module docs).
fn scripted_timeline_items(prompt: &str) -> Option<Vec<Value>> {
    const PREFIX: &str = "emit timeline items:";
    let at = prompt.find(PREFIX)?;
    let specs: Vec<Value> = serde_json::from_str(&prompt[at + PREFIX.len()..]).ok()?;
    let mut items = Vec::new();
    for spec in specs {
        let template = spec.get("item")?.to_string();
        let count = spec.get("count").and_then(Value::as_u64).unwrap_or(1);
        for index in 1..=count {
            items.push(serde_json::from_str(&template.replace("{i}", &index.to_string())).ok()?);
        }
    }
    Some(items)
}

fn split_chars(text: &str, at: usize) -> (&str, &str) {
    let mut cut = at.min(text.len());
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.split_at(cut)
}

/// Where a session's history is kept, like the TS fake's `frogg-fake-provider-history`.
fn history_path(provider: &str, session_id: &str) -> std::path::PathBuf {
    let safe: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    std::env::temp_dir()
        .join("frogg-rs-mock-history")
        .join(provider)
        .join(format!("{safe}.jsonl"))
}

/// A Claude Code session's transcript in any project dir under the config dir.
fn claude_transcript(session_id: &str) -> Option<Vec<Value>> {
    if session_id.is_empty() || session_id.contains(['/', '\\']) {
        return None;
    }
    let projects = super::claude_history::config_dir().join("projects");
    std::fs::read_dir(projects)
        .ok()?
        .flatten()
        .map(|d| d.path().join(format!("{session_id}.jsonl")))
        .find(|p| p.is_file())
        .and_then(|p| super::claude_history::load_path(&p))
}

fn record_history(provider: &str, session_id: &str, item: &Value) {
    use std::io::Write;
    let path = history_path(provider, session_id);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{item}");
    }
}

/// `sleep N` in a prompt: a shell tool call that takes up to a second.
/// `mock-load-test-agent.ts` model durations, in seconds.
fn stream_secs(model: Option<&str>) -> Option<u64> {
    match model? {
        "five-minute-stream" | "legacy-five-minute-stream" => Some(300),
        "thirty-minute-stream" => Some(1800),
        "one-minute-stream" | "bursty-stream" => Some(60),
        "ten-second-stream" => Some(10),
        _ => None,
    }
}

fn sleep_secs(lower: &str) -> Option<u64> {
    let at = lower.find("sleep ")?;
    let digits: String = lower[at + 6..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// A tool call the prompt asks for (`buildToolCallForPrompt` in the TS fake).
#[derive(Debug, Clone)]
struct Tool {
    name: &'static str,
    input: Value,
    output: Option<Value>,
}

fn tool(name: &'static str, command_or_path: (&str, &str), output: Option<Value>) -> Tool {
    Tool {
        name,
        input: json!({ command_or_path.0: command_or_path.1 }),
        output,
    }
}

/// `create a file named "x" with the content "y"` (double or single quotes).
fn create_file_match(prompt: &str) -> Option<(String, String)> {
    let lower = prompt.to_lowercase();
    let at = lower.find("create a file named")?;
    let rest = prompt[at + "create a file named".len()..].trim_start();
    let name = rest.strip_prefix('"')?;
    let close = name.find('"')?;
    let file = name[..close].to_string();
    let after = name[close + 1..].trim_start();
    let after_lower = after.to_lowercase();
    let content = after_lower
        .starts_with("with the content")
        .then(|| after["with the content".len()..].trim_start())?;
    let quote = content.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let body = &content[1..];
    let end = body.find(quote)?;
    Some((file, body[..end].to_string()))
}

fn build_tool(provider: &str, prompt: &str) -> Option<Tool> {
    let text = prompt.to_lowercase();
    if let Some((file, content)) = create_file_match(prompt) {
        let command = format!("printf \"%s\" \"{content}\" > {file}");
        let name = if provider == "codex" { "shell" } else { "Bash" };
        return Some(tool(
            name,
            ("command", &command),
            Some(json!({ "ok": true })),
        ));
    }
    match provider {
        "claude" => {
            if text.contains("read") && text.contains("/etc/hosts") {
                return Some(tool("Read", ("path", "/etc/hosts"), None));
            }
            for file in ["permission.txt", "mcp-smoke.txt"] {
                if text.contains(&format!("rm -f {file}")) {
                    let cmd = format!("rm -f {file}");
                    return Some(tool("Bash", ("command", &cmd), Some(json!({ "ok": true }))));
                }
            }
            if text.contains("echo hello") {
                return Some(tool(
                    "Bash",
                    ("command", "echo hello"),
                    Some(json!({ "stdout": "hello\n" })),
                ));
            }
            if text.contains("edit") && text.contains(".txt") {
                return Some(tool(
                    "Edit",
                    ("file", "test.txt"),
                    Some(json!({ "applied": true })),
                ));
            }
            None
        }
        "codex" => {
            if text.contains("echo hello") {
                return Some(tool(
                    "shell",
                    ("command", "echo hello"),
                    Some(json!({ "stdout": "hello\n" })),
                ));
            }
            if text.contains("read") && text.contains("/etc/hosts") {
                return Some(tool("read_file", ("path", "/etc/hosts"), None));
            }
            if text.contains("read") && text.contains("tool-create.txt") {
                return Some(tool("read_file", ("path", "tool-create.txt"), None));
            }
            if text.contains("edit") && text.contains(".txt") {
                let output = if text.contains("tool-create.txt") {
                    json!({ "applied": true, "file": "tool-create.txt" })
                } else {
                    json!({ "applied": true })
                };
                return Some(Tool {
                    name: "apply_patch",
                    input: json!({ "patch": "*** Begin Patch\n*** End Patch\n" }),
                    output: Some(output),
                });
            }
            if let Some(file) = printf_ok_target(&text) {
                let cmd = format!("printf \"ok\" > {file}");
                return Some(tool(
                    "shell",
                    ("command", &cmd),
                    Some(json!({ "ok": true })),
                ));
            }
            if text.contains("sleep") {
                return Some(tool("shell", ("command", "sleep 30"), None));
            }
            None
        }
        "opencode" if text.contains("reason") => Some(tool(
            "shell",
            ("command", "echo reasoning"),
            Some(json!({ "stdout": "reasoning\n" })),
        )),
        _ => None,
    }
}

/// `printf "ok" > file` or `printf ok > file`.
fn printf_ok_target(text: &str) -> Option<String> {
    let at = text.find("printf")?;
    let rest = text[at + 6..].trim_start();
    let rest = rest
        .strip_prefix("\"ok\"")
        .or_else(|| rest.strip_prefix("ok"))?
        .trim_start();
    let rest = rest.strip_prefix('>')?.trim_start();
    let file: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '`')
        .collect();
    (!file.is_empty()).then_some(file)
}

fn is_external_tool(name: &str) -> bool {
    name.starts_with("mcp__") || name.contains("__")
}

/// `needsPermissionForTool` / `isAskMode` from the TS fake.
fn needs_permission(mode: &str, policy: &str, tool: &Tool) -> bool {
    let mode = mode.to_lowercase();
    let policy = policy.to_lowercase();
    if policy == "never" || mode.contains("bypass") || mode.contains("full") {
        return false;
    }
    if is_external_tool(tool.name) {
        return true;
    }
    if mode.contains("auto") {
        return match tool.name {
            "Edit" | "apply_patch" => true,
            "Bash" | "shell" => {
                let cmd = tool
                    .input
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                cmd.contains('>')
                    || cmd.contains("rm ")
                    || cmd.contains("mv ")
                    || cmd.contains("cp ")
            }
            _ => false,
        };
    }
    if mode.is_empty() && policy.is_empty() {
        return true;
    }
    ["read-only", "default", "plan", "ask"]
        .iter()
        .any(|m| mode.contains(m))
        || policy == "on-request"
}

fn resolve(cwd: &str, file: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(file);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::Path::new(cwd).join(file)
    }
}

/// File effects of a completed tool (`applyToolSideEffects`); sleeps are handled by the turn.
fn apply_side_effects(tool: &Tool, prompt: &str, cwd: &str) {
    let lower = prompt.to_lowercase();
    match tool.name {
        "Bash" | "shell" => {
            if let Some((file, content)) = create_file_match(prompt) {
                let _ = std::fs::write(resolve(cwd, &file), content);
                return;
            }
            let cmd = tool
                .input
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("");
            if let Some(file) = cmd.strip_prefix("rm -f ") {
                let _ = std::fs::remove_file(resolve(cwd, file.trim()));
            } else if let Some(file) = printf_ok_target(&cmd.to_lowercase()) {
                let _ = std::fs::write(resolve(cwd, &file), "ok");
            }
        }
        "Edit" | "apply_patch" => {
            let file = lower
                .find("edit the file ")
                .map(|at| {
                    prompt[at + "edit the file ".len()..]
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_string()
                })
                .filter(|f| !f.is_empty())
                .or_else(|| {
                    lower
                        .contains("tool-create.txt")
                        .then(|| "tool-create.txt".into())
                });
            if let Some(file) = file {
                let path = resolve(cwd, &file);
                if let Ok(before) = std::fs::read_to_string(&path) {
                    let mut after = before.replace("hello", "goodbye");
                    if lower.contains("alpha") && lower.contains("beta") {
                        after = after.replace("alpha", "beta");
                    }
                    let _ = std::fs::write(path, after);
                }
            }
        }
        _ => {}
    }
}

fn tool_output(tool: &Tool, cwd: &str) -> Value {
    if let Some(output) = &tool.output {
        return output.clone();
    }
    if matches!(tool.name, "Read" | "read_file") {
        let path = tool
            .input
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("/etc/hosts");
        let content = std::fs::read_to_string(resolve(cwd, path)).unwrap_or_default();
        return json!({ "path": path, "content": content });
    }
    json!({ "ok": true })
}

fn command(name: &str, description: &str, hint: &str) -> Value {
    json!({ "name": name, "description": description, "argumentHint": hint })
}

/// `listCommands` of the TS fake: codex lists `$CODEX_HOME` prompts and skills, the
/// others a fixed set (claude adds `rewind`).
pub fn fake_commands(provider: &str) -> Vec<Value> {
    if provider == "codex" {
        let home = std::env::var_os("CODEX_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or("/tmp".into()))
                    .join(".codex")
            });
        let mut out = Vec::new();
        let entries = |dir: &str| {
            std::fs::read_dir(home.join(dir))
                .into_iter()
                .flatten()
                .flatten()
                .collect::<Vec<_>>()
        };
        for e in entries("prompts") {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type().is_ok_and(|t| t.is_file()) {
                if let Some(stem) = name.strip_suffix(".md") {
                    out.push(command(&format!("prompts:{stem}"), "Prompt command", ""));
                }
            }
        }
        for e in entries("skills") {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                out.push(command(
                    &e.file_name().to_string_lossy(),
                    "Skill command",
                    "",
                ));
            }
        }
        return out;
    }
    let mut out = vec![
        command("help", "Help", ""),
        command("context", "Context", ""),
    ];
    if provider == "claude" {
        out.push(command(
            "rewind",
            "Rewind tracked files to a previous user message",
            "[user_message_uuid]",
        ));
    }
    out
}

/// A known slash command in the prompt (codex and opencode only, as the TS fake): its
/// reply text.
pub fn slash_command_reply(provider: &str, prompt: &str) -> Option<String> {
    if provider != "codex" && provider != "opencode" {
        return None;
    }
    let rest = prompt.trim().strip_prefix('/')?;
    let name = rest.split_whitespace().next()?;
    if name.contains('/') {
        return None;
    }
    if !fake_commands(provider).iter().any(|c| c["name"] == name) {
        return None;
    }
    Some(match name.strip_prefix("prompts:") {
        Some(id) if provider == "codex" => format!("FROGG_OK {id}"),
        _ => "FROGG_SKILL_OK".to_string(),
    })
}

impl Provider for MockProvider {
    fn id(&self) -> &str {
        &self.id
    }
    /// Two native sessions in the asked cwd: `sess-1` (newer) and `sess-2`.
    fn importable_sessions(&self, cwd: Option<String>, _limit: usize) -> super::provider::BoxValue {
        let cwd = cwd.unwrap_or_else(|| "/tmp".into());
        Box::pin(async move {
            Ok(json!([
                { "providerHandleId": "sess-2", "cwd": cwd, "title": "older",
                  "firstPromptPreview": "older", "lastPromptPreview": "older", "lastActivityMs": 1000 },
                { "providerHandleId": "sess-1", "cwd": cwd, "title": "newer",
                  "firstPromptPreview": "newer", "lastPromptPreview": "newer", "lastActivityMs": 2000 },
                { "providerHandleId": "meta", "cwd": cwd, "title": "m",
                  "firstPromptPreview": "Generate metadata for a coding agent based on the user prompt. x",
                  "lastPromptPreview": null, "lastActivityMs": 3000 },
            ]))
        })
    }
    fn import_config(&self, handle: &str, _cwd: &str) -> super::provider::BoxValue {
        let config = json!({ "title": format!("Imported {handle}"), "modeId": "always-ask" });
        Box::pin(async move { Ok(config) })
    }
    fn start_error(&self, record: &serde_json::Map<String, Value>) -> Option<String> {
        (record.get("title").and_then(Value::as_str) == Some("Start failure agent"))
            .then(|| "Initial turn failed to start".to_string())
    }

    fn capabilities(&self) -> Value {
        json!({
            "supportsStreaming": true,
            "supportsSessionPersistence": true,
            "supportsDynamicModes": true,
            "supportsMcpServers": false,
            "supportsReasoningStream": true,
            "supportsToolInvocations": true,
            // `mock-load-test-agent.ts`: only the `mock` provider rewinds.
            "supportsRewindConversation": self.id == "mock",
            "supportsRewindFiles": self.id == "mock",
            "supportsRewindBoth": self.id == "mock",
        })
    }

    /// `MockLoadTestAgentSession.revert*`: the target must be a user message in
    /// the session history; conversation rewinds keep only the first user message.
    fn rewind(
        &self,
        session_id: &str,
        message_id: &str,
        mode: &str,
        _agent: &TurnInput,
    ) -> super::provider::BoxResult {
        let result = (|| {
            if self.id != "mock" {
                return Err("This provider cannot rewind.".to_string());
            }
            let history = self.history(session_id);
            let is_user =
                |i: &&Value| i.get("type").and_then(Value::as_str) == Some("user_message");
            if !history
                .iter()
                .filter(is_user)
                .any(|i| i.get("messageId").and_then(Value::as_str) == Some(message_id))
            {
                return Err(format!(
                    "Mock rewind target {message_id} was not found in session history"
                ));
            }
            if mode != "files" {
                let path = history_path(&self.id, session_id);
                let _ = std::fs::remove_file(&path);
                if let Some(first) = history.iter().find(is_user) {
                    record_history(&self.id, session_id, first);
                }
            }
            Ok(())
        })();
        Box::pin(async move { result })
    }

    fn modes(&self) -> Value {
        json!([
            { "id": "bypassPermissions", "label": "Bypass", "description": "No permissions" },
            { "id": "default", "label": "Default", "description": "Ask for permissions" },
            { "id": "full-access", "label": "Full access", "description": "No prompts" },
            { "id": "auto", "label": "Auto", "description": "Ask/allow based on policy" },
            { "id": "always-ask", "label": "Always Ask", "description": "Always prompt" },
        ])
    }

    /// `fetchCatalog` of the TS fake client.
    fn models(&self, _cwd: &str) -> BoxValue {
        let p = self.id.clone();
        let models = match p.as_str() {
            "claude" => json!([
                { "provider": p, "id": "haiku", "label": "Haiku", "isDefault": true },
                { "provider": p, "id": "sonnet", "label": "Sonnet", "isDefault": false },
            ]),
            "codex" => json!([
                { "provider": p, "id": "gpt-5.4-mini", "label": "gpt-5.4-mini", "isDefault": true },
            ]),
            _ => {
                json!([{ "provider": p, "id": "test-model", "label": "Test Model", "isDefault": true }])
            }
        };
        Box::pin(async move { Ok(models) })
    }

    /// The TS fake session's `features`: one toggle read from `featureValues`.
    fn draft_features(&self, _cwd: &str, config: &Value) -> Option<BoxValue> {
        let on = config.pointer("/featureValues/test_feature") == Some(&json!(true));
        Some(Box::pin(async move {
            Ok(json!([{
                "type": "toggle",
                "id": "test_feature",
                "label": "Test feature",
                "description": "Deterministic provider feature used by MCP integration tests.",
                "value": on,
            }]))
        }))
    }

    fn list_commands(&self, _agent_id: Option<&str>, _cwd: &str, _config: Value) -> BoxValue {
        let commands = Value::Array(fake_commands(&self.id));
        Box::pin(async move { Ok(commands) })
    }

    fn persistence_metadata(&self, session_id: &str) -> Option<Value> {
        let marker = self.markers.lock().unwrap().get(session_id).cloned()?;
        Some(json!({ "marker": marker }))
    }

    fn history(&self, session_id: &str) -> Vec<Value> {
        match std::fs::read_to_string(history_path(&self.id, session_id)) {
            Ok(text) => text
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect(),
            // The fake `claude` stands in for the real one, so a Claude Code
            // transcript on disk (an imported session) is its history.
            Err(_) if self.id == "claude" => claude_transcript(session_id).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    fn acknowledges_interrupt(&self, agent_id: &str) -> bool {
        !self.uninterruptible.lock().unwrap().contains(agent_id)
    }

    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        mut cancel: watch::Receiver<bool>,
    ) -> BoxFut {
        let provider = self.id.clone();
        let markers = self.markers.clone();
        let uninterruptible = self.uninterruptible.clone();
        let history = self.history(&input.session_id);
        Box::pin(async move {
            let session = input.session_id.clone();
            let history_provider = provider.clone();
            let send = |event: Value| {
                let out = out.clone();
                if event.get("type").and_then(Value::as_str) == Some("timeline") {
                    if let Some(item) = event.get("item") {
                        record_history(&history_provider, &session, item);
                    }
                }
                async move { out.send(ProviderEvent::Stream(event)).await.is_ok() }
            };
            let canceled = |reason: &str| json!({ "type": "turn_canceled", "provider": provider, "reason": reason });
            let prompt = input.prompt.clone();
            let lower = prompt.to_lowercase();
            {
                // Memory survives restarts through the session history.
                let mut markers = markers.lock().unwrap();
                if !markers.contains_key(&input.session_id) {
                    let mut earlier = history.iter().filter_map(|item| {
                        (item.get("type").and_then(Value::as_str) == Some("user_message"))
                            .then(|| item.get("text").and_then(Value::as_str))
                            .flatten()
                            .and_then(remembered_marker)
                    });
                    if let Some(marker) = earlier.next_back() {
                        markers.insert(input.session_id.clone(), marker);
                    }
                }
                if let Some(marker) = remembered_marker(&prompt) {
                    markers.insert(input.session_id.clone(), marker);
                }
            }
            record_history(
                &provider,
                &input.session_id,
                &match &input.message_id {
                    Some(id) => json!({ "type": "user_message", "text": prompt, "messageId": id }),
                    None => json!({ "type": "user_message", "text": prompt }),
                },
            );
            send(json!({ "type": "thread_started", "provider": provider, "sessionId": input.session_id })).await;
            send(json!({ "type": "turn_started", "provider": provider })).await;

            if lower.contains("emit a usage limit") {
                send(json!({ "type": "turn_failed", "provider": provider,
                             "error": "You've hit your usage limit. Try again in 2 hours." }))
                .await;
                return;
            }
            if lower.contains("emit a turn failure") {
                send(json!({ "type": "turn_failed", "provider": provider, "error": "Requested fake provider failure" })).await;
                return;
            }

            if let Some(text) = slash_command_reply(&provider, &prompt) {
                let item = json!({ "type": "assistant_message", "text": text });
                send(json!({ "type": "timeline", "provider": provider, "item": item })).await;
                send(json!({ "type": "turn_completed", "provider": provider,
                             "usage": { "inputTokens": 1, "outputTokens": 1 } }))
                .await;
                return;
            }

            if let Some(items) = scripted_timeline_items(&prompt) {
                let count = items.len();
                for item in items {
                    // `{"type":"wait","ms":80}` spaces rows out, as a model writing does.
                    if item["type"] == "wait" {
                        let ms = item["ms"].as_u64().unwrap_or(0).min(5_000);
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                        continue;
                    }
                    send(json!({ "type": "timeline", "provider": provider, "item": item })).await;
                }
                send(json!({ "type": "turn_completed", "provider": provider,
                             "usage": { "inputTokens": 1, "outputTokens": count } }))
                .await;
                return;
            }

            if lower.contains("keep working") {
                uninterruptible
                    .lock()
                    .unwrap()
                    .insert(input.agent_id.clone());
                tokio::time::sleep(Duration::from_secs(30)).await;
                uninterruptible.lock().unwrap().remove(&input.agent_id);
            }

            if lower.contains("wait for interrupt") {
                let wait = tokio::time::sleep(Duration::from_secs(30));
                tokio::pin!(wait);
                tokio::select! {
                    _ = &mut wait => {}
                    _ = until_canceled(&mut cancel) => {
                        send(canceled("interrupted")).await;
                        return;
                    }
                }
            }

            // The TS load-test mock's `*-stream` models keep a turn running for their duration.
            if let Some(secs) = (provider == "mock")
                .then(|| stream_secs(input.model.as_deref()))
                .flatten()
            {
                let wait = tokio::time::sleep(Duration::from_secs(secs));
                tokio::pin!(wait);
                tokio::select! {
                    _ = &mut wait => {}
                    _ = until_canceled(&mut cancel) => {
                        send(canceled("interrupted")).await;
                        return;
                    }
                }
            }

            // `mock` keeps the generic hooks; the fakes follow the TS tool table.
            let tool = if provider == "mock" {
                if lower.contains("request permission") {
                    Some(tool(
                        "Bash",
                        ("command", "echo mock"),
                        Some(json!({ "stdout": "mock\n" })),
                    ))
                } else {
                    sleep_secs(&lower)
                        .map(|secs| tool("shell", ("command", &format!("sleep {secs}")), None))
                }
            } else {
                build_tool(&provider, &prompt)
            };
            if let Some(tool) = tool {
                let call_id = uuid::Uuid::new_v4().to_string();
                let item = |status: &str, output: Value| {
                    json!({ "type": "timeline", "provider": provider, "item": {
                        "type": "tool_call", "name": tool.name, "callId": call_id, "status": status,
                        "detail": { "type": "unknown", "input": tool.input, "output": output },
                        "error": null,
                    }})
                };
                send(item("running", Value::Null)).await;
                let mode = input.mode_id.clone().unwrap_or_default();
                let policy = input
                    .provider_options
                    .as_ref()
                    .and_then(|o| o.get("approval_policy"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let asks = if provider == "mock" {
                    lower.contains("request permission")
                } else {
                    needs_permission(&mode, &policy, &tool)
                };
                if asks {
                    let (tx, rx) = oneshot::channel();
                    let request = json!({
                        "id": uuid::Uuid::new_v4().to_string(),
                        "provider": provider,
                        "name": tool.name,
                        "kind": "tool",
                        "title": "Permission required",
                        "description": "Test permission request",
                        "input": tool.input,
                    });
                    if out
                        .send(ProviderEvent::Permission { request, reply: tx })
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let answer = tokio::select! {
                        answer = rx => answer.ok(),
                        _ = until_canceled(&mut cancel) => None,
                    };
                    let answer =
                        answer.unwrap_or_else(|| json!({ "behavior": "deny", "interrupt": true }));
                    if answer.get("behavior").and_then(Value::as_str) != Some("allow") {
                        if answer.get("interrupt").and_then(Value::as_bool) == Some(true) {
                            send(canceled("permission denied")).await;
                        } else {
                            send(json!({ "type": "turn_completed", "provider": provider,
                                         "usage": { "inputTokens": 1, "outputTokens": 0 } }))
                            .await;
                        }
                        return;
                    }
                }
                let cmd = tool
                    .input
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if cmd.contains("sleep") {
                    let secs = sleep_secs(cmd).unwrap_or(1);
                    let ms = if provider == "mock" {
                        secs.min(1) * 1000
                    } else {
                        250
                    };
                    let wait = tokio::time::sleep(Duration::from_millis(ms));
                    tokio::pin!(wait);
                    tokio::select! {
                        _ = &mut wait => {}
                        _ = until_canceled(&mut cancel) => {
                            send(canceled("interrupted")).await;
                            return;
                        }
                    }
                }
                apply_side_effects(&tool, &prompt, &input.cwd);
                send(item("completed", tool_output(&tool, &input.cwd))).await;
            }

            let marker = markers.lock().unwrap().get(&input.session_id).cloned();
            let text = assistant_text(&prompt, &input.cwd, marker.as_deref());
            let (a, b) = split_chars(&text, 6);
            send(json!({ "type": "timeline", "provider": provider, "item": { "type": "assistant_message", "text": a } })).await;
            if !b.is_empty() {
                send(json!({ "type": "timeline", "provider": provider, "item": { "type": "assistant_message", "text": b } })).await;
            }
            if *cancel.borrow() {
                send(canceled("interrupted")).await;
                return;
            }
            send(json!({ "type": "turn_completed", "provider": provider,
                         "usage": { "inputTokens": 1, "outputTokens": 1 } }))
            .await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_runs_fake_slash_commands() {
        let names = |p: &str| {
            fake_commands(p)
                .iter()
                .map(|c| c["name"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert!(names("claude").contains(&"rewind".to_string()));
        assert_eq!(names("opencode"), ["help", "context"]);
        assert_eq!(
            slash_command_reply("opencode", "/help").as_deref(),
            Some("FROGG_SKILL_OK")
        );
        assert_eq!(slash_command_reply("opencode", "/nope hi"), None);
        assert_eq!(slash_command_reply("claude", "/help"), None);
    }

    #[tokio::test]
    async fn mock_rewind_validates_target_and_trims_history() {
        let p = MockProvider::new("mock");
        assert_eq!(p.capabilities()["supportsRewindBoth"], true);
        assert_eq!(
            MockProvider::new("claude").capabilities()["supportsRewindBoth"],
            false
        );
        let session = format!("rewind-test-{}", uuid::Uuid::new_v4());
        let _ = std::fs::remove_file(history_path("mock", &session));
        for (id, text) in [("m1", "one"), ("m2", "two")] {
            record_history(
                "mock",
                &session,
                &json!({ "type": "user_message", "text": text, "messageId": id }),
            );
            record_history(
                "mock",
                &session,
                &json!({ "type": "assistant_message", "text": "ok" }),
            );
        }
        let input = TurnInput::default();
        for mode in ["conversation", "files", "both"] {
            assert_eq!(
                p.rewind(&session, "unknown-message", mode, &input).await,
                Err("Mock rewind target unknown-message was not found in session history".into())
            );
        }
        assert_eq!(p.rewind(&session, "m2", "files", &input).await, Ok(()));
        assert_eq!(p.history(&session).len(), 4);
        assert_eq!(
            p.rewind(&session, "m2", "conversation", &input).await,
            Ok(())
        );
        assert_eq!(
            p.history(&session),
            [json!({ "type": "user_message", "text": "one", "messageId": "m1" })]
        );
        assert_eq!(p.rewind(&session, "m1", "both", &input).await, Ok(()));
        let _ = std::fs::remove_file(history_path("mock", &session));
    }

    #[test]
    fn replies_like_the_test_fake() {
        assert_eq!(
            assistant_text("Respond with exactly: PONG", "/", None),
            "PONG"
        );
        assert_eq!(
            assistant_text("Say 'hello world' and nothing else", "/", None),
            "hello world"
        );
        assert_eq!(
            assistant_text("Say 'hello' and nothing else", "/", None),
            "Hello world"
        );
        assert_eq!(assistant_text("stop now", "/", None), "Stopped.");
        assert_eq!(
            assistant_text("what was the marker?", "/", Some("m1")),
            "m1"
        );
        assert_eq!(
            remembered_marker("Please remember this marker: \"abc\"").as_deref(),
            Some("abc")
        );
        assert_eq!(split_chars("héllo world", 2), ("h", "éllo world"));
        assert_eq!(
            create_file_match("Create a file named \"a.txt\" with the content 'hi'"),
            Some(("a.txt".into(), "hi".into()))
        );
        assert_eq!(
            printf_ok_target("run printf \"ok\" > out.txt now").as_deref(),
            Some("out.txt")
        );
        let shell = tool("shell", ("command", "sleep 30"), None);
        assert!(!needs_permission("auto", "", &shell));
        assert!(needs_permission("", "", &shell));
        assert!(!needs_permission("full-access", "", &shell));
    }
}
