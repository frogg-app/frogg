//! Feedback Loop plugin wire types (hand-written, not generated).
//!
//! Stores are byte-compatible with the Python tools (`items.py`, `feedback.py`): every
//! struct carries `#[serde(flatten)] extra` so fields this crate does not model round-trip
//! untouched. RPCs use the `feedback_loop.` prefix; `.request` → `.response`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const FL_OWNER: &str = "frogg.feedback-loop";
pub const CREATED_BY_LABEL: &str = "frogg.createdBy";
/// Value stamped into `frogg.createdBy` for agents this plugin creates.
pub const CREATED_BY_VALUE: &str = "plugin:frogg.feedback-loop";
pub const ITEM_LABEL: &str = "fl.item";
pub const THREAD_LABEL: &str = "fl.thread";
pub const LEAD_ITEM_ID: &str = "lead";
pub const PREFIX: &str = "feedback_loop.";

/// Message names (`<name>.request` → `<name>.response`).
pub mod msg {
    pub const SNAPSHOT: &str = "feedback_loop.snapshot";
    pub const SUBSCRIBE: &str = "feedback_loop.subscribe";
    pub const UNSUBSCRIBE: &str = "feedback_loop.unsubscribe";
    pub const CONFIG_GET: &str = "feedback_loop.config.get";
    pub const CONFIG_SET: &str = "feedback_loop.config.set";
    pub const ITEM_MOVE: &str = "feedback_loop.item.move";
    pub const ITEM_DONE: &str = "feedback_loop.item.done";
    pub const ITEM_ASSIGN: &str = "feedback_loop.item.assign";
    pub const ITEM_ARCHIVE: &str = "feedback_loop.item.archive";
    pub const ITEM_RESTORE: &str = "feedback_loop.item.restore";
    pub const ITEM_ARCHIVE_DONE: &str = "feedback_loop.item.archive_done";
    pub const THREAD_POST: &str = "feedback_loop.thread.post";
    pub const THREAD_REPLY: &str = "feedback_loop.thread.reply";
    pub const THREAD_APPROVE: &str = "feedback_loop.thread.approve";
    pub const ACTION_DECIDE: &str = "feedback_loop.action.decide";
    pub const UPLOAD: &str = "feedback_loop.upload";
    /// Reads a render or upload from the site dir: `{path}` → `{mime, dataBase64, size}`.
    pub const FILE: &str = "feedback_loop.file";
    pub const PEOPLE: &str = "feedback_loop.people";
    pub const WORKER_STATUS: &str = "feedback_loop.worker.status";
    pub const WORKER_RESTART: &str = "feedback_loop.worker.restart";
    /// Server push: [`super::Change`].
    pub const CHANGED: &str = "feedback_loop.changed";

    pub const ALL: &[&str] = &[
        SNAPSHOT,
        SUBSCRIBE,
        UNSUBSCRIBE,
        CONFIG_GET,
        CONFIG_SET,
        ITEM_MOVE,
        ITEM_DONE,
        ITEM_ASSIGN,
        ITEM_ARCHIVE,
        ITEM_RESTORE,
        ITEM_ARCHIVE_DONE,
        THREAD_POST,
        THREAD_REPLY,
        THREAD_APPROVE,
        ACTION_DECIDE,
        UPLOAD,
        FILE,
        PEOPLE,
        WORKER_STATUS,
        WORKER_RESTART,
    ];
    /// RPCs a Viewer may call.
    pub const READ_ONLY: &[&str] = &[
        SNAPSHOT,
        SUBSCRIBE,
        UNSUBSCRIBE,
        CONFIG_GET,
        FILE,
        PEOPLE,
        WORKER_STATUS,
    ];

    pub fn request(name: &str) -> String {
        format!("{name}.request")
    }
    pub fn response(name: &str) -> String {
        format!("{name}.response")
    }
}

type Extra = Map<String, Value>;

// ---------- items.json / archive.json ----------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Render {
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_caption: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// Issue number as a string (or a stray non-ticket id).
    #[serde(deserialize_with = "de_id")]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renders: Option<Vec<Render>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignees: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_by: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

fn de_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    match Value::deserialize(d)? {
        Value::String(s) => Ok(s),
        Value::Number(n) => Ok(n.to_string()),
        v => Err(serde::de::Error::custom(format!("bad id {v}"))),
    }
}

/// `items.json` / `archive.json` document.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemsDoc {
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------- feedback.json ----------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "type")]
    pub mime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionCard {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub items: Vec<String>,
    /// `proposed` | `confirmed` | `cancelled`.
    #[serde(default)]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// `reviewer` | `agent`.
    #[serde(default)]
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// `user` | `agent` | `system` | `integration`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<Attachment>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionCard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// One feedback entry in `feedback.json` (a thread on an item, or `itemId: "lead"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    #[serde(deserialize_with = "de_id")]
    pub item_id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub created_at: String,
    /// `new` | `queued` | `in-progress` | `waiting` | `in-review` | `addressed` | `failed` | `note`.
    #[serde(default)]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addressed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renders_refreshed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ack: Option<Value>,
    #[serde(default)]
    pub history: Vec<Value>,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackDoc {
    #[serde(default)]
    pub feedback: Vec<Thread>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------- activity.json (map itemId → entry) ----------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityLine {
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub seq: Option<i64>,
    #[serde(default)]
    pub turn: Option<u32>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<bool>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityTurn {
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub steps: u32,
    #[serde(default)]
    pub edits: Vec<String>,
    #[serde(default)]
    pub cmds: u32,
    #[serde(default)]
    pub tests: bool,
    #[serde(default)]
    pub reads: u32,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEntry {
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub fid: Option<String>,
    #[serde(default)]
    pub steps: u32,
    #[serde(default)]
    pub last_seq: i64,
    #[serde(default)]
    pub lines: Vec<ActivityLine>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub turns: BTreeMap<String, ActivityTurn>,
    #[serde(default)]
    pub turn: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

pub type ActivityDoc = BTreeMap<String, ActivityEntry>;

// ---------- people.json ----------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeopleDoc {
    #[serde(default)]
    pub people: Vec<Person>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------- config ----------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_option_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_account_id: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicPageConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen: Option<String>,
    /// No passphrase (VFL_FEEDBACK_OPEN=1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<bool>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// `$FROGG_HOME/feedback-loop/config.json`. The passphrase lives in `feedback-pass`, never here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gh_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gh_sync: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gh_every_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentConfig>,
    /// `native` | `off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_days: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_page: Option<PublicPageConfig>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// What clients see: config plus derived fields, never secrets.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicConfig {
    #[serde(flatten)]
    pub config: Config,
    #[serde(default)]
    pub has_passphrase: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_site_dir: Option<String>,
}

// ---------- board columns ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Column {
    Backlog,
    Todo,
    InProgress,
    Review,
    Done,
    Blocked,
}

impl Column {
    pub const ALL: [Column; 6] = [
        Column::Backlog,
        Column::Todo,
        Column::InProgress,
        Column::Review,
        Column::Done,
        Column::Blocked,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Column::Backlog => "Backlog",
            Column::Todo => "To do",
            Column::InProgress => "In progress",
            Column::Review => "Review",
            Column::Done => "Done",
            Column::Blocked => "Blocked",
        }
    }
    /// Users may drop cards here (In progress is agent-only).
    pub fn droppable(self) -> bool {
        !matches!(self, Column::InProgress)
    }
}

pub fn column_of(status: &str) -> Column {
    match status {
        "todo" => Column::Todo,
        "iterating" | "rendering" | "failed" => Column::InProgress,
        "in-review" => Column::Review,
        "done" | "no-ui" => Column::Done,
        "blocked" => Column::Blocked,
        _ => Column::Backlog,
    }
}

/// Status a user drop into `col` sets; `None` when the column refuses drops.
pub fn drop_status(col: Column) -> Option<&'static str> {
    match col {
        Column::Backlog => Some("open"),
        Column::Todo => Some("todo"),
        Column::InProgress => None,
        Column::Review => Some("in-review"),
        Column::Done => Some("done"),
        Column::Blocked => Some("blocked"),
    }
}

pub const ITEM_STATUSES: &[&str] = &[
    "todo",
    "pending",
    "rendering",
    "done",
    "no-ui",
    "failed",
    "iterating",
    "in-review",
    "open",
    "closed",
    "blocked",
];
pub const THREAD_STATES: &[&str] = &[
    "new",
    "queued",
    "in-progress",
    "waiting",
    "in-review",
    "addressed",
    "failed",
];

// ---------- RPC payloads ----------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Empty {
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Revs {
    #[serde(default)]
    pub items: u64,
    #[serde(default)]
    pub feedback: u64,
    #[serde(default)]
    pub activity: u64,
    #[serde(default)]
    pub archive: u64,
    #[serde(default)]
    pub people: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub items: ItemsDoc,
    pub feedback: FeedbackDoc,
    pub activity: ActivityDoc,
    pub archive: ItemsDoc,
    pub people: PeopleDoc,
    pub config: PublicConfig,
    pub revs: Revs,
    #[serde(default)]
    pub worker: Option<WorkerStatus>,
}

/// Store name in a [`Change`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StoreName {
    Items,
    Feedback,
    Activity,
    Archive,
    People,
    Config,
    Worker,
}

/// `feedback_loop.changed` push: full new contents of one store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub store: StoreName,
    pub rev: u64,
    pub data: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeResponse {
    pub subscribed: bool,
    pub revs: Revs,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigSetRequest {
    pub config: Config,
    /// `Some("")` clears the passphrase; `None` leaves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemMoveRequest {
    pub item_id: String,
    /// Target status (or column id, e.g. `backlog`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<f64>,
    /// Cancel a working agent and move anyway.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemMoveResponse {
    #[serde(default)]
    pub ok: bool,
    /// The move leaves In progress while an agent works: retry with `cancel: true`.
    #[serde(default)]
    pub needs_cancel: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<Item>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemIdRequest {
    pub item_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemAssignRequest {
    pub item_id: String,
    pub assignees: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveDoneRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveResponse {
    pub moved: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<Item>,
}

/// New thread on an item (or `lead`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPostRequest {
    pub item_id: String,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadReplyRequest {
    pub thread_id: String,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadApproveRequest {
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<Thread>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDecideRequest {
    pub action_id: String,
    /// `confirmed` | `cancelled`.
    pub decision: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDecideResponse {
    pub action: ActionCard,
}

/// Chunked upload: send chunks in order with the same `uploadId`; `final` stores the file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadRequest {
    pub upload_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// `item id` or `lead`; becomes the upload subdirectory scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub offset: u64,
    pub data_base64: String,
    #[serde(default, rename = "final")]
    pub is_final: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadResponse {
    pub received: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<Attachment>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeopleResponse {
    pub people: Vec<Person>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerStatus {
    /// `native` | `off` | `disabled`.
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_warm_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub active_threads: Vec<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Error body for any `feedback_loop.*.response` with `ok: false`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEMS: &str = include_str!("../fixtures/feedback_loop/items.json");
    const FEEDBACK: &str = include_str!("../fixtures/feedback_loop/feedback.json");
    const ACTIVITY: &str = include_str!("../fixtures/feedback_loop/activity.json");

    fn round<T: Serialize + for<'a> Deserialize<'a>>(src: &str) {
        let v: Value = serde_json::from_str(src).unwrap();
        let t: T = serde_json::from_value(v.clone()).unwrap();
        let back = serde_json::to_value(&t).unwrap();
        assert_eq!(norm(v), norm(back));
    }
    // Numeric ids deserialize to strings; compare with that normalisation.
    fn norm(v: Value) -> Value {
        match v {
            Value::Object(m) => Value::Object(
                m.into_iter()
                    .map(|(k, v)| {
                        let v = match (&*k, v) {
                            ("id" | "itemId", Value::Number(n)) => Value::String(n.to_string()),
                            (_, v) => norm(v),
                        };
                        (k, v)
                    })
                    .collect(),
            ),
            Value::Array(a) => Value::Array(a.into_iter().map(norm).collect()),
            v => v,
        }
    }

    #[test]
    fn items_round_trip() {
        round::<ItemsDoc>(ITEMS);
    }
    #[test]
    fn feedback_round_trip() {
        round::<FeedbackDoc>(FEEDBACK);
    }
    #[test]
    fn activity_round_trip() {
        round::<ActivityDoc>(ACTIVITY);
    }
    #[test]
    fn unknown_fields_survive() {
        let it: Item = serde_json::from_str(r#"{"id":7,"zzz":{"a":1}}"#).unwrap();
        assert_eq!(it.id, "7");
        assert_eq!(serde_json::to_value(&it).unwrap()["zzz"]["a"], 1);
    }
    #[test]
    fn columns() {
        assert_eq!(column_of("pending"), Column::Backlog);
        assert_eq!(column_of("failed"), Column::InProgress);
        assert_eq!(column_of("no-ui"), Column::Done);
        assert_eq!(drop_status(Column::InProgress), None);
        assert_eq!(drop_status(Column::Backlog), Some("open"));
        for c in Column::ALL {
            if let Some(s) = drop_status(c) {
                assert_eq!(column_of(s), c);
            }
        }
        assert_eq!(
            serde_json::to_string(&Column::InProgress).unwrap(),
            "\"in-progress\""
        );
    }
    #[test]
    fn change_shape() {
        let c = Change {
            store: StoreName::Items,
            rev: 3,
            data: Value::Null,
        };
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"store":"items","rev":3,"data":null}"#
        );
    }
    #[test]
    fn move_request_camel() {
        let r: ItemMoveRequest =
            serde_json::from_str(r#"{"itemId":"5","to":"todo","cancel":true}"#).unwrap();
        assert_eq!(r.cancel, Some(true));
        let r: ItemMoveResponse =
            serde_json::from_str(r#"{"ok":false,"needsCancel":true}"#).unwrap();
        assert!(r.needs_cancel);
    }
}
