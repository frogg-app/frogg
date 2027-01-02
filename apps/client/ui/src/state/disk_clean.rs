//! What the Storage tool's "Clean up" tab offers, read from the last scan (`state::disk`): groups
//! of items, each with a size, when it was last used and whether it starts ticked. Clean selected
//! removes the ticked ones:
//!
//! - worktrees, build folders and the Docker build cache through `daemon.storage.run_cleanup`,
//!   which checks each again just before it goes;
//! - Frogg's own `logs`, `tts_cache` and `temp` through `daemon.storage.clean`, by category.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::checkout::detached;
use super::disk::{self, Removed, Report, Target};

/// An open worktree's build folders start ticked once nobody has used it for this long.
const UNUSED_MS: f64 = 2.0 * 86_400_000.0;

#[derive(Debug, Clone, PartialEq)]
pub enum How {
    /// `daemon.storage.run_cleanup`.
    Target(Target),
    /// `daemon.storage.clean` for this category id.
    Category(&'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Its path, or the category's id.
    pub key: String,
    pub name: String,
    /// Where it is, or what is special about it.
    pub note: String,
    pub bytes: f64,
    pub last_used: Option<f64>,
    /// Starts ticked.
    pub advised: bool,
    pub how: How,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: &'static str,
    pub label: &'static str,
    pub why: &'static str,
    /// Largest first.
    pub items: Vec<Item>,
}

/// Something the scan found that stays, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub path: String,
    pub bytes: f64,
    pub reason: String,
}

/// A Frogg-owned area the host only measures.
#[derive(Debug, Clone, PartialEq)]
pub struct Owned {
    pub label: String,
    pub bytes: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Offer {
    pub groups: Vec<Group>,
    pub kept: Vec<Kept>,
    pub owned: Vec<Owned>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    pub freed: f64,
    pub removed: usize,
    pub failed: Vec<String>,
}

/// The group definitions, in display order: (id, label, why).
const GROUPS: [(&str, &str, &str); 8] = [
    (
        "target",
        "Rust build output",
        "target folders. The next cargo build makes them again.",
    ),
    (
        "node_modules",
        "node_modules",
        "Installed packages. The next npm install brings them back.",
    ),
    (
        "worktrees",
        "Finished worktrees",
        "Merged, nothing uncommitted and not in use. Branches stay.",
    ),
    (
        "unmerged",
        "Unmerged worktrees",
        "Nothing uncommitted and not in use, but not merged yet. The branch and its commits stay.",
    ),
    (
        "docker",
        "Docker build cache",
        "Build layers nothing uses. Images, containers and volumes stay.",
    ),
    (
        "logs",
        "Old daemon logs",
        "Rotated logs. The live daemon.log stays.",
    ),
    (
        "tts_cache",
        "Speech cache",
        "Voice clips. Made again when read aloud.",
    ),
    (
        "temp",
        "Temp leftovers",
        "Scratch files of finished agent runs and interrupted imports.",
    ),
];

/// Size-only areas as words.
fn owned_label(id: &str) -> String {
    match id {
        "agents" => "Agent records (incl. archived)",
        "projects" => "Imported projects",
        "provider_accounts" => "Provider accounts",
        "uploads" => "Uploads",
        "models" => "Speech models",
        "daemon_versions" => "Daemon versions",
        "project_import_staging" => "Import staging",
        other => return other.replace('_', " "),
    }
    .to_owned()
}

/// Whether `path` is `root` or below it.
pub fn inside(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '\\']))
}

/// When a worktree, or a folder in it, was last used: its git activity or a chat there.
fn last_used(r: &Report, root: &str) -> Option<f64> {
    let git = r.worktrees.iter().filter(|w| w.path == root);
    let chats = r.sessions.iter().filter(|s| inside(&s.cwd, root));
    git.map(|w| w.last_activity_at)
        .chain(chats.filter_map(|s| s.last_activity_at))
        .filter(|t| *t > 0.0)
        .reduce(f64::max)
}

/// Sorts the report into what can go, what stays and what is only measured.
pub fn offer(r: &Report, now: f64) -> Offer {
    let mut by_group: HashMap<&'static str, Vec<Item>> = HashMap::new();
    let mut out = Offer::default();
    let mut add = |id: &'static str, item: Item| by_group.entry(id).or_default().push(item);

    for w in &r.worktrees {
        if !w.cleanable && !w.branch_kept {
            out.kept.push(Kept {
                path: w.path.clone(),
                // Its build folders are counted on their own.
                bytes: (w.bytes - w.build_cache_bytes).max(0.0),
                reason: match w.clean_blocked_reason.as_deref().unwrap_or("") {
                    "in_use" => "open in Frogg: archive its session to remove it".into(),
                    "uncommitted" => match w.uncommitted_count {
                        1 => "1 uncommitted change".into(),
                        n => format!("{n} uncommitted changes"),
                    },
                    other => disk::reason_text(other).into(),
                },
            });
            continue;
        }
        add(
            if w.cleanable { "worktrees" } else { "unmerged" },
            Item {
                key: w.path.clone(),
                name: disk::tail(&w.path).to_owned(),
                note: w.branch.clone().unwrap_or_else(|| "detached".into()),
                bytes: w.bytes,
                last_used: last_used(r, &w.path),
                advised: w.cleanable,
                how: How::Target(w.target()),
            },
        );
    }
    for c in &r.build_caches {
        // One in a finished worktree goes with it.
        let finished = |w: &disk::Worktree| w.cleanable && inside(&c.path, &w.path);
        if r.worktrees.iter().any(finished) {
            continue;
        }
        if c.in_use && !c.idle {
            out.kept.push(Kept {
                path: c.path.clone(),
                bytes: c.bytes,
                reason: "something is using it".into(),
            });
            continue;
        }
        let root = c.worktree_path.as_deref().or(c.project_root.as_deref());
        let used = root.and_then(|p| last_used(r, p));
        let tree = root.map(disk::tail).unwrap_or_default();
        let sub = root
            .and_then(|root| c.path.strip_prefix(root))
            .and_then(|p| p.trim_start_matches(['/', '\\']).strip_suffix(&c.kind))
            .map(|p| p.trim_end_matches(['/', '\\']))
            .unwrap_or_default();
        let mut note = vec![];
        if !sub.is_empty() {
            note.push(sub.to_owned());
        }
        if c.in_use {
            note.push("open in Frogg, nothing running".into());
        }
        add(
            if c.kind == "target" {
                "target"
            } else {
                "node_modules"
            },
            Item {
                key: c.path.clone(),
                name: tree.to_owned(),
                note: note.join(" · "),
                bytes: c.bytes,
                last_used: used,
                advised: !c.in_use || used.is_some_and(|t| now - t >= UNUSED_MS),
                how: How::Target(c.target()),
            },
        );
    }
    if let Some(d) = r.docker.as_ref().filter(|d| d.prunable() > 0.0) {
        add(
            "docker",
            Item {
                key: "docker".into(),
                name: "docker builder prune".into(),
                note: String::new(),
                bytes: d.prunable(),
                last_used: None,
                advised: true,
                how: How::Target(Target {
                    kind: "docker_build_cache".into(),
                    path: "docker".into(),
                    ..Target::default()
                }),
            },
        );
    }
    for a in &r.owned {
        let cleanable = ["logs", "tts_cache", "temp"]
            .into_iter()
            .find(|id| *id == a.id && a.cleanable);
        match cleanable {
            Some(id) if a.reclaimable_bytes.unwrap_or(0.0) > 0.0 => add(
                id,
                Item {
                    key: id.into(),
                    name: a.path.clone().unwrap_or_default(),
                    note: String::new(),
                    bytes: a.reclaimable_bytes.unwrap_or(0.0),
                    last_used: None,
                    advised: true,
                    how: How::Category(id),
                },
            ),
            None if !a.cleanable && a.exists && a.bytes > 0.0 => out.owned.push(Owned {
                label: owned_label(&a.id),
                bytes: a.bytes,
            }),
            _ => {}
        }
    }

    for (id, label, why) in GROUPS {
        if let Some(mut items) = by_group.remove(id) {
            items.sort_by(|a, b| b.bytes.total_cmp(&a.bytes));
            out.groups.push(Group {
                id,
                label,
                why,
                items,
            });
        }
    }
    out.kept.sort_by(|a, b| b.bytes.total_cmp(&a.bytes));
    out.owned.sort_by(|a, b| b.bytes.total_cmp(&a.bytes));
    out
}

/// `items` without those inside a worktree that is among them: it takes them along.
pub fn distinct(items: Vec<Item>) -> Vec<Item> {
    let trees: HashSet<String> = items
        .iter()
        .filter(|i| matches!(&i.how, How::Target(t) if t.kind == "worktree"))
        .map(|i| i.key.clone())
        .collect();
    items
        .into_iter()
        .filter(|i| trees.contains(&i.key) || !trees.iter().any(|t| inside(&i.key, t)))
        .collect()
}

pub fn bytes_of(items: &[Item]) -> f64 {
    items.iter().map(|i| i.bytes).sum()
}

/// Everything that can go, in bytes.
pub fn reclaimable(r: &Report, now: f64) -> f64 {
    let all = offer(r, now).groups.into_iter().flat_map(|g| g.items);
    bytes_of(&distinct(all.collect()))
}

#[derive(Clone, Copy)]
pub struct Cleaner {
    /// Ticks the user changed, by item key; the rest are as advised.
    ticks: RwSignal<HashMap<String, bool>>,
    /// Groups whose items are shown.
    pub open: RwSignal<HashSet<&'static str>>,
    pub cleaning: RwSignal<bool>,
    pub outcome: RwSignal<Option<Outcome>>,
    pub error: RwSignal<Option<String>>,
}

thread_local! {
    static STORE: Cell<Option<Cleaner>> = const { Cell::new(None) };
}

fn reset(c: Cleaner) {
    c.ticks.set(HashMap::new());
    c.open.set(HashSet::new());
    c.cleaning.set(false);
    c.outcome.set(None);
    c.error.set(None);
}

pub fn store() -> Cleaner {
    if let Some(s) = STORE.with(|s| s.get()) {
        return s;
    }
    let s = detached(
        || Cleaner {
            ticks: RwSignal::new(HashMap::new()),
            open: RwSignal::new(HashSet::new()),
            cleaning: RwSignal::new(false),
            outcome: RwSignal::new(None),
            error: RwSignal::new(None),
        },
        reset,
    );
    STORE.with(|c| c.set(Some(s)));
    s
}

impl Cleaner {
    /// Whether an item is ticked (reactive).
    pub fn is_on(self, i: &Item) -> bool {
        self.ticks
            .with(|t| t.get(&i.key).copied().unwrap_or(i.advised))
    }

    pub fn tick(self, items: &[Item], on: bool) {
        self.ticks
            .update(|t| t.extend(items.iter().map(|i| (i.key.clone(), on))));
    }

    /// Back to what Frogg advises.
    pub fn advise(self) {
        self.ticks.set(HashMap::new());
    }

    pub fn toggle_open(self, id: &'static str) {
        self.open.update(|o| {
            if !o.remove(id) {
                o.insert(id);
            }
        });
    }

    /// The ticked items of `offer`, each byte once (reactive).
    pub fn chosen(self, offer: &Offer) -> Vec<Item> {
        let all = offer.groups.iter().flat_map(|g| &g.items);
        distinct(all.filter(|i| self.is_on(i)).cloned().collect())
    }

    /// Removes `items` as a background job, then scans again. The tab can be left meanwhile; a
    /// toast reports the result.
    pub fn clean(self, items: Vec<Item>) {
        if items.is_empty() || self.cleaning.get_untracked() || super::disk_job::running() {
            return;
        }
        self.outcome.set(None);
        self.error.set(None);
        let client = if disk::mock_mode() {
            None
        } else {
            match super::config::need() {
                Ok(c) => Some(c),
                Err(e) => return self.error.set(Some(e)),
            }
        };
        self.cleaning.set(true);
        super::disk_job::start(items.len());
        let Some(c) = client else {
            let removed: Vec<Removed> = items.iter().map(Item::removed).collect();
            let o = Outcome {
                freed: bytes_of(&items),
                removed: items.len(),
                failed: vec![],
            };
            let steps = items.iter().map(|i| (i.name.clone(), i.bytes)).collect();
            super::disk_job::simulate(steps, move || self.cleaned(o, &removed));
            return;
        };
        let (mut targets, mut categories) = (vec![], vec![]);
        for i in &items {
            match &i.how {
                How::Target(t) => targets.push(t.clone()),
                How::Category(id) => categories.push((*id, i.removed())),
            }
        }
        spawn_local(async move {
            let mut o = Outcome::default();
            let mut gone = vec![];
            if !targets.is_empty() {
                let r = super::disk_job::run_targets(&c, &targets).await;
                o.freed += r.bytes_freed;
                o.removed += r.removed.len();
                o.failed.extend(r.skipped.iter().map(|s| {
                    let name = super::disk_job::label_of(&s.path);
                    format!("{name}: {}", disk::reason_text(&s.reason))
                }));
                o.failed.extend(r.error);
                gone = r.removed;
            }
            for (id, removed) in categories {
                let label = GROUPS.iter().find(|g| g.0 == id).map_or(id, |g| g.1);
                super::disk_job::set_current(Some(label.to_owned()));
                let res = super::config::call(
                    &c,
                    "daemon.storage.clean.request",
                    json!({ "categoryId": id }),
                    "daemon.storage.clean.response",
                    Some(600_000),
                )
                .await;
                match res {
                    Ok(v) => {
                        let freed = v["bytesFreed"].as_f64().unwrap_or(0.0);
                        o.freed += freed;
                        o.removed += v["removedCount"].as_f64().unwrap_or(0.0) as usize;
                        gone.push(removed);
                        super::disk_job::step(freed, true, None);
                    }
                    Err(e) => {
                        o.failed.push(format!("{label}: {e}"));
                        super::disk_job::step(0.0, false, None);
                    }
                }
            }
            self.cleaned(o, &gone);
        });
    }

    fn cleaned(self, o: Outcome, gone: &[Removed]) {
        let all_failed = o.removed == 0 && !o.failed.is_empty();
        super::disk_job::finish(
            o.freed,
            o.removed,
            o.failed.len(),
            all_failed.then(|| o.failed.join(" · ")),
            true,
        );
        self.outcome.try_set(Some(o));
        self.ticks.try_set(HashMap::new());
        self.cleaning.try_set(false);
        disk::store().after_clean(gone);
    }
}

impl Item {
    fn removed(&self) -> Removed {
        Removed {
            kind: match &self.how {
                How::Target(t) => t.kind.clone(),
                How::Category(_) => "category".into(),
            },
            path: self.key.clone(),
            bytes: self.bytes,
        }
    }
}

/// Frogg's own areas from a daemon whose scan leaves them out.
pub(super) async fn list_owned(c: &frogg_client_core::DaemonClient) -> Result<Value, String> {
    let list = super::config::call(
        c,
        "daemon.storage.list.request",
        json!({ "refresh": true }),
        "daemon.storage.list.response",
        Some(300_000),
    )
    .await?;
    Ok(list["categories"].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: f64 = 86_400_000.0;
    const NOW: f64 = 100.0 * DAY;

    fn report() -> Report {
        let tree = |path: &str, idle: f64, blocked: Option<&str>, kept: bool| {
            json!({ "path": path, "branch": "b", "bytes": 10, "buildCacheBytes": 6,
                    "lastActivityAt": NOW - idle * DAY, "cleanable": blocked.is_none(),
                    "cleanBlockedReason": blocked, "branchKept": kept, "uncommittedCount": 2 })
        };
        let cache = |tree: &str, kind: &str, in_use: bool, idle: bool| {
            json!({ "path": format!("{tree}/{kind}"), "kind": kind, "bytes": 6,
                    "worktreePath": tree, "inUse": in_use, "idle": idle })
        };
        serde_json::from_value(json!({
            "worktrees": [
                tree("/w/done", 9.0, None, false),
                tree("/w/open", 5.0, Some("in_use"), false),
                tree("/w/today", 0.1, Some("in_use"), false),
                tree("/w/busy", 0.0, Some("in_use"), false),
                tree("/w/branch", 9.0, Some("unmerged"), true),
                tree("/w/dirty", 9.0, Some("uncommitted"), false),
            ],
            "buildCaches": [
                cache("/w/done", "target", false, false),
                cache("/w/open", "target", true, true),
                cache("/w/today", "target", true, true),
                cache("/w/busy", "target", true, false),
                cache("/w/branch", "node_modules", false, false),
            ],
            "docker": { "buildCacheBytes": 50, "buildCachePrunableBytes": 5 },
            "owned": [
                { "id": "logs", "exists": true, "bytes": 50, "cleanable": true, "reclaimableBytes": 20 },
                { "id": "tts_cache", "exists": true, "bytes": 5, "cleanable": true, "reclaimableBytes": 0 },
                { "id": "worktrees", "exists": true, "bytes": 99, "cleanable": true, "reclaimableBytes": 99 },
                { "id": "models", "exists": true, "bytes": 70, "cleanable": false },
            ],
        }))
        .unwrap()
    }

    #[test]
    fn the_report_sorts_into_what_goes_and_what_stays() {
        let o = offer(&report(), NOW);
        let got: Vec<(&str, Vec<(&str, bool)>)> = o
            .groups
            .iter()
            .map(|g| {
                let items = g.items.iter().map(|i| (i.key.as_str(), i.advised));
                (g.id, items.collect())
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "target",
                    vec![("/w/open/target", true), ("/w/today/target", false)]
                ),
                ("node_modules", vec![("/w/branch/node_modules", true)]),
                ("worktrees", vec![("/w/done", true)]),
                ("unmerged", vec![("/w/branch", false)]),
                ("docker", vec![("docker", true)]),
                ("logs", vec![("logs", true)]),
            ]
        );
        let kept: Vec<&str> = o.kept.iter().map(|k| k.path.as_str()).collect();
        assert_eq!(
            kept,
            [
                "/w/busy/target",
                "/w/open",
                "/w/today",
                "/w/busy",
                "/w/dirty"
            ]
        );
        assert_eq!(o.kept[4].reason, "2 uncommitted changes");
        assert_eq!(o.owned[0].label, "Speech models");
        assert_eq!(o.owned.len(), 1);
    }

    #[test]
    fn targets_ask_for_no_more_than_they_need() {
        let o = offer(&report(), NOW);
        let sent = |key: &str| {
            let item = o.groups.iter().flat_map(|g| &g.items);
            match &item.clone().find(|i| i.key == key).unwrap().how {
                How::Target(t) => serde_json::to_value(t).unwrap(),
                How::Category(_) => Value::Null,
            }
        };
        assert_eq!(
            sent("/w/done"),
            json!({ "kind": "worktree", "path": "/w/done" })
        );
        assert_eq!(sent("/w/branch")["allowUnmerged"], true);
        assert_eq!(sent("/w/open/target")["allowOpen"], true);
        assert!(sent("/w/branch/node_modules").get("allowOpen").is_none());
    }

    #[test]
    fn a_worktree_takes_its_build_folders_along() {
        let o = offer(&report(), NOW);
        let all: Vec<Item> = o.groups.into_iter().flat_map(|g| g.items).collect();
        let keys: Vec<String> = distinct(all).into_iter().map(|i| i.key).collect();
        assert!(keys.contains(&"/w/branch".to_owned()));
        assert!(!keys.contains(&"/w/branch/node_modules".to_owned()));
        // target 6+6, worktrees 10+10, docker 5, logs 20.
        assert_eq!(reclaimable(&report(), NOW), 57.0);
    }

    #[test]
    fn an_older_daemon_offers_only_what_is_not_in_use() {
        let mut r = report();
        r.build_caches.iter_mut().for_each(|c| c.idle = false);
        let o = offer(&r, NOW);
        assert!(o.groups.iter().all(|g| g.id != "target"));
    }

    #[test]
    fn inside_needs_a_separator() {
        assert!(inside("/w/a/target", "/w/a"));
        assert!(!inside("/w/ab/target", "/w/a"));
        assert!(inside("/w/a", "/w/a"));
    }
}
