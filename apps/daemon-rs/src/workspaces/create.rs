//! `create_frogg_worktree_request`, `workspace.create.request` (directory, chat and
//! worktree sources) and `workspace_setup_status_request`, ported from
//! `worktree-session.ts` (`handleCreateFroggWorktreeRequest`,
//! `createFroggWorktreeWorkflow`), `frogg-worktree-service.ts`
//! (`createFroggWorktree`) and session.ts's `handleWorkspaceCreate*`.
//!
//! The front does the git work, writes the registry and runs setup. Node still
//! builds workspace descriptors and fans out `workspace_update`s, so after the
//! registry write the front asks Node for the new workspace's descriptor
//! (`Registry::runtime`, op `describe-created`), as the TS handler calls
//! `describeCreatedWorktreeWorkspace` / `describeWorkspaceRecord`.

use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};

use super::git::{self, Ctx};
use super::provision::{self, ProvisionError};
use super::registry::Registry;
use super::setup::{self, Push};
use super::worktree_create::{self, Source, WireError};
use super::{envelope, has_str, Outcome};
use crate::store::registry::WorkspaceRecord;

pub fn claims(message: &Value) -> bool {
    if super::registry::global().is_none() || !has_str(message, "requestId") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("create_frogg_worktree_request") => {
            has_str(message, "cwd")
                && worktree_create::claimable(message, message.get("cwd").and_then(Value::as_str))
        }
        Some("workspace.create.request") => {
            let Some(source) = message.get("source") else {
                return false;
            };
            match source.get("kind").and_then(Value::as_str) {
                Some("directory") => has_str(source, "path"),
                Some("chat") => true,
                Some("worktree") => {
                    let cwd = source
                        .get("cwd")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| {
                            let id = source.get("projectId")?.as_str()?;
                            super::registry::global()?
                                .projects()
                                .into_iter()
                                .find(|p| p.project_id == id)
                                .map(|p| p.root_path)
                        });
                    worktree_create::claimable(source, cwd.as_deref())
                }
                _ => false,
            }
        }
        // Workspaces this front set up; Node keeps the snapshots of its own runs.
        // With no Node linked, answer `snapshot: null` for any id, as Node does.
        Some("workspace_setup_status_request") => message
            .get("workspaceId")
            .and_then(Value::as_str)
            .is_some_and(|id| {
                setup::snapshot(id).is_some()
                    || super::registry::global().is_some_and(|r| !r.has_node())
            }),
        _ => false,
    }
}

/// What the handlers need from the connection.
pub struct Conn {
    pub push: Push,
    /// This connection's id on the session channel.
    pub id: String,
    pub hub: Option<Arc<crate::agents::Hub>>,
    /// The connection's focused agent at request time, for workspace auto-naming.
    pub focus: Option<String>,
}

pub async fn handle(message: &Value, conn: Conn) -> Option<Outcome> {
    let registry = super::registry::global()?;
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let ctx = Ctx::load();
    match message.get("type")?.as_str()? {
        "workspace_setup_status_request" => {
            let workspace_id = message.get("workspaceId")?.as_str()?;
            Some(Outcome {
                reply: setup::status_reply(&request_id, workspace_id),
                refresh: Vec::new(),
                publish: false,
                after: Vec::new(),
            })
        }
        "create_frogg_worktree_request" => {
            Some(create_frogg_worktree(message, &request_id, &registry, &ctx, conn).await)
        }
        "workspace.create.request" => {
            Some(workspace_create(message, &request_id, &registry, &ctx, conn).await)
        }
        _ => None,
    }
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

/// `resolveFirstAgentPromptTitle`: the prompt's first content line, at most 60 chars.
pub fn prompt_title(first_agent_context: Option<&Value>) -> Option<String> {
    let prompt = first_agent_context?.get("prompt")?.as_str()?.trim();
    let line = prompt.lines().map(str::trim).find(|l| !l.is_empty())?;
    let normalized = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let clamped: String = normalized.chars().take(60).collect();
    let clamped = clamped.trim().to_string();
    (!clamped.is_empty()).then_some(clamped)
}

/// What a worktree-backed create asks for.
pub struct WorktreeInput {
    pub request: worktree_create::Request,
    pub project_id: Option<String>,
    pub title: Option<String>,
    pub first_agent_context: Option<Value>,
}

/// A created worktree workspace (`CreateFroggWorktreeResult`).
pub struct CreatedWorktree {
    pub workspace: WorkspaceRecord,
    pub created: worktree_create::Created,
}

pub enum CreateError {
    Wire(WireError),
    Provision(ProvisionError),
}

impl CreateError {
    pub fn message(&self) -> &str {
        match self {
            CreateError::Wire(e) => &e.message,
            CreateError::Provision(e) => &e.message,
        }
    }
    /// `create_frogg_worktree_response.errorCode` (`toWorktreeWireError`).
    pub fn wire_code(&self) -> &'static str {
        match self {
            CreateError::Wire(e) => e.code,
            CreateError::Provision(_) => "unknown",
        }
    }
    /// `workspace.create.response.errorCode` (only provisioning errors carry one).
    pub fn provision_code(&self) -> Option<&'static str> {
        match self {
            CreateError::Provision(e) => e.code,
            CreateError::Wire(_) => None,
        }
    }
}

impl From<WireError> for CreateError {
    fn from(e: WireError) -> Self {
        Self::Wire(e)
    }
}
impl From<ProvisionError> for CreateError {
    fn from(e: ProvisionError) -> Self {
        Self::Provision(e)
    }
}

/// `createFroggWorktree`: the worktree, its workspace record, rollback on failure.
pub async fn create_worktree_workspace(
    input: &WorktreeInput,
    registry: &Registry,
    ctx: &Ctx,
) -> Result<CreatedWorktree, CreateError> {
    // planWorkspaceCwdForWorktree
    let input_cwd = provision::resolve(&git::expand_tilde(&input.request.cwd));
    let source_root = git::worktree_root(&input_cwd)
        .await
        .unwrap_or_else(|| input_cwd.clone());
    let real = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| Path::new(p).to_path_buf());
    let relative = real(&input_cwd)
        .strip_prefix(real(&source_root))
        .map(Path::to_path_buf)
        .map_err(|_| {
            WireError::unknown(format!(
                "Workspace cwd is outside its source worktree: {input_cwd}"
            ))
        })?;
    let mut request = input.request.clone();
    request.cwd = input_cwd.clone();
    let created = worktree_create::create(&request, ctx).await?;
    let result = async {
        if matches!(created.source, Source::BranchOff { .. }) {
            worktree_create::mark_auto_name_pending(
                Path::new(&created.worktree_path),
                &created.branch_name,
            )
            .map_err(|e| WireError::unknown(e.to_string()))?;
        }
        let workspace_cwd = Path::new(&created.worktree_path).join(&relative);
        let workspace_cwd = provision::resolve(&workspace_cwd.display().to_string());
        if !Path::new(&workspace_cwd).is_dir() {
            return Err(CreateError::from(WireError::unknown(format!(
                "Selected project directory is missing from the worktree: {workspace_cwd}"
            ))));
        }
        worktree_create::seed_config(&input_cwd, &workspace_cwd);
        let title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .or_else(|| prompt_title(input.first_agent_context.as_ref()));
        let workspace = provision::create_for_worktree(
            registry,
            ctx,
            provision::WorktreeWorkspace {
                source_cwd: &input_cwd,
                project_id: input.project_id.as_deref(),
                repo_root: &created.repo_root,
                cwd: &workspace_cwd,
                worktree_root: &created.worktree_path,
                branch: Some(created.branch_name.clone()).filter(|b| !b.is_empty()),
                base_branch: created.source.base_branch(),
                title,
            },
        )
        .await?;
        Ok(workspace)
    }
    .await;
    match result {
        Ok(workspace) => Ok(CreatedWorktree { workspace, created }),
        Err(error) => {
            worktree_create::rollback(&created.repo_root, &created.worktree_path).await;
            Err(error)
        }
    }
}

/// Node's descriptor for a new workspace, and whether the connection's session
/// subscribed to workspace updates (else the causal update goes out by hand).
pub async fn describe(
    registry: &Registry,
    conn: &str,
    workspace: &WorkspaceRecord,
    worktree: Option<&worktree_create::Created>,
    auto_name: Option<(&str, &Value)>,
) -> Option<(Value, bool)> {
    if let Some(dir) = super::directory::global() {
        // The front builds it (`describeFrontCreatedWorkspace`).
        let descriptor = match worktree {
            Some(w) => dir.describe_created_worktree(
                workspace,
                &w.branch_name,
                &w.worktree_path,
                &w.repo_root,
            ),
            None => dir.describe(&workspace.workspace_id).await?,
        };
        return Some((descriptor, dir.is_subscribed(conn)));
    }
    let mut body =
        json!({ "op": "describe-created", "conn": conn, "workspaceId": workspace.workspace_id });
    if let Some(w) = worktree {
        body["worktree"] = json!({ "branchName": w.branch_name, "worktreePath": w.worktree_path,
            "repoRoot": w.repo_root });
    }
    if let Some((kind, context)) = auto_name {
        body["autoName"] = json!({ "kind": kind, "firstAgentContext": context });
    }
    let reply = registry.runtime(body).await?;
    let descriptor = reply.get("workspace").cloned().filter(|w| !w.is_null())?;
    Some((
        descriptor,
        reply.get("subscribed").and_then(Value::as_bool) == Some(true),
    ))
}

/// The background half of `createFroggWorktreeWorkflow` (workspace continuation):
/// branch auto-naming and setup, then a workspace update.
pub fn spawn_setup(registry: Arc<Registry>, job: setup::Job, push: Push, conn: String) {
    tokio::spawn(async move {
        if let Err((message, started)) = setup::run_setup(&job, &push).await {
            tracing::warn!(workspace = %job.workspace_id, %message, "background worktree setup failed");
            if !started {
                archive_record(&registry, &job.workspace_id).await;
            }
        }
        let body =
            json!({ "op": "emit-workspaces", "conn": conn, "workspaceIds": [job.workspace_id] });
        let _ = registry.runtime(body).await;
    });
}

/// `archiveWorkspaceRecord` for a worktree whose setup could not start.
async fn archive_record(registry: &Registry, workspace_id: &str) {
    let now = crate::now_iso8601();
    let changed = registry
        .mutate_workspaces(|records| {
            let record = records
                .iter_mut()
                .find(|r| r.workspace_id == workspace_id && r.archived_at.is_none())?;
            record.archived_at = Some(now.clone());
            record.updated_at = now;
            Some(())
        })
        .await
        .ok()
        .flatten()
        .is_some();
    if changed {
        registry.notify_node().await;
    }
}

pub fn setup_job(made: &CreatedWorktree) -> setup::Job {
    setup::Job {
        workspace_id: made.workspace.workspace_id.clone(),
        repo_root: made.created.repo_root.clone(),
        worktree_path: made.created.worktree_path.clone(),
        branch_name: made.created.branch_name.clone(),
        workspace_cwd: made.workspace.cwd.clone(),
        should_bootstrap: true,
    }
}

/// Creates the worktree workspace, has Node publish it, and starts setup.
/// Ok((descriptor, subscribed, created)).
pub async fn create_and_start(
    input: &WorktreeInput,
    registry: &Arc<Registry>,
    ctx: &Ctx,
    conn: &Conn,
) -> Result<(Value, bool, CreatedWorktree), CreateError> {
    let made = create_worktree_workspace(input, registry, ctx).await?;
    let expects = if input.first_agent_context.is_some() {
        vec![made.workspace.workspace_id.clone()]
    } else {
        Vec::new()
    };
    registry.notify_node_created(&expects).await;
    let auto_name = match (&input.first_agent_context, &conn.hub) {
        (Some(context), Some(hub)) => {
            super::auto_name::spawn_for_worktree(
                hub.clone(),
                registry.clone(),
                made.workspace.clone(),
                context.clone(),
                conn.focus.clone(),
            );
            None
        }
        (Some(context), None) => Some(("worktree", context)),
        _ => None,
    };
    let described = describe(
        registry,
        &conn.id,
        &made.workspace,
        Some(&made.created),
        auto_name,
    )
    .await;
    spawn_setup(
        registry.clone(),
        setup_job(&made),
        conn.push.clone(),
        conn.id.clone(),
    );
    let (descriptor, subscribed) = described.ok_or_else(|| {
        CreateError::Wire(WireError::unknown("The workspace service is unavailable"))
    })?;
    Ok((descriptor, subscribed, made))
}

fn worktree_request(source: &Value, cwd: String) -> worktree_create::Request {
    worktree_create::Request {
        cwd,
        worktree_slug: text(source, "worktreeSlug"),
        branch_name: text(source, "branchName"),
        ref_name: text(source, "refName"),
        action: text(source, "action"),
        checkout_source: source.get("checkoutSource").cloned(),
        github_pr_number: source.get("githubPrNumber").and_then(Value::as_u64),
        base_branch: text(source, "baseBranch"),
    }
}

/// `normalizeFirstAgentContext` for `create_frogg_worktree_request`.
fn legacy_first_agent_context(message: &Value) -> Option<Value> {
    if let Some(c) = message.get("firstAgentContext").filter(|c| !c.is_null()) {
        return Some(c.clone());
    }
    let attachments = message.get("attachments").filter(|a| !a.is_null());
    let name_context = message.get("nameContext").and_then(Value::as_str);
    if attachments.is_none() && name_context.is_none() {
        return None;
    }
    let mut c = json!({ "attachments": attachments.cloned().unwrap_or_else(|| json!([])) });
    if let Some(prompt) = name_context {
        c["prompt"] = json!(prompt);
    }
    Some(c)
}

async fn create_frogg_worktree(
    message: &Value,
    request_id: &str,
    registry: &Arc<Registry>,
    ctx: &Ctx,
    conn: Conn,
) -> Outcome {
    let mut request = worktree_request(message, text(message, "cwd").unwrap_or_default());
    request.branch_name = None;
    request.base_branch = None;
    let input = WorktreeInput {
        request,
        project_id: text(message, "projectId"),
        title: None,
        first_agent_context: legacy_first_agent_context(message),
    };
    match create_and_start(&input, registry, ctx, &conn).await {
        Ok((descriptor, _, _)) => {
            let mut outcome = Outcome::reply(
                "create_frogg_worktree_response",
                json!({ "workspace": descriptor, "error": null, "setupTerminalId": null,
                    "requestId": request_id }),
            );
            outcome.after.push(envelope(
                "workspace_update",
                json!({ "kind": "upsert", "workspace": descriptor }),
            ));
            outcome
        }
        Err(error) => Outcome::reply(
            "create_frogg_worktree_response",
            json!({ "workspace": null, "error": error.message(), "errorCode": error.wire_code(),
                "setupTerminalId": null, "requestId": request_id }),
        ),
    }
}

fn create_response(request_id: &str, descriptor: Value) -> Value {
    json!({ "requestId": request_id, "workspace": descriptor, "setupTerminalId": null,
        "error": null })
}

fn create_failure(request_id: &str, error: &str, code: Option<&str>) -> Outcome {
    let mut payload = json!({ "requestId": request_id, "workspace": null,
        "setupTerminalId": null, "error": error });
    if let Some(code) = code {
        payload["errorCode"] = json!(code);
    }
    Outcome::reply("workspace.create.response", payload)
}

/// `emitCreatedWorkspaceUpdate` for a session that did not subscribe.
fn causal_update(descriptor: &Value, running: bool) -> Value {
    let mut workspace = descriptor.clone();
    if running {
        workspace["status"] = json!("running");
    }
    envelope(
        "workspace_update",
        json!({ "kind": "upsert", "workspace": workspace }),
    )
}

async fn workspace_create(
    message: &Value,
    request_id: &str,
    registry: &Arc<Registry>,
    ctx: &Ctx,
    conn: Conn,
) -> Outcome {
    let source = message.get("source").cloned().unwrap_or(Value::Null);
    let first_agent_context = message
        .get("firstAgentContext")
        .filter(|c| !c.is_null())
        .cloned();
    let running = first_agent_context.is_some();
    let title = text(message, "title")
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(|| prompt_title(first_agent_context.as_ref()));
    let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");

    if kind == "worktree" {
        let cwd = match (text(&source, "cwd"), text(&source, "projectId")) {
            (Some(cwd), _) => git::expand_tilde(&cwd),
            (None, Some(id)) => match registry
                .projects()
                .into_iter()
                .find(|p| p.project_id == id && p.archived_at.is_none())
            {
                Some(p) => p.root_path,
                None => {
                    return create_failure(request_id, &format!("Project not found: {id}"), None)
                }
            },
            (None, None) => {
                return create_failure(
                    request_id,
                    "cwd or projectId is required for a worktree-backed workspace",
                    Some("source_required"),
                )
            }
        };
        let input = WorktreeInput {
            request: worktree_request(&source, cwd),
            project_id: text(&source, "projectId"),
            title: text(message, "title"),
            first_agent_context,
        };
        return match create_and_start(&input, registry, ctx, &conn).await {
            Ok((descriptor, subscribed, _)) => {
                let mut outcome = Outcome::reply(
                    "workspace.create.response",
                    create_response(request_id, descriptor.clone()),
                );
                if !subscribed {
                    outcome.after.push(causal_update(&descriptor, running));
                }
                outcome
            }
            Err(error) => create_failure(request_id, error.message(), error.provision_code()),
        };
    }

    // Directory and chat sources (`handleWorkspaceCreateLocal` / `...Chat`).
    let created = if kind == "chat" {
        provision::create_chat(registry, ctx, title)
            .await
            .map(|w| (w, false))
    } else {
        let cwd = git::expand_tilde(&text(&source, "path").unwrap_or_default());
        if !Path::new(&cwd).is_dir() {
            return create_failure(
                request_id,
                &format!("Directory not found: {cwd}"),
                Some("directory_not_found"),
            );
        }
        let project_id = text(&source, "projectId");
        provision::create_for_directory(registry, ctx, &cwd, title, project_id.as_deref(), running)
            .await
    };
    let (workspace, reused) = match created {
        Ok(created) => created,
        Err(error) => return create_failure(request_id, &error.message, error.code),
    };
    if !reused {
        let expects = if running {
            vec![workspace.workspace_id.clone()]
        } else {
            Vec::new()
        };
        registry.notify_node_created(&expects).await;
    }
    let auto_name = match (&first_agent_context, &conn.hub) {
        (Some(context), Some(hub)) => {
            super::auto_name::spawn_for_directory(
                hub.clone(),
                registry.clone(),
                workspace.clone(),
                context.clone(),
                conn.focus.clone(),
            );
            None
        }
        (Some(context), None) => Some(("directory", context)),
        _ => None,
    };
    match describe(registry, &conn.id, &workspace, None, auto_name).await {
        Some((descriptor, subscribed)) => {
            let mut outcome = Outcome::reply(
                "workspace.create.response",
                create_response(request_id, descriptor.clone()),
            );
            if !subscribed || reused {
                outcome.after.push(causal_update(&descriptor, running));
            }
            outcome
        }
        None => create_failure(request_id, "The workspace service is unavailable", None),
    }
}

/// `create_agent_request`'s workspace side for native agents, ported from
/// `Session.provisionFrontAgentWorkspace` and `CreateAgentLifecycleDispatch.createWorktreeForRequest`:
/// the worktree asked for, the given or caller's workspace, or a directory workspace.
/// Ok is what Node's `/internal/front/agent-workspace` answered: `{ cwd, workspaceId,
/// labels, createdWorktree }`. Err is (message, wire code).
pub async fn provision_for_agent(
    message: &Value,
    caller: &Value,
    hub: Arc<crate::agents::Hub>,
) -> Result<Value, (String, Option<String>)> {
    let registry = super::registry::global()
        .ok_or_else(|| ("The workspace service is unavailable".to_string(), None))?;
    let ctx = Ctx::load();
    let plain = |m: String| (m, None);
    let config_cwd = message
        .pointer("/config/cwd")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let requested = provision::resolve(&config_cwd);
    let workspace_id = text(message, "workspaceId");
    let target = message.get("worktree").filter(|w| !w.is_null());
    let has_git = message.get("git").is_some_and(|g| !g.is_null());
    let caller = Some(caller).filter(|c| !c.is_null());
    let needs_dir = message.get("worktreeName").is_some_and(|w| !w.is_null())
        || has_git
        || target.is_some()
        || (workspace_id.is_none() && caller.is_none());
    if needs_dir && !Path::new(&requested).is_dir() {
        return Err(plain(format!(
            "Working directory does not exist or is not a directory: {requested}"
        )));
    }
    let prompt = message
        .get("initialPrompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let mut first_agent_context = json!({});
    if let Some(p) = prompt {
        first_agent_context["prompt"] = json!(p);
    }
    if let Some(a) = message
        .get("attachments")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        first_agent_context["attachments"] = json!(a);
    }
    let prompt_title = prompt_title(Some(&first_agent_context));
    // The legacy `git`/`worktreeName` worktree reports setup in the agent's timeline too.
    let legacy = legacy_worktree_request(message, &config_cwd).map_err(plain)?;
    if legacy.is_none() && target.is_none() {
        legacy_branch_in_place(message, &requested)
            .await
            .map_err(plain)?;
    }
    let agent_setup = message.get("_mcpAgentSetup") == Some(&json!(true)) || legacy.is_some();

    // createWorktreeForRequest
    let created = match (target, legacy) {
        (None, None) => None,
        (Some(_), _) if has_git => {
            return Err(plain(
                "create_agent_request worktree cannot be combined with git options".into(),
            ))
        }
        (target, legacy) => {
            let mut request = legacy.unwrap_or_else(|| worktree_create::Request {
                cwd: config_cwd.clone(),
                ..Default::default()
            });
            match target.and_then(|t| t.get("mode")).and_then(Value::as_str) {
                None => {}
                Some("branch-off") => {
                    let target = target.unwrap_or(&Value::Null);
                    request.action = Some("branch-off".into());
                    request.worktree_slug = text(target, "newBranch");
                    // An MCP branch-off may name its branch apart from the slug.
                    request.branch_name = text(target, "branchName");
                    request.ref_name = text(target, "base");
                    request.base_branch = text(target, "base");
                }
                Some("checkout-branch") => {
                    request.action = Some("checkout".into());
                    request.ref_name = target.and_then(|t| text(t, "branch"));
                }
                Some("checkout-pr") => {
                    request.action = Some("checkout".into());
                    request.github_pr_number = target
                        .and_then(|t| t.get("prNumber"))
                        .and_then(Value::as_u64);
                }
                _ => {
                    return Err(plain(
                        "Unsupported create_agent_request worktree target".into(),
                    ))
                }
            }
            let input = WorktreeInput {
                request,
                project_id: None,
                title: None,
                first_agent_context: Some(first_agent_context.clone()),
            };
            let made = create_worktree_workspace(&input, &registry, &ctx)
                .await
                .map_err(|e| (e.message().to_string(), Some(e.wire_code().to_string())))?;
            registry
                .notify_node_created(std::slice::from_ref(&made.workspace.workspace_id))
                .await;
            spawn_for_worktree_auto_name(&hub, &registry, &made, &first_agent_context);
            // An MCP create reports setup in the new agent's timeline once it exists.
            if !agent_setup {
                spawn_setup(registry.clone(), setup_job(&made), None, String::new());
            }
            Some(made)
        }
    };

    // resolveCreateAgentIntent
    let explicit = created
        .as_ref()
        .map(|c| c.workspace.workspace_id.clone())
        .or(workspace_id.clone());
    let placement = if let Some(id) = explicit {
        match &created {
            Some(c) if c.workspace.workspace_id == id => Ok((id, c.workspace.cwd.clone())),
            _ => provision::active_workspace(&registry, &id)
                .map(|w| (id.clone(), w.cwd))
                .ok_or_else(|| plain(format!("Workspace {id} not found"))),
        }
    } else if let Some(caller) = caller {
        let id = caller.get("id").and_then(Value::as_str).unwrap_or("");
        match caller.get("workspaceId").and_then(Value::as_str) {
            Some(ws) => Ok((
                ws.to_string(),
                caller
                    .get("cwd")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            )),
            None => Err(plain(format!("Caller agent {id} has no workspace"))),
        }
    } else {
        match provision::create_for_directory(
            &registry,
            &ctx,
            &config_cwd,
            prompt_title.clone(),
            None,
            true,
        )
        .await
        {
            Ok((w, reused)) => {
                if !reused {
                    registry
                        .notify_node_created(std::slice::from_ref(&w.workspace_id))
                        .await;
                }
                Ok((w.workspace_id, config_cwd.clone()))
            }
            Err(e) => Err((e.message, e.code.map(str::to_string))),
        }
    };
    let result = async {
        let (workspace_id_out, cwd) = placement?;
        if !Path::new(&provision::resolve(&cwd)).is_dir() {
            return Err(plain(format!(
                "Working directory does not exist or is not a directory: {cwd}"
            )));
        }
        let mut labels = message
            .get("labels")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(id) = caller.and_then(|c| c.get("id")).and_then(Value::as_str) {
            labels.insert("frogg.parent-agent-id".into(), json!(id));
        }
        if created.is_none() && workspace_id.is_none() && caller.is_none() && prompt.is_some() {
            if let Some(w) = provision::active_workspace(&registry, &workspace_id_out) {
                super::auto_name::spawn_for_directory(
                    hub.clone(),
                    registry.clone(),
                    w,
                    first_agent_context.clone(),
                    None,
                );
            }
        }
        let mut reply = json!({ "cwd": cwd, "workspaceId": workspace_id_out, "labels": labels,
            "createdWorktree": created.as_ref().map(created_worktree_json) });
        if let (true, Some(made)) = (agent_setup, &created) {
            reply["setupJob"] = job_json(&setup_job(made));
        }
        Ok(reply)
    }
    .await;
    if result.is_err() {
        if let Some(made) = &created {
            worktree_create::rollback(&made.created.repo_root, &made.created.worktree_path).await;
            archive_record(&registry, &made.workspace.workspace_id).await;
        }
    }
    result
}

/// `buildAgentSessionConfig`'s `git` options without `createWorktree`: a new branch made from
/// the base (or the default branch), or the base branch checked out, in the requested cwd.
/// Ports `GitMutationService.createBranchFromBase` and `checkoutExistingBranch`.
async fn legacy_branch_in_place(message: &Value, cwd: &str) -> Result<(), String> {
    let Some(git) = message.get("git").filter(|g| g.is_object()) else {
        return Ok(());
    };
    if git.get("createWorktree") == Some(&json!(true)) {
        return Ok(());
    }
    let trimmed = |k: &str| {
        text(git, k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let base = trimmed("baseBranch");
    if git.get("createNewBranch") == Some(&json!(true)) {
        let branch = text(git, "newBranchName")
            .filter(|b| !b.is_empty())
            .map(|b| worktree_create::slugify(&b))
            .ok_or("New branch name is required")?;
        super::branches::validate_slug(&branch).map_err(|e| format!("Invalid branch name: {e}"))?;
        let base = match base {
            Some(base) => base,
            None => git::default_branch(cwd)
                .await
                .ok()
                .flatten()
                .ok_or("Unable to resolve repository default branch")?,
        };
        git::assert_safe_ref(&base, "base branch").map_err(|e| e.to_string())?;
        git::assert_safe_ref(&branch, "new branch").map_err(|e| e.to_string())?;
        let base_ref = match branch_ref(cwd, &base).await {
            BranchRef::Local => base.clone(),
            BranchRef::Remote(remote) => remote,
            BranchRef::Missing => return Err(format!("Base branch not found: {base}")),
        };
        if matches!(branch_ref(cwd, &branch).await, BranchRef::Local) {
            return Err(format!("Branch already exists: {branch}"));
        }
        ensure_clean(cwd).await?;
        git::run(cwd, &["checkout", "-b", &branch, &base_ref], git::WRITE)
            .await
            .map_err(|e| e.to_string())?;
    } else if let Some(base) = base {
        git::assert_safe_ref(&base, "branch").map_err(|e| e.to_string())?;
        let resolved = branch_ref(cwd, &base).await;
        if matches!(resolved, BranchRef::Missing) {
            return Err(format!("Branch not found: {base}"));
        }
        ensure_clean(cwd).await?;
        match resolved {
            BranchRef::Local => {
                let current = git::read_trimmed(cwd, &["rev-parse", "--abbrev-ref", "HEAD"]).await;
                if current.as_deref() != Some(base.as_str()) {
                    git::run(cwd, &["checkout", &base], git::WRITE)
                        .await
                        .map_err(|e| e.to_string())?;
                }
            }
            BranchRef::Remote(remote) => {
                git::run(
                    cwd,
                    &["checkout", "-b", &base, "--track", &remote],
                    git::WRITE,
                )
                .await
                .map_err(|e| e.to_string())?;
            }
            BranchRef::Missing => unreachable!(),
        }
    }
    Ok(())
}

enum BranchRef {
    Local,
    Remote(String),
    Missing,
}

/// `validateBranchRef`: a local branch, else `origin/<name>`.
async fn branch_ref(cwd: &str, name: &str) -> BranchRef {
    let exists = |r: String| async move {
        git::run(cwd, &["show-ref", "--verify", "--quiet", &r], git::PROBE)
            .await
            .is_ok_and(|o| o.code == 0)
    };
    if exists(format!("refs/heads/{name}")).await {
        BranchRef::Local
    } else if exists(format!("refs/remotes/origin/{name}")).await {
        BranchRef::Remote(format!("origin/{name}"))
    } else {
        BranchRef::Missing
    }
}

async fn ensure_clean(cwd: &str) -> Result<(), String> {
    let status = git::run(cwd, &["status", "--porcelain"], git::READ)
        .await
        .map_err(|e| format!("Unable to inspect git status for {cwd}: {e}"))?;
    if !status.stdout.trim().is_empty() {
        return Err(
            "Working directory has uncommitted changes. Commit or stash before switching branches."
                .into(),
        );
    }
    Ok(())
}

/// `normalizeGitOptions` for a worktree: the `git` options, or `worktreeName` as a new
/// branch and worktree of that name. None when no worktree is asked for; the in-place
/// branch options are `legacy_branch_in_place`'s.
fn legacy_worktree_request(
    message: &Value,
    cwd: &str,
) -> Result<Option<worktree_create::Request>, String> {
    let fallback = text(message, "worktreeName")
        .filter(|n| !n.is_empty())
        .map(|n| {
            json!({ "createWorktree": true, "createNewBranch": true,
                         "newBranchName": n, "worktreeSlug": n })
        });
    let Some(git) = message
        .get("git")
        .filter(|g| g.is_object())
        .cloned()
        .or(fallback)
    else {
        return Ok(None);
    };
    if git.get("createWorktree") != Some(&json!(true)) {
        return Ok(None);
    }
    let trimmed = |k: &str| {
        text(&git, k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let base_branch = trimmed("baseBranch");
    if let Some(base) = &base_branch {
        git::assert_safe_ref(base, "base branch").map_err(|e| e.to_string())?;
    }
    let branch = text(&git, "newBranchName")
        .filter(|b| !b.is_empty())
        .map(|b| worktree_create::slugify(&b));
    if git.get("createNewBranch") == Some(&json!(true)) {
        let branch = branch.as_deref().ok_or("New branch name is required")?;
        super::branches::validate_slug(branch).map_err(|e| format!("Invalid branch name: {e}"))?;
    }
    let slug = text(&git, "worktreeSlug")
        .filter(|s| !s.is_empty())
        .map(|s| worktree_create::slugify(&s))
        .or(branch);
    if let Some(slug) = &slug {
        super::branches::validate_slug(slug).map_err(|e| format!("Invalid worktree name: {e}"))?;
    }
    Ok(Some(worktree_create::Request {
        cwd: cwd.to_string(),
        worktree_slug: slug,
        branch_name: None,
        ref_name: trimmed("refName"),
        action: text(&git, "action"),
        checkout_source: git.get("checkoutSource").filter(|c| c.is_object()).cloned(),
        github_pr_number: git.get("githubPrNumber").and_then(Value::as_u64),
        base_branch,
    }))
}

fn job_json(job: &setup::Job) -> Value {
    json!({ "workspaceId": job.workspace_id, "repoRoot": job.repo_root,
        "worktreePath": job.worktree_path, "branchName": job.branch_name,
        "workspaceCwd": job.workspace_cwd, "shouldBootstrap": job.should_bootstrap })
}

/// `runAsyncWorktreeBootstrap` for an agent made over MCP or with the legacy `git`
/// options (Node's `agent` setup continuation): the setup commands run with a
/// `frogg_worktree_setup` tool call in the agent's timeline, then frogg.json's
/// `worktree.terminals` start in Node's terminals under a `frogg_worktree_terminals` one.
/// `job` is the provision reply's `setupJob`.
pub fn spawn_agent_setup(hub: Arc<crate::agents::Hub>, agent_id: String, job: &Value) {
    let s = |k: &str| job.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let job = setup::Job {
        workspace_id: s("workspaceId"),
        repo_root: s("repoRoot"),
        worktree_path: s("worktreePath"),
        branch_name: s("branchName"),
        workspace_cwd: s("workspaceCwd"),
        should_bootstrap: job.get("shouldBootstrap") != Some(&json!(false)),
    };
    if !job.should_bootstrap {
        return;
    }
    tokio::spawn(async move {
        let call_id = uuid::Uuid::new_v4().to_string();
        let setup_item = |status: &str, detail: Value, error: Value| {
            json!({ "type": "tool_call", "name": "frogg_worktree_setup", "callId": call_id,
                "status": status, "detail": detail, "error": error })
        };
        let empty = setup::setup_detail(&job.worktree_path, &job.branch_name, &[]);
        if !hub.append_timeline_item(&agent_id, setup_item("running", empty.clone(), Value::Null)) {
            return;
        }
        let env = setup::runtime_env(&job.worktree_path, &job.branch_name, &job.repo_root).ok();
        if let Some(env) = &env {
            worktree_terminals(&hub, &job, env, false).await;
        }
        let item = match setup::run_setup(&job, &None).await {
            Ok(results) => setup_item(
                "completed",
                setup::setup_detail(&job.worktree_path, &job.branch_name, &results),
                Value::Null,
            ),
            Err((message, _)) => {
                let detail = setup::snapshot(&job.workspace_id)
                    .and_then(|s| s.get("detail").cloned())
                    .unwrap_or(empty);
                setup_item("failed", detail, json!({ "message": message }))
            }
        };
        let completed = item["status"] == "completed";
        if !hub.append_timeline_item(&agent_id, item) || !completed {
            return;
        }
        bootstrap_terminals(&hub, &agent_id, &job, env.as_deref()).await;
    });
}

/// Node's `worktree-terminals` runtime op: registers the worktree env with its terminals
/// and, with `bootstrap`, starts the configured ones. None without a terminal manager.
/// Without native workspaces (Node made the worktree) the hub asks Node directly.
async fn worktree_terminals(
    hub: &crate::agents::Hub,
    job: &setup::Job,
    env: &[(String, String)],
    bootstrap: bool,
) -> Option<Vec<Value>> {
    // No worker: the native terminals start them. The env reaches them through the persisted
    // runtime env (`runtime_env::for_cwd`, Node's registerCwdEnv), so only the bootstrap is
    // left. With a worker they stay in Node's terminal manager, as before.
    if let Some(terminals) = super::archive::native_terminals().filter(|_| !hub.has_node()) {
        if !bootstrap {
            return Some(Vec::new());
        }
        return Some(start_native_terminals(&terminals, job, env).await);
    }
    let env: serde_json::Map<String, Value> =
        env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    let body = json!({ "op": "worktree-terminals", "workspaceId": job.workspace_id,
        "cwd": job.workspace_cwd, "env": env, "bootstrap": bootstrap });
    let reply = match super::registry::global() {
        Some(registry) => registry.runtime(body).await?,
        None => match hub
            .node_post("/internal/front/workspace-runtime", &body)
            .await?
        {
            (200, reply) => reply,
            _ => return None,
        },
    };
    reply.get("terminals")?.as_array().cloned()
}

/// `WORKTREE_BOOTSTRAP_TERMINAL_READY_TIMEOUT_MS`.
const TERMINAL_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1_500);

/// `startWorktreeTerminals` against the native registry: each configured terminal starts,
/// gets its first output (or the ready timeout) and then its command.
async fn start_native_terminals(
    terminals: &Arc<crate::terminals::Registry>,
    job: &setup::Job,
    env: &[(String, String)],
) -> Vec<Value> {
    let specs = setup::terminal_spec_list(&job.workspace_cwd);
    let starts = specs.into_iter().map(|(name, command)| {
        let terminals = terminals.clone();
        async move {
            let launch = crate::terminals::resolve_launch_for_host(None, &[], None);
            let created = terminals.create_with_env(
                crate::terminals::Create {
                    cwd: &job.workspace_cwd,
                    workspace_id: &job.workspace_id,
                    name: name.as_deref(),
                    launch: &launch,
                    explicit_command: false,
                    rows: 24,
                    cols: 80,
                },
                env,
            );
            let info = match created {
                Ok(info) => info,
                Err(err) => {
                    tracing::warn!(%command, error = %err, "Failed to bootstrap worktree terminal");
                    return json!({ "name": name, "command": command, "status": "failed",
                        "terminalId": null, "error": err.to_string() });
                }
            };
            if let Some(session) = terminals.session(&info.id) {
                let (_, mut output) = session.subscribe_at();
                if session.visible_text().trim().is_empty() {
                    let _ = tokio::time::timeout(TERMINAL_READY_TIMEOUT, output.recv()).await;
                }
                let _ = session.write_input(format!("{command}\r").as_bytes());
            }
            json!({ "name": info.name, "command": command,
                "status": "started", "terminalId": info.id, "error": null })
        }
    });
    futures_util::future::join_all(starts).await
}

/// `runWorktreeTerminalBootstrap`.
async fn bootstrap_terminals(
    hub: &crate::agents::Hub,
    agent_id: &str,
    job: &setup::Job,
    env: Option<&[(String, String)]>,
) {
    if setup::terminal_specs(&job.workspace_cwd) == 0 {
        return;
    }
    let call_id = uuid::Uuid::new_v4().to_string();
    let input = json!({ "worktreePath": job.worktree_path, "branchName": job.branch_name });
    let item = |status: &str, terminals: Option<&[Value]>, error: Value| {
        let output =
            terminals.map(|t| json!({ "worktreePath": job.worktree_path, "terminals": t }));
        json!({ "type": "tool_call", "name": "frogg_worktree_terminals", "callId": call_id,
            "status": status, "detail": { "type": "unknown", "input": input, "output": output },
            "error": error })
    };
    if !hub.append_timeline_item(agent_id, item("running", None, Value::Null)) {
        return;
    }
    let started = match env {
        Some(env) => worktree_terminals(hub, job, env, true).await,
        None => None,
    };
    let done = match started {
        Some(terminals) => item("completed", Some(&terminals), Value::Null),
        None => item(
            "failed",
            Some(&[]),
            json!({ "message": "Terminal manager not available" }),
        ),
    };
    hub.append_timeline_item(agent_id, done);
}

fn spawn_for_worktree_auto_name(
    hub: &Arc<crate::agents::Hub>,
    registry: &Arc<Registry>,
    made: &CreatedWorktree,
    first_agent_context: &Value,
) {
    super::auto_name::spawn_for_worktree(
        hub.clone(),
        registry.clone(),
        made.workspace.clone(),
        first_agent_context.clone(),
        None,
    );
}

/// `CreateFroggWorktreeWorkflowResult` as Node's auto-archive cleanup reads it.
fn created_worktree_json(made: &CreatedWorktree) -> Value {
    let kind = match made.created.source {
        Source::BranchOff { .. } => "branch-off",
        Source::CheckoutBranch { .. } => "checkout-branch",
        Source::ChangeRequest { ref forge, .. } if forge == "github" => "checkout-github-pr",
        Source::ChangeRequest { .. } => "checkout-change-request",
    };
    json!({
        "worktree": { "branchName": made.created.branch_name,
            "worktreePath": made.created.worktree_path },
        "workspace": serde_json::to_value(&made.workspace).unwrap_or(Value::Null),
        "repoRoot": made.created.repo_root,
        "intent": { "kind": kind },
        "created": true,
    })
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn legacy_git_options_branch_in_place() {
        let repo = temp_repo();
        let cwd = repo.display().to_string();
        let ask = |git: Value| json!({ "git": git });
        // A new branch from the base, in the checkout itself.
        legacy_branch_in_place(
            &ask(json!({ "createNewBranch": true, "newBranchName": "Topic One", "baseBranch": "main" })),
            &cwd,
        )
        .await
        .unwrap();
        assert_eq!(head_branch(&repo), "topic-one");
        let exists = legacy_branch_in_place(
            &ask(json!({ "createNewBranch": true, "newBranchName": "topic-one" })),
            &cwd,
        )
        .await;
        assert_eq!(exists.unwrap_err(), "Branch already exists: topic-one");
        // The base branch checked out.
        legacy_branch_in_place(&ask(json!({ "baseBranch": "main" })), &cwd)
            .await
            .unwrap();
        assert_eq!(head_branch(&repo), "main");
        let missing = legacy_branch_in_place(&ask(json!({ "baseBranch": "nope" })), &cwd).await;
        assert_eq!(missing.unwrap_err(), "Branch not found: nope");
        // A dirty checkout is left alone.
        std::fs::write(repo.join("a.txt"), "dirty").unwrap();
        let dirty = legacy_branch_in_place(&ask(json!({ "baseBranch": "topic-one" })), &cwd).await;
        assert!(dirty.unwrap_err().contains("uncommitted changes"));
        assert_eq!(head_branch(&repo), "main");
        // A worktree request is legacy_worktree_request's.
        legacy_branch_in_place(
            &ask(json!({ "createWorktree": true, "createNewBranch": true, "newBranchName": "wt" })),
            &cwd,
        )
        .await
        .unwrap();
        assert_eq!(head_branch(&repo), "main");
    }

    #[test]
    fn prompt_titles_and_legacy_context() {
        assert_eq!(
            prompt_title(Some(&json!({ "prompt": "\n  Fix   the\tbug \nmore" }))),
            Some("Fix the bug".into())
        );
        assert_eq!(prompt_title(Some(&json!({ "prompt": "   " }))), None);
        assert_eq!(prompt_title(None), None);
        let long = "x".repeat(80);
        assert_eq!(
            prompt_title(Some(&json!({ "prompt": long })))
                .unwrap()
                .len(),
            60
        );
        let legacy = legacy_first_agent_context(&json!({ "nameContext": "hi" })).unwrap();
        assert_eq!(legacy, json!({ "attachments": [], "prompt": "hi" }));
        assert!(legacy_first_agent_context(&json!({})).is_none());
    }
}

/// What [`rollback_import`] undoes: a workspace an import created, and the
/// project as it was before (None when the import created it).
pub struct ImportRollback {
    workspace_id: String,
    project_id: String,
    previous_project: Option<crate::store::registry::ProjectRecord>,
}

/// `WorkspaceProvisioningService.runInImportWorkspace` for native agents: the
/// requested workspace (active, in an active project, cwd matching), else the
/// folder's directory workspace, joined or created along with its project.
/// The rollback is set when a workspace was created for the import.
pub async fn import_workspace(
    cwd: &str,
    requested: Option<&str>,
) -> Result<(String, Option<ImportRollback>), String> {
    let registry = super::registry::global()
        .ok_or_else(|| "The workspace service is unavailable".to_string())?;
    let ctx = Ctx::load();
    let canon = |p: &str| std::fs::canonicalize(provision::resolve(p)).ok();
    if let Some(id) = requested {
        let workspace = provision::active_workspace(&registry, id)
            .ok_or_else(|| format!("Workspace not found: {id}"))?;
        let project_live = registry
            .projects()
            .into_iter()
            .any(|p| p.project_id == workspace.project_id && p.archived_at.is_none());
        if !project_live {
            return Err(format!("Project not found: {}", workspace.project_id));
        }
        if canon(&workspace.cwd) != canon(cwd) {
            return Err(format!("Import cwd does not match workspace: {id}"));
        }
        return Ok((workspace.workspace_id, None));
    }
    let before = registry.projects();
    let project = super::projects::find_or_create_project(&registry, cwd, &ctx)
        .await
        .map_err(|e| e.to_string())?;
    let (workspace, reused) = provision::create_for_directory(
        &registry,
        &ctx,
        cwd,
        None,
        Some(&project.project_id),
        true,
    )
    .await
    .map_err(|e| e.message)?;
    if reused {
        return Ok((workspace.workspace_id, None));
    }
    registry
        .notify_node_created(std::slice::from_ref(&workspace.workspace_id))
        .await;
    let previous_project = before
        .into_iter()
        .find(|p| p.project_id == workspace.project_id);
    Ok((
        workspace.workspace_id.clone(),
        Some(ImportRollback {
            workspace_id: workspace.workspace_id,
            project_id: project.project_id,
            previous_project,
        }),
    ))
}

/// `rollbackFailedImportWorkspace`: removes the workspace an import created and,
/// when its project has no other active workspace, restores the project as it
/// was (re-archived) or removes it if the import created it.
pub async fn rollback_import(rollback: ImportRollback) {
    let Some(registry) = super::registry::global() else {
        return;
    };
    let id = rollback.workspace_id.clone();
    let _ = registry
        .mutate_workspaces(|ws| ws.retain(|w| w.workspace_id != id))
        .await;
    let project_busy = registry
        .workspaces()
        .iter()
        .any(|w| w.project_id == rollback.project_id && w.archived_at.is_none());
    if !project_busy {
        let ImportRollback {
            project_id,
            previous_project,
            ..
        } = rollback;
        let _ = registry
            .mutate_projects(|projects| match previous_project {
                Some(prev) if prev.archived_at.is_some() => {
                    if let Some(p) = projects.iter_mut().find(|p| p.project_id == project_id) {
                        *p = prev;
                    }
                }
                Some(_) => {}
                None => projects.retain(|p| p.project_id != project_id),
            })
            .await;
    }
    registry.notify_node().await;
}
