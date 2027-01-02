//! Port of `session/workspace-archive/workspace-archive-view-service.ts`
//! (`workspace.archive.list` / `workspace.archive.apply`: prune, shelve, delete) and
//! the inspect half of `session/workspace-recovery/workspace-recovery-service.ts`
//! (`workspace.recovery.inspect`).
//!
//! Restore (`workspace.recovery.restore`) lives in `recovery.rs`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::archive::Deps;
use super::archive_bundle::parse_iso_ms;
use super::archive_disk;
use super::git::{self, Opts};
use super::{has_str, Outcome};
use crate::store::registry::{WorkspaceKind, WorkspaceRecord};

const DELETE_ELIGIBLE_AFTER_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const SIZE_TTL: Duration = Duration::from_secs(30 * 60);

/// Sizes by root: (measured at, bytes, build bytes). `du` is slow; Node caches too.
type Sizes = Mutex<HashMap<String, (Instant, Option<u64>, Option<u64>)>>;
fn sizes() -> &'static Sizes {
    static SIZES: OnceLock<Sizes> = OnceLock::new();
    SIZES.get_or_init(Default::default)
}

pub fn claims(message: &Value) -> bool {
    if super::registry::global().is_none() || !has_str(message, "requestId") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("workspace.archive.list.request") => message
            .get("refresh")
            .is_none_or(|v| v.is_null() || v.is_boolean()),
        Some("workspace.archive.apply.request") => {
            message
                .get("workspaceIds")
                .and_then(Value::as_array)
                .is_some_and(|ids| ids.iter().all(Value::is_string))
                && matches!(
                    message.get("action").and_then(Value::as_str),
                    Some("prune" | "shelve" | "delete")
                )
        }
        Some("workspace.recovery.inspect.request") => has_str(message, "workspaceId"),
        _ => false,
    }
}

pub async fn handle(message: &Value, deps: Deps) -> Option<Outcome> {
    let request_id = message.get("requestId")?.as_str()?.to_string();
    match message.get("type")?.as_str()? {
        "workspace.archive.list.request" => {
            let refresh = message.get("refresh").and_then(Value::as_bool) == Some(true);
            let entries = list(&deps, refresh).await;
            Some(Outcome::reply(
                "workspace.archive.list.response",
                json!({ "requestId": request_id, "entries": entries, "error": null }),
            ))
        }
        "workspace.archive.apply.request" => {
            let ids: Vec<String> = serde_json::from_value(message["workspaceIds"].clone()).ok()?;
            let confirmed: Vec<String> =
                serde_json::from_value(message["confirmGuarded"].clone()).unwrap_or_default();
            let action = message.get("action")?.as_str()?;
            let results = apply(&deps, &ids, action, &confirmed).await;
            let changed = results.iter().any(|r| r["ok"] == true);
            Some(
                Outcome::reply(
                    "workspace.archive.apply.response",
                    json!({ "requestId": request_id, "results": results, "error": null }),
                )
                .publishing(changed && action == "delete"),
            )
        }
        "workspace.recovery.inspect.request" => {
            let id = message.get("workspaceId")?.as_str()?;
            Some(Outcome::reply(
                "workspace.recovery.inspect.response",
                json!({ "requestId": request_id, "state": inspect(&deps, id) }),
            ))
        }
        _ => None,
    }
}

fn root_of(w: &WorkspaceRecord) -> String {
    w.worktree_root.clone().unwrap_or_else(|| w.cwd.clone())
}

fn exists(p: &str) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

async fn du_bytes(target: &Path) -> Option<u64> {
    if cfg!(windows) {
        return None;
    }
    let out = tokio::time::timeout(
        Duration::from_secs(300),
        crate::command::hidden("du")
            .arg("-sk")
            .arg(target)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    match text
        .split_whitespace()
        .next()
        .and_then(|k| k.parse::<u64>().ok())
    {
        Some(kib) => Some(kib * 1024),
        None => (out.status.success()).then_some(0),
    }
}

/// Roots with a `du` running, so a burst of list calls measures each once.
fn measuring() -> &'static Mutex<std::collections::HashSet<String>> {
    static M: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

async fn measure_now(root: &str) -> (Option<u64>, Option<u64>) {
    let bytes = du_bytes(Path::new(root)).await;
    let mut build = Some(0u64);
    for dir in archive_disk::find_build_output_dirs(Path::new(root)) {
        match du_bytes(&dir).await {
            Some(n) => build = build.map(|b| b + n),
            None => {
                build = None;
                break;
            }
        }
    }
    sizes()
        .lock()
        .unwrap()
        .insert(root.to_string(), (Instant::now(), bytes, build));
    (bytes, build)
}

/// Never waits on `du`: answers from the cache (even a stale one) and measures in the
/// background when the cache is missing, stale or `refresh` asks. None means "measuring";
/// the client polls until every size is in.
async fn measure(root: &str, refresh: bool) -> (Option<u64>, Option<u64>) {
    let cached = sizes().lock().unwrap().get(root).cloned();
    let fresh = cached
        .as_ref()
        .is_some_and(|(at, _, _)| at.elapsed() < SIZE_TTL);
    if refresh || !fresh {
        if refresh {
            sizes().lock().unwrap().remove(root);
        }
        if measuring().lock().unwrap().insert(root.to_string()) {
            let root = root.to_string();
            tokio::spawn(async move {
                measure_now(&root).await;
                measuring().lock().unwrap().remove(&root);
            });
        }
    }
    match cached {
        Some((_, b, bb)) if !refresh => (b, bb),
        _ => (None, None),
    }
}

/// (unpushedCommits, hasSnapshot, merged).
async fn git_facts(w: &WorkspaceRecord) -> (u64, bool, bool) {
    let repo = w.main_repo_root.clone().unwrap_or_else(|| root_of(w));
    if !exists(&repo) {
        return (0, false, false);
    }
    let probe = |accept: &'static [i32]| Opts {
        timeout: Duration::from_secs(15),
        read_only: true,
        by_user: false,
        accept,
    };
    let snapshot_ref = archive_disk::snapshot_ref(&w.workspace_id);
    let has_snapshot = matches!(
        git::run(&repo, &["rev-parse", "--verify", "--quiet", &snapshot_ref], probe(&[0, 1])).await,
        Ok(o) if o.code == 0
    );
    let Some(branch) = &w.branch else {
        return (0, has_snapshot, false);
    };
    let head = format!("refs/heads/{branch}");
    let mut unpushed = match git::run(
        &repo,
        &["rev-list", "--count", &head, "--not", "--remotes"],
        probe(&[0, 128]),
    )
    .await
    {
        Ok(o) if o.code == 0 => o.stdout.trim().parse().unwrap_or(0),
        _ => 0,
    };
    let base = w.base_branch.as_deref().unwrap_or("main");
    let mut merged = false;
    for r in [
        format!("refs/remotes/origin/{base}"),
        format!("refs/heads/{base}"),
    ] {
        if matches!(
            git::run(&repo, &["merge-base", "--is-ancestor", &head, &r], probe(&[0, 1, 128])).await,
            Ok(o) if o.code == 0
        ) {
            merged = true;
            unpushed = 0;
            break;
        }
    }
    (unpushed, has_snapshot, merged)
}

fn guarded(entry: &Value) -> bool {
    entry["pinned"] == true
        || entry["unpushedCommits"].as_u64().unwrap_or(0) > 0
        || entry["hasSnapshot"] == true
}

async fn describe(w: &WorkspaceRecord, refresh: bool) -> Value {
    let root = root_of(w);
    let on_disk = exists(&root);
    let (bytes, build) = if on_disk {
        measure(&root, refresh).await
    } else {
        (Some(0), Some(0))
    };
    let (unpushed, has_snapshot, merged) = git_facts(w).await;
    let state = if !on_disk {
        "shelved"
    } else if build.is_none_or(|b| b > 0) {
        "full"
    } else {
        "pruned"
    };
    let archived_at = w
        .archived_at
        .clone()
        .unwrap_or_else(|| w.updated_at.clone());
    let mut entry = json!({
        "workspaceId": w.workspace_id, "projectId": w.project_id,
        "title": w.title.clone().unwrap_or_else(|| w.display_name.clone()),
        "branch": w.branch, "cwd": w.cwd, "archivedAt": archived_at, "state": state,
        "bytes": bytes, "buildBytes": build, "pinned": w.pinned_at.is_some(),
        "unpushedCommits": unpushed, "hasSnapshot": has_snapshot, "merged": merged,
        "eligible": false,
    });
    let age = parse_iso_ms(&crate::now_iso8601()).unwrap_or(0)
        - parse_iso_ms(&archived_at).unwrap_or(i64::MAX);
    entry["eligible"] =
        json!(!guarded(&entry) && (age >= DELETE_ELIGIBLE_AFTER_MS || (merged && !has_snapshot)));
    entry
}

fn archived(deps: &Deps) -> Vec<WorkspaceRecord> {
    deps.registry
        .workspaces()
        .into_iter()
        .filter(|w| w.archived_at.is_some() && w.kind != WorkspaceKind::LocalCheckout)
        .collect()
}

async fn list(deps: &Deps, refresh: bool) -> Vec<Value> {
    let workspaces = archived(deps);
    super::archived_chats::backfill(deps, &workspaces);
    let mut entries: Vec<Value> =
        futures_util::future::join_all(workspaces.iter().map(|w| describe(w, refresh))).await;
    entries.sort_by_key(|e| std::cmp::Reverse(e["bytes"].as_u64().unwrap_or(0)));
    // What clients sort by: where a session belongs, and when it was last used.
    let names: HashMap<String, String> = deps
        .registry
        .projects()
        .into_iter()
        .map(|p| (p.project_id, p.custom_name.unwrap_or(p.display_name)))
        .collect();
    for entry in &mut entries {
        if let Some(name) = entry["projectId"].as_str().and_then(|id| names.get(id)) {
            entry["projectName"] = json!(name);
        }
    }
    let home = deps.ctx.home.clone();
    let ids: Vec<String> = workspaces.into_iter().map(|w| w.workspace_id).collect();
    let last: HashMap<String, i64> = tokio::task::spawn_blocking(move || {
        ids.into_iter()
            .filter_map(|id| {
                Some((
                    id.clone(),
                    super::archived_chats::last_activity(&home, &id)?,
                ))
            })
            .collect()
    })
    .await
    .unwrap_or_default();
    for entry in &mut entries {
        if let Some(ms) = entry["workspaceId"].as_str().and_then(|id| last.get(id)) {
            entry["lastActivityAt"] = json!(super::worktrees::iso_millis(*ms));
        }
    }
    entries
}

fn owned_worktree(w: &WorkspaceRecord) -> bool {
    w.kind == WorkspaceKind::Worktree && w.is_frogg_owned_worktree
}

async fn delete_checkout(deps: &Deps, w: &WorkspaceRecord) -> anyhow::Result<()> {
    archive_disk::delete_worktree(
        w.main_repo_root.as_deref(),
        &root_of(w),
        None,
        &deps.ctx,
        &[],
    )
    .await
}

pub(super) async fn act(
    deps: &Deps,
    w: &WorkspaceRecord,
    action: &str,
    confirmed: bool,
) -> anyhow::Result<()> {
    let root = root_of(w);
    // Another workspace may have been opened on the same checkout; the folder is then its own.
    let in_use =
        super::archive::used_by_active(deps, &root, std::slice::from_ref(&w.workspace_id)).await;
    if in_use && action != "delete" {
        anyhow::bail!("An open workspace still uses this folder");
    }
    match action {
        "prune" => {
            if !owned_worktree(w) {
                anyhow::bail!("Only Frogg worktrees can be cleared");
            }
            archive_disk::prune_build_output(&root).await;
        }
        "shelve" => {
            if !owned_worktree(w) {
                anyhow::bail!("Only Frogg worktrees can be shelved");
            }
            if w.branch.is_none() {
                anyhow::bail!("No branch is recorded, so this can't be restored later");
            }
            if !exists(&root) {
                return Ok(());
            }
            archive_disk::snapshot_worktree(&root, &w.workspace_id).await?;
            delete_checkout(deps, w).await?;
        }
        _ => {
            if guarded(&describe(w, false).await) && !confirmed {
                anyhow::bail!("Pinned or holds unpushed work; confirm it to delete");
            }
            if owned_worktree(w) && exists(&root) && !in_use {
                if !confirmed && has_unsaved_work(&root).await {
                    // The snapshot makes the entry a guarded one, which the client confirms.
                    archive_disk::snapshot_worktree(&root, &w.workspace_id).await?;
                    anyhow::bail!("Holds uncommitted changes; confirm it to delete");
                }
                delete_checkout(deps, w).await?;
            }
            if let Some(repo) = w.main_repo_root.as_deref().filter(|r| exists(r)) {
                let accept = Opts {
                    timeout: Duration::from_secs(30),
                    read_only: false,
                    by_user: false,
                    accept: &[0, 1],
                };
                let r = archive_disk::snapshot_ref(&w.workspace_id);
                let _ = git::run(repo, &["update-ref", "-d", &r], accept).await;
                if let (Some(branch), WorkspaceKind::Worktree, false) = (&w.branch, &w.kind, in_use)
                {
                    // -d, not -D: git keeps unmerged branches.
                    let _ = git::run(repo, &["branch", "-d", branch], accept).await;
                }
            }
            let id = w.workspace_id.clone();
            remove_archived_agents(deps, &root, in_use.then_some(id.as_str())).await;
            deps.registry
                .mutate_workspaces(|records| records.retain(|r| r.workspace_id != id))
                .await?;
        }
    }
    sizes().lock().unwrap().remove(&root);
    Ok(())
}

/// Uncommitted work in a readable checkout; a broken one has nothing left to protect.
async fn has_unsaved_work(root: &str) -> bool {
    let opts = Opts {
        timeout: Duration::from_secs(60),
        read_only: true,
        by_user: false,
        accept: &[0],
    };
    match git::run(
        root,
        &["status", "--porcelain", "--untracked-files=normal"],
        opts,
    )
    .await
    {
        Ok(status) => archive_disk::has_real_changes(&status.stdout),
        Err(_) => false,
    }
}

/// `removeAgentsForWorkspace`: archived agent records whose cwd is in the checkout, or only
/// those of `workspace` when another workspace shares it.
async fn remove_archived_agents(deps: &Deps, root: &str, workspace: Option<&str>) {
    match &deps.hub {
        Some(hub) => hub.remove_archived_under(root, workspace),
        // Node cannot tell the workspaces apart, so the shared folder's chats stay.
        None if workspace.is_some() => {}
        None => {
            let mut body = json!({ "op": "remove-archived-agents", "root": root });
            if let Some(conn) = &deps.conn {
                body["conn"] = json!(conn);
            }
            deps.registry.runtime(body).await;
        }
    }
}

async fn apply(deps: &Deps, ids: &[String], action: &str, confirmed: &[String]) -> Vec<Value> {
    let records: HashMap<String, WorkspaceRecord> = archived(deps)
        .into_iter()
        .map(|w| (w.workspace_id.clone(), w))
        .collect();
    let mut results = Vec::new();
    for id in ids {
        let Some(w) = records.get(id) else {
            results.push(json!({ "workspaceId": id, "ok": false,
                "error": "Not an archived session" }));
            continue;
        };
        results.push(match act(deps, w, action, confirmed.contains(id)).await {
            Ok(()) => json!({ "workspaceId": id, "ok": true, "error": null }),
            Err(e) => json!({ "workspaceId": id, "ok": false, "error": e.to_string() }),
        });
    }
    results
}

fn unavailable(id: &str, reason: &str, message: &str) -> Value {
    json!({ "kind": "unavailable", "workspaceId": id, "reason": reason, "message": message })
}

/// `WorkspaceRecoveryService.inspect`.
pub(crate) fn inspect(deps: &Deps, id: &str) -> Value {
    inspect_in(&deps.registry, id)
}

/// `inspect` against a registry; also the restore's precondition check.
pub fn inspect_in(registry: &super::registry::Registry, id: &str) -> Value {
    let Some(w) = registry
        .workspaces()
        .into_iter()
        .find(|w| w.workspace_id == id)
    else {
        return unavailable(
            id,
            "workspace_not_found",
            "This workspace is no longer known to the host.",
        );
    };
    if w.archived_at.is_none() {
        return unavailable(
            id,
            "workspace_not_archived",
            "This workspace is not archived, but it is unavailable from the host.",
        );
    }
    let Some(project) = registry
        .projects()
        .into_iter()
        .find(|p| p.project_id == w.project_id)
    else {
        return unavailable(
            id,
            "project_not_found",
            "The project for this archived workspace no longer exists.",
        );
    };
    let recoverable = |action: &str| {
        json!({ "kind": "recoverable", "workspaceId": id,
            "workspaceName": w.title.as_deref().unwrap_or(&w.display_name),
            "action": action, "branch": w.branch })
    };
    if Path::new(&w.cwd).is_dir() {
        return recoverable("unarchive");
    }
    if w.kind != WorkspaceKind::Worktree {
        return unavailable(
            id,
            "workspace_directory_missing",
            "The archived workspace directory no longer exists and cannot be recreated.",
        );
    }
    if w.branch.is_none() {
        return unavailable(
            id,
            "worktree_branch_missing",
            "The archived worktree has no branch recorded, so it cannot be restored.",
        );
    }
    let source = w.main_repo_root.clone().unwrap_or(project.root_path);
    if !Path::new(&source).is_dir() {
        return unavailable(
            id,
            "project_directory_missing",
            "The source repository needed to restore this worktree no longer exists.",
        );
    }
    recoverable("restore")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::git::Ctx;
    use crate::workspaces::registry::Registry;
    use crate::workspaces::testutil::{payload, sh, temp_dir, temp_repo};
    use std::sync::Arc;

    #[tokio::test]
    async fn list_apply_and_inspect_follow_the_view_service() {
        let home = temp_dir();
        let repo = temp_repo();
        let wt = home.join("worktrees/abcd1234/feat");
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        let wt_s = wt.display().to_string();
        sh(&repo, &["worktree", "add", "-q", "-b", "feat", &wt_s]);
        let layout = crate::store::Layout::new(&home);
        std::fs::create_dir_all(layout.workspaces_file().parent().unwrap()).unwrap();
        std::fs::write(
            layout.projects_file(),
            json!([{"projectId":"p","rootPath":repo.display().to_string(),"kind":"git",
                "displayName":"repo","createdAt":"c","updatedAt":"u","archivedAt":null}])
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            layout.workspaces_file(),
            json!([{"workspaceId":"w","projectId":"p","cwd":wt_s,"kind":"worktree",
                "displayName":"feat","branch":"feat","worktreeRoot":wt_s,
                "isFroggOwnedWorktree":true,"mainRepoRoot":repo.display().to_string(),
                "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
                "archivedAt":"2026-01-01T00:00:00.000Z"}])
            .to_string(),
        )
        .unwrap();
        let deps = Deps {
            registry: Arc::new(Registry::new(&home, None)),
            ctx: Ctx::for_home(home.clone()),
            hub: None,
            conn: None,
        };
        let chat = home.join("archives/w");
        std::fs::create_dir_all(&chat).unwrap();
        std::fs::write(
            chat.join("transcript.json"),
            json!({"sessions":[{"messages":[{"role":"user","text":"hi",
                "timestamp":"2025-12-30T10:00:00Z"}]}]})
            .to_string(),
        )
        .unwrap();
        // The list never waits on du (unmeasured sizes read as "full"), so measure first.
        measure_now(&wt_s).await;
        let msg = json!({"type":"workspace.archive.list.request","requestId":"r"});
        let out = handle(&msg, deps.clone()).await.unwrap();
        let entry = &payload(&out)["entries"][0];
        assert_eq!(entry["state"], "pruned");
        assert_eq!(entry["merged"], true); // feat is main's tip
        assert_eq!(entry["eligible"], true);
        assert_eq!(entry["projectName"], "repo");
        assert_eq!(entry["lastActivityAt"], "2025-12-30T10:00:00.000Z");

        let inspect_msg =
            json!({"type":"workspace.recovery.inspect.request","workspaceId":"w","requestId":"r"});
        let out = handle(&inspect_msg, deps.clone()).await.unwrap();
        assert_eq!(payload(&out)["state"]["action"], "unarchive");

        let shelve = json!({"type":"workspace.archive.apply.request","requestId":"r",
            "workspaceIds":["w","nope"],"action":"shelve"});
        let out = handle(&shelve, deps.clone()).await.unwrap();
        assert_eq!(payload(&out)["results"][0]["ok"], true);
        assert_eq!(
            payload(&out)["results"][1]["error"],
            "Not an archived session"
        );
        assert!(!wt.exists());
        let out = handle(&inspect_msg, deps.clone()).await.unwrap();
        assert_eq!(payload(&out)["state"]["action"], "restore");

        let delete = json!({"type":"workspace.archive.apply.request","requestId":"r",
            "workspaceIds":["w"],"action":"delete"});
        let out = handle(&delete, deps.clone()).await.unwrap();
        assert_eq!(payload(&out)["results"][0]["ok"], true);
        assert!(out.publish);
        assert!(deps.registry.workspaces().is_empty());
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(repo.parent().unwrap()).unwrap();
    }

    /// Two workspaces on one worktree, the first archived, with an unsaved file in it.
    async fn shared_worktree() -> (std::path::PathBuf, std::path::PathBuf, String, Deps) {
        let home = temp_dir();
        let repo = temp_repo();
        let wt = home.join("worktrees/abcd1234/feat");
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        let wt_s = wt.display().to_string();
        sh(&repo, &["worktree", "add", "-q", "-b", "feat", &wt_s]);
        std::fs::write(wt.join("new.txt"), "unsaved").unwrap();
        let layout = crate::store::Layout::new(&home);
        std::fs::create_dir_all(layout.workspaces_file().parent().unwrap()).unwrap();
        let record = |id: &str, kind: &str, archived: Value| {
            json!({"workspaceId":id,"projectId":"p","cwd":wt_s,"kind":kind,
                "displayName":id,"branch":"feat","worktreeRoot":wt_s,
                "isFroggOwnedWorktree":kind == "worktree",
                "mainRepoRoot":repo.display().to_string(),
                "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
                "archivedAt":archived})
        };
        let old = json!("2026-01-01T00:00:00.000Z");
        let records = json!([
            record("w", "worktree", old),
            record("open", "directory", Value::Null)
        ]);
        std::fs::write(layout.workspaces_file(), records.to_string()).unwrap();
        let deps = Deps {
            registry: Arc::new(Registry::new(&home, None)),
            ctx: Ctx::for_home(home.clone()),
            hub: None,
            conn: None,
        };
        (home, repo, wt_s, deps)
    }

    #[tokio::test]
    async fn a_checkout_an_open_workspace_uses_survives_shelve_and_delete() {
        let (home, repo, wt, deps) = shared_worktree().await;
        let file = Path::new(&wt).join("new.txt");
        for action in ["prune", "shelve"] {
            let result = &apply(&deps, &["w".into()], action, &["w".into()]).await[0];
            assert_eq!(result["error"], "An open workspace still uses this folder");
        }
        assert!(crate::workspaces::archive_policy::auto_shelve(&deps)
            .await
            .is_empty());
        assert!(file.exists());

        let result = &apply(&deps, &["w".into()], "delete", &["w".into()]).await[0];
        assert_eq!(result["ok"], true);
        assert!(file.exists());
        sh(&repo, &["rev-parse", "--verify", "refs/heads/feat"]);
        let left: Vec<String> = deps
            .registry
            .workspaces()
            .into_iter()
            .map(|w| w.workspace_id)
            .collect();
        assert_eq!(left, ["open"]);
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(repo.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn deleting_a_checkout_with_unsaved_work_asks_first() {
        let (home, repo, wt, deps) = shared_worktree().await;
        deps.registry
            .mutate_workspaces(|records| records.retain(|r| r.workspace_id == "w"))
            .await
            .unwrap();
        let ids = ["w".to_string()];
        let result = &apply(&deps, &ids, "delete", &[]).await[0];
        assert_eq!(
            result["error"],
            "Holds uncommitted changes; confirm it to delete"
        );
        assert!(Path::new(&wt).join("new.txt").exists());
        // Now shown as guarded, so the client offers the confirmation.
        assert_eq!(list(&deps, false).await[0]["hasSnapshot"], true);
        let result = &apply(&deps, &ids, "delete", &ids).await[0];
        assert_eq!(result["ok"], true);
        assert!(!Path::new(&wt).exists());
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(repo.parent().unwrap()).unwrap();
    }
}
