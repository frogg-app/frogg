//! Claude without the Node provider sidecar: the daemon drives the installed `claude` CLI
//! over its stream-json protocol, the way the Agent SDK does (`sdk.mjs` `ProcessTransport`
//! and `Query`, `providers/claude/agent.ts`). Opt in with `FROGG_RS_NATIVE_CLAUDE=1`; a
//! no-worker daemon turns it on by default (`standalone::NATIVE_AREAS`).
//!
//! One `claude` process per agent session, started on the agent's first turn with
//! `--input-format stream-json --output-format stream-json --permission-prompt-tool stdio`:
//! - `control_request` from the CLI: `can_use_tool` becomes a Frogg permission prompt,
//!   `hook_callback` answers the hooks registered at `initialize`.
//! - `control_request` to the CLI: `initialize` (hooks, appended system prompt; returns the
//!   slash commands and models), `interrupt`, `set_permission_mode`, `set_model`,
//!   `rewind_files`.
//! - Mode and model changes between turns go through control requests; a change of thinking
//!   effort, MCP servers, account or settings restarts the process with `--resume`.
//! - Frames are mapped to timeline items by the transcript mapper (`claude_history`), with
//!   text and reasoning streamed from `stream_event` partials.
//!
//! The process dies with the daemon (`procs::harden`), and `close` (agent deleted, archived
//! or idle-unloaded) stops it; the next turn resumes the session by id.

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

use super::claude_history::LiveConverter;
use super::provider::{
    BoxFut, BoxHistory, BoxResult, BoxSteer, BoxValue, ImageInput, Provider, ProviderEvent,
    ProviderSpec, TurnInput,
};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(60);
const INTERRUPT_GRACE: Duration = Duration::from_secs(15);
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

/// `FROGG_RS_NATIVE_CLAUDE`: Some(true) native, Some(false) the sidecar, None unset.
pub fn enabled() -> Option<bool> {
    let value = crate::branding::env_value("RS_NATIVE_CLAUDE")?;
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// A frame for the running turn, from the reader task.
enum Frame {
    Message(Value),
    CanUseTool { request_id: String, request: Value },
    Cancel(String),
    Exit(String),
}

struct Session {
    stdin: tokio::sync::Mutex<ChildStdin>,
    child: tokio::sync::Mutex<Child>,
    pid: Option<u32>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    route: Mutex<Option<mpsc::UnboundedSender<Frame>>>,
    next: AtomicU64,
    alive: AtomicBool,
    /// The settings the process was launched with; a different key restarts it.
    key: String,
    session_id: Mutex<Option<String>>,
    mode: Mutex<Option<String>>,
    model: Mutex<Option<String>>,
    /// The `initialize` response: `commands`, `models`, ...
    init: Mutex<Value>,
    /// True while a turn runs (steering writes into it).
    busy: AtomicBool,
    /// The model's context window, from a result's `modelUsage` (`recordModelUsage`).
    context_window: Mutex<Option<f64>>,
    /// Results seen on this process (`completedResultTurns`).
    results: AtomicU64,
}

impl Session {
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
            let _ = child.kill().await;
        }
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
}

pub struct ClaudeNativeProvider {
    spec: ProviderSpec,
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    handles: Arc<Mutex<HashMap<String, Value>>>,
    commands: Arc<Mutex<HashMap<String, Value>>>,
    models: Arc<Mutex<Option<Value>>>,
    capabilities: Value,
    modes: Value,
}

impl ClaudeNativeProvider {
    pub fn from_spec(spec: &ProviderSpec) -> Self {
        let modes = super::sidecar::claude_modes();
        let mut capabilities = super::sidecar::claude_capabilities();
        // Conversation rewind needs `--resume-session-at`, not ported yet; files rewind is.
        capabilities["supportsRewindConversation"] = json!(false);
        capabilities["supportsRewindBoth"] = json!(false);
        Self {
            spec: spec.clone(),
            sessions: Arc::default(),
            handles: Arc::default(),
            commands: Arc::default(),
            models: Arc::default(),
            capabilities,
            modes,
        }
    }

    fn binary(&self) -> Vec<String> {
        if let Some(argv) = self.spec.command.as_ref().filter(|a| !a.is_empty()) {
            return argv.clone();
        }
        let bin = crate::branding::env_value("RS_CLAUDE_BIN").unwrap_or_else(|| "claude".into());
        vec![bin]
    }
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The config dir for the agent's sign-in account (`resolveAgentProviderAccountEnv`):
/// None uses the active account, `Some(None)` the primary dir, `Some(Some(id))` that one.
fn account_config_dir(account: &Option<Option<String>>) -> Option<String> {
    let config = crate::daemon_config::resolve_home()
        .and_then(|home| std::fs::read_to_string(home.join("config.json")).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())?;
    let entry = config.pointer("/providerAccounts/claude")?;
    let id = match account {
        Some(None) => return None,
        Some(Some(id)) => id.clone(),
        None => entry.get("activeAccountId")?.as_str()?.to_string(),
    };
    entry
        .get("accounts")?
        .as_array()?
        .iter()
        .find(|a| a.get("id").and_then(Value::as_str) == Some(id.as_str()))
        .and_then(|a| str_of(a, "configDir"))
        .map(str::to_owned)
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
            "--setting-sources=user,project,local",
            "--allow-dangerously-skip-permissions",
        ]
        .map(str::to_owned)
        .to_vec();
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
        disallowed.extend(self.spec.disallowed_tools.iter().cloned());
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
        let skills = crate::skills::launch_policy();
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
        if config.pointer("/featureValues/fast_mode") == Some(&json!(true)) {
            settings.insert("fastMode".into(), json!(true));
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
        if let Some(dir) = account_config_dir(&input.provider_account_id) {
            env.push(("CLAUDE_CONFIG_DIR".into(), dir));
        }
        let append = [
            str_of(config, "systemPrompt"),
            str_of(config, "daemonAppendSystemPrompt"),
            Some(super::PATH_LINK_PROMPT),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n");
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
        }
    }
}

fn spawn_session(
    plan: &LaunchPlan,
    resume: Option<&str>,
    mode: Option<&str>,
    model: Option<&str>,
) -> std::io::Result<Arc<Session>> {
    let mut command = Command::new(&plan.command);
    command.args(&plan.args);
    if let Some(mode) = mode {
        command.args(["--permission-mode", mode]);
    }
    if let Some(model) = model {
        command.args(["--model", model]);
    }
    if let Some(id) = resume {
        command.arg(format!("--resume={id}"));
    }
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
    super::procs::harden(&mut command);
    let mut child = command.spawn()?;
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
        next: AtomicU64::new(1),
        alive: AtomicBool::new(true),
        key: plan.key.clone(),
        session_id: Mutex::new(resume.map(str::to_owned)),
        mode: Mutex::new(mode.map(str::to_owned)),
        model: Mutex::new(model.map(str::to_owned)),
        init: Mutex::new(Value::Null),
        busy: AtomicBool::new(false),
        context_window: Mutex::new(None),
        results: AtomicU64::new(0),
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
        let route = session.route.lock().unwrap().clone();
        if let Some(route) = route {
            let _ = route.send(Frame::Exit(message));
        }
    });
    Ok(session)
}

async fn read_frame(session: &Arc<Session>, frame: Value) {
    match str_of(&frame, "type").unwrap_or("") {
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
                    let route = session.route.lock().unwrap().clone();
                    let sent = route.is_some_and(|r| {
                        r.send(Frame::CanUseTool {
                            request_id: id.clone(),
                            request: request.clone(),
                        })
                        .is_ok()
                    });
                    if !sent {
                        let deny = json!({ "behavior": "deny",
                            "message": "No turn is running to approve this.",
                            "toolUseID": request.get("tool_use_id") });
                        session.respond(&id, Ok(deny)).await;
                    }
                }
                // Frogg's own observation hooks: let the tool run as configured.
                "hook_callback" => session.respond(&id, Ok(json!({}))).await,
                other => {
                    session
                        .respond(&id, Err(format!("Frogg does not handle {other}")))
                        .await
                }
            }
        }
        "control_cancel_request" => {
            if let (Some(id), Some(route)) = (
                str_of(&frame, "request_id"),
                session.route.lock().unwrap().as_ref(),
            ) {
                let _ = route.send(Frame::Cancel(id.to_string()));
            }
        }
        kind => {
            if kind == "system" {
                if str_of(&frame, "subtype") == Some("init") {
                    if let Some(id) = str_of(&frame, "session_id") {
                        *session.session_id.lock().unwrap() = Some(id.to_string());
                    }
                }
                // `init` and `status` carry the CLI's mode, which it changes itself (approving
                // ExitPlanMode leaves plan mode); the turn reports it as `mode_changed`.
                if let Some(mode) = str_of(&frame, "permissionMode") {
                    *session.mode.lock().unwrap() = Some(mode.to_string());
                }
            }
            if let Some(route) = session.route.lock().unwrap().as_ref() {
                let _ = route.send(Frame::Message(frame));
            }
        }
    }
}

/// `initialize`: Frogg's hooks and appended system prompt; returns commands and models.
async fn initialize(session: &Session, append: Option<&str>) -> Result<Value, String> {
    let mut hooks = Map::new();
    for (i, event) in HOOK_EVENTS.iter().enumerate() {
        hooks.insert(
            (*event).into(),
            json!([{ "matcher": null, "hookCallbackIds": [format!("hook_{i}")] }]),
        );
    }
    let mut request = json!({ "subtype": "initialize", "hooks": hooks });
    if let Some(append) = append {
        request["appendSystemPrompt"] = json!(append);
    }
    let reply = session.control(request).await?;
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

/// `handlePermissionRequest`: the `AgentPermissionRequest` for a `can_use_tool`.
fn permission_request(provider: &str, request: &Value) -> Value {
    let name = str_of(request, "tool_name").unwrap_or("tool");
    let input = request.get("input").cloned().unwrap_or(json!({}));
    let kind = match name {
        "ExitPlanMode" => "plan",
        "AskUserQuestion" if input.get("questions").is_some_and(Value::is_array) => "question",
        _ => "tool",
    };
    let id = format!("permission-{}", uuid::Uuid::new_v4());
    let mut out = json!({ "id": id, "provider": provider, "name": name, "kind": kind,
                          "input": input });
    let mut metadata = Map::new();
    if let Some(t) = str_of(request, "tool_use_id") {
        metadata.insert("toolUseId".into(), json!(t));
    }
    if name == "ExitPlanMode" {
        if let Some(plan) = input.get("plan").filter(|p| p.is_string()) {
            metadata.insert("planText".into(), plan.clone());
        }
        out["actions"] = json!([
            { "id": "reject", "label": "Reject", "behavior": "deny", "variant": "danger", "intent": "dismiss" },
            { "id": "implement", "label": "Implement", "behavior": "allow", "variant": "primary", "intent": "implement" },
        ]);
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
    for (from, to) in [("title", "title"), ("description", "description")] {
        if let Some(v) = str_of(request, from) {
            out[to] = json!(v);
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
        let mut r = json!({ "behavior": "allow",
            "updatedInput": response.get("updatedInput").filter(|v| v.is_object())
                .or(request.get("input")).cloned().unwrap_or(json!({})) });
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
/// `stream_used` is the last request's input plus output, from the partials.
fn usage(result: &Value, session: &Session, stream_used: Option<f64>) -> Option<Value> {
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
    let used = stream_used
        .or(last_iteration)
        .or_else(|| first.then(|| usage_total(u)).flatten());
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
    /// Task tool calls' (sub-agent type, description), for their `sub_agent` cards.
    subagents: HashMap<String, (Option<String>, Option<String>)>,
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
        let text = |k: &str| {
            input
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let fresh = (
            text("name").or_else(|| text("subagent_type")),
            text("description"),
        );
        let entry = self.subagents.entry(call).or_insert((None, None));
        if fresh.0.is_some() {
            entry.0 = fresh.0;
        }
        if fresh.1.is_some() {
            entry.1 = fresh.1;
        }
        let mut detail = json!({ "type": "sub_agent", "log": "", "actions": [] });
        if let Some(t) = &entry.0 {
            detail["subAgentType"] = json!(t);
        }
        if let Some(d) = &entry.1 {
            detail["description"] = json!(d);
        }
        item["detail"] = detail;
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
            "assistant" | "user" => {
                let streamed = frame
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| self.streamed.contains(id));
                // Live user frames are tool results, never the prompt (no replay).
                let items = self.converter.convert(frame);
                items
                    .into_iter()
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

impl ClaudeNativeProvider {
    /// The agent's session, started (or restarted when its launch settings changed).
    async fn session(&self, input: &TurnInput) -> Result<Arc<Session>, String> {
        let plan = self.plan(input);
        let existing = self.sessions.lock().unwrap().get(&input.agent_id).cloned();
        let mut resume = input
            .persistence
            .as_ref()
            .and_then(|p| str_of(p, "sessionId").or(str_of(p, "nativeHandle")))
            .map(str::to_owned);
        if let Some(session) = existing {
            if session.alive.load(Ordering::SeqCst) && session.key == plan.key {
                return Ok(session);
            }
            if let Some(id) = session.session_id.lock().unwrap().clone() {
                resume = Some(id);
            }
            session.kill().await;
        }
        let mode = input
            .mode_id
            .clone()
            .or_else(|| str_of(&input.config, "modeId").map(str::to_owned));
        let model = input
            .model
            .clone()
            .or_else(|| str_of(&input.config, "model").map(str::to_owned))
            .filter(|m| m != "default");
        let session = spawn_session(&plan, resume.as_deref(), mode.as_deref(), model.as_deref())
            .map_err(|e| format!("could not start claude ({}): {e}", plan.command))?;
        if let Err(e) = initialize(&session, plan.append_system_prompt.as_deref()).await {
            session.kill().await;
            return Err(format!("claude did not initialize: {e}"));
        }
        let commands = session.init.lock().unwrap().get("commands").cloned();
        if let Some(commands) = commands {
            self.commands
                .lock()
                .unwrap()
                .insert(input.agent_id.clone(), commands_of(&commands));
        }
        if let Some(models) = session.init.lock().unwrap().get("models").cloned() {
            *self.models.lock().unwrap() = Some(models_of(&models));
        }
        self.sessions
            .lock()
            .unwrap()
            .insert(input.agent_id.clone(), session.clone());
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
    Value::Array(
        commands
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let name = str_of(c, "name")?;
                Some(json!({ "name": name,
                    "description": c.get("description").cloned().unwrap_or(json!("")),
                    "argumentHint": c.get("argumentHint").cloned().unwrap_or(json!("")) }))
            })
            .collect(),
    )
}

/// `AgentModelDefinition[]` from the CLI's `ModelInfo[]`.
fn models_of(models: &Value) -> Value {
    Value::Array(
        models
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let id = str_of(m, "value")?;
                let mut out = json!({ "provider": "claude", "id": id,
                    "label": str_of(m, "displayName").unwrap_or(id) });
                if let Some(d) = str_of(m, "description") {
                    out["description"] = json!(d);
                }
                if id == "default" {
                    out["isDefault"] = json!(true);
                }
                Some(out)
            })
            .collect(),
    )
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
    fn importable_sessions(&self, cwd: Option<String>, limit: usize) -> super::provider::BoxValue {
        let config_dir = self
            .spec
            .env
            .get("CLAUDE_CONFIG_DIR")
            .filter(|d| !d.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(super::claude_history::config_dir);
        Box::pin(async move {
            let found = tokio::task::spawn_blocking(move || {
                super::claude_history::importable_sessions(&config_dir, cwd.as_deref(), limit)
            })
            .await
            .unwrap_or_default();
            Ok(Value::Array(found))
        })
    }
    fn persistence_handle(&self, agent_id: &str) -> Option<Value> {
        self.handles.lock().unwrap().get(agent_id).cloned()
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
        Box::pin(async move {
            tokio::task::spawn_blocking(move || super::sidecar::claude_native_history(&persistence))
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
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
    fn supports_steer(&self) -> bool {
        true
    }
    fn steer(
        &self,
        agent_id: &str,
        prompt: String,
        images: Vec<ImageInput>,
        _message_id: Option<String>,
    ) -> BoxSteer {
        let session = self.sessions.lock().unwrap().get(agent_id).cloned();
        Box::pin(async move {
            let Some(session) =
                session.filter(|s| s.alive.load(Ordering::SeqCst) && s.busy.load(Ordering::SeqCst))
            else {
                return Ok(false);
            };
            // The CLI queues a user frame sent mid-turn and reads it at the next step.
            session.write(&user_frame(&prompt, &images)).await?;
            Ok(true)
        })
    }
    fn close(&self, agent_id: &str) -> BoxResult {
        let session = self.sessions.lock().unwrap().remove(agent_id);
        Box::pin(async move {
            if let Some(session) = session {
                session.kill().await;
            }
            Ok(())
        })
    }
    fn list_commands(&self, agent_id: Option<&str>, _cwd: &str, _config: Value) -> BoxValue {
        let cached = agent_id.and_then(|a| self.commands.lock().unwrap().get(a).cloned());
        Box::pin(async move { Ok(cached.unwrap_or(json!([]))) })
    }
    fn models(&self, cwd: &str) -> BoxValue {
        let cached = self.models.lock().unwrap().clone();
        let models = self.models.clone();
        let plan = self.plan(&TurnInput {
            cwd: cwd.to_string(),
            config: json!({}),
            ..Default::default()
        });
        Box::pin(async move {
            if let Some(cached) = cached {
                return Ok(cached);
            }
            // A short-lived process just for `initialize`, as the SDK's catalog fetch does.
            let session = spawn_session(&plan, None, None, None)
                .map_err(|e| format!("could not start claude: {e}"))?;
            let reply = initialize(&session, None).await;
            session.kill().await;
            let list = models_of(&reply?["models"]);
            super::claude_history::record_model_labels(&list);
            *models.lock().unwrap() = Some(list.clone());
            Ok(list)
        })
    }
    fn rewind(
        &self,
        session_id: &str,
        message_id: &str,
        mode: &str,
        _agent: &TurnInput,
    ) -> BoxResult {
        let session = self
            .sessions
            .lock()
            .unwrap()
            .values()
            .find(|s| s.session_id.lock().unwrap().as_deref() == Some(session_id))
            .cloned();
        let (message_id, mode) = (message_id.to_string(), mode.to_string());
        Box::pin(async move {
            if mode != "files" {
                return Err("Native Claude rewinds files only for now.".into());
            }
            let session = session.ok_or("Send a message first; the session is not open.")?;
            let reply = session
                .control(json!({ "subtype": "rewind_files", "user_message_id": message_id }))
                .await?;
            if reply.get("canRewind") == Some(&json!(false)) {
                return Err(str_of(&reply, "error")
                    .unwrap_or("Claude cannot rewind these files.")
                    .to_string());
            }
            Ok(())
        })
    }

    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        mut cancel: watch::Receiver<bool>,
    ) -> BoxFut {
        let provider = self.spec.id.clone();
        let this = ClaudeNativeProvider {
            spec: self.spec.clone(),
            sessions: self.sessions.clone(),
            handles: self.handles.clone(),
            commands: self.commands.clone(),
            models: self.models.clone(),
            capabilities: Value::Null,
            modes: Value::Null,
        };
        Box::pin(async move {
            let fail = |error: String| {
                ProviderEvent::Stream(
                    json!({ "type": "turn_failed", "provider": provider, "error": error }),
                )
            };
            let session = match this.session(&input).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = out.send(fail(e)).await;
                    return;
                }
            };
            // Mode and model changes between turns (`setMode` / `setModel`).
            let mode = input
                .mode_id
                .clone()
                .or_else(|| str_of(&input.config, "modeId").map(str::to_owned));
            if let Some(mode) = mode {
                let current = session.mode.lock().unwrap().clone();
                if current.as_deref() != Some(mode.as_str()) {
                    match session
                        .control(json!({ "subtype": "set_permission_mode", "mode": mode }))
                        .await
                    {
                        Ok(_) => *session.mode.lock().unwrap() = Some(mode),
                        Err(e) => tracing::warn!(error = %e, "claude set_permission_mode failed"),
                    }
                }
            }
            let model = input
                .model
                .clone()
                .or_else(|| str_of(&input.config, "model").map(str::to_owned));
            if let Some(model) = model {
                let current = session.model.lock().unwrap().clone();
                if current.as_deref() != Some(model.as_str()) {
                    let value = if model == "default" {
                        Value::Null
                    } else {
                        json!(model)
                    };
                    match session
                        .control(json!({ "subtype": "set_model", "model": value }))
                        .await
                    {
                        Ok(_) => *session.model.lock().unwrap() = Some(model),
                        Err(e) => tracing::warn!(error = %e, "claude set_model failed"),
                    }
                }
            }

            let (tx, mut rx) = mpsc::unbounded_channel();
            *session.route.lock().unwrap() = Some(tx);
            session.busy.store(true, Ordering::SeqCst);
            let known = session.session_id.lock().unwrap().clone();
            if let Err(e) = session
                .write(&user_frame(&input.prompt, &input.images))
                .await
            {
                *session.route.lock().unwrap() = None;
                session.busy.store(false, Ordering::SeqCst);
                let _ = out.send(fail(format!("could not reach claude: {e}"))).await;
                return;
            }
            let _ = out
                .send(ProviderEvent::Stream(
                    json!({ "type": "turn_started", "provider": provider }),
                ))
                .await;
            let mut mapper = TurnMapper {
                provider: provider.clone(),
                converter: LiveConverter::default(),
                streamed: Default::default(),
                current: None,
                stream_in: None,
                stream_out: None,
                context_window: *session.context_window.lock().unwrap(),
                subagents: HashMap::new(),
            };
            let mut announced = known;
            // The mode Frogg holds; the CLI's own changes are reported against it.
            let mut announced_mode = session.mode.lock().unwrap().clone();
            let mut interrupted = false;
            let mut prompts: HashMap<String, oneshot::Sender<()>> = HashMap::new();
            let terminal = loop {
                let frame = tokio::select! {
                    frame = rx.recv() => frame,
                    _ = cancel.changed(), if !interrupted => {
                        if *cancel.borrow() {
                            interrupted = true;
                            prompts.clear();
                            let session = session.clone();
                            tokio::spawn(async move {
                                let _ = session.control(json!({ "subtype": "interrupt" })).await;
                            });
                        }
                        continue;
                    }
                    _ = tokio::time::sleep(INTERRUPT_GRACE), if interrupted => {
                        // The CLI did not settle after the interrupt: stop it; the next
                        // turn resumes the session.
                        session.kill().await;
                        Some(Frame::Exit(String::new()))
                    }
                };
                let Some(frame) = frame else {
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
                    Frame::Cancel(id) => {
                        prompts.remove(&id);
                    }
                    Frame::CanUseTool {
                        request_id,
                        request,
                    } => {
                        let prompt = permission_request(&provider, &request);
                        let (reply_tx, reply_rx) = oneshot::channel::<Value>();
                        let (gone_tx, gone_rx) = oneshot::channel::<()>();
                        prompts.insert(request_id.clone(), gone_tx);
                        let session = session.clone();
                        let plan_prompt = prompt.clone();
                        tokio::spawn(async move {
                            let response = tokio::select! {
                                r = reply_rx => r.unwrap_or_else(|_| json!({
                                    "behavior": "deny", "message": "Canceled", "interrupt": true })),
                                // The CLI withdrew it (interrupt): it expects no answer.
                                _ = gone_rx => return,
                            };
                            let allowed = str_of(&response, "behavior") == Some("allow");
                            if allowed && str_of(&plan_prompt, "kind") == Some("plan") {
                                // Approving a plan leaves plan mode (`respondToPermission`).
                                if session
                                    .control(json!({ "subtype": "set_permission_mode", "mode": "acceptEdits" }))
                                    .await
                                    .is_ok()
                                {
                                    *session.mode.lock().unwrap() = Some("acceptEdits".into());
                                }
                            }
                            let result = permission_result(
                                &plan_prompt,
                                &response,
                                str_of(&request, "tool_use_id"),
                            );
                            session.respond(&request_id, Ok(result)).await;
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
                        let mode = session.mode.lock().unwrap().clone();
                        if let Some(mode) = mode.filter(|m| announced_mode.as_ref() != Some(m)) {
                            announced_mode = Some(mode.clone());
                            let _ = out
                                .send(ProviderEvent::Stream(json!({ "type": "mode_changed",
                                    "provider": provider, "currentModeId": mode })))
                                .await;
                        }
                        if str_of(&frame, "type") == Some("result") {
                            let ok = str_of(&frame, "subtype") == Some("success")
                                && frame.get("is_error") != Some(&json!(true));
                            break if interrupted {
                                json!({ "type": "turn_canceled", "provider": provider, "reason": "interrupted" })
                            } else if ok {
                                let mut e =
                                    json!({ "type": "turn_completed", "provider": provider });
                                if let Some(u) = usage(&frame, &session, mapper.stream_used()) {
                                    e["usage"] = u;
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
                            if out.send(ProviderEvent::Stream(event)).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            };
            *session.route.lock().unwrap() = None;
            session.busy.store(false, Ordering::SeqCst);
            if str_of(&terminal, "type") != Some("turn_completed") {
                for event in mapper.flush() {
                    let _ = out.send(ProviderEvent::Stream(event)).await;
                }
            }
            let _ = out.send(ProviderEvent::Stream(terminal)).await;
        })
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
    async fn a_task_call_shows_as_a_sub_agent_card() {
        let Some(p) = fake("") else { return };
        let events = run(&p, input("a1", "run task"), None, Value::Null).await;
        let cards: Vec<_> = events
            .iter()
            .filter(|e| e.pointer("/item/callId") == Some(&json!("tu-a")))
            .collect();
        assert_eq!(cards.len(), 2, "{cards:?}");
        for card in &cards {
            assert_eq!(card["item"]["detail"]["type"], "sub_agent");
            assert_eq!(card["item"]["detail"]["subAgentType"], "general-purpose");
            assert_eq!(card["item"]["detail"]["description"], "Compute 6*7");
        }
        assert_eq!(cards[1]["item"]["status"], "completed");
        // The sub-agent's own frames stay out of the parent timeline.
        assert_eq!(texts(&events), "42");
        assert!(!events
            .iter()
            .any(|e| e.pointer("/item/type") == Some(&json!("user_message"))));
        p.close("a1").await.unwrap();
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
        let models = p.models("/tmp").await.unwrap();
        assert_eq!(models[0]["id"], "default");
        assert_eq!(models[1]["label"], "Opus");
    }
}
