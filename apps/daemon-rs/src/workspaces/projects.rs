//! Project RPCs and the directory provisioning they rely on, ported from
//! `session.ts` (`open_project_request`, `project.add`, `project.rename`,
//! `project.remove`, `project.list`) and `workspace-provisioning-service.ts`
//! (`findOrCreateProjectForDirectory`, `findOrCreateWorkspaceForDirectory`).
//!
//! Records are decided and written here. Descriptors (icons, git data, scripts)
//! are still built by Node's session, which the front asks for over
//! `/internal/front/workspace-runtime` once Node has reloaded the registry.

use serde_json::{json, Value};

use super::archive::{self, Deps};
use super::git::{expand_tilde, Ctx};
use super::placement::{
    self, basename, checkout_lite, initial_placement, project_key, project_kind,
    reconcile_placement, relative_inside, resolve, same_path, CheckoutLite,
};
use super::registry::Registry;
use super::{has_str, Outcome};
use crate::store::registry::{ProjectRecord, WorkspaceRecord};

pub fn claims(message: &Value) -> bool {
    if super::registry::global().is_none() || !has_str(message, "requestId") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("open_project_request") | Some("project.add.request") => has_str(message, "cwd"),
        Some("project.rename.request") => {
            has_str(message, "projectId")
                && message
                    .get("customName")
                    .is_none_or(|v| v.is_null() || v.is_string())
        }
        Some("project.remove.request") => has_str(message, "projectId"),
        Some("project.list.request") => true,
        Some("project.create_directory.request") => {
            has_str(message, "parentPath") && has_str(message, "name")
        }
        Some("project.icon.get.request") => has_str(message, "projectId"),
        Some("project_icon_request") => has_str(message, "cwd"),
        Some("project.icon.set.request") => {
            has_str(message, "projectId")
                && match message.pointer("/source/type").and_then(Value::as_str) {
                    Some("automatic") => true,
                    Some("upload") => message
                        .pointer("/source/data")
                        .is_some_and(Value::is_string),
                    _ => false,
                }
        }
        Some("project.github.clone.request") => {
            has_str(message, "repo")
                && has_str(message, "targetDirectory")
                && message
                    .get("cloneProtocol")
                    .is_none_or(|v| v == "https" || v == "ssh")
        }
        _ => false,
    }
}

fn ms(iso: &str) -> i64 {
    super::archive_bundle::parse_iso_ms(iso).unwrap_or(0)
}

/// `getOrCreateActiveByRoot`: the oldest active project at `root`, refreshed, or a new one.
pub async fn get_or_create_by_root(
    registry: &Registry,
    root: &str,
    kind: crate::store::registry::ProjectKind,
    display_name: &str,
    key: Option<String>,
) -> std::io::Result<ProjectRecord> {
    let now = crate::now_iso8601();
    registry
        .mutate_projects(|projects| {
            let found = projects
                .iter_mut()
                .filter(|p| p.archived_at.is_none() && same_path(&p.root_path, root))
                .min_by(|a, b| {
                    ms(&a.created_at)
                        .cmp(&ms(&b.created_at))
                        .then_with(|| a.project_id.cmp(&b.project_id))
                });
            if let Some(project) = found {
                if project.kind != kind || project.project_key != key {
                    project.kind = kind;
                    project.project_key = key;
                    project.updated_at = now;
                }
                return project.clone();
            }
            let mut id = placement::generate_project_id();
            while projects.iter().any(|p| p.project_id == id) {
                id = placement::generate_project_id();
            }
            let record = ProjectRecord {
                project_id: id,
                root_path: root.to_string(),
                kind,
                display_name: display_name.to_string(),
                project_key: key,
                custom_name: None,
                custom_icon_revision: None,
                created_at: now.clone(),
                updated_at: now,
                archived_at: None,
            };
            projects.push(record.clone());
            record
        })
        .await
}

/// `findOrCreateProjectForDirectory`: a worktree's project is its main checkout's.
pub async fn find_or_create_project(
    registry: &Registry,
    cwd: &str,
    ctx: &Ctx,
) -> std::io::Result<ProjectRecord> {
    let root = resolve(cwd);
    let checkout = match checkout_lite(&root, ctx).await {
        Ok(checkout) => checkout,
        Err(error) => {
            let known = registry
                .projects()
                .into_iter()
                .find(|p| p.archived_at.is_none() && same_path(&p.root_path, &root));
            return known.ok_or_else(|| std::io::Error::other(error.to_string()));
        }
    };
    let project_root = match (&checkout.is_git, &checkout.main_repo_root) {
        (true, Some(main)) => resolve(main),
        _ => root,
    };
    let name = {
        let b = basename(&project_root);
        if b.is_empty() {
            project_root.clone()
        } else {
            b
        }
    };
    let key = project_key(&project_root, &checkout, registry.server_id().as_deref());
    get_or_create_by_root(
        registry,
        &project_root,
        project_kind(&checkout),
        &name,
        Some(key),
    )
    .await
}

/// `refreshProjectKind`.
async fn refresh_project_kind(
    registry: &Registry,
    project: ProjectRecord,
    workspace: Option<(&str, &CheckoutLite)>,
    ctx: &Ctx,
) -> std::io::Result<ProjectRecord> {
    let checkout = match workspace {
        Some((cwd, checkout)) if same_path(&project.root_path, cwd) => checkout.clone(),
        _ => match checkout_lite(&project.root_path, ctx).await {
            Ok(checkout) => checkout,
            // What is stored stays.
            Err(_) => return Ok(project),
        },
    };
    let kind = project_kind(&checkout);
    let key = Some(project_key(
        &project.root_path,
        &checkout,
        registry.server_id().as_deref(),
    ));
    if project.kind == kind && project.project_key == key {
        return Ok(project);
    }
    let id = project.project_id.clone();
    let now = crate::now_iso8601();
    registry
        .mutate_projects(|projects| {
            let p = projects.iter_mut().find(|p| p.project_id == id)?;
            p.kind = kind;
            p.project_key = key;
            p.updated_at = now;
            Some(p.clone())
        })
        .await
        .map(|p| p.unwrap_or(project))
}

/// `requireRegisteredProjectForDirectory`.
async fn registered_project_for(
    registry: &Registry,
    cwd: &str,
    checkout: &CheckoutLite,
    ctx: &Ctx,
) -> anyhow::Result<ProjectRecord> {
    let mut roots = Vec::new();
    if let (true, Some(main)) = (checkout.is_git, &checkout.main_repo_root) {
        roots.push(resolve(main));
    }
    roots.push(resolve(cwd));
    let projects: Vec<ProjectRecord> = registry
        .projects()
        .into_iter()
        .filter(|p| p.archived_at.is_none())
        .collect();
    for root in &roots {
        if let Some(p) = projects.iter().find(|p| same_path(&p.root_path, root)) {
            return Ok(
                refresh_project_kind(registry, p.clone(), Some((cwd, checkout)), ctx).await?,
            );
        }
    }
    let dir = resolve(cwd);
    if let Some(p) = projects
        .iter()
        .filter(|p| relative_inside(&p.root_path, &dir).is_some())
        .max_by_key(|p| p.root_path.len())
    {
        return Ok(refresh_project_kind(registry, p.clone(), Some((cwd, checkout)), ctx).await?);
    }
    anyhow::bail!("Project is not registered: {dir}")
}

fn oldest(records: impl Iterator<Item = WorkspaceRecord>) -> Option<WorkspaceRecord> {
    records.min_by(|a, b| {
        ms(&a.created_at)
            .cmp(&ms(&b.created_at))
            .then_with(|| a.workspace_id.cmp(&b.workspace_id))
    })
}

async fn upsert_workspace(registry: &Registry, record: WorkspaceRecord) -> std::io::Result<()> {
    registry
        .mutate_workspaces(|records| {
            match records
                .iter_mut()
                .find(|r| r.workspace_id == record.workspace_id)
            {
                Some(existing) => *existing = record,
                None => records.push(record),
            }
        })
        .await
}

/// `refreshWorkspaceRecord`.
async fn refresh_workspace(
    registry: &Registry,
    mut workspace: WorkspaceRecord,
    ctx: &Ctx,
) -> std::io::Result<WorkspaceRecord> {
    let Ok(checkout) = checkout_lite(&workspace.cwd, ctx).await else {
        // What is stored stays.
        return Ok(workspace);
    };
    if let Some(project) = registry
        .projects()
        .into_iter()
        .find(|p| p.project_id == workspace.project_id && p.archived_at.is_none())
    {
        refresh_project_kind(registry, project, Some((&workspace.cwd, &checkout)), ctx).await?;
    }
    if reconcile_placement(&mut workspace, &checkout, &crate::now_iso8601()) {
        upsert_workspace(registry, workspace.clone()).await?;
    }
    Ok(workspace)
}

/// `resolveRestoredAutoArchiveChangeRequestUrl`: an archived workspace whose PR has merged
/// records that PR's URL (the auto-archive latch); otherwise the stored URL stays.
async fn restored_change_request_url(w: &WorkspaceRecord, ctx: &Ctx) -> Option<String> {
    let stored = w.auto_archived_change_request_url.clone();
    if w.archived_at.is_none() {
        return stored;
    }
    let request = json!({ "type": "checkout_pr_status_request", "cwd": w.cwd,
        "requestId": format!("{}unarchive", super::INTERNAL_REQUEST_PREFIX) });
    let Some(out) = super::forge::handle(&request, ctx, &super::forge::gh_bin()).await else {
        return stored;
    };
    let status = &out.reply["message"]["payload"]["status"];
    match (status["isMerged"].as_bool(), status["url"].as_str()) {
        (Some(true), Some(url)) => Some(url.to_string()),
        _ => stored,
    }
}

/// `ensureWorkspaceRecordUnarchived`.
pub async fn ensure_unarchived(
    registry: &Registry,
    workspace: WorkspaceRecord,
    ctx: &Ctx,
) -> anyhow::Result<WorkspaceRecord> {
    let project = registry
        .projects()
        .into_iter()
        .find(|p| p.project_id == workspace.project_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown project: {}", workspace.project_id))?;
    if workspace.archived_at.is_none() && project.archived_at.is_none() {
        return Ok(workspace);
    }
    let now = crate::now_iso8601();
    // A git read that failed keeps the stored facts.
    let checkout = checkout_lite(&workspace.cwd, ctx).await.ok();
    let change_request_url = restored_change_request_url(&workspace, ctx).await;
    let mut next = None;
    if workspace.archived_at.is_some() {
        let mut w = workspace.clone();
        if let Some(checkout) = &checkout {
            reconcile_placement(&mut w, checkout, &now);
        }
        w.archived_at = None;
        w.auto_archived_change_request_url = change_request_url;
        w.updated_at = now.clone();
        next = Some(w);
    }
    let project_checkout = if same_path(&project.root_path, &workspace.cwd) {
        checkout.clone()
    } else {
        checkout_lite(&project.root_path, ctx).await.ok()
    };
    let (kind, key) = match &project_checkout {
        Some(checkout) => {
            let server_id = registry.server_id();
            let key = project_key(&project.root_path, checkout, server_id.as_deref());
            (project_kind(checkout), Some(key))
        }
        None => (project.kind.clone(), project.project_key.clone()),
    };
    if project.archived_at.is_some() || project.kind != kind || project.project_key != key {
        let id = project.project_id.clone();
        let now = now.clone();
        registry
            .mutate_projects(|projects| {
                if let Some(p) = projects.iter_mut().find(|p| p.project_id == id) {
                    p.kind = kind;
                    p.project_key = key;
                    p.archived_at = None;
                    p.updated_at = now;
                }
            })
            .await?;
    }
    let Some(next) = next else {
        return Ok(workspace);
    };
    upsert_workspace(registry, next.clone()).await?;
    Ok(next)
}

/// `createWorkspaceForDirectory(cwd)` without a project id: a new directory workspace in
/// the registered project that holds `cwd`.
async fn create_workspace(
    registry: &Registry,
    cwd: &str,
    ctx: &Ctx,
) -> anyhow::Result<WorkspaceRecord> {
    let cwd = resolve(cwd);
    let checkout = checkout_lite(&cwd, ctx).await?;
    let project = registered_project_for(registry, &cwd, &checkout, ctx).await?;
    let p = initial_placement(&cwd, &checkout);
    let now = crate::now_iso8601();
    let record = WorkspaceRecord {
        workspace_id: placement::generate_workspace_id(),
        project_id: project.project_id,
        cwd,
        kind: p.kind,
        display_name: p.display_name,
        title: None,
        branch: p.branch,
        worktree_root: p.worktree_root,
        base_branch: None,
        is_frogg_owned_worktree: p.is_frogg_owned_worktree,
        main_repo_root: p.main_repo_root,
        created_at: now.clone(),
        updated_at: now,
        archived_at: None,
        auto_archived_change_request_url: None,
        pinned_at: None,
        labels: None,
    };
    upsert_workspace(registry, record.clone()).await?;
    Ok(record)
}

/// `findOrCreateWorkspaceForDirectory`.
pub async fn find_or_create_workspace(
    registry: &Registry,
    cwd: &str,
    ctx: &Ctx,
) -> anyhow::Result<WorkspaceRecord> {
    let cwd = resolve(cwd);
    let all = registry.workspaces();
    let at_cwd = |archived: bool| {
        oldest(
            all.iter()
                .filter(|w| w.archived_at.is_some() == archived && same_path(&w.cwd, &cwd))
                .cloned(),
        )
    };
    if let Some(active) = at_cwd(false) {
        return Ok(refresh_workspace(registry, active, ctx).await?);
    }
    if let Some(archived) = at_cwd(true) {
        let project_active = registry
            .projects()
            .iter()
            .any(|p| p.project_id == archived.project_id && p.archived_at.is_none());
        if project_active {
            return ensure_unarchived(registry, archived, ctx).await;
        }
    }
    create_workspace(registry, &cwd, ctx).await
}

pub async fn handle(message: &Value, deps: Deps) -> Option<Outcome> {
    let request_id = message.get("requestId")?.as_str()?.to_string();
    match message.get("type")?.as_str()? {
        "open_project_request" => {
            Some(open_project(&deps, message.get("cwd")?.as_str()?, &request_id).await)
        }
        "project.add.request" => {
            Some(add_project(&deps, message.get("cwd")?.as_str()?, &request_id).await)
        }
        "project.rename.request" => {
            let name = message.get("customName").and_then(Value::as_str);
            Some(
                rename(
                    &deps,
                    message.get("projectId")?.as_str()?,
                    name,
                    &request_id,
                )
                .await,
            )
        }
        "project.remove.request" => {
            Some(remove(&deps, message.get("projectId")?.as_str()?, &request_id).await)
        }
        "project.github.clone.request" => Some(github_clone(&deps, message, &request_id).await),
        "project.create_directory.request" => {
            Some(create_directory(&deps, message, &request_id).await)
        }
        "project.icon.set.request" => Some(icon_set(&deps, message, &request_id).await),
        "project.icon.get.request" => {
            let project_id = message.get("projectId")?.as_str()?.to_string();
            let home = deps.registry.home().to_path_buf();
            let project = deps
                .registry
                .projects()
                .into_iter()
                .find(|p| p.project_id == project_id);
            let (icon, error) = match project {
                None => (Value::Null, json!("Project not found")),
                Some(p) => {
                    let icon = tokio::task::spawn_blocking(move || {
                        super::icons::effective(
                            &home,
                            &p.project_id,
                            &p.root_path,
                            p.custom_icon_revision.as_deref(),
                        )
                    })
                    .await
                    .ok()
                    .flatten();
                    (icon_json(icon), Value::Null)
                }
            };
            Some(Outcome::reply(
                "project.icon.get.response",
                json!({ "projectId": project_id, "icon": icon, "error": error,
                    "requestId": request_id }),
            ))
        }
        "project_icon_request" => {
            let cwd = message.get("cwd")?.as_str()?.to_string();
            let root = cwd.clone();
            let icon = tokio::task::spawn_blocking(move || {
                super::icons::automatic(std::path::Path::new(&root))
            })
            .await
            .ok()
            .flatten();
            Some(Outcome::reply(
                "project_icon_response",
                json!({ "cwd": cwd, "icon": icon_json(icon), "error": null,
                    "requestId": request_id }),
            ))
        }
        "project.list.request" => {
            let sync = message.get("sync").filter(|s| !s.is_null());
            Some(list(&deps, &request_id, sync).await)
        }
        _ => None,
    }
}

async fn describe(deps: &Deps, project_ids: &[&str], workspace_ids: &[&str]) -> Value {
    if let (Some(dir), true) = (super::directory::global(), project_ids.is_empty()) {
        let mut workspaces = serde_json::Map::new();
        for id in workspace_ids {
            workspaces.insert(
                id.to_string(),
                dir.describe(id).await.unwrap_or(Value::Null),
            );
        }
        return json!({ "projects": {}, "workspaces": workspaces });
    }
    let mut body = json!({ "op": "describe", "projectIds": project_ids,
        "workspaceIds": workspace_ids });
    if let Some(conn) = &deps.conn {
        body["conn"] = json!(conn);
    }
    deps.registry.runtime(body).await.unwrap_or(Value::Null)
}

fn is_dir(cwd: &str) -> bool {
    std::path::Path::new(cwd).is_dir()
}

async fn open_project(deps: &Deps, requested: &str, request_id: &str) -> Outcome {
    let cwd = expand_tilde(requested);
    let reply = |workspace: Value, error: Option<String>, code: Option<&str>| {
        let mut p = json!({ "requestId": request_id, "workspace": workspace, "error": error });
        if let Some(code) = code {
            p["errorCode"] = json!(code);
        }
        Outcome::reply("open_project_response", p)
    };
    if !is_dir(&cwd) {
        return reply(
            Value::Null,
            Some(format!("Directory not found: {cwd}")),
            Some("directory_not_found"),
        );
    }
    let registered = async {
        find_or_create_project(&deps.registry, &cwd, &deps.ctx).await?;
        find_or_create_workspace(&deps.registry, &cwd, &deps.ctx).await
    }
    .await;
    let workspace = match registered {
        Ok(w) => w,
        Err(error) => return reply(Value::Null, Some(error.to_string()), None),
    };
    deps.registry.notify_node().await;
    let id = workspace.workspace_id.as_str();
    let descriptor = describe(deps, &[], &[id]).await;
    let descriptor = descriptor["workspaces"][id].clone();
    if descriptor.is_null() {
        return reply(Value::Null, Some("Failed to open project".into()), None);
    }
    // Node also emits the workspace to the requester when nothing changed on disk.
    let mut emit = json!({ "op": "emit-workspaces", "workspaceIds": [id] });
    if let Some(conn) = &deps.conn {
        emit["conn"] = json!(conn);
    }
    deps.registry.runtime(emit).await;
    let refresh = json!({ "op": "snapshot", "cwd": workspace.cwd, "includeForge": true,
        "reason": "open_project" });
    deps.registry.runtime(refresh).await;
    reply(descriptor, None, None)
}

async fn add_project(deps: &Deps, requested: &str, request_id: &str) -> Outcome {
    let cwd = expand_tilde(requested);
    let reply = |project: Value, error: Option<String>, code: Option<&str>| {
        let mut p = json!({ "requestId": request_id, "project": project, "error": error });
        if let Some(code) = code {
            p["errorCode"] = json!(code);
        }
        Outcome::reply("project.add.response", p)
    };
    if !is_dir(&cwd) {
        return reply(
            Value::Null,
            Some(format!("Directory not found: {cwd}")),
            Some("directory_not_found"),
        );
    }
    let project = match find_or_create_project(&deps.registry, &cwd, &deps.ctx).await {
        Ok(p) => p,
        Err(error) => return reply(Value::Null, Some(error.to_string()), None),
    };
    deps.registry.notify_node().await;
    let descriptor = project_descriptors(deps, vec![project]).await.pop();
    match descriptor {
        Some(descriptor) => reply(descriptor, None, None),
        None => reply(Value::Null, Some("Failed to add project".into()), None),
    }
}

/// `normalizeCloneRepository`: (checkout name, display name, clone URL).
fn clone_repository(
    repo: &str,
    protocol: Option<&str>,
) -> Result<(String, String, String), String> {
    let valid = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    let trimmed = repo.trim();
    if trimmed.is_empty() {
        return Err("Repository is required".into());
    }
    if let Some((_, _, path)) = super::placement::parse_remote(trimmed) {
        let name = path
            .split('/')
            .filter(|s| !s.is_empty())
            .last()
            .unwrap_or("");
        if !valid(name) {
            return Err("Repository name contains invalid characters".into());
        }
        return Ok((name.to_string(), path.clone(), trimmed.to_string()));
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    let [owner, raw] = parts[..] else {
        return Err("Repository must use owner/repo format or a git remote URL".into());
    };
    if owner.is_empty() || raw.is_empty() {
        return Err("Repository must use owner/repo format or a git remote URL".into());
    }
    let name = raw.strip_suffix(".git").unwrap_or(raw);
    if !valid(owner) || !valid(name) {
        return Err("Repository contains invalid characters".into());
    }
    let url = match protocol {
        Some("ssh") => format!("git@github.com:{owner}/{name}.git"),
        Some(_) => format!("https://github.com/{owner}/{name}.git"),
        None => return Err("Clone protocol is required for owner/repo repository names".into()),
    };
    Ok((name.to_string(), format!("{owner}/{name}"), url))
}

/// `handleProjectGithubCloneRequest`: clones into a staging folder beside the target, renames it
/// into place, then registers the project.
async fn github_clone(deps: &Deps, message: &Value, request_id: &str) -> Outcome {
    let repo = message["repo"].as_str().unwrap_or_default();
    let protocol = message.get("cloneProtocol").and_then(Value::as_str);
    let target = message["targetDirectory"]
        .as_str()
        .unwrap_or_default()
        .trim();
    let mut display = repo.to_string();
    let mut checkout: Option<String> = None;
    let result: Result<Value, String> = async {
        let (name, shown, url) = clone_repository(repo, protocol)?;
        display = shown;
        let parent = std::path::PathBuf::from(resolve(&expand_tilde(target)));
        let path = parent.join(&name);
        if !path.starts_with(&parent) || path == parent {
            return Err("Resolved checkout path must stay inside the target directory".into());
        }
        let path_str = path.to_string_lossy().into_owned();
        checkout = Some(path_str.clone());
        tokio::fs::create_dir_all(&parent)
            .await
            .map_err(|e| e.to_string())?;
        if tokio::fs::symlink_metadata(&path).await.is_ok() {
            return Err(format!("Checkout path already exists: {path_str}"));
        }
        let staging = parent.join(format!(".frogg-clone-{}", uuid::Uuid::new_v4().simple()));
        let cloned = tokio::time::timeout(
            std::time::Duration::from_secs(300),
            crate::command::hidden("git")
                .arg("clone")
                .arg(&url)
                .arg(&staging)
                .current_dir(&parent)
                .env("GIT_TERMINAL_PROMPT", "0")
                .kill_on_drop(true)
                .output(),
        )
        .await;
        let outcome = match cloned {
            Ok(Ok(out)) if out.status.success() => tokio::fs::rename(&staging, &path)
                .await
                .map_err(|e| e.to_string()),
            Ok(Ok(out)) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("git clone timed out".into()),
        };
        if let Err(e) = outcome {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(e);
        }
        let project = find_or_create_project(&deps.registry, &path_str, &deps.ctx)
            .await
            .map_err(|e| e.to_string())?;
        deps.registry.notify_node().await;
        project_descriptors(deps, vec![project])
            .await
            .pop()
            .ok_or_else(|| "Failed to clone GitHub repo".to_string())
    }
    .await;
    let (project, error) = match result {
        Ok(p) => (p, None),
        Err(e) => (Value::Null, Some(e)),
    };
    let checkout = json!(checkout);
    Outcome::reply(
        "project.github.clone.response",
        json!({ "requestId": request_id, "repo": display, "checkoutPath": checkout,
            "project": project, "error": error }),
    )
}

fn icon_json(icon: Option<super::icons::Icon>) -> Value {
    icon.map_or(
        Value::Null,
        |i| json!({ "data": i.data, "mimeType": i.mime }),
    )
}

/// `setProjectCustomIcon`: store validated bytes (or clear them) and bump the revision.
async fn icon_set(deps: &Deps, message: &Value, request_id: &str) -> Outcome {
    static SAVES: std::sync::LazyLock<tokio::sync::Mutex<()>> =
        std::sync::LazyLock::new(Default::default);
    let project_id = message["projectId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let home = deps.registry.home().to_path_buf();
    let path = super::icons::custom_path(&home, &project_id);
    let result: Result<(), String> = async {
        let _serial = SAVES.lock().await;
        if !deps
            .registry
            .projects()
            .iter()
            .any(|p| p.project_id == project_id)
        {
            return Err("Project not found".to_string());
        }
        let revision = match message.pointer("/source/data").and_then(Value::as_str) {
            Some(data) if message.pointer("/source/type") == Some(&json!("upload")) => {
                use base64::Engine;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data.trim())
                    .unwrap_or_default();
                super::icons::validate_custom(&bytes)?;
                let dir = path.parent().unwrap_or(&home).to_path_buf();
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let tmp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
                std::fs::write(&tmp, &bytes)
                    .and_then(|_| std::fs::rename(&tmp, &path))
                    .map_err(|e| e.to_string())?;
                Some(uuid::Uuid::new_v4().to_string())
            }
            _ => {
                let _ = std::fs::remove_file(&path);
                None
            }
        };
        let now = crate::now_iso8601();
        let id = project_id.clone();
        let updated = deps
            .registry
            .mutate_projects(|projects| {
                let p = projects.iter_mut().find(|p| p.project_id == id)?;
                p.custom_icon_revision = revision;
                p.updated_at = now;
                Some(())
            })
            .await
            .map_err(|e| e.to_string())?;
        if updated.is_none() {
            let _ = std::fs::remove_file(&path);
            return Err("Project not found".to_string());
        }
        Ok(())
    }
    .await;
    let accepted = result.is_ok();
    // The reload publishes the project and its workspaces with the new icon revision.
    Outcome::reply(
        "project.icon.set.response",
        json!({ "requestId": request_id, "projectId": project_id, "accepted": accepted,
            "error": result.err() }),
    )
    .publishing(accepted)
}

/// `createProjectDirectory`: mkdir a new folder under an existing parent and register it.
async fn create_directory(deps: &Deps, message: &Value, request_id: &str) -> Outcome {
    let name = message["name"].as_str().unwrap_or_default();
    let parent_raw = message["parentPath"].as_str().unwrap_or_default().trim();
    let fail = |code: &str, error: String, path: Option<String>| {
        Outcome::reply(
            "project.create_directory.response",
            json!({ "requestId": request_id, "directoryPath": path, "project": null,
                "error": error, "errorCode": code }),
        )
    };
    let invalid = |m: &str| fail("invalid_name", m.to_string(), None);
    if name.trim().is_empty() {
        return invalid("Directory name cannot be empty");
    }
    if name != name.trim() {
        return invalid("Directory name cannot start or end with whitespace");
    }
    if name == "." || name == ".." {
        return invalid("Directory name cannot be . or ..");
    }
    if name.contains(['/', '\\', '\0']) {
        return invalid("Directory name must be a single name without path separators");
    }
    let b = name.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return invalid("Directory name cannot be an absolute path");
    }
    if parent_raw.is_empty() {
        return fail(
            "parent_directory_not_found",
            "Parent directory is required".into(),
            None,
        );
    }
    let parent = resolve(&expand_tilde(parent_raw));
    let path = std::path::Path::new(&parent)
        .join(name)
        .to_string_lossy()
        .into_owned();
    match std::fs::metadata(&parent) {
        Ok(m) if m.is_dir() => {}
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return fail(
                "permission_denied",
                format!("Permission denied reading parent directory: {parent}"),
                None,
            )
        }
        Ok(_) | Err(_) => {
            return fail(
                "parent_directory_not_found",
                format!("Parent directory not found: {parent}"),
                None,
            )
        }
    }
    if let Err(e) = std::fs::create_dir(&path) {
        let (code, error) = match e.kind() {
            std::io::ErrorKind::AlreadyExists => (
                "directory_exists",
                format!("Directory already exists: {path}"),
            ),
            std::io::ErrorKind::NotFound => (
                "parent_directory_not_found",
                format!("Parent directory not found: {parent}"),
            ),
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => (
                "permission_denied",
                format!("Permission denied creating directory: {path}"),
            ),
            _ => (
                "filesystem_error",
                format!("Failed to create directory: {e}"),
            ),
        };
        return fail(code, error, Some(path));
    }
    let project = match find_or_create_project(&deps.registry, &path, &deps.ctx).await {
        Ok(p) => p,
        Err(e) => {
            let error = match std::fs::remove_dir(&path) {
                Ok(()) => format!("Failed to register project: {e}"),
                Err(r) => format!("Failed to register project and roll back directory: {r}"),
            };
            return fail("registration_failed", error, Some(path));
        }
    };
    deps.registry.notify_node().await;
    let descriptor = project_descriptors(deps, vec![project])
        .await
        .pop()
        .unwrap_or(Value::Null);
    Outcome::reply(
        "project.create_directory.response",
        json!({ "requestId": request_id, "directoryPath": path, "project": descriptor,
            "error": null, "errorCode": null }),
    )
}

async fn rename(deps: &Deps, project_id: &str, name: Option<&str>, request_id: &str) -> Outcome {
    let next = name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned);
    let now = crate::now_iso8601();
    let value = next.clone();
    let result = deps
        .registry
        .mutate_projects(|projects| {
            let p = projects.iter_mut().find(|p| p.project_id == project_id)?;
            p.custom_name = value;
            p.updated_at = now;
            Some(())
        })
        .await;
    let (accepted, error) = match result {
        Ok(Some(())) => (true, None),
        Ok(None) => (false, Some("Project not found".to_string())),
        Err(e) => (false, Some(e.to_string())),
    };
    // The reload publishes a project.update to every session, the requester included,
    // and re-emits the project's workspaces with the new name.
    Outcome::reply(
        "project.rename.response",
        json!({ "requestId": request_id, "projectId": project_id, "accepted": accepted,
            "customName": if accepted { json!(next) } else { Value::Null }, "error": error }),
    )
    .publishing(accepted)
}

/// `project.remove`: archives the project's active workspaces (agents, terminals,
/// records), removes the project and its custom icon.
async fn remove(deps: &Deps, project_id: &str, request_id: &str) -> Outcome {
    let active: Vec<String> = deps
        .registry
        .workspaces()
        .into_iter()
        .filter(|w| w.project_id == project_id && w.archived_at.is_none())
        .map(|w| w.workspace_id)
        .collect();
    let archiving = |on: bool| {
        let ids = active.clone();
        let registry = deps.registry.clone();
        async move {
            if !ids.is_empty() {
                let at = on.then(crate::now_iso8601);
                registry
                    .runtime(json!({ "op": "archiving", "workspaceIds": ids, "archivingAt": at }))
                    .await;
            }
        }
    };
    archiving(true).await;
    let mut removed = Vec::new();
    let mut failure = None;
    for id in &active {
        archive::archive_contents(deps, id).await;
        match archive::archive_record(&deps.registry, id).await {
            Ok(_) => removed.push(id.clone()),
            Err(error) => {
                failure = Some(error.to_string());
                break;
            }
        }
    }
    if failure.is_none() {
        if let Err(error) = deps
            .registry
            .mutate_projects(|projects| projects.retain(|p| p.project_id != project_id))
            .await
        {
            failure = Some(error.to_string());
        } else {
            remove_custom_icon(deps.registry.home(), project_id);
        }
    }
    deps.registry.notify_node().await;
    archiving(false).await;
    let payload = match failure {
        None => json!({ "requestId": request_id, "projectId": project_id, "accepted": true,
            "removedWorkspaceIds": removed, "error": null }),
        Some(error) => json!({ "requestId": request_id, "projectId": project_id,
            "accepted": false, "removedWorkspaceIds": [], "error": error }),
    };
    Outcome::reply("project.remove.response", payload)
}

/// `removeProjectCustomIcon`: `<home>/projects/icons/<sha256(id)>.bin`.
fn remove_custom_icon(home: &std::path::Path, project_id: &str) {
    use sha2::{Digest, Sha256};
    let key: String = Sha256::digest(project_id.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let _ = std::fs::remove_file(home.join("projects/icons").join(format!("{key}.bin")));
}

/// Project descriptors, built here (`icons::project_descriptor`); icon scans block.
async fn project_descriptors(
    deps: &Deps,
    projects: Vec<crate::store::registry::ProjectRecord>,
) -> Vec<Value> {
    let home = deps.registry.home().to_path_buf();
    tokio::task::spawn_blocking(move || {
        projects
            .iter()
            .map(|p| super::icons::project_descriptor(&home, p))
            .collect()
    })
    .await
    .unwrap_or_default()
}

async fn list(deps: &Deps, request_id: &str, sync: Option<&Value>) -> Outcome {
    let live: Vec<_> = deps
        .registry
        .projects()
        .into_iter()
        .filter(|p| p.archived_at.is_none())
        .collect();
    let projects = project_descriptors(deps, live).await;
    let mut payload = match sync {
        Some(cursor) => super::project_sync::synchronize(deps.conn.as_deref(), projects, cursor),
        None => json!({ "projects": projects }),
    };
    payload["requestId"] = json!(request_id);
    Outcome::reply("project.list.response", payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_repository_matches_node() {
        assert_eq!(
            clone_repository("acme/app.git", Some("ssh")).unwrap(),
            (
                "app".into(),
                "acme/app".into(),
                "git@github.com:acme/app.git".into()
            )
        );
        assert_eq!(
            clone_repository("acme/app", Some("https")).unwrap().2,
            "https://github.com/acme/app.git"
        );
        assert_eq!(
            clone_repository("acme/app", None).unwrap_err(),
            "Clone protocol is required for owner/repo repository names"
        );
        assert_eq!(
            clone_repository("a/b/c", Some("https")).unwrap_err(),
            "Repository must use owner/repo format or a git remote URL"
        );
        assert_eq!(
            clone_repository("acme/a b", Some("https")).unwrap_err(),
            "Repository contains invalid characters"
        );
        let (name, shown, url) = clone_repository("https://github.com/acme/app.git", None).unwrap();
        assert_eq!(
            (name.as_str(), url.as_str()),
            ("app", "https://github.com/acme/app.git")
        );
        assert!(shown.starts_with("acme/app"), "{shown}");
    }
    use crate::workspaces::testutil::{payload, temp_dir, temp_repo};
    use std::sync::Arc;

    fn deps(home: &std::path::Path) -> Deps {
        Deps {
            registry: Arc::new(Registry::new(home, None)),
            ctx: Ctx::for_home(home.to_path_buf()),
            hub: None,
            conn: None,
        }
    }

    #[tokio::test]
    async fn projects_are_found_by_root_and_worktrees_join_their_main_checkout() {
        let home = temp_dir();
        let repo = temp_repo();
        let d = deps(&home);
        let cwd = repo.display().to_string();
        let first = find_or_create_project(&d.registry, &cwd, &d.ctx)
            .await
            .unwrap();
        assert_eq!(first.kind, crate::store::registry::ProjectKind::Git);
        assert_eq!(first.display_name, "repo");
        let again = find_or_create_project(&d.registry, &cwd, &d.ctx)
            .await
            .unwrap();
        assert_eq!(again.project_id, first.project_id);
        assert_eq!(d.registry.projects().len(), 1);

        let ws = find_or_create_workspace(&d.registry, &cwd, &d.ctx)
            .await
            .unwrap();
        assert_eq!(ws.project_id, first.project_id);
        assert_eq!(ws.display_name, "main");
        let same = find_or_create_workspace(&d.registry, &cwd, &d.ctx)
            .await
            .unwrap();
        assert_eq!(same.workspace_id, ws.workspace_id);

        // An archived workspace at the cwd comes back rather than a new one.
        archive::archive_record(&d.registry, &ws.workspace_id)
            .await
            .unwrap();
        let back = find_or_create_workspace(&d.registry, &cwd, &d.ctx)
            .await
            .unwrap();
        assert_eq!(back.workspace_id, ws.workspace_id);
        assert!(back.archived_at.is_none());

        let sub = repo.join("pkg");
        std::fs::create_dir_all(&sub).unwrap();
        let nested = find_or_create_workspace(&d.registry, &sub.display().to_string(), &d.ctx)
            .await
            .unwrap();
        assert_eq!(nested.project_id, first.project_id);
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(repo.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn unregistered_directories_are_refused_and_missing_ones_reported() {
        let home = temp_dir();
        let dir = temp_dir();
        let d = deps(&home);
        let err = find_or_create_workspace(&d.registry, &dir.display().to_string(), &d.ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().starts_with("Project is not registered"));
        let out = add_project(&d, "/definitely/not/here", "r").await;
        assert_eq!(payload(&out)["errorCode"], "directory_not_found");
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn rename_and_remove_write_the_registry() {
        let home = temp_dir();
        let dir = temp_dir();
        let d = deps(&home);
        let cwd = dir.display().to_string();
        let project = find_or_create_project(&d.registry, &cwd, &d.ctx)
            .await
            .unwrap();
        find_or_create_workspace(&d.registry, &cwd, &d.ctx)
            .await
            .unwrap();
        let out = rename(&d, &project.project_id, Some("  Nice "), "r").await;
        assert_eq!(payload(&out)["customName"], "Nice");
        assert!(out.publish);
        assert_eq!(
            d.registry.projects()[0].custom_name.as_deref(),
            Some("Nice")
        );
        let out = rename(&d, "nope", None, "r").await;
        assert_eq!(payload(&out)["error"], "Project not found");

        let out = remove(&d, &project.project_id, "r").await;
        assert_eq!(payload(&out)["accepted"], true);
        assert_eq!(
            payload(&out)["removedWorkspaceIds"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(d.registry.projects().is_empty());
        assert!(d.registry.workspaces()[0].archived_at.is_some());
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
