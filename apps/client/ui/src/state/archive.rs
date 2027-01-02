//! The Archive tool's data: archived sessions per host with their disk state, plus the
//! optimistic action queue (clear build files, shelve, delete) that holds each RPC behind an
//! undo toast. Restore goes straight through.
//!
//! Data comes from `workspace.archive.list` (daemon feature `archiveView`). Offline hosts keep
//! their last list with its age, read only.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;

use super::connection::Conn;
use super::get;
use crate::shell::toast::{Toast, ToastKind};

/// How long an action waits behind its undo toast before the RPC goes out.
pub const UNDO_MS: u64 = 8_000;
/// Rail tick threshold: reclaimable bytes above this light the corner tick.
pub const TICK_BYTES: f64 = 10.0 * 1024.0 * 1024.0 * 1024.0;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub workspace_id: String,
    pub project_id: String,
    pub title: String,
    pub branch: Option<String>,
    pub cwd: String,
    pub archived_at: String,
    /// `full` | `pruned` | `shelved`.
    pub state: String,
    pub bytes: Option<f64>,
    pub build_bytes: Option<f64>,
    pub pinned: bool,
    pub unpushed_commits: u32,
    pub has_snapshot: bool,
    pub merged: bool,
    pub eligible: bool,
    /// Missing from daemons before 1.8.0-next.63, as is `last_activity_at`.
    #[serde(default)]
    pub project_name: Option<String>,
    /// When the newest message of its chats was written, if any was saved.
    #[serde(default)]
    pub last_activity_at: Option<String>,
}

/// The list's orders. The daemon sends the whole archive, so each covers every session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    /// Used last first. Not when it was archived: a clean-up archives many at once.
    #[default]
    Recent,
    Archived,
    Oldest,
    Name,
    Project,
    Size,
}

impl Sort {
    pub const ALL: [Sort; 6] = [
        Sort::Recent,
        Sort::Archived,
        Sort::Oldest,
        Sort::Name,
        Sort::Project,
        Sort::Size,
    ];
    /// The `archiveSort` pref's value.
    pub fn id(self) -> &'static str {
        match self {
            Sort::Recent => "recent",
            Sort::Archived => "archived",
            Sort::Oldest => "oldest",
            Sort::Name => "name",
            Sort::Project => "project",
            Sort::Size => "size",
        }
    }
    pub fn from_id(id: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|s| s.id() == id)
            .unwrap_or_default()
    }
    pub fn label(self) -> &'static str {
        match self {
            Sort::Recent => "Last active",
            Sort::Archived => "Recently archived",
            Sort::Oldest => "Oldest first",
            Sort::Name => "Name",
            Sort::Project => "Project",
            Sort::Size => "Largest",
        }
    }
    /// The time a row shows, and by which the time orders sort.
    pub fn time(self, e: &Entry) -> &str {
        match self {
            Sort::Archived => &e.archived_at,
            _ => e.used_at(),
        }
    }
    /// Ties go to the one used last, then to a fixed order, so rows never trade places.
    pub fn cmp(self, a: &Entry, b: &Entry) -> Ordering {
        let lower = |s: &str| s.trim().to_lowercase();
        let first = match self {
            Sort::Recent => Ordering::Equal,
            Sort::Archived => b.archived_at.cmp(&a.archived_at),
            Sort::Oldest => a.used_at().cmp(b.used_at()),
            Sort::Name => lower(&a.title).cmp(&lower(&b.title)),
            Sort::Project => lower(a.project()).cmp(&lower(b.project())),
            Sort::Size => b.bytes.unwrap_or(0.0).total_cmp(&a.bytes.unwrap_or(0.0)),
        };
        first
            .then_with(|| b.used_at().cmp(a.used_at()))
            .then_with(|| a.workspace_id.cmp(&b.workspace_id))
    }
}

impl Entry {
    /// When its chats were last used; when it was archived if the daemon cannot say.
    pub fn used_at(&self) -> &str {
        self.last_activity_at
            .as_deref()
            .unwrap_or(&self.archived_at)
    }
    pub fn project(&self) -> &str {
        self.project_name.as_deref().unwrap_or("Other projects")
    }
    pub fn guarded(&self) -> bool {
        self.pinned || self.unpushed_commits > 0 || self.has_snapshot
    }
    pub fn on_disk(&self) -> bool {
        self.state != "shelved"
    }
    pub fn reclaimable(&self) -> f64 {
        if self.state == "full" {
            self.build_bytes.unwrap_or(0.0)
        } else {
            0.0
        }
    }
    /// Why a delete needs a tick, in the user's words.
    pub fn guard_reasons(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.unpushed_commits > 0 {
            let s = if self.unpushed_commits == 1 { "" } else { "s" };
            out.push(match &self.branch {
                Some(b) => format!("{} unpushed commit{s} on {b}", self.unpushed_commits),
                None => format!("{} unpushed commit{s}", self.unpushed_commits),
            });
        }
        if self.has_snapshot {
            out.push("uncommitted changes saved at archive".into());
        }
        if self.pinned {
            out.push("pinned".into());
        }
        out
    }
}

/// One host's archive as last loaded.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HostArchive {
    pub entries: Vec<Entry>,
    /// Epoch ms of the last successful load.
    pub as_of: Option<f64>,
    pub loading: bool,
    pub error: Option<String>,
    /// The daemon doesn't serve `workspace.archive.*`.
    pub unsupported: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Prune,
    Shelve,
    Delete,
}

impl Action {
    pub fn wire(self) -> &'static str {
        match self {
            Action::Prune => "prune",
            Action::Shelve => "shelve",
            Action::Delete => "delete",
        }
    }
    pub fn past(self) -> &'static str {
        match self {
            Action::Prune => "Cleared build files",
            Action::Shelve => "Shelved",
            Action::Delete => "Deleted",
        }
    }
}

/// Row-level progress the list shows.
#[derive(Debug, Clone, PartialEq)]
pub enum RowOp {
    /// Waiting out the undo toast.
    Pending(Action),
    Running(Action),
    Restoring(&'static str),
    Failed(String),
}

#[derive(Clone, Copy)]
pub struct Archive {
    pub by_host: RwSignal<HashMap<String, HostArchive>>,
    /// (host, workspace) → in-flight state.
    pub ops: RwSignal<HashMap<(String, String), RowOp>>,
}

struct Pending {
    host: String,
    ids: Vec<String>,
    action: Action,
    confirm: Vec<String>,
}

thread_local! {
    static STORE: Cell<Option<Archive>> = const { Cell::new(None) };
    static PENDING: RefCell<HashMap<u64, Pending>> = RefCell::new(HashMap::new());
    static SEQ: Cell<u64> = const { Cell::new(0) };
    static LAST: Cell<Option<u64>> = const { Cell::new(None) };
}

pub fn store() -> Archive {
    if let Some(s) = STORE.with(|s| s.get()) {
        return s;
    }
    // Lists are per host, so a host switch keeps them.
    let s = super::checkout::detached(
        || Archive {
            by_host: RwSignal::new(HashMap::new()),
            ops: RwSignal::new(HashMap::new()),
        },
        |_| {},
    );
    STORE.with(|x| x.set(Some(s)));
    s
}

fn now() -> f64 {
    js_sys::Date::now()
}

pub fn online(host: &str) -> bool {
    get().conn.link(host).conn == Conn::Online
}

impl Archive {
    /// Loads every known host that is online. Offline ones keep their cached list.
    pub fn load_all(&self, refresh: bool) {
        let hosts: Vec<String> = get()
            .hosts
            .hosts
            .get_untracked()
            .into_iter()
            .map(|h| h.id)
            .collect();
        for h in hosts {
            if online(&h) {
                self.load(&h, refresh);
            }
        }
    }

    pub fn load(&self, host: &str, refresh: bool) {
        let Some(c) = get().conn.client_of(host) else {
            return;
        };
        let by_host = self.by_host;
        let host = host.to_owned();
        by_host.update(|m| m.entry(host.clone()).or_default().loading = true);
        spawn_local(async move {
            let r = c.list_archive(refresh).await;
            by_host.update(|m| {
                let a = m.entry(host).or_default();
                a.loading = false;
                match r {
                    Ok(p) => {
                        if let Some(e) = p.get("error").and_then(|e| e.as_str()) {
                            a.error = Some(e.to_owned());
                            return;
                        }
                        a.entries = p
                            .get("entries")
                            .and_then(|e| serde_json::from_value(e.clone()).ok())
                            .unwrap_or_default();
                        for e in a.entries.iter_mut().filter(|e| e.project_name.is_none()) {
                            e.project_name = super::projects::project(&e.project_id)
                                .map(|project| project.name());
                        }
                        a.as_of = Some(now());
                        a.error = None;
                        a.unsupported = false;
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        if msg.contains("Unknown") || msg.contains("unsupported") {
                            a.unsupported = true;
                        }
                        a.error = Some(msg);
                    }
                }
            });
        });
    }

    pub fn entries(&self, host: &str) -> Vec<Entry> {
        self.by_host
            .with(|m| m.get(host).map(|a| a.entries.clone()))
            .unwrap_or_default()
    }

    pub fn op(&self, host: &str, id: &str) -> Option<RowOp> {
        self.ops
            .with(|m| m.get(&(host.to_owned(), id.to_owned())).cloned())
    }

    fn set_op(&self, host: &str, ids: &[String], op: Option<RowOp>) {
        self.ops.update(|m| {
            for id in ids {
                let k = (host.to_owned(), id.clone());
                match &op {
                    Some(o) => {
                        m.insert(k, o.clone());
                    }
                    None => {
                        m.remove(&k);
                    }
                }
            }
        });
    }

    /// Queues an action behind an undo toast. The RPC fires when the toast's hold ends, on
    /// [`flush`], or never if undone.
    pub fn queue(&self, host: &str, ids: Vec<String>, action: Action, confirm: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let token = SEQ.with(|s| {
            s.set(s.get() + 1);
            s.get()
        });
        self.set_op(host, &ids, Some(RowOp::Pending(action)));
        let n = ids.len();
        PENDING.with(|p| {
            p.borrow_mut().insert(
                token,
                Pending {
                    host: host.to_owned(),
                    ids,
                    action,
                    confirm,
                },
            )
        });
        LAST.with(|l| l.set(Some(token)));
        let this = *self;
        let title = if n == 1 {
            action.past().to_string()
        } else {
            format!("{} {n} sessions", action.past())
        };
        get().toasts.push(
            Toast::new(ToastKind::Ok, title)
                .detail("Undo within 8 s · z")
                .action("Undo", move || {
                    this.undo(Some(token));
                }),
        );
        set_timeout(move || this.fire(token), Duration::from_millis(UNDO_MS));
    }

    /// Undoes `token`, or the most recent pending action.
    pub fn undo(&self, token: Option<u64>) -> bool {
        let Some(token) = token.or_else(|| LAST.with(|l| l.get())) else {
            return false;
        };
        let Some(p) = PENDING.with(|x| x.borrow_mut().remove(&token)) else {
            return false;
        };
        self.set_op(&p.host, &p.ids, None);
        true
    }

    /// Sends every held action now (leaving the panel, closing the app).
    pub fn flush(&self) {
        let tokens: Vec<u64> = PENDING.with(|p| p.borrow().keys().copied().collect());
        for t in tokens {
            self.fire(t);
        }
    }

    fn fire(&self, token: u64) {
        let Some(p) = PENDING.with(|x| x.borrow_mut().remove(&token)) else {
            return;
        };
        let Some(c) = get().conn.client_of(&p.host) else {
            self.set_op(
                &p.host,
                &p.ids,
                Some(RowOp::Failed("Host is offline".into())),
            );
            return;
        };
        let this = *self;
        self.set_op(&p.host, &p.ids, Some(RowOp::Running(p.action)));
        spawn_local(async move {
            let r = c.apply_archive(&p.ids, p.action.wire(), &p.confirm).await;
            let mut failed: Vec<(String, String)> = Vec::new();
            match r {
                Ok(v) => {
                    for row in v
                        .get("results")
                        .and_then(|r| r.as_array())
                        .cloned()
                        .unwrap_or_default()
                    {
                        if row.get("ok").and_then(|o| o.as_bool()) != Some(true) {
                            let id = row
                                .get("workspaceId")
                                .and_then(|x| x.as_str())
                                .unwrap_or_default()
                                .to_owned();
                            let e = row
                                .get("error")
                                .and_then(|x| x.as_str())
                                .unwrap_or("Failed")
                                .to_owned();
                            failed.push((id, e));
                        }
                    }
                    if let Some(e) = v.get("error").and_then(|x| x.as_str()) {
                        failed = p.ids.iter().map(|id| (id.clone(), e.to_owned())).collect();
                    }
                }
                Err(e) => failed = p.ids.iter().map(|id| (id.clone(), e.to_string())).collect(),
            }
            let failed_ids: HashSet<&str> = failed.iter().map(|(id, _)| id.as_str()).collect();
            let ok: Vec<String> = p
                .ids
                .iter()
                .filter(|id| !failed_ids.contains(id.as_str()))
                .cloned()
                .collect();
            this.set_op(&p.host, &ok, None);
            for (id, e) in &failed {
                this.set_op(
                    &p.host,
                    std::slice::from_ref(id),
                    Some(RowOp::Failed(e.clone())),
                );
            }
            if !failed.is_empty() && p.ids.len() > 1 {
                get().toasts.push(
                    Toast::new(
                        ToastKind::Error,
                        format!(
                            "{} {} of {} · {} failed",
                            p.action.past(),
                            ok.len(),
                            p.ids.len(),
                            failed.len()
                        ),
                    )
                    .keep_on_action(),
                );
            } else if let Some((_, e)) = failed.first() {
                get().toasts.push(
                    Toast::new(ToastKind::Error, format!("{} failed", p.action.wire()))
                        .detail(e.clone()),
                );
            }
            this.load(&p.host, true);
        });
    }

    /// Restores one session: recreate a shelved checkout, re-apply the snapshot, run setup.
    pub fn restore(&self, host: &str, entry: &Entry) {
        if get().conn.client_of(host).is_none() {
            return;
        }
        let (this, host, entry) = (*self, host.to_owned(), entry.clone());
        spawn_local(async move {
            if this.restore_now(&host, &entry, None).await.is_ok() {
                get().toasts.push(
                    Toast::new(ToastKind::Ok, format!("Restored {}", entry.title))
                        .detail("Installing dependencies"),
                );
            }
        });
    }

    /// Restores one session and returns its chat to open, `agent` if that is known. Its row
    /// shows the progress, and keeps the error when it fails.
    pub async fn restore_now(
        &self,
        host: &str,
        entry: &Entry,
        agent: Option<&str>,
    ) -> Result<Option<String>, String> {
        let id = &entry.workspace_id;
        let step = if entry.state == "shelved" {
            "Recreating checkout…"
        } else {
            "Opening…"
        };
        let ids = std::slice::from_ref(id);
        self.set_op(host, ids, Some(RowOp::Restoring(step)));
        let restored = super::projects::restore_workspace_chat(host, id, agent).await;
        match &restored {
            Ok(_) => {
                self.set_op(host, ids, None);
                self.by_host.update(|m| {
                    if let Some(a) = m.get_mut(host) {
                        a.entries.retain(|e| e.workspace_id != *id);
                    }
                });
            }
            Err(e) => self.set_op(host, ids, Some(RowOp::Failed(e.clone()))),
        }
        restored
    }

    /// Reclaimable bytes across every host (cached values for offline ones).
    pub fn reclaimable(&self) -> f64 {
        self.by_host.with(|m| {
            m.values()
                .flat_map(|a| a.entries.iter())
                .map(Entry::reclaimable)
                .sum()
        })
    }

    pub fn any_eligible(&self) -> bool {
        self.by_host.with(|m| {
            m.values()
                .flat_map(|a| a.entries.iter())
                .any(|e| e.eligible)
        })
    }
}

#[cfg(debug_assertions)]
impl Archive {
    /// Dev only (`?archiveDemo`): fills every known host with sample rows to preview layouts.
    pub fn load_demo(&self) {
        const GB: f64 = 1024.0 * 1024.0 * 1024.0;
        let day = 86_400_000.0;
        let iso = |days: f64| {
            js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(now() - days * day))
                .to_iso_string()
                .as_string()
                .unwrap_or_default()
        };
        let mk = |id: &str,
                  title: &str,
                  branch: &str,
                  days: f64,
                  state: &str,
                  bytes: f64,
                  build: f64| Entry {
            workspace_id: id.into(),
            project_id: "p".into(),
            title: title.into(),
            branch: Some(branch.into()),
            cwd: format!("/home/dev/.frogg/worktrees/frogg/{id}"),
            archived_at: iso(days),
            state: state.into(),
            bytes: Some(bytes),
            build_bytes: Some(build),
            pinned: false,
            unpushed_commits: 0,
            has_snapshot: false,
            merged: false,
            eligible: false,
            project_name: Some(if id == "a5" { "website" } else { "frogg" }.into()),
            // Used a while before it was archived.
            last_activity_at: Some(iso(days + if id == "a1" { 9.0 } else { 0.2 })),
        };
        let mut rows = vec![
            mk(
                "a1",
                "Rust client CI cards",
                "feat/ci-card-details",
                2.0,
                "full",
                10.9 * GB,
                10.2 * GB,
            ),
            mk(
                "a2",
                "Steer running turn",
                "fix/steer-turn",
                5.0,
                "full",
                6.1 * GB,
                5.7 * GB,
            ),
            mk(
                "a3",
                "Toast on app update",
                "feat/update-toast",
                12.0,
                "pruned",
                0.3 * GB,
                0.0,
            ),
            mk(
                "a4",
                "Old relay experiment",
                "spike/relay",
                41.0,
                "full",
                3.2 * GB,
                2.9 * GB,
            ),
            mk(
                "a5",
                "Docs refresh",
                "docs/refresh",
                60.0,
                "shelved",
                0.0,
                0.0,
            ),
        ];
        rows[1].unpushed_commits = 2;
        rows[2].has_snapshot = true;
        rows[2].pinned = true;
        rows[3].eligible = true;
        rows[3].merged = true;
        rows[4].eligible = true;
        rows[0].bytes = None;
        let hosts: Vec<String> = get()
            .hosts
            .hosts
            .get_untracked()
            .into_iter()
            .map(|h| h.id)
            .collect();
        self.by_host.update(|m| {
            for (i, h) in hosts.iter().enumerate() {
                let mut r = rows.clone();
                for e in &mut r {
                    e.workspace_id = format!("{}-{i}", e.workspace_id);
                }
                m.insert(
                    h.clone(),
                    HostArchive {
                        entries: r,
                        as_of: Some(now() - 2.0 * 3_600_000.0),
                        ..Default::default()
                    },
                );
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, title: &str, project: &str, used: Option<&str>, archived: &str) -> Entry {
        let mut e: Entry = serde_json::from_value(serde_json::json!({
            "workspaceId": id, "projectId": "p", "title": title, "branch": null, "cwd": "/x",
            "archivedAt": archived, "state": "full", "bytes": null, "buildBytes": null,
            "pinned": false, "unpushedCommits": 0, "hasSnapshot": false, "merged": false,
            "eligible": false,
        }))
        .expect("an entry from a daemon without the newer fields");
        e.project_name = Some(project.into());
        e.last_activity_at = used.map(Into::into);
        e
    }

    fn order(sort: Sort) -> String {
        let mut old = entry("a", "beta", "web", Some("2026-01-01T"), "2026-01-20T");
        old.bytes = Some(9.0);
        let mut big = entry("b", "Alpha", "Api", Some("2026-01-09T"), "2026-01-10T");
        big.bytes = Some(90.0);
        let unknown = entry("c", "gamma", "web", None, "2026-01-05T");
        let twin = entry("d", "gamma", "web", None, "2026-01-05T");
        let mut all = [twin, unknown, old, big];
        all.sort_by(|a, b| sort.cmp(a, b));
        all.iter().map(|e| e.workspace_id.as_str()).collect()
    }

    #[test]
    fn each_order_sorts_the_whole_list_and_ties_stay_put() {
        assert_eq!(
            order(Sort::Recent),
            "bcda",
            "used last, or archived if unknown"
        );
        assert_eq!(order(Sort::Archived), "abcd");
        assert_eq!(order(Sort::Oldest), "acdb");
        assert_eq!(order(Sort::Name), "bacd");
        assert_eq!(order(Sort::Project), "bcda");
        assert_eq!(order(Sort::Size), "bacd");
    }

    #[test]
    fn the_default_is_recent_and_ids_round_trip() {
        let saved = crate::state::prefs::defaults()["archiveSort"].clone();
        assert_eq!(Sort::from_id(saved.as_str().unwrap()), Sort::Recent);
        assert_eq!(Sort::from_id("gone"), Sort::Recent);
        for s in Sort::ALL {
            assert_eq!(Sort::from_id(s.id()), s);
        }
    }

    #[test]
    fn a_row_shows_the_time_it_is_sorted_by() {
        let e = entry("a", "t", "p", Some("used"), "archived");
        assert_eq!(Sort::Archived.time(&e), "archived");
        assert_eq!(Sort::Recent.time(&e), "used");
        assert_eq!(Sort::Recent.time(&entry("a", "t", "p", None, "at")), "at");
    }
}
