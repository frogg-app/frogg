//! The archive policy timers from `bootstrap.ts` (the view service's `autoShelve` and
//! `migrateGhosts`), run by the registry's single writer: a checkout idle in the archive
//! for 7 days is shelved (snapshot ref, then removed), first 10 minutes after start and
//! then every 6 hours; and once per home, active worktree workspaces whose every agent
//! is archived become archived themselves.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use super::archive::Deps;
use super::archive_bundle::parse_iso_ms;
use super::archive_disk;
use super::git::Ctx;
use super::registry::Registry;
use crate::store::registry::WorkspaceKind;

const AUTO_SHELVE_AFTER_MS: i64 = 7 * 24 * 60 * 60 * 1000;

fn now_ms() -> i64 {
    parse_iso_ms(&crate::now_iso8601()).unwrap_or(0)
}

/// `autoShelve`: the ids shelved.
pub async fn auto_shelve(deps: &Deps) -> Vec<String> {
    let mut shelved = Vec::new();
    for w in deps.registry.workspaces() {
        let Some(archived_at) = w.archived_at.as_deref().and_then(parse_iso_ms) else {
            continue;
        };
        if w.kind != WorkspaceKind::Worktree
            || !w.is_frogg_owned_worktree
            || w.branch.is_none()
            || w.pinned_at.is_some()
            || now_ms() - archived_at < AUTO_SHELVE_AFTER_MS
        {
            continue;
        }
        let root = w.worktree_root.clone().unwrap_or_else(|| w.cwd.clone());
        if std::fs::symlink_metadata(&root).is_err() {
            continue;
        }
        if super::archive_view::act(deps, &w, "shelve", false)
            .await
            .is_ok()
        {
            shelved.push(w.workspace_id);
        }
    }
    shelved
}

/// `migrateGhosts`: (id, archivedAt) archived.
pub async fn migrate_ghosts(registry: &Registry) -> Vec<String> {
    let index = crate::store::agents::AgentIndex::scan(
        &crate::store::Layout::new(registry.home()).agents_dir(),
    );
    let agents: Vec<(String, Option<String>)> = index
        .records
        .values()
        .map(|r| (r.cwd().to_string(), r.archived_at().map(str::to_owned)))
        .collect();
    let mut migrated = Vec::new();
    for w in registry.workspaces() {
        if w.archived_at.is_some()
            || w.kind != WorkspaceKind::Worktree
            || !w.is_frogg_owned_worktree
        {
            continue;
        }
        let root = w.worktree_root.clone().unwrap_or_else(|| w.cwd.clone());
        let mine: Vec<&Option<String>> = agents
            .iter()
            .filter(|(cwd, _)| cwd == &root || cwd.starts_with(&format!("{root}/")))
            .map(|(_, at)| at)
            .collect();
        if mine.is_empty() || mine.iter().any(|at| at.is_none()) {
            continue;
        }
        let latest = mine
            .iter()
            .filter_map(|at| (*at).clone())
            .max()
            .unwrap_or_else(crate::now_iso8601);
        if Path::new(&root).exists() {
            let _ = archive_disk::snapshot_worktree(&root, &w.workspace_id).await;
            archive_disk::prune_build_output(&root).await;
        }
        let id = w.workspace_id.clone();
        let done = registry
            .mutate_workspaces(|records| {
                let r = records
                    .iter_mut()
                    .find(|r| r.workspace_id == id && r.archived_at.is_none())?;
                r.archived_at = Some(latest.clone());
                r.updated_at = latest;
                Some(())
            })
            .await;
        if matches!(done, Ok(Some(()))) {
            migrated.push(id);
        }
    }
    migrated
}

/// The one-time ghost migration (marker `migrations/archive-ghosts-v1`) and the shelve timer.
pub fn spawn(registry: Arc<Registry>) {
    tokio::spawn(async move {
        let marker = registry.home().join("migrations/archive-ghosts-v1");
        if !marker.exists() {
            let migrated = migrate_ghosts(&registry).await;
            if let Some(parent) = marker.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(
                &marker,
                json!({ "at": crate::now_iso8601(), "migrated": migrated }).to_string(),
            );
            if !migrated.is_empty() {
                tracing::info!(
                    ?migrated,
                    "archived ghost workspaces left by agent-only archive"
                );
                registry.notify_node().await;
            }
        }
        let deps = Deps {
            registry: registry.clone(),
            ctx: Ctx::for_home(registry.home().to_path_buf()),
            hub: None,
            conn: None,
        };
        tokio::time::sleep(Duration::from_secs(10 * 60)).await;
        loop {
            let shelved = auto_shelve(&deps).await;
            if !shelved.is_empty() {
                tracing::info!(?shelved, "auto-shelved archived worktrees");
            }
            tokio::time::sleep(Duration::from_secs(6 * 60 * 60)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::{sh, temp_dir, temp_repo};

    #[tokio::test]
    async fn ghosts_archive_and_old_archives_shelve() {
        let home = temp_dir();
        let repo = temp_repo();
        let wt = home.join("worktrees/abcd1234/feat");
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        let wt_s = wt.display().to_string();
        sh(&repo, &["worktree", "add", "-q", "-b", "feat", &wt_s]);
        let layout = crate::store::Layout::new(&home);
        std::fs::create_dir_all(layout.workspaces_file().parent().unwrap()).unwrap();
        std::fs::write(
            layout.workspaces_file(),
            json!([{"workspaceId":"w","projectId":"p","cwd":wt_s,"kind":"worktree",
                "displayName":"feat","branch":"feat","worktreeRoot":wt_s,
                "isFroggOwnedWorktree":true,"mainRepoRoot":repo.display().to_string(),
                "createdAt":"c","updatedAt":"u","archivedAt":null}])
            .to_string(),
        )
        .unwrap();
        let agent_dir = layout
            .agents_dir()
            .join(crate::store::agents::project_dir_name(&wt_s));
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("a1.json"),
            json!({"id":"a1","provider":"mock","cwd":wt_s,"createdAt":"2020-01-01T00:00:00.000Z",
                "updatedAt":"2020-01-01T00:00:00.000Z","archivedAt":"2020-01-02T00:00:00.000Z",
                "title":null,"labels":{},"lastStatus":"closed","config":{"provider":"mock","cwd":wt_s}})
            .to_string(),
        )
        .unwrap();
        let registry = Arc::new(Registry::new(&home, None));
        assert_eq!(migrate_ghosts(&registry).await, ["w"]);
        assert_eq!(
            registry.workspaces()[0].archived_at.as_deref(),
            Some("2020-01-02T00:00:00.000Z")
        );
        let deps = Deps {
            registry: registry.clone(),
            ctx: Ctx::for_home(home.clone()),
            hub: None,
            conn: None,
        };
        assert_eq!(auto_shelve(&deps).await, ["w"]);
        assert!(!wt.exists());
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(repo.parent().unwrap()).unwrap();
    }
}
