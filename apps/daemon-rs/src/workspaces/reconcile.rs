//! Port of `workspace-reconciliation-service.ts`, run by the registry's single writer:
//! a full pass at startup and every five minutes (archive workspaces whose directory is
//! gone, then reconcile git metadata), and a metadata pass shortly after a project
//! root's `.git` appears, disappears or changes. Node's service only forwards the
//! project updates its reloads publish (`startObserving`).
//!
//! Node watches each root with `fs.watch`; this polls the roots' `.git` entries every
//! two seconds instead, which converges the same way with no watcher dependency.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde_json::json;

use super::git::Ctx;
use super::placement::{
    checkout_lite, project_key, project_kind, reconcile_placement, same_path, CheckoutLite,
};
use super::registry::Registry;
use crate::store::registry::WorkspaceRecord;

const RESCAN: Duration = Duration::from_secs(5 * 60);
const POLL: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq)]
enum DirState {
    Directory,
    Missing,
    Unreadable,
}

fn inspect(path: &str) -> DirState {
    match std::fs::metadata(path) {
        Ok(m) if m.is_dir() => DirState::Directory,
        Ok(_) => DirState::Missing,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => DirState::Missing,
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ENOTDIR) => DirState::Missing,
        Err(e) => {
            tracing::warn!(path, %e, "skipped workspace reconciliation: directory unreadable");
            DirState::Unreadable
        }
    }
}

/// What a pass changed: workspaces to republish, and whether anything was written.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub archived: Vec<String>,
    pub workspaces: BTreeSet<String>,
    pub projects: BTreeSet<String>,
}

impl Changes {
    fn is_empty(&self) -> bool {
        self.archived.is_empty() && self.workspaces.is_empty() && self.projects.is_empty()
    }
}

/// One pass. `full` also archives workspaces whose directory is missing (`runOnce`);
/// otherwise only git metadata is reconciled (`reconcileGitMetadata`).
pub async fn run(registry: &Registry, ctx: &Ctx, full: bool) -> std::io::Result<Changes> {
    let mut changes = Changes::default();
    let projects: Vec<_> = registry
        .projects()
        .into_iter()
        .filter(|p| p.archived_at.is_none())
        .collect();
    let workspaces: Vec<_> = registry
        .workspaces()
        .into_iter()
        .filter(|w| w.archived_at.is_none())
        .collect();
    let mut by_project: HashMap<String, Vec<WorkspaceRecord>> = HashMap::new();
    let mut missing = Vec::new();
    for w in workspaces {
        match inspect(&w.cwd) {
            DirState::Directory => by_project.entry(w.project_id.clone()).or_default().push(w),
            DirState::Missing => missing.push(w.workspace_id),
            DirState::Unreadable => {}
        }
    }
    if full && !missing.is_empty() {
        let at = crate::now_iso8601();
        let archived = registry
            .mutate_workspaces(|records| {
                let mut done = Vec::new();
                for r in records.iter_mut() {
                    if missing.contains(&r.workspace_id) && r.archived_at.is_none() {
                        r.archived_at = Some(at.clone());
                        r.updated_at = at.clone();
                        done.push(r.workspace_id.clone());
                    }
                }
                done
            })
            .await?;
        for id in &archived {
            tracing::info!(workspace = %id, reason = "directory_missing", "workspace archived");
            super::archive::end_workspace_processes(id).await;
        }
        changes.workspaces.extend(archived.iter().cloned());
        changes.archived = archived;
    }

    // Git reads are cached per path for the pass, as `readCheckout` does.
    let mut reads = Vec::new();
    let server_id = registry.server_id();
    let now = crate::now_iso8601();
    let mut project_updates = Vec::new();
    let mut workspace_updates: Vec<WorkspaceRecord> = Vec::new();
    for project in projects
        .iter()
        .filter(|p| inspect(&p.root_path) == DirState::Directory)
    {
        // Without an answer from git the stored facts stay, for the project and its workspaces.
        let Some(root) = read(&mut reads, &project.root_path, ctx).await else {
            continue;
        };
        let kind = project_kind(&root);
        let key = Some(project_key(&project.root_path, &root, server_id.as_deref()));
        if project.kind != kind || project.project_key != key {
            project_updates.push((project.project_id.clone(), kind, key));
        }
        for workspace in by_project.get(&project.project_id).into_iter().flatten() {
            let Some(checkout) = read(&mut reads, &workspace.cwd, ctx).await else {
                continue;
            };
            let mut next = workspace.clone();
            if reconcile_placement(&mut next, &checkout, &now) {
                workspace_updates.push(next);
            }
        }
    }
    if !project_updates.is_empty() {
        let applied = registry
            .mutate_projects(|records| {
                let mut ids = Vec::new();
                for (id, kind, key) in &project_updates {
                    if let Some(p) = records.iter_mut().find(|p| &p.project_id == id) {
                        p.kind = kind.clone();
                        p.project_key = key.clone();
                        p.updated_at = now.clone();
                        ids.push(id.clone());
                    }
                }
                ids
            })
            .await?;
        changes.projects.extend(applied);
    }
    if !workspace_updates.is_empty() {
        let applied = registry
            .mutate_workspaces(|records| {
                let mut ids = Vec::new();
                for next in &workspace_updates {
                    if let Some(r) = records
                        .iter_mut()
                        .find(|r| r.workspace_id == next.workspace_id && r.archived_at.is_none())
                    {
                        r.kind = next.kind.clone();
                        r.branch = next.branch.clone();
                        r.worktree_root = next.worktree_root.clone();
                        r.is_frogg_owned_worktree = next.is_frogg_owned_worktree;
                        r.main_repo_root = next.main_repo_root.clone();
                        r.updated_at = next.updated_at.clone();
                        ids.push(r.workspace_id.clone());
                    }
                }
                ids
            })
            .await?;
        changes.workspaces.extend(applied);
    }
    if !changes.projects.is_empty() {
        for w in registry.workspaces() {
            if changes.projects.contains(&w.project_id) {
                changes.workspaces.insert(w.workspace_id);
            }
        }
    }
    Ok(changes)
}

/// None when the git read failed.
async fn read(
    reads: &mut Vec<(String, Option<CheckoutLite>)>,
    cwd: &str,
    ctx: &Ctx,
) -> Option<CheckoutLite> {
    if let Some((_, c)) = reads.iter().find(|(p, _)| same_path(p, cwd)) {
        return c.clone();
    }
    let checkout = checkout_lite(cwd, ctx)
        .await
        .inspect_err(|error| {
            tracing::warn!(cwd, %error, "skipped workspace reconciliation after a git read failed")
        })
        .ok();
    reads.push((cwd.to_string(), checkout.clone()));
    checkout
}

/// Runs a pass and publishes it: Node reloads (and republishes changed records), then
/// every session re-emits the workspaces of re-keyed projects.
async fn pass(registry: &Registry, ctx: &Ctx, full: bool) {
    match run(registry, ctx, full).await {
        Ok(changes) if !changes.is_empty() => {
            tracing::info!(?changes, "workspace reconciliation applied changes");
            registry.notify_node().await;
            let ids: Vec<&String> = changes.workspaces.iter().collect();
            registry
                .runtime(json!({ "op": "fanout", "workspaceIds": ids }))
                .await;
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "workspace reconciliation failed"),
    }
}

/// A fingerprint of each active project root's `.git` (what Node's root watch reacts to).
fn roots_fingerprint(registry: &Registry) -> Vec<(String, Option<SystemTime>, bool)> {
    registry
        .projects()
        .into_iter()
        .filter(|p| p.archived_at.is_none())
        .map(|p| {
            let git = Path::new(&p.root_path).join(".git");
            let meta = std::fs::metadata(&git).ok();
            let modified = meta.as_ref().and_then(|m| m.modified().ok());
            (p.root_path, modified, meta.is_some())
        })
        .collect()
}

/// Startup pass, then the periodic full pass and the root poll, for the process lifetime.
pub fn spawn(registry: Arc<Registry>) {
    tokio::spawn(async move {
        let ctx = Ctx::for_home(registry.home().to_path_buf());
        // Let the worker, if there is one, come up so the startup pass can publish.
        for _ in 0..60 {
            if !registry.expects_node() || registry.has_node() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        pass(&registry, &ctx, true).await;
        let mut last_full = tokio::time::Instant::now();
        let mut roots = roots_fingerprint(&registry);
        loop {
            tokio::time::sleep(POLL).await;
            if last_full.elapsed() >= RESCAN {
                pass(&registry, &ctx, true).await;
                last_full = tokio::time::Instant::now();
                roots = roots_fingerprint(&registry);
                continue;
            }
            let now = roots_fingerprint(&registry);
            // A root added or removed changes the set; only an existing root's `.git`
            // changing calls for a pass.
            let changed = now.iter().any(|entry| {
                roots
                    .iter()
                    .find(|r| r.0 == entry.0)
                    .is_some_and(|r| r != entry)
            });
            roots = now;
            if changed {
                pass(&registry, &ctx, false).await;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::{sh, temp_dir};
    use serde_json::Value;

    fn seed(home: &Path, projects: Value, workspaces: Value) -> Registry {
        let layout = crate::store::Layout::new(home);
        std::fs::create_dir_all(layout.workspaces_file().parent().unwrap()).unwrap();
        std::fs::write(layout.projects_file(), projects.to_string()).unwrap();
        std::fs::write(layout.workspaces_file(), workspaces.to_string()).unwrap();
        Registry::new(home, None)
    }

    #[tokio::test]
    async fn missing_directories_archive_and_git_init_rekeys_the_project() {
        let home = temp_dir();
        let root = temp_dir();
        let root_s = root.display().to_string();
        let registry = seed(
            &home,
            json!([{"projectId":"p","rootPath":root_s,"kind":"non_git","displayName":"r",
                "projectKey":null,"createdAt":"c","updatedAt":"u","archivedAt":null}]),
            json!([
                {"workspaceId":"keep","projectId":"p","cwd":root_s,"kind":"directory",
                    "displayName":"r","createdAt":"c","updatedAt":"u","archivedAt":null},
                {"workspaceId":"gone","projectId":"p","cwd":"/no/such/dir/x","kind":"directory",
                    "displayName":"x","createdAt":"c","updatedAt":"u","archivedAt":null}
            ]),
        );
        let ctx = Ctx::for_home(home.clone());
        // A metadata pass never archives.
        let changes = run(&registry, &ctx, false).await.unwrap();
        assert!(changes.archived.is_empty());
        assert!(changes.projects.contains("p")); // the key was null
        let changes = run(&registry, &ctx, true).await.unwrap();
        assert_eq!(changes.archived, ["gone"]);
        assert!(registry.workspaces()[1].archived_at.is_some());
        assert_eq!(
            run(&registry, &ctx, true).await.unwrap(),
            Changes::default()
        );

        sh(&root, &["init", "-q", "-b", "main"]);
        let changes = run(&registry, &ctx, false).await.unwrap();
        assert!(changes.projects.contains("p"));
        assert!(changes.workspaces.contains("keep"));
        assert_eq!(
            registry.projects()[0].kind,
            crate::store::registry::ProjectKind::Git
        );
        assert_eq!(
            registry.workspaces()[0].kind,
            crate::store::registry::WorkspaceKind::LocalCheckout
        );

        // Regression (WSP-19): git failing says nothing about the folder.
        std::fs::write(root.join("a.txt"), "x").unwrap();
        sh(&root, &["add", "a.txt"]);
        let index = std::fs::read(root.join(".git/index")).unwrap();
        std::fs::write(root.join(".git/index"), "damaged").unwrap();
        let before = (registry.projects(), registry.workspaces());
        assert_eq!(
            run(&registry, &ctx, true).await.unwrap(),
            Changes::default()
        );
        let error = checkout_lite(&root_s, &ctx).await.unwrap_err();
        assert!(error.to_string().contains("index"), "{error}");
        // Opening it anyway keeps what is stored; a folder not known yet is refused.
        let opened = crate::workspaces::projects::find_or_create_project(&registry, &root_s, &ctx)
            .await
            .unwrap();
        assert_eq!(opened.project_id, "p");
        crate::workspaces::projects::find_or_create_workspace(&registry, &root_s, &ctx)
            .await
            .unwrap();
        let after = (registry.projects(), registry.workspaces());
        assert_eq!(format!("{after:?}"), format!("{before:?}"));
        let other = temp_dir();
        sh(&other, &["init", "-q", "-b", "main"]);
        std::fs::write(other.join(".git/index"), "damaged").unwrap();
        let other_s = other.display().to_string();
        assert!(
            crate::workspaces::projects::find_or_create_project(&registry, &other_s, &ctx)
                .await
                .is_err()
        );
        std::fs::write(root.join(".git/index"), index).unwrap();

        // A folder that is no repository any more is a plain one.
        std::fs::remove_dir_all(root.join(".git")).unwrap();
        run(&registry, &ctx, false).await.unwrap();
        assert_eq!(
            registry.projects()[0].kind,
            crate::store::registry::ProjectKind::NonGit
        );
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(other).unwrap();
    }
}
