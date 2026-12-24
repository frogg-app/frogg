//! Port of `auto-archive-on-merge/`: when `daemon.autoArchiveAfterMerge` is on and a
//! checkout's change request goes from open (seen by this daemon) to merged, archive the
//! Frogg-owned worktree workspaces at that cwd, unless the checkout is dirty, has unpushed
//! commits, or was already auto-archived for that change request.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;

use super::archive::{archive_by_scope, Deps, Request, Scope};
use super::git::Ctx;
use super::registry::Registry;

const WORK_POLL: Duration = Duration::from_secs(15);
const WORK_SETTLE: Duration = Duration::from_secs(10);

/// Open change-request url per cwd (Node's `openPullRequestUrlsByCwd` latch).
#[derive(Default)]
struct Latch {
    open: HashMap<String, String>,
    in_flight: HashSet<String>,
}

fn latch() -> &'static Mutex<Latch> {
    static L: OnceLock<Mutex<Latch>> = OnceLock::new();
    L.get_or_init(Default::default)
}

fn enabled(home: &std::path::Path) -> bool {
    std::fs::read_to_string(home.join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|d| {
            d.pointer("/daemon/autoArchiveAfterMerge")
                .and_then(Value::as_bool)
        })
        == Some(true)
}

/// What to do for one snapshot: `Some(url)` when a latched open request is now merged.
fn step(latch: &mut Latch, cwd: &str, on: bool, pr: Option<&Value>) -> Option<String> {
    if !on {
        latch.open.remove(cwd);
        return None;
    }
    let pr = pr.filter(|p| p.is_object());
    let merged = pr.and_then(|p| p.get("isMerged")).and_then(Value::as_bool) == Some(true);
    let url = pr.and_then(|p| p.get("url")).and_then(Value::as_str);
    if !merged {
        let open = pr
            .and_then(|p| p.get("state"))
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("open"));
        match (open, url) {
            (true, Some(u)) => {
                latch.open.insert(cwd.to_string(), u.to_string());
            }
            _ => {
                latch.open.remove(cwd);
            }
        }
        return None;
    }
    let url = url?;
    if latch.open.get(cwd).map(String::as_str) != Some(url) {
        latch.open.remove(cwd);
        return None;
    }
    if !latch.in_flight.insert(cwd.to_string()) {
        return None;
    }
    Some(url.to_string())
}

/// `archiveIfSafe`'s git gate.
fn safe(git: &Value) -> bool {
    git.get("isDirty").and_then(Value::as_bool) != Some(true)
        && git
            .get("aheadOfOrigin")
            .and_then(Value::as_f64)
            .is_none_or(|n| n <= 0.0)
}

/// Waits until no agent there works, in a turn or in the background, and has not for a moment:
/// one whose background work ends starts a turn to read the results. True when it waited.
async fn wait_for_work(hub: &crate::agents::Hub, cwd: &str) -> bool {
    let mut waited = false;
    loop {
        let mut quiet = true;
        while hub.working_in(cwd) {
            (waited, quiet) = (true, false);
            tokio::time::sleep(WORK_POLL).await;
        }
        if quiet {
            return waited;
        }
        tokio::time::sleep(WORK_SETTLE).await;
    }
}

/// Called with the cwds whose git/forge snapshot changed.
pub fn on_change(cwds: &[String], registry: &Arc<Registry>, hub: &Arc<crate::agents::Hub>) {
    let on = enabled(registry.home());
    for cwd in cwds {
        let snap = super::git_runtime::peek(cwd);
        let pr = snap.as_ref().and_then(|s| s.forge.get("pullRequest"));
        let Some(url) = step(&mut latch().lock().unwrap(), cwd, on, pr) else {
            continue;
        };
        let git = snap.map(|s| s.git).unwrap_or(Value::Null);
        let (registry, hub, cwd) = (registry.clone(), hub.clone(), cwd.clone());
        tokio::spawn(async move {
            let git = if wait_for_work(&hub, &cwd).await {
                // Unknown by now: left for the user to archive.
                let unknown = serde_json::json!({ "isDirty": true });
                super::git_runtime::peek(&cwd).map_or(unknown, |s| s.git)
            } else {
                git
            };
            if safe(&git) && enabled(registry.home()) {
                archive_cwd(&registry, &hub, &cwd, &url).await;
            }
            let mut l = latch().lock().unwrap();
            l.in_flight.remove(&cwd);
            l.open.remove(&cwd);
        });
    }
}

async fn archive_cwd(
    registry: &Arc<Registry>,
    hub: &Arc<crate::agents::Hub>,
    cwd: &str,
    url: &str,
) {
    let targets: Vec<String> = registry
        .workspaces()
        .into_iter()
        .filter(|w| {
            w.archived_at.is_none()
                && w.cwd == cwd
                && w.is_frogg_owned_worktree
                && w.auto_archived_change_request_url.as_deref() != Some(url)
        })
        .map(|w| w.workspace_id)
        .collect();
    if targets.is_empty() {
        return;
    }
    let deps = Deps {
        registry: registry.clone(),
        ctx: Ctx::for_home(registry.home().to_path_buf()),
        hub: Some(hub.clone()),
        conn: None,
    };
    for id in targets {
        let result = archive_by_scope(
            &deps,
            Request {
                scope: Scope::Workspace(id.clone()),
                request_id: "auto-archive-on-merge".into(),
                remove_checkout: false,
                full: false,
            },
        )
        .await;
        if !result.archived_workspace_ids.contains(&id) {
            tracing::warn!(workspace_id = %id, cwd, "auto-archive after merge failed");
            continue;
        }
        let stamp = url.to_string();
        let _ = registry
            .mutate_workspaces(|records| {
                if let Some(r) = records.iter_mut().find(|r| r.workspace_id == id) {
                    r.auto_archived_change_request_url = Some(stamp.clone());
                }
            })
            .await;
        tracing::info!(workspace_id = %id, cwd, url, "auto-archived worktree after PR merge");
    }
    registry.notify_node().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn archives_only_a_request_seen_open_then_merged() {
        let mut l = Latch::default();
        let open = json!({"url": "u1", "state": "OPEN", "isMerged": false});
        let merged = json!({"url": "u1", "state": "MERGED", "isMerged": true});
        // Merged without having been seen open: nothing.
        assert_eq!(step(&mut l, "/w", true, Some(&merged)), None);
        assert_eq!(step(&mut l, "/w", true, Some(&open)), None);
        assert_eq!(
            step(&mut l, "/w", true, Some(&merged)).as_deref(),
            Some("u1")
        );
        // In flight: a repeat snapshot does not start a second archive.
        assert_eq!(step(&mut l, "/w", true, Some(&merged)), None);
        // Setting off clears the latch.
        let mut l = Latch::default();
        step(&mut l, "/w", true, Some(&open));
        step(&mut l, "/w", false, Some(&open));
        assert_eq!(step(&mut l, "/w", true, Some(&merged)), None);
        // A different merged url does not match the latch.
        let mut l = Latch::default();
        step(&mut l, "/w", true, Some(&open));
        let other = json!({"url": "u2", "isMerged": true});
        assert_eq!(step(&mut l, "/w", true, Some(&other)), None);
    }

    #[test]
    fn dirty_or_ahead_is_not_safe() {
        assert!(safe(&json!({"isDirty": false, "aheadOfOrigin": 0})));
        assert!(safe(&json!({})));
        assert!(!safe(&json!({"isDirty": true})));
        assert!(!safe(&json!({"aheadOfOrigin": 2})));
    }
}
