//! The Codex subscription path (`backends/codex.ts`) and the experimental Codex native voice
//! transport (`native-voice.ts`): a dedicated `codex app-server` per Companion session, the
//! Companion's tools declared as `dynamicTools` and answered from `item/tool/call`. Workers
//! and their permissions stay in the agents hub.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, OnceCell};

use super::backend::{
    needs_repair, render_history, Backend, BoxFut, Event, ToolCall, ToolHost, ToolResult, Turn,
    TurnError, TurnInput,
};
use super::text::SYSTEM_PROMPT;
use crate::agents::rpc::{Incoming, Launch, RpcProcess};

const TURN_TIMEOUT: Duration = Duration::from_secs(60);
const RECYCLE_AFTER: u32 = 6;

#[derive(Clone)]
pub struct CodexOptions {
    pub command: String,
    pub args: Vec<String>,
    pub model: String,
    pub cwd: PathBuf,
    pub tools: Arc<dyn ToolHost>,
}

impl CodexOptions {
    pub fn new(model: String, cwd: PathBuf, tools: Arc<dyn ToolHost>) -> Self {
        let launch = crate::agents::codex::CodexLaunch::from_env();
        Self {
            command: launch.command,
            args: vec!["app-server".into()],
            model,
            cwd,
            tools,
        }
    }
}

/// `companionCodexThreadParams`.
pub fn thread_params(options: &CodexOptions) -> Value {
    json!({
        "model": options.model,
        "cwd": options.cwd.to_string_lossy(),
        "ephemeral": true,
        "approvalPolicy": "never",
        "sandbox": "read-only",
        "config": {
            "model_reasoning_effort": "low",
            "web_search": "disabled",
            "mcp_servers": {},
            "features.shell_tool": false,
            "features.unified_exec": false,
            "features.apps": false,
            "features.plugins": false,
            "features.browser_use": false,
            "features.computer_use": false,
            "features.multi_agent": false,
            "features.image_generation": false,
            "features.view_image": false,
            "features.skip_host_skill_discovery": true,
        },
        "baseInstructions": format!("{SYSTEM_PROMPT}\nUse only the supplied Companion tools. Delegate all project work. Do not run shell commands or edit files yourself."),
        "dynamicTools": options.tools.specs().iter().map(|t| json!({
            "name": t.name, "description": t.description, "inputSchema": t.input_schema,
        })).collect::<Vec<_>>(),
    })
}

/// What the client's router hands the active consumer.
pub enum Note {
    /// A notification `(method, params)`.
    Notify(String, Value),
    /// A tool the model just called.
    Tool(String),
    /// The app-server exited.
    Exit(String),
}

/// One `codex app-server` with the Companion's tools installed (`openCompanionCodex` and
/// `installCompanionCodexTools`).
pub struct CodexClient {
    rpc: Arc<RpcProcess>,
    route: Mutex<Option<mpsc::UnboundedSender<Note>>>,
    calls: Mutex<HashMap<String, Arc<OnceCell<Value>>>>,
}

impl CodexClient {
    pub async fn open(options: &CodexOptions) -> Result<Arc<Self>, TurnError> {
        let launch = Launch {
            command: options.command.clone(),
            args: options.args.clone(),
            cwd: options.cwd.clone(),
            // Node unsets it; an empty key is the closest a child launch here can get.
            env: vec![("OPENAI_API_KEY".into(), String::new())],
            tagged: false,
            own: false,
        };
        let connection = |e: String| TurnError::new("connection", e, None);
        let (rpc, mut incoming) =
            RpcProcess::spawn(&launch).map_err(|e| connection(e.to_string()))?;
        let client = Arc::new(Self {
            rpc: rpc.clone(),
            route: Mutex::new(None),
            calls: Mutex::default(),
        });
        let router = client.clone();
        let tools = options.tools.clone();
        tokio::spawn(async move {
            while let Some(message) = incoming.recv().await {
                match message {
                    Incoming::Request { id, method, params } if method == "item/tool/call" => {
                        let (router, tools) = (router.clone(), tools.clone());
                        tokio::spawn(async move {
                            let result = router.tool_call(&tools, &params).await;
                            let _ = router.rpc.respond(id, result).await;
                        });
                    }
                    Incoming::Request { id, method, .. } => {
                        let _ = router
                            .rpc
                            .respond_error(id, -32601, &format!("Unsupported request {method}"))
                            .await;
                    }
                    Incoming::Notification { method, params } => {
                        router.send(Note::Notify(method, params));
                    }
                    Incoming::Exit { status, .. } => {
                        router.send(Note::Exit(format!("Codex exited ({status})")));
                        return;
                    }
                }
            }
        });
        let opened = async {
            client
                .rpc
                .request(
                    "initialize",
                    json!({ "clientInfo": { "name": "frogg_companion", "version": "1.0.0" },
                            "capabilities": { "experimentalApi": true } }),
                    Some(Duration::from_secs(10)),
                )
                .await
                .map_err(connection)?;
            client
                .rpc
                .notify("initialized", json!({}))
                .await
                .map_err(connection)?;
            let account = client
                .rpc
                .request("account/read", json!({}), Some(Duration::from_secs(10)))
                .await
                .map_err(connection)?;
            if account.pointer("/account/type").and_then(Value::as_str) != Some("chatgpt") {
                return Err(TurnError::new(
                    "authentication",
                    "Sign in to Codex with ChatGPT to use subscription Companion.",
                    None,
                ));
            }
            Ok(())
        }
        .await;
        if let Err(e) = opened {
            client.rpc.kill().await;
            return Err(e);
        }
        Ok(client)
    }

    fn send(&self, note: Note) {
        if let Some(tx) = self.route.lock().unwrap().as_ref() {
            let _ = tx.send(note);
        }
    }

    /// Routes this client's notifications and tool announcements to one consumer.
    pub fn listen(&self) -> mpsc::UnboundedReceiver<Note> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.route.lock().unwrap() = Some(tx);
        rx
    }

    /// A repeated `callId` returns the first answer instead of running the tool twice.
    async fn tool_call(&self, tools: &Arc<dyn ToolHost>, params: &Value) -> Value {
        let s = |k: &str| {
            params
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let (tool, call_id) = (s("tool"), s("callId"));
        let cell = self
            .calls
            .lock()
            .unwrap()
            .entry(call_id)
            .or_default()
            .clone();
        cell.get_or_init(|| async {
            self.send(Note::Tool(tool.clone()));
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            let (success, text) = match tools.invoke(&tool, args).await {
                Ok(t) => (true, t),
                Err(t) => (false, t),
            };
            json!({ "success": success, "contentItems": [{ "type": "inputText", "text": text }] })
        })
        .await
        .clone()
    }

    pub async fn request(&self, method: &str, params: Value, secs: u64) -> Result<Value, String> {
        self.rpc
            .request(method, params, Some(Duration::from_secs(secs)))
            .await
    }

    pub async fn start_thread(&self, options: &CodexOptions) -> Result<String, String> {
        let reply = self
            .request("thread/start", thread_params(options), 20)
            .await?;
        reply
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "thread/start returned no thread".to_string())
    }

    pub async fn dispose(&self) {
        self.route.lock().unwrap().take();
        self.rpc.kill().await;
    }
}

#[derive(Default)]
struct State {
    client: Option<Arc<CodexClient>>,
    thread: Option<String>,
    exchanges: u32,
    previous_reply: Option<String>,
    interrupted: bool,
    closed: bool,
}

pub struct CodexBackend {
    options: CodexOptions,
    state: tokio::sync::Mutex<State>,
}

impl CodexBackend {
    pub fn new(options: CodexOptions) -> Self {
        Self {
            options,
            state: tokio::sync::Mutex::new(State::default()),
        }
    }

    async fn ready(&self, state: &mut State) -> Result<Arc<CodexClient>, TurnError> {
        if state.closed {
            return Err(TurnError::new("connection", "Companion closed", None));
        }
        if let Some(c) = &state.client {
            return Ok(c.clone());
        }
        let client = CodexClient::open(&self.options).await?;
        let thread = client
            .start_thread(&self.options)
            .await
            .map_err(|e| TurnError::new("connection", e, None))?;
        state.client = Some(client.clone());
        state.thread = Some(thread);
        Ok(client)
    }
}

impl Backend for CodexBackend {
    fn kind(&self) -> &'static str {
        "codex"
    }
    fn warm(&self) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async move {
            let mut state = self.state.lock().await;
            self.ready(&mut state)
                .await
                .map(|_| ())
                .map_err(|e| e.message)
        })
    }
    fn begin_turn(&self, input: TurnInput) -> Box<dyn Turn + '_> {
        Box::new(CodexTurn {
            backend: self,
            input,
        })
    }
    fn close(&self) -> BoxFut<'_, ()> {
        Box::pin(async move {
            let client = {
                let mut state = self.state.lock().await;
                state.closed = true;
                state.client.take()
            };
            if let Some(c) = client {
                c.dispose().await;
            }
        })
    }
}

struct CodexTurn<'b> {
    backend: &'b CodexBackend,
    input: TurnInput,
}

impl Turn for CodexTurn<'_> {
    fn respond<'a>(
        &'a mut self,
        _results: Vec<ToolResult>,
        events: &'a mpsc::UnboundedSender<Event>,
    ) -> BoxFut<'a, Result<Vec<ToolCall>, TurnError>> {
        Box::pin(async move {
            let mut state = self.backend.state.lock().await;
            let rpc = self.backend.ready(&mut state).await?;
            let abort = self.input.abort.clone();
            if abort.aborted() {
                return Ok(Vec::new());
            }
            let repair = needs_repair(state.previous_reply.as_deref(), &self.input.history);
            if let Some(old) = state.thread.clone() {
                if state.exchanges >= RECYCLE_AFTER || state.interrupted || repair {
                    let _ = rpc
                        .request("thread/unsubscribe", json!({ "threadId": old }), 2)
                        .await;
                    state.thread = None;
                    state.exchanges = 0;
                }
            }
            if state.thread.is_none() {
                state.thread = Some(
                    rpc.start_thread(&self.backend.options)
                        .await
                        .map_err(|e| TurnError::new("connection", e, None))?,
                );
            }
            let thread = state.thread.clone().unwrap_or_default();
            let mut notes = rpc.listen();
            let context = if state.exchanges == 0 {
                render_history(&self.input.history)
            } else {
                String::new()
            };
            let mut reply = String::new();
            let mut turn_id: Option<String> = None;
            let outcome: Result<(), TurnError> = async {
                rpc.request(
                    "turn/start",
                    json!({ "threadId": thread,
                            "input": [{ "type": "text", "text": format!("{context}\n{}", self.input.text) }] }),
                    20,
                )
                .await
                .map_err(|e| TurnError::new("connection", e, None))?;
                let deadline = tokio::time::sleep(TURN_TIMEOUT);
                tokio::pin!(deadline);
                loop {
                    tokio::select! {
                        note = notes.recv() => match note {
                            Some(Note::Tool(name)) => { let _ = events.send(Event::ToolStarted(name)); }
                            Some(Note::Notify(method, params)) => {
                                if params.get("threadId").and_then(Value::as_str) != Some(thread.as_str()) {
                                    continue;
                                }
                                match method.as_str() {
                                    "turn/started" => {
                                        turn_id = params.pointer("/turn/id").and_then(Value::as_str).map(str::to_owned);
                                    }
                                    "item/agentMessage/delta" => {
                                        if let Some(d) = params.get("delta").and_then(Value::as_str) {
                                            reply.push_str(d);
                                            let _ = events.send(Event::TextDelta(d.to_string()));
                                        }
                                    }
                                    "turn/completed" => {
                                        if params.pointer("/turn/status").and_then(Value::as_str) == Some("failed") {
                                            return Err(TurnError::new("api", "Codex turn failed", None));
                                        }
                                        return Ok(());
                                    }
                                    _ => {}
                                }
                            }
                            Some(Note::Exit(e)) => return Err(TurnError::new("connection", e, None)),
                            None => return Err(TurnError::new("connection", "Codex closed", None)),
                        },
                        () = abort.wait() => return Ok(()),
                        () = &mut deadline => return Err(TurnError::new("connection", "Codex turn timed out", None)),
                    }
                }
            }
            .await;
            if outcome.is_err() || abort.aborted() {
                if let Some(turn) = &turn_id {
                    let _ = rpc
                        .request(
                            "turn/interrupt",
                            json!({ "threadId": thread, "turnId": turn }),
                            2,
                        )
                        .await;
                }
            }
            rpc.route.lock().unwrap().take();
            state.exchanges += 1;
            state.previous_reply = Some(reply);
            state.interrupted = abort.aborted();
            match outcome {
                Err(e) if !abort.aborted() => Err(e),
                _ => Ok(Vec::new()),
            }
        })
    }
}

/// The experimental Codex realtime voice (`native-voice.ts`): WebRTC negotiated through the
/// app-server, transcripts reported back, settled job results appended as speech.
pub enum VoiceEvent {
    Transcript {
        role: String,
        text: String,
        is_final: bool,
    },
    Error(String),
}

pub struct NativeVoice {
    client: Arc<CodexClient>,
    thread: String,
}

const VOICE_PROMPT: &str = "You are Companion, a concise voice assistant for coding and other tasks. Keep conversing while work runs. Delegate tasks, status checks and permissions to your backing agent. Speak returned results. Never claim work succeeded before a tool confirms it. When asked to end the conversation, delegate to end_conversation.\n";

impl NativeVoice {
    /// Negotiates the call; the SDP answer comes back with the voice and its event feed.
    pub async fn start(
        options: &CodexOptions,
        instructions: &str,
        sdp: &str,
    ) -> Result<(Self, String, mpsc::UnboundedReceiver<VoiceEvent>), String> {
        let client = CodexClient::open(options).await.map_err(|e| e.message)?;
        let started = async {
            let thread = client.start_thread(options).await?;
            let mut notes = client.listen();
            let (tx, rx) = mpsc::unbounded_channel();
            let request = client.request(
                "thread/realtime/start",
                json!({
                    "threadId": thread, "version": "v3", "outputModality": "audio",
                    "transport": { "type": "webrtc", "sdp": sdp },
                    "includeStartupContext": false, "clientManagedHandoffs": false,
                    "codexResponseHandoffMode": "commentary",
                    "prompt": format!("{VOICE_PROMPT}{instructions}"),
                }),
                20,
            );
            tokio::pin!(request);
            let mut requested = false;
            let answer = tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    tokio::select! {
                        r = &mut request, if !requested => { requested = true; r?; }
                        note = notes.recv() => match note {
                            Some(Note::Notify(method, params)) => {
                                if params.get("threadId").and_then(Value::as_str) != Some(thread.as_str()) { continue; }
                                if method == "thread/realtime/sdp" {
                                    if let Some(sdp) = params.get("sdp").and_then(Value::as_str) { return Ok(sdp.to_string()); }
                                }
                                if method == "thread/realtime/error" {
                                    return Err("Codex native voice is unavailable for this account or CLI version.".to_string());
                                }
                            }
                            Some(Note::Exit(e)) => return Err(e),
                            None => return Err("Codex closed".to_string()),
                            Some(Note::Tool(_)) => {}
                        },
                    }
                }
            })
            .await
            .map_err(|_| "Codex native voice negotiation timed out".to_string())??;
            tokio::spawn(forward_voice(notes, thread.clone(), tx));
            Ok::<_, String>((thread, answer, rx))
        }
        .await;
        match started {
            Ok((thread, answer, rx)) => Ok((Self { client, thread }, answer, rx)),
            Err(e) => {
                client.dispose().await;
                Err(e)
            }
        }
    }

    pub async fn append_speech(&self, text: &str) -> Result<(), String> {
        self.client
            .request(
                "thread/realtime/appendSpeech",
                json!({ "threadId": self.thread, "text": text }),
                10,
            )
            .await
            .map(|_| ())
    }

    pub async fn close(&self) {
        let _ = self
            .client
            .request(
                "thread/realtime/stop",
                json!({ "threadId": self.thread }),
                2,
            )
            .await;
        self.client.dispose().await;
    }
}

/// Transcript deltas accumulate per role; `done` reports the full line.
async fn forward_voice(
    mut notes: mpsc::UnboundedReceiver<Note>,
    thread: String,
    tx: mpsc::UnboundedSender<VoiceEvent>,
) {
    let mut lines: HashMap<String, String> = HashMap::new();
    while let Some(note) = notes.recv().await {
        let (method, params) = match note {
            Note::Notify(m, p) => (m, p),
            Note::Exit(e) => {
                let _ = tx.send(VoiceEvent::Error(e));
                return;
            }
            Note::Tool(_) => continue,
        };
        if params.get("threadId").and_then(Value::as_str) != Some(thread.as_str()) {
            continue;
        }
        let role = params.get("role").and_then(Value::as_str).unwrap_or("");
        match method.as_str() {
            "thread/realtime/error" => {
                let _ = tx.send(VoiceEvent::Error(
                    "Codex native voice is unavailable for this account or CLI version.".into(),
                ));
            }
            "thread/realtime/transcript/delta" if !role.is_empty() => {
                let line = lines.entry(role.to_string()).or_default();
                line.push_str(params.get("delta").and_then(Value::as_str).unwrap_or(""));
                let _ = tx.send(VoiceEvent::Transcript {
                    role: role.into(),
                    text: line.clone(),
                    is_final: false,
                });
            }
            "thread/realtime/transcript/done" if !role.is_empty() => {
                let line = lines.remove(role).unwrap_or_default();
                let text = params
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or(line);
                let _ = tx.send(VoiceEvent::Transcript {
                    role: role.into(),
                    text,
                    is_final: true,
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::companion::backend::Abort;
    use crate::companion::orchestrator::tests::EchoTools;

    /// A stand-in `codex app-server` (no `jsonrpc` tag, as Codex): ChatGPT account, one
    /// thread, a turn that calls a dynamic tool and streams the answer.
    const FAKE_CODEX: &str = r#"
const readline = require("node:readline");
const out = (m) => process.stdout.write(JSON.stringify(m) + "\n");
let threads = 0;
const pending = new Map();
readline.createInterface({ input: process.stdin }).on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize") return out({ id: m.id, result: {} });
  if (m.method === "account/read") return out({ id: m.id, result: { account: { type: "chatgpt" } } });
  if (m.method === "thread/start") {
    threads += 1;
    return out({ id: m.id, result: { thread: { id: "th-" + threads, tools: m.params.dynamicTools.length } } });
  }
  if (m.method === "turn/start") {
    const threadId = m.params.threadId;
    out({ id: m.id, result: {} });
    out({ method: "turn/started", params: { threadId, turn: { id: "turn-1", status: "inProgress" } } });
    pending.set(900, () => {
      out({ method: "item/agentMessage/delta", params: { threadId, delta: "It is running." } });
      out({ method: "turn/completed", params: { threadId, turn: { id: "turn-1", status: "completed" } } });
    });
    out({ id: 900, method: "item/tool/call", params: { threadId, tool: "get_agent_status", callId: "c1", arguments: { agentId: "a1" } } });
    return;
  }
  if (m.id !== undefined && m.result !== undefined && pending.has(m.id)) { pending.get(m.id)(); return; }
  if (m.id !== undefined) out({ id: m.id, result: {} });
});
"#;

    #[tokio::test]
    async fn drives_the_app_server_with_dynamic_tools() {
        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = std::env::temp_dir().join(format!("companion-codex-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-codex.js");
        std::fs::write(&script, FAKE_CODEX).unwrap();
        let tools = Arc::new(EchoTools::default());
        let options = CodexOptions {
            command: "node".into(),
            args: vec![script.to_string_lossy().into_owned()],
            model: "gpt-5.6-luna".into(),
            cwd: dir.clone(),
            tools: tools.clone(),
        };
        assert_eq!(
            thread_params(&options)["dynamicTools"][0]["name"],
            "get_agent_status"
        );
        let backend = CodexBackend::new(options);
        backend.warm().await.unwrap();
        let mut turn = backend.begin_turn(TurnInput {
            text: "status?".into(),
            history: vec![],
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
        backend.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }
}
