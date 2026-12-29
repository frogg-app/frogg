//! The ACP (Agent Client Protocol) provider family, ported from
//! `agent/providers/acp-agent.ts` and its wrappers (`copilot-acp-agent.ts`,
//! `cursor-acp-agent.ts`, `generic-acp-agent.ts`, `kimi-`, `kiro-`, `trae-acp-agent.ts`).
//!
//! One generic [`AcpProvider`] runs any ACP agent over JSON-RPC on its stdio; each
//! wrapper is a configured instance ([`AcpConfig`]) with its own id, command,
//! modes and capabilities. The agent process and its ACP session stay alive
//! between turns, keyed by Frogg agent id. A fresh agent gets `session/new`; an
//! agent whose stored session id came from an earlier ACP session (after a daemon
//! restart) gets `session/load` (or `session/resume`); when that fails the turn
//! does, rather than losing the conversation to a new session. A new ACP session id
//! reaches the manager through `thread_started`.
//!
//! Turn: `session/prompt`, `session/update` notifications mapped to timeline
//! items as `translateSessionUpdate` does, `session/request_permission` to a
//! permission prompt, `session/cancel` on interrupt, and the prompt's
//! `stopReason` to `turn_completed` / `turn_canceled`. The client methods
//! `fs/read_text_file`, `fs/write_text_file` and `terminal/*` are served too.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, oneshot, watch, Notify};

use super::features;
use super::provider::{
    handle_account, Background, BoxFut, BoxHistory, BoxResult, BoxValue, Provider, ProviderEvent,
    TurnInput,
};
use super::rpc::{Incoming, Launch, RpcProcess};

const PROTOCOL_VERSION: u64 = 1;
const PERMISSION_METHOD: &str = "session/request_permission";
/// How long a canceled prompt may take to answer `stopReason: cancelled`.
const CANCEL_GRACE: Duration = Duration::from_secs(10);
const INIT_TIMEOUT: Duration = Duration::from_secs(60);

pub const COPILOT_AGENT_MODE_ID: &str =
    "https://agentclientprotocol.com/protocol/session-modes#agent";
const COPILOT_PLAN_MODE_ID: &str = "https://agentclientprotocol.com/protocol/session-modes#plan";
const COPILOT_AUTOPILOT_MODE_ID: &str =
    "https://agentclientprotocol.com/protocol/session-modes#autopilot";
const COPILOT_ALLOW_ALL_MODE_ID: &str = "allow-all";
const COPILOT_ALLOW_ALL_CONFIG_ID: &str = "allow_all";
/// An `ACPConfigFeatureOption`: a config option of the agent shown as a feature.
#[derive(Debug, PartialEq)]
pub struct ConfigFeature {
    id: &'static str,
    category: Option<&'static str>,
    label: &'static str,
    description: &'static str,
    tooltip: &'static str,
    icon: Option<&'static str>,
    /// Names the choice with neither a name nor a value.
    empty_label: &'static str,
}

/// `COPILOT_AGENT_FEATURE_OPTION`.
const COPILOT_AGENT: ConfigFeature = ConfigFeature {
    id: "agent",
    category: Some("_agent"),
    label: "Agent",
    description: "Use a Copilot custom agent profile",
    tooltip: "Select Copilot agent",
    icon: None,
    empty_label: "Default",
};

/// `CURSOR_FAST_FEATURE_OPTION`.
pub(super) const CURSOR_FAST: ConfigFeature = ConfigFeature {
    id: "fast",
    category: None,
    label: "Fast",
    description: "Cursor fast mode",
    tooltip: "Select Cursor fast mode",
    icon: Some("zap"),
    empty_label: "",
};

impl ConfigFeature {
    /// True for the config option this feature sets.
    fn is(&self, option: &Value) -> bool {
        str_at(option, "type") == Some("select")
            && str_at(option, "id") == Some(self.id)
            && self
                .category
                .is_none_or(|c| str_at(option, "category") == Some(c))
    }

    /// `normalizeConfigFeatureValue`: the choice a stored value names.
    fn choice(value: &Value) -> Option<&str> {
        match value {
            Value::String(value) => Some(value),
            Value::Null => Some(""),
            _ => None,
        }
    }

    /// `deriveFeaturesFromACP`, None when the agent does not offer it. A value stored in
    /// `config` that the agent offers shows at once; it is sent before the next prompt.
    fn describe(&self, options: &[Value], config: &Value) -> Option<Value> {
        let option = options.iter().find(|o| self.is(o))?;
        let choices = flatten_select_options(option);
        let stored = config
            .get("featureValues")
            .and_then(|f| f.get(self.id))
            .and_then(Self::choice)
            .filter(|v| choices.iter().any(|c| str_at(c, "value") == Some(v)));
        let value = stored.or_else(|| str_at(option, "currentValue"));
        let listed: Vec<Value> = choices
            .iter()
            .map(|c| {
                let id = str_at(c, "value").unwrap_or("");
                let label = match str_at(c, "name").unwrap_or("").trim() {
                    "" if id.is_empty() => self.empty_label,
                    "" => id,
                    name => name,
                };
                let mut out = json!({ "id": id, "label": label, "isDefault": Some(id) == value });
                if let Some(description) = str_at(c, "description") {
                    out["description"] = json!(description);
                }
                if let Some(group) = c.get("group").filter(|g| !g.is_null()) {
                    out["metadata"] = json!({ "group": group });
                }
                out
            })
            .collect();
        let mut feature = json!({
            "type": "select",
            "id": self.id,
            "label": self.label,
            "description": self.description,
            "tooltip": self.tooltip,
            "value": value,
            "options": listed,
        });
        if let Some(icon) = self.icon {
            feature["icon"] = json!(icon);
        }
        Some(feature)
    }
}

/// Kiro publishes its slash commands and skills through this extension notification.
const KIRO_COMMANDS_METHOD: &str = "_kiro.dev/commands/available";
/// How long Cursor and Kiro may take to publish their first command batch.
const INITIAL_COMMANDS_WAIT: Duration = Duration::from_secs(10);
/// How long `session/close` may take when an agent is closed.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// `DEFAULT_ACP_CAPABILITIES`.
pub fn default_capabilities() -> Value {
    json!({
        "supportsStreaming": true,
        "supportsSessionPersistence": true,
        "supportsSessionListing": true,
        "supportsDynamicModes": true,
        "supportsMcpServers": true,
        "supportsReasoningStream": true,
        "supportsToolInvocations": true,
        "supportsRewindConversation": false,
        "supportsRewindFiles": false,
        "supportsRewindBoth": false,
    })
}

/// [`TurnInput::provider_account_id`].
type Account = Option<Option<String>>;

/// One configured ACP provider (a TS wrapper class).
#[derive(Debug, Clone)]
pub struct AcpConfig {
    pub id: String,
    pub command: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Where the sign-in accounts are read.
    pub frogg_home: Option<std::path::PathBuf>,
    /// `defaultModes`, used until the agent reports its own.
    pub modes: Value,
    pub capabilities: Value,
    /// `clientCapabilities._meta` (Cursor's `parameterizedModelPicker`).
    pub client_meta: Option<Value>,
    /// Copilot's Allow All mode, written through the `allow_all` config option.
    pub copilot: bool,
    /// `clientCapabilities` sent on `initialize` (fs and terminal).
    pub client_capabilities: Value,
    /// `waitForInitialCommands`: how long listing commands waits for the first
    /// batch the agent publishes after `session/new` (Cursor, Kiro).
    pub wait_for_commands: Option<Duration>,
    /// Kiro's `_kiro.dev/commands/available` extension carries the commands.
    pub kiro_commands: bool,
    /// Kimi and Antigravity name only the chosen model's effort levels: the catalog chooses
    /// each in turn.
    pub levels_per_model: bool,
    /// `configFeatureOptions`: what it offers beside Auto Accept.
    pub feature: Option<&'static ConfigFeature>,
    /// One background process runs the commands of every session, with the environment of the
    /// agent that started it (Hermes's gateway): it is not told whose it is.
    pub shared_process: bool,
}

fn default_client_capabilities() -> Value {
    json!({
        "fs": { "readTextFile": false, "writeTextFile": false },
        "terminal": true,
    })
}

impl AcpConfig {
    /// `GenericACPAgentClient`: a custom `extends: "acp"` provider.
    pub fn generic(id: &str, command: Vec<String>) -> Self {
        Self {
            id: id.into(),
            command,
            env: Vec::new(),
            frogg_home: crate::daemon_config::resolve_home(),
            modes: json!([]),
            capabilities: default_capabilities(),
            client_meta: None,
            copilot: false,
            client_capabilities: default_client_capabilities(),
            wait_for_commands: None,
            kiro_commands: false,
            levels_per_model: false,
            feature: None,
            shared_process: false,
        }
    }

    /// `CopilotACPAgentClient`.
    pub fn copilot() -> Self {
        let mut caps = default_capabilities();
        caps["supportsSessionListing"] = json!(true);
        Self {
            id: "copilot".into(),
            command: vec!["copilot".into(), "--acp".into()],
            env: Vec::new(),
            frogg_home: crate::daemon_config::resolve_home(),
            modes: json!([
                { "id": COPILOT_AGENT_MODE_ID, "label": "Agent", "icon": "Shield", "colorTier": "moderate",
                  "description": "Default agent mode for conversational interactions" },
                { "id": COPILOT_PLAN_MODE_ID, "label": "Plan", "icon": "ShieldEllipsis", "colorTier": "planning",
                  "description": "Plan mode for creating and executing multi-step plans" },
                { "id": COPILOT_ALLOW_ALL_MODE_ID, "label": "Allow All", "icon": "ShieldOff", "colorTier": "dangerous",
                  "description": "Automatically approves all Copilot tool, path, and URL requests." },
            ]),
            capabilities: caps,
            client_meta: None,
            copilot: true,
            client_capabilities: default_client_capabilities(),
            wait_for_commands: None,
            kiro_commands: false,
            levels_per_model: false,
            feature: Some(&COPILOT_AGENT),
            shared_process: false,
        }
    }

    /// `CursorACPAgentClient` (`getCursorACPCommand`).
    pub fn cursor() -> Self {
        Self {
            client_meta: Some(json!({ "parameterizedModelPicker": true })),
            wait_for_commands: Some(INITIAL_COMMANDS_WAIT),
            feature: Some(&CURSOR_FAST),
            ..Self::generic("cursor", vec!["cursor-agent".into(), "acp".into()])
        }
    }
}

impl AcpConfig {
    /// A configured ACP provider: Copilot or Cursor (overridden), or a custom
    /// `extends: "acp"` agent with its own command.
    ///
    /// As in `provider-registry.ts`, Cursor and Kiro are picked by provider id
    /// (`cursor` also by `extends`), and the generic ACP `params`
    /// (`GenericACPProviderParamsSchema`: `supportsMcpServers`,
    /// `clientCapabilities.fs/terminal`) apply to every non-Copilot ACP agent.
    pub fn from_spec(spec: &super::provider::ProviderSpec) -> Self {
        let mut cfg = match spec.extends.as_str() {
            "copilot" => Self::copilot(),
            _ if spec.extends == "cursor" || spec.id == "cursor" => Self::cursor(),
            _ => Self::generic(&spec.id, Vec::new()),
        };
        cfg.id = spec.id.clone();
        if let Some(command) = &spec.command {
            cfg.command = command.clone();
        }
        cfg.env
            .extend(spec.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        if spec.id == "kiro" && !cfg.copilot {
            cfg.kiro_commands = true;
            cfg.wait_for_commands = Some(INITIAL_COMMANDS_WAIT);
        }
        if spec.id == "traecli" && !cfg.copilot {
            cfg.wait_for_commands = Some(INITIAL_COMMANDS_WAIT);
        }
        cfg.levels_per_model = matches!(spec.id.as_str(), "kimi" | "antigravity") && !cfg.copilot;
        cfg.shared_process = spec.id == "hermes" && !cfg.copilot;
        if !cfg.copilot {
            cfg.apply_params(&spec.params);
        }
        cfg
    }

    /// What of an agent's own environment its process gets.
    fn session_env(&self, mut env: Vec<(String, String)>) -> Vec<(String, String)> {
        if self.shared_process {
            env.retain(|(k, _)| k != "FROGG_AGENT_ID" && k != "FROGG_AGENT_CWD");
        }
        env
    }

    /// Applies generic ACP provider `params`.
    pub fn apply_params(&mut self, params: &Value) {
        if let Some(mcp) = params.get("supportsMcpServers").and_then(Value::as_bool) {
            self.capabilities["supportsMcpServers"] = json!(mcp);
        }
        let Some(caps) = params.get("clientCapabilities").filter(|c| c.is_object()) else {
            return;
        };
        if let Some(fs) = caps.get("fs") {
            for key in ["readTextFile", "writeTextFile"] {
                if let Some(on) = fs.get(key).and_then(Value::as_bool) {
                    self.client_capabilities["fs"][key] = json!(on);
                }
            }
        }
        if let Some(on) = caps.get("terminal").and_then(Value::as_bool) {
            self.client_capabilities["terminal"] = json!(on);
        }
    }
}

/// `normalizeMcpServers`: a `McpServerConfig` map as ACP `McpServer[]`.
pub fn acp_mcp_servers(servers: Option<&Value>) -> Vec<Value> {
    let Some(map) = servers.and_then(Value::as_object) else {
        return Vec::new();
    };
    let pairs = |value: Option<&Value>| -> Vec<Value> {
        value
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .map(|(name, value)| json!({ "name": name, "value": value }))
                    .collect()
            })
            .unwrap_or_default()
    };
    map.iter()
        .map(|(name, config)| match str_at(config, "type") {
            Some("stdio") => json!({
                "name": name,
                "command": config.get("command"),
                "args": config.get("args").filter(|a| a.is_array()).cloned().unwrap_or(json!([])),
                "env": pairs(config.get("env")),
            }),
            Some("http") => json!({
                "type": "http",
                "name": name,
                "url": config.get("url"),
                "headers": pairs(config.get("headers")),
            }),
            _ => json!({
                "type": "sse",
                "name": name,
                "url": config.get("url"),
                "headers": pairs(config.get("headers")),
            }),
        })
        .collect()
}

/// `toACPContentBlocks`: the prompt text, then its images.
pub fn prompt_blocks(input: &TurnInput) -> Vec<Value> {
    let mut blocks = Vec::new();
    if !input.prompt.is_empty() || input.images.is_empty() {
        blocks.push(json!({ "type": "text", "text": input.prompt }));
    }
    for image in &input.images {
        blocks.push(json!({ "type": "image", "data": image.data, "mimeType": image.mime_type }));
    }
    blocks
}

/// `AgentSlashCommand[]` from an `available_commands_update`.
fn map_available_commands(update: &Value) -> Vec<Value> {
    update
        .get("availableCommands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some(json!({
                "name": str_at(c, "name")?,
                "description": str_at(c, "description").unwrap_or(""),
                "argumentHint": "",
                "kind": "command",
            }))
        })
        .collect()
}

/// `mapKiroAvailableCommands`: `commands` (names with a leading slash) then
/// `prompts` (skills when their `serverName` starts with `skill:`).
pub fn kiro_commands(params: &Value) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for key in ["commands", "prompts"] {
        for entry in params
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if !entry.is_object() {
                continue;
            }
            let name = str_at(entry, "name")
                .unwrap_or("")
                .trim()
                .trim_start_matches('/');
            if name.is_empty() || !seen.insert(name.to_string()) {
                continue;
            }
            let hint = entry
                .get("meta")
                .and_then(|m| str_at(m, "hint"))
                .unwrap_or("");
            let skill = str_at(entry, "serverName").is_some_and(|s| s.starts_with("skill:"));
            out.push(json!({
                "name": name,
                "description": str_at(entry, "description").unwrap_or(""),
                "argumentHint": hint,
                "kind": if skill { "skill" } else { "command" },
            }));
        }
    }
    out
}

/// `deriveSelectorOptions`.
fn selector_options(options: &[Value], category: &str) -> Vec<Value> {
    let Some(option) = find_select_option(options, category) else {
        return Vec::new();
    };
    let current = str_at(option, "currentValue");
    flatten_select_options(option)
        .iter()
        .map(|c| {
            let mut out = strip_nulls(json!({
                "id": c.get("value"),
                "label": c.get("name"),
                "description": c.get("description"),
                "isDefault": str_at(c, "value").is_some() && str_at(c, "value") == current,
            }));
            if let Some(group) = c.get("group").filter(|g| !g.is_null()) {
                out["metadata"] = json!({ "group": group });
            }
            out
        })
        .collect()
}

/// `deriveModelDefinitionsFromACP`: the session's `models`, else the `model`
/// config option, each with the `thought_level` choices.
pub fn derive_models(provider: &str, models: Option<&Value>, config_options: &[Value]) -> Value {
    let thinking = selector_options(config_options, "thought_level");
    let default_thinking = thinking
        .iter()
        .find(|o| o["isDefault"] == true)
        .and_then(|o| o.get("id").cloned());
    let decorate = |mut model: Value| {
        if !thinking.is_empty() {
            model["thinkingOptions"] = json!(thinking);
        }
        if let Some(id) = &default_thinking {
            model["defaultThinkingOptionId"] = id.clone();
        }
        model
    };
    // Antigravity's `models` has an entry for each level of a model ("gemini-x-low"), and the
    // level set after it would win over the one chosen there. Its options keep the two apart.
    let own_levels = provider == "antigravity"
        && find_select_option(config_options, "model").is_some()
        && !thinking.is_empty();
    let listed = models
        .and_then(|m| m.get("availableModels"))
        .and_then(Value::as_array)
        .filter(|l| !l.is_empty() && !own_levels);
    if let Some(list) = listed {
        let current = models.and_then(|m| str_at(m, "currentModelId"));
        return Value::Array(
            list.iter()
                .map(|m| {
                    decorate(strip_nulls(json!({
                        "provider": provider,
                        "id": m.get("modelId"),
                        "label": m.get("name"),
                        "description": m.get("description"),
                        "isDefault": str_at(m, "modelId").is_some() && str_at(m, "modelId") == current,
                    })))
                })
                .collect(),
        );
    }
    Value::Array(
        selector_options(config_options, "model")
            .into_iter()
            .map(|mut o| {
                o["provider"] = json!(provider);
                decorate(o)
            })
            .collect(),
    )
}

pub struct AcpProvider {
    inner: Arc<Inner>,
}

struct Inner {
    cfg: AcpConfig,
    /// Live sessions by Frogg agent id.
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// ACP session id -> title from `session_info_update`.
    titles: Mutex<HashMap<String, String>>,
    /// The modes the last catalog probe reported.
    probed_modes: Mutex<Option<Value>>,
    /// Where what happens between turns goes ([`Provider::watch_background`]).
    background: Mutex<Option<mpsc::UnboundedSender<Background>>>,
}

impl AcpProvider {
    pub fn new(cfg: AcpConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                cfg,
                sessions: Mutex::default(),
                titles: Mutex::default(),
                probed_modes: Mutex::default(),
                background: Mutex::default(),
            }),
        }
    }
}

struct Session {
    rpc: Arc<RpcProcess>,
    /// Read by the turn that runs, else by [`Inner::between_turns`].
    incoming: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Incoming>>>,
    /// The turns that run or wait for `incoming`.
    turns: watch::Sender<usize>,
    /// [`Inner::between_turns`] reads for this session.
    watched: AtomicBool,
    acp_id: String,
    cwd: String,
    state: Mutex<Translator>,
    terminals: Terminals,
    /// `agentCapabilities` from `initialize`.
    caps: Value,
    /// The agent's `featureValues.auto_accept`, refreshed each turn.
    auto_accept: AtomicBool,
}

/// Counts one turn in [`Session::turns`].
struct TurnGuard(Arc<Session>);

impl TurnGuard {
    fn new(session: &Arc<Session>) -> Self {
        session.turns.send_modify(|n| *n += 1);
        Self(session.clone())
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.0.turns.send_modify(|n| *n -= 1);
    }
}

impl Session {
    /// The modes the agent reported, if any.
    fn reported_modes(&self) -> Option<Value> {
        let state = self.state.lock().unwrap();
        (!state.available_modes.is_empty()).then(|| json!(state.available_modes))
    }

    /// `close`: `session/close` when the agent supports it, then its terminals
    /// and process.
    async fn shutdown(&self) {
        let closable = self
            .caps
            .get("sessionCapabilities")
            .and_then(|s| s.get("close"))
            .is_some_and(|c| !c.is_null() && c != &json!(false));
        if closable {
            let _ = self
                .rpc
                .request(
                    "session/close",
                    json!({ "sessionId": self.acp_id }),
                    Some(CLOSE_TIMEOUT),
                )
                .await;
        }
        let entries: Vec<_> = self.terminals.0.lock().unwrap().drain().collect();
        for (_, entry) in entries {
            entry.kill().await;
        }
        self.rpc.kill().await;
    }
}

fn permission_options(params: &Value) -> Vec<Value> {
    let options = params.get("options").and_then(Value::as_array);
    options.cloned().unwrap_or_default()
}

/// `isACPAutoAcceptEnabled`.
fn auto_accept_enabled(config: &Value) -> bool {
    features::auto_accept(config) == Some(true)
}

// ---------------------------------------------------------------------------
// Update mapping (`translateSessionUpdate` and the `map*` helpers).

/// The per-session mapping state: tool snapshots, the fallback assistant
/// message id, modes, models and config options.
#[derive(Default)]
pub struct Translator {
    pub provider: String,
    tools: HashMap<String, Value>,
    tool_order: Vec<String>,
    fallback_message_id: Option<String>,
    pub current_mode: Option<String>,
    /// `AgentMode[]` reported by the agent (empty: use the defaults).
    pub available_modes: Vec<Value>,
    pub config_options: Vec<Value>,
    pub current_model: Option<String>,
    pub available_models: Vec<String>,
    pub title: Option<String>,
    /// Modes came from the session's `modes` state (switch with `session/set_mode`).
    pub modes_from_state: bool,
    /// Last `AgentSlashCommand[]` the agent published.
    pub commands: Vec<Value>,
    /// The first command batch arrived (even an empty one).
    pub commands_ready: bool,
    /// The context window fields of `AgentUsage`, from the last `usage_update`.
    context: Map<String, Value>,
    /// What the last turn reported (`map_usage`).
    turn_usage: Map<String, Value>,
    copilot: bool,
}

/// Output and exit of an ACP terminal, for tool details.
pub type TerminalLookup<'a> = &'a (dyn Fn(&str) -> Option<(String, Option<i64>)> + Sync);

impl Translator {
    pub fn new(provider: &str, copilot: bool) -> Self {
        Self {
            provider: provider.into(),
            copilot,
            ..Self::default()
        }
    }

    fn timeline(&self, item: Value) -> Value {
        json!({ "type": "timeline", "provider": self.provider, "item": item })
    }

    fn mode_changed(&self) -> Value {
        json!({
            "type": "mode_changed",
            "provider": self.provider,
            "currentModeId": self.current_mode,
            "availableModes": self.available_modes,
        })
    }

    /// `translateSessionUpdate`. User echo chunks are dropped: the manager
    /// records the submitted prompt itself.
    pub fn translate(&mut self, update: &Value, terminals: TerminalLookup) -> Vec<Value> {
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        match kind {
            "agent_message_chunk" => {
                let text = content_block_text(update.get("content"));
                if text.is_empty() {
                    return Vec::new();
                }
                let message_id = self.resolve_message_id(str_at(update, "messageId"));
                vec![self.timeline(json!({
                    "type": "assistant_message", "text": text, "messageId": message_id,
                }))]
            }
            "agent_thought_chunk" => {
                self.fallback_message_id = None;
                let text = content_block_text(update.get("content"));
                if text.is_empty() {
                    return Vec::new();
                }
                vec![self.timeline(json!({ "type": "reasoning", "text": text }))]
            }
            "tool_call" | "tool_call_update" => {
                let Some(id) = str_at(update, "toolCallId") else {
                    return Vec::new();
                };
                let previous = if kind == "tool_call" {
                    self.fallback_message_id = None;
                    None
                } else {
                    self.tools.get(id)
                };
                let snapshot = merge_tool_snapshot(id, update, previous);
                if !self.tools.contains_key(id) {
                    self.tool_order.push(id.to_string());
                }
                self.tools.insert(id.to_string(), snapshot.clone());
                vec![self.timeline(tool_snapshot_to_timeline(&snapshot, terminals))]
            }
            "plan" => {
                self.fallback_message_id = None;
                vec![self.timeline(plan_to_todo(update))]
            }
            "current_mode_update" => {
                if let Some(mode) = str_at(update, "currentModeId") {
                    self.current_mode = Some(self.transform_mode_id(mode));
                }
                vec![self.mode_changed()]
            }
            "config_option_update" => {
                let options = update
                    .get("configOptions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                self.set_config_options(options);
                let mut events = Vec::new();
                let (modes, next_mode) = modes_from_config(&self.config_options);
                if let Some(modes) = modes {
                    self.available_modes = modes;
                }
                if let Some(mode) = next_mode {
                    self.current_mode = Some(mode);
                    events.push(self.mode_changed());
                }
                if let Some(model) = current_config_value(&self.config_options, "model") {
                    self.current_model = Some(model);
                    events.push(json!({
                        "type": "model_changed",
                        "provider": self.provider,
                        "runtimeInfo": {
                            "provider": self.provider,
                            "model": self.current_model,
                            "modeId": self.current_mode,
                        },
                    }));
                }
                if let Some(thinking) = current_config_value(&self.config_options, "thought_level")
                {
                    events.push(json!({
                        "type": "thinking_option_changed",
                        "provider": self.provider,
                        "thinkingOptionId": thinking,
                    }));
                }
                events
            }
            "session_info_update" => {
                if let Some(title) = update.get("title") {
                    self.title = title.as_str().map(str::to_owned);
                }
                Vec::new()
            }
            "available_commands_update" => {
                self.commands = map_available_commands(update);
                self.commands_ready = true;
                Vec::new()
            }
            "usage_update" => {
                let number = |key: &str| update.get(key).and_then(Value::as_u64);
                let (Some(max), Some(used)) = (number("size").filter(|n| *n > 0), number("used"))
                else {
                    return Vec::new();
                };
                self.context
                    .insert("contextWindowMaxTokens".into(), json!(max));
                self.context
                    .insert("contextWindowUsedTokens".into(), json!(used));
                let usage = self.usage();
                vec![json!({ "type": "usage_updated", "provider": self.provider, "usage": usage })]
            }
            // `user_message_chunk`.
            _ => Vec::new(),
        }
    }

    /// The last turn's tokens and the context window as it is now.
    fn usage(&self) -> Value {
        let mut usage = self.turn_usage.clone();
        usage.extend(self.context.clone());
        Value::Object(usage)
    }

    /// The usage a finished turn reports. None when the agent gave none: an earlier turn's
    /// tokens must not be counted again.
    pub fn finish_usage(&mut self, usage: Option<&Value>) -> Option<Value> {
        let Some(Value::Object(turn)) = map_usage(usage) else {
            return None;
        };
        self.turn_usage = turn;
        Some(self.usage())
    }

    fn resolve_message_id(&mut self, message_id: Option<&str>) -> String {
        if let Some(id) = message_id.filter(|id| !id.is_empty()) {
            self.fallback_message_id = None;
            return id.to_string();
        }
        self.fallback_message_id
            .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
            .clone()
    }

    fn transform_mode_id(&self, mode: &str) -> String {
        if self.copilot && mode == COPILOT_AUTOPILOT_MODE_ID {
            COPILOT_AGENT_MODE_ID.into()
        } else {
            mode.into()
        }
    }

    fn set_config_options(&mut self, options: Vec<Value>) {
        self.config_options = if self.copilot {
            copilot_config_options(options)
        } else {
            options
        };
    }

    /// `applySessionState` for a `session/new|load|resume` response.
    pub fn apply_session_state(&mut self, response: &Value) {
        let options = response
            .get("configOptions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        self.set_config_options(options);
        let modes = response.get("modes");
        let available = modes
            .and_then(|m| m.get("availableModes"))
            .and_then(Value::as_array)
            .filter(|m| !m.is_empty());
        if let Some(list) = available {
            let mut mapped: Vec<Value> = list
                .iter()
                .filter(|m| {
                    !self.copilot
                        || !matches!(
                            str_at(m, "id"),
                            Some(COPILOT_AUTOPILOT_MODE_ID | COPILOT_ALLOW_ALL_MODE_ID)
                        )
                })
                .map(|m| {
                    strip_nulls(json!({
                        "id": m.get("id"),
                        "label": m.get("name"),
                        "description": m.get("description"),
                    }))
                })
                .collect();
            if self.copilot {
                mapped.push(json!({ "id": COPILOT_ALLOW_ALL_MODE_ID, "label": "Allow All",
                    "description": "Automatically approves all Copilot tool, path, and URL requests." }));
            }
            self.available_modes = mapped;
            self.modes_from_state = true;
            let current = modes
                .and_then(|m| str_at(m, "currentModeId"))
                .map(|m| self.transform_mode_id(m));
            if self.copilot && copilot_allow_all_on(&self.config_options) {
                self.current_mode = Some(COPILOT_ALLOW_ALL_MODE_ID.into());
            } else if current.is_some() {
                self.current_mode = current;
            }
        } else {
            let (modes, current) = modes_from_config(&self.config_options);
            if let Some(modes) = modes {
                self.available_modes = modes;
            }
            if current.is_some() {
                self.current_mode = current;
            }
        }
        if let Some(models) = response.get("models") {
            self.available_models = models
                .get("availableModels")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|m| str_at(m, "modelId").map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(model) = str_at(models, "currentModelId") {
                self.current_model = Some(model.into());
            }
        }
        if let Some(model) = current_config_value(&self.config_options, "model") {
            self.current_model = Some(model);
        }
    }

    /// Running tool calls, ended as canceled (`synthesizeCanceledToolCalls`).
    pub fn canceled_tool_calls(&self, terminals: TerminalLookup) -> Vec<Value> {
        self.tool_order
            .iter()
            .filter_map(|id| self.tools.get(id))
            .filter_map(|snapshot| {
                let mut item = tool_snapshot_to_timeline(snapshot, terminals);
                (item["status"] == "running").then(|| {
                    item["status"] = json!("canceled");
                    item["error"] = Value::Null;
                    self.timeline(item)
                })
            })
            .collect()
    }

    /// The tool snapshot a permission request refers to.
    fn permission_snapshot(&self, tool_call: &Value) -> Value {
        let id = str_at(tool_call, "toolCallId").unwrap_or("");
        self.tools
            .get(id)
            .cloned()
            .unwrap_or_else(|| merge_tool_snapshot(id, tool_call, None))
    }
}

fn str_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// Drops `null` fields (TS `undefined`).
fn strip_nulls(mut value: Value) -> Value {
    if let Some(map) = value.as_object_mut() {
        map.retain(|_, v| !v.is_null());
    }
    value
}

/// `contentBlockToText`.
pub fn content_block_text(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    match str_at(content, "type") {
        Some("text") => str_at(content, "text").unwrap_or("").into(),
        Some("resource_link") => str_at(content, "title")
            .or_else(|| str_at(content, "uri"))
            .unwrap_or("")
            .into(),
        Some("resource") => {
            let resource = content.get("resource").cloned().unwrap_or(Value::Null);
            match resource.get("text").and_then(Value::as_str) {
                Some(text) => text.into(),
                None => format!(
                    "[resource:{}]",
                    str_at(&resource, "mimeType").unwrap_or("binary")
                ),
            }
        }
        Some("image") => "[image]".into(),
        Some("audio") => "[audio]".into(),
        _ => String::new(),
    }
}

/// `mergeToolSnapshot`: a present key in the update wins (even `null` for
/// content/locations), else the previous value.
pub fn merge_tool_snapshot(id: &str, update: &Value, previous: Option<&Value>) -> Value {
    let pick = |key: &str| -> Value {
        update
            .get(key)
            .filter(|v| !v.is_null())
            .or_else(|| previous.and_then(|p| p.get(key)).filter(|v| !v.is_null()))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let present = |key: &str| -> Value {
        match update.get(key) {
            Some(v) => v.clone(),
            None => previous
                .and_then(|p| p.get(key))
                .cloned()
                .unwrap_or(Value::Null),
        }
    };
    let title = match pick("title") {
        Value::Null => json!(id),
        title => title,
    };
    json!({
        "toolCallId": id,
        "title": title,
        "kind": pick("kind"),
        "status": pick("status"),
        "content": present("content"),
        "locations": present("locations"),
        "rawInput": present("rawInput"),
        "rawOutput": present("rawOutput"),
    })
}

/// `mapPlanToTimeline`.
pub fn plan_to_todo(plan: &Value) -> Value {
    let items: Vec<Value> = plan
        .get("entries")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .map(|e| {
                    json!({
                        "text": str_at(e, "content").unwrap_or(""),
                        "completed": str_at(e, "status") == Some("completed"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "type": "todo", "items": items })
}

/// `mapACPUsage`.
pub fn map_usage(usage: Option<&Value>) -> Option<Value> {
    let usage = usage.filter(|u| u.is_object())?;
    Some(strip_nulls(json!({
        "inputTokens": usage.get("inputTokens"),
        "outputTokens": usage.get("outputTokens"),
        "cachedInputTokens": usage.get("cachedReadTokens"),
    })))
}

/// `mapToolSnapshotToTimeline`.
pub fn tool_snapshot_to_timeline(snapshot: &Value, terminals: TerminalLookup) -> Value {
    let kind = str_at(snapshot, "kind");
    let title = str_at(snapshot, "title").unwrap_or("");
    let status = match str_at(snapshot, "status") {
        Some("completed") => "completed",
        Some("failed") => "failed",
        _ => "running",
    };
    let error = if status == "failed" {
        json!({ "message": read_error_message(snapshot.get("rawOutput")) })
    } else {
        Value::Null
    };
    json!({
        "type": "tool_call",
        "callId": snapshot.get("toolCallId"),
        "name": kind.unwrap_or(title),
        "detail": tool_detail(snapshot, terminals),
        "metadata": strip_nulls(json!({ "kind": kind, "title": title })),
        "status": status,
        "error": error,
    })
}

fn read_record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

fn read_string(record: Option<&Map<String, Value>>, keys: &[&str]) -> Option<String> {
    let record = record?;
    keys.iter().find_map(|k| {
        record
            .get(*k)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    })
}

fn read_number(record: Option<&Map<String, Value>>, keys: &[&str]) -> Option<Value> {
    let record = record?;
    keys.iter()
        .find_map(|k| record.get(*k).filter(|v| v.is_number()).cloned())
}

fn read_error_message(value: Option<&Value>) -> String {
    if let Some(text) = value.and_then(Value::as_str) {
        return text.into();
    }
    read_string(read_record(value), &["message", "error"])
        .unwrap_or_else(|| "Tool call failed".into())
}

fn stringify(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string()),
    }
}

fn content_items(snapshot: &Value) -> &[Value] {
    snapshot
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// `extractToolText`.
pub fn tool_text(content: &[Value]) -> Option<String> {
    let parts: Vec<String> = content
        .iter()
        .filter(|item| str_at(item, "type") == Some("content"))
        .map(|item| content_block_text(item.get("content")))
        .filter(|t| !t.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// `mapToolDetail`.
pub fn tool_detail(snapshot: &Value, terminals: TerminalLookup) -> Value {
    let content = content_items(snapshot);
    let title = str_at(snapshot, "title").unwrap_or("").to_string();
    let first_location = snapshot
        .get("locations")
        .and_then(Value::as_array)
        .and_then(|l| l.first())
        .and_then(|l| str_at(l, "path"))
        .map(str::to_owned);
    let text = tool_text(content);
    let diff = content
        .iter()
        .find(|item| str_at(item, "type") == Some("diff"));
    let terminal = content
        .iter()
        .find(|item| str_at(item, "type") == Some("terminal"))
        .and_then(|item| str_at(item, "terminalId"))
        .and_then(terminals);
    let raw_input = read_record(snapshot.get("rawInput"));
    let raw_output = read_record(snapshot.get("rawOutput"));
    let kind = str_at(snapshot, "kind");
    let detail = match kind {
        Some("read") => json!({
            "type": "read",
            "filePath": first_location.or_else(|| read_string(raw_input, &["path", "filePath", "file"])).unwrap_or(title),
            "content": text.or_else(|| read_string(raw_output, &["content", "text"])),
            "offset": read_number(raw_input, &["offset", "line"]),
            "limit": read_number(raw_input, &["limit"]),
        }),
        Some("edit" | "delete") => {
            let old = diff
                .and_then(|d| d.get("oldText"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| read_string(raw_input, &["oldText", "oldString"]));
            let new = if kind == Some("delete") {
                Some(String::new())
            } else {
                diff.and_then(|d| str_at(d, "newText"))
                    .map(str::to_owned)
                    .or_else(|| read_string(raw_input, &["newText", "newString"]))
            };
            json!({
                "type": "edit",
                "filePath": first_location.or_else(|| read_string(raw_input, &["path", "filePath", "file"])).unwrap_or(title),
                "oldString": old,
                "newString": new,
                "unifiedDiff": text,
            })
        }
        Some("search") => json!({
            "type": "search",
            "query": read_string(raw_input, &["query", "pattern"]).unwrap_or(title),
            "toolName": "search",
            "content": text.or_else(|| read_string(raw_output, &["content", "text"])),
            "filePaths": snapshot.get("locations").and_then(Value::as_array).map(|l| {
                l.iter().filter_map(|x| x.get("path").cloned()).collect::<Vec<_>>()
            }),
        }),
        Some("execute") => {
            let (t_output, t_exit) = match terminal {
                Some((output, exit)) => (Some(output), exit.map(Value::from)),
                None => (None, None),
            };
            json!({
                "type": "shell",
                "command": shell_command(raw_input)
                    .or_else(|| read_string(raw_input, &["command"]))
                    .unwrap_or(title),
                "cwd": read_string(raw_input, &["cwd"]),
                "output": t_output.or(text).or_else(|| read_string(raw_output, &["output", "text"])),
                "exitCode": t_exit.or_else(|| read_number(raw_output, &["exitCode"])),
            })
        }
        Some("fetch") => json!({
            "type": "fetch",
            "url": read_string(raw_input, &["url"]).unwrap_or(title),
            "prompt": read_string(raw_input, &["prompt"]),
            "result": text.or_else(|| read_string(raw_output, &["result", "text", "content"])),
            "code": read_number(raw_output, &["status", "code"]),
        }),
        Some("think") => json!({
            "type": "plain_text", "label": title, "icon": "brain",
            "text": text.or_else(|| stringify(snapshot.get("rawOutput"))),
        }),
        Some("switch_mode") => json!({
            "type": "plain_text", "label": title, "icon": "sparkles",
            "text": text.or_else(|| stringify(snapshot.get("rawInput"))),
        }),
        _ => {
            if let Some((output, exit)) = terminal {
                json!({ "type": "shell", "command": title, "output": output, "exitCode": exit })
            } else if let Some(text) = text {
                json!({ "type": "plain_text", "label": title, "text": text, "icon": "wrench" })
            } else {
                return json!({
                    "type": "unknown",
                    "input": snapshot.get("rawInput").cloned().unwrap_or(Value::Null),
                    "output": snapshot.get("rawOutput").cloned().unwrap_or(Value::Null),
                });
            }
        }
    };
    strip_nulls(detail)
}

/// `buildShellCommand`.
fn shell_command(record: Option<&Map<String, Value>>) -> Option<String> {
    let command = read_string(record, &["command"])?;
    let args: Vec<&str> = record?
        .get("args")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    Some(if args.is_empty() {
        command
    } else {
        format!("{command} {}", args.join(" "))
    })
}

// ---------------------------------------------------------------------------
// Permissions.

fn option_behavior(option: &Value) -> &'static str {
    if str_at(option, "kind").unwrap_or("").starts_with("allow") {
        "allow"
    } else {
        "deny"
    }
}

/// `isACPChooserRequest`: several allow options of one kind are choices. Several `allow_always`
/// beside one `allow_once` are not: they are scopes of the same approval (Hermes: for the
/// session, always).
pub fn is_chooser(options: &[Value]) -> bool {
    let count = |kind: &str| {
        let of_kind = options.iter().filter(|o| str_at(o, "kind") == Some(kind));
        of_kind.count()
    };
    let once = count("allow_once");
    once > 1 || (once == 0 && count("allow_always") > 1)
}

/// `mapPermissionRequest`.
pub fn permission_request(
    provider: &str,
    request_id: &str,
    params: &Value,
    snapshot: &Value,
) -> Value {
    let tool_call = params.get("toolCall").cloned().unwrap_or(json!({}));
    let options: Vec<Value> = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let snapshot_title = str_at(snapshot, "title").unwrap_or("");
    let title = str_at(&tool_call, "title").unwrap_or(snapshot_title);
    let kind = str_at(snapshot, "kind");
    let chooser_text = is_chooser(&options)
        .then(|| {
            tool_call
                .get("content")
                .and_then(Value::as_array)
                .and_then(|c| tool_text(c))
        })
        .flatten();
    let detail = match chooser_text {
        Some(text) => {
            json!({ "type": "plain_text", "label": title, "text": text, "icon": "wrench" })
        }
        None => tool_detail(snapshot, &|_| None),
    };
    json!({
        "id": request_id,
        "provider": provider,
        "name": kind.unwrap_or(snapshot_title),
        "kind": if kind == Some("switch_mode") { "mode" } else { "tool" },
        "title": title,
        "detail": detail,
        "actions": options.iter().map(|o| json!({
            "id": o.get("optionId"),
            "label": o.get("name"),
            "behavior": option_behavior(o),
        })).collect::<Vec<_>>(),
        "metadata": {
            "toolCallId": tool_call.get("toolCallId"),
            "rawRequest": params,
            "options": options,
        },
    })
}

/// `selectPermissionOption`, returning the ACP `RequestPermissionResponse`.
pub fn permission_outcome(options: &[Value], response: &Value) -> Value {
    let behavior = str_at(response, "behavior").unwrap_or("deny");
    let selected = match str_at(response, "selectedActionId") {
        Some(action) => options
            .iter()
            .find(|o| str_at(o, "optionId") == Some(action))
            .filter(|o| option_behavior(o) == behavior),
        None => {
            let order: &[&str] = if behavior == "allow" {
                &["allow_once", "allow_always"]
            } else {
                &["reject_once", "reject_always"]
            };
            order
                .iter()
                .find_map(|k| options.iter().find(|o| str_at(o, "kind") == Some(k)))
        }
    };
    match selected.and_then(|o| o.get("optionId")) {
        Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
        None => cancelled_outcome(),
    }
}

fn cancelled_outcome() -> Value {
    json!({ "outcome": { "outcome": "cancelled" } })
}

// ---------------------------------------------------------------------------
// Modes and config options.

fn flatten_select_options(option: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    for choice in option
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if choice.get("value").is_some() {
            out.push(choice.clone());
        } else if let Some(group) = choice.get("options").and_then(Value::as_array) {
            out.extend(group.iter().map(|c| {
                let mut c = c.clone();
                if let (Some(obj), Some(id)) = (c.as_object_mut(), choice.get("group")) {
                    obj.insert("group".into(), id.clone());
                }
                c
            }));
        }
    }
    out
}

fn find_select_option<'a>(options: &'a [Value], category: &str) -> Option<&'a Value> {
    options
        .iter()
        .find(|o| str_at(o, "type") == Some("select") && str_at(o, "category") == Some(category))
}

fn current_config_value(options: &[Value], category: &str) -> Option<String> {
    find_select_option(options, category)
        .and_then(|o| str_at(o, "currentValue"))
        .map(str::to_owned)
}

/// `decorateModes`: an agent reports no icon or colour for its modes; the provider's own
/// definition has them.
fn decorate_modes(mut modes: Value, defined: &Value) -> Value {
    for mode in modes.as_array_mut().into_iter().flatten() {
        let known = defined.as_array().into_iter().flatten();
        let Some(known) = known.into_iter().find(|d| d["id"] == mode["id"]) else {
            continue;
        };
        for key in ["icon", "colorTier"] {
            if mode[key].is_null() {
                mode[key] = known[key].clone();
            }
        }
    }
    modes
}

/// The mode list and current mode a `mode` select config option exposes.
fn modes_from_config(options: &[Value]) -> (Option<Vec<Value>>, Option<String>) {
    let Some(option) = find_select_option(options, "mode") else {
        return (None, None);
    };
    let modes = flatten_select_options(option)
        .iter()
        .map(|c| {
            strip_nulls(json!({
                "id": c.get("value"),
                "label": c.get("name"),
                "description": c.get("description"),
            }))
        })
        .collect();
    (
        Some(modes),
        str_at(option, "currentValue").map(str::to_owned),
    )
}

fn copilot_allow_all_on(options: &[Value]) -> bool {
    options.iter().any(|o| {
        str_at(o, "type") == Some("select")
            && str_at(o, "id") == Some(COPILOT_ALLOW_ALL_CONFIG_ID)
            && str_at(o, "currentValue") == Some("on")
    })
}

/// `transformCopilotConfigOptions`.
fn copilot_config_options(options: Vec<Value>) -> Vec<Value> {
    let allow_all = copilot_allow_all_on(&options);
    options
        .into_iter()
        .map(|mut option| {
            if str_at(&option, "type") != Some("select")
                || str_at(&option, "category") != Some("mode")
            {
                return option;
            }
            let mut choices: Vec<Value> = flatten_select_options(&option)
                .into_iter()
                .filter(|c| {
                    !matches!(
                        str_at(c, "value"),
                        Some(COPILOT_AUTOPILOT_MODE_ID | COPILOT_ALLOW_ALL_MODE_ID)
                    )
                })
                .collect();
            choices.push(json!({ "value": COPILOT_ALLOW_ALL_MODE_ID, "name": "Allow All",
                "description": "Automatically approves all Copilot tool, path, and URL requests." }));
            let current = if allow_all {
                COPILOT_ALLOW_ALL_MODE_ID.to_string()
            } else {
                match str_at(&option, "currentValue") {
                    Some(COPILOT_AUTOPILOT_MODE_ID) | None => COPILOT_AGENT_MODE_ID.into(),
                    Some(v) => v.into(),
                }
            };
            option["options"] = json!(choices);
            option["currentValue"] = json!(current);
            option
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Terminals (`createTerminal` and friends).

struct TerminalEntry {
    output: Mutex<(String, bool)>,
    limit: Option<usize>,
    exit: watch::Receiver<Option<Value>>,
    kill: Arc<Notify>,
}

#[derive(Clone, Default)]
struct Terminals(Arc<Mutex<HashMap<String, Arc<TerminalEntry>>>>);

impl Terminals {
    fn get(&self, id: &str) -> Result<Arc<TerminalEntry>, String> {
        self.0
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Unknown terminal '{id}'"))
    }

    fn lookup(&self, id: &str) -> Option<(String, Option<i64>)> {
        let entry = self.0.lock().unwrap().get(id).cloned()?;
        let output = entry.output.lock().unwrap().0.clone();
        let exit = entry
            .exit
            .borrow()
            .as_ref()
            .and_then(|e| e.get("exitCode"))
            .and_then(Value::as_i64);
        Some((output, exit))
    }

    fn create(&self, params: &Value, default_cwd: &str) -> Result<Value, String> {
        let command = str_at(params, "command").ok_or("terminal/create needs a command")?;
        let args: Vec<String> = params
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        // `resolveTerminalCommand`: one string with whitespace runs in a shell.
        let mut cmd = if args.is_empty() && command.trim().contains(char::is_whitespace) {
            let mut c = crate::command::hidden(if cfg!(windows) { "cmd" } else { "sh" });
            c.args(if cfg!(windows) {
                ["/C", command]
            } else {
                ["-c", command]
            });
            c
        } else {
            let mut c = crate::command::tool(command);
            crate::command::args(&mut c, &args);
            c
        };
        cmd.current_dir(str_at(params, "cwd").unwrap_or(default_cwd))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        for var in params
            .get("env")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let (Some(k), Some(v)) = (str_at(var, "name"), str_at(var, "value")) {
                cmd.env(k, v);
            }
        }
        let (exit_tx, exit_rx) = watch::channel(None);
        let entry = Arc::new(TerminalEntry {
            output: Mutex::new((String::new(), false)),
            limit: params
                .get("outputByteLimit")
                .and_then(Value::as_u64)
                .map(|n| n as usize),
            exit: exit_rx,
            kill: Arc::new(Notify::new()),
        });
        let id = uuid::Uuid::new_v4().to_string();
        crate::resources::cap_builds(&mut cmd);
        match crate::resources::spawn_low(cmd, |mut cmd| cmd.spawn()) {
            Err(error) => {
                entry.append(&format!("{error}\n"));
                let _ = exit_tx.send(Some(json!({ "exitCode": null, "signal": null })));
            }
            Ok(mut child) => {
                let pipes: Vec<Box<dyn tokio::io::AsyncRead + Unpin + Send>> = vec![
                    Box::new(child.stdout.take().expect("piped")),
                    Box::new(child.stderr.take().expect("piped")),
                ];
                let mut readers = Vec::new();
                for mut pipe in pipes {
                    let entry = entry.clone();
                    readers.push(tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        while let Ok(n) = pipe.read(&mut buf).await {
                            if n == 0 {
                                break;
                            }
                            entry.append(&String::from_utf8_lossy(&buf[..n]));
                        }
                    }));
                }
                let kill = entry.kill.clone();
                tokio::spawn(async move {
                    let status = tokio::select! {
                        status = child.wait() => status,
                        _ = kill.notified() => {
                            let _ = child.start_kill();
                            child.wait().await
                        }
                    };
                    for reader in readers {
                        let _ = reader.await;
                    }
                    let exit = match status {
                        Ok(status) => {
                            json!({ "exitCode": status.code(), "signal": signal_name(&status) })
                        }
                        Err(_) => json!({ "exitCode": null, "signal": null }),
                    };
                    let _ = exit_tx.send(Some(exit));
                });
            }
        }
        self.0.lock().unwrap().insert(id.clone(), entry);
        Ok(json!({ "terminalId": id }))
    }
}

#[cfg(unix)]
fn signal_name(status: &std::process::ExitStatus) -> Value {
    use std::os::unix::process::ExitStatusExt;
    match status.signal() {
        Some(9) => json!("SIGKILL"),
        Some(15) => json!("SIGTERM"),
        Some(2) => json!("SIGINT"),
        Some(n) => json!(format!("SIG{n}")),
        None => Value::Null,
    }
}

#[cfg(not(unix))]
fn signal_name(_status: &std::process::ExitStatus) -> Value {
    Value::Null
}

impl TerminalEntry {
    /// `appendTerminalOutput`: keeps the last `outputByteLimit` bytes.
    fn append(&self, chunk: &str) {
        let mut guard = self.output.lock().unwrap();
        guard.0.push_str(chunk);
        if let Some(limit) = self.limit.filter(|l| *l > 0) {
            if guard.0.len() > limit {
                let mut cut = guard.0.len() - limit;
                while !guard.0.is_char_boundary(cut) {
                    cut += 1;
                }
                guard.0.drain(..cut);
                guard.1 = true;
            }
        }
    }

    async fn wait(&self) -> Value {
        let mut exit = self.exit.clone();
        let result = match exit.wait_for(Option::is_some).await {
            Ok(v) => v.clone().unwrap_or(Value::Null),
            Err(_) => json!({ "exitCode": null, "signal": null }),
        };
        result
    }

    async fn kill(&self) {
        if self.exit.borrow().is_none() {
            self.kill.notify_one();
            let _ = tokio::time::timeout(Duration::from_secs(4), self.wait()).await;
        }
    }
}

/// Serves one client-side method the agent calls (`fs/*`, `terminal/*`).
async fn serve_client_request(
    terminals: &Terminals,
    cwd: &str,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    match method {
        "fs/read_text_file" => {
            let path = str_at(params, "path").ok_or("path is required")?;
            let raw = tokio::fs::read_to_string(path)
                .await
                .map_err(|e| e.to_string())?;
            let line = params.get("line").and_then(Value::as_u64);
            let limit = params.get("limit").and_then(Value::as_u64);
            if line.unwrap_or(0) == 0 && limit.unwrap_or(0) == 0 {
                return Ok(json!({ "content": raw }));
            }
            let start = line.unwrap_or(1).saturating_sub(1) as usize;
            let lines = raw.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
            let picked: Vec<&str> = match limit.filter(|l| *l > 0) {
                Some(limit) => lines.skip(start).take(limit as usize).collect(),
                None => lines.skip(start).collect(),
            };
            Ok(json!({ "content": picked.join("\n") }))
        }
        "fs/write_text_file" => {
            let path = str_at(params, "path").ok_or("path is required")?;
            let content = str_at(params, "content").unwrap_or("");
            if let Some(dir) = std::path::Path::new(path).parent() {
                tokio::fs::create_dir_all(dir)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            tokio::fs::write(path, content)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({}))
        }
        "terminal/create" => terminals.create(params, cwd),
        "terminal/output" => {
            let entry = terminals.get(str_at(params, "terminalId").unwrap_or(""))?;
            let (output, truncated) = entry.output.lock().unwrap().clone();
            let exit = entry.exit.borrow().clone();
            Ok(strip_nulls(
                json!({ "output": output, "truncated": truncated, "exitStatus": exit }),
            ))
        }
        "terminal/wait_for_exit" => {
            let entry = terminals.get(str_at(params, "terminalId").unwrap_or(""))?;
            Ok(entry.wait().await)
        }
        "terminal/kill" => {
            let entry = terminals.get(str_at(params, "terminalId").unwrap_or(""))?;
            entry.kill().await;
            Ok(json!({}))
        }
        "terminal/release" => {
            let id = str_at(params, "terminalId").unwrap_or("");
            let entry = terminals.get(id)?;
            entry.kill().await;
            terminals.0.lock().unwrap().remove(id);
            Ok(json!({}))
        }
        other => Err(format!("Method not found: {other}")),
    }
}

// ---------------------------------------------------------------------------
// Process and session lifecycle.

/// The timeline items of a replayed conversation: chunks joined, each tool call once.
fn replayed_items(mut translator: Translator, updates: impl Iterator<Item = Value>) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    let mut calls: HashMap<String, usize> = HashMap::new();
    let none = |_: &str| None;
    for update in updates {
        let new = if str_at(&update, "sessionUpdate") == Some("user_message_chunk") {
            translator.fallback_message_id = None;
            let text = content_block_text(update.get("content"));
            if text.is_empty() {
                continue;
            }
            let mut item = json!({ "type": "user_message", "text": text });
            if let Some(id) = str_at(&update, "messageId") {
                item["messageId"] = json!(id);
            }
            vec![item]
        } else {
            let events = translator.translate(&update, &none).into_iter();
            events
                .filter(|e| e["type"] == "timeline")
                .map(|mut e| e["item"].take())
                .collect()
        };
        for item in new {
            if item["type"] == "tool_call" {
                let call = str_at(&item, "callId").unwrap_or("").to_string();
                match calls.get(&call) {
                    Some(at) => items[*at] = item,
                    None => {
                        calls.insert(call, items.len());
                        items.push(item);
                    }
                }
                continue;
            }
            let streamed = matches!(
                str_at(&item, "type"),
                Some("user_message" | "assistant_message" | "reasoning")
            );
            match items.last_mut() {
                Some(last)
                    if streamed
                        && last["type"] == item["type"]
                        && last["messageId"] == item["messageId"] =>
                {
                    let joined = [&last["text"], &item["text"]].map(|t| t.as_str().unwrap_or(""));
                    last["text"] = json!(joined.concat());
                }
                _ => items.push(item),
            }
        }
    }
    items
}

/// How the agent reopens an earlier session, when it can.
fn reopen_method(caps: &Value) -> Option<&'static str> {
    if caps.get("loadSession").and_then(Value::as_bool) == Some(true) {
        return Some("session/load");
    }
    caps.pointer("/sessionCapabilities/resume")
        .is_some_and(|r| !r.is_null() && r != &json!(false))
        .then_some("session/resume")
}

impl Inner {
    fn client_capabilities(&self) -> Value {
        let mut caps = self.cfg.client_capabilities.clone();
        if let Some(meta) = &self.cfg.client_meta {
            caps["_meta"] = meta.clone();
        }
        caps
    }

    /// Spawns the agent, initializes it and opens (or reopens) the session.
    /// Returns the session and whether its id is new to the manager.
    async fn open_session(&self, input: &TurnInput) -> Result<(Arc<Session>, bool), String> {
        let mcp = if self.cfg.capabilities["supportsMcpServers"] == true {
            acp_mcp_servers(input.mcp_servers.as_ref())
        } else {
            Vec::new()
        };
        let (session, fresh, _) = self
            .new_session(
                &input.cwd,
                mcp,
                input.resume_id(),
                &input.provider_account_id,
                input.agent_env(),
            )
            .await?;
        session
            .auto_accept
            .store(auto_accept_enabled(&input.config), Ordering::Relaxed);
        Ok((session, fresh))
    }

    /// Spawns and initializes the agent. Returns what it sends and its `agentCapabilities`.
    async fn connect(
        &self,
        cwd: &str,
        account: &Account,
        agent_env: Vec<(String, String)>,
    ) -> Result<(Arc<RpcProcess>, mpsc::UnboundedReceiver<Incoming>, Value), String> {
        let (command, args) = self
            .cfg
            .command
            .split_first()
            .ok_or_else(|| format!("{} has no command", self.cfg.id))?;
        let home = self.cfg.frogg_home.as_deref();
        let account = super::provider_rpc::account_env(home, &self.cfg.id, account)?;
        let launch = Launch {
            command: command.clone(),
            args: args.to_vec(),
            cwd: cwd.into(),
            // The provider's own env setting wins over the account.
            env: [
                account,
                self.cfg.env.clone(),
                self.cfg.session_env(agent_env),
            ]
            .concat(),
            tagged: true,
            own: false,
        };
        let (rpc, incoming) = RpcProcess::spawn_agent(&launch).map_err(|e| {
            if !std::path::Path::new(cwd).is_dir() {
                format!(
                    "failed to start {}: folder '{cwd}' does not exist",
                    self.cfg.id
                )
            } else if e.kind() == std::io::ErrorKind::NotFound {
                format!("{} command '{command}' not found", self.cfg.id)
            } else {
                format!("failed to start {}: {e}", self.cfg.id)
            }
        })?;
        let init = rpc
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "clientCapabilities": self.client_capabilities(),
                    "clientInfo": { "name": "Frogg", "version": env!("CARGO_PKG_VERSION") },
                }),
                Some(INIT_TIMEOUT),
            )
            .await;
        let init = match init {
            Ok(init) => init,
            Err(error) => {
                rpc.kill().await;
                return Err(error);
            }
        };
        let caps = init
            .get("agentCapabilities")
            .cloned()
            .unwrap_or(Value::Null);
        Ok((rpc, incoming, caps))
    }

    /// `listImportableSessions`: `session/list`, page by page, when the agent has it.
    async fn importable_sessions(
        self: Arc<Self>,
        cwd: Option<String>,
        limit: usize,
    ) -> Result<Value, String> {
        let home = super::user_home();
        let (rpc, _incoming, caps) = self
            .connect(cwd.as_deref().unwrap_or(&home), &None, Vec::new())
            .await?;
        let lists = caps.pointer("/sessionCapabilities/list");
        let mut sessions = Vec::new();
        let mut cursor = Value::Null;
        while lists.is_some_and(|l| !l.is_null() && *l != json!(false)) {
            let mut params = json!({});
            if !cursor.is_null() {
                params["cursor"] = cursor.clone();
            }
            if let Some(cwd) = &cwd {
                params["cwd"] = json!(cwd);
            }
            let page = rpc
                .request("session/list", params, Some(INIT_TIMEOUT))
                .await;
            let page = match page {
                Ok(page) => page,
                Err(error) => {
                    rpc.kill().await;
                    return Err(error);
                }
            };
            let rows = page["sessions"].as_array().into_iter().flatten();
            sessions.extend(rows.filter_map(|s| {
                let at = str_at(s, "updatedAt").and_then(crate::push::time::parse_iso_ms);
                Some(json!({
                    "providerHandleId": str_at(s, "sessionId")?,
                    "cwd": str_at(s, "cwd")?,
                    "title": str_at(s, "title"),
                    "lastActivityMs": at.unwrap_or(0),
                }))
            }));
            let next = page["nextCursor"].clone();
            if str_at(&page, "nextCursor").is_none_or(str::is_empty)
                || next == cursor
                || sessions.len() >= limit
            {
                break;
            }
            cursor = next;
        }
        rpc.kill().await;
        sessions.truncate(limit);
        Ok(json!(sessions))
    }

    /// The conversation as the agent replays it on `session/load` (`replayingHistory`). Empty
    /// for an agent that cannot, and for an agent that has had no session yet.
    async fn load_history(self: Arc<Self>, persistence: Value) -> Result<Vec<Value>, String> {
        let stored = str_at(&persistence, "sessionId").unwrap_or("");
        let id = super::provider::resume_id(Some(&persistence), stored).to_string();
        if id.is_empty() {
            return Ok(Vec::new());
        }
        let cwd = persistence
            .pointer("/metadata/cwd")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (rpc, mut incoming, caps) = self
            .connect(cwd, &handle_account(&persistence), Vec::new())
            .await?;
        if reopen_method(&caps) != Some("session/load") {
            rpc.kill().await;
            return Ok(Vec::new());
        }
        let params = json!({ "sessionId": id, "cwd": cwd, "mcpServers": [] });
        let loaded = rpc
            .request("session/load", params, Some(INIT_TIMEOUT))
            .await;
        rpc.kill().await;
        loaded.map_err(|e| format!("Failed to load the {} session: {e}", self.cfg.id))?;
        // Replayed before the answer, so all of it is here.
        let updates = std::iter::from_fn(|| incoming.try_recv().ok()).filter_map(|m| match m {
            Incoming::Notification { method, params }
                if method == "session/update" && str_at(&params, "sessionId") == Some(&id) =>
            {
                params.get("update").cloned()
            }
            _ => None,
        });
        Ok(replayed_items(
            Translator::new(&self.cfg.id, self.cfg.copilot),
            updates,
        ))
    }

    /// Connects, then reopens `resume_id`, or opens a new
    /// session when it is empty. Returns the session, whether its id
    /// differs from `resume_id`, and the session response.
    async fn new_session(
        &self,
        cwd: &str,
        mcp: Vec<Value>,
        resume_id: &str,
        account: &Account,
        agent_env: Vec<(String, String)>,
    ) -> Result<(Arc<Session>, bool, Value), String> {
        let (rpc, mut incoming, caps) = self.connect(cwd, account, agent_env).await?;
        let mut translator = Translator::new(&self.cfg.id, self.cfg.copilot);
        // cwd and mcpServers must be present even when empty (see TS).
        let base = json!({ "cwd": cwd, "mcpServers": mcp });

        // A stored id from an earlier ACP session: reopen it.
        let mut reopened = None;
        if !resume_id.is_empty() {
            let mut params = base.clone();
            params["sessionId"] = json!(resume_id);
            // session/load replays history as session/update; the manager
            // already has the timeline, so the replay is dropped.
            let result = match reopen_method(&caps) {
                Some(method) => rpc
                    .request(method, params, Some(INIT_TIMEOUT))
                    .await
                    .map_err(|e| format!("Failed to resume {} session: {e}", self.cfg.id)),
                None => Err(format!(
                    "{} does not support ACP session resume",
                    self.cfg.id
                )),
            };
            while incoming.try_recv().is_ok() {}
            match result {
                Ok(response) => reopened = Some(response),
                Err(error) => {
                    rpc.kill().await;
                    return Err(error);
                }
            }
        }
        let (acp_id, response, fresh) = match reopened {
            Some(response) => (resume_id.to_string(), response, false),
            None => {
                let response = match rpc.request("session/new", base, Some(INIT_TIMEOUT)).await {
                    Ok(r) => r,
                    Err(error) => {
                        rpc.kill().await;
                        return Err(error);
                    }
                };
                let Some(id) = str_at(&response, "sessionId").map(str::to_owned) else {
                    rpc.kill().await;
                    return Err("ACP session did not expose a session id".into());
                };
                (id, response, true)
            }
        };
        translator.apply_session_state(&response);
        let session = Arc::new(Session {
            rpc,
            incoming: Arc::new(tokio::sync::Mutex::new(incoming)),
            turns: watch::channel(0).0,
            watched: AtomicBool::new(false),
            acp_id: acp_id.clone(),
            cwd: cwd.to_string(),
            state: Mutex::new(translator),
            terminals: Terminals::default(),
            caps,
            auto_accept: AtomicBool::new(false),
        });
        // Updates sent with the response (commands, modes) are queued already.
        self.drain_idle(&session).await;
        Ok((session, fresh || acp_id != resume_id, response))
    }

    /// Handles what the agent sent outside a turn: updates are applied to the
    /// session state (their timeline events dropped), client requests are
    /// served and permission requests declined. No-op while a turn reads.
    async fn drain_idle(&self, session: &Session) {
        let Ok(mut incoming) = session.incoming.try_lock() else {
            return;
        };
        while let Ok(message) = incoming.try_recv() {
            self.idle_message(session, message).await;
        }
    }

    async fn idle_message(&self, session: &Session, message: Incoming) {
        match message {
            Incoming::Notification { method, params } => {
                let terminals = session.terminals.clone();
                let lookup = move |id: &str| terminals.lookup(id);
                self.on_notification(session, &method, &params, &lookup);
            }
            Incoming::Request { id, method, params } => {
                let (out, _) = mpsc::channel(1);
                self.on_request(session, &out, id, &method, params).await;
            }
            Incoming::Exit { .. } => {}
        }
    }

    /// The commands a session published; waits for the first batch when the
    /// agent publishes it late (`listCommands`).
    async fn session_commands(&self, session: &Session) -> Value {
        if session.watched.load(Ordering::Relaxed) {
            let deadline =
                tokio::time::Instant::now() + self.cfg.wait_for_commands.unwrap_or_default();
            while !session.state.lock().unwrap().commands_ready
                && !session.rpc.exited()
                && tokio::time::Instant::now() < deadline
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        } else if let Ok(mut incoming) = session.incoming.try_lock() {
            while let Ok(message) = incoming.try_recv() {
                self.idle_message(session, message).await;
            }
            if let Some(wait) = self.cfg.wait_for_commands {
                let deadline = tokio::time::Instant::now() + wait;
                while !session.state.lock().unwrap().commands_ready {
                    match tokio::time::timeout_at(deadline, incoming.recv()).await {
                        Ok(Some(Incoming::Exit { .. })) | Ok(None) | Err(_) => break,
                        Ok(Some(message)) => self.idle_message(session, message).await,
                    }
                }
            }
        }
        json!(session.state.lock().unwrap().commands)
    }

    /// A throwaway session for catalog and draft queries (`PROBE_ENV` session).
    async fn probe(&self, cwd: &str, account: &Account) -> Result<(Arc<Session>, Value), String> {
        let (session, _, response) = self
            .new_session(cwd, Vec::new(), "", account, Vec::new())
            .await?;
        Ok((session, response))
    }

    async fn list_commands(
        self: Arc<Self>,
        agent_id: Option<String>,
        cwd: String,
        config: Value,
    ) -> Result<Value, String> {
        let live = agent_id
            .as_ref()
            .and_then(|id| self.sessions.lock().unwrap().get(id).cloned());
        if let Some(session) = live {
            return Ok(self.session_commands(&session).await);
        }
        // `listDraftCommands`: a draft without a model lists nothing.
        let has_model = config
            .get("model")
            .and_then(Value::as_str)
            .is_some_and(|m| !m.is_empty());
        if agent_id.is_none() && !has_model {
            return Ok(json!([]));
        }
        let (session, _) = self.probe(&cwd, &handle_account(&config)).await?;
        let commands = self.session_commands(&session).await;
        session.shutdown().await;
        Ok(commands)
    }

    /// `fetchCatalog`: the models a fresh session offers. Its modes are kept for
    /// [`Provider::modes`].
    async fn models(self: Arc<Self>, cwd: String) -> Result<Value, String> {
        let (session, response) = self.probe(&cwd, &None).await?;
        *self.probed_modes.lock().unwrap() = session.reported_modes();
        let options = session.state.lock().unwrap().config_options.clone();
        let mut models = derive_models(&self.cfg.id, response.get("models"), &options);
        if self.cfg.levels_per_model {
            self.resolve_levels(&session, &options, &mut models).await;
        }
        session.shutdown().await;
        Ok(models)
    }

    /// `resolveKimiCatalogModels`: each model's own effort levels. A model that cannot be
    /// chosen keeps what the session began with.
    async fn resolve_levels(&self, session: &Session, options: &[Value], models: &mut Value) {
        let Some(models) = models.as_array_mut().filter(|m| m.len() > 1) else {
            return;
        };
        let Some(picker) = find_select_option(options, "model") else {
            return;
        };
        if find_select_option(options, "thought_level").is_none() {
            return;
        }
        for model in models {
            let request = json!({ "sessionId": session.acp_id, "configId": picker["id"],
                "value": model["id"] });
            let answer = session
                .rpc
                .request("session/set_config_option", request, Some(INIT_TIMEOUT))
                .await;
            let answer = match answer {
                Ok(answer) => answer,
                Err(error) => {
                    tracing::warn!(provider = %self.cfg.id, model = %model["id"], %error,
                        "could not read a model's effort levels");
                    continue;
                }
            };
            let options = answer.get("configOptions").and_then(Value::as_array);
            let levels = selector_options(options.map_or(&[], Vec::as_slice), "thought_level");
            let Some(model) = model.as_object_mut() else {
                continue;
            };
            model.remove("thinkingOptions");
            model.remove("defaultThinkingOptionId");
            if let Some(level) = levels.iter().find(|l| l["isDefault"] == true) {
                model.insert("defaultThinkingOptionId".into(), level["id"].clone());
            }
            if !levels.is_empty() {
                model.insert("thinkingOptions".into(), json!(levels));
            }
        }
    }

    /// `listFeatures`: Auto Accept, then what a session in this folder offers.
    async fn draft_features(self: Arc<Self>, cwd: String, config: Value) -> Result<Value, String> {
        let mut options = Vec::new();
        if self.cfg.feature.is_some() {
            let (session, _) = self.probe(&cwd, &handle_account(&config)).await?;
            options = session.state.lock().unwrap().config_options.clone();
            session.shutdown().await;
        }
        Ok(self.features(&options, &config))
    }

    fn features(&self, options: &[Value], config: &Value) -> Value {
        let auto_accept = features::auto_accept_feature("ACP", auto_accept_enabled(config));
        let own = self.cfg.feature.and_then(|f| f.describe(options, config));
        json!(std::iter::once(auto_accept).chain(own).collect::<Vec<_>>())
    }

    fn session_options(&self, agent_id: &str) -> Option<Vec<Value>> {
        let session = self.sessions.lock().unwrap().get(agent_id).cloned()?;
        let options = session.state.lock().unwrap().config_options.clone();
        Some(options)
    }

    async fn close(&self, agent_id: &str) {
        let session = self.sessions.lock().unwrap().remove(agent_id);
        if let Some(session) = session {
            session.shutdown().await;
        }
    }

    /// Sets the select config option `find` picks to `value` unless it has it already.
    async fn write_option(
        &self,
        session: &Session,
        name: &str,
        find: impl Fn(&Value) -> bool,
        value: &str,
    ) {
        let option = {
            let state = session.state.lock().unwrap();
            let mut options = state.config_options.iter();
            options
                .find(|o| str_at(o, "type") == Some("select") && find(o))
                .cloned()
        };
        let result = match &option {
            Some(option) if str_at(option, "currentValue") == Some(value) => return,
            Some(option) => {
                session
                    .rpc
                    .request(
                        "session/set_config_option",
                        json!({ "sessionId": session.acp_id, "configId": option["id"], "value": value }),
                        Some(INIT_TIMEOUT),
                    )
                    .await
            }
            None => Err("the agent does not offer it".into()),
        };
        match result {
            Ok(response) => {
                let mut state = session.state.lock().unwrap();
                if let Some(options) = response.get("configOptions").and_then(Value::as_array) {
                    state.set_config_options(options.clone());
                } else if let Some(option) = state.config_options.iter_mut().find(|o| find(o)) {
                    option["currentValue"] = json!(value);
                }
            }
            Err(error) => {
                tracing::warn!(provider = %self.cfg.id, option = name, value, %error, "ACP option not applied")
            }
        }
    }

    /// Applies the configured mode, model, thinking level and features before a prompt
    /// (`applyConfiguredOverrides`, `setModeWithSelection`, `setModelWithSelection`). A mode
    /// that cannot be set is an error: the agent would work with permissions nobody chose.
    async fn apply_overrides(
        &self,
        session: &Session,
        input: &TurnInput,
    ) -> Result<Vec<Value>, String> {
        let mut events = Vec::new();
        let acp = &session.acp_id;
        if let Some(mode) = input.mode_id.as_deref() {
            let (current, has_modes, known, config) = {
                let s = session.state.lock().unwrap();
                (
                    s.current_mode.clone(),
                    s.modes_from_state,
                    s.available_modes
                        .iter()
                        .any(|m| str_at(m, "id") == Some(mode)),
                    find_select_option(&s.config_options, "mode").cloned(),
                )
            };
            if current.as_deref() != Some(mode) {
                match self
                    .write_mode(session, mode, current.as_deref(), has_modes, known, config)
                    .await
                {
                    Ok(Some(event)) => events.push(event),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(provider = %self.cfg.id, mode, %error, "ACP mode switch failed");
                        return Err(format!("Could not switch to mode '{mode}': {error}"));
                    }
                }
            }
        }
        if let Some(model) = input.model.as_deref() {
            let (current, listed, option) = {
                let s = session.state.lock().unwrap();
                (
                    s.current_model.clone(),
                    s.available_models.iter().any(|m| m == model),
                    find_select_option(&s.config_options, "model").cloned(),
                )
            };
            if current.as_deref() != Some(model) {
                let result = if listed {
                    session
                        .rpc
                        .request(
                            "session/set_model",
                            json!({ "sessionId": acp, "modelId": model }),
                            Some(INIT_TIMEOUT),
                        )
                        .await
                        .map(|_| None)
                } else if let Some(option) = option.filter(|o| {
                    flatten_select_options(o)
                        .iter()
                        .any(|c| str_at(c, "value") == Some(model))
                }) {
                    session
                        .rpc
                        .request(
                            "session/set_config_option",
                            json!({ "sessionId": acp, "configId": option.get("id"), "value": model }),
                            Some(INIT_TIMEOUT),
                        )
                        .await
                        .map(Some)
                } else {
                    Err(format!("model '{model}' is not offered"))
                };
                match result {
                    Ok(response) => {
                        let mut s = session.state.lock().unwrap();
                        s.current_model = Some(model.into());
                        if let Some(options) = response
                            .as_ref()
                            .and_then(|r| r.get("configOptions"))
                            .and_then(Value::as_array)
                        {
                            s.set_config_options(options.clone());
                            if let Some(m) = current_config_value(&s.config_options, "model") {
                                s.current_model = Some(m);
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(provider = %self.cfg.id, model, %error, "ACP model switch failed")
                    }
                }
            }
        }
        // After the model, which can change the levels on offer.
        if let Some(level) = input
            .thinking_option_id
            .as_deref()
            .filter(|l| !l.is_empty())
        {
            let find = |o: &Value| str_at(o, "category") == Some("thought_level");
            self.write_option(session, "thinking", find, level).await;
        }
        if let Some(feature) = self.cfg.feature {
            let stored = input.config.get("featureValues");
            let value = stored.and_then(|f| f.get(feature.id));
            if let Some(value) = value.and_then(ConfigFeature::choice) {
                self.write_option(session, feature.id, |o| feature.is(o), value)
                    .await;
            }
        }
        Ok(events)
    }

    async fn write_mode(
        &self,
        session: &Session,
        mode: &str,
        current: Option<&str>,
        has_modes: bool,
        known: bool,
        config: Option<Value>,
    ) -> Result<Option<Value>, String> {
        let acp = &session.acp_id;
        let rpc = &session.rpc;
        let set_config = |config_id: Value, value: &str| {
            rpc.request(
                "session/set_config_option",
                json!({ "sessionId": acp, "configId": config_id, "value": value }),
                Some(INIT_TIMEOUT),
            )
        };
        let apply_options = |response: &Value| {
            if let Some(options) = response.get("configOptions").and_then(Value::as_array) {
                session
                    .state
                    .lock()
                    .unwrap()
                    .set_config_options(options.clone());
            }
        };
        if self.cfg.copilot {
            // `writeCopilotProviderMode` / `beforeCopilotModeWriter`.
            if mode == COPILOT_ALLOW_ALL_MODE_ID || mode == COPILOT_AUTOPILOT_MODE_ID {
                let response = set_config(json!(COPILOT_ALLOW_ALL_CONFIG_ID), "on").await?;
                apply_options(&response);
                return Ok(Some(
                    self.set_current_mode(session, COPILOT_ALLOW_ALL_MODE_ID),
                ));
            }
            if current == Some(COPILOT_ALLOW_ALL_MODE_ID) {
                let response = set_config(json!(COPILOT_ALLOW_ALL_CONFIG_ID), "off").await?;
                apply_options(&response);
            }
        }
        if has_modes {
            if !known {
                return Err(format!("'{mode}' is not a valid {} mode", self.cfg.id));
            }
            rpc.request(
                "session/set_mode",
                json!({ "sessionId": acp, "modeId": mode }),
                Some(INIT_TIMEOUT),
            )
            .await?;
            return Ok(Some(self.set_current_mode(session, mode)));
        }
        let option =
            config.ok_or_else(|| format!("{} does not expose ACP mode switching", self.cfg.id))?;
        if !flatten_select_options(&option)
            .iter()
            .any(|c| str_at(c, "value") == Some(mode))
        {
            return Err(format!(
                "'{mode}' is not a valid {} mode config option",
                self.cfg.id
            ));
        }
        let response = set_config(option.get("id").cloned().unwrap_or(Value::Null), mode).await?;
        apply_options(&response);
        let canonical = {
            let s = session.state.lock().unwrap();
            current_config_value(&s.config_options, "mode").unwrap_or_else(|| mode.into())
        };
        Ok(Some(self.set_current_mode(session, &canonical)))
    }

    fn set_current_mode(&self, session: &Session, mode: &str) -> Value {
        let mut s = session.state.lock().unwrap();
        s.current_mode = Some(mode.into());
        if !s.modes_from_state {
            if let (Some(modes), _) = modes_from_config(&s.config_options) {
                s.available_modes = modes;
            }
        }
        s.mode_changed()
    }
}

/// Resolves once `cancel` flips to true.
async fn until_canceled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await.map(|_| ());
}

impl Provider for AcpProvider {
    fn id(&self) -> &str {
        &self.inner.cfg.id
    }

    fn can_reopen(&self, agent_id: &str) -> bool {
        let sessions = self.inner.sessions.lock().unwrap();
        sessions
            .get(agent_id)
            .is_none_or(|s| reopen_method(&s.caps).is_some())
    }

    fn launch_command(&self) -> Option<String> {
        self.inner.cfg.command.first().cloned()
    }
    fn available(&self) -> bool {
        self.inner
            .cfg
            .command
            .first()
            .is_some_and(|c| super::provider::on_path(c))
    }

    fn capabilities(&self) -> Value {
        self.inner.cfg.capabilities.clone()
    }

    fn modes(&self) -> Value {
        let probed = self.inner.probed_modes.lock().unwrap().clone();
        let defined = &self.inner.cfg.modes;
        probed.map_or_else(|| defined.clone(), |modes| decorate_modes(modes, defined))
    }

    fn knows_modes(&self) -> bool {
        self.inner.probed_modes.lock().unwrap().is_some()
    }

    fn session_modes(&self, agent_id: &str) -> Option<Value> {
        let session = self.inner.sessions.lock().unwrap().get(agent_id).cloned()?;
        let modes = session.reported_modes()?;
        Some(decorate_modes(modes, &self.inner.cfg.modes))
    }

    fn features(&self, agent_id: &str, config: &Value) -> Option<Value> {
        let options = self.inner.session_options(agent_id).unwrap_or_default();
        Some(self.inner.features(&options, config))
    }

    /// `setFeature`.
    fn check_feature(&self, _config: &Value, id: &str, value: &Value) -> Result<(), String> {
        if id == features::AUTO_ACCEPT {
            return Ok(());
        }
        if self.inner.cfg.feature.is_none_or(|f| f.id != id) {
            return Err(format!("Unknown {} feature: {id}", self.id()));
        }
        ConfigFeature::choice(value)
            .map(|_| ())
            .ok_or_else(|| "ACP feature value must be a string".into())
    }

    /// Auto Accept counts from the next permission prompt on. The rest is sent before the next
    /// prompt, but a feature the session does not offer is refused now.
    fn configure(&self, agent_id: &str, changes: Value) -> BoxValue {
        let refused = self.inner.cfg.feature.and_then(|feature| {
            let value = changes.get("featureValues")?.get(feature.id)?;
            let value = ConfigFeature::choice(value)?;
            let options = self.inner.session_options(agent_id)?;
            let Some(option) = options.iter().find(|o| feature.is(o)) else {
                return Some(format!(
                    "{} does not expose ACP feature '{}'",
                    self.id(),
                    feature.id
                ));
            };
            let known = flatten_select_options(option);
            (!known.iter().any(|c| str_at(c, "value") == Some(value))).then(|| {
                format!(
                    "{} feature '{}' does not include option '{value}'",
                    self.id(),
                    feature.id
                )
            })
        });
        if let Some(error) = refused {
            return Box::pin(async { Err(error) });
        }
        if let Some(on) = features::auto_accept(&changes) {
            if let Some(session) = self.inner.sessions.lock().unwrap().get(agent_id) {
                session.auto_accept.store(on, Ordering::Relaxed);
            }
        }
        Box::pin(async { Ok(Value::Null) })
    }

    fn draft_features(&self, cwd: &str, config: &Value) -> Option<BoxValue> {
        let inner = self.inner.clone();
        Some(Box::pin(
            inner.draft_features(cwd.to_string(), config.clone()),
        ))
    }

    fn importable_sessions(&self, cwd: Option<String>, limit: usize) -> BoxValue {
        Box::pin(self.inner.clone().importable_sessions(cwd, limit))
    }

    fn async_history(&self) -> bool {
        true
    }

    fn load_history(&self, persistence: Value) -> BoxHistory {
        Box::pin(self.inner.clone().load_history(persistence))
    }

    fn persistence_metadata(&self, session_id: &str) -> Option<Value> {
        let title = self.inner.titles.lock().unwrap().get(session_id).cloned()?;
        Some(json!({ "title": title }))
    }

    fn process_id(&self, agent_id: &str) -> Option<u32> {
        self.inner.sessions.lock().unwrap().get(agent_id)?.rpc.pid()
    }

    fn close(&self, agent_id: &str) -> BoxResult {
        let inner = self.inner.clone();
        let agent_id = agent_id.to_string();
        Box::pin(async move {
            inner.close(&agent_id).await;
            Ok(())
        })
    }

    fn list_commands(&self, agent_id: Option<&str>, cwd: &str, config: Value) -> BoxValue {
        Box::pin(self.inner.clone().list_commands(
            agent_id.map(str::to_owned),
            cwd.to_string(),
            config,
        ))
    }

    fn models(&self, cwd: &str) -> BoxValue {
        Box::pin(self.inner.clone().models(cwd.to_string()))
    }

    fn watch_background(&self, sink: mpsc::UnboundedSender<Background>) {
        *self.inner.background.lock().unwrap() = Some(sink);
    }

    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFut {
        Box::pin(self.inner.clone().run_turn(input, out, cancel))
    }
}

impl Inner {
    async fn run_turn(
        self: Arc<Self>,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        mut cancel: watch::Receiver<bool>,
    ) {
        let provider = self.cfg.id.clone();
        let send = |event: Value| {
            let out = out.clone();
            async move { out.send(ProviderEvent::Stream(event)).await.is_ok() }
        };
        let existing = self.sessions.lock().unwrap().get(&input.agent_id).cloned();
        let (session, announce) = match existing {
            Some(session) => (session, false),
            None => match self.open_session(&input).await {
                Ok((session, announce)) => {
                    self.sessions
                        .lock()
                        .unwrap()
                        .insert(input.agent_id.clone(), session.clone());
                    if !input.is_internal() {
                        self.watch(&input.agent_id, &session);
                    }
                    (session, announce)
                }
                Err(error) => {
                    send(json!({ "type": "turn_failed", "provider": provider, "error": error }))
                        .await;
                    return;
                }
            },
        };
        let _reading = TurnGuard::new(&session);
        session
            .auto_accept
            .store(auto_accept_enabled(&input.config), Ordering::Relaxed);
        let acp_id = session.acp_id.clone();
        if announce {
            send(json!({ "type": "thread_started", "provider": provider, "sessionId": acp_id }))
                .await;
        }
        send(json!({ "type": "turn_started", "provider": provider })).await;
        match self.apply_overrides(&session, &input).await {
            Ok(events) => {
                for event in events {
                    send(event).await;
                }
            }
            Err(error) => {
                send(json!({ "type": "turn_failed", "provider": provider, "error": error })).await;
                return;
            }
        }
        if *cancel.borrow() {
            send(json!({ "type": "turn_canceled", "provider": provider, "reason": "Interrupted" }))
                .await;
            return;
        }

        let terminals = session.terminals.clone();
        let lookup = move |id: &str| terminals.lookup(id);
        let mut incoming = session.incoming.lock().await;
        let rpc = session.rpc.clone();
        let prompt = rpc.request(
            "session/prompt",
            json!({
                "sessionId": acp_id,
                "prompt": prompt_blocks(&input),
            }),
            None,
        );
        tokio::pin!(prompt);
        let mut cancel_sent = false;
        let grace = tokio::time::sleep(Duration::from_secs(86_400));
        tokio::pin!(grace);

        let terminal = loop {
            tokio::select! {
                biased;
                message = incoming.recv() => {
                    let message = message.unwrap_or(Incoming::Exit { status: "closed".into(), stderr: String::new() });
                    match message {
                        Incoming::Exit { status, stderr } => {
                            let events = session.state.lock().unwrap().canceled_tool_calls(&lookup);
                            for event in events {
                                send(event).await;
                            }
                            break self.exited(&input.agent_id, &session, &status, &stderr);
                        }
                        Incoming::Notification { method, params } => {
                            for event in self.on_notification(&session, &method, &params, &lookup) {
                                send(event).await;
                            }
                        }
                        Incoming::Request { id, method, params } => {
                            self.on_request(&session, &out, id, &method, params).await;
                        }
                    }
                }
                result = &mut prompt => {
                    // Updates sent before the response are already queued.
                    while let Ok(message) = incoming.try_recv() {
                        match message {
                            Incoming::Notification { method, params } => {
                                for event in self.on_notification(&session, &method, &params, &lookup) {
                                    send(event).await;
                                }
                            }
                            Incoming::Request { id, method, params } => {
                                self.on_request(&session, &out, id, &method, params).await;
                            }
                            Incoming::Exit { .. } => self.forget(&input.agent_id, &session),
                        }
                    }
                    break match result {
                        Ok(response) => {
                            if str_at(&response, "stopReason") == Some("cancelled") {
                                self.canceled(&session, &lookup, &send).await
                            } else {
                                let mut done = json!({ "type": "turn_completed", "provider": provider });
                                let usage = session
                                    .state
                                    .lock()
                                    .unwrap()
                                    .finish_usage(response.get("usage"));
                                if let Some(usage) = usage {
                                    done["usage"] = usage;
                                }
                                done
                            }
                        }
                        Err(_) if cancel_sent => self.canceled(&session, &lookup, &send).await,
                        Err(error) => {
                            if error == "provider process exited" {
                                self.forget(&input.agent_id, &session);
                            }
                            json!({ "type": "turn_failed", "provider": provider, "error": error })
                        }
                    };
                }
                _ = until_canceled(&mut cancel), if !cancel_sent => {
                    cancel_sent = true;
                    let _ = rpc.notify("session/cancel", json!({ "sessionId": acp_id })).await;
                    grace.as_mut().reset(tokio::time::Instant::now() + CANCEL_GRACE);
                }
                _ = &mut grace, if cancel_sent => {
                    // The agent never answered the cancel.
                    break self.canceled(&session, &lookup, &send).await;
                }
            }
        };
        send(terminal).await;
    }

    /// Starts [`Self::between_turns`] when someone listens.
    fn watch(self: &Arc<Self>, agent_id: &str, session: &Arc<Session>) {
        let Some(sink) = self.background.lock().unwrap().clone() else {
            return;
        };
        session.watched.store(true, Ordering::Relaxed);
        tokio::spawn(self.clone().between_turns(
            agent_id.to_string(),
            sink,
            Arc::downgrade(session),
            session.incoming.clone(),
            session.turns.subscribe(),
        ));
    }

    /// Reads a session while no turn does: what the agent still says reaches the chat, and what
    /// it asks gets an answer. `session` is weak, so one nobody keeps still goes away.
    async fn between_turns(
        self: Arc<Self>,
        agent_id: String,
        sink: mpsc::UnboundedSender<Background>,
        session: std::sync::Weak<Session>,
        incoming: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Incoming>>>,
        mut turns: watch::Receiver<usize>,
    ) {
        loop {
            if turns.wait_for(|n| *n == 0).await.map(|_| ()).is_err() {
                return;
            }
            let mut incoming = incoming.lock().await;
            let message = tokio::select! {
                biased;
                wanted = async { turns.wait_for(|n| *n > 0).await.map(|_| ()) } => match wanted {
                    Ok(()) => continue,
                    Err(_) => return,
                },
                message = incoming.recv() => message,
            };
            let Some(session) = session.upgrade() else {
                return;
            };
            match message {
                // The next message starts the agent again and reopens the session.
                None | Some(Incoming::Exit { .. }) => return self.forget(&agent_id, &session),
                Some(Incoming::Notification { method, params }) => {
                    let terminals = session.terminals.clone();
                    let lookup = move |id: &str| terminals.lookup(id);
                    for event in self.on_notification(&session, &method, &params, &lookup) {
                        let agent_id = agent_id.clone();
                        let _ = sink.send(Background::Event { agent_id, event });
                    }
                }
                Some(Incoming::Request { id, method, params }) => {
                    if method != PERMISSION_METHOD || self.auto_answer(&session, &params).is_some()
                    {
                        let (out, _) = mpsc::channel(1);
                        self.on_request(&session, &out, id, &method, params).await;
                        continue;
                    }
                    // Asking the user is a turn of its own, so the chat shows it is waiting.
                    let (out, events) = mpsc::channel(64);
                    let (cancel, canceled) = watch::channel(false);
                    let _ = sink.send(Background::Turn {
                        agent_id: agent_id.clone(),
                        events,
                        cancel,
                    });
                    let answered = self.ask(&session, &out, id, params).await;
                    let provider = self.cfg.id.clone();
                    tokio::spawn(async move {
                        let _ = answered.await;
                        let end = if *canceled.borrow() {
                            json!({ "type": "turn_canceled", "provider": provider, "reason": "Interrupted" })
                        } else {
                            json!({ "type": "turn_completed", "provider": provider })
                        };
                        let _ = out.send(ProviderEvent::Stream(end)).await;
                    });
                }
            }
        }
    }

    fn forget(&self, agent_id: &str, session: &Arc<Session>) {
        let mut sessions = self.sessions.lock().unwrap();
        if sessions
            .get(agent_id)
            .is_some_and(|s| Arc::ptr_eq(s, session))
        {
            sessions.remove(agent_id);
        }
    }

    /// The agent process died mid-turn.
    fn exited(&self, agent_id: &str, session: &Arc<Session>, status: &str, stderr: &str) -> Value {
        self.forget(agent_id, session);
        let mut event = json!({
            "type": "turn_failed",
            "provider": self.cfg.id,
            "error": format!("ACP agent exited unexpectedly ({status})"),
        });
        let stderr = stderr.trim();
        if !stderr.is_empty() {
            event["diagnostic"] = json!(stderr);
        }
        event
    }

    async fn canceled<F, Fut>(
        &self,
        session: &Session,
        lookup: TerminalLookup<'_>,
        send: &F,
    ) -> Value
    where
        F: Fn(Value) -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let events = session.state.lock().unwrap().canceled_tool_calls(lookup);
        for event in events {
            send(event).await;
        }
        json!({ "type": "turn_canceled", "provider": self.cfg.id, "reason": "Interrupted" })
    }

    fn on_notification(
        &self,
        session: &Session,
        method: &str,
        params: &Value,
        lookup: TerminalLookup,
    ) -> Vec<Value> {
        if self.cfg.kiro_commands && method == KIRO_COMMANDS_METHOD {
            // `applyResolvedCommands`: an empty batch settles without replacing.
            let ours = match str_at(params, "sessionId") {
                Some(id) => id == session.acp_id,
                None => true,
            };
            if ours {
                let commands = kiro_commands(params);
                let mut state = session.state.lock().unwrap();
                if !commands.is_empty() {
                    state.commands = commands;
                }
                state.commands_ready = true;
            }
            return Vec::new();
        }
        if method != "session/update" || str_at(params, "sessionId") != Some(&session.acp_id) {
            return Vec::new();
        }
        let Some(update) = params.get("update") else {
            return Vec::new();
        };
        let mut state = session.state.lock().unwrap();
        let events = state.translate(update, lookup);
        if str_at(update, "sessionUpdate") == Some("session_info_update") {
            let mut titles = self.titles.lock().unwrap();
            match &state.title {
                Some(title) => titles.insert(session.acp_id.clone(), title.clone()),
                None => titles.remove(&session.acp_id),
            };
        }
        events
    }

    /// The answer the auto-accept setting gives a permission request.
    fn auto_answer(&self, session: &Session, params: &Value) -> Option<Value> {
        let options = permission_options(params);
        if !session.auto_accept.load(Ordering::Relaxed) || is_chooser(&options) {
            return None;
        }
        let allow = permission_outcome(&options, &json!({ "behavior": "allow" }));
        (allow["outcome"]["outcome"] == "selected").then_some(allow)
    }

    /// Puts a permission request to the user; the task passes the answer on.
    async fn ask(
        &self,
        session: &Session,
        out: &mpsc::Sender<ProviderEvent>,
        id: Value,
        params: Value,
    ) -> tokio::task::JoinHandle<()> {
        let options = permission_options(&params);
        let snapshot = session
            .state
            .lock()
            .unwrap()
            .permission_snapshot(params.get("toolCall").unwrap_or(&Value::Null));
        let request_id = uuid::Uuid::new_v4().to_string();
        let request = permission_request(&self.cfg.id, &request_id, &params, &snapshot);
        let (reply, answer) = oneshot::channel();
        // Not sent, it is dropped, which reads as a canceled turn.
        let _ = out.send(ProviderEvent::Permission { request, reply }).await;
        let (rpc, acp_id) = (session.rpc.clone(), session.acp_id.clone());
        tokio::spawn(async move {
            // Dropped by the manager when the turn is canceled.
            let response = answer.await.ok();
            let outcome = response
                .as_ref()
                .map(|r| permission_outcome(&options, r))
                .unwrap_or_else(cancelled_outcome);
            let _ = rpc.respond(id, outcome).await;
            let interrupt = response.as_ref().is_some_and(|r| {
                str_at(r, "behavior") == Some("deny")
                    && r.get("interrupt").and_then(Value::as_bool) == Some(true)
            });
            if interrupt {
                let _ = rpc
                    .notify("session/cancel", json!({ "sessionId": acp_id }))
                    .await;
            }
        })
    }

    async fn on_request(
        &self,
        session: &Session,
        out: &mpsc::Sender<ProviderEvent>,
        id: Value,
        method: &str,
        params: Value,
    ) {
        let rpc = session.rpc.clone();
        if method == PERMISSION_METHOD {
            match self.auto_answer(session, &params) {
                Some(allow) => {
                    let _ = rpc.respond(id, allow).await;
                }
                None => {
                    self.ask(session, out, id, params).await;
                }
            }
            return;
        }
        let terminals = session.terminals.clone();
        let cwd = session.cwd.clone();
        let method = method.to_string();
        tokio::spawn(async move {
            let known = method.starts_with("fs/") || method.starts_with("terminal/");
            match serve_client_request(&terminals, &cwd, &method, &params).await {
                Ok(result) => {
                    let _ = rpc.respond(id, result).await;
                }
                Err(error) => {
                    let code = if known { -32603 } else { -32601 };
                    let _ = rpc.respond_error(id, code, &error).await;
                }
            }
        });
    }
}

#[cfg(test)]
#[path = "acp_tests.rs"]
mod tests;
