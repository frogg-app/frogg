//! The provider seam of the Rust agent manager (phase 4 of
//! docs/plans/rust-daemon-full-port.md), the Rust side of `AgentClient` /
//! `AgentSession` in `agent/agent-sdk-types.ts`.
//!
//! A provider runs one turn at a time: it receives the prompt, streams
//! `AgentStreamEvent`-shaped values (without `turnId`, which the manager stamps),
//! and ends the turn with exactly one terminal event (`turn_completed`,
//! `turn_failed` or `turn_canceled`). Permission prompts are sent with a reply
//! channel; the turn blocks on it until a client answers or the turn is canceled.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};

pub type BoxFut = Pin<Box<dyn Future<Output = ()> + Send>>;
/// A stored conversation's items, or why it could not be read.
pub type BoxHistory = Pin<Box<dyn Future<Output = Result<Vec<Value>, String>> + Send>>;
pub type BoxResult = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
pub type BoxSteer = Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>;
pub type BoxValue = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;

/// An image block of a prompt (`AgentPromptContentBlock` of type image): the
/// base64 bytes as the client sent them, and the copy the manager saved under
/// `$FROGG_HOME/prompt-images` for the timeline.
#[derive(Debug, Clone, Default)]
pub struct ImageInput {
    pub data: String,
    pub mime_type: String,
    pub path: Option<String>,
}

/// A provider as configured: a built-in, or a `config.json` `agents.providers`
/// entry (custom-providers.mdx) that overrides one or derives a new id from an
/// implementation (`extends`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderSpec {
    /// The provider id agents carry.
    pub id: String,
    /// The implementation: claude, codex, copilot, cursor, opencode, pi, omp, acp.
    pub extends: String,
    pub label: Option<String>,
    pub description: Option<String>,
    /// Replaces the default launch argv.
    pub command: Option<Vec<String>>,
    /// Merged over the base provider's environment.
    pub env: BTreeMap<String, String>,
    /// Provider-specific options.
    pub params: Value,
    /// Replaces the discovered model list.
    pub models: Option<Vec<Value>>,
    /// Added to the discovered model list.
    pub additional_models: Vec<Value>,
    pub disallowed_tools: Vec<String>,
    /// Its `OPENAI_BASE_URL` is a guest's model gateway, which built-in Codex then uses too.
    pub gateway: bool,
}

/// What a provider needs to run one turn.
// Fields the mock ignores; the real providers read them.
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct TurnInput {
    pub agent_id: String,
    pub cwd: String,
    pub prompt: String,
    /// Provider conversation id, stable across turns and restarts.
    pub session_id: String,
    pub model: Option<String>,
    pub mode_id: Option<String>,
    /// The mode the agent was in before plan mode, when it is in that one: approving a plan can
    /// go back to it.
    pub mode_before_plan: Option<String>,
    /// `config.thinkingOptionId` (reasoning effort).
    pub thinking_option_id: Option<String>,
    /// `config.providerOptions` (e.g. `approval_policy`).
    pub provider_options: Option<Value>,
    /// The sign-in account: None is the provider's daemon-wide active account,
    /// `Some(None)` its primary config dir, `Some(Some(id))` that account.
    pub provider_account_id: Option<Option<String>>,
    /// The stored `AgentPersistenceHandle` to resume, when there is one.
    pub persistence: Option<Value>,
    /// The agent's stored `config` (`AgentSessionConfig` fields: modeId, model,
    /// thinkingOptionId, featureValues, providerOptions, systemPrompt, mcpServers...).
    pub config: Value,
    /// Image blocks sent with the prompt.
    pub images: Vec<ImageInput>,
    /// The client's `messageId` of the prompt, when it sent one (rewind targets).
    pub message_id: Option<String>,
    /// The JSON schema this turn's answer must follow (`outputSchema`): Codex and OpenCode.
    pub output_schema: Option<Value>,
    /// The MCP servers for this agent (`McpServerConfig` map): the stored
    /// `config.mcpServers` plus the daemon's own `frogg` server when injection
    /// is on, with this agent's bearer. None when there are none.
    pub mcp_servers: Option<Value>,
    /// How large a context Claude lets grow before it compacts by itself, in tokens; None
    /// leaves that to Claude (see `auto_cut::claude_window`).
    pub auto_compact_window: Option<u64>,
    /// Variables given when the agent was created. They may hold secrets: never store them.
    pub env: Vec<(String, String)>,
}

impl TurnInput {
    /// What the agent was created with, and what tells a command it runs whose it is
    /// (`buildLaunchContext`); the CLI links an agent it starts to this one. Empty outside an
    /// agent.
    pub fn agent_env(&self) -> Vec<(String, String)> {
        if self.agent_id.is_empty() {
            return Vec::new();
        }
        let mut env = self.env.clone();
        env.retain(|(k, _)| k != "FROGG_AGENT_ID" && k != "FROGG_AGENT_CWD");
        env.push(("FROGG_AGENT_ID".into(), self.agent_id.clone()));
        env.push(("FROGG_AGENT_CWD".into(), self.cwd.clone()));
        env
    }

    /// One of the daemon's own runs (a title, a summary): it leaves no conversation behind and
    /// uses no tools.
    pub fn is_internal(&self) -> bool {
        is_internal(&self.agent_id)
    }

    /// The conversation to reopen, empty when there is none yet. The manager makes up a v4 id
    /// for a new agent; the provider's own comes with a `nativeHandle`.
    pub fn resume_id(&self) -> &str {
        resume_id(self.persistence.as_ref(), &self.session_id)
    }
}

/// [`TurnInput::resume_id`] of a stored handle.
pub fn resume_id<'a>(persistence: Option<&Value>, session_id: &'a str) -> &'a str {
    let reported = persistence
        .and_then(|p| p.get("nativeHandle"))
        .and_then(Value::as_str)
        .is_some_and(|h| !h.is_empty());
    let made_up = || uuid::Uuid::parse_str(session_id).is_ok_and(|u| u.get_version_num() == 4);
    if reported || !made_up() {
        session_id
    } else {
        ""
    }
}

/// `Hub::one_shot` names its runs so.
pub fn is_internal(agent_id: &str) -> bool {
    agent_id.starts_with(INTERNAL_PREFIX)
}

pub const INTERNAL_PREFIX: &str = "internal-";

pub enum ProviderEvent {
    /// An `AgentStreamEvent` (`timeline`, `turn_*`, `thread_started`, ...).
    Stream(Value),
    /// An `AgentPermissionRequest`; the turn waits for the client's
    /// `AgentPermissionResponse` on `reply` (dropped when the turn is canceled). A
    /// `permission_resolved` stream event with its `requestId` takes the request back.
    Permission {
        request: Value,
        reply: oneshot::Sender<Value>,
    },
    /// A prompt that outlives its turn (Codex's plan approval card): the provider
    /// ends the turn right after sending it, and the manager keeps it pending
    /// while the agent is idle, so the agent does not show as running. Allowing
    /// it applies `follow_up` (see [`FollowUp`]); denying it (the client, a new
    /// prompt or a cancel) appends `on_deny` to the timeline when set. Either way
    /// the provider is not called back: the follow-up turn is an ordinary turn.
    DeferredPermission {
        request: Value,
        follow_up: FollowUp,
        on_deny: Option<Value>,
    },
}

/// What allowing a [`ProviderEvent::DeferredPermission`] does: merge
/// `feature_values` into the agent's stored `config.featureValues`, then run
/// `prompt` as a new turn (recorded as a user message), as Node's
/// `AgentPermissionResult.followUpPrompt` does.
#[derive(Debug, Clone, Default)]
pub struct FollowUp {
    pub prompt: String,
    pub feature_values: serde_json::Map<String, Value>,
}

/// What a provider's session does between the turns the manager started
/// ([`Provider::watch_background`]).
pub enum Background {
    /// The session opened a turn by itself (a background sub-agent worked or finished).
    /// `events` streams it like [`Provider::run_turn`]; `cancel` interrupts it.
    Turn {
        agent_id: String,
        events: mpsc::Receiver<ProviderEvent>,
        cancel: watch::Sender<bool>,
    },
    /// A `provider_subagent` or `timeline` event outside any turn, or a `turn_failed` when the
    /// session died between turns.
    Event { agent_id: String, event: Value },
}

/// A persistence handle that also names the account its conversation is under, for
/// [`Provider::load_history`]. `account` is a chat's `providerAccountId`: absent, null or an id.
pub fn with_account(mut handle: Value, account: Option<&Value>) -> Value {
    if let (Some(handle), Some(account)) = (handle.as_object_mut(), account) {
        handle.insert("providerAccountId".into(), account.clone());
    }
    handle
}

/// The account [`with_account`] put on a handle, as [`TurnInput::provider_account_id`].
pub fn handle_account(handle: &Value) -> Option<Option<String>> {
    handle
        .get("providerAccountId")
        .map(|v| v.as_str().map(str::to_owned))
}

pub trait Provider: Send + Sync {
    #[allow(dead_code)]
    fn id(&self) -> &str;
    /// `AgentCapabilityFlags`.
    fn capabilities(&self) -> Value {
        json!({
            "supportsStreaming": true,
            "supportsSessionPersistence": true,
            "supportsDynamicModes": false,
            "supportsMcpServers": false,
            "supportsReasoningStream": false,
            "supportsToolInvocations": true,
            "supportsRewindConversation": false,
            "supportsRewindFiles": false,
            "supportsRewindBoth": false,
        })
    }
    /// `AgentMode[]` the agent can switch between.
    fn modes(&self) -> Value {
        json!([])
    }
    /// The program it starts, by name or path, for the provider's diagnostic.
    fn launch_command(&self) -> Option<String> {
        None
    }
    /// The modes an agent's live session reported, when they can differ from
    /// [`Provider::modes`].
    fn session_modes(&self, _agent_id: &str) -> Option<Value> {
        None
    }
    /// Timeline items of an earlier conversation, oldest first, for rehydrating an
    /// agent after a restart or resume (`streamHistory` in TS).
    fn history(&self, _session_id: &str) -> Vec<Value> {
        Vec::new()
    }
    /// Extra `persistence.metadata` for a conversation, merged after each turn
    /// (`describePersistence` in TS).
    fn persistence_metadata(&self, _session_id: &str) -> Option<Value> {
        None
    }
    /// True when the provider assigns its own conversation ids (Claude): the
    /// manager then stores no persistence handle until the provider reports one
    /// through [`Provider::persistence_handle`], and a fresh agent's `session_id`
    /// is empty.
    fn assigns_session_id(&self) -> bool {
        false
    }
    /// False when closing the agent's process would lose its conversation.
    fn can_reopen(&self, _agent_id: &str) -> bool {
        true
    }
    /// The full persistence handle for an agent's conversation, read after each
    /// turn; replaces the stored one when Some.
    fn persistence_handle(&self, _agent_id: &str) -> Option<Value> {
        None
    }
    /// `listImportableSessions`: recent native sessions this provider could
    /// adopt, newest first, as `{providerHandleId, cwd, title, firstPromptPreview,
    /// lastPromptPreview, lastActivityMs}`.
    fn importable_sessions(&self, _cwd: Option<String>, _limit: usize) -> BoxValue {
        Box::pin(async { Ok(json!([])) })
    }
    /// The sessions of a folder on every account, shaped as
    /// [`Provider::importable_sessions`]: where the conversation before a clean cut is.
    fn earlier_sessions(&self, cwd: String, limit: usize) -> BoxValue {
        self.importable_sessions(Some(cwd), limit)
    }
    /// What an imported session last ran with, for the new agent's config: `title`, `model`,
    /// `modeId`, `thinkingOptionId`, each only when known.
    fn import_config(&self, _handle: &str, _cwd: &str) -> BoxValue {
        Box::pin(async { Ok(json!({})) })
    }
    /// True when history must be loaded with [`Provider::load_history`] (it
    /// needs a process or I/O) rather than [`Provider::history`].
    fn async_history(&self) -> bool {
        false
    }
    /// Timeline items of a stored conversation, from its persistence handle, which also names
    /// the chat's account ([`with_account`]).
    /// It may also yield `provider_subagent` stream events (OMP's sub-agent
    /// descriptors and transcripts): the manager applies those to its subagent
    /// store instead of the timeline. An error is retried the next time the history is
    /// needed; a conversation with nothing in it is an empty list.
    fn load_history(&self, _persistence: Value) -> BoxHistory {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// A stored conversation's items for the background text index. Must not leave a process
    /// running: empty when reading it would (it is indexed once it is opened).
    fn stored_history(&self, _persistence: Value) -> BoxHistory {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Rewinds the conversation, files or both to just before the user message
    /// `message_id` (`supportsRewind*` capabilities). `agent` carries the
    /// agent's cwd, model, config and account (prompt fields empty), for
    /// providers that fork a new conversation. Unsupported by default.
    fn rewind(
        &self,
        _session_id: &str,
        _message_id: &str,
        _mode: &str,
        _agent: &TurnInput,
    ) -> BoxResult {
        Box::pin(async { Err("This provider cannot rewind.".to_string()) })
    }
    /// The conversation id a successful [`Provider::rewind`] of `session_id` moved
    /// the agent to, when the rewind forked a new one (Codex): the manager stores
    /// it as the agent's `persistence.sessionId` before reloading history. Empty when the
    /// conversation starts over with nothing to resume (Claude): the handle is dropped.
    fn session_after_rewind(&self, _session_id: &str) -> Option<String> {
        None
    }
    /// A copy of the agent's conversation as it is now, also in the middle of a turn, as the
    /// persistence handle of a new one. `agent` is as for [`Provider::rewind`].
    fn fork(&self, _agent: &TurnInput) -> BoxValue {
        Box::pin(async { Err("This provider cannot fork.".to_string()) })
    }
    /// Deletes a stored conversation for good. `persistence` names the chat's account
    /// ([`with_account`]). Does nothing where the provider keeps none of its own or offers no way.
    fn forget(&self, _persistence: Value) -> BoxResult {
        Box::pin(async { Ok(()) })
    }
    /// `AgentFeature[]` for an agent's snapshot (`features`), from its stored
    /// config; None when the provider has none.
    fn features(&self, _agent_id: &str, _config: &Value) -> Option<Value> {
        None
    }
    /// `setFeature` validation: Err rejects `set_agent_feature_request` before
    /// the value is stored in `config.featureValues`.
    fn check_feature(
        &self,
        _config: &Value,
        _feature_id: &str,
        _value: &Value,
    ) -> Result<(), String> {
        Ok(())
    }
    /// Applies changed settings to the agent's live session (`setModel`, `setMode`,
    /// `setThinkingOption` and `setFeature` in Node). `changes` holds only what changed, under
    /// its config keys, null for the default. Ok is an `AgentProviderNotice` or null. Providers
    /// that read their settings at each turn need nothing.
    fn configure(&self, _agent_id: &str, _changes: Value) -> BoxValue {
        Box::pin(async { Ok(Value::Null) })
    }
    /// An error when a turn for the agent with this stored record cannot start
    /// (`startTurn` throwing in Node); the prompt is then rejected, not queued.
    fn start_error(&self, _record: &serde_json::Map<String, Value>) -> Option<String> {
        None
    }
    /// False when the provider refused to interrupt the agent's running turn
    /// (Node's `session.interrupt()` throwing). The manager then rejects the stop or
    /// replacement that needed the cancel, as Node's `AgentRunCancellationError`.
    fn acknowledges_interrupt(&self, _agent_id: &str) -> bool {
        true
    }
    /// True when [`Provider::steer`] can deliver a prompt into a running turn.
    fn supports_steer(&self) -> bool {
        false
    }
    /// `steerActiveTurn`: adds `prompt` to the agent's running turn without
    /// interrupting it. Ok(true) when accepted; Ok(false) when the turn cannot
    /// take it now (the manager then queues the prompt). With `clear_permissions` the
    /// turn's pending permissions are denied first. `message_id` is the client's
    /// id of the steered prompt, so a later rewind can target it.
    fn steer(
        &self,
        _agent_id: &str,
        _prompt: String,
        _images: Vec<ImageInput>,
        _message_id: Option<String>,
        _clear_permissions: bool,
    ) -> BoxSteer {
        Box::pin(async { Ok(false) })
    }
    /// `tryHandleOutOfBand`: a slash command that runs beside the agent's running turn instead of
    /// ending it (`/compact`, `/goal`). Yields the events to show. None when `prompt` is not one.
    fn out_of_band(&self, _agent_id: &str, _prompt: &str) -> Option<BoxHistory> {
        None
    }
    /// Releases what the provider holds for an agent (its process, session or
    /// server-side state). Called when the agent is deleted or archived, and
    /// after internal one-shot turns. Idempotent.
    /// The OS process holding this agent's session, when it has its own (memory lookups).
    fn process_id(&self, _agent_id: &str) -> Option<u32> {
        None
    }
    fn close(&self, _agent_id: &str) -> BoxResult {
        Box::pin(async { Ok(()) })
    }
    /// `archiveNativeSession` / `unarchiveNativeSession`: marks a stored conversation, and only
    /// that one, in the provider's own list. `persistence` names the chat's account
    /// ([`with_account`]). None when the provider has no such mark.
    fn archive_native(&self, _persistence: Value, _archived: bool) -> Option<BoxResult> {
        None
    }
    /// False while [`Provider::modes`] is only a guess, before the provider reported its own.
    fn knows_modes(&self) -> bool {
        true
    }
    /// `AgentSlashCommand[]` for an agent (`agent_id` set; its stored config and
    /// `persistence` in `config`) or a draft config (`listCommands` /
    /// `listDraftCommands` in TS). Running one is sending its text as a prompt.
    fn list_commands(&self, _agent_id: Option<&str>, _cwd: &str, _config: Value) -> BoxValue {
        Box::pin(async { Ok(json!([])) })
    }
    /// `AgentModelDefinition[]` the provider offers, for choosing the clean-cut
    /// summary model. Empty when unknown; config.json `models` replace it.
    fn models(&self, _cwd: &str) -> BoxValue {
        Box::pin(async { Ok(json!([])) })
    }
    /// `isAvailable`: false when the provider cannot launch here (its binary is not
    /// installed), so the snapshot reports it `unavailable` without fetching models.
    fn available(&self) -> bool {
        self.unavailable_reason().is_none()
    }
    /// Why it cannot launch, when that is not just a missing binary.
    fn unavailable_reason(&self) -> Option<String> {
        None
    }
    /// `listDraftFeatures`: the `AgentFeature[]` a draft config would offer, or None
    /// when this provider does not compute draft features natively yet.
    fn draft_features(&self, _cwd: &str, _config: &Value) -> Option<BoxValue> {
        None
    }
    /// Where to report turns the session starts by itself. Providers that have none ignore it.
    fn watch_background(&self, _sink: mpsc::UnboundedSender<Background>) {}
    /// Runs one turn. `cancel` flips to true on interrupt; the provider must then
    /// end with `turn_canceled` promptly.
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFut;
}

/// True when `command` names an executable: an existing path, or a file on PATH.
pub fn on_path(command: &str) -> bool {
    crate::command::find(command).is_some()
}

/// True for the events that end a turn.
pub fn is_terminal(event: &Value) -> bool {
    matches!(
        event.get("type").and_then(Value::as_str),
        Some("turn_completed" | "turn_failed" | "turn_canceled")
    )
}
