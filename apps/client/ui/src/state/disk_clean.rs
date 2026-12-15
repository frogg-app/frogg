//! The Storage tool's "Clean up" pass (CCleaner-style): Analyse asks the host what it could
//! free, groups it into categories with a size and a reason, and Clean selected removes the
//! ticked ones. Built on two existing contracts, no daemon change:
//!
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
use super::disk::{Preview, PreviewItem, Target, CLEAN_TIMEOUT_MS};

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

fn group_of(i: &PreviewItem) -> &'static str {
    match i.kind.as_str() {
        "worktree" => "worktrees",
        "docker_build_cache" => "docker",
        _ if i.path.ends_with("/target") || i.path.ends_with("\\target") => "target",
        _ => "node_modules",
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
        json!({ "refresh": true }),
        "daemon.storage.list.response",
        Some(300_000),
    )
    .await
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
        self.phase.set(Phase::Analysing);
        self.error.set(None);
        if mock() {
            let p = super::disk_mock::preview(None, None);
            let a = build(Some(&p), Some(&super::disk_mock::owned_list()));
            set_timeout(
                move || {
                    if SEQ.with(|q| q.get()) == seq {
                        self.done_analysing(a);
                    }
                },
                std::time::Duration::from_millis(900),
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
                        preview_all(&c).await.map(Some)
                    } else {
                        Ok(None)
                    }
                },
                list_owned(&c)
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
    fn inside_needs_a_separator() {
        assert!(inside("/w/a/target", "/w/a"));
        assert!(!inside("/w/ab/target", "/w/a"));
        assert!(!inside("/w/a", "/w/a"));
    }
}
