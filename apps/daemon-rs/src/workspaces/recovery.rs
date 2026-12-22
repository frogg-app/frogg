//! `workspace.recovery.restore`: the restore half of
//! `session/workspace-recovery/workspace-recovery-service.ts`.
//!
//! The front recreates a shelved worktree (checkout of its recorded branch at its old
//! slug), brings back the archive snapshot, unarchives the record and project, and
//! runs frogg.json setup. Node still restores the archived agent sessions and publishes
//! the workspace (`recovered` runtime op): agents' records live in its storage.

use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::create::{spawn_setup, Conn};
use super::git::{self, Ctx, PROBE, WRITE};
use super::placement::{basename, relative_inside, resolve, same_path_real};
use super::registry::Registry;
use super::worktree_create::{self, WireError};
use super::{archive_bundle, archive_disk};
use super::{archive_view, envelope, projects, setup, Outcome};
use crate::store::registry::{WorkspaceKind, WorkspaceRecord};

pub fn claims(message: &Value) -> bool {
    message.get("type").and_then(Value::as_str) == Some("workspace.recovery.restore.request")
        && super::has_str(message, "workspaceId")
        && super::has_str(message, "requestId")
        && super::registry::global().is_some()
}

pub async fn handle(message: &Value, conn: Conn) -> Option<Outcome> {
    let registry = super::registry::global()?;
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let workspace_id = message.get("workspaceId")?.as_str()?.to_string();
    let ctx = Ctx::load();
    let error = match restore(&registry, &ctx, &workspace_id, &conn).await {
        Ok(()) => Value::Null,
        Err(message) => {
            tracing::warn!(workspace = %workspace_id, %message, "workspace.recovery.restore rejected");
            json!(message)
        }
    };
    Some(Outcome {
        reply: envelope(
            "workspace.recovery.restore.response",
            json!({ "requestId": request_id, "workspaceId": workspace_id,
                "accepted": error.is_null(), "error": error }),
        ),
        refresh: Vec::new(),
        publish: false,
        after: Vec::new(),
    })
}

/// `restoreWorkspaceAndEmit`. Err is the client-facing message.
pub async fn restore(
    registry: &Arc<Registry>,
    ctx: &Ctx,
    workspace_id: &str,
    conn: &Conn,
) -> Result<(), String> {
    let state = archive_view::inspect_in(registry, workspace_id);
    if state["kind"] != "recoverable" {
        return Err(state["message"]
            .as_str()
            .unwrap_or("Failed to recover workspace")
            .to_string());
    }
    let workspace = find(registry, workspace_id).ok_or("Failed to recover workspace")?;
    let archived_at = workspace.archived_at.clone();
    let mut worktree_path = workspace.worktree_root.clone();
    let mut repo_root = workspace.main_repo_root.clone();
    if state["action"] == "restore" {
        let source = source_repo_root(registry, &workspace).ok_or("Failed to recover workspace")?;
        let path = recreate(&workspace, &source, ctx)
            .await
            .map_err(|e| e.message)?;
        apply_snapshot(&path, workspace_id).await;
        worktree_path = Some(path);
        repo_root = Some(source);
    }
    projects::ensure_unarchived(registry, workspace.clone(), ctx)
        .await
        .map_err(|e| e.to_string())?;
    registry.notify_node().await;
    // Archive prunes build output and shelving drops the checkout: reinstall in the background.
    if let (WorkspaceKind::Worktree, Some(branch), Some(worktree_path), Some(repo_root)) = (
        &workspace.kind,
        &workspace.branch,
        &worktree_path,
        &repo_root,
    ) {
        let job = setup::Job {
            workspace_id: workspace_id.to_string(),
            repo_root: repo_root.clone(),
            worktree_path: worktree_path.clone(),
            branch_name: branch.clone(),
            workspace_cwd: workspace.cwd.clone(),
            should_bootstrap: true,
        };
        super::setup_status::begin(&job);
        spawn_setup(registry.clone(), job, conn.push.clone(), conn.id.clone());
    }
    restore_agents(registry, conn, workspace_id, archived_at.as_deref()).await;
    Ok(())
}

/// `restoreSessionsFromArchive` + `unarchiveSessionsArchivedWithWorkspace`: the native
/// agent manager when it owns agents, else Node. Node then publishes the recovery.
async fn restore_agents(
    registry: &Registry,
    conn: &Conn,
    workspace_id: &str,
    archived_at: Option<&str>,
) {
    if let Some(hub) = &conn.hub {
        let home = registry.home().to_path_buf();
        let id = workspace_id.to_string();
        let bundle = tokio::task::spawn_blocking(move || {
            archive_bundle::restore_attachments(&home, &id);
            archive_bundle::read_bundle(&home, &id)
        })
        .await
        .ok()
        .flatten();
        hub.restore_workspace_agents(workspace_id, archived_at, bundle_records(bundle));
    }
    let body = json!({ "op": "recovered", "conn": conn.id, "workspaceId": workspace_id,
        "archivedAt": archived_at, "agents": conn.hub.is_none() });
    let _ = registry.runtime(body).await;
}

/// The bundle's agent records, stamped archived at the bundle's archive time.
fn bundle_records(bundle: Option<Value>) -> Vec<Map<String, Value>> {
    let Some(bundle) = bundle else {
        return Vec::new();
    };
    let archived_at = bundle.get("archivedAt").cloned().unwrap_or(Value::Null);
    bundle
        .get("agents")
        .and_then(Value::as_array)
        .map(|agents| {
            agents
                .iter()
                .filter_map(|a| a.get("record")?.as_object().cloned())
                .map(|mut r| {
                    r.insert("archivedAt".into(), archived_at.clone());
                    r
                })
                .collect()
        })
        .unwrap_or_default()
}

fn find(registry: &Registry, id: &str) -> Option<WorkspaceRecord> {
    registry
        .workspaces()
        .into_iter()
        .find(|w| w.workspace_id == id)
}

/// COMPAT(worktreeRestoreMissingMainRepoRoot): the project root for old records.
fn source_repo_root(registry: &Registry, workspace: &WorkspaceRecord) -> Option<String> {
    workspace.main_repo_root.clone().or_else(|| {
        registry
            .projects()
            .into_iter()
            .find(|p| p.project_id == workspace.project_id)
            .map(|p| p.root_path)
    })
}

/// `recreateArchivedWorktree`: the recreated worktree's path.
async fn recreate(
    workspace: &WorkspaceRecord,
    source: &str,
    ctx: &Ctx,
) -> Result<String, WireError> {
    let branch = workspace.branch.clone().ok_or_else(|| {
        WireError::unknown(format!(
            "Workspace {} has no branch to restore",
            workspace.workspace_id
        ))
    })?;
    let _ = git::run(source, &["worktree", "prune"], WRITE).await;
    let previous = match &workspace.worktree_root {
        Some(root) => root.clone(),
        None => {
            // COMPAT(worktreeRestoreMissingWorktreeRoot): discover the old checkout's root.
            let owned = archive_disk::ownership(&workspace.cwd, ctx).await;
            if owned.allowed {
                owned.worktree_path
            } else {
                workspace.cwd.clone()
            }
        }
    };
    let request = worktree_create::Request {
        cwd: source.to_string(),
        worktree_slug: Some(basename(&previous)),
        ref_name: Some(branch),
        action: Some("checkout".into()),
        ..Default::default()
    };
    let created = worktree_create::create(&request, ctx).await?;
    match map_cwd(&previous, &workspace.cwd, &created.worktree_path) {
        Ok(()) => Ok(created.worktree_path),
        Err(message) => {
            worktree_create::rollback(&created.repo_root, &created.worktree_path).await;
            Err(WireError::unknown(message))
        }
    }
}

/// `mapWorkspaceCwdToWorktree` plus the restore's checks: the mapped cwd is the
/// recorded one and exists.
fn map_cwd(previous_root: &str, cwd: &str, new_root: &str) -> Result<(), String> {
    let relative = relative_inside(previous_root, cwd)
        .ok_or_else(|| format!("Workspace cwd is outside its source worktree: {cwd}"))?;
    let mapped = resolve(&Path::new(new_root).join(&relative).display().to_string());
    if !same_path_real(cwd, &mapped) {
        return Err(format!("Recreated worktree diverged from {cwd}: {mapped}"));
    }
    if !Path::new(&mapped).is_dir() {
        return Err(format!(
            "Selected project directory is missing from the restored worktree: {mapped}"
        ));
    }
    Ok(())
}

/// `applyArchiveSnapshot`: restores the shelved uncommitted files without moving HEAD. The
/// snapshot goes once they are back; after a failed restore it is the only copy.
async fn apply_snapshot(worktree: &str, workspace_id: &str) -> bool {
    let r = archive_disk::snapshot_ref(workspace_id);
    let exists = git::run(worktree, &["rev-parse", "--verify", "--quiet", &r], PROBE)
        .await
        .is_ok_and(|o| o.code == 0);
    let restored = exists
        && git::run(
            worktree,
            &["restore", "--source", &r, "--worktree", "--", "."],
            WRITE,
        )
        .await
        .inspect_err(|error| tracing::warn!(%error, workspace_id, "archive snapshot not restored"))
        .is_ok();
    if restored {
        archive_disk::drop_snapshot(worktree, workspace_id).await;
    } else if exists {
        // The next archive of a clean tree drops the snapshot, so it is kept under another name.
        let kept = r.replacen("/archive/", "/unrestored/", 1);
        let _ = git::run(worktree, &["update-ref", &kept, &r], WRITE).await;
    }
    restored
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::{sh, sh_out, temp_dir, temp_repo};

    fn write_registry(home: &Path, repo: &Path, wt: &str, cwd: &str) {
        let layout = crate::store::Layout::new(home);
        std::fs::create_dir_all(layout.workspaces_file().parent().unwrap()).unwrap();
        std::fs::write(
            layout.projects_file(),
            json!([{"projectId":"p","rootPath":repo.display().to_string(),"kind":"git",
                "displayName":"repo","createdAt":"c","updatedAt":"u",
                "archivedAt":"2026-01-01T00:00:00.000Z"}])
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            layout.workspaces_file(),
            json!([{"workspaceId":"w","projectId":"p","cwd":cwd,"kind":"worktree",
                "displayName":"feat","branch":"feat","worktreeRoot":wt,
                "isFroggOwnedWorktree":true,"mainRepoRoot":repo.display().to_string(),
                "createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z",
                "archivedAt":"2026-01-01T00:00:00.000Z"}])
            .to_string(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn restores_a_shelved_worktree_with_its_snapshot() {
        let home = temp_dir();
        let repo = temp_repo();
        let ctx = Ctx::for_home(home.clone());
        // Create, snapshot, then shelve (remove the checkout) like archive does.
        let req = worktree_create::Request {
            cwd: repo.display().to_string(),
            worktree_slug: Some("feat".into()),
            branch_name: Some("feat".into()),
            ..Default::default()
        };
        let created = worktree_create::create(&req, &ctx).await.unwrap();
        let wt = created.worktree_path.clone();
        std::fs::create_dir_all(Path::new(&wt).join("sub")).unwrap();
        std::fs::write(Path::new(&wt).join("sub/keep.txt"), "x").unwrap();
        sh(Path::new(&wt), &["add", "sub"]);
        sh(Path::new(&wt), &["commit", "-qm", "sub"]);
        std::fs::write(Path::new(&wt).join("a.txt"), "dirty").unwrap();
        archive_disk::snapshot_worktree(&wt, "w").await.unwrap();
        sh(&repo, &["worktree", "remove", "--force", &wt]);
        assert!(!Path::new(&wt).exists());
        let cwd = format!("{wt}/sub");
        write_registry(&home, &repo, &wt, &cwd);

        let registry = Arc::new(Registry::new(&home, None));
        let conn = Conn {
            push: None,
            id: String::new(),
            hub: None,
            focus: None,
        };
        assert_eq!(
            archive_view::inspect_in(&registry, "w")["action"],
            "restore"
        );
        restore(&registry, &ctx, "w", &conn).await.unwrap();
        assert!(Path::new(&cwd).is_dir());
        assert_eq!(
            std::fs::read_to_string(Path::new(&wt).join("a.txt")).unwrap(),
            "dirty"
        );
        assert_eq!(
            sh_out(Path::new(&wt), &["rev-parse", "--abbrev-ref", "HEAD"]),
            "feat"
        );
        let w = find(&registry, "w").unwrap();
        assert!(w.archived_at.is_none());
        assert!(registry.projects()[0].archived_at.is_none());
        // Not archived any more: a second restore is refused.
        let err = restore(&registry, &ctx, "w", &conn).await.unwrap_err();
        assert!(err.contains("not archived"), "{err}");
    }

    #[test]
    fn bundle_records_are_stamped_with_the_archive_time() {
        let bundle = json!({ "archivedAt": "2026-01-01T00:00:00.000Z",
            "agents": [{ "record": { "id": "a1", "archivedAt": null } }, { "timeline": [] }] });
        let records = bundle_records(Some(bundle));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["id"], "a1");
        assert_eq!(records[0]["archivedAt"], "2026-01-01T00:00:00.000Z");
        assert!(bundle_records(None).is_empty());
    }

    #[tokio::test]
    async fn snapshots_come_back_without_moving_head() {
        let repo = temp_repo();
        let head = sh_out(&repo, &["rev-parse", "HEAD"]);
        std::fs::write(repo.join("a.txt"), "changed").unwrap();
        std::fs::write(repo.join("new.txt"), "new").unwrap();
        let cwd = repo.display().to_string();
        archive_disk::snapshot_worktree(&cwd, "w1")
            .await
            .unwrap()
            .unwrap();
        sh(&repo, &["checkout", "--", "a.txt"]);
        std::fs::remove_file(repo.join("new.txt")).unwrap();
        // A restore that fails keeps the only copy.
        std::fs::write(repo.join(".git/index.lock"), "").unwrap();
        assert!(!apply_snapshot(&cwd, "w1").await);
        std::fs::remove_file(repo.join(".git/index.lock")).unwrap();
        for r in ["refs/frogg/archive/w1", "refs/frogg/unrestored/w1"] {
            sh(&repo, &["rev-parse", "--verify", r]);
        }
        assert!(apply_snapshot(&cwd, "w1").await);
        assert!(!apply_snapshot(&cwd, "w1").await, "used once");
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "changed"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("new.txt")).unwrap(),
            "new"
        );
        assert_eq!(sh_out(&repo, &["rev-parse", "HEAD"]), head);
        assert!(!apply_snapshot(&cwd, "missing").await);
    }

    #[test]
    fn map_cwd_rejects_paths_outside_the_old_root() {
        let dir = temp_dir();
        let root = dir.join("wt").display().to_string();
        std::fs::create_dir_all(format!("{root}/sub")).unwrap();
        assert!(map_cwd(&root, &format!("{root}/sub"), &root).is_ok());
        assert!(map_cwd(&root, "/elsewhere", &root)
            .unwrap_err()
            .contains("outside"));
        assert!(map_cwd(&root, &format!("{root}/gone"), &root)
            .unwrap_err()
            .contains("missing"));
    }
}
