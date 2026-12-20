//! The Storage tool's "Clean up" pass (CCleaner-style): Analyse asks the host what it could
//! free, groups it into categories with a size and a reason, and Clean selected removes the
//! ticked ones. Built on three contracts:
//!
//! - `daemon.storage.scan`: measures the host and streams `daemon.storage.scan_progress`, which
//!   `Live` folds into the rows shown while Analyse runs. The preview reuses its report.
//! - `daemon.storage.preview_cleanup` with no targets: every safe worktree, build cache and the
//!   Docker build cache, each re-validated on the host (`run_cleanup` removes them).
//! - `daemon.storage.list`: Frogg-owned categories; `logs`, `tts_cache` and `temp` clean by
//!   category (`daemon.storage.clean`), the rest are reported size-only.
//!
//! Worktree categories from `storage.list` are left out: the preview already itemises the
//! worktrees it can remove safely, and counting both would double the total.

use std::cell::Cell;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::checkout::{detached, err_text};
use super::disk::{
    Node, Preview, PreviewItem, Progress, Target, Worktree, CLEAN_TIMEOUT_MS, PROGRESS,
    SCAN_TIMEOUT_MS,
};

/// How a group is removed.
#[derive(Debug, Clone, PartialEq)]
pub enum How {
    /// `daemon.storage.run_cleanup` with these targets.
    Targets(Vec<Target>),
    /// `daemon.storage.clean` for this category id.
    Category(String),
}

/// One cleanable category in the Analyse results.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: &'static str,
    pub label: &'static str,
    pub why: &'static str,
    pub bytes: f64,
    pub count: usize,
    pub how: How,
}

/// A Frogg-owned area the host only measures.
#[derive(Debug, Clone, PartialEq)]
pub struct Owned {
    pub label: String,
    pub bytes: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Analysis {
    pub at: f64,
    pub groups: Vec<Group>,
    /// Candidates the host refused, with the reason code.
    pub kept: Vec<PreviewItem>,
    pub owned: Vec<Owned>,
    /// Part of the analysis that failed (the rest still shows).
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    pub freed: f64,
    pub removed: usize,
    pub failed: Vec<String>,
}

/// A category found so far while Analyse runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub id: &'static str,
    pub label: &'static str,
    pub bytes: f64,
    pub count: usize,
}

/// What Analyse shows while it runs, folded from the scan's progress frames. It only counts what
/// the host has already cleared for removal, so the total grows and the result never undercuts it
/// by more than a tree that changed meanwhile.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Live {
    phase: String,
    /// The worktree or folder checked last.
    pub current: Option<String>,
    pub completed: u64,
    pub total: Option<u64>,
    /// Bytes measured so far.
    pub scanned: f64,
    worktrees: Vec<Worktree>,
    /// Build caches by path: (owning worktree path, group, bytes).
    caches: Vec<(String, Option<String>, &'static str, f64)>,
    /// Owned-storage groups, known once `storage.list` answers.
    owned: Vec<Found>,
}

impl Live {
    pub fn apply(&mut self, p: Progress) {
        self.phase = p.phase;
        self.completed = self.completed.max(p.completed);
        self.total = p.total.or(self.total);
        self.scanned = self.scanned.max(p.scanned_bytes);
        if let Some(n) = p.node {
            self.node(n);
        }
        if let Some(w) = p.worktree {
            self.current = Some(super::disk::tail(&w.path).to_owned());
            super::disk::fold_worktree(&mut self.worktrees, w);
        }
    }

    fn node(&mut self, n: Node) {
        match (n.kind.as_str(), n.path) {
            ("build_cache", Some(path)) => {
                self.current = Some(cache_label(&path));
                let tree = n
                    .parent_id
                    .as_deref()
                    .and_then(|p| p.strip_prefix("worktree:"))
                    .map(str::to_owned);
                let group = cache_group(&path);
                self.caches.retain(|c| c.0 != path);
                self.caches.push((path, tree, group, n.bytes));
            }
            ("worktree" | "project", _) => self.current = Some(n.label),
            _ => {}
        }
    }

    /// Adds the categories `storage.list` can clean.
    fn list(&mut self, list: &Value) {
        self.owned = build(None, Some(list))
            .groups
            .into_iter()
            .map(|g| Found {
                id: g.id,
                label: g.label,
                bytes: g.bytes,
                count: g.count,
            })
            .collect();
    }

    /// The categories found so far, in display order. A cache counts once its worktree is known
    /// to be idle, and goes with a worktree that is itself removable.
    pub fn found(&self) -> Vec<Found> {
        let mut sums: Vec<(&'static str, f64)> = self
            .worktrees
            .iter()
            .filter(|w| w.cleanable)
            .map(|w| ("worktrees", w.bytes))
            .collect();
        for (_, tree, group, bytes) in &self.caches {
            let idle = self
                .worktrees
                .iter()
                .find(|w| Some(&w.path) == tree.as_ref())
                .is_some_and(|w| !w.cleanable && !w.in_use);
            if idle {
                sums.push((group, *bytes));
            }
        }
        GROUPS
            .iter()
            .filter_map(|(id, label, _)| {
                let mine: Vec<f64> = sums.iter().filter(|s| s.0 == *id).map(|s| s.1).collect();
                if mine.is_empty() {
                    return self.owned.iter().find(|o| o.id == *id).cloned();
                }
                Some(Found {
                    id,
                    label,
                    bytes: mine.iter().sum(),
                    count: mine.len(),
                })
            })
            .collect()
    }

    pub fn reclaimable(&self) -> f64 {
        self.found().iter().map(|f| f.bytes).sum()
    }

    pub fn fraction(&self) -> f64 {
        match self.total {
            Some(t) if t > 0 && self.phase != "discovering" => {
                (self.completed as f64 / t as f64).clamp(0.0, 1.0)
            }
            _ => 0.0,
        }
    }

    /// What is being checked, in words.
    pub fn step(&self) -> String {
        let what = match self.phase.as_str() {
            "" | "discovering" => return "Finding worktrees and build outputs".into(),
            "done" => return "Checking what is safe to remove".into(),
            "sessions" => return "Measuring Frogg's own storage".into(),
            "docker" => return "Asking Docker for its build cache".into(),
            "git" => "Checked",
            _ => "Measured",
        };
        match &self.current {
            Some(c) => format!("{what} {c}"),
            None => "Measuring worktrees and build outputs".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Idle,
    Analysing,
    Ready,
    Cleaning,
}

#[derive(Clone, Copy)]
pub struct Cleaner {
    pub phase: RwSignal<Phase>,
    pub analysis: RwSignal<Option<Analysis>>,
    /// Progress of the running Analyse.
    pub live: RwSignal<Live>,
    /// Group ids ticked for Clean selected.
    pub picked: RwSignal<Vec<&'static str>>,
    pub outcome: RwSignal<Option<Outcome>>,
    pub error: RwSignal<Option<String>>,
}

/// The group definitions, in display order: (id, label, why).
const GROUPS: [(&str, &str, &str); 7] = [
    (
        "worktrees",
        "Finished worktrees",
        "Merged, no uncommitted changes and not in use. Checkouts are deleted; branches stay.",
    ),
    (
        "target",
        "Rust build outputs",
        "target/ folders beside a Cargo.toml in idle checkouts. Rebuilt on the next cargo build.",
    ),
    (
        "node_modules",
        "node_modules",
        "Installed packages in idle checkouts. Restored by the next npm install.",
    ),
    (
        "docker",
        "Docker build cache",
        "Layers kept by docker builder. Pruned with docker builder prune; images stay.",
    ),
    (
        "logs",
        "Old daemon logs",
        "Rotated daemon logs. The live daemon.log is kept.",
    ),
    (
        "tts_cache",
        "Speech cache",
        "Synthesised voice clips. Regenerated when read aloud again.",
    ),
    (
        "temp",
        "Temp leftovers",
        "Scratch files from finished agent runs and interrupted imports in the temp folder.",
    ),
];

/// Size-only `storage.list` categories as words.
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

fn cache_group(path: &str) -> &'static str {
    if path.ends_with("/target") || path.ends_with("\\target") {
        "target"
    } else {
        "node_modules"
    }
}

/// "target in my-worktree": the folder name alone says nothing about which one.
fn cache_label(path: &str) -> String {
    let name = super::disk::tail(path);
    let parent = path[..path.len() - name.len()].trim_end_matches(['/', '\\']);
    format!("{name} in {}", super::disk::tail(parent))
}

fn group_of(i: &PreviewItem) -> &'static str {
    match i.kind.as_str() {
        "worktree" => "worktrees",
        "docker_build_cache" => "docker",
        _ => cache_group(&i.path),
    }
}

fn inside(path: &str, root: &str) -> bool {
    path.len() > root.len()
        && path.starts_with(root)
        && matches!(path.as_bytes()[root.len()], b'/' | b'\\')
}

/// Folds the preview and the owned-storage list into groups. Build caches inside a worktree
/// that is itself removable go with the worktree, so nothing is counted twice.
pub fn build(preview: Option<&Preview>, list: Option<&Value>) -> Analysis {
    let mut a = Analysis::default();
    let items = preview.map(|p| p.items.as_slice()).unwrap_or_default();
    let trees: Vec<&str> = items
        .iter()
        .filter(|i| i.safe && i.kind == "worktree")
        .map(|i| i.path.as_str())
        .collect();
    let mut targets: Vec<(&'static str, f64, Target)> = vec![];
    for i in items {
        if !i.safe {
            a.kept.push(i.clone());
        } else if i.kind == "worktree" || !trees.iter().any(|t| inside(&i.path, t)) {
            if i.kind == "docker_build_cache" && i.bytes <= 0.0 {
                continue;
            }
            targets.push((group_of(i), i.bytes, i.target()));
        }
    }
    let cats: Vec<Value> = list
        .and_then(|l| l.get("categories"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let num = |c: &Value, k: &str| c.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    for (id, label, why) in GROUPS {
        let mine: Vec<&(&str, f64, Target)> = targets.iter().filter(|t| t.0 == id).collect();
        if !mine.is_empty() {
            a.groups.push(Group {
                id,
                label,
                why,
                bytes: mine.iter().map(|t| t.1).sum(),
                count: mine.len(),
                how: How::Targets(mine.iter().map(|t| t.2.clone()).collect()),
            });
            continue;
        }
        let Some(c) = cats
            .iter()
            .find(|c| c.get("id").and_then(Value::as_str) == Some(id))
        else {
            continue;
        };
        let reclaim = num(c, "reclaimableBytes");
        if c.get("cleanable") == Some(&Value::Bool(true)) && reclaim > 0.0 {
            a.groups.push(Group {
                id,
                label,
                why,
                bytes: reclaim,
                count: 0,
                how: How::Category(id.to_owned()),
            });
        }
    }
    for c in &cats {
        let id = c.get("id").and_then(Value::as_str).unwrap_or_default();
        let size_only = c.get("cleanable") != Some(&Value::Bool(true));
        if size_only && c.get("exists") == Some(&Value::Bool(true)) && num(c, "bytes") > 0.0 {
            a.owned.push(Owned {
                label: owned_label(id),
                bytes: num(c, "bytes"),
            });
        }
    }
    a.owned.sort_by(|x, y| y.bytes.total_cmp(&x.bytes));
    a
}

thread_local! {
    static STORE: Cell<Option<Cleaner>> = const { Cell::new(None) };
    static SEQ: Cell<u64> = const { Cell::new(0) };
}

fn reset(c: Cleaner) {
    SEQ.with(|q| q.set(q.get() + 1));
    c.phase.set(Phase::Idle);
    c.analysis.set(None);
    c.live.set(Live::default());
    c.picked.set(vec![]);
    c.outcome.set(None);
    c.error.set(None);
}

pub fn store() -> Cleaner {
    if let Some(s) = STORE.with(|s| s.get()) {
        return s;
    }
    let s = detached(
        || Cleaner {
            phase: RwSignal::new(Phase::Idle),
            analysis: RwSignal::new(None),
            live: RwSignal::new(Live::default()),
            picked: RwSignal::new(vec![]),
            outcome: RwSignal::new(None),
            error: RwSignal::new(None),
        },
        reset,
    );
    STORE.with(|c| c.set(Some(s)));
    s
}

fn mock() -> bool {
    super::disk::mock_mode()
}

async fn list_owned(c: &frogg_client_core::DaemonClient) -> Result<Value, String> {
    super::config::call(
        c,
        "daemon.storage.list.request",
        // The preview itemises worktrees; skipping them here saves the host a second pass.
        json!({ "refresh": true, "skipWorktrees": true }),
        "daemon.storage.list.response",
        Some(300_000),
    )
    .await
}

/// Scans with progress, so the preview that follows answers from the fresh report.
async fn scan_live(
    c: &frogg_client_core::DaemonClient,
    cleaner: Cleaner,
    seq: u64,
) -> Result<(), String> {
    let rid = format!("storage-analyse-{}", js_sys::Date::now() as u64);
    let id = rid.clone();
    let sub = c.subscribe(move |ev| {
        let frogg_client_core::Event::Session(f) = ev else {
            return;
        };
        if f.kind != PROGRESS || SEQ.with(|q| q.get()) != seq {
            return;
        }
        let Some(p) = serde_json::from_str::<Value>(f.raw.get())
            .ok()
            .and_then(|v| serde_json::from_value::<Progress>(v["payload"].clone()).ok())
        else {
            return;
        };
        if p.scan_id == id {
            cleaner.live.try_update(|l| l.apply(p));
        }
    });
    let res = c.storage_scan(&rid, false, Some(SCAN_TIMEOUT_MS)).await;
    c.unsubscribe(sub);
    match res.map_err(err_text)?["error"].as_str() {
        Some(e) => Err(e.to_owned()),
        None => Ok(()),
    }
}

async fn preview_all(c: &frogg_client_core::DaemonClient) -> Result<Preview, String> {
    let v = c
        .storage_preview_cleanup(None, Some(CLEAN_TIMEOUT_MS))
        .await
        .map_err(err_text)?;
    let p: Preview = serde_json::from_value(v).map_err(err_text)?;
    match p.error.clone() {
        Some(e) => Err(e),
        None => Ok(p),
    }
}

impl Cleaner {
    pub fn busy(self) -> bool {
        matches!(self.phase.get(), Phase::Analysing | Phase::Cleaning)
    }

    /// Asks the host what it could free. Every group starts ticked.
    pub fn analyse(self) {
        if matches!(
            self.phase.get_untracked(),
            Phase::Analysing | Phase::Cleaning
        ) {
            return;
        }
        let seq = SEQ.with(|q| {
            q.set(q.get() + 1);
            q.get()
        });
        self.live.set(Live::default());
        self.phase.set(Phase::Analysing);
        self.error.set(None);
        if mock() {
            let p = super::disk_mock::preview(None, None);
            let a = build(Some(&p), Some(&super::disk_mock::owned_list()));
            let frames = super::disk_mock::analyse_frames();
            let n = frames.len() as u64;
            let at = |i: u64| std::time::Duration::from_millis(300 + i * 5200 / n.max(1));
            for (i, f) in frames.into_iter().enumerate() {
                set_timeout(
                    move || {
                        if SEQ.with(|q| q.get()) == seq {
                            self.live.update(|l| l.apply(f));
                        }
                    },
                    at(i as u64),
                );
            }
            set_timeout(
                move || {
                    if SEQ.with(|q| q.get()) == seq {
                        self.done_analysing(a);
                    }
                },
                at(n + 1),
            );
            return;
        }
        let c = match super::config::need() {
            Ok(c) => c,
            Err(e) => {
                self.phase.set(Phase::Idle);
                self.error.set(Some(e));
                return;
            }
        };
        let scan = super::disk::available();
        spawn_local(async move {
            let (p, l) = futures::join!(
                async {
                    if scan {
                        scan_live(&c, self, seq).await?;
                        preview_all(&c).await.map(Some)
                    } else {
                        Ok(None)
                    }
                },
                async {
                    let l = list_owned(&c).await;
                    if let (Ok(l), true) = (&l, SEQ.with(|q| q.get()) == seq) {
                        self.live.try_update(|x| x.list(l));
                    }
                    l
                }
            );
            if SEQ.with(|q| q.get()) != seq {
                return;
            }
            let mut errors = vec![];
            let p = p.unwrap_or_else(|e| {
                errors.push(format!("Worktrees and build caches: {e}"));
                None
            });
            let l = l
                .map_err(|e| errors.push(format!("Frogg-owned storage: {e}")))
                .ok();
            if p.is_none() && l.is_none() {
                self.phase.try_set(Phase::Idle);
                self.error.try_set(Some(errors.join(" · ")));
                return;
            }
            let mut a = build(p.as_ref(), l.as_ref());
            a.errors = errors;
            self.done_analysing(a);
        });
    }

    fn done_analysing(self, mut a: Analysis) {
        a.at = js_sys::Date::now();
        self.picked.try_set(a.groups.iter().map(|g| g.id).collect());
        self.analysis.try_set(Some(a));
        self.phase.try_set(Phase::Ready);
    }

    pub fn toggle(self, id: &'static str) {
        self.picked
            .update(|p| match p.iter().position(|x| *x == id) {
                Some(i) => {
                    p.remove(i);
                }
                None => p.push(id),
            });
    }

    /// The ticked groups.
    pub fn chosen(self) -> Vec<Group> {
        let picked = self.picked.get();
        self.analysis
            .with(|a| {
                a.as_ref().map(|a| {
                    a.groups
                        .iter()
                        .filter(|g| picked.contains(&g.id))
                        .cloned()
                        .collect()
                })
            })
            .unwrap_or_default()
    }

    /// Removes the ticked groups (each item re-checked on the host) as a background job, then
    /// analyses again. The tab can be left; a toast reports the result.
    pub fn clean(self) {
        let groups = self.chosen();
        if groups.is_empty()
            || self.phase.get_untracked() != Phase::Ready
            || super::disk_job::running()
        {
            return;
        }
        self.phase.set(Phase::Cleaning);
        self.outcome.set(None);
        let targets: Vec<Target> = groups
            .iter()
            .filter_map(|g| match &g.how {
                How::Targets(t) => Some(t.clone()),
                How::Category(_) => None,
            })
            .flatten()
            .collect();
        let cats: Vec<&Group> = groups
            .iter()
            .filter(|g| matches!(g.how, How::Category(_)))
            .collect();
        super::disk_job::start(targets.len() + cats.len());
        if mock() {
            let o = Outcome {
                freed: groups.iter().map(|g| g.bytes).sum(),
                removed: groups.iter().map(|g| g.count.max(1)).sum(),
                failed: vec![],
            };
            let steps = groups
                .iter()
                .flat_map(|g| {
                    let n = g.count.max(1);
                    (0..n).map(move |i| (format!("{} {}/{n}", g.label, i + 1), g.bytes / n as f64))
                })
                .collect();
            super::disk_job::simulate(steps, move || {
                self.analysis.update(|a| {
                    if let Some(a) = a {
                        a.groups.retain(|g| !groups.iter().any(|x| x.id == g.id));
                    }
                });
                self.picked.set(vec![]);
                self.cleaned(o);
            });
            return;
        }
        let c = match super::config::need() {
            Ok(c) => c,
            Err(e) => {
                super::disk_job::finish(0.0, 0, 0, None, false);
                self.phase.set(Phase::Ready);
                self.error.set(Some(e));
                return;
            }
        };
        let cats: Vec<(String, &'static str)> = cats
            .iter()
            .filter_map(|g| match &g.how {
                How::Category(id) => Some((id.clone(), g.label)),
                How::Targets(_) => None,
            })
            .collect();
        spawn_local(async move {
            let mut o = Outcome::default();
            if !targets.is_empty() {
                match super::disk_job::run_targets(&c, &targets).await {
                    Ok(r) if r.error.is_none() => {
                        o.freed += r.bytes_freed;
                        o.removed += r.removed.len();
                        o.failed.extend(r.skipped.iter().map(|s| {
                            format!(
                                "{}: {}",
                                super::disk::tail(&s.path),
                                super::disk::reason_text(&s.reason)
                            )
                        }));
                    }
                    Ok(r) => o.failed.push(r.error.unwrap_or_default()),
                    Err(e) => o.failed.push(e),
                }
            }
            for (id, label) in cats {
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
                        super::disk_job::step(freed, true, None);
                    }
                    Err(e) => {
                        o.failed.push(format!("{label}: {e}"));
                        super::disk_job::step(0.0, false, None);
                    }
                }
            }
            self.cleaned(o);
            super::disk::store().load_status();
            self.analyse();
        });
    }

    fn cleaned(self, o: Outcome) {
        let all_failed = o.removed == 0 && !o.failed.is_empty();
        super::disk_job::finish(
            o.freed,
            o.removed,
            o.failed.len(),
            all_failed.then(|| o.failed.join(" · ")),
            true,
        );
        self.outcome.try_set(Some(o));
        self.phase.try_set(Phase::Ready);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: &str, path: &str, bytes: f64, safe: bool) -> PreviewItem {
        PreviewItem {
            kind: kind.into(),
            path: path.into(),
            bytes,
            safe,
            reason: (!safe).then(|| "in_use".into()),
        }
    }

    #[test]
    fn groups_preview_and_list_without_double_counting() {
        let p = Preview {
            items: vec![
                item("worktree", "/w/a", 10.0, true),
                item("build_cache", "/w/a/target", 6.0, true),
                item("build_cache", "/w/b/target", 4.0, true),
                item("build_cache", "/w/b/node_modules", 3.0, true),
                item("build_cache", "/w/c/node_modules", 9.0, false),
                item("docker_build_cache", "docker", 0.0, true),
            ],
            total_bytes: 0.0,
            error: None,
        };
        let l = json!({ "categories": [
            { "id": "logs", "exists": true, "bytes": 50, "cleanable": true, "reclaimableBytes": 20 },
            { "id": "tts_cache", "exists": true, "bytes": 5, "cleanable": true, "reclaimableBytes": 0 },
            { "id": "worktrees", "exists": true, "bytes": 99, "cleanable": true, "reclaimableBytes": 99 },
            { "id": "daemon_versions", "exists": true, "bytes": 70, "cleanable": false },
            { "id": "agents", "exists": true, "bytes": 0, "cleanable": false },
        ]});
        let a = build(Some(&p), Some(&l));
        let ids: Vec<_> = a.groups.iter().map(|g| (g.id, g.bytes)).collect();
        // /w/a/target goes with its worktree; the list's worktree category is not added on top;
        // an empty docker cache and a zero speech cache are left out.
        assert_eq!(
            ids,
            vec![
                ("worktrees", 10.0),
                ("target", 4.0),
                ("node_modules", 3.0),
                ("logs", 20.0)
            ]
        );
        assert_eq!(a.kept.len(), 1);
        assert_eq!(
            a.owned,
            vec![Owned {
                label: "Daemon versions".into(),
                bytes: 70.0
            }]
        );
        assert_eq!(a.groups[3].how, How::Category("logs".into()));
    }

    #[test]
    fn live_counts_only_what_is_cleared() {
        let frame = |v: Value| serde_json::from_value::<Progress>(v).unwrap();
        let cache = |tree: &str, bytes: u64| {
            frame(
                json!({ "phase": "build_caches", "completed": 1, "total": 8, "scannedBytes": bytes,
                "node": { "id": "c", "parentId": format!("worktree:{tree}"), "kind": "build_cache",
                          "label": "target", "path": format!("{tree}/target"), "bytes": bytes } }),
            )
        };
        let tree = |path: &str, cleanable: bool, in_use: bool| {
            frame(
                json!({ "phase": "git", "completed": 2, "total": 8, "worktree":
                { "path": path, "bytes": 10, "cleanable": cleanable, "inUse": in_use } }),
            )
        };
        let mut l = Live::default();
        assert_eq!(l.fraction(), 0.0);
        for t in ["/w/a", "/w/b", "/w/c"] {
            l.apply(cache(t, 4));
        }
        assert_eq!(l.step(), "Measured target in c");
        // No verdict yet, so nothing is promised.
        assert_eq!(l.reclaimable(), 0.0);
        l.apply(tree("/w/a", true, false));
        l.apply(tree("/w/b", false, false));
        l.apply(tree("/w/c", false, true));
        l.list(&json!({ "categories": [
            { "id": "logs", "exists": true, "bytes": 5, "cleanable": true, "reclaimableBytes": 3 },
        ]}));
        let found: Vec<_> = l.found().iter().map(|f| (f.id, f.bytes, f.count)).collect();
        // a's cache goes with a; c is in use.
        assert_eq!(
            found,
            vec![("worktrees", 10.0, 1), ("target", 4.0, 1), ("logs", 3.0, 0)]
        );
        assert_eq!(l.reclaimable(), 17.0);
        assert_eq!(l.fraction(), 0.25);
    }

    #[test]
    fn inside_needs_a_separator() {
        assert!(inside("/w/a/target", "/w/a"));
        assert!(!inside("/w/ab/target", "/w/a"));
        assert!(!inside("/w/a", "/w/a"));
    }
}
