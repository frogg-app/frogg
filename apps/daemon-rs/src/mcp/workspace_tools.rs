//! The workspace tools over the front's registry (`FROGG_RS_NATIVE_WORKSPACES=1`,
//! `frogg-tools.ts`): create_workspace, list_workspaces, archive_workspace and
//! rename_workspace. Writes go through the registry's single writer, then Node
//! reloads and publishes the workspace updates, as after the session RPCs.
//!
//! As in `tools.rs`, a call returns None when this module cannot answer exactly as Node
//! would: arguments zod rejects, or a change-request checkout on an unknown forge.

use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::{caller_place, scoped_cwd, Args, NodeHost, Outcome, Services};
use crate::store::registry::{WorkspaceKind, WorkspaceRecord};
use crate::workspaces::registry::Registry;
use crate::workspaces::{archive, create, forge, git, provision, worktree_create};

pub(super) async fn call(
    services: &Services,
    node: &NodeHost<'_>,
    caller: Option<&str>,
    name: &str,
    args: &Map<String, Value>,
) -> Option<Outcome> {
    let registry = crate::workspaces::registry::global()?;
    match name {
        "list_workspaces" => {
            let workspaces: Vec<Value> = registry
                .workspaces()
                .iter()
                .filter(|w| w.archived_at.is_none())
                .map(summary)
                .collect();
            Some(Outcome::Ok(json!({ "workspaces": workspaces })))
        }
        "archive_workspace" => {
            let id = Args(args).required_string("workspaceId")?;
            if id.is_empty() {
                return None;
            }
            Some(archive_workspace(services, &registry, id).await)
        }
        "rename_workspace" => rename(services, node, caller, &registry, args).await,
        "create_workspace" => create_workspace(services, node, caller, &registry, args).await,
        _ => None,
    }
}

/// `toWorkspaceAutomationSummary`.
fn summary(workspace: &WorkspaceRecord) -> Value {
    let kind = serde_json::to_value(&workspace.kind).unwrap_or(Value::Null);
    let mut out = json!({
        "workspaceId": workspace.workspace_id,
        "projectId": workspace.project_id,
        "cwd": workspace.cwd,
        "isolation": if workspace.kind == WorkspaceKind::Worktree { "worktree" } else { "local" },
        "kind": kind,
    });
    if let Some(title) = &workspace.title {
        out["title"] = json!(title);
    }
    out
}

/// `requireActiveWorkspaceForArchive` then `archiveByScope` with the tool host's
/// dependencies (no archive bundles, no setup stop).
async fn archive_workspace(services: &Services, registry: &Arc<Registry>, id: &str) -> Outcome {
    let active = registry
        .workspaces()
        .iter()
        .any(|w| w.workspace_id == id && w.archived_at.is_none());
    if !active {
        return Outcome::Err(format!("Workspace not found: {id}"));
    }
    let deps = archive::Deps {
        registry: registry.clone(),
        ctx: git::Ctx::load(),
        hub: services.agents.clone(),
        conn: None,
    };
    let result = archive::archive_by_scope(
        &deps,
        archive::Request {
            scope: archive::Scope::Workspace(id.to_string()),
            request_id: "mcp:archive_workspace".into(),
            remove_checkout: false,
            full: false,
        },
    )
    .await;
    Outcome::Ok(json!({
        "workspaceId": id,
        "archivedAgentIds": result.archived_agent_ids,
        "removedDirectory": result.removed_directory,
    }))
}

/// A zod `z.string().trim().min(1).optional()`: Some(None) when absent, None when zod
/// would reject it.
fn trimmed(args: &Args<'_>, key: &str) -> Option<Option<String>> {
    match args.string(key)? {
        None => Some(None),
        Some(s) => {
            let s = s.trim();
            (!s.is_empty()).then(|| Some(s.to_string()))
        }
    }
}

async fn rename(
    services: &Services,
    node: &NodeHost<'_>,
    caller: Option<&str>,
    registry: &Arc<Registry>,
    args: &Map<String, Value>,
) -> Option<Outcome> {
    let a = Args(args);
    let requested = trimmed(&a, "workspaceId")?;
    let title = trimmed(&a, "title")??;
    // `resolveWorkspaceIdForRename`.
    let id = match (requested, caller) {
        (Some(id), _) => id,
        (None, Some(caller)) => match caller_place(services, node, caller).await? {
            Some((_, Some(workspace))) => workspace,
            _ => {
                return Some(Outcome::Err(format!(
                    "Caller agent {caller} has no current workspace"
                )))
            }
        },
        (None, None) => {
            return Some(Outcome::Err(
                "workspaceId is required outside an agent-scoped session".into(),
            ))
        }
    };
    let updated_at = crate::now_iso8601();
    let next = title.clone();
    let result = registry
        .mutate_workspaces(|records| {
            let record = records.iter_mut().find(|r| r.workspace_id == id)?;
            if record.archived_at.is_some() {
                return Some(false);
            }
            record.title = Some(next);
            record.updated_at = updated_at;
            Some(true)
        })
        .await;
    Some(match result {
        Ok(Some(true)) => {
            registry.notify_node().await;
            Outcome::Ok(json!({ "success": true, "workspaceId": id, "title": title }))
        }
        Ok(Some(false)) => Outcome::Err(format!("Workspace {id} is archived")),
        Ok(None) => Outcome::Err(format!("Workspace {id} not found")),
        Err(e) => Outcome::Err(e.to_string()),
    })
}

async fn create_workspace(
    services: &Services,
    node: &NodeHost<'_>,
    caller: Option<&str>,
    registry: &Arc<Registry>,
    args: &Map<String, Value>,
) -> Option<Outcome> {
    let a = Args(args);
    let isolation = a.required_string("isolation")?;
    let path = a.string("path")?;
    let project_id = a.string("projectId")?.filter(|id| !id.is_empty());
    let title = trimmed(&a, "title")?;
    let mode = a.string("mode")?;
    if mode.is_some_and(|m| !["branch-off", "checkout-branch", "checkout-pr"].contains(&m)) {
        return None;
    }
    let worktree_slug = trimmed(&a, "worktreeSlug")?;
    let branch_name = trimmed(&a, "branchName")?;
    let base_branch = trimmed(&a, "baseBranch")?;
    let branch = trimmed(&a, "branch")?;
    let pr_number = match args.get("prNumber") {
        None => None,
        Some(v) => Some(v.as_u64().filter(|n| *n > 0)?),
    };
    let forge = trimmed(&a, "forge")?;
    let ctx = git::Ctx::load();

    if isolation == "local" {
        let cwd = match scoped_cwd(services, node, caller, path).await? {
            Ok((cwd, _)) => cwd,
            Err(e) => return Some(Outcome::Err(e)),
        };
        if mode.is_some()
            || worktree_slug.is_some()
            || branch_name.is_some()
            || base_branch.is_some()
            || branch.is_some()
            || pr_number.is_some()
            || forge.is_some()
        {
            return Some(Outcome::Err(
                "Worktree options require isolation worktree".into(),
            ));
        }
        return Some(
            match provision::create_for_directory(registry, &ctx, &cwd, title, project_id, false)
                .await
            {
                Ok((workspace, reused)) => {
                    if !reused {
                        registry.notify_node_created(&[]).await;
                    }
                    Outcome::Ok(summary(&workspace))
                }
                Err(e) => Outcome::Err(e.message),
            },
        );
    }
    if isolation != "worktree" {
        return None;
    }
    let cwd = if path.is_some() || project_id.is_none() {
        match scoped_cwd(services, node, caller, path).await? {
            Ok((cwd, _)) => cwd,
            Err(e) => return Some(Outcome::Err(e)),
        }
    } else {
        // `resolveWorktreeSourceCwd({ projectId })`.
        let id = project_id?;
        let project = registry
            .projects()
            .into_iter()
            .find(|p| p.project_id == id && p.archived_at.is_none());
        match project {
            Some(project) => project.root_path,
            None => return Some(Outcome::Err(format!("Project not found: {id}"))),
        }
    };
    // `resolveWorkspaceWorktreeTarget`.
    let absent = |options: &[bool], message: &str| -> Result<(), String> {
        if options.iter().any(|o| *o) {
            Err(message.to_string())
        } else {
            Ok(())
        }
    };
    let mut request = worktree_create::Request {
        cwd: git::expand_tilde(&cwd),
        worktree_slug: worktree_slug.clone(),
        ..Default::default()
    };
    let target = match mode.unwrap_or("branch-off") {
        "branch-off" => absent(
            &[branch.is_some(), pr_number.is_some(), forge.is_some()],
            "branch, prNumber, and forge require a checkout mode",
        )
        .map(|()| {
            request.action = Some("branch-off".into());
            request.branch_name = branch_name.clone();
            request.ref_name = base_branch.clone();
        }),
        "checkout-branch" => match &branch {
            None => Err("branch is required for checkout-branch mode".into()),
            Some(b) => absent(
                &[
                    branch_name.is_some(),
                    base_branch.is_some(),
                    pr_number.is_some(),
                    forge.is_some(),
                ],
                "branchName, baseBranch, prNumber, and forge are not valid for checkout-branch mode",
            )
            .map(|()| {
                request.action = Some("checkout".into());
                request.ref_name = Some(b.clone());
            }),
        },
        _ => match pr_number {
            None => Err("prNumber is required for checkout-pr mode".into()),
            Some(number) => absent(
                &[branch_name.is_some(), base_branch.is_some(), branch.is_some()],
                "branchName, baseBranch, and branch are not valid for checkout-pr mode",
            )
            .map(|()| {
                let mut source = json!({ "kind": "change_request", "number": number });
                if let Some(forge) = &forge {
                    source["forge"] = json!(forge);
                }
                request.action = Some("checkout".into());
                request.checkout_source = Some(source);
            }),
        },
    };
    if let Err(e) = target {
        return Some(Outcome::Err(e));
    }
    // Only change requests on a known forge are native.
    let claim = json!({ "checkoutSource": request.checkout_source });
    if !worktree_create::claimable(&claim, Some(&request.cwd)) {
        if !node.absent() {
            return None;
        }
        // The host may only need its first probe.
        forge::resolve::resolve(std::path::Path::new(&request.cwd)).await;
        if !worktree_create::claimable(&claim, Some(&request.cwd)) {
            return Some(Outcome::Err(format!(
                "No supported forge remote is configured for {}",
                request.cwd
            )));
        }
    }
    let input = create::WorktreeInput {
        request,
        project_id: project_id.map(str::to_owned),
        title,
        first_agent_context: None,
    };
    Some(
        match create::create_worktree_workspace(&input, registry, &ctx).await {
            Ok(made) => {
                registry.notify_node_created(&[]).await;
                create::spawn_setup(
                    registry.clone(),
                    create::setup_job(&made),
                    None,
                    String::new(),
                );
                Outcome::Ok(summary(&made.workspace))
            }
            Err(e) => Outcome::Err(e.message().to_string()),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_follow_to_workspace_automation_summary() {
        let record: WorkspaceRecord = serde_json::from_value(json!({
            "workspaceId": "w1", "projectId": "p1", "cwd": "/r", "kind": "worktree",
            "displayName": "r", "createdAt": "t", "updatedAt": "t", "archivedAt": null,
        }))
        .unwrap();
        assert_eq!(
            summary(&record),
            json!({ "workspaceId": "w1", "projectId": "p1", "cwd": "/r",
                "isolation": "worktree", "kind": "worktree" })
        );
        let mut local = record.clone();
        local.kind = WorkspaceKind::LocalCheckout;
        local.title = Some("T".into());
        assert_eq!(summary(&local)["isolation"], json!("local"));
        assert_eq!(summary(&local)["kind"], json!("local_checkout"));
        assert_eq!(summary(&local)["title"], json!("T"));
    }
}
