//! Providers hosted by the Node provider sidecar (unless `FROGG_RS_NATIVE_CLAUDE` picks
//! `claude_native.rs`, see [`claude_provider`])
//! (`packages/server/src/server/agent/provider-sidecar.ts`): Claude, which wraps
//! the Agent SDK and so stays JavaScript (rust-rebuild.md). One sidecar process
//! per provider serves every agent's session over JSON-RPC on stdio; it starts
//! on first use and restarts after it exits.
//!
//! The sidecar is found through `FROGG_RS_PROVIDER_SIDECAR` (the built
//! `provider-sidecar.js`) and `FROGG_RS_NODE`, or, when the front supervises the
//! worker, next to the worker (`dist/server/server/agent/provider-sidecar.js`)
//! with the same Node runtime.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, oneshot, watch};

use super::provider::{
    Background, BoxFut, BoxHistory, BoxResult, BoxSteer, BoxValue, ImageInput, Provider,
    ProviderEvent, TurnInput,
};
use super::rpc::{Incoming, Launch, RpcProcess};

const RPC_TIMEOUT: Duration = Duration::from_secs(60);
/// How long an interrupted turn may take to end, counted from the interrupt.
const INTERRUPT_GRACE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 15 });

#[derive(Debug, Clone)]
pub struct SidecarLaunch {
    pub node: PathBuf,
    pub script: PathBuf,
}

const NO_SIDECAR: &str = "Claude cannot start: the daemon's Node provider sidecar was not found next to it. Reinstall or update the daemon, or set FROGG_RS_PROVIDER_SIDECAR to provider-sidecar.js";

static LAUNCH: OnceLock<SidecarLaunch> = OnceLock::new();

/// Called by `main` when it supervises the worker, before the agent hub loads.
pub fn set_supervised(node: PathBuf, worker: &std::path::Path) {
    let script = worker
        .parent()
        .map(|dir| dir.join("agent").join("provider-sidecar.js"));
    if let Some(script) = script.filter(|s| s.exists()) {
        let _ = LAUNCH.set(SidecarLaunch { node, script });
    }
}

pub fn launch() -> Option<SidecarLaunch> {
    if let Ok(script) = std::env::var("FROGG_RS_PROVIDER_SIDECAR") {
        let node = std::env::var("FROGG_RS_NODE").unwrap_or_else(|_| "node".into());
        return Some(SidecarLaunch {
            node: node.into(),
            script: script.into(),
        });
    }
    LAUNCH.get().cloned()
}

type Routes = Arc<Router>;
type RouteMap = HashMap<String, (u64, mpsc::UnboundedSender<Value>)>;

/// Where each agent's session events go: to its running turn, or, when the session works
/// without one (background sub-agents), to a turn opened for the manager.
#[derive(Default)]
struct Router {
    map: Mutex<RouteMap>,
    next: AtomicU64,
    background: Mutex<Option<mpsc::UnboundedSender<Background>>>,
    /// Agents that had background work in this sidecar, to be told when it dies.
    with_background: Mutex<std::collections::HashSet<String>>,
}

impl Router {
    /// The sidecar died, and everything that ran in it.
    fn lost(&self) {
        let sink = self.background.lock().unwrap().clone();
        // A turn that is just ending may still hold events it has yet to pass on. This one goes
        // behind them: overtaking a count would leave the agent working for ever.
        let map = self.map.lock().unwrap();
        for agent_id in std::mem::take(&mut *self.with_background.lock().unwrap()) {
            let event = json!({ "type": "background_tasks", "closed": true });
            if let Some((_, route)) = map.get(&agent_id) {
                let _ = route.send(event);
            } else if let Some(sink) = &sink {
                let _ = sink.send(Background::Event { agent_id, event });
            }
        }
    }

    /// Routes the agent's events to a new turn, replacing any current one.
    fn open(&self, map: &mut RouteMap, agent: &str) -> (u64, mpsc::UnboundedReceiver<Value>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let token = self.next.fetch_add(1, Ordering::Relaxed);
        map.insert(agent.to_string(), (token, tx));
        (token, rx)
    }

    fn dispatch(
        self: &Arc<Self>,
        map: &mut RouteMap,
        process: &Arc<RpcProcess>,
        provider: &str,
        agent: &str,
        event: Value,
    ) {
        let kind = event.get("type").and_then(Value::as_str);
        if matches!(kind, Some("provider_subagent" | "background_tasks")) {
            let mut with = self.with_background.lock().unwrap();
            if !with.contains(agent) {
                with.insert(agent.to_string());
            }
        }
        if let Some((_, route)) = map.get(agent) {
            let _ = route.send(event);
            return;
        }
        let Some(sink) = self.background.lock().unwrap().clone() else {
            return;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("turn_started") => {
                let (token, rx) = self.open(map, agent);
                let (out, events) = mpsc::channel(64);
                let (cancel, cancel_rx) = watch::channel(false);
                let turn = Turn {
                    process: process.clone(),
                    routes: self.clone(),
                    provider: provider.to_string(),
                    agent: agent.to_string(),
                    id: event
                        .get("turnId")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    background: true,
                    token,
                    rx,
                    stopped: Arc::default(),
                };
                if let Some((_, route)) = map.get(agent) {
                    let _ = route.send(event);
                }
                let _ = sink.send(Background::Turn {
                    agent_id: agent.to_string(),
                    events,
                    cancel,
                });
                tokio::spawn(turn.run(out, cancel_rx, None));
            }
            // The timeline: turns another process added to the conversation, a terminal say.
            // A failure: Claude died between turns, with what it ran in the background.
            Some("provider_subagent" | "background_tasks" | "timeline" | "turn_failed") => {
                let _ = sink.send(Background::Event {
                    agent_id: agent.to_string(),
                    event,
                });
            }
            _ => {}
        }
    }
}
type Slot = Arc<tokio::sync::Mutex<Option<Arc<RpcProcess>>>>;

pub struct SidecarProvider {
    id: String,
    /// None: no sidecar was found, so only what is read from disk works.
    launch: Option<SidecarLaunch>,
    process: Slot,
    routes: Routes,
    /// Persistence handles reported by the sidecar, by agent id.
    handles: Arc<Mutex<HashMap<String, Value>>>,
    /// Rewound session id -> the one that replaces it, empty for none (`session_after_rewind`).
    rewound: Arc<Mutex<HashMap<String, String>>>,
    /// Agents with a session open in the sidecar; the sidecar stops when the last closes.
    open: Arc<Mutex<std::collections::HashSet<String>>>,
    /// Settings changed while an agent's session was still opening, applied as it opens.
    early: Arc<Mutex<HashMap<String, Map<String, Value>>>>,
    /// Each agent's last listed slash commands, answered while its session is unloaded.
    commands: Commands,
    capabilities: Value,
    modes: Value,
    /// Claude itself or a config.json provider with `extends: "claude"`: its
    /// transcripts are Claude Code's, read natively.
    claude_based: bool,
    /// The config dir the provider's own env names (`spec_config_dir`).
    config_dir: Option<PathBuf>,
    /// What the sidecar starts Claude with (`claude_command`).
    command: Vec<String>,
}

impl SidecarProvider {
    /// A configured Claude (built-in or `extends: "claude"`): the sidecar builds
    /// it from config.json through the TS provider registry.
    pub fn from_spec(launch: Option<SidecarLaunch>, spec: &super::provider::ProviderSpec) -> Self {
        let mut provider = Self::claude(launch);
        provider.id = spec.id.clone();
        provider.config_dir = spec_config_dir(spec);
        provider.command = claude_command(spec, "claude");
        provider
    }

    pub fn claude(launch: Option<SidecarLaunch>) -> Self {
        Self {
            claude_based: true,
            config_dir: None,
            command: vec!["claude".into()],
            id: "claude".into(),
            launch,
            process: Arc::default(),
            routes: Arc::default(),
            handles: Arc::default(),
            rewound: Arc::default(),
            open: Arc::default(),
            early: Arc::default(),
            commands: Arc::default(),
            capabilities: claude_capabilities(),
            modes: claude_modes(),
        }
    }
}

/// The launch argv a config.json provider sets, else `default`.
pub(super) fn claude_command(spec: &super::provider::ProviderSpec, default: &str) -> Vec<String> {
    let configured = spec.command.clone().filter(|argv| !argv.is_empty());
    configured.unwrap_or_else(|| vec![default.into()])
}

/// The `CLAUDE_CONFIG_DIR` a config.json provider sets for itself.
pub(super) fn spec_config_dir(spec: &super::provider::ProviderSpec) -> Option<PathBuf> {
    let dir = spec
        .env
        .get("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())?;
    Some(PathBuf::from(dir))
}

/// `listImportableSessions` from the transcripts on disk, shared with the native provider.
pub(super) fn claude_importable_sessions(
    config_dir: Option<PathBuf>,
    cwd: Option<String>,
    limit: usize,
) -> BoxValue {
    let config_dir = config_dir.unwrap_or_else(super::claude_history::config_dir);
    Box::pin(async move {
        let found = tokio::task::spawn_blocking(move || {
            super::claude_history::importable_sessions(&config_dir, cwd.as_deref(), limit)
        })
        .await
        .map_err(|e| e.to_string())?;
        Ok(Value::Array(found))
    })
}

/// `Provider::earlier_sessions` for Claude: every account keeps its own sessions.
pub(super) fn claude_earlier_sessions(
    config_dir: Option<PathBuf>,
    cwd: String,
    limit: usize,
) -> BoxValue {
    Box::pin(async move {
        let list = move || {
            let dirs = claude_config_dirs(config_dir);
            let of =
                |dir: &PathBuf| super::claude_history::importable_sessions(dir, Some(&cwd), limit);
            Value::Array(dirs.iter().flat_map(of).collect())
        };
        tokio::task::spawn_blocking(list)
            .await
            .map_err(|e| e.to_string())
    })
}

/// Claude's `AgentCapabilityFlags`, shared with the native provider.
pub(super) fn claude_capabilities() -> Value {
    json!({
        "supportsStreaming": true,
        "supportsSessionPersistence": true,
        "supportsSessionListing": true,
        "supportsDynamicModes": true,
        "supportsMcpServers": true,
        "supportsChatProfile": true,
        "supportsReasoningStream": true,
        "supportsToolInvocations": true,
        "supportsRewindConversation": true,
        "supportsRewindFiles": true,
        "supportsRewindBoth": true,
    })
}

/// Claude's permission modes, shared with the native provider.
pub(super) fn claude_modes() -> Value {
    json!([
        { "id": "plan", "label": "Plan Mode", "description": "Analyze the codebase without executing tools or edits", "icon": "ShieldEllipsis", "colorTier": "planning" },
        { "id": "default", "label": "Always Ask", "description": "Prompts for permission the first time a tool is used", "icon": "Shield", "colorTier": "safe" },
        { "id": "acceptEdits", "label": "Accept File Edits", "description": "Automatically approves edit-focused tools without prompting", "icon": "ShieldPlus", "colorTier": "moderate" },
        { "id": "auto", "label": "Auto mode", "description": "Uses a model classifier to review permission prompts automatically", "icon": "ShieldCheck", "colorTier": "moderate" },
        { "id": "bypassPermissions", "label": "Bypass", "description": "Skip all permission prompts (use with caution)", "icon": "ShieldOff", "colorTier": "dangerous" },
    ])
}

/// The Claude provider for a spec: native over stream-json (`claude_native.rs`), or the Node
/// sidecar when `FROGG_RS_NATIVE_CLAUDE=0` picks it. With no sidecar to be found Claude is then
/// listed as unavailable, saying so: it never switches to the native one by itself.
pub fn claude_provider(spec: &super::provider::ProviderSpec) -> Arc<dyn Provider> {
    if super::claude_native::enabled() {
        return Arc::new(super::claude_native::ClaudeNativeProvider::from_spec(spec));
    }
    let launch = launch();
    if launch.is_none() {
        tracing::error!(provider = %spec.id, "{NO_SIDECAR}");
    }
    Arc::new(SidecarProvider::from_spec(launch, spec))
}

/// Overlays changed settings on a config: null removes one, features merge by id.
fn merge_config(config: &mut Map<String, Value>, changes: &Map<String, Value>) {
    for (key, value) in changes {
        match (config.get_mut(key), value) {
            (Some(Value::Object(current)), Value::Object(new)) => current.extend(new.clone()),
            (_, Value::Null) => {
                config.remove(key);
            }
            _ => {
                config.insert(key.clone(), value.clone());
            }
        }
    }
}

/// The `AgentSessionConfig` an agent's session opens with.
fn session_config(provider: &str, input: &TurnInput) -> Map<String, Value> {
    let mut config = input.config.as_object().cloned().unwrap_or_default();
    config.insert("provider".into(), json!(provider));
    config.insert("cwd".into(), json!(input.cwd));
    config.remove("providerAccountId");
    if input.is_internal() {
        // Nothing is allowed unasked, and one-shot runs refuse whatever is asked.
        config.insert("modeId".into(), json!("default"));
    }
    match &input.mcp_servers {
        Some(servers) => config.insert("mcpServers".into(), servers.clone()),
        None => config.remove("mcpServers"),
    };
    if let Some(window) = input.auto_compact_window {
        set_compact_window(&mut config, window);
    }
    // The sidecar puts `systemPrompt` before this itself.
    let added = config
        .get("daemonAppendSystemPrompt")
        .and_then(Value::as_str);
    let added = super::join_system_prompt_parts(&[added.unwrap_or(""), super::PATH_LINK_PROMPT]);
    config.insert("daemonAppendSystemPrompt".into(), json!(added));
    config
}

/// `providerOptions.settings.autoCompactWindow`, unless the agent has its own.
fn set_compact_window(config: &mut Map<String, Value>, window: u64) {
    let options = config.entry("providerOptions").or_insert(Value::Null);
    if options.is_null() {
        *options = json!({});
    }
    let Some(options) = options.as_object_mut() else {
        return;
    };
    let settings = options.entry("settings").or_insert_with(|| json!({}));
    if let Some(settings) = settings.as_object_mut() {
        settings.entry("autoCompactWindow").or_insert(json!(window));
    }
}

/// Slash commands by [`commands_key`], and when they were listed.
pub(super) type Commands = Arc<tokio::sync::Mutex<HashMap<String, (Instant, Value)>>>;

/// How long a list stands in for a chat with no session: skills and commands come and go.
const COMMANDS_TTL: Duration = Duration::from_secs(600);

/// A launch in `cwd` on `config`, for listing the commands it would have.
pub(super) fn commands_input(cwd: &str, config: &Value) -> TurnInput {
    let mut config = config.clone();
    if let Some(config) = config.as_object_mut() {
        config.remove("persistence");
    }
    let account = config.get("providerAccountId");
    TurnInput {
        cwd: cwd.into(),
        model: config
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned),
        provider_account_id: account.map(|a| a.as_str().map(str::to_owned)),
        mcp_servers: config.get("mcpServers").cloned(),
        config,
        ..Default::default()
    }
}

/// Commands depend on the folder, the account and whether it is a chat.
pub(super) fn commands_key(input: &TurnInput) -> String {
    let chat = super::chat::enforced(&input.config);
    json!([input.cwd, input.provider_account_id, chat]).to_string()
}

pub(super) fn known_commands(
    cache: &HashMap<String, (Instant, Value)>,
    key: &str,
) -> Option<Value> {
    let (at, commands) = cache.get(key)?;
    (at.elapsed() < COMMANDS_TTL).then(|| commands.clone())
}

/// What a `models.list` reply tells about Claude's models.
fn record_catalog(reply: &Value) {
    super::claude_history::record_model_labels(&reply["models"]);
    if let Some(fast) = reply.get("fastModels").and_then(Value::as_array) {
        let ids = fast.iter().filter_map(Value::as_str).map(str::to_owned);
        super::claude_history::record_fast_models(ids);
    }
}

#[cfg(test)]
pub(super) fn launch_request(input: &TurnInput, skills: Option<Value>) -> Value {
    open_params_with(input, session_config("claude", input), skills)
}

/// `session.open`'s params, which `session.rewind` takes too.
fn open_params(input: &TurnInput, config: Map<String, Value>) -> Value {
    open_params_with(input, config, crate::skills::launch_policy())
}

fn open_params_with(input: &TurnInput, config: Map<String, Value>, skills: Option<Value>) -> Value {
    let account = input.provider_account_id.clone().map(|a| json!(a));
    // Chats load no skills.
    let skills = skills.filter(|_| !super::chat::enforced(&input.config));
    let provider = config.get("provider").and_then(Value::as_str).unwrap_or("");
    let caps = crate::resources::sidecar_session_env(provider, input.cwd.as_ref(), &input.env);
    let env: Map<String, Value> = input
        .env
        .iter()
        .chain(&caps)
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect();
    json!({ "agentId": input.agent_id, "config": config, "handle": input.persistence,
            "accountId": account, "skills": skills, "env": env,
            "internal": input.is_internal() })
}

/// Stops the sidecar (and so every `claude` it held) when no agent has a session open. The
/// next request that needs it starts a new one.
async fn stop_if_unused(
    slot: &Slot,
    open: &Mutex<std::collections::HashSet<String>>,
    process: &Arc<RpcProcess>,
) {
    let mut slot = slot.lock().await;
    let unused = open.lock().unwrap().is_empty();
    if unused && slot.as_ref().is_some_and(|p| Arc::ptr_eq(p, process)) {
        *slot = None;
    }
}

/// The running sidecar, started (or restarted after an exit) on demand.
async fn ensure_process(
    slot: &Slot,
    launch: &Option<SidecarLaunch>,
    provider: &str,
    routes: &Routes,
) -> Result<Arc<RpcProcess>, String> {
    let launch = launch.as_ref().ok_or(NO_SIDECAR)?;
    let shared = slot.clone();
    let mut slot = slot.lock().await;
    if let Some(process) = slot.as_ref() {
        return Ok(process.clone());
    }
    let spec = Launch {
        command: launch.node.to_string_lossy().into_owned(),
        args: vec![
            launch.script.to_string_lossy().into_owned(),
            provider.to_string(),
        ],
        cwd: std::env::temp_dir(),
        env: Vec::new(),
        tagged: true,
        own: true,
    };
    let (process, mut incoming) = RpcProcess::spawn_agent(&spec)
        .map_err(|e| format!("could not start the {provider} sidecar: {e}"))?;
    let routes = routes.clone();
    let provider = provider.to_string();
    let this = Arc::as_ptr(&process) as usize;
    let weak = Arc::downgrade(&process);
    tokio::spawn(async move {
        while let Some(message) = incoming.recv().await {
            match message {
                Incoming::Notification { method, params } if method == "session.event" => {
                    let agent = params.get("agentId").and_then(Value::as_str).unwrap_or("");
                    let Some(process) = weak.upgrade() else {
                        continue;
                    };
                    let event = params.get("event").cloned().unwrap_or(Value::Null);
                    let mut map = routes.map.lock().unwrap();
                    routes.dispatch(&mut map, &process, &provider, agent, event);
                }
                Incoming::Exit { status, stderr } => {
                    tracing::warn!(%provider, %status, %stderr, "provider sidecar exited");
                    let failure = json!({ "type": "turn_failed", "provider": provider,
                        "error": format!("The {provider} sidecar exited ({status})"),
                        "diagnostic": stderr });
                    for (_, route) in routes.map.lock().unwrap().values() {
                        let _ = route.send(failure.clone());
                    }
                    routes.lost();
                    // The next turn starts a new sidecar (unless one already replaced this).
                    let mut slot = shared.lock().await;
                    if slot
                        .as_ref()
                        .is_some_and(|p| Arc::as_ptr(p) as usize == this)
                    {
                        *slot = None;
                    }
                }
                _ => {}
            }
        }
    });
    *slot = Some(process.clone());
    Ok(process)
}

/// A Claude session's history from its transcript on disk (`resumeSession` +
/// `streamHistory`), or None when no config dir holds it. Config dirs, in order: the daemon's
/// `$CLAUDE_CONFIG_DIR` (else `~/.claude`), as the sidecar's own env resolves it, then each
/// stored Claude account's config dir, so a session moved to another account is still found.
pub(super) fn claude_native_history(
    config_dir: Option<PathBuf>,
    persistence: &Value,
) -> Option<Vec<Value>> {
    let session = ["nativeHandle", "sessionId"].iter().find_map(|k| {
        persistence
            .get(*k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    })?;
    let cwd = persistence
        .pointer("/metadata/cwd")
        .and_then(Value::as_str)?;
    let dirs = claude_config_dirs(config_dir);
    let path = super::claude_history::find_transcript(&dirs, cwd, session)?;
    super::claude_history::load_path(&path)
}

/// Where Claude keeps its files: the provider's own folder (`spec_config_dir`), the default
/// one, then every account's.
fn claude_config_dirs(config_dir: Option<PathBuf>) -> Vec<PathBuf> {
    let default = super::claude_history::config_dir();
    let mut dirs: Vec<PathBuf> = config_dir.into_iter().collect();
    if !dirs.contains(&default) {
        dirs.push(default);
    }
    let config = crate::daemon_config::resolve_home()
        .and_then(|home| std::fs::read_to_string(home.join("config.json")).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    for account in config
        .as_ref()
        .and_then(|c| c.pointer("/providerAccounts/claude/accounts"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(dir) = account
            .get("configDir")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty())
        {
            let dir = PathBuf::from(dir);
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

impl Provider for SidecarProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn unavailable_reason(&self) -> Option<String> {
        self.launch.is_none().then(|| NO_SIDECAR.to_string())
    }
    fn launch_command(&self) -> Option<String> {
        self.command.first().cloned()
    }
    fn available(&self) -> bool {
        self.unavailable_reason().is_none() && super::provider::on_path(&self.command[0])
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
    fn persistence_handle(&self, agent_id: &str) -> Option<Value> {
        self.handles.lock().unwrap().get(agent_id).cloned()
    }
    fn importable_sessions(&self, cwd: Option<String>, limit: usize) -> BoxValue {
        if !self.claude_based {
            return Box::pin(async { Ok(json!([])) });
        }
        claude_importable_sessions(self.config_dir.clone(), cwd, limit)
    }
    fn earlier_sessions(&self, cwd: String, limit: usize) -> BoxValue {
        if !self.claude_based {
            return Box::pin(async { Ok(json!([])) });
        }
        claude_earlier_sessions(self.config_dir.clone(), cwd, limit)
    }
    fn async_history(&self) -> bool {
        true
    }

    fn stored_history(&self, persistence: Value) -> BoxHistory {
        if !self.claude_based {
            return Box::pin(async { Ok(Vec::new()) });
        }
        let dir = self.config_dir.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || claude_native_history(dir, &persistence))
                .await
                .map(Option::unwrap_or_default)
                .map_err(|e| e.to_string())
        })
    }

    fn load_history(&self, persistence: Value) -> BoxHistory {
        let (slot, launch, id, routes) = (
            self.process_handle(),
            self.launch.clone(),
            self.id.clone(),
            self.routes.clone(),
        );
        let (claude_based, dir) = (self.claude_based, self.config_dir.clone());
        let labels_ready = super::claude_history::has_model_labels();
        Box::pin(async move {
            // Claude's transcripts are read natively; Node replays only what isn't on disk.
            if claude_based {
                // Sub-agent subtitles name models by the CLI catalog's labels.
                if !labels_ready {
                    if let Ok(process) = ensure_process(&slot, &launch, &id, &routes).await {
                        if let Ok(reply) = process
                            .request("models.list", json!({}), Some(RPC_TIMEOUT))
                            .await
                        {
                            record_catalog(&reply);
                        }
                    }
                }
                let handle = persistence.clone();
                let native =
                    tokio::task::spawn_blocking(move || claude_native_history(dir, &handle))
                        .await
                        .ok()
                        .flatten();
                if let Some(items) = native {
                    return Ok(items);
                }
            }
            let process = ensure_process(&slot, &launch, &id, &routes).await?;
            let reply = process
                .request(
                    "history.load",
                    json!({ "handle": persistence }),
                    Some(RPC_TIMEOUT),
                )
                .await?;
            Ok(reply
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default())
        })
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
        let (slot, agent) = (self.process_handle(), agent_id.to_string());
        Box::pin(async move {
            let process = slot.lock().await.clone();
            let Some(process) = process else {
                return Ok(false);
            };
            let reply = process
                .request(
                    "session.steer",
                    json!({ "agentId": agent, "prompt": prompt, "messageId": message_id,
                            "clearPermissions": clear_permissions,
                            "images": images.iter().map(|i| json!({
                                "data": i.data, "mimeType": i.mime_type })).collect::<Vec<_>>() }),
                    Some(RPC_TIMEOUT),
                )
                .await?;
            Ok(reply.get("status").and_then(Value::as_str) == Some("accepted"))
        })
    }
    fn features(&self, _agent_id: &str, config: &Value) -> Option<Value> {
        self.claude_based
            .then(|| super::claude_history::features(config))
    }
    fn check_feature(&self, config: &Value, id: &str, value: &Value) -> Result<(), String> {
        if !self.claude_based {
            return Ok(());
        }
        super::claude_history::check_feature(config, id, value)
    }
    fn draft_features(&self, cwd: &str, config: &Value) -> Option<BoxValue> {
        self.claude_based
            .then(|| super::claude_history::draft_features(self.models(cwd), config))
    }
    fn configure(&self, agent_id: &str, changes: Value) -> BoxValue {
        let (slot, agent) = (self.process_handle(), agent_id.to_string());
        {
            let open = self.open.lock().unwrap();
            if !open.contains(&agent) {
                if let Some(changes) = changes.as_object() {
                    let mut early = self.early.lock().unwrap();
                    merge_config(early.entry(agent).or_default(), changes);
                }
                return Box::pin(async { Ok(Value::Null) });
            }
        }
        Box::pin(async move {
            // A sidecar that exited gets the stored settings when the session reopens.
            let Some(process) = slot.lock().await.clone() else {
                return Ok(Value::Null);
            };
            let reply = process
                .request(
                    "session.configure",
                    json!({ "agentId": agent, "changes": changes }),
                    Some(RPC_TIMEOUT),
                )
                .await?;
            Ok(reply.get("notice").cloned().unwrap_or(Value::Null))
        })
    }
    fn close(&self, agent_id: &str) -> BoxResult {
        let (slot, agent) = (self.process_handle(), agent_id.to_string());
        self.early.lock().unwrap().remove(agent_id);
        self.handles.lock().unwrap().remove(agent_id);
        self.routes.map.lock().unwrap().remove(agent_id);
        let open = self.open.clone();
        Box::pin(async move {
            // Nothing to close when the sidecar is not running.
            let process = slot.lock().await.clone();
            if let Some(process) = process {
                let closed = process
                    .request(
                        "session.close",
                        json!({ "agentId": agent }),
                        Some(RPC_TIMEOUT),
                    )
                    .await;
                open.lock().unwrap().remove(&agent);
                stop_if_unused(&slot, &open, &process).await;
                closed?;
            }
            Ok(())
        })
    }
    fn list_commands(&self, agent_id: Option<&str>, cwd: &str, config: Value) -> BoxValue {
        let (slot, launch, id, routes, open) = (
            self.process_handle(),
            self.launch.clone(),
            self.id.clone(),
            self.routes.clone(),
            self.open.clone(),
        );
        let live = agent_id.filter(|a| self.open.lock().unwrap().contains(*a));
        let live = live.map(str::to_owned);
        let cache = self.commands.clone();
        let input = commands_input(cwd, &config);
        Box::pin(async move {
            let key = commands_key(&input);
            let mut cache = cache.lock().await;
            // A session has its own; for the rest the sidecar opens one just to ask.
            if live.is_none() {
                if let Some(known) = known_commands(&cache, &key) {
                    return Ok(known);
                }
            }
            let mut params = open_params(&input, session_config(&id, &input));
            params["agentId"] = json!(live);
            let process = ensure_process(&slot, &launch, &id, &routes).await?;
            let reply = process
                .request("commands.list", params, Some(RPC_TIMEOUT))
                .await;
            stop_if_unused(&slot, &open, &process).await;
            let commands = reply?.get("commands").cloned().unwrap_or(json!([]));
            cache.insert(key, (Instant::now(), commands.clone()));
            Ok(commands)
        })
    }
    fn models(&self, cwd: &str) -> BoxValue {
        let (slot, launch, id, routes) = (
            self.process_handle(),
            self.launch.clone(),
            self.id.clone(),
            self.routes.clone(),
        );
        let cwd = cwd.to_string();
        let claude_based = self.claude_based;
        Box::pin(async move {
            let process = ensure_process(&slot, &launch, &id, &routes).await?;
            let reply = process
                .request("models.list", json!({ "cwd": cwd }), Some(RPC_TIMEOUT))
                .await?;
            let models = reply.get("models").cloned().unwrap_or(json!([]));
            if claude_based {
                record_catalog(&reply);
            }
            Ok(models)
        })
    }
    fn rewind(
        &self,
        session_id: &str,
        message_id: &str,
        mode: &str,
        agent: &TurnInput,
    ) -> BoxResult {
        let (slot, launch, id, routes, open) = (
            self.process_handle(),
            self.launch.clone(),
            self.id.clone(),
            self.routes.clone(),
            self.open.clone(),
        );
        // The sidecar opens the session for the rewind when the agent has none (after a
        // restart or an idle unload), and closes it again.
        let mut params = open_params(agent, session_config(&id, agent));
        params["messageId"] = json!(message_id);
        params["mode"] = json!(mode);
        let (handles, rewound) = (self.handles.clone(), self.rewound.clone());
        let (agent, session_id) = (agent.agent_id.clone(), session_id.to_string());
        Box::pin(async move {
            let process = ensure_process(&slot, &launch, &id, &routes).await?;
            let result = process
                .request("session.rewind", params, Some(RPC_TIMEOUT))
                .await;
            stop_if_unused(&slot, &open, &process).await;
            // Rewinding the conversation moves it to a fork, or to nothing at its first message.
            let reply = result?;
            let handle = reply.get("persistence").filter(|p| p.is_object());
            let next = handle
                .and_then(|h| h.get("sessionId"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if next != session_id {
                rewound.lock().unwrap().insert(session_id, next.into());
            }
            let mut handles = handles.lock().unwrap();
            match handle {
                Some(handle) => handles.insert(agent, handle.clone()),
                None => handles.remove(&agent),
            };
            Ok(())
        })
    }
    fn session_after_rewind(&self, session_id: &str) -> Option<String> {
        self.rewound.lock().unwrap().remove(session_id)
    }

    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFut {
        let (slot, launch, id, routes, handles) = (
            self.process_handle(),
            self.launch.clone(),
            self.id.clone(),
            self.routes.clone(),
            self.handles.clone(),
        );
        let (open, early) = (self.open.clone(), self.early.clone());
        Box::pin(async move {
            let fail =
                |error: String| json!({ "type": "turn_failed", "provider": id, "error": error });
            let process = match ensure_process(&slot, &launch, &id, &routes).await {
                Ok(p) => p,
                Err(e) => {
                    let _ = out.send(ProviderEvent::Stream(fail(e))).await;
                    return;
                }
            };
            let agent = input.agent_id.clone();
            let (token, rx) = {
                let mut map = routes.map.lock().unwrap();
                routes.open(&mut map, &agent)
            };
            let mut config = session_config(&id, &input);
            {
                let mut open = open.lock().unwrap();
                open.insert(agent.clone());
                if let Some(changes) = early.lock().unwrap().remove(&agent) {
                    merge_config(&mut config, &changes);
                }
            }
            let opened = process
                .request(
                    "session.open",
                    open_params(&input, config),
                    Some(RPC_TIMEOUT),
                )
                .await;
            let stopped = Arc::new(OnceLock::new());
            let started = match opened {
                Ok(opened) => {
                    if let Some(handle) = opened.get("persistence").filter(|p| p.is_object()) {
                        handles
                            .lock()
                            .unwrap()
                            .insert(agent.clone(), handle.clone());
                    }
                    let images = input.images.iter();
                    let images = images.map(|i| json!({ "data": i.data, "mimeType": i.mime_type }));
                    let params = json!({ "agentId": agent, "prompt": input.prompt,
                        "images": images.collect::<Vec<_>>() });
                    // It answers once the conversation is free: another daemon's turn in it may
                    // take any time, so only a stop ends the wait.
                    let turn = process.request("session.turn", params, None);
                    tokio::pin!(turn);
                    tokio::select! {
                        started = &mut turn => started,
                        by = interrupt(&process, &agent, cancel.clone(), &stopped) => {
                            tokio::time::timeout_at(by, turn).await.unwrap_or(Ok(Value::Null))
                        }
                    }
                }
                Err(e) => Err(e),
            };
            let own_turn = match started {
                Ok(started) => started
                    .get("turnId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                Err(error) => {
                    routes.map.lock().unwrap().remove(&agent);
                    let _ = out.send(ProviderEvent::Stream(fail(error))).await;
                    return;
                }
            };
            let turn = Turn {
                process,
                routes,
                provider: id,
                agent,
                id: own_turn,
                background: false,
                token,
                rx,
                stopped,
            };
            turn.run(out, cancel, Some(handles)).await;
        })
    }
    fn watch_background(&self, sink: mpsc::UnboundedSender<Background>) {
        *self.routes.background.lock().unwrap() = Some(sink);
    }
}

/// A turn being relayed from the sidecar to the manager.
struct Turn {
    process: Arc<RpcProcess>,
    routes: Routes,
    provider: String,
    agent: String,
    /// The session's id for the turn.
    id: Option<String>,
    /// The session opened it by itself.
    background: bool,
    token: u64,
    rx: mpsc::UnboundedReceiver<Value>,
    /// When it is given up, set as it is interrupted.
    stopped: Arc<OnceLock<tokio::time::Instant>>,
}

/// Waits for a cancel, then tells the session, once per `stopped`. Returns when the turn has to
/// be over.
async fn interrupt(
    process: &Arc<RpcProcess>,
    agent: &str,
    mut cancel: watch::Receiver<bool>,
    stopped: &OnceLock<tokio::time::Instant>,
) -> tokio::time::Instant {
    if cancel.wait_for(|c| *c).await.is_err() {
        // The manager dropped its end: no interrupt can come.
        std::future::pending::<()>().await;
    }
    if let Some(deadline) = stopped.get() {
        return *deadline;
    }
    let deadline = *stopped.get_or_init(|| tokio::time::Instant::now() + INTERRUPT_GRACE);
    let (process, params) = (process.clone(), json!({ "agentId": agent }));
    // A task of its own: the turn may end, and this wait with it, before the session answers.
    let told = tokio::spawn(async move {
        let timeout = Some(RPC_TIMEOUT);
        let _ = process.request("session.interrupt", params, timeout).await;
    });
    let _ = tokio::time::timeout_at(deadline, told).await;
    deadline
}

impl Turn {
    async fn run(
        self,
        out: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
        handles: Option<Arc<Mutex<HashMap<String, Value>>>>,
    ) {
        let Turn {
            process,
            routes,
            provider: id,
            agent,
            id: own_turn,
            background,
            token,
            mut rx,
            stopped,
        } = self;
        let stop = interrupt(&process, &agent, cancel, &stopped);
        tokio::pin!(stop);
        let mut told = false;
        loop {
            let event = tokio::select! {
                biased;
                _ = &mut stop, if !told => {
                    told = true;
                    continue;
                }
                // Before the events, which may go on.
                _ = async { tokio::time::sleep_until(*stopped.get().unwrap()).await }, if told => {
                    // The session did not settle after an interrupt.
                    Some(json!({ "type": "turn_canceled", "provider": id, "reason": "interrupted" }))
                }
                event = rx.recv() => event,
            };
            let Some(mut event) = event else { break };
            let kind = event
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if kind == "permission_requested" {
                let request = event.get("request").cloned().unwrap_or(Value::Null);
                let request_id = request.get("id").cloned().unwrap_or(Value::Null);
                let (reply_tx, reply_rx) = oneshot::channel::<Value>();
                let (process, agent) = (process.clone(), agent.clone());
                tokio::spawn(async move {
                    // A dropped reply (turn canceled, prompt superseded) denies it.
                    let response = reply_rx.await.unwrap_or_else(
                        |_| json!({ "behavior": "deny", "message": "Canceled", "interrupt": true }),
                    );
                    let _ = process
                            .request("session.permission",
                                json!({ "agentId": agent, "requestId": request_id, "response": response }),
                                Some(RPC_TIMEOUT))
                            .await;
                });
                if out
                    .send(ProviderEvent::Permission {
                        request,
                        reply: reply_tx,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
                continue;
            }
            // The manager announces these itself.
            if kind == "permission_resolved" {
                continue;
            }
            let terminal = super::provider::is_terminal(&event);
            // Background sub-agents make the session open turns of its own, which the
            // prompt closes as it starts: their start and end are not this turn's.
            let foreign = event
                .get("turnId")
                .and_then(Value::as_str)
                .is_some_and(|turn| own_turn.as_deref().is_some_and(|own| own != turn));
            if foreign && (terminal || kind == "turn_started") {
                continue;
            }
            // Interrupting its own turn, the session reports it completed.
            if background && stopped.get().is_some() && kind == "turn_completed" {
                event = json!({ "type": "turn_canceled", "provider": id, "reason": "interrupted" });
            }
            if out.send(ProviderEvent::Stream(event)).await.is_err() || terminal {
                break;
            }
        }
        if let Some(handles) = handles {
            if let Ok(reply) = process
                .request(
                    "session.persistence",
                    json!({ "agentId": agent }),
                    Some(RPC_TIMEOUT),
                )
                .await
            {
                if let Some(handle) = reply.get("persistence").filter(|p| p.is_object()) {
                    handles
                        .lock()
                        .unwrap()
                        .insert(agent.clone(), handle.clone());
                }
            }
        }
        // The session may already be in its next turn: pass on what arrived since.
        let mut map = routes.map.lock().unwrap();
        if map.get(&agent).is_some_and(|(t, _)| *t == token) {
            map.remove(&agent);
        }
        while let Ok(event) = rx.try_recv() {
            routes.dispatch(&mut map, &process, &id, &agent, event);
        }
    }
}

impl SidecarProvider {
    fn process_handle(&self) -> Slot {
        self.process.clone()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn fake() -> Option<SidecarProvider> {
        let python = which("python3")?;
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/fake-provider-sidecar.py");
        Some(SidecarProvider::claude(Some(SidecarLaunch {
            node: python,
            script,
        })))
    }

    fn which(bin: &str) -> Option<PathBuf> {
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(bin))
                .find(|p| p.is_file())
        })
    }

    fn input(agent: &str, prompt: &str) -> TurnInput {
        TurnInput {
            agent_id: agent.into(),
            cwd: "/tmp".into(),
            prompt: prompt.into(),
            session_id: String::new(),
            model: None,
            mode_id: None,
            thinking_option_id: None,
            provider_options: None,
            provider_account_id: None,
            persistence: None,
            config: json!({}),
            ..Default::default()
        }
    }

    async fn collect(
        provider: &SidecarProvider,
        turn: TurnInput,
        cancel_after: Option<Duration>,
    ) -> Vec<Value> {
        let (tx, mut rx) = mpsc::channel(16);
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
                ProviderEvent::Stream(event) => events.push(event),
                ProviderEvent::Permission { request, reply } => {
                    events.push(json!({ "type": "permission", "request": request }));
                    let _ = reply.send(json!({ "behavior": "allow" }));
                }
                ProviderEvent::DeferredPermission { .. } => {}
            }
        }
        task.await.unwrap();
        events
    }

    /// Background sub-agents make the session open turns of its own between prompts. The
    /// next prompt closes that turn, and its end must not be taken for the prompt's.
    #[tokio::test]
    async fn the_end_of_a_background_turn_does_not_end_the_prompts_turn() {
        let Some(provider) = fake() else { return };
        let events = collect(&provider, input("a1", "after background work"), None).await;
        let types: Vec<_> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
        assert_eq!(types, ["turn_started", "timeline", "turn_completed"]);
        assert_eq!(events[1]["item"]["text"], "hi");
    }

    /// A sub-agent finishing between prompts makes the session answer by itself.
    #[tokio::test]
    async fn a_turn_the_session_starts_itself_reaches_the_manager() {
        let Some(provider) = fake() else { return };
        let (sink, mut background) = mpsc::unbounded_channel();
        provider.watch_background(sink);
        // The fake opens its own turn in the same breath as it ends the prompt's.
        let events = collect(&provider, input("a1", "then wake"), None).await;
        assert_eq!(events.last().unwrap()["type"], "turn_completed");
        let wait = Duration::from_secs(5);
        let Ok(Some(Background::Turn {
            agent_id,
            mut events,
            cancel: _cancel,
        })) = tokio::time::timeout(wait, background.recv()).await
        else {
            panic!("no background turn");
        };
        assert_eq!(agent_id, "a1");
        let mut seen = Vec::new();
        while let Ok(Some(ProviderEvent::Stream(event))) =
            tokio::time::timeout(wait, events.recv()).await
        {
            seen.push(event);
        }
        let types: Vec<_> = seen.iter().map(|e| e["type"].as_str().unwrap()).collect();
        assert_eq!(types, ["turn_started", "timeline", "turn_completed"]);
        assert_eq!(seen[1]["item"]["text"], "sub-agent finished");
        assert!(provider.routes.map.lock().unwrap().is_empty());
    }

    /// The conversation was continued in a terminal.
    #[tokio::test]
    async fn messages_added_between_turns_reach_the_manager() {
        let Some(provider) = fake() else { return };
        let (sink, mut background) = mpsc::unbounded_channel();
        provider.watch_background(sink);
        collect(&provider, input("a1", "then terminal"), None).await;
        let next = tokio::time::timeout(Duration::from_secs(5), background.recv());
        let Ok(Some(Background::Event { agent_id, event })) = next.await else {
            panic!("no event");
        };
        assert_eq!(agent_id, "a1");
        assert_eq!(event["item"]["text"], "from a terminal");
    }

    #[tokio::test]
    async fn background_shells_reach_the_manager_and_end_with_the_sidecar() {
        let Some(provider) = fake() else { return };
        let (sink, mut background) = mpsc::unbounded_channel();
        provider.watch_background(sink);
        collect(&provider, input("a1", "then shell"), None).await;
        let mut seen = Vec::new();
        while seen.len() < 2 {
            let next = tokio::time::timeout(Duration::from_secs(5), background.recv());
            let Ok(Some(Background::Event { agent_id, event })) = next.await else {
                panic!("no event");
            };
            assert_eq!(agent_id, "a1");
            // Said as well when the turn had not quite ended as the sidecar died.
            if event["type"] != "turn_failed" {
                seen.push(event);
            }
        }
        assert_eq!(
            seen,
            [
                json!({ "type": "background_tasks", "count": 1 }),
                json!({ "type": "background_tasks", "closed": true }),
            ]
        );
    }

    /// Another daemon's turn holds the conversation, so the session does not answer yet.
    #[tokio::test]
    async fn a_prompt_waiting_for_the_conversation_can_be_stopped() {
        let Some(provider) = fake() else { return };
        let started = Instant::now();
        let events = collect(
            &provider,
            input("a1", "lease"),
            Some(Duration::from_millis(300)),
        );
        let events = events.await;
        assert_eq!(events.last().unwrap()["type"], "turn_canceled");
        assert!(started.elapsed() < INTERRUPT_GRACE);
        // The next one starts afresh.
        let events = collect(&provider, input("a1", "hi"), None).await;
        assert_eq!(events.last().unwrap()["type"], "turn_completed");
    }

    #[tokio::test]
    async fn a_stop_ends_a_turn_that_keeps_talking() {
        let Some(provider) = fake() else { return };
        let events = collect(
            &provider,
            input("a1", "flood"),
            Some(Duration::from_millis(100)),
        );
        let events = tokio::time::timeout(INTERRUPT_GRACE * 3, events).await;
        let events = events.expect("the turn goes on");
        assert_eq!(events.last().unwrap()["type"], "turn_canceled");
    }

    #[tokio::test]
    async fn claude_dying_between_turns_reaches_the_manager() {
        let Some(provider) = fake() else { return };
        let (sink, mut background) = mpsc::unbounded_channel();
        provider.watch_background(sink);
        collect(&provider, input("a1", "then die"), None).await;
        let next = tokio::time::timeout(Duration::from_secs(5), background.recv());
        let Ok(Some(Background::Event { agent_id, event })) = next.await else {
            panic!("no event");
        };
        assert_eq!(
            (agent_id.as_str(), &event["type"]),
            ("a1", &json!("turn_failed"))
        );
    }

    #[test]
    fn the_compaction_window_goes_into_claudes_settings() {
        let mut turn = input("a1", "hi");
        assert!(session_config("claude", &turn)
            .get("providerOptions")
            .is_none());
        turn.auto_compact_window = Some(1_000_000);
        let options = |turn: &TurnInput| session_config("claude", turn)["providerOptions"].clone();
        let set = json!({ "settings": { "autoCompactWindow": 1_000_000 } });
        assert_eq!(options(&turn), set);
        // What the agent has stays, its own window included.
        let own = json!({ "maxTurns": 3, "settings": { "autoCompactWindow": 200_000 } });
        turn.config["providerOptions"] = own.clone();
        assert_eq!(options(&turn), own);
    }

    /// After a restart or an idle unload the agent has no session: the rewind carries what
    /// opening one takes, and leaves no sidecar running for it.
    #[tokio::test]
    async fn a_rewind_without_an_open_session_opens_it() {
        let Some(provider) = fake() else { return };
        let mut agent = input("a1", "");
        agent.persistence = Some(json!({ "provider": "claude", "sessionId": "real-1" }));
        agent.mcp_servers = Some(json!({ "frogg": {} }));
        provider
            .rewind("real-1", "m2", "files", &agent)
            .await
            .unwrap();
        assert!(provider.process.lock().await.is_none());
        // An open session keeps its sidecar.
        collect(&provider, input("a1", "hi"), None).await;
        provider
            .rewind("real-1", "m2", "files", &agent)
            .await
            .unwrap();
        assert!(provider.process.lock().await.is_some());
        agent.persistence = None;
        let refused = provider.rewind("real-1", "m2", "files", &agent).await;
        assert!(refused.is_err());
    }

    /// The manager must reload, and later resume, the shorter conversation.
    #[tokio::test]
    async fn a_conversation_rewind_reports_the_session_it_moved_to() {
        let Some(provider) = fake() else { return };
        let mut agent = input("a1", "");
        agent.persistence = Some(json!({ "provider": "claude", "sessionId": "real-1" }));
        agent.mcp_servers = Some(json!({ "frogg": {} }));
        let rewind = |target, mode| provider.rewind("real-1", target, mode, &agent);
        rewind("m2", "files").await.unwrap();
        assert_eq!(provider.session_after_rewind("real-1"), None);
        rewind("m2", "both").await.unwrap();
        assert_eq!(
            provider.session_after_rewind("real-1").as_deref(),
            Some("fork-1")
        );
        assert_eq!(
            provider.persistence_handle("a1").unwrap()["sessionId"],
            "fork-1"
        );
        rewind("first", "conversation").await.unwrap();
        assert_eq!(provider.session_after_rewind("real-1").as_deref(), Some(""));
        assert_eq!(provider.persistence_handle("a1"), None);
    }

    /// Conversations started in a terminal show up without starting the sidecar.
    #[tokio::test]
    async fn sessions_on_disk_can_be_imported() {
        let root = std::env::temp_dir().join(format!("sidecar-import-{}", uuid::Uuid::new_v4()));
        let project = super::super::claude_history::project_dir(&root, "/tmp/x");
        std::fs::create_dir_all(&project).unwrap();
        let line = json!({ "type": "user", "sessionId": "s1", "cwd": "/tmp/x",
                           "message": { "content": "Fix the bug" } });
        std::fs::write(project.join("s1.jsonl"), line.to_string()).unwrap();
        let mut spec = super::super::provider::ProviderSpec {
            id: "claude-work".into(),
            ..Default::default()
        };
        let dir = root.to_string_lossy().into_owned();
        spec.env.insert("CLAUDE_CONFIG_DIR".into(), dir);
        let launch = SidecarLaunch {
            node: "/nonexistent".into(),
            script: "none.js".into(),
        };
        spec.command = Some(vec!["/nonexistent/claude".into(), "--x".into()]);
        assert!(!SidecarProvider::from_spec(Some(launch.clone()), &spec).available());
        spec.command = Some(vec!["/bin/sh".into()]);
        let provider = SidecarProvider::from_spec(Some(launch), &spec);
        assert!(provider.available());
        let found = provider.importable_sessions(Some("/tmp/x".into()), 20);
        let found = found.await.unwrap();
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(found[0]["providerHandleId"], "s1");
        assert_eq!(found[0]["title"], "Fix the bug");
    }

    #[tokio::test]
    async fn a_chat_with_no_session_has_commands_too() {
        let Some(provider) = fake() else { return };
        let config = json!({ "model": "m1", "providerAccountId": "work",
            "persistence": { "sessionId": "s" } });
        let listed = provider.list_commands(Some("a1"), "/tmp", config.clone());
        let listed = listed.await.unwrap();
        // The fake answers with what it was asked and how often.
        assert_eq!(listed[0]["name"], "work /tmp m1 1");
        assert!(provider.process_handle().lock().await.is_none());
        let again = provider.list_commands(None, "/tmp", config).await.unwrap();
        assert_eq!(again, listed);
        let elsewhere = provider.list_commands(None, "/", json!({})).await.unwrap();
        assert_eq!(elsewhere[0]["name"], "None / None 1");
    }

    #[tokio::test]
    async fn without_a_sidecar_claude_says_so() {
        let provider = SidecarProvider::claude(None);
        assert!(!provider.available());
        assert_eq!(provider.unavailable_reason().as_deref(), Some(NO_SIDECAR));
        let error = provider.models("/tmp").await.unwrap_err();
        assert!(error.contains("FROGG_RS_PROVIDER_SIDECAR"), "{error}");
    }

    #[tokio::test]
    async fn changed_settings_reach_the_live_session() {
        let Some(provider) = fake() else { return };
        // Changed while the session was still opening.
        let early = json!({ "modeId": "plan", "featureValues": { "fast_mode": true } });
        provider.configure("a1", early).await.unwrap();
        let mut first = input("a1", "config");
        first.config = json!({ "modeId": "bypassPermissions", "model": "m1",
            "featureValues": { "x": 1 } });
        let events = collect(&provider, first, None).await;
        let seen: Value =
            serde_json::from_str(events[1]["item"]["text"].as_str().unwrap()).unwrap();
        assert_eq!(seen["modeId"], "plan");
        assert_eq!(seen["model"], "m1");
        assert_eq!(seen["featureValues"], json!({ "x": 1, "fast_mode": true }));

        let changes = json!({ "modeId": "default", "model": null });
        let notice = provider.configure("a1", changes.clone()).await.unwrap();
        assert_eq!(notice["message"], changes.to_string());
        let refused = provider.configure("a1", json!({ "modeId": "nope" })).await;
        assert_eq!(refused.unwrap_err(), "Invalid mode");
    }

    #[tokio::test]
    async fn turns_permissions_interrupts_and_persistence() {
        let Some(provider) = fake() else { return };
        let events = collect(&provider, input("a1", "say hi"), None).await;
        let types: Vec<_> = events
            .iter()
            .map(|e| e["type"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(types, ["turn_started", "timeline", "turn_completed"]);
        assert_eq!(
            provider.persistence_handle("a1").unwrap()["sessionId"],
            "real-1"
        );

        let events = collect(&provider, input("a1", "needs permission"), None).await;
        assert_eq!(events[1]["type"], "permission");
        assert_eq!(events[2]["item"]["text"], "allow");

        let events = collect(
            &provider,
            input("a1", "hang"),
            Some(Duration::from_millis(200)),
        )
        .await;
        assert_eq!(events.last().unwrap()["type"], "turn_canceled");

        let history = provider
            .load_history(json!({ "provider": "claude", "sessionId": "real-1" }))
            .await
            .unwrap();
        assert_eq!(history[0]["text"], "earlier");
    }
}
