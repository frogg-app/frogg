//! Native agent lifecycle (phase 4 of docs/plans/rust-daemon-full-port.md),
//! behind `FROGG_RS_NATIVE_AGENTS=1`.
//!
//! With the flag on, Rust is the single writer for agent state: every agent RPC
//! below is answered here and never reaches Node, agent records under
//! `$FROGG_HOME/agents` are written only by this module (Node's `AgentStorage`
//! skips its writes under the same flag), and timelines live here in memory as
//! they do in Node. Ownership switches whole, never per agent.
//!
//! Ported so far: create, run state, the response loop, timeline append with
//! projected coalescing, interrupt and the continuation queue (a message sent
//! during a turn interrupts it and runs next, which is what Node does for
//! providers without steering), wait-for-finish, permissions, mode/model/thinking
//! switches, rename/labels, attention, archive, delete, and restore from disk on
//! restart. Providers: `mock` (and the test fakes, see `mock.rs`).

mod account_aliases;
pub mod account_mcp;
pub(crate) mod accounts;
pub mod acp;
pub mod agent_message;
mod auto_cut;
pub(crate) use auto_cut::DEFAULT_CONTEXT_LIMIT;
mod auto_title;
mod background;
pub mod chat;
pub mod claude_history;
#[cfg(test)]
mod claude_launch_tests;
mod claude_linked;
pub mod claude_native;
mod claude_tasks;
mod coalesce;
pub mod codex;
mod diagnostics;
mod features;
mod guest;
mod held_note;
pub mod idle;
mod item_limit;
mod legacy;
pub mod lifecycle;
pub mod marketplace;
pub mod mcp_support;
pub mod mock;
mod name_search;
mod native_archive;
mod omp_tools;
pub mod opencode;
mod owned;
pub mod pi;
mod pi_sessions;
pub mod procs;
pub mod projection;
pub mod provider;
pub mod provider_definitions;
pub mod provider_rpc;
pub mod providers;
mod reply_preview;
pub mod rpc;
pub mod sender;
mod sent_log;
mod session_usage;
mod shell_escape;
pub mod side_chat;
pub mod sidecar;
mod snapshots;
pub mod structured;
pub(crate) mod text_index;
pub mod usage;
pub mod usage_limit;
mod validation;
pub mod workspace;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Delay before `autoArchive` runs after the first turn ends.
/// Node's `providerRefreshDeadline`: `PROVIDER_REFRESH_TIMEOUT_MS`, else
/// `agents.catalogRefreshTimeoutMs`, each when it is a positive integer up to 2^31-1; else
/// 120 s. Read for each load, so a changed key counts at once.
fn provider_refresh_timeout(home: &Path) -> Duration {
    set_refresh_timeout(home).unwrap_or(Duration::from_secs(120))
}

/// The same for listing sessions to import, where the user waits for all providers at once:
/// shorter unless the user set one.
fn import_list_timeout(home: &Path) -> Duration {
    set_refresh_timeout(home).unwrap_or(Duration::from_secs(20))
}

fn set_refresh_timeout(home: &Path) -> Option<Duration> {
    let env = std::env::var("FROGG_PROVIDER_REFRESH_TIMEOUT_MS").ok();
    refresh_timeout(env, home)
}

fn refresh_timeout(env: Option<String>, home: &Path) -> Option<Duration> {
    let configured = || {
        let config = std::fs::read(home.join("config.json")).ok()?;
        let config: Value = serde_json::from_slice(&config).ok()?;
        let ms = config
            .pointer("/agents/catalogRefreshTimeoutMs")?
            .as_u64()?;
        parse_refresh_timeout(Some(ms.to_string()))
    };
    parse_refresh_timeout(env).or_else(configured)
}

fn parse_refresh_timeout(raw: Option<String>) -> Option<Duration> {
    raw.and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| (1..=2_147_483_647).contains(ms))
        .map(Duration::from_millis)
}

#[cfg(test)]
#[test]
fn provider_refresh_timeout_reads_node_env() {
    let home = std::env::temp_dir().join(format!("frogg-refresh-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let of = |env: Option<&str>| {
        refresh_timeout(env.map(str::to_owned), &home).map_or(0, |t| t.as_millis())
    };
    assert_eq!(of(None), 0);
    assert_eq!(of(Some("90000")), 90_000);
    assert_eq!((of(Some("0")), of(Some("x"))), (0, 0));
    let set = |ms: Value| {
        let config = json!({ "agents": { "catalogRefreshTimeoutMs": ms } });
        std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    };
    set(json!(45_000));
    assert_eq!((of(None), of(Some("90000"))), (45_000, 90_000));
    set(json!(60_000));
    assert_eq!(of(None), 60_000);
    set(json!(0));
    assert_eq!(of(None), 0);
    if std::env::var_os("FROGG_PROVIDER_REFRESH_TIMEOUT_MS").is_none() {
        assert_eq!(provider_refresh_timeout(&home).as_millis(), 120_000);
    }
    std::fs::remove_dir_all(home).unwrap();
}

const AUTO_ARCHIVE_GRACE: Duration = Duration::from_millis(1500);

use serde_json::{json, Map, Value};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::pager;
use crate::store::{self, atomic, timeline};
use provider::{ImageInput, Provider, ProviderEvent, TurnInput};

/// `FROGG_RS_NATIVE_AGENTS=1`: Rust owns agent lifecycle and state.
/// Appended to every agent's system prompt: the Frogg client opens a link's target, so file
/// links must point at the full host path even when the text is short.
pub const PATH_LINK_PROMPT: &str = "When you mention a file or folder on this machine, link it as a markdown link whose target is the full absolute path, e.g. [storage-4.png](/tmp/shots/storage-4.png). The link text can be short; the target must be the full path.";

pub fn enabled() -> bool {
    flag("FROGG_RS_NATIVE_AGENTS")
}

fn flag(name: &str) -> bool {
    std::env::var(name)
        .map(|v| matches!(v.trim(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

/// The ids the mock provider takes. A daemon in use has none, since what it returns is
/// test data (`DEV_AGENT_PROVIDER_DEFINITIONS`).
fn mock_ids(dev: bool, fakes: bool) -> &'static [&'static str] {
    match (dev, fakes) {
        (_, true) => &["mock", "claude", "codex", "opencode"],
        (true, false) => &["mock"],
        (false, false) => &[],
    }
}

/// Request types answered natively when the flag is on.
pub const CLAIMED: &[&str] = &[
    "create_agent_request",
    "resume_agent_request",
    "send_agent_message_request",
    "fetch_agents_request",
    "fetch_agent_history_request",
    "fetch_agent_request",
    "fetch_agent_timeline_request",
    "cancel_agent_request",
    "delete_agent_request",
    "archive_agent_request",
    "wait_for_finish_request",
    "agent.timeline.set_subscription.request",
    "agent_permission_response",
    "set_agent_mode_request",
    "set_agent_model_request",
    "set_agent_thinking_request",
    "update_agent_request",
    "clear_agent_attention",
    "workspace.clear_attention.request",
    "agent.rewind.request",
    "agent.clean_cut.request",
    "agent.cancel_auto_resume.request",
    "agent.provider_account.transfer.request",
    "list_commands_request",
    "agent.provider_subagents.list.request",
    "agent.provider_subagents.timeline.get.request",
    "set_agent_feature_request",
    "list_provider_models_request",
    "list_provider_modes_request",
    "list_provider_features_request",
    "list_available_providers_request",
    "get_providers_snapshot_request",
    "refresh_providers_snapshot_request",
    "provider_diagnostic_request",
    "diagnostics.request",
    "import_agent_request",
    "fetch_recent_provider_sessions_request",
    "refresh_agent_request",
    "agent.processes.list.request",
    "agent.processes.unload_idle.request",
    "agent.fork_context.request",
    "agent.side_chat.open.request",
    "agent.config.apply.request",
    "agent.detach.request",
    "agent.timeline.list_prompts.request",
    "agent.provider_definitions.list.request",
];

/// Cheap substring prefilter on the raw frame before [`claims`] parses it. A claimed type
/// whose payload carries no agent id (`workspace.clear_attention.request`,
/// `diagnostics.request`) must still pass, or it falls through to `unsupported`.
pub fn may_claim(raw: &str) -> bool {
    raw.contains("agent")
        || raw.contains("provider")
        || raw.contains("project.marketplace.")
        || CLAIMED.iter().any(|t| raw.contains(t))
}

pub fn claims(message: &Value) -> bool {
    message
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| {
            CLAIMED.contains(&t)
                || provider_rpc::claims(t)
                || account_mcp::claims(t)
                || marketplace::claims(t)
        })
}

/// A frame for every connection, filtered per connection by [`Conn::accepts`].
#[derive(Debug)]
pub struct Event {
    pub agent_id: String,
    pub kind: EventKind,
    /// Read it with [`Event::frames`].
    pub frame: String,
    /// The connection (`Conn::front`) that must not receive it: a rewind's initiator.
    pub exclude: Option<String>,
}

impl Event {
    /// The messages to send: one, or every row of a [`EventKind::ReplacementRows`].
    pub fn frames(&self) -> impl Iterator<Item = &str> {
        // Serialised JSON has no raw line breaks.
        self.frame.split('\n').filter(|frame| !frame.is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    /// `agent_update`: subscribed directories only.
    Update,
    /// `agent_stream`: every client, or the viewers with selective delivery.
    Stream,
    /// Clients viewing the agent: what a side chat does concerns no list.
    Viewers,
    /// Everyone (permission prompts and resolutions).
    All,
    /// `providers_snapshot_update`, in the variant for clients with or without
    /// `custom_mode_icons` and `compact_provider_snapshots`.
    Providers { custom_icons: bool, compact: bool },
    /// `agent.provider_subagents.update`: clients with the capability.
    Subagents,
    /// `agent.timeline.replacement` (`deliverTimelineReplacement`): capable
    /// clients viewing the agent, except the initiator.
    Replacement,
    /// The replaced timeline's rows as `agent_stream`, for clients without
    /// `timeline_replacement_invalidation` (COMPAT, until 2027-02-21). One event, a row per
    /// line: sent singly, a long timeline would push every connection off the feed.
    ReplacementRows,
}

/// Per-connection agent subscription state.
#[derive(Debug, Default)]
pub struct Conn {
    /// This connection's id on the session channel (`FRONT_CONN_HEADER`).
    pub front: String,
    pub subscribed: bool,
    pub selective: bool,
    /// `provider_subagents` client capability.
    pub provider_subagents: bool,
    /// `compact_provider_snapshots` client capability.
    pub compact_snapshots: bool,
    /// `custom_mode_icons` client capability.
    pub custom_mode_icons: bool,
    /// `timeline_replacement_invalidation` client capability.
    pub timeline_replacement: bool,
    pub viewed: HashSet<String>,
    /// Who the connection is, for the `sender` on its prompts.
    pub identity: sender::Identity,
    /// It may use terminals, so a `!cmd` prompt from it runs as a shell command.
    pub shell: bool,
}

impl Conn {
    pub fn accepts(&self, event: &Event) -> bool {
        match event.kind {
            EventKind::Update => self.subscribed,
            EventKind::Stream => !self.selective || self.viewed.contains(&event.agent_id),
            EventKind::Viewers => self.viewed.contains(&event.agent_id),
            EventKind::All => true,
            EventKind::Providers {
                custom_icons,
                compact,
            } => self.custom_mode_icons == custom_icons && self.compact_snapshots == compact,
            EventKind::Subagents => self.provider_subagents,
            EventKind::Replacement => {
                self.timeline_replacement
                    && self.viewed.contains(&event.agent_id)
                    && event.exclude.as_deref() != Some(self.front.as_str())
            }
            EventKind::ReplacementRows => {
                !self.timeline_replacement
                    && (!self.selective || self.viewed.contains(&event.agent_id))
            }
        }
    }
    /// From the client's `hello`: `selective_agent_timeline` in capabilities.
    pub fn observe_hello(&mut self, text: &str) {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let caps = value
            .get("capabilities")
            .or_else(|| value.pointer("/message/capabilities"));
        let on = |name: &str| {
            caps.and_then(|c| c.get(name))
                .is_some_and(|v| v.as_bool().unwrap_or(!v.is_null()))
        };
        self.selective = on("selective_agent_timeline");
        self.provider_subagents = on("provider_subagents");
        self.compact_snapshots = on("compact_provider_snapshots");
        self.custom_mode_icons = on("custom_mode_icons");
        self.timeline_replacement = on("timeline_replacement_invalidation");
        self.identity.observe_hello(&value);
    }
}

pub type ConnRef = Arc<Mutex<Conn>>;

/// How a claimed request is answered.
pub enum Dispatch {
    Now(Vec<Value>),
    Later(std::pin::Pin<Box<dyn std::future::Future<Output = Vec<Value>> + Send>>),
}

struct PendingPermission {
    request: Value,
    /// The turn waiting on the answer; None for a deferred prompt.
    reply: Option<oneshot::Sender<Value>>,
    /// A [`ProviderEvent::DeferredPermission`]: its follow-up and denial row.
    deferred: Option<(provider::FollowUp, Option<Value>)>,
}

/// How a steered prompt answers the turn's open permission prompts (Node's
/// `clearPendingPermissionsForSteer`).
pub(super) const STEER_DENIAL: &str =
    "The user answered with a message instead of approving. Their message follows.";

/// Shown when a message sent into a turn was stopped before the provider read it.
pub(super) const NOT_DELIVERED: &str =
    "Your last message was not delivered: the turn ended before it was read. Send it again if you still want it.";

struct Agent {
    /// The persisted record (`STORED_AGENT_SCHEMA` keys).
    record: Map<String, Value>,
    status: &'static str,
    active_turn: Option<(String, String)>,
    timeline: timeline::Timeline,
    permissions: Vec<PendingPermission>,
    cancel: Option<watch::Sender<bool>>,
    /// The current turn's cancel signal, made when the turn is admitted so an
    /// interrupt that lands before the provider starts is not lost.
    cancel_rx: Option<watch::Receiver<bool>>,
    queue: VecDeque<Queued>,
    /// Set while a clean cut is made.
    cutting: Option<auto_cut::Cutting>,
    /// How often it was stopped: a message on its way into the turn then must not run after.
    stops: u32,
    /// Full prompts of recent messages with attachments, by client message id, for matching
    /// a provider's echo to its row (`sender::reconcile_echo`).
    attached_prompts: VecDeque<(String, String)>,
    waiters: Vec<oneshot::Sender<()>>,
    /// Assistant text of the last finished turn (`wait_for_finish.lastMessage`).
    last_message: Option<String>,
    turn_text: String,
    /// The turn's latest unbroken run of assistant text, and whether it still goes on
    /// (`lastReplyPreview`).
    reply: (String, bool),
    /// Provider history loaded into the timeline (restored and resumed agents).
    hydrated: bool,
    /// A resume prompt queued for after a usage limit resets.
    auto_resume: Option<AutoResume>,
    resume_attempts: u32,
    /// `autoArchive`: archive after the first turn ends, with the worktree made
    /// for the agent (archived by Node, which owns workspaces).
    auto_archive: Option<Option<Value>>,
    /// While its session has not confirmed a new mode: the one it is known to run in, which is
    /// what clients see, and how many changes are open.
    unconfirmed_mode: Option<(Value, u32)>,
    /// The mode it was in when it last entered plan mode.
    mode_before_plan: Option<String>,
    /// The provider holds a session (process) for this agent ([`lifecycle`]).
    process_live: bool,
    /// What plugins added to the environment when that process started.
    plugin_env: Vec<(String, String)>,
    /// The provider holding that session, when configuration has replaced it since.
    held_provider: Option<Arc<dyn Provider>>,
    /// When the session went live, and when its last turn ended (unix ms).
    process_since_ms: Option<i64>,
    idle_since_ms: Option<i64>,
    /// What goes on after its turn ([`background`]).
    work: background::Work,
    /// `create_agent_request.env`, for every launch until the daemon stops. Not stored, as it
    /// may hold secrets.
    env: Vec<(String, String)>,
    native: Arc<native_archive::NativeArchive>,
    shell: shell_escape::Pending,
    /// [`Hub::setup_note`] of the live session; empty when no setup was running.
    setup_note: Option<String>,
    /// The main session's chat as text, for a side chat's first prompt when it is not a fork.
    side_context: Option<String>,
}

/// A prompt waiting for its turn.
/// Who undoes an import's new workspace if the import fails.
enum ImportOutcome {
    None,
    Native(crate::workspaces::create::ImportRollback),
    /// Node holds the workspace until told the outcome (op `import-done`).
    Node(String),
}

struct Queued {
    text: String,
    images: Vec<provider::ImageInput>,
    message_id: Option<String>,
    output_schema: Option<Value>,
}

struct AutoResume {
    resume_at: i64,
    resets_at: Option<i64>,
    detected_at: i64,
    timer: tokio::task::JoinHandle<()>,
}

/// `agentsPager`.
const AGENTS_PAGER: pager::Pager = pager::Pager {
    keys: &["status_priority", "created_at", "updated_at", "title"],
    default_sort: ("updated_at", false),
    label: "fetch_agents",
};

impl Agent {
    /// The agent's value for one of [`AGENTS_PAGER`]'s keys (`getSortValue`).
    fn sort_value(&self, key: &str) -> Value {
        let ms = |key: &str| {
            let at = self.str(key);
            json!(at.and_then(crate::workspaces::archive_bundle::parse_iso_ms))
        };
        match key {
            "status_priority" => {
                let reason = self.str("attentionReason");
                let status = self.last_status();
                // `getAgentStatusPriority`.
                json!(
                    if !self.permissions.is_empty() || reason == Some("permission") {
                        0
                    } else if status == "error" || reason == Some("error") {
                        1
                    } else if status == "running" {
                        2
                    } else if status == "initializing" {
                        3
                    } else {
                        4
                    }
                )
            }
            "created_at" => ms("createdAt"),
            "title" => json!(self.str("title").unwrap_or("").to_lowercase()),
            _ => ms("updatedAt"),
        }
    }

    fn str(&self, key: &str) -> Option<&str> {
        self.record.get(key).and_then(Value::as_str)
    }
    fn config_str(&self, key: &str) -> Option<&str> {
        self.record
            .get("config")
            .and_then(|c| c.get(key))
            .and_then(Value::as_str)
    }
}

/// Workspace and project records for placement.
struct Registry {
    projects: Vec<store::registry::ProjectRecord>,
    workspaces: Vec<store::registry::WorkspaceRecord>,
}

struct State {
    agents: BTreeMap<String, Agent>,
    sync_seq: u64,
    /// Provider-reported subagents (`ProviderSubagentStore`), by (parent, id).
    subagents: BTreeMap<(String, String), Subagent>,
}

struct Subagent {
    descriptor: Value,
    timeline: timeline::Timeline,
}

fn new_timeline() -> timeline::Timeline {
    timeline::Timeline {
        epoch: uuid::Uuid::new_v4().to_string(),
        rows: Vec::new(),
        next_seq: 1,
    }
}

/// An agent needing attention (`setAgentAttentionCallback`), for push and in-app notices.
#[derive(Debug, Clone)]
pub struct Attention {
    pub agent_id: String,
    pub provider: String,
    pub workspace_id: Option<String>,
    pub title: Option<String>,
    /// `finished`, `error` or `permission`.
    pub reason: &'static str,
    pub last_message: Option<String>,
    pub permission: Option<Value>,
    /// A delegated or internal agent: only its parent hears of it, not the user.
    pub quiet: bool,
}

/// The next attention event the user should hear of; None once the hub is gone.
pub async fn next_user_attention(rx: &mut broadcast::Receiver<Attention>) -> Option<Attention> {
    loop {
        match rx.recv().await {
            Ok(event) if event.quiet => {}
            Ok(event) => return Some(event),
            Err(broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!(dropped = n, "attention events lagged");
            }
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}

/// The provider registry, rebuilt by [`Hub::sync_providers`] when config.json changes it.
struct Providers {
    by_id: HashMap<String, Arc<dyn Provider>>,
    /// The configured providers (`agents.providers` applied).
    specs: Vec<provider::ProviderSpec>,
    /// Those no configuration changes: the mock, and the ones tests add.
    fixed: Vec<Arc<dyn Provider>>,
}

impl Providers {
    /// The registry for `specs`; a provider whose spec did not change stays the same one.
    fn rebuilt(&self, specs: Vec<provider::ProviderSpec>) -> Self {
        let (kept, new): (Vec<_>, Vec<_>) =
            specs.iter().cloned().partition(|s| self.specs.contains(s));
        let mut by_id: HashMap<_, _> = kept
            .into_iter()
            .filter_map(|s| Some((s.id.clone(), self.by_id.get(&s.id)?.clone())))
            .collect();
        let built = providers::build(&new).into_iter();
        for provider in built.chain(self.fixed.iter().cloned()) {
            by_id.insert(provider.id().to_string(), provider);
        }
        Self {
            by_id,
            specs,
            fixed: self.fixed.clone(),
        }
    }
}

/// Events a connection may fall behind by before it is closed to refetch.
const EVENT_BACKLOG: usize = 4096;

pub struct Hub {
    me: std::sync::Weak<Hub>,
    state: Mutex<State>,
    events: broadcast::Sender<Arc<Event>>,
    attention: broadcast::Sender<Attention>,
    home: PathBuf,
    agents_dir: PathBuf,
    /// The files that hold each agent's record; the one it was last read from or written to
    /// is last. Homes from before the per-project folders have records elsewhere.
    record_files: Mutex<HashMap<String, Vec<PathBuf>>>,
    providers: std::sync::RwLock<Providers>,
    /// Those active plugins registered, by provider id.
    plugin_providers: std::sync::RwLock<BTreeMap<String, providers::PluginProvider>>,
    /// What plugins add to every agent's environment, by registration token.
    plugin_env: std::sync::RwLock<BTreeMap<String, providers::PluginEnv>>,
    /// Where providers report turns their sessions start by themselves.
    background: mpsc::UnboundedSender<provider::Background>,
    generation: String,
    /// The worker's session channel, for what Node still owns (workspaces, MCP config).
    node: std::sync::OnceLock<Arc<crate::live::LiveCtx>>,
    /// The daemon MCP server to inject into agents: its URL and the run secret
    /// agents' bearers derive from, as Node last reported them. None when off.
    mcp: Mutex<Option<(String, String)>>,
    /// The same from this daemon, when no worker runs; replaces `mcp`.
    local_mcp: std::sync::OnceLock<Arc<crate::mcp::LocalMcp>>,
    lifecycle: Mutex<lifecycle::LifecycleState>,
    /// What was said in each session, for search.
    text: Arc<text_index::TextIndex>,
    /// Who sent each prompt, for a timeline read back from provider history.
    sent: sent_log::SentLog,
    snapshots: snapshots::Snapshots,
    /// Guest mode: what may run here (`guest_daemon/`).
    guest: Option<Arc<crate::guest_daemon::Grants>>,
}

fn now() -> String {
    crate::now_iso8601()
}

/// `LEGACY_MODE_ICONS`: the mode icons every client can draw.
const LEGACY_MODE_ICONS: &[&str] = &[
    "ShieldCheck",
    "ShieldAlert",
    "ShieldOff",
    "ShieldQuestionMark",
];

/// The folder a snapshot request is about; none means the host as a whole.
fn snapshot_cwd(message: &Value) -> Option<String> {
    let cwd = message.get("cwd").and_then(Value::as_str)?.trim();
    (!cwd.is_empty()).then(|| expand_home(cwd).to_string_lossy().into_owned())
}

/// `encodeProviderSnapshot` (`compactProviderSnapshot` + sha256 base64url of it):
/// models lose `provider`, and their thinking options move into shared sets.
fn encode_snapshot(entries: &[Value]) -> (Value, String) {
    use base64::Engine;
    use sha2::Digest;
    let mut sets: Vec<Value> = Vec::new();
    let compact: Vec<Value> = entries
        .iter()
        .map(|entry| {
            let Some(models) = entry.get("models").and_then(Value::as_array) else {
                return entry.clone();
            };
            let models: Vec<Value> = models
                .iter()
                .map(|model| {
                    let mut m = model.as_object().cloned().unwrap_or_default();
                    m.remove("provider");
                    let options = m.remove("thinkingOptions");
                    let default = m.remove("defaultThinkingOptionId");
                    match options {
                        None => {
                            if let Some(d) = default {
                                m.insert("defaultThinkingOptionId".into(), d);
                            }
                        }
                        Some(options) => {
                            let mut set = json!({ "options": options });
                            if let Some(d) = default {
                                set["defaultOptionId"] = d;
                            }
                            let index = sets.iter().position(|s| *s == set).unwrap_or_else(|| {
                                sets.push(set);
                                sets.len() - 1
                            });
                            m.insert("thinkingSet".into(), json!(index));
                        }
                    }
                    Value::Object(m)
                })
                .collect();
            let mut e = entry.clone();
            e["models"] = json!(models);
            e
        })
        .collect();
    let snapshot = json!({ "entries": compact, "thinkingSets": sets });
    // `snapshotHashInput`: an entry's `fetchedAt` is this daemon's, not the catalog's.
    let mut input = snapshot.clone();
    for entry in input["entries"].as_array_mut().into_iter().flatten() {
        if let Some(o) = entry.as_object_mut() {
            o.remove("fetchedAt");
        }
    }
    let hash = sha2::Sha256::digest(canonical_json(&input).as_bytes());
    let hash = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash);
    (snapshot, hash)
}

/// `canonicalSnapshotJson`: keys sorted by UTF-16 code units at every depth,
/// numbers as JavaScript prints them, otherwise `JSON.stringify`.
fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            let members: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical_json(&map[k])))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", items.join(","))
        }
        Value::Number(n) => match n.as_f64() {
            Some(f) if !n.is_i64() && !n.is_u64() && f.fract() == 0.0 && f.abs() < 1e21 => {
                format!("{}", f as i64)
            }
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

fn session_frame(message: Value) -> Value {
    json!({ "type": "session", "message": message })
}

fn err_text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Hub {
    /// Loads every stored agent as closed, the way Node lists agents it has not resumed.
    pub fn load(home: &std::path::Path) -> Arc<Self> {
        Self::load_with(home, Vec::new())
    }

    /// [`Self::load`] for a guest daemon: only what `grants` allows is offered and run.
    pub fn load_for_guest(
        home: &std::path::Path,
        grants: Arc<crate::guest_daemon::Grants>,
    ) -> Arc<Self> {
        Self::load_granted(home, Vec::new(), Some(grants))
    }

    /// [`Self::load`] with extra providers (tests).
    pub(crate) fn load_with(home: &std::path::Path, extra: Vec<Arc<dyn Provider>>) -> Arc<Self> {
        Self::load_granted(home, extra, None)
    }

    pub(crate) fn load_granted(
        home: &std::path::Path,
        extra: Vec<Arc<dyn Provider>>,
        guest: Option<Arc<crate::guest_daemon::Grants>>,
    ) -> Arc<Self> {
        let layout = store::Layout::new(home);
        let index = store::agents::AgentIndex::scan(&layout.agents_dir());
        let mut agents = BTreeMap::new();
        let mut record_files = HashMap::new();
        for (id, mut files) in index.copies {
            if let Some(current) = index.paths.get(&id) {
                files.retain(|f| f != current);
                files.push(current.clone());
            }
            record_files.insert(id, files);
        }
        for (id, record) in index.records {
            let archived = record.archived_at().is_some();
            agents.insert(id, Agent::restored(record.fields, archived));
        }
        let fakes = flag("FROGG_RS_FAKE_PROVIDERS");
        let dev =
            crate::daemon_config_store::brand_env("NODE_ENV").as_deref() == Some("development");
        let mut fixed: Vec<Arc<dyn Provider>> = Vec::new();
        for id in mock_ids(cfg!(test) || dev, fakes) {
            fixed.push(Arc::new(mock::MockProvider::new(id)));
        }
        fixed.extend(extra);
        let none = Providers {
            by_id: HashMap::new(),
            specs: Vec::new(),
            fixed,
        };
        let own = guest.as_ref().map(|g| g.specs().to_vec());
        let providers = none.rebuilt(own.unwrap_or_else(|| providers::specs(home)));
        tracing::info!(agents = agents.len(), "native agent manager loaded");
        let (events, _) = broadcast::channel(EVENT_BACKLOG);
        let (background, background_rx) = mpsc::unbounded_channel();
        for provider in providers.by_id.values() {
            provider.watch_background(background.clone());
        }
        let hub = Arc::new_cyclic(|me| Self {
            me: me.clone(),
            state: Mutex::new(State {
                agents,
                sync_seq: 0,
                subagents: BTreeMap::new(),
            }),
            events,
            attention: broadcast::channel(256).0,
            home: home.to_path_buf(),
            agents_dir: layout.agents_dir(),
            record_files: Mutex::new(record_files),
            providers: std::sync::RwLock::new(providers),
            plugin_providers: Default::default(),
            plugin_env: Default::default(),
            background,
            generation: uuid::Uuid::new_v4().to_string(),
            node: std::sync::OnceLock::new(),
            mcp: Mutex::new(None),
            local_mcp: std::sync::OnceLock::new(),
            lifecycle: Mutex::default(),
            text: Arc::new(text_index::TextIndex::new(home)),
            sent: sent_log::SentLog::new(home),
            snapshots: Default::default(),
            guest,
        });
        // Synchronous tests load a hub without a runtime; they run no turns.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(Self::watch_background(Arc::downgrade(&hub), background_rx));
        }
        hub
    }

    /// Runs the turns sessions start by themselves (background sub-agents reporting back).
    async fn watch_background(
        hub: std::sync::Weak<Self>,
        mut background: mpsc::UnboundedReceiver<provider::Background>,
    ) {
        while let Some(event) = background.recv().await {
            let Some(hub) = hub.upgrade() else { return };
            match event {
                provider::Background::Event { agent_id, event } => {
                    hub.apply_stream(&agent_id, "", event);
                }
                provider::Background::Turn {
                    agent_id,
                    events,
                    cancel,
                } => {
                    tokio::spawn(hub.background_turn(agent_id, events, cancel));
                }
            }
        }
    }

    async fn background_turn(
        self: Arc<Self>,
        id: String,
        mut events: mpsc::Receiver<ProviderEvent>,
        cancel: watch::Sender<bool>,
    ) {
        let (turn_id, own) = loop {
            {
                let mut state = self.state.lock().unwrap();
                let Some(agent) = state.agents.get_mut(&id) else {
                    return;
                };
                if agent.record.get("archivedAt").is_some_and(|v| !v.is_null()) {
                    return;
                }
                if agent.status != "running" {
                    Self::begin_turn(agent);
                    agent.cancel = Some(cancel);
                    agent.cancel_rx = None;
                    self.note_process_live(agent);
                    let turn = agent.active_turn.clone().map(|t| t.0).unwrap_or_default();
                    self.persist(agent);
                    self.publish(&mut state, &id);
                    break (turn, true);
                }
                // Over before the manager's own turn was: its output joins that turn.
                if events.is_closed() {
                    let turn = agent.active_turn.clone().map(|t| t.0).unwrap_or_default();
                    break (turn, false);
                }
            }
            // The previous turn is still settling.
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        if !own {
            while let Some(event) = events.recv().await {
                if let ProviderEvent::Stream(event) = event {
                    let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
                    if matches!(kind, "timeline" | "provider_subagent" | "background_tasks") {
                        self.apply_stream(&id, &turn_id, event);
                    }
                }
            }
            return;
        }
        // No terminal event: the session closed, or a prompt took over.
        let terminal = self
            .relay_turn(&id, &turn_id, &mut events)
            .await
            .unwrap_or_else(|| json!({ "type": "turn_canceled", "reason": "closed" }));
        if self.finish(&id, &turn_id, Some(terminal)) {
            self.response_loop(id).await;
        }
    }

    /// Connects the hub to the worker's session channel and keeps the MCP
    /// injection settings current (`/internal/front/mcp`).
    pub fn set_node(self: &Arc<Self>, node: Arc<crate::live::LiveCtx>) {
        if self.node.set(node.clone()).is_err() {
            return;
        }
        let hub = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(hub) = hub.upgrade() else { return };
                let url = node.upstream.borrow().clone();
                if let Some(url) = url {
                    let header = (crate::http_proxy::FRONT_SECRET_HEADER, node.secret.as_str());
                    if let Some(info) = node
                        .proxy
                        .get_json(&url, "/internal/front/mcp", header)
                        .await
                    {
                        *hub.mcp.lock().unwrap() = mcp_injection(&info);
                    }
                }
                drop(hub);
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        });
    }

    /// The MCP endpoint, when the front owns it (no worker: `mcp/local.rs`).
    pub fn set_local_mcp(&self, local: Arc<crate::mcp::LocalMcp>) {
        let _ = self.local_mcp.set(local);
    }

    #[cfg(test)]
    fn set_mcp(&self, url: &str, token: &str) {
        *self.mcp.lock().unwrap() = Some((url.into(), token.into()));
    }

    /// What to inject into an agent that starts now: the MCP server's URL and run secret.
    fn mcp_injected(&self) -> Option<(String, String)> {
        match self.local_mcp.get() {
            Some(local) => local.injection(),
            None => self.mcp.lock().unwrap().clone(),
        }
    }

    /// `withRuntimeFroggMcpServer`: the agent's stored MCP servers without any
    /// stale internal `frogg` entry, plus the daemon's own with this agent's bearer.
    fn mcp_servers(&self, agent_id: &str, config: Option<&Value>) -> Option<Value> {
        let mut servers = config
            .and_then(|c| c.get("mcpServers"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if servers
            .get(FROGG_MCP_SERVER)
            .is_some_and(is_internal_frogg_mcp)
        {
            servers.remove(FROGG_MCP_SERVER);
        }
        if let Some((url, token)) = self.mcp_injected() {
            if !servers.contains_key(FROGG_MCP_SERVER) {
                let bearer = crate::mcp::derive_agent_token(&token, agent_id);
                servers.insert(
                    FROGG_MCP_SERVER.into(),
                    json!({ "type": "http", "url": url,
                            "headers": { "Authorization": format!("Bearer {bearer}") } }),
                );
            }
        }
        (!servers.is_empty()).then_some(Value::Object(servers))
    }

    /// What an agent is told about a worktree setup that runs when its session starts. A live
    /// session keeps what it was told: providers reopen a session whose system prompt changed,
    /// which stops its background work.
    fn setup_note(&self, input: &TurnInput) -> String {
        let told = |state: &State| state.agents.get(&input.agent_id)?.setup_note.clone();
        if let Some(note) = told(&self.state.lock().unwrap()) {
            return note;
        }
        let note = crate::workspaces::setup_status::prompt_for(&input.cwd).unwrap_or_default();
        let mut state = self.state.lock().unwrap();
        let agent = state.agents.get_mut(&input.agent_id);
        if let Some(agent) = agent.filter(|a| a.process_live) {
            agent.setup_note = Some(note.clone());
        }
        note
    }

    /// `applyDaemonAppendSystemPrompt`: a worktree setup that was running at launch, the
    /// daemon's `appendSystemPrompt` setting, the agent's provider-account system prompt and
    /// (when the agent gets the Frogg tools) the running connectors, joined into
    /// `config.daemonAppendSystemPrompt`. Any stored value is dropped.
    async fn apply_daemon_append_system_prompt(
        &self,
        provider: &str,
        input: &mut TurnInput,
        connectors: bool,
    ) {
        let account_id = input.provider_account_id.clone();
        let setup = self.setup_note(input);
        let Some(obj) = input.config.as_object_mut() else {
            return;
        };
        let daemon = crate::daemon_config_store::get(&self.home);
        let account = {
            let user_home = PathBuf::from(user_home());
            provider_rpc::account_system_prompt(&self.home, &user_home, provider, account_id)
                .unwrap_or_default()
        };
        let summary = match (connectors, crate::plugins::service::PluginService::global()) {
            (true, Some(plugins)) => crate::plugins::service::agent_connector_summary(
                &plugins.list_agent_connectors().await,
            ),
            _ => String::new(),
        };
        let joined = join_system_prompt_parts(&[
            &setup,
            daemon["appendSystemPrompt"].as_str().unwrap_or(""),
            &account,
            &summary,
        ]);
        obj.remove("daemonAppendSystemPrompt");
        if !joined.is_empty() {
            obj.insert("daemonAppendSystemPrompt".into(), json!(joined));
        }
    }

    /// What the agent's stored record gives a launch; the prompt fields are empty.
    fn launch_input(&self, agent: &Agent, id: &str) -> TurnInput {
        let assigns = self
            .provider(agent.str("provider").unwrap_or(""))
            .is_some_and(|p| p.assigns_session_id());
        let config = agent.record.get("config");
        let persistence = agent.record.get("persistence").filter(|p| p.is_object());
        TurnInput {
            agent_id: id.to_string(),
            cwd: agent.str("cwd").unwrap_or("").into(),
            session_id: persistence
                .and_then(|p| p.get("sessionId"))
                .and_then(Value::as_str)
                .unwrap_or(if assigns { "" } else { id })
                .into(),
            model: agent.config_str("model").map(str::to_owned),
            mode_id: agent.config_str("modeId").map(str::to_owned),
            mode_before_plan: agent.mode_before_plan.clone(),
            thinking_option_id: agent.config_str("thinkingOptionId").map(str::to_owned),
            provider_options: config.and_then(|c| c.get("providerOptions")).cloned(),
            provider_account_id: config
                .and_then(|c| c.get("providerAccountId"))
                .map(|v| v.as_str().map(str::to_owned)),
            persistence: persistence.cloned(),
            config: config.cloned().unwrap_or(json!({})),
            mcp_servers: self.mcp_servers(id, config),
            auto_compact_window: auto_cut::claude_window(
                agent.str("provider").unwrap_or(""),
                &crate::daemon_config_store::get(&self.home)["cleanCut"],
            ),
            env: providers::with_plugin_env(&agent.env, &agent.plugin_env),
            ..TurnInput::default()
        }
    }

    /// `pinProviderAccount`: a session without an account keeps the one it resolves to now, or
    /// null for the provider's own folder, so switching the active account later does not move
    /// it. True when `config` changed.
    fn pin_account(&self, provider: &str, config: &mut Map<String, Value>) -> bool {
        if config.contains_key("providerAccountId") {
            return false;
        }
        let user_home = PathBuf::from(user_home());
        let Some(account) = provider_rpc::active_account(&self.home, &user_home, provider) else {
            return false;
        };
        config.insert("providerAccountId".into(), json!(account));
        true
    }

    /// `assertModelAllowedForProviderAccount`: refuses a config whose model its account may not
    /// run. Returns the account's list when the config names no model and one still has to be
    /// checked.
    fn check_account_model(
        &self,
        provider: &str,
        account: Option<Option<String>>,
        model: Option<&str>,
    ) -> Result<Option<Vec<String>>, String> {
        if let Some(guest) = &self.guest {
            return guest.check_model(provider, model).map(|_| None);
        }
        let user_home = PathBuf::from(user_home());
        let Some(allowed) =
            provider_rpc::account_allowed_models(&self.home, &user_home, provider, account)
        else {
            return Ok(None);
        };
        if allowed.is_empty() {
            return Err(format!(
                "The provider account selected for '{provider}' permits no models"
            ));
        }
        match model {
            Some(model) if !allowed.iter().any(|a| a == model) => {
                Err(model_not_permitted(model, provider))
            }
            Some(_) => Ok(None),
            None => Ok(Some(allowed)),
        }
    }

    /// [`Self::check_account_model`] for a stored `config`.
    fn check_config_model(&self, provider: &str, config: &Value) -> Result<(), String> {
        if let Some(guest) = &self.guest {
            return guest.check_config(provider, config);
        }
        let account = config
            .get("providerAccountId")
            .map(|v| v.as_str().map(str::to_owned));
        let model = config.get("model").and_then(Value::as_str);
        self.check_account_model(provider, account, model)
            .map(|_| ())
    }

    /// The same for a model someone picks for an existing agent; null goes back to the default.
    fn check_new_model(&self, agent: &Agent, model: &Value) -> Result<(), String> {
        if !model.is_string() {
            return Ok(());
        }
        let config = agent.record.get("config");
        let mut config = config.cloned().unwrap_or_else(|| json!({}));
        config["model"] = model.clone();
        self.check_config_model(agent.str("provider").unwrap_or(""), &config)
    }

    /// The same for a turn about to start, also for the model the provider picks when the chat
    /// names none.
    async fn check_launch_model(&self, provider: &str, input: &TurnInput) -> Result<(), String> {
        if let Some(guest) = &self.guest {
            return guest::check_launch(guest, provider, input);
        }
        let account = input.provider_account_id.clone();
        let model = input.model.as_deref();
        let Some(allowed) = self.check_account_model(provider, account, model)? else {
            return Ok(());
        };
        let models = self
            .catalog(&mut HashMap::new(), &input.cwd, provider)
            .await;
        let default = models.iter().find(|m| m["isDefault"] == true);
        let Some(default) = default.or(models.first()) else {
            return Ok(());
        };
        let id = default["id"].as_str().unwrap_or("");
        let aliases = default["aliases"].as_array().into_iter().flatten();
        let mut names = aliases.filter_map(Value::as_str).chain([id]);
        if names.any(|name| allowed.iter().any(|a| a == name)) {
            Ok(())
        } else {
            Err(model_not_permitted(id, provider))
        }
    }

    /// Gives a config without a permission mode the one its provider starts in.
    fn default_mode(&self, provider: &str, config: &mut Map<String, Value>) {
        if config.get("modeId").is_some_and(Value::is_string) {
            return;
        }
        let listed = self
            .provider_listing()
            .into_iter()
            .find(|l| l.id == provider);
        if let Some(mode) = listed.and_then(|l| l.default_mode) {
            config.insert("modeId".into(), json!(mode));
        }
    }

    fn pin_agent_account(&self, agent: &mut Agent) -> bool {
        let provider = agent.str("provider").unwrap_or("").to_string();
        let config = agent.record.entry("config").or_insert_with(|| json!({}));
        config
            .as_object_mut()
            .is_some_and(|config| self.pin_account(&provider, config))
    }

    /// What an agent's session is started with: the MCP servers and hidden system context, or
    /// the chat profile when it runs in a chat's folder (`prepareSessionConfig`).
    async fn prepare_launch(
        &self,
        provider: &dyn Provider,
        input: &mut TurnInput,
    ) -> Result<(), String> {
        let is_chat = chat::is_chat(&self.home, &input.cwd);
        // `connectorContext`: the running connectors go in the hidden system context
        // whenever agents get the Frogg tools.
        let connectors = !is_chat && self.mcp_injected().is_some();
        self.apply_daemon_append_system_prompt(provider.id(), input, connectors)
            .await;
        if is_chat {
            if !chat::supported(provider) {
                return Err(chat::unsupported(provider.id()));
            }
            chat::apply(input);
        }
        Ok(())
    }

    /// `savePromptImages`: writes a prompt's images under
    /// `$FROGG_HOME/prompt-images`, content-addressed, so the timeline can show them.
    fn save_images(&self, images: Option<&Value>) -> Vec<ImageInput> {
        use base64::Engine;
        use sha2::Digest;
        let root = self.home.join("prompt-images");
        let mut out = Vec::new();
        for image in images.and_then(Value::as_array).into_iter().flatten() {
            let (Some(data), Some(mime)) = (
                image.get("data").and_then(Value::as_str),
                image.get("mimeType").and_then(Value::as_str),
            ) else {
                continue;
            };
            let ext = match mime {
                "image/png" => Some("png"),
                "image/jpeg" => Some("jpg"),
                "image/gif" => Some("gif"),
                "image/webp" => Some("webp"),
                _ => None,
            };
            let path = ext.and_then(|ext| {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .ok()?;
                let hash = sha2::Sha256::digest(&bytes);
                let hex: String = hash.iter().take(16).map(|b| format!("{b:02x}")).collect();
                let path = root.join(format!("{hex}.{ext}"));
                std::fs::create_dir_all(&root).ok()?;
                std::fs::write(&path, bytes).ok()?;
                Some(path.to_string_lossy().into_owned())
            });
            out.push(ImageInput {
                data: data.to_string(),
                mime_type: mime.to_string(),
                path,
            });
        }
        out
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Event>> {
        self.events.subscribe()
    }

    /// Agents that came to need attention (turn finished or failed, permission asked), `quiet`
    /// ones included. To tell the user, read it with [`next_user_attention`].
    pub fn attention(&self) -> broadcast::Receiver<Attention> {
        self.attention.subscribe()
    }

    fn raise_attention(&self, agent: &Agent, reason: &'static str, permission: Option<Value>) {
        // `isDelegatedAgent`.
        let delegated = agent
            .record
            .get("labels")
            .and_then(|l| l.get(PARENT_AGENT_ID_LABEL))
            .and_then(Value::as_str)
            .is_some_and(|parent| !parent.trim().is_empty());
        let _ = self.attention.send(Attention {
            quiet: delegated || agent.record.get("internal") == Some(&json!(true)),
            agent_id: agent.str("id").unwrap_or("").to_string(),
            provider: agent.str("provider").unwrap_or("").to_string(),
            workspace_id: agent.str("workspaceId").map(str::to_owned),
            title: agent.str("title").map(str::to_owned),
            reason,
            last_message: agent.last_message.clone(),
            permission,
        });
    }

    /// A message every connection receives.
    #[cfg(test)]
    pub fn broadcast(&self, message: Value) {
        self.emit("", EventKind::All, message);
    }

    fn emit(&self, agent_id: &str, kind: EventKind, message: Value) {
        let _ = self.events.send(Arc::new(Event {
            agent_id: agent_id.to_string(),
            kind,
            frame: session_frame(message).to_string(),
            exclude: None,
        }));
    }

    /// `deliverTimelineReplacement`: invalidate capable viewers (not `initiator`)
    /// and replay the rebuilt rows to legacy clients.
    fn emit_replacement(&self, agent: &Agent, id: &str, initiator: Option<String>) {
        let epoch = &agent.timeline.epoch;
        let replacement = json!({ "type": "agent.timeline.replacement",
                                  "payload": { "agentId": id, "epoch": epoch }});
        let _ = self.events.send(Arc::new(Event {
            agent_id: id.to_string(),
            kind: EventKind::Replacement,
            frame: session_frame(replacement).to_string(),
            exclude: initiator,
        }));
        let mut rows = String::new();
        for row in &agent.timeline.rows {
            let mut event =
                json!({ "type": "timeline", "provider": agent.str("provider"), "item": row.item });
            if let Some(t) = &row.turn_id {
                event["turnId"] = json!(t);
            }
            let message = json!({ "type": "agent_stream", "payload": {
                "agentId": id, "event": event, "timestamp": row.timestamp,
                "seq": row.seq, "epoch": epoch,
            }});
            rows.push_str(&session_frame(message).to_string());
            rows.push('\n');
        }
        if !rows.is_empty() {
            let _ = self.events.send(Arc::new(Event {
                agent_id: id.to_string(),
                kind: EventKind::ReplacementRows,
                frame: rows,
                exclude: None,
            }));
        }
    }

    fn provider(&self, id: &str) -> Option<Arc<dyn Provider>> {
        self.providers.read().unwrap().by_id.get(id).cloned()
    }

    /// The provider that serves `agent`: the one holding its live session, else the
    /// configured one.
    fn provider_of(&self, agent: &Agent) -> Option<Arc<dyn Provider>> {
        let held = agent.held_provider.as_ref().filter(|_| agent.process_live);
        held.cloned()
            .or_else(|| self.provider(agent.str("provider").unwrap_or("")))
    }

    fn effective_models(&self, provider: &str, discovered: Value) -> Vec<Value> {
        let registry = self.providers.read().unwrap();
        let spec = registry.specs.iter().find(|s| s.id == provider);
        let models = providers::effective_models(spec, discovered);
        match &self.guest {
            Some(guest) => guest.offered(provider, models),
            None => models,
        }
    }

    /// Brings the providers in line with config.json (`stageMutableProviderConfig`). An agent
    /// with a live session keeps the provider that holds it until the session closes; true
    /// when anything changed.
    pub fn sync_providers(&self) -> bool {
        let mut specs = match &self.guest {
            Some(guest) => guest.specs().to_vec(),
            None => providers::specs(&self.home),
        };
        if self.guest.is_none() {
            let plugins = self.plugin_providers.read().unwrap();
            specs.retain(|s| !plugins.contains_key(&s.id));
            specs.extend(plugins.values().map(|p| p.spec.clone()));
        }
        if self.providers.read().unwrap().specs == specs {
            return false;
        }
        // Agents before the registry, the order of every other caller holding both.
        let mut state = self.state.lock().unwrap();
        let mut registry = self.providers.write().unwrap();
        let next = registry.rebuilt(specs);
        let stays = |id: &str, provider: &Arc<dyn Provider>| {
            next.by_id.get(id).is_some_and(|p| Arc::ptr_eq(p, provider))
        };
        for agent in state.agents.values_mut() {
            let id = agent.str("provider").unwrap_or("").to_string();
            if !agent.process_live || agent.held_provider.is_some() {
                continue;
            }
            agent.held_provider = registry.by_id.get(&id).filter(|p| !stays(&id, p)).cloned();
        }
        for (id, provider) in &next.by_id {
            if !registry
                .by_id
                .get(id)
                .is_some_and(|p| Arc::ptr_eq(p, provider))
            {
                provider.watch_background(self.background.clone());
            }
        }
        *registry = next;
        tracing::info!("providers rebuilt");
        true
    }

    /// [`Self::sync_providers`] after a config change, telling every client what is offered
    /// now (`providers_snapshot_update`).
    pub fn apply_provider_config(self: &Arc<Self>) {
        if !self.sync_providers() {
            return;
        }
        self.republish_snapshots();
    }

    /// Every provider this host lists: the configured ones, then those plugins registered.
    fn provider_listing(&self) -> Vec<providers::Listed> {
        if let Some(guest) = &self.guest {
            return guest
                .specs()
                .iter()
                .map(providers::granted_listing)
                .collect();
        }
        let plugins = self.plugin_providers.read().unwrap();
        let mut out = providers::listing(&self.home);
        out.retain(|l| !plugins.contains_key(&l.id));
        out.extend(plugins.values().map(providers::PluginProvider::listed));
        out
    }

    /// `providers.register` from a plugin, which may replace its own earlier registration.
    pub fn register_plugin_provider(self: &Arc<Self>, params: &Value) -> Result<(), String> {
        let new = providers::from_plugin(&self.home, params)?;
        {
            let mut plugins = self.plugin_providers.write().unwrap();
            let old = plugins.get(&new.spec.id);
            if let Some(old) = old.filter(|o| o.plugin_id != new.plugin_id) {
                return Err(format!(
                    "{} already provides {}",
                    old.plugin_name, new.spec.id
                ));
            }
            plugins.insert(new.spec.id.clone(), new);
        }
        self.apply_provider_config();
        Ok(())
    }

    /// `environment.register` from a plugin: variables for agents whose process starts later.
    pub fn register_plugin_env(&self, params: &Value) -> Result<(), String> {
        let (token, new) = providers::env_from_plugin(params)?;
        self.plugin_env.write().unwrap().insert(token, new);
        Ok(())
    }

    /// Drops the environments whose token or plugin `gone` picks.
    pub fn unregister_plugin_env(&self, gone: impl Fn(&str, &str) -> bool) {
        self.plugin_env
            .write()
            .unwrap()
            .retain(|token, e| !gone(token, &e.plugin_id));
    }

    /// None for an agent some plugin made: that plugin set it up, perhaps with guards of its own
    /// that these variables could break.
    fn plugin_env_for(&self, record: &Map<String, Value>) -> Vec<(String, String)> {
        let labels = record.get("labels");
        let by = labels.and_then(|l| l["frogg.createdBy"].as_str());
        if by.is_some_and(|by| by.starts_with("plugin:")) {
            return Vec::new();
        }
        let all = self.plugin_env.read().unwrap();
        all.values().fold(Vec::new(), |env, e| {
            providers::with_plugin_env(&env, &e.vars)
        })
    }

    /// Drops the registrations `gone` picks.
    pub fn unregister_plugin_providers(
        self: &Arc<Self>,
        gone: impl Fn(&providers::PluginProvider) -> bool,
    ) {
        self.plugin_providers
            .write()
            .unwrap()
            .retain(|_, p| !gone(p));
        self.apply_provider_config();
    }

    // ---- snapshots ----------------------------------------------------------

    fn snapshot(&self, agent: &Agent) -> Value {
        let provider_id = agent.str("provider").unwrap_or("");
        let provider = self.provider_of(agent);
        let config = agent.record.get("config").cloned().unwrap_or(json!({}));
        let mut s = Map::new();
        let get = |k: &str| agent.record.get(k).cloned();
        s.insert("id".into(), json!(agent.str("id")));
        s.insert("provider".into(), json!(provider_id));
        s.insert("cwd".into(), json!(agent.str("cwd")));
        if let Some(ws) = agent.str("workspaceId") {
            s.insert("workspaceId".into(), json!(ws));
        }
        s.insert(
            "model".into(),
            config.get("model").cloned().unwrap_or(Value::Null),
        );
        s.insert(
            "thinkingOptionId".into(),
            config
                .get("thinkingOptionId")
                .cloned()
                .unwrap_or(Value::Null),
        );
        s.insert("createdAt".into(), get("createdAt").unwrap_or(json!(now())));
        s.insert("updatedAt".into(), get("updatedAt").unwrap_or(json!(now())));
        s.insert(
            "lastUserMessageAt".into(),
            get("lastUserMessageAt").unwrap_or(Value::Null),
        );
        s.insert("status".into(), json!(agent.status));
        s.insert(
            "processState".into(),
            json!(if agent.process_live {
                "live"
            } else {
                "unloaded"
            }),
        );
        s.insert("backgroundWork".into(), agent.background_work());
        if let Some(cutting) = &agent.cutting {
            s.insert("cleanCutRunning".into(), cutting.snapshot());
        }
        s.insert(
            "activeTurn".into(),
            match &agent.active_turn {
                Some((id, at)) => json!({ "turnId": id, "startedAt": at }),
                None => Value::Null,
            },
        );
        s.insert(
            "capabilities".into(),
            provider
                .as_ref()
                .map(|p| p.capabilities())
                .unwrap_or_else(|| mock::MockProvider::new("").capabilities()),
        );
        // Chats have no permission modes to switch between.
        let is_chat = chat::is_chat(&self.home, agent.str("cwd").unwrap_or(""));
        let mode = if is_chat {
            json!("default")
        } else if let Some((mode, _)) = &agent.unconfirmed_mode {
            mode.clone()
        } else {
            config.get("modeId").cloned().unwrap_or(Value::Null)
        };
        s.insert("currentModeId".into(), mode.clone());
        s.insert(
            "availableModes".into(),
            provider
                .as_ref()
                .filter(|_| !is_chat)
                .map(|p| {
                    let live = agent.str("id").and_then(|id| p.session_modes(id));
                    live.unwrap_or_else(|| p.modes())
                })
                .unwrap_or(json!([])),
        );
        let mut features = provider
            .as_ref()
            .and_then(|p| p.features(agent.str("id").unwrap_or(""), &config));
        if is_chat {
            features = Some(chat::features(&config, features));
        }
        if let Some(features) = features {
            s.insert("features".into(), features);
        }
        s.insert(
            "pendingPermissions".into(),
            Value::Array(
                agent
                    .permissions
                    .iter()
                    .map(|p| p.request.clone())
                    .collect(),
            ),
        );
        s.insert(
            "persistence".into(),
            get("persistence").unwrap_or(Value::Null),
        );
        for key in ["runtimeInfo", "lastUsage", "lastReplyPreview"] {
            if let Some(v) = get(key).filter(|v| !v.is_null()) {
                s.insert(key.into(), v);
            }
        }
        if let Some(v) = get("sessionUsage").and_then(|v| session_usage::wire(&v)) {
            s.insert("sessionUsage".into(), v);
        }
        // `getRuntimeInfo` of a live session: what it runs with now.
        if !s.contains_key("runtimeInfo") && agent.status != "closed" {
            s.insert(
                "runtimeInfo".into(),
                json!({
                    "provider": agent.str("provider"),
                    "sessionId": agent.record.get("persistence")
                        .and_then(|p| p.get("sessionId")).cloned().unwrap_or(Value::Null),
                    "model": config.get("model").cloned().unwrap_or(Value::Null),
                    "thinkingOptionId": config.get("thinkingOptionId").cloned().unwrap_or(Value::Null),
                    "modeId": mode,
                }),
            );
        }
        if let Some(v) = get("lastUsageAt") {
            s.insert("lastUsageAt".into(), v);
        }
        if let Some(e) = get("lastError").filter(Value::is_string) {
            s.insert("lastError".into(), e);
        }
        s.insert("title".into(), get("title").unwrap_or(Value::Null));
        s.insert("labels".into(), get("labels").unwrap_or(json!({})));
        for key in [
            "requiresAttention",
            "attentionReason",
            "attentionTimestamp",
            "archivedAt",
        ] {
            if let Some(v) = get(key) {
                s.insert(key.into(), v);
            }
        }
        if provider.is_none() {
            s.insert("providerUnavailable".into(), json!(true));
        }
        if let Some(pending) = &agent.auto_resume {
            let iso = crate::workspaces::worktrees::iso_millis;
            s.insert(
                "autoResume".into(),
                json!({
                    "resumeAt": iso(pending.resume_at),
                    "resetsAt": pending.resets_at.map(iso),
                    "detectedAt": iso(pending.detected_at),
                }),
            );
        }
        if let Some(account) = config.get("providerAccountId") {
            s.insert("providerAccountId".into(), account.clone());
        }
        Value::Object(s)
    }

    /// The workspace and project registries (Node-owned until phase 3), read fresh.
    fn registry(&self) -> Registry {
        let layout = store::Layout::new(self.agents_dir.parent().unwrap_or(&self.agents_dir));
        Registry {
            projects: store::registry::load_projects(&layout.projects_file()),
            workspaces: store::registry::load_workspaces(&layout.workspaces_file()),
        }
    }

    /// `ProjectPlacementPayload`. An agent in a workspace takes that workspace's
    /// project; None when the workspace or its project record is gone (Node then
    /// leaves the agent out of directory listings). An agent with no workspace is
    /// placed by its directory.
    fn placement(agent: &Agent, registry: &Registry) -> Option<Value> {
        let cwd = agent.str("cwd").unwrap_or("");
        if let Some(workspace_id) = agent.str("workspaceId") {
            let workspace = registry
                .workspaces
                .iter()
                .find(|w| w.workspace_id == workspace_id)?;
            let project = registry
                .projects
                .iter()
                .find(|p| p.project_id == workspace.project_id)?;
            let is_git = !matches!(workspace.kind, store::registry::WorkspaceKind::Directory)
                && matches!(project.kind, store::registry::ProjectKind::Git);
            let checkout = if !is_git {
                json!({ "cwd": workspace.cwd, "isGit": false, "currentBranch": null, "remoteUrl": null,
                        "worktreeRoot": null, "isFroggOwnedWorktree": false, "mainRepoRoot": null })
            } else if workspace.is_frogg_owned_worktree {
                json!({ "cwd": workspace.cwd, "isGit": true, "currentBranch": workspace.branch,
                        "remoteUrl": null,
                        "worktreeRoot": workspace.worktree_root.clone().unwrap_or_else(|| workspace.cwd.clone()),
                        "isFroggOwnedWorktree": true,
                        "mainRepoRoot": workspace.main_repo_root.clone().unwrap_or_else(|| project.root_path.clone()) })
            } else {
                json!({ "cwd": workspace.cwd, "isGit": true, "currentBranch": workspace.branch,
                        "remoteUrl": null,
                        "worktreeRoot": workspace.worktree_root.clone().unwrap_or_else(|| workspace.cwd.clone()),
                        "isFroggOwnedWorktree": false, "mainRepoRoot": workspace.main_repo_root })
            };
            return Some(json!({
                "projectKey": project.project_id,
                "projectName": project.custom_name.clone().unwrap_or_else(|| project.display_name.clone()),
                "workspaceName": workspace.title.clone().unwrap_or_else(|| workspace.display_name.clone()),
                "checkout": checkout,
            }));
        }
        let name = std::path::Path::new(cwd)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| cwd.to_string());
        Some(json!({
            "projectKey": cwd,
            "projectName": name,
            "checkout": {
                "cwd": cwd, "isGit": false, "currentBranch": null, "remoteUrl": null,
                "worktreeRoot": null, "isFroggOwnedWorktree": false, "mainRepoRoot": null,
            },
        }))
    }

    fn publish(&self, state: &mut State, agent_id: &str) {
        let Some(agent) = state.agents.get(agent_id) else {
            return;
        };
        let snapshot = self.snapshot(agent);
        let project = Self::placement(agent, &self.registry()).unwrap_or(Value::Null);
        state.sync_seq += 1;
        let kind = match side_chat::parent_of(&agent.record) {
            Some(_) => EventKind::Viewers,
            None => EventKind::Update,
        };
        self.emit(
            agent_id,
            kind,
            json!({ "type": "agent_update", "payload": {
                "kind": "upsert", "agent": snapshot, "project": project,
                "generation": self.generation, "seq": state.sync_seq,
            }}),
        );
        self.follow_work(state, agent_id);
    }

    fn persist(&self, agent: &Agent) {
        let Some(id) = agent.str("id") else { return };
        let mut record = agent.record.clone();
        record.insert("lastStatus".into(), json!(agent.last_status()));
        let path = self
            .agents_dir
            .join(store::agents::project_dir_name(
                agent.str("cwd").unwrap_or(""),
            ))
            .join(format!("{id}.json"));
        if let Err(error) = atomic::write_json_atomic(&path, &Value::Object(record)) {
            tracing::warn!(%error, agent = id, "failed to persist agent record");
            return;
        }
        let mut record_files = self.record_files.lock().unwrap();
        let files = record_files.entry(id.to_string()).or_default();
        if files.last() != Some(&path) {
            // Moved: the file it was in would come back as a second copy.
            if let Some(previous) = files.pop() {
                let _ = std::fs::remove_file(previous);
            }
            files.retain(|f| *f != path);
            files.push(path);
        }
    }

    fn remove_files(&self, agent: &Agent) {
        let Some(id) = agent.str("id") else { return };
        let path = self
            .agents_dir
            .join(store::agents::project_dir_name(
                agent.str("cwd").unwrap_or(""),
            ))
            .join(format!("{id}.json"));
        let mut files = self.record_files.lock().unwrap().remove(id);
        let files = files.get_or_insert_with(Vec::new);
        files.push(path);
        for file in files {
            match std::fs::remove_file(&file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    tracing::warn!(%error, agent = id, file = %file.display(), "failed to remove agent record");
                }
                _ => {}
            }
        }
    }

    /// Loads the provider's history into an empty timeline once (restart, resume).
    fn hydrate(&self, agent: &mut Agent) {
        if agent.hydrated {
            return;
        }
        let Some(provider) = self.provider_of(agent) else {
            agent.hydrated = true;
            return;
        };
        // Loaded by `ensure_history` before whatever needs it: the sessions before a clean cut,
        // and a history that takes I/O. Nothing to load without a session.
        if !workspace::cut_links(&agent.record).is_empty() {
            return;
        }
        if provider.async_history() {
            agent.hydrated = !agent
                .record
                .get("persistence")
                .is_some_and(Value::is_object);
            return;
        }
        agent.hydrated = true;
        let session = agent
            .record
            .get("persistence")
            .and_then(|p| p.get("sessionId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        // Synchronous histories carry no subagents.
        let mut items = provider.history(&session);
        if side_chat::parent_of(&agent.record).is_some() {
            side_chat::own_history(&mut items);
        }
        self.sent.restore(agent.str("id").unwrap_or(""), &mut items);
        Self::fill_history(agent, items);
    }

    /// Fills the timeline from provider history. Rows written while the history could not be
    /// read are replaced, under a new epoch, by the history that holds them and what came
    /// before. Returns the history's `provider_subagent` stream events (sub-agent descriptors
    /// and transcripts, as `streamHistory` yields them), which are not timeline rows.
    fn fill_history(agent: &mut Agent, items: Vec<Value>) -> Vec<Value> {
        agent.hydrated = true;
        let (subagents, items): (Vec<Value>, Vec<Value>) = items
            .into_iter()
            .partition(|i| i.get("type").and_then(Value::as_str) == Some("provider_subagent"));
        if !agent.timeline.rows.is_empty() {
            let is_prompt =
                |i: &Value| i.get("type").and_then(Value::as_str) == Some("user_message");
            let stored = items.iter().filter(|i| is_prompt(i)).count();
            let shown = agent.timeline.rows.iter();
            if stored <= shown.filter(|r| is_prompt(&r.item)).count() {
                return Vec::new();
            }
            agent.timeline = timeline::Timeline {
                epoch: uuid::Uuid::new_v4().to_string(),
                rows: Vec::new(),
                next_seq: 1,
            };
        }
        for mut item in items {
            let seq = agent.timeline.next_seq;
            // A history item's own time (`_ts`, ISO 8601), when the provider kept one.
            let at = item
                .as_object_mut()
                .and_then(|o| o.remove("_ts"))
                .and_then(|t| t.as_str().map(str::to_owned))
                .unwrap_or_else(now);
            agent.timeline.rows.push(timeline::Row {
                seq,
                timestamp: at,
                item: item_limit::limit(item),
                turn_id: None,
                provider_message_id: None,
            });
            agent.timeline.next_seq += 1;
        }
        subagents
    }

    /// [`Hub::fill_history`] for a stored agent, restoring the history's
    /// sub-agents into the subagent store (`ProviderSubagentStore`) without
    /// broadcasting them: clients list them on demand.
    fn fill_loaded(&self, state: &mut State, id: &str, mut items: Vec<Value>) {
        let Some(agent) = state.agents.get_mut(id) else {
            return;
        };
        // A turn that began meanwhile is not in what was read; the next load has it.
        if agent.hydrated || (!agent.timeline.rows.is_empty() && agent.status == "running") {
            return;
        }
        let fallback = json!(agent.str("provider"));
        let (epoch, late) = (
            agent.timeline.epoch.clone(),
            !agent.timeline.rows.is_empty(),
        );
        self.sent.restore(id, &mut items);
        let subagents = Self::fill_history(agent, items);
        if late && agent.timeline.epoch != epoch {
            self.emit_replacement(agent, id, None);
        }
        self.index_text(id, agent);
        for event in subagents {
            let provider = event.get("provider").cloned().unwrap_or(fallback.clone());
            Self::apply_subagent(
                state,
                id,
                &provider,
                event.get("event").unwrap_or(&Value::Null),
            );
        }
    }

    /// Phase 4: fills the sender's default provider account into a new session and
    /// refuses a prompt over quota or on an account the sender may not use. Stamps
    /// who owns the usage that follows.
    fn usage_gate(&self, own: &mut Value, conn: &ConnRef) -> Result<(), Value> {
        use crate::identity::{usage, IdentityStore};
        let (device, home, owner_role) = {
            let c = conn.lock().unwrap();
            (
                c.identity.device_id.clone(),
                c.identity.home.clone(),
                c.identity.owner,
            )
        };
        let Some(store) = home.as_deref().and_then(IdentityStore::shared) else {
            return Ok(());
        };
        let gate = usage::Gate::of(&store, device.as_deref(), owner_role);
        let request_id = own.get("requestId").cloned().unwrap_or(json!(""));
        let create = own.get("type").and_then(Value::as_str) == Some("create_agent_request");
        let checked = if create {
            let provider = own
                .pointer("/config/provider")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            gate.check(&store, &provider, own["config"].as_object_mut(), None)
        } else {
            let key = own.get("agentId").and_then(Value::as_str).unwrap_or("");
            let state = self.state.lock().unwrap();
            let (provider, account) = Self::resolve(&state, key)
                .ok()
                .and_then(|id| state.agents.get(&id))
                .map(|a| {
                    (
                        a.str("provider").unwrap_or("").to_string(),
                        a.config_str("providerAccountId").map(str::to_owned),
                    )
                })
                .unwrap_or_default();
            drop(state);
            gate.check(&store, &provider, None, account.as_deref())
        };
        if let Err(error) = checked {
            return Err(if create {
                json!({ "type": "status", "payload": {
                    "status": "agent_create_failed", "requestId": request_id, "error": error } })
            } else {
                json!({ "type": "send_agent_message_response", "payload": {
                    "requestId": request_id, "agentId": own.get("agentId"),
                    "accepted": false, "error": error } })
            });
        }
        if let Some(owner) = gate.owner {
            own[usage::OWNER_KEY] = json!(owner);
        }
        Ok(())
    }

    /// Adds a finished turn to the session's totals and books it to the session's current
    /// owner (phase 4). The totals move without an owner too, so the first owned turn is
    /// not charged for earlier spend.
    fn book_usage(&self, agent: &mut Agent, usage: Option<&Value>) {
        let spent = session_usage::add_turn(&mut agent.record, usage);
        let Some(mut usage) = usage.cloned() else {
            return;
        };
        if let Some(spent) = spent {
            usage["totalCostUsd"] = json!(spent);
        }
        let Some(owner) = agent.record.get("usageOwner").and_then(Value::as_str) else {
            return;
        };
        let Some(store) = crate::identity::IdentityStore::shared(&self.home) else {
            return;
        };
        // A device that joined a profile since is that person now.
        let owner = store.current_owner(owner);
        let people: HashSet<String> = agent
            .record
            .get("usagePeople")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|p| store.current_owner(p))
            .collect();
        let shared = people.len() > 1;
        store.record_usage(
            &owner,
            shared,
            agent.str("provider").unwrap_or(""),
            agent.config_str("providerAccountId").unwrap_or("default"),
            &usage,
            crate::identity::store::now_ms(),
        );
    }

    /// Full id, unique prefix, or exact title (as Node resolves agent ids).
    fn resolve(state: &State, key: &str) -> Result<String, String> {
        if state.agents.contains_key(key) {
            return Ok(key.to_string());
        }
        let by_prefix: Vec<_> = state
            .agents
            .keys()
            .filter(|id| id.starts_with(key))
            .cloned()
            .collect();
        if by_prefix.len() == 1 {
            return Ok(by_prefix[0].clone());
        }
        let by_title: Vec<_> = state
            .agents
            .values()
            .filter(|a| a.str("title") == Some(key))
            .filter_map(|a| a.str("id").map(str::to_owned))
            .collect();
        if by_title.len() == 1 {
            return Ok(by_title[0].clone());
        }
        if by_prefix.len() > 1 || by_title.len() > 1 {
            return Err(format!("Agent id \"{key}\" is ambiguous"));
        }
        // `Agent not found: <id>`: clients drop the row of an agent on this text.
        Err(format!("Agent not found: {key}"))
    }

    /// An agent's cwd and workspace id by exact id (the agent MCP caller).
    /// The registered provider ids, sorted (the plugin agent bridge's `listProviders`).
    /// Re-stamps every in-memory `user_message` from `principal` to the user, once an
    /// identifier verifies (user-profiles phase 2). Returns the rows changed.
    pub fn restamp_sender(&self, principal: &str, user_id: &str, user_name: &str) -> usize {
        let mut state = self.state.lock().unwrap();
        let mut total = 0;
        for (id, agent) in state.agents.iter_mut() {
            let n = sender::restamp(&mut agent.timeline.rows, principal, user_id, user_name);
            if n > 0 {
                // A new epoch makes open viewers refetch the re-stamped rows.
                agent.timeline.epoch = uuid::Uuid::new_v4().to_string();
                self.emit_replacement(agent, id, None);
                total += n;
            }
        }
        self.sent.restamp(principal, user_id, user_name);
        total
    }

    pub fn provider_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .providers
            .read()
            .unwrap()
            .by_id
            .keys()
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    pub fn agent_place(&self, id: &str) -> Option<(String, Option<String>)> {
        let state = self.state.lock().unwrap();
        let agent = state.agents.get(id)?;
        Some((
            agent.str("cwd")?.to_string(),
            agent.str("workspaceId").map(str::to_owned),
        ))
    }

    // ---- requests -----------------------------------------------------------

    /// Answers one claimed request; see [`Self::dispatch`].
    #[cfg(test)]
    pub async fn handle(self: &Arc<Self>, message: &Value, conn: &ConnRef) -> Vec<Value> {
        match self.dispatch(message, conn) {
            Dispatch::Now(frames) => frames,
            Dispatch::Later(future) => future.await,
        }
    }

    /// Applies one claimed request in arrival order, on the connection loop, so a
    /// permission answer is in effect before the next request reads state. Only
    /// waits (wait-for-finish) finish later.
    pub fn dispatch(self: &Arc<Self>, message: &Value, conn: &ConnRef) -> Dispatch {
        let stamped;
        let message = if matches!(
            message.get("type").and_then(Value::as_str),
            Some("create_agent_request" | "send_agent_message_request")
        ) {
            let sender = conn
                .lock()
                .unwrap()
                .identity
                .sender(message.get("onBehalfOf"));
            let mut own = message.clone();
            own[sender::KEY] = sender.unwrap_or(Value::Null);
            own[shell_escape::KEY] = json!(conn.lock().unwrap().shell);
            if let Err(refusal) = self.usage_gate(&mut own, conn) {
                return Dispatch::Now(vec![session_frame(refusal)]);
            }
            stamped = own;
            &stamped
        } else {
            message
        };
        let frames = |frames: Vec<Value>| Dispatch::Now(frames);
        if message.get("type").and_then(Value::as_str) == Some("wait_for_finish_request") {
            let request_id = message
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let key = message.get("agentId").and_then(Value::as_str).unwrap_or("");
            let timeout = message.get("timeoutMs").and_then(Value::as_u64);
            return match self.wait_register(key, &request_id) {
                Err(reply) => frames(vec![session_frame(reply)]),
                Ok((id, rx)) => {
                    let hub = self.clone();
                    Dispatch::Later(Box::pin(async move {
                        vec![session_frame(
                            hub.wait_complete(&id, &request_id, rx, timeout).await,
                        )]
                    }))
                }
            };
        }
        let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
        if matches!(
            kind,
            "fetch_agent_timeline_request"
                | "send_agent_message_request"
                | "agent.timeline.list_prompts.request"
                | "agent.fork_context.request"
        ) {
            if let Some((id, ..)) = self.pending_async_history(message) {
                let hub = self.clone();
                let (message, conn) = (message.clone(), conn.clone());
                return Dispatch::Later(Box::pin(async move {
                    hub.ensure_history(&id).await;
                    hub.handle_now(&message, &conn)
                }));
            }
        }
        if kind == "agent.side_chat.open.request" {
            let hub = self.clone();
            let (message, conn) = (message.clone(), conn.clone());
            return Dispatch::Later(Box::pin(async move {
                vec![hub.open_side_chat(&message, &conn).await]
            }));
        }
        if kind == "resume_agent_request" {
            let hub = self.clone();
            let (message, conn) = (message.clone(), conn.clone());
            return Dispatch::Later(Box::pin(async move {
                let mut frames = match hub.resume_known(&message).await {
                    Some(reply) => vec![session_frame(reply)],
                    None => hub.handle_now(&message, &conn),
                };
                for frame in &mut frames {
                    hub.load_resumed(&mut frame["message"]).await;
                }
                frames
            }));
        }
        if kind == "fetch_agent_history_request"
            && message["searchText"] == true
            && message["search"].is_string()
        {
            let hub = self.clone();
            let message = message.clone();
            return Dispatch::Later(Box::pin(async move {
                let index = hub.text.clone();
                let query = message["search"].as_str().unwrap_or("").to_owned();
                let text = tokio::task::spawn_blocking(move || index.search(&query))
                    .await
                    .unwrap_or_default();
                let request_id = message["requestId"].as_str().unwrap_or("");
                vec![session_frame(
                    hub.fetch_agents(&message, request_id, true, &text),
                )]
            }));
        }
        // A workspace comes from Node, or from the front when it owns workspaces (no worker).
        if kind == "create_agent_request"
            && (self.node.get().is_some() || crate::workspaces::registry::global().is_some())
        {
            let hub = self.clone();
            let message = message.clone();
            let front = conn.lock().unwrap().front.clone();
            return Dispatch::Later(Box::pin(async move {
                vec![session_frame(hub.create_in_workspace(message, front).await)]
            }));
        }
        if account_mcp::claims(kind) || marketplace::claims(kind) {
            let hub = self.clone();
            let message = message.clone();
            let mcp = account_mcp::claims(kind);
            return Dispatch::Later(Box::pin(async move {
                let user_home = PathBuf::from(user_home());
                let reply = if mcp {
                    account_mcp::handle(&hub.home, &user_home, &message)
                } else {
                    marketplace::handle(&hub.home, &user_home, &message).await
                };
                vec![session_frame(reply)]
            }));
        }
        if provider_rpc::claims(kind) {
            let hub = self.clone();
            let message = message.clone();
            return Dispatch::Later(Box::pin(async move {
                let user_home = PathBuf::from(user_home());
                let (replies, changed) =
                    provider_rpc::handle(&hub.home, &user_home, &message).await;
                if changed {
                    // `refreshProviderAccounts`: the accounts ride on the snapshot.
                    hub.republish_snapshots();
                }
                replies.into_iter().map(session_frame).collect()
            }));
        }
        if kind == "refresh_providers_snapshot_request" {
            // `handleRefreshProvidersSnapshotRequest`: the answers go out as updates while
            // they come in; the reply says that all are in.
            let hub = self.clone();
            let message = message.clone();
            return Dispatch::Later(Box::pin(async move {
                let only: Vec<String> = message
                    .get("providers")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p.as_str().map(str::to_owned))
                    .collect();
                let cwd = snapshot_cwd(&message).unwrap_or_default();
                hub.refresh_snapshot(&cwd, &only).await;
                let request_id = message.get("requestId").cloned().unwrap_or(json!(""));
                vec![session_frame(json!({
                    "type": "refresh_providers_snapshot_response",
                    "payload": { "acknowledged": true, "requestId": request_id },
                }))]
            }));
        }
        if matches!(
            kind,
            "list_provider_models_request"
                | "list_provider_modes_request"
                | "list_provider_features_request"
                | "list_available_providers_request"
                | "get_providers_snapshot_request"
        ) {
            let hub = self.clone();
            let message = message.clone();
            let (compact, icons) = {
                let c = conn.lock().unwrap();
                (c.compact_snapshots, c.custom_mode_icons)
            };
            return Dispatch::Later(Box::pin(async move {
                vec![session_frame(
                    hub.provider_catalog(&message, compact, icons).await,
                )]
            }));
        }
        if kind == "diagnostics.request" {
            let hub = self.clone();
            let message = message.clone();
            return Dispatch::Later(Box::pin(async move {
                vec![session_frame(hub.daemon_diagnostics(&message).await)]
            }));
        }
        if kind == "provider_diagnostic_request" {
            let hub = self.clone();
            let message = message.clone();
            return Dispatch::Later(Box::pin(async move {
                vec![session_frame(hub.provider_diagnostic(&message).await)]
            }));
        }
        if matches!(kind, "import_agent_request" | "refresh_agent_request") {
            let hub = self.clone();
            let message = message.clone();
            return Dispatch::Later(Box::pin(async move {
                let reply = if message["type"] == "import_agent_request" {
                    hub.import(&message).await
                } else {
                    hub.refresh(&message).await
                };
                reply.into_iter().map(session_frame).collect()
            }));
        }
        if kind == "fetch_recent_provider_sessions_request" {
            let hub = self.clone();
            let message = message.clone();
            return Dispatch::Later(Box::pin(async move {
                vec![session_frame(hub.recent_provider_sessions(&message).await)]
            }));
        }
        if kind == "list_commands_request" {
            let hub = self.clone();
            let message = message.clone();
            return Dispatch::Later(Box::pin(async move {
                vec![session_frame(hub.list_commands(&message).await)]
            }));
        }
        if kind == "agent.rewind.request" || kind == "agent.clean_cut.request" {
            let front = conn.lock().unwrap().front.clone();
            let hub = self.clone();
            let message = message.clone();
            return Dispatch::Later(Box::pin(async move {
                let reply = if message["type"] == "agent.rewind.request" {
                    hub.rewind(&message, Some(front)).await
                } else {
                    hub.clean_cut(&message).await
                };
                vec![session_frame(reply)]
            }));
        }
        if matches!(
            kind,
            "set_agent_mode_request"
                | "set_agent_model_request"
                | "set_agent_thinking_request"
                | "set_agent_feature_request"
                | "agent.config.apply.request"
        ) {
            return self.change_config(message, conn);
        }
        frames(self.handle_now(message, conn))
    }

    /// The reply to a request that would give a chat a permission mode (`setMode` throwing).
    fn refuse_chat_mode(&self, message: &Value, key: &str) -> Option<Value> {
        let changes = config_changes(message);
        let mode = changes.get("modeId")?;
        if mode.is_null() || mode == "default" {
            return None;
        }
        let state = self.state.lock().unwrap();
        let id = Self::resolve(&state, key).ok()?;
        if !chat::is_chat(&self.home, state.agents[&id].str("cwd")?) {
            return None;
        }
        let response = match message.get("type").and_then(Value::as_str) {
            Some("agent.config.apply.request") => "agent.config.apply.response",
            _ => "set_agent_mode_response",
        };
        let request_id = message.get("requestId").and_then(Value::as_str);
        let error = "Chats do not have permission modes".to_string();
        Some(action_response(
            response,
            request_id.unwrap_or(""),
            key,
            Err(error),
        ))
    }

    /// Stores changed settings, in order with the connection's other requests, then applies
    /// them to the agent's live session. The reply waits for the session: one that refuses a
    /// setting rejects the request and the stored settings go back.
    fn change_config(self: &Arc<Self>, message: &Value, conn: &ConnRef) -> Dispatch {
        let key = message.get("agentId").and_then(Value::as_str).unwrap_or("");
        let settled = self.settle_guest_change(message, key);
        let message = settled.as_ref().unwrap_or(message);
        if let Some(refused) = self.refuse_chat_mode(message, key) {
            return Dispatch::Now(vec![session_frame(refused)]);
        }
        let mut changes = config_changes(message);
        let live = {
            let mut state = self.state.lock().unwrap();
            let id = Self::resolve(&state, key).ok();
            id.and_then(|id| {
                let agent = state.agents.get_mut(&id)?;
                let provider = self.provider_of(agent)?;
                let before = agent.record.get("config").cloned().unwrap_or(json!({}));
                if !agent.process_live {
                    return None;
                }
                if changes.contains_key("modeId") {
                    let mode = before.get("modeId").cloned().unwrap_or(Value::Null);
                    agent.unconfirmed_mode.get_or_insert((mode, 0)).1 += 1;
                }
                Some((id, provider, before))
            })
        };
        let mut reply = self.handle_now(message, conn);
        let Some((id, provider, before)) = live else {
            return Dispatch::Now(reply);
        };
        if reply[0].pointer("/message/payload/accepted") != Some(&Value::Bool(true)) {
            // A refused feature leaves the rest of its bundle stored, a refused model nothing.
            changes.remove("featureValues");
            let state = self.state.lock().unwrap();
            let config = state.agents.get(&id).and_then(|a| a.record.get("config"));
            changes.retain(|key, value| {
                let stored = config.and_then(|c| c.get(key));
                stored.unwrap_or(&Value::Null) == value
            });
        }
        let asked_mode = config_changes(message).contains_key("modeId");
        let hub = self.clone();
        if changes.is_empty() {
            if asked_mode {
                hub.settle_mode(&id, None);
            }
            return Dispatch::Now(reply);
        }
        let applied = provider.configure(&id, Value::Object(changes.clone()));
        // On its own: a client that leaves meanwhile must not leave the change half made.
        let change = tokio::spawn(async move {
            let payload = &mut reply[0]["message"]["payload"];
            let applied = applied.await;
            if applied.is_err() {
                let _ = hub.mutate(&id, |agent| {
                    let mut before = before;
                    // An earlier change still open when this one came may have failed too.
                    if let Some((mode, _)) = &agent.unconfirmed_mode {
                        before["modeId"] = mode.clone();
                    }
                    let config = agent.record.entry("config").or_insert_with(|| json!({}));
                    restore_config(config, &before, &changes);
                    Ok(())
                });
            }
            if asked_mode {
                let confirmed = applied.as_ref().ok().and_then(|_| changes.get("modeId"));
                hub.settle_mode(&id, confirmed);
            }
            match applied {
                Ok(notice) if !notice.is_null() => payload["notice"] = notice,
                Ok(_) => {}
                Err(error) => {
                    payload["accepted"] = json!(false);
                    payload["error"] = json!(err_text(error));
                }
            }
            reply
        });
        Dispatch::Later(Box::pin(async move { change.await.unwrap_or_default() }))
    }

    /// A mode change is over: `confirmed` when the session took it.
    fn settle_mode(&self, id: &str, confirmed: Option<&Value>) {
        let _ = self.mutate_with(id, false, |agent| {
            if let Some((mode, open)) = &mut agent.unconfirmed_mode {
                if let Some(confirmed) = confirmed {
                    *mode = confirmed.clone();
                }
                *open -= 1;
                if *open == 0 {
                    agent.unconfirmed_mode = None;
                }
            }
            Ok(())
        });
    }

    /// An agent whose history [`Hub::ensure_history`] still has to load, and the handle of its
    /// current session, if it has one.
    fn pending_async_history(
        &self,
        message: &Value,
    ) -> Option<(String, Arc<dyn Provider>, Option<Value>)> {
        let key = message.get("agentId").and_then(Value::as_str)?;
        let state = self.state.lock().unwrap();
        let id = Self::resolve(&state, key).ok()?;
        let agent = &state.agents[&id];
        if agent.hydrated || (!agent.timeline.rows.is_empty() && agent.status == "running") {
            return None;
        }
        let provider = self.provider_of(agent)?;
        let persistence = Self::history_handle(agent);
        let cut = !workspace::cut_links(&agent.record).is_empty();
        (cut || (provider.async_history() && persistence.is_some())).then_some((
            id,
            provider,
            persistence,
        ))
    }

    /// The handle an agent's history is read by: the stored one, with the account it is under.
    fn history_handle(agent: &Agent) -> Option<Value> {
        let handle = agent.record.get("persistence").filter(|p| p.is_object())?;
        let account = agent
            .record
            .get("config")
            .and_then(|c| c.get("providerAccountId"));
        Some(provider::with_account(handle.clone(), account))
    }

    fn handle_now(self: &Arc<Self>, message: &Value, conn: &ConnRef) -> Vec<Value> {
        let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
        let request_id = message
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let agent_key = message
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let reply = |message: Value| vec![session_frame(message)];
        match kind {
            "agent.processes.list.request" => reply(self.processes_list_reply(&request_id)),
            "agent.processes.unload_idle.request" => {
                reply(self.processes_unload_reply(message, &request_id))
            }
            "create_agent_request" => reply(self.create(message, &request_id, None)),
            "resume_agent_request" => {
                let Some(handle) = message.get("handle").filter(|h| h.is_object()) else {
                    return reply(rpc_error(&request_id, kind, "handle is required"));
                };
                let mut config = message
                    .get("overrides")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                config.insert(
                    "provider".into(),
                    handle.get("provider").cloned().unwrap_or(json!("")),
                );
                if !config.contains_key("cwd") {
                    let cwd = handle
                        .pointer("/metadata/cwd")
                        .cloned()
                        .unwrap_or(json!(""));
                    config.insert("cwd".into(), cwd);
                }
                let request = json!({ "config": config });
                reply(self.create(&request, &request_id, Some(handle)))
            }
            "fetch_agents_request" => {
                if message.get("subscribe").is_some() {
                    conn.lock().unwrap().subscribed = true;
                }
                reply(self.fetch_agents(message, &request_id, false, &HashMap::new()))
            }
            "fetch_agent_history_request" => {
                reply(self.fetch_agents(message, &request_id, true, &HashMap::new()))
            }
            "fetch_agent_request" => {
                let state = self.state.lock().unwrap();
                let out = match Self::resolve(&state, &agent_key) {
                    Ok(id) => {
                        let agent = &state.agents[&id];
                        json!({ "requestId": request_id, "agent": self.snapshot(agent),
                                "project": Self::placement(agent, &self.registry()),
                                "error": null })
                    }
                    Err(e) => json!({ "requestId": request_id, "agent": null, "error": e }),
                };
                reply(json!({ "type": "fetch_agent_response", "payload": out }))
            }
            "fetch_agent_timeline_request" => reply(self.fetch_timeline(message, &request_id)),
            "agent.fork_context.request" => reply(self.fork_context(message, &request_id)),
            "agent.provider_definitions.list.request" => {
                reply(provider_definitions::handle(message))
            }
            "agent.timeline.list_prompts.request" => {
                reply(self.list_prompts(&request_id, &agent_key))
            }
            "agent.detach.request" => {
                let result = self.mutate_with(&agent_key, false, |agent| {
                    agent.detach();
                    Ok(())
                });
                reply(action_response(
                    "agent.detach.response",
                    &request_id,
                    &agent_key,
                    result,
                ))
            }
            "agent.provider_subagents.list.request"
            | "agent.provider_subagents.timeline.get.request" => {
                reply(self.provider_subagents(message))
            }
            "send_agent_message_request" => {
                let result = self.send(&agent_key, message);
                let (agent_id, error) = match result {
                    Ok(id) => (id, None),
                    Err(e) => (agent_key.clone(), Some(e)),
                };
                reply(json!({ "type": "send_agent_message_response", "payload": {
                    "requestId": request_id, "agentId": agent_id,
                    "accepted": error.is_none(), "error": error,
                }}))
            }
            "agent.cancel_auto_resume.request" => {
                let result = self.mutate_with(&agent_key, false, |agent| {
                    if let Some(pending) = agent.auto_resume.take() {
                        pending.timer.abort();
                    }
                    Ok(())
                });
                reply(action_response(
                    "agent.cancel_auto_resume.response",
                    &request_id,
                    &agent_key,
                    result,
                ))
            }
            "agent.provider_account.transfer.request" => {
                let account = message
                    .get("providerAccountId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let result = self.transfer_provider_account(&agent_key, account);
                reply(action_response(
                    "agent.provider_account.transfer.response",
                    &request_id,
                    &agent_key,
                    result,
                ))
            }
            "cancel_agent_request" => {
                let (agent_id, snapshot, error) = match self.cancel(&agent_key) {
                    Ok((id, snap)) => (id, snap, None),
                    Err(e) => (agent_key.clone(), Value::Null, Some(e)),
                };
                if request_id.is_empty() {
                    return Vec::new();
                }
                reply(json!({ "type": "cancel_agent_response", "payload": {
                    "requestId": request_id, "agentId": agent_id, "agent": snapshot, "error": error,
                }}))
            }
            "delete_agent_request" => match self.delete(&agent_key) {
                Ok(id) => reply(json!({ "type": "agent_deleted", "payload": {
                    "agentId": id, "requestId": request_id }})),
                // Already gone is what was asked for.
                Err(e) if e.starts_with("Agent not found") => {
                    reply(json!({ "type": "agent_deleted", "payload": {
                        "agentId": agent_key, "requestId": request_id }}))
                }
                Err(e) => reply(rpc_error(&request_id, kind, &e)),
            },
            "archive_agent_request" => match self.archive(&agent_key) {
                Ok((id, at)) => reply(json!({ "type": "agent_archived", "payload": {
                    "agentId": id, "archivedAt": at, "requestId": request_id }})),
                Err(e) => reply(rpc_error(&request_id, kind, &e)),
            },
            "agent.timeline.set_subscription.request" => {
                let ids: Vec<String> = message
                    .get("agentIds")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                conn.lock().unwrap().viewed = ids.iter().cloned().collect();
                reply(json!({ "type": "agent.timeline.set_subscription.response",
                              "payload": { "agentIds": ids, "requestId": request_id }}))
            }
            "agent_permission_response" => {
                if let Err(error) = self.clone().answer_permission(&agent_key, message) {
                    tracing::debug!(%error, "permission response ignored");
                }
                Vec::new()
            }
            "set_agent_mode_request" | "set_agent_model_request" | "set_agent_thinking_request" => {
                let (field, value_key, response) = match kind {
                    "set_agent_mode_request" => ("modeId", "modeId", "set_agent_mode_response"),
                    "set_agent_model_request" => ("model", "modelId", "set_agent_model_response"),
                    _ => (
                        "thinkingOptionId",
                        "thinkingOptionId",
                        "set_agent_thinking_response",
                    ),
                };
                let value = message.get(value_key).cloned().unwrap_or(Value::Null);
                let result = self.mutate(&agent_key, |agent| {
                    if field == "model" {
                        self.check_new_model(agent, &value)?;
                    }
                    if field == "thinkingOptionId" {
                        self.check_guest_effort(agent, &value)?;
                    }
                    if field == "modeId" {
                        agent.note_mode_before_plan(&value);
                    }
                    let config = agent.record.entry("config").or_insert_with(|| json!({}));
                    if let Some(obj) = config.as_object_mut() {
                        if value.is_null() {
                            obj.remove(field);
                        } else {
                            obj.insert(field.into(), value.clone());
                        }
                    }
                    Ok(())
                });
                reply(action_response(response, &request_id, &agent_key, result))
            }
            "agent.config.apply.request" => {
                reply(self.config_apply(message, &request_id, &agent_key))
            }
            "set_agent_feature_request" => {
                let feature = message
                    .get("featureId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let value = message.get("value").cloned().unwrap_or(Value::Null);
                let result = self.mutate(&agent_key, |agent| {
                    if feature.is_empty() {
                        return Err("featureId is required".into());
                    }
                    let provider = self.provider_of(agent);
                    let config = agent.record.entry("config").or_insert_with(|| json!({}));
                    if let Some(p) = provider {
                        p.check_feature(config, &feature, &value)?;
                    }
                    if let Some(config) = config.as_object_mut() {
                        let values = config.entry("featureValues").or_insert_with(|| json!({}));
                        if !values.is_object() {
                            *values = json!({});
                        }
                        values[feature.as_str()] = value.clone();
                    }
                    Ok(())
                });
                reply(action_response(
                    "set_agent_feature_response",
                    &request_id,
                    &agent_key,
                    result,
                ))
            }
            "update_agent_request" => {
                let name = message
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .map(str::to_owned);
                let labels = message.get("labels").and_then(Value::as_object).cloned();
                let result = self.mutate(&agent_key, |agent| {
                    if let Some(name) = &name {
                        if name.is_empty() {
                            return Err("Name cannot be empty".into());
                        }
                        agent.record.insert("title".into(), json!(name));
                        agent.record.remove("provisionalTitle");
                    }
                    if let Some(labels) = &labels {
                        let merged = agent.record.entry("labels").or_insert_with(|| json!({}));
                        if let Some(obj) = merged.as_object_mut() {
                            for (k, v) in labels {
                                obj.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    Ok(())
                });
                reply(action_response(
                    "update_agent_response",
                    &request_id,
                    &agent_key,
                    result,
                ))
            }
            "workspace.clear_attention.request" => {
                reply(self.clear_workspace_attention(&request_id, message))
            }
            "clear_agent_attention" => {
                let ids: Vec<String> = match message.get("agentId") {
                    Some(Value::Array(a)) => a
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect(),
                    Some(Value::String(s)) => vec![s.clone()],
                    _ => Vec::new(),
                };
                let mut agents = Vec::new();
                for id in &ids {
                    if let Ok(resolved) = self.mutate_with(id, false, |agent| {
                        agent
                            .record
                            .insert("requiresAttention".into(), json!(false));
                        agent.record.insert("attentionReason".into(), Value::Null);
                        agent
                            .record
                            .insert("attentionTimestamp".into(), Value::Null);
                        Ok(())
                    }) {
                        let state = self.state.lock().unwrap();
                        if let Some(a) = state.agents.get(&resolved) {
                            agents.push(self.snapshot(a));
                        }
                    }
                }
                if request_id.is_empty() {
                    return Vec::new();
                }
                reply(
                    json!({ "type": "clear_agent_attention_response", "payload": {
                        "requestId": request_id, "agentId": message.get("agentId").cloned().unwrap_or(json!(ids)),
                        "agents": agents,
                    }}),
                )
            }
            _ => Vec::new(),
        }
    }

    /// `handleWorkspaceClearAttentionRequest`: clears attention on every
    /// non-archived agent owned (by workspaceId) by each requested workspace,
    /// except agents waiting on a permission.
    fn clear_workspace_attention(&self, request_id: &str, message: &Value) -> Value {
        let workspace_id = message.get("workspaceId").cloned().unwrap_or(Value::Null);
        let requested: Vec<String> = match &workspace_id {
            Value::Array(a) => a
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            Value::String(s) => vec![s.clone()],
            _ => Vec::new(),
        };
        let registry = self.registry();
        let mut results = Vec::new();
        let mut all_cleared = Vec::new();
        let mut errors = Vec::new();
        for ws in &requested {
            let live = registry
                .workspaces
                .iter()
                .any(|w| &w.workspace_id == ws && w.archived_at.is_none());
            if !live {
                let error = format!("Workspace not found: {ws}");
                errors.push(error.clone());
                results.push(json!({ "workspaceId": ws, "clearedAgentIds": [],
                    "success": false, "error": error }));
                continue;
            }
            let clearable: Vec<String> = {
                let state = self.state.lock().unwrap();
                state
                    .agents
                    .iter()
                    .filter(|(_, a)| a.record.get("archivedAt").is_none_or(Value::is_null))
                    .filter(|(_, a)| a.str("workspaceId") == Some(ws.as_str()))
                    .filter(|(_, a)| a.record.get("requiresAttention") == Some(&json!(true)))
                    .filter(|(_, a)| a.permissions.is_empty())
                    .filter(|(_, a)| a.str("attentionReason") != Some("permission"))
                    .map(|(id, _)| id.clone())
                    .collect()
            };
            let mut cleared = Vec::new();
            for id in clearable {
                if self
                    .mutate_with(&id, true, |agent| {
                        agent
                            .record
                            .insert("requiresAttention".into(), json!(false));
                        agent.record.insert("attentionReason".into(), Value::Null);
                        agent
                            .record
                            .insert("attentionTimestamp".into(), Value::Null);
                        Ok(())
                    })
                    .is_ok()
                {
                    cleared.push(id);
                }
            }
            all_cleared.extend(cleared.iter().cloned());
            results.push(json!({ "workspaceId": ws, "clearedAgentIds": cleared,
                "success": true, "error": null }));
        }
        crate::workspaces::directory::nudge(requested.iter().cloned());
        json!({ "type": "workspace.clear_attention.response", "payload": {
            "requestId": request_id, "workspaceId": workspace_id,
            "clearedAgentIds": all_cleared, "results": results,
            "success": errors.is_empty(),
            "error": if errors.is_empty() { Value::Null } else { json!(errors.join("; ")) },
        }})
    }

    /// `transferAgentProviderAccount`: validates the target account, copies the Claude
    /// transcript into the target config dir, then rebinds the agent (a live provider
    /// process is released so the next turn launches on the new sign-in).
    fn transfer_provider_account(
        &self,
        key: &str,
        account: Option<String>,
    ) -> Result<String, String> {
        let (provider, current, model, session, cwd, running, background) = {
            let state = self.state.lock().unwrap();
            let id = Self::resolve(&state, key)?;
            let agent = &state.agents[&id];
            let current = agent
                .record
                .get("config")
                .and_then(|c| c.get("providerAccountId"))
                .map(|v| v.as_str().map(str::to_owned));
            let persistence = agent.record.get("persistence").filter(|p| p.is_object());
            let session = persistence.and_then(|p| {
                p.get("nativeHandle")
                    .or_else(|| p.get("sessionId"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            });
            (
                agent.str("provider").unwrap_or("").to_string(),
                current,
                agent.config_str("model").map(str::to_owned),
                persistence.map(|_| session),
                agent.str("cwd").unwrap_or("").to_string(),
                agent.status == "running",
                agent.check_session_work("moving it"),
            )
        };
        if current.as_ref() == Some(&account) {
            return self.mutate_with(key, false, |_| Ok(()));
        }
        if running {
            return Err("Wait for the agent to finish its turn before moving it.".into());
        }
        background?;
        let user_home = PathBuf::from(user_home());
        provider_rpc::check_account_change(
            &self.home,
            &user_home,
            &provider,
            current.as_ref().map(|c| c.as_deref()),
            account.as_deref(),
        )?;
        let (from, to) = provider_rpc::transfer_config_dirs(
            &self.home,
            &user_home,
            &provider,
            current.as_ref().map(|c| c.as_deref()),
            account.as_deref(),
        )?;
        if provider != "claude" {
            return Err(format!(
                "Conversations cannot be moved between \"{provider}\" accounts: the provider has no way to carry its history across."
            ));
        }
        self.check_account_model(&provider, Some(account.clone()), model.as_deref())?;
        let Some(session) = session else {
            return Err(
                "This agent has no provider session yet, so there is nothing to move.".into(),
            );
        };
        if cwd.is_empty() {
            return Err(
                "This agent has no working directory, so its history cannot be located.".into(),
            );
        }
        if from != to {
            relocate_claude_session(&cwd, session.as_deref(), &from, &to)?;
        }
        tracing::info!(agent = key, provider, from = %from.display(), to = %to.display(),
            "transferring agent to another provider account");
        self.mutate(key, |agent| {
            if agent.status == "running" {
                return Err("Wait for the agent to finish its turn before moving it.".into());
            }
            agent.check_session_work("moving it")?;
            let config = agent.record.entry("config").or_insert_with(|| json!({}));
            if let Some(config) = config.as_object_mut() {
                config.insert("providerAccountId".into(), json!(account));
            }
            if agent.process_live {
                self.release(agent);
                agent.process_closed();
            }
            Ok(())
        })
    }

    /// Applies `change` to one agent, bumps `updatedAt`, persists and publishes.
    fn mutate(
        &self,
        key: &str,
        change: impl FnOnce(&mut Agent) -> Result<(), String>,
    ) -> Result<String, String> {
        self.mutate_with(key, true, change)
    }

    /// Voice mode (`voice/mode.rs`): an agent's id and its `config.systemPrompt`.
    pub fn system_prompt(&self, key: &str) -> Result<(String, Option<String>), String> {
        let state = self.state.lock().unwrap();
        let id = Self::resolve(&state, key)?;
        let prompt = state.agents[&id]
            .config_str("systemPrompt")
            .map(str::to_owned);
        Ok((id, prompt))
    }

    /// Voice mode: replaces `config.systemPrompt` (None removes it); later turns use it.
    pub fn set_system_prompt(&self, key: &str, prompt: Option<String>) -> Result<String, String> {
        self.mutate_with(key, false, |agent| {
            let config = agent.record.entry("config").or_insert_with(|| json!({}));
            if let Some(config) = config.as_object_mut() {
                match prompt {
                    Some(p) => config.insert("systemPrompt".into(), json!(p)),
                    None => config.remove("systemPrompt"),
                };
            }
            Ok(())
        })
    }

    /// As [`Self::mutate`]; `bump` false keeps `updatedAt` (attention is not activity).
    fn mutate_with(
        &self,
        key: &str,
        bump: bool,
        change: impl FnOnce(&mut Agent) -> Result<(), String>,
    ) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        let id = Self::resolve(&state, key)?;
        let agent = state.agents.get_mut(&id).unwrap();
        change(agent)?;
        if bump {
            agent.record.insert("updatedAt".into(), json!(now()));
        }
        self.persist(agent);
        self.publish(&mut state, &id);
        Ok(id)
    }

    /// Creates an agent, or with `resume` re-opens a provider conversation by its
    /// persistence handle (`resume_agent_request`).
    fn create(
        self: &Arc<Self>,
        message: &Value,
        request_id: &str,
        resume: Option<&Value>,
    ) -> Value {
        let failed = |error: String| {
            json!({ "type": "status", "payload": {
                "status": "agent_create_failed", "requestId": request_id, "error": error,
            }})
        };
        let Some(config) = message.get("config").and_then(Value::as_object) else {
            return failed("config is required".into());
        };
        let provider_id = config.get("provider").and_then(Value::as_str).unwrap_or("");
        let cwd = config.get("cwd").and_then(Value::as_str).unwrap_or("");
        let cwd_path = expand_home(cwd);
        if !cwd_path.is_dir() {
            return failed(format!(
                "Working directory does not exist or is not a directory: {cwd}"
            ));
        }
        let cwd = cwd_path.to_string_lossy().into_owned();
        let Some(provider) = self.provider(provider_id) else {
            return failed(format!("Provider {provider_id} is not available"));
        };
        let is_chat = chat::is_chat(&self.home, &cwd);
        if is_chat && !chat::supported(&*provider) {
            return failed(chat::unsupported(provider_id));
        }
        if resume.is_none() && !is_chat {
            if let Err(error) = check_mode(&*provider, provider_id, config) {
                return failed(error);
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
        let at = now();
        let mut stored_config = Map::new();
        for key in CONFIG_KEYS {
            if let Some(v) = config.get(key) {
                stored_config.insert(key.into(), v.clone());
            }
        }
        if is_chat {
            chat::sanitize(&mut stored_config);
        } else {
            // A resumed conversation goes on in the mode its handle names.
            let resumed = resume.and_then(|h| h.pointer("/metadata/modeId"));
            if let Some(mode) = resumed.filter(|m| m.is_string()) {
                stored_config.entry("modeId").or_insert(mode.clone());
            }
            self.default_mode(provider_id, &mut stored_config);
        }
        self.pin_account(provider_id, &mut stored_config);
        if let Some(guest) = &self.guest {
            guest.settle(provider_id, &mut stored_config);
        }
        let stored_config = Value::Object(stored_config);
        if let Err(error) = self.check_config_model(provider_id, &stored_config) {
            return failed(error);
        }
        let session_id = resume
            .and_then(|h| h.get("sessionId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut record = Map::new();
        record.insert("id".into(), json!(id));
        record.insert("provider".into(), json!(provider_id));
        record.insert("cwd".into(), json!(cwd));
        if let Some(ws) = message.get("workspaceId").and_then(Value::as_str) {
            record.insert("workspaceId".into(), json!(ws));
        }
        record.insert("createdAt".into(), json!(at));
        record.insert("updatedAt".into(), json!(at));
        record.insert("lastActivityAt".into(), json!(at));
        record.insert("lastUserMessageAt".into(), Value::Null);
        let title = config.get("title").cloned().unwrap_or(Value::Null);
        record.insert("title".into(), title);
        // Named by its prompt until the generated title arrives.
        if resume.is_none() && auto_title::untitled(&record) {
            let prompt = message.get("initialPrompt").and_then(Value::as_str);
            if let Some(title) = prompt.and_then(auto_title::provisional_title) {
                record.insert("title".into(), json!(title));
                record.insert("provisionalTitle".into(), json!(title));
            }
        }
        record.insert(
            "labels".into(),
            message.get("labels").cloned().unwrap_or(json!({})),
        );
        record.insert("lastStatus".into(), json!("idle"));
        // A Hub execution's agent (`DaemonAgentOwner`), set by `hubexec`.
        if let Some(owner) = message.get("_owner").filter(|o| o.is_object()) {
            record.insert("owner".into(), owner.clone());
        }
        if let Some(mode) = stored_config.get("modeId") {
            record.insert("lastModeId".into(), mode.clone());
        }
        record.insert("config".into(), stored_config);
        let mut persistence = resume
            .cloned()
            .unwrap_or_else(|| json!({ "provider": provider_id, "sessionId": session_id }));
        let metadata = persistence
            .as_object_mut()
            .map(|p| p.entry("metadata").or_insert_with(|| json!({})));
        if let Some(Value::Object(metadata)) = metadata {
            metadata
                .entry("conversationId")
                .or_insert_with(|| json!(session_id));
            metadata.entry("cwd").or_insert_with(|| json!(cwd));
        }
        let assigns = self
            .provider(provider_id)
            .is_some_and(|p| p.assigns_session_id());
        // Marks the id as the provider's own (`TurnInput::resume_id`).
        if let Some(handle) = persistence
            .as_object_mut()
            .filter(|_| resume.is_some() && !assigns)
        {
            handle
                .entry("nativeHandle")
                .or_insert_with(|| json!(session_id));
        }
        record.insert(
            "persistence".into(),
            if assigns && resume.is_none() {
                Value::Null
            } else {
                persistence
            },
        );
        let mut agent = Agent::fresh(record);
        agent.env = message
            .get("env")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect();
        if message.get("autoArchive") == Some(&Value::Bool(true)) {
            agent.auto_archive = Some(
                message
                    .get("_createdWorktree")
                    .cloned()
                    .filter(|w| !w.is_null()),
            );
        }
        if resume.is_some() {
            self.hydrate(&mut agent);
        } else {
            agent.hydrated = true;
        }
        let timeline_size = agent.timeline.rows.len();
        {
            let mut state = self.state.lock().unwrap();
            self.persist(&agent);
            state.agents.insert(id.clone(), agent);
            self.publish(&mut state, &id);
        }
        let prompt = message
            .get("initialPrompt")
            .and_then(Value::as_str)
            .unwrap_or("");
        let has = |key: &str| {
            message
                .get(key)
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
        };
        if !prompt.trim().is_empty() || has("images") || has("attachments") {
            let client_message_id = message.get("clientMessageId").cloned();
            let mut send = json!({ "text": prompt });
            if let Some(images) = message.get("images") {
                send["images"] = images.clone();
            }
            if let Some(attachments) = message.get("attachments") {
                send["attachments"] = attachments.clone();
            }
            // For this first turn only.
            if let Some(schema) = message.get("outputSchema").filter(|s| s.is_object()) {
                send["outputSchema"] = schema.clone();
            }
            if let Some(mid) = client_message_id {
                send["messageId"] = mid;
            }
            if let Some(sender) = message.get(sender::KEY) {
                send[sender::KEY] = sender.clone();
            }
            if let Some(owner) = message.get(crate::identity::usage::OWNER_KEY) {
                send[crate::identity::usage::OWNER_KEY] = owner.clone();
            }
            // Node awaits the initial turn's start: a turn that cannot start fails the create.
            if let Err(error) = self.send(&id, &send) {
                return failed(error);
            }
        }
        // Taken after the initial prompt, so a background turn reports `running`.
        let snapshot = {
            let state = self.state.lock().unwrap();
            self.snapshot(&state.agents[&id])
        };
        if resume.is_some() {
            return json!({ "type": "status", "payload": {
                "status": "agent_resumed", "agentId": id, "requestId": request_id,
                "agent": snapshot, "timelineSize": timeline_size,
            }});
        }
        json!({ "type": "status", "payload": {
            "status": "agent_created", "agentId": id, "requestId": request_id, "agent": snapshot,
        }})
    }

    /// `fetch_agents_request`, and with `history` set `fetch_agent_history_request`
    /// (archived included by default, optional `search` over title, workspace, branch and project).
    /// `text` holds the sessions whose messages match the search (`searchText`).
    fn fetch_agents(
        &self,
        message: &Value,
        request_id: &str,
        history: bool,
        text: &HashMap<String, Vec<Value>>,
    ) -> Value {
        let registry = self.registry();
        let state = self.state.lock().unwrap();
        let filter = message.get("filter");
        let include_archived = filter
            .and_then(|f| f.get("includeArchived"))
            .and_then(Value::as_bool)
            .unwrap_or(history);
        let search = message
            .get("search")
            .and_then(Value::as_str)
            .and_then(name_search::Query::new);
        // An empty list does not filter.
        let one_of = |field: &str| -> Option<Vec<&str>> {
            let wanted = filter?.get(field)?.as_array()?.iter();
            let wanted: Vec<&str> = wanted
                .filter_map(Value::as_str)
                .filter(|v| !v.trim().is_empty())
                .collect();
            (!wanted.is_empty()).then_some(wanted)
        };
        let statuses = one_of("statuses");
        let project_keys = one_of("projectKeys");
        let option = |v: Option<&Value>| {
            let v = v.and_then(Value::as_str).map(str::trim);
            v.filter(|v| !v.is_empty()).map(str::to_owned)
        };
        // Null asks for the agents without one.
        let thinking = filter
            .and_then(|f| f.get("thinkingOptionId"))
            .map(|v| option(Some(v)));
        let active = !history && message.get("scope").and_then(Value::as_str) == Some("active");
        // Not in an archived workspace or project.
        let is_active = |a: &Agent| {
            a.record.get("archivedAt").is_none_or(Value::is_null)
                && a.str("workspaceId").is_none_or(|id| {
                    let workspace = registry.workspaces.iter().find(|w| w.workspace_id == id);
                    workspace.is_some_and(|w| {
                        let project = registry
                            .projects
                            .iter()
                            .find(|p| p.project_id == w.project_id);
                        w.archived_at.is_none() && project.is_some_and(|p| p.archived_at.is_none())
                    })
                })
        };
        let labels = filter
            .and_then(|f| f.get("labels"))
            .and_then(Value::as_object);
        let attention = filter
            .and_then(|f| f.get("requiresAttention"))
            .and_then(Value::as_bool);
        let in_text = |a: &Agent| a.str("id").and_then(|id| text.get(id));
        let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
        let invalid_cursor = |error: &str| {
            json!({ "type": "rpc_error", "payload": { "requestId": request_id,
                "requestType": kind, "error": error, "code": "invalid_cursor" } })
        };
        let sort = AGENTS_PAGER.sort(&message["sort"]);
        let cursor = message
            .pointer("/page/cursor")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty());
        if search.is_some() && cursor.is_some() {
            return invalid_cursor("A history search returns one ranked page; it has no cursor.");
        }
        let after = match cursor.map(|c| AGENTS_PAGER.decode(c, &sort)).transpose() {
            Ok(after) => after,
            Err(error) => return invalid_cursor(&error),
        };
        let mut list: Vec<(pager::Position, &Agent)> = state
            .agents
            .values()
            .filter(|a| a.record.get("internal") != Some(&json!(true)))
            .filter(|a| include_archived || a.record.get("archivedAt").map_or(true, Value::is_null))
            .filter(|a| statuses.as_ref().map_or(true, |s| s.contains(&a.status)))
            .filter(|a| {
                labels.map_or(true, |labels| {
                    labels
                        .iter()
                        .all(|(k, v)| a.record.get("labels").and_then(|l| l.get(k)) == Some(v))
                })
            })
            .filter(|a| {
                attention.map_or(true, |want| {
                    a.record
                        .get("requiresAttention")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                        == want
                })
            })
            .filter(|a| !active || is_active(a))
            .filter(|a| {
                thinking.as_ref().is_none_or(|wanted| {
                    let config = a.record.get("config");
                    option(config.and_then(|c| c.get("thinkingOptionId"))) == *wanted
                })
            })
            .map(|a| {
                let id = a.str("id").unwrap_or("");
                let at = pager::Position::new(id, &sort, |key| a.sort_value(key));
                (at, a)
            })
            .filter(|(at, _)| after.as_ref().is_none_or(|c| at.compare(c, &sort).is_gt()))
            .collect();
        list.sort_by(|(a, _), (b, _)| a.compare(b, &sort));
        // A sync reads the whole directory, whatever the page (`readAgentDirectorySync`).
        let limit = message
            .pointer("/page/limit")
            .and_then(Value::as_u64)
            .filter(|_| message.get("sync").is_none())
            .map_or(usize::MAX, |l| l as usize);
        // An agent whose workspace is gone is not listed, so it takes no place on the page.
        let placed = list.iter().filter_map(|(at, a)| {
            let project = Self::placement(a, &registry)?;
            let key = project["projectKey"].as_str().unwrap_or("");
            let wanted = project_keys.as_ref().is_none_or(|keys| keys.contains(&key));
            wanted.then_some((at, *a, project))
        });
        type Listed<'a> = (
            &'a pager::Position,
            &'a Agent,
            Value,
            Option<name_search::Found>,
        );
        let rows: Box<dyn Iterator<Item = Listed>> = match &search {
            None => Box::new(placed.map(|(at, a, project)| (at, a, project, None))),
            Some(query) => {
                let mut found: Vec<Listed> = placed
                    .filter_map(|(at, a, project)| {
                        let name = |v: &Value| v.as_str().unwrap_or("").to_owned();
                        // In the order they win a tie: a project's name is that of many.
                        let names = query.find(&[
                            ("workspace", &name(&project["workspaceName"])),
                            ("title", a.str("title").unwrap_or("")),
                            ("branch", &name(&project["checkout"]["currentBranch"])),
                            ("project", &name(&project["projectName"])),
                        ]);
                        let matches = names.is_some() || in_text(a).is_some();
                        matches.then_some((at, a, project, names))
                    })
                    .collect();
                // Best first; those with a match only in their messages after them.
                found.sort_by_key(|(.., names)| names.as_ref().map_or(usize::MAX, |n| n.score));
                Box::new(found.into_iter())
            }
        };
        let mut has_more = false;
        let mut last = None;
        let mut entries: Vec<Value> = Vec::new();
        for (at, a, project, names) in rows {
            if entries.len() == limit {
                has_more = true;
                break;
            }
            let mut entry = json!({ "agent": self.snapshot(a), "project": project });
            if let Some(names) = names {
                entry["searchScore"] = json!(names.score);
                entry["searchMatches"] = json!(names.matches);
            }
            if search.is_some() {
                if let Some(matches) = in_text(a) {
                    entry["textMatches"] = json!(matches);
                }
            }
            entries.push(entry);
            last = Some(at);
        }
        // A search is one page: what it leaves out is reported as `searchTruncated`.
        let more_pages = has_more && search.is_none();
        let next = last.filter(|_| more_pages).map(|at| at.encode(&sort));
        let page_info = json!({ "nextCursor": next, "prevCursor": cursor, "hasMore": more_pages });
        if history {
            let mut payload = json!({
                "requestId": request_id, "entries": entries, "pageInfo": page_info,
            });
            if search.is_some() && has_more {
                payload["searchTruncated"] = json!(true);
            }
            return json!({ "type": "fetch_agent_history_response", "payload": payload });
        }
        let mut payload = json!({
            "requestId": request_id,
            "subscriptionId": message.pointer("/subscribe/subscriptionId").cloned().unwrap_or(Value::Null),
            "entries": entries,
            "pageInfo": page_info,
        });
        if message.get("sync").is_some() {
            payload["sync"] = json!({
                "generation": self.generation, "headSeq": state.sync_seq,
                "mode": "snapshot", "removals": [],
            });
        }
        json!({ "type": "fetch_agents_response", "payload": payload })
    }

    /// `handleAgentConfigApplyRequest`: model, then mode, then thinking, then each feature; an
    /// omitted field is left alone. Not a transaction: a rejected feature stops the rest and the
    /// steps before it stay applied (and are published), as in Node.
    /// `buildTimelinePromptIndex`: each user message's seq, time and a 120-char preview.
    fn list_prompts(&self, request_id: &str, key: &str) -> Value {
        let mut state = self.state.lock().unwrap();
        let payload = match Self::resolve(&state, key) {
            Ok(id) => {
                let agent = state.agents.get_mut(&id).unwrap();
                self.hydrate(agent);
                let prompts: Vec<Value> = agent
                    .timeline
                    .rows
                    .iter()
                    .filter(|r| r.item.get("type").and_then(Value::as_str) == Some("user_message"))
                    .map(|r| {
                        let text = r.item.get("text").and_then(Value::as_str).unwrap_or("");
                        json!({ "seq": r.seq, "timestamp": r.timestamp,
                            "preview": prompt_preview(text) })
                    })
                    .collect();
                json!({ "requestId": request_id, "agentId": id,
                    "epoch": agent.timeline.epoch, "prompts": prompts, "error": null })
            }
            Err(e) => json!({ "requestId": request_id, "agentId": key, "epoch": "",
                "prompts": [], "error": err_text(e) }),
        };
        json!({ "type": "agent.timeline.list_prompts.response", "payload": payload })
    }

    fn config_apply(&self, message: &Value, request_id: &str, key: &str) -> Value {
        let config = message.get("config").cloned().unwrap_or_else(|| json!({}));
        let mut failure: Option<String> = None;
        let result = self.mutate(key, |agent| {
            if let Some(model) = config.get("modelId") {
                self.check_new_model(agent, model)?;
            }
            if let Some(effort) = config.get("thinkingOptionId") {
                self.check_guest_effort(agent, effort)?;
            }
            if let Some(mode) = config.get("modeId") {
                agent.note_mode_before_plan(mode);
            }
            let provider = self.provider_of(agent);
            let stored = agent.record.entry("config").or_insert_with(|| json!({}));
            if !stored.is_object() {
                *stored = json!({});
            }
            let set = |stored: &mut Value, field: &str, value: &Value| {
                let obj = stored.as_object_mut().expect("checked above");
                if value.is_null() {
                    obj.remove(field);
                } else {
                    obj.insert(field.into(), value.clone());
                }
            };
            for (from, to) in [
                ("modelId", "model"),
                ("modeId", "modeId"),
                ("thinkingOptionId", "thinkingOptionId"),
            ] {
                if let Some(value) = config.get(from) {
                    set(stored, to, value);
                }
            }
            if let Some(features) = config.get("featureValues").and_then(Value::as_object) {
                // All of them or none: one refused feature leaves the others as they were.
                let mut next = stored.clone();
                for (feature, value) in features {
                    if let Some(p) = &provider {
                        if let Err(e) = p.check_feature(&next, feature, value) {
                            failure = Some(e);
                            return Ok(());
                        }
                    }
                    let values = next
                        .as_object_mut()
                        .expect("checked above")
                        .entry("featureValues")
                        .or_insert_with(|| json!({}));
                    if !values.is_object() {
                        *values = json!({});
                    }
                    values[feature.as_str()] = value.clone();
                }
                *stored = next;
            }
            Ok(())
        });
        let result = match (result, failure) {
            (Ok(_), Some(e)) => Err(e),
            (r, _) => r,
        };
        let mut out = action_response("agent.config.apply.response", request_id, key, result);
        if out["payload"]["accepted"] == true {
            out["payload"]["notice"] = Value::Null;
        }
        out
    }

    /// `handleAgentForkContextRequest`: the agent's chat so far (or up to a boundary) as a text
    /// attachment for a new agent (`buildAgentForkContextAttachment`).
    fn fork_context(&self, message: &Value, request_id: &str) -> Value {
        let key = message.get("agentId").and_then(Value::as_str).unwrap_or("");
        let cursor = message.get("boundaryCursor").filter(|c| c.is_object());
        let message_id = message
            .get("boundaryMessageId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let respond = |result: Result<(Value, usize, Value, Value), String>| {
            let payload = match result {
                Ok((attachment, count, cursor, message_id)) => json!({
                    "requestId": request_id, "agentId": key, "attachment": attachment,
                    "itemCount": count, "boundaryCursor": cursor,
                    "boundaryMessageId": message_id, "error": null,
                }),
                Err(error) => json!({
                    "requestId": request_id, "agentId": key, "attachment": null, "itemCount": 0,
                    "boundaryCursor": message.get("boundaryCursor").cloned().unwrap_or(Value::Null),
                    "boundaryMessageId": message.get("boundaryMessageId").cloned().unwrap_or(Value::Null),
                    "error": error,
                }),
            };
            json!({ "type": "agent.fork_context.response", "payload": payload })
        };
        let mut state = self.state.lock().unwrap();
        let id = match Self::resolve(&state, key) {
            Ok(id) => id,
            Err(e) => return respond(Err(e)),
        };
        self.hydrate(state.agents.get_mut(&id).unwrap());
        let agent = &state.agents[&id];
        let rows = &agent.timeline.rows;
        let selected = if cursor.is_none() && message_id.is_none() {
            &rows[..]
        } else {
            let unavailable = if cursor.is_some() {
                "Selected timeline position is no longer available."
            } else {
                "Selected assistant message is no longer available."
            };
            if let Some(c) = cursor {
                if c.get("epoch").and_then(Value::as_str) != Some(agent.timeline.epoch.as_str()) {
                    return respond(Err(unavailable.into()));
                }
            }
            let index = match cursor {
                Some(c) => {
                    let seq = c.get("seq").and_then(Value::as_i64);
                    rows.iter().position(|r| Some(r.seq) == seq)
                }
                None => rows.iter().rposition(|r| {
                    r.item.get("type").and_then(Value::as_str) == Some("assistant_message")
                        && r.item.get("messageId").and_then(Value::as_str) == message_id
                }),
            };
            match index {
                Some(i) => &rows[..=i],
                None => return respond(Err(unavailable.into())),
            }
        };
        let items: Vec<Value> = projection::projected(selected)
            .into_iter()
            .map(|e| e.item)
            .collect();
        let body = crate::mcp::activity::fork_context_body(&items);
        let snapshot = self.snapshot(agent);
        let mut header = vec![format!(
            "Chat history from a previous {} agent.",
            crate::branding::NAME
        )];
        let trimmed = |v: Option<&str>| {
            v.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        if let Some(title) = trimmed(snapshot.get("title").and_then(Value::as_str)) {
            header.push(format!("Source agent: {title}"));
        }
        if let Some(cwd) = trimmed(agent.str("cwd")) {
            header.push(format!("Source directory: {cwd}"));
        }
        let text = format!(
            "<chat-history-summary>\n{}\n\n{body}\n</chat-history-summary>",
            header.join("\n")
        );
        let attachment = json!({
            "type": "text", "mimeType": "text/plain", "contextKind": "chat_history",
            "title": "Chat history", "text": text,
        });
        respond(Ok((
            attachment,
            items.len(),
            cursor.cloned().unwrap_or(Value::Null),
            message_id.map_or(Value::Null, |m| json!(m)),
        )))
    }

    fn fetch_timeline(&self, message: &Value, request_id: &str) -> Value {
        let mut state = self.state.lock().unwrap();
        let key = message.get("agentId").and_then(Value::as_str).unwrap_or("");
        let projection = message
            .get("projection")
            .and_then(Value::as_str)
            .unwrap_or("projected");
        let direction = message
            .get("direction")
            .and_then(Value::as_str)
            .unwrap_or("tail");
        let error_reply = |e: String| {
            json!({ "type": "fetch_agent_timeline_response", "payload": {
                "requestId": request_id, "agentId": key, "agent": null, "direction": direction,
                "projection": projection, "epoch": "", "reset": false, "staleCursor": false,
                "gap": false, "window": { "minSeq": 0, "maxSeq": 0, "nextSeq": 0 },
                "startCursor": null, "endCursor": null, "hasOlder": false, "hasNewer": false,
                "entries": [], "error": e,
            }})
        };
        let id = match Self::resolve(&state, key) {
            Ok(id) => id,
            Err(e) => return error_reply(e),
        };
        self.hydrate(state.agents.get_mut(&id).unwrap());
        let agent = &state.agents[&id];
        let options = timeline::FetchOptions {
            direction: serde_json::from_value(json!(direction)).ok(),
            cursor: message
                .get("cursor")
                .and_then(|c| serde_json::from_value(c.clone()).ok()),
            limit: message.get("limit").and_then(Value::as_f64),
        };
        let result = agent.timeline.fetch(&options);
        let provider = agent.str("provider").unwrap_or("");
        let cursor = |seq: i64| json!({ "epoch": result.epoch, "seq": seq });
        // Node's `selectTimelineProjection`: canonical rows as fetched; the projected
        // view is paged by projected entries, from the whole timeline when the
        // fetched rows would cut a tool lifecycle or a merged text run.
        let call_id = message.get("callId").and_then(Value::as_str);
        let page = if let Some(call_id) = call_id {
            let entries: Vec<_> = projection::tool_call(&agent.timeline.rows, call_id)
                .into_iter()
                .collect();
            projection::Page {
                start_seq: entries.first().map(|e| e.seq_start),
                end_seq: entries.last().map(|e| e.seq_end),
                entries,
                ..Default::default()
            }
        } else if projection == "canonical" {
            let entries = projection::canonical(&result.rows);
            projection::Page {
                start_seq: entries.first().map(|e| e.seq_start),
                end_seq: entries.last().map(|e| e.seq_end),
                has_older: result.has_older,
                has_newer: result.has_newer,
                entries,
            }
        } else {
            let page_limit = match options.limit {
                Some(l) => l.max(0.0).floor() as usize,
                None if direction == "after" => 0,
                None => 200,
            };
            // The whole timeline is read in place: copying it holds every agent up.
            let rows = if projection::needs_full_timeline(
                &result.rows,
                result.has_older,
                result.has_newer,
                page_limit,
            ) {
                &agent.timeline.rows
            } else {
                &result.rows
            };
            let mut page = projection::select_page(
                rows,
                (result.window.min_seq, result.window.max_seq),
                if result.reset { "tail" } else { direction },
                options.cursor.as_ref().map(|c| c.seq),
                page_limit,
            );
            page.has_older |= page.start_seq.is_some_and(|s| s > result.window.min_seq);
            page
        };
        let preview = message.get("previewToolOutput") == Some(&Value::Bool(true));
        let entry_payload = |e: &projection::Entry| {
            let mut out = e.to_payload(provider);
            if preview {
                item_limit::preview(&mut out["item"]);
            }
            out
        };
        let mut payload = json!({
            "requestId": request_id, "agentId": id, "agent": self.snapshot(agent),
            "direction": direction, "projection": projection, "epoch": result.epoch,
            "reset": result.reset, "staleCursor": result.stale_cursor, "gap": result.gap,
            "window": result.window,
            "startCursor": page.start_seq.map(cursor),
            "endCursor": page.end_seq.map(cursor),
            "hasOlder": page.has_older, "hasNewer": page.has_newer,
            "entries": page.entries.iter().map(entry_payload).collect::<Vec<_>>(),
            "error": null,
        });
        if let Some(merge) = message.get("mergeWindow") {
            payload["mergeWindow"] = merge.clone();
        }
        json!({ "type": "fetch_agent_timeline_response", "payload": payload })
    }

    /// Queues a prompt. An idle agent starts a turn now; a running one is
    /// interrupted and the prompt runs next (the continuation queue).
    fn send(self: &Arc<Self>, key: &str, message: &Value) -> Result<String, String> {
        if message.get("unarchive") != Some(&Value::Bool(false)) {
            self.unarchive_for_prompt(key)?;
        }
        self.send_with(key, message, true, true)
    }

    /// `sendPromptToAgent` reopens an archived agent before it sends. Notices from the
    /// daemon itself skip this, so they never bring one back.
    fn unarchive_for_prompt(&self, key: &str) -> Result<(), String> {
        let archived = |a: &Agent| a.record.get("archivedAt").is_some_and(|v| !v.is_null());
        {
            let state = self.state.lock().unwrap();
            let id = Self::resolve(&state, key)?;
            if !archived(&state.agents[&id]) {
                return Ok(());
            }
        }
        self.mutate(key, |agent| {
            agent.record.insert("archivedAt".into(), Value::Null);
            Self::unarchive_native(agent);
            Ok(())
        })
        .map(|_| ())
    }

    /// [`Self::send`] for a prompt no user typed (finish notices, restart continuations,
    /// agent tools): the user's pending questions and approvals stay open. With `interrupt`
    /// false a running turn is never cut short: a prompt that cannot be steered into it
    /// runs after it.
    fn send_system(
        self: &Arc<Self>,
        key: &str,
        text: &str,
        interrupt: bool,
    ) -> Result<String, String> {
        self.send_with(key, &json!({ "text": text }), interrupt, false)
    }

    fn send_with(
        self: &Arc<Self>,
        key: &str,
        message: &Value,
        interrupt: bool,
        from_user: bool,
    ) -> Result<String, String> {
        let text = message
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut state = self.state.lock().unwrap();
        let id = Self::resolve(&state, key)?;
        // From another agent: framed as its message, never as the user's own input (Node
        // frameAgentMessagePrompt). The sender may live on another daemon, so an unknown ID
        // is still framed, without a title.
        let sender_agent = match message.get("senderAgentId").and_then(Value::as_str) {
            Some(raw) => {
                let sender = raw.trim();
                if sender.is_empty() {
                    return Err("The sending agent's ID is empty".into());
                }
                let title = state
                    .agents
                    .get(sender)
                    .and_then(|a| a.str("title").map(str::to_owned));
                Some((sender.to_string(), title))
            }
            None => None,
        };
        // `!cmd` from the user: run beside the agent, whatever it is doing.
        let shell = shell_escape::command(message).filter(|_| from_user && sender_agent.is_none());
        // A message to a person, not the agent: shown, and held for the next real prompt.
        let note = held_note::is_note(message) && from_user && sender_agent.is_none();
        let agent = state.agents.get_mut(&id).unwrap();
        if agent.record.get("archivedAt").is_some_and(|v| !v.is_null()) {
            return Err("Agent is archived".into());
        }
        let Some(provider) = self.provider_of(agent) else {
            return Err(format!(
                "Provider {} is not available",
                agent.str("provider").unwrap_or("")
            ));
        };
        if let Some(error) = provider.start_error(&agent.record) {
            return Err(error);
        }
        // A clean cut is replacing the conversation: the message goes to the new one.
        if let Some(cutting) = agent.cutting.as_mut().filter(|_| shell.is_none()) {
            cutting.hold(message.clone(), from_user);
            return Ok(id);
        }
        // So does a command the provider can run while its turn goes on (`tryRunOutOfBand`).
        let attached = ["images", "attachments"].iter().any(|key| {
            let list = message.get(*key).and_then(Value::as_array);
            list.is_some_and(|a| !a.is_empty())
        });
        let aside = (agent.status == "running"
            && shell.is_none()
            && !note
            && sender_agent.is_none()
            && !attached)
            .then(|| provider.out_of_band(&id, &text))
            .flatten();
        let beside = shell.is_some() || note || aside.is_some();
        if !beside
            && interrupt
            && agent.status == "running"
            && !self.acknowledges_interrupt(agent, &id)
        {
            return Err(format!(
                "Cannot replace agent {id} because its active run cancellation was not acknowledged"
            ));
        }
        self.hydrate(agent);
        let text = match &sender_agent {
            Some((sender, title)) => agent_message::format_envelope(
                sender,
                title.as_deref(),
                &text,
                crate::branding::CLI_NAME,
                agent.status == "running"
                    && message.get("activeTurnBehavior").and_then(Value::as_str)
                        == Some("interrupt"),
            ),
            None => text,
        };
        // First user prompt of an untitled session: title it in the background.
        if agent
            .record
            .get("lastUserMessageAt")
            .is_none_or(Value::is_null)
            && sender_agent.is_none()
            && !beside
            && agent.record.get("internal") != Some(&json!(true))
            && auto_title::untitled(&agent.record)
            && !text.trim().is_empty()
        {
            self.spawn_auto_title(
                id.clone(),
                agent.str("provider").unwrap_or("").to_string(),
                agent.str("cwd").unwrap_or("").to_string(),
                agent.config_str("model").map(str::to_owned),
                agent.config_str("providerAccountId").map(str::to_owned),
                text.clone(),
            );
        }
        let opens_side_chat = !beside
            && side_chat::parent_of(&agent.record).is_some()
            && agent
                .record
                .get("lastUserMessageAt")
                .is_none_or(Value::is_null);
        // The first prompt after a clean cut carries the summary to the provider.
        let summary = pending_clean_cut_summary(&agent.timeline.rows)
            .filter(|_| cut_is_unsent(&agent.record))
            .or_else(|| unsent_cut_summary(&agent.record, &agent.timeline.rows));
        let held = agent.record.remove(HELD_SUMMARY);
        let mut summary = summary.or_else(|| held?.as_str().map(str::to_owned));
        let at = now();
        // The first real prompt still titles the session and takes a cut's summary along.
        if shell.is_none() && !note {
            agent.record.insert("lastUserMessageAt".into(), json!(at));
            // `/clear` empties the provider's context too (`resetUsageOnClear`).
            if text.trim() == "/clear" {
                reset_usage(&mut agent.record);
                summary = None;
            }
        }
        // A slash command must stay first in its prompt, so the summary waits for the one after.
        if beside || is_slash_command(&text) {
            if let Some(summary) = summary.take() {
                agent.record.insert(HELD_SUMMARY.into(), json!(summary));
            }
        }
        agent.record.insert("lastActivityAt".into(), json!(at));
        agent.record.insert("updatedAt".into(), json!(at));
        let images = self.save_images(message.get("images"));
        // Minted when the client sent none, so the provider's echo finds this row.
        let message_id = message
            .get("messageId")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut item = json!({ "type": "user_message", "text": text,
            "messageId": message_id, "clientMessageId": message_id });
        if let Some(sender) = message.get(sender::KEY).filter(|s| s.is_object()) {
            item["sender"] = sender.clone();
        }
        // Phase 4 usage: the last sender owns what follows; a second person makes it shared.
        if let Some(owner) = message
            .get(crate::identity::usage::OWNER_KEY)
            .and_then(Value::as_str)
            .filter(|_| !note)
        {
            let mut people: Vec<Value> = agent
                .record
                .get("usagePeople")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if !people.iter().any(|p| p == owner) {
                people.push(json!(owner));
            }
            agent
                .record
                .insert("usagePeople".into(), Value::Array(people));
            agent.record.insert("usageOwner".into(), json!(owner));
        }
        let saved: Vec<Value> = images
            .iter()
            .filter_map(|i| {
                i.path
                    .as_ref()
                    .map(|p| json!({ "path": p, "mimeType": i.mime_type }))
            })
            .collect();
        if !saved.is_empty() {
            item["images"] = Value::Array(saved);
        }
        let files = uploaded_file_names(message);
        if !files.is_empty() {
            item["files"] = Value::Array(files);
        }
        if note {
            item[held_note::KEY] = json!(true);
        }
        let row_turn = agent.active_turn.as_ref().map(|t| t.0.clone());
        let shown = item.clone();
        let event = self.append_row(agent, &id, item, row_turn);
        self.emit(&id, EventKind::Stream, event);
        if note {
            let said = crate::workspaces::auto_name::prompt_with_attachments(
                &text,
                message.get("attachments"),
            );
            held_note::hold(
                &mut agent.record,
                shown.get("sender"),
                &said,
                shown.get("images"),
            );
            self.sent.record_note(&id, &shown, &at);
        }
        if beside {
            let cwd = agent.str("cwd").unwrap_or("").to_string();
            self.persist(agent);
            self.publish(&mut state, &id);
            drop(state);
            if let Some(command) = shell {
                tokio::spawn(self.clone().shell_escape(id.clone(), command, cwd));
            } else if let Some(events) = aside {
                tokio::spawn(self.clone().show_aside(id.clone(), events));
            }
            return Ok(id);
        }
        let prompt = agent
            .shell
            .take(crate::workspaces::auto_name::prompt_with_attachments(
                &text,
                message.get("attachments"),
            ));
        // As with the output, a slash command goes alone and the notes wait.
        let (prompt, images) = match is_slash_command(&prompt) {
            true => (prompt, images),
            false => held_note::take(&mut agent.record, prompt, images),
        };
        let prompt = if opens_side_chat {
            side_chat::first_prompt(&prompt, agent.side_context.take().as_deref())
        } else {
            prompt
        };
        self.sent.record(&id, &prompt, &shown);
        if prompt != text {
            agent
                .attached_prompts
                .push_back((message_id.clone(), prompt.clone()));
            // Not every provider echoes prompts.
            if agent.attached_prompts.len() > 8 {
                agent.attached_prompts.pop_front();
            }
        }
        agent.queue.push_back(Queued {
            text: match summary {
                Some(summary) => prepend_clean_cut_summary(&prompt, &summary),
                None => prompt,
            },
            images,
            message_id: Some(message_id),
            output_schema: message.get("outputSchema").cloned(),
        });
        let running = agent.status == "running";
        // Steer by default, as Node does: an interrupt cancels the turn and its
        // background subagents. A provider that cannot steer is interrupted.
        let steer = running
            && message.get("activeTurnBehavior").and_then(Value::as_str) != Some("interrupt")
            && agent.cancel.is_some()
            && self
                .provider(agent.str("provider").unwrap_or(""))
                .is_some_and(|p| p.supports_steer());
        // Answering a prompt clears the prompts it supersedes; a steered one
        // denies them with its reason, as Node does.
        let answer = steer.then(|| json!({ "behavior": "deny", "message": STEER_DENIAL }));
        // Only the user's own message answers the user's pending question or approval.
        let answers = from_user && sender_agent.is_none();
        if answers {
            self.clear_permissions(agent, &id, false, answer);
        }
        if steer {
            let queued = agent.queue.pop_back().expect("just queued");
            let stops = agent.stops;
            self.persist(agent);
            self.publish(&mut state, &id);
            drop(state);
            let hub = self.clone();
            let steered = id.clone();
            tokio::spawn(
                async move { hub.steer(&steered, queued, answers, interrupt, stops).await },
            );
            return Ok(id);
        }
        if !running {
            Self::begin_turn(agent);
        } else if interrupt {
            if let Some(cancel) = &agent.cancel {
                let _ = cancel.send(true);
            }
        }
        self.persist(agent);
        self.publish(&mut state, &id);
        drop(state);
        if !running {
            let hub = self.clone();
            let id = id.clone();
            tokio::spawn(async move { hub.response_loop(id).await });
        }
        Ok(id)
    }

    /// Shows what a command that ran beside the agent's turn has to say.
    async fn show_aside(self: Arc<Self>, id: String, events: provider::BoxHistory) {
        let events = events.await.unwrap_or_else(|error| {
            let item = json!({ "type": "assistant_message", "text": format!("[Error] {error}") });
            vec![json!({ "type": "timeline", "item": item })]
        });
        for event in events {
            self.apply_stream(&id, "", event);
        }
    }

    /// Delivers a prompt into the running turn; when the provider cannot take it, queues it,
    /// ending the turn with `interrupt` (or starts a new turn if the old one ended).
    /// `answers`: the prompt answers the turn's open permission prompts. `stops`: the agent's
    /// count when it was sent.
    async fn steer(
        self: &Arc<Self>,
        id: &str,
        queued: Queued,
        answers: bool,
        interrupt: bool,
        stops: u32,
    ) {
        let provider = {
            let state = self.state.lock().unwrap();
            state.agents.get(id).and_then(|a| self.provider_of(a))
        };
        let Some(provider) = provider else { return };
        let accepted = provider
            .steer(
                id,
                queued.text.clone(),
                queued.images.clone(),
                queued.message_id.clone(),
                answers,
            )
            .await
            .unwrap_or_else(|error| {
                tracing::debug!(agent = %id, %error, "steer not delivered");
                false
            });
        if accepted {
            return;
        }
        let start = {
            let mut state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get_mut(id) else {
                return;
            };
            if agent.stops != stops {
                // Stopped meanwhile: it must not run now.
                let item = json!({ "type": "error", "message": NOT_DELIVERED });
                let frame = self.append_row(agent, id, item, None);
                self.emit(id, EventKind::Stream, frame);
                return;
            }
            agent.queue.push_back(queued);
            if agent.status == "running" {
                if let Some(cancel) = agent.cancel.as_ref().filter(|_| interrupt) {
                    let _ = cancel.send(true);
                }
                false
            } else {
                Self::begin_turn(agent);
                self.persist(agent);
                self.publish(&mut state, id);
                true
            }
        };
        if start {
            self.clone().response_loop(id.to_string()).await;
        }
    }

    /// False when the agent's provider refuses to interrupt its running turn.
    fn acknowledges_interrupt(&self, agent: &Agent, id: &str) -> bool {
        self.provider_of(agent)
            .is_none_or(|p| p.acknowledges_interrupt(id))
    }

    fn begin_turn(agent: &mut Agent) {
        agent.status = "running";
        // Any new turn takes over from the one a restart cut off.
        agent.record.remove("interruptedTurn");
        agent.active_turn = Some((format!("turn-{}", uuid::Uuid::new_v4()), now()));
        agent.record.insert("lastError".into(), Value::Null);
        agent.record.remove("lastError");
        agent
            .record
            .insert("requiresAttention".into(), json!(false));
        agent.turn_text.clear();
        agent.reply = Default::default();
        if let Some(pending) = agent.auto_resume.take() {
            pending.timer.abort();
        }
        Self::arm_cancel(agent);
    }

    fn arm_cancel(agent: &mut Agent) {
        let (tx, rx) = watch::channel(false);
        agent.cancel = Some(tx);
        agent.cancel_rx = Some(rx);
    }

    /// Appends a timeline row and returns its `agent_stream` message.
    fn append_row(
        &self,
        agent: &mut Agent,
        id: &str,
        item: Value,
        turn_id: Option<String>,
    ) -> Value {
        let item = item_limit::limit(item);
        let seq = agent.timeline.next_seq;
        let timestamp = now();
        agent.timeline.rows.push(timeline::Row {
            seq,
            timestamp: timestamp.clone(),
            item: item.clone(),
            turn_id: turn_id.clone(),
            provider_message_id: None,
        });
        agent.timeline.next_seq += 1;
        let mut event =
            json!({ "type": "timeline", "provider": agent.str("provider"), "item": item });
        if let Some(t) = turn_id {
            event["turnId"] = json!(t);
        }
        json!({ "type": "agent_stream", "payload": {
            "agentId": id, "event": event, "timestamp": timestamp,
            "seq": seq, "epoch": agent.timeline.epoch,
        }})
    }

    /// Runs queued prompts one turn at a time until the queue is empty.
    async fn response_loop(self: Arc<Self>, id: String) {
        loop {
            let started = {
                let mut state = self.state.lock().unwrap();
                let Some(agent) = state.agents.get_mut(&id) else {
                    return;
                };
                let Some(Queued {
                    text: prompt,
                    images,
                    message_id,
                    output_schema,
                }) = agent.queue.pop_front()
                else {
                    // Canceled before the provider started: settle the turn.
                    let admitted = agent.status == "running";
                    drop(state);
                    if admitted {
                        let canceled = json!({ "type": "turn_canceled", "reason": "interrupted" });
                        self.finish(&id, "", Some(canceled));
                    }
                    return;
                };
                if agent.status != "running" {
                    Self::begin_turn(agent);
                }
                if agent.cancel_rx.is_none() {
                    Self::arm_cancel(agent);
                }
                let cancel_rx = agent.cancel_rx.take().unwrap();
                // Sessions from before accounts were pinned.
                if self.pin_agent_account(agent) {
                    self.persist(agent);
                }
                let provider = self.provider_of(agent);
                // Only a new process gets a change: Claude starts again when its environment
                // differs, and would lose what still runs in the background.
                if !agent.process_live {
                    agent.plugin_env = self.plugin_env_for(&agent.record);
                }
                let input = TurnInput {
                    prompt,
                    images,
                    message_id,
                    output_schema,
                    ..self.launch_input(agent, &id)
                };
                let turn = agent.active_turn.clone().map(|t| t.0).unwrap_or_default();
                let went_live = provider.is_some() && !agent.process_live;
                if provider.is_some() {
                    self.note_process_live(agent);
                }
                self.publish(&mut state, &id);
                (provider, input, cancel_rx, turn, went_live)
            };
            let (provider, mut input, cancel_rx, turn_id, went_live) = started;
            let Some(provider) = provider else {
                self.fail_turn(&id, &turn_id, "Provider is not available");
                return;
            };
            let allowed = self.check_launch_model(provider.id(), &input).await;
            let ready = async {
                allowed?;
                // An archived conversation may not be resumed.
                self.restore_native(&id).await?;
                self.prepare_launch(&*provider, &mut input).await
            };
            let ready = ready.await;
            if let Err(error) = ready {
                if self.fail_turn(&id, &turn_id, &error) {
                    continue;
                }
                return;
            }
            if went_live {
                self.check_process_threshold();
            }
            let (tx, mut rx) = mpsc::channel::<ProviderEvent>(64);
            let mut start = Some((tx, cancel_rx));
            let task = loop {
                if let Some(task) = self.start_turn(&id, &*provider, &mut input, &mut start) {
                    break Ok(task);
                }
                if let Err(error) = self.check_launch_model(provider.id(), &input).await {
                    break Err(error);
                }
            };
            let task = match task {
                Ok(task) => task,
                Err(error) => {
                    if self.fail_turn(&id, &turn_id, &error) {
                        continue;
                    }
                    return;
                }
            };
            let terminal = self.relay_turn(&id, &turn_id, &mut rx).await;
            let _ = task.await;
            // With nothing queued the agent is idle, or already in a turn its session opened
            // by itself: that one is not this loop's to settle.
            if !self.finish(&id, &turn_id, terminal) {
                return;
            }
        }
    }

    /// Starts a prepared turn, with the settings as they are now: they may have changed while it
    /// was prepared. The lock orders that with [`Provider::configure`], which comes after a
    /// change is stored. None when the model changed, which has to be checked again.
    fn start_turn(
        &self,
        id: &str,
        provider: &dyn Provider,
        input: &mut TurnInput,
        start: &mut Option<(mpsc::Sender<ProviderEvent>, watch::Receiver<bool>)>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let mut state = self.state.lock().unwrap();
        if let Some(agent) = state.agents.get_mut(id) {
            self.settle_guest_agent(agent);
            let stored = agent.record.get("config");
            let keep = |input: &mut TurnInput, key: &str| {
                let value = stored.and_then(|c| c.get(key)).cloned();
                if let Some(config) = input.config.as_object_mut() {
                    match value {
                        Some(value) => config.insert(key.into(), value),
                        None => config.remove(key),
                    };
                }
            };
            if agent.config_str("model") != input.model.as_deref() {
                input.model = agent.config_str("model").map(str::to_owned);
                keep(input, "model");
                return None;
            }
            input.thinking_option_id = agent.config_str("thinkingOptionId").map(str::to_owned);
            keep(input, "thinkingOptionId");
            if !chat::is_chat(&self.home, &input.cwd) {
                input.mode_id = agent.config_str("modeId").map(str::to_owned);
                input.mode_before_plan = agent.mode_before_plan.clone();
                keep(input, "modeId");
            }
        }
        let (tx, cancel) = start.take()?;
        Some(tokio::spawn(provider.run_turn(input.clone(), tx, cancel)))
    }

    /// Ends a turn that could not start. True when queued prompts remain.
    fn fail_turn(self: &Arc<Self>, id: &str, turn_id: &str, error: &str) -> bool {
        let failure = json!({ "type": "turn_failed", "error": error });
        self.apply_stream(id, turn_id, failure.clone());
        self.finish(id, turn_id, Some(failure))
    }

    /// Applies a turn's events until its stream ends; returns the terminal event.
    async fn relay_turn(
        &self,
        id: &str,
        turn_id: &str,
        rx: &mut mpsc::Receiver<ProviderEvent>,
    ) -> Option<Value> {
        let mut terminal: Option<Value> = None;
        let mut text = coalesce::TextCoalescer::default();
        loop {
            let received = match text.due() {
                Some(due) => match tokio::time::timeout_at(due, rx.recv()).await {
                    Ok(received) => received,
                    Err(_) => {
                        if let Some(event) = text.take(tokio::time::Instant::now()) {
                            self.apply_stream(id, turn_id, event);
                        }
                        continue;
                    }
                },
                None => rx.recv().await,
            };
            if !matches!(received, Some(ProviderEvent::Stream(_))) {
                if let Some(event) = text.take(tokio::time::Instant::now()) {
                    self.apply_stream(id, turn_id, event);
                }
            }
            let Some(event) = received else { break };
            match event {
                ProviderEvent::Stream(event) => {
                    let event = self.explain_guest_failure(id, event);
                    if provider::is_terminal(&event) {
                        terminal = Some(event.clone());
                    }
                    for event in text.push(event, tokio::time::Instant::now()) {
                        self.apply_stream(id, turn_id, event);
                    }
                }
                ProviderEvent::Permission { request, reply } => {
                    self.add_permission(id, turn_id, request, Some(reply), None);
                }
                ProviderEvent::DeferredPermission {
                    request,
                    follow_up,
                    on_deny,
                } => {
                    let deferred = Some((follow_up, on_deny));
                    self.add_permission(id, turn_id, request, None, deferred);
                }
            }
        }
        terminal
    }

    fn apply_stream(&self, id: &str, turn_id: &str, mut event: Value) {
        let mut state = self.state.lock().unwrap();
        if event.get("type").and_then(Value::as_str) == Some("provider_subagent") {
            let provider = event
                .get("provider")
                .cloned()
                .unwrap_or_else(|| json!(state.agents.get(id).and_then(|a| a.str("provider"))));
            let update = Self::apply_subagent(
                &mut state,
                id,
                &provider,
                event.get("event").unwrap_or(&Value::Null),
            );
            if let Some(payload) = update {
                self.emit(
                    id,
                    EventKind::Subagents,
                    json!({ "type": "agent.provider_subagents.update", "payload": payload }),
                );
            }
            self.note_subagent(&mut state, id, event.get("event").unwrap_or(&Value::Null));
            return;
        }
        // For the daemon only: clients read the agent's `backgroundWork`.
        if event.get("type").and_then(Value::as_str) == Some("background_tasks") {
            return self.note_background_tasks(&mut state, id, &event);
        }
        let Some(agent) = state.agents.get_mut(id) else {
            return;
        };
        let in_turn = !turn_id.is_empty();
        if in_turn {
            event["turnId"] = json!(turn_id);
        }
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        match kind.as_str() {
            "timeline" => {
                let item = event.get("item").cloned().unwrap_or(Value::Null);
                if sender::reconcile_echo(
                    &mut agent.timeline.rows,
                    &item,
                    &mut agent.attached_prompts,
                ) {
                    return;
                }
                // Outside a turn it is not the reply to anything asked here.
                if in_turn && item["type"] == "assistant_message" {
                    if let Some(t) = item.get("text").and_then(Value::as_str) {
                        agent.turn_text.push_str(t);
                        if !std::mem::replace(&mut agent.reply.1, true) {
                            agent.reply.0.clear();
                        }
                        agent.reply.0.push_str(t);
                    }
                } else if in_turn {
                    agent.reply.1 = false;
                }
                let turn = in_turn.then(|| turn_id.to_string());
                let frame = self.append_row(agent, id, item, turn);
                self.emit(id, EventKind::Stream, frame);
            }
            // The provider no longer waits for an answer: nobody has to give one.
            "permission_resolved" => {
                let request_id = event.get("requestId").cloned().unwrap_or(Value::Null);
                let open = agent.permissions.len();
                agent
                    .permissions
                    .retain(|p| p.request.get("id") != Some(&request_id));
                if agent.permissions.len() == open {
                    return;
                }
                if agent.permissions.is_empty() {
                    agent.drop_permission_attention();
                }
                let resolution = event.get("resolution").cloned().unwrap_or(Value::Null);
                self.emit(
                    id,
                    EventKind::Stream,
                    json!({ "type": "agent_stream", "payload": {
                        "agentId": id, "event": event, "timestamp": now(),
                    }}),
                );
                self.emit(
                    id,
                    EventKind::All,
                    json!({ "type": "agent_permission_resolved", "payload": {
                        "agentId": id, "requestId": request_id, "resolution": resolution }}),
                );
                self.publish(&mut state, id);
            }
            // A provider that owns its conversation ids (ACP `session/new`)
            // reports the id; later turns and restarts resume it. Saved at once: a restart
            // during the first turn must find the session.
            "thread_started" => {
                if let Some(session) = event.get("sessionId").and_then(Value::as_str) {
                    if self.note_session(agent, session) {
                        self.persist(agent);
                    }
                }
            }
            _ => {
                if kind == "turn_completed" {
                    let usage = event.get("usage").filter(|u| u.is_object());
                    self.book_usage(agent, usage);
                    if let Some(usage) = usage.and_then(Value::as_object) {
                        // Merged: a turn that does not report the context keeps the last figure.
                        let last = agent.record.entry("lastUsage").or_insert(Value::Null);
                        match last.as_object_mut() {
                            Some(last) => last.extend(usage.clone()),
                            None => *last = Value::Object(usage.clone()),
                        }
                        agent.record.insert("lastUsageAt".into(), json!(now()));
                    }
                }
                // State, not timeline (`handleStreamEvent`: neither is dispatched; the snapshot
                // carries them). A provider can change its own mode (approving a plan leaves
                // plan mode): the agent's mode follows, so the next turn keeps it.
                if kind == "usage_updated" {
                    if let Some(usage) = event.get("usage") {
                        agent.record.insert("lastUsage".into(), usage.clone());
                        agent.record.insert("lastUsageAt".into(), json!(now()));
                    }
                    self.publish(&mut state, id);
                    return;
                }
                if kind == "mode_changed" {
                    let mode = event.get("currentModeId").and_then(Value::as_str);
                    let is_chat = chat::is_chat(&self.home, agent.str("cwd").unwrap_or(""));
                    if let (Some(mode), Some(known)) = (mode, &mut agent.unconfirmed_mode) {
                        known.0 = json!(mode);
                    }
                    if let Some(mode) =
                        mode.filter(|m| !is_chat && agent.config_str("modeId") != Some(*m))
                    {
                        agent.note_mode_before_plan(&json!(mode));
                        let config = agent.record.entry("config").or_insert_with(|| json!({}));
                        if let Some(config) = config.as_object_mut() {
                            config.insert("modeId".into(), json!(mode));
                        }
                        self.persist(agent);
                        self.publish(&mut state, id);
                    }
                    return;
                }
                if kind == "turn_failed" {
                    if !in_turn && agent.is_archived() {
                        return;
                    }
                    self.append_error(agent, id, turn_id, &event);
                    if !in_turn && agent.status != "running" {
                        self.fail_idle(agent, &event);
                        self.persist(agent);
                        self.publish(&mut state, id);
                    }
                }
                self.emit(
                    id,
                    EventKind::Stream,
                    json!({ "type": "agent_stream", "payload": {
                        "agentId": id, "event": event, "timestamp": now(),
                    }}),
                );
            }
        }
    }

    /// `appendSystemErrorTimelineMessage`: a failure stays readable in the chat, also once a
    /// queued prompt has replaced the status. Once: some CLIs answer with the error itself first.
    fn append_error(&self, agent: &mut Agent, id: &str, turn_id: &str, event: &Value) {
        let error = event
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let last = agent.timeline.rows.last().map(|r| &r.item);
        let said = last
            .filter(|item| item["type"] == "assistant_message")
            .and_then(|item| item["text"].as_str());
        if !error.is_empty() && said.is_some_and(|text| text.trim() == error) {
            return;
        }
        let text = format!("[System Error] {}", failure_text(event));
        let item = json!({ "type": "assistant_message", "text": text });
        if agent.timeline.rows.last().map(|r| &r.item) == Some(&item) {
            return;
        }
        let turn = (!turn_id.is_empty()).then(|| turn_id.to_string());
        let frame = self.append_row(agent, id, item, turn);
        self.emit(id, EventKind::Stream, frame);
    }

    /// The session died while the agent was idle.
    fn fail_idle(&self, agent: &mut Agent, event: &Value) {
        let at = now();
        agent.status = "error";
        let error = event.get("error").and_then(Value::as_str);
        let record = &mut agent.record;
        record.insert("lastError".into(), json!(error.unwrap_or("Turn failed")));
        record.insert("requiresAttention".into(), json!(true));
        record.insert("attentionReason".into(), json!("error"));
        record.insert("attentionTimestamp".into(), json!(at));
        record.insert("updatedAt".into(), json!(at));
        self.raise_attention(agent, "error", None);
    }

    fn add_permission(
        &self,
        id: &str,
        turn_id: &str,
        request: Value,
        reply: Option<oneshot::Sender<Value>>,
        deferred: Option<(provider::FollowUp, Option<Value>)>,
    ) {
        let mut state = self.state.lock().unwrap();
        let Some(agent) = state.agents.get_mut(id) else {
            return;
        };
        agent.permissions.push(PendingPermission {
            request: request.clone(),
            reply,
            deferred,
        });
        // One notification for all that wait at the same time.
        if agent.permissions.len() == 1 {
            self.raise_attention(agent, "permission", Some(request.clone()));
        }
        // wait_for_finish returns `permission` while a prompt is open.
        for waiter in agent.waiters.drain(..) {
            let _ = waiter.send(());
        }
        let at = now();
        agent.record.insert("requiresAttention".into(), json!(true));
        agent
            .record
            .insert("attentionReason".into(), json!("permission"));
        agent.record.insert("attentionTimestamp".into(), json!(at));
        let provider = agent.str("provider").unwrap_or("").to_string();
        self.emit(
            id,
            EventKind::Stream,
            json!({ "type": "agent_stream", "payload": { "agentId": id, "timestamp": at,
                "event": { "type": "permission_requested", "provider": provider,
                           "request": request, "turnId": turn_id }}}),
        );
        self.emit(
            id,
            EventKind::All,
            json!({ "type": "agent_permission_request", "payload": { "agentId": id, "request": request }}),
        );
        self.publish(&mut state, id);
    }

    fn answer_permission(self: Arc<Self>, key: &str, message: &Value) -> Result<(), String> {
        let request_id = message
            .get("requestId")
            .and_then(Value::as_str)
            .ok_or("requestId is required")?;
        let response = message
            .get("response")
            .cloned()
            .ok_or("response is required")?;
        let mut state = self.state.lock().unwrap();
        let id = Self::resolve(&state, key)?;
        let agent = state.agents.get_mut(&id).unwrap();
        let index = agent
            .permissions
            .iter()
            .position(|p| p.request.get("id").and_then(Value::as_str) == Some(request_id))
            .ok_or_else(|| format!("No pending permission {request_id}"))?;
        let pending = agent.permissions.remove(index);
        let allowed = response.get("behavior").and_then(Value::as_str) == Some("allow");
        let mut follow_up = None;
        if let Some(reply) = pending.reply {
            let _ = reply.send(response.clone());
        }
        if let Some((plan, on_deny)) = pending.deferred {
            if allowed {
                follow_up = Some(plan);
            } else if let Some(row) = on_deny {
                let turn = agent.active_turn.as_ref().map(|t| t.0.clone());
                let frame = self.append_row(agent, &id, row, turn);
                self.emit(&id, EventKind::Stream, frame);
            }
        }
        if agent.permissions.is_empty() {
            agent
                .record
                .insert("requiresAttention".into(), json!(false));
            agent.record.insert("attentionReason".into(), Value::Null);
        }
        let provider = agent.str("provider").unwrap_or("").to_string();
        let at = now();
        self.emit(
            &id,
            EventKind::Stream,
            json!({ "type": "agent_stream", "payload": { "agentId": id, "timestamp": at,
                "event": { "type": "permission_resolved", "provider": provider,
                           "requestId": request_id, "resolution": response }}}),
        );
        self.emit(
            &id,
            EventKind::All,
            json!({ "type": "agent_permission_resolved", "payload": {
                "agentId": id, "requestId": request_id, "resolution": response }}),
        );
        // An allowed deferred prompt: patch the features, then run its follow-up.
        if let Some(follow_up) = follow_up {
            Self::patch_features(agent, &follow_up.feature_values);
            self.persist(agent);
            self.publish(&mut state, &id);
            drop(state);
            self.send(&id, &json!({ "text": follow_up.prompt }))?;
            return Ok(());
        }
        self.publish(&mut state, &id);
        Ok(())
    }

    /// Merges `values` into `config.featureValues`.
    fn patch_features(agent: &mut Agent, values: &Map<String, Value>) {
        if values.is_empty() {
            return;
        }
        let config = agent.record.entry("config").or_insert_with(|| json!({}));
        if let Some(config) = config.as_object_mut() {
            let current = config.entry("featureValues").or_insert_with(|| json!({}));
            if !current.is_object() {
                *current = json!({});
            }
            if let Some(current) = current.as_object_mut() {
                current.extend(values.clone());
            }
        }
    }

    /// Settles an agent's open permission prompts: turn prompts get `answer`
    /// (dropped when None, which the provider reads as an interrupt); deferred
    /// ones are kept with `keep_deferred`, else denied and their denial row
    /// recorded.
    fn clear_permissions(
        &self,
        agent: &mut Agent,
        id: &str,
        keep_deferred: bool,
        answer: Option<Value>,
    ) {
        let provider = agent.str("provider").unwrap_or("").to_string();
        for pending in std::mem::take(&mut agent.permissions) {
            match pending.deferred {
                Some(deferred) if keep_deferred => agent.permissions.push(PendingPermission {
                    request: pending.request,
                    reply: None,
                    deferred: Some(deferred),
                }),
                Some((_, on_deny)) => {
                    if let Some(row) = on_deny {
                        let turn = agent.active_turn.as_ref().map(|t| t.0.clone());
                        let frame = self.append_row(agent, id, row, turn);
                        self.emit(id, EventKind::Stream, frame);
                    }
                    let request_id = pending.request.get("id").cloned().unwrap_or(Value::Null);
                    let resolution = json!({ "behavior": "deny", "message": "Superseded" });
                    self.emit(
                        id,
                        EventKind::Stream,
                        json!({ "type": "agent_stream", "payload": { "agentId": id, "timestamp": now(),
                            "event": { "type": "permission_resolved", "provider": provider,
                                       "requestId": request_id, "resolution": resolution }}}),
                    );
                    self.emit(
                        id,
                        EventKind::All,
                        json!({ "type": "agent_permission_resolved", "payload": {
                            "agentId": id, "requestId": request_id, "resolution": resolution }}),
                    );
                }
                None => {
                    if let (Some(reply), Some(answer)) = (pending.reply, answer.as_ref()) {
                        let _ = reply.send(answer.clone());
                    }
                }
            }
        }
        if agent.permissions.is_empty() {
            agent.drop_permission_attention();
        }
    }

    /// Queues a resume prompt when a turn ended on a provider usage limit
    /// (`usage-limit-auto-resume.ts`).
    fn note_usage_limit(
        self: &Arc<Self>,
        id: &str,
        agent: &mut Agent,
        kind: &str,
        terminal: Option<&Value>,
    ) {
        let now = usage_limit::now_ms();
        let notice = match kind {
            "turn_failed" => terminal.and_then(|t| {
                ["error", "diagnostic"].iter().find_map(|key| {
                    t.get(*key)
                        .and_then(Value::as_str)
                        .filter(|text| usage_limit::detect(text, now).is_some())
                })
            }),
            "turn_completed" => agent
                .last_message
                .as_deref()
                .filter(|m| m.len() <= usage_limit::MAX_NOTICE_CHARS),
            _ => return,
        };
        let signal = usage_limit::of_event(terminal, notice, now);
        let Some(resets_at) = signal else {
            if kind == "turn_completed" {
                agent.resume_attempts = 0;
            }
            return;
        };
        if !self.auto_resume_enabled() || agent.record.get("internal") == Some(&json!(true)) {
            return;
        }
        if resets_at.is_none() {
            if let Some(pending) = &agent.auto_resume {
                if pending.resets_at.is_some_and(|r| r > now) {
                    return;
                }
            }
        }
        agent.resume_attempts += 1;
        if agent.resume_attempts > usage_limit::MAX_ATTEMPTS {
            tracing::warn!(
                agent = id,
                "usage limit persisted across auto-resumes; giving up"
            );
            agent.resume_attempts = 0;
            return;
        }
        let resume_at = usage_limit::resume_at(resets_at, now);
        if let Some(previous) = agent.auto_resume.take() {
            previous.timer.abort();
        }
        let hub = self.clone();
        let agent_id = id.to_string();
        let delay = Duration::from_millis((resume_at - now).max(0) as u64);
        let timer = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            hub.fire_auto_resume(&agent_id).await;
        });
        agent.auto_resume = Some(AutoResume {
            resume_at,
            resets_at,
            detected_at: now,
            timer,
        });
        tracing::info!(agent = id, resume_at, "queued resume after usage limit");
    }

    async fn fire_auto_resume(self: &Arc<Self>, id: &str) {
        let (detected_at, last_prompt) = {
            let mut state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get_mut(id) else {
                return;
            };
            let detected_at = agent.auto_resume.take().map(|r| r.detected_at);
            let running = agent.status == "running";
            let last_prompt = agent.record.get("lastUserMessageAt").cloned();
            self.publish(&mut state, id);
            if running || !self.auto_resume_enabled() {
                return;
            }
            (detected_at, last_prompt)
        };
        self.auto_clean_cut(id, detected_at, auto_cut::Trigger::UsageLimit)
            .await;
        {
            // The user may have gone on, or archived the chat, while the cut was made.
            let state = self.state.lock().unwrap();
            let waits = state.agents.get(id).is_some_and(|a| {
                a.status != "running"
                    && a.record.get("archivedAt").is_none_or(Value::is_null)
                    && a.record.get("lastUserMessageAt") == last_prompt.as_ref()
            });
            if !waits {
                return;
            }
        }
        if let Err(error) = self.send_system(id, usage_limit::RESUME_PROMPT, true) {
            tracing::warn!(agent = id, %error, "auto-resume prompt failed");
        }
    }

    /// `daemon.autoResumeOnUsageLimit` in config.json; on unless set to false.
    fn auto_resume_enabled(&self) -> bool {
        let config = self.agents_dir.with_file_name("config.json");
        std::fs::read_to_string(config)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|v| v.pointer("/daemon/autoResumeOnUsageLimit").cloned())
            != Some(Value::Bool(false))
    }

    /// `agent.rewind.request`: the provider rewinds, and the timeline is reloaded
    /// from its history under a new epoch unless only files were rewound.
    async fn rewind(self: &Arc<Self>, message: &Value, initiator: Option<String>) -> Value {
        let request_id = message
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let key = message.get("agentId").and_then(Value::as_str).unwrap_or("");
        let message_id = message
            .get("messageId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mode = message
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("conversation");
        let response = |agent_id: &str, error: Option<String>| {
            json!({ "type": "agent.rewind.response", "payload": {
                "requestId": request_id, "agentId": agent_id, "ok": error.is_none(), "error": error,
            }})
        };
        let prepared = (|| {
            let mut state = self.state.lock().unwrap();
            let id = Self::resolve(&state, key)?;
            let agent = state.agents.get_mut(&id).unwrap();
            let message_id = sender::provider_message_id(&agent.timeline.rows, message_id)
                .unwrap_or_else(|| message_id.to_string());
            agent.forget_queued();
            agent.stops += 1;
            if let Some(cancel) = &agent.cancel {
                let _ = cancel.send(true);
            }
            let provider = self
                .provider(agent.str("provider").unwrap_or(""))
                .ok_or_else(|| "Provider is not available".to_string())?;
            let session = agent
                .record
                .get("persistence")
                .and_then(|p| p.get("sessionId"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if self.pin_agent_account(agent) {
                self.persist(agent);
            }
            let target = TurnInput {
                session_id: session.clone(),
                ..self.launch_input(agent, &id)
            };
            Ok::<_, String>((id, provider, session, target, message_id))
        })();
        let (id, provider, session, mut target, message_id) = match prepared {
            Ok(v) => v,
            Err(e) => return response(key, Some(e)),
        };
        // Let an interrupted turn settle first.
        for _ in 0..100 {
            let running = self
                .state
                .lock()
                .unwrap()
                .agents
                .get(&id)
                .is_some_and(|a| a.status == "running");
            if !running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The provider may have to open the session for this, as a turn would.
        if let Err(error) = self.prepare_launch(&*provider, &mut target).await {
            return response(&id, Some(error));
        }
        if let Err(error) = provider.rewind(&session, &message_id, mode, &target).await {
            return response(&id, Some(error));
        }
        let moved = provider.session_after_rewind(&session);
        if let Some(agent) = self.state.lock().unwrap().agents.get_mut(&id) {
            if moved.as_deref() == Some("") {
                agent.record.insert("persistence".into(), Value::Null);
            } else if let Some(Value::Object(persistence)) = moved
                .as_ref()
                .and_then(|_| agent.record.get_mut("persistence"))
            {
                let moved = moved.clone().unwrap_or_default();
                persistence.insert("sessionId".into(), json!(moved));
                persistence.insert("nativeHandle".into(), json!(moved));
                if let Some(Value::Object(metadata)) = persistence.get_mut("metadata") {
                    if metadata.contains_key("threadId") {
                        metadata.insert("threadId".into(), json!(moved));
                    }
                }
            }
            if mode != "files" {
                agent.timeline = timeline::Timeline {
                    epoch: uuid::Uuid::new_v4().to_string(),
                    rows: Vec::new(),
                    next_seq: 1,
                };
                agent.hydrated = false;
            }
            self.persist(agent);
        }
        if mode != "files" {
            self.ensure_history(&id).await;
        }
        let mut state = self.state.lock().unwrap();
        if let Some(agent) = state.agents.get_mut(&id).filter(|_| mode != "files") {
            self.emit_replacement(agent, &id, initiator);
            self.index_text(&id, agent);
        }
        self.publish(&mut state, &id);
        response(&id, None)
    }

    /// `agent.clean_cut.request` (`clean-cut.ts`): summarise the conversation since
    /// the last cut on the destination provider, start a fresh provider session,
    /// and record the summary as a `compaction` marker that the next prompt carries.
    async fn clean_cut(self: &Arc<Self>, message: &Value) -> Value {
        let request_id = message
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let key = message
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let (id, result) = self.cut(&key, message, "manual", true).await;
        let mut payload = json!({
            "requestId": request_id, "agentId": id,
            "accepted": result.is_ok(), "error": result.as_ref().err(),
        });
        if result.is_ok() && message.get("includeSubagents") != Some(&Value::Bool(false)) {
            payload["subagents"] = Value::Array(self.cut_subagents(&id).await);
        }
        json!({ "type": "agent.clean_cut.response", "payload": payload })
    }

    /// `runCleanCutForSubagents`: every descendant, breadth first, oldest first
    /// per parent, cut onto its own provider; running ones are skipped.
    async fn cut_subagents(self: &Arc<Self>, root: &str) -> Vec<Value> {
        let mut results = Vec::new();
        let mut visited: HashSet<String> = HashSet::from([root.to_string()]);
        let mut queue = VecDeque::from([root.to_string()]);
        while let Some(parent) = queue.pop_front() {
            let children: Vec<(String, Value)> = {
                let state = self.state.lock().unwrap();
                let mut kids: Vec<&Agent> = state
                    .agents
                    .values()
                    .filter(|a| {
                        a.parent() == Some(parent.as_str())
                            && a.record.get("archivedAt").is_none_or(Value::is_null)
                            && a.record.get("internal") != Some(&Value::Bool(true))
                    })
                    .collect();
                kids.sort_by(|a, b| a.str("createdAt").cmp(&b.str("createdAt")));
                kids.iter()
                    .filter_map(|a| {
                        Some((
                            a.str("id")?.to_string(),
                            a.record.get("title").cloned().unwrap_or(Value::Null),
                        ))
                    })
                    .collect()
            };
            for (child, title) in children {
                if !visited.insert(child.clone()) {
                    continue;
                }
                queue.push_back(child.clone());
                let mut result =
                    json!({ "agentId": child, "parentAgentId": parent, "title": title });
                let running = self
                    .state
                    .lock()
                    .unwrap()
                    .agents
                    .get(&child)
                    .is_some_and(|a| a.in_turn() || a.has_session_work());
                if running {
                    result["status"] = json!("skipped");
                    result["reason"] = json!("running");
                } else {
                    match self.cut(&child, &json!({}), "manual", false).await.1 {
                        Ok(()) => result["status"] = json!("cut"),
                        Err(e) if e == NOTHING_TO_SUMMARISE => {
                            result["status"] = json!("skipped");
                            result["reason"] = json!("nothing to summarise");
                        }
                        Err(e) => {
                            result["status"] = json!("failed");
                            result["reason"] = json!(e);
                        }
                    }
                }
                results.push(result);
            }
        }
        results
    }

    /// Loads a stored agent's history when that takes I/O, with the sessions its clean cuts
    /// ended: the provider's current session knows nothing of them.
    async fn ensure_history(&self, id: &str) {
        let pending = self.pending_async_history(&json!({ "agentId": id }));
        if let Some((id, provider, persistence)) = pending {
            let current = match persistence {
                Some(handle) if provider.async_history() => provider.load_history(handle).await,
                Some(handle) => Ok(provider.history(handle["sessionId"].as_str().unwrap_or(""))),
                None => Ok(Vec::new()),
            };
            let loaded = match current {
                Ok(items) => Ok(self.join_cut_sessions(&id, items).await),
                Err(error) => Err(error),
            };
            match loaded {
                Ok(items) => self.fill_loaded(&mut self.state.lock().unwrap(), &id, items),
                // Stays unloaded, so the next request that needs it tries again.
                Err(error) => {
                    tracing::warn!(agent = %id, %error, "failed to load session history")
                }
            }
        }
        if let Some(agent) = self.state.lock().unwrap().agents.get_mut(id) {
            self.hydrate(agent);
        }
    }

    /// `resume_agent_request` for a conversation an agent already has (`unarchiveAgentByHandle`):
    /// that agent, unarchived, with the request's overrides. None when no agent has it.
    async fn resume_known(&self, message: &Value) -> Option<Value> {
        let handle = message.get("handle")?;
        let session = handle.get("sessionId").and_then(Value::as_str);
        let session = session.filter(|s| !s.is_empty())?;
        let id = {
            let state = self.state.lock().unwrap();
            let holds = |a: &Agent| {
                let stored = a.record.get("persistence");
                let ids = ["sessionId", "nativeHandle"];
                a.str("provider") == handle["provider"].as_str()
                    && ids
                        .iter()
                        .any(|k| stored.and_then(|p| p[k].as_str()) == Some(session))
            };
            let known = state.agents.iter().filter(|(_, a)| holds(a));
            known
                .max_by_key(|(_, a)| a.str("updatedAt"))
                .map(|(id, _)| id.clone())
        }?;
        let request_id = message.get("requestId").and_then(Value::as_str);
        let resumed = async {
            let none = Map::new();
            let overrides = message.get("overrides").and_then(Value::as_object);
            let overrides = overrides.unwrap_or(&none);
            let cwd = match overrides.get("cwd").and_then(Value::as_str) {
                Some(cwd) if !expand_home(cwd).is_dir() => {
                    return Err(format!(
                        "Working directory does not exist or is not a directory: {cwd}"
                    ))
                }
                cwd => cwd.map(|cwd| expand_home(cwd).to_string_lossy().into_owned()),
            };
            let changes = CONFIG_KEYS.iter();
            let changes: Vec<_> = changes
                .filter_map(|key| Some((*key, overrides.get(*key)?.clone())))
                .collect();
            let provider = handle["provider"].as_str().unwrap_or("");
            {
                let state = self.state.lock().unwrap();
                let stored = state.agents.get(&id).and_then(|a| a.record.get("config"));
                let mut config = stored.cloned().unwrap_or_else(|| json!({}));
                for (key, value) in &changes {
                    config[*key] = value.clone();
                }
                self.check_config_model(provider, &config)?;
            }
            self.restore_archived(&id).await?;
            self.mutate(&id, |agent| {
                agent.record.remove("archivedAt");
                if let Some(title) = overrides.get("title").filter(|t| t.is_string()) {
                    agent.record.insert("title".into(), title.clone());
                    agent.record.remove("provisionalTitle");
                }
                let moved = cwd.is_some() && cwd.as_deref() != agent.str("cwd");
                if let Some(cwd) = cwd {
                    agent.record.insert("cwd".into(), json!(cwd));
                }
                let config = agent.record.entry("config").or_insert_with(|| json!({}));
                let before = config.clone();
                for (key, value) in changes {
                    config[key] = value;
                }
                // The next turn starts a session with the new settings.
                let changed = moved || *config != before;
                if changed && agent.process_live && agent.status != "running" {
                    self.release(agent);
                    agent.process_closed();
                }
                Ok(())
            })
        };
        if let Err(error) = resumed.await {
            return Some(json!({ "type": "status", "payload": {
                "status": "agent_create_failed", "requestId": request_id, "error": error,
            }}));
        }
        let state = self.state.lock().unwrap();
        let agent = state.agents.get(&id)?;
        Some(json!({ "type": "status", "payload": {
            "status": "agent_resumed", "agentId": id, "requestId": request_id,
            "agent": self.snapshot(agent), "timelineSize": agent.timeline.rows.len(),
        }}))
    }

    /// Loads the history of the session a create reply just resumed, and counts it there.
    async fn load_resumed(&self, reply: &mut Value) {
        let Some(id) = reply.pointer("/payload/agentId").and_then(Value::as_str) else {
            return;
        };
        let id = id.to_owned();
        self.ensure_history(&id).await;
        let state = self.state.lock().unwrap();
        if let Some(agent) = state.agents.get(&id) {
            if reply.pointer("/payload/timelineSize").is_some() {
                reply["payload"]["timelineSize"] = json!(agent.timeline.rows.len());
            }
        }
    }

    /// `resolveCleanCutSummaryCandidates`: the configured summary models (for the
    /// destination provider, then global) when offered, the cheapest known models
    /// on the destination provider, then the destination model itself.
    async fn summary_candidates(
        &self,
        cwd: &str,
        provider: &str,
        model: Option<String>,
    ) -> Vec<(String, Option<String>, Option<String>)> {
        let settings = std::fs::read_to_string(self.home.join("config.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|c| c.pointer("/daemon/cleanCut").cloned())
            .unwrap_or(Value::Null);
        let mut out = Vec::new();
        let mut catalogs: HashMap<String, Vec<Value>> = HashMap::new();
        let configured = [
            settings
                .get("providers")
                .and_then(|p| p.get(provider))
                .and_then(|p| p.get("summaryModel")),
            settings.get("summaryModel"),
        ];
        for wanted in configured.into_iter().flatten() {
            let (Some(p), Some(m)) = (
                wanted.get("provider").and_then(Value::as_str),
                wanted.get("model").and_then(Value::as_str),
            ) else {
                continue;
            };
            let models = self.catalog(&mut catalogs, cwd, p).await;
            match models
                .iter()
                .find(|d| d.get("id").and_then(Value::as_str) == Some(m))
            {
                Some(def) => out.push((
                    p.to_string(),
                    Some(m.to_string()),
                    thinking_for(def, wanted.get("thinkingOptionId").and_then(Value::as_str)),
                )),
                None => tracing::warn!(
                    summary_provider = p,
                    summary_model = m,
                    "configured clean cut summary model is unavailable; trying the next candidate"
                ),
            }
        }
        let models = self.catalog(&mut catalogs, cwd, provider).await;
        for (needle, thinking) in CHEAP_SUMMARY_MODELS {
            let found = models.iter().find(|d| {
                ["id", "label"].iter().any(|k| {
                    d.get(*k)
                        .and_then(Value::as_str)
                        .is_some_and(|v| v.to_lowercase().contains(needle))
                })
            });
            if let Some(def) = found {
                out.push((
                    provider.to_string(),
                    def.get("id").and_then(Value::as_str).map(str::to_owned),
                    thinking_for(def, *thinking),
                ));
            }
        }
        out.push((provider.to_string(), model, None));
        let mut seen = HashSet::new();
        out.retain(|(p, m, _)| seen.insert(format!("{p}\0{}", m.as_deref().unwrap_or(""))));
        out
    }

    /// `daemon.get_status` providers (`daemon-session.ts`): each configured provider and
    /// whether it can launch here, without fetching models.
    pub fn provider_availability(&self) -> Vec<Value> {
        self.sync_providers();
        self.provider_listing()
            .into_iter()
            .map(|l| {
                let provider = self.provider(&l.id);
                let available = l.enabled && provider.as_ref().is_some_and(|p| p.available());
                let error = (!available).then(|| {
                    if l.enabled {
                        provider
                            .and_then(|p| p.unavailable_reason())
                            .unwrap_or_else(|| format!("{} is not installed", l.label))
                    } else {
                        format!("{} is disabled", l.label)
                    }
                });
                json!({ "provider": l.id, "available": available, "error": error })
            })
            .collect()
    }

    /// What each of `provider`'s agents offers now, by agent id.
    fn features_of(&self, provider: &dyn Provider) -> HashMap<String, Option<Value>> {
        let state = self.state.lock().unwrap();
        let own = state.agents.iter().filter(|(_, a)| {
            a.str("provider") == Some(provider.id()) && a.str("archivedAt").is_none()
        });
        own.map(|(id, a)| {
            let config = a.record.get("config").unwrap_or(&Value::Null);
            (id.clone(), provider.features(id, config))
        })
        .collect()
    }

    /// What a model can do is known once the provider has listed its models, and clients may
    /// have been shown its agents before that.
    fn publish_changed_features(
        &self,
        provider: &dyn Provider,
        before: HashMap<String, Option<Value>>,
    ) {
        let after = self.features_of(provider);
        let mut state = self.state.lock().unwrap();
        for (id, features) in after {
            if before.get(&id).is_some_and(|b| *b != features) {
                self.publish(&mut state, &id);
            }
        }
    }

    /// Which program a provider starts and the version it names. Its arguments and environment
    /// are left out: they can hold keys.
    async fn program_rows(&self, provider: &str) -> Vec<(&'static str, String)> {
        let command = self.provider(provider).and_then(|p| p.launch_command());
        let command = command.unwrap_or_else(|| provider.to_string());
        let mut rows = vec![("Binary", command.clone())];
        let Some(found) = crate::command::find(&command) else {
            rows.push(("Resolved path", "not found".to_string()));
            return rows;
        };
        rows.push(("Resolved path", found.display().to_string()));
        let env: Vec<(String, String)> = {
            let registry = self.providers.read().unwrap();
            let spec = registry.specs.iter().find(|s| s.id == provider);
            spec.map(|s| s.env.clone().into_iter().collect())
                .unwrap_or_default()
        };
        let mut ask = crate::command::tool_for(&found, &env);
        ask.arg("--version")
            .envs(env)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        let version = match tokio::time::timeout(Duration::from_secs(5), ask.output()).await {
            Ok(Ok(out)) => {
                let out = String::from_utf8_lossy(&out.stdout);
                match out.trim().lines().next() {
                    Some(line) => line.to_string(),
                    None => "unknown".to_string(),
                }
            }
            Ok(Err(error)) => format!("error: {error}"),
            Err(_) => "timed out".to_string(),
        };
        // A package runner or interpreter names its own version, not the provider's.
        const LAUNCHERS: [&str; 10] = [
            "npx", "bunx", "pnpm", "uvx", "node", "bun", "deno", "python", "python3", "env",
        ];
        let stem = Path::new(&command).file_stem().and_then(|s| s.to_str());
        let label = match stem {
            Some(stem) if LAUNCHERS.contains(&stem) => "Launcher version",
            _ => "Version",
        };
        rows.push((label, version));
        rows
    }

    /// `handleProviderDiagnosticRequest` + `getProviderDiagnostic`: label, binary and
    /// version, then the snapshot's model count and status, in TS's text layout.
    async fn provider_diagnostic(&self, message: &Value) -> Value {
        let request_id = message.get("requestId").cloned().unwrap_or(json!(""));
        let provider = message
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.reload_snapshot("", |id| id == provider).await;
        let entry = self
            .provider_snapshot("", Some(&provider))
            .await
            .into_iter()
            .next();
        let diagnostic = match entry {
            None => format_provider_diagnostic(
                &provider,
                &[("Error", format!("Provider {provider} is not configured"))],
            ),
            Some(e) => {
                let label = e["label"].as_str().unwrap_or(&provider).to_string();
                let mut lines = self.program_rows(&provider).await;
                let user = PathBuf::from(user_home());
                if let Some(signed_in) = provider_rpc::signed_in(&self.home, &user, &provider) {
                    let found = if signed_in {
                        "Signed in"
                    } else {
                        "No credentials file found"
                    };
                    lines.push(("Sign-in", found.to_string()));
                }
                let ready = e["status"] == "ready";
                let models = if ready {
                    e["models"].as_array().map_or(0, Vec::len).to_string()
                } else {
                    "—".to_string()
                };
                let status = match e["status"].as_str() {
                    Some("ready") => "Ready".to_string(),
                    Some("error") => {
                        format!("Error: {}", e["error"].as_str().unwrap_or("Unknown error"))
                    }
                    Some("unavailable") => "Unavailable".to_string(),
                    _ => "Loading".to_string(),
                };
                lines.push(("Models", models));
                let modes = e["modes"].as_array().into_iter().flatten();
                let modes: Vec<&str> = modes
                    .filter_map(|m| m["label"].as_str().or(m["id"].as_str()))
                    .collect();
                if !modes.is_empty() {
                    lines.push(("Modes", modes.join(", ")));
                }
                lines.push(("Status", status));
                format_provider_diagnostic(&label, &lines)
            }
        };
        json!({ "type": "provider_diagnostic_response", "payload": {
            "provider": provider, "diagnostic": diagnostic, "requestId": request_id,
        }})
    }

    /// `list_provider_models_request` (selectable models of one provider) and
    /// `get_providers_snapshot_request` (full entries; the compact encoding is an
    /// optional COMPAT optimization clients fall back from).
    async fn provider_catalog(&self, message: &Value, compact: bool, icons: bool) -> Value {
        let request_id = message.get("requestId").cloned().unwrap_or(json!(""));
        let cwd_path = snapshot_cwd(message);
        let at = now();
        if message["type"] == "get_providers_snapshot_request" {
            let entries = self.cached_snapshot(cwd_path.as_deref().unwrap_or(""), None);
            let entries = self.client_entries(entries, icons);
            let mut payload = if compact {
                let (snapshot, hash) = encode_snapshot(&entries);
                let not_modified =
                    message.get("ifNoneMatch").and_then(Value::as_str) == Some(hash.as_str());
                let mut p = json!({ "entries": [] });
                if !not_modified {
                    p["compactSnapshot"] = snapshot;
                }
                p["snapshotHash"] = json!(hash);
                if not_modified {
                    p["notModified"] = json!(true);
                }
                p["generatedAt"] = json!(at);
                p["requestId"] = request_id;
                p
            } else {
                json!({ "entries": entries, "generatedAt": at, "requestId": request_id })
            };
            if let Some(c) = cwd_path {
                payload["cwd"] = json!(c);
            }
            return json!({ "type": "get_providers_snapshot_response", "payload": payload });
        }
        if message["type"] == "list_available_providers_request" {
            let providers: Vec<Value> = self
                .provider_snapshot(cwd_path.as_deref().unwrap_or(""), None)
                .await
                .into_iter()
                .filter(|e| e["enabled"] != false)
                .map(|e| {
                    let mut p = json!({
                        "provider": e["provider"],
                        "available": e["status"] == "ready",
                        "error": Value::Null,
                    });
                    if e["status"] == "error" {
                        p["error"] = e.get("error").cloned().unwrap_or(Value::Null);
                    }
                    p
                })
                .collect();
            return json!({ "type": "list_available_providers_response", "payload": {
                "providers": providers, "error": Value::Null, "fetchedAt": at, "requestId": request_id,
            }});
        }
        if message["type"] == "list_provider_features_request" {
            let draft = message.get("draftConfig").cloned().unwrap_or(json!({}));
            let provider = draft
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let cwd = draft
                .get("cwd")
                .and_then(Value::as_str)
                .map(|c| expand_home(c).to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut payload =
                json!({ "provider": provider, "fetchedAt": at, "requestId": request_id });
            if self.provider(&provider).is_none() {
                payload["error"] = json!(format!("Unknown provider: {provider}"));
            } else {
                let mut features = self.draft_features(&provider, &cwd, &draft).await;
                let chat_capable = self
                    .provider(&provider)
                    .is_some_and(|p| chat::supported(&*p));
                if chat_capable && chat::is_chat(&self.home, &cwd) {
                    features = match features {
                        Some(Err(e)) => Some(Err(e)),
                        others => Some(Ok(chat::features(&draft, others.and_then(Result::ok)))),
                    };
                }
                match features {
                    Some(Ok(features)) => {
                        payload["features"] = features;
                        payload["error"] = Value::Null;
                    }
                    None => {
                        payload["features"] = json!([]);
                        payload["error"] = Value::Null;
                    }
                    Some(Err(e)) => payload["error"] = json!(e),
                }
            }
            return json!({ "type": "list_provider_features_response", "payload": payload });
        }
        let modes = message["type"] == "list_provider_modes_request";
        let (what, response) = if modes {
            ("modes", "list_provider_modes_response")
        } else {
            ("models", "list_provider_models_response")
        };
        let provider = message
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("");
        let entry = self
            .provider_snapshot(cwd_path.as_deref().unwrap_or(""), Some(provider))
            .await
            .into_iter()
            .next();
        let mut payload = json!({ "provider": provider, "fetchedAt": at, "requestId": request_id });
        match entry {
            None => payload["error"] = json!(format!("Unknown provider: {provider}")),
            Some(e) if e["enabled"] == false => {
                payload["error"] = json!(format!("Provider {provider} is disabled"))
            }
            Some(e) if e["status"] == "ready" && modes => {
                let e = self
                    .client_entries(vec![e], icons)
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                payload["modes"] = e.get("modes").cloned().unwrap_or(json!([]));
                if let Some(f) = e.get("fetchedAt").filter(|f| !f.is_null()) {
                    payload["fetchedAt"] = f.clone();
                }
                payload["error"] = Value::Null;
            }
            Some(e) if e["status"] == "ready" => {
                let models: Vec<Value> = e["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|m| m.get("isSelectable") != Some(&Value::Bool(false)))
                    .cloned()
                    .collect();
                payload["models"] = json!(models);
                payload["error"] = Value::Null;
            }
            Some(e) if e["status"] == "error" => {
                payload["error"] = e
                    .get("error")
                    .cloned()
                    .unwrap_or_else(|| json!(format!("Failed to list {what} for {provider}")))
            }
            Some(_) => payload["error"] = json!(format!("Provider {provider} is not available")),
        }
        json!({ "type": response, "payload": payload })
    }

    /// `buildClientEntries`: sign-in accounts on each entry, and mode icons an
    /// older client cannot draw downgraded to `ShieldCheck`.
    fn client_entries(&self, entries: Vec<Value>, custom_icons: bool) -> Vec<Value> {
        let user_home = PathBuf::from(user_home());
        entries
            .into_iter()
            .map(|mut entry| {
                let provider = entry["provider"].as_str().unwrap_or("").to_string();
                if let Some(a) = accounts::snapshot_accounts(&self.home, &user_home, &provider) {
                    entry["accounts"] = a["accounts"].clone();
                    entry["defaultAccountId"] = a["defaultAccountId"].clone();
                }
                if !custom_icons {
                    if let Some(modes) = entry.get_mut("modes").and_then(Value::as_array_mut) {
                        for mode in modes {
                            let legacy = mode
                                .get("icon")
                                .and_then(Value::as_str)
                                .is_none_or(|i| LEGACY_MODE_ICONS.contains(&i));
                            if !legacy {
                                mode["icon"] = json!("ShieldCheck");
                            }
                        }
                    }
                }
                entry
            })
            .collect()
    }

    /// `fetch_recent_provider_sessions_request` (`listImportableProviderSessions`):
    /// recent native sessions across providers, less the ones an unarchived agent
    /// already holds (counted in `filteredAlreadyImportedCount`).
    async fn recent_provider_sessions(&self, message: &Value) -> Value {
        let request_id = message
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let error = |code: &str, error: String| {
            json!({ "type": "rpc_error", "payload": {
                "requestId": request_id, "requestType": "fetch_recent_provider_sessions_request",
                "error": error, "code": code,
            }})
        };
        let limit = message.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
        let since = match message.get("since").and_then(Value::as_str) {
            None | Some("") => None,
            Some(text) => match crate::push::time::parse_iso_ms(text) {
                Some(ms) => Some(ms),
                None => {
                    return error(
                        "invalid_since",
                        "Invalid recent provider sessions since".into(),
                    )
                }
            },
        };
        let filter: Option<HashSet<String>> =
            message.get("providers").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            });
        let cwd = message
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        let (handles, imported) = {
            let state = self.state.lock().unwrap();
            let mut handles = HashSet::new();
            let mut sessions = HashSet::new();
            for agent in state.agents.values() {
                // A conversation a clean cut ended is part of its chat, archived or not.
                for link in workspace::cut_links(&agent.record) {
                    if let (Some(provider), Some(session)) = (
                        link["previousProvider"].as_str(),
                        link["previousSessionId"].as_str(),
                    ) {
                        handles.insert((provider.to_string(), session.to_string()));
                    }
                }
                if agent.record.get("archivedAt").is_some_and(|v| !v.is_null()) {
                    continue;
                }
                let provider = agent.str("provider").unwrap_or("").to_string();
                if filter.as_ref().is_some_and(|f| !f.contains(&provider)) {
                    continue;
                }
                let Some(p) = agent.record.get("persistence").filter(|p| p.is_object()) else {
                    continue;
                };
                if let Some(id) = p.get("sessionId").and_then(Value::as_str) {
                    sessions.insert((provider.clone(), id.to_string()));
                    handles.insert((provider.clone(), id.to_string()));
                }
                if let Some(id) = p.get("nativeHandle").and_then(Value::as_str) {
                    handles.insert((provider.clone(), id.to_string()));
                }
            }
            // How many more to list, so that `limit` are left without these.
            let known = handles.len().max(sessions.len());
            (handles, known)
        };
        let labels: HashMap<String, String> = self
            .provider_listing()
            .into_iter()
            .map(|l| (l.id.to_string(), l.label.to_string()))
            .collect();
        let mut providers: Vec<_> = self
            .providers
            .read()
            .unwrap()
            .by_id
            .iter()
            .filter(|(id, _)| filter.as_ref().is_none_or(|f| f.contains(*id)))
            .filter(|(_, p)| p.available())
            .map(|(id, p)| (id.clone(), p.clone()))
            .collect();
        providers.sort_by(|a, b| a.0.cmp(&b.0));
        // Most ask a program, which must not hold up the others when it hangs.
        let listing = providers.iter().map(|(id, p)| {
            let list = p.importable_sessions(cwd.clone(), limit + imported);
            async move {
                let list = tokio::time::timeout(import_list_timeout(&self.home), list).await;
                let list = list.unwrap_or_else(|_| Err("timed out".into()));
                if let Err(error) = &list {
                    tracing::warn!(provider = %id, %error, "could not list the sessions to import");
                }
                list
            }
        });
        let lists = futures_util::future::join_all(listing).await;
        let wanted = cwd
            .as_deref()
            .map(|c| crate::realpath::canonicalize(expand_home(c)).unwrap_or_else(|_| c.into()));
        let mut filtered = 0u64;
        let mut candidates: Vec<(String, Value)> = Vec::new();
        for ((id, _), list) in providers.iter().zip(lists) {
            let Ok(Value::Array(list)) = list else {
                continue;
            };
            for session in list {
                let s = |k: &str| session.get(k).and_then(Value::as_str).unwrap_or("");
                if let Some(w) = &wanted {
                    let c = s("cwd");
                    if crate::realpath::canonicalize(c).unwrap_or_else(|_| c.into()) != *w {
                        continue;
                    }
                }
                let at = session
                    .get("lastActivityMs")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if since.is_some_and(|since| at < since) {
                    continue;
                }
                let first = s("firstPromptPreview").trim_start();
                if is_internal_prompt(first) {
                    continue;
                }
                if handles.contains(&(id.clone(), s("providerHandleId").to_string())) {
                    filtered += 1;
                    continue;
                }
                candidates.push((id.clone(), session));
            }
        }
        let at = |v: &Value| v.get("lastActivityMs").and_then(Value::as_i64).unwrap_or(0);
        candidates.sort_by_key(|(_, v)| std::cmp::Reverse(at(v)));
        let entries: Vec<Value> = candidates
            .into_iter()
            .take(limit)
            .map(|(id, v)| {
                json!({
                    "providerId": id,
                    "providerLabel": labels.get(&id).cloned().unwrap_or_else(|| id.clone()),
                    "providerHandleId": v["providerHandleId"],
                    "cwd": v["cwd"],
                    "title": v["title"],
                    "firstPromptPreview": v["firstPromptPreview"],
                    "lastPromptPreview": v["lastPromptPreview"],
                    "lastActivityAt": crate::push::time::format_iso_ms(at(&v)),
                })
            })
            .collect();
        let mut payload = json!({ "requestId": request_id, "entries": entries });
        if filtered > 0 {
            payload["filteredAlreadyImportedCount"] = json!(filtered);
        }
        json!({ "type": "fetch_recent_provider_sessions_response", "payload": payload })
    }

    /// The sessions a project import can bring in from `cwd` (`listNative`).
    pub(crate) async fn importable_in(&self, cwd: &str) -> Vec<Value> {
        let request = json!({ "requestId": "", "cwd": cwd, "limit": 500 });
        let mut reply = self.recent_provider_sessions(&request).await;
        match reply["payload"]["entries"].take() {
            Value::Array(entries) => entries,
            _ => Vec::new(),
        }
    }

    /// The unarchived agent that holds a provider session already.
    pub(crate) fn holder_of(&self, provider: &str, handle: &str) -> Option<String> {
        Self::holder_in(&self.state.lock().unwrap(), provider, handle)
    }

    fn holder_in(state: &State, provider: &str, handle: &str) -> Option<String> {
        let mut agents = state.agents.iter();
        agents
            .find(|(_, a)| {
                let stored = a.record.get("persistence");
                a.str("provider") == Some(provider)
                    && a.record.get("archivedAt").is_none_or(Value::is_null)
                    && ["sessionId", "nativeHandle"]
                        .iter()
                        .any(|key| stored.and_then(|p| p[key].as_str()) == Some(handle))
            })
            .map(|(id, _)| id.clone())
    }

    /// Imports one of [`Self::importable_in`] (`importNative`): the agent's id.
    pub(crate) async fn import_native(self: &Arc<Self>, session: &Value) -> Result<String, String> {
        let request = json!({ "requestId": "", "providerId": session["providerId"],
            "providerHandleId": session["providerHandleId"], "cwd": session["cwd"] });
        let replies = self.import(&request).await;
        let payload = replies.first().map(|r| &r["payload"]);
        if let Some(id) = payload.and_then(|p| p["agentId"].as_str()) {
            return Ok(id.to_string());
        }
        let error = payload.and_then(|p| p["error"].as_str());
        Err(error
            .unwrap_or("The session could not be imported")
            .to_string())
    }

    /// `import_agent_request` (`importProviderSession`): adopts a provider session
    /// as an agent in the cwd's workspace (`runInImportWorkspace`), or unarchives
    /// the agent that already holds it.
    async fn import(self: &Arc<Self>, message: &Value) -> Vec<Value> {
        let request_id = message
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let failed = |error: String| {
            vec![json!({ "type": "status", "payload": {
                "status": "agent_create_failed", "requestId": request_id, "error": error,
            }})]
        };
        let text = |a: &str, b: &str| {
            message
                .get(a)
                .or_else(|| message.get(b))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let (Some(provider), Some(handle)) = (
            text("providerId", "provider"),
            text("providerHandleId", "sessionId"),
        ) else {
            return failed("Import requires providerId and providerHandleId".into());
        };
        let Some(cwd) = text("cwd", "cwd") else {
            return failed("Import requires cwd from the selected provider session".into());
        };
        // runInImportWorkspace: the named workspace (its cwd must match), else the
        // folder's directory workspace, created (with its project) when missing.
        let (workspace, outcome) = match self.import_workspace(message, &cwd).await {
            Ok(w) => w,
            Err(e) => return failed(e),
        };
        let replies = self
            .import_into(message, &request_id, &provider, &handle, &cwd, workspace)
            .await;
        let error = replies
            .iter()
            .find(|r| r.pointer("/payload/status") == Some(&json!("agent_create_failed")))
            .map(|r| {
                r.pointer("/payload/error")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            });
        match outcome {
            ImportOutcome::None => {}
            ImportOutcome::Native(rollback) => {
                if error.is_some() {
                    crate::workspaces::create::rollback_import(rollback).await;
                }
            }
            ImportOutcome::Node(token) => {
                let body =
                    json!({ "op": "import-done", "conn": "", "token": token, "error": error });
                let _ = self
                    .node_post("/internal/front/agent-workspace", &body)
                    .await;
            }
        }
        replies
    }

    /// The import itself, in `workspace` (`importProviderSessionNow`).
    async fn import_into(
        self: &Arc<Self>,
        message: &Value,
        request_id: &str,
        provider: &str,
        handle: &str,
        cwd: &str,
        workspace: Option<String>,
    ) -> Vec<Value> {
        let failed = |error: String| {
            vec![json!({ "type": "status", "payload": {
                "status": "agent_create_failed", "requestId": request_id, "error": error,
            }})]
        };
        let canon = |p: &str| crate::realpath::canonicalize(expand_home(p)).ok();
        let labels = message.get("labels").cloned().unwrap_or(json!({}));
        let holder = {
            let state = self.state.lock().unwrap();
            state
                .agents
                .iter()
                .filter(|(_, a)| {
                    let stored = a.record.get("persistence");
                    a.str("provider") == Some(provider)
                        && ["sessionId", "nativeHandle"]
                            .iter()
                            .any(|key| stored.and_then(|p| p[key].as_str()) == Some(handle))
                })
                .map(|(id, a)| {
                    let archived = a.record.get("archivedAt").is_some_and(|v| !v.is_null());
                    (id.clone(), archived, a.str("cwd").unwrap_or("").to_string())
                })
                .min_by_key(|(_, archived, _)| *archived)
        };
        if let Some((id, archived, held_cwd)) = holder {
            if !archived {
                return failed(format!("Provider session is already imported: {handle}"));
            }
            if canon(&held_cwd) != canon(&cwd) {
                return failed(format!(
                    "Provider session cwd does not match import cwd: {handle}"
                ));
            }
            if let Err(error) = self.restore_archived(&id).await {
                return failed(error);
            }
            let reply = {
                let mut state = self.state.lock().unwrap();
                let Some(agent) = state.agents.get_mut(&id) else {
                    return failed(format!("Agent not found: {id}"));
                };
                agent.record.remove("archivedAt");
                if let Some(ws) = &workspace {
                    agent.record.insert("workspaceId".into(), json!(ws));
                }
                if let (Some(Value::Object(have)), Value::Object(add)) =
                    (agent.record.get_mut("labels"), &labels)
                {
                    for (k, v) in add {
                        have.insert(k.clone(), v.clone());
                    }
                }
                self.persist(agent);
                self.publish(&mut state, &id);
                id.clone()
            };
            self.ensure_history(&reply).await;
            let state = self.state.lock().unwrap();
            let agent = &state.agents[&reply];
            return vec![json!({ "type": "status", "payload": {
                "status": "agent_resumed", "agentId": reply, "requestId": request_id,
                "agent": self.snapshot(agent), "timelineSize": agent.timeline.rows.len(),
            }})];
        }
        let resume = json!({
            "provider": provider, "sessionId": handle, "nativeHandle": handle,
            "metadata": { "cwd": cwd },
        });
        let mut config = json!({ "provider": provider, "cwd": cwd });
        if let Some(p) = self.provider(provider) {
            match p.import_config(handle, cwd).await {
                Ok(Value::Object(known)) => config.as_object_mut().unwrap().extend(known),
                Ok(_) => {}
                Err(error) => return failed(error),
            }
        }
        let mut request = json!({ "config": config, "labels": labels });
        if let Some(ws) = &workspace {
            request["workspaceId"] = json!(ws);
        }
        let mut reply = self.create(&request, &request_id, Some(&resume));
        // Async histories (the Claude sidecar) load before the client reads.
        self.load_resumed(&mut reply).await;
        self.title_import(&mut reply);
        vec![reply]
    }

    /// Names an imported session after its first prompt, as the import list does. Without this
    /// a folder of them comes in as so many "Untitled session"s.
    fn title_import(&self, reply: &mut Value) {
        let Some(id) = reply.pointer("/payload/agentId").and_then(Value::as_str) else {
            return;
        };
        let id = id.to_owned();
        let title = {
            let state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get(&id) else {
                return;
            };
            if !auto_title::untitled(&agent.record) {
                return;
            }
            agent
                .timeline
                .rows
                .iter()
                .map(|row| &row.item)
                .filter(|item| item["type"] == "user_message")
                .filter_map(|item| item["text"].as_str())
                .find_map(auto_title::provisional_title)
        };
        let Some(title) = title else { return };
        let named = self.mutate_with(&id, false, |agent| {
            agent.record.insert("title".into(), json!(title));
            Ok(())
        });
        if named.is_ok() && reply["payload"]["agent"].is_object() {
            reply["payload"]["agent"]["title"] = json!(title);
        }
    }

    /// The workspace an import lands in: the requested one when its cwd matches,
    /// else the folder's directory workspace. None when workspaces are not
    /// served here or by a linked Node.
    async fn import_workspace(
        self: &Arc<Self>,
        message: &Value,
        cwd: &str,
    ) -> Result<(Option<String>, ImportOutcome), String> {
        let requested = message
            .get("workspaceId")
            .and_then(Value::as_str)
            .filter(|w| !w.is_empty());
        if crate::workspaces::registry::global().is_some() {
            let (id, rollback) =
                crate::workspaces::create::import_workspace(cwd, requested).await?;
            let outcome = rollback.map_or(ImportOutcome::None, ImportOutcome::Native);
            return Ok((Some(id), outcome));
        }
        if self.node.get().is_none() {
            return Ok((requested.map(str::to_owned), ImportOutcome::None));
        }
        let mut body = json!({ "op": "import", "conn": "", "cwd": cwd });
        if let Some(id) = requested {
            body["workspaceId"] = json!(id);
        }
        match self
            .node_post("/internal/front/agent-workspace", &body)
            .await
        {
            Some((200, reply)) => Ok((
                reply
                    .get("workspaceId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                reply
                    .get("token")
                    .and_then(Value::as_str)
                    .map_or(ImportOutcome::None, |t| ImportOutcome::Node(t.to_string())),
            )),
            Some((_, reply)) => Err(reply["error"]
                .as_str()
                .unwrap_or("Failed to import agent")
                .to_string()),
            None => Err("The workspace service is unavailable".into()),
        }
    }

    /// `refresh_agent_request`: unarchives the agent, interrupts a running turn,
    /// and reloads its timeline from the provider's stored session under a new
    /// epoch (`reloadAgentSession` + `hydrateTimelineFromProvider`).
    async fn refresh(self: &Arc<Self>, message: &Value) -> Vec<Value> {
        let request_id = message.get("requestId").and_then(Value::as_str);
        let key = message.get("agentId").and_then(Value::as_str).unwrap_or("");
        let fail = |error: String| {
            request_id
                .map(|r| {
                    json!({ "type": "rpc_error", "payload": {
                        "requestId": r, "requestType": "refresh_agent_request",
                        "error": error, "code": "agent_refresh_failed",
                    }})
                })
                .into_iter()
                .collect::<Vec<_>>()
        };
        let id = {
            let state = self.state.lock().unwrap();
            let id = match Self::resolve(&state, key) {
                Ok(id) => id,
                Err(_) => return fail(format!("Agent not found: {key}")),
            };
            let record = &state.agents[&id].record;
            if !record.get("persistence").is_some_and(Value::is_object) {
                return fail(format!(
                    "Agent {id} cannot be refreshed because it lacks persistence"
                ));
            }
            id
        };
        if let Err(error) = self.restore_archived(&id).await {
            return fail(error);
        }
        let id = {
            let mut state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get_mut(&id) else {
                return fail(format!("Agent not found: {id}"));
            };
            agent.record.remove("archivedAt");
            agent.forget_queued();
            agent.stops += 1;
            if let Some(cancel) = &agent.cancel {
                let _ = cancel.send(true);
            }
            id
        };
        for _ in 0..100 {
            let running = self
                .state
                .lock()
                .unwrap()
                .agents
                .get(&id)
                .is_some_and(|a| a.status == "running");
            if !running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // `reloadAgentSession`: the next turn starts the provider afresh, with the settings,
        // tools and sign-in there are then.
        let provider = {
            let state = self.state.lock().unwrap();
            state.agents.get(&id).and_then(|a| self.provider_of(a))
        };
        if let Some(provider) = provider.filter(|p| p.can_reopen(&id)) {
            if let Err(error) = provider.close(&id).await {
                tracing::warn!(agent = %id, %error, "could not close the session a reload replaces");
            }
        }
        if let Some(agent) = self.state.lock().unwrap().agents.get_mut(&id) {
            if agent.status != "running" {
                agent.process_closed();
            }
            agent.timeline = new_timeline();
            agent.hydrated = false;
        }
        self.ensure_history(&id).await;
        let mut state = self.state.lock().unwrap();
        let Some(agent) = state.agents.get_mut(&id) else {
            return fail(format!("Agent not found: {id}"));
        };
        let size = agent.timeline.rows.len();
        self.persist(agent);
        self.emit_replacement(agent, &id, None);
        self.publish(&mut state, &id);
        request_id
            .map(|r| {
                json!({ "type": "status", "payload": {
                    "status": "agent_refreshed", "agentId": id, "requestId": r,
                    "timelineSize": size,
                }})
            })
            .into_iter()
            .collect()
    }

    /// True when the provider computes draft features natively.
    pub fn provider_draft_features_supported(&self, provider: &str) -> bool {
        self.provider(provider)
            .is_some_and(|p| p.draft_features("", &Value::Null).is_some())
    }

    /// `agentManager.listDraftFeatures`: None when the provider does not compute draft
    /// features natively.
    pub async fn draft_features(
        &self,
        provider: &str,
        cwd: &str,
        config: &Value,
    ) -> Option<Result<Value, String>> {
        let future = self.provider(provider)?.draft_features(cwd, config)?;
        Some(future.await)
    }

    /// A provider's models (config.json `models` applied), fetched once per cut.
    async fn catalog(
        &self,
        cache: &mut HashMap<String, Vec<Value>>,
        cwd: &str,
        provider: &str,
    ) -> Vec<Value> {
        if let Some(models) = cache.get(provider) {
            return models.clone();
        }
        let discovered = match self.provider(provider) {
            Some(p) => tokio::time::timeout(provider_refresh_timeout(&self.home), p.models(cwd))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(json!([])),
            None => {
                cache.insert(provider.to_string(), Vec::new());
                return Vec::new();
            }
        };
        let models = self.effective_models(provider, discovered);
        cache.insert(provider.to_string(), models.clone());
        models
    }

    /// One clean cut: (resolved id, outcome). An empty `message` keeps the
    /// agent's provider, account and model. `reason` goes on the marker. With `stop_work` (the
    /// user asked for it) background work of the session is stopped rather than refusing the cut.
    async fn cut(
        self: &Arc<Self>,
        key: &str,
        message: &Value,
        reason: &str,
        stop_work: bool,
    ) -> (String, Result<(), String>) {
        let key = key.to_string();
        let resolved = Self::resolve(&self.state.lock().unwrap(), &key);
        if let Ok(id) = resolved {
            self.ensure_history(&id).await;
        }
        let respond = |agent_id: &str, error: Option<String>| {
            (agent_id.to_string(), error.map_or(Ok(()), Err))
        };
        let target = |field: &str| message.get(field).cloned();
        let moves = ["provider", "providerAccountId", "model"]
            .iter()
            .any(|key| message.get(key).is_some());
        let plan = (|| {
            let state = self.state.lock().unwrap();
            let id = Self::resolve(&state, &key)?;
            let agent = &state.agents[&id];
            if agent.status == "running" {
                return Err(
                    "Wait for the agent to finish its turn before making a clean cut.".to_string(),
                );
            }
            if !stop_work {
                agent.check_session_work("a clean cut")?;
            }
            let rows = &agent.timeline.rows;
            let start = rows
                .iter()
                .rposition(|r| r.item.get("cleanCut").is_some())
                .unwrap_or(0);
            let selected = &rows[start..];
            let previous = selected
                .first()
                .and_then(|r| r.item.get("cleanCut"))
                .cloned();
            let has_new = selected
                .iter()
                .any(|r| r.item.get("type").and_then(Value::as_str) == Some("user_message"));
            let provider = target("provider")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| agent.str("provider").unwrap_or("").to_string());
            let model = match target("model") {
                Some(Value::String(m)) => Some(m),
                Some(_) => None,
                None if provider == agent.str("provider").unwrap_or("") => {
                    agent.config_str("model").map(str::to_owned)
                }
                None => None,
            };
            let Some(target) = self.provider(&provider) else {
                return Err(format!("Provider {provider} is not available"));
            };
            if chat::is_chat(&self.home, agent.str("cwd").unwrap_or(""))
                && !chat::supported(&*target)
            {
                return Err(chat::unsupported(&provider));
            }
            if let Some(to) = message
                .get("providerAccountId")
                .filter(|_| provider == agent.str("provider").unwrap_or(""))
            {
                let from = agent
                    .record
                    .get("config")
                    .and_then(|c| c.get("providerAccountId"));
                provider_rpc::check_account_change(
                    &self.home,
                    Path::new(&user_home()),
                    &provider,
                    from.map(Value::as_str),
                    to.as_str(),
                )?;
            }
            let account = message.get("providerAccountId").or_else(|| {
                let same = provider == agent.str("provider").unwrap_or("");
                let config = agent.record.get("config").filter(|_| same);
                config.and_then(|c| c.get("providerAccountId"))
            });
            let account = account.map(|v| v.as_str().map(str::to_owned));
            self.check_account_model(&provider, account, model.as_deref())?;
            let transcript = has_new.then(|| clean_cut_transcript(selected));
            if transcript.is_none() && (previous.is_none() || !moves) {
                return Err(NOTHING_TO_SUMMARISE.to_string());
            }
            Ok((
                id,
                agent.str("cwd").unwrap_or("").to_string(),
                provider,
                model,
                transcript,
                previous,
            ))
        })();
        let (id, cwd, provider_id, model, transcript, previous) = match plan {
            Ok(plan) => plan,
            Err(e) => return respond(&key, Some(e)),
        };
        // Until this returns, however it ends, messages wait.
        let _hold = self.hold_messages(&id);
        let account = message
            .get("providerAccountId")
            .map(|v| v.as_str().map(str::to_owned));
        let mut summary_model = None;
        let mut summary_usage = Map::new();
        let (mut summary, reused) = match transcript {
            Some(transcript) => {
                let prompt = clean_cut_prompt(&transcript, &cwd);
                let candidates = self
                    .summary_candidates(&cwd, &provider_id, model.clone())
                    .await;
                let mut last_error = String::new();
                let mut written = None;
                for (candidate, candidate_model, thinking) in candidates {
                    let Some(provider) = self.provider(&candidate) else {
                        continue;
                    };
                    // Another provider's summary model runs on its default account.
                    let account = if candidate == provider_id {
                        account.clone()
                    } else {
                        None
                    };
                    let (candidate_model, thinking) =
                        self.guest_one_shot(&candidate, candidate_model, thinking);
                    match one_shot_billed(
                        &self.home,
                        provider,
                        &cwd,
                        candidate_model.clone(),
                        thinking,
                        account,
                        prompt.clone(),
                        &mut summary_usage,
                    )
                    .await
                    {
                        Ok(text) => {
                            summary_model = candidate_model;
                            written = Some(summary_from_reply(&text));
                            break;
                        }
                        Err(e) => {
                            tracing::warn!(agent = %id, provider = %candidate, error = %e, "clean cut summary candidate failed");
                            last_error = e;
                        }
                    }
                }
                match written {
                    Some(summary) => (summary, false),
                    None => {
                        return respond(
                            &id,
                            Some(format!("The summary could not be written: {last_error}")),
                        )
                    }
                }
            }
            None => (
                previous
                    .as_ref()
                    .and_then(|p| p.get("summary"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                true,
            ),
        };
        // A turn may have started while the summary was written. Checked before the session is
        // closed, and again after, so the cut never replaces a conversation in use.
        let idle = |agent: Option<&Agent>| {
            match agent {
            None => Err(format!("Agent {id} not found")),
            Some(a) if a.status == "running" => Err(
                "The agent started another turn before the clean cut was made. Try again when it is done."
                    .to_string(),
            ),
            Some(a) if stop_work => Ok(self.provider_of(a)),
            Some(a) => a.check_session_work("a clean cut").map(|()| self.provider_of(a)),
        }
        };
        // Another cut may have landed meanwhile (the user's and an automatic one): that one
        // stands, unless this one also moves the chat.
        let landed = |agent: Option<&Agent>| {
            let last = agent.and_then(|a| {
                let mut rows = a.timeline.rows.iter().rev();
                rows.find_map(|r| r.item.get("cleanCut"))
            });
            !reused && !moves && last != previous.as_ref()
        };
        if landed(self.state.lock().unwrap().agents.get(&id)) {
            return respond(&id, None);
        }
        let (old_provider, stopped) = {
            let state = self.state.lock().unwrap();
            let agent = state.agents.get(&id);
            match idle(agent) {
                Ok(provider) => (provider, agent.map(Agent::session_work).unwrap_or_default()),
                Err(e) => return respond(&id, Some(e)),
            }
        };
        // The open session holds the old conversation: closed before the next turn can reach it.
        if let Some(old) = old_provider {
            if let Err(error) = old.close(&id).await {
                tracing::warn!(agent = %id, %error, "could not close the session a clean cut replaces");
            }
        }
        let mut state = self.state.lock().unwrap();
        if let Err(e) = idle(state.agents.get(&id)) {
            return respond(&id, Some(e));
        }
        if landed(state.agents.get(&id)) {
            return respond(&id, None);
        }
        self.cancel_subagents(&mut state, &id, &stopped.subagents);
        if let Some(note) = stopped.note() {
            summary.push_str(&note);
        }
        let agent = state.agents.get_mut(&id).unwrap();
        agent.process_closed();
        let previous_handle = agent.record.get("persistence").cloned();
        let previous_session = previous_handle
            .as_ref()
            .and_then(|p| p.get("sessionId"))
            .cloned();
        let previous_provider = agent.str("provider").unwrap_or("").to_string();
        // A carried-over summary still stands for the context the earlier cut replaced.
        let previous_tokens = if reused {
            previous
                .as_ref()
                .and_then(|p| p.get("previousContextTokens"))
                .cloned()
        } else {
            let usage = agent.record.get("lastUsage");
            usage
                .and_then(|u| u.get("contextWindowUsedTokens"))
                .cloned()
        };
        let previous_account = agent
            .record
            .get("config")
            .and_then(|c| c.get("providerAccountId"))
            .cloned();
        let previous_model = agent.config_str("model").map(str::to_owned);
        let moved = provider_id != previous_provider;
        // What the old session ran with (records Node wrote keep it).
        agent.record.remove("runtimeInfo");
        let config = agent.record.entry("config").or_insert_with(|| json!({}));
        if let Some(config) = config.as_object_mut() {
            for (field, key) in [
                ("providerAccountId", "providerAccountId"),
                ("model", "model"),
                ("thinkingOptionId", "thinkingOptionId"),
            ] {
                match message.get(key) {
                    Some(Value::Null) if field != "providerAccountId" => {
                        config.remove(field);
                    }
                    Some(v) => {
                        config.insert(field.into(), v.clone());
                    }
                    None if moved => {
                        config.remove(field);
                    }
                    None => {}
                }
            }
            // These ids belong to the provider that defined them (`startFreshAgentSession`).
            if moved {
                for field in ["modeId", "featureValues", "providerOptions"] {
                    config.remove(field);
                }
                if !chat::is_chat(&self.home, &cwd) {
                    self.default_mode(&provider_id, config);
                }
            }
        }
        if moved {
            let mode = agent.config_str("modeId").map(str::to_owned);
            agent.record.insert("lastModeId".into(), json!(mode));
            agent.record.remove("features");
        }
        agent.record.insert("provider".into(), json!(provider_id));
        self.pin_agent_account(agent);
        let session_id = uuid::Uuid::new_v4().to_string();
        let assigns = self
            .provider(&provider_id)
            .is_some_and(|p| p.assigns_session_id());
        agent.record.insert(
            "persistence".into(),
            if assigns {
                Value::Null
            } else {
                json!({ "provider": provider_id, "sessionId": session_id,
                        "metadata": { "conversationId": session_id, "cwd": cwd } })
            },
        );
        let mut marker = json!({
            "summary": summary,
            "previousProvider": previous_provider,
            "provider": provider_id,
            "reason": reason,
        });
        if let Some(session) = previous_session {
            marker["previousSessionId"] = session;
        }
        if let Some(model) = previous_model {
            marker["previousModel"] = json!(model);
        }
        if let Some(model) = agent.config_str("model") {
            marker["model"] = json!(model);
        }
        if let Some(model) = &summary_model {
            marker["summaryModel"] = json!(model);
        }
        if !summary_usage.is_empty() {
            marker["summaryUsage"] = json!(summary_usage);
        }
        if let Some(tokens) = previous_tokens.filter(|t| t.as_f64().is_some_and(|t| t > 0.0)) {
            marker["previousContextTokens"] = tokens;
        }
        if reused {
            marker["reusedSummary"] = json!(true);
        }
        // Kept on the record (timelines are not persisted) so a restart keeps the summary and
        // an archived chat can walk back through every earlier provider session.
        let mut link = marker.clone();
        link["at"] = json!(now());
        if let Some(account) = previous_account {
            link["previousProviderAccountId"] = account;
        }
        // The provider's own handle: some name more than the session's id (Pi's a file).
        if let Some(handle) = previous_handle.filter(Value::is_object) {
            link["previousHandle"] = handle;
        }
        let chain = agent
            .record
            .entry("cleanCutChain")
            .or_insert_with(|| json!([]));
        if let Some(chain) = chain.as_array_mut() {
            chain.push(link);
        }
        reset_usage(&mut agent.record);
        let item = clean_cut_item(marker);
        let frame = self.append_row(agent, &id, item, None);
        self.emit(&id, EventKind::Stream, frame);
        agent.record.insert("updatedAt".into(), json!(now()));
        self.persist(agent);
        self.publish(&mut state, &id);
        respond(&id, None)
    }

    /// Records the provider's session id in the agent's handle, making one when the agent
    /// has none yet. True when the handle changed.
    fn note_session(&self, agent: &mut Agent, session: &str) -> bool {
        if session.is_empty() {
            return false;
        }
        let before = agent.record.get("persistence").cloned();
        // The provider's own handle when it is already this session's (Pi's names a file).
        let own = agent
            .str("id")
            .and_then(|id| self.provider_of(agent)?.persistence_handle(id))
            .filter(|h| h.get("sessionId").and_then(Value::as_str) == Some(session));
        let handle = match (own, before.clone()) {
            (Some(own), _) => own,
            (None, Some(Value::Object(mut handle))) => {
                handle.insert("sessionId".into(), json!(session));
                handle.insert("nativeHandle".into(), json!(session));
                Value::Object(handle)
            }
            (None, _) => json!({
                "provider": agent.str("provider"), "sessionId": session, "nativeHandle": session,
                "metadata": { "conversationId": session, "cwd": agent.str("cwd") },
            }),
        };
        let changed = before.as_ref() != Some(&handle);
        agent.record.insert("persistence".into(), handle);
        changed
    }

    /// Merges what the provider reports about its conversation into the handle.
    fn refresh_persistence(&self, agent: &mut Agent) {
        let Some(provider) = self.provider_of(agent) else {
            return;
        };
        if let Some(handle) = agent
            .str("id")
            .and_then(|id| provider.persistence_handle(id))
        {
            agent.record.insert("persistence".into(), handle);
            return;
        }
        let Some(persistence) = agent
            .record
            .get_mut("persistence")
            .and_then(Value::as_object_mut)
        else {
            return;
        };
        let session = persistence
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(Value::Object(extra)) = provider.persistence_metadata(&session) {
            let metadata = persistence.entry("metadata").or_insert_with(|| json!({}));
            if let Some(metadata) = metadata.as_object_mut() {
                metadata.extend(extra);
            }
        }
    }

    /// Ends a turn: run state, attention, persistence, waiters. True when queued prompts
    /// remain, so the agent stays running for them.
    fn finish(self: &Arc<Self>, id: &str, turn_id: &str, terminal: Option<Value>) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(agent) = state.agents.get_mut(id) else {
            return false;
        };
        // Another turn took over: ending this one must not make the agent look idle, or a
        // clean cut closes the session under the turn that runs.
        let active = agent.active_turn.as_ref().map(|t| t.0.as_str());
        if !turn_id.is_empty() && active.is_some_and(|active| active != turn_id) {
            tracing::warn!(agent = %id, turn = turn_id, "a turn ended after another took over");
            return false;
        }
        let kind = terminal
            .as_ref()
            .and_then(|t| t.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("turn_completed");
        // A deferred prompt (plan approval) stays open on the idle agent.
        self.clear_permissions(agent, id, true, None);
        let awaiting = !agent.permissions.is_empty();
        agent.cancel = None;
        self.refresh_persistence(agent);
        agent.last_message = Some(std::mem::take(&mut agent.turn_text)).filter(|t| !t.is_empty());
        let (reply, _) = std::mem::take(&mut agent.reply);
        if let Some(preview) = reply_preview::of(&reply) {
            // On the record: the preview outlives a restart.
            agent
                .record
                .insert("lastReplyPreview".into(), json!(preview));
        }
        let queued = !agent.queue.is_empty();
        let at = now();
        agent.record.insert("updatedAt".into(), json!(at));
        agent.record.insert("lastActivityAt".into(), json!(at));
        if queued {
            // The continuation runs next; stay running.
            agent.active_turn = Some((format!("turn-{}", uuid::Uuid::new_v4()), at));
            Self::arm_cancel(agent);
        } else {
            agent.cancel_rx = None;
            agent.active_turn = None;
            agent.idle_since_ms = Some(lifecycle::now_ms());
            match kind {
                "turn_failed" => {
                    agent.status = "error";
                    let error = terminal
                        .as_ref()
                        .and_then(|t| t.get("error"))
                        .and_then(Value::as_str)
                        .unwrap_or("Turn failed");
                    agent.record.insert("lastError".into(), json!(error));
                    agent.record.insert("requiresAttention".into(), json!(true));
                    agent
                        .record
                        .insert("attentionReason".into(), json!("error"));
                    agent.record.insert("attentionTimestamp".into(), json!(at));
                }
                "turn_canceled" => agent.status = "idle",
                _ if awaiting => {
                    agent.status = "idle";
                    agent.record.insert("requiresAttention".into(), json!(true));
                    agent
                        .record
                        .insert("attentionReason".into(), json!("permission"));
                }
                _ => {
                    agent.status = "idle";
                    agent.record.insert("requiresAttention".into(), json!(true));
                    agent
                        .record
                        .insert("attentionReason".into(), json!("finished"));
                    agent.record.insert("attentionTimestamp".into(), json!(at));
                }
            }
            // The turn an archive cut off.
            if agent.is_archived() {
                agent.clear_attention();
            }
            for waiter in agent.waiters.drain(..) {
                let _ = waiter.send(());
            }
        }
        if !queued && !agent.is_archived() {
            self.note_usage_limit(id, agent, kind, terminal.as_ref());
            match kind {
                "turn_failed" => self.raise_attention(agent, "error", None),
                "turn_canceled" => {}
                _ if awaiting => {}
                _ => self.raise_attention(agent, "finished", None),
            }
        }
        let auto_archive = if queued {
            None
        } else if agent.is_working() {
            Self::hold_auto_archive(agent);
            None
        } else {
            agent.auto_archive.take()
        };
        self.persist(agent);
        self.index_text(id, agent);
        self.publish(&mut state, id);
        drop(state);
        if let Some(worktree) = auto_archive {
            let hub = self.clone();
            let id = id.to_string();
            tokio::spawn(async move { hub.auto_archive(&id, worktree, AUTO_ARCHIVE_GRACE).await });
        } else if !queued && kind == "turn_completed" {
            let hub = self.clone();
            let id = id.to_string();
            tokio::spawn(async move { hub.cut_past_limit(&id).await });
        }
        queued
    }

    /// `registerAgentAutoArchive`: the agent's turn ended; archive it, and the
    /// worktree made for it.
    async fn auto_archive(self: &Arc<Self>, id: &str, worktree: Option<Value>, grace: Duration) {
        // Node arms auto-archive only after `agent_created` is out, and its archive does
        // slower async work first, so a client reading the new worktree straight after
        // the create still sees it. A turn that ends at once (fakes, cached replies)
        // must not archive before that read; wait a beat.
        tokio::time::sleep(grace).await;
        // At work again: it is due when that ends.
        if let Some(agent) = self.state.lock().unwrap().agents.get_mut(id) {
            if agent.is_working() {
                agent.auto_archive = Some(worktree);
                return Self::hold_auto_archive(agent);
            }
        }
        if let Err(error) = self.archive(id) {
            tracing::warn!(agent = %id, %error, "auto-archive failed");
        }
        if let Some(worktree) = worktree {
            // The front owns workspace archive (FROGG_RS_NATIVE_WORKSPACES).
            if let Some(registry) = crate::workspaces::registry::global() {
                let deps = crate::workspaces::archive::Deps {
                    registry,
                    ctx: crate::workspaces::git::Ctx::load(),
                    hub: Some(self.clone()),
                    conn: None,
                };
                if let Err(error) =
                    crate::workspaces::archive::archive_created_worktree(&deps, &worktree).await
                {
                    tracing::warn!(agent = %id, %error, "auto-archive of the agent's worktree failed");
                }
                return;
            }
            let body = json!({ "op": "archive-worktree", "createdWorktree": worktree });
            if self
                .node_post("/internal/front/agent-workspace", &body)
                .await
                .is_none()
            {
                tracing::warn!(agent = %id, "auto-archive of the agent's worktree failed");
            }
        }
    }

    /// Whether a Node worker is attached over the session channel.
    pub(crate) fn has_node(&self) -> bool {
        self.node.get().is_some()
    }

    pub(crate) async fn node_post(&self, path: &str, body: &Value) -> Option<(u16, Value)> {
        let node = self.node.get()?;
        let url = node.upstream.borrow().clone()?;
        node.proxy
            .post_json_timeout(
                &url,
                path,
                (crate::http_proxy::FRONT_SECRET_HEADER, &node.secret),
                body,
                Duration::from_secs(600),
            )
            .await
    }

    /// `create_agent_request` with the workspace side done by Node: the worktree
    /// asked for, the caller's or given workspace, or a directory workspace.
    pub(crate) async fn create_in_workspace(
        self: &Arc<Self>,
        message: Value,
        front: String,
    ) -> Value {
        let request_id = message
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let failed = |error: String, code: Option<Value>| {
            let mut payload = json!({
                "status": "agent_create_failed", "requestId": request_id, "error": error,
            });
            // `errorCode` is optional on the wire, never null.
            if let Some(code) = code.filter(Value::is_string) {
                payload["errorCode"] = code;
            }
            json!({ "type": "status", "payload": payload })
        };
        let provider_id = message
            .pointer("/config/provider")
            .and_then(Value::as_str)
            .unwrap_or("");
        if self.provider(provider_id).is_none() {
            return failed(format!("Provider {provider_id} is not available"), None);
        }
        let caller = match message.get("callerAgentId").and_then(Value::as_str) {
            None => Value::Null,
            Some(caller) => {
                let state = self.state.lock().unwrap();
                match state.agents.get(caller) {
                    Some(agent) => json!({ "id": caller, "cwd": agent.str("cwd"),
                                           "workspaceId": agent.record.get("workspaceId") }),
                    None => return failed(format!("Caller agent {caller} not found"), None),
                }
            }
        };
        // The front owns workspaces (FROGG_RS_NATIVE_WORKSPACES): provision here.
        let (status, reply) = if crate::workspaces::registry::global().is_some() {
            match crate::workspaces::create::provision_for_agent(&message, &caller, self.clone())
                .await
            {
                Ok(reply) => (200, reply),
                Err((error, code)) => (422, json!({ "error": error, "code": code })),
            }
        } else {
            let body =
                json!({ "op": "provision", "conn": front, "message": message, "caller": caller });
            let Some(reply) = self
                .node_post("/internal/front/agent-workspace", &body)
                .await
            else {
                return failed("The workspace service is unavailable".into(), None);
            };
            reply
        };
        if status != 200 {
            let error = reply
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Failed to create agent");
            return failed(error.to_string(), reply.get("code").cloned());
        }
        let mut request = message.clone();
        // An agent MCP create may name a cwd inside the workspace (`mcp_support.rs`).
        request["config"]["cwd"] = message
            .get("_mcpCwd")
            .filter(|c| c.is_string())
            .or_else(|| reply.get("cwd"))
            .cloned()
            .unwrap_or(Value::Null);
        request["workspaceId"] = reply.get("workspaceId").cloned().unwrap_or(Value::Null);
        if let Some(labels) = reply.get("labels") {
            request["labels"] = labels.clone();
        }
        request["_createdWorktree"] = reply.get("createdWorktree").cloned().unwrap_or(Value::Null);
        let created = self.create(&request, &request_id, None);
        if let (Some(job), Some(id)) = (
            reply.get("setupJob").filter(|j| j.is_object()),
            created
                .pointer("/payload/agentId")
                .and_then(Value::as_str)
                .filter(|_| created.pointer("/payload/status") == Some(&json!("agent_created"))),
        ) {
            crate::workspaces::create::spawn_agent_setup(self.clone(), id.to_string(), job);
        }
        if created.pointer("/payload/status") != Some(&json!("agent_created")) {
            if let Some(worktree) = reply.get("createdWorktree").filter(|w| !w.is_null()) {
                if let Some(registry) = crate::workspaces::registry::global() {
                    let deps = crate::workspaces::archive::Deps {
                        registry,
                        ctx: crate::workspaces::git::Ctx::load(),
                        hub: Some(self.clone()),
                        conn: None,
                    };
                    let _ =
                        crate::workspaces::archive::archive_created_worktree(&deps, worktree).await;
                } else {
                    let body = json!({ "op": "archive-worktree", "createdWorktree": worktree });
                    let _ = self
                        .node_post("/internal/front/agent-workspace", &body)
                        .await;
                }
            }
        }
        created
    }

    fn cancel(&self, key: &str) -> Result<(String, Value), String> {
        let mut state = self.state.lock().unwrap();
        let id = Self::resolve(&state, key)?;
        let agent = state.agents.get_mut(&id).unwrap();
        if agent.status == "running" && !self.acknowledges_interrupt(agent, &id) {
            return Err(format!(
                "Cannot stop agent {id} because its active run cancellation was not acknowledged"
            ));
        }
        agent.forget_queued();
        agent.stops += 1;
        if let Some(cancel) = &agent.cancel {
            let _ = cancel.send(true);
        }
        let had_prompts = !agent.permissions.is_empty();
        self.clear_permissions(agent, &id, false, None);
        let snapshot = self.snapshot(agent);
        if had_prompts {
            // An idle agent (an open plan approval) has no turn end to do this.
            self.persist(agent);
            self.publish(&mut state, &id);
        }
        Ok((id, snapshot))
    }

    fn wait_response(
        request_id: &str,
        status: &str,
        final_: Value,
        error: Option<String>,
        last: Option<String>,
    ) -> Value {
        json!({ "type": "wait_for_finish_response", "payload": {
            "requestId": request_id, "status": status, "final": final_,
            "error": error, "lastMessage": last,
        }})
    }

    /// Registers a wait in order with the other requests; resolved at once when
    /// the agent is not running or is waiting on a permission.
    fn wait_register(
        &self,
        key: &str,
        request_id: &str,
    ) -> Result<(String, oneshot::Receiver<()>), Value> {
        let mut state = self.state.lock().unwrap();
        let id = Self::resolve(&state, key)
            .map_err(|e| Self::wait_response(request_id, "error", Value::Null, Some(e), None))?;
        let agent = state.agents.get_mut(&id).unwrap();
        let (tx, rx) = oneshot::channel();
        let held = agent.cutting.as_ref().is_some_and(|c| c.holds());
        if held || (agent.status == "running" && agent.permissions.is_empty()) {
            agent.waiters.push(tx);
        } else {
            let _ = tx.send(());
        }
        Ok((id, rx))
    }

    /// The answer once `rx` resolves. Without a `timeout_ms`, or with 0, it waits as long as
    /// the turn takes.
    async fn wait_complete(
        &self,
        id: &str,
        request_id: &str,
        rx: oneshot::Receiver<()>,
        timeout_ms: Option<u64>,
    ) -> Value {
        let timed_out = match timeout_ms.filter(|ms| *ms > 0) {
            Some(ms) => tokio::time::timeout(Duration::from_millis(ms), rx)
                .await
                .is_err(),
            None => {
                let _ = rx.await;
                false
            }
        };
        let state = self.state.lock().unwrap();
        let Some(agent) = state.agents.get(id) else {
            let error = Some(format!("Agent {id} not found"));
            return Self::wait_response(request_id, "error", Value::Null, error, None);
        };
        let status = if timed_out {
            "timeout"
        } else if !agent.permissions.is_empty() {
            "permission"
        } else if agent.status == "error" {
            "error"
        } else {
            "idle"
        };
        let last = agent.last_message.clone();
        // `resolveWaitForFinishError`.
        let error = (status == "error").then(|| {
            let error = agent.str("lastError").filter(|e| !e.trim().is_empty());
            error.unwrap_or("Agent failed").to_string()
        });
        Self::wait_response(request_id, status, self.snapshot(agent), error, last)
    }

    fn delete(&self, key: &str) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        let id = Self::resolve(&state, key)?;
        let agent = state.agents.remove(&id).unwrap();
        let removed: Vec<String> = state
            .subagents
            .keys()
            .filter(|(p, _)| p == &id)
            .map(|(_, s)| s.clone())
            .collect();
        for sub in removed {
            state.subagents.remove(&(id.clone(), sub.clone()));
            self.emit(
                &id,
                EventKind::Subagents,
                json!({ "type": "agent.provider_subagents.update", "payload": {
                    "kind": "remove", "parentAgentId": id, "subagentId": sub }}),
            );
        }
        if let Some(cancel) = &agent.cancel {
            let _ = cancel.send(true);
        }
        if side_chat::parent_of(&agent.record).is_some() {
            self.erase(&agent);
        } else {
            self.release(&agent);
        }
        self.remove_files(&agent);
        self.text.remove(&id);
        self.sent.remove(&id);
        state.sync_seq += 1;
        self.emit(
            &id,
            EventKind::Update,
            json!({ "type": "agent_update", "payload": {
                "kind": "remove", "agentId": id, "generation": self.generation, "seq": state.sync_seq,
            }}),
        );
        self.forget_work(&mut state, &id, &agent);
        drop(state);
        self.close_side_chats(&id);
        Ok(id)
    }

    /// `archiveForClose`, for `close_items_request`: `(agentId, archivedAt)`.
    pub fn archive_for_close(&self, key: &str) -> Result<(String, String), String> {
        self.archive(key)
    }

    /// Archives an agent and the agents it started (`archiveAgent`), so none of them goes on
    /// working unseen.
    fn archive(&self, key: &str) -> Result<(String, String), String> {
        let (id, at) = self.archive_one(key)?;
        self.archive_children(&id);
        Ok((id, at))
    }

    /// `cascadeArchiveChildren`: archives the children of an archived agent, and theirs. One in
    /// another workspace, or open in someone's tab, becomes an agent of its own instead.
    fn archive_children(&self, root: &str) {
        let mut parents = VecDeque::from([root.to_string()]);
        while let Some(parent) = parents.pop_front() {
            let children: Vec<(String, bool)> = {
                let state = self.state.lock().unwrap();
                let workspace = state.agents.get(&parent).and_then(|a| a.str("workspaceId"));
                let children = state.agents.iter().filter(|(_, a)| {
                    a.parent() == Some(parent.as_str())
                        && a.record.get("archivedAt").is_none_or(Value::is_null)
                });
                children
                    .map(|(id, a)| {
                        let own = a.str("workspaceId");
                        let elsewhere = own.is_some() && workspace.is_some() && own != workspace;
                        (id.clone(), elsewhere || a.has_open_tab())
                    })
                    .collect()
            };
            for (child, detach) in children {
                let done = if detach {
                    self.mutate_with(&child, false, |agent| {
                        agent.detach();
                        Ok(())
                    })
                    .map(|_| ())
                } else {
                    // An archived one is not listed again, so a loop of parents ends.
                    parents.push_back(child.clone());
                    self.archive_one(&child).map(|_| ())
                };
                if let Err(error) = done {
                    tracing::warn!(agent = %child, %parent, %error, "could not archive a child agent");
                }
            }
        }
    }

    fn archive_one(&self, key: &str) -> Result<(String, String), String> {
        let at = now();
        let earlier = {
            let state = self.state.lock().unwrap();
            let id = Self::resolve(&state, key)?;
            self.earlier_conversations(&state, &state.agents[&id])
        };
        let id = self.mutate(key, |agent| {
            if let Some(cancel) = &agent.cancel {
                let _ = cancel.send(true);
            }
            agent.forget_queued();
            agent.stops += 1;
            let id = agent.str("id").unwrap_or(key).to_string();
            self.clear_permissions(agent, &id, false, None);
            agent.clear_attention();
            agent.record.insert("archivedAt".into(), json!(at));
            self.archive_native(agent, earlier);
            agent.process_closed();
            Ok(())
        })?;
        self.release_todo_claims(&id);
        self.close_side_chats(&id);
        Ok((id, at))
    }

    /// `ProviderSubagentStore.apply`: the update payload to send, if any.
    fn apply_subagent(
        state: &mut State,
        parent: &str,
        provider: &Value,
        event: &Value,
    ) -> Option<Value> {
        let sub_id = event.get("id")?.as_str()?.to_string();
        let key = (parent.to_string(), sub_id.clone());
        match event.get("type")?.as_str()? {
            "remove" => {
                state.subagents.remove(&key);
                Some(json!({ "kind": "remove", "parentAgentId": parent, "subagentId": sub_id }))
            }
            "timeline" => {
                let entry = state.subagents.entry(key).or_insert_with(|| Subagent {
                    descriptor: Value::Null,
                    timeline: new_timeline(),
                });
                let seq = entry.timeline.next_seq;
                let timestamp = event
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(now);
                let item = event.get("item").cloned().unwrap_or(Value::Null);
                let item = item_limit::limit(item);
                entry.timeline.rows.push(timeline::Row {
                    seq,
                    timestamp: timestamp.clone(),
                    item: item.clone(),
                    turn_id: None,
                    provider_message_id: None,
                });
                entry.timeline.next_seq += 1;
                Some(
                    json!({ "kind": "timeline", "parentAgentId": parent, "subagentId": sub_id,
                    "provider": provider, "item": item, "timestamp": timestamp, "seq": seq,
                    "epoch": entry.timeline.epoch }),
                )
            }
            "upsert" => {
                let entry = state.subagents.entry(key).or_insert_with(|| Subagent {
                    descriptor: Value::Null,
                    timeline: new_timeline(),
                });
                let previous = entry.descriptor.clone();
                let timestamp = event
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(now);
                // Sticky fields: omitted keeps, explicit null clears.
                let sticky = |field: &str| match event.get(field) {
                    Some(v) => v.clone(),
                    None => previous.get(field).cloned().unwrap_or(Value::Null),
                };
                let descriptor = json!({
                    "id": sub_id, "parentAgentId": parent, "provider": provider,
                    "title": sticky("title"), "description": sticky("description"),
                    "status": event.get("status").cloned()
                        .or_else(|| previous.get("status").cloned())
                        .unwrap_or(json!("running")),
                    "createdAt": previous.get("createdAt").cloned().unwrap_or(json!(timestamp)),
                    "updatedAt": timestamp,
                    "toolCallId": sticky("toolCallId"), "cwd": sticky("cwd"),
                    "subtitle": sticky("subtitle"), "parentSubagentId": sticky("parentSubagentId"),
                });
                entry.descriptor = descriptor.clone();
                Some(json!({ "kind": "upsert", "subagent": descriptor }))
            }
            _ => None,
        }
    }

    /// `agent.provider_subagents.list.request` / `.timeline.get.request`.
    fn provider_subagents(&self, message: &Value) -> Value {
        let state = self.state.lock().unwrap();
        let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
        let parent = message
            .get("parentAgentId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let parent_ok = Self::resolve(&state, parent).map(|_| ());
        let descriptors = || {
            let mut list: Vec<Value> = state
                .subagents
                .iter()
                .filter(|((p, _), s)| p == parent && !s.descriptor.is_null())
                .map(|(_, s)| s.descriptor.clone())
                .collect();
            list.sort_by(|a, b| a["createdAt"].as_str().cmp(&b["createdAt"].as_str()));
            list
        };
        if message["type"] == "agent.provider_subagents.list.request" {
            let (subagents, error) = match parent_ok {
                Ok(()) => (descriptors(), Value::Null),
                Err(e) => (Vec::new(), json!(e)),
            };
            return json!({ "type": "agent.provider_subagents.list.response", "payload": {
                "requestId": request_id, "parentAgentId": parent, "subagents": subagents,
                "error": error }});
        }
        let sub_id = message
            .get("subagentId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let direction = message.get("direction").and_then(Value::as_str).unwrap_or(
            if message.get("cursor").is_some() {
                "after"
            } else {
                "tail"
            },
        );
        let found = parent_ok.and_then(|()| {
            state
                .subagents
                .get(&(parent.to_string(), sub_id.to_string()))
                .filter(|s| !s.descriptor.is_null())
                .ok_or_else(|| "Provider subagent not found".to_string())
        });
        let mut payload = match found {
            Ok(sub) => {
                let limit = message
                    .get("limit")
                    .and_then(Value::as_f64)
                    .unwrap_or(if direction == "after" { 0.0 } else { 200.0 });
                let options = timeline::FetchOptions {
                    direction: serde_json::from_value(json!(direction)).ok(),
                    cursor: message
                        .get("cursor")
                        .and_then(|c| serde_json::from_value(c.clone()).ok()),
                    limit: Some(limit),
                };
                let result = sub.timeline.fetch(&options);
                json!({ "provider": sub.descriptor["provider"], "epoch": result.epoch,
                    "reset": result.reset, "staleCursor": result.stale_cursor, "gap": result.gap,
                    "window": result.window, "hasOlder": result.has_older, "hasNewer": result.has_newer,
                    "rows": result.rows.iter().map(|r| json!({
                        "item": r.item, "timestamp": r.timestamp, "seq": r.seq })).collect::<Vec<_>>(),
                    "error": null })
            }
            Err(e) => json!({ "provider": null, "epoch": "", "reset": false, "staleCursor": false,
                "gap": false, "window": { "minSeq": 0, "maxSeq": 0, "nextSeq": 0 },
                "hasOlder": false, "hasNewer": false, "rows": [], "error": e }),
        };
        payload["requestId"] = request_id;
        payload["parentAgentId"] = json!(parent);
        payload["subagentId"] = json!(sub_id);
        payload["direction"] = json!(direction);
        json!({ "type": "agent.provider_subagents.timeline.get.response", "payload": payload })
    }

    /// Stops what the agent's provider holds for it (process, session).
    fn release(&self, agent: &Agent) {
        // Callers that keep the agent clear `process_live` themselves.
        let (Some(provider), Some(id)) =
            (self.provider_of(agent), agent.str("id").map(str::to_owned))
        else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        tokio::spawn(async move {
            if let Err(error) = provider.close(&id).await {
                tracing::debug!(agent = %id, %error, "provider close failed");
            }
        });
    }

    /// `list_commands_request`: an agent's slash commands, or a draft config's.
    async fn list_commands(self: &Arc<Self>, message: &Value) -> Value {
        let request_id = message
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let key = message.get("agentId").and_then(Value::as_str).unwrap_or("");
        let reply = |agent_id: &str, commands: Value, error: Option<String>| {
            json!({ "type": "list_commands_response", "payload": {
                "agentId": agent_id, "commands": commands, "error": error, "requestId": request_id,
            }})
        };
        let target = {
            let state = self.state.lock().unwrap();
            match Self::resolve(&state, key) {
                Ok(id) => {
                    let agent = &state.agents[&id];
                    let mut config = agent.record.get("config").cloned().unwrap_or(json!({}));
                    if chat::is_chat(&self.home, agent.str("cwd").unwrap_or("")) {
                        config["chat"] = json!(true);
                    }
                    if let (Some(obj), Some(p)) =
                        (config.as_object_mut(), agent.record.get("persistence"))
                    {
                        obj.insert("persistence".into(), p.clone());
                    }
                    agent.str("provider").map(|p| {
                        (
                            Some(id.clone()),
                            p.to_string(),
                            agent.str("cwd").unwrap_or("").to_string(),
                            config,
                        )
                    })
                }
                Err(_) => message.get("draftConfig").and_then(|draft| {
                    let provider = draft.get("provider")?.as_str()?.to_string();
                    let cwd = expand_home(draft.get("cwd").and_then(Value::as_str).unwrap_or(""))
                        .to_string_lossy()
                        .into_owned();
                    Some((None, provider, cwd, draft.clone()))
                }),
            }
        };
        let Some((agent_id, provider_id, cwd, config)) = target else {
            return reply(key, json!([]), Some(format!("Agent not found: {key}")));
        };
        let live = agent_id.as_ref().and_then(|id| {
            let state = self.state.lock().unwrap();
            self.provider_of(state.agents.get(id)?)
        });
        let Some(provider) = live.or_else(|| self.provider(&provider_id)) else {
            return reply(
                key,
                json!([]),
                Some(format!("Provider {provider_id} is not available")),
            );
        };
        match provider
            .list_commands(agent_id.as_deref(), &cwd, config)
            .await
        {
            Ok(commands) => reply(key, commands, None),
            Err(e) => reply(key, json!([]), Some(e)),
        }
    }
}

impl Agent {
    fn fresh(record: Map<String, Value>) -> Self {
        Self {
            record,
            status: "idle",
            active_turn: None,
            timeline: timeline::Timeline {
                epoch: uuid::Uuid::new_v4().to_string(),
                rows: Vec::new(),
                next_seq: 1,
            },
            permissions: Vec::new(),
            cancel: None,
            cancel_rx: None,
            queue: VecDeque::new(),
            cutting: None,
            stops: 0,
            attached_prompts: VecDeque::new(),
            env: Vec::new(),
            native: Arc::default(),
            shell: Default::default(),
            setup_note: None,
            side_context: None,
            waiters: Vec::new(),
            last_message: None,
            turn_text: String::new(),
            reply: Default::default(),
            hydrated: false,
            auto_resume: None,
            resume_attempts: 0,
            auto_archive: None,
            unconfirmed_mode: None,
            mode_before_plan: None,
            process_live: false,
            plugin_env: Vec::new(),
            held_provider: None,
            process_since_ms: None,
            idle_since_ms: None,
            work: Default::default(),
        }
    }

    /// A stored agent the daemon has not resumed: closed until its next prompt.
    fn restored(record: Map<String, Value>, _archived: bool) -> Self {
        let mut agent = Self::fresh(record);
        session_usage::restore(&mut agent.record);
        agent.status = "closed";
        // Open prompts do not survive a restart.
        agent.drop_permission_attention();
        agent
    }

    /// The agent that started this one (`getParentAgentIdFromLabels`).
    fn parent(&self) -> Option<&str> {
        let label = self.record.get("labels")?.get(PARENT_AGENT_ID_LABEL)?;
        label.as_str().map(str::trim).filter(|p| !p.is_empty())
    }

    /// `hasOpenAgentTab`.
    fn has_open_tab(&self) -> bool {
        let labels = self.record.get("labels").and_then(Value::as_object);
        labels.is_some_and(|labels| {
            labels
                .iter()
                .any(|(k, v)| k.starts_with(OPEN_AGENT_TAB_PREFIX) && v == "true")
        })
    }

    /// `detachedAgentLabelPatch`: drops the parent link and any open-tab labels.
    fn detach(&mut self) {
        if self.parent().is_none() {
            return;
        }
        if let Some(Value::Object(labels)) = self.record.get_mut("labels") {
            labels
                .retain(|k, _| k != PARENT_AGENT_ID_LABEL && !k.starts_with(OPEN_AGENT_TAB_PREFIX));
        }
    }

    /// Called before the agent's mode becomes `next`.
    fn note_mode_before_plan(&mut self, next: &Value) {
        let now = self.config_str("modeId").filter(|m| *m != "plan");
        if let (true, Some(now)) = (next == "plan", now) {
            self.mode_before_plan = Some(now.to_owned());
        }
    }

    /// The provider holds no session for this agent any more.
    fn process_closed(&mut self) {
        self.process_live = false;
        self.held_provider = None;
        self.setup_note = None;
        self.process_since_ms = None;
        self.idle_since_ms = None;
        self.work.session_closed();
    }

    /// Stops asking for attention for a permission prompt that is gone.
    fn drop_permission_attention(&mut self) {
        if self.str("attentionReason") == Some("permission") {
            self.clear_attention();
        }
    }

    fn clear_attention(&mut self) {
        self.record.insert("requiresAttention".into(), json!(false));
        self.record.insert("attentionReason".into(), Value::Null);
        self.record.insert("attentionTimestamp".into(), Value::Null);
    }

    fn is_archived(&self) -> bool {
        self.record.get("archivedAt").is_some_and(|v| !v.is_null())
    }

    /// The status Node reports for the stored record (`lastStatus`): a closed agent
    /// keeps the one it was loaded with, as Node lists agents it has not resumed.
    fn last_status(&self) -> &str {
        match self.status {
            "closed" => self.str("lastStatus").unwrap_or("closed"),
            status => status,
        }
    }
}

/// `formatTurnFailedMessage`.
fn failure_text(event: &Value) -> String {
    let part = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or("").trim();
    let (error, code, diagnostic) = (part("error"), part("code"), part("diagnostic"));
    let mut parts = vec![if error.is_empty() {
        "Provider run failed"
    } else {
        error
    }
    .to_string()];
    if !code.is_empty() {
        parts.push(format!("code: {code}"));
    }
    if !diagnostic.is_empty() && diagnostic != error {
        parts.push(diagnostic.to_string());
    }
    parts.join("\n\n")
}

/// What a new agent's config is stored with.
const CONFIG_KEYS: [&str; 9] = [
    "modeId",
    "model",
    "thinkingOptionId",
    "providerAccountId",
    "featureValues",
    "providerOptions",
    "toolPolicy",
    "systemPrompt",
    "mcpServers",
];

/// `resolveAndValidateCreateAgentMode` for a mode asked for by name. Models and thinking levels
/// pass: a provider may know more of them than it lists.
fn check_mode(
    provider: &dyn Provider,
    id: &str,
    config: &Map<String, Value>,
) -> Result<(), String> {
    let mode = config.get("modeId").and_then(Value::as_str);
    let Some(mode) = mode.filter(|m| !m.is_empty() && provider.knows_modes()) else {
        return Ok(());
    };
    let modes = provider.modes();
    let known: Vec<&str> = modes
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str())
        .collect();
    if known.contains(&mode) {
        return Ok(());
    }
    let known = match known.is_empty() {
        true => "(none)".to_string(),
        false => known.join(", "),
    };
    Err(format!(
        "Invalid mode '{mode}' for provider '{id}'. Available modes: {known}"
    ))
}

fn model_not_permitted(model: &str, provider: &str) -> String {
    format!("Model '{model}' is not permitted for the provider account selected for '{provider}'")
}

/// Runs one hidden turn on a fresh session and returns the assistant's reply.
/// Tools are denied on the spot; the attempt is abandoned after 150 s.
async fn one_shot(
    home: &std::path::Path,
    provider: Arc<dyn Provider>,
    cwd: &str,
    model: Option<String>,
    thinking: Option<String>,
    account: Option<Option<String>>,
    prompt: String,
) -> Result<String, String> {
    let mut usage = Map::new();
    one_shot_billed(
        home, provider, cwd, model, thinking, account, prompt, &mut usage,
    )
    .await
}

/// As [`one_shot`]; adds what the run used to `usage` (`addUsage`), however it ends.
#[allow(clippy::too_many_arguments)]
async fn one_shot_billed(
    home: &std::path::Path,
    provider: Arc<dyn Provider>,
    cwd: &str,
    model: Option<String>,
    thinking: Option<String>,
    account: Option<Option<String>>,
    prompt: String,
    usage: &mut Map<String, Value>,
) -> Result<String, String> {
    let mut input = TurnInput {
        agent_id: format!("{}{}", provider::INTERNAL_PREFIX, uuid::Uuid::new_v4()),
        cwd: cwd.to_string(),
        prompt,
        session_id: uuid::Uuid::new_v4().to_string(),
        model,
        mode_id: None,
        thinking_option_id: thinking,
        provider_options: None,
        provider_account_id: account,
        persistence: None,
        config: json!({}),
        ..Default::default()
    };
    if chat::is_chat(home, cwd) && chat::supported(&*provider) {
        chat::apply(&mut input);
    }
    let agent_id = input.agent_id.clone();
    let (tx, mut rx) = mpsc::channel(64);
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let task = tokio::spawn(provider.run_turn(input, tx, cancel_rx));
    let collect = async {
        let mut text = String::new();
        let mut failure = None;
        while let Some(event) = rx.recv().await {
            match event {
                ProviderEvent::Permission { reply, .. } => {
                    let _ = reply.send(json!({ "behavior": "deny",
                        "message": "Tools are unavailable. Answer from the transcript alone." }));
                }
                ProviderEvent::DeferredPermission { .. } => {}
                ProviderEvent::Stream(event) => match event.get("type").and_then(Value::as_str) {
                    Some("timeline")
                        if event.pointer("/item/type") == Some(&json!("assistant_message")) =>
                    {
                        text.push_str(
                            event
                                .pointer("/item/text")
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                        );
                    }
                    Some("turn_completed") => add_usage(usage, event.get("usage")),
                    Some("turn_failed") => {
                        failure = event
                            .get("error")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                    }
                    _ => {}
                },
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(text),
        }
    };
    let result = tokio::time::timeout(Duration::from_secs(150), collect)
        .await
        .unwrap_or_else(|_| Err("The summariser did not finish in time.".into()));
    task.abort();
    let _ = provider.close(&agent_id).await;
    result
}

/// The chat side of a conversation for a clean-cut summary: user and assistant
/// messages, tool names with short arguments, todos, errors and earlier cuts.
fn clean_cut_transcript(rows: &[timeline::Row]) -> String {
    const HEAD: usize = 20_000;
    const TAIL: usize = 280_000;
    let mut lines = Vec::new();
    for row in rows {
        let item = &row.item;
        let text = |key: &str| {
            item.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        match item.get("type").and_then(Value::as_str).unwrap_or("") {
            "user_message" => lines.push(format!("User: {}", text("text"))),
            "assistant_message" => match lines.last_mut() {
                Some(last) if last.starts_with("Assistant: ") => {
                    last.push_str(item.get("text").and_then(Value::as_str).unwrap_or(""))
                }
                _ => lines.push(format!(
                    "Assistant: {}",
                    item.get("text").and_then(Value::as_str).unwrap_or("")
                )),
            },
            "tool_call" => {
                let mut args = item
                    .pointer("/detail/input")
                    .map(Value::to_string)
                    .unwrap_or_default();
                if args.len() > 200 {
                    let mut cut = 200;
                    while !args.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    args.truncate(cut);
                    args.push('…');
                }
                lines.push(format!("Tool: {} {args}", text("name")));
            }
            "todo" => lines.push(format!(
                "Todo: {}",
                item.get("items").map(Value::to_string).unwrap_or_default()
            )),
            "error" => lines.push(format!("Error: {}", text("message"))),
            "compaction" => {
                if let Some(summary) = item.pointer("/cleanCut/summary").and_then(Value::as_str) {
                    lines.push(format!("Earlier summary: {summary}"));
                }
            }
            _ => {}
        }
    }
    let transcript = lines.join("\n");
    if transcript.len() <= HEAD + TAIL {
        return transcript;
    }
    let mut head = HEAD;
    while !transcript.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = transcript.len() - TAIL;
    while !transcript.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n[... middle of the conversation omitted ...]\n{}",
        &transcript[..head],
        &transcript[tail..]
    )
}

fn clean_cut_prompt(transcript: &str, cwd: &str) -> String {
    [
        "You are writing a handover note so a fresh coding agent can continue a session without its history.",
        "Do not use any tools: you have no access to the workspace. Answer from the transcript alone,",
        "in a single reply.",
        "",
        &format!("Workspace: {cwd}"),
        "",
        "The transcript below shows user messages, assistant messages and the tool calls the agent made",
        "(names and short arguments only; tool output is omitted). The workspace files already contain",
        "the agent's changes, so describe them by file and purpose rather than repeating code.",
        "",
        "Write a concise summary (aim for under 600 words) in Markdown with these sections:",
        "- Goal: what the user is trying to achieve overall.",
        "- User decisions and constraints: every explicit instruction, preference or rejected approach,",
        "  quoting the user where the wording matters.",
        "- Done so far: what was changed, which files, and what was verified (tests, builds).",
        "- In progress: what was happening when the conversation ended, including open problems.",
        "- Next steps: what the agent should do next, if known.",
        "",
        "Reply with JSON only: {\"summary\": \"<the Markdown summary>\"}.",
        "",
        "<transcript>",
        transcript,
        "</transcript>",
    ]
    .join("\n")
}

/// `{"summary": ...}` when the model followed the format, else the whole reply.
fn summary_from_reply(reply: &str) -> String {
    let trimmed = reply
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|v| v.get("summary").and_then(Value::as_str).map(str::to_owned))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| reply.trim().to_string())
}

/// The summary of the latest clean cut when no prompt has followed it yet.
fn pending_clean_cut_summary(rows: &[timeline::Row]) -> Option<String> {
    for row in rows.iter().rev() {
        match row.item.get("type").and_then(Value::as_str) {
            Some("user_message") => return None,
            Some("compaction") => {
                if let Some(summary) = row
                    .item
                    .pointer("/cleanCut/summary")
                    .and_then(Value::as_str)
                {
                    return Some(summary.to_string());
                }
            }
            _ => {}
        }
    }
    None
}

/// The timeline item of a clean cut.
/// `addUsage`: the token counts and cost a clean cut's marker names.
fn add_usage(total: &mut Map<String, Value>, usage: Option<&Value>) {
    for key in [
        "inputTokens",
        "cachedInputTokens",
        "outputTokens",
        "totalCostUsd",
    ] {
        let Some(value) = usage.and_then(|u| u.get(key)).filter(|v| v.is_number()) else {
            continue;
        };
        let sum = match total.get(key) {
            None => value.clone(),
            Some(old) => match (old.as_u64(), value.as_u64()) {
                (Some(a), Some(b)) => json!(a + b),
                _ => json!(old.as_f64().unwrap_or(0.0) + value.as_f64().unwrap_or(0.0)),
            },
        };
        total.insert(key.into(), sum);
    }
}

/// The context is empty as of now (a clean cut, `/clear`), so neither the context meter nor
/// the composer's "Cache expired" warning reports the conversation that is gone. What the
/// session spent stays in `sessionUsage`.
fn reset_usage(record: &mut Map<String, Value>) {
    record.insert("lastUsage".into(), json!({ "contextWindowUsedTokens": 0 }));
    record.insert("lastUsageAt".into(), json!(now()));
}

fn clean_cut_item(marker: Value) -> Value {
    json!({ "type": "compaction", "status": "completed", "trigger": "manual", "cleanCut": marker })
}

/// The latest clean cut on an agent's record.
fn last_cut(record: &Map<String, Value>) -> Option<&Value> {
    record.get("cleanCutChain")?.as_array()?.last()
}

/// [`pending_clean_cut_summary`] while the timeline could not be loaded: the record's latest
/// cut, when no prompt was sent after it.
fn unsent_cut_summary(record: &Map<String, Value>, rows: &[timeline::Row]) -> Option<String> {
    if !rows.is_empty() {
        return None;
    }
    let summary = last_cut(record)?.get("summary").and_then(Value::as_str);
    summary.filter(|_| cut_is_unsent(record)).map(str::to_owned)
}

/// True when no prompt was sent after the agent's latest clean cut.
fn cut_is_unsent(record: &Map<String, Value>) -> bool {
    let at = last_cut(record).and_then(|c| c.get("at")?.as_str());
    let prompted = record.get("lastUserMessageAt").and_then(Value::as_str);
    at.is_some_and(|at| prompted.is_none_or(|prompted| prompted <= at))
}

/// The record's field for a clean cut's summary that still waits for a prompt that can carry it.
const HELD_SUMMARY: &str = "heldCutSummary";

/// True for `/name …`, but not for a message that starts with a path (`/etc/hosts is wrong`).
/// A skill of a subfolder has both a slash and a colon (`/apps/web:deploy`).
fn is_slash_command(prompt: &str) -> bool {
    let name = prompt.trim_start().strip_prefix('/');
    name.and_then(|n| n.split(char::is_whitespace).next())
        .is_some_and(|n| !n.is_empty() && (!n.contains('/') || n.contains(':')))
}

fn prepend_clean_cut_summary(prompt: &str, summary: &str) -> String {
    [
        "<clean_cut_summary>",
        "This conversation continues earlier work in this workspace. The earlier conversation was ended",
        "to save tokens (a clean cut) and is not available to you; this is a summary of it. The workspace",
        "files already reflect that work, so read them rather than assuming their contents.",
        "",
        summary.trim(),
        "</clean_cut_summary>",
        "",
        "The user's message follows.",
        "",
        "",
    ]
    .join("\n")
        + prompt
}

/// The user's home folder (`os.homedir()`).
pub(crate) fn user_home() -> String {
    // `HOME`, else the account's own; on Windows the user profile, whatever `HOME` says.
    #[allow(deprecated)]
    let home = std::env::home_dir().filter(|h| !h.as_os_str().is_empty());
    let home = home.unwrap_or_else(std::env::temp_dir);
    home.to_string_lossy().into_owned()
}

fn expand_home(cwd: &str) -> PathBuf {
    PathBuf::from(crate::files::expand_tilde(cwd))
}

fn rpc_error(request_id: &str, request_type: &str, error: &str) -> Value {
    json!({ "type": "rpc_error", "payload": {
        "requestId": request_id, "requestType": request_type, "error": error, "code": "agent_error",
    }})
}

/// The settings a config request changes, under their stored config keys.
fn config_changes(message: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let mut take = |from: &Value, key: &str, to: &str| {
        if let Some(value) = from.get(key) {
            out.insert(to.into(), value.clone());
        }
    };
    match message.get("type").and_then(Value::as_str) {
        Some("set_agent_feature_request") => {
            if let Some(feature) = message.get("featureId").and_then(Value::as_str) {
                let value = message.get("value").cloned().unwrap_or(Value::Null);
                out.insert("featureValues".into(), json!({ feature: value }));
            }
        }
        Some("agent.config.apply.request") => {
            let config = message.get("config").unwrap_or(&Value::Null);
            take(config, "modelId", "model");
            take(config, "modeId", "modeId");
            take(config, "thinkingOptionId", "thinkingOptionId");
            if let Some(features) = config.get("featureValues").and_then(Value::as_object) {
                if !features.is_empty() {
                    out.insert("featureValues".into(), json!(features));
                }
            }
        }
        Some("set_agent_mode_request") => take(message, "modeId", "modeId"),
        Some("set_agent_model_request") => take(message, "modelId", "model"),
        _ => take(message, "thinkingOptionId", "thinkingOptionId"),
    }
    out
}

/// Puts refused `changes` back to their value in `before`, except any changed again since.
fn restore_config(config: &mut Value, before: &Value, changes: &Map<String, Value>) {
    let Some(config) = config.as_object_mut() else {
        return;
    };
    for (key, value) in changes {
        let old = before.get(key);
        if let (Some(current), Value::Object(features)) = (config.get_mut(key), value) {
            restore_config(current, old.unwrap_or(&Value::Null), features);
            continue;
        }
        if config.get(key).unwrap_or(&Value::Null) != value {
            continue;
        }
        match old {
            Some(old) => config.insert(key.clone(), old.clone()),
            None => config.remove(key),
        };
    }
}

fn action_response(
    kind: &str,
    request_id: &str,
    key: &str,
    result: Result<String, String>,
) -> Value {
    let (agent_id, error) = match result {
        Ok(id) => (id, None),
        Err(e) => (key.to_string(), Some(e)),
    };
    json!({ "type": kind, "payload": {
        "requestId": request_id, "agentId": agent_id, "accepted": error.is_none(),
        "error": error.map(err_text),
    }})
}

#[cfg(test)]
pub(crate) mod tests;

const FROGG_MCP_SERVER: &str = "frogg";

/// An injected `frogg` server from an earlier run (`isInternalFroggMcpServer`).
fn is_internal_frogg_mcp(server: &Value) -> bool {
    matches!(
        server.get("type").and_then(Value::as_str),
        Some("http" | "sse")
    ) && server
        .get("url")
        .and_then(Value::as_str)
        .and_then(|u| u.split_once("://"))
        .map(|(_, rest)| rest.find('/').map(|i| &rest[i..]).unwrap_or(""))
        .map(|path| path.split(['?', '#']).next().unwrap_or("") == "/mcp/agents")
        .unwrap_or(false)
}

/// `/internal/front/mcp` -> what to inject: on, with an inject URL and the token.
fn mcp_injection(info: &Value) -> Option<(String, String)> {
    if info.get("enabled") == Some(&Value::Bool(false)) {
        return None;
    }
    let url = info.get("injectUrl").and_then(Value::as_str)?;
    let token = info.get("capabilityToken").and_then(Value::as_str)?;
    Some((url.to_string(), token.to_string()))
}

const PARENT_AGENT_ID_LABEL: &str = "frogg.parent-agent-id";
const OPEN_AGENT_TAB_PREFIX: &str = "frogg.open-agent-tab.";

/// `promptPreview`: whitespace collapsed, at most 120 UTF-16 units with an ellipsis.
fn prompt_preview(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let units: Vec<u16> = collapsed.encode_utf16().collect();
    if units.len() <= 120 {
        return collapsed;
    }
    format!("{}…", String::from_utf16_lossy(&units[..119]))
}
const NOTHING_TO_SUMMARISE: &str = "There is no conversation to summarise yet.";

/// `DEFAULT_STRUCTURED_GENERATION_PROVIDERS`: cheap models by name, with the
/// thinking option to prefer.
const CHEAP_SUMMARY_MODELS: &[(&str, Option<&str>)] = &[
    ("haiku", None),
    ("gpt-5.4-mini", Some("low")),
    ("minimax-m3", None),
    ("nemotron-3-super", None),
];

/// `withThinking`: the preferred option when the model offers it, else its default.
fn thinking_for(model: &Value, preferred: Option<&str>) -> Option<String> {
    let offered = |id: &str| {
        model
            .get("thinkingOptions")
            .and_then(Value::as_array)
            .is_some_and(|o| {
                o.iter()
                    .any(|t| t.get("id").and_then(Value::as_str) == Some(id))
            })
    };
    preferred
        .filter(|p| offered(p))
        .or_else(|| model.get("defaultThinkingOptionId").and_then(Value::as_str))
        .map(str::to_owned)
}

/// Names of the uploaded files that rode along with a prompt (`files: [{name}]` on the
/// user_message row), so every device shows them as chips.
fn uploaded_file_names(message: &Value) -> Vec<Value> {
    message
        .get("attachments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|a| a.get("type").and_then(Value::as_str) == Some("uploaded_file"))
        .filter_map(|a| a.get("fileName").and_then(Value::as_str))
        .map(|n| json!({ "name": n }))
        .collect()
}

#[cfg(test)]
mod uploaded_file_names_tests {
    use super::*;

    #[test]
    fn reads_uploaded_file_names_only() {
        let m = json!({"text":"x","attachments":[
            {"type":"uploaded_file","id":"u","fileName":"deck.pdf","mimeType":"application/pdf","size":3,"path":"/p"},
            {"type":"github_pr","number":1}]});
        assert_eq!(uploaded_file_names(&m), vec![json!({"name":"deck.pdf"})]);
        assert!(uploaded_file_names(&json!({"text":"x"})).is_empty());
    }
}

/// `formatProviderDiagnostic` from `diagnostic-utils.ts`.
fn format_provider_diagnostic(name: &str, entries: &[(&str, String)]) -> String {
    std::iter::once(name.to_string())
        .chain(entries.iter().map(|(l, v)| format!("  {l}: {v}")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `METADATA_GENERATION_PROMPT_PREFIX`: the daemon's own title-generation runs.
const METADATA_GENERATION_PROMPT_PREFIX: &str =
    "Generate metadata for a coding agent based on the user prompt.";
/// True for the first prompt of a session the daemon ran for itself (titles, summaries).
fn is_internal_prompt(first: &str) -> bool {
    first.starts_with(METADATA_GENERATION_PROMPT_PREFIX)
        || first.starts_with(CLEAN_CUT_SUMMARY_PROMPT_FIRST_LINE)
        || first.starts_with(auto_title::PROMPT_PREFIX)
}

/// `CLEAN_CUT_SUMMARY_PROMPT_FIRST_LINE`: clean-cut handover summaries.
const CLEAN_CUT_SUMMARY_PROMPT_FIRST_LINE: &str = "You are writing a handover note so a fresh coding agent can continue a session without its history.";

/// What every provider appends to its system prompt (`composeSystemPromptParts`): the chat's own
/// prompt, what the daemon adds (`daemonAppendSystemPrompt`) and how to link files.
pub(crate) fn agent_system_prompt(config: &Value) -> String {
    let part = |key: &str| config.get(key).and_then(Value::as_str).unwrap_or("");
    join_system_prompt_parts(&[
        part("systemPrompt"),
        part("daemonAppendSystemPrompt"),
        PATH_LINK_PROMPT,
    ])
}

/// Trims each part and joins the non-empty ones with a blank line.
pub(crate) fn join_system_prompt_parts(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Claude `relocateNativeSession`: copies the session's transcript from one config dir's
/// project folder into the other's, so a resume on the new account finds its history.
fn relocate_claude_session(
    cwd: &str,
    session: Option<&str>,
    from: &Path,
    to: &Path,
) -> Result<(), String> {
    let session = session.ok_or("This conversation has no Claude session id to move.")?;
    let source = claude_history::find_transcript(&[from.to_path_buf()], cwd, session)
        .ok_or_else(|| {
            format!(
                "No Claude transcript for session {session} under {}. The conversation has to have been saved before it can be moved to another account.",
                from.display()
            )
        })?;
    let destination = claude_history::project_dir(to, cwd).join(format!("{session}.jsonl"));
    if source == destination {
        return Ok(());
    }
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::copy(&source, &destination).map_err(|e| e.to_string())?;
    Ok(())
}
