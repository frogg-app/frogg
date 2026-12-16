//! The provider seam of the Rust agent manager (phase 4 of
//! docs/plans/rust-daemon-full-port.md), the Rust side of `AgentClient` /
//! `AgentSession` in `agent/agent-sdk-types.ts`.
//!
//! A provider runs one turn at a time: it receives the prompt, streams
//! `AgentStreamEvent`-shaped values (without `turnId`, which the manager stamps),
//! and ends the turn with exactly one terminal event (`turn_completed`,
//! `turn_failed` or `turn_canceled`). Permission prompts are sent with a reply
//! channel; the turn blocks on it until a client answers or the turn is canceled.

use std::future::Future;
use std::pin::Pin;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};

pub type BoxFut = Pin<Box<dyn Future<Output = ()> + Send>>;
pub type BoxHistory = Pin<Box<dyn Future<Output = Vec<Value>> + Send>>;
pub type BoxResult = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

/// What a provider needs to run one turn.
// Fields the mock ignores; the real providers read them.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct TurnInput {
    pub agent_id: String,
    pub cwd: String,
    pub prompt: String,
    /// Provider conversation id, stable across turns and restarts.
    pub session_id: String,
    pub model: Option<String>,
    pub mode_id: Option<String>,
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
}

pub enum ProviderEvent {
    /// An `AgentStreamEvent` (`timeline`, `turn_*`, `thread_started`, ...).
    Stream(Value),
    /// An `AgentPermissionRequest`; the turn waits for the client's
    /// `AgentPermissionResponse` on `reply` (dropped when the turn is canceled).
    Permission {
        request: Value,
        reply: oneshot::Sender<Value>,
    },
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
    /// The full persistence handle for an agent's conversation, read after each
    /// turn; replaces the stored one when Some.
    fn persistence_handle(&self, _agent_id: &str) -> Option<Value> {
        None
    }
    /// True when history must be loaded with [`Provider::load_history`] (it
    /// needs a process or I/O) rather than [`Provider::history`].
    fn async_history(&self) -> bool {
        false
    }
    /// Timeline items of a stored conversation, from its persistence handle.
    fn load_history(&self, _persistence: Value) -> BoxHistory {
        Box::pin(async { Vec::new() })
    }
    /// Rewinds the conversation, files or both to just before the user message
    /// `message_id` (`supportsRewind*` capabilities). Unsupported by default.
    fn rewind(&self, _session_id: &str, _message_id: &str, _mode: &str) -> BoxResult {
        Box::pin(async { Err("This provider cannot rewind.".to_string()) })
    }
    /// Runs one turn. `cancel` flips to true on interrupt; the provider must then
    /// end with `turn_canceled` promptly.
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
    ) -> BoxFut;
}

/// True for the events that end a turn.
pub fn is_terminal(event: &Value) -> bool {
    matches!(
        event.get("type").and_then(Value::as_str),
        Some("turn_completed" | "turn_failed" | "turn_canceled")
    )
}
