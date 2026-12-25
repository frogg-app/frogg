//! "PR merged: remove this workspace?" A sticky bottom-right toast for a Frogg-owned worktree
//! whose pull request merged with nothing left locally (clean tree, nothing ahead of origin).
//! Remove archives the workspace and drops its checkout; Keep silences that PR for good.
//! Gated on the device pref `offerRemoveAfterMerge` (on by default).
//!
//! Data: `fetch_workspaces` with a subscription, then live `workspace_update` upserts.

use std::cell::RefCell;
use std::collections::HashSet;

use frogg_client_core::{DaemonClient, Event};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::connection::Conn;
use super::AppState;
use crate::shell::toast::{Toast, ToastKind};

const DISMISSED_KEY: &str = "frogg.next.mergeOfferDismissed";
const SUBSCRIPTION: &str = "rs-merge-offer";

/// What the toast needs from a workspace descriptor, when it qualifies.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub workspace_id: String,
    pub name: String,
    pub branch: Option<String>,
    pub pr_url: String,
    pub pr_number: Option<u64>,
}

/// A workspace qualifies when its PR merged, it's a Frogg-owned worktree, it isn't archived,
/// and git says nothing would be lost: not dirty, zero commits ahead of origin. Unknown
/// (missing/null) git state never qualifies.
pub fn offer_for(ws: &Value) -> Option<Offer> {
    let pr = &ws["githubRuntime"]["pullRequest"];
    let git = &ws["gitRuntime"];
    let merged = pr["isMerged"].as_bool() == Some(true);
    let owned = git["isFroggOwnedWorktree"].as_bool() == Some(true)
        || ws["workspaceKind"].as_str() == Some("worktree");
    let clean = git["isDirty"].as_bool() == Some(false);
    let pushed = git["aheadOfOrigin"].as_f64() == Some(0.0);
    let live = ws["archivingAt"].is_null() && ws["archivedAt"].is_null();
    if !(merged && owned && clean && pushed && live) {
        return None;
    }
    let name = ws["title"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
        .or(ws["name"].as_str())
        .unwrap_or("Workspace")
        .to_owned();
    Some(Offer {
        workspace_id: ws["id"].as_str()?.to_owned(),
        name,
        branch: git["currentBranch"].as_str().map(str::to_owned),
        pr_url: pr["url"].as_str()?.to_owned(),
        pr_number: pr["number"].as_u64(),
    })
}

fn offer_key(host: &str, o: &Offer) -> String {
    format!("{host}|{}|{}", o.workspace_id, o.pr_url)
}

fn dismissed() -> Vec<String> {
    super::storage::get_json(DISMISSED_KEY).unwrap_or_default()
}

fn dismiss(key: String) {
    let mut list = dismissed();
    if !list.contains(&key) {
        list.push(key);
        // Bounded: oldest go first.
        let over = list.len().saturating_sub(500);
        list.drain(..over);
        super::storage::set_json(DISMISSED_KEY, &list);
    }
}

thread_local! {
    /// Keys shown this run (toast up or acted on), so an update doesn't stack a second one.
    static SHOWN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

fn consider(app: AppState, host: &str, ws: &Value) {
    if app
        .prefs
        .get_untracked::<Option<bool>>("offerRemoveAfterMerge")
        == Some(false)
    {
        return;
    }
    let Some(o) = offer_for(ws) else { return };
    let key = offer_key(host, &o);
    if dismissed().contains(&key) || SHOWN.with(|s| s.borrow().contains(&key)) {
        return;
    }
    SHOWN.with(|s| s.borrow_mut().insert(key.clone()));
    let pr = o
        .pr_number
        .map(|n| format!("PR #{n}"))
        .unwrap_or_else(|| "Its PR".into());
    let detail = match &o.branch {
        Some(b) => format!("{} · {b}\n{pr} is merged and everything is pushed.", o.name),
        None => format!("{}\n{pr} is merged and everything is pushed.", o.name),
    };
    let ws_id = o.workspace_id.clone();
    let host_id = host.to_owned();
    app.toasts.push(
        Toast::new(ToastKind::Info, "Merged. Remove this workspace?")
            .detail(detail)
            .sticky()
            .action("Remove", move || {
                remove(app, host_id.clone(), ws_id.clone())
            })
            .secondary("Keep", move || dismiss(key.clone())),
    );
}

/// Archives the workspace; the daemon's archive cleanup drops a safe checkout. A daemon with
/// cleanup off (or none) gets an explicit shelve, which refuses guarded (unpushed) work.
fn remove(app: AppState, host: String, workspace_id: String) {
    let Some(c) = app.conn.client_of(&host) else {
        return;
    };
    spawn_local(async move {
        let res = match c.archive_workspace_detail(&workspace_id).await {
            Ok(p) => p,
            Err(e) => {
                app.toasts.push(
                    Toast::new(ToastKind::Error, "Couldn't remove the workspace")
                        .detail(e.to_string()),
                );
                return;
            }
        };
        if let Some(why) = res["checkoutKept"].as_str() {
            app.toasts.push(
                Toast::new(ToastKind::Info, "Archived; checkout kept").detail(kept_copy(why)),
            );
            return;
        }
        if res["checkoutRemoved"].as_bool() != Some(true) {
            let r = c
                .apply_archive(std::slice::from_ref(&workspace_id), "shelve", &[])
                .await;
            // The host answers per workspace: a refused one is not an error of the request.
            let refused = match r {
                Ok(v) => refusal(&v),
                Err(e) => Some(e.to_string()),
            };
            if let Some(why) = refused {
                app.toasts.push(
                    Toast::new(ToastKind::Error, "Archived, but the checkout stayed").detail(why),
                );
                return;
            }
        }
        app.toasts.push(
            Toast::new(ToastKind::Ok, "Workspace removed")
                .detail("Unarchive brings it back from git."),
        );
    });
}

/// Why the host did not act on the one workspace an archive action named, if it did not.
fn refusal(answer: &serde_json::Value) -> Option<String> {
    let row = &answer["results"][0];
    (row["ok"].as_bool() != Some(true)).then(|| {
        let why = row["error"].as_str().or(answer["error"].as_str());
        why.unwrap_or("The host gave no reason.").to_owned()
    })
}

pub fn kept_copy(reason: &str) -> &'static str {
    match reason {
        "uncommitted" => "It has uncommitted changes, so it stays on disk.",
        "unpushed" => "It has commits that aren't pushed, so it stays on disk.",
        _ => "Frogg couldn't confirm everything is pushed, so it stays on disk.",
    }
}

/// Watches the active host's workspaces. Call once from the app root.
pub fn install(app: AppState) {
    let sub = StoredValue::new_local(None::<(DaemonClient, u64)>);
    Effect::new(move |_| {
        if let Some((c, id)) = sub.try_update_value(Option::take).flatten() {
            c.unsubscribe(id);
        }
        if app.conn.active_link().conn != Conn::Online {
            return;
        }
        let Some(host) = app.hosts.active_id.get_untracked() else {
            return;
        };
        let Some(c) = app.conn.client() else { return };
        let h = host.clone();
        let id = c.subscribe(move |e| {
            let Event::Session(f) = e else { return };
            if f.kind != "workspace_update" {
                return;
            }
            let Ok(p) = f.payload::<Value>() else { return };
            if p["kind"] == "upsert" {
                consider(app, &h, &p["workspace"]);
            }
        });
        sub.set_value(Some((c.clone(), id)));
        spawn_local(async move {
            let Ok(req) = super::projects::build(json!({
                "requestId": "",
                "page": { "limit": 200 },
                "subscribe": { "subscriptionId": SUBSCRIPTION },
            })) else {
                return;
            };
            if let Ok(res) = c.fetch_workspaces(&req).await {
                for e in &res.entries {
                    consider(app, &host, e);
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(merged: bool, dirty: Value, ahead: Value) -> Value {
        json!({
            "id": "w1", "name": "fix-login", "title": null, "workspaceKind": "worktree",
            "archivingAt": null,
            "gitRuntime": { "isFroggOwnedWorktree": true, "isDirty": dirty, "aheadOfOrigin": ahead, "currentBranch": "fix-login" },
            "githubRuntime": { "pullRequest": { "isMerged": merged, "url": "u", "number": 7 } },
        })
    }

    #[test]
    fn a_refused_removal_is_not_reported_as_done() {
        use serde_json::json;
        assert_eq!(refusal(&json!({ "results": [{ "ok": true }] })), None);
        let no = json!({ "results": [{ "ok": false, "error": "Only Frogg worktrees" }] });
        assert_eq!(refusal(&no).as_deref(), Some("Only Frogg worktrees"));
        assert!(refusal(&json!({ "results": [] })).is_some());
    }

    #[test]
    fn offers_only_merged_clean_pushed() {
        assert!(offer_for(&ws(true, json!(false), json!(0))).is_some());
        assert!(offer_for(&ws(false, json!(false), json!(0))).is_none());
        assert!(offer_for(&ws(true, json!(true), json!(0))).is_none());
        assert!(offer_for(&ws(true, json!(false), json!(2))).is_none());
        assert!(offer_for(&ws(true, Value::Null, json!(0))).is_none());
        assert!(offer_for(&ws(true, json!(false), Value::Null)).is_none());
    }

    #[test]
    fn archiving_workspace_is_not_offered() {
        let mut w = ws(true, json!(false), json!(0));
        w["archivingAt"] = json!("2026-12-10T00:00:00Z");
        assert!(offer_for(&w).is_none());
    }
}
