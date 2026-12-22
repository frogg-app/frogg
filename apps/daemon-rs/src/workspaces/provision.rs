//! Workspace provisioning for create, ported from
//! `session/workspace-provisioning/workspace-provisioning-service.ts`
//! (`createWorkspaceForWorktree`, `createWorkspaceForDirectory`,
//! `findOrCreateChatsProject`, `resolveOrCreateWorkspaceIdForCreateAgent`), on the
//! placement and project-key helpers in `placement.rs` and `projects.rs`. Every
//! write goes through the registry's single writer.

use std::path::Path;

use super::git::Ctx;
use super::placement::{self, checkout_lite, project_key, CheckoutLite};
pub use super::placement::{resolve, same_path};
use super::registry::Registry;
use crate::store::registry::{ProjectKind, ProjectRecord, WorkspaceKind, WorkspaceRecord};

/// `WorkspaceProvisioningError` (its code goes out as `errorCode`).
#[derive(Debug)]
pub struct ProvisionError {
    pub code: Option<&'static str>,
    pub message: String,
}

impl ProvisionError {
    fn coded(code: &'static str, id: &str) -> Self {
        let message = match code {
            "unknown_project" => format!("Unknown project: {id}"),
            "archived_project" => format!("Archived project: {id}"),
            _ => format!("Project is not registered: {id}"),
        };
        Self {
            code: Some(code),
            message,
        }
    }
    pub fn plain(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }
}

impl From<std::io::Error> for ProvisionError {
    fn from(e: std::io::Error) -> Self {
        Self::plain(e.to_string())
    }
}

type Result<T> = std::result::Result<T, ProvisionError>;

async fn checkout_facts(cwd: &str, ctx: &Ctx) -> Result<CheckoutLite> {
    checkout_lite(cwd, ctx)
        .await
        .map_err(|error| ProvisionError::plain(error.to_string()))
}

async fn get_or_create_project(
    registry: &Registry,
    root_path: &str,
    kind: ProjectKind,
    display_name: &str,
    key: String,
) -> Result<ProjectRecord> {
    Ok(
        super::projects::get_or_create_by_root(registry, root_path, kind, display_name, Some(key))
            .await?,
    )
}

fn require_active(registry: &Registry, project_id: &str) -> Result<ProjectRecord> {
    let project = registry
        .projects()
        .into_iter()
        .find(|p| p.project_id == project_id)
        .ok_or_else(|| ProvisionError::coded("unknown_project", project_id))?;
    if project.archived_at.is_some() {
        return Err(ProvisionError::coded("archived_project", project_id));
    }
    Ok(project)
}

/// Input of `createWorkspaceForWorktree`.
pub struct WorktreeWorkspace<'a> {
    pub source_cwd: &'a str,
    pub project_id: Option<&'a str>,
    pub repo_root: &'a str,
    pub cwd: &'a str,
    pub worktree_root: &'a str,
    pub branch: Option<String>,
    pub base_branch: Option<String>,
    pub title: Option<String>,
}

/// `resolveSourceProjectForWorktree`.
async fn source_project(
    registry: &Registry,
    ctx: &Ctx,
    input: &WorktreeWorkspace<'_>,
) -> Result<ProjectRecord> {
    if let Some(id) = input.project_id {
        return require_active(registry, id);
    }
    let workspaces = registry.workspaces();
    let source = workspaces
        .iter()
        .find(|w| w.archived_at.is_none() && same_path(&w.cwd, input.source_cwd))
        .or_else(|| {
            workspaces
                .iter()
                .find(|w| w.archived_at.is_none() && same_path(&w.cwd, input.repo_root))
        });
    if let Some(source) = source {
        if let Some(p) = registry
            .projects()
            .into_iter()
            .find(|p| p.project_id == source.project_id)
        {
            return Ok(p);
        }
    }
    let facts = checkout_facts(input.repo_root, ctx).await?;
    let key = project_key(input.repo_root, &facts, registry.server_id().as_deref());
    get_or_create_project(
        registry,
        input.repo_root,
        ProjectKind::Git,
        &placement::basename(input.repo_root),
        key,
    )
    .await
}

fn new_record(project_id: &str, placement: Placement, title: Option<String>) -> WorkspaceRecord {
    let now = crate::now_iso8601();
    WorkspaceRecord {
        workspace_id: placement::generate_workspace_id(),
        project_id: project_id.to_string(),
        cwd: placement.cwd,
        kind: placement.kind,
        display_name: placement.display_name,
        title: title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty()),
        branch: placement.branch,
        worktree_root: placement.worktree_root,
        base_branch: placement.base_branch,
        is_frogg_owned_worktree: placement.is_frogg_owned,
        main_repo_root: placement.main_repo_root,
        created_at: now.clone(),
        updated_at: now,
        archived_at: None,
        auto_archived_change_request_url: None,
        pinned_at: None,
        labels: None,
    }
}

struct Placement {
    cwd: String,
    kind: WorkspaceKind,
    display_name: String,
    branch: Option<String>,
    worktree_root: Option<String>,
    base_branch: Option<String>,
    is_frogg_owned: bool,
    main_repo_root: Option<String>,
}

/// `initialWorkspacePlacement({ source: "checkout" })`.
fn checkout_placement(cwd: &str, facts: &CheckoutLite) -> Placement {
    let p = placement::initial_placement(cwd, facts);
    Placement {
        cwd: cwd.to_string(),
        kind: p.kind,
        display_name: p.display_name,
        branch: p.branch,
        worktree_root: p.worktree_root,
        base_branch: None,
        is_frogg_owned: p.is_frogg_owned_worktree,
        main_repo_root: p.main_repo_root,
    }
}

/// `createWorkspaceForWorktree`.
pub async fn create_for_worktree(
    registry: &Registry,
    ctx: &Ctx,
    input: WorktreeWorkspace<'_>,
) -> Result<WorkspaceRecord> {
    let project = source_project(registry, ctx, &input).await?;
    let placement = Placement {
        cwd: resolve(input.cwd),
        kind: WorkspaceKind::Worktree,
        display_name: input
            .branch
            .clone()
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| resolve(input.cwd)),
        branch: input.branch.clone(),
        worktree_root: Some(resolve(input.worktree_root)),
        base_branch: input.base_branch.clone(),
        is_frogg_owned: true,
        main_repo_root: Some(resolve(input.repo_root)),
    };
    let record = new_record(&project.project_id, placement, input.title.clone());
    let stored = record.clone();
    registry.mutate_workspaces(|r| r.push(stored)).await?;
    Ok(record)
}

/// `requireRegisteredProjectForDirectory`.
fn registered_project(
    registry: &Registry,
    cwd: &str,
    facts: &CheckoutLite,
) -> Result<ProjectRecord> {
    let projects: Vec<ProjectRecord> = registry
        .projects()
        .into_iter()
        .filter(|p| p.archived_at.is_none())
        .collect();
    let mut roots = Vec::new();
    if facts.is_git {
        if let Some(main) = &facts.main_repo_root {
            roots.push(resolve(main));
        }
    }
    roots.push(resolve(cwd));
    for root in &roots {
        if let Some(p) = projects.iter().find(|p| same_path(&p.root_path, root)) {
            return Ok(p.clone());
        }
    }
    let dir = resolve(cwd);
    projects
        .iter()
        .filter(|p| {
            let root = resolve(&p.root_path);
            Path::new(&dir).starts_with(&root) || placement::relative_inside(&root, &dir).is_some()
        })
        .max_by_key(|p| p.root_path.len())
        .cloned()
        .ok_or_else(|| ProvisionError::coded("unregistered_project", &dir))
}

/// `createWorkspaceForDirectory`: (record, reused an existing one).
pub async fn create_for_directory(
    registry: &Registry,
    ctx: &Ctx,
    cwd: &str,
    title: Option<String>,
    project_id: Option<&str>,
    join_existing: bool,
) -> Result<(WorkspaceRecord, bool)> {
    let cwd = resolve(cwd);
    let facts = checkout_facts(&cwd, ctx).await?;
    let project = match project_id {
        Some(id) => require_active(registry, id)?,
        None => registered_project(registry, &cwd, &facts)?,
    };
    if join_existing {
        let mut existing: Vec<WorkspaceRecord> = registry
            .workspaces()
            .into_iter()
            .filter(|w| {
                w.archived_at.is_none()
                    && w.project_id == project.project_id
                    && same_path(&w.cwd, &cwd)
            })
            .collect();
        existing.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then(a.workspace_id.cmp(&b.workspace_id))
        });
        if let Some(found) = existing.into_iter().next() {
            return Ok((found, true));
        }
    }
    let record = new_record(&project.project_id, checkout_placement(&cwd, &facts), title);
    let stored = record.clone();
    registry.mutate_workspaces(|r| r.push(stored)).await?;
    Ok((record, false))
}

/// `createChatWorkspace`: a fresh directory under the chats root, in the Chats project.
pub async fn create_chat(
    registry: &Registry,
    ctx: &Ctx,
    title: Option<String>,
) -> Result<WorkspaceRecord> {
    let chats_root = ctx.home.join("chats");
    let dir = chats_root.join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let root = resolve(&chats_root.display().to_string());
    let key = project_key(
        &root,
        &CheckoutLite::default(),
        registry.server_id().as_deref(),
    );
    let project = get_or_create_project(registry, &root, ProjectKind::NonGit, "Chats", key).await?;
    let (record, _) = create_for_directory(
        registry,
        ctx,
        &dir.display().to_string(),
        title,
        Some(&project.project_id),
        false,
    )
    .await?;
    Ok(record)
}

/// The workspace record by id, when active.
pub fn active_workspace(registry: &Registry, workspace_id: &str) -> Option<WorkspaceRecord> {
    registry
        .workspaces()
        .into_iter()
        .find(|w| w.workspace_id == workspace_id && w.archived_at.is_none())
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn directory_and_chat_workspaces() {
        let home = temp_dir();
        let registry = Registry::new(&home, None);
        let ctx = Ctx::for_home(home.clone());
        let repo = temp_repo();
        let cwd = repo.display().to_string();
        let err = create_for_directory(&registry, &ctx, &cwd, None, None, false)
            .await
            .unwrap_err();
        assert_eq!(err.code, Some("unregistered_project"));
        let project = get_or_create_project(&registry, &cwd, ProjectKind::Git, "repo", "k".into())
            .await
            .unwrap();
        let (first, reused) =
            create_for_directory(&registry, &ctx, &cwd, Some(" T ".into()), None, true)
                .await
                .unwrap();
        assert!(!reused);
        assert_eq!(first.project_id, project.project_id);
        assert_eq!(first.kind, WorkspaceKind::LocalCheckout);
        assert_eq!(first.title.as_deref(), Some("T"));
        assert_eq!(first.branch.as_deref(), Some("main"));
        let (again, reused) = create_for_directory(&registry, &ctx, &cwd, None, None, true)
            .await
            .unwrap();
        assert!(reused);
        assert_eq!(again.workspace_id, first.workspace_id);
        let chat = create_chat(&registry, &ctx, None).await.unwrap();
        assert_eq!(chat.kind, WorkspaceKind::Directory);
        assert!(Path::new(&chat.cwd).is_dir());
        assert_eq!(registry.workspaces().len(), 2);
        let missing = create_for_directory(&registry, &ctx, &cwd, None, Some("prj_x"), false)
            .await
            .unwrap_err();
        assert_eq!(missing.code, Some("unknown_project"));
    }
}
