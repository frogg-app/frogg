//! The agent tools over the native hub (`FROGG_RS_NATIVE_AGENTS=1`, `frogg-tools.ts`):
//! create_agent, send_agent_prompt, list_agents, kill_agent, update_agent,
//! get_agent_activity, list_pending_permissions and respond_to_permission. Agents
//! created here live in the Rust hub, so clients see them.
//!
//! As in `tools.rs`, a call returns None when this module cannot answer exactly as Node
//! would (arguments zod rejects or coerces, an agent id the hub does not hold, a create
//! form whose placement only Node resolves): Node then runs it.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::{expand_user_path, resolve_from, Args, Outcome, Services};
use crate::agents::mcp_support::PARENT_AGENT_ID_LABEL;
use crate::agents::Hub;

/// `AGENT_WAIT_TIMEOUT_MS`.
const AGENT_WAIT_TIMEOUT: Duration = Duration::from_secs(30);

const FINISH_GUIDANCE_CREATE: &str = "You will get notified when the created agent finishes, errors, or needs permission. Do not poll for status; continue with other work until the notification arrives.";
const FINISH_GUIDANCE_PROMPT: &str = "You will get notified when the prompted agent finishes, errors, or needs permission. Do not poll for status; continue with other work until the notification arrives.";

const STATUSES: [&str; 5] = ["initializing", "idle", "running", "error", "closed"];

pub(super) async fn call(
    services: &Services,
    caller: Option<&str>,
    name: &str,
    args: &Map<String, Value>,
) -> Option<Outcome> {
    let hub = services.agents.as_ref()?;
    // A caller the hub does not hold is an agent Node runs: Node answers for it.
    if let Some(caller) = caller {
        hub.agent_place(caller)?;
    }
    let a = Args(args);
    match name {
        "create_agent" => create_agent(hub, caller, args).await,
        "send_agent_prompt" => send_agent_prompt(hub, caller, args).await,
        "list_agents" => list_agents(hub, caller, args),
        "list_pending_permissions" => Some(list_pending_permissions(hub)),
        "kill_agent" => {
            let id = held(hub, &a)?;
            only_keys(args, &["agentId"])?;
            Some(match hub.close_for_mcp(&id) {
                Ok(()) => Outcome::Ok(json!({ "success": true })),
                Err(e) => Outcome::Err(e),
            })
        }
        "update_agent" => update_agent(hub, args).await,
        "get_agent_activity" => {
            let id = held(hub, &a)?;
            let limit = match args.get("limit") {
                None => None,
                Some(v) => Some(v.as_f64()?.max(0.0) as u64),
            };
            let items = hub.timeline_items(&id).await?;
            let snapshot = hub.agent_snapshot(&id)?;
            Some(Outcome::Ok(json!({
                "agentId": id,
                "updateCount": items.len(),
                "currentModeId": snapshot.get("currentModeId").cloned().unwrap_or(Value::Null),
                "content": crate::mcp::activity::activity_content(&items, limit),
            })))
        }
        "respond_to_permission" => {
            let id = held(hub, &a)?;
            let request_id = a.required_string("requestId")?;
            let response = args.get("response").filter(|r| r.is_object())?.clone();
            let reply = hub
                .request(json!({ "type": "agent_permission_response", "agentId": id,
                                 "requestId": request_id, "response": response }))
                .await;
            let error = reply
                .as_ref()
                .and_then(|r| r.pointer("/payload/error"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(match error {
                Some(e) => Outcome::Err(e),
                None => Outcome::Ok(json!({ "success": true })),
            })
        }
        _ => None,
    }
}

/// The `agentId` argument when the hub holds that exact agent.
fn held(hub: &Arc<Hub>, args: &Args<'_>) -> Option<String> {
    let id = args.required_string("agentId")?;
    hub.agent_place(id)?;
    Some(id.to_string())
}

/// None when `args` has a key outside `allowed` (a `.strict()` schema's error is Node's).
fn only_keys(args: &Map<String, Value>, allowed: &[&str]) -> Option<()> {
    args.keys()
        .all(|k| allowed.contains(&k.as_str()))
        .then_some(())
}

fn string_record(value: Option<&Value>) -> Option<Option<Map<String, Value>>> {
    match value {
        None => Some(None),
        Some(Value::Object(map)) => map
            .values()
            .all(Value::is_string)
            .then(|| Some(map.clone())),
        Some(_) => None,
    }
}

/// `resolveRequiredProviderModel` after the schema's trim and refine.
fn provider_model(value: &str) -> Option<(String, String)> {
    let value = value.trim();
    let slash = value.find('/')?;
    let (provider, model) = (value[..slash].trim(), value[slash + 1..].trim());
    (!provider.is_empty() && !model.is_empty()).then(|| (provider.to_string(), model.to_string()))
}

/// Settings after `CreateAgentSettingsInputSchema` (strict).
struct Settings {
    mode: Option<String>,
    thinking: Option<String>,
    features: Option<Map<String, Value>>,
}

fn create_settings(value: Option<&Value>) -> Option<Settings> {
    let Some(value) = value else {
        return Some(Settings {
            mode: None,
            thinking: None,
            features: None,
        });
    };
    let map = value.as_object()?;
    only_keys(map, &["modeId", "thinkingOptionId", "features"])?;
    let a = Args(map);
    let features = match map.get("features") {
        None => None,
        Some(Value::Object(f)) => Some(f.clone()),
        Some(_) => return None,
    };
    Some(Settings {
        mode: a.string("modeId")?.map(str::to_owned),
        thinking: a.string("thinkingOptionId")?.map(str::to_owned),
        features,
    })
}

/// Where a created agent goes, before Node provisions the workspace.
struct Placement {
    /// The cwd the agent runs in when this module decides it.
    cwd: Option<String>,
    /// The cwd Node creates a workspace or worktree from.
    source_cwd: Option<String>,
    workspace_id: Option<String>,
    worktree: Option<Value>,
    detached: bool,
}

const LEGACY_KEYS: [&str; 8] = [
    "relationship",
    "workspace",
    "cwd",
    "worktreeName",
    "branchName",
    "baseBranch",
    "refName",
    "githubPrNumber",
];

async fn create_agent(
    hub: &Arc<Hub>,
    caller: Option<&str>,
    args: &Map<String, Value>,
) -> Option<Outcome> {
    let a = Args(args);
    let legacy = LEGACY_KEYS
        .iter()
        .any(|k| args.get(*k).is_some_and(|v| !v.is_null()));
    let mut allowed = vec![
        "title",
        "provider",
        "labels",
        "settings",
        "initialPrompt",
        "notifyOnFinish",
    ];
    match (caller.is_some(), legacy) {
        (true, false) => allowed.push("workspaceId"),
        (true, true) => allowed.extend(["relationship", "workspace"]),
        (false, false) => allowed.extend(["workspaceId", "background"]),
        (false, true) => allowed.extend([
            "relationship",
            "workspace",
            "background",
            "cwd",
            "mode",
            "thinking",
            "features",
            "worktreeName",
            "branchName",
            "baseBranch",
            "refName",
            "githubPrNumber",
        ]),
    }
    only_keys(args, &allowed)?;
    let title = a.required_string("title")?.trim();
    if title.is_empty() || title.encode_utf16().count() > 60 {
        return None;
    }
    let (provider, model) = provider_model(a.required_string("provider")?)?;
    let labels = string_record(args.get("labels"))?;
    let mut settings = create_settings(args.get("settings"))?;
    let prompt = a.required_string("initialPrompt")?.trim().to_string();
    if prompt.is_empty() {
        return None;
    }
    let notify = a.bool("notifyOnFinish")?.unwrap_or(caller.is_some());
    let background = if caller.is_some() {
        true
    } else {
        a.bool("background")?.unwrap_or(false)
    };
    if let Some(id) = a.string("workspaceId")? {
        if id.is_empty() {
            return None;
        }
    }

    let placement = if !legacy {
        match (a.string("workspaceId")?, caller) {
            (Some(id), _) => Placement {
                cwd: None,
                source_cwd: None,
                workspace_id: Some(id.to_string()),
                worktree: None,
                detached: false,
            },
            (None, Some(caller)) => {
                let (cwd, workspace) = hub.agent_place(caller)?;
                let Some(workspace) = workspace else {
                    return Some(Outcome::Err(format!(
                        "Caller agent {caller} has no current workspace"
                    )));
                };
                Placement {
                    cwd: Some(cwd),
                    source_cwd: None,
                    workspace_id: Some(workspace),
                    worktree: None,
                    detached: false,
                }
            }
            // `resolveCanonicalCreateAgentWorkspace`: a workspace for the daemon's own
            // cwd (the worker shares the front's).
            (None, None) => Placement {
                cwd: None,
                source_cwd: Some(std::env::current_dir().ok()?.display().to_string()),
                workspace_id: None,
                worktree: None,
                detached: false,
            },
        }
    } else {
        let (relationship, workspace) = if caller.is_none() {
            match legacy_top_level(args, &mut settings)? {
                Ok(pair) => pair,
                Err(e) => return Some(Outcome::Err(e)),
            }
        } else {
            (
                args.get("relationship")?.clone(),
                args.get("workspace")?.clone(),
            )
        };
        let detached = match relationship.get("kind").and_then(Value::as_str)? {
            "subagent" if caller.is_some() => false,
            "subagent" => {
                return Some(Outcome::Err(
                    "relationship subagent requires an agent-scoped tool session".into(),
                ))
            }
            "detached" => true,
            _ => return None,
        };
        only_keys(relationship.as_object()?, &["kind"])?;
        match legacy_workspace(hub, caller, &workspace)? {
            Ok(mut placement) => {
                placement.detached = detached || caller.is_none();
                placement
            }
            Err(e) => return Some(Outcome::Err(e)),
        }
    };

    let mut labels = labels.unwrap_or_default();
    labels.remove(PARENT_AGENT_ID_LABEL);
    if let (Some(caller), false) = (caller, placement.detached) {
        labels.insert(PARENT_AGENT_ID_LABEL.into(), json!(caller));
    }
    let mut config = json!({
        "provider": provider,
        "cwd": placement.source_cwd.clone().or_else(|| placement.cwd.clone()).unwrap_or_else(|| ".".into()),
        "model": model,
        "title": title,
    });
    if let Some(mode) = &settings.mode {
        config["modeId"] = json!(mode);
    }
    if let Some(thinking) = &settings.thinking {
        config["thinkingOptionId"] = json!(thinking);
    }
    if let Some(features) = &settings.features {
        config["featureValues"] = Value::Object(features.clone());
    }
    if let Some(options) = caller.and_then(|c| hub.inherited_provider_options(c, &provider)) {
        config["providerOptions"] = options;
    }
    let mut message = json!({
        "type": "create_agent_request",
        "requestId": "mcp-create_agent",
        "config": config,
        "labels": labels,
        "initialPrompt": prompt,
    });
    if let Some(id) = &placement.workspace_id {
        message["workspaceId"] = json!(id);
    }
    if let Some(worktree) = &placement.worktree {
        message["worktree"] = worktree.clone();
    } else if let Some(cwd) = &placement.cwd {
        message["_mcpCwd"] = json!(cwd);
    }
    let created = hub.create_for_mcp(message).await;
    let payload = created.get("payload").cloned().unwrap_or(Value::Null);
    let Some(id) = payload
        .get("agentId")
        .and_then(Value::as_str)
        .filter(|_| payload.get("status") == Some(&json!("agent_created")))
        .map(str::to_owned)
    else {
        let error = payload
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Failed to create agent");
        return Some(Outcome::Err(error.to_string()));
    };
    if let (Some(caller), true) = (caller, notify) {
        hub.notify_on_finish(&id, caller, true);
    }
    let snapshot = hub.agent_snapshot(&id)?;
    // A first turn that failed to start is the tool's error, not a created agent.
    if snapshot.get("status") == Some(&json!("error")) {
        return Some(Outcome::Err(first_turn_error(&snapshot)));
    }
    let base = |snapshot: &Value, status: Value| {
        let mut out = Map::new();
        out.insert("agentId".into(), json!(id));
        out.insert("type".into(), json!(provider));
        out.insert("status".into(), status);
        out.insert("cwd".into(), snapshot["cwd"].clone());
        if let Some(ws) = snapshot.get("workspaceId").filter(|w| w.is_string()) {
            out.insert("workspaceId".into(), ws.clone());
        }
        out.insert(
            "currentModeId".into(),
            snapshot
                .get("currentModeId")
                .cloned()
                .unwrap_or(Value::Null),
        );
        out.insert(
            "availableModes".into(),
            snapshot.get("availableModes").cloned().unwrap_or(json!([])),
        );
        out
    };
    if background {
        let mut out = base(&snapshot, snapshot["status"].clone());
        out.insert("lastMessage".into(), Value::Null);
        out.insert("permission".into(), Value::Null);
        if caller.is_some() && notify {
            out.insert("guidance".into(), json!(FINISH_GUIDANCE_CREATE));
        }
        return Some(Outcome::Ok(Value::Object(out)));
    }
    let (status, last, permission, live) = wait(hub, &id).await;
    if status == "error" {
        return Some(Outcome::Err(first_turn_error(&live)));
    }
    let mut out = base(&live, json!(status));
    out.insert("lastMessage".into(), last);
    out.insert("permission".into(), permission);
    Some(Outcome::Ok(Value::Object(out)))
}

fn first_turn_error(snapshot: &Value) -> String {
    snapshot
        .get("lastError")
        .and_then(Value::as_str)
        .unwrap_or("Initial prompt failed")
        .to_string()
}

/// `waitForAgentWithTimeout` as the tools report it: status, last message, the
/// pending permission and the live snapshot.
async fn wait(hub: &Arc<Hub>, id: &str) -> (String, Value, Value, Value) {
    let result = hub.wait_for_mcp(id, AGENT_WAIT_TIMEOUT).await;
    let live = hub.agent_snapshot(id).unwrap_or(result.snapshot.clone());
    if result.status == "timeout" {
        let items = hub.timeline_items(id).await.unwrap_or_default();
        let message = format!(
            "Awaiting the agent timed out after {}s. This does not mean the agent failed - it is still running. Call get_agent_status to check on it, or continue with other work if you will receive a finish notification.\n\nRecent activity:\n{}",
            AGENT_WAIT_TIMEOUT.as_secs(),
            crate::mcp::activity::recent_activity(&items)
        );
        let status = live["status"].as_str().unwrap_or("idle").to_string();
        return (status, json!(message), Value::Null, live);
    }
    let permission = result
        .snapshot
        .pointer("/pendingPermissions/0")
        .cloned()
        .unwrap_or(Value::Null);
    let status = match result.status.as_str() {
        // Node reports the lifecycle; a permission pause is still a running agent.
        "permission" => "running".to_string(),
        other => other.to_string(),
    };
    let last = result
        .last_message
        .map(Value::String)
        .unwrap_or(Value::Null);
    (status, last, permission, live)
}

/// `normalizeTopLevelCreateAgentArgs`: (relationship, workspace) for a legacy top-level
/// call. The legacy settings fold into `settings`.
fn legacy_top_level(
    args: &Map<String, Value>,
    settings: &mut Settings,
) -> Option<Result<(Value, Value), String>> {
    let a = Args(args);
    if let Some(mode) = a.string("mode")?.filter(|m| !m.is_empty()) {
        settings.mode = Some(mode.into());
    }
    if let Some(thinking) = a.string("thinking")?.filter(|t| !t.is_empty()) {
        settings.thinking = Some(thinking.into());
    }
    match args.get("features") {
        None => {}
        Some(Value::Object(f)) => settings.features = Some(f.clone()),
        Some(_) => return None,
    }
    let relationship = args.get("relationship").cloned();
    let workspace = args.get("workspace").cloned();
    match (relationship, workspace) {
        (Some(r), Some(w)) => return Some(Ok((r, w))),
        (None, None) => {}
        _ => {
            return Some(Err(
                "relationship and workspace must be provided together".into()
            ))
        }
    }
    let cwd = a.string("cwd")?.map(str::trim).unwrap_or("");
    if cwd.is_empty() {
        return Some(Err(
            "cwd is required for legacy top-level create_agent calls".into(),
        ));
    }
    let workspace = match legacy_worktree_target(args)? {
        Some(target) => {
            json!({ "kind": "create", "source": { "kind": "worktree", "cwd": cwd, "target": target } })
        }
        None => json!({ "kind": "create", "source": { "kind": "directory", "path": cwd } }),
    };
    Some(Ok((json!({ "kind": "detached" }), workspace)))
}

/// `resolveLegacyCreateAgentWorktreeTarget`: the nested target the legacy top-level
/// worktree fields stand for. Outer None: a value zod rejects.
fn legacy_worktree_target(args: &Map<String, Value>) -> Option<Option<Value>> {
    let a = Args(args);
    let text = |key: &str| -> Option<Option<&str>> { a.string(key) };
    let (name, branch, base, reference) = (
        text("worktreeName")?,
        text("branchName")?,
        text("baseBranch")?,
        text("refName")?,
    );
    if let Some(number) = args.get("githubPrNumber") {
        let number = number.as_u64().filter(|n| *n > 0)?;
        return Some(Some(
            json!({ "kind": "checkout-pr", "githubPrNumber": number }),
        ));
    }
    if let Some(reference) = reference.filter(|r| !r.is_empty()) {
        return Some(Some(
            json!({ "kind": "checkout-branch", "branch": reference }),
        ));
    }
    if [name, branch, base]
        .iter()
        .any(|v| v.is_some_and(|s| !s.is_empty()))
    {
        let mut target = json!({ "kind": "branch-off" });
        for (key, value) in [
            ("worktreeSlug", name),
            ("branchName", branch),
            ("baseBranch", base),
        ] {
            if let Some(value) = value {
                target[key] = json!(value);
            }
        }
        return Some(Some(target));
    }
    Some(None)
}

/// `resolveCreateAgentWorkspace`.
fn legacy_workspace(
    hub: &Arc<Hub>,
    caller: Option<&str>,
    workspace: &Value,
) -> Option<Result<Placement, String>> {
    let map = workspace.as_object()?;
    let a = Args(map);
    let caller_place = caller.and_then(|c| hub.agent_place(c));
    // `resolveScopedCwd(requested, { required: true })`.
    let scoped = |requested: Option<&str>| -> Option<Result<String, String>> {
        let requested = requested
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .filter(|_| !(caller_place.is_some() && crate::voice::callers::locks_cwd(caller)));
        match (&caller_place, requested) {
            (Some((parent, _)), None) => Some(Ok(parent.clone())),
            (Some((parent, _)), Some(path)) => Some(Ok(resolve_from(parent, path))),
            (None, None) => Some(Err("cwd is required".into())),
            (None, Some(path)) => Some(Ok(expand_user_path(path))),
        }
    };
    let empty = |workspace_id: Option<String>| Placement {
        cwd: None,
        source_cwd: None,
        workspace_id,
        worktree: None,
        detached: false,
    };
    match a.required_string("kind")? {
        "current" => {
            only_keys(map, &["kind", "cwd"])?;
            let Some(caller) = caller else {
                return Some(Err(
                    "workspace current requires an agent-scoped tool session".into(),
                ));
            };
            let (parent_cwd, Some(workspace_id)) = caller_place? else {
                return Some(Err(format!(
                    "Caller agent {caller} has no current workspace"
                )));
            };
            let cwd = match a
                .string("cwd")?
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .filter(|_| !crate::voice::callers::locks_cwd(Some(caller)))
            {
                None => parent_cwd,
                Some(path) => resolve_from(&parent_cwd, path),
            };
            let mut placement = empty(Some(workspace_id));
            placement.cwd = Some(cwd);
            Some(Ok(placement))
        }
        "existing" => {
            only_keys(map, &["kind", "workspaceId", "cwd"])?;
            let id = a.required_string("workspaceId")?;
            if id.is_empty() {
                return None;
            }
            let mut placement = empty(Some(id.to_string()));
            if let Some(cwd) = a.string("cwd")? {
                match scoped(Some(cwd))? {
                    Ok(cwd) => placement.cwd = Some(cwd),
                    Err(e) => return Some(Err(e)),
                }
            }
            Some(Ok(placement))
        }
        "create" => {
            only_keys(map, &["kind", "source"])?;
            let source = map.get("source")?.as_object()?;
            let s = Args(source);
            match s.required_string("kind")? {
                "directory" => {
                    only_keys(source, &["kind", "path"])?;
                    let cwd = match scoped(s.string("path")?)? {
                        Ok(cwd) => cwd,
                        Err(e) => return Some(Err(e)),
                    };
                    let mut placement = empty(None);
                    placement.source_cwd = Some(cwd);
                    Some(Ok(placement))
                }
                "worktree" => {
                    only_keys(source, &["kind", "cwd", "target"])?;
                    let cwd = match scoped(s.string("cwd")?)? {
                        Ok(cwd) => cwd,
                        Err(e) => return Some(Err(e)),
                    };
                    let mut placement = empty(None);
                    placement.source_cwd = Some(cwd);
                    placement.worktree = Some(worktree_target(source.get("target")?)?);
                    Some(Ok(placement))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// An MCP worktree target as `create_agent_request.worktree`, when the session form
/// expresses it exactly (branch-off names the worktree and its branch alike).
fn worktree_target(target: &Value) -> Option<Value> {
    let map = target.as_object()?;
    let a = Args(map);
    let non_empty = |key: &str| -> Option<Option<String>> {
        match a.string(key)? {
            Some("") => None,
            other => Some(other.map(str::to_owned)),
        }
    };
    match a.required_string("kind")? {
        "branch-off" => {
            only_keys(map, &["kind", "worktreeSlug", "branchName", "baseBranch"])?;
            let (slug, branch) = (non_empty("worktreeSlug")?, non_empty("branchName")?);
            // A slug apart from its branch, or neither, only the front's own
            // provisioning carries (FROGG_RS_NATIVE_WORKSPACES).
            let native = crate::workspaces::registry::global().is_some();
            let mut out = match (slug, branch) {
                (Some(s), Some(b)) if s != b => {
                    native.then_some(())?;
                    json!({ "mode": "branch-off", "newBranch": s, "branchName": b })
                }
                (Some(s), _) | (None, Some(s)) => json!({ "mode": "branch-off", "newBranch": s }),
                (None, None) => {
                    native.then_some(())?;
                    json!({ "mode": "branch-off" })
                }
            };
            if let Some(base) = non_empty("baseBranch")? {
                out["base"] = json!(base);
            }
            Some(out)
        }
        "checkout-branch" => {
            only_keys(map, &["kind", "branch"])?;
            Some(json!({ "mode": "checkout-branch", "branch": non_empty("branch")?? }))
        }
        "checkout-pr" => {
            only_keys(map, &["kind", "githubPrNumber"])?;
            let number = map.get("githubPrNumber")?.as_u64().filter(|n| *n > 0)?;
            Some(json!({ "mode": "checkout-pr", "prNumber": number }))
        }
        _ => None,
    }
}

async fn send_agent_prompt(
    hub: &Arc<Hub>,
    caller: Option<&str>,
    args: &Map<String, Value>,
) -> Option<Outcome> {
    let a = Args(args);
    let id = held(hub, &a)?;
    let prompt = a.required_string("prompt")?;
    let mode = a.string("sessionMode")?;
    let background = a.bool("background")?.unwrap_or(caller.is_some());
    let notify = a.bool("notifyOnFinish")?.unwrap_or(caller.is_some());
    if let Some(mode) = mode {
        let reply = hub
            .request(
                json!({ "type": "set_agent_mode_request", "requestId": "mcp-send",
                             "agentId": id, "modeId": mode }),
            )
            .await;
        if let Some(e) = reply
            .as_ref()
            .and_then(|r| r.pointer("/payload/error"))
            .and_then(Value::as_str)
        {
            return Some(Outcome::Err(e.to_string()));
        }
    }
    if let Err(e) = hub.prompt_for_mcp(&id, prompt, caller).await {
        return Some(Outcome::Err(e));
    }
    let notify = caller.filter(|_| notify && background);
    if let Some(caller) = notify {
        hub.notify_on_finish(&id, caller, false);
    }
    if !background {
        let (status, last, permission, _) = wait(hub, &id).await;
        return Some(Outcome::Ok(json!({
            "success": true, "status": status, "lastMessage": last, "permission": permission,
        })));
    }
    let status = hub
        .agent_snapshot(&id)
        .and_then(|s| s.get("status").cloned())
        .unwrap_or(json!("idle"));
    let mut out =
        json!({ "success": true, "status": status, "lastMessage": null, "permission": null });
    if notify.is_some() {
        out["guidance"] = json!(FINISH_GUIDANCE_PROMPT);
    }
    Some(Outcome::Ok(out))
}

/// `toAgentListItemPayload`.
fn list_item(agent: &Value) -> Value {
    let get = |k: &str| agent.get(k).cloned().unwrap_or(Value::Null);
    let id = agent["id"].as_str().unwrap_or("");
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert(
        "shortId".into(),
        json!(id.chars().take(7).collect::<String>()),
    );
    out.insert("title".into(), get("title"));
    out.insert("provider".into(), get("provider"));
    let model = agent
        .pointer("/runtimeInfo/model")
        .filter(|m| !m.is_null())
        .cloned()
        .unwrap_or_else(|| get("model"));
    out.insert("model".into(), model);
    out.insert("thinkingOptionId".into(), get("thinkingOptionId"));
    if let Some(v) = agent.get("effectiveThinkingOptionId") {
        out.insert("effectiveThinkingOptionId".into(), v.clone());
    }
    for key in [
        "status",
        "cwd",
        "createdAt",
        "updatedAt",
        "lastUserMessageAt",
        "archivedAt",
    ] {
        out.insert(key.into(), get(key));
    }
    out.insert(
        "requiresAttention".into(),
        agent
            .get("requiresAttention")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or(json!(false)),
    );
    out.insert("attentionReason".into(), get("attentionReason"));
    out.insert("attentionTimestamp".into(), get("attentionTimestamp"));
    out.insert("labels".into(), get("labels"));
    if agent.get("providerUnavailable") == Some(&json!(true)) {
        out.insert("providerUnavailable".into(), json!(true));
    }
    Value::Object(out)
}

fn millis(value: &Value) -> i64 {
    crate::workspaces::forge::parse_optional_time(value.as_str())
}

/// `resolveAgentListActivityTime`.
fn activity_time(item: &Value) -> i64 {
    [
        "updatedAt",
        "lastUserMessageAt",
        "attentionTimestamp",
        "archivedAt",
        "createdAt",
    ]
    .iter()
    .map(|k| millis(&item[*k]))
    .max()
    .unwrap_or(0)
}

/// `isSameOrDescendantPath`.
fn same_or_descendant(root: &str, path: &str) -> bool {
    let plain = |p: &str| {
        let p = p.replace('\\', "/");
        p.strip_suffix('/').map(str::to_owned).unwrap_or(p)
    };
    let (mut root, mut path) = (plain(root), plain(path));
    let drive = |p: &str| p.as_bytes().get(1) == Some(&b':');
    if drive(&root) || drive(&path) {
        root = root.to_lowercase();
        path = path.to_lowercase();
    }
    path == root || path.starts_with(&format!("{root}/"))
}

fn list_agents(hub: &Arc<Hub>, caller: Option<&str>, args: &Map<String, Value>) -> Option<Outcome> {
    let a = Args(args);
    let include_archived = a.bool("includeArchived")?.unwrap_or(false);
    let since_hours = match args.get("sinceHours") {
        None => 48,
        Some(v) => v.as_i64().filter(|h| (1..=24 * 30).contains(h))?,
    };
    let limit = match args.get("limit") {
        None => 50,
        Some(v) => v.as_i64().filter(|l| (1..=200).contains(l))? as usize,
    };
    let statuses: Option<Vec<String>> = match args.get("statuses") {
        None => None,
        Some(Value::Array(items)) => Some(
            items
                .iter()
                .map(|s| {
                    s.as_str()
                        .filter(|s| STATUSES.contains(s))
                        .map(str::to_owned)
                })
                .collect::<Option<Vec<_>>>()?,
        ),
        Some(_) => return None,
    };
    let requested = match a.string("cwd")?.map(str::trim).filter(|c| !c.is_empty()) {
        Some(cwd) => Some(expand_user_path(cwd)),
        None => caller.and_then(|c| hub.agent_place(c)).map(|(cwd, _)| cwd),
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let since = now - since_hours * 3_600_000;
    let rank = |s: &Value| {
        STATUSES
            .iter()
            .position(|x| Some(*x) == s.as_str())
            .map(|i| [1, 2, 0, 3, 4][i])
            .unwrap_or(999)
    };
    let mut agents: Vec<Value> = hub
        .agent_snapshots()
        .iter()
        .filter(|s| {
            include_archived
                || (s.get("archivedAt").is_none_or(Value::is_null)
                    && s.get("providerUnavailable") != Some(&json!(true)))
        })
        .map(list_item)
        .filter(|item| {
            requested
                .as_deref()
                .is_none_or(|root| same_or_descendant(root, item["cwd"].as_str().unwrap_or("")))
        })
        .filter(|item| {
            statuses
                .as_ref()
                // An empty list asks for every status.
                .is_none_or(|s| s.is_empty() || s.iter().any(|x| item["status"] == json!(x)))
        })
        .filter(|item| item["archivedAt"].is_null() || activity_time(item) >= since)
        .collect();
    agents.sort_by(|a, b| {
        let attention = |v: &Value| v["requiresAttention"] == json!(true);
        attention(b)
            .cmp(&attention(a))
            .then(rank(&a["status"]).cmp(&rank(&b["status"])))
            .then(activity_time(b).cmp(&activity_time(a)))
    });
    agents.truncate(limit);
    Some(Outcome::Ok(json!({ "agents": agents })))
}

fn list_pending_permissions(hub: &Arc<Hub>) -> Outcome {
    let permissions: Vec<Value> = hub
        .agent_snapshots()
        .iter()
        .filter(|s| s.get("archivedAt").is_none_or(Value::is_null))
        .flat_map(|s| {
            let requests = s["pendingPermissions"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            requests.into_iter().map(move |request| {
                json!({ "agentId": s["id"], "status": s["status"], "request": request })
            })
        })
        .collect();
    Outcome::Ok(json!({ "permissions": permissions }))
}

async fn update_agent(hub: &Arc<Hub>, args: &Map<String, Value>) -> Option<Outcome> {
    let a = Args(args);
    let id = held(hub, &a)?;
    let name = a.string("name")?;
    let labels = string_record(args.get("labels"))?;
    let settings = match args.get("settings") {
        None => Map::new(),
        Some(Value::Object(s)) => s.clone(),
        Some(_) => return None,
    };
    only_keys(
        &settings,
        &["modeId", "model", "thinkingOptionId", "features"],
    )?;
    let s = Args(&settings);
    let mode = s.string("modeId")?;
    let nullable = |key: &str| -> Option<Option<Value>> {
        match settings.get(key) {
            None => Some(None),
            Some(v @ (Value::Null | Value::String(_))) => Some(Some(v.clone())),
            Some(_) => None,
        }
    };
    let (model, thinking) = (nullable("model")?, nullable("thinkingOptionId")?);
    let features = match settings.get("features") {
        None => None,
        Some(Value::Object(f)) => Some(f.clone()),
        Some(_) => return None,
    };
    let mut requests = Vec::new();
    if let Some(mode) = mode {
        requests.push(json!({ "type": "set_agent_mode_request", "modeId": mode }));
    }
    if let Some(model) = model {
        requests.push(json!({ "type": "set_agent_model_request", "modelId": model }));
    }
    if let Some(thinking) = thinking {
        requests
            .push(json!({ "type": "set_agent_thinking_request", "thinkingOptionId": thinking }));
    }
    // In one request: they are all checked before the first is applied.
    if let Some(features) = features.filter(|f| !f.is_empty()) {
        requests.push(json!({ "type": "agent.config.apply.request",
                              "config": { "featureValues": features } }));
    }
    for mut request in requests {
        request["requestId"] = json!("mcp-update_agent");
        request["agentId"] = json!(id);
        let reply = hub.request(request).await;
        if let Some(e) = reply
            .as_ref()
            .and_then(|r| r.pointer("/payload/error"))
            .and_then(Value::as_str)
        {
            return Some(Outcome::Err(e.to_string()));
        }
    }
    if name.is_some() || labels.is_some() {
        let mut request = json!({ "type": "update_agent_request", "requestId": "mcp-update_agent",
                                  "agentId": id });
        if let Some(name) = name {
            request["name"] = json!(name);
        }
        if let Some(labels) = labels {
            request["labels"] = Value::Object(labels);
        }
        let reply = hub.request(request).await;
        if let Some(e) = reply
            .as_ref()
            .and_then(|r| r.pointer("/payload/error"))
            .and_then(Value::as_str)
        {
            return Some(Outcome::Err(e.to_string()));
        }
    }
    Some(Outcome::Ok(json!({ "success": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_targets_map_to_the_session_form() {
        assert_eq!(
            worktree_target(
                &json!({ "kind": "branch-off", "branchName": "feat", "baseBranch": "main" })
            ),
            Some(json!({ "mode": "branch-off", "newBranch": "feat", "base": "main" }))
        );
        assert_eq!(
            worktree_target(
                &json!({ "kind": "branch-off", "worktreeSlug": "a", "branchName": "b" })
            ),
            None
        );
        assert_eq!(worktree_target(&json!({ "kind": "branch-off" })), None);
        assert_eq!(
            worktree_target(&json!({ "kind": "checkout-pr", "githubPrNumber": 7 })),
            Some(json!({ "mode": "checkout-pr", "prNumber": 7 }))
        );
    }

    #[test]
    fn provider_models_and_paths() {
        assert_eq!(
            provider_model(" claude/opus "),
            Some(("claude".into(), "opus".into()))
        );
        assert_eq!(provider_model("claude"), None);
        assert_eq!(provider_model("claude/"), None);
        assert_eq!(resolve_from("/a/b", "../c"), "/a/c");
        assert!(same_or_descendant("/", "/a"));
        assert!(same_or_descendant("C:\\Repo", "c:/repo/x"));
        assert!(same_or_descendant("/a", "/a/b"));
        assert!(!same_or_descendant("/a", "/ab"));
    }

    #[tokio::test]
    async fn native_agent_tools_drive_the_hub() {
        let home = std::env::temp_dir().join(format!("frogg-mcp-tools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let cwd = home.to_string_lossy().into_owned();
        let services = Services {
            agents: Some(Hub::load(&home)),
            ..Default::default()
        };
        let hub = services.agents.clone().unwrap();
        let args = |v: Value| v.as_object().unwrap().clone();
        // A top-level foreground create waits for the first turn.
        let created = call(
            &services,
            None,
            "create_agent",
            &args(json!({
                "title": "Top", "provider": "mock/m1",
                "initialPrompt": "Say 'hello world' and nothing else",
                "relationship": { "kind": "detached" },
                "workspace": { "kind": "create", "source": { "kind": "directory", "path": cwd } },
            })),
        )
        .await;
        let Some(Outcome::Ok(created)) = created else {
            panic!("create_agent not served")
        };
        assert_eq!(created["status"], "idle");
        assert_eq!(created["lastMessage"], "hello world");
        assert_eq!(created["type"], "mock");
        let id = created["agentId"].as_str().unwrap().to_string();
        assert_eq!(hub.agent_snapshot(&id).unwrap()["model"], "m1");

        let Some(Outcome::Ok(listed)) =
            call(&services, None, "list_agents", &args(json!({}))).await
        else {
            panic!()
        };
        assert_eq!(listed["agents"][0]["id"], json!(id));
        assert_eq!(listed["agents"][0]["shortId"], json!(&id[..7]));

        let Some(Outcome::Ok(updated)) = call(
            &services,
            None,
            "update_agent",
            &args(
                json!({ "agentId": id, "name": "Renamed", "labels": { "team": "infra" },
                          "settings": { "features": { "f": true } } }),
            ),
        )
        .await
        else {
            panic!()
        };
        assert_eq!(updated, json!({ "success": true }));
        let snapshot = hub.agent_snapshot(&id).unwrap();
        assert_eq!(snapshot["title"], "Renamed");
        assert_eq!(snapshot["labels"]["team"], "infra");

        // Unknown ids and unparsed arguments are Node's.
        assert!(call(
            &services,
            None,
            "kill_agent",
            &args(json!({ "agentId": "nope" }))
        )
        .await
        .is_none());
        assert!(
            call(&services, None, "list_agents", &args(json!({ "limit": 0 })))
                .await
                .is_none()
        );

        let Some(Outcome::Ok(killed)) = call(
            &services,
            None,
            "kill_agent",
            &args(json!({ "agentId": id })),
        )
        .await
        else {
            panic!()
        };
        assert_eq!(killed, json!({ "success": true }));
        assert_eq!(hub.agent_snapshot(&id).unwrap()["status"], "closed");

        // A failed first turn is the tool's error.
        let failed = call(
            &services,
            None,
            "create_agent",
            &args(json!({
                "title": "Fails", "provider": "mock/m1",
                "initialPrompt": "emit a turn failure",
                "cwd": cwd,
            })),
        )
        .await;
        let Some(Outcome::Err(error)) = failed else {
            panic!("expected a tool error")
        };
        assert_eq!(error, "Requested fake provider failure");
        let _ = std::fs::remove_dir_all(&home);
    }
}
