//! The Codex app-server provider (phase 4 of docs/plans/rust-daemon-full-port.md),
//! the Rust side of `providers/codex-app-server-agent.ts`.
//!
//! One `codex app-server` process per agent, spawned on the first turn and kept
//! for the agent's later turns (killed when the provider is dropped). A turn
//! resumes the agent's thread (`TurnInput::resume_id`), or starts one when it
//! has none, reports the real thread id through `thread_started`, then
//! sends `turn/start` and maps the app-server's notifications to timeline items
//! until `turn/completed`. Approval requests become permission prompts.
//!
//! Binary: `FROGG_CODEX_BIN` when set, else `codex` on PATH; a configured
//! provider's `command` replaces it and its `env` is merged in.
//!
//! Plan mode (`featureValues.plan_mode`) runs turns in Codex's plan
//! collaboration mode. A turn that proposes a plan ends with the plan approval
//! card left open as a deferred permission (the agent is idle); approving it
//! turns the stored `plan_mode` off and runs the implementation prompt as a new
//! turn. Fast mode (`featureValues.fast_mode`) sends `serviceTier: "fast"` on
//! models that support it. Prompts sent mid-turn steer it (`turn/steer`).
//! Rewind forks the thread (and rolls the fork back on legacy-history
//! threads), moving the agent to the fork. Goals (`/goal`) are on when
//! `codex --version` is 0.128.0 or newer, as in TS. Sub-agent child threads
//! fold into their tool call (see `subagents`). `/compact`, skills and
//! `prompts:*` run as TS runs them.
//!
//! Not ported yet: terminal interactions, the legacy `codex/event/*` channel
//! and auto-review version gating.

pub mod commands;
pub mod history;
pub mod mapper;
mod subagents;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, oneshot, watch};

use std::future::Future;
use std::pin::Pin;

use super::provider::{
    Background, BoxFut, BoxResult, BoxSteer, BoxValue, FollowUp, ImageInput, Provider,
    ProviderEvent, TurnInput,
};
use super::rpc::{Incoming, Launch, RpcProcess};

/// The implementation id: `providerAccounts` and the default provider id.
const PROVIDER: &str = "codex";
const PLAN_PREFIX: &str =
    "The user approved the plan. Implement it now. Do not restate or revise the plan unless blocked.";
const TURN_START_TIMEOUT: Duration = Duration::from_secs(90);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const HISTORY_TIMEOUT: Duration = Duration::from_secs(15);
const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a canceled turn waits for Codex to confirm the interrupt.
const INTERRUPT_GRACE: Duration = Duration::from_secs(5);
/// How long a turn waits to begin after another one ended.
const JOINED_TURN_GRACE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
const ASSISTANT_BOUNDARY: &str = "\n\n---\n\n";
/// `CODEX_GOALS_MIN_VERSION`: older binaries reject `--enable goals`.
const GOALS_MIN_VERSION: (u64, u64, u64) = (0, 128, 0);
/// `CODEX_FAST_MODE_SUPPORTED_MODEL_PREFIXES`.
const FAST_MODE_MODEL_PREFIXES: &[&str] = &["gpt-5", "gpt-4.1", "o3", "o4-mini"];

/// `codexModelSupportsFastMode`.
pub fn model_supports_fast_mode(model: Option<&str>) -> bool {
    let model = model.map(str::trim).unwrap_or("");
    !model.is_empty()
        && FAST_MODE_MODEL_PREFIXES
            .iter()
            .any(|p| model.starts_with(p))
}

fn feature_on(config: &Value, id: &str) -> bool {
    config.pointer(&format!("/featureValues/{id}")) == Some(&Value::Bool(true))
}

/// `serviceTier`: "fast" when fast mode is on for a model that supports it.
fn service_tier(input: &TurnInput) -> Option<&'static str> {
    (feature_on(&input.config, "fast_mode") && model_supports_fast_mode(input.model.as_deref()))
        .then_some("fast")
}

/// `buildCodexFeatures`.
pub fn codex_features(config: &Value, plan_available: bool) -> Value {
    let model = config.get("model").and_then(Value::as_str);
    let mut features = Vec::new();
    if model_supports_fast_mode(model) {
        features.push(json!({
            "type": "toggle", "id": "fast_mode", "label": "Fast",
            "description": "Priority inference at 2x usage", "tooltip": "Toggle fast mode",
            "icon": "zap", "value": feature_on(config, "fast_mode"),
        }));
    }
    if plan_available {
        features.push(json!({
            "type": "toggle", "id": "plan_mode", "label": "Plan",
            "description": "Switch Codex into planning-only collaboration mode",
            "tooltip": "Toggle plan mode", "icon": "list-todo",
            "value": feature_on(config, "plan_mode"),
        }));
    }
    Value::Array(features)
}

/// `MODE_PRESETS`: (approval policy, sandbox, approvals reviewer).
fn mode_preset(mode: &str) -> (&'static str, &'static str, Option<&'static str>) {
    match mode {
        "read-only" => ("on-request", "read-only", None),
        "auto-review" => ("on-request", "workspace-write", Some("auto_review")),
        "full-access" => ("never", "danger-full-access", None),
        _ => ("on-request", "workspace-write", None),
    }
}

/// The sandbox Codex itself settled on, from the user's Codex config.
#[derive(Default, Clone)]
struct ResolvedSandbox {
    /// `sandbox` of `thread/start` or `thread/resume` (`resolvedSandboxPolicy`).
    policy: Option<Value>,
    /// `sandbox_workspace_write` of `config/read`.
    workspace_write: Option<Value>,
}

/// `toSandboxPolicy`: the user's Codex settings, with the provider options over them.
fn sandbox_policy(kind: &str, options: &Value, resolved: &ResolvedSandbox) -> Value {
    let native = match kind {
        "read-only" => "readOnly",
        "danger-full-access" => "dangerFullAccess",
        _ => "workspaceWrite",
    };
    let settled = resolved.policy.as_ref().filter(|p| p["type"] == native);
    if let (Some(policy), true) = (settled, native != "workspaceWrite") {
        return policy.clone();
    }
    let pick = |snake: &str, camel: &str| {
        let sources = [Some(options), settled, resolved.workspace_write.as_ref()];
        let mut found = sources
            .into_iter()
            .flatten()
            .filter_map(|s| s.get(snake).or_else(|| s.get(camel)));
        found.find(|v| !v.is_null()).cloned()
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
    /// `buildCodexInnerConfig`: provider options, the custom model provider,
    /// MCP servers and the tool policy, passed through as `config`.
    config: Option<Value>,
    workspace_write: Value,
    resolved: ResolvedSandbox,
    /// `agent_system_prompt` as `developerInstructions`.
    developer: Option<String>,
    /// `collaborationMode` for `turn/start`.
    collab: Option<Value>,
    /// Replaces the prompt-built `input` items (skills, follow-ups).
    items: Option<Value>,
}

/// `composeSystemPromptParts`.
fn compose(parts: &[Option<&str>]) -> Option<String> {
    let joined = parts
        .iter()
        .flatten()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    (!joined.is_empty()).then_some(joined)
}

/// `toCodexMcpConfig`.
fn codex_mcp_config(server: &Value) -> Value {
    let mut out = Map::new();
    let mut put = |k: &str, v: Option<&Value>| {
        if let Some(v) = v.filter(|v| !v.is_null()) {
            out.insert(k.into(), v.clone());
        }
    };
    match server.get("type").and_then(Value::as_str) {
        Some("http" | "sse") => {
            put("url", server.get("url"));
            put("http_headers", server.get("headers"));
        }
        _ => {
            put("command", server.get("command"));
            put("args", server.get("args"));
            put("env", server.get("env"));
        }
    }
    Value::Object(out)
}

/// `buildCodexInnerConfig`.
fn inner_config(input: &TurnInput, custom: Option<&Value>) -> Option<Value> {
    let mut config = input
        .provider_options
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(Value::Object(c)) = custom {
        config.extend(c.clone());
    }
    if let Some(Value::Object(servers)) = &input.mcp_servers {
        let mapped: Map<String, Value> = servers
            .iter()
            .map(|(name, s)| (name.clone(), codex_mcp_config(s)))
            .collect();
        config.insert("mcp_servers".into(), Value::Object(mapped));
    }
    // `applyCodexToolPolicy`: preapproved MCP tools.
    if let Some(grants) = input
        .config
        .pointer("/toolPolicy/preapproved")
        .and_then(Value::as_array)
    {
        let mut by_server: Vec<(String, Vec<String>)> = Vec::new();
        for g in grants {
            let (Some(server), Some(tool)) = (
                g.get("server").and_then(Value::as_str),
                g.get("tool").and_then(Value::as_str),
            ) else {
                continue;
            };
            match by_server.iter_mut().find(|(s, _)| s == server) {
                Some((_, tools)) => tools.push(tool.into()),
                None => by_server.push((server.into(), vec![tool.into()])),
            }
        }
        let mut servers = config
            .get("mcp_servers")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (server, tools) in by_server {
            let mut entry = servers
                .get(&server)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let approvals: Map<String, Value> = tools
                .iter()
                .map(|t| (t.clone(), json!({ "approval_mode": "approve" })))
                .collect();
            entry.insert("enabled_tools".into(), json!(tools));
            entry.insert("default_tools_approval_mode".into(), json!("prompt"));
            entry.insert("tools".into(), Value::Object(approvals));
            servers.insert(server, Value::Object(entry));
        }
        config.insert("mcp_servers".into(), Value::Object(servers));
    }
    (!config.is_empty()).then_some(Value::Object(config))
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
        resolved: ResolvedSandbox::default(),
        config: inner_config(input, None),
        developer: Some(super::agent_system_prompt(&input.config)),
        collab: None,
        items: None,
    }
}

/// `findCollaborationMode`.
fn find_collab_mode(modes: &[Value], plan: bool) -> Option<&Value> {
    let name = |m: &Value| {
        m.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase()
    };
    let planish = |n: &str| n.contains("plan") || n.contains("read");
    if plan {
        return modes.iter().find(|m| planish(&name(m)));
    }
    modes
        .iter()
        .find(|m| {
            let n = name(m);
            n.contains("auto") || n.contains("code")
        })
        .or_else(|| modes.iter().find(|m| !planish(&name(m))))
        .or_else(|| modes.first())
}

/// `resolveCollaborationMode`: `{ mode, settings }` for `turn/start`.
fn collab_mode(modes: &[Value], plan: bool, input: &TurnInput) -> Option<Value> {
    let found = find_collab_mode(modes, plan)?;
    let str_of = |k: &str| {
        found
            .get(k)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
    };
    let mut settings = Map::new();
    if let Some(m) = input.model.as_deref().or_else(|| str_of("model")) {
        settings.insert("model".into(), json!(m));
    }
    let effort = input
        .thinking_option_id
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != "default")
        .or_else(|| str_of("reasoning_effort"));
    if let Some(e) = effort {
        settings.insert("reasoning_effort".into(), json!(e));
    }
    // Without instructions of anyone's Codex uses the mode's own, so nothing else goes here.
    let config_str = |k: &str| input.config.get(k).and_then(Value::as_str);
    if let Some(d) = compose(&[
        str_of("developer_instructions"),
        config_str("systemPrompt"),
        config_str("daemonAppendSystemPrompt"),
    ]) {
        settings.insert("developer_instructions".into(), json!(d));
    }
    Some(json!({ "mode": str_of("mode").unwrap_or("code"), "settings": settings }))
}

/// `materializeProviderImage`: a content-addressed temp file for an image the
/// manager did not save.
fn materialize_image(image: &ImageInput) -> Result<String, String> {
    use base64::Engine;
    use sha2::Digest;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image.data.trim())
        .map_err(|e| e.to_string())?;
    let ext = match image.mime_type.as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    };
    let dir = std::env::temp_dir().join("frogg-codex-images");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let hash = sha2::Sha256::digest(&bytes);
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    let path = dir.join(format!("{hex}.{ext}"));
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

fn text_input(text: &str) -> Value {
    json!({ "type": "text", "text": text, "text_elements": [] })
}

/// `codexAppServerTurnInputFromPrompt`: the text, then each image as a
/// `localImage` (the manager's saved copy, else a temp file).
fn user_input(input: &TurnInput) -> Value {
    let mut items = Vec::new();
    if !input.prompt.is_empty() || input.images.is_empty() {
        items.push(text_input(&input.prompt));
    }
    for image in &input.images {
        let path = match &image.path {
            Some(p) if std::path::Path::new(p).is_file() => Ok(p.clone()),
            _ => materialize_image(image),
        };
        items.push(match path {
            Ok(path) => json!({ "type": "localImage", "path": path }),
            Err(e) => text_input(&format!(
                "User attached image (failed to write temp file): {e}"
            )),
        });
    }
    Value::Array(items)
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
    if let Some(d) = &policy.developer {
        p.insert("developerInstructions".into(), json!(d));
    }
    if let Some(c) = &policy.config {
        p.insert("config".into(), c.clone());
    }
    if let Some(r) = policy.reviewer {
        p.insert("approvalsReviewer".into(), json!(r));
    }
    Value::Object(p)
}

/// `normalizeCodexOutputSchema`: Codex wants every object closed and all its properties required.
fn strict_schema(schema: &Value) -> Result<Value, String> {
    let schema = strict_node(schema, "$")?;
    if !is_object_schema(&schema) {
        return Err("Codex structured outputs require a root object schema.".into());
    }
    Ok(schema)
}

fn is_object_schema(node: &Value) -> bool {
    let named = match &node["type"] {
        Value::Array(types) => types.iter().any(|t| t == "object"),
        kind => kind == "object",
    };
    named || node["properties"].is_object()
}

fn strict_node(node: &Value, path: &str) -> Result<Value, String> {
    let fields = match node {
        Value::Array(items) => {
            let items = items.iter().enumerate();
            let items = items.map(|(i, item)| strict_node(item, &format!("{path}[{i}]")));
            return items.collect::<Result<_, _>>().map(Value::Array);
        }
        Value::Object(fields) => fields,
        _ => return Ok(node.clone()),
    };
    let mut strict = json!({});
    for (key, value) in fields {
        strict[key] = strict_node(value, &format!("{path}.{key}"))?;
    }
    if !is_object_schema(&strict) {
        return Ok(strict);
    }
    match strict.get("additionalProperties") {
        None => strict["additionalProperties"] = json!(false),
        Some(Value::Bool(false)) => {}
        Some(_) => {
            return Err(format!(
                "Codex structured outputs require {path} to set additionalProperties to false for object schemas."
            ))
        }
    }
    if let Some(properties) = strict["properties"].as_object() {
        let listed = strict["required"].as_array().into_iter().flatten();
        let mut required: Vec<String> = Vec::new();
        for name in listed
            .filter_map(Value::as_str)
            .chain(properties.keys().map(String::as_str))
        {
            if !required.iter().any(|r| r == name) {
                required.push(name.into());
            }
        }
        strict["required"] = json!(required);
    }
    Ok(strict)
}

fn turn_start_params(input: &TurnInput, policy: &Policy, thread_id: &str) -> Value {
    let mut p = Map::new();
    p.insert("threadId".into(), json!(thread_id));
    p.insert(
        "input".into(),
        policy.items.clone().unwrap_or_else(|| user_input(input)),
    );
    if let Some(a) = policy.approval {
        p.insert("approvalPolicy".into(), json!(a));
    }
    if let Some(sb) = &policy.sandbox {
        p.insert(
            "sandboxPolicy".into(),
            sandbox_policy(sb, &policy.workspace_write, &policy.resolved),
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
    if let Some(tier) = service_tier(input) {
        p.insert("serviceTier".into(), json!(tier));
    }
    if let Some(c) = &policy.collab {
        p.insert("collaborationMode".into(), c.clone());
    }
    p.insert("cwd".into(), json!(input.cwd));
    if let Some(d) = &policy.developer {
        p.insert("developerInstructions".into(), json!(d));
    }
    if let Some(c) = &policy.config {
        p.insert("config".into(), c.clone());
    }
    Value::Object(p)
}

fn event(provider: &str, kind: &str) -> Value {
    json!({ "type": kind, "provider": provider })
}

fn timeline(provider: &str, item: Value) -> Value {
    json!({ "type": "timeline", "provider": provider, "item": item })
}

/// `planStepsToMarkdown`.
fn plan_steps_markdown(plan: &[Value]) -> String {
    let lines: Vec<String> = plan
        .iter()
        .filter_map(|e| e.get("step").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|step| {
            let listed = step.starts_with("- ")
                || step.starts_with("* ")
                || step.starts_with("+ ")
                || step.trim_start_matches('#').starts_with(' ') && step.starts_with('#')
                || step
                    .split_once(". ")
                    .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
            if listed {
                step.to_string()
            } else {
                format!("- {step}")
            }
        })
        .collect();
    lines
        .join("\n")
        .split('\n')
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Maps one turn's app-server notifications to stream events
/// (`handleNotification` and the `handle*Notification` methods in TS).
pub struct TurnMapper {
    pub thread_id: String,
    pub turn_id: Option<String>,
    /// The turn this one follows, from `turn/start`. Codex also opens turns by itself (a goal,
    /// a sub-agent reporting back), and the end of one of those is not the end of this.
    pub expected: Option<String>,
    /// `turn/started` arrived for the expected turn.
    began: bool,
    /// The provider id stamped on events.
    pub provider: String,
    /// Plan mode: plans wait for approval instead of rendering.
    pub plan_mode: bool,
    cwd: Option<String>,
    agent_messages: HashMap<String, String>,
    reasoning: HashMap<String, String>,
    boundary: bool,
    started: HashSet<String>,
    usage: Option<Value>,
    /// `latestPlanResult`.
    plan: Option<String>,
    /// The plan to ask approval for, set when a plan-mode turn completes.
    pub plan_ready: Option<String>,
    pub subs: subagents::SubAgents,
}

/// What a notification did to the turn.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Continue,
    /// `turn/completed` arrived; the last event is the terminal one.
    Done,
    /// The same for a turn other than the expected one.
    OtherDone,
}

impl TurnMapper {
    pub fn new(thread_id: &str, cwd: Option<&str>) -> Self {
        Self {
            thread_id: thread_id.into(),
            turn_id: None,
            expected: None,
            began: false,
            provider: PROVIDER.into(),
            plan_mode: false,
            cwd: cwd.map(str::to_owned),
            agent_messages: HashMap::new(),
            reasoning: HashMap::new(),
            boundary: false,
            started: HashSet::new(),
            usage: None,
            plan: None,
            plan_ready: None,
            subs: subagents::SubAgents::default(),
        }
    }

    fn reset(&mut self) {
        self.agent_messages.clear();
        self.reasoning.clear();
        self.boundary = false;
        self.started.clear();
        self.plan = None;
    }

    /// Whether a turn notification is about a turn other than the expected one.
    fn is_other_turn(&self, params: &Value) -> bool {
        match (
            &self.expected,
            params.pointer("/turn/id").and_then(Value::as_str),
        ) {
            (Some(expected), Some(id)) => expected != id,
            _ => false,
        }
    }

    fn event(&self, kind: &str) -> Value {
        event(&self.provider, kind)
    }

    fn timeline(&self, item: Value) -> Value {
        timeline(&self.provider, item)
    }

    pub fn on_notification(
        &mut self,
        method: &str,
        params: &Value,
        out: &mut Vec<Value>,
    ) -> Outcome {
        // Child threads belong to sub-agents.
        let thread = params.get("threadId").and_then(Value::as_str).or_else(|| {
            (method == "thread/started")
                .then(|| params.pointer("/thread/id").and_then(Value::as_str))
                .flatten()
        });
        if let Some(thread) = thread {
            if thread != self.thread_id {
                let thread = thread.to_string();
                self.on_child_notification(&thread, method, params, out);
                return Outcome::Continue;
            }
        }
        match method {
            "thread/started" => {
                let mut e = self.event("thread_started");
                e["sessionId"] = json!(self.thread_id);
                out.push(e);
            }
            "turn/started" => {
                self.reset();
                if self.is_other_turn(params) {
                    return Outcome::Continue;
                }
                self.began = true;
                if let Some(id) = params.pointer("/turn/id").and_then(Value::as_str) {
                    self.turn_id = Some(id.into());
                }
                out.push(self.event("turn_started"));
            }
            "turn/completed" => {
                let other = self.is_other_turn(params);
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
                        json!({ "type": "turn_failed", "provider": self.provider, "error": message })
                    }
                    "interrupted" => {
                        json!({ "type": "turn_canceled", "provider": self.provider, "reason": "interrupted" })
                    }
                    _ => {
                        if self.plan_mode && !other {
                            self.plan_ready = self.plan.take();
                        }
                        let mut e = self.event("turn_completed");
                        if let Some(u) = &self.usage {
                            e["usage"] = u.clone();
                        }
                        e
                    }
                };
                self.reset();
                self.subs.clear_pending();
                out.push(e);
                return if other {
                    Outcome::OtherDone
                } else {
                    Outcome::Done
                };
            }
            "turn/plan/updated" => {
                let plan = params
                    .get("plan")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if self.plan_mode {
                    // Older builds report plan-mode proposals here.
                    let text = plan_steps_markdown(&plan);
                    if !text.is_empty() {
                        self.plan = Some(text);
                    }
                } else {
                    out.push(self.timeline(mapper::plan_update_to_todo(&plan)));
                }
            }
            "thread/tokenUsage/updated" => {
                self.usage = params.get("tokenUsage").and_then(mapper::to_agent_usage);
                if let Some(u) = &self.usage {
                    let mut e = self.event("usage_updated");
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
                out.push(self.timeline(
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
                out.push(self.timeline(json!({ "type": "reasoning", "text": delta })));
            }
            "item/started" => self.item_started(params, out),
            "item/completed" => {
                let children = self.item_completed(params, out);
                self.replay(&children, out);
            }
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
            out.push(self.timeline(json!({ "type": "compaction", "status": "loading" })));
            return;
        }
        if self.registered_activity(item, out) {
            return;
        }
        let Some(row) = mapper::thread_item_to_timeline(item, false, self.cwd.as_deref()) else {
            return;
        };
        if row.get("type").and_then(Value::as_str) != Some("tool_call") {
            return;
        }
        let children = self.register_sub(&row, item, None, out);
        let row = self.with_sub_log(row);
        let fresh = id.map_or(true, |id| self.started.insert(id.to_string()));
        if fresh {
            out.push(self.timeline(row));
        }
        self.replay(&children, out);
    }

    /// Returns the child threads a sub-agent call registered.
    fn item_completed(&mut self, params: &Value, out: &mut Vec<Value>) -> Vec<String> {
        let Some(item) = params.get("item") else {
            return Vec::new();
        };
        let Some(row) = mapper::thread_item_to_timeline(item, false, self.cwd.as_deref()) else {
            return Vec::new();
        };
        let id = item.get("id").and_then(Value::as_str).map(str::to_owned);
        let kind = row
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let children = if kind == "tool_call" {
            self.register_sub(&row, item, None, out)
        } else {
            Vec::new()
        };
        let mut row = self.with_sub_log(row);
        if row.pointer("/detail/type").and_then(Value::as_str) == Some("plan") {
            self.plan = row
                .pointer("/detail/text")
                .and_then(Value::as_str)
                .map(str::to_owned);
            // In plan mode the approval card owns the visible plan.
            if self.plan_mode {
                return children;
            }
        }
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
                        out.push(self.timeline(row));
                    }
                } else {
                    out.push(self.timeline(row));
                }
                if kind == "assistant_message" {
                    self.boundary = true;
                }
                return children;
            }
        }
        out.push(self.timeline(row));
        for image in mapper::tool_result_images(item) {
            out.push(self.timeline(image));
        }
        if kind == "assistant_message" {
            self.boundary = true;
        }
        children
    }
}

/// One agent's app-server.
struct Session {
    rpc: Arc<RpcProcess>,
    /// Read by the turn that runs, else by [`between_turns`].
    incoming: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Incoming>>>,
    /// The manager's turns that run or wait for `incoming`.
    turns: watch::Sender<usize>,
    /// What `between_turns` had mapped of a turn that a manager's turn took over.
    handover: Mutex<Option<TurnMapper>>,
    /// The last turn ran in plan mode.
    plan_mode: AtomicBool,
    /// The thread loaded in this process, once resumed or started.
    thread_id: Mutex<Option<String>>,
    /// The env overlay this process was launched with.
    env: Vec<(String, String)>,
    /// `collaborationMode/list`.
    modes: Vec<Value>,
    /// Sub-agent routes, kept across turns.
    subs: Mutex<subagents::SubAgents>,
    /// The running turn's native id, for `turn/steer`.
    active_turn: Mutex<Option<String>>,
    /// Launched with `--enable goals`.
    goals: bool,
    sandbox: Mutex<ResolvedSandbox>,
    /// What Codex waits for the user to answer, by its request id.
    questions: Mutex<HashMap<String, Question>>,
}

/// An [`ask_permission`] that still runs.
struct Question {
    /// The thread that asked, when Codex named it.
    thread: Option<String>,
    withdraw: oneshot::Sender<()>,
}

impl Session {
    /// Runs [`ask_permission`] so that Codex can take the question back.
    fn ask(
        &self,
        provider: String,
        out: mpsc::Sender<ProviderEvent>,
        id: Value,
        params: &Value,
        asked: (Value, PermissionKind),
    ) -> tokio::task::JoinHandle<()> {
        let (withdraw, withdrawn) = oneshot::channel();
        let thread = params.get("threadId").and_then(Value::as_str);
        let question = Question {
            thread: thread.map(str::to_owned),
            withdraw,
        };
        let mut questions = self.questions.lock().unwrap();
        questions.retain(|_, q| !q.withdraw.is_closed());
        questions.insert(id.to_string(), question);
        let rpc = self.rpc.clone();
        tokio::spawn(ask_permission(provider, rpc, out, id, asked, withdrawn))
    }

    /// `serverRequest/resolved`: Codex no longer waits for this answer.
    fn note_resolved(&self, method: &str, params: &Value) {
        if method != "serverRequest/resolved" {
            return;
        }
        let id = params.get("requestId").unwrap_or(&Value::Null).to_string();
        if let Some(question) = self.questions.lock().unwrap().remove(&id) {
            let _ = question.withdraw.send(());
        }
    }

    /// Takes back what the ended turn of `thread` asked. A sub-agent that still runs keeps its
    /// own questions, unless `all` of Codex is gone.
    fn end_questions(&self, thread: &str, all: bool) {
        let mut questions = self.questions.lock().unwrap();
        for (id, question) in std::mem::take(&mut *questions) {
            if all || question.thread.as_deref().map_or(true, |t| t == thread) {
                let _ = question.withdraw.send(());
            } else {
                questions.insert(id, question);
            }
        }
    }
}

/// Counts one of the manager's turns in [`Session::turns`].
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

/// The agent's app-server, unless its process has died.
fn live_session(
    sessions: &Mutex<HashMap<String, Arc<Session>>>,
    agent_id: &str,
) -> Option<Arc<Session>> {
    let session = sessions.lock().unwrap().get(agent_id).cloned();
    session.filter(|s| !s.rpc.exited())
}

#[derive(Clone, Default)]
pub struct CodexLaunch {
    pub command: String,
    pub args: Vec<String>,
    /// `$FROGG_HOME`, for `config.json`'s `providerAccounts.codex`.
    pub frogg_home: Option<PathBuf>,
    /// The provider id agents carry; empty is `codex`.
    pub id: String,
    /// A configured provider's `env`, under the account overlay.
    pub env: Vec<(String, String)>,
    /// `buildCodexCustomProviderConfig`: the `model_provider` config of a
    /// derived provider pointed at `OPENAI_BASE_URL`.
    pub custom: Option<Value>,
}

impl CodexLaunch {
    fn provider_id(&self) -> &str {
        if self.id.is_empty() {
            PROVIDER
        } else {
            &self.id
        }
    }
}

/// `normalizeOpenAICompatibleBaseUrl`.
fn openai_base_url(value: &str) -> Option<String> {
    let trimmed = value.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    Some(if trimmed.ends_with("/v1") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/v1")
    })
}

/// `buildCodexCustomProviderConfig`.
pub fn custom_provider_config(spec: &crate::agents::provider::ProviderSpec) -> Option<Value> {
    if spec.extends != PROVIDER || (spec.id == PROVIDER && !spec.gateway) {
        return None;
    }
    let base = openai_base_url(spec.env.get("OPENAI_BASE_URL")?)?;
    let mut provider = json!({
        "name": spec.label.clone().unwrap_or_else(|| spec.id.clone()),
        "base_url": base,
        "wire_api": "responses",
    });
    if spec
        .env
        .get("OPENAI_API_KEY")
        .is_some_and(|k| !k.trim().is_empty())
    {
        provider["env_key"] = json!("OPENAI_API_KEY");
        provider["requires_openai_auth"] = json!(false);
    }
    Some(json!({
        "model_provider": spec.id,
        "model_providers": { spec.id.clone(): provider },
    }))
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
    let primary = || {
        let dir = PathBuf::from(super::user_home()).join(".codex");
        Some(dir.to_string_lossy().into_owned())
    };
    let dir = match account {
        None => active(),
        Some(None) => primary(),
        // The default account is not stored; a deleted one falls back to the active account.
        Some(Some(id)) => dir_of(id).or_else(|| match id == "default:codex" {
            true => primary(),
            false => active(),
        }),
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
            ..Self::default()
        }
    }
}

type Sink = Arc<Mutex<Option<mpsc::UnboundedSender<Background>>>>;

pub struct CodexProvider {
    launch: CodexLaunch,
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    /// `resolveGoalsEnabled`, probed once.
    goals: Arc<tokio::sync::OnceCell<bool>>,
    /// Client message id -> the Codex turn it started (rewind targets).
    turns: Arc<Mutex<HashMap<String, String>>>,
    /// Where turns Codex starts by itself are reported (`watch_background`).
    background: Sink,
    /// Rewound conversation -> the thread it forked to.
    rewound: Arc<Mutex<HashMap<String, String>>>,
}

impl CodexProvider {
    /// A configured Codex: its id, `env` (with the `OPENAI_BASE_URL` custom
    /// model provider) and `command`, which replaces the binary (`app-server`
    /// follows). Codex has no disallowed-tools option, as in TS.
    pub fn from_spec(spec: &crate::agents::provider::ProviderSpec) -> Self {
        let mut launch = CodexLaunch::from_env();
        if let Some(command) = spec.command.as_ref().filter(|c| !c.is_empty()) {
            launch.command = command[0].clone();
            launch.args = command[1..].to_vec();
            launch.args.push("app-server".into());
        }
        launch.id = spec.id.clone();
        launch.env = spec
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        launch.custom = custom_provider_config(spec);
        Self::new(launch)
    }

    pub fn new(launch: CodexLaunch) -> Self {
        Self {
            launch,
            sessions: Arc::default(),
            goals: Arc::default(),
            turns: Arc::default(),
            background: Arc::default(),
            rewound: Arc::default(),
        }
    }
}

/// `resolveBinaryVersion` of the launch command (its argv less `app-server`).
async fn probe_version(launch: &CodexLaunch, env: &[(String, String)]) -> Option<String> {
    let mut args: Vec<String> = launch.args.clone();
    if args.last().map(String::as_str) == Some("app-server") {
        args.pop();
    }
    let mut command = crate::command::tool_for(&launch.command, env);
    crate::command::args(&mut command, &args);
    command
        .arg("--version")
        .envs(env.iter().cloned())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    crate::command::without_daemon_env(&mut command);
    let output = tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .ok()?
        .ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Some(text)
}

/// Goals are on for Codex 0.128.0 and newer; false when the probe fails.
async fn goals_enabled(launch: &CodexLaunch, cell: &tokio::sync::OnceCell<bool>) -> bool {
    *cell
        .get_or_init(|| async {
            probe_version(launch, &launch.env)
                .await
                .is_some_and(|v| commands::version_at_least(&v, GOALS_MIN_VERSION))
        })
        .await
}

impl Drop for CodexProvider {
    fn drop(&mut self) {
        // `kill_on_drop` reaps each child once its last handle goes.
        self.sessions.lock().unwrap().clear();
    }
}

/// The launch env: the configured provider's env, then the account overlay.
fn launch_env(launch: &CodexLaunch, account: &Option<Option<String>>) -> Vec<(String, String)> {
    let mut env = launch.env.clone();
    env.extend(account_env(launch.frogg_home.as_deref(), account));
    env
}

async fn connect(
    launch: &CodexLaunch,
    cwd: &str,
    env: Vec<(String, String)>,
    goals: bool,
) -> Result<Session, String> {
    let dir = PathBuf::from(cwd);
    let skills = crate::skills::launch_policy();
    let mut args = launch.args.clone();
    if goals {
        args.push("--enable".into());
        args.push("goals".into());
    }
    if let Some(config) = skills.as_ref().and_then(disabled_skills_config) {
        args.push("-c".into());
        args.push(config);
    }
    let launch = Launch {
        command: launch.command.clone(),
        args,
        cwd: if dir.is_dir() {
            dir
        } else {
            std::env::temp_dir()
        },
        env: env.clone(),
        tagged: false,
        own: false,
    };
    let (rpc, incoming) = RpcProcess::spawn_agent(&launch).map_err(|e| {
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
    // `registerBuiltInSkills`: the daemon's skills as an extra root; older Codex builds lack it.
    if let Some(root) = skills
        .as_ref()
        .and_then(|s| s.get("codexRoot"))
        .and_then(Value::as_str)
    {
        let _ = rpc
            .request(
                "skills/extraRoots/set",
                json!({ "extraRoots": [root] }),
                Some(REQUEST_TIMEOUT),
            )
            .await;
    }
    // `loadCollaborationModes`: plan mode needs Codex's plan mode.
    let modes = match rpc
        .request("collaborationMode/list", json!({}), Some(REQUEST_TIMEOUT))
        .await
    {
        Ok(r) => r
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    Ok(Session {
        rpc,
        incoming: Arc::new(tokio::sync::Mutex::new(incoming)),
        turns: watch::channel(0).0,
        handover: Mutex::default(),
        plan_mode: AtomicBool::new(false),
        thread_id: Mutex::new(None),
        env,
        modes,
        subs: Mutex::default(),
        active_turn: Mutex::default(),
        goals,
        sandbox: Mutex::default(),
        questions: Mutex::default(),
    })
}

fn is_archived_error(message: &str, thread: &str) -> bool {
    message
        == format!(
            "session {thread} is archived. Run `codex unarchive {thread}` to unarchive it first."
        )
}

/// `isCodexAlreadyUnarchivedError`.
fn is_unarchived_error(message: &str, thread: &str) -> bool {
    message.contains(&format!("no archived rollout found for thread id {thread}"))
}

async fn set_archived(rpc: &RpcProcess, thread: &str, archived: bool) -> Result<(), String> {
    let params = json!({ "threadId": thread });
    let ask = |method| rpc.request(method, params.clone(), Some(REQUEST_TIMEOUT));
    if archived {
        return ask("thread/archive").await.map(|_| ());
    }
    match ask("thread/unarchive").await {
        // It was not archived, unless there is no such thread at all.
        Err(error) if is_unarchived_error(&error, thread) => {
            ask("thread/read").await.map(|_| ()).map_err(|_| error)
        }
        done => done.map(|_| ()),
    }
}

/// Resumes the agent's thread, or starts one when it has none. A thread that cannot be resumed
/// is an error: a new one in its place would silently lose the conversation.
async fn ensure_thread(
    session: &Session,
    input: &TurnInput,
    policy: &Policy,
) -> Result<String, String> {
    if let Some(id) = session.thread_id.lock().unwrap().clone() {
        return Ok(id);
    }
    let rpc = &session.rpc;
    let thread = input.resume_id();
    // `loadResolvedWorkspaceWrite`; older builds lack it.
    let config = rpc
        .request(
            "config/read",
            json!({ "cwd": input.cwd }),
            Some(REQUEST_TIMEOUT),
        )
        .await
        .ok();
    let workspace_write = config
        .as_ref()
        .and_then(|c| c.pointer("/config/sandbox_workspace_write"))
        .cloned();
    let mut resume = json!({ "threadId": thread });
    if let Some(c) = &policy.config {
        resume["config"] = c.clone();
    }
    let response = if thread.is_empty() {
        rpc.request(
            "thread/start",
            thread_start_params(input, policy),
            Some(REQUEST_TIMEOUT),
        )
        .await?
    } else {
        let mut resumed = rpc
            .request("thread/resume", resume.clone(), Some(REQUEST_TIMEOUT))
            .await;
        if matches!(&resumed, Err(e) if is_archived_error(e, thread)) {
            let unarchived = rpc
                .request(
                    "thread/unarchive",
                    json!({ "threadId": thread }),
                    Some(REQUEST_TIMEOUT),
                )
                .await;
            resumed = match unarchived {
                Err(e) if !is_unarchived_error(&e, thread) => Err(e),
                _ => {
                    rpc.request("thread/resume", resume, Some(REQUEST_TIMEOUT))
                        .await
                }
            };
        }
        resumed.map_err(|e| format!("Failed to resume Codex thread {thread}: {e}"))?
    };
    let id = response
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .or(Some(thread).filter(|t| !t.is_empty()))
        .ok_or("Codex app-server did not return thread id")?
        .to_string();
    *session.sandbox.lock().unwrap() = ResolvedSandbox {
        policy: response.get("sandbox").filter(|s| s.is_object()).cloned(),
        workspace_write,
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
fn permission_request(
    provider: &str,
    method: &str,
    params: &Value,
    cwd: &str,
) -> Option<(Value, PermissionKind)> {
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
                "id": format!("permission-{item}"), "provider": provider, "name": "CodexBash",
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
                "id": format!("permission-{item}"), "provider": provider, "name": "CodexFileChange",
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
                "id": format!("permission-{item}"), "provider": provider, "name": "request_user_input",
                "kind": "question", "title": "Question",
                "detail": { "type": "plain_text", "text": mapper::format_questions(&questions), "icon": "brain" },
                "input": { "questions": questions }, "metadata": metadata,
            });
            Some((request, PermissionKind::Question(questions)))
        }
        "mcpServer/elicitation/request" => {
            let request = json!({
                "id": format!("permission-{}", uuid::Uuid::new_v4()), "provider": provider,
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
async fn ask_permission(
    provider: String,
    rpc: Arc<RpcProcess>,
    out: mpsc::Sender<ProviderEvent>,
    id: Value,
    (request, kind): (Value, PermissionKind),
    withdrawn: oneshot::Receiver<()>,
) {
    {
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
            let _ = out
                .send(ProviderEvent::Stream(timeline(&provider, row)))
                .await;
        }
        let asked = out
            .send(ProviderEvent::Permission {
                request: request.clone(),
                reply: tx,
            })
            .await;
        let gone = || json!({ "behavior": "deny", "interrupt": true });
        let mut taken_back = false;
        // A dropped reply means the turn was canceled.
        let answer = match asked {
            Ok(()) => tokio::select! {
                biased;
                answer = rx => answer.ok(),
                Ok(()) = withdrawn => {
                    taken_back = true;
                    let resolved = json!({ "type": "permission_resolved", "provider": provider,
                        "requestId": request_id, "resolution": gone() });
                    let _ = out.send(ProviderEvent::Stream(resolved)).await;
                    None
                }
            },
            Err(_) => None,
        }
        .unwrap_or_else(gone);
        let allowed = answer.get("behavior").and_then(Value::as_str) == Some("allow");
        if !allowed && !taken_back && matches!(kind, PermissionKind::Command | PermissionKind::File)
        {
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
            let _ = out
                .send(ProviderEvent::Stream(timeline(&provider, row)))
                .await;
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
                    let _ = out
                        .send(ProviderEvent::Stream(timeline(&provider, row)))
                        .await;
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
                    let _ = out
                        .send(ProviderEvent::Stream(timeline(&provider, row)))
                        .await;
                    json!({ "answers": {} })
                }
            }
        };
        if !taken_back {
            let _ = rpc.respond(id, result).await;
        }
    }
}

/// Resolves once the turn is canceled (the watch guard never crosses an await).
async fn until_canceled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await.map(|_| ());
}

/// What the provider shares with each turn.
#[derive(Clone)]
struct Ctx {
    launch: CodexLaunch,
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    goals: Arc<tokio::sync::OnceCell<bool>>,
    turns: Arc<Mutex<HashMap<String, String>>>,
    background: Sink,
}

/// How one `turn/start` ended.
enum Driven {
    /// The terminal event, not sent yet.
    Terminal(Value),
    /// A plan-mode turn completed with a plan: ask before sending `terminal`.
    Plan { text: String, terminal: Value },
    /// Already reported (process exit, closed stream).
    Stopped,
    /// A turn of the manager's took over reading (only between turns).
    Yielded,
}

/// `buildPlanPermissionActions`.
fn plan_actions() -> Value {
    json!([
        { "id": "dismiss", "label": "Dismiss", "behavior": "deny", "variant": "danger", "intent": "dismiss" },
        { "id": "implement", "label": "Implement", "behavior": "allow", "variant": "primary", "intent": "implement" },
    ])
}

/// `emitSyntheticPlanApprovalRequest`.
fn plan_request(provider: &str, text: &str) -> Value {
    json!({
        "id": format!("permission-{}", uuid::Uuid::new_v4()),
        "provider": provider, "name": "CodexPlanApproval", "kind": "plan", "title": "Plan",
        "description": "Review the proposed plan before implementation starts.",
        "input": { "plan": text }, "actions": plan_actions(),
        "metadata": { "planText": text, "source": "codex_plan_approval" },
    })
}

/// `buildCodexPlanImplementationPrompt`.
fn plan_implementation_prompt(plan: &str) -> String {
    let plan = plan.trim();
    if plan.is_empty() {
        return format!("{PLAN_PREFIX} Make the required code changes and verify them.");
    }
    [
        PLAN_PREFIX,
        "Approved plan:",
        plan,
        "Carry out the work, make the necessary code changes, and verify the result.",
    ]
    .join("\n\n")
}

fn plan_mode_feature(input: &TurnInput) -> bool {
    feature_on(&input.config, "plan_mode")
}

/// `executeGoalSubcommand`: the status line to show.
async fn run_goal(rpc: &RpcProcess, thread_id: &str, goal: commands::Goal) -> String {
    use commands::Goal;
    let (method, params, done) = match goal {
        Goal::Usage => return "Usage: /goal <objective>|pause|resume|clear".into(),
        Goal::Set(objective) => (
            "thread/goal/set",
            json!({ "threadId": thread_id, "objective": objective, "status": "active" }),
            format!("Goal set: {objective}"),
        ),
        Goal::Pause => (
            "thread/goal/set",
            json!({ "threadId": thread_id, "status": "paused" }),
            "Goal paused.".into(),
        ),
        Goal::Resume => (
            "thread/goal/set",
            json!({ "threadId": thread_id, "status": "active" }),
            "Goal resumed.".into(),
        ),
        Goal::Clear => (
            "thread/goal/clear",
            json!({ "threadId": thread_id }),
            "Goal cleared.".into(),
        ),
    };
    match rpc.request(method, params, Some(REQUEST_TIMEOUT)).await {
        Ok(_) => done,
        Err(e) => format!("Failed to update goal: {e}"),
    }
}

/// A command's status line (`formatOutOfBandStatusMessage`).
fn status_line(provider: &str, text: &str) -> Value {
    let text = format!("{}\n\n", text.trim_end_matches('\n'));
    timeline(
        provider,
        json!({ "type": "assistant_message", "text": text }),
    )
}

/// The agent's app-server with its thread loaded; a turn that just began may still be at it.
async fn loaded_session(
    sessions: &Mutex<HashMap<String, Arc<Session>>>,
    agent_id: &str,
) -> Result<(Arc<Session>, String), String> {
    let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
    loop {
        if let Some(session) = live_session(sessions, agent_id) {
            let thread = session.thread_id.lock().unwrap().clone();
            if let Some(thread) = thread {
                return Ok((session, thread));
            }
        }
        if tokio::time::Instant::now() > deadline {
            return Err("Codex thread is not available".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `executeCompactCommand`: asks for the compaction; Codex reports it as items.
async fn start_compact(rpc: &RpcProcess, thread_id: &str) -> Result<(), String> {
    rpc.request(
        "thread/compact/start",
        json!({ "threadId": thread_id }),
        Some(REQUEST_TIMEOUT),
    )
    .await
    .map(|_| ())
    .map_err(|e| format!("Failed to compact context: {e}"))
}

/// `isDefinitiveCodexSteerRejection`, by message (codes are not kept).
fn steer_rejected(message: &str) -> bool {
    let expected = message
        .strip_prefix("expected active turn id `")
        .is_some_and(|rest| rest.contains("` but found `") && rest.ends_with('`'));
    expected
        || matches!(
            message,
            "no active turn to steer" | "active turn uses a different output schema"
        )
        || message.starts_with("unknown ")
        || message.contains("Method not found")
}

/// Resolves once a turn of the manager's wants to read; never without `turns`.
async fn until_wanted(turns: &mut Option<watch::Receiver<usize>>) {
    match turns {
        Some(turns) => {
            let _ = turns.wait_for(|n| *n > 0).await.map(|_| ());
        }
        None => std::future::pending().await,
    }
}

/// Answers what Codex asks during a turn, or asks the user.
async fn answer_request(
    session: &Session,
    out: &mpsc::Sender<ProviderEvent>,
    provider: &str,
    id: Value,
    method: &str,
    params: &Value,
    cwd: &str,
) {
    if let Some(result) = auto_response(method, params) {
        let _ = session.rpc.respond(id, result).await;
    } else if let Some(asked) = permission_request(provider, method, params, cwd) {
        session.ask(provider.to_string(), out.clone(), id, params, asked);
    } else {
        let error = format!("Unsupported request: {method}");
        let _ = session.rpc.respond_error(id, -32601, &error).await;
    }
}

/// Reads one turn's notifications until it ends, answering server requests. With `turns`, stops
/// as soon as one of the manager's turns wants to read instead.
#[allow(clippy::too_many_arguments)]
async fn drive(
    session: &Session,
    incoming: &mut mpsc::UnboundedReceiver<Incoming>,
    mapper: &mut TurnMapper,
    out: &mpsc::Sender<ProviderEvent>,
    cancel: &mut watch::Receiver<bool>,
    cwd: &str,
    thread_id: &str,
    drop_session: &(dyn Fn() + Sync),
    mut turns: Option<watch::Receiver<usize>>,
) -> Driven {
    let provider = mapper.provider.clone();
    let canceled =
        || json!({ "type": "turn_canceled", "provider": provider, "reason": "interrupted" });
    let fail =
        |message: String| json!({ "type": "turn_failed", "provider": provider, "error": message });
    let mut interrupted = false;
    let grace = tokio::time::sleep(Duration::from_secs(365 * 24 * 3600));
    tokio::pin!(grace);
    // How another turn ended before this one began. Codex may have added the prompt to that
    // turn instead of starting one, so when nothing follows it was this one's end too.
    let mut joined: Option<(Value, tokio::time::Instant)> = None;
    loop {
        let joined_until = joined.as_ref().map(|(_, until)| *until);
        let message = tokio::select! {
            _ = until_wanted(&mut turns) => return Driven::Yielded,
            m = incoming.recv() => m,
            _ = async { tokio::time::sleep_until(joined_until.unwrap()).await }, if joined_until.is_some() => {
                return Driven::Terminal(joined.take().unwrap().0);
            }
            _ = until_canceled(cancel), if !interrupted => {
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
            _ = &mut grace, if interrupted => return Driven::Terminal(canceled()),
        };
        match message {
            Some(Incoming::Notification { method, params }) => {
                session.note_resolved(&method, &params);
                let mut events = Vec::new();
                let outcome = mapper.on_notification(&method, &params, &mut events);
                let terminal = match outcome {
                    Outcome::Done => events.pop(),
                    Outcome::OtherDone => {
                        let end = events.pop().filter(|_| !mapper.began);
                        joined = end.map(|e| (e, tokio::time::Instant::now() + JOINED_TURN_GRACE));
                        None
                    }
                    Outcome::Continue => {
                        if mapper.began {
                            joined = None;
                        }
                        None
                    }
                };
                for e in events {
                    let sent = tokio::select! {
                        sent = out.send(ProviderEvent::Stream(e)) => sent,
                        _ = until_wanted(&mut turns) => return Driven::Yielded,
                    };
                    if sent.is_err() {
                        return Driven::Stopped;
                    }
                }
                if let Some(terminal) = terminal {
                    if interrupted {
                        return Driven::Terminal(canceled());
                    }
                    return match mapper.plan_ready.take() {
                        Some(text) if terminal["type"] == "turn_completed" => {
                            Driven::Plan { text, terminal }
                        }
                        _ => Driven::Terminal(terminal),
                    };
                }
            }
            Some(Incoming::Request { id, method, params }) => {
                answer_request(session, out, &provider, id, &method, &params, cwd).await;
            }
            Some(Incoming::Exit { status, stderr }) => {
                drop_session();
                let tail = stderr.trim();
                let message = if tail.is_empty() {
                    format!("Codex app-server exited ({status})")
                } else {
                    format!("Codex app-server exited ({status}): {tail}")
                };
                let _ = out.send(ProviderEvent::Stream(fail(message))).await;
                return Driven::Stopped;
            }
            None => {
                drop_session();
                let _ = out
                    .send(ProviderEvent::Stream(fail(
                        "Codex app-server closed".into(),
                    )))
                    .await;
                return Driven::Stopped;
            }
        }
    }
}

/// `/compact`: `thread/compact/start`, then the compaction's own items. Codex runs it as a turn,
/// which a stop interrupts.
async fn compact(
    session: &Session,
    mapper: &mut TurnMapper,
    out: &mpsc::Sender<ProviderEvent>,
    cancel: &mut watch::Receiver<bool>,
    cwd: &str,
    thread_id: &str,
) {
    let provider = mapper.provider.clone();
    let canceled =
        json!({ "type": "turn_canceled", "provider": provider, "reason": "interrupted" });
    let mut ended = event(&provider, "turn_completed");
    let started = {
        let mut cancel = cancel.clone();
        tokio::select! {
            started = start_compact(&session.rpc, thread_id) => started,
            _ = async {
                until_canceled(&mut cancel).await;
                tokio::time::sleep(INTERRUPT_GRACE).await;
            } => {
                let _ = out.send(ProviderEvent::Stream(canceled)).await;
                return;
            }
        }
    };
    if let Err(e) = started {
        let _ = out
            .send(ProviderEvent::Stream(status_line(&provider, &e)))
            .await;
    } else {
        let mut incoming = session.incoming.lock().await;
        let deadline = tokio::time::sleep(Duration::from_secs(300));
        tokio::pin!(deadline);
        let mut interrupted = false;
        let mut told = false;
        loop {
            // Its turn may have no id yet when the stop comes.
            if let Some(turn) = mapper.turn_id.clone().filter(|_| interrupted && !told) {
                told = true;
                let params = json!({ "threadId": thread_id, "turnId": turn });
                let timeout = Some(INTERRUPT_TIMEOUT);
                let _ = session.rpc.request("turn/interrupt", params, timeout).await;
            }
            let message = tokio::select! {
                _ = until_canceled(cancel), if !interrupted => {
                    interrupted = true;
                    ended = canceled.clone();
                    let grace = tokio::time::Instant::now() + INTERRUPT_GRACE;
                    deadline.as_mut().reset(grace);
                    continue;
                }
                _ = &mut deadline => break,
                message = incoming.recv() => message,
            };
            let Some(message) = message else { break };
            match message {
                Incoming::Notification { method, params } => {
                    session.note_resolved(&method, &params);
                    // Stopped, it is over with its turn: a later end would be taken for the
                    // next one's.
                    let turn_over = method == "turn/completed"
                        && params.get("threadId").and_then(Value::as_str) == Some(thread_id);
                    let settles = !interrupted || mapper.turn_id.is_none();
                    let done = turn_over
                        || settles && method == "thread/compacted"
                        || settles
                            && method == "item/completed"
                            && params.pointer("/item/type").and_then(Value::as_str)
                                == Some("contextCompaction");
                    let mut events = Vec::new();
                    mapper.on_notification(&method, &params, &mut events);
                    for e in events {
                        if turn_over && crate::agents::provider::is_terminal(&e) {
                            if !interrupted {
                                ended = e;
                            }
                            continue;
                        }
                        let _ = out.send(ProviderEvent::Stream(e)).await;
                    }
                    if done {
                        break;
                    }
                }
                Incoming::Request { id, method, params } => {
                    answer_request(session, out, &provider, id, &method, &params, cwd).await;
                }
                Incoming::Exit { .. } => break,
            }
        }
    }
    session.end_questions(thread_id, false);
    let _ = out.send(ProviderEvent::Stream(ended)).await;
}

/// The enabled skills `skills/list` reports for `cwd`, or None when it fails.
async fn session_skills(rpc: &RpcProcess, cwd: &str) -> Option<Vec<(String, String, String)>> {
    rpc.request(
        "skills/list",
        json!({ "cwds": [cwd] }),
        Some(REQUEST_TIMEOUT),
    )
    .await
    .ok()
    .map(|r| commands::app_server_skills(&r))
}

async fn run(
    ctx: Ctx,
    input: TurnInput,
    out: mpsc::Sender<ProviderEvent>,
    mut cancel: watch::Receiver<bool>,
) {
    let provider = ctx.launch.provider_id().to_string();
    let fail = |message: String| {
        let out = out.clone();
        let provider = provider.clone();
        async move {
            let _ = out
                .send(ProviderEvent::Stream(json!({
                    "type": "turn_failed", "provider": provider, "error": message,
                })))
                .await;
        }
    };
    let mut env = launch_env(&ctx.launch, &input.provider_account_id);
    env.extend(input.agent_env());
    // A switched account needs a process launched on its CODEX_HOME, and one that died
    // between turns is replaced: `ensure_thread` resumes the conversation in the new one.
    let existing = live_session(&ctx.sessions, &input.agent_id).filter(|s| s.env == env);
    let session = match existing {
        Some(s) => s,
        None => match connect(
            &ctx.launch,
            &input.cwd,
            env,
            goals_enabled(&ctx.launch, &ctx.goals).await,
        )
        .await
        {
            Ok(s) => {
                let s = Arc::new(s);
                ctx.sessions
                    .lock()
                    .unwrap()
                    .insert(input.agent_id.clone(), s.clone());
                let sink = ctx.background.lock().unwrap().clone();
                if let Some(sink) = sink.filter(|_| !input.is_internal()) {
                    let idle = BetweenTurns {
                        sink,
                        session: Arc::downgrade(&s),
                        sessions: ctx.sessions.clone(),
                        agent_id: input.agent_id.clone(),
                        provider: provider.clone(),
                        cwd: input.cwd.clone(),
                    };
                    tokio::spawn(idle.run(s.incoming.clone(), s.turns.subscribe()));
                }
                s
            }
            Err(e) => return fail(e).await,
        },
    };
    let _reading = TurnGuard::new(&session);
    let sessions = ctx.sessions.clone();
    let agent_id = input.agent_id.clone();
    let drop_session = move || {
        sessions.lock().unwrap().remove(&agent_id);
    };
    let mut policy = policy(&input);
    policy.config = inner_config(&input, ctx.launch.custom.as_ref());
    let thread_id = match ensure_thread(&session, &input, &policy).await {
        Ok(id) => id,
        Err(e) => {
            drop_session();
            session.rpc.kill().await;
            return fail(e).await;
        }
    };
    policy.resolved = session.sandbox.lock().unwrap().clone();
    let mut started = event(&provider, "thread_started");
    started["sessionId"] = json!(thread_id);
    let _ = out.send(ProviderEvent::Stream(started)).await;

    if *cancel.borrow() {
        let _ = out
            .send(ProviderEvent::Stream(
                json!({ "type": "turn_canceled", "provider": provider, "reason": "interrupted" }),
            ))
            .await;
        return;
    }
    let cwd = input.cwd.clone();
    let new_mapper = |plan_mode: bool, subs: subagents::SubAgents| {
        let taken_over = session.handover.lock().unwrap().take();
        let mut m = taken_over
            .filter(|m| m.thread_id == thread_id)
            .unwrap_or_else(|| TurnMapper::new(&thread_id, Some(&cwd)));
        (m.turn_id, m.expected, m.began) = (None, None, false);
        m.provider = provider.clone();
        m.plan_mode = plan_mode;
        m.subs = subs;
        m
    };

    // Slash commands (`tryHandleOutOfBand`, `resolveSlashCommandInvocation`).
    let mut input = input;
    if let Some((name, args)) =
        commands::parse_slash(&input.prompt).filter(|_| input.images.is_empty())
    {
        if name == "compact" {
            let mut mapper = new_mapper(false, std::mem::take(&mut *session.subs.lock().unwrap()));
            compact(&session, &mut mapper, &out, &mut cancel, &cwd, &thread_id).await;
            *session.subs.lock().unwrap() = mapper.subs;
            return;
        }
        if name == "goal" && session.goals {
            let goal = commands::parse_goal(args.as_deref());
            let status = run_goal(&session.rpc, &thread_id, goal).await;
            let _ = out
                .send(ProviderEvent::Stream(status_line(&provider, &status)))
                .await;
            let _ = out
                .send(ProviderEvent::Stream(event(&provider, "turn_completed")))
                .await;
            return;
        }
        if let Some(prompt) = name.strip_prefix("prompts:") {
            let file = commands::codex_home(&session.env)
                .join("prompts")
                .join(format!("{prompt}.md"));
            if let Ok(raw) = std::fs::read_to_string(file) {
                let (_, body) = commands::parse_front_matter(&raw);
                input.prompt = commands::expand_prompt(&body, args.as_deref());
            }
        } else if let Some(skills) = session_skills(&session.rpc, &input.cwd).await {
            if let Some((skill, _, path)) = skills.into_iter().find(|(n, _, _)| *n == name) {
                let text = match args.as_deref() {
                    Some(a) => format!("${skill} {a}"),
                    None => format!("${skill}"),
                };
                policy.items = Some(json!([
                    { "type": "skill", "name": skill, "path": path },
                    text_input(&text),
                ]));
            }
        }
    }

    let plan_mode = plan_mode_feature(&input);
    session.plan_mode.store(plan_mode, Ordering::Relaxed);
    let mut incoming = session.incoming.lock().await;
    policy.collab = collab_mode(&session.modes, plan_mode, &input);
    let mut mapper = new_mapper(
        plan_mode,
        std::mem::take(&mut *session.subs.lock().unwrap()),
    );
    let mut params = turn_start_params(&input, &policy, &thread_id);
    let response = match input.output_schema.as_ref().map(strict_schema).transpose() {
        Ok(schema) => {
            if let Some(schema) = schema {
                params["outputSchema"] = schema;
            }
            let start = session
                .rpc
                .request("turn/start", params, Some(TURN_START_TIMEOUT));
            start.await
        }
        Err(refused) => Err(refused),
    };
    match response {
        Ok(r) => {
            if let Some(id) = r.pointer("/turn/id").and_then(Value::as_str) {
                mapper.turn_id = Some(id.into());
                mapper.expected = Some(id.into());
                *session.active_turn.lock().unwrap() = Some(id.into());
                if let Some(message) = &input.message_id {
                    ctx.turns
                        .lock()
                        .unwrap()
                        .insert(message.clone(), id.to_string());
                }
            }
        }
        Err(e) => {
            *session.subs.lock().unwrap() = mapper.subs;
            // A refusal leaves the app-server usable. One that died or stopped answering is
            // dropped, so the next message starts another.
            if session.rpc.exited() || e == "turn/start timed out" {
                drop_session();
                session.rpc.kill().await;
            }
            return fail(e).await;
        }
    }
    let driven = drive(
        &session,
        &mut incoming,
        &mut mapper,
        &out,
        &mut cancel,
        &input.cwd,
        &thread_id,
        &drop_session,
        None,
    )
    .await;
    *session.active_turn.lock().unwrap() = None;
    session.end_questions(&thread_id, matches!(driven, Driven::Stopped));
    *session.subs.lock().unwrap() = std::mem::take(&mut mapper.subs);
    report_end(driven, &provider, &out).await;
}

/// Sends how a turn ended.
async fn report_end(driven: Driven, provider: &str, out: &mpsc::Sender<ProviderEvent>) {
    match driven {
        Driven::Stopped | Driven::Yielded => {}
        Driven::Terminal(t) => {
            let _ = out.send(ProviderEvent::Stream(t)).await;
        }
        Driven::Plan { text, terminal } => {
            // The approval card outlives the turn (`emitSyntheticPlanApprovalRequest`);
            // approving runs `preparePlanImplementation`'s prompt with plan mode off.
            let request = plan_request(provider, &text);
            let request_id = request["id"].clone();
            let mut feature_values = Map::new();
            feature_values.insert("plan_mode".into(), json!(false));
            let follow_up = FollowUp {
                prompt: plan_implementation_prompt(&text),
                feature_values,
            };
            // `resolvePlanPermission`: a denial is recorded in the transcript.
            let on_deny = json!({
                "type": "tool_call", "callId": request_id, "name": "plan_approval",
                "status": "completed", "error": null,
                "detail": { "type": "plan", "text": text }, "metadata": { "approved": false },
            });
            let _ = out
                .send(ProviderEvent::DeferredPermission {
                    request,
                    follow_up,
                    on_deny: Some(on_deny),
                })
                .await;
            let _ = out.send(ProviderEvent::Stream(terminal)).await;
        }
    }
}

/// Reads one app-server while none of the manager's turns do: turns Codex starts by itself (a
/// goal, a sub-agent reporting back) reach the chat, and what it asks gets an answer.
struct BetweenTurns {
    sink: mpsc::UnboundedSender<Background>,
    /// Weak, so an app-server nobody keeps still goes away.
    session: std::sync::Weak<Session>,
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    agent_id: String,
    provider: String,
    cwd: String,
}

impl BetweenTurns {
    async fn run(
        self,
        incoming: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Incoming>>>,
        mut turns: watch::Receiver<usize>,
    ) {
        let mut mapper = TurnMapper::new("", Some(&self.cwd));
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
            let Some(session) = self.session.upgrade() else {
                return;
            };
            let thread = session.thread_id.lock().unwrap().clone();
            match message {
                None | Some(Incoming::Exit { .. }) => {
                    session.end_questions("", true);
                    return self.forget(&session);
                }
                Some(Incoming::Request { id, method, params }) => {
                    self.request(&session, id, &method, &params).await;
                }
                Some(Incoming::Notification { method, params }) => {
                    session.note_resolved(&method, &params);
                    let Some(thread) = thread else { continue };
                    if mapper.thread_id != thread {
                        mapper = self.mapper(&session, &thread);
                    }
                    let own = params.get("threadId").and_then(Value::as_str) == Some(&thread);
                    if method == "turn/started" && own {
                        mapper = self.mapper(&session, &thread);
                        self.turn(&session, &mut incoming, mapper, &params, &turns)
                            .await;
                        mapper = self.mapper(&session, &thread);
                        continue;
                    }
                    let mut events = Vec::new();
                    mapper.subs = std::mem::take(&mut *session.subs.lock().unwrap());
                    mapper.on_notification(&method, &params, &mut events);
                    *session.subs.lock().unwrap() = std::mem::take(&mut mapper.subs);
                    for event in events {
                        let kind = event["type"].as_str().unwrap_or("");
                        if matches!(kind, "timeline" | "provider_subagent" | "usage_updated") {
                            let agent_id = self.agent_id.clone();
                            let _ = self.sink.send(Background::Event { agent_id, event });
                        }
                    }
                }
            }
        }
    }

    fn mapper(&self, session: &Session, thread: &str) -> TurnMapper {
        let mut mapper = TurnMapper::new(thread, Some(&self.cwd));
        mapper.provider = self.provider.clone();
        mapper.plan_mode = session.plan_mode.load(Ordering::Relaxed);
        mapper
    }

    fn forget(&self, session: &Arc<Session>) {
        let mut sessions = self.sessions.lock().unwrap();
        if sessions
            .get(&self.agent_id)
            .is_some_and(|s| Arc::ptr_eq(s, session))
        {
            sessions.remove(&self.agent_id);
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

    async fn turn(
        &self,
        session: &Arc<Session>,
        incoming: &mut mpsc::UnboundedReceiver<Incoming>,
        mut mapper: TurnMapper,
        started: &Value,
        turns: &watch::Receiver<usize>,
    ) {
        let (out, mut cancel) = self.open();
        let mut events = Vec::new();
        mapper.on_notification("turn/started", started, &mut events);
        for event in events {
            let _ = out.send(ProviderEvent::Stream(event)).await;
        }
        mapper.expected = mapper.turn_id.clone();
        mapper.subs = std::mem::take(&mut *session.subs.lock().unwrap());
        *session.active_turn.lock().unwrap() = mapper.turn_id.clone();
        let thread = mapper.thread_id.clone();
        let driven = drive(
            session,
            incoming,
            &mut mapper,
            &out,
            &mut cancel,
            &self.cwd,
            &thread,
            &|| self.forget(session),
            Some(turns.clone()),
        )
        .await;
        *session.active_turn.lock().unwrap() = None;
        *session.subs.lock().unwrap() = std::mem::take(&mut mapper.subs);
        if matches!(driven, Driven::Yielded) {
            *session.handover.lock().unwrap() = Some(mapper);
        } else {
            session.end_questions(&thread, matches!(driven, Driven::Stopped));
        }
        report_end(driven, &self.provider, &out).await;
    }

    /// Something asked outside any turn, as a sub-agent that outlived its turn does. Asking the
    /// user is a turn of its own, so the chat shows it is waiting.
    async fn request(&self, session: &Session, id: Value, method: &str, params: &Value) {
        if let Some(result) = auto_response(method, params) {
            let _ = session.rpc.respond(id, result).await;
            return;
        }
        let asked = permission_request(&self.provider, method, params, &self.cwd);
        let Some(asked) = asked else {
            let _ = session
                .rpc
                .respond_error(id, -32601, &format!("Unsupported request: {method}"))
                .await;
            return;
        };
        let (out, canceled) = self.open();
        let provider = self.provider.clone();
        let answered = session.ask(provider.clone(), out.clone(), id, params, asked);
        tokio::spawn(async move {
            let _ = answered.await;
            let end = if *canceled.borrow() {
                json!({ "type": "turn_canceled", "provider": provider, "reason": "interrupted" })
            } else {
                event(&provider, "turn_completed")
            };
            let _ = out.send(ProviderEvent::Stream(end)).await;
        });
    }
}

/// `revertCodexConversation` on `session`'s app-server: the thread id the
/// agent continues on. `known_turn` is the Codex turn a live prompt with this
/// client message id started; history rows carry Codex's own item ids.
async fn rewind_thread(
    session: &Session,
    thread_id: &str,
    message_id: &str,
    known_turn: Option<String>,
    target: Value,
) -> Result<String, String> {
    let rpc = &session.rpc;
    let read = rpc
        .request(
            "thread/read",
            json!({ "threadId": thread_id, "includeTurns": true }),
            Some(REQUEST_TIMEOUT),
        )
        .await?;
    let thread = read
        .get("thread")
        .ok_or("Codex thread/read did not return thread metadata")?;
    let paginated = match thread.get("historyMode").and_then(Value::as_str) {
        None | Some("legacy") => false,
        Some("paginated") => true,
        Some(other) => {
            return Err(format!(
                "Codex thread/read returned unknown history mode {other}"
            ))
        }
    };
    // The user-message turns, oldest first (`userMessageTurnIndexes`).
    let user_turns: Vec<&Value> = thread
        .get("turns")
        .and_then(Value::as_array)
        .map(|turns| {
            turns
                .iter()
                .filter(|t| {
                    t.get("items")
                        .and_then(Value::as_array)
                        .is_some_and(|items| {
                            items.iter().any(|i| {
                                i.get("type").and_then(Value::as_str) == Some("userMessage")
                            })
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    let holds = |turn: &Value| {
        known_turn
            .as_deref()
            .is_some_and(|k| turn.get("id").and_then(Value::as_str) == Some(k))
            || turn
                .get("items")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items.iter().any(|i| {
                        i.get("type").and_then(Value::as_str) == Some("userMessage")
                            && ["id", "clientId", "client_id", "clientUserMessageId"]
                                .iter()
                                .any(|k| i.get(*k).and_then(Value::as_str) == Some(message_id))
                    })
                })
    };
    let index = user_turns.iter().position(|t| holds(t)).ok_or_else(|| {
        format!("Codex could not find user message {message_id} in the current thread")
    })?;
    let num_turns = user_turns.len() - index;
    // The agent's cwd, model and service tier, so the fork runs as it did.
    let mut fork = json!({
        "threadId": thread_id, "cwd": target["cwd"], "model": target["model"],
        "serviceTier": target["serviceTier"],
        "excludeTurns": false, "persistExtendedHistory": true,
    });
    if paginated {
        let turn = user_turns[index]
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                format!("Codex could not find the turn containing user message {message_id}")
            })?;
        fork["beforeTurnId"] = json!(turn);
    }
    let forked = rpc
        .request("thread/fork", fork, Some(REQUEST_TIMEOUT))
        .await?;
    let forked = forked
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .ok_or("Codex thread/fork did not return a thread id")?
        .to_string();
    if paginated {
        return Ok(forked);
    }
    // Codex rollback is chat-only: file edits from rewound turns stay on disk.
    let rolled = rpc
        .request(
            "thread/rollback",
            json!({ "threadId": forked, "numTurns": num_turns }),
            Some(REQUEST_TIMEOUT),
        )
        .await?;
    Ok(rolled
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .unwrap_or(&forked)
        .to_string())
}

/// Deletes a thread's `sessions/<year>/<month>/<day>/rollout-<time>-<thread>.jsonl`.
fn remove_rollouts(home: &std::path::Path, thread: &str) -> Result<(), String> {
    let mut dirs = vec![
        (home.join("sessions"), 3),
        (home.join("archived_sessions"), 0),
    ];
    let own = format!("-{thread}.jsonl");
    while let Some((dir, depth)) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if depth > 0 {
                dirs.push((entry.path(), depth - 1));
            } else if entry.file_name().to_string_lossy().ends_with(&own) {
                std::fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

/// `thread/read` through a short-lived app-server, given up on when Codex does not answer.
async fn read_history(
    launch: CodexLaunch,
    thread_id: String,
    account: Option<Option<String>>,
    sub_agents: bool,
) -> Result<Vec<Value>, String> {
    // Ids the manager made up for agents that never ran are v4 UUIDs; Codex
    // thread ids are v7, so only those are worth an app-server round trip.
    let fresh = uuid::Uuid::parse_str(&thread_id).is_ok_and(|u| u.get_version_num() == 4);
    if thread_id.is_empty() || fresh {
        return Ok(Vec::new());
    }
    let env = launch_env(&launch, &account);
    let session = tokio::time::timeout(HISTORY_TIMEOUT, connect(&launch, "", env, false))
        .await
        .map_err(|_| "Codex app-server did not start in time")??;
    let items = history::load(&session.rpc, &launch, &thread_id, sub_agents).await;
    session.rpc.kill().await;
    items
}
/// A short-lived app-server for one-off requests (models, draft commands).
async fn with_scratch<T>(
    launch: &CodexLaunch,
    cwd: &str,
    f: impl for<'a> FnOnce(&'a Session) -> Pin<Box<dyn Future<Output = T> + Send + 'a>>,
) -> Result<T, String> {
    scratch(launch, cwd, &None, f).await
}

/// [`with_scratch`] signed in with `account`.
async fn scratch<T>(
    launch: &CodexLaunch,
    cwd: &str,
    account: &Option<Option<String>>,
    f: impl for<'a> FnOnce(&'a Session) -> Pin<Box<dyn Future<Output = T> + Send + 'a>>,
) -> Result<T, String> {
    let session = connect(launch, cwd, launch_env(launch, account), false).await?;
    let result = f(&session).await;
    session.rpc.kill().await;
    Ok(result)
}

impl Provider for CodexProvider {
    fn id(&self) -> &str {
        self.launch.provider_id()
    }

    fn launch_command(&self) -> Option<String> {
        Some(self.launch.command.clone())
    }
    fn available(&self) -> bool {
        crate::agents::provider::on_path(&self.launch.command)
    }

    /// `listImportableSessions`: `thread/list` on a short-lived app-server.
    fn importable_sessions(
        &self,
        cwd: Option<String>,
        limit: usize,
    ) -> crate::agents::provider::BoxValue {
        let launch = self.launch.clone();
        Box::pin(async move {
            let env = launch_env(&launch, &None);
            let home = std::env::temp_dir().to_string_lossy().into_owned();
            let session = connect(&launch, cwd.as_deref().unwrap_or(&home), env, false).await?;
            let list_limit = if cwd.is_some() { limit.max(50) } else { limit };
            let mut params = json!({ "limit": list_limit });
            if let Some(cwd) = &cwd {
                params["cwd"] = json!(cwd);
            }
            let response = session
                .rpc
                .request("thread/list", params, Some(REQUEST_TIMEOUT))
                .await;
            session.rpc.kill().await;
            let response = response.map_err(|e| format!("{e}"))?;
            Ok(Value::Array(importable_threads(
                &response,
                cwd.as_deref(),
                limit,
            )))
        })
    }

    /// `CODEX_APP_SERVER_CAPABILITIES`: conversation rewind only.
    fn capabilities(&self) -> Value {
        json!({
            "supportsStreaming": true,
            "supportsSessionPersistence": true,
            "supportsSessionListing": true,
            "supportsDynamicModes": false,
            "supportsMcpServers": true,
            "supportsReasoningStream": true,
            "supportsToolInvocations": true,
            "supportsRewindConversation": true,
            "supportsRewindFiles": false,
            "supportsRewindBoth": false,
        })
    }

    /// `features`: fast mode on models that support it, plan mode unless the
    /// agent's app-server lacks Codex's plan collaboration mode.
    fn features(&self, agent_id: &str, config: &Value) -> Option<Value> {
        let plan = self
            .sessions
            .lock()
            .unwrap()
            .get(agent_id)
            .map(|s| find_collab_mode(&s.modes, true).is_some())
            .unwrap_or(true);
        Some(codex_features(config, plan))
    }

    /// `setFeature`.
    fn check_feature(&self, config: &Value, feature_id: &str, value: &Value) -> Result<(), String> {
        let on = match value {
            Value::Bool(b) => *b,
            Value::Null => false,
            Value::String(s) => !s.is_empty(),
            Value::Number(n) => n.as_f64() != Some(0.0),
            _ => true,
        };
        match feature_id {
            "fast_mode" => {
                let model = config.get("model").and_then(Value::as_str);
                if on && !model_supports_fast_mode(model) {
                    return Err(format!(
                        "Codex fast mode is not available for model '{}'",
                        model.unwrap_or("default")
                    ));
                }
                Ok(())
            }
            "plan_mode" => Ok(()),
            other => Err(format!("Unknown Codex feature: {other}")),
        }
    }

    /// `listDraftFeatures`: the features of a session on the draft config.
    fn draft_features(&self, cwd: &str, config: &Value) -> Option<BoxValue> {
        let launch = self.launch.clone();
        let (cwd, config) = (cwd.to_string(), config.clone());
        Some(Box::pin(async move {
            let plan = with_scratch(&launch, &cwd, |s| {
                Box::pin(async move { find_collab_mode(&s.modes, true).is_some() })
            })
            .await?;
            Ok(codex_features(&config, plan))
        }))
    }

    fn supports_steer(&self) -> bool {
        true
    }

    /// `steerActiveTurn`: `turn/steer` into the agent's running turn. Slash
    /// commands are not steered.
    fn steer(
        &self,
        agent_id: &str,
        prompt: String,
        images: Vec<ImageInput>,
        message_id: Option<String>,
        _clear_permissions: bool,
    ) -> BoxSteer {
        let session = self.sessions.lock().unwrap().get(agent_id).cloned();
        let turns = self.turns.clone();
        Box::pin(async move {
            let Some(session) = session else {
                return Ok(false);
            };
            if commands::parse_slash(&prompt).is_some() && images.is_empty() {
                return Ok(false);
            }
            let thread = session.thread_id.lock().unwrap().clone();
            let turn = session.active_turn.lock().unwrap().clone();
            let (Some(thread), Some(turn)) = (thread, turn) else {
                return Ok(false);
            };
            let input = user_input(&TurnInput {
                prompt,
                images,
                ..TurnInput::default()
            });
            let mut params = json!({ "threadId": thread, "expectedTurnId": turn, "input": input });
            if let Some(m) = &message_id {
                params["clientUserMessageId"] = json!(m);
            }
            let response = session
                .rpc
                .request("turn/steer", params, Some(TURN_START_TIMEOUT))
                .await;
            match response {
                Ok(r) => {
                    let acked = r
                        .get("turnId")
                        .or_else(|| r.pointer("/turn/id"))
                        .and_then(Value::as_str);
                    if acked == Some(turn.as_str()) {
                        // `rememberCodexUserMessageTurn`: a steered prompt
                        // rewinds with the turn it joined.
                        if let Some(m) = message_id {
                            turns.lock().unwrap().insert(m, turn);
                        }
                        Ok(true)
                    } else {
                        Err("Codex returned an invalid steer acknowledgement".into())
                    }
                }
                Err(e) if steer_rejected(&e) => Ok(false),
                Err(e) => Err(e),
            }
        })
    }

    /// `/compact` and `/goal`. Codex runs a compaction asked for now after the turn, and
    /// reports it like one it began by itself.
    fn out_of_band(&self, agent_id: &str, prompt: &str) -> Option<super::provider::BoxHistory> {
        let (name, args) = commands::parse_slash(prompt)?;
        let goal = match name.as_str() {
            "compact" => None,
            "goal" if self.goals.get() == Some(&true) => {
                Some(commands::parse_goal(args.as_deref()))
            }
            _ => return None,
        };
        let (sessions, agent_id) = (self.sessions.clone(), agent_id.to_string());
        let provider = self.launch.provider_id().to_string();
        Some(Box::pin(async move {
            let loaded = loaded_session(&sessions, &agent_id).await;
            let status = match (loaded, goal) {
                (Ok((session, thread)), Some(goal)) => run_goal(&session.rpc, &thread, goal).await,
                (Ok((session, thread)), None) => match start_compact(&session.rpc, &thread).await {
                    Ok(()) => return Ok(Vec::new()),
                    Err(error) => error,
                },
                (Err(e), Some(_)) => format!("Failed to update goal: {e}"),
                (Err(e), None) => format!("Failed to compact context: {e}"),
            };
            Ok(vec![status_line(&provider, &status)])
        }))
    }

    /// `revertConversation`: fork the thread before the target turn
    /// (paginated history), or fork and roll the fork back (legacy history).
    /// File edits stay; Codex rewinds the conversation only.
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
            .values()
            .find(|s| s.thread_id.lock().unwrap().as_deref() == Some(session_id) && !s.rpc.exited())
            .cloned();
        let launch = self.launch.clone();
        let known_turn = self.turns.lock().unwrap().get(message_id).cloned();
        let rewound = self.rewound.clone();
        let env = launch_env(&launch, &agent.provider_account_id);
        let mut fork = json!({
            "cwd": agent.cwd, "model": agent.model, "serviceTier": service_tier(agent),
        });
        if agent.cwd.is_empty() {
            fork["cwd"] = Value::Null;
        }
        let (session_id, message_id, mode) = (
            session_id.to_string(),
            message_id.to_string(),
            mode.to_string(),
        );
        Box::pin(async move {
            if mode != "conversation" {
                return Err("Codex can only rewind the conversation.".into());
            }
            if session_id.is_empty() {
                return Err("Codex thread is not ready for rewind".into());
            }
            let scratch = match &live {
                Some(_) => None,
                None => Some(connect(&launch, "", env, false).await?),
            };
            let session: &Session = match (&live, &scratch) {
                (Some(s), _) => s,
                (None, Some(s)) => s,
                (None, None) => unreachable!(),
            };
            let result = rewind_thread(session, &session_id, &message_id, known_turn, fork).await;
            if let Some(s) = scratch {
                s.rpc.kill().await;
            }
            let thread = result?;
            if let Some(s) = &live {
                *s.thread_id.lock().unwrap() = Some(thread.clone());
            }
            rewound.lock().unwrap().insert(session_id, thread);
            Ok(())
        })
    }

    fn fork(&self, agent: &TurnInput) -> BoxValue {
        let launch = self.launch.clone();
        let account = agent.provider_account_id.clone();
        let (thread, cwd) = (agent.resume_id().to_string(), agent.cwd.clone());
        let provider = self.launch.provider_id().to_string();
        let params = json!({
            "threadId": thread, "cwd": cwd, "model": agent.model,
            "serviceTier": service_tier(agent),
            "excludeTurns": true, "persistExtendedHistory": true,
        });
        Box::pin(async move {
            let asked = scratch(&launch, &cwd, &account, move |s| {
                Box::pin(async move {
                    s.rpc
                        .request("thread/fork", params, Some(REQUEST_TIMEOUT))
                        .await
                })
            });
            let forked = asked.await??;
            let id = forked
                .pointer("/thread/id")
                .and_then(Value::as_str)
                .ok_or("Codex thread/fork did not return a thread id")?;
            Ok(
                json!({ "provider": provider, "sessionId": id, "nativeHandle": id,
                "metadata": { "conversationId": id, "cwd": cwd } }),
            )
        })
    }

    /// Codex can only archive a thread: its rollout files are deleted here.
    fn forget(&self, persistence: Value) -> BoxResult {
        let account = super::provider::handle_account(&persistence);
        let home = commands::codex_home(&launch_env(&self.launch, &account));
        let thread = persistence["sessionId"].as_str().unwrap_or("").to_owned();
        Box::pin(async move {
            if uuid::Uuid::parse_str(&thread).is_err() {
                return Ok(());
            }
            let removed = tokio::task::spawn_blocking(move || remove_rollouts(&home, &thread));
            removed.await.map_err(|e| e.to_string())?
        })
    }

    fn session_after_rewind(&self, session_id: &str) -> Option<String> {
        self.rewound.lock().unwrap().remove(session_id)
    }

    /// `CODEX_MODES`.
    fn modes(&self) -> Value {
        json!([
            { "id": "auto", "label": "Default Permissions", "icon": "Shield", "colorTier": "moderate",
              "description": "Edit files and run commands with Codex's default approval flow." },
            { "id": "auto-review", "label": "Auto-review", "icon": "ShieldCheck", "colorTier": "moderate",
              "description": "Same workspace-write permissions as Default, but eligible `on-request` approvals are routed through the auto-reviewer subagent." },
            { "id": "full-access", "label": "Full Access", "icon": "ShieldOff", "colorTier": "dangerous",
              "description": "Edit files, run commands, and access the network without additional prompts." },
        ])
    }

    fn stored_history(&self, persistence: Value) -> super::provider::BoxHistory {
        let launch = self.launch.clone();
        let thread = persistence["sessionId"].as_str().unwrap_or("").to_owned();
        let account = super::provider::handle_account(&persistence);
        Box::pin(async move {
            // v4 ids are the manager's own, for agents that never ran (see `read_history`).
            if uuid::Uuid::parse_str(&thread).map_or(true, |u| u.get_version_num() == 4) {
                return Ok(Vec::new());
            }
            read_history(launch, thread, account, false).await
        })
    }

    fn async_history(&self) -> bool {
        true
    }

    /// `updateNativeThreadArchiveState`.
    fn archive_native(&self, persistence: Value, archived: bool) -> Option<BoxResult> {
        let launch = self.launch.clone();
        let account = super::provider::handle_account(&persistence);
        let id = |key: &str| persistence[key].as_str().filter(|id| !id.is_empty());
        let thread = id("nativeHandle").or(id("sessionId"))?.to_owned();
        Some(Box::pin(async move {
            let done = scratch(&launch, "", &account, move |s| {
                Box::pin(async move { set_archived(&s.rpc, &thread, archived).await })
            });
            done.await?
        }))
    }

    fn load_history(&self, persistence: Value) -> super::provider::BoxHistory {
        let thread = persistence["sessionId"].as_str().unwrap_or("").to_owned();
        let account = super::provider::handle_account(&persistence);
        Box::pin(read_history(self.launch.clone(), thread, account, true))
    }

    fn process_id(&self, agent_id: &str) -> Option<u32> {
        live_session(&self.sessions, agent_id)?.rpc.pid()
    }

    /// Kills the agent's app-server.
    fn close(&self, agent_id: &str) -> BoxResult {
        let session = self.sessions.lock().unwrap().remove(agent_id);
        Box::pin(async move {
            if let Some(s) = session {
                s.rpc.kill().await;
            }
            Ok(())
        })
    }

    /// `listCommands`: `/compact`, skills from `skills/list` (the agent's
    /// app-server, else a scratch one; the filesystem when that fails) and
    /// `$CODEX_HOME/prompts`, and `/goal` when the binary supports goals.
    fn list_commands(&self, agent_id: Option<&str>, cwd: &str, _config: Value) -> BoxValue {
        let session = agent_id.and_then(|id| live_session(&self.sessions, id));
        let launch = self.launch.clone();
        let goals_cell = self.goals.clone();
        let cwd = cwd.to_string();
        Box::pin(async move {
            let goals = match &session {
                Some(s) => s.goals,
                None => goals_enabled(&launch, &goals_cell).await,
            };
            let (skills, env) = match session {
                Some(s) => (session_skills(&s.rpc, &cwd).await, s.env.clone()),
                None => {
                    let dir = cwd.clone();
                    let skills = with_scratch(&launch, &cwd, move |s| {
                        Box::pin(async move { session_skills(&s.rpc, &dir).await })
                    })
                    .await
                    .ok()
                    .flatten();
                    (skills, launch_env(&launch, &None))
                }
            };
            let home = commands::codex_home(&env);
            Ok(commands::command_list(
                skills,
                std::path::Path::new(&cwd),
                &home,
                goals,
            ))
        })
    }

    /// `listModels`: `model/list` with the configured defaults.
    fn models(&self, cwd: &str) -> BoxValue {
        let launch = self.launch.clone();
        let cwd = cwd.to_string();
        Box::pin(async move {
            let provider = launch.provider_id().to_string();
            with_scratch(&launch, &cwd, |s| {
                Box::pin(async move {
                    let list = s
                        .rpc
                        .request("model/list", json!({}), Some(REQUEST_TIMEOUT))
                        .await?;
                    let saved = s
                        .rpc
                        .request("getUserSavedConfig", json!({}), Some(REQUEST_TIMEOUT))
                        .await
                        .ok();
                    let (model, effort) = commands::configured_defaults(saved.as_ref(), None);
                    let read = if model.is_some() && effort.is_some() {
                        None
                    } else {
                        s.rpc
                            .request("config/read", json!({}), Some(REQUEST_TIMEOUT))
                            .await
                            .ok()
                    };
                    let (model, effort) =
                        commands::configured_defaults(saved.as_ref(), read.as_ref());
                    Ok(commands::model_definitions(
                        &provider,
                        &list,
                        model.as_deref(),
                        effort.as_deref(),
                    ))
                })
            })
            .await?
        })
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
        let ctx = Ctx {
            launch: self.launch.clone(),
            sessions: self.sessions.clone(),
            goals: self.goals.clone(),
            turns: self.turns.clone(),
            background: self.background.clone(),
        };
        Box::pin(async move {
            let agent = input.agent_id.clone();
            let sessions = ctx.sessions.clone();
            run(ctx, input, out, cancel).await;
            // One-shot internal turns get a fresh agent id each time: reap them.
            if crate::agents::provider::is_internal(&agent) {
                let session = sessions.lock().unwrap().remove(&agent);
                if let Some(s) = session {
                    s.rpc.kill().await;
                }
            }
        })
    }
}

#[cfg(test)]
pub(super) mod tests;

/// `buildCodexDisabledSkillsConfig`: `skills.config=[{name="x",enabled=false}]`, or None.
pub fn disabled_skills_config(policy: &Value) -> Option<String> {
    let names = policy.get("codexDisabled")?.as_array()?;
    if names.is_empty() {
        return None;
    }
    let entries: Vec<String> = names
        .iter()
        .filter_map(Value::as_str)
        .map(|n| {
            format!(
                "{{name={},enabled=false}}",
                serde_json::to_string(n).unwrap()
            )
        })
        .collect();
    Some(format!("skills.config=[{}]", entries.join(",")))
}

#[cfg(test)]
mod skills_tests {
    #[test]
    fn disabled_skills_config_matches_node() {
        let p = serde_json::json!({ "codexDisabled": ["frogg-delegate", "frogg-x"] });
        assert_eq!(
            super::disabled_skills_config(&p).unwrap(),
            r#"skills.config=[{name="frogg-delegate",enabled=false},{name="frogg-x",enabled=false}]"#
        );
        assert!(
            super::disabled_skills_config(&serde_json::json!({ "codexDisabled": [] })).is_none()
        );
    }
}

/// `thread/list` rows as importable descriptors, kept to `cwd` when given
/// (`filterCodexThreadsByCwd`: a row without a cwd never matches).
pub fn importable_threads(response: &Value, cwd: Option<&str>, limit: usize) -> Vec<Value> {
    let canon = |p: &str| crate::realpath::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
    let wanted = cwd.map(canon);
    let daemon_cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    response
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|t| t.is_object())
        .filter(|t| match &wanted {
            None => true,
            Some(w) => t
                .get("cwd")
                .and_then(Value::as_str)
                .is_some_and(|c| &canon(c) == w),
        })
        .take(limit)
        .map(|t| {
            let s = |k: &str| t.get(k).and_then(Value::as_str);
            let preview = s("preview");
            let title = s("name").filter(|n| !n.trim().is_empty()).or(preview);
            let secs = t
                .get("updatedAt")
                .and_then(Value::as_f64)
                .or_else(|| t.get("createdAt").and_then(Value::as_f64))
                .unwrap_or(0.0);
            json!({
                "providerHandleId": s("id").unwrap_or(""),
                "cwd": s("cwd").unwrap_or(&daemon_cwd),
                "title": title,
                "firstPromptPreview": preview,
                "lastPromptPreview": preview,
                "lastActivityMs": (secs * 1000.0) as u64,
            })
        })
        .collect()
}

#[cfg(test)]
mod importable_tests {
    use super::*;

    #[test]
    fn thread_list_rows_become_descriptors_filtered_by_cwd() {
        let response = json!({ "data": [
            { "id": "t1", "cwd": "/nonexistent/a", "preview": "hi", "updatedAt": 2 },
            { "id": "t2", "cwd": "/nonexistent/b", "name": "Named", "preview": "p", "createdAt": 1 },
            { "id": "t3", "preview": "no cwd" },
        ]});
        let all = importable_threads(&response, None, 10);
        assert_eq!(all.len(), 3);
        assert_eq!(all[1]["title"], "Named");
        assert_eq!(all[0]["lastActivityMs"], 2000);
        let only = importable_threads(&response, Some("/nonexistent/a"), 10);
        assert_eq!(only.len(), 1);
        assert_eq!(only[0]["providerHandleId"], "t1");
        assert_eq!(only[0]["title"], "hi");
    }
}
