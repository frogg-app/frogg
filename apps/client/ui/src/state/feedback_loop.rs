//! Feedback Loop (native plugin `frogg.feedback-loop`): the review items, their per-item chat
//! threads, agent activity, the archive and people, kept live through `feedback_loop.changed`.
//! Port of the review page's state (`page/index.html`); the views live in
//! `views/panels/feedback_loop`.
//!
//! Wire: `feedback_loop.<rpc>.request` → `feedback_loop.<rpc>.response` over `rpc_frame`. Store
//! payloads mirror the page's JSON files byte for byte (`items.json`, `feedback.json`,
//! `activity.json`, `archive.json`, `people.json`), so every type keeps unknown fields in
//! `extra`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};

use base64::Engine;
use frogg_client_core::Event;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Map, Value};

use super::checkout::{detached, err_text};
use super::get;
use super::storage;

/// The plugin id agents carry in `frogg.createdBy = plugin:<id>`.
pub const PLUGIN_ID: &str = "frogg.feedback-loop";
/// The agent label naming the item a thread's agent works on.
pub const ITEM_LABEL: &str = "fl.item";
/// The page Chat's thread id; never a ticket.
pub const LEAD: &str = "lead";
pub const MAX_TEXT: usize = 4000;
pub const MAX_FILES: usize = 10;
pub const MAX_BYTES: u64 = 25 * 1024 * 1024;
const CHUNK: usize = 192 * 1024;

// ---- wire types --------------------------------------------------------------------------------

/// Ids arrive as strings or numbers (GitHub issue numbers).
fn de_id<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        Value::Null => String::new(),
        v => v.to_string(),
    })
}

fn de_opt_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => Some(s),
        Value::Null => None,
        v => Some(v.to_string()),
    })
}

/// A count that may arrive as a flag (`tests: true`).
fn de_count<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Bool(b) => b as u64,
        Value::Number(n) => n.as_u64().unwrap_or(0),
        _ => 0,
    })
}

/// Strings, or anything else as its text (labels can be objects).
fn de_strs<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(a) => a
            .into_iter()
            .map(|v| match v {
                Value::String(s) => s,
                Value::Object(o) => o
                    .get("name")
                    .or_else(|| o.get("login"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                v => v.to_string(),
            })
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    })
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Render {
    pub before: Option<String>,
    pub after: Option<String>,
    pub caption: Option<String>,
    pub before_caption: Option<String>,
    pub after_caption: Option<String>,
    pub before_label: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Attachment {
    pub name: String,
    pub url: String,
    #[serde(rename = "type")]
    pub mime: String,
    pub size: u64,
    /// Absolute host path (agents read it; the client reads images through it).
    pub path: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Attachment {
    pub fn is_image(&self) -> bool {
        matches!(
            self.mime.as_str(),
            "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp" | "image/avif"
        )
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Item {
    #[serde(deserialize_with = "de_id")]
    pub id: String,
    pub title: String,
    pub status: String,
    pub project: Option<String>,
    pub area: Option<String>,
    #[serde(deserialize_with = "de_strs")]
    pub labels: Vec<String>,
    pub summary: Option<String>,
    pub body: Option<String>,
    pub notes: Option<String>,
    pub url: Option<String>,
    pub source: Option<String>,
    pub renders: Vec<Render>,
    pub order: Option<f64>,
    #[serde(deserialize_with = "de_strs")]
    pub assignees: Vec<String>,
    pub note: Option<String>,
    pub status_note: Option<String>,
    pub updated_at: Option<String>,
    pub created_at: Option<String>,
    pub attachments: Vec<Attachment>,
    pub github: Option<Value>,
    pub archived_at: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Item {
    pub fn project(&self) -> String {
        self.project
            .clone()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "frogg-app".into())
    }

    pub fn text(&self) -> Option<String> {
        self.body
            .clone()
            .or_else(|| self.notes.clone())
            .or_else(|| self.summary.clone())
            .filter(|s| !s.trim().is_empty())
    }

    pub fn code(&self) -> &'static str {
        project_code(&self.project())
    }

    /// `#FRG-12`-style reference without the `#`.
    pub fn reference(&self) -> String {
        match self.code() {
            "" => self.id.clone(),
            c => format!("{c}-{}", self.id),
        }
    }

    pub fn github_url(&self, repo: &str) -> Option<String> {
        self.github
            .as_ref()
            .and_then(|g| g["url"].as_str().map(str::to_owned))
            .or_else(|| self.url.clone().filter(|u| u.contains("github.com")))
            .or_else(|| {
                (!repo.is_empty() && self.id.chars().all(|c| c.is_ascii_digit()))
                    .then(|| format!("https://github.com/{repo}/issues/{}", self.id))
            })
    }

    pub fn github_closed(&self) -> bool {
        self.github
            .as_ref()
            .is_some_and(|g| g["state"].as_str() == Some("closed"))
    }

    /// The thumbnail: the newest render's after, else its before.
    pub fn thumb(&self) -> Option<String> {
        self.renders
            .iter()
            .rev()
            .find_map(|r| r.after.clone().or_else(|| r.before.clone()))
    }

    pub fn area_text(&self) -> Option<String> {
        let a = self.area.clone().unwrap_or_default();
        (!a.is_empty() && !a.to_lowercase().starts_with("project:") && a != self.project())
            .then_some(a)
    }
}

pub fn project_code(p: &str) -> &'static str {
    match p {
        "frogg-app" => "FRG",
        "feedback-loop" => "FFL",
        "frogg-discord-plugin" => "FDP",
        _ => "",
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Action {
    #[serde(deserialize_with = "de_id")]
    pub id: String,
    pub title: String,
    pub details: Option<String>,
    #[serde(deserialize_with = "de_strs")]
    pub items: Vec<String>,
    pub state: String,
    pub decided_at: Option<String>,
    pub decided_by: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Message {
    pub role: String,
    pub origin: Option<String>,
    pub author: Option<String>,
    pub author_id: Option<String>,
    pub via: Option<String>,
    pub on_behalf_of: Option<String>,
    pub at: String,
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub forwarded: Option<bool>,
    pub agent_id: Option<String>,
    pub status: Option<String>,
    pub action: Option<Action>,
    pub decision: Option<Value>,
    /// Client only: an optimistic send not yet confirmed.
    #[serde(skip)]
    pub pending: bool,
    /// Client only: the thread the message belongs to.
    #[serde(skip)]
    pub fid: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Message {
    pub fn origin(&self) -> &str {
        match self.origin.as_deref() {
            Some(o) => o,
            None if self.role == "reviewer" => "user",
            None => "agent",
        }
    }

    pub fn author(&self) -> &str {
        self.author.as_deref().unwrap_or_default()
    }

    pub fn is_status(&self) -> bool {
        self.author() == "status"
    }

    pub fn is_pipeline(&self) -> bool {
        let a = self.author().to_lowercase();
        matches!(
            a.as_str(),
            "fl-deploy" | "deploy" | "page updates" | "pipeline" | "system"
        ) || (self.origin() == "system" && !self.is_status())
    }

    /// The agent's display name.
    pub fn agent_name(&self) -> String {
        let a = self.author();
        if a.eq_ignore_ascii_case("lead") || a.eq_ignore_ascii_case("fl chat") {
            "Chat".into()
        } else if !a.is_empty() && a != "agent" {
            a.into()
        } else {
            "Agent".into()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StateAt {
    pub state: String,
    pub at: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ack {
    pub text: String,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Thread {
    #[serde(deserialize_with = "de_id")]
    pub id: String,
    #[serde(deserialize_with = "de_id")]
    pub item_id: String,
    pub state: String,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub started_at: Option<String>,
    pub created_at: Option<String>,
    pub author: Option<String>,
    pub text: Option<String>,
    pub messages: Vec<Message>,
    pub history: Vec<StateAt>,
    pub ack: Option<Ack>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Thread {
    /// Its messages, or the legacy single-text form as one.
    pub fn msgs(&self) -> Vec<Message> {
        let mut out = if self.messages.is_empty() {
            vec![Message {
                role: "reviewer".into(),
                author: Some(self.author.clone().unwrap_or_else(|| "reviewer".into())),
                text: self.text.clone().unwrap_or_default(),
                at: self.created_at.clone().unwrap_or_default(),
                ..Default::default()
            }]
        } else {
            self.messages.clone()
        };
        for m in &mut out {
            m.fid = self.id.clone();
            if m.agent_id.is_none() && m.role == "agent" {
                m.agent_id = self.agent_id.clone();
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Step {
    pub kind: String,
    pub text: String,
    pub at: Option<String>,
    pub status: Option<String>,
    pub turn: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Turn {
    pub steps: u64,
    pub cmds: u64,
    pub reads: u64,
    #[serde(deserialize_with = "de_count")]
    pub tests: u64,
    #[serde(deserialize_with = "de_strs")]
    pub edits: Vec<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Activity {
    pub agent_id: Option<String>,
    pub live: bool,
    pub current: Option<String>,
    pub lines: Vec<Step>,
    pub turns: Option<BTreeMap<String, Turn>>,
    pub turn: Option<u64>,
    pub steps: u64,
    #[serde(deserialize_with = "de_strs")]
    pub files: Vec<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
}

/// One agent turn's collapsed pill.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnView {
    pub key: String,
    pub lines: Vec<Step>,
    pub turn: Turn,
    pub start: Option<String>,
    pub end: Option<String>,
    pub live: bool,
    pub legacy: bool,
}

impl Activity {
    /// One pill per agent turn; legacy state without turns is a single pill.
    pub fn turns(&self, item: &str) -> Vec<TurnView> {
        if self.lines.is_empty() {
            return Vec::new();
        }
        let Some(turns) = &self.turns else {
            return vec![TurnView {
                key: format!("{item}:0"),
                lines: self.lines.clone(),
                turn: Turn {
                    steps: self.steps,
                    edits: self.files.clone(),
                    ..Default::default()
                },
                start: self.started_at.clone(),
                end: (!self.live).then(|| {
                    self.lines
                        .last()
                        .and_then(|l| l.at.clone())
                        .or_else(|| self.updated_at.clone())
                        .unwrap_or_default()
                }),
                live: self.live,
                legacy: true,
            }];
        };
        let mut keys: Vec<u64> = turns.keys().filter_map(|k| k.parse().ok()).collect();
        keys.sort_unstable();
        keys.into_iter()
            .filter_map(|n| {
                let t = turns.get(&n.to_string())?.clone();
                let lines: Vec<Step> = self
                    .lines
                    .iter()
                    .filter(|l| l.turn.unwrap_or(0) == n)
                    .cloned()
                    .collect();
                let cur = Some(n) == self.turn;
                let live = cur && self.live;
                let end = (!live).then(|| {
                    t.ended_at
                        .clone()
                        .or_else(|| lines.last().and_then(|l| l.at.clone()))
                        .unwrap_or_default()
                });
                (t.steps > 0 || !lines.is_empty()).then(|| TurnView {
                    key: format!("{item}:{n}"),
                    start: t.started_at.clone(),
                    lines,
                    turn: t,
                    end,
                    live,
                    legacy: false,
                })
            })
            .collect()
    }
}

/// "3 steps · edited 2 files · ran tests".
pub fn turn_summary(t: &Turn) -> String {
    let pl = |n: u64, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    let mut p = vec![pl(t.steps, "step")];
    let e = t.edits.len() as u64;
    if e > 0 {
        p.push(format!("edited {}", pl(e, "file")));
    }
    if t.tests > 0 {
        p.push("ran tests".into());
    } else if t.cmds > 0 {
        p.push(format!("ran {}", pl(t.cmds, "command")));
    }
    if e == 0 && t.reads > 0 {
        p.push(format!("read {}", pl(t.reads, "file")));
    }
    p.join(" · ")
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Person {
    pub name: String,
    pub github: Option<String>,
    pub email: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

// ---- board columns -----------------------------------------------------------------------------

pub struct Column {
    pub name: &'static str,
    pub key: &'static str,
    pub statuses: &'static [&'static str],
    /// Status a drop sets; empty = no drops.
    pub to: &'static str,
    pub pill: &'static str,
}

pub const COLUMNS: [Column; 6] = [
    Column {
        name: "Backlog",
        key: "fl.col.backlog",
        statuses: &["open", "pending", "closed"],
        to: "open",
        pill: "s-open",
    },
    Column {
        name: "To do",
        key: "fl.col.todo",
        statuses: &["todo"],
        to: "todo",
        pill: "s-todo",
    },
    Column {
        name: "In progress",
        key: "fl.col.progress",
        statuses: &["iterating", "rendering", "failed"],
        to: "",
        pill: "s-iterating",
    },
    Column {
        name: "Review",
        key: "fl.col.review",
        statuses: &["in-review"],
        to: "in-review",
        pill: "s-in-review",
    },
    Column {
        name: "Done",
        key: "fl.col.done",
        statuses: &["done", "no-ui"],
        to: "done",
        pill: "s-done",
    },
    Column {
        name: "Blocked",
        key: "fl.col.blocked",
        statuses: &["blocked"],
        to: "",
        pill: "s-blocked",
    },
];
pub const COL_PROGRESS: usize = 2;
pub const COL_BLOCKED: usize = 5;

pub fn column_of(status: &str) -> usize {
    COLUMNS
        .iter()
        .position(|c| c.statuses.contains(&status))
        .unwrap_or(0)
}

/// Statuses in the order the filter chips show them.
pub const STATUSES: [&str; 10] = [
    "in-review",
    "blocked",
    "todo",
    "iterating",
    "failed",
    "rendering",
    "open",
    "pending",
    "done",
    "no-ui",
];

pub fn status_key(s: &str) -> &'static str {
    match s {
        "in-review" => "fl.st.in_review",
        "todo" => "fl.st.todo",
        "open" => "fl.st.open",
        "closed" => "fl.st.closed",
        "rendering" => "fl.st.rendering",
        "done" => "fl.st.done",
        "no-ui" => "fl.st.no_ui",
        "failed" => "fl.st.failed",
        "iterating" => "fl.st.iterating",
        "blocked" => "fl.st.blocked",
        _ => "fl.st.pending",
    }
}

/// Status names from any source normalised to the page's set.
pub fn norm_status(s: &str) -> String {
    let s = s.to_lowercase();
    if s == "noui" {
        return "no-ui".into();
    }
    if STATUSES.contains(&s.as_str()) || s == "closed" {
        s
    } else {
        "pending".into()
    }
}

/// Thread state → (css class suffix, label key).
pub fn thread_state_key(s: &str) -> &'static str {
    match s {
        "sending" => "fl.f.sending",
        "new" => "fl.f.new",
        "queued" => "fl.f.queued",
        "in-progress" => "fl.f.in_progress",
        "addressed" | "approved" => "fl.f.addressed",
        "in-review" => "fl.f.in_review",
        "failed" => "fl.f.failed",
        "waiting" => "fl.f.waiting",
        _ => "fl.f.note",
    }
}

// ---- small pure helpers --------------------------------------------------------------------------

pub fn now_ms() -> f64 {
    js_sys::Date::now()
}

pub fn parse_ms(iso: &str) -> Option<f64> {
    let v = js_sys::Date::parse(iso);
    v.is_finite().then_some(v)
}

pub fn now_iso() -> String {
    js_sys::Date::new_0().to_iso_string().into()
}

/// "just now", "4m ago", "1h 05m ago", "3d ago".
pub fn ago_ms(ms: f64) -> String {
    let s = (ms / 1000.0).round().max(0.0) as i64;
    if s < 45 {
        return "just now".into();
    }
    let m = (s as f64 / 60.0).round() as i64;
    if m < 60 {
        return format!("{m}m ago");
    }
    let h = m / 60;
    if h < 24 {
        return format!("{h}h {}m ago", m % 60);
    }
    format!("{}d ago", h / 24)
}

pub fn ago(iso: &str) -> String {
    parse_ms(iso)
        .map(|t| ago_ms(now_ms() - t))
        .unwrap_or_default()
}

/// Working timer: `1h 05m` / `4m 09s`.
pub fn work_dur(secs: i64) -> String {
    let s = secs.max(0);
    let (h, m, ss) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m {ss:02}s")
    }
}

/// Turn length: `12s`, `4m`, `1h 5m`.
pub fn span(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", (s as f64 / 60.0).round() as i64)
    } else {
        format!(
            "{}h {}m",
            s / 3600,
            ((s % 3600) as f64 / 60.0).round() as i64
        )
    }
}

pub fn fsize(n: u64) -> String {
    if n >= 1_048_576 {
        format!("{:.1} MB", n as f64 / 1_048_576.0)
    } else if n >= 1024 {
        format!("{} KB", (n as f64 / 1024.0).round() as u64)
    } else {
        format!("{n} B")
    }
}

pub fn initials(name: &str) -> String {
    let n = name.trim_start_matches("Feedback").trim();
    let first = n
        .split(|c: char| !(c.is_alphanumeric() || c == '#'))
        .find(|w| !w.is_empty())
        .unwrap_or("A");
    if first.starts_with('#') {
        return "A".into();
    }
    first
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "A".into())
}

/// Avatar tint index (0..7) for a name, stable across sessions.
pub fn avatar_hue(name: &str) -> usize {
    let mut h: u32 = 0;
    for c in name.chars() {
        h = h.wrapping_mul(31).wrapping_add(c as u32);
    }
    (h % 7) as usize
}

/// Splits text into plain runs and `#N` / `#CODE-N` refs: `(text, Some(item id))`.
pub fn split_refs(
    text: &str,
    known: &dyn Fn(Option<&str>, &str) -> Option<String>,
) -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        let prev_ok = i == 0 || {
            let p = b[i - 1] as char;
            !(p.is_alphanumeric() || p == '_' || p == '&' || p == '/' || p == '#' || p == '-')
        };
        if b[i] == b'#' && prev_ok {
            let mut j = i + 1;
            let mut code = None;
            let mut k = j;
            while k < b.len() && b[k].is_ascii_uppercase() {
                k += 1;
            }
            if (2..=5).contains(&(k - j)) && k < b.len() && b[k] == b'-' {
                code = Some(&text[j..k]);
                j = k + 1;
            }
            let mut e = j;
            while e < b.len() && b[e].is_ascii_digit() && e - j < 6 {
                e += 1;
            }
            let boundary = e >= b.len() || !(b[e] as char).is_alphanumeric();
            if e > j && boundary {
                if let Some(id) = known(code, &text[j..e]) {
                    if start < i {
                        out.push((text[start..i].to_owned(), None));
                    }
                    out.push((text[i..e].to_owned(), Some(id)));
                    i = e;
                    start = e;
                    continue;
                }
            }
        }
        i += 1;
    }
    if start < text.len() {
        out.push((text[start..].to_owned(), None));
    }
    out
}

/// Image paths as the stores hold them → a path relative to the site dir.
pub fn site_rel(f: &str) -> String {
    let f = match f.find("/site/img/") {
        Some(i) if f.starts_with('/') => &f[i + "/site/img/".len()..],
        _ => f,
    };
    if f.starts_with("uploads/") || f.starts_with("img/") || f.starts_with('/') {
        f.to_owned()
    } else {
        format!("img/{f}")
    }
}

// ---- views state -------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    List,
    Board,
    Archive,
}

impl View {
    pub fn id(self) -> &'static str {
        match self {
            View::List => "list",
            View::Board => "board",
            View::Archive => "archive",
        }
    }
    fn from_id(s: &str) -> View {
        match s {
            "board" => View::Board,
            "archive" => View::Archive,
            _ => View::List,
        }
    }
}

/// Lightbox tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LbTab {
    Before,
    After,
    Compare,
    Diff,
}

/// One image pair the lightbox steps through.
#[derive(Debug, Clone, PartialEq)]
pub struct LbPair {
    pub item: String,
    pub title: String,
    pub caption: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub before_caption: Option<String>,
    pub after_caption: Option<String>,
    pub ri: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lightbox {
    pub pairs: Vec<LbPair>,
    pub at: usize,
    pub tab: LbTab,
    pub zoom: bool,
    /// Attachment images: one side only, no tabs.
    pub single: bool,
}

/// A pending attachment before send.
#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub bytes: std::sync::Arc<Vec<u8>>,
    pub blob: Option<String>,
}

/// A move waiting on the "cancel the agent?" confirm.
#[derive(Debug, Clone, PartialEq)]
pub struct CancelAsk {
    pub id: String,
    pub to: String,
    pub order: Option<f64>,
}

#[derive(Clone, Copy)]
pub struct Fl {
    pub loaded: RwSignal<bool>,
    pub error: RwSignal<Option<String>>,
    /// Subscribed and receiving pushes.
    pub live: RwSignal<bool>,
    pub last_sync: RwSignal<f64>,
    pub app_name: RwSignal<String>,
    pub subtitle: RwSignal<String>,
    pub items: RwSignal<Vec<Item>>,
    pub threads: RwSignal<Vec<Thread>>,
    pub activity: RwSignal<HashMap<String, Activity>>,
    pub archive: RwSignal<Vec<Item>>,
    pub people: RwSignal<Vec<Person>>,
    pub config: RwSignal<Value>,
    pub worker: RwSignal<Value>,
    /// Optimistic messages per item, dropped when the store echoes them.
    pub sending: RwSignal<HashMap<String, Vec<Message>>>,
    pub view: RwSignal<View>,
    pub filter: RwSignal<Option<String>>,
    pub query: RwSignal<String>,
    pub archive_query: RwSignal<String>,
    pub project: RwSignal<String>,
    pub include_done: RwSignal<bool>,
    /// List cards opened or closed by hand (id → open).
    pub manual: RwSignal<HashMap<String, bool>>,
    pub done_collapsed: RwSignal<bool>,
    pub note_dismissed: RwSignal<HashMap<String, String>>,
    /// Ticket open in the modal.
    pub open: RwSignal<Option<String>>,
    /// Archived ticket open in the modal.
    pub open_archived: RwSignal<Option<String>>,
    pub lightbox: RwSignal<Option<Lightbox>>,
    pub lead_open: RwSignal<bool>,
    pub lead_seen: RwSignal<usize>,
    /// Item id → flash generation (bumped when it changes live).
    pub flash: RwSignal<HashMap<String, u64>>,
    pub act_open: RwSignal<HashSet<String>>,
    pub images: RwSignal<HashMap<String, String>>,
    pub pending: RwSignal<HashMap<String, Vec<Pending>>>,
    pub cancel_ask: RwSignal<Option<CancelAsk>>,
    pub toast: RwSignal<Option<(String, bool)>>,
    /// 1 s tick for timers and "ago" labels.
    pub tick: RwSignal<u64>,
    /// Assign popover: (item id, left, top).
    pub assign: RwSignal<Option<(String, f64, f64)>>,
    /// Board status menu: (item id, left, top).
    pub status_menu: RwSignal<Option<(String, f64, f64)>>,
}

thread_local! {
    static STORE: Cell<Option<Fl>> = const { Cell::new(None) };
    static LISTENER: RefCell<Option<(String, u64)>> = const { RefCell::new(None) };
    static IMG_LOADING: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static SIGS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

const LS: &str = "fl.";

fn load<T: serde::de::DeserializeOwned>(k: &str) -> Option<T> {
    storage::get_json(&format!("{LS}{k}"))
}

fn save<T: Serialize>(k: &str, v: &T) {
    storage::set_json(&format!("{LS}{k}"), v);
}

fn reset(f: Fl) {
    if let Some((host, id)) = LISTENER.with(|l| l.borrow_mut().take()) {
        if let Some(c) = get().conn.client_of(&host) {
            c.unsubscribe(id);
        }
    }
    IMG_LOADING.with(|s| s.borrow_mut().clear());
    SIGS.with(|s| s.borrow_mut().clear());
    f.loaded.set(false);
    f.live.set(false);
    f.error.set(None);
    f.items.set(Vec::new());
    f.threads.set(Vec::new());
    f.activity.set(HashMap::new());
    f.archive.set(Vec::new());
    f.people.set(Vec::new());
    f.config.set(Value::Null);
    f.worker.set(Value::Null);
    f.sending.set(HashMap::new());
    f.open.set(None);
    f.open_archived.set(None);
    f.lightbox.set(None);
    f.images.update(|m| {
        for u in m.values() {
            let _ = web_sys::Url::revoke_object_url(u);
        }
        m.clear();
    });
}

pub fn store() -> Fl {
    if let Some(f) = STORE.with(|s| s.get()) {
        return f;
    }
    let f = detached(
        || Fl {
            loaded: RwSignal::new(false),
            error: RwSignal::new(None),
            live: RwSignal::new(false),
            last_sync: RwSignal::new(0.0),
            app_name: RwSignal::new(String::new()),
            subtitle: RwSignal::new(String::new()),
            items: RwSignal::new(Vec::new()),
            threads: RwSignal::new(Vec::new()),
            activity: RwSignal::new(HashMap::new()),
            archive: RwSignal::new(Vec::new()),
            people: RwSignal::new(Vec::new()),
            config: RwSignal::new(Value::Null),
            worker: RwSignal::new(Value::Null),
            sending: RwSignal::new(HashMap::new()),
            view: RwSignal::new(View::from_id(&load::<String>("view").unwrap_or_default())),
            filter: RwSignal::new(load("filter").unwrap_or_default()),
            query: RwSignal::new(String::new()),
            archive_query: RwSignal::new(String::new()),
            project: RwSignal::new(load("proj").unwrap_or_default()),
            include_done: RwSignal::new(load("incDone").unwrap_or(false)),
            manual: RwSignal::new(load("open").unwrap_or_default()),
            done_collapsed: RwSignal::new(load("doneCollapsed").unwrap_or(false)),
            note_dismissed: RwSignal::new(load("noteDis").unwrap_or_default()),
            open: RwSignal::new(None),
            open_archived: RwSignal::new(None),
            lightbox: RwSignal::new(None),
            lead_open: RwSignal::new(storage::get("fl.leadOpen").as_deref() == Some("1")),
            lead_seen: RwSignal::new(load("leadSeen").unwrap_or(0)),
            flash: RwSignal::new(HashMap::new()),
            act_open: RwSignal::new(HashSet::new()),
            images: RwSignal::new(HashMap::new()),
            pending: RwSignal::new(HashMap::new()),
            cancel_ask: RwSignal::new(None),
            toast: RwSignal::new(None),
            tick: RwSignal::new(0),
            assign: RwSignal::new(None),
            status_menu: RwSignal::new(None),
        },
        reset,
    );
    STORE.with(|s| s.set(Some(f)));
    f
}

/// Whether the active host runs the plugin (`server_info.features.feedbackLoop`).
pub fn supported() -> bool {
    get()
        .conn
        .client()
        .is_some_and(|c| c.has_feature("feedbackLoop"))
}

/// Reactive: re-evaluates when the connection changes.
pub fn shown() -> bool {
    let app = get();
    let _ = app.conn.active_link().conn;
    supported()
}

// ---- rpc ---------------------------------------------------------------------------------------

/// `feedback_loop.<name>.request` with `fields`; the response payload, or its error.
pub async fn call(name: &str, fields: Value) -> Result<Value, String> {
    let c = get().conn.client().ok_or("not connected")?;
    let f = c
        .rpc_frame(
            &format!("feedback_loop.{name}.request"),
            fields,
            &format!("feedback_loop.{name}.response"),
            Some(60_000),
        )
        .await
        .map_err(err_text)?;
    let v: Value = f.payload().unwrap_or(Value::Null);
    if let Some(e) = v["error"]["message"].as_str().or(v["error"].as_str()) {
        return Err(e.to_owned());
    }
    Ok(v)
}

fn list_of<T: serde::de::DeserializeOwned>(v: &Value, key: &str) -> Vec<T> {
    let arr = if v.is_array() { v } else { &v[key] };
    arr.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| serde_json::from_value(x.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

impl Fl {
    pub fn site_dir(self) -> String {
        self.config.with(|c| {
            c["resolvedSiteDir"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or(c["siteDir"].as_str())
                .unwrap_or_default()
                .to_owned()
        })
    }

    pub fn gh_repo(self) -> String {
        self.config
            .with(|c| c["ghRepo"].as_str().unwrap_or_default().to_owned())
    }

    /// Applies one store's data (snapshot part or `feedback_loop.changed`).
    pub fn apply(self, store: &str, data: &Value) {
        self.last_sync.set(now_ms());
        match store {
            "items" => {
                if let Some(o) = data.as_object() {
                    if let Some(a) = o.get("appName").and_then(Value::as_str) {
                        self.app_name.set(a.into());
                    }
                    if let Some(s) = o
                        .get("subtitle")
                        .or_else(|| o.get("title"))
                        .and_then(Value::as_str)
                    {
                        self.subtitle.set(s.into());
                    }
                }
                let mut items: Vec<Item> = list_of(data, "items");
                items.retain(|i| !i.id.is_empty() && i.id != LEAD);
                for i in &mut items {
                    i.status = norm_status(&i.status);
                }
                self.flash_changes(&items);
                self.items.set(items);
            }
            "feedback" => {
                let threads: Vec<Thread> = list_of(data, "feedback");
                // Drop optimistic messages the store now holds.
                self.sending.update(|m| {
                    m.retain(|item, list| {
                        list.retain(|p| {
                            !threads.iter().any(|t| {
                                t.item_id == *item
                                    && t.messages
                                        .iter()
                                        .any(|x| x.role == "reviewer" && x.text == p.text)
                            })
                        });
                        !list.is_empty()
                    })
                });
                self.threads.set(threads);
            }
            "activity" => {
                let map: HashMap<String, Activity> = data
                    .as_object()
                    .map(|o| {
                        o.iter()
                            .filter_map(|(k, v)| {
                                serde_json::from_value(v.clone())
                                    .ok()
                                    .map(|a| (k.clone(), a))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.activity.set(map);
            }
            "archive" => {
                let mut items: Vec<Item> = list_of(data, "items");
                for i in &mut items {
                    i.status = norm_status(&i.status);
                }
                self.archive.set(items);
            }
            "people" => self.people.set(list_of(data, "people")),
            "config" => {
                // `PublicConfig`: the config flattened with derived fields.
                let data = if data["config"].is_object() && data.get("enabled").is_none() {
                    &data["config"]
                } else {
                    data
                };
                if let Some(a) = data["appName"].as_str().filter(|a| !a.is_empty()) {
                    if self.app_name.get_untracked().is_empty() {
                        self.app_name.set(a.into());
                    }
                }
                self.config.set(data.clone());
            }
            "worker" => self.worker.set(data.clone()),
            _ => {}
        }
    }

    /// Bumps the flash generation of items whose content changed since the last apply.
    fn flash_changes(self, items: &[Item]) {
        let mut changed = Vec::new();
        SIGS.with(|s| {
            let mut s = s.borrow_mut();
            let first = s.is_empty();
            for it in items {
                let sig = serde_json::to_string(it).unwrap_or_default();
                if let Some(old) = s.insert(it.id.clone(), sig.clone()) {
                    if old != sig && !first {
                        changed.push(it.id.clone());
                    }
                }
            }
        });
        if !changed.is_empty() {
            self.flash.update(|m| {
                for id in changed {
                    *m.entry(id).or_default() += 1;
                }
            });
        }
    }

    /// Loads the snapshot and subscribes to changes. Safe to call again (reconnects).
    pub fn load(self) {
        let app = get();
        let Some(c) = app.conn.client() else { return };
        let Some(host) = app.hosts.active_id.get_untracked() else {
            return;
        };
        if !LISTENER.with(|l| l.borrow().as_ref().is_some_and(|(h, _)| *h == host)) {
            let id = c.subscribe(|e| {
                let Event::Session(f) = e else { return };
                if f.kind != "feedback_loop.changed" {
                    return;
                }
                let Ok(p) = f.payload::<Value>() else { return };
                let s = store();
                s.live.set(true);
                if let Some(name) = p["store"].as_str() {
                    s.apply(name, &p["data"]);
                }
            });
            LISTENER.with(|l| *l.borrow_mut() = Some((host, id)));
        }
        spawn_local(async move {
            match call("snapshot", json!({})).await {
                Ok(v) => {
                    for k in [
                        "config", "people", "archive", "activity", "feedback", "items", "worker",
                    ] {
                        if !v[k].is_null() {
                            self.apply(k, &v[k]);
                        }
                    }
                    self.error.set(None);
                    self.loaded.set(true);
                }
                Err(e) => {
                    self.error.set(Some(e));
                    self.loaded.set(true);
                }
            }
            match call("subscribe", json!({})).await {
                Ok(_) => self.live.set(true),
                Err(_) => self.live.set(false),
            }
        });
    }

    // ---- derived -------------------------------------------------------------------------------

    pub fn item(self, id: &str) -> Option<Item> {
        self.items
            .with(|l| l.iter().find(|i| i.id == id).cloned())
            .or_else(|| {
                self.archive
                    .with(|l| l.iter().find(|i| i.id == id).cloned())
            })
    }

    /// Threads of one item, oldest first.
    pub fn threads_of(self, item: &str) -> Vec<Thread> {
        self.threads
            .with(|t| t.iter().filter(|x| x.item_id == item).cloned().collect())
    }

    /// Every message of an item's threads, time ordered, plus optimistic sends.
    pub fn chat_of(self, item: &str) -> Vec<Message> {
        let mut all: Vec<Message> = self
            .threads_of(item)
            .iter()
            .flat_map(|t| t.msgs())
            .collect();
        all.sort_by(|a, b| a.at.cmp(&b.at));
        if let Some(p) = self.sending.with(|m| m.get(item).cloned()) {
            all.extend(p);
        }
        all
    }

    /// The working agent on an item: the newest in-progress thread with an agent.
    pub fn active_agent(self, item: &str) -> Option<String> {
        self.threads.with(|t| {
            t.iter()
                .rev()
                .find(|x| x.item_id == item && x.state == "in-progress" && x.agent_id.is_some())
                .and_then(|x| x.agent_id.clone())
        })
    }

    pub fn agent_name(self, item: &str) -> Option<String> {
        self.threads.with(|t| {
            t.iter()
                .rev()
                .find(|x| x.item_id == item && x.state == "in-progress" && x.agent_id.is_some())
                .map(|x| {
                    x.agent_name.clone().unwrap_or_else(|| {
                        let a = x.agent_id.clone().unwrap_or_default();
                        format!("Agent {}", &a[..a.len().min(8)])
                    })
                })
        })
    }

    /// When the current run started.
    pub fn run_start(self, item: &str) -> Option<String> {
        self.threads.with(|t| {
            let f = t
                .iter()
                .rev()
                .find(|x| x.item_id == item && x.state == "in-progress" && x.agent_id.is_some())?;
            f.history
                .iter()
                .rev()
                .find(|h| h.state == "in-progress")
                .and_then(|h| h.at.clone())
                .or_else(|| f.started_at.clone())
        })
    }

    /// A fresh thread whose agent the worker has not forked yet.
    pub fn starting(self, item: &str) -> bool {
        let last = self.threads.with(|t| {
            t.iter()
                .rev()
                .find(|x| x.item_id == item)
                .map(|x| x.state.clone())
        });
        matches!(last.as_deref(), Some("new" | "queued"))
            && self.active_agent(item).is_none()
            && self.item(item).is_some_and(|i| i.status == "iterating")
    }

    /// Open (not addressed) feedback threads and all threads.
    pub fn feedback_counts(self, item: &str) -> (usize, usize) {
        self.threads.with(|t| {
            let mine: Vec<_> = t.iter().filter(|x| x.item_id == item).collect();
            (
                mine.iter()
                    .filter(|x| x.state != "addressed" && x.state != "note")
                    .count(),
                mine.len(),
            )
        })
    }

    pub fn last_state(self, item: &str) -> Option<String> {
        self.threads.with(|t| {
            t.iter()
                .rev()
                .find(|x| x.item_id == item)
                .map(|x| x.state.clone())
        })
    }

    pub fn in_review(self, it: &Item) -> bool {
        it.status == "in-review" || self.last_state(&it.id).as_deref() == Some("in-review")
    }

    /// The column a card sits in: a working agent pins it to In progress.
    pub fn column(self, it: &Item) -> usize {
        if self.active_agent(&it.id).is_some() {
            COL_PROGRESS
        } else {
            column_of(&it.status)
        }
    }

    fn project_ok(self, it: &Item) -> bool {
        let p = self.project.get();
        p.is_empty() || it.project() == p
    }

    fn query_ok(self, it: &Item) -> bool {
        let q = self.query.get().trim().to_lowercase();
        let q = q.trim_start_matches('#');
        q.is_empty()
            || format!(
                "#{} #{} {} {} {}",
                it.id,
                it.reference(),
                it.title,
                it.area.clone().unwrap_or_default(),
                it.status_note.clone().unwrap_or_default()
            )
            .to_lowercase()
            .contains(q)
    }

    /// The List view's filter (reactive).
    pub fn list_match(self, it: &Item) -> bool {
        let f = self.filter.get();
        self.project_ok(it)
            && match f.as_deref() {
                Some("gh") => it.source.as_deref() == Some("github"),
                Some(s) => it.status == s,
                None => self.include_done.get() || it.status != "done",
            }
            && self.query_ok(it)
    }

    /// The Board's filter: project and text only (reactive).
    pub fn board_match(self, it: &Item) -> bool {
        self.project_ok(it) && self.query_ok(it)
    }

    /// Items the List shows (reactive).
    pub fn list_items(self) -> Vec<Item> {
        self.items
            .get()
            .into_iter()
            .filter(|it| self.list_match(it))
            .collect()
    }

    fn eff_order(it: &Item, idx: usize) -> f64 {
        it.order.unwrap_or((idx + 1) as f64 * 1000.0)
    }

    /// Board columns, each ordered by `order` (reactive).
    pub fn columns(self) -> Vec<Vec<Item>> {
        let items = self.items.get();
        let mut cols: Vec<Vec<(f64, Item)>> = (0..COLUMNS.len()).map(|_| Vec::new()).collect();
        for (i, it) in items.iter().enumerate() {
            if !self.board_match(it) {
                continue;
            }
            cols[self.column(it)].push((Self::eff_order(it, i), it.clone()));
        }
        cols.into_iter()
            .map(|mut c| {
                c.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                c.into_iter().map(|x| x.1).collect()
            })
            .collect()
    }

    /// Ticket order for Previous/Next: column by column.
    pub fn board_order(self) -> Vec<String> {
        self.columns().into_iter().flatten().map(|i| i.id).collect()
    }

    /// `(status, count)` for the chips (reactive), over the project filter.
    pub fn counts(self) -> (HashMap<String, usize>, usize, usize) {
        let mut c = HashMap::new();
        let mut gh = 0;
        let mut n = 0;
        let p = self.project.get();
        self.items.with(|l| {
            for it in l {
                if !p.is_empty() && it.project() != p {
                    continue;
                }
                n += 1;
                *c.entry(it.status.clone()).or_insert(0) += 1;
                if it.source.as_deref() == Some("github") {
                    gh += 1;
                }
            }
        });
        (c, n, gh)
    }

    pub fn projects(self) -> Vec<String> {
        let mut v: Vec<String> = self.items.with(|l| l.iter().map(|i| i.project()).collect());
        v.sort();
        v.dedup();
        v
    }

    pub fn is_open(self, it: &Item) -> bool {
        self.manual
            .with(|m| m.get(&it.id).copied())
            .unwrap_or(it.status == "iterating" || it.status == "failed")
    }

    pub fn toggle_open(self, id: &str, open: bool) {
        self.manual.update(|m| {
            m.insert(id.to_owned(), open);
        });
        save("open", &self.manual.get_untracked());
    }

    pub fn find_ref(self, code: Option<&str>, n: &str) -> Option<String> {
        let num = n.trim_start_matches('0');
        self.items.with(|l| {
            l.iter()
                .find(|x| (x.id == n || x.id == num) && code.is_none_or(|c| x.code() == c))
                .map(|x| x.id.clone())
        })
    }

    /// Agent messages in the Chat thread (for unread).
    pub fn lead_agent_count(self) -> usize {
        self.threads.with(|t| {
            t.iter()
                .filter(|x| x.item_id == LEAD)
                .flat_map(|x| x.messages.iter())
                .filter(|m| m.role == "agent" && !m.is_status())
                .count()
        })
    }

    pub fn lead_busy(self) -> bool {
        self.threads.with(|t| {
            t.iter()
                .any(|x| x.item_id == LEAD && x.state == "in-progress")
        })
    }

    // ---- prefs ---------------------------------------------------------------------------------

    pub fn set_view(self, v: View) {
        self.view.set(v);
        if v != View::Archive {
            save("view", &v.id());
        }
        if v != View::Board {
            self.open.set(None);
        }
        if v != View::Archive {
            self.open_archived.set(None);
        }
    }

    pub fn set_filter(self, f: Option<String>) {
        let next = if self.filter.get_untracked() == f {
            None
        } else {
            f
        };
        save("filter", &next);
        self.filter.set(next);
    }

    pub fn set_project(self, p: String) {
        save("proj", &p);
        self.project.set(p);
    }

    pub fn set_include_done(self, v: bool) {
        save("incDone", &v);
        self.include_done.set(v);
    }

    pub fn toggle_done_collapsed(self) {
        let v = !self.done_collapsed.get_untracked();
        save("doneCollapsed", &v);
        self.done_collapsed.set(v);
    }

    pub fn dismiss_note(self, id: &str, note: &str) {
        self.note_dismissed.update(|m| {
            m.insert(id.to_owned(), note.to_owned());
        });
        save("noteDis", &self.note_dismissed.get_untracked());
    }

    pub fn set_lead(self, open: bool) {
        storage::set("fl.leadOpen", if open { "1" } else { "0" });
        self.lead_open.set(open);
        if open {
            self.mark_lead_seen();
        }
    }

    pub fn mark_lead_seen(self) {
        let n = self.lead_agent_count();
        save("leadSeen", &n);
        self.lead_seen.set(n);
    }

    pub fn toast(self, text: impl Into<String>, ok: bool) {
        self.toast.set(Some((text.into(), ok)));
    }

    // ---- ticket routing ------------------------------------------------------------------------

    /// Opens a ticket in the modal (archived ones in the Archive), with a history entry.
    pub fn open_ticket(self, id: &str) {
        let app = get();
        if !matches!(
            app.ui.tool.get_untracked(),
            crate::state::Tool::FeedbackLoop
        ) {
            app.ui.set_tool(crate::state::Tool::FeedbackLoop);
        }
        app.ui.list_open.set(false);
        let live = self.items.with_untracked(|l| l.iter().any(|i| i.id == id));
        if live {
            if self.view.get_untracked() == View::Archive {
                self.set_view(View::Board);
            } else if self.view.get_untracked() == View::List {
                self.view.set(View::Board);
            }
            self.open.set(Some(id.to_owned()));
        } else {
            self.view.set(View::Archive);
            self.open_archived.set(Some(id.to_owned()));
        }
        push_url(Some(id));
    }

    pub fn close_ticket(self) {
        self.open.set(None);
        self.open_archived.set(None);
        push_url(None);
    }

    pub fn step_ticket(self, d: i32) {
        let order = self.board_order();
        if order.is_empty() {
            return;
        }
        let cur = self.open.get_untracked();
        let k = cur
            .and_then(|c| order.iter().position(|x| *x == c))
            .map(|k| (k as i32 + d).rem_euclid(order.len() as i32) as usize)
            .unwrap_or(0);
        self.open.set(Some(order[k].clone()));
        replace_url(Some(&order[k]));
    }

    // ---- lightbox ------------------------------------------------------------------------------

    fn pairs(self) -> Vec<LbPair> {
        let mut out = Vec::new();
        let source = if self.view.get_untracked() == View::Archive {
            self.archive.get_untracked()
        } else {
            self.items
                .get_untracked()
                .into_iter()
                .filter(|it| {
                    let open = self.open.get_untracked();
                    open.as_deref() == Some(it.id.as_str()) || self.list_match(it)
                })
                .collect()
        };
        for it in source {
            for (ri, r) in it.renders.iter().enumerate() {
                if r.before.is_some() || r.after.is_some() {
                    out.push(LbPair {
                        item: it.id.clone(),
                        title: it.title.clone(),
                        caption: r.caption.clone().unwrap_or_default(),
                        before: r.before.clone(),
                        after: r.after.clone(),
                        before_caption: r.before_caption.clone(),
                        after_caption: r.after_caption.clone(),
                        ri,
                    });
                }
            }
        }
        out
    }

    pub fn open_render(self, item: &str, ri: usize, tab: LbTab) {
        let pairs = self.pairs();
        let at = pairs
            .iter()
            .position(|p| p.item == item && p.ri == ri)
            .unwrap_or(0);
        if pairs.is_empty() {
            return;
        }
        self.lightbox.set(Some(Lightbox {
            pairs,
            at,
            tab,
            zoom: false,
            single: false,
        }));
    }

    pub fn open_images(self, item: &str, imgs: Vec<(String, String)>, at: usize) {
        let title = self
            .item(item)
            .map(|i| format!("{} · attachment", i.title))
            .unwrap_or_else(|| "Attachment".into());
        let pairs = imgs
            .into_iter()
            .enumerate()
            .map(|(i, (u, n))| LbPair {
                item: item.to_owned(),
                title: title.clone(),
                caption: n,
                before: None,
                after: Some(u),
                before_caption: None,
                after_caption: None,
                ri: i,
            })
            .collect();
        self.lightbox.set(Some(Lightbox {
            pairs,
            at,
            tab: LbTab::After,
            zoom: false,
            single: true,
        }));
    }

    // ---- images --------------------------------------------------------------------------------

    /// A loadable URL for a store image path or attachment url (reactive): direct URLs pass
    /// through; site files are read through the daemon into a cached blob URL.
    pub fn image(self, f: &str) -> Option<String> {
        if f.starts_with("blob:") || f.starts_with("data:") || f.starts_with("http") {
            return Some(f.to_owned());
        }
        let rel = site_rel(f);
        if let Some(u) = self.images.with(|m| m.get(&rel).cloned()) {
            return Some(u);
        }
        let dir = self.site_dir();
        if dir.is_empty() && !rel.starts_with('/') {
            return None;
        }
        let fresh = IMG_LOADING.with(|s| s.borrow_mut().insert(rel.clone()));
        if fresh {
            spawn_local(async move {
                if let Ok((bytes, mime)) = read_site_file(&rel).await {
                    let url = blob_url(&bytes, &mime);
                    if !url.is_empty() {
                        self.images.update(|m| {
                            m.insert(rel, url);
                        });
                    }
                }
            });
        }
        None
    }

    // ---- mutations -----------------------------------------------------------------------------

    /// Moves a card; a working agent asks first (`needsCancel`). Optimistic.
    pub fn move_item(self, id: String, to: Option<String>, order: Option<f64>, cancel: bool) {
        let Some(it) = self
            .items
            .with_untracked(|l| l.iter().find(|i| i.id == id).cloned())
        else {
            return;
        };
        let same = to
            .as_deref()
            .is_none_or(|t| self.column(&it) == column_of(t));
        if same && order.is_none() {
            return;
        }
        if !same && !cancel && self.active_agent(&id).is_some() {
            self.cancel_ask.set(Some(CancelAsk {
                id,
                to: to.unwrap_or_default(),
                order,
            }));
            return;
        }
        let before = it.clone();
        self.items.update(|l| {
            if let Some(x) = l.iter_mut().find(|i| i.id == id) {
                if !same {
                    if let Some(t) = &to {
                        x.status = t.clone();
                    }
                }
                if order.is_some() {
                    x.order = order;
                }
            }
        });
        let mut body = json!({ "itemId": id });
        if !same {
            body["to"] = to.clone().into();
        }
        if let Some(o) = order {
            body["order"] = o.into();
        }
        if cancel {
            body["cancel"] = true.into();
        }
        spawn_local(async move {
            match call("item.move", body).await {
                Ok(v) if v["needsCancel"].as_bool() == Some(true) => {
                    self.restore(before);
                    self.cancel_ask.set(Some(CancelAsk {
                        id,
                        to: to.unwrap_or_default(),
                        order,
                    }));
                }
                Ok(_) => {}
                Err(e) => {
                    self.restore(before);
                    self.toast(format!("Could not move #{id}: {e}"), false);
                }
            }
        });
    }

    fn restore(self, it: Item) {
        self.items.update(|l| {
            if let Some(x) = l.iter_mut().find(|i| i.id == it.id) {
                *x = it;
            }
        });
    }

    pub fn act(self, name: &'static str, body: Value, what: String) {
        spawn_local(async move {
            if let Err(e) = call(name, body).await {
                self.toast(format!("Could not {what}: {e}"), false);
            }
        });
    }

    pub fn mark_done(self, id: &str) {
        self.act(
            "item.done",
            json!({ "itemId": id }),
            format!("mark #{id} done"),
        );
    }

    pub fn approve(self, id: &str) {
        let fid = self.threads.with_untracked(|t| {
            t.iter()
                .rev()
                .find(|x| x.item_id == id)
                .map(|x| x.id.clone())
        });
        match fid {
            Some(f) => self.act(
                "thread.approve",
                json!({ "threadId": f, "itemId": id }),
                format!("approve #{id}"),
            ),
            None => self.mark_done(id),
        }
    }

    pub fn archive_item(self, id: &str) {
        if self.open.get_untracked().as_deref() == Some(id) {
            self.close_ticket();
        }
        self.act(
            "item.archive",
            json!({ "itemId": id }),
            format!("archive #{id}"),
        );
    }

    pub fn restore_item(self, id: &str) {
        self.close_ticket();
        self.act(
            "item.restore",
            json!({ "itemId": id }),
            format!("restore #{id}"),
        );
    }

    pub fn archive_done(self) {
        self.act(
            "item.archive_done",
            json!({}),
            "archive done tickets".into(),
        );
    }

    pub async fn assign(self, id: String, who: Vec<String>) -> Result<(), String> {
        call(
            "item.assign",
            json!({ "itemId": id, "assignees": who.clone() }),
        )
        .await?;
        self.items.update(|l| {
            if let Some(x) = l.iter_mut().find(|i| i.id == id) {
                x.assignees = who;
            }
        });
        Ok(())
    }

    pub fn decide(self, action: &str, confirm: bool) {
        self.act(
            "action.decide",
            json!({ "actionId": action, "decision": if confirm { "confirm" } else { "cancel" } }),
            "decide the action".into(),
        );
    }

    /// Sends a reviewer message (with attachments) to an item's thread: a reply to its latest
    /// thread, or a new one. Optimistic; returns the error to show on failure.
    pub async fn send(self, item: String, text: String, files: Vec<Pending>) -> Result<(), String> {
        if text.chars().count() > MAX_TEXT {
            return Err(format!("Keep it under {MAX_TEXT} characters."));
        }
        let fid = self.threads.with_untracked(|t| {
            t.iter()
                .rev()
                .find(|x| x.item_id == item)
                .map(|x| x.id.clone())
        });
        let opt = Message {
            role: "reviewer".into(),
            author: Some("reviewer".into()),
            origin: Some("user".into()),
            text: text.clone(),
            at: now_iso(),
            pending: true,
            attachments: files
                .iter()
                .map(|f| Attachment {
                    name: f.name.clone(),
                    url: f.blob.clone().unwrap_or_default(),
                    mime: f.mime.clone(),
                    size: f.size,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        self.sending
            .update(|m| m.entry(item.clone()).or_default().push(opt));
        let undo = |e: String| {
            self.sending.update(|m| {
                if let Some(l) = m.get_mut(&item) {
                    l.retain(|x| x.text != text);
                }
            });
            e
        };
        let scope = fid.clone().unwrap_or_else(|| format!("item{item}"));
        let mut atts = Vec::new();
        for f in &files {
            match self.upload(&scope, f).await {
                Ok(a) => atts.push(a),
                Err(e) => return Err(undo(e)),
            }
        }
        let r = match &fid {
            Some(f) => {
                call(
                    "thread.reply",
                    json!({ "threadId": f, "text": text, "attachments": atts }),
                )
                .await
            }
            None => {
                call(
                    "thread.post",
                    json!({ "itemId": item, "text": text, "attachments": atts }),
                )
                .await
            }
        };
        match r {
            Ok(_) => Ok(()),
            Err(e) => Err(undo(e)),
        }
    }

    /// Chunked base64 upload (`uploadId`, `offset`, `dataBase64`, `final`); the attachment the
    /// daemon stored.
    async fn upload(self, scope: &str, f: &Pending) -> Result<Value, String> {
        let b64 = base64::engine::general_purpose::STANDARD;
        let total = f.bytes.len();
        let upload_id = format!(
            "up-{}-{}",
            now_ms() as u64,
            (js_sys::Math::random() * 1e9) as u64
        );
        let mut offset = 0usize;
        loop {
            let end = (offset + CHUNK).min(total);
            let last = end >= total;
            let v = call(
                "upload",
                json!({
                    "uploadId": upload_id, "scope": scope, "name": f.name, "mime": f.mime,
                    "offset": offset, "dataBase64": b64.encode(&f.bytes[offset..end]),
                    "final": last,
                }),
            )
            .await
            .map_err(|e| format!("Upload of {} failed: {e}", f.name))?;
            if last {
                return v
                    .get("attachment")
                    .filter(|a| a.is_object())
                    .cloned()
                    .ok_or_else(|| format!("Upload of {} failed: no attachment", f.name));
            }
            offset = end;
        }
    }

    pub async fn set_config(self, patch: Value) -> Result<(), String> {
        let v = call("config.set", json!({ "config": patch })).await?;
        let c = if v["config"].is_object() {
            &v["config"]
        } else {
            &v
        };
        if c.is_object() && !c.as_object().is_some_and(|o| o.is_empty()) {
            self.apply("config", c);
        }
        Ok(())
    }

    pub async fn worker_restart(self) -> Result<(), String> {
        call("worker.restart", json!({})).await.map(|_| ())
    }

    pub async fn worker_status(self) {
        if let Ok(v) = call("worker.status", json!({})).await {
            self.worker.set(v);
        }
    }
}

/// Reads a render or upload through the plugin (`feedback_loop.file`): the site lives in the
/// daemon home, which the generic file reader refuses.
pub async fn read_site_file(path: &str) -> Result<(Vec<u8>, String), String> {
    use base64::Engine;
    let v = call("file", json!({ "path": path })).await?;
    let mime = v["mime"]
        .as_str()
        .unwrap_or("application/octet-stream")
        .to_owned();
    let b64 = v["dataBase64"].as_str().ok_or("empty file")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| e.to_string())?;
    Ok((bytes, mime))
}

pub fn blob_url(bytes: &[u8], mime: &str) -> String {
    let arr = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::of1(&arr);
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime);
    web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts)
        .ok()
        .and_then(|b| web_sys::Url::create_object_url_with_blob(&b).ok())
        .unwrap_or_default()
}

// ---- deep links --------------------------------------------------------------------------------

fn url_with(id: Option<&str>) -> Option<String> {
    let loc = web_sys::window()?.location();
    let search = loc.search().ok()?;
    let params = web_sys::UrlSearchParams::new_with_str(&search).ok()?;
    match id {
        Some(i) => params.set("fl", i),
        None => params.delete("fl"),
    }
    let q: String = params.to_string().into();
    let path = loc.pathname().ok()?;
    Some(if q.is_empty() {
        path
    } else {
        format!("{path}?{q}")
    })
}

fn push_url(id: Option<&str>) {
    let Some(w) = web_sys::window() else { return };
    let Some(url) = url_with(id) else { return };
    if let Ok(h) = w.history() {
        let cur = deep_link();
        if cur.as_deref() == id {
            return;
        }
        if id.is_some() && cur.is_none() {
            let _ = h.push_state_with_url(&json!({ "fl": 1 }).to_string().into(), "", Some(&url));
        } else {
            let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url));
        }
    }
}

fn replace_url(id: Option<&str>) {
    let Some(w) = web_sys::window() else { return };
    let Some(url) = url_with(id) else { return };
    if let Ok(h) = w.history() {
        let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url));
    }
}

/// `?fl=<id>` (also `CODE-<id>`) in the address.
pub fn deep_link() -> Option<String> {
    let s = web_sys::window()?.location().search().ok()?;
    let p = web_sys::UrlSearchParams::new_with_str(&s).ok()?;
    let v = p.get("fl")?;
    let v = match v.split_once('-') {
        Some((c, n)) if c.chars().all(|x| x.is_ascii_alphabetic()) => n.to_owned(),
        _ => v,
    };
    (!v.is_empty()).then_some(v)
}

/// Follows Back/Forward: the address's `?fl=` opens or closes the ticket.
pub fn install_router() {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;
    thread_local! { static DONE: Cell<bool> = const { Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let Some(w) = web_sys::window() else { return };
    let cb = Closure::<dyn Fn()>::new(|| {
        let f = store();
        match deep_link() {
            Some(id) => {
                let live = f.items.with_untracked(|l| l.iter().any(|i| i.id == id));
                if live {
                    f.open.set(Some(id));
                } else {
                    f.open_archived.set(Some(id));
                }
            }
            None => {
                f.open.set(None);
                f.open_archived.set(None);
            }
        }
    });
    let _ = w.add_event_listener_with_callback("popstate", cb.as_ref().unchecked_ref());
    cb.forget();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_map_statuses() {
        assert_eq!(column_of("open"), 0);
        assert_eq!(column_of("closed"), 0);
        assert_eq!(column_of("todo"), 1);
        assert_eq!(column_of("failed"), COL_PROGRESS);
        assert_eq!(column_of("in-review"), 3);
        assert_eq!(column_of("no-ui"), 4);
        assert_eq!(column_of("blocked"), COL_BLOCKED);
        assert!(COLUMNS[COL_PROGRESS].to.is_empty());
    }

    /// The board agrees with the daemon's columns; drops this UI offers the daemon accepts.
    #[test]
    fn columns_match_protocol() {
        use frogg_protocol::feedback_loop as p;
        assert_eq!(PLUGIN_ID, p::FL_OWNER);
        assert_eq!(ITEM_LABEL, p::ITEM_LABEL);
        assert_eq!(LEAD, p::LEAD_ITEM_ID);
        for st in p::ITEM_STATUSES.iter().chain(["blocked"].iter()) {
            let mine = column_of(st);
            let theirs = p::Column::ALL
                .iter()
                .position(|c| *c == p::column_of(st))
                .unwrap();
            assert_eq!(mine, theirs, "{st}");
        }
        for (i, c) in COLUMNS.iter().enumerate() {
            if !c.to.is_empty() {
                assert_eq!(p::drop_status(p::Column::ALL[i]), Some(c.to));
            }
        }
    }

    #[test]
    fn statuses_normalise() {
        assert_eq!(norm_status("NoUI"), "no-ui");
        assert_eq!(norm_status("In-Review"), "in-review");
        assert_eq!(norm_status("weird"), "pending");
    }

    #[test]
    fn durations_read_like_the_page() {
        assert_eq!(work_dur(3900), "1h 05m");
        assert_eq!(work_dur(249), "4m 09s");
        assert_eq!(span(12), "12s");
        assert_eq!(span(3900), "1h 5m");
        assert_eq!(ago_ms(10_000.0), "just now");
        assert_eq!(ago_ms(65.0 * 60_000.0), "1h 5m ago");
        assert_eq!(fsize(2048), "2 KB");
    }

    #[test]
    fn turn_summary_words() {
        let t = Turn {
            steps: 3,
            edits: vec!["a".into(), "b".into()],
            tests: 1,
            ..Default::default()
        };
        assert_eq!(turn_summary(&t), "3 steps · edited 2 files · ran tests");
        let r = Turn {
            steps: 1,
            reads: 1,
            cmds: 2,
            ..Default::default()
        };
        assert_eq!(turn_summary(&r), "1 step · ran 2 commands · read 1 file");
    }

    #[test]
    fn refs_split_out() {
        let known = |c: Option<&str>, n: &str| {
            (n == "12" && c.is_none_or(|c| c == "FRG")).then(|| "12".to_owned())
        };
        let parts = split_refs("see #12 and #FRG-12, not a#12 or #99", &known);
        let refs: Vec<_> = parts
            .iter()
            .filter(|p| p.1.is_some())
            .map(|p| p.0.as_str())
            .collect();
        assert_eq!(refs, ["#12", "#FRG-12"]);
        let joined: String = parts.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(joined, "see #12 and #FRG-12, not a#12 or #99");
    }

    #[test]
    fn site_paths() {
        assert_eq!(site_rel("a/b.png"), "img/a/b.png");
        assert_eq!(site_rel("uploads/x.png"), "uploads/x.png");
        assert_eq!(
            site_rel("/home/u/fl/site/img/q.png"),
            "img/q.png".replace("img/", "img/")
        );
    }

    #[test]
    fn items_round_trip_unknown_fields() {
        let v = json!({"id": 12, "title": "T", "status": "todo", "weird": {"x": 1}, "labels": [{"name": "ui"}]});
        let it: Item = serde_json::from_value(v).unwrap();
        assert_eq!(it.id, "12");
        assert_eq!(it.labels, ["ui"]);
        assert_eq!(serde_json::to_value(&it).unwrap()["weird"]["x"], 1);
        assert_eq!(it.reference(), "FRG-12");
    }

    #[test]
    fn initials_skip_noise() {
        assert_eq!(initials("Feedback #12"), "A");
        assert_eq!(initials("sam doe"), "S");
        assert_eq!(initials(""), "A");
    }

    #[test]
    fn legacy_activity_is_one_turn() {
        let a = Activity {
            lines: vec![Step {
                kind: "tool".into(),
                text: "Read x".into(),
                ..Default::default()
            }],
            steps: 1,
            live: true,
            ..Default::default()
        };
        let t = a.turns("5");
        assert_eq!(t.len(), 1);
        assert!(t[0].legacy && t[0].live);
    }
}
