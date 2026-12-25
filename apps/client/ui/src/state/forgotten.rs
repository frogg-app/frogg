//! Forgotten work on the active host: open workspaces nobody has touched for a while and stuck
//! sessions (`workspace.forgotten.*`, feature `forgottenWork`). The daemon checks hourly and
//! pushes `workspace.forgotten.update`; the Inbox lists the items, a toast carries the daily
//! digest and Settings › Host › Sessions holds the switch and the threshold.
//!
//! `?mock=forgotten` opens the Inbox on canned data with no daemon.

use std::cell::Cell;

use frogg_client_core::{DaemonClient, Event};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::{json, Value};

use super::checkout::detached;
use super::connection::Conn;
use super::sessions::{ago, SessionExt};
use super::{turn_bucket, AppState, Bucket, Tool};
use crate::shell::toast::{Toast, ToastKind};

pub const FEATURE: &str = "forgottenWork";

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub workspace_id: Option<String>,
    pub agent_id: Option<String>,
    pub title: String,
    pub path: String,
    pub branch: Option<String>,
    pub since: String,
    pub base: Option<String>,
    pub ahead: f64,
    pub conflicts: Option<bool>,
    pub uncommitted: f64,
    pub files: Vec<String>,
    pub terminals: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub enabled: bool,
    pub idle_hours: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub settings: Settings,
    pub items: Vec<Item>,
}

/// The Inbox groups, in order: (item kinds, heading).
pub const GROUPS: [(&[&str], &str); 4] = [
    (&["waiting", "silent"], "Stuck"),
    (&["uncommitted"], "Loose files"),
    (&["unmerged"], "Ready to merge?"),
    (&["merged"], "Ready to clean up"),
];

fn plural(n: f64, one: &str) -> String {
    format!("{n} {one}{}", if n == 1.0 { "" } else { "s" })
}

impl Item {
    /// An idle workspace, which can be archived, rather than a stuck session.
    pub fn idle(&self) -> bool {
        !matches!(self.kind.as_str(), "waiting" | "silent")
    }

    /// Why it is listed: "Idle 5d · 2 commits not in main · conflicts".
    pub fn reason(&self) -> String {
        let age = ago(&self.since);
        let base = self.base.as_deref().unwrap_or("the base branch");
        let mut parts = match self.kind.as_str() {
            "waiting" => return format!("Waiting for your answer for {age}"),
            "silent" => return format!("Working, but nothing new for {age}"),
            _ => vec![format!("Idle {age}")],
        };
        if self.kind == "unmerged" {
            parts.push(format!("{} not in {base}", plural(self.ahead, "commit")));
            match self.conflicts {
                Some(true) => parts.push("conflicts".into()),
                Some(false) => parts.push("merges cleanly".into()),
                None => {}
            }
        } else {
            parts.push(format!("nothing left to merge into {base}"));
        }
        if self.uncommitted > 0.0 {
            parts.push(plural(self.uncommitted, "uncommitted file"));
        }
        if self.terminals > 0.0 {
            parts.push(plural(self.terminals, "open terminal"));
        }
        parts.join(" · ")
    }

    /// The uncommitted paths: "notes.md, src/a.rs and 3 more".
    pub fn file_list(&self) -> Option<String> {
        let names = self.files.join(", ");
        let more = self.uncommitted - self.files.len() as f64;
        match (names.is_empty(), more > 0.0) {
            (true, _) => None,
            (_, true) => Some(format!("{names} and {more} more")),
            _ => Some(names),
        }
    }
}

/// Whether an item still holds given its workspace's live sessions, as (is the item's own
/// session, bucket) pairs: the daemon only checks hourly.
fn holds(item: &Item, live: &[(bool, Bucket)]) -> bool {
    let own = live.iter().find(|(own, _)| *own).map(|(_, b)| *b);
    match item.kind.as_str() {
        "waiting" => own.is_none_or(|b| b == Bucket::Needs),
        "silent" => own.is_none_or(|b| b == Bucket::Working),
        _ => !live
            .iter()
            .any(|(_, b)| matches!(b, Bucket::Working | Bucket::Needs)),
    }
}

#[derive(Clone, Copy)]
pub struct Forgotten {
    state: RwSignal<Option<State>>,
}

thread_local! {
    static STORE: Cell<Option<Forgotten>> = const { Cell::new(None) };
}

pub fn store() -> Forgotten {
    if let Some(s) = STORE.with(Cell::get) {
        return s;
    }
    let s = detached(
        || Forgotten {
            state: RwSignal::new(mock_mode().then(mock)),
        },
        |s| s.state.set(mock_mode().then(mock)),
    );
    STORE.with(|c| c.set(Some(s)));
    s
}

fn mock_mode() -> bool {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .is_some_and(|q| q.contains("mock=forgotten"))
}

impl Forgotten {
    /// The host's settings; None while unknown or not offered (reactive).
    pub fn settings(self) -> Option<Settings> {
        self.state.with(|s| s.as_ref().map(|s| s.settings.clone()))
    }

    /// The items that still hold (reactive).
    pub fn items(self) -> Vec<Item> {
        let Some(mut items) = self.state.with(|s| s.as_ref().map(|s| s.items.clone())) else {
            return Vec::new();
        };
        let sessions = super::get().sessions();
        items.retain(|i| {
            let live: Vec<(bool, Bucket)> = sessions
                .iter()
                .map(|s| (i.agent_id.as_ref() == Some(&s.agent.id), s))
                .filter(|(own, s)| {
                    *own || (i.workspace_id.is_some() && s.workspace_id() == i.workspace_id)
                })
                .map(|(own, s)| (own, turn_bucket(&s.agent)))
                .collect();
            holds(i, &live)
        });
        items
    }

    /// Sends a `workspace.forgotten.<op>` request and takes the state it answers with.
    fn send(self, op: &'static str, fields: Value) {
        let app = super::get();
        let Some(c) = app.conn.client() else { return };
        let host = app.hosts.active_id.get_untracked();
        spawn_local(async move {
            let request = format!("workspace.forgotten.{op}.request");
            let res = super::config::ns(&c, &request, fields).await.and_then(|p| {
                serde_json::from_value::<State>(p["state"].clone()).map_err(|e| e.to_string())
            });
            match res {
                Ok(state) if app.hosts.active_id.get_untracked() == host => {
                    self.state.try_set(Some(state));
                }
                Ok(_) => {}
                // A list that did not load is not worth a message; a choice that did not save is.
                Err(e) if op != "get_list" => {
                    app.toasts
                        .push(Toast::new(ToastKind::Error, "Couldn't save").detail(e));
                }
                Err(_) => {}
            }
        });
    }

    pub fn snooze(self, id: &str, hours: u32) {
        self.send("snooze", json!({ "id": id, "hours": hours }));
    }

    pub fn update_settings(self, patch: Value) {
        self.send("update_settings", json!({ "settings": patch }));
    }

    /// Archives the item's workspace; work that is not pushed stays on disk.
    pub fn archive(self, workspace_id: String) {
        let app = super::get();
        let Some(host) = app.hosts.active_id.get_untracked() else {
            return;
        };
        spawn_local(async move {
            let Some(c) = app.conn.client_of(&host) else {
                return;
            };
            let toast = match c.archive_workspace_detail(&workspace_id).await {
                Ok(answer) => archived_toast(&answer),
                Err(e) => Toast::new(ToastKind::Error, "Couldn't archive the workspace")
                    .detail(e.to_string()),
            };
            app.toasts.push(toast);
            self.send("get_list", json!({}));
        });
    }
}

/// What archiving did to the checkout, as the host reports it.
fn archived_toast(answer: &Value) -> Toast {
    if answer["checkoutRemoved"] == true {
        return Toast::new(ToastKind::Ok, "Archived, checkout removed")
            .detail("Unarchive brings it back from git.");
    }
    let why = match answer["checkoutKept"].as_str() {
        Some(reason) => super::merge_offer::kept_copy(reason),
        None => "Its folder is still on disk.",
    };
    Toast::new(ToastKind::Ok, "Archived").detail(why)
}

fn digest(app: AppState, n: usize) {
    if n == 0 {
        return;
    }
    let title = if n == 1 {
        "1 session may need you".to_string()
    } else {
        format!("{n} sessions may need you")
    };
    app.toasts.push(
        Toast::new(ToastKind::Info, title)
            .detail("Idle or stuck for a while.")
            .sticky()
            .action("Review", move || {
                app.ui.open_inbox(None);
                app.ui.set_tool(Tool::Inbox);
            })
            .secondary("Dismiss", || {}),
    );
}

/// Loads the list whenever the active host comes online and follows its pushes. Call once from
/// the app root.
pub fn install(app: AppState) {
    if mock_mode() {
        app.ui.set_tool(Tool::Inbox);
        store();
        return;
    }
    let sub = StoredValue::new_local(None::<(DaemonClient, u64)>);
    Effect::new(move |_| {
        if let Some((c, id)) = sub.try_update_value(Option::take).flatten() {
            c.unsubscribe(id);
        }
        if app.conn.active_link().conn != Conn::Online
            || super::config::feature(FEATURE) != Some(true)
        {
            return;
        }
        let Some(c) = app.conn.client() else { return };
        let id = c.subscribe(move |e| {
            let Event::Session(f) = e else { return };
            if f.kind != "workspace.forgotten.update" {
                return;
            }
            let Ok(p) = f.payload::<Value>() else { return };
            if let Ok(state) = serde_json::from_value::<State>(p["state"].clone()) {
                store().state.try_set(Some(state));
                if p["digest"] == true {
                    digest(app, untrack(|| store().items().len()));
                }
            }
        });
        sub.set_value(Some((c.clone(), id)));
        store().send("get_list", json!({}));
    });
}

fn mock() -> State {
    let at = |days: f64| {
        let ms = js_sys::Date::now() - days * 86_400_000.0;
        String::from(js_sys::Date::new(&ms.into()).to_iso_string())
    };
    let item = |kind: &str, title: &str, branch: &str, days: f64, more: Value| {
        let mut v = json!({ "id": format!("{kind}:{branch}"), "kind": kind, "title": title,
            "workspaceId": branch, "agentId": branch, "path": format!("/work/{branch}"),
            "branch": branch, "since": at(days), "base": "origin/main" });
        if let (Some(v), Some(more)) = (v.as_object_mut(), more.as_object()) {
            v.extend(more.clone());
        }
        v
    };
    let state = json!({
        "settings": { "enabled": true, "idleHours": 24 },
        "items": [
            item("waiting", "Tidy up the release notes", "docs/release-notes", 0.3, json!({})),
            item("silent", "Run the full benchmark", "perf/bench", 0.1, json!({})),
            item("uncommitted", "Design the workers plugin", "feat/workers", 2.0,
                json!({ "uncommitted": 7, "files": ["docs/plans/workers.md", "notes.txt"] })),
            item("unmerged", "Speed up the storage scan", "fix/storage-scan", 5.0,
                json!({ "ahead": 2, "conflicts": true })),
            item("unmerged", "Show attached file names on sent messages", "feat/attachment-names", 6.0,
                json!({ "ahead": 1, "conflicts": false })),
            item("merged", "Fix the CI build failures", "fix/ci-build", 3.0, json!({ "terminals": 1 })),
        ],
    });
    serde_json::from_value(state).expect("mock state")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: &str) -> Item {
        Item {
            kind: kind.into(),
            base: Some("main".into()),
            ..Default::default()
        }
    }

    #[test]
    fn decodes_the_wire_state() {
        let s: State = serde_json::from_value(json!({
            "settings": { "enabled": true, "idleHours": 24 }, "checkedAt": null,
            "items": [{ "id": "merged:w", "kind": "merged", "workspaceId": "w", "agentId": null,
                "title": "T", "path": "/p", "branch": null, "since": "2026-01-01T00:00:00.000Z",
                "base": "main", "ahead": 0, "conflicts": null, "uncommitted": 0, "files": [],
                "terminals": 0 }],
        }))
        .unwrap();
        assert!(s.items[0].idle());
        assert_eq!(s.items[0].workspace_id.as_deref(), Some("w"));
    }

    #[test]
    fn archiving_says_what_happened_to_the_checkout() {
        let said = |v: Value| {
            let t = archived_toast(&v);
            (t.title, t.detail.unwrap_or_default())
        };
        assert_eq!(
            said(json!({ "checkoutRemoved": true })).0,
            "Archived, checkout removed"
        );
        let kept = said(json!({ "checkoutRemoved": false, "checkoutKept": "uncommitted" }));
        assert_eq!(kept.0, "Archived");
        assert!(kept.1.contains("uncommitted"));
        assert_eq!(said(json!({})).1, "Its folder is still on disk.");
    }

    #[test]
    fn lists_files_with_the_rest_counted() {
        let mut i = item("uncommitted");
        assert_eq!(i.file_list(), None);
        i.files = vec!["a".into(), "b".into()];
        i.uncommitted = 2.0;
        assert_eq!(i.file_list().as_deref(), Some("a, b"));
        i.uncommitted = 5.0;
        assert_eq!(i.file_list().as_deref(), Some("a, b and 3 more"));
    }

    #[test]
    fn every_kind_has_one_group() {
        for kind in ["waiting", "silent", "uncommitted", "unmerged", "merged"] {
            assert_eq!(GROUPS.iter().filter(|(k, _)| k.contains(&kind)).count(), 1);
        }
    }

    #[test]
    fn live_sessions_overrule_an_older_check() {
        let working = [(true, Bucket::Working)];
        let idle = [(true, Bucket::Idle)];
        let other_busy = [(true, Bucket::Idle), (false, Bucket::Working)];
        assert!(holds(&item("waiting"), &[(true, Bucket::Needs)]));
        assert!(!holds(&item("waiting"), &working));
        assert!(holds(&item("silent"), &working));
        assert!(!holds(&item("silent"), &idle));
        assert!(holds(&item("merged"), &idle));
        assert!(!holds(&item("merged"), &other_busy));
        // Not loaded yet: the daemon's word stands.
        assert!(holds(&item("silent"), &[]));
    }
}
