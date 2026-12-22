//! The subscription path through Claude Code (`backends/cli.ts`): one persistent `claude`
//! process per Companion session, driven in stream-json mode with the agent SDK's control
//! protocol, exactly as `@anthropic-ai/claude-agent-sdk` drives it. The Companion's tools are
//! an SDK MCP server: the CLI sends `mcp_message` control requests and this module answers
//! them from the same tool host the API path uses. The harness is recycled after six
//! exchanges, after an interruption, and whenever what the user heard differs from what it
//! remembers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{mpsc, oneshot};

use super::backend::{
    needs_repair, render_history, Backend, BoxFut, Event, ToolCall, ToolHost, ToolResult, Turn,
    TurnError, TurnInput,
};
use super::text::SYSTEM_PROMPT;

const SERVER_NAME: &str = "companion";
const TOOL_PREFIX: &str = "mcp__companion__";
/// Matches the API path's tool-round bound.
const MAX_TURNS: u32 = 4;
const WARM_PROMPT: &str =
    "This is the session opening, not the user speaking. Reply with the single word: ready.";
const INIT_TIMEOUT: Duration = Duration::from_secs(60);
const RECYCLE_AFTER: u32 = 6;

#[derive(Clone)]
pub struct CliOptions {
    pub command: String,
    pub model: String,
    pub cwd: PathBuf,
    pub tools: Arc<dyn ToolHost>,
}

/// The command line `ProcessTransport` builds for the Companion's query options.
pub fn cli_args(model: &str) -> Vec<String> {
    [
        "--output-format",
        "stream-json",
        "--verbose",
        "--input-format",
        "stream-json",
        "--max-turns",
        &MAX_TURNS.to_string(),
        "--model",
        model,
        "--tools",
        "",
        "--setting-sources=",
        "--strict-mcp-config",
        "--permission-mode",
        "bypassPermissions",
        "--allow-dangerously-skip-permissions",
        "--include-partial-messages",
        "--no-session-persistence",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

enum Msg {
    Event(Event),
    Settled(Option<TurnError>),
}

/// The result message's verdict (`toCliTurnError`): the CLI reports API failures inside a
/// successful transcript, so the status is the only signal.
fn result_error(message: &Value) -> Option<TurnError> {
    let subtype = message.get("subtype").and_then(Value::as_str).unwrap_or("");
    let is_error = message.get("is_error") == Some(&json!(true));
    if subtype == "success" && !is_error {
        return None;
    }
    let status = if subtype == "success" {
        message
            .get("api_error_status")
            .and_then(Value::as_u64)
            .map(|s| s as u16)
    } else {
        None
    };
    let detail = if subtype == "success" {
        message
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    } else {
        subtype.to_string()
    };
    Some(match status {
        Some(401 | 403) => TurnError::new("authentication", detail, status),
        Some(429) => TurnError::new("rate_limit", detail, status),
        _ => TurnError::new("api", detail, status),
    })
}

/// The SDK MCP server's side of one JSON-RPC message.
async fn mcp_reply(tools: &Arc<dyn ToolHost>, message: &Value) -> Value {
    let Some(id) = message.get("id").cloned() else {
        // A notification: the SDK answers with an empty result.
        return json!({ "jsonrpc": "2.0", "result": {}, "id": 0 });
    };
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let params = message.get("params").cloned().unwrap_or(json!({}));
    let result = match method {
        "initialize" => json!({
            "protocolVersion": params.get("protocolVersion").cloned().unwrap_or(json!("2025-06-18")),
            "capabilities": { "tools": { "listChanged": true } },
            "serverInfo": { "name": SERVER_NAME, "version": "1.0.0" },
        }),
        "tools/list" => json!({ "tools": tools.specs().iter().map(|t| json!({
            "name": t.name, "description": t.description, "inputSchema": t.input_schema,
        })).collect::<Vec<_>>() }),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match tools.invoke(name, args).await {
                Ok(text) => json!({ "content": [{ "type": "text", "text": text }] }),
                Err(text) => {
                    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
                }
            }
        }
        "ping" => json!({}),
        _ => {
            return json!({ "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") } })
        }
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// One `claude` process.
struct Session {
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    child: tokio::sync::Mutex<Child>,
    active: Mutex<Option<mpsc::UnboundedSender<Msg>>>,
    pending: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    failure: Mutex<Option<TurnError>>,
}

impl Session {
    async fn spawn(options: &CliOptions) -> Result<Arc<Self>, String> {
        let mut command = crate::command::tool(&options.command);
        crate::command::args(&mut command, cli_args(&options.model));
        command
            .current_dir(&options.cwd)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_AUTH_TOKEN")
            .env_remove("ANTHROPIC_BASE_URL")
            .env_remove("NODE_OPTIONS")
            .env("CLAUDE_CODE_ENTRYPOINT", "sdk-ts")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|e| format!("Could not start {}: {e}", options.command))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let session = Arc::new(Self {
            stdin: tokio::sync::Mutex::new(stdin),
            child: tokio::sync::Mutex::new(child),
            active: Mutex::new(None),
            pending: Mutex::default(),
            failure: Mutex::new(None),
        });
        let reader = session.clone();
        let tools = options.tools.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(message) = serde_json::from_str::<Value>(&line) {
                    reader.route(message, &tools);
                }
            }
            let failure = TurnError::new("connection", "The Claude Code session ended", None);
            *reader.failure.lock().unwrap() = Some(failure.clone());
            reader.settle(Some(failure));
            reader.pending.lock().unwrap().clear();
        });
        let init = json!({
            "subtype": "initialize",
            "sdkMcpServers": [SERVER_NAME],
            "systemPrompt": [SYSTEM_PROMPT],
            "skills": [],
        });
        session.control(init, INIT_TIMEOUT).await?;
        Ok(session)
    }

    async fn write(&self, message: &Value) -> Result<(), String> {
        let mut slot = self.stdin.lock().await;
        let stdin = slot.as_mut().ok_or("The Claude Code session is closed")?;
        let line = format!("{message}\n");
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())
    }

    /// A control request and its response, `subtype: "error"` as Err.
    async fn control(&self, request: Value, timeout: Duration) -> Result<Value, String> {
        let id = uuid::Uuid::new_v4().simple().to_string()[..13].to_string();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        self.write(&json!({ "type": "control_request", "request_id": id, "request": request }))
            .await?;
        let response = tokio::time::timeout(timeout, rx)
            .await
            .map_err(|_| "The Claude Code session did not answer".to_string())?
            .map_err(|_| "The Claude Code session ended".to_string())?;
        if response.get("subtype") == Some(&json!("error")) {
            return Err(response
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("control request failed")
                .to_string());
        }
        Ok(response.get("response").cloned().unwrap_or(Value::Null))
    }

    fn emit(&self, event: Event) {
        if let Some(tx) = self.active.lock().unwrap().as_ref() {
            let _ = tx.send(Msg::Event(event));
        }
    }

    fn settle(&self, error: Option<TurnError>) {
        if let Some(tx) = self.active.lock().unwrap().take() {
            let _ = tx.send(Msg::Settled(error));
        }
    }

    fn route(self: &Arc<Self>, message: Value, tools: &Arc<dyn ToolHost>) {
        match message.get("type").and_then(Value::as_str).unwrap_or("") {
            "control_request" => {
                let this = self.clone();
                let tools = tools.clone();
                tokio::spawn(async move {
                    let id = message.get("request_id").cloned().unwrap_or(Value::Null);
                    let request = message.get("request").cloned().unwrap_or(json!({}));
                    let response = if request.get("subtype") == Some(&json!("mcp_message")) {
                        let reply =
                            mcp_reply(&tools, request.get("message").unwrap_or(&Value::Null)).await;
                        json!({ "subtype": "success", "request_id": id, "response": { "mcp_response": reply } })
                    } else {
                        json!({ "subtype": "error", "request_id": id,
                                "error": format!("Unsupported control request {}", request.get("subtype").unwrap_or(&Value::Null)) })
                    };
                    let _ = this
                        .write(&json!({ "type": "control_response", "response": response }))
                        .await;
                });
            }
            "control_response" => {
                let response = message.get("response").cloned().unwrap_or(json!({}));
                let id = response
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(tx) = self.pending.lock().unwrap().remove(&id) {
                    let _ = tx.send(response);
                }
            }
            "stream_event" => {
                if !message.get("parent_tool_use_id").is_none_or(Value::is_null) {
                    return;
                }
                let event = message.get("event").cloned().unwrap_or(json!({}));
                let kind = event.get("type").and_then(Value::as_str);
                if kind == Some("content_block_start")
                    && event.pointer("/content_block/type") == Some(&json!("tool_use"))
                {
                    let name = event
                        .pointer("/content_block/name")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    self.emit(Event::ToolStarted(name.replace(TOOL_PREFIX, "")));
                }
                if kind == Some("content_block_delta")
                    && event.pointer("/delta/type") == Some(&json!("text_delta"))
                {
                    let text = event
                        .pointer("/delta/text")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    self.emit(Event::TextDelta(text.to_string()));
                }
            }
            "result" => self.settle(result_error(&message)),
            _ => {}
        }
    }

    /// Opens a turn: the user message goes in, its events come out until the result.
    async fn speak(&self, text: &str) -> Result<mpsc::UnboundedReceiver<Msg>, TurnError> {
        if let Some(failure) = self.failure.lock().unwrap().clone() {
            return Err(failure);
        }
        let (tx, rx) = mpsc::unbounded_channel();
        *self.active.lock().unwrap() = Some(tx);
        let message = json!({ "type": "user", "parent_tool_use_id": null,
                              "message": { "role": "user", "content": text } });
        self.write(&message)
            .await
            .map_err(|e| TurnError::new("connection", e, None))?;
        Ok(rx)
    }

    async fn interrupt(&self) {
        let _ = self
            .control(json!({ "subtype": "interrupt" }), Duration::from_secs(2))
            .await;
    }

    async fn close(&self) {
        self.active.lock().unwrap().take();
        self.stdin.lock().await.take();
        let mut child = self.child.lock().await;
        if tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    }
}

#[derive(Default)]
struct Recycler {
    current: Option<Arc<Session>>,
    turns: u32,
    previous_reply: Option<String>,
    interrupted: bool,
    closed: bool,
}

pub struct CliBackend {
    options: CliOptions,
    state: tokio::sync::Mutex<Recycler>,
}

impl CliBackend {
    pub fn new(options: CliOptions) -> Self {
        Self {
            options,
            state: tokio::sync::Mutex::new(Recycler::default()),
        }
    }

    async fn session(&self, state: &mut Recycler) -> Result<Arc<Session>, String> {
        if state.closed {
            return Err("Companion backend closed".into());
        }
        if let Some(s) = &state.current {
            return Ok(s.clone());
        }
        let session = Session::spawn(&self.options).await?;
        state.current = Some(session.clone());
        Ok(session)
    }
}

impl Backend for CliBackend {
    fn kind(&self) -> &'static str {
        "cli"
    }

    fn warm(&self) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async move {
            let started = std::time::Instant::now();
            let session = {
                let mut state = self.state.lock().await;
                self.session(&mut state).await?
            };
            let mut rx = session.speak(WARM_PROMPT).await.map_err(|e| e.message)?;
            while let Some(msg) = rx.recv().await {
                if let Msg::Settled(error) = msg {
                    if let Some(e) = error {
                        return Err(e.message);
                    }
                    break;
                }
            }
            tracing::info!(
                elapsed_ms = started.elapsed().as_millis() as u64,
                "Companion CLI session warmed"
            );
            Ok(())
        })
    }

    fn begin_turn(&self, input: TurnInput) -> Box<dyn Turn + '_> {
        Box::new(CliTurn {
            backend: self,
            input,
        })
    }

    fn close(&self) -> BoxFut<'_, ()> {
        Box::pin(async move {
            let current = {
                let mut state = self.state.lock().await;
                state.closed = true;
                state.current.take()
            };
            if let Some(session) = current {
                session.close().await;
            }
        })
    }
}

struct CliTurn<'b> {
    backend: &'b CliBackend,
    input: TurnInput,
}

impl Turn for CliTurn<'_> {
    fn respond<'a>(
        &'a mut self,
        results: Vec<ToolResult>,
        events: &'a mpsc::UnboundedSender<Event>,
    ) -> BoxFut<'a, Result<Vec<ToolCall>, TurnError>> {
        Box::pin(async move {
            if !results.is_empty() {
                return Err(TurnError::new(
                    "api",
                    "The CLI backend runs its own tool loop and never asks for tool results",
                    None,
                ));
            }
            let mut state = self.backend.state.lock().await;
            let repair = needs_repair(state.previous_reply.as_deref(), &self.input.history);
            if state.current.is_some()
                && (state.interrupted || state.turns >= RECYCLE_AFTER || repair)
            {
                if let Some(old) = state.current.take() {
                    old.close().await;
                }
                state.turns = 0;
            }
            let session = self
                .backend
                .session(&mut state)
                .await
                .map_err(|e| TurnError::new("connection", e, None))?;
            let context = if state.turns == 0 {
                render_history(&self.input.history)
            } else {
                String::new()
            };
            let text = if context.is_empty() {
                self.input.text.clone()
            } else {
                format!("Conversation so far:\n{context}\n\n{}", self.input.text)
            };
            let abort = self.input.abort.clone();
            let mut reply = String::new();
            let mut completed = false;
            let outcome = async {
                if abort.aborted() {
                    return Ok(());
                }
                let mut rx = session.speak(&text).await?;
                loop {
                    tokio::select! {
                        msg = rx.recv() => match msg {
                            Some(Msg::Event(event)) => {
                                if let Event::TextDelta(t) = &event {
                                    reply.push_str(t);
                                }
                                let _ = events.send(event);
                            }
                            Some(Msg::Settled(None)) | None => {
                                completed = true;
                                return Ok(());
                            }
                            Some(Msg::Settled(Some(error))) => return Err(error),
                        },
                        () = abort.wait() => {
                            session.active.lock().unwrap().take();
                            session.interrupt().await;
                            return Ok(());
                        }
                    }
                }
            }
            .await;
            state.turns += 1;
            state.previous_reply = Some(reply);
            state.interrupted = !completed || abort.aborted();
            outcome.map(|()| Vec::new())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::companion::backend::Abort;
    use crate::companion::orchestrator::tests::EchoTools;

    /// A stand-in `claude`: answers initialize, round-trips one MCP tool call through the
    /// control channel, streams text and a result, and logs what it received.
    const FAKE_CLI: &str = r#"
const readline = require("node:readline");
const fs = require("node:fs");
const log = process.env.FAKE_LOG;
const out = (m) => process.stdout.write(JSON.stringify(m) + "\n");
let turn = 0;
const waiting = new Map();
readline.createInterface({ input: process.stdin }).on("line", (line) => {
  fs.appendFileSync(log, line + "\n");
  const m = JSON.parse(line);
  if (m.type === "control_request" && m.request.subtype === "initialize") {
    out({ type: "control_response", response: { subtype: "success", request_id: m.request_id, response: {} } });
  } else if (m.type === "control_request" && m.request.subtype === "interrupt") {
    out({ type: "control_response", response: { subtype: "success", request_id: m.request_id, response: {} } });
  } else if (m.type === "control_response") {
    const done = waiting.get(m.response.request_id);
    if (done) done(m.response.response.mcp_response);
  } else if (m.type === "user") {
    turn += 1;
    const text = (t) => out({ type: "stream_event", parent_tool_use_id: null,
      event: { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: t } } });
    if (turn === 1) { text("ready"); out({ type: "result", subtype: "success", is_error: false }); return; }
    if (turn === 2) {
      out({ type: "stream_event", parent_tool_use_id: null, event: { type: "content_block_start", index: 1,
        content_block: { type: "tool_use", id: "t1", name: "mcp__companion__get_agent_status", input: {} } } });
      waiting.set("mcp-1", (reply) => {
        text("It is " + JSON.parse(reply.result.content[0].text).status + ".");
        out({ type: "result", subtype: "success", is_error: false });
      });
      out({ type: "control_request", request_id: "mcp-1", request: { subtype: "mcp_message", server_name: "companion",
        message: { jsonrpc: "2.0", id: 7, method: "tools/call", params: { name: "get_agent_status", arguments: { agentId: "a1" } } } } });
      return;
    }
    out({ type: "result", subtype: "success", is_error: true, api_error_status: 429, result: "rate limited" });
  }
});
"#;

    fn node() -> Option<String> {
        std::process::Command::new("node")
            .arg("--version")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|_| "node".to_string())
    }

    #[tokio::test]
    async fn drives_the_cli_over_the_sdk_control_protocol() {
        let Some(_) = node() else {
            eprintln!("node not found; skipping");
            return;
        };
        let dir = std::env::temp_dir().join(format!("companion-cli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-claude.js");
        std::fs::write(&script, FAKE_CLI).unwrap();
        let wrapper = dir.join("claude");
        std::fs::write(
            &wrapper,
            format!("#!/bin/sh\nexec node {} \"$@\"\n", script.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let log = dir.join("stdin.log");
        std::env::set_var("FAKE_LOG", &log);
        let tools = Arc::new(EchoTools::default());
        let backend = CliBackend::new(CliOptions {
            command: wrapper.to_string_lossy().into_owned(),
            model: "claude-haiku-4-5".into(),
            cwd: dir.clone(),
            tools: tools.clone(),
        });
        backend.warm().await.unwrap();

        let mut turn = backend.begin_turn(TurnInput {
            text: "status?".into(),
            history: vec![
                ("user".into(), "hi".into()),
                ("assistant".into(), "Hello.".into()),
            ],
            abort: Abort::new(),
        });
        let (tx, mut rx) = mpsc::unbounded_channel();
        assert!(turn.respond(vec![], &tx).await.unwrap().is_empty());
        drop(turn);
        drop(tx);
        let mut seen = Vec::new();
        while let Some(e) = rx.recv().await {
            seen.push(e);
        }
        assert_eq!(
            seen,
            vec![
                Event::ToolStarted("get_agent_status".into()),
                Event::TextDelta("It is running.".into())
            ]
        );
        assert_eq!(
            *tools.calls.lock().unwrap(),
            vec![json!({ "agentId": "a1" })]
        );

        // The CLI reports API failures inside a result; the status picks the reason.
        // The history ends in what the harness said, so the same process takes the turn.
        let mut turn = backend.begin_turn(TurnInput {
            text: "again".into(),
            history: vec![("assistant".into(), "It is running.".into())],
            abort: Abort::new(),
        });
        let (tx, _rx) = mpsc::unbounded_channel();
        let error = turn.respond(vec![], &tx).await.unwrap_err();
        assert_eq!((error.reason, error.status), ("rate_limit", Some(429)));
        drop(turn);
        backend.close().await;

        let sent: Vec<Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(sent[0]["request"]["subtype"], "initialize");
        assert_eq!(sent[0]["request"]["sdkMcpServers"], json!(["companion"]));
        assert_eq!(sent[0]["request"]["systemPrompt"][0], SYSTEM_PROMPT);
        assert_eq!(sent[1]["message"]["content"], WARM_PROMPT);
        // Warm-up does not count as an exchange: the first turn recaps the history.
        assert_eq!(
            sent[2]["message"]["content"],
            "Conversation so far:\nuser: hi\nassistant: Hello.\n\nstatus?"
        );
        assert_eq!(sent.last().unwrap()["message"]["content"], "again");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn result_verdicts() {
        assert_eq!(
            result_error(&json!({ "subtype": "success", "is_error": false })),
            None
        );
        let auth = result_error(&json!({ "subtype": "success", "is_error": true, "api_error_status": 401, "result": "x" })).unwrap();
        assert_eq!(auth.reason, "authentication");
        let other = result_error(&json!({ "subtype": "error_max_turns" })).unwrap();
        assert_eq!(
            (other.reason, other.message.as_str()),
            ("api", "error_max_turns")
        );
    }
}
