//! Branch hygiene for one project: the host reports merged, upstream-gone and stale branches
//! and leftover worktrees (`project.branches.get_report`), deletes the ticked ones
//! (`project.branches.delete`, remote branches only with `confirmRemote`) and keeps the
//! auto-clean setting (`project.branches.update_settings`). A `project.branches.prompt` push
//! raises the "clean up?" toast. Gated on `server_info.features.branchHygiene`.
//!
//! `?mock=branches` runs the view on canned data with no daemon.

use std::cell::Cell;

use frogg_client_core::{DaemonClient, Event};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::{json, Value};

use super::checkout::detached;
use super::connection::Conn;
use super::AppState;
use crate::shell::toast::{Toast, ToastKind};

pub const FEATURE: &str = "branchHygiene";
/// The server_info feature for the live `project.branches.report_progress` ticker.
pub const PROGRESS_FEATURE: &str = "branchReportProgress";
const PROGRESS: &str = "project.branches.report_progress";

/// One live step of a report: the branch or worktree just checked and the running count.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub cwd: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub item: Option<String>,
    #[serde(default)]
    pub completed: u64,
    #[serde(default)]
    pub total: Option<u64>,
}

impl Progress {
    /// "12 of 40" once the total is known.
    pub fn count(&self) -> Option<String> {
        self.total
            .filter(|t| *t > 0)
            .map(|t| format!("{} of {t}", self.completed.min(t)))
    }

    /// How far along, 0 to 1, once the total is known.
    pub fn fraction(&self) -> Option<f64> {
        self.total
            .filter(|t| *t > 0)
            .map(|t| self.completed.min(t) as f64 / t as f64)
    }

    /// What is being checked right now.
    pub fn label(&self) -> String {
        match (self.phase.as_str(), &self.item) {
            ("fetching", Some(r)) => format!("Fetching {r}"),
            ("fetching", None) => "Reading the repository".into(),
            ("worktrees", Some(i)) => format!("Worktree {i}"),
            (_, Some(i)) => i.clone(),
            _ => "Listing branches and worktrees".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
    pub category: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub last_commit_at: Option<String>,
    #[serde(default)]
    pub cleanable: bool,
}

impl Item {
    pub fn remote(&self) -> bool {
        self.kind == "remote"
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Counts {
    #[serde(default)]
    pub merged: u32,
    #[serde(default)]
    pub gone: u32,
    #[serde(default)]
    pub stale: u32,
    #[serde(default)]
    pub active: u32,
    #[serde(default)]
    pub protected: u32,
    #[serde(default)]
    pub worktrees: u32,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub repo_root: String,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub bases: Vec<String>,
    #[serde(default)]
    pub gh_available: bool,
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default)]
    pub counts: Counts,
    #[serde(default)]
    pub cleanable: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub auto_clean_local: bool,
    #[serde(default)]
    pub threshold: f64,
    #[serde(default)]
    pub interval_minutes: f64,
}

/// A display group: worktrees first by kind, branches by category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupId {
    Merged,
    Gone,
    Stale,
    Worktrees,
    Active,
    Protected,
}

impl GroupId {
    pub const ALL: [GroupId; 6] = [
        GroupId::Merged,
        GroupId::Gone,
        GroupId::Stale,
        GroupId::Worktrees,
        GroupId::Active,
        GroupId::Protected,
    ];

    pub fn label(self) -> &'static str {
        match self {
            GroupId::Merged => "Merged",
            GroupId::Gone => "Upstream gone",
            GroupId::Stale => "Stale",
            GroupId::Worktrees => "Worktrees",
            GroupId::Active => "Active",
            GroupId::Protected => "Protected",
        }
    }

    pub fn why(self) -> &'static str {
        match self {
            GroupId::Merged => "Fully merged into a base branch.",
            GroupId::Gone => "The remote branch they tracked was deleted.",
            GroupId::Stale => "No commits for a long time.",
            GroupId::Worktrees => {
                "Checkouts whose branch is merged or gone, with nothing uncommitted."
            }
            GroupId::Active => "Recent work. Kept.",
            GroupId::Protected => "Base, current or checked-out branches. Never deleted.",
        }
    }

    /// Read-only groups are shown folded and can't be ticked.
    pub fn read_only(self) -> bool {
        matches!(self, GroupId::Active | GroupId::Protected)
    }

    fn of(i: &Item) -> GroupId {
        if i.kind == "worktree" {
            return GroupId::Worktrees;
        }
        match i.category.as_str() {
            "merged" => GroupId::Merged,
            "gone" => GroupId::Gone,
            "stale" => GroupId::Stale,
            "protected" => GroupId::Protected,
            _ => GroupId::Active,
        }
    }
}

/// Items by group in display order; empty groups left out. Read-only groups never hold a
/// cleanable item (a cleanable active/protected item from a confused host is dropped to
/// read-only by `selectable`).
pub fn group(items: &[Item]) -> Vec<(GroupId, Vec<Item>)> {
    GroupId::ALL
        .iter()
        .filter_map(|g| {
            let mine: Vec<Item> = items
                .iter()
                .filter(|i| GroupId::of(i) == *g)
                .cloned()
                .collect();
            (!mine.is_empty()).then_some((*g, mine))
        })
        .collect()
}

/// Whether the view lets this item be ticked.
pub fn selectable(g: GroupId, i: &Item) -> bool {
    i.cleanable && !g.read_only()
}

/// The `project.branches.get_report.response` payload: (report, settings, error).
pub fn parse_report(p: &Value) -> (Option<Report>, Option<Settings>, Option<String>) {
    let report = p
        .get("report")
        .filter(|r| !r.is_null())
        .and_then(|r| serde_json::from_value(r.clone()).ok());
    let settings = p
        .get("settings")
        .and_then(|s| serde_json::from_value(s.clone()).ok());
    let error = p
        .get("error")
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty())
        .map(str::to_owned);
    (report, settings, error)
}

/// "3 merged branches and 2 stale worktrees, clean up?"
pub fn prompt_title(merged: u64, worktrees: u64) -> String {
    let b = if merged == 1 { "branch" } else { "branches" };
    let w = if worktrees == 1 {
        "worktree"
    } else {
        "worktrees"
    };
    match (merged, worktrees) {
        (0, w_n) => format!("{w_n} stale {w}, clean up?"),
        (m, 0) => format!("{m} merged {b}, clean up?"),
        (m, w_n) => format!("{m} merged {b} and {w_n} stale {w}, clean up?"),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub removed: usize,
    pub failed: Vec<String>,
}

#[derive(Clone, Copy)]
pub struct Branches {
    /// The Source control panel shows the Branches view instead of the checkout.
    pub open: RwSignal<bool>,
    /// The project the view reports on; None follows the session's checkout.
    pub target: RwSignal<Option<String>>,
    pub loading: RwSignal<bool>,
    pub deleting: RwSignal<bool>,
    pub report: RwSignal<Option<Report>>,
    pub settings: RwSignal<Option<Settings>>,
    pub picked: RwSignal<Vec<String>>,
    pub outcome: RwSignal<Option<Outcome>>,
    pub error: RwSignal<Option<String>>,
    /// Live step of the running report (hosts with `branchReportProgress`).
    pub progress: RwSignal<Option<Progress>>,
}

thread_local! {
    static STORE: Cell<Option<Branches>> = const { Cell::new(None) };
    static SEQ: Cell<u64> = const { Cell::new(0) };
    /// Last report per project cwd (this host), so reopening or switching back shows it at once
    /// while a fresh read runs in the background.
    static CACHE: std::cell::RefCell<std::collections::HashMap<String, Report>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn bump() -> u64 {
    SEQ.with(|q| {
        q.set(q.get() + 1);
        q.get()
    })
}

fn current(seq: u64) -> bool {
    SEQ.with(|q| q.get()) == seq
}

fn reset(b: Branches) {
    bump();
    CACHE.with(|c| c.borrow_mut().clear());
    b.target.set(None);
    b.loading.set(false);
    b.deleting.set(false);
    b.report.set(None);
    b.settings.set(None);
    b.picked.set(vec![]);
    b.outcome.set(None);
    b.error.set(None);
}

pub fn store() -> Branches {
    if let Some(s) = STORE.with(|s| s.get()) {
        return s;
    }
    let s = detached(
        || Branches {
            open: RwSignal::new(mock_mode()),
            target: RwSignal::new(None),
            loading: RwSignal::new(false),
            deleting: RwSignal::new(false),
            report: RwSignal::new(None),
            settings: RwSignal::new(None),
            picked: RwSignal::new(vec![]),
            outcome: RwSignal::new(None),
            error: RwSignal::new(None),
            progress: RwSignal::new(None),
        },
        reset,
    );
    STORE.with(|c| c.set(Some(s)));
    s
}

/// `?mock=branches` in the page URL.
pub fn mock_mode() -> bool {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .is_some_and(|q| q.contains("mock=branches"))
}

/// Whether the host offers branch hygiene (reactive).
pub fn available() -> bool {
    mock_mode() || super::config::feature(FEATURE) == Some(true)
}

/// The project the view reports on (reactive).
pub fn cwd() -> Option<String> {
    if mock_mode() {
        return Some(super::branches_mock::CWD.into());
    }
    store().target.get().or_else(super::checkout::session_cwd)
}

async fn call(c: &DaemonClient, op: &str, fields: Value, timeout: u64) -> Result<Value, String> {
    super::config::call(
        c,
        &format!("project.branches.{op}.request"),
        fields,
        &format!("project.branches.{op}.response"),
        Some(timeout),
    )
    .await
}

impl Branches {
    pub fn busy(self) -> bool {
        self.loading.get() || self.deleting.get()
    }

    /// Opens the view on `cwd` (None: the session's checkout) in Source control.
    pub fn show(self, app: AppState, cwd: Option<String>) {
        let changed = cwd != self.target.get_untracked();
        self.target.set(cwd);
        self.open.set(true);
        app.ui.set_tool(super::Tool::Settings);
        app.ui.open_settings(Some("branches".into()));
        if changed || self.report.with_untracked(Option::is_none) {
            self.load(Some(changed));
        }
    }

    /// Fetches the report for the current project; `refresh` asks the host to re-read git.
    pub fn load(self, refresh: Option<bool>) {
        let Some(cwd) = untrack(cwd) else {
            self.error
                .set(Some("Open a project to see its branches.".into()));
            return;
        };
        let seq = bump();
        self.loading.set(true);
        self.error.set(None);
        self.progress.set(None);
        if refresh.unwrap_or(false)
            && self
                .report
                .with_untracked(|r| r.as_ref().is_some_and(|r| r.cwd != cwd))
        {
            self.report.set(None);
            self.picked.set(vec![]);
            self.outcome.set(None);
        }
        if self
            .report
            .with_untracked(|r| r.as_ref().is_none_or(|r| r.cwd != cwd))
        {
            if let Some(hit) = CACHE.with(|c| c.borrow().get(&cwd).cloned()) {
                self.report.set(Some(hit));
                self.picked.set(vec![]);
            }
        }
        if mock_mode() {
            let (r, s, _) = parse_report(&super::branches_mock::report());
            set_timeout(
                move || {
                    if current(seq) {
                        self.loaded(r, s, None);
                    }
                },
                std::time::Duration::from_millis(500),
            );
            return;
        }
        let c = match super::config::need() {
            Ok(c) => c,
            Err(e) => {
                self.loading.set(false);
                self.error.set(Some(e));
                return;
            }
        };
        spawn_local(async move {
            let res = call(
                &c,
                "get_report",
                json!({ "cwd": cwd, "refresh": refresh.unwrap_or(false) }),
                120_000,
            )
            .await;
            if !current(seq) {
                return;
            }
            match res {
                Ok(p) => {
                    let (r, s, e) = parse_report(&p);
                    self.loaded(r, s, e);
                }
                Err(e) => {
                    self.loading.try_set(false);
                    self.progress.try_set(None);
                    self.error.try_set(Some(e));
                }
            }
        });
    }

    fn loaded(self, r: Option<Report>, s: Option<Settings>, e: Option<String>) {
        if let Some(r) = &r {
            // Keep ticks that still name a cleanable item.
            self.picked
                .try_update(|p| p.retain(|id| r.items.iter().any(|i| &i.id == id && i.cleanable)));
        }
        if let Some(r) = &r {
            CACHE.with(|c| c.borrow_mut().insert(r.cwd.clone(), r.clone()));
        }
        self.report.try_set(r);
        if s.is_some() {
            self.settings.try_set(s);
        }
        self.error.try_set(e);
        self.loading.try_set(false);
        self.progress.try_set(None);
    }

    pub fn toggle(self, id: &str) {
        self.picked
            .update(|p| match p.iter().position(|x| x == id) {
                Some(i) => {
                    p.remove(i);
                }
                None => p.push(id.to_owned()),
            });
    }

    /// Ticks every id in `ids`, or unticks them all when they already are.
    pub fn toggle_all(self, ids: Vec<String>) {
        self.picked.update(|p| {
            if ids.iter().all(|id| p.contains(id)) {
                p.retain(|x| !ids.contains(x));
            } else {
                for id in ids {
                    if !p.contains(&id) {
                        p.push(id);
                    }
                }
            }
        });
    }

    /// The ticked items.
    pub fn chosen(self) -> Vec<Item> {
        let picked = self.picked.get();
        self.report
            .with(|r| {
                r.as_ref().map(|r| {
                    r.items
                        .iter()
                        .filter(|i| i.cleanable && picked.contains(&i.id))
                        .cloned()
                        .collect()
                })
            })
            .unwrap_or_default()
    }

    /// Deletes the ticked items, then reloads. `confirm_remote` is only set after the extra
    /// remote-branch confirmation.
    pub fn delete(self, confirm_remote: bool) {
        let items = untrack(|| self.chosen());
        let Some(cwd) = untrack(cwd) else { return };
        if items.is_empty() || self.deleting.get_untracked() {
            return;
        }
        let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        self.deleting.set(true);
        self.outcome.set(None);
        self.error.set(None);
        if mock_mode() {
            set_timeout(
                move || {
                    self.report.update(|r| {
                        if let Some(r) = r {
                            r.items.retain(|i| !ids.contains(&i.id));
                        }
                    });
                    self.picked.set(vec![]);
                    self.deleting.set(false);
                    self.outcome.set(Some(Outcome {
                        removed: items.len(),
                        failed: vec![],
                    }));
                },
                std::time::Duration::from_millis(700),
            );
            return;
        }
        let c = match super::config::need() {
            Ok(c) => c,
            Err(e) => {
                self.deleting.set(false);
                self.error.set(Some(e));
                return;
            }
        };
        spawn_local(async move {
            let res = call(
                &c,
                "delete",
                json!({ "cwd": cwd, "ids": ids, "confirmRemote": confirm_remote }),
                300_000,
            )
            .await;
            self.deleting.try_set(false);
            match res {
                Ok(p) => {
                    if let Some(e) = p["error"].as_str().filter(|e| !e.is_empty()) {
                        self.error.try_set(Some(e.to_owned()));
                    }
                    let mut o = Outcome {
                        removed: 0,
                        failed: vec![],
                    };
                    for r in p["results"].as_array().into_iter().flatten() {
                        if r["ok"].as_bool() == Some(true) {
                            o.removed += 1;
                        } else {
                            let id = r["id"].as_str().unwrap_or_default();
                            let name = items
                                .iter()
                                .find(|i| i.id == id)
                                .map(|i| i.name.as_str())
                                .unwrap_or(id);
                            let why = r["error"].as_str().unwrap_or("failed");
                            o.failed.push(format!("{name}: {why}"));
                        }
                    }
                    self.picked.try_set(vec![]);
                    self.outcome.try_set(Some(o));
                }
                Err(e) => {
                    self.error.try_set(Some(e));
                }
            }
            self.load(Some(true));
        });
    }

    /// Turns auto-clean of merged local branches and worktrees on or off.
    pub fn set_auto(self, on: bool) {
        let Some(cwd) = untrack(cwd) else { return };
        self.settings.update(|s| {
            if let Some(s) = s {
                s.auto_clean_local = on;
            }
        });
        if mock_mode() {
            return;
        }
        let c = match super::config::need() {
            Ok(c) => c,
            Err(e) => {
                self.error.set(Some(e));
                return;
            }
        };
        spawn_local(async move {
            let res = call(
                &c,
                "update_settings",
                json!({ "cwd": cwd, "settings": { "autoCleanLocal": on } }),
                30_000,
            )
            .await;
            match res {
                Ok(p) => {
                    if let Some(e) = p["error"].as_str().filter(|e| !e.is_empty()) {
                        self.error.try_set(Some(e.to_owned()));
                    }
                    if let Ok(s) = serde_json::from_value::<Settings>(p["settings"].clone()) {
                        self.settings.try_set(Some(s));
                    }
                }
                Err(e) => {
                    self.error.try_set(Some(e));
                }
            }
        });
    }
}

fn prompt(app: AppState, p: &Value) {
    let merged = p["merged"].as_u64().unwrap_or(0);
    let worktrees = p["staleWorktrees"].as_u64().unwrap_or(0);
    if merged + worktrees == 0 {
        return;
    }
    let root = p["repoRoot"]
        .as_str()
        .or(p["cwd"].as_str())
        .unwrap_or_default()
        .to_owned();
    let name = super::checkout::base_name(&root);
    app.toasts.push(
        Toast::new(ToastKind::Info, prompt_title(merged, worktrees))
            .detail(name)
            .sticky()
            .action("Review branches", move || {
                store().show(app, Some(root.clone()))
            })
            .secondary("Dismiss", || {}),
    );
}

/// Listens for `project.branches.prompt` on the active host. Call once from the app root.
pub fn install(app: AppState) {
    // `?mock=branches` lands on Settings › Branches.
    if mock_mode() {
        app.ui.set_tool(super::Tool::Settings);
        app.ui.open_settings(Some("branches".into()));
    }
    let sub = StoredValue::new_local(None::<(DaemonClient, u64)>);
    Effect::new(move |_| {
        if let Some((c, id)) = sub.try_update_value(Option::take).flatten() {
            c.unsubscribe(id);
        }
        if app.conn.active_link().conn != Conn::Online {
            return;
        }
        let Some(c) = app.conn.client() else { return };
        let id = c.subscribe(move |e| {
            let Event::Session(f) = e else { return };
            if f.kind == PROGRESS {
                let b = store();
                if !b.loading.get_untracked()
                    || super::config::feature_untracked(PROGRESS_FEATURE) != Some(true)
                {
                    return;
                }
                if let Ok(p) = f.payload::<Progress>() {
                    if untrack(cwd).as_deref() == Some(p.cwd.as_str()) {
                        b.progress.try_set(Some(p));
                    }
                }
                return;
            }
            if f.kind != "project.branches.prompt" {
                return;
            }
            if super::config::feature_untracked(FEATURE) != Some(true) {
                return;
            }
            let Ok(p) = f.payload::<Value>() else { return };
            prompt(app, &p);
        });
        sub.set_value(Some((c.clone(), id)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_decodes_and_counts() {
        let p: Progress = serde_json::from_value(json!({
            "requestId": "r", "cwd": "/p", "phase": "branches", "item": "feat/x",
            "completed": 12, "total": 40,
        }))
        .unwrap();
        assert_eq!(p.count().as_deref(), Some("12 of 40"));
        assert_eq!(p.label(), "feat/x");
        let f: Progress =
            serde_json::from_value(json!({ "cwd": "/p", "phase": "fetching", "item": "origin", "completed": 0, "total": null }))
                .unwrap();
        assert_eq!(f.count(), None);
        assert_eq!(f.label(), "Fetching origin");
    }

    #[test]
    fn parses_and_groups_the_report() {
        let (r, s, e) = parse_report(&super::super::branches_mock::report());
        assert!(e.is_none());
        assert!(s.unwrap().auto_clean_local);
        let r = r.unwrap();
        let groups = group(&r.items);
        let ids: Vec<GroupId> = groups.iter().map(|g| g.0).collect();
        assert_eq!(
            ids,
            [
                GroupId::Merged,
                GroupId::Gone,
                GroupId::Stale,
                GroupId::Worktrees,
                GroupId::Active,
                GroupId::Protected
            ]
        );
        let (g, items) = &groups[3];
        assert!(items.iter().all(|i| i.kind == "worktree"));
        assert!(items.iter().any(|i| selectable(*g, i)));
        let (g, items) = &groups[5];
        assert!(items.iter().all(|i| !selectable(*g, i)));
    }

    #[test]
    fn missing_report_and_error() {
        let (r, s, e) = parse_report(&json!({
            "requestId": "x", "cwd": "/p", "error": "not a git repository", "report": null,
            "settings": { "autoCleanLocal": false, "threshold": 10, "intervalMinutes": 60 }
        }));
        assert!(r.is_none());
        assert_eq!(s.unwrap().threshold, 10.0);
        assert_eq!(e.as_deref(), Some("not a git repository"));
    }

    #[test]
    fn prompt_copy() {
        assert_eq!(
            prompt_title(3, 2),
            "3 merged branches and 2 stale worktrees, clean up?"
        );
        assert_eq!(prompt_title(1, 0), "1 merged branch, clean up?");
        assert_eq!(prompt_title(0, 1), "1 stale worktree, clean up?");
    }
}
