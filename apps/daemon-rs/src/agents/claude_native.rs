//! Claude without the Node provider sidecar: the daemon drives the installed `claude` CLI
//! over its stream-json protocol, the way the Agent SDK does (`sdk.mjs` `ProcessTransport`
//! and `Query`, `providers/claude/agent.ts`). `FROGG_RS_NATIVE_CLAUDE=0`, the same name on
//! every brand like the other native areas, goes back to the sidecar (`sidecar.rs`); both are
//! held to the same launches by `claude_launch_tests.rs`.
//!
//! One `claude` process per agent session, started on the agent's first turn with
//! `--input-format stream-json --output-format stream-json --permission-prompt-tool stdio`:
//! - `control_request` from the CLI: `can_use_tool` becomes a Frogg permission prompt,
//!   `hook_callback` answers the hooks registered at `initialize`.
//! - `control_request` to the CLI: `initialize` (hooks, appended system prompt; returns the
//!   slash commands and models), `interrupt`, `set_permission_mode`, `set_model`,
//!   `rewind_files`.
//! - Mode and model changes go through control requests, at once also during a turn, and count
//!   only once the CLI has confirmed them; a change of thinking
//!   effort, MCP servers, account or settings restarts the process with `--resume`.
//! - Conversation rewind forks the transcript JSONL up to the previous turn's reply, as the
//!   SDK's `forkSession` does, or starts a fresh `--session-id` when the first turn is the
//!   target (`providers/claude/rewind.ts`).
//! - Frames are mapped to timeline items by the transcript mapper (`claude_history`), with
//!   text and reasoning streamed from `stream_event` partials.
//!
//! The process dies with the daemon (`procs::spawn`), and `close` (agent deleted, archived
//! or idle-unloaded) stops it; the next turn resumes the session by id.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{mpsc, oneshot, watch};

use super::claude_history::{LiveConverter, TaskState};
use super::claude_linked::{Follower, Lease};
use super::provider::{
    Background, BoxFut, BoxHistory, BoxResult, BoxSteer, BoxValue, ImageInput, Provider,
    ProviderEvent, ProviderSpec, TurnInput,
};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(60);
const INTERRUPT_GRACE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 15 });
/// How long after a turn Claude gets to start on a message that turn left behind.
const MESSAGE_WAIT: Duration = Duration::from_secs(20);
/// How long Claude gets to confirm a changed mode or model.
const SETTING_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });
/// The session's model after a change Claude did not confirm: unlike any other.
const UNKNOWN_MODEL: &str = "?";
const BYPASS: &str = "bypassPermissions";
/// Hook events Frogg registers at `initialize` (agent.ts `buildSubagentEffortHooks`).
const HOOK_EVENTS: &[&str] = &["PreToolUse", "PostToolUse", "SubagentStop"];
/// agent.ts `CLAUDE_RESERVED_EXTRA_ARGS`: flags the protocol sets itself.
const RESERVED_ARGS: &[&str] = &[
    "continue",
    "fork-session",
    "include-partial-messages",
    "input-format",
    "mcp-config",
    "model",
    "output-format",
    "permission-mode",
    "permission-prompt-tool",
    "print",
    "replay-user-messages",
    "resume",
    "session-id",
    "setting-sources",
    "verbose",
];

/// Whether Claude runs through this provider: unless `FROGG_RS_NATIVE_CLAUDE` picks the sidecar.
pub fn enabled() -> bool {
    !opted_out(std::env::var("FROGG_RS_NATIVE_CLAUDE").ok().as_deref())
}

fn opted_out(value: Option<&str>) -> bool {
    let value = value.unwrap_or_default().trim().to_ascii_lowercase();
    matches!(value.as_str(), "0" | "false" | "no" | "off")
}

/// A frame for the running turn, from the reader task.
enum Frame {
    Message(Value),
    /// Sub-agent events that come with no message of their own.
    Events(Vec<Value>),
    CanUseTool {
        request_id: String,
        request: Value,
    },
    /// The user answered the open permission prompts with a message.
    Superseded,
    Cancel(String),
    Exit(String),
}

/// The turn a session's frames go to.
struct Route {
    token: u64,
    tx: mpsc::UnboundedSender<Frame>,
}

type SharedTasks = Arc<Mutex<super::claude_tasks::Tasks>>;

/// What a turn the session starts by itself runs with: the agent's last launch input. Its
/// `provider` holds no sessions, so a session does not keep itself alive.
struct Owner {
    provider: ClaudeNativeProvider,
    input: TurnInput,
}

/// Messages sent into a running turn that Claude has not read yet, by uuid
/// (`queuedSteerUuids`).
#[derive(Default)]
struct Steers {
    unread: Vec<String>,
    /// Those that answer the permission prompts: until they are read, new prompts are denied
    /// too (`permissionClearingSteerUuids`).
    clearing: Vec<String>,
}

impl Steers {
    /// Drops a message that was read or taken back. False when it is not one of these.
    fn settle(&mut self, uuid: &str) -> bool {
        let before = self.unread.len();
        self.unread.retain(|u| u != uuid);
        self.clearing.retain(|u| u != uuid);
        self.unread.len() != before
    }
}

struct Session {
    stdin: tokio::sync::Mutex<ChildStdin>,
    child: tokio::sync::Mutex<Child>,
    pid: Option<u32>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    route: Mutex<Option<Route>>,
    owner: Mutex<Option<Arc<Owner>>>,
    /// The session's sub-agents.
    tasks: SharedTasks,
    /// Claude's to-do list, which goes on from turn to turn.
    todos: Arc<Mutex<TaskState>>,
    /// The CLI reports when it reads each prompt (`msg_lifecycle_v1`).
    reports_prompts: AtomicBool,
    next: AtomicU64,
    steers: Mutex<Steers>,
    /// Held while a message is sent into the turn, and while Stop takes those back.
    steering: tokio::sync::Mutex<()>,
    /// The turn is being stopped: it takes no more messages.
    stopping: AtomicBool,
    /// Claude is compacting: it takes none then either.
    compacting: AtomicBool,
    alive: AtomicBool,
    /// Stopped by the daemon, so its exit is nothing to report.
    killed: AtomicBool,
    /// The settings the process was launched with; a different key restarts it.
    key: String,
    session_id: Mutex<Option<String>>,
    /// The mode Claude is known to run in; None while that is not certain.
    mode: Mutex<Option<String>>,
    /// The last mode that was not plan mode (`planResumeMode`).
    mode_before_plan: Mutex<Option<String>>,
    model: Mutex<Option<String>>,
    /// The `initialize` response: `commands`, `models`, ...
    init: Mutex<Value>,
    /// True while a turn runs (steering writes into it).
    busy: AtomicBool,
    /// The model's context window, from a result's `modelUsage` (`recordModelUsage`).
    context_window: Mutex<Option<f64>>,
    /// Results seen on this process (`completedResultTurns`).
    results: AtomicU64,
    /// Its transcript, which another process can add to.
    linked: Mutex<Follower>,
    /// One did: this process has to be resumed to know of it.
    outdated: AtomicBool,
}

impl Session {
    /// Sends the session's frames to a new turn, in place of any current one.
    fn open_route(&self, route: &mut Option<Route>) -> (u64, mpsc::UnboundedReceiver<Frame>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let token = self.next.fetch_add(1, Ordering::Relaxed);
        *route = Some(Route { token, tx });
        self.busy.store(true, Ordering::SeqCst);
        (token, rx)
    }

    /// Reports sub-agent events, in the running turn if there is one.
    fn report(self: &Arc<Self>, events: Vec<Value>) {
        if !events.is_empty() {
            self.dispatch(&mut self.route.lock().unwrap(), Frame::Events(events));
        }
    }

    /// Hands a frame to the running turn, or to one opened for it when Claude works between
    /// prompts (`startAutonomousTurn`). False when nothing takes it.
    fn dispatch(self: &Arc<Self>, route: &mut Option<Route>, frame: Frame) -> bool {
        if let Some(route) = route {
            return route.tx.send(frame).is_ok();
        }
        let Some(owner) = self.owner.lock().unwrap().clone() else {
            return false;
        };
        let Some(sink) = owner.provider.background.lock().unwrap().clone() else {
            return false;
        };
        match &frame {
            Frame::Message(frame) if starts_turn(frame) => {}
            Frame::CanUseTool { .. } => {}
            Frame::Events(events) => {
                for event in events {
                    if matches!(
                        str_of(event, "type"),
                        Some("provider_subagent" | "background_tasks")
                    ) {
                        let _ = sink.send(Background::Event {
                            agent_id: owner.input.agent_id.clone(),
                            event: event.clone(),
                        });
                    }
                }
                return true;
            }
            // Its background shells and monitors died with it, and nothing else would say so.
            Frame::Exit(error) if !self.killed.load(Ordering::SeqCst) => {
                let error = format!("Claude stopped unexpectedly. Any background shells, monitors or other work it had running were terminated with it. {error}");
                let failed = json!({ "type": "turn_failed", "provider": owner.provider.spec.id,
                    "error": error });
                let _ = sink.send(Background::Event {
                    agent_id: owner.input.agent_id.clone(),
                    event: failed,
                });
                return true;
            }
            _ => return false,
        }
        if !self.open_own_turn(route, owner, sink, false) {
            return false;
        }
        if let Some(route) = route {
            let _ = route.tx.send(frame);
        }
        true
    }

    /// Starts a turn the user's prompt did not: for work Claude does by itself, or with
    /// `for_message` for messages it is about to read.
    fn open_own_turn(
        self: &Arc<Self>,
        route: &mut Option<Route>,
        owner: Arc<Owner>,
        sink: mpsc::UnboundedSender<Background>,
        for_message: bool,
    ) -> bool {
        let (token, rx) = self.open_route(route);
        let (out, events) = mpsc::channel(64);
        let (cancel, cancel_rx) = watch::channel(false);
        let turn = Background::Turn {
            agent_id: owner.input.agent_id.clone(),
            events,
            cancel,
        };
        if sink.send(turn).is_err() {
            *route = None;
            self.busy.store(false, Ordering::SeqCst);
            return false;
        }
        let turn = Turn {
            session: self.clone(),
            token,
            rx,
            announced: self.session_id.lock().unwrap().clone(),
            prompt: None,
            for_message,
        };
        tokio::spawn(async move { turn.run(&owner, out, cancel_rx).await });
        true
    }

    /// Claude reads a message the last turn left behind as soon as that ends. Its turn opens
    /// now, so the agent does not look idle and Stop still reaches the message.
    fn open_for_messages(self: &Arc<Self>, route: &mut Option<Route>) {
        let waiting = !self.steers.lock().unwrap().unread.is_empty();
        let known = self.reports_prompts.load(Ordering::SeqCst);
        if route.is_some() || !waiting || !known || !self.alive.load(Ordering::SeqCst) {
            return;
        }
        let owner = self.owner.lock().unwrap().clone();
        let sink = owner
            .as_ref()
            .and_then(|o| o.provider.background.lock().unwrap().clone());
        if let (Some(owner), Some(sink)) = (owner, sink) {
            self.open_own_turn(route, owner, sink, true);
        }
    }

    /// `steerActiveTurn`: false when the turn cannot take the message.
    async fn steer(self: &Arc<Self>, frame: &Value, clear: bool) -> Result<bool, String> {
        let _held = self.steering.lock().await;
        let open = |s: &Self| s.alive.load(Ordering::SeqCst) && s.busy.load(Ordering::SeqCst);
        if !open(self)
            || self.stopping.load(Ordering::SeqCst)
            || self.compacting.load(Ordering::SeqCst)
        {
            return Ok(false);
        }
        let uuid = str_of(frame, "uuid").unwrap_or("").to_string();
        {
            let mut steers = self.steers.lock().unwrap();
            steers.unread.push(uuid.clone());
            // A CLI that does not say when it reads one would have every later prompt denied.
            if clear && self.reports_prompts.load(Ordering::SeqCst) {
                steers.clearing.push(uuid.clone());
            }
        }
        // The CLI queues a user frame sent mid-turn and reads it at the next step.
        if let Err(error) = self.write(frame).await {
            self.steers.lock().unwrap().settle(&uuid);
            return Err(error);
        }
        let mut route = self.route.lock().unwrap();
        if let Some(route) = route.as_ref().filter(|_| clear) {
            let _ = route.tx.send(Frame::Superseded);
        }
        // The turn may have ended while it was written.
        self.open_for_messages(&mut route);
        Ok(true)
    }

    /// Stops the turn (`interruptActiveTurn`): takes back the messages Claude has not read, and
    /// the turn's own `prompt`, then interrupts, so none of them runs afterwards.
    async fn stop(self: Arc<Self>, prompt: Option<String>) -> Stopped {
        let _held = self.steering.lock().await;
        let sent = self.steers.lock().unwrap().unread.clone();
        let prompt = prompt.filter(|_| self.reports_prompts.load(Ordering::SeqCst));
        let take_back = sent.iter().chain(&prompt).map(|uuid| {
            self.control(json!({ "subtype": "cancel_async_message", "message_uuid": uuid }))
        });
        let interrupt = self.control(json!({ "subtype": "interrupt" }));
        let (replies, _) =
            futures_util::future::join(futures_util::future::join_all(take_back), interrupt).await;
        let mut stopped = Stopped::default();
        for (uuid, reply) in sent.iter().chain(&prompt).zip(replies) {
            let own = prompt.as_ref() == Some(uuid);
            match reply.map(|r| r.get("cancelled") == Some(&json!(true))) {
                Ok(true) => {
                    self.steers.lock().unwrap().settle(uuid);
                    stopped.lost += usize::from(!own);
                    stopped.own |= own;
                }
                // Read already: the interrupt ends it.
                Ok(false) => stopped.read |= self.steers.lock().unwrap().settle(uuid) || own,
                Err(_) => stopped.unsure = true,
            }
        }
        stopped
    }

    /// Ends a turn's route, unless another turn has it by now, and passes on what arrived since.
    fn close_route(self: &Arc<Self>, token: u64, mut rx: mpsc::UnboundedReceiver<Frame>) {
        let mut route = self.route.lock().unwrap();
        if route.as_ref().is_some_and(|r| r.token == token) {
            *route = None;
            // Everything written during the turn was its own.
            let path = self.transcript();
            self.linked.lock().unwrap().skip_to_end(path);
            self.busy.store(false, Ordering::SeqCst);
        }
        while let Ok(frame) = rx.try_recv() {
            self.dispatch(&mut route, frame);
        }
        self.open_for_messages(&mut route);
    }

    fn transcript(&self) -> Option<PathBuf> {
        let id = self.session_id.lock().unwrap().clone()?;
        if let Some(path) = self.linked.lock().unwrap().path() {
            if path.file_stem().is_some_and(|stem| *stem == *id) {
                return Some(path.into());
            }
        }
        let owner = self.owner.lock().unwrap().clone()?;
        owner.provider.transcript(&owner.input, &id)
    }

    /// Takes in turns another process ran in this conversation (`ingestForeignTranscriptLines`).
    fn follow(&self, force: bool) {
        let path = self.transcript();
        if self.busy.load(Ordering::SeqCst) {
            return;
        }
        let Some(foreign) = self.linked.lock().unwrap().poll(path, force) else {
            return;
        };
        let Some(owner) = self.owner.lock().unwrap().clone() else {
            return;
        };
        let sink = owner.provider.background.lock().unwrap().clone();
        for mut item in super::claude_history::convert(&foreign.lines) {
            let at = item.as_object_mut().and_then(|item| item.remove("_ts"));
            let mut event =
                json!({ "type": "timeline", "provider": owner.provider.spec.id, "item": item });
            if let Some(at) = at {
                event["timestamp"] = at;
            }
            if let Some(sink) = &sink {
                let _ = sink.send(Background::Event {
                    agent_id: owner.input.agent_id.clone(),
                    event,
                });
            }
        }
        if foreign.advanced {
            self.outdated.store(true, Ordering::SeqCst);
        }
        tracing::info!(
            agent = %owner.input.agent_id,
            advanced = foreign.advanced,
            "picked up what another process added to a linked conversation"
        );
    }

    async fn write(&self, frame: &Value) -> Result<(), String> {
        let mut line = frame.to_string();
        line.push('\n');
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())
    }

    async fn control(&self, request: Value) -> Result<Value, String> {
        let id = format!("req_{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        let frame = json!({ "type": "control_request", "request_id": id, "request": request });
        if let Err(e) = self.write(&frame).await {
            self.pending.lock().unwrap().remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(CONTROL_TIMEOUT, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("claude exited".into()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err("claude did not answer in time".into())
            }
        }
    }

    fn note_mode(&self, mode: &str) {
        *self.mode.lock().unwrap() = Some(mode.to_string());
        if mode != "plan" {
            *self.mode_before_plan.lock().unwrap() = Some(mode.to_string());
        }
    }

    /// `setPermissionMode`. The mode counts as changed only once Claude says so.
    async fn change_mode(&self, mode: &str) -> Result<(), String> {
        let request = json!({ "subtype": "set_permission_mode", "mode": mode });
        let refused = match tokio::time::timeout(SETTING_TIMEOUT, self.control(request)).await {
            Ok(Ok(_)) => {
                self.note_mode(mode);
                return Ok(());
            }
            Ok(Err(e)) => e,
            Err(_) => {
                // It may still do it: neither mode is certain.
                *self.mode.lock().unwrap() = None;
                "it did not confirm the change".into()
            }
        };
        Err(format!(
            "Claude did not switch to {}: {refused}",
            mode_label(mode)
        ))
    }

    /// `setModel`, None for Claude's default.
    async fn change_model(&self, model: Option<&str>) -> Result<(), String> {
        let request = json!({ "subtype": "set_model", "model": model });
        let refused = match tokio::time::timeout(SETTING_TIMEOUT, self.control(request)).await {
            Ok(Ok(_)) => {
                *self.model.lock().unwrap() = model.map(str::to_owned);
                return Ok(());
            }
            Ok(Err(e)) => e,
            Err(_) => {
                *self.model.lock().unwrap() = Some(UNKNOWN_MODEL.into());
                "it did not confirm the change".into()
            }
        };
        let name = model.unwrap_or("its default model");
        Err(format!("Claude did not switch to {name}: {refused}"))
    }

    /// `respondToPermission`: the CLI's answer to `prompt`, and what to show in the chat first.
    /// Approving a plan leaves plan mode, for Accept Edits unless the user chose to go back to
    /// Bypass.
    async fn resolve_permission(
        &self,
        prompt: &Value,
        response: Value,
        tool_use_id: Option<&str>,
    ) -> (Value, Option<Value>) {
        if str_of(prompt, "kind") != Some("plan") {
            return (permission_result(prompt, &response, tool_use_id), None);
        }
        let allowed = str_of(&response, "behavior") == Some("allow");
        let action = str_of(&response, "selectedActionId");
        if allowed {
            let before = self.mode_before_plan.lock().unwrap().clone();
            let resume = action == Some("implement_resume") && before.as_deref() == Some(BYPASS);
            let mode = if resume { BYPASS } else { "acceptEdits" };
            if let Err(error) = self.change_mode(mode).await {
                let message = format!("The plan was approved but not started. {error}");
                let deny = json!({ "behavior": "deny", "message": message });
                let shown = json!({ "type": "error", "message": message });
                return (permission_result(prompt, &deny, tool_use_id), Some(shown));
            }
        }
        let shown = plan_item(prompt, allowed, action);
        (permission_result(prompt, &response, tool_use_id), shown)
    }

    async fn respond(&self, request_id: &str, response: Result<Value, String>) {
        let response = match response {
            Ok(r) => json!({ "subtype": "success", "request_id": request_id, "response": r }),
            Err(e) => json!({ "subtype": "error", "request_id": request_id, "error": e }),
        };
        let _ = self
            .write(&json!({ "type": "control_response", "response": response }))
            .await;
    }

    async fn kill(&self) {
        self.killed.store(true, Ordering::SeqCst);
        self.alive.store(false, Ordering::SeqCst);
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            // The whole group: `claude` and the tools it started.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGTERM);
            }
        }
        let mut child = self.child.lock().await;
        if tokio::time::timeout(Duration::from_secs(3), child.wait())
            .await
            .is_err()
        {
            super::procs::kill(&mut child).await;
            let _ = child.wait().await;
        }
    }
}

/// What [`Session::stop`] did.
#[derive(Default)]
struct Stopped {
    /// Messages taken back.
    lost: usize,
    /// So was the prompt the turn started with.
    own: bool,
    /// Claude had read one it was not known to have.
    read: bool,
    /// Claude did not say whether one is gone.
    unsure: bool,
}

/// Claude reports a refused turn as a rate-limit event with the reset time, then a
/// `rate_limit` reply; the turn's last event carries it (`observeUsageLimit`).
fn note_usage_limit(frame: &Value, limit: &mut Option<Value>) {
    match str_of(frame, "type") {
        Some("rate_limit_event")
            if frame.pointer("/rate_limit_info/status") == Some(&json!("rejected")) =>
        {
            let at = frame
                .pointer("/rate_limit_info/resetsAt")
                .and_then(Value::as_f64)
                .map(|seconds| crate::files::iso_from_ms((seconds * 1000.0) as i64));
            *limit = Some(json!({ "resetsAt": at }));
        }
        Some("assistant") if str_of(frame, "error") == Some("rate_limit") => {
            limit.get_or_insert_with(|| json!({ "resetsAt": null }));
        }
        _ => {}
    }
}

/// `isAssistantishMessage`: the frames that mean Claude is at work.
fn starts_turn(frame: &Value) -> bool {
    match str_of(frame, "type") {
        Some("assistant" | "stream_event" | "tool_progress") => true,
        Some("system") => str_of(frame, "subtype") == Some("task_notification"),
        _ => false,
    }
}

/// Where and how a session's process starts.
struct LaunchPlan {
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    cwd: String,
    key: String,
    append_system_prompt: Option<String>,
    chat: bool,
}

pub struct ClaudeNativeProvider {
    spec: ProviderSpec,
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    handles: Arc<Mutex<HashMap<String, Value>>>,
    commands: super::sidecar::Commands,
    /// The CLI's `ModelInfo[]`, once a process has reported it.
    models: Arc<Mutex<Option<Value>>>,
    /// Context windows results have named, by model id (`recordClaudeContextWindow`).
    windows: Arc<Mutex<HashMap<String, f64>>>,
    capabilities: Value,
    modes: Value,
    /// Rewound session id -> the session that replaces it (`session_after_rewind`).
    rewound: Arc<Mutex<HashMap<String, String>>>,
    /// Session ids minted by a rewind to the first turn: started with `--session-id`
    /// until the CLI has written their transcript.
    fresh: Arc<Mutex<std::collections::HashSet<String>>>,
    /// Client message id -> the uuid its prompt carries in the transcript (rewind targets).
    prompt_ids: Arc<Mutex<HashMap<String, String>>>,
    /// By agent, held while a turn starts and while a changed setting is applied, so neither
    /// undoes the other.
    settings: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    /// Where turns the sessions start by themselves are reported (`watch_background`).
    background: Arc<Mutex<Option<mpsc::UnboundedSender<Background>>>>,
}

impl ClaudeNativeProvider {
    pub fn from_spec(spec: &ProviderSpec) -> Self {
        let modes = super::sidecar::claude_modes();
        let capabilities = super::sidecar::claude_capabilities();
        Self {
            spec: spec.clone(),
            sessions: Arc::default(),
            handles: Arc::default(),
            commands: Arc::default(),
            models: Arc::default(),
            windows: Arc::default(),
            capabilities,
            modes,
            rewound: Arc::default(),
            fresh: Arc::default(),
            prompt_ids: Arc::default(),
            settings: Arc::default(),
            background: Arc::default(),
        }
    }

    /// The same provider, for a task of its own.
    fn share(&self) -> Self {
        Self {
            spec: self.spec.clone(),
            sessions: self.sessions.clone(),
            handles: self.handles.clone(),
            commands: self.commands.clone(),
            models: self.models.clone(),
            windows: self.windows.clone(),
            capabilities: Value::Null,
            modes: Value::Null,
            rewound: self.rewound.clone(),
            fresh: self.fresh.clone(),
            prompt_ids: self.prompt_ids.clone(),
            settings: self.settings.clone(),
            background: self.background.clone(),
        }
    }

    fn settings_of(&self, agent_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut settings = self.settings.lock().unwrap();
        settings.entry(agent_id.into()).or_default().clone()
    }

    /// The user frame for a prompt, remembering the uuid it gets under the client's id for it.
    fn prompt_frame(&self, prompt: &str, images: &[ImageInput], message_id: Option<&str>) -> Value {
        let uuid = uuid::Uuid::new_v4().to_string();
        let mut frame = user_frame(prompt, images);
        frame["uuid"] = json!(uuid);
        if let Some(id) = message_id {
            self.prompt_ids.lock().unwrap().insert(id.into(), uuid);
        }
        frame
    }

    /// Remembers a model's context window under every id the CLI knows it by, so its next
    /// session opens with a meter.
    fn record_window(&self, model: &str, window: f64) {
        let models = self.models.lock().unwrap();
        let row = models
            .as_ref()
            .and_then(Value::as_array)
            .and_then(|m| m.iter().find(|m| model_ids(m).contains(&model)));
        let ids = row.map_or_else(|| vec![model], model_ids);
        let mut windows = self.windows.lock().unwrap();
        windows.extend(ids.into_iter().map(|id| (id.to_string(), window)));
    }

    fn binary(&self) -> Vec<String> {
        let bin = std::env::var("FROGG_RS_CLAUDE_BIN")
            .ok()
            .filter(|bin| !bin.trim().is_empty())
            // Tests never start the installed one, which would spend the user's tokens.
            .unwrap_or_else(|| {
                if cfg!(test) {
                    "no-claude-in-tests"
                } else {
                    "claude"
                }
                .into()
            });
        super::sidecar::claude_command(&self.spec, &bin)
    }
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The config dir for the agent's sign-in account (`resolveAgentProviderAccountEnv`):
/// None uses the active account, `Some(None)` the primary dir, `Some(Some(id))` that one, or
/// the active one once it is deleted.
fn account_config_dir(account: &Option<Option<String>>) -> Option<String> {
    let config = crate::daemon_config::resolve_home()
        .and_then(|home| std::fs::read_to_string(home.join("config.json")).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())?;
    account_dir_in(&config, account)
}

fn account_dir_in(config: &Value, account: &Option<Option<String>>) -> Option<String> {
    let entry = config.pointer("/providerAccounts/claude")?;
    if entry.get("enabled") == Some(&json!(false)) {
        return None;
    }
    let accounts = entry.get("accounts").and_then(Value::as_array);
    let dir_of = |id: &str| {
        let mut accounts = accounts.into_iter().flatten();
        accounts
            .find(|a| str_of(a, "id") == Some(id))
            .filter(|a| str_of(a, "provider").unwrap_or("claude") == "claude")
            .and_then(|a| str_of(a, "configDir"))
            .map(str::to_owned)
    };
    let active = || dir_of(str_of(entry, "activeAccountId")?);
    match account {
        Some(None) => None,
        None => active(),
        Some(Some(id)) => match dir_of(id) {
            // The default account, which is not stored, is the primary dir.
            None if id == "default:claude" => None,
            None => active(),
            dir => dir,
        },
    }
}

/// `toClaudeSdkMcpConfig` over a `McpServerConfig` map.
fn sdk_mcp_servers(servers: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    for (name, config) in servers.as_object().into_iter().flatten() {
        let kind = str_of(config, "type").unwrap_or("stdio");
        let mut entry = Map::new();
        entry.insert("type".into(), json!(kind));
        let keys: &[&str] = if kind == "stdio" {
            &["command", "args", "env"]
        } else {
            &["url", "headers"]
        };
        for key in keys {
            if let Some(v) = config.get(*key).filter(|v| !v.is_null()) {
                entry.insert((*key).into(), v.clone());
            }
        }
        if config.get("alwaysLoad") == Some(&json!(true)) {
            entry.insert("alwaysLoad".into(), json!(true));
        }
        out.insert(name.clone(), Value::Object(entry));
    }
    out
}

/// `resolveThinkingConfig`: (thinking, effort, ultracode).
fn thinking(option: Option<&str>) -> (Option<&'static str>, Option<String>, bool) {
    match option.filter(|o| !o.is_empty() && *o != "default") {
        Some("off") => (Some("disabled"), None, false),
        Some("ultracode") => (Some("adaptive"), Some("xhigh".into()), true),
        Some(effort @ ("low" | "medium" | "high" | "xhigh" | "max")) => {
            (Some("adaptive"), Some(effort.into()), false)
        }
        _ => (None, None, false),
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

impl ClaudeNativeProvider {
    /// The CLI argv (`ProcessTransport.initialize`) for an agent's settings, without the
    /// session binding.
    fn plan(&self, input: &TurnInput) -> LaunchPlan {
        self.plan_with(input, crate::skills::launch_policy())
    }

    fn plan_with(&self, input: &TurnInput, skills: Option<Value>) -> LaunchPlan {
        let config = &input.config;
        let options = input
            .provider_options
            .clone()
            .or_else(|| config.get("providerOptions").cloned())
            .unwrap_or(Value::Null);
        let thinking_id = input
            .thinking_option_id
            .clone()
            .or_else(|| str_of(config, "thinkingOptionId").map(str::to_owned));
        let (thinking, effort, ultracode) = thinking(thinking_id.as_deref());
        let mut args: Vec<String> = [
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
            "--allow-dangerously-skip-permissions",
        ]
        .map(str::to_owned)
        .to_vec();
        // `buildClaudeChatOptions`: only these tools, and nothing loaded from disk.
        let is_chat = super::chat::enforced(config);
        if input.is_internal() {
            args.extend([
                "--setting-sources=user,project,local".into(),
                "--strict-mcp-config".into(),
                "--tools".into(),
                String::new(),
            ]);
        } else if is_chat {
            args.extend([
                "--setting-sources=".into(),
                "--strict-mcp-config".into(),
                "--tools".into(),
                super::chat::tools(config).join(","),
            ]);
        } else {
            args.push("--setting-sources=user,project,local".into());
        }
        if let Some(t) = thinking {
            args.extend(["--thinking".into(), t.into()]);
        }
        if let Some(e) = &effort {
            args.extend(["--effort".into(), e.clone()]);
        }
        let mut allowed = strings(options.get("allowedTools"));
        if let Some(policy) = config
            .pointer("/toolPolicy/preapproved")
            .and_then(Value::as_array)
        {
            for grant in policy {
                if let (Some(server), Some(tool)) = (str_of(grant, "server"), str_of(grant, "tool"))
                {
                    let name = format!("mcp__{server}__{tool}");
                    if !allowed.contains(&name) {
                        allowed.push(name);
                    }
                }
            }
        }
        if !allowed.is_empty() {
            args.extend(["--allowedTools".into(), allowed.join(",")]);
        }
        let mut disallowed = strings(options.get("disallowedTools"));
        if !is_chat {
            disallowed.extend(self.spec.disallowed_tools.iter().cloned());
        }
        if !disallowed.is_empty() {
            args.extend(["--disallowedTools".into(), disallowed.join(",")]);
        }
        if let Some(servers) = input
            .mcp_servers
            .as_ref()
            .filter(|s| s.as_object().is_some_and(|o| !o.is_empty()))
        {
            args.extend([
                "--mcp-config".into(),
                json!({ "mcpServers": sdk_mcp_servers(servers) }).to_string(),
            ]);
        }
        for dir in strings(options.get("additionalDirectories")) {
            args.extend(["--add-dir".into(), dir]);
        }
        let skills = skills.filter(|_| !is_chat);
        if let Some(dir) = skills.as_ref().and_then(|s| str_of(s, "claudePluginDir")) {
            args.extend(["--plugin-dir".into(), dir.into()]);
        }
        // `buildSettingsOptions` + the SDK's sandbox merge.
        let mut settings = options
            .get("settings")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if ultracode {
            settings.insert("ultracode".into(), json!(true));
        }
        // Said even when off, as Claude's own settings may turn it on.
        let model = input.model.as_deref().or(str_of(config, "model"));
        let fast = config.pointer("/featureValues/fast_mode") == Some(&json!(true))
            && super::claude_history::supports_fast_mode(model) != Some(false);
        settings.insert("fastMode".into(), json!(fast));
        if let Some(window) = input.auto_compact_window {
            settings.entry("autoCompactWindow").or_insert(json!(window));
        }
        let disabled = strings(skills.as_ref().and_then(|s| s.get("claudeDisabled")));
        if !disabled.is_empty() {
            let overrides: Map<String, Value> =
                disabled.into_iter().map(|n| (n, json!("off"))).collect();
            settings.insert("skillOverrides".into(), Value::Object(overrides));
        }
        if let Some(sandbox) = options.get("sandbox").and_then(Value::as_object) {
            let mut sandbox = sandbox.clone();
            if sandbox.get("enabled") == Some(&json!(true)) {
                sandbox.entry("failIfUnavailable").or_insert(json!(true));
            }
            settings.insert("sandbox".into(), Value::Object(sandbox));
        }
        if !settings.is_empty() {
            args.extend(["--settings".into(), Value::Object(settings).to_string()]);
        }
        for (name, value) in options
            .get("extraArgs")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let valid = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                && !RESERVED_ARGS.contains(&name.as_str());
            if !valid {
                continue;
            }
            match value.as_str() {
                None => args.push(format!("--{name}")),
                Some(v) if v.len() > 1 && v.starts_with('-') => args.push(format!("--{name}={v}")),
                Some(v) => args.extend([format!("--{name}"), v.to_string()]),
            }
        }

        let mut env: Vec<(String, String)> = self
            .spec
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        env.push(("CLAUDE_CODE_ENTRYPOINT".into(), "sdk-ts".into()));
        // `enableFileCheckpointing`: without it the CLI refuses `rewind_files`.
        env.push((
            "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING".into(),
            "true".into(),
        ));
        if let Some(dir) = account_config_dir(&input.provider_account_id) {
            env.push(("CLAUDE_CONFIG_DIR".into(), dir));
        }
        env.extend(input.agent_env());
        let append = super::agent_system_prompt(config);
        let key = json!([args, env, input.cwd, append]).to_string();
        let argv = self.binary();
        let mut full = argv[1..].to_vec();
        full.extend(args);
        LaunchPlan {
            command: argv[0].clone(),
            args: full,
            env,
            cwd: input.cwd.clone(),
            key,
            append_system_prompt: (!append.is_empty()).then_some(append),
            chat: is_chat,
        }
    }
}

fn mode_label(mode: &str) -> String {
    let modes = super::sidecar::claude_modes();
    let mut known = modes.as_array().into_iter().flatten();
    let known = known.find(|m| m["id"] == mode);
    known
        .and_then(|m| str_of(m, "label"))
        .unwrap_or(mode)
        .into()
}

/// The mode a turn runs in. The daemon's own runs get nothing allowed unasked, and refuse
/// whatever is asked.
fn mode_of(input: &TurnInput) -> Option<String> {
    if input.is_internal() {
        return Some("default".into());
    }
    input
        .mode_id
        .clone()
        .or_else(|| str_of(&input.config, "modeId").map(str::to_owned))
}

/// [`mode_of`], or the default of an agent that never had one, as the sidecar's.
fn launch_mode(spec: &ProviderSpec, input: &TurnInput) -> Option<String> {
    let entry = json!({ "env": spec.env });
    let default = || super::providers::default_mode("claude", Some(&entry)).map(str::to_owned);
    mode_of(input).or_else(default)
}

/// The stored conversation to go on with.
fn resume_of(input: &TurnInput) -> Option<String> {
    let stored = input.persistence.as_ref()?;
    str_of(stored, "sessionId")
        .or(str_of(stored, "nativeHandle"))
        .map(str::to_owned)
}

/// Resolves when the turn is stopped.
async fn canceled(cancel: &mut watch::Receiver<bool>) {
    if cancel.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// The model a launch names; Claude's own default is not named.
fn model_of(input: &TurnInput) -> Option<String> {
    input
        .model
        .clone()
        .or_else(|| str_of(&input.config, "model").map(str::to_owned))
        .filter(|m| m != "default")
}

/// The transcript one of the daemon's own runs leaves: the CLI has no way to not write it in
/// this mode, so it is deleted at close, as Node does.
fn internal_transcript(session: &Session) -> Option<PathBuf> {
    let owner = session.owner.lock().unwrap().clone()?;
    let input = &owner.input;
    let id = session.session_id.lock().unwrap().clone()?;
    let dirs = transcript_dirs(&owner.provider.spec, &input.provider_account_id);
    super::claude_history::find_transcript(&dirs, &input.cwd, &id).filter(|_| input.is_internal())
}

/// What a launch takes besides its plan: the conversation, and what can change without one.
fn session_args(
    resume: Option<&str>,
    fresh: bool,
    mode: Option<&str>,
    model: Option<&str>,
) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(mode) = mode {
        args.extend(["--permission-mode".into(), mode.into()]);
    }
    if let Some(model) = model {
        args.extend(["--model".into(), model.into()]);
    }
    match resume {
        Some(id) if fresh => args.push(format!("--session-id={id}")),
        Some(id) => args.push(format!("--resume={id}")),
        None => {}
    }
    args
}

/// The arguments, environment and `initialize` request a first turn starts Claude with.
#[cfg(test)]
pub(super) fn launch(
    spec: &ProviderSpec,
    input: &TurnInput,
    skills: Option<Value>,
) -> (Vec<String>, Vec<(String, String)>, Value) {
    let plan = ClaudeNativeProvider::from_spec(spec).plan_with(input, skills);
    let resume = Some(input.resume_id()).filter(|id| !id.is_empty());
    let (mode, model) = (launch_mode(spec, input), model_of(input));
    let mut args = plan.args;
    args.extend(session_args(
        resume,
        false,
        mode.as_deref(),
        model.as_deref(),
    ));
    let append = plan.append_system_prompt.as_deref();
    (args, plan.env, initialize_request(append, plan.chat))
}

fn spawn_session(
    plan: &LaunchPlan,
    resume: Option<&str>,
    fresh: bool,
    mode: Option<&str>,
    model: Option<&str>,
) -> std::io::Result<Arc<Session>> {
    let mut command = crate::command::agent_for(&plan.command, &plan.env);
    crate::command::args(&mut command, &plan.args);
    command.args(session_args(resume, fresh, mode, model));
    let cwd = if std::path::Path::new(&plan.cwd).is_dir() {
        PathBuf::from(&plan.cwd)
    } else {
        std::env::temp_dir()
    };
    command
        .current_dir(cwd)
        .env_remove("NODE_OPTIONS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in &plan.env {
        command.env(k, v);
    }
    crate::command::without_daemon_env(&mut command);
    let mut child = crate::resources::spawn(command)?;
    let pid = child.id();
    super::procs::track(pid, "claude");
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let session = Arc::new(Session {
        stdin: tokio::sync::Mutex::new(stdin),
        child: tokio::sync::Mutex::new(child),
        pid,
        pending: Mutex::default(),
        route: Mutex::default(),
        owner: Mutex::default(),
        tasks: Arc::default(),
        todos: Arc::default(),
        reports_prompts: AtomicBool::new(false),
        next: AtomicU64::new(1),
        steers: Mutex::default(),
        steering: tokio::sync::Mutex::default(),
        stopping: AtomicBool::new(false),
        compacting: AtomicBool::new(false),
        alive: AtomicBool::new(true),
        killed: AtomicBool::new(false),
        key: plan.key.clone(),
        session_id: Mutex::new(resume.map(str::to_owned)),
        mode: Mutex::new(mode.map(str::to_owned)),
        mode_before_plan: Mutex::new(mode.filter(|m| *m != "plan").map(str::to_owned)),
        model: Mutex::new(model.map(str::to_owned)),
        init: Mutex::new(Value::Null),
        busy: AtomicBool::new(false),
        context_window: Mutex::new(None),
        results: AtomicU64::new(0),
        linked: Mutex::default(),
        outdated: AtomicBool::new(false),
    });
    let tail = Arc::new(Mutex::new(String::new()));
    let stderr_done = {
        let tail = tail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut tail = tail.lock().unwrap();
                tail.push_str(&line);
                tail.push('\n');
                if tail.len() > 8192 {
                    let mut cut = tail.len() - 8192;
                    while !tail.is_char_boundary(cut) {
                        cut += 1;
                    }
                    tail.drain(..cut);
                }
            }
        })
    };
    let weak = Arc::downgrade(&session);
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Some(session) = weak.upgrade() else {
                return;
            };
            let Ok(frame) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            read_frame(&session, frame).await;
        }
        let Some(session) = weak.upgrade() else {
            return;
        };
        session.alive.store(false, Ordering::SeqCst);
        for (_, waiter) in session.pending.lock().unwrap().drain() {
            let _ = waiter.send(Err("claude exited".into()));
        }
        let status = match tokio::time::timeout(Duration::from_secs(2), async {
            session.child.lock().await.wait().await
        })
        .await
        {
            Ok(Ok(status)) => status.to_string(),
            _ => "closed".into(),
        };
        // The last stderr lines say why it exited; let the reader drain them first.
        let _ = tokio::time::timeout(Duration::from_secs(1), stderr_done).await;
        let stderr = tail.lock().unwrap().trim().to_string();
        let message = if stderr.is_empty() {
            format!("Claude exited ({status})")
        } else {
            format!("Claude exited ({status}): {stderr}")
        };
        let lost = session.tasks.lock().unwrap().fail_running();
        session.report(lost);
        let mut route = session.route.lock().unwrap();
        session.dispatch(&mut route, Frame::Exit(message));
    });
    Ok(session)
}

async fn read_frame(session: &Arc<Session>, mut frame: Value) {
    let kind = str_of(&frame, "type").unwrap_or("").to_string();
    match kind.as_str() {
        "control_response" => {
            let response = frame.get("response").cloned().unwrap_or(Value::Null);
            let Some(id) = str_of(&response, "request_id") else {
                return;
            };
            let waiter = session.pending.lock().unwrap().remove(id);
            if let Some(waiter) = waiter {
                let result = if str_of(&response, "subtype") == Some("success") {
                    Ok(response.get("response").cloned().unwrap_or(json!({})))
                } else {
                    Err(str_of(&response, "error")
                        .unwrap_or("claude rejected the request")
                        .to_string())
                };
                let _ = waiter.send(result);
            }
        }
        "control_request" => {
            let id = str_of(&frame, "request_id").unwrap_or("").to_string();
            let request = frame.get("request").cloned().unwrap_or(Value::Null);
            match str_of(&request, "subtype").unwrap_or("") {
                "can_use_tool" => {
                    let ask = Frame::CanUseTool {
                        request_id: id.clone(),
                        request: request.clone(),
                    };
                    let sent = session.dispatch(&mut session.route.lock().unwrap(), ask);
                    if !sent {
                        let deny = json!({ "behavior": "deny",
                            "message": "No turn is running to approve this.",
                            "toolUseID": request.get("tool_use_id") });
                        session.respond(&id, Ok(deny)).await;
                    }
                }
                // Frogg's own observation hooks: let the tool run as configured.
                "hook_callback" => {
                    let input = request.get("input").unwrap_or(&Value::Null);
                    let events = session.tasks.lock().unwrap().observe_hook(input);
                    session.report(events);
                    session.respond(&id, Ok(json!({}))).await
                }
                // As the Agent SDK does for a client that cannot ask: the server gets an answer.
                "elicitation" => {
                    let decline = json!({ "action": "decline" });
                    session.respond(&id, Ok(decline)).await
                }
                other => {
                    session
                        .respond(&id, Err(format!("Frogg does not handle {other}")))
                        .await
                }
            }
        }
        "control_cancel_request" => {
            if let Some(id) = str_of(&frame, "request_id") {
                let cancel = Frame::Cancel(id.to_string());
                session.dispatch(&mut session.route.lock().unwrap(), cancel);
            }
        }
        kind => {
            if kind == "system" {
                if str_of(&frame, "subtype") == Some("init") {
                    if let Some(id) = str_of(&frame, "session_id") {
                        *session.session_id.lock().unwrap() = Some(id.to_string());
                    }
                    let reports = strings(frame.get("capabilities"))
                        .iter()
                        .any(|c| c == "msg_lifecycle_v1");
                    session.reports_prompts.store(reports, Ordering::SeqCst);
                }
                // `init` and `status` carry the CLI's mode, which it changes itself (approving
                // ExitPlanMode leaves plan mode); the turn reports it as `mode_changed`.
                if let Some(mode) = str_of(&frame, "permissionMode") {
                    session.note_mode(mode);
                }
            }
            if kind == "command_lifecycle" && str_of(&frame, "state") != Some("queued") {
                if let Some(uuid) = str_of(&frame, "command_uuid") {
                    if session.steers.lock().unwrap().settle(uuid) {
                        frame["steered"] = json!(true);
                    }
                }
            }
            match (kind, str_of(&frame, "subtype"), str_of(&frame, "status")) {
                ("system", Some("status"), Some("compacting")) => {
                    session.compacting.store(true, Ordering::SeqCst)
                }
                ("system", Some("compact_boundary"), _) | ("result", ..) => {
                    session.compacting.store(false, Ordering::SeqCst)
                }
                _ => {}
            }
            if matches!(kind, "user" | "assistant") {
                if let Some(uuid) = str_of(&frame, "uuid") {
                    session.linked.lock().unwrap().sent(uuid);
                }
            }
            let (events, workflows) = {
                let mut tasks = session.tasks.lock().unwrap();
                (tasks.observe(&frame), tasks.take_started_workflows())
            };
            // A message that opens a turn has its sub-agent events shown in it.
            let first = starts_turn(&frame);
            let mut route = session.route.lock().unwrap();
            if first {
                session.dispatch(&mut route, Frame::Message(frame.clone()));
            }
            if !events.is_empty() {
                session.dispatch(&mut route, Frame::Events(events));
            }
            if !first {
                session.dispatch(&mut route, Frame::Message(frame));
            }
            drop(route);
            for id in workflows {
                tokio::spawn(watch_workflow(Arc::downgrade(session), id));
            }
        }
    }
}

/// Follows the session's transcript while its process lives.
async fn watch_transcript(session: std::sync::Weak<Session>) {
    loop {
        tokio::time::sleep(super::claude_linked::POLL).await;
        let Some(session) = session.upgrade() else {
            return;
        };
        if !session.alive.load(Ordering::SeqCst) {
            return;
        }
        let _ = tokio::task::spawn_blocking(move || session.follow(false)).await;
    }
}

/// How often a running workflow's directory is read (`WORKFLOW_CHILDREN_POLL_INTERVAL_MS`).
const WORKFLOW_POLL: Duration = Duration::from_secs(2);

/// Reports the agents of the workflow `id` while it runs, from its run directory.
async fn watch_workflow(session: std::sync::Weak<Session>, id: String) {
    let directory = |session: &Session| {
        let owner = session.owner.lock().unwrap().clone()?;
        let session_id = session.session_id.lock().unwrap().clone()?;
        let dirs = transcript_dirs(&owner.provider.spec, &owner.input.provider_account_id);
        let transcript =
            super::claude_history::find_transcript(&dirs, &owner.input.cwd, &session_id)?;
        Some(transcript.with_extension(""))
    };
    let runs = |dir: Option<PathBuf>| {
        dir.map(|d| super::claude_history::workflow_runs(&d))
            .unwrap_or_default()
    };
    let before = match session.upgrade() {
        Some(session) => runs(directory(&session)),
        None => return,
    };
    let mut run = None;
    let mut feed = super::claude_history::WorkflowFeed::default();
    loop {
        tokio::time::sleep(WORKFLOW_POLL).await;
        let Some(session) = session.upgrade() else {
            return;
        };
        let live = session.tasks.lock().unwrap().is_running(&id);
        if let Some(dir) = directory(&session) {
            if run.is_none() {
                let now = runs(Some(dir.clone()));
                run = session.tasks.lock().unwrap().claim_run(&now, &before);
            }
            if let Some(run) = run.clone() {
                let id = id.clone();
                let read = tokio::task::spawn_blocking(move || {
                    let events = feed.read(&dir, &run, &id, live);
                    (feed, events)
                });
                let Ok((back, events)) = read.await else {
                    return;
                };
                feed = back;
                let wrap = |event| json!({ "type": "provider_subagent", "provider": "claude", "event": event });
                session.report(events.into_iter().map(wrap).collect());
            }
        }
        if !live {
            return;
        }
    }
}

/// `initialize`: Frogg's hooks and appended system prompt; returns commands and models.
fn initialize_request(append: Option<&str>, chat: bool) -> Value {
    let mut hooks = Map::new();
    for (i, event) in HOOK_EVENTS.iter().enumerate() {
        hooks.insert(
            (*event).into(),
            json!([{ "matcher": null, "hookCallbackIds": [format!("hook_{i}")] }]),
        );
    }
    // Sub-agents' panes show their messages.
    let mut request =
        json!({ "subtype": "initialize", "hooks": hooks, "forwardSubagentText": true });
    if let Some(append) = append {
        request["appendSystemPrompt"] = json!(append);
    }
    if chat {
        request["skills"] = json!([]);
    }
    request
}

async fn initialize(session: &Session, append: Option<&str>, chat: bool) -> Result<Value, String> {
    let reply = session.control(initialize_request(append, chat)).await?;
    *session.init.lock().unwrap() = reply.clone();
    Ok(reply)
}

/// The user frame for a prompt (`toSdkUserMessage`).
fn user_frame(prompt: &str, images: &[ImageInput]) -> Value {
    let mut content = Vec::new();
    if !prompt.is_empty() || images.is_empty() {
        content.push(json!({ "type": "text", "text": prompt }));
    }
    for image in images {
        if matches!(
            image.mime_type.as_str(),
            "image/jpeg" | "image/png" | "image/gif" | "image/webp"
        ) {
            content.push(json!({ "type": "image", "source": {
                "type": "base64", "media_type": image.mime_type, "data": image.data } }));
        }
    }
    json!({ "type": "user", "session_id": "", "parent_tool_use_id": null,
            "message": { "role": "user", "content": content } })
}

/// The answered plan, which stays in the chat (`plan_approval`).
fn plan_item(prompt: &Value, approved: bool, action: Option<&str>) -> Option<Value> {
    let text = str_of(prompt.get("input")?, "plan")?;
    let action = action.unwrap_or(if approved { "implement" } else { "reject" });
    Some(
        json!({ "type": "tool_call", "name": "plan_approval", "callId": prompt["id"],
        "status": "completed", "error": null, "detail": { "type": "plan", "text": text },
        "metadata": { "approved": approved, "actionId": action } }),
    )
}

/// `buildClaudeQuestionPermissionSummary`: a question's text and its choices.
fn question_summary(input: &Value) -> (Option<String>, Option<String>) {
    let questions = input.get("questions").and_then(Value::as_array);
    let question = questions.and_then(|q| q.iter().find(|q| q.is_object()));
    let Some(title) = question
        .and_then(|q| str_of(q, "question"))
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        return (None, None);
    };
    let options = question.and_then(|q| q.get("options")?.as_array());
    let labels: Vec<&str> = options
        .into_iter()
        .flatten()
        .filter_map(|o| o.as_str().or_else(|| str_of(o, "label")))
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let choices = (!labels.is_empty()).then(|| labels.join(" / "));
    (Some(title.to_string()), choices)
}

/// `normalizeClaudeAskUserQuestionRequestInput`: Claude leaves offering "Other" to its host.
fn question_input(mut input: Value) -> Value {
    let questions = input.get_mut("questions").and_then(Value::as_array_mut);
    for question in questions.into_iter().flatten() {
        if let Some(question) = question.as_object_mut() {
            question.insert("allowOther".into(), json!(true));
        }
    }
    input
}

/// `normalizeClaudeAskUserQuestionUpdatedInput`: clients key answers by a question's short
/// header, Claude by its full text; it also wants the questions back as it asked them.
fn question_answers(asked: &Value, updated: Option<&Value>) -> Value {
    let mut merged = asked.as_object().cloned().unwrap_or_default();
    let updated = updated.and_then(Value::as_object);
    merged.extend(updated.cloned().unwrap_or_default());
    let said = |v: Option<&Value>| {
        let text = v.and_then(Value::as_str);
        text.filter(|t| !t.trim().is_empty()).map(str::to_owned)
    };
    let given = updated.and_then(|u| u.get("answers")?.as_object());
    let mut answers = Map::new();
    let questions = merged.get_mut("questions").and_then(Value::as_array_mut);
    for question in questions.into_iter().flatten() {
        let Some(question) = question.as_object_mut() else {
            continue;
        };
        question.remove("allowOther");
        let (Some(text), Some(given)) = (said(question.get("question")), given) else {
            continue;
        };
        let header = said(question.get("header"));
        let answer = said(given.get(&text)).or_else(|| header.and_then(|h| said(given.get(&h))));
        if let Some(answer) = answer {
            answers.insert(text, json!(answer));
        }
    }
    if !answers.is_empty() {
        merged.insert("answers".into(), Value::Object(answers));
    }
    Value::Object(merged)
}

/// `handlePermissionRequest`: the `AgentPermissionRequest` for a `can_use_tool`. `before_plan`
/// is the mode the session was in before plan mode.
fn permission_request(provider: &str, request: &Value, before_plan: Option<&str>) -> Value {
    let name = str_of(request, "tool_name").unwrap_or("tool");
    let input = request.get("input").cloned().unwrap_or(json!({}));
    let kind = match name {
        "ExitPlanMode" => "plan",
        "AskUserQuestion" if input.get("questions").is_some_and(Value::is_array) => "question",
        _ => "tool",
    };
    let (question, choices) = match kind {
        "question" => question_summary(&input),
        _ => (None, None),
    };
    let input = match kind {
        "question" => question_input(input),
        _ => input,
    };
    let id = format!("permission-{}", uuid::Uuid::new_v4());
    let mut out = json!({ "id": id, "provider": provider, "name": name, "kind": kind,
                          "input": input });
    let mut metadata = Map::new();
    if let Some(t) = str_of(request, "tool_use_id") {
        metadata.insert("toolUseId".into(), json!(t));
    }
    // Why the CLI asks instead of running it: its own words, the kind of check, and the path.
    for (from, to) in [
        ("decision_reason", "reason"),
        ("decision_reason_type", "reasonType"),
        ("blocked_path", "blockedPath"),
    ] {
        let text = super::pi::strip_ansi(str_of(request, from).unwrap_or(""));
        if !text.trim().is_empty() {
            metadata.insert(to.into(), json!(text.trim()));
        }
    }
    if name == "ExitPlanMode" {
        if let Some(plan) = input.get("plan").filter(|p| p.is_string()) {
            metadata.insert("planText".into(), plan.clone());
        }
        out["actions"] = json!([
            { "id": "reject", "label": "Reject", "behavior": "deny", "variant": "danger", "intent": "dismiss" },
            { "id": "implement", "label": "Implement", "behavior": "allow", "variant": "primary", "intent": "implement" },
        ]);
        // Offered only to a user who had it on.
        if before_plan == Some(BYPASS) {
            let resume = json!({ "id": "implement_resume", "label": "Implement with Bypass",
                "behavior": "allow", "variant": "secondary", "intent": "implement_resume" });
            out["actions"].as_array_mut().unwrap().push(resume);
        }
    }
    if !metadata.is_empty() {
        out["metadata"] = Value::Object(metadata);
    }
    if kind == "tool" {
        let call = str_of(request, "tool_use_id").unwrap_or(&id).to_string();
        if let Some(detail) = super::claude_history::map_tool_call(
            name,
            Some(&call),
            input.clone(),
            Value::Null,
            "running",
            Value::Null,
        )
        .and_then(|item| item.get("detail").cloned())
        {
            out["detail"] = detail;
        }
    }
    for (key, summary) in [("title", question), ("description", choices)] {
        if let Some(v) = summary.or_else(|| str_of(request, key).map(str::to_owned)) {
            out[key] = json!(v);
        }
    }
    if let Some(s) = request
        .get("permission_suggestions")
        .filter(|s| s.is_array())
    {
        out["suggestions"] = s.clone();
    }
    out
}

/// `respondToPermission`: the CLI's `PermissionResult` for a client's response.
fn permission_result(request: &Value, response: &Value, tool_use_id: Option<&str>) -> Value {
    let mut result = if str_of(response, "behavior") == Some("allow") {
        let updated = response.get("updatedInput").filter(|v| v.is_object());
        let asked = request.get("input");
        let input = if str_of(request, "kind") == Some("question") {
            question_answers(asked.unwrap_or(&Value::Null), updated)
        } else {
            updated.or(asked).cloned().unwrap_or(json!({}))
        };
        let mut r = json!({ "behavior": "allow", "updatedInput": input });
        if let Some(p) = response.get("updatedPermissions").filter(|p| p.is_array()) {
            r["updatedPermissions"] = p.clone();
        }
        r
    } else {
        let mut r = json!({ "behavior": "deny",
            "message": str_of(response, "message").unwrap_or("Permission denied") });
        if response.get("interrupt") == Some(&json!(true)) {
            r["interrupt"] = json!(true);
        }
        r
    };
    if let Some(id) = tool_use_id {
        result["toolUseID"] = json!(id);
    }
    result
}

fn num(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// `readUsageTokenTotal`: input, cache writes, cache reads and output.
fn usage_total(u: &Value) -> Option<f64> {
    let total: f64 = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "output_tokens",
    ]
    .iter()
    .map(|k| num(u.get(*k)).unwrap_or(0.0))
    .sum();
    (total > 0.0).then_some(total)
}

/// `extractContextWindowSize`: the largest `contextWindow` in a result's `modelUsage`.
fn context_window_of(model_usage: Option<&Value>) -> Option<f64> {
    model_usage?
        .as_object()?
        .values()
        .filter_map(|m| num(m.get("contextWindow")).filter(|n| *n > 0.0))
        .reduce(f64::max)
}

/// `buildResultUsage` for a `result` frame: token totals, cost and the context meter.
/// `mapper` knows the last request's input plus output, from the partials.
fn usage(result: &Value, session: &Session, mapper: &TurnMapper) -> Option<Value> {
    let u = result.get("usage")?;
    let first = session.results.fetch_add(1, Ordering::SeqCst) == 0;
    let n = |k: &str| num(u.get(k)).unwrap_or(0.0);
    let mut out = json!({
        "inputTokens": n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens"),
        "cachedInputTokens": n("cache_read_input_tokens"),
        "outputTokens": n("output_tokens"),
    });
    if let Some(cost) = num(result.get("total_cost_usd")) {
        out["totalCostUsd"] = json!(cost);
    }
    let window = {
        let mut known = session.context_window.lock().unwrap();
        if let Some(w) = context_window_of(result.get("modelUsage")) {
            *known = Some(w);
        }
        *known
    };
    if let Some(w) = window {
        out["contextWindowMaxTokens"] = json!(w);
    }
    // The result's totals add up every request of the turn; the context holds the last one.
    let last_iteration = u
        .get("iterations")
        .and_then(Value::as_array)
        .and_then(|i| i.iter().rev().find(|v| v.is_object()))
        .and_then(usage_total);
    let used = mapper
        .stream_used()
        .or(last_iteration)
        .or_else(|| first.then(|| usage_total(u)).flatten())
        .or(mapper.compacted);
    if let Some(used) = used {
        out["contextWindowUsedTokens"] = json!(used);
    }
    Some(out)
}

/// Maps a turn's frames to `AgentStreamEvent`s.
struct TurnMapper {
    provider: String,
    converter: LiveConverter,
    /// Message ids whose text or reasoning already streamed as partials.
    streamed: std::collections::HashSet<String>,
    current: Option<String>,
    /// The running request's input and output tokens (`buildStreamUsageEvent`).
    stream_in: Option<f64>,
    stream_out: Option<f64>,
    context_window: Option<f64>,
    /// What the context holds after a compaction, until the next request says.
    compacted: Option<f64>,
    tasks: SharedTasks,
    todos: Arc<Mutex<TaskState>>,
}

impl TurnMapper {
    fn timeline(&self, item: Value) -> Value {
        json!({ "type": "timeline", "provider": self.provider, "item": item })
    }

    /// The request's tokens so far, once the request has started.
    fn stream_used(&self) -> Option<f64> {
        let used = self.stream_in? + self.stream_out?;
        (used > 0.0).then_some(used)
    }

    fn usage_updated(&self) -> Vec<Value> {
        let Some(used) = self.stream_used() else {
            return Vec::new();
        };
        let mut usage = json!({ "contextWindowUsedTokens": used });
        if let Some(w) = self.context_window {
            usage["contextWindowMaxTokens"] = json!(w);
        }
        vec![json!({ "type": "usage_updated", "provider": self.provider, "usage": usage })]
    }

    /// The compaction markers (`appendSystemMessageEvents`) and the context left after one.
    fn system(&mut self, frame: &Value) -> Vec<Value> {
        match str_of(frame, "subtype") {
            Some("status") if str_of(frame, "status") == Some("compacting") => {
                vec![self.timeline(json!({ "type": "compaction", "status": "loading" }))]
            }
            Some("compact_boundary") => {
                let after = ["compact_metadata", "compactMetadata", "compactionMetadata"]
                    .iter()
                    .find_map(|k| frame.get(*k).filter(|m| m.is_object()))
                    .and_then(|m| num(m.get("postTokens").or_else(|| m.get("post_tokens"))));
                (self.stream_in, self.stream_out) = (None, None);
                self.compacted = after;
                let mut usage = json!({});
                if let Some(window) = self.context_window {
                    usage["contextWindowMaxTokens"] = json!(window);
                }
                if let Some(after) = after {
                    usage["contextWindowUsedTokens"] = json!(after);
                }
                vec![
                    self.timeline(super::claude_history::compaction_item(frame)),
                    json!({ "type": "usage_updated", "provider": self.provider, "usage": usage }),
                ]
            }
            // A background command finished. A sub-agent's own card says so already.
            Some("task_notification") => {
                if self.tasks.lock().unwrap().owns_notification(frame) {
                    return Vec::new();
                }
                let items = self.converter.convert(frame);
                items.into_iter().map(|i| self.timeline(i)).collect()
            }
            _ => Vec::new(),
        }
    }

    /// `buildSubagentToolCallCard`: a Task (or Agent) call shows as a `sub_agent` card, not an
    /// `unknown` one.
    fn subagent_card(&mut self, mut item: Value) -> Value {
        let name = str_of(&item, "name").unwrap_or("");
        if str_of(&item, "type") != Some("tool_call") || !matches!(name, "Task" | "Agent") {
            return item;
        }
        let call = str_of(&item, "callId").unwrap_or("").to_string();
        let input = item
            .pointer("/detail/input")
            .cloned()
            .unwrap_or(Value::Null);
        item["detail"] = self.tasks.lock().unwrap().card(&call, &input);
        item
    }

    fn map(&mut self, frame: &Value) -> Vec<Value> {
        // Sub-agent frames belong to the sub-agent's pane, not the parent's timeline.
        if frame
            .get("parent_tool_use_id")
            .is_some_and(|p| !p.is_null())
        {
            return Vec::new();
        }
        match str_of(frame, "type").unwrap_or("") {
            "stream_event" => {
                let event = frame.get("event").cloned().unwrap_or(Value::Null);
                match str_of(&event, "type").unwrap_or("") {
                    "message_start" => {
                        self.current = event
                            .pointer("/message/id")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        // `readStreamRequestInputTokens`.
                        let usage = event.pointer("/message/usage");
                        match usage.and_then(|u| num(u.get("input_tokens"))) {
                            Some(input) if input >= 0.0 => {
                                let u = usage.unwrap();
                                self.stream_in = Some(
                                    input
                                        + num(u.get("cache_creation_input_tokens")).unwrap_or(0.0)
                                        + num(u.get("cache_read_input_tokens")).unwrap_or(0.0),
                                );
                                self.stream_out = Some(0.0);
                                self.usage_updated()
                            }
                            _ => Vec::new(),
                        }
                    }
                    "message_delta" => {
                        match num(event.pointer("/usage/output_tokens")).filter(|n| *n >= 0.0) {
                            Some(out) => {
                                self.stream_out = Some(out);
                                self.usage_updated()
                            }
                            None => Vec::new(),
                        }
                    }
                    "content_block_delta" => {
                        let delta = event.get("delta").cloned().unwrap_or(Value::Null);
                        let message = self.current.clone().unwrap_or_default();
                        let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
                        let item = match str_of(&delta, "type") {
                            Some("text_delta") => str_of(&delta, "text").map(|t| {
                                json!({ "type": "assistant_message", "text": t,
                                        "messageId": format!("{message}:{index}") })
                            }),
                            Some("thinking_delta") => str_of(&delta, "thinking")
                                .map(|t| json!({ "type": "reasoning", "text": t })),
                            _ => None,
                        };
                        if item.is_some() && !message.is_empty() {
                            self.streamed.insert(message);
                        }
                        item.map(|i| vec![self.timeline(i)]).unwrap_or_default()
                    }
                    _ => Vec::new(),
                }
            }
            "system" => self.system(frame),
            "assistant" | "user" => {
                let streamed = frame
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| self.streamed.contains(id));
                // Live user frames are tool results, never the prompt (no replay).
                let todos = self.todos.lock().unwrap().observe(frame);
                let items = self.converter.convert(frame);
                todos
                    .into_iter()
                    .chain(items)
                    .map(|item| self.subagent_card(item))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .filter(|item| {
                        let kind = str_of(item, "type").unwrap_or("");
                        if kind == "user_message" {
                            return false;
                        }
                        let image = str_of(item, "text").is_some_and(|t| t.starts_with("!["));
                        !(streamed
                            && (kind == "reasoning" || kind == "assistant_message")
                            && !image)
                    })
                    .map(|item| self.timeline(item))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// Running tool calls as canceled (`flushPendingToolCalls`).
    fn flush(&mut self) -> Vec<Value> {
        self.converter
            .take_running()
            .into_iter()
            .filter_map(|(id, name, input)| {
                super::claude_history::map_tool_call(
                    &name,
                    Some(&id),
                    input,
                    Value::Null,
                    "canceled",
                    Value::Null,
                )
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|item| {
                let item = self.subagent_card(item);
                self.timeline(item)
            })
            .collect()
    }
}

/// Where the account's transcripts live: its config dir, the provider's
/// `CLAUDE_CONFIG_DIR`, then the default one.
fn transcript_dirs(spec: &ProviderSpec, account: &Option<Option<String>>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = account_config_dir(account)
        .map(PathBuf::from)
        .into_iter()
        .collect();
    let spec_dir = spec
        .env
        .get("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    for dir in spec_dir
        .into_iter()
        .chain([super::claude_history::config_dir()])
    {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// `ClaudeConversationRewindTarget`.
#[derive(Debug, PartialEq)]
enum RewindTarget {
    /// The first turn: start over in a new, empty session.
    Fresh,
    /// Keep everything up to this assistant entry (the previous turn's reply).
    Fork(String),
}

/// `resolveConversationRewindTarget` over the transcript's turn anchors: each visible
/// user entry opens a turn, and the last assistant entry after it closes it.
fn rewind_target(transcript: &str, message_id: &str) -> Result<RewindTarget, String> {
    let anchors = turn_anchors(transcript);
    let index = anchors
        .iter()
        .position(|(u, _)| u == message_id)
        .ok_or_else(|| {
            format!("Claude rewind target {message_id} is not in the tracked conversation")
        })?;
    if index == 0 {
        return Ok(RewindTarget::Fresh);
    }
    anchors[index - 1].1.clone().map(RewindTarget::Fork).ok_or_else(|| {
        format!(
            "Claude rewind cannot preserve turn {index} because its assistant response id was not observed"
        )
    })
}

/// The conversation's turns: the uuid of the user's message, and of the last reply to it.
fn turn_anchors(transcript: &str) -> Vec<(String, Option<String>)> {
    let mut anchors: Vec<(String, Option<String>)> = Vec::new();
    for entry in transcript
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|e| e.get("isSidechain") != Some(&Value::Bool(true)))
    {
        let Some(uuid) = str_of(&entry, "uuid") else {
            continue;
        };
        match str_of(&entry, "type") {
            Some("user")
                if !super::claude_history::is_synthetic_history_user_entry(&entry)
                    && !super::claude_history::is_tool_result_user_entry(&entry) =>
            {
                if !anchors.iter().any(|(u, _)| u == uuid) {
                    anchors.push((uuid.to_string(), None));
                }
            }
            Some("assistant") => {
                if let Some(last) = anchors.last_mut() {
                    last.1 = Some(uuid.to_string());
                }
            }
            _ => {}
        }
    }
    anchors
}

/// The last entry of the main thread with no tool call open before it: a conversation copied in
/// the middle of a turn goes on from there.
fn last_settled(transcript: &str) -> Option<String> {
    let mut open: HashSet<String> = HashSet::new();
    let mut last = None;
    for entry in transcript
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|e| e.get("isSidechain") != Some(&Value::Bool(true)))
    {
        let kind = str_of(&entry, "type").unwrap_or("");
        let Some(uuid) = str_of(&entry, "uuid") else {
            continue;
        };
        if !matches!(kind, "user" | "assistant" | "attachment" | "system") {
            continue;
        }
        let content = entry.pointer("/message/content").and_then(Value::as_array);
        for block in content.into_iter().flatten() {
            match str_of(block, "type") {
                Some("tool_use") => open.extend(str_of(block, "id").map(str::to_owned)),
                Some("tool_result") => {
                    open.remove(str_of(block, "tool_use_id").unwrap_or(""));
                }
                // The user's words after a stop: what was open then never gets an answer.
                Some("text") if kind == "user" => open.clear(),
                _ => {}
            }
        }
        if kind == "user"
            && entry
                .pointer("/message/content")
                .is_some_and(Value::is_string)
        {
            open.clear();
        }
        if open.is_empty() {
            last = Some(uuid.to_string());
        }
    }
    last
}

/// The SDK's `forkSession(sessionId, { upToMessageId })`: the main-thread entries up to
/// and including `up_to`, re-keyed to fresh uuids under a new session id. Returns the
/// new session id and its JSONL.
fn fork_transcript(
    transcript: &str,
    session_id: &str,
    up_to: &str,
) -> Result<(String, String), String> {
    const KINDS: [&str; 5] = ["user", "assistant", "attachment", "system", "progress"];
    let mut entries: Vec<Value> = Vec::new();
    let (mut replacements, mut relocated, mut atis, mut title) = (Vec::new(), None, None, None);
    for entry in transcript
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        let kind = str_of(&entry, "type").unwrap_or("");
        let own = str_of(&entry, "sessionId") == Some(session_id);
        if KINDS.contains(&kind) && str_of(&entry, "uuid").is_some() {
            if entry.get("isSidechain") != Some(&Value::Bool(true)) {
                entries.push(entry);
            }
        } else if kind == "content-replacement" && own {
            if let Some(list) = entry.get("replacements").and_then(Value::as_array) {
                replacements.extend(list.iter().cloned());
            }
        } else if kind == "relocated" && own {
            relocated = str_of(&entry, "relocatedCwd")
                .filter(|c| !c.is_empty())
                .map(str::to_owned);
        } else if kind == "atis-latch" && own {
            atis = str_of(&entry, "atis").map(str::to_owned);
        } else if kind == "custom-title" || kind == "summary" {
            if let Some(t) = str_of(&entry, "customTitle").or(str_of(&entry, "aiTitle")) {
                title = Some(t.to_string());
            }
        }
    }
    let end = entries
        .iter()
        .position(|e| str_of(e, "uuid") == Some(up_to))
        .ok_or_else(|| format!("Message {up_to} not found in session {session_id}"))?;
    entries.truncate(end + 1);
    let ids: HashMap<String, String> = entries
        .iter()
        .filter_map(|e| str_of(e, "uuid"))
        .map(|u| (u.to_string(), uuid::Uuid::new_v4().to_string()))
        .collect();
    let by_uuid: HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|e| Some((str_of(e, "uuid")?, e)))
        .collect();
    let kept: Vec<&Value> = entries
        .iter()
        .filter(|e| str_of(e, "type") != Some("progress"))
        .collect();
    if kept.is_empty() {
        return Err(format!("Session {session_id} has no messages to fork"));
    }
    let forked = uuid::Uuid::new_v4().to_string();
    let now = crate::now_iso8601();
    let mut out = String::new();
    let mut push = |v: Value| {
        out.push_str(&v.to_string());
        out.push('\n');
    };
    for (i, entry) in kept.iter().enumerate() {
        let original = str_of(entry, "uuid").unwrap_or("").to_string();
        // Parent: the nearest non-progress ancestor.
        let mut parent = Value::Null;
        let mut cursor = str_of(entry, "parentUuid").map(str::to_owned);
        while let Some(id) = cursor {
            let Some(p) = by_uuid.get(id.as_str()) else {
                break;
            };
            if str_of(p, "type") != Some("progress") {
                parent = ids.get(&id).map(|n| json!(n)).unwrap_or(Value::Null);
                break;
            }
            cursor = str_of(p, "parentUuid").map(str::to_owned);
        }
        let mut next = (*entry).clone();
        let obj = next.as_object_mut().unwrap();
        if let Some(logical) = entry.get("logicalParentUuid") {
            let mapped = logical
                .as_str()
                .map(|l| ids.get(l).map(|n| json!(n)).unwrap_or(Value::Null))
                .unwrap_or(logical.clone());
            obj.insert("logicalParentUuid".into(), mapped);
        }
        obj.insert("uuid".into(), json!(ids[&original]));
        obj.insert("parentUuid".into(), parent);
        obj.insert("sessionId".into(), json!(forked));
        obj.insert("isSidechain".into(), json!(false));
        if i == kept.len() - 1 {
            obj.insert("timestamp".into(), json!(now));
        }
        for key in [
            "teamName",
            "agentName",
            "sessionKind",
            "slug",
            "sourceToolAssistantUUID",
        ] {
            obj.remove(key);
        }
        obj.insert(
            "forkedFrom".into(),
            json!({ "sessionId": session_id, "messageUuid": original }),
        );
        push(next);
    }
    if !replacements.is_empty() {
        push(json!({ "type": "content-replacement", "sessionId": forked,
                     "replacements": replacements, "uuid": uuid::Uuid::new_v4().to_string(),
                     "timestamp": now }));
    }
    if let Some(atis) = atis {
        push(json!({ "type": "atis-latch", "sessionId": forked, "atis": atis }));
    }
    if let Some(cwd) = relocated {
        push(json!({ "type": "relocated", "sessionId": forked, "relocatedCwd": cwd }));
    }
    let title = format!(
        "{} (fork)",
        title.unwrap_or_else(|| "Forked session".into())
    );
    push(
        json!({ "type": "custom-title", "sessionId": forked, "customTitle": title,
                 "uuid": uuid::Uuid::new_v4().to_string(), "timestamp": now }),
    );
    Ok((forked, out))
}

impl ClaudeNativeProvider {
    fn transcript(&self, input: &TurnInput, session_id: &str) -> Option<PathBuf> {
        let dirs = transcript_dirs(&self.spec, &input.provider_account_id);
        super::claude_history::find_transcript(&dirs, &input.cwd, session_id)
    }

    /// The transcript the next turn goes on in, once there is one.
    fn next_transcript(&self, input: &TurnInput) -> Option<PathBuf> {
        let session = self.sessions.lock().unwrap().get(&input.agent_id).cloned();
        let live = session.and_then(|s| s.session_id.lock().unwrap().clone());
        let stored = || resume_of(input);
        self.transcript(input, &live.or_else(stored)?)
    }

    /// The agent's session, started (or restarted when its launch settings changed).
    async fn session(&self, input: &TurnInput) -> Result<Arc<Session>, String> {
        let plan = self.plan(input);
        let existing = self.sessions.lock().unwrap().get(&input.agent_id).cloned();
        let mut resume = resume_of(input);
        if let Some(session) = existing {
            let current = session.key == plan.key && !session.outdated.load(Ordering::SeqCst);
            if session.alive.load(Ordering::SeqCst) && current {
                return Ok(session);
            }
            if let Some(id) = session.session_id.lock().unwrap().clone() {
                resume = Some(id);
            }
            session.kill().await;
        }
        let mode = launch_mode(&self.spec, input);
        let model = model_of(input);
        let fresh = resume.as_ref().is_some_and(|id| {
            let mut fresh = self.fresh.lock().unwrap();
            if !fresh.contains(id) {
                return false;
            }
            let dirs = transcript_dirs(&self.spec, &input.provider_account_id);
            if super::claude_history::find_transcript(&dirs, &input.cwd, id).is_some() {
                fresh.remove(id);
                return false;
            }
            true
        });
        let session = spawn_session(
            &plan,
            resume.as_deref(),
            fresh,
            mode.as_deref(),
            model.as_deref(),
        )
        .map_err(|e| format!("could not start claude ({}): {e}", plan.command))?;
        if let Some(id) = resume.filter(|_| !fresh) {
            // Claude refers to the tasks it has by id alone.
            let dirs = transcript_dirs(&self.spec, &input.provider_account_id);
            let cwd = input.cwd.clone();
            let read = tokio::task::spawn_blocking(move || {
                super::claude_history::find_transcript(&dirs, &cwd, &id)
                    .map(|path| TaskState::of_transcript(&path))
            });
            if let Ok(Some(todos)) = read.await {
                *session.todos.lock().unwrap() = todos;
            }
        }
        if let Err(e) = initialize(&session, plan.append_system_prompt.as_deref(), plan.chat).await
        {
            session.kill().await;
            return Err(format!("claude did not initialize: {e}"));
        }
        let commands = session.init.lock().unwrap().get("commands").cloned();
        if let Some(commands) = commands {
            let key = super::sidecar::commands_key(input);
            let listed = (Instant::now(), commands_of(&commands));
            self.commands.lock().await.insert(key, listed);
        }
        if let Some(models) = session.init.lock().unwrap().get("models").cloned() {
            record_fast_models(&models);
            *self.models.lock().unwrap() = Some(models);
        }
        self.sessions
            .lock()
            .unwrap()
            .insert(input.agent_id.clone(), session.clone());
        if !input.is_internal() {
            tokio::spawn(watch_transcript(Arc::downgrade(&session)));
        }
        Ok(session)
    }

    fn handle_for(&self, session_id: &str, input: &TurnInput) -> Value {
        let mut metadata = input.config.as_object().cloned().unwrap_or_default();
        metadata.insert("provider".into(), json!(self.spec.id));
        metadata.insert("cwd".into(), json!(input.cwd));
        json!({ "provider": self.spec.id, "sessionId": session_id,
                "nativeHandle": session_id, "metadata": metadata })
    }
}

/// `AgentSlashCommand[]` from the CLI's `SlashCommand[]`.
fn commands_of(commands: &Value) -> Value {
    // By name, the first of each; `/rewind` is Frogg's own (`rewind_command`).
    let mut listed = std::collections::BTreeMap::new();
    for c in commands.as_array().into_iter().flatten() {
        let Some(name) = str_of(c, "name") else {
            continue;
        };
        listed.entry(name).or_insert_with(|| {
            json!({ "name": name,
                "description": c.get("description").cloned().unwrap_or(json!("")),
                "argumentHint": c.get("argumentHint").cloned().unwrap_or(json!("")),
                "kind": if ROOT_ONLY_COMMANDS.contains(&name) { "command" } else { "skill" } })
        });
    }
    listed.entry("rewind").or_insert_with(|| {
        json!({ "name": "rewind", "argumentHint": "[user_message_uuid]",
            "description": "Rewind tracked files to a previous user message" })
    });
    Value::Array(listed.into_values().collect())
}

/// `CLAUDE_ROOT_ONLY_COMMANDS`: Claude's own commands; the others are skills.
const ROOT_ONLY_COMMANDS: &[&str] = &[
    "clear",
    "compact",
    "context",
    "debug",
    "extra-usage",
    "heapdump",
    "init",
    "loop",
    "schedule",
    "usage",
];

/// A command that is not a message for Claude (`resolveSlashCommandInvocation`): it cannot be
/// sent into a turn.
fn is_root_command(prompt: &str) -> bool {
    let name = prompt.trim_start().strip_prefix('/');
    name.and_then(|n| n.split_whitespace().next())
        .is_some_and(|n| n == "rewind" || ROOT_ONLY_COMMANDS.contains(&n))
}

/// The argument of a `/rewind` prompt; None for any other.
fn rewind_argument(prompt: &str) -> Option<&str> {
    let rest = prompt.trim().strip_prefix("/rewind")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace))
        .then(|| rest.split_whitespace().next().unwrap_or(""))
}

/// `/rewind [uuid]`: puts the files back as they were at that message, or at the latest one
/// that has a checkpoint. Returns what to tell the user.
async fn rewind_command(
    session: &Session,
    spec: &ProviderSpec,
    input: &TurnInput,
    wanted: &str,
) -> Result<String, String> {
    let candidates = if !wanted.is_empty() {
        uuid::Uuid::parse_str(wanted).map_err(|_| {
            "Invalid message UUID. Usage: /rewind <user_message_uuid> or /rewind".to_string()
        })?;
        vec![wanted.to_string()]
    } else {
        let id = session.session_id.lock().unwrap().clone();
        let dirs = transcript_dirs(spec, &input.provider_account_id);
        let mut ids: Vec<String> = id
            .or_else(|| Some(input.resume_id().to_string()))
            .and_then(|id| super::claude_history::find_transcript(&dirs, &input.cwd, &id))
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| turn_anchors(&text).into_iter().map(|(u, _)| u).collect())
            .unwrap_or_default();
        ids.reverse();
        ids
    };
    let mut error =
        "No prior user message available to rewind. Use /rewind <user_message_uuid>.".to_string();
    for id in candidates {
        let reply = session
            .control(json!({ "subtype": "rewind_files", "user_message_id": id }))
            .await;
        match reply {
            Ok(reply) if reply.get("canRewind") != Some(&json!(false)) => {
                let files = reply.get("filesChanged").and_then(Value::as_array);
                let stats = files.map_or(String::new(), |f| {
                    let s = if f.len() == 1 { "" } else { "s" };
                    format!(" ({} file{s})", f.len())
                });
                return Ok(format!("Rewound tracked files to message {id}{stats}."));
            }
            Ok(reply) => {
                error = str_of(&reply, "error").map_or_else(
                    || format!("No file checkpoint found for message {id}."),
                    str::to_owned,
                )
            }
            Err(e) => error = e,
        }
    }
    Err(error)
}

/// `CLAUDE_EFFORT_LABELS`, in the order the picker shows them.
const EFFORT_LABELS: &[(&str, &str)] = &[
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra High"),
    ("max", "Max"),
];
const DEFAULT_THINKING: &str = "low";
/// Models a Claude settings.json can name (`CLAUDE_SETTINGS_MODEL_ENV_KEYS`).
const SETTINGS_MODELS: &[&str] = &[
    "model",
    "env.ANTHROPIC_MODEL",
    "env.ANTHROPIC_SMALL_FAST_MODEL",
    "env.ANTHROPIC_DEFAULT_OPUS_MODEL",
    "env.ANTHROPIC_DEFAULT_SONNET_MODEL",
    "env.ANTHROPIC_DEFAULT_HAIKU_MODEL",
];

/// `toEffortLevels` + `buildClaudeThinkingOptions` for a `ModelInfo`.
fn thinking_options(model: &Value) -> Option<Value> {
    let supports = model.get("supportsEffort").and_then(Value::as_bool);
    let mut levels = strings(model.get("supportedEffortLevels"));
    if supports == Some(false) || (levels.is_empty() && supports != Some(true)) {
        return None;
    }
    if levels.is_empty() {
        levels = ["low", "medium", "high", "max"].map(str::to_owned).to_vec();
    }
    let mut options = Vec::new();
    if model.get("supportsAdaptiveThinking") == Some(&json!(true)) {
        options.push(json!({ "id": "off", "label": "Off" }));
    }
    for level in &levels {
        let label = EFFORT_LABELS.iter().find(|(id, _)| id == level);
        let mut option = json!({ "id": level, "label": label.map_or(level.as_str(), |l| l.1) });
        if level == DEFAULT_THINKING {
            option["isDefault"] = json!(true);
        }
        options.push(option);
    }
    if levels.iter().any(|l| l == "xhigh") {
        options.push(json!({ "id": "ultracode", "label": "Ultra Code" }));
    }
    Some(Value::Array(options))
}

/// The ids a `ModelInfo` answers to: its own, then the wire id it resolves to.
fn model_ids(model: &Value) -> Vec<&str> {
    let mut ids: Vec<&str> = ["value", "resolvedModel"]
        .iter()
        .filter_map(|k| str_of(model, k))
        .collect();
    ids.dedup();
    ids
}

fn record_fast_models(models: &Value) {
    let ids = models
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m.get("supportsFastMode") == Some(&json!(true)))
        .flat_map(model_ids)
        .map(str::to_owned);
    super::claude_history::record_fast_models(ids);
}

/// `Default (Opus 5.6)` for the CLI's "Default (recommended)" row: the name of the model it
/// resolves to, from that model's own row, else its id. None for any other row, and when the
/// CLI does not say what the default is.
fn default_label(model: &Value, models: &Value) -> Option<String> {
    if str_of(model, "value") != Some("default") {
        return None;
    }
    let resolved = str_of(model, "resolvedModel")?;
    let named = models
        .as_array()?
        .iter()
        .find(|m| str_of(m, "value") != Some("default") && model_ids(m).contains(&resolved));
    let name = named
        .and_then(|m| str_of(m, "displayName"))
        .unwrap_or(resolved);
    Some(format!("Default ({name})"))
}

/// `buildClaudeModelDefinitions`: `AgentModelDefinition[]` from the CLI's `ModelInfo[]`.
/// `windows` holds the context windows seen so far, by model id.
fn models_of(models: &Value, windows: &HashMap<String, f64>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for model in models.as_array().into_iter().flatten() {
        let Some(id) = str_of(model, "value") else {
            continue;
        };
        let label = str_of(model, "displayName").unwrap_or(id);
        let label = default_label(model, models).unwrap_or_else(|| label.to_owned());
        let mut row = json!({ "provider": "claude", "id": id, "label": label });
        if let Some(d) = str_of(model, "description") {
            row["description"] = json!(d);
        }
        if let Some(window) = windows.get(id) {
            row["contextWindowMaxTokens"] = json!(window);
        }
        let aliases: Vec<&str> = model_ids(model).into_iter().filter(|a| *a != id).collect();
        if !aliases.is_empty() {
            row["aliases"] = json!(aliases);
        }
        if let Some(options) = thinking_options(model) {
            row["thinkingOptions"] = options;
            row["defaultThinkingOptionId"] = json!(DEFAULT_THINKING);
        }
        // The CLI lists its preferred model first.
        if out.is_empty() {
            row["isDefault"] = json!(true);
        }
        out.push(row);
    }
    out
}

/// `readClaudeSettingsModels`: the models the settings.json in `config_dir` names that the
/// catalogue does not have, by id or alias.
fn add_settings_models(models: &mut Vec<Value>, config_dir: &std::path::Path) {
    let settings = std::fs::read_to_string(config_dir.join("settings.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    for key in SETTINGS_MODELS {
        let value = settings.pointer(&format!("/{}", key.replace('.', "/")));
        let Some(id) = value
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|i| !i.is_empty())
        else {
            continue;
        };
        let known = models.iter().any(|m| {
            str_of(m, "id") == Some(id) || strings(m.get("aliases")).iter().any(|a| a == id)
        });
        if !known {
            models.push(json!({ "provider": "claude", "id": id, "label": id,
                "description": format!("From Claude settings.json {key}") }));
        }
    }
}

impl Provider for ClaudeNativeProvider {
    fn id(&self) -> &str {
        &self.spec.id
    }
    fn capabilities(&self) -> Value {
        self.capabilities.clone()
    }
    fn modes(&self) -> Value {
        self.modes.clone()
    }
    fn assigns_session_id(&self) -> bool {
        true
    }
    fn importable_sessions(&self, cwd: Option<String>, limit: usize) -> BoxValue {
        super::sidecar::claude_importable_sessions(
            super::sidecar::spec_config_dir(&self.spec),
            cwd,
            limit,
        )
    }
    fn earlier_sessions(&self, cwd: String, limit: usize) -> BoxValue {
        super::sidecar::claude_earlier_sessions(
            super::sidecar::spec_config_dir(&self.spec),
            cwd,
            limit,
        )
    }
    fn persistence_handle(&self, agent_id: &str) -> Option<Value> {
        self.handles.lock().unwrap().get(agent_id).cloned()
    }
    fn launch_command(&self) -> Option<String> {
        self.binary().into_iter().next()
    }
    fn available(&self) -> bool {
        super::provider::on_path(&self.binary()[0])
    }
    fn async_history(&self) -> bool {
        true
    }
    fn stored_history(&self, persistence: Value) -> BoxHistory {
        self.load_history(persistence)
    }
    fn load_history(&self, persistence: Value) -> BoxHistory {
        let dir = super::sidecar::spec_config_dir(&self.spec);
        Box::pin(async move {
            let load = move || super::sidecar::claude_native_history(dir, &persistence);
            tokio::task::spawn_blocking(load)
                .await
                .map(Option::unwrap_or_default)
                .map_err(|e| e.to_string())
        })
    }
    fn process_id(&self, agent_id: &str) -> Option<u32> {
        let session = self.sessions.lock().unwrap().get(agent_id).cloned()?;
        session
            .alive
            .load(Ordering::SeqCst)
            .then_some(session.pid)
            .flatten()
    }
    fn features(&self, _agent_id: &str, config: &Value) -> Option<Value> {
        Some(super::claude_history::features(config))
    }
    fn check_feature(&self, config: &Value, id: &str, value: &Value) -> Result<(), String> {
        super::claude_history::check_feature(config, id, value)
    }
    fn draft_features(&self, cwd: &str, config: &Value) -> Option<BoxValue> {
        Some(super::claude_history::draft_features(
            self.models(cwd),
            config,
        ))
    }
    fn supports_steer(&self) -> bool {
        true
    }
    fn steer(
        &self,
        agent_id: &str,
        prompt: String,
        images: Vec<ImageInput>,
        message_id: Option<String>,
        clear_permissions: bool,
    ) -> BoxSteer {
        let session = self.sessions.lock().unwrap().get(agent_id).cloned();
        let session = session.filter(|_| !is_root_command(&prompt));
        let mut frame = self.prompt_frame(&prompt, &images, message_id.as_deref());
        frame["priority"] = json!("next");
        Box::pin(async move {
            match session {
                Some(session) => session.steer(&frame, clear_permissions).await,
                None => Ok(false),
            }
        })
    }
    fn configure(&self, agent_id: &str, changes: Value) -> BoxValue {
        let (settings, sessions) = (self.settings_of(agent_id), self.sessions.clone());
        let agent_id = agent_id.to_string();
        Box::pin(async move {
            let _held = settings.lock().await;
            let session = sessions.lock().unwrap().get(&agent_id).cloned();
            // Without a process, the next one starts with the stored settings.
            let Some(session) = session.filter(|s| s.alive.load(Ordering::SeqCst)) else {
                return Ok(Value::Null);
            };
            if let Some(mode) = changes.get("modeId") {
                let mode = mode.as_str().unwrap_or("default");
                session.change_mode(mode).await?;
            }
            if let Some(model) = changes.get("model") {
                let model = model.as_str().map(str::trim);
                let model = model.filter(|m| !m.is_empty() && *m != "default");
                session.change_model(model).await?;
            }
            // Thinking is a launch flag: the next turn restarts the process with it.
            if changes.get("thinkingOptionId").is_some() && session.busy.load(Ordering::SeqCst) {
                return Ok(json!({ "type": "warning",
                    "message": "Thinking level applies next turn" }));
            }
            Ok(Value::Null)
        })
    }
    fn close(&self, agent_id: &str) -> BoxResult {
        self.settings.lock().unwrap().remove(agent_id);
        let session = self.sessions.lock().unwrap().remove(agent_id);
        // The manager keeps the handle; a closed session's must not outlive a clean cut.
        self.handles.lock().unwrap().remove(agent_id);
        Box::pin(async move {
            if let Some(session) = session {
                session.kill().await;
                if let Some(transcript) = internal_transcript(&session) {
                    std::fs::remove_file(transcript).map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        })
    }
    fn list_commands(&self, _agent_id: Option<&str>, cwd: &str, config: Value) -> BoxValue {
        let input = super::sidecar::commands_input(cwd, &config);
        let (cache, plan) = (self.commands.clone(), self.plan(&input));
        Box::pin(async move {
            let key = super::sidecar::commands_key(&input);
            let mut cache = cache.lock().await;
            if let Some(known) = super::sidecar::known_commands(&cache, &key) {
                return Ok(known);
            }
            // A process just for `initialize`, as for the models.
            let session = spawn_session(&plan, None, false, None, None)
                .map_err(|e| format!("could not start claude: {e}"))?;
            let reply = initialize(&session, None, plan.chat).await;
            session.kill().await;
            let commands = commands_of(&reply?["commands"]);
            cache.insert(key, (Instant::now(), commands.clone()));
            Ok(commands)
        })
    }
    fn models(&self, cwd: &str) -> BoxValue {
        let (cache, windows) = (self.models.clone(), self.windows.clone());
        let cached = cache.lock().unwrap().clone();
        let config_dir = super::sidecar::spec_config_dir(&self.spec)
            .unwrap_or_else(super::claude_history::config_dir);
        let plan = self.plan(&TurnInput {
            cwd: cwd.to_string(),
            config: json!({}),
            ..Default::default()
        });
        Box::pin(async move {
            let reported = match cached {
                Some(cached) => cached,
                None => {
                    // A short-lived process just for `initialize`, as the SDK's catalog fetch
                    // does.
                    let session = spawn_session(&plan, None, false, None, None)
                        .map_err(|e| format!("could not start claude: {e}"))?;
                    let reply = initialize(&session, None, false).await;
                    session.kill().await;
                    let reported = reply?["models"].clone();
                    record_fast_models(&reported);
                    *cache.lock().unwrap() = Some(reported.clone());
                    reported
                }
            };
            let mut list = models_of(&reported, &windows.lock().unwrap());
            add_settings_models(&mut list, &config_dir);
            let list = Value::Array(list);
            super::claude_history::record_model_labels(&list);
            Ok(list)
        })
    }
    /// `revertFiles` / `revertConversation` / `revertBoth` (claude/rewind.ts): files go
    /// through the CLI's `rewind_files`; the conversation forks the transcript up to the
    /// previous turn's reply like the SDK's `forkSession`, or starts a fresh session
    /// when the first turn is the target.
    fn rewind(
        &self,
        session_id: &str,
        message_id: &str,
        mode: &str,
        agent: &TurnInput,
    ) -> BoxResult {
        let live = self
            .sessions
            .lock()
            .unwrap()
            .iter()
            .find(|(_, s)| s.session_id.lock().unwrap().as_deref() == Some(session_id))
            .map(|(k, s)| (k.clone(), s.clone()));
        let (sessions, rewound, fresh) = (
            self.sessions.clone(),
            self.rewound.clone(),
            self.fresh.clone(),
        );
        // A message sent through this daemon goes by the client's id for it.
        let known = self.prompt_ids.lock().unwrap().get(message_id).cloned();
        let (session_id, message_id, mode) = (
            session_id.to_string(),
            known.unwrap_or_else(|| message_id.to_string()),
            mode.to_string(),
        );
        let spec = self.spec.clone();
        let plan = self.plan(agent);
        let (cwd, account, agent_id) = (
            agent.cwd.clone(),
            agent.provider_account_id.clone(),
            agent.agent_id.clone(),
        );
        Box::pin(async move {
            if !matches!(mode.as_str(), "files" | "conversation" | "both") {
                return Err(format!("Unknown rewind mode {mode}"));
            }
            if mode != "files" && session_id.is_empty() {
                return Err("Claude session is not ready for rewind".into());
            }
            // Validate the conversation target before touching files.
            let fork = if mode == "files" {
                None
            } else {
                let dirs = transcript_dirs(&spec, &account);
                let path = super::claude_history::find_transcript(&dirs, &cwd, &session_id)
                    .ok_or_else(|| format!("Claude session {session_id} has no transcript"))?;
                let content = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                Some((path, content.clone(), rewind_target(&content, &message_id)?))
            };
            if mode != "conversation" {
                // No running process (never sent, crashed or unloaded): resume the session
                // in a short-lived one for the rewind, as Node's `ensureQuery` does.
                let (session, temporary) = match live.as_ref() {
                    Some((_, s)) => (s.clone(), false),
                    None => {
                        if session_id.is_empty() {
                            return Err("Claude session is not ready for rewind".into());
                        }
                        let s = spawn_session(&plan, Some(&session_id), false, None, None)
                            .map_err(|e| format!("could not start claude: {e}"))?;
                        if let Err(e) =
                            initialize(&s, plan.append_system_prompt.as_deref(), plan.chat).await
                        {
                            s.kill().await;
                            return Err(format!("claude did not initialize: {e}"));
                        }
                        (s, true)
                    }
                };
                let reply = session
                    .control(json!({ "subtype": "rewind_files", "user_message_id": message_id }))
                    .await;
                if temporary {
                    session.kill().await;
                }
                let reply = reply?;
                if reply.get("canRewind") == Some(&json!(false)) {
                    return Err(str_of(&reply, "error")
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            format!("No file checkpoint found for message {message_id}")
                        }));
                }
            }
            let Some((path, content, target)) = fork else {
                return Ok(());
            };
            let next = match target {
                RewindTarget::Fresh => {
                    let id = uuid::Uuid::new_v4().to_string();
                    fresh.lock().unwrap().insert(id.clone());
                    id
                }
                RewindTarget::Fork(up_to) => {
                    let (id, lines) = fork_transcript(&content, &session_id, &up_to)?;
                    let dest = path.with_file_name(format!("{id}.jsonl"));
                    std::fs::write(&dest, lines).map_err(|e| e.to_string())?;
                    id
                }
            };
            // The live process holds the old conversation; the next turn starts on `next`.
            let key = live.map(|(k, _)| k).unwrap_or(agent_id);
            let old = sessions.lock().unwrap().remove(&key);
            if let Some(old) = old {
                old.kill().await;
            }
            rewound.lock().unwrap().insert(session_id, next);
            Ok(())
        })
    }

    fn fork(&self, agent: &TurnInput) -> BoxValue {
        let dirs = transcript_dirs(&self.spec, &agent.provider_account_id);
        let (cwd, session) = (agent.cwd.clone(), agent.resume_id().to_string());
        let provider = self.spec.id.clone();
        Box::pin(async move {
            let copied = tokio::task::spawn_blocking(move || {
                let path = super::claude_history::find_transcript(&dirs, &cwd, &session)
                    .ok_or_else(|| format!("Claude session {session} has no transcript"))?;
                let content = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let last = last_settled(&content)
                    .ok_or_else(|| format!("Session {session} has no messages to fork"))?;
                let (id, lines) = fork_transcript(&content, &session, &last)?;
                let to = path.with_file_name(format!("{id}.jsonl"));
                std::fs::write(to, lines).map_err(|e| e.to_string())?;
                Ok(
                    json!({ "provider": provider, "sessionId": id, "nativeHandle": id,
                    "metadata": { "conversationId": id, "cwd": cwd } }),
                )
            });
            copied.await.map_err(|e| e.to_string())?
        })
    }

    fn forget(&self, persistence: Value) -> BoxResult {
        let account = super::provider::handle_account(&persistence);
        let dirs = transcript_dirs(&self.spec, &account);
        let id = str_of(&persistence, "sessionId").unwrap_or("").to_string();
        let cwd = persistence.pointer("/metadata/cwd").and_then(Value::as_str);
        let path = super::claude_history::find_transcript(&dirs, cwd.unwrap_or(""), &id);
        Box::pin(async move {
            let Some(path) = path else {
                return Ok(());
            };
            // Its sub-agents' transcripts are in a folder of the same name.
            let _ = std::fs::remove_dir_all(path.with_extension(""));
            std::fs::remove_file(path).map_err(|e| e.to_string())
        })
    }

    fn watch_background(&self, sink: mpsc::UnboundedSender<Background>) {
        *self.background.lock().unwrap() = Some(sink);
    }

    fn session_after_rewind(&self, session_id: &str) -> Option<String> {
        self.rewound.lock().unwrap().remove(session_id)
    }

    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        mut cancel: watch::Receiver<bool>,
    ) -> BoxFut {
        let provider = self.spec.id.clone();
        let this = self.share();
        // Taken before the turn first runs: a change made from here on is applied after it.
        let settings = self.settings_of(&input.agent_id);
        let held = settings.clone().try_lock_owned().ok();
        Box::pin(async move {
            let settings = match held {
                Some(held) => held,
                None => settings.lock_owned().await,
            };
            let fail = |error: String| {
                ProviderEvent::Stream(
                    json!({ "type": "turn_failed", "provider": provider, "error": error }),
                )
            };
            // One process at a time runs a turn in a conversation (`TurnLease`).
            let mut started = false;
            let mut _lease = None;
            let transcript = this
                .next_transcript(&input)
                .filter(|_| !input.is_internal());
            if let Some(transcript) = transcript {
                _lease = Lease::take(&transcript);
                if _lease.is_none() {
                    tracing::info!(agent = %input.agent_id, "waiting for another process's turn");
                    let event = json!({ "type": "turn_started", "provider": provider });
                    let _ = out.send(ProviderEvent::Stream(event)).await;
                    started = true;
                    tokio::select! {
                        lease = Lease::wait(&transcript) => _lease = Some(lease),
                        _ = canceled(&mut cancel) => {
                            let event = json!({ "type": "turn_canceled", "provider": provider,
                                "reason": "interrupted" });
                            let _ = out.send(ProviderEvent::Stream(event)).await;
                            return;
                        }
                    }
                }
                // What the other one finished moments ago comes before this turn.
                let live = this.sessions.lock().unwrap().get(&input.agent_id).cloned();
                if let Some(live) = live {
                    live.follow(true);
                }
            }
            let session = match this.session(&input).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = out.send(fail(e)).await;
                    return;
                }
            };
            if let Some(mode) = &input.mode_before_plan {
                let mut before = session.mode_before_plan.lock().unwrap();
                before.get_or_insert_with(|| mode.clone());
            }
            // What changed since the session's last turn (`setMode` / `setModel`). Without it the
            // message is not sent: it could run with more rights than the user left it.
            let refused = |error: String| fail(format!("{error}. Your message was not sent."));
            if let Some(mode) = mode_of(&input) {
                let current = session.mode.lock().unwrap().clone();
                if current.as_deref() != Some(mode.as_str()) {
                    if let Err(error) = session.change_mode(&mode).await {
                        let actual = session.mode.lock().unwrap().clone();
                        match actual {
                            Some(mode) => {
                                let actual = json!({ "type": "mode_changed", "provider": provider,
                                    "currentModeId": mode });
                                let _ = out.send(ProviderEvent::Stream(actual)).await;
                            }
                            // The next turn starts a process in the wanted mode.
                            None => session.kill().await,
                        }
                        let _ = out.send(refused(error)).await;
                        return;
                    }
                }
            }
            let model = input
                .model
                .as_deref()
                .or(str_of(&input.config, "model"))
                .filter(|m| *m != "default");
            let current = session.model.lock().unwrap().clone();
            if current.as_deref() != model {
                if let Err(error) = session.change_model(model).await {
                    if session.model.lock().unwrap().as_deref() == Some(UNKNOWN_MODEL) {
                        session.kill().await;
                    }
                    let _ = out.send(refused(error)).await;
                    return;
                }
            }
            drop(settings);

            // A window an earlier session on this model learned.
            if let Some(model) = session.model.lock().unwrap().as_ref() {
                let mut window = session.context_window.lock().unwrap();
                if window.is_none() {
                    *window = this.windows.lock().unwrap().get(model).copied();
                }
            }

            if let Some(wanted) = rewind_argument(&input.prompt) {
                let send = |event| out.send(ProviderEvent::Stream(event));
                if !started {
                    let _ = send(json!({ "type": "turn_started", "provider": provider })).await;
                }
                let done = rewind_command(&session, &this.spec, &input, wanted).await;
                let last = match done {
                    Ok(text) => {
                        let item = json!({ "type": "assistant_message", "text": text });
                        let said =
                            json!({ "type": "timeline", "provider": provider, "item": item });
                        let _ = send(said).await;
                        json!({ "type": "turn_completed", "provider": provider })
                    }
                    Err(e) => json!({ "type": "turn_failed", "provider": provider, "error": e }),
                };
                let _ = send(last).await;
                return;
            }

            if !session.reports_prompts.load(Ordering::SeqCst) {
                // Nothing said when those were read, but the last turn is over.
                *session.steers.lock().unwrap() = Steers::default();
            }
            let known = session.session_id.lock().unwrap().clone();
            let (token, rx) = session.open_route(&mut session.route.lock().unwrap());
            let mut owner = this.share();
            owner.sessions = Arc::default();
            let owner = Arc::new(Owner {
                provider: owner,
                input,
            });
            *session.owner.lock().unwrap() = Some(owner.clone());
            let input = &owner.input;
            let frame =
                this.prompt_frame(&input.prompt, &input.images, input.message_id.as_deref());
            if let Some(uuid) = str_of(&frame, "uuid") {
                session.linked.lock().unwrap().sent(uuid);
            }
            if let Err(e) = session.write(&frame).await {
                session.close_route(token, rx);
                let _ = out.send(fail(format!("could not reach claude: {e}"))).await;
                return;
            }
            let turn = Turn {
                session,
                token,
                rx,
                announced: known,
                prompt: str_of(&frame, "uuid").map(str::to_owned),
                for_message: false,
            };
            if !started {
                let event = json!({ "type": "turn_started", "provider": provider });
                let _ = out.send(ProviderEvent::Stream(event)).await;
            }
            turn.run(&owner, out, cancel).await;
        })
    }
}

/// The answer a message from the user is to the open permission prompts.
fn superseded() -> Value {
    json!({ "behavior": "deny", "message": super::STEER_DENIAL })
}

/// What the task waiting on a permission prompt's answer tells its turn.
enum Answer {
    Event(Value),
    Done(String),
}

/// A turn being relayed from the CLI to the manager.
struct Turn {
    session: Arc<Session>,
    token: u64,
    rx: mpsc::UnboundedReceiver<Frame>,
    /// The session id the manager knows.
    announced: Option<String>,
    /// The uuid of the prompt that started it, until the CLI has read it; None when Claude
    /// started it by itself.
    prompt: Option<String>,
    /// Opened for messages the turn before it left behind.
    for_message: bool,
}

impl Turn {
    async fn run(
        self,
        owner: &Owner,
        out: mpsc::Sender<ProviderEvent>,
        mut cancel: watch::Receiver<bool>,
    ) {
        let Turn {
            session,
            token,
            mut rx,
            mut announced,
            prompt: mut unread,
            for_message,
        } = self;
        let (this, input) = (&owner.provider, &owner.input);
        let provider = this.spec.id.clone();
        let background = unread.is_none();
        let mut mapper = TurnMapper {
            provider: provider.clone(),
            converter: LiveConverter::default(),
            streamed: Default::default(),
            current: None,
            stream_in: None,
            stream_out: None,
            compacted: None,
            context_window: *session.context_window.lock().unwrap(),
            tasks: session.tasks.clone(),
            todos: session.todos.clone(),
        };
        // Whether Claude has written anything in this turn yet.
        let mut said = false;
        let launch_mode = session.mode.lock().unwrap().clone();
        // The mode Frogg holds; the CLI's own changes are reported against it.
        let mut announced_mode = session.mode.lock().unwrap().clone();
        let mut interrupted = false;
        let mut stopping: Option<tokio::task::JoinHandle<Stopped>> = None;
        let mut stopped: Option<Stopped> = None;
        // A message sent into an earlier turn is read before this one's prompt.
        let mut other_first = false;
        // Messages Claude reads at once: if it does not, none is coming.
        let overdue = tokio::time::sleep(MESSAGE_WAIT);
        tokio::pin!(overdue);
        let mut waits = for_message;
        let mut active = false;
        // When it is given up, counted from the interrupt: Claude may keep talking.
        let grace = tokio::time::sleep(Duration::ZERO);
        tokio::pin!(grace);
        // The manager dropped its end: no interrupt can come.
        let mut unwatched = false;
        // Open permission prompts; dropping one withdraws it, a value answers it.
        let mut prompts: HashMap<String, Option<oneshot::Sender<Value>>> = HashMap::new();
        let (answered, mut answers) = mpsc::unbounded_channel::<Answer>();
        // Opened for a permission prompt alone (a background sub-agent's): over once answered,
        // as no result will end it.
        let mut only_asks = background && !for_message;
        let mut asked = false;
        let mut taken_back = 0;
        let mut usage_limit = None;
        let mut terminal = loop {
            if only_asks && asked && prompts.is_empty() {
                break json!({ "type": "turn_completed", "provider": provider });
            }
            let mode = session.mode.lock().unwrap().clone();
            if let Some(mode) = mode.filter(|m| announced_mode.as_ref() != Some(m)) {
                announced_mode = Some(mode.clone());
                let changed = json!({ "type": "mode_changed", "provider": provider,
                    "currentModeId": mode });
                let _ = out.send(ProviderEvent::Stream(changed)).await;
            }
            let frame = tokio::select! {
                biased;
                _ = &mut grace, if interrupted => {
                    // The CLI did not settle after the interrupt: stop it; the next
                    // turn resumes the session.
                    session.kill().await;
                    Some(Frame::Exit(String::new()))
                }
                Some(answer) = answers.recv() => {
                    match answer {
                        Answer::Event(event) => {
                            let _ = out.send(ProviderEvent::Stream(event)).await;
                        }
                        Answer::Done(id) => {
                            prompts.remove(&id);
                        }
                    }
                    continue;
                }
                changed = cancel.changed(), if !interrupted && !unwatched => {
                    unwatched = changed.is_err();
                    if *cancel.borrow() {
                        interrupted = true;
                        let deadline = tokio::time::Instant::now() + INTERRUPT_GRACE;
                        grace.as_mut().reset(deadline);
                        prompts.clear();
                        session.stopping.store(true, Ordering::SeqCst);
                        stopping = Some(tokio::spawn(session.clone().stop(unread.clone())));
                    }
                    continue;
                }
                done = async { stopping.as_mut().unwrap().await }, if stopping.is_some() => {
                    stopping = None;
                    let done = done.unwrap_or_default();
                    taken_back = done.lost;
                    let own = done.own;
                    if (done.unsure || done.read) && for_message && !active {
                        session.kill().await;
                    }
                    stopped = Some(done);
                    if (for_message || own) && !active {
                        // Stopped before Claude began: no result will come.
                        break json!({ "type": "turn_canceled", "provider": provider, "reason": "interrupted" });
                    }
                    continue;
                }
                _ = &mut overdue, if waits && !interrupted => {
                    // Whatever became of the message, it must not run once reported as lost.
                    session.kill().await;
                    break json!({ "type": "turn_completed", "provider": provider });
                }
                frame = rx.recv() => frame,
            };
            let Some(frame) = frame else {
                if background {
                    // A prompt took over; what is left belongs to its turn.
                    session.stopping.store(false, Ordering::SeqCst);
                    return;
                }
                break json!({ "type": "turn_failed", "provider": provider,
                              "error": "claude closed the session" });
            };
            match frame {
                Frame::Exit(error) => {
                    break if interrupted {
                        json!({ "type": "turn_canceled", "provider": provider, "reason": "interrupted" })
                    } else {
                        json!({ "type": "turn_failed", "provider": provider, "error": error })
                    };
                }
                Frame::Superseded => {
                    for answer in prompts.values_mut().filter_map(Option::take) {
                        let _ = answer.send(superseded());
                    }
                }
                Frame::Cancel(id) => {
                    prompts.remove(&id);
                }
                Frame::Events(events) => {
                    for event in events {
                        let _ = out.send(ProviderEvent::Stream(event)).await;
                    }
                }
                Frame::CanUseTool {
                    request_id,
                    request,
                } => {
                    let before = session.mode_before_plan.lock().unwrap().clone();
                    let prompt = permission_request(&provider, &request, before.as_deref());
                    let decided = super::chat::enforced(&input.config)
                        .then(|| {
                            super::chat::decide(
                                str_of(&request, "tool_name").unwrap_or(""),
                                request.get("input").unwrap_or(&Value::Null),
                                &input.cwd,
                                super::chat::web_access(&input.config),
                            )
                        })
                        .flatten();
                    if let Some(decided) = decided {
                        let call = str_of(&request, "tool_use_id");
                        let result = permission_result(&prompt, &decided, call);
                        session.respond(&request_id, Ok(result)).await;
                        continue;
                    }
                    if !session.steers.lock().unwrap().clearing.is_empty() {
                        let call = str_of(&request, "tool_use_id");
                        let (result, shown) = session
                            .resolve_permission(&prompt, superseded(), call)
                            .await;
                        if let Some(item) = shown {
                            let _ = out.send(ProviderEvent::Stream(mapper.timeline(item))).await;
                        }
                        session.respond(&request_id, Ok(result)).await;
                        continue;
                    }
                    let (reply_tx, reply_rx) = oneshot::channel::<Value>();
                    let (gone_tx, gone_rx) = oneshot::channel::<Value>();
                    prompts.insert(request_id.clone(), Some(gone_tx));
                    asked = true;
                    let (session, answered) = (session.clone(), answered.clone());
                    let (asked_for, id) = (prompt.clone(), provider.clone());
                    tokio::spawn(async move {
                        let response = tokio::select! {
                            biased;
                            r = reply_rx => r,
                            gone = gone_rx => {
                                // The CLI withdrew it (interrupt): it expects no answer.
                                let Ok(answer) = gone else { return };
                                let _ = answered.send(Answer::Event(json!({
                                    "type": "permission_resolved", "provider": id,
                                    "requestId": asked_for["id"], "resolution": answer })));
                                Ok(answer)
                            }
                        };
                        let call = str_of(&request, "tool_use_id");
                        let (result, shown) = match response {
                            Ok(response) => {
                                session.resolve_permission(&asked_for, response, call).await
                            }
                            Err(_) => {
                                let deny = json!({ "behavior": "deny", "message": "Canceled",
                                    "interrupt": true });
                                (permission_result(&asked_for, &deny, call), None)
                            }
                        };
                        // Shown before anything Claude says next.
                        if let Some(item) = shown {
                            let _ = answered.send(Answer::Event(
                                json!({ "type": "timeline", "provider": id, "item": item }),
                            ));
                        }
                        session.respond(&request_id, Ok(result)).await;
                        let _ = answered.send(Answer::Done(request_id));
                    });
                    if out
                        .send(ProviderEvent::Permission {
                            request: prompt,
                            reply: reply_tx,
                        })
                        .await
                        .is_err()
                    {
                        break json!({ "type": "turn_canceled", "provider": provider, "reason": "closed" });
                    }
                }
                Frame::Message(frame) => {
                    note_usage_limit(&frame, &mut usage_limit);
                    // A process starts in another mode than asked when its settings forbid that
                    // one.
                    if str_of(&frame, "subtype") == Some("init")
                        && !background
                        && session.results.load(Ordering::SeqCst) == 0
                    {
                        let (asked, runs) =
                            (launch_mode.as_deref(), str_of(&frame, "permissionMode"));
                        if let (Some(asked), Some(runs)) =
                            (asked, runs.filter(|r| asked != Some(*r)))
                        {
                            let message = format!(
                                "Claude did not start in {}. It runs in {}.",
                                mode_label(asked),
                                mode_label(runs)
                            );
                            let item = json!({ "type": "error", "message": message });
                            let _ = out.send(ProviderEvent::Stream(mapper.timeline(item))).await;
                        }
                    }
                    only_asks &= !starts_turn(&frame);
                    active |= starts_turn(&frame);
                    if frame.get("steered").is_some() {
                        waits = false;
                        other_first |= unread.is_some();
                        // It had read it in the turn before after all.
                        let over = str_of(&frame, "state") == Some("completed")
                            && session.steers.lock().unwrap().unread.is_empty();
                        if for_message && !active && over {
                            break json!({ "type": "turn_completed", "provider": provider });
                        }
                    }
                    waits &= !active;
                    if str_of(&frame, "type") == Some("command_lifecycle")
                        && str_of(&frame, "state") != Some("queued")
                        && str_of(&frame, "command_uuid") == unread.as_deref()
                    {
                        unread = None;
                    }
                    let session_id = session.session_id.lock().unwrap().clone();
                    if let Some(id) = session_id.filter(|id| announced.as_ref() != Some(id)) {
                        announced = Some(id.clone());
                        this.handles
                            .lock()
                            .unwrap()
                            .insert(input.agent_id.clone(), this.handle_for(&id, &input));
                        let _ = out
                            .send(ProviderEvent::Stream(json!({ "type": "thread_started",
                                "provider": provider, "sessionId": id })))
                            .await;
                    }
                    // Claude answered a background task's notice before it read the prompt:
                    // that result is not this turn's (`isResultBeforeForegroundPrompt`), nor is
                    // that of a message left from the turn before.
                    let notice =
                        || frame.pointer("/origin/kind") == Some(&json!("task-notification"));
                    if str_of(&frame, "type") == Some("result")
                        && !interrupted
                        && unread.is_some()
                        && session.reports_prompts.load(Ordering::SeqCst)
                        && (notice() || other_first)
                    {
                        other_first = false;
                        said = false;
                        continue;
                    }
                    if str_of(&frame, "type") == Some("result") {
                        let ok = str_of(&frame, "subtype") == Some("success")
                            && frame.get("is_error") != Some(&json!(true));
                        if interrupted {
                            // Before Claude confirmed the stop, this may be the end of the turn
                            // before a message it was just reading.
                            let early = stopped.is_none();
                            let done = match (stopped.take(), stopping.take()) {
                                (Some(done), _) => done,
                                (None, Some(task)) => tokio::select! {
                                    done = task => done.unwrap_or_default(),
                                    _ = &mut grace => Stopped { unsure: true, ..Default::default() },
                                },
                                (None, None) => Stopped::default(),
                            };
                            taken_back = done.lost;
                            if done.unsure || (early && done.read) {
                                // It could still run one: the next turn resumes the session.
                                session.kill().await;
                            }
                        }
                        break if interrupted {
                            json!({ "type": "turn_canceled", "provider": provider, "reason": "interrupted" })
                        } else if ok {
                            // A command the CLI answers itself (`/usage`, `/context`) runs no
                            // model: its text is only here (`appendResultEvents`).
                            let text = str_of(&frame, "result").map_or("", str::trim);
                            let no_output = num(frame.pointer("/usage/output_tokens")) == Some(0.0);
                            if !text.is_empty() && no_output && !said {
                                let mut item = json!({ "type": "assistant_message", "text": text });
                                if let Some(id) = str_of(&frame, "uuid") {
                                    item["messageId"] = json!(id);
                                }
                                let _ =
                                    out.send(ProviderEvent::Stream(mapper.timeline(item))).await;
                            }
                            let mut e = json!({ "type": "turn_completed", "provider": provider });
                            if let Some(u) = usage(&frame, &session, &mapper) {
                                e["usage"] = u;
                            }
                            let window = *session.context_window.lock().unwrap();
                            let model = session.model.lock().unwrap().clone();
                            if let (Some(model), Some(window)) = (model, window) {
                                this.record_window(&model, window);
                            }
                            e
                        } else {
                            let error = str_of(&frame, "result")
                                .map(str::to_owned)
                                .or_else(|| {
                                    frame.get("errors").and_then(Value::as_array).map(|e| {
                                        e.iter()
                                            .filter_map(Value::as_str)
                                            .collect::<Vec<_>>()
                                            .join("\n")
                                    })
                                })
                                .filter(|e| !e.is_empty())
                                .unwrap_or_else(|| {
                                    format!(
                                        "Claude ended the turn ({})",
                                        str_of(&frame, "subtype").unwrap_or("error")
                                    )
                                });
                            json!({ "type": "turn_failed", "provider": provider, "error": error })
                        };
                    }
                    for event in mapper.map(&frame) {
                        said |= event.pointer("/item/type") == Some(&json!("assistant_message"));
                        if out.send(ProviderEvent::Stream(event)).await.is_err() {
                            break;
                        }
                    }
                }
            }
        };
        if let Some(task) = stopping {
            // The process is gone, and the messages it had not read with it.
            if task.is_finished() {
                taken_back += task.await.map_or(0, |s| s.lost);
            } else {
                task.abort();
            }
        }
        if !session.alive.load(Ordering::SeqCst) {
            taken_back += std::mem::take(&mut *session.steers.lock().unwrap())
                .unread
                .len();
        }
        if taken_back > 0 {
            let item = json!({ "type": "error", "message": super::NOT_DELIVERED });
            let _ = out.send(ProviderEvent::Stream(mapper.timeline(item))).await;
        }
        if let Some(limit) =
            usage_limit.filter(|_| str_of(&terminal, "type") != Some("turn_canceled"))
        {
            terminal["usageLimit"] = limit;
        }
        if str_of(&terminal, "type") != Some("turn_completed") {
            let stopped = session.tasks.lock().unwrap().cancel_foreground();
            for event in mapper.flush().into_iter().chain(stopped) {
                let _ = out.send(ProviderEvent::Stream(event)).await;
            }
        }
        let _ = out.send(ProviderEvent::Stream(terminal)).await;
        session.stopping.store(false, Ordering::SeqCst);
        // Claude may already be at work again: that opens the next turn.
        session.close_route(token, rx);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn fake(scenario: &str) -> Option<ClaudeNativeProvider> {
        let python = std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|d| d.join("python3"))
                .find(|p| p.is_file())
        })?;
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/fake-claude-stream-json.py");
        let mut spec = ProviderSpec {
            id: "claude".into(),
            extends: "claude".into(),
            command: Some(vec![
                python.to_string_lossy().into_owned(),
                script.to_string_lossy().into_owned(),
            ]),
            ..Default::default()
        };
        spec.env
            .insert("FAKE_CLAUDE_SCENARIO".into(), scenario.into());
        Some(ClaudeNativeProvider::from_spec(&spec))
    }

    fn input(agent: &str, prompt: &str) -> TurnInput {
        TurnInput {
            agent_id: agent.into(),
            cwd: "/tmp".into(),
            prompt: prompt.into(),
            config: json!({}),
            ..Default::default()
        }
    }

    async fn run(
        provider: &ClaudeNativeProvider,
        turn: TurnInput,
        cancel_after: Option<Duration>,
        answer: Value,
    ) -> Vec<Value> {
        let (tx, mut rx) = mpsc::channel(64);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let task = tokio::spawn(provider.run_turn(turn, tx, cancel_rx));
        if let Some(delay) = cancel_after {
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = cancel_tx.send(true);
            });
        } else {
            std::mem::forget(cancel_tx);
        }
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            match event {
                ProviderEvent::Stream(e) => events.push(e),
                ProviderEvent::Permission { request, reply } => {
                    events.push(json!({ "type": "permission", "request": request }));
                    let _ = reply.send(answer.clone());
                }
                ProviderEvent::DeferredPermission { .. } => {}
            }
        }
        task.await.unwrap();
        events
    }

    fn texts(events: &[Value]) -> String {
        events
            .iter()
            .filter(|e| e.pointer("/item/type") == Some(&json!("assistant_message")))
            .filter_map(|e| e.pointer("/item/text").and_then(Value::as_str))
            .collect()
    }

    fn last_type(events: &[Value]) -> &str {
        events.last().and_then(|e| e["type"].as_str()).unwrap_or("")
    }

    #[tokio::test]
    async fn the_agent_knows_which_one_it_is() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("a7", "echo agent"), None, Value::Null).await;
        assert_eq!(texts(&events), "a7 in /tmp");
    }

    #[tokio::test]
    async fn an_mcp_servers_question_is_declined() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("e1", "elicit"), None, Value::Null).await;
        assert_eq!(texts(&events), "answer decline");
    }

    #[tokio::test]
    async fn the_daemons_own_runs_use_no_tools_and_leave_no_transcript() {
        let Some(mut p) = fake("") else { return };
        let dir = std::env::temp_dir().join(format!("claude-own-{}", uuid::Uuid::new_v4()));
        let config_dir = dir.to_string_lossy().into_owned();
        p.spec.env.insert("CLAUDE_CONFIG_DIR".into(), config_dir);
        let project = super::super::claude_history::project_dir(&dir, "/tmp");
        std::fs::create_dir_all(&project).unwrap();
        let transcript = project.join("sess-1.jsonl");
        for (agent, kept) in [("internal-1", false), ("a1", true)] {
            std::fs::write(&transcript, "{}").unwrap();
            let mut turn = input(agent, "echo args");
            turn.mode_id = Some("auto".into());
            let args = texts(&run(&p, turn, None, Value::Null).await);
            assert_eq!(args.contains("--permission-mode auto"), kept, "{args}");
            assert_eq!(args.contains("--tools"), !kept, "{args}");
            p.close(agent).await.unwrap();
            assert_eq!(transcript.exists(), kept, "{agent}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A terminal, or another daemon, goes on in the same conversation.
    #[tokio::test]
    async fn turns_of_another_process_are_shown_and_resumed_from() {
        let Some(mut p) = fake("") else { return };
        let dir = std::env::temp_dir().join(format!("claude-linked-{}", uuid::Uuid::new_v4()));
        let config_dir = dir.to_string_lossy().into_owned();
        p.spec.env.insert("CLAUDE_CONFIG_DIR".into(), config_dir);
        let project = super::super::claude_history::project_dir(&dir, "/tmp");
        std::fs::create_dir_all(&project).unwrap();
        let transcript = project.join("sess-1.jsonl");
        std::fs::write(&transcript, "{}\n").unwrap();
        let (sink, mut background) = mpsc::unbounded_channel();
        p.watch_background(sink);
        run(&p, input("a1", "say hi"), None, Value::Null).await;
        let pid = p.process_id("a1").unwrap();

        // Its own next turn needs no new process.
        run(&p, input("a1", "say hi"), None, Value::Null).await;
        assert_eq!(p.process_id("a1"), Some(pid));

        let said = json!({ "type": "user", "uuid": "u9", "sessionId": "sess-1",
            "timestamp": "2026-12-26T10:00:00.000Z",
            "message": { "role": "user", "content": "from the terminal" } });
        std::fs::write(&transcript, format!("{{}}\n{said}\n")).unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), background.recv());
        let Ok(Some(Background::Event { agent_id, event })) = next.await else {
            panic!("nothing shown");
        };
        assert_eq!(agent_id, "a1");
        assert_eq!(event["item"]["text"], "from the terminal");
        assert_eq!(event["timestamp"], "2026-12-26T10:00:00.000Z");
        let events = run(&p, input("a1", "echo state"), None, Value::Null).await;
        assert!(texts(&events).starts_with("resume=sess-1"));
        assert_ne!(p.process_id("a1"), Some(pid));

        // While the other one works, a turn waits, and Stop still ends it.
        let lease = Lease::take(&transcript).unwrap();
        let stop = Some(Duration::from_millis(200));
        let events = run(&p, input("a1", "say hi"), stop, Value::Null).await;
        let kinds: Vec<&str> = events.iter().filter_map(|e| str_of(e, "type")).collect();
        assert_eq!(kinds, ["turn_started", "turn_canceled"]);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(lease);
        });
        let events = run(&p, input("a1", "say hi"), None, Value::Null).await;
        assert_eq!(last_type(&events), "turn_completed");
        let starts = events.iter().filter(|e| e["type"] == "turn_started");
        assert_eq!(starts.count(), 1);
        p.close("a1").await.unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The installed `claude`, signed in, with a few short turns:
    /// `cargo test the_real_claude -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn the_real_claude_does_what_the_fake_one_does() {
        let mut spec = ProviderSpec {
            id: "claude".into(),
            extends: "claude".into(),
            command: Some(vec!["claude".into()]),
            ..Default::default()
        };
        let dir = super::super::claude_history::config_dir();
        spec.env
            .insert("CLAUDE_CONFIG_DIR".into(), dir.to_string_lossy().into());
        let p = ClaudeNativeProvider::from_spec(&spec);
        let (sink, mut background) = mpsc::unbounded_channel();
        p.watch_background(sink);
        let cwd = std::env::temp_dir().join(format!("claude-real-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).unwrap();
        let mut turn = input("a1", "");
        turn.cwd = cwd.to_string_lossy().into();
        turn.config = json!({ "model": "haiku", "modeId": "default" });
        turn.auto_compact_window = Some(150_000);
        // The account of `CLAUDE_CONFIG_DIR`, not the host's active one, as for the terminal.
        turn.provider_account_id = Some(None);
        let ask = |prompt: &str| TurnInput {
            prompt: prompt.into(),
            persistence: p.persistence_handle("a1"),
            ..turn.clone()
        };
        let report = |name: &str, events: &[Value]| {
            let kinds: Vec<&str> = events.iter().filter_map(|e| str_of(e, "type")).collect();
            println!("{name}: {} | {kinds:?}", texts(events));
        };

        let first = ask("Remember the word mango. Reply with just: ok");
        let events = run(&p, first, None, Value::Null).await;
        report("first", &events);
        assert_eq!(last_type(&events), "turn_completed", "{events:?}");

        let write = ask("Use the Bash tool to run exactly: echo made > made.txt");
        let events = run(&p, write, None, json!({ "behavior": "allow" })).await;
        report("permission", &events);
        assert!(
            events.iter().any(|e| e["type"] == "permission"),
            "{events:?}"
        );
        assert!(cwd.join("made.txt").is_file());
        let pid = p.process_id("a1");

        let long = ask("Use the Bash tool to run exactly: sleep 60");
        let stop = Some(Duration::from_secs(12));
        let events = run(&p, long, stop, json!({ "behavior": "allow" })).await;
        report("stop", &events);
        assert_eq!(last_type(&events), "turn_canceled");

        // Its own writes to the transcript are not another's.
        tokio::time::sleep(Duration::from_secs(5)).await;
        let events = run(&p, ask("Which word? Just the word."), None, Value::Null).await;
        report("after stop", &events);
        assert!(texts(&events).to_lowercase().contains("mango"));
        assert_eq!(p.process_id("a1"), pid, "restarted for its own writes");
        while let Ok(event) = background.try_recv() {
            if let Background::Event { event, .. } = event {
                assert_ne!(event["type"], "timeline", "{event}");
            }
        }

        // A terminal goes on in the same conversation.
        let id = p.persistence_handle("a1").unwrap()["sessionId"].clone();
        let resume = ["-p", "--model", "haiku", "--resume", id.as_str().unwrap()];
        let other = tokio::process::Command::new("claude")
            .args(resume)
            .arg("The new word is papaya. Reply with just: ok")
            .env("CLAUDE_CONFIG_DIR", &dir)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .output();
        let other = other.await.unwrap();
        assert!(other.status.success(), "{other:?}");
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut shown = Vec::new();
        while let Ok(event) = background.try_recv() {
            if let Background::Event { event, .. } = event {
                shown.push(event);
            }
        }
        println!("from the terminal: {shown:?}");
        assert!(shown.iter().any(|e| e.to_string().contains("papaya")));
        let events = run(
            &p,
            ask("Which is the new word? Just the word."),
            None,
            Value::Null,
        );
        let events = events.await;
        report("after the terminal", &events);
        assert!(texts(&events).to_lowercase().contains("papaya"));
        assert_ne!(p.process_id("a1"), pid);

        // Closed and opened again.
        let next = ask("Name both words.");
        p.close("a1").await.unwrap();
        let events = run(&p, next, None, Value::Null).await;
        report("resumed", &events);
        let text = texts(&events).to_lowercase();
        assert!(text.contains("mango") && text.contains("papaya"), "{text}");
        p.close("a1").await.unwrap();
        std::fs::remove_dir_all(&cwd).ok();
    }

    #[tokio::test]
    async fn the_rewind_command_puts_files_back() {
        assert_eq!(rewind_argument(" /rewind  abc d"), Some("abc"));
        assert_eq!(rewind_argument("/rewinding"), None);
        let Some(p) = fake("") else { return };
        let id = uuid::Uuid::new_v4();
        let events = run(&p, input("a1", &format!("/rewind {id}")), None, Value::Null).await;
        assert_eq!(
            texts(&events),
            format!("Rewound tracked files to message {id}.")
        );
        assert_eq!(last_type(&events), "turn_completed");
        let events = run(&p, input("a1", "/rewind u1"), None, Value::Null).await;
        assert_eq!(last_type(&events), "turn_failed");
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn a_command_the_cli_answers_itself_shows_its_text() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("a1", "/usage"), None, Value::Null).await;
        assert_eq!(texts(&events), "Session: 12% used");
        assert_eq!(last_type(&events), "turn_completed");
        // Not twice when it also came as a message.
        let events = run(&p, input("a1", "/usage said"), None, Value::Null).await;
        assert_eq!(texts(&events), "Session: 12% used");
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn the_to_do_list_shows_live_and_goes_on_after_a_restart() {
        let root = std::env::temp_dir().join(format!("claude-todo-{}", uuid::Uuid::new_v4()));
        let Some(p) = fake_with_config("", &root) else {
            return;
        };
        let todo = |events: &[Value]| {
            let mut items = events.iter().map(|e| &e["item"]);
            items.rfind(|i| i["type"] == "todo").cloned().unwrap()["items"].clone()
        };
        let events = run(&p, input("a1", "task create"), None, Value::Null).await;
        assert_eq!(todo(&events)[0]["text"], "Write tests");
        assert_eq!(todo(&events)[0]["status"], "pending");
        // The next turn names the task by its id only.
        let events = run(&p, input("a1", "task finish"), None, Value::Null).await;
        assert_eq!(todo(&events)[0]["text"], "Write tests");
        assert_eq!(todo(&events)[0]["status"], "completed");
        p.close("a1").await.unwrap();

        let project = super::super::claude_history::project_dir(&root, "/tmp");
        std::fs::create_dir_all(&project).unwrap();
        let rows = [
            json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use",
                "id": "c1", "name": "TaskCreate", "input": { "subject": "Old task" } }] } }),
            json!({ "type": "user", "toolUseResult": { "task": { "id": "1" } },
                "message": { "content": [{ "type": "tool_result", "tool_use_id": "c1" }] } }),
        ];
        let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
        std::fs::write(project.join("old-1.jsonl"), text).unwrap();
        let mut turn = input("a2", "task finish");
        turn.persistence = Some(json!({ "sessionId": "old-1", "nativeHandle": "old-1" }));
        let events = run(&p, turn, None, Value::Null).await;
        assert_eq!(todo(&events)[0]["text"], "Old task");
        assert_eq!(todo(&events)[0]["status"], "completed");
        p.close("a2").await.unwrap();
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_refused_turn_carries_the_reset_time() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("a8", "hit limit"), None, Value::Null).await;
        let last = events.last().unwrap();
        assert_eq!(
            last["usageLimit"]["resetsAt"], "2100-01-01T00:00:00.000Z",
            "{last}"
        );
        let events = run(&p, input("a8", "say hi"), None, Value::Null).await;
        assert!(events.last().unwrap().get("usageLimit").is_none());
    }

    #[tokio::test]
    async fn streams_a_turn_and_reports_the_session() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("a1", "say hi"), None, Value::Null).await;
        assert_eq!(events[0]["type"], "turn_started");
        assert!(events
            .iter()
            .any(|e| e["type"] == "thread_started" && e["sessionId"] == "sess-1"));
        // Streamed once from partials, not again from the full assistant frame.
        assert_eq!(texts(&events), "Hello there");
        assert_eq!(last_type(&events), "turn_completed");
        assert_eq!(events.last().unwrap()["usage"]["outputTokens"], 5.0);
        let handle = p.persistence_handle("a1").unwrap();
        assert_eq!(handle["sessionId"], "sess-1");
        assert_eq!(handle["metadata"]["cwd"], "/tmp");
        assert!(p.process_id("a1").is_some());
        // Slash commands come from `initialize`.
        let commands = p
            .list_commands(Some("a1"), "/tmp", json!({}))
            .await
            .unwrap();
        assert_eq!(commands[0]["name"], "review");
        assert_eq!(commands[0]["kind"], "skill");
        assert_eq!(commands[1]["name"], "rewind");
        // Known for any chat in the folder, and found out when there was none yet.
        let other = fake("").unwrap();
        for (p, agent) in [(&p, None), (&other, Some("restarted"))] {
            let listed = p.list_commands(agent, "/tmp", json!({})).await.unwrap();
            assert_eq!(listed, commands);
            assert!(agent.is_none_or(|a| p.process_id(a).is_none()));
        }
        // A second turn reuses the process.
        let pid = p.process_id("a1");
        let events = run(&p, input("a1", "say hi"), None, Value::Null).await;
        assert_eq!(last_type(&events), "turn_completed");
        assert_eq!(p.process_id("a1"), pid);
        p.close("a1").await.unwrap();
        assert!(p.process_id("a1").is_none());
    }

    #[tokio::test]
    async fn reports_the_context_window_like_the_sdk_path() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("a1", "say hi"), None, Value::Null).await;
        // Partials drive the live meter: message_start input (2 + 100 + 1000), then output.
        let live: Vec<_> = events
            .iter()
            .filter(|e| e["type"] == "usage_updated")
            .map(|e| e["usage"]["contextWindowUsedTokens"].as_f64().unwrap())
            .collect();
        assert_eq!(live, [1102.0, 1107.0]);
        // The result carries the window from `modelUsage` and the last request's size.
        let usage = &events.last().unwrap()["usage"];
        assert_eq!(usage["contextWindowMaxTokens"], 200000.0);
        assert_eq!(usage["contextWindowUsedTokens"], 1107.0);
        // The next turn's live events already know the window.
        let events = run(&p, input("a1", "say hi"), None, Value::Null).await;
        let first = events
            .iter()
            .find(|e| e["type"] == "usage_updated")
            .unwrap();
        assert_eq!(first["usage"]["contextWindowMaxTokens"], 200000.0);
        p.close("a1").await.unwrap();
    }

    /// The turns a session opened by itself, as the manager would run them.
    async fn next_background(rx: &mut mpsc::UnboundedReceiver<Background>) -> Vec<Value> {
        let wait = Duration::from_secs(5);
        let mut seen = Vec::new();
        let Ok(Some(Background::Turn {
            mut events,
            cancel: _cancel,
            ..
        })) = tokio::time::timeout(wait, rx.recv()).await
        else {
            panic!("no background turn");
        };
        while let Ok(Some(event)) = tokio::time::timeout(wait, events.recv()).await {
            match event {
                ProviderEvent::Stream(event) => seen.push(event),
                ProviderEvent::Permission { request, reply } => {
                    seen.push(json!({ "type": "permission", "request": request }));
                    let _ = reply.send(json!({ "behavior": "allow" }));
                }
                ProviderEvent::DeferredPermission { .. } => {}
            }
        }
        seen
    }

    #[tokio::test]
    async fn work_after_a_turn_ends_opens_a_turn_of_its_own() {
        let Some(p) = fake("") else { return };
        let (sink, mut background) = mpsc::unbounded_channel();
        p.watch_background(sink);
        let events = run(&p, input("a1", "then wake"), None, Value::Null).await;
        assert_eq!(texts(&events), "Started it");
        let events = next_background(&mut background).await;
        let notice = events
            .iter()
            .find(|e| e.pointer("/item/name") == Some(&json!("task_notification")))
            .unwrap();
        assert_eq!(notice["item"]["detail"]["label"], "Build finished");
        assert_eq!(texts(&events), "The build passed");
        assert_eq!(last_type(&events), "turn_completed");
        // The session is free for the next prompt.
        let events = run(&p, input("a1", "say hi"), None, Value::Null).await;
        assert_eq!(texts(&events), "Hello there");
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn a_stop_ends_a_turn_that_keeps_talking() {
        let Some(p) = fake("") else { return };
        let stop = Some(Duration::from_millis(300));
        let turn = run(&p, input("a1", "flood"), stop, Value::Null);
        let events = tokio::time::timeout(INTERRUPT_GRACE * 3, turn).await;
        assert_eq!(
            last_type(&events.expect("the turn goes on")),
            "turn_canceled"
        );
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn dying_between_turns_is_reported_and_being_closed_is_not() {
        let Some(p) = fake("") else { return };
        let (sink, mut background) = mpsc::unbounded_channel();
        p.watch_background(sink);
        run(&p, input("a1", "then die"), None, Value::Null).await;
        let wait = Duration::from_secs(5);
        let next = tokio::time::timeout(wait, background.recv()).await;
        let Ok(Some(Background::Event { event, .. })) = next else {
            panic!("not reported");
        };
        assert_eq!(event["type"], "turn_failed");
        let error = event["error"].as_str().unwrap();
        assert!(error.contains("stopped unexpectedly"), "{error}");
        run(&p, input("a2", "say hi"), None, Value::Null).await;
        p.close("a2").await.unwrap();
        let quiet = tokio::time::timeout(Duration::from_millis(500), background.recv());
        assert!(quiet.await.is_err());
    }

    #[tokio::test]
    async fn a_permission_asked_between_turns_reaches_the_user() {
        let Some(p) = fake("") else { return };
        let (sink, mut background) = mpsc::unbounded_channel();
        p.watch_background(sink);
        run(&p, input("a1", "then ask"), None, Value::Null).await;
        let events = next_background(&mut background).await;
        assert_eq!(events[0]["type"], "permission");
        assert_eq!(last_type(&events), "turn_completed");
        let events = run(&p, input("a1", "echo answer"), None, Value::Null).await;
        assert_eq!(texts(&events), "allow");
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn a_notice_answered_before_the_prompt_does_not_end_its_turn() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("a1", "after notice"), None, Value::Null).await;
        assert_eq!(texts(&events), "Noted.Hello there");
        assert_eq!(last_type(&events), "turn_completed");
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn compaction_shows_and_lowers_the_context_meter() {
        let Some(p) = fake("") else { return };
        run(&p, input("a1", "say hi"), None, Value::Null).await;
        let events = run(&p, input("a1", "/compact"), None, Value::Null).await;
        let markers: Vec<_> = events
            .iter()
            .filter(|e| e.pointer("/item/type") == Some(&json!("compaction")))
            .map(|e| e["item"].clone())
            .collect();
        assert_eq!(markers.len(), 2, "{events:?}");
        assert_eq!(markers[0]["status"], "loading");
        assert_eq!(markers[1]["status"], "completed");
        assert_eq!(markers[1]["trigger"], "manual");
        assert_eq!(markers[1]["preTokens"].as_f64(), Some(1107.0));
        // The summary the CLI hands itself is not a message.
        assert!(!events
            .iter()
            .any(|e| e.pointer("/item/type") == Some(&json!("user_message"))));
        let after = json!({ "contextWindowMaxTokens": 200000.0, "contextWindowUsedTokens": 300.0 });
        let live = events
            .iter()
            .find(|e| e["type"] == "usage_updated")
            .unwrap();
        assert_eq!(live["usage"], after);
        let usage = &events.last().unwrap()["usage"];
        assert_eq!(usage["contextWindowUsedTokens"], 300.0);
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn approving_a_plan_reports_the_mode_it_leaves_for() {
        let Some(p) = fake("") else { return };
        let mut turn = input("a1", "plan");
        turn.mode_id = Some("plan".into());
        let events = run(&p, turn, None, json!({ "behavior": "allow" })).await;
        let prompt = events.iter().find(|e| e["type"] == "permission").unwrap();
        assert_eq!(prompt["request"]["kind"], "plan");
        assert_eq!(
            prompt["request"]["metadata"]["planText"],
            "1. Write NOTES.md"
        );
        // Approval switches to acceptEdits before the CLI resumes, and the agent hears of it.
        assert_eq!(texts(&events), "approved mode=acceptEdits");
        let changes: Vec<_> = events
            .iter()
            .filter(|e| e["type"] == "mode_changed")
            .map(|e| e["currentModeId"].clone())
            .collect();
        assert_eq!(changes, [json!("acceptEdits")]);
        // A turn in the new mode leaves the CLI there.
        let mut turn = input("a1", "echo state");
        turn.mode_id = Some("acceptEdits".into());
        let events = run(&p, turn, None, Value::Null).await;
        assert!(
            texts(&events).contains("mode=acceptEdits"),
            "{}",
            texts(&events)
        );
        assert!(!events.iter().any(|e| e["type"] == "mode_changed"));
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn bypass_comes_back_after_a_plan_only_when_chosen() {
        let Some(p) = fake("") else { return };
        let plan = |agent: &str, before: Option<&str>| {
            let mut turn = input(agent, "plan");
            turn.mode_id = Some("plan".into());
            turn.mode_before_plan = before.map(str::to_owned);
            turn
        };
        let resume = json!({ "behavior": "allow", "selectedActionId": "implement_resume" });
        let implement = json!({ "behavior": "allow", "selectedActionId": "implement" });
        let actions = |events: &[Value]| {
            let prompt = events.iter().find(|e| e["type"] == "permission").unwrap();
            prompt["request"]["actions"].as_array().unwrap().len()
        };
        let card = |events: &[Value]| {
            let items = events.iter().map(|e| &e["item"]);
            let mut cards = items.filter(|i| i["name"] == "plan_approval");
            cards.next().cloned().unwrap_or_default()
        };
        // Not offered to a chat that never had it, and not given when asked for anyway.
        for (agent, before) in [("a1", None), ("a2", Some("default"))] {
            let events = run(&p, plan(agent, before), None, resume.clone()).await;
            assert_eq!(actions(&events), 2);
            assert_eq!(texts(&events), "approved mode=acceptEdits");
        }
        // Offered after Bypass, and the plain choice still means Accept Edits.
        let events = run(&p, plan("a3", Some(BYPASS)), None, implement).await;
        assert_eq!(actions(&events), 3);
        assert_eq!(texts(&events), "approved mode=acceptEdits");
        let events = run(&p, plan("a4", Some(BYPASS)), None, resume).await;
        assert_eq!(texts(&events), "approved mode=bypassPermissions");
        assert!(events
            .iter()
            .any(|e| e["type"] == "mode_changed" && e["currentModeId"] == BYPASS));
        let approved = card(&events);
        assert_eq!(approved["detail"]["text"], "1. Write NOTES.md");
        assert_eq!(
            approved["metadata"],
            json!({ "approved": true, "actionId": "implement_resume" })
        );
        // A rejected plan can still be read.
        let events = run(&p, plan("a5", None), None, json!({ "behavior": "deny" })).await;
        assert_eq!(texts(&events), "rejected");
        assert_eq!(card(&events)["metadata"]["approved"], false);
        assert_eq!(card(&events)["detail"]["type"], "plan");
        assert!(!events.iter().any(|e| e["type"] == "mode_changed"));
    }

    #[tokio::test]
    async fn a_mode_claude_refuses_is_not_taken_on_with_the_plan() {
        for scenario in ["refuse mode", "ignore mode"] {
            let Some(p) = fake(scenario) else { return };
            let mut turn = input("a1", "plan");
            turn.mode_id = Some("plan".into());
            let events = run(&p, turn, None, json!({ "behavior": "allow" })).await;
            assert_eq!(texts(&events), "rejected");
            assert!(!events.iter().any(|e| e["type"] == "mode_changed"));
            let error = events.iter().find(|e| e["item"]["type"] == "error");
            let text = error.unwrap()["item"]["message"].as_str().unwrap();
            assert!(
                text.contains("did not switch to Accept File Edits"),
                "{text}"
            );
        }
    }

    #[tokio::test]
    async fn answers_reach_claude_under_the_whole_question() {
        let Some(p) = fake("") else { return };
        let answer = json!({ "behavior": "allow",
            "updatedInput": { "answers": { "Colour": "Blue-green" } } });
        let events = run(&p, input("a1", "ask me"), None, answer).await;
        let prompt = events.iter().find(|e| e["type"] == "permission").unwrap();
        let request = &prompt["request"];
        assert_eq!(request["kind"], "question");
        assert_eq!(request["title"], "Which colour?");
        assert_eq!(request["description"], "Red / Blue");
        assert_eq!(request["input"]["questions"][0]["allowOther"], true);
        let got: Value = serde_json::from_str(&texts(&events)).unwrap();
        assert_eq!(got["answers"], json!({ "Which colour?": "Blue-green" }));
        assert_eq!(got["questions"][0]["header"], "Colour");
        assert!(got["questions"][0].get("allowOther").is_none());
        // Keyed by the question already, or with nothing answered.
        let asked = json!({ "questions": [{ "question": "Q?", "header": "H" }] });
        let updated = json!({ "answers": { "Q?": "full", "H": "short" } });
        assert_eq!(
            question_answers(&asked, Some(&updated))["answers"]["Q?"],
            "full"
        );
        assert_eq!(question_answers(&asked, None), asked);
    }

    /// A provider whose CLI writes down the prompts it runs, and a turn that is under way.
    async fn working(
        scenario: &str,
        prompt: &str,
    ) -> Option<(ClaudeNativeProvider, PathBuf, Running)> {
        let mut p = fake(scenario)?;
        let log = std::env::temp_dir().join(format!("claude-ran-{}", uuid::Uuid::new_v4()));
        let path = log.to_string_lossy().into_owned();
        p.spec.env.insert("FAKE_CLAUDE_LOG".into(), path);
        let (tx, events) = mpsc::channel(64);
        let (cancel, cancel_rx) = watch::channel(false);
        tokio::spawn(p.run_turn(input("a1", prompt), tx, cancel_rx));
        for _ in 0..500 {
            if ran(&log).contains(&prompt.to_string()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Some((p, log, Running { events, cancel }))
    }

    struct Running {
        events: mpsc::Receiver<ProviderEvent>,
        cancel: watch::Sender<bool>,
    }

    impl Running {
        /// The rest of the turn's events.
        async fn rest(&mut self) -> Vec<Value> {
            let mut seen = Vec::new();
            while let Some(event) = self.events.recv().await {
                if let ProviderEvent::Stream(event) = event {
                    seen.push(event);
                }
            }
            seen
        }
    }

    fn ran(log: &std::path::Path) -> Vec<String> {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    fn steer(p: &ClaudeNativeProvider, text: &str, clear: bool) -> BoxSteer {
        p.steer("a1", text.into(), Vec::new(), None, clear)
    }

    fn undelivered(events: &[Value]) -> usize {
        let items = events.iter().map(|e| &e["item"]);
        items
            .filter(|i| i["message"] == super::super::NOT_DELIVERED)
            .count()
    }

    #[tokio::test]
    async fn a_message_sent_into_a_stopped_turn_never_runs() {
        let Some((p, log, mut turn)) = working("", "work long").await else {
            return;
        };
        let pid = p.process_id("a1");
        assert_eq!(steer(&p, "also this", false).await, Ok(true));
        turn.cancel.send(true).unwrap();
        let events = turn.rest().await;
        assert_eq!(last_type(&events), "turn_canceled");
        assert_eq!(undelivered(&events), 1, "{events:?}");
        // Nothing takes a message now, and the session goes on.
        assert_eq!(steer(&p, "late", false).await, Ok(false));
        let events = run(&p, input("a1", "say hi"), None, Value::Null).await;
        assert_eq!(texts(&events), "Hello there");
        assert_eq!(p.process_id("a1"), pid);
        assert_eq!(ran(&log), ["work long", "say hi"]);
        p.close("a1").await.unwrap();
        std::fs::remove_file(log).ok();
    }

    #[tokio::test]
    async fn a_message_claude_cannot_take_back_dies_with_its_process() {
        let Some((p, log, mut turn)) = working("no take back", "work long").await else {
            return;
        };
        assert_eq!(steer(&p, "also this", false).await, Ok(true));
        turn.cancel.send(true).unwrap();
        let events = turn.rest().await;
        assert_eq!(last_type(&events), "turn_canceled");
        assert_eq!(undelivered(&events), 1);
        assert!(p.process_id("a1").is_none());
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(ran(&log), ["work long"]);
        let events = run(&p, input("a1", "echo state"), None, Value::Null).await;
        assert!(texts(&events).starts_with("resume=sess-1"));
        p.close("a1").await.unwrap();
        std::fs::remove_file(log).ok();
    }

    #[tokio::test]
    async fn a_message_left_by_a_turn_has_its_own_and_runs_once() {
        for stop in [false, true] {
            let Some((p, log, mut turn)) = working("", "work short").await else {
                return;
            };
            let (sink, mut background) = mpsc::unbounded_channel();
            p.watch_background(sink);
            assert_eq!(steer(&p, "echo priority", false).await, Ok(true));
            let events = turn.rest().await;
            assert_eq!(texts(&events), "Worked");
            // Open before Claude reads the message, so it can be stopped.
            let Ok(Background::Turn { events, cancel, .. }) = background.try_recv() else {
                panic!("no turn for the message");
            };
            assert_eq!(ran(&log), ["work short"]);
            let mut turn = Running { events, cancel };
            if stop {
                turn.cancel.send(true).unwrap();
            }
            let events = tokio::time::timeout(Duration::from_secs(1), turn.rest());
            let events = events.await.expect("the turn hangs");
            tokio::time::sleep(Duration::from_millis(400)).await;
            if stop {
                assert_eq!(last_type(&events), "turn_canceled");
                assert_eq!(undelivered(&events), 1);
                assert_eq!(ran(&log), ["work short"]);
            } else {
                assert_eq!(texts(&events), "next");
                assert_eq!(last_type(&events), "turn_completed");
                assert_eq!(ran(&log), ["work short", "echo priority"]);
            }
            assert!(background.try_recv().is_err());
            p.close("a1").await.unwrap();
            std::fs::remove_file(log).ok();
        }
    }

    #[tokio::test]
    async fn a_message_answers_the_open_permission_prompts() {
        let Some((p, log, mut turn)) = working("", "run tool").await else {
            return;
        };
        let _reply = loop {
            if let ProviderEvent::Permission { reply, .. } = turn.events.recv().await.unwrap() {
                break reply;
            }
        };
        assert_eq!(steer(&p, "/compact", true).await, Ok(false));
        assert_eq!(steer(&p, "read on", true).await, Ok(true));
        let events = turn.rest().await;
        assert!(events.iter().any(|e| e["type"] == "permission_resolved"));
        assert!(texts(&events).starts_with("deny:The user answered with a message"));
        p.close("a1").await.unwrap();
        std::fs::remove_file(log).ok();
    }

    #[tokio::test]
    async fn a_message_lost_with_the_process_is_reported() {
        let Some((p, log, mut turn)) = working("", "work crash").await else {
            return;
        };
        assert_eq!(steer(&p, "also this", false).await, Ok(true));
        let events = turn.rest().await;
        assert_eq!(last_type(&events), "turn_failed");
        assert_eq!(undelivered(&events), 1);
        p.close("a1").await.unwrap();
        std::fs::remove_file(log).ok();
    }

    #[tokio::test]
    async fn a_changed_mode_applies_to_the_running_turn() {
        let Some((p, log, mut turn)) = working("", "work short").await else {
            return;
        };
        let changes = json!({ "modeId": "plan", "model": "sonnet" });
        assert_eq!(p.configure("a1", changes).await, Ok(Value::Null));
        let thinking = p
            .configure("a1", json!({ "thinkingOptionId": "high" }))
            .await;
        assert_eq!(thinking.unwrap()["type"], "warning");
        let events = turn.rest().await;
        assert!(events
            .iter()
            .any(|e| e["type"] == "mode_changed" && e["currentModeId"] == "plan"));
        let mut turn = input("a1", "echo state");
        turn.mode_id = Some("plan".into());
        turn.model = Some("sonnet".into());
        let events = run(&p, turn, None, Value::Null).await;
        assert_eq!(texts(&events), "resume=None mode=plan model=sonnet");
        // Back to the default model.
        let mut turn = input("a1", "echo state");
        turn.mode_id = Some("plan".into());
        let events = run(&p, turn, None, Value::Null).await;
        assert_eq!(texts(&events), "resume=None mode=plan model=None");
        p.close("a1").await.unwrap();
        // Nothing runs: the stored settings are for the next process.
        let idle = p.configure("a1", json!({ "modeId": "plan" })).await;
        assert_eq!(idle, Ok(Value::Null));
        std::fs::remove_file(log).ok();
    }

    #[tokio::test]
    async fn a_change_made_while_a_turn_starts_wins() {
        let Some(p) = fake("") else { return };
        let mut turn = input("a1", "echo state");
        turn.mode_id = Some(BYPASS.into());
        let (tx, mut rx) = mpsc::channel(64);
        let (_cancel, cancel) = watch::channel(false);
        let started = p.run_turn(turn, tx, cancel);
        let change = tokio::spawn(p.configure("a1", json!({ "modeId": "default" })));
        tokio::task::yield_now().await;
        tokio::spawn(started);
        assert_eq!(change.await.unwrap(), Ok(Value::Null));
        let session = p.sessions.lock().unwrap()["a1"].clone();
        assert_eq!(session.mode.lock().unwrap().as_deref(), Some("default"));
        while rx.recv().await.is_some() {}
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn a_mode_claude_does_not_take_on_fails_the_turn() {
        let in_mode = |mode: &str| {
            let mut turn = input("a1", "echo state");
            turn.mode_id = Some(mode.into());
            turn
        };
        let Some(p) = fake("refuse mode") else { return };
        run(&p, in_mode(BYPASS), None, Value::Null).await;
        let refused = p.configure("a1", json!({ "modeId": "default" })).await;
        assert_eq!(
            refused.unwrap_err(),
            "Claude did not switch to Always Ask: not allowed here"
        );
        let events = run(&p, in_mode("default"), None, Value::Null).await;
        assert_eq!(texts(&events), "");
        // The mode it still runs in is the one to show.
        assert_eq!(events[0]["type"], "mode_changed");
        assert_eq!(events[0]["currentModeId"], BYPASS);
        let error = events.last().unwrap()["error"].as_str().unwrap();
        assert!(error.ends_with("Your message was not sent."), "{error}");
        p.close("a1").await.unwrap();

        // Without an answer neither mode is certain, so the process does not stay.
        let p = fake("ignore mode").unwrap();
        run(&p, in_mode(BYPASS), None, Value::Null).await;
        let events = run(&p, in_mode("default"), None, Value::Null).await;
        assert_eq!(last_type(&events), "turn_failed");
        assert!(!events.iter().any(|e| e["type"] == "mode_changed"));
        assert!(p.process_id("a1").is_none());
        let events = run(&p, in_mode("default"), None, Value::Null).await;
        assert_eq!(texts(&events), "resume=sess-1 mode=default model=None");
        p.close("a1").await.unwrap();

        // One it may not start in.
        let p = fake("forbid bypass").unwrap();
        let events = run(&p, in_mode(BYPASS), None, Value::Null).await;
        let said = |events: &[Value]| {
            let items = events.iter().map(|e| e["item"]["message"].clone());
            items.filter(|m| !m.is_null()).collect::<Vec<_>>()
        };
        assert_eq!(
            said(&events),
            [json!(
                "Claude did not start in Bypass. It runs in Always Ask."
            )]
        );
        assert!(events
            .iter()
            .any(|e| e["type"] == "mode_changed" && e["currentModeId"] == "default"));
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn a_task_call_shows_as_a_sub_agent_card() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("a1", "run task"), None, Value::Null).await;
        let cards: Vec<_> = events
            .iter()
            .filter(|e| e.pointer("/item/callId") == Some(&json!("tu-a")))
            .collect();
        assert_eq!(cards.len(), 5, "{cards:?}");
        for card in &cards {
            assert_eq!(card["item"]["detail"]["type"], "sub_agent");
            assert_eq!(card["item"]["detail"]["subAgentType"], "general-purpose");
            assert_eq!(card["item"]["detail"]["description"], "Compute 6*7");
        }
        assert_eq!(cards[4]["item"]["status"], "completed");
        assert_eq!(cards[4]["item"]["detail"]["log"], "[Bash] echo 42");
        // Its pane opens and shows what it does.
        let pane: Vec<_> = events
            .iter()
            .filter(|e| e["type"] == "provider_subagent")
            .map(|e| &e["event"])
            .collect();
        assert_eq!(pane[0]["title"], "general-purpose");
        assert!(pane.iter().any(|e| e["item"]["text"] == "Multiplying"));
        assert!(pane
            .iter()
            .any(|e| e["subtitle"] == "general-purpose · High"));
        assert_eq!(pane.last().unwrap()["status"], "completed");
        // The sub-agent's own frames stay out of the parent timeline.
        assert_eq!(texts(&events), "42");
        assert!(!events
            .iter()
            .any(|e| e.pointer("/item/type") == Some(&json!("user_message"))));
        p.close("a1").await.unwrap();
    }

    #[tokio::test]
    async fn a_chat_launches_isolated_and_never_asks_for_a_shell() {
        let Some(p) = fake("") else { return };
        let mut turn = input("a1", "echo args");
        turn.config = json!({ "featureValues": { "web_access": false } });
        super::super::chat::apply(&mut turn);
        let args = texts(&run(&p, turn.clone(), None, Value::Null).await);
        for wanted in [
            "--setting-sources= ",
            "--strict-mcp-config",
            "--tools Read,Glob,Grep,Write,Edit,AskUserQuestion ",
            "--permission-mode default",
        ] {
            assert!(args.contains(wanted), "{wanted}: {args}");
        }
        assert!(!args.contains("user,project"), "{args}");
        turn.prompt = "run tool".into();
        let events = run(&p, turn, None, json!({ "behavior": "allow" })).await;
        assert!(!events.iter().any(|e| e["type"] == "permission"));
        assert_eq!(
            texts(&events),
            "deny:The Bash tool is not available in chats."
        );
        p.close("a1").await.unwrap();
    }

    #[test]
    fn a_permission_says_why_it_was_asked() {
        let ask = json!({ "tool_name": "Bash", "tool_use_id": "t", "input": { "command": "ls /x" },
            "decision_reason": "\u{1b}[1mOutside the project\u{1b}[0m ", "decision_reason_type": "workingDir",
            "blocked_path": "/x" });
        let meta = &permission_request("claude", &ask, None)["metadata"];
        assert_eq!(meta["reason"], "Outside the project");
        assert_eq!(meta["reasonType"], "workingDir");
        assert_eq!(meta["blockedPath"], "/x");
    }

    #[tokio::test]
    async fn permissions_round_trip_through_can_use_tool() {
        let Some(p) = fake("") else { return };
        let events = run(
            &p,
            input("a1", "run tool"),
            None,
            json!({ "behavior": "allow" }),
        )
        .await;
        let prompt = events.iter().find(|e| e["type"] == "permission").unwrap();
        assert_eq!(prompt["request"]["name"], "Bash");
        assert_eq!(prompt["request"]["kind"], "tool");
        assert_eq!(prompt["request"]["metadata"]["toolUseId"], "tu-1");
        assert_eq!(prompt["request"]["metadata"].get("reason"), None);
        // The fake echoes the decision and the updated input it was given.
        assert_eq!(texts(&events), "allow:ls");
        let tool = events
            .iter()
            .rfind(|e| e.pointer("/item/type") == Some(&json!("tool_call")))
            .unwrap();
        assert_eq!(tool["item"]["status"], "completed");

        let events = run(
            &p,
            input("a2", "run tool"),
            None,
            json!({ "behavior": "deny", "message": "no" }),
        )
        .await;
        assert_eq!(texts(&events), "deny:no");
    }

    #[tokio::test]
    async fn interrupt_cancels_the_turn_and_keeps_the_session() {
        let Some(p) = fake("") else { return };
        let events = run(
            &p,
            input("a1", "hang"),
            Some(Duration::from_millis(300)),
            Value::Null,
        )
        .await;
        assert_eq!(last_type(&events), "turn_canceled");
        let events = run(&p, input("a1", "say hi"), None, Value::Null).await;
        assert_eq!(last_type(&events), "turn_completed");
    }

    #[tokio::test]
    async fn mode_model_and_resume_reach_the_cli() {
        let Some(p) = fake("") else { return };
        let mut turn = input("a1", "echo state");
        turn.mode_id = Some("plan".into());
        turn.model = Some("opus".into());
        turn.persistence = Some(json!({ "provider": "claude", "sessionId": "old-7" }));
        let events = run(&p, turn, None, Value::Null).await;
        // Launch flags: --resume, --permission-mode, --model.
        assert_eq!(texts(&events), "resume=old-7 mode=plan model=opus");
        let mut turn = input("a1", "echo state");
        turn.mode_id = Some("acceptEdits".into());
        turn.model = Some("sonnet".into());
        let events = run(&p, turn, None, Value::Null).await;
        // Changed through set_permission_mode / set_model on the same process.
        assert_eq!(texts(&events), "resume=old-7 mode=acceptEdits model=sonnet");
    }

    #[tokio::test]
    async fn thinking_change_restarts_with_resume_and_mcp_config() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("a1", "say hi"), None, Value::Null).await;
        assert_eq!(last_type(&events), "turn_completed");
        let pid = p.process_id("a1");
        let mut turn = input("a1", "echo args");
        turn.thinking_option_id = Some("high".into());
        turn.mcp_servers = Some(json!({ "frogg": { "type": "http", "url": "http://x/mcp" } }));
        let events = run(&p, turn, None, Value::Null).await;
        let text = texts(&events);
        assert_ne!(p.process_id("a1"), pid);
        assert!(text.contains("--resume=sess-1"), "{text}");
        assert!(text.contains("--effort high"), "{text}");
        assert!(text.contains("\"frogg\""), "{text}");
    }

    #[tokio::test]
    async fn images_are_sent_as_base64_blocks() {
        let Some(p) = fake("") else { return };
        let mut turn = input("a1", "echo content");
        turn.images = vec![ImageInput {
            data: "AAAA".into(),
            mime_type: "image/png".into(),
            path: None,
        }];
        let events = run(&p, turn, None, Value::Null).await;
        assert_eq!(texts(&events), "text,image:image/png");
    }

    #[tokio::test]
    async fn a_crash_fails_the_turn_and_the_next_turn_resumes() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("a1", "say hi"), None, Value::Null).await;
        assert_eq!(last_type(&events), "turn_completed");
        let events = run(&p, input("a1", "crash"), None, Value::Null).await;
        assert_eq!(last_type(&events), "turn_failed");
        assert!(events.last().unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("boom"));
        let events = run(&p, input("a1", "echo state"), None, Value::Null).await;
        assert!(texts(&events).starts_with("resume=sess-1"));
    }

    #[tokio::test]
    async fn models_come_from_initialize() {
        let Some(p) = fake("") else { return };
        let draft = json!({ "model": "opus", "featureValues": { "fast_mode": true } });
        let features = p.draft_features("/tmp", &draft).unwrap().await.unwrap();
        assert_eq!(features[0]["id"], "fast_mode");
        assert_eq!(features[0]["value"], true);
        let dated = json!({ "model": "claude-opus-9-20991231" });
        assert_eq!(p.features("a1", &dated).unwrap()[0]["value"], false);
        let other = json!({ "model": "default" });
        assert_eq!(p.features("a1", &other), Some(json!([])));
        let on = json!(true);
        assert!(p.check_feature(&draft, "fast_mode", &on).is_ok());
        assert!(p.check_feature(&other, "fast_mode", &on).is_err());
        assert!(p.check_feature(&draft, "warp", &on).is_err());
        let models = p.models("/tmp").await.unwrap();
        assert_eq!(models[0]["id"], "default");
        assert_eq!(models[1]["label"], "Opus");
        assert!(models[0].get("thinkingOptions").is_none());
        let opus = &models[1];
        let levels: Vec<_> = opus["thinkingOptions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            levels,
            ["off", "low", "medium", "high", "xhigh", "max", "ultracode"]
        );
        assert_eq!(opus["defaultThinkingOptionId"], "low");
        assert_eq!(opus["aliases"], json!(["claude-opus-9"]));
        // A turn on the model tells its context window.
        assert!(opus.get("contextWindowMaxTokens").is_none());
        let mut turn = input("a1", "say hi");
        turn.model = Some("opus".into());
        run(&p, turn, None, Value::Null).await;
        let models = p.models("/tmp").await.unwrap();
        assert_eq!(models[1]["contextWindowMaxTokens"], 200000.0);
        p.close("a1").await.unwrap();
    }

    #[test]
    fn a_chat_whose_account_is_deleted_uses_the_active_one() {
        let mut config = json!({ "providerAccounts": { "claude": { "activeAccountId": "a1",
            "accounts": [{ "id": "a1", "provider": "claude", "configDir": "/acct/one" },
                         { "id": "a2", "provider": "claude", "configDir": "/acct/two" }] } } });
        let of = |config: &Value, id: Option<Option<&str>>| {
            account_dir_in(config, &id.map(|id| id.map(str::to_owned)))
        };
        assert_eq!(of(&config, None).as_deref(), Some("/acct/one"));
        assert_eq!(of(&config, Some(Some("a2"))).as_deref(), Some("/acct/two"));
        assert_eq!(
            of(&config, Some(Some("gone"))).as_deref(),
            Some("/acct/one")
        );
        // The default account is still there.
        assert_eq!(of(&config, Some(None)), None);
        assert_eq!(of(&config, Some(Some("default:claude"))), None);
        config["providerAccounts"]["claude"]["enabled"] = json!(false);
        assert_eq!(of(&config, Some(Some("a2"))), None);
    }

    #[test]
    fn the_default_model_says_which_one_it_is() {
        let default = |resolved: &str| {
            json!({ "value": "default", "displayName": "Default (recommended)",
                    "resolvedModel": resolved })
        };
        let opus = json!({ "value": "opus", "displayName": "Opus 9",
                           "resolvedModel": "claude-opus-9" });
        let label = |default: Value| {
            let models = models_of(&json!([default, opus]), &HashMap::new());
            assert_eq!(models[1]["label"], "Opus 9");
            models[0]["label"].as_str().unwrap().to_owned()
        };
        assert_eq!(label(default("claude-opus-9")), "Default (Opus 9)");
        assert_eq!(label(default("glm-5")), "Default (glm-5)");
        assert_eq!(label(default("")), "Default (recommended)");
    }

    #[test]
    fn the_compaction_window_is_a_launch_setting() {
        let p = fake("compaction window").unwrap();
        let settings = |turn: TurnInput| {
            let args = p.plan(&turn).args;
            let at = args.iter().position(|a| a == "--settings").unwrap();
            serde_json::from_str::<Value>(&args[at + 1]).unwrap()
        };
        assert!(settings(input("a1", "hi"))
            .get("autoCompactWindow")
            .is_none());
        let mut turn = input("a1", "hi");
        turn.auto_compact_window = Some(1_000_000);
        assert_eq!(settings(turn.clone())["autoCompactWindow"], 1_000_000);
        // The agent's own settings win.
        turn.provider_options = Some(json!({ "settings": { "autoCompactWindow": 200_000 } }));
        assert_eq!(settings(turn)["autoCompactWindow"], 200_000);
    }

    #[test]
    fn models_named_in_claude_settings_are_offered() {
        let root = std::env::temp_dir().join(format!("claude-models-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let settings = json!({ "model": "opus", "env": { "ANTHROPIC_MODEL": "claude-opus-9",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL": " glm-5 " } });
        std::fs::write(root.join("settings.json"), settings.to_string()).unwrap();
        let reported = json!([{ "value": "opus", "displayName": "Opus",
                                "resolvedModel": "claude-opus-9" }]);
        let mut models = models_of(&reported, &HashMap::new());
        add_settings_models(&mut models, &root);
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(models.len(), 2, "{models:?}");
        assert_eq!(models[1]["id"], "glm-5");
        assert_eq!(
            models[1]["description"],
            "From Claude settings.json env.ANTHROPIC_DEFAULT_HAIKU_MODEL"
        );
    }

    /// Two turns: u1 -> a1 (tool use) -> tool result -> a1b, then u2 -> a2; a sidechain,
    /// a meta user entry and a progress entry stay out of the anchors.
    fn transcript(session: &str) -> String {
        let line = |v: Value| format!("{v}\n");
        [
            json!({ "type": "summary", "summary": "x", "leafUuid": "a2" }),
            json!({ "type": "user", "uuid": "u1", "parentUuid": null, "sessionId": session,
                    "message": { "role": "user", "content": "first" }, "timestamp": "t1" }),
            json!({ "type": "user", "uuid": "meta", "parentUuid": "u1", "isMeta": true, "sessionId": session,
                    "message": { "role": "user", "content": "caveat" } }),
            json!({ "type": "progress", "uuid": "p1", "parentUuid": "meta", "sessionId": session }),
            json!({ "type": "assistant", "uuid": "a1", "parentUuid": "p1", "sessionId": session,
                    "message": { "role": "assistant", "content": [] } }),
            json!({ "type": "user", "uuid": "tr", "parentUuid": "a1", "sessionId": session,
                    "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t" }] } }),
            json!({ "type": "assistant", "uuid": "side", "parentUuid": "tr", "isSidechain": true, "sessionId": session }),
            json!({ "type": "assistant", "uuid": "a1b", "parentUuid": "tr", "sessionId": session,
                    "logicalParentUuid": "a1", "slug": "s", "timestamp": "t2",
                    "message": { "role": "assistant", "content": [] } }),
            json!({ "type": "custom-title", "sessionId": session, "customTitle": "My chat" }),
            json!({ "type": "user", "uuid": "u2", "parentUuid": "a1b", "sessionId": session,
                    "message": { "role": "user", "content": "second" } }),
            json!({ "type": "assistant", "uuid": "a2", "parentUuid": "u2", "sessionId": session,
                    "message": { "role": "assistant", "content": [] } }),
        ]
        .into_iter()
        .map(line)
        .collect()
    }

    #[test]
    fn rewind_target_follows_turn_anchors() {
        let t = transcript("s");
        assert_eq!(rewind_target(&t, "u1"), Ok(RewindTarget::Fresh));
        assert_eq!(
            rewind_target(&t, "u2"),
            Ok(RewindTarget::Fork("a1b".into()))
        );
        assert!(rewind_target(&t, "tr")
            .unwrap_err()
            .contains("not in the tracked conversation"));
        assert!(rewind_target(&t, "meta").is_err());
        let open = "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"content\":\"a\"}}\n\
                    {\"type\":\"user\",\"uuid\":\"u2\",\"message\":{\"content\":\"b\"}}\n";
        assert!(rewind_target(open, "u2")
            .unwrap_err()
            .contains("was not observed"));
    }

    #[tokio::test]
    async fn a_fork_in_the_middle_of_a_turn_leaves_out_the_open_call_and_can_be_forgotten() {
        let home = std::env::temp_dir().join(format!("frogg-side-{}", uuid::Uuid::new_v4()));
        let provider = ClaudeNativeProvider::from_spec(&ProviderSpec {
            id: "claude".into(),
            extends: "claude".into(),
            env: [("CLAUDE_CONFIG_DIR".to_string(), home.display().to_string())].into(),
            ..Default::default()
        });
        let cwd = "/work/shop";
        let dir = super::super::claude_history::project_dir(&home, cwd);
        std::fs::create_dir_all(&dir).unwrap();
        let open = json!({ "type": "assistant", "uuid": "a3", "parentUuid": "a2", "sessionId": "s",
            "message": { "role": "assistant", "content": [{ "type": "tool_use", "id": "t9" }] } });
        let main = dir.join("s.jsonl");
        std::fs::write(&main, format!("{}{open}\n", transcript("s"))).unwrap();
        let input = TurnInput {
            cwd: cwd.into(),
            session_id: "s".into(),
            provider_account_id: Some(None),
            ..Default::default()
        };
        let handle = provider.fork(&input).await.unwrap();
        let id = handle["sessionId"].as_str().unwrap();
        let copy = dir.join(format!("{id}.jsonl"));
        let text = std::fs::read_to_string(&copy).unwrap();
        assert!(text.contains("second") && !text.contains("t9"), "{text}");
        provider.forget(handle.clone()).await.unwrap();
        assert!(!copy.exists() && main.exists());
        provider.forget(handle).await.unwrap();
        std::fs::remove_dir_all(home).ok();
    }

    #[test]
    fn fork_transcript_rekeys_entries_like_fork_session() {
        let (id, out) = fork_transcript(&transcript("s"), "s", "a1b").unwrap();
        let rows: Vec<Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let kinds: Vec<&str> = rows.iter().map(|r| r["type"].as_str().unwrap()).collect();
        // Progress and sidechain entries dropped; stops at a1b; a title is appended.
        assert_eq!(
            kinds,
            [
                "user",
                "user",
                "assistant",
                "user",
                "assistant",
                "custom-title"
            ]
        );
        let froms: Vec<&str> = rows[..5]
            .iter()
            .map(|r| r["forkedFrom"]["messageUuid"].as_str().unwrap())
            .collect();
        assert_eq!(froms, ["u1", "meta", "a1", "tr", "a1b"]);
        assert!(rows.iter().all(|r| r["sessionId"] == json!(id)));
        assert!(rows[..5]
            .iter()
            .all(|r| r["forkedFrom"]["sessionId"] == "s"));
        // Fresh uuids, parents re-linked through the dropped progress entry.
        assert_ne!(rows[0]["uuid"], "u1");
        assert_eq!(rows[0]["parentUuid"], Value::Null);
        assert_eq!(rows[1]["parentUuid"], rows[0]["uuid"]);
        assert_eq!(rows[2]["parentUuid"], rows[1]["uuid"]);
        assert_eq!(rows[4]["parentUuid"], rows[3]["uuid"]);
        assert_eq!(rows[4]["logicalParentUuid"], rows[2]["uuid"]);
        assert!(rows[4].get("slug").is_none());
        assert_eq!(rows[5]["customTitle"], "My chat (fork)");
        assert!(fork_transcript(&transcript("s"), "s", "nope").is_err());
    }

    fn fake_with_config(scenario: &str, dir: &std::path::Path) -> Option<ClaudeNativeProvider> {
        let mut p = fake(scenario)?;
        p.spec.env.insert(
            "CLAUDE_CONFIG_DIR".into(),
            dir.to_string_lossy().into_owned(),
        );
        Some(p)
    }

    #[tokio::test]
    async fn conversation_rewind_forks_the_transcript_and_resumes_the_fork() {
        let root = std::env::temp_dir().join(format!("claude-rewind-{}", uuid::Uuid::new_v4()));
        let cwd = root.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let Some(p) = fake_with_config("", &root) else {
            return;
        };
        let mut turn = input("a1", "echo state");
        turn.cwd = cwd.to_string_lossy().into_owned();
        let events = run(&p, turn.clone(), None, Value::Null).await;
        assert!(texts(&events).starts_with("resume=None"));
        let project = super::super::claude_history::project_dir(&root, &turn.cwd);
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("sess-1.jsonl"), transcript("sess-1")).unwrap();

        // After a restart the chat is read from the provider's own folder.
        let handle = json!({ "sessionId": "sess-1", "metadata": { "cwd": turn.cwd } });
        assert!(!p.load_history(handle).await.unwrap().is_empty());

        // Unknown target: rejected before anything changes.
        let err = p.rewind("sess-1", "zz", "both", &turn).await.unwrap_err();
        assert!(err.contains("not in the tracked conversation"), "{err}");
        assert!(p.sessions.lock().unwrap().contains_key("a1"));

        p.rewind("sess-1", "u2", "both", &turn).await.unwrap();
        let next = p.session_after_rewind("sess-1").expect("moved session");
        assert!(project.join(format!("{next}.jsonl")).is_file());
        assert!(p.sessions.lock().unwrap().get("a1").is_none());
        // History loads from the fork, without the rewound turn.
        let history =
            super::super::claude_history::load_path(&project.join(format!("{next}.jsonl")))
                .unwrap();
        let text = serde_json::to_string(&history).unwrap();
        assert!(text.contains("first") && !text.contains("second"), "{text}");

        turn.persistence = Some(json!({ "provider": "claude", "sessionId": next }));
        let events = run(&p, turn, None, Value::Null).await;
        assert!(texts(&events).starts_with(&format!("resume={next}")));
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_message_sent_in_this_session_can_be_rewound_to() {
        let root = std::env::temp_dir().join(format!("claude-rewind-{}", uuid::Uuid::new_v4()));
        let cwd = root.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let Some(p) = fake_with_config("", &root) else {
            return;
        };
        let mut turn = input("a1", "echo uuid");
        turn.cwd = cwd.to_string_lossy().into_owned();
        turn.message_id = Some("client-2".into());
        let uuid = texts(&run(&p, turn.clone(), None, Value::Null).await);
        let project = super::super::claude_history::project_dir(&root, &turn.cwd);
        std::fs::create_dir_all(&project).unwrap();
        // The CLI writes the prompt under the uuid it came with.
        let written = transcript("sess-1").replace("\"u2\"", &format!("\"{uuid}\""));
        std::fs::write(project.join("sess-1.jsonl"), written).unwrap();
        p.rewind("sess-1", "client-2", "both", &turn).await.unwrap();
        let next = p.session_after_rewind("sess-1").expect("moved session");
        assert!(project.join(format!("{next}.jsonl")).is_file());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn file_rewind_without_a_process_starts_one() {
        let root = std::env::temp_dir().join(format!("claude-rewind-{}", uuid::Uuid::new_v4()));
        let cwd = root.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let Some(p) = fake_with_config("", &root) else {
            return;
        };
        let mut turn = input("a1", "echo args");
        turn.cwd = cwd.to_string_lossy().into_owned();
        assert!(p.sessions.lock().unwrap().is_empty());
        p.rewind("sess-1", "u1", "files", &turn).await.unwrap();
        // The short-lived process is not kept as the agent's session.
        assert!(p.sessions.lock().unwrap().is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn rewinding_the_first_turn_starts_a_fresh_session() {
        let root = std::env::temp_dir().join(format!("claude-rewind-{}", uuid::Uuid::new_v4()));
        let cwd = root.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let Some(p) = fake_with_config("", &root) else {
            return;
        };
        let mut turn = input("a1", "echo args");
        turn.cwd = cwd.to_string_lossy().into_owned();
        let project = super::super::claude_history::project_dir(&root, &turn.cwd);
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("old.jsonl"), transcript("old")).unwrap();

        p.rewind("old", "u1", "conversation", &turn).await.unwrap();
        let next = p.session_after_rewind("old").expect("moved session");
        assert!(!project.join(format!("{next}.jsonl")).exists());
        // No transcript yet: the CLI is told the new id rather than asked to resume it.
        turn.persistence = Some(json!({ "provider": "claude", "sessionId": next }));
        let events = run(&p, turn, None, Value::Null).await;
        let text = texts(&events);
        assert!(text.contains(&format!("--session-id={next}")), "{text}");
        assert!(!text.contains("--resume"), "{text}");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn native_claude_advertises_every_rewind_mode() {
        let p = ClaudeNativeProvider::from_spec(&ProviderSpec {
            id: "claude".into(),
            ..Default::default()
        });
        for key in [
            "supportsRewindConversation",
            "supportsRewindFiles",
            "supportsRewindBoth",
        ] {
            assert_eq!(p.capabilities()[key], true, "{key}");
        }
    }
}
