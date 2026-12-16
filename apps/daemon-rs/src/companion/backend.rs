//! The seam between the turn loop and whatever generates the words (`backend.ts`): text
//! deltas, tool calls and tool results in the Companion's own vocabulary.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::{mpsc, Notify};

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `tool_started` comes only from a backend that runs the tool itself.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    TextDelta(String),
    ToolStarted(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub id: String,
    pub content: String,
    pub is_error: bool,
}

/// `CompanionTurnError`: why the model refused the turn.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnError {
    /// "authentication", "rate_limit", "api" or "connection".
    pub reason: &'static str,
    pub message: String,
    pub status: Option<u16>,
}

impl TurnError {
    pub fn new(reason: &'static str, message: impl Into<String>, status: Option<u16>) -> Self {
        Self {
            reason,
            message: message.into(),
            status,
        }
    }
}

/// An `AbortSignal`: set once, awaited by anyone.
#[derive(Default)]
pub struct Abort {
    set: AtomicBool,
    notify: Notify,
}

impl Abort {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    pub fn abort(&self) {
        self.set.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
    pub fn aborted(&self) -> bool {
        self.set.load(Ordering::SeqCst)
    }
    pub async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            if self.aborted() {
                return;
            }
            notified.await;
        }
    }
}

/// One tool the backend may declare: name, description and JSON Schema.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub deferred: bool,
    pub input_schema: Value,
}

/// `{ ok, content | error }`.
pub type ToolOutcome = Result<String, String>;

/// The tool catalog as backends see it: what to declare and how to run a call.
pub trait ToolHost: Send + Sync {
    fn specs(&self) -> Vec<ToolSpec>;
    fn invoke<'a>(&'a self, name: &'a str, input: Value) -> BoxFut<'a, ToolOutcome>;
}

pub struct TurnInput {
    /// The user text, notebook preamble already applied.
    pub text: String,
    /// Prior turns, oldest first, `(role, text)`.
    pub history: Vec<(String, String)>,
    pub abort: Arc<Abort>,
}

pub trait Turn: Send {
    /// Streams one assistant response into `events`; the calls returned must be run and
    /// fed to the next `respond`. Empty ends the turn.
    fn respond<'a>(
        &'a mut self,
        results: Vec<ToolResult>,
        events: &'a mpsc::UnboundedSender<Event>,
    ) -> BoxFut<'a, Result<Vec<ToolCall>, TurnError>>;
}

pub trait Backend: Send + Sync {
    fn kind(&self) -> &'static str;
    /// Pay any cold start at session open so no conversational turn does.
    fn warm(&self) -> BoxFut<'_, Result<(), String>>;
    fn begin_turn(&self, input: TurnInput) -> Box<dyn Turn + '_>;
    fn close(&self) -> BoxFut<'_, ()>;
}

/// Shared by the CLI and Codex backends: whether the harness must be recycled before this
/// turn, because the history the user heard is not what the harness remembers.
pub fn needs_repair(previous_reply: Option<&str>, history: &[(String, String)]) -> bool {
    let Some(previous) = previous_reply else {
        return false;
    };
    match history.last() {
        Some((role, text)) => role != "assistant" || text != previous,
        None => true,
    }
}

/// `history.map(e => `${role}: ${text}`).join("\n")`.
pub fn render_history(history: &[(String, String)]) -> String {
    history
        .iter()
        .map(|(role, text)| format!("{role}: {text}"))
        .collect::<Vec<_>>()
        .join("\n")
}
