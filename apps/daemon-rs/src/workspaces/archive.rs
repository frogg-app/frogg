//! Port of `workspace-archive-service.ts` (`archiveByScope`, `archiveWorkspaceContents`),
//! `worktree/commands.ts`' `archiveCommand`, and the `frogg_worktree_archive_request` and
//! `archive_workspace_request` handlers, plus the auto-archive of a worktree made for a
//! one-turn agent.
//!
//! The front decides and writes the registry. What still lives in Node is reached over
//! `/internal/front/workspace-runtime` (`Registry::runtime`): the "archiving" marker in
//! every session's descriptors, setup, Node terminals, Node-owned agents (when
//! `FROGG_RS_NATIVE_AGENTS` is off), and the git/forge caches. Native terminals and
//! native agents are torn down here directly.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use serde_json::{json, Value};

use super::archive_bundle;
use super::archive_disk::{self, Ownership};
use super::git::{self, Ctx};
use super::placement::{relative_inside, resolve, same_path_real};
use super::registry::Registry;
use super::{has_str, Outcome};
use crate::agents::workspace::History;
use crate::store::registry::{WorkspaceKind, WorkspaceRecord};

static TERMINALS: OnceLock<Arc<crate::terminals::Registry>> = OnceLock::new();

/// The native terminal registry, when terminals are this front's.
pub fn native_terminals() -> Option<Arc<crate::terminals::Registry>> {
    TERMINALS.get().cloned()
}

pub fn install_terminals(registry: Arc<crate::terminals::Registry>) {
    super::directory::follow_terminals(&registry);
    let _ = TERMINALS.set(registry);
}

/// Who archive talks to.
#[derive(Clone)]
pub struct Deps {
    pub registry: Arc<Registry>,
    pub ctx: Ctx,
    /// Native agents; None means Node owns them.
    pub hub: Option<Arc<crate::agents::Hub>>,
    /// The requesting client's front socket, so Node runs per-session work in its session.
    pub conn: Option<String>,
}

impl Deps {
    async fn runtime(&self, mut body: Value) -> Option<Value> {
        if let Some(conn) = &self.conn {
            body["conn"] = json!(conn);
        }
        self.registry.runtime(body).await
    }

    fn cleanup_enabled(&self) -> bool {
        std::fs::read_to_string(self.registry.home().join("config.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|c| c.pointer("/daemon/archiveCleanup").and_then(Value::as_bool))
            != Some(false)
    }
}

#[derive(Debug, Clone)]
struct Backing {
    path: String,
    owned: bool,
    main_repo_root: Option<String>,
    worktrees_root: Option<String>,
}

fn from_ownership(o: Ownership, cwd: &str) -> Backing {
    Backing {
        path: resolve(if o.allowed { &o.worktree_path } else { cwd }),
        owned: o.allowed,
        main_repo_root: o.repo_root,
        worktrees_root: o.worktrees_root,
    }
}

/// `resolveWorkspaceBackingDirectory`.
async fn workspace_backing(w: &WorkspaceRecord, ctx: &Ctx) -> Backing {
    if w.is_frogg_owned_worktree {
        if let (Some(root), Some(main)) = (&w.worktree_root, &w.main_repo_root) {
            return Backing {
                path: resolve(root),
                owned: true,
                main_repo_root: Some(main.clone()),
                worktrees_root: None,
            };
        }
    }
    if w.kind != WorkspaceKind::Worktree {
        return Backing {
            path: resolve(&w.cwd),
            owned: false,
            main_repo_root: w.main_repo_root.clone(),
            worktrees_root: None,
        };
    }
    let cwd = w.worktree_root.as_deref().unwrap_or(&w.cwd);
    let mut backing = from_ownership(archive_disk::ownership(cwd, ctx).await, cwd);
    if w.main_repo_root.is_some() {
        backing.main_repo_root = w.main_repo_root.clone();
    }
    backing
}

pub enum Scope {
    Workspace(String),
    Worktree(String),
}

struct Target {
    backing: Option<Backing>,
    teardown: Vec<(Option<String>, String)>,
    setup_ids: Vec<String>,
    workspace_ids: Vec<String>,
}

fn active(registry: &Registry) -> Vec<WorkspaceRecord> {
    registry
        .workspaces()
        .into_iter()
        .filter(|w| w.archived_at.is_none())
        .collect()
}

/// Whether an active workspace other than `except` works in the checkout at `path`.
pub(super) async fn used_by_active(deps: &Deps, path: &str, except: &[String]) -> bool {
    for w in active(&deps.registry) {
        if except.contains(&w.workspace_id) {
            continue;
        }
        if relative_inside(path, &w.cwd).is_some()
            || same_path_real(path, &workspace_backing(&w, &deps.ctx).await.path)
        {
            return true;
        }
    }
    false
}

async fn resolve_target(deps: &Deps, scope: &Scope) -> Target {
    let empty = Target {
        backing: None,
        teardown: Vec::new(),
        setup_ids: Vec::new(),
        workspace_ids: Vec::new(),
    };
    match scope {
        Scope::Workspace(id) => {
            let Some(record) = deps
                .registry
                .workspaces()
                .into_iter()
                .find(|w| &w.workspace_id == id)
            else {
                tracing::warn!(workspace = %id, "workspace not found for archive; skipping");
                return empty;
            };
            let archived = record.archived_at.is_some();
            Target {
                backing: Some(workspace_backing(&record, &deps.ctx).await),
                teardown: if archived {
                    Vec::new()
                } else {
                    vec![(Some(id.clone()), record.cwd.clone())]
                },
                setup_ids: vec![id.clone()],
                workspace_ids: if archived {
                    Vec::new()
                } else {
                    vec![id.clone()]
                },
            }
        }
        Scope::Worktree(path) => {
            let mut backing = from_ownership(archive_disk::ownership(path, &deps.ctx).await, path);
            let mut targets = Vec::new();
            for w in active(&deps.registry) {
                if same_path_real(&backing.path, &workspace_backing(&w, &deps.ctx).await.path) {
                    targets.push(w);
                }
            }
            if let Some(main) = targets.iter().find_map(|w| w.main_repo_root.clone()) {
                backing.main_repo_root = Some(main);
            }
            Target {
                backing: Some(backing),
                teardown: if targets.is_empty() {
                    vec![(None, path.clone())]
                } else {
                    targets
                        .iter()
                        .map(|w| (Some(w.workspace_id.clone()), w.cwd.clone()))
                        .collect()
                },
                setup_ids: targets.iter().map(|w| w.workspace_id.clone()).collect(),
                workspace_ids: targets.iter().map(|w| w.workspace_id.clone()).collect(),
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct ArchiveResult {
    pub archived_agent_ids: Vec<String>,
    pub archived_workspace_ids: Vec<String>,
    pub removed_directory: bool,
    pub checkout_kept_reason: Option<&'static str>,
    pub archive_dir: Option<String>,
    pub checkout_removed: bool,
}

pub struct Request {
    pub scope: Scope,
    pub request_id: String,
    /// Remove the checkout instead of pruning it (auto-created one-turn worktrees).
    pub remove_checkout: bool,
    /// `archive_workspace_request`: archive cleanup (bundles, safe removal) and setup stop.
    pub full: bool,
}

/// Ends the scripts, services and terminals of a workspace that is archived, and gives its
/// service ports and addresses back.
pub async fn end_workspace_processes(workspace_id: &str) {
    end_processes(
        crate::scripts::service::global().as_deref(),
        TERMINALS.get().map(Arc::as_ref),
        workspace_id,
    )
    .await;
}

/// Scripts first: they run in the terminals, and end as stopped rather than as failed.
pub async fn end_processes(
    scripts: Option<&crate::scripts::service::Scripts>,
    terminals: Option<&crate::terminals::Registry>,
    workspace_id: &str,
) {
    if let Some(scripts) = scripts {
        scripts.stop_workspace(workspace_id).await;
    }
    if let Some(terminals) = terminals {
        terminals.kill_workspace(workspace_id);
    }
}

/// `archiveWorkspaceContents`: the workspace's agents and terminals. Returns its agent ids.
pub async fn archive_contents(deps: &Deps, workspace_id: &str) -> Vec<String> {
    end_workspace_processes(workspace_id).await;
    match &deps.hub {
        Some(hub) => {
            let ids = hub.archive_workspace_agents(workspace_id);
            deps.runtime(json!({ "op": "teardown", "workspaceId": workspace_id,
                "terminals": true }))
                .await;
            ids
        }
        None => deps
            .runtime(json!({ "op": "teardown", "workspaceId": workspace_id,
                "agents": true, "terminals": true }))
            .await
            .and_then(|r| r.get("agentIds").cloned())
            .and_then(|ids| serde_json::from_value(ids).ok())
            .unwrap_or_default(),
    }
}

/// `archivePersistedWorkspaceRecord`: archives an active record. True when it changed.
pub async fn archive_record(registry: &Registry, workspace_id: &str) -> std::io::Result<bool> {
    let at = crate::now_iso8601();
    registry
        .mutate_workspaces(|records| {
            match records
                .iter_mut()
                .find(|r| r.workspace_id == workspace_id && r.archived_at.is_none())
            {
                Some(record) => {
                    record.archived_at = Some(at.clone());
                    record.updated_at = at;
                    true
                }
                None => false,
            }
        })
        .await
}

async fn set_archiving(deps: &Deps, ids: &[String], on: bool) {
    let at = on.then(crate::now_iso8601);
    deps.registry
        .runtime(json!({ "op": "archiving", "workspaceIds": ids, "archivingAt": at }))
        .await;
}

/// `archiveByScope`.
pub async fn archive_by_scope(deps: &Deps, request: Request) -> ArchiveResult {
    let target = resolve_target(deps, &request.scope).await;
    let ids = target.workspace_ids.clone();
    if request.full {
        for id in &target.setup_ids {
            // A setup the front runs (`setup.rs`) stops here; Node stops its own.
            super::setup::stop(id).await;
            deps.runtime(json!({ "op": "teardown", "workspaceId": id, "stopSetup": true }))
                .await;
        }
    }
    if !ids.is_empty() {
        set_archiving(deps, &ids, true).await;
    }
    let result = archive_marked(deps, &request, &target).await;
    if !ids.is_empty() {
        set_archiving(deps, &ids, false).await;
    }
    result
}

async fn archive_marked(deps: &Deps, request: &Request, target: &Target) -> ArchiveResult {
    let cleanup = request.full && deps.cleanup_enabled();
    let home = deps.registry.home().to_path_buf();
    let written = if cleanup {
        write_bundles(deps, &home, &target.workspace_ids).await
    } else {
        Vec::new()
    };

    let mut result = ArchiveResult::default();
    for id in &target.workspace_ids {
        for agent in archive_contents(deps, id).await {
            if !result.archived_agent_ids.contains(&agent) {
                result.archived_agent_ids.push(agent);
            }
        }
        match archive_record(&deps.registry, id).await {
            Ok(_) => result.archived_workspace_ids.push(id.clone()),
            Err(error) => {
                tracing::warn!(workspace = %id, %error, "archive teardown failed; continuing")
            }
        }
    }
    if !result.archived_workspace_ids.is_empty() {
        deps.registry.notify_node().await;
    }

    // Purge the sessions a verified archive zip now holds.
    for (workspace_id, dir, agent_ids, attachments) in &written {
        if !result.archived_workspace_ids.contains(workspace_id) {
            continue;
        }
        for agent in agent_ids {
            match &deps.hub {
                Some(hub) => {
                    let _ = hub.purge_archived(agent);
                }
                None => {
                    deps.runtime(json!({ "op": "purge-session", "agentId": agent,
                        "requestId": request.request_id }))
                        .await;
                }
            }
        }
        for upload in archive_bundle::owned_upload_dirs(&home, attachments) {
            let _ = std::fs::remove_dir_all(upload);
        }
        if result.archive_dir.is_none() {
            result.archive_dir = Some(dir.clone());
        }
    }
    if result.archive_dir.is_none() {
        result.archive_dir = written.first().map(|w| w.1.clone());
    }

    let Some(backing) = &target.backing else {
        return result;
    };
    if let Some(main) = &backing.main_repo_root {
        deps.runtime(
            json!({ "op": "snapshot", "cwd": main, "reason": "archive-worktree",
            "wait": true }),
        )
        .await;
    }
    let mut remove_checkout = request.remove_checkout;
    if !remove_checkout && cleanup && backing.owned {
        match archive_disk::check_safe_to_remove(&backing.path).await {
            Ok(()) => remove_checkout = true,
            Err(reason) => {
                tracing::warn!(path = %backing.path, reason,
                    "archive cleanup kept the checkout: it holds work that isn't on a remote");
                result.checkout_kept_reason = Some(reason);
            }
        }
    }
    result.removed_directory = maybe_remove_directory(
        deps,
        backing,
        target,
        &result.archived_workspace_ids,
        remove_checkout,
    )
    .await;
    result.checkout_removed = result.removed_directory && remove_checkout;
    result
}

/// (workspaceId, dir, agent ids, attachments) per written bundle: the sessions it holds in
/// full, and the uploads nothing else needs.
type WrittenBundle = (String, String, Vec<String>, Vec<Value>);

async fn write_bundles(deps: &Deps, home: &Path, ids: &[String]) -> Vec<WrittenBundle> {
    let mut written = Vec::new();
    for id in ids {
        // Node answers for its own agents, and purges what it hands over.
        let mut agents: Vec<(Value, History)> = match &deps.hub {
            Some(hub) => hub.workspace_archive_histories(id).await,
            None => deps
                .runtime(json!({ "op": "archive-agents", "workspaceId": id }))
                .await
                .and_then(|r| r.get("agents").and_then(Value::as_array).cloned())
                .unwrap_or_default()
                .into_iter()
                .map(|agent| (agent, History::Complete))
                .collect(),
        };
        if agents.is_empty() {
            continue;
        }
        // A re-archive must not lose a chat whose history didn't load this time.
        let previous = archive_bundle::read_bundle(home, id);
        for (agent, history) in &mut agents {
            let rows = agent["timeline"].as_array().map_or(0, Vec::len);
            if rows > 0 && *history == History::Complete {
                continue;
            }
            let earlier = previous.as_ref().and_then(|p| {
                p["agents"]
                    .as_array()?
                    .iter()
                    .find(|a| a["record"]["id"] == agent["record"]["id"])
                    .map(|a| a["timeline"].clone())
            });
            if let Some(earlier) = earlier.filter(|e| e.as_array().map_or(0, Vec::len) > rows) {
                agent["timeline"] = earlier;
            }
        }
        let workspace = deps
            .registry
            .workspaces()
            .into_iter()
            .find(|w| &w.workspace_id == id)
            .map_or(
                Value::Null,
                |w| json!({ "cwd": w.cwd, "branch": w.branch, "title": w.display_name }),
            );
        // A session whose history was not read keeps its record: the bundle has no copy of it.
        let mut agent_ids = Vec::new();
        let mut kept = false;
        for (agent, history) in &agents {
            let agent = agent["record"]["id"].as_str().unwrap_or_default();
            if *history == History::Complete {
                agent_ids.push(agent.to_owned());
            } else {
                tracing::warn!(workspace = %id, agent, ?history,
                    "archive could not read this chat's history; its record stays");
                kept = true;
            }
        }
        let agents: Vec<Value> = agents.into_iter().map(|(agent, _)| agent).collect();
        let bundle = json!({
            "version": 1, "workspaceId": id, "archivedAt": crate::now_iso8601(),
            "workspace": workspace, "agents": agents,
        });
        let home = home.to_path_buf();
        match tokio::task::spawn_blocking(move || archive_bundle::write_bundle(&home, &bundle))
            .await
        {
            Ok(Ok(w)) => written.push((
                id.clone(),
                w.dir.display().to_string(),
                agent_ids,
                // A session that stays still points at its uploads.
                if kept { Vec::new() } else { w.attachments },
            )),
            Ok(Err(error)) => {
                tracing::warn!(workspace = %id, %error, "failed to write archive bundle; continuing")
            }
            Err(error) => {
                tracing::warn!(workspace = %id, %error, "failed to write archive bundle; continuing")
            }
        }
    }
    written
}

/// `maybeRemoveDirectory`.
async fn maybe_remove_directory(
    deps: &Deps,
    backing: &Backing,
    target: &Target,
    archived: &[String],
    remove_checkout: bool,
) -> bool {
    if !backing.owned {
        return false;
    }
    let mut cwds: Vec<String> = Vec::new();
    for (id, cwd) in &target.teardown {
        if id.as_ref().is_none_or(|id| archived.contains(id))
            && !cwds.iter().any(|c| same_path_real(c, cwd))
        {
            cwds.push(cwd.clone());
        }
    }
    for cwd in &cwds {
        if let Err(error) =
            archive_disk::run_teardown(&backing.path, cwd, backing.main_repo_root.as_deref()).await
        {
            tracing::warn!(path = %backing.path, %error,
                "worktree teardown failed during archive; workspace already archived");
            return false;
        }
    }
    if used_by_active(deps, &backing.path, archived).await {
        return false;
    }
    if let Some(id) = archived.first() {
        if let Err(error) = archive_disk::snapshot_worktree(&backing.path, id).await {
            tracing::warn!(path = %backing.path, %error, "archive snapshot failed");
        }
    }
    let outcome = if remove_checkout {
        archive_disk::delete_worktree(
            backing.main_repo_root.as_deref(),
            &backing.path,
            backing.worktrees_root.as_deref(),
            &deps.ctx,
            &[],
        )
        .await
    } else {
        archive_disk::prune_build_output(&backing.path).await;
        Ok(())
    };
    match outcome {
        Ok(()) => {
            deps.runtime(json!({ "op": "invalidate", "cwd": backing.path }))
                .await;
            true
        }
        Err(error) => {
            tracing::warn!(path = %backing.path, %error,
                "build output prune failed during archive; workspace already archived");
            false
        }
    }
}

/// `resolveWorkspaceIdAtPath`: a worktree-kind active record at the path, else
/// `resolveWorkspaceIdForPath` (exact cwd, then the deepest active record containing it,
/// never the user's home).
fn workspace_id_at_path(registry: &Registry, path: &str) -> Option<String> {
    if let Some(w) = active(registry)
        .iter()
        .find(|w| w.kind == WorkspaceKind::Worktree && same_path_real(&w.cwd, path))
    {
        return Some(w.workspace_id.clone());
    }
    let records = registry.workspaces();
    let target = resolve(path);
    if let Some(w) = records.iter().find(|w| resolve(&w.cwd) == target) {
        return Some(w.workspace_id.clone());
    }
    let home = std::env::var("HOME").map(|h| resolve(&h)).ok();
    records
        .iter()
        .filter(|w| w.archived_at.is_none())
        .map(|w| (w, resolve(&w.cwd)))
        .filter(|(_, cwd)| Some(cwd) != home.as_ref())
        .filter(|(_, cwd)| std::path::Path::new(&target).starts_with(cwd))
        .max_by_key(|(_, cwd)| cwd.len())
        .map(|(w, _)| w.workspace_id.clone())
}

pub fn claims(message: &Value) -> bool {
    if super::registry::global().is_none() || !has_str(message, "requestId") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("frogg_worktree_archive_request") => [
            "worktreePath",
            "repoRoot",
            "branchName",
            "workspaceId",
            "scope",
            "worktreeSlug",
        ]
        .iter()
        .all(|k| message.get(*k).is_none_or(|v| v.is_null() || v.is_string())),
        Some("archive_workspace_request") => has_str(message, "workspaceId"),
        _ => false,
    }
}

pub async fn handle(message: &Value, deps: Deps) -> Option<Outcome> {
    let request_id = message.get("requestId")?.as_str()?.to_string();
    match message.get("type")?.as_str()? {
        "archive_workspace_request" => {
            let workspace_id = message.get("workspaceId")?.as_str()?.to_string();
            Some(archive_workspace(&deps, &workspace_id, &request_id).await)
        }
        "frogg_worktree_archive_request" => {
            let payload = match worktree_archive(&deps, message, &request_id).await {
                Ok(Ok(removed)) => json!({ "success": true, "removedAgents": removed,
                    "error": null, "requestId": request_id }),
                Ok(Err(message)) => json!({ "success": false, "removedAgents": [],
                    "error": { "code": "NOT_ALLOWED", "message": message },
                    "requestId": request_id }),
                Err(error) => json!({ "success": false, "removedAgents": [],
                    "error": git::checkout_error(&error), "requestId": request_id }),
            };
            Some(Outcome::reply("frogg_worktree_archive_response", payload))
        }
        _ => None,
    }
}

async fn archive_workspace(deps: &Deps, workspace_id: &str, request_id: &str) -> Outcome {
    if let Err(error) = crate::store::registry::ensure_readable(deps.registry.home()) {
        return Outcome::reply(
            "archive_workspace_response",
            json!({ "requestId": request_id, "workspaceId": workspace_id, "archivedAt": null,
                "error": error.to_string() }),
        );
    }
    let exists = deps
        .registry
        .workspaces()
        .iter()
        .any(|w| w.workspace_id == workspace_id);
    if !exists {
        return Outcome::reply(
            "archive_workspace_response",
            json!({ "requestId": request_id, "workspaceId": workspace_id, "archivedAt": null,
                "error": format!("Workspace not found: {workspace_id}") }),
        );
    }
    let result = archive_by_scope(
        deps,
        Request {
            scope: Scope::Workspace(workspace_id.to_string()),
            request_id: request_id.to_string(),
            remove_checkout: false,
            full: true,
        },
    )
    .await;
    let archived_at = deps
        .registry
        .workspaces()
        .into_iter()
        .find(|w| w.workspace_id == workspace_id)
        .and_then(|w| w.archived_at)
        .unwrap_or_else(crate::now_iso8601);
    let mut payload = json!({ "requestId": request_id, "workspaceId": workspace_id,
        "archivedAt": archived_at });
    if let Some(reason) = result.checkout_kept_reason {
        payload["checkoutKept"] = json!(reason);
    }
    if let Some(dir) = &result.archive_dir {
        payload["archiveDir"] = json!(dir);
    }
    payload["checkoutRemoved"] = json!(result.checkout_removed);
    payload["error"] = Value::Null;
    Outcome::reply("archive_workspace_response", payload)
}

/// `archiveCommand`: Ok(Err(msg)) is a NOT_ALLOWED refusal.
async fn worktree_archive(
    deps: &Deps,
    message: &Value,
    request_id: &str,
) -> anyhow::Result<Result<Vec<String>, String>> {
    let s = |k: &str| message.get(k).and_then(Value::as_str).map(str::to_owned);
    let repo_root = s("repoRoot");
    let target = if let Some(path) = s("worktreePath") {
        path
    } else if let Some(slug) = s("worktreeSlug") {
        let repo = repo_root
            .clone()
            .ok_or_else(|| anyhow::anyhow!("repoRoot is required when worktreeSlug is supplied"))?;
        let hash = super::worktrees::project_hash(&repo).await;
        deps.ctx
            .worktrees_root
            .join(hash)
            .join(slug)
            .display()
            .to_string()
    } else if let (Some(repo), Some(branch)) = (&repo_root, s("branchName")) {
        let out = git::run(repo, &["worktree", "list", "--porcelain"], git::READ).await?;
        git::parse_worktree_list(&out.stdout)
            .into_iter()
            .find(|w| {
                w.branch_ref
                    .as_deref()
                    .map(|r| r.strip_prefix("refs/heads/").unwrap_or(r))
                    == Some(branch.as_str())
            })
            .map(|w| w.path)
            .ok_or_else(|| anyhow::anyhow!("Worktree not found for branch {branch}"))?
    } else {
        anyhow::bail!("worktreePath, worktreeSlug, or repoRoot+branchName is required");
    };
    let request = |scope| Request {
        scope,
        request_id: request_id.to_string(),
        remove_checkout: false,
        full: false,
    };
    if s("scope").as_deref() == Some("worktree") {
        if !archive_disk::ownership(&target, &deps.ctx).await.allowed {
            return Ok(Err("Worktree was not created by this app".into()));
        }
        let result = archive_by_scope(deps, request(Scope::Worktree(target))).await;
        return Ok(Ok(result.archived_agent_ids));
    }
    let Some(workspace_id) =
        s("workspaceId").or_else(|| workspace_id_at_path(&deps.registry, &target))
    else {
        tracing::warn!(path = %target, "could not resolve workspace for archive; skipping");
        return Ok(Ok(Vec::new()));
    };
    let result = archive_by_scope(deps, request(Scope::Workspace(workspace_id))).await;
    Ok(Ok(result.archived_agent_ids))
}

/// `archiveAutoCreatedWorktree`: a one-turn agent's worktree, checkout removed.
/// `created` is the `CreateFroggWorktreeWorkflowResult` Node handed the agent.
pub async fn archive_created_worktree(deps: &Deps, created: &Value) -> anyhow::Result<()> {
    let path = created
        .pointer("/worktree/worktreePath")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("created worktree has no path"))?;
    let workspace_id = created
        .pointer("/workspace/workspaceId")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("created worktree has no workspace"))?;
    if !archive_disk::ownership(path, &deps.ctx).await.allowed {
        anyhow::bail!("Auto-created worktree is not an owned worktree");
    }
    archive_by_scope(
        deps,
        Request {
            scope: Scope::Workspace(workspace_id.to_string()),
            request_id: uuid::Uuid::new_v4().to_string(),
            remove_checkout: true,
            full: false,
        },
    )
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::{payload, sh, temp_dir, temp_repo};

    fn record(id: &str, cwd: &str, kind: &str, extra: Value) -> Value {
        let mut r = json!({"workspaceId":id,"projectId":"p","cwd":cwd,"kind":kind,
            "displayName":id,"createdAt":"2026-01-01T00:00:00.000Z",
            "updatedAt":"2026-01-01T00:00:00.000Z","archivedAt":null});
        for (k, v) in extra.as_object().unwrap() {
            r[k] = v.clone();
        }
        r
    }

    fn seed(home: &Path, records: Vec<Value>) -> Arc<Registry> {
        let path = crate::store::Layout::new(home).workspaces_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, Value::Array(records).to_string()).unwrap();
        Arc::new(Registry::new(home, None))
    }

    fn deps(home: &Path, registry: Arc<Registry>) -> Deps {
        Deps {
            registry,
            ctx: Ctx::for_home(home.to_path_buf()),
            hub: None,
            conn: None,
        }
    }

    #[tokio::test]
    async fn archiving_one_of_two_same_cwd_workspaces_spares_the_sibling() {
        let home = temp_dir();
        let dir = temp_dir();
        let cwd = dir.display().to_string();
        let registry = seed(
            &home,
            vec![
                record("a", &cwd, "directory", json!({})),
                record("b", &cwd, "directory", json!({})),
            ],
        );
        let deps = deps(&home, registry.clone());
        let msg = json!({"type":"archive_workspace_request","workspaceId":"a","requestId":"r"});
        let out = handle(&msg, deps).await.unwrap();
        assert_eq!(payload(&out)["error"], Value::Null);
        assert_eq!(payload(&out)["checkoutRemoved"], false);
        let records = registry.workspaces();
        assert!(records[0].archived_at.is_some());
        assert!(records[1].archived_at.is_none());
        assert!(dir.exists());
        let missing =
            json!({"type":"archive_workspace_request","workspaceId":"zz","requestId":"r"});
        let out = handle(&missing, self::deps(&home, registry)).await.unwrap();
        assert_eq!(payload(&out)["error"], "Workspace not found: zz");
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn the_last_reference_to_an_owned_worktree_is_pruned_or_removed() {
        let home = temp_dir();
        let repo = temp_repo();
        let wt = home.join("worktrees/abcd1234/feat");
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        let wt_str = wt.display().to_string();
        sh(&repo, &["worktree", "add", "-q", "-b", "feat", &wt_str]);
        std::fs::write(wt.join(".gitignore"), "node_modules/\n").unwrap();
        std::fs::create_dir_all(wt.join("node_modules/x")).unwrap();
        let repo_str = repo.display().to_string();
        let registry = seed(
            &home,
            vec![record(
                "w",
                &wt_str,
                "worktree",
                json!({"worktreeRoot": wt_str, "isFroggOwnedWorktree": true,
                    "mainRepoRoot": repo_str}),
            )],
        );
        let d = deps(&home, registry.clone());
        // Plain worktree archive (no cleanup): keep the checkout, prune build output.
        let msg = json!({"type":"frogg_worktree_archive_request","worktreePath":wt_str,
            "requestId":"r"});
        let out = handle(&msg, d.clone()).await.unwrap();
        assert_eq!(payload(&out)["success"], true);
        assert!(wt.join(".gitignore").exists());
        assert!(!wt.join("node_modules").exists());
        // The snapshot kept the uncommitted .gitignore.
        sh(&repo, &["rev-parse", "--verify", "refs/frogg/archive/w"]);

        // Auto-archive of a created worktree removes the checkout.
        registry
            .mutate_workspaces(|r| r[0].archived_at = None)
            .await
            .unwrap();
        let created = json!({"worktree":{"worktreePath":wt_str},"workspace":{"workspaceId":"w"}});
        archive_created_worktree(&d, &created).await.unwrap();
        assert!(!wt.exists());
        assert!(registry.workspaces()[0].archived_at.is_some());
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(repo.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn worktree_scope_refuses_unowned_paths() {
        let home = temp_dir();
        let dir = temp_dir();
        let registry = seed(&home, vec![]);
        let msg = json!({"type":"frogg_worktree_archive_request","scope":"worktree",
            "worktreePath": dir.display().to_string(), "requestId":"r"});
        let out = handle(&msg, deps(&home, registry)).await.unwrap();
        assert_eq!(payload(&out)["error"]["code"], "NOT_ALLOWED");
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_chat_whose_history_cannot_be_read_keeps_its_record() {
        use std::sync::atomic::Ordering::SeqCst;
        let home = temp_dir();
        let cwd = home.display().to_string();
        let registry = seed(&home, vec![record("w", &cwd, "directory", json!({}))]);
        let extra = json!({ "workspaceId": "w" });
        let (provider, hub, id) = crate::agents::tests::restarted_slow_agent(&home, extra).await;
        let deps = |hub: &Arc<crate::agents::Hub>| Deps {
            hub: Some(hub.clone()),
            ..deps(&home, registry.clone())
        };
        let restart = || crate::agents::Hub::load_with(&home, vec![provider.clone()]);
        let bundled = || {
            let bundle = archive_bundle::read_bundle(&home, "w").unwrap();
            bundle["agents"][0]["timeline"].as_array().unwrap().len()
        };
        let msg = json!({"type":"archive_workspace_request","workspaceId":"w","requestId":"r"});
        let reopen = |r: &mut Vec<crate::store::registry::WorkspaceRecord>| r[0].archived_at = None;
        let held = |hub: &crate::agents::Hub| !hub.workspace_agent_ids("w").is_empty();

        // The provider fails, then says it has nothing: either way the record stays.
        provider.failing.store(true, SeqCst);
        handle(&msg, deps(&hub)).await.unwrap();
        assert!(registry.workspaces()[0].archived_at.is_some());
        assert_eq!(bundled(), 0);
        assert!(held(&hub) && held(&restart()));
        provider.failing.store(false, SeqCst);
        let stored = std::mem::take(&mut *provider.stored.lock().unwrap());
        registry.mutate_workspaces(reopen).await.unwrap();
        let hub = restart();
        handle(&msg, deps(&hub)).await.unwrap();
        assert!(held(&hub));

        // Never opened since the restart, but readable: archived whole, then purged.
        *provider.stored.lock().unwrap() = stored;
        registry.mutate_workspaces(reopen).await.unwrap();
        let hub = restart();
        handle(&msg, deps(&hub)).await.unwrap();
        assert!(bundled() > 0, "{id}");
        assert!(!held(&hub) && !held(&restart()));
        std::fs::remove_dir_all(home).unwrap();
    }
}
