//! Forgotten work: open workspaces nobody has touched for a while, sorted by what is left to do
//! (clean up, merge, or save loose files), and sessions stuck waiting or silent.
//!
//! An hourly pass reads git for the idle worktrees; stuck sessions come from memory on every
//! read. It only reports: nothing is archived, merged or deleted here. Settings, snoozes and the
//! last digest live in `<home>/forgotten.json`.

use super::git::{self, Opts};
use super::{envelope, has_str, storage, worktrees, Outcome};
use crate::agents::idle::Activity;
use crate::push::native::PushService;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const HOUR_MS: i64 = 3_600_000;
const WAITING_MS: i64 = 4 * HOUR_MS;
const SILENT_MS: i64 = HOUR_MS;
const DIGEST_EVERY_MS: i64 = 24 * HOUR_MS;
/// An unchanged list is only mentioned again after this long.
const DIGEST_REPEAT_MS: i64 = 7 * 24 * HOUR_MS;
/// Host-local hours in which a digest may go out.
const DIGEST_HOURS: std::ops::Range<u32> = 9..20;
const INITIAL_DELAY: Duration = Duration::from_secs(3 * 60);
const INTERVAL: Duration = Duration::from_secs(60 * 60);
const TREE_DEADLINE: Duration = Duration::from_secs(90);
const CONCURRENCY: usize = 2;
const FILES_SHOWN: usize = 5;

const GIT: Opts<'static> = Opts {
    timeout: Duration::from_secs(30),
    read_only: true,
    by_user: false,
    accept: &[0],
};
const PROBE: Opts<'static> = Opts {
    accept: &[0, 1],
    ..GIT
};

// ---- saved state ---------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub enabled: bool,
    pub idle_hours: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            idle_hours: 24,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snooze {
    until: i64,
    /// The item's `since` when it was snoozed: later activity ends the snooze.
    since: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Digest {
    at: i64,
    ids: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    settings: Settings,
    snoozed: BTreeMap<String, Snooze>,
    digest: Digest,
}

fn file(home: &Path) -> PathBuf {
    home.join("forgotten.json")
}

fn load(home: &Path) -> Saved {
    std::fs::read(file(home))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Reads, changes and writes the file; one writer at a time.
fn change<T>(home: &Path, f: impl FnOnce(&mut Saved) -> T) -> anyhow::Result<T> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut saved = load(home);
    let out = f(&mut saved);
    let text = serde_json::to_vec_pretty(&saved)?;
    crate::store::atomic::write_file_atomic(&file(home), &text)?;
    Ok(out)
}

// ---- items ---------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: &'static str,
    pub workspace_id: Option<String>,
    pub agent_id: Option<String>,
    pub title: String,
    pub path: String,
    pub branch: Option<String>,
    pub since: i64,
    pub base: Option<String>,
    pub ahead: i64,
    pub conflicts: Option<bool>,
    pub files: Vec<String>,
    pub uncommitted: usize,
    pub terminals: usize,
}

impl Item {
    /// Stuck sessions go by session, idle workspaces by workspace.
    fn id(&self) -> String {
        let subject = match self.kind {
            "waiting" | "silent" => &self.agent_id,
            _ => &self.workspace_id,
        };
        format!("{}:{}", self.kind, subject.as_deref().unwrap_or(&self.path))
    }

    fn to_value(&self) -> Value {
        json!({
            "id": self.id(),
            "kind": self.kind,
            "workspaceId": self.workspace_id,
            "agentId": self.agent_id,
            "title": self.title,
            "path": self.path,
            "branch": self.branch,
            "since": worktrees::iso_millis(self.since),
            "base": self.base,
            "ahead": self.ahead,
            "conflicts": self.conflicts,
            "uncommitted": self.uncommitted,
            "files": self.files,
            "terminals": self.terminals,
        })
    }
}

/// Sessions waiting for an answer, or working without a word, for too long.
fn stuck(agents: &[Activity], now: i64) -> Vec<Item> {
    agents
        .iter()
        .filter_map(|a| {
            let (kind, since) = match a.waiting_since {
                Some(at) if now - at >= WAITING_MS => ("waiting", at),
                None if a.working && now - a.last_ms >= SILENT_MS => ("silent", a.last_ms),
                _ => return None,
            };
            Some(Item {
                kind,
                workspace_id: a.workspace_id.clone(),
                agent_id: Some(a.id.clone()),
                title: a
                    .title
                    .clone()
                    .unwrap_or_else(|| storage::basename(Path::new(&a.cwd))),
                path: a.cwd.clone(),
                branch: None,
                since,
                base: None,
                ahead: 0,
                conflicts: None,
                files: Vec::new(),
                uncommitted: 0,
                terminals: 0,
            })
        })
        .collect()
}

/// An open, unpinned workspace on a linked worktree.
#[derive(Clone, Debug)]
struct Tree {
    workspace_id: String,
    title: String,
    root: PathBuf,
    repo: PathBuf,
}

fn trees(deps: &storage::Deps) -> Vec<Tree> {
    let mut seen = BTreeSet::new();
    let open = deps.workspaces.iter().filter(|w| w.open && !w.pinned);
    open.filter_map(|w| {
        let root = storage::resolve(w.worktree_root.as_deref().unwrap_or(&w.cwd));
        let repo = storage::main_repo_root_of(&root)?;
        (repo != root && seen.insert(root.clone())).then(|| Tree {
            workspace_id: w.workspace_id.clone(),
            title: w.title.clone().unwrap_or_else(|| w.display_name.clone()),
            root,
            repo,
        })
    })
    .collect()
}

/// The sessions in a worktree: (one is busy, latest activity, the latest one's id).
fn use_of(root: &Path, agents: &[Activity]) -> (bool, i64, Option<String>) {
    let mine: Vec<&Activity> = agents
        .iter()
        .filter(|a| storage::inside(root, &storage::resolve(&a.cwd)))
        .collect();
    let latest = mine.iter().max_by_key(|a| a.last_ms);
    (
        mine.iter().any(|a| a.working || a.waiting_since.is_some()),
        latest.map_or(0, |a| a.last_ms),
        latest.map(|a| a.id.clone()),
    )
}

async fn text(cwd: &str, args: &[&str]) -> Option<String> {
    let out = git::run(cwd, args, GIT).await.ok()?;
    Some(out.stdout.trim_end().to_string())
}

async fn is_merged(repo: &str, head: &str, base: &str, ids: &storage::UpstreamPatchIds) -> bool {
    let ancestor = ["merge-base", "--is-ancestor", head, base];
    git::run(repo, &ancestor, PROBE)
        .await
        .is_ok_and(|o| o.code == 0)
        || storage::is_squash_or_rebase_merged(repo, head, base, Some(ids)).await
}

/// The item for a worktree idle since before `cutoff`; None when it is not, or git cannot tell.
async fn examine(
    tree: &Tree,
    bases: &[String],
    agents: &[Activity],
    cutoff: i64,
    ids: &storage::UpstreamPatchIds,
) -> Option<Item> {
    let (busy, used, agent_id) = use_of(&tree.root, agents);
    if busy || used > cutoff {
        return None;
    }
    let since = used.max(storage::last_activity(&tree.root).await);
    if since == 0 || since > cutoff {
        return None;
    }
    let root = storage::s(&tree.root);
    let head = text(&root, &["rev-parse", "HEAD"]).await?;
    let branch = text(&root, &["branch", "--show-current"]).await?;
    if bases.contains(&branch) {
        return None; // A checkout of the base itself is never merged or cleaned up.
    }
    let status = text(
        &root,
        &["status", "--porcelain", "--untracked-files=normal"],
    )
    .await?;
    let files: Vec<String> = status
        .lines()
        .filter_map(|l| l.get(3..).map(str::to_owned))
        .collect();
    let mut item = Item {
        kind: "merged",
        workspace_id: Some(tree.workspace_id.clone()),
        agent_id,
        title: tree.title.clone(),
        path: root.clone(),
        branch: Some(branch).filter(|b| !b.is_empty()),
        since,
        base: None,
        ahead: 0,
        conflicts: None,
        uncommitted: files.len(),
        files: files.into_iter().take(FILES_SHOWN).collect(),
        terminals: 0,
    };
    for base in bases {
        if is_merged(&root, &head, base, ids).await {
            item.base = Some(base.clone());
            if item.uncommitted > 0 {
                item.kind = "uncommitted";
            }
            return Some(item);
        }
    }
    // Compared with the base it is closest to.
    let mut closest: Option<(i64, &String)> = None;
    for base in bases {
        let range = format!("{base}..{head}");
        let ahead = text(&root, &["rev-list", "--count", &range])
            .await
            .and_then(|n| n.parse::<i64>().ok());
        if let Some(n) = ahead.filter(|n| closest.is_none_or(|(best, _)| *n < best)) {
            closest = Some((n, base));
        }
    }
    let (ahead, base) = closest?;
    // Exit 1 is a conflict; a git without `merge-tree --write-tree` fails, so it is not known.
    let merge = ["merge-tree", "--write-tree", "--name-only", base, &head];
    item.conflicts = git::run(&root, &merge, PROBE)
        .await
        .ok()
        .map(|o| o.code == 1);
    item.kind = "unmerged";
    item.ahead = ahead;
    item.base = Some(base.clone());
    Some(item)
}

/// Reads git for every open worktree that has been idle for `idle_ms`.
async fn check(deps: &storage::Deps, agents: &[Activity], idle_ms: i64, now: i64) -> Vec<Item> {
    let trees = trees(deps);
    let mut bases: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    let mut ids: BTreeMap<PathBuf, storage::UpstreamPatchIds> = BTreeMap::new();
    for t in &trees {
        if !bases.contains_key(&t.repo) {
            let refs = storage::base_refs(&t.repo, &deps.workspaces).await;
            bases.insert(t.repo.clone(), refs);
            ids.insert(t.repo.clone(), Default::default());
        }
    }
    let (bases, ids) = (&bases, &ids);
    let work: Vec<_> = trees
        .iter()
        .map(|t| async move {
            let one = examine(t, &bases[&t.repo], agents, now - idle_ms, &ids[&t.repo]);
            tokio::time::timeout(TREE_DEADLINE, one)
                .await
                .ok()
                .flatten()
        })
        .collect();
    futures_util::stream::iter(work)
        .buffered(CONCURRENCY)
        .filter_map(|i| async { i })
        .collect()
        .await
}

// ---- the list clients see --------------------------------------------------------

/// When the last check ran, and the idle workspaces it found.
type Found = Option<(i64, Vec<Item>)>;

fn found() -> &'static Mutex<Found> {
    static F: OnceLock<Mutex<Found>> = OnceLock::new();
    F.get_or_init(Mutex::default)
}

/// Found items that still hold (open, unpinned, no use since) plus the stuck sessions, without
/// the snoozed ones; most urgent kind first, then oldest.
fn visible(
    saved: &Saved,
    found: &[Item],
    deps: &storage::Deps,
    agents: &[Activity],
    now: i64,
) -> Vec<Item> {
    if !saved.settings.enabled {
        return Vec::new();
    }
    let idle_ms = i64::from(saved.settings.idle_hours) * HOUR_MS;
    let open: BTreeSet<&str> = deps
        .workspaces
        .iter()
        .filter(|w| w.open && !w.pinned)
        .map(|w| w.workspace_id.as_str())
        .collect();
    let mut items = stuck(agents, now);
    for i in found {
        let still_open = i.workspace_id.as_deref().is_some_and(|w| open.contains(w));
        let (busy, used, _) = use_of(Path::new(&i.path), agents);
        if still_open && !busy && used <= i.since && now - i.since >= idle_ms {
            let mut i = i.clone();
            let root = Path::new(&i.path);
            i.terminals = deps
                .terminals
                .iter()
                .filter(|t| storage::inside(root, t))
                .count();
            items.push(i);
        }
    }
    items.retain(|i| {
        let snooze = saved.snoozed.get(&i.id());
        !snooze.is_some_and(|s| s.until > now && s.since >= i.since)
    });
    let rank = |k: &str| {
        ["waiting", "silent", "uncommitted", "unmerged", "merged"]
            .iter()
            .position(|x| *x == k)
    };
    items.sort_by_key(|i| (rank(i.kind), i.since));
    items
}

fn snapshot(home: &Path) -> (Saved, Option<i64>, Vec<Item>) {
    let saved = load(home);
    let (at, idle) = match found().lock().unwrap().clone() {
        Some((at, items)) => (Some(at), items),
        None => (None, Vec::new()),
    };
    let deps = storage::Deps::live();
    let agents = storage::hub().map(|h| h.activity()).unwrap_or_default();
    let items = visible(&saved, &idle, &deps, &agents, storage::now_ms());
    (saved, at, items)
}

fn state_value(settings: &Settings, at: Option<i64>, items: &[Item]) -> Value {
    json!({
        "settings": settings,
        "checkedAt": at.map(worktrees::iso_millis),
        "items": items.iter().map(Item::to_value).collect::<Vec<_>>(),
    })
}

// ---- requests --------------------------------------------------------------------

fn idle_hours(v: &Value) -> Option<u32> {
    let n = v.as_f64()?;
    ((1.0..=8760.0).contains(&n) && n.fract() == 0.0).then_some(n as u32)
}

pub fn claims(message: &Value) -> bool {
    if !has_str(message, "requestId") {
        return false;
    }
    match message["type"].as_str() {
        Some("workspace.forgotten.get_list.request") => true,
        Some("workspace.forgotten.snooze.request") => {
            has_str(message, "id")
                && message["hours"]
                    .as_f64()
                    .is_some_and(|h| (1.0..=8760.0).contains(&h))
        }
        Some("workspace.forgotten.update_settings.request") => {
            let s = &message["settings"];
            s.is_object()
                && s.get("enabled").is_none_or(Value::is_boolean)
                && s.get("idleHours").is_none_or(|v| idle_hours(v).is_some())
        }
        _ => false,
    }
}

fn apply(home: &Path, message: &Value, items: &[Item], now: i64) -> anyhow::Result<()> {
    match message["type"].as_str() {
        Some("workspace.forgotten.snooze.request") => {
            let id = message["id"].as_str().unwrap_or_default();
            // Gone already: nothing left to hide.
            let Some(item) = items.iter().find(|i| i.id() == id) else {
                return Ok(());
            };
            let until = now + (message["hours"].as_f64().unwrap_or(24.0) * HOUR_MS as f64) as i64;
            change(home, |s| {
                s.snoozed.retain(|_, z| z.until > now);
                let since = item.since;
                s.snoozed.insert(id.to_owned(), Snooze { until, since });
            })
        }
        Some("workspace.forgotten.update_settings.request") => change(home, |s| {
            if let Some(on) = message["settings"]["enabled"].as_bool() {
                s.settings.enabled = on;
            }
            if let Some(h) = idle_hours(&message["settings"]["idleHours"]) {
                s.settings.idle_hours = h;
            }
        }),
        _ => Ok(()),
    }
}

pub fn handle(message: &Value) -> Outcome {
    let home = git::Ctx::load().home;
    let kind = message["type"].as_str().unwrap_or_default();
    let (mut saved, mut at, mut items) = snapshot(&home);
    let mut error = Value::Null;
    if kind != "workspace.forgotten.get_list.request" {
        match apply(&home, message, &items, storage::now_ms()) {
            Ok(()) => {
                (saved, at, items) = snapshot(&home);
                send(false, &state_value(&saved.settings, at, &items));
                // A shorter threshold can bring in workspaces the last check passed over.
                if kind == "workspace.forgotten.update_settings.request" {
                    wake().notify_one();
                }
            }
            Err(e) => error = json!(e.to_string()),
        }
    }
    Outcome::reply(
        &kind.replace(".request", ".response"),
        json!({ "requestId": message["requestId"], "error": error,
                "state": state_value(&saved.settings, at, &items) }),
    )
}

// ---- the hourly pass ---------------------------------------------------------------

fn wake() -> &'static tokio::sync::Notify {
    static W: OnceLock<tokio::sync::Notify> = OnceLock::new();
    W.get_or_init(tokio::sync::Notify::new)
}

fn send(digest: bool, state: &Value) {
    let payload = json!({ "digest": digest, "state": state });
    crate::fanout::send(envelope("workspace.forgotten.update", payload).to_string());
}

/// At most daily, by day, and only for something new; an unchanged list comes back weekly.
fn digest_due(last: &Digest, ids: &BTreeSet<String>, now: i64, hour: u32) -> bool {
    let age = now - last.at;
    !ids.is_empty()
        && DIGEST_HOURS.contains(&hour)
        && age >= DIGEST_EVERY_MS
        && (age >= DIGEST_REPEAT_MS || !ids.is_subset(&last.ids))
}

/// "3 sessions may need you", and what for.
fn digest_text(items: &[Item]) -> (String, String) {
    let n = items.len();
    let title = if n == 1 {
        "1 session may need you".to_string()
    } else {
        format!("{n} sessions may need you")
    };
    let count = |kinds: &[&str]| items.iter().filter(|i| kinds.contains(&i.kind)).count();
    let parts = [
        (count(&["waiting", "silent"]), "stuck"),
        (count(&["uncommitted"]), "with loose files"),
        (count(&["unmerged"]), "to merge"),
        (count(&["merged"]), "to clean up"),
    ];
    let body: Vec<String> = parts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
    (title, body.join(" · "))
}

async fn pass(push: Option<&Arc<PushService>>) {
    let home = git::Ctx::load().home;
    let saved = load(&home);
    let now = storage::now_ms();
    let items = if saved.settings.enabled {
        let agents = storage::hub().map(|h| h.activity()).unwrap_or_default();
        let idle_ms = i64::from(saved.settings.idle_hours) * HOUR_MS;
        check(&storage::Deps::live(), &agents, idle_ms, now).await
    } else {
        Vec::new()
    };
    *found().lock().unwrap() = Some((now, items));

    let (saved, at, items) = snapshot(&home);
    let ids: BTreeSet<String> = items.iter().map(Item::id).collect();
    let hour = crate::local_time::at(now / 1000).map_or(0, |t| u32::from(t.hour));
    let mut digest = digest_due(&saved.digest, &ids, now, hour);
    if digest {
        // Not saved means it would be sent every hour, so it is not sent.
        if let Err(error) = change(&home, |s| s.digest = Digest { at: now, ids }) {
            tracing::warn!(%error, "could not save the forgotten-work digest");
            digest = false;
        }
    }
    send(digest, &state_value(&saved.settings, at, &items));
    if let Some(push) = push.filter(|p| digest && !p.client_active("")) {
        let (title, body) = digest_text(&items);
        push.push_kind("forgotten_work", &title, &body);
    }
}

/// Starts the hourly pass (no Node worker: this front owns workspaces and agents).
pub fn start(push: Option<Arc<PushService>>) {
    // Never against the home of whoever runs the tests.
    if cfg!(test) {
        return;
    }
    tokio::spawn(async move {
        let mut wait = INITIAL_DELAY;
        loop {
            // A changed setting is applied at once.
            let _ = tokio::time::timeout(wait, wake().notified()).await;
            pass(push.as_ref()).await;
            wait = INTERVAL;
        }
    });
}

#[cfg(test)]
#[path = "forgotten_tests.rs"]
mod tests;
