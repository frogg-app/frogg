//! `tools/call` bodies for the tools whose backing state is native (`frogg-tools.ts`).
//!
//! A call returns None when this front cannot answer it exactly as Node would: the tool
//! is not ported, its service is still Node's (flag off), or the arguments are not ones
//! this module parses with certainty. Node then runs it, so its input validation and
//! errors stay the reference.

use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::agents::Hub;
use crate::terminals::Registry;

#[path = "agent_tools.rs"]
mod agent_tools;
#[path = "provider_tools.rs"]
mod provider_tools;
#[path = "workspace_tools.rs"]
mod workspace_tools;

/// The native services a call may use; None when that area is still Node's.
#[derive(Clone, Default)]
pub struct Services {
    pub agents: Option<Arc<Hub>>,
    pub terminals: Option<Arc<Registry>>,
}

/// One tool call's outcome before MCP framing.
enum Outcome {
    Ok(Value),
    /// A thrown handler error: `McpServer.createToolError`.
    Err(String),
}

/// `toMcpToolResult(addModelVisibleStructuredContent(..))` / `createToolError`.
fn to_result(outcome: Outcome) -> Value {
    match outcome {
        Outcome::Ok(structured) => json!({
            "content": [{ "type": "text", "text": model_text(&structured) }],
            "structuredContent": structured,
        }),
        Outcome::Err(message) => json!({
            "content": [{ "type": "text", "text": message }],
            "isError": true,
        }),
    }
}

/// `formatStructuredContentForModel`.
pub(super) fn model_text(structured: &Value) -> String {
    let pretty = serde_json::to_string_pretty(structured).unwrap_or_default();
    let Some(record) = structured.as_object() else {
        return pretty;
    };
    let mut summary = Vec::new();
    for (key, value) in record {
        let Some(items) = value.as_array() else {
            continue;
        };
        summary.push(format!("{key}_count={}", items.len()));
        let ids: Vec<&str> = items
            .iter()
            .filter_map(|item| item.get("id").and_then(Value::as_str))
            .filter(|id| !id.is_empty())
            .collect();
        if !ids.is_empty() && ids.len() == items.len() {
            summary.push(format!("{key}_ids={}", ids.join(",")));
        }
    }
    if summary.is_empty() {
        pretty
    } else {
        format!("{}\n\n{pretty}", summary.join("\n"))
    }
}

/// Typed reads of a zod-validated argument object. Each returns None (leave the call to
/// Node) for a value zod would reject or coerce differently.
struct Args<'a>(&'a Map<String, Value>);

impl<'a> Args<'a> {
    fn string(&self, key: &str) -> Option<Option<&'a str>> {
        match self.0.get(key) {
            None => Some(None),
            Some(Value::String(s)) => Some(Some(s.as_str())),
            Some(_) => None,
        }
    }
    fn required_string(&self, key: &str) -> Option<&'a str> {
        self.string(key)?
    }
    fn bool(&self, key: &str) -> Option<Option<bool>> {
        match self.0.get(key) {
            None => Some(None),
            Some(Value::Bool(b)) => Some(Some(*b)),
            Some(_) => None,
        }
    }
    /// A `z.number()` this module handles: integers only.
    fn int(&self, key: &str) -> Option<Option<i64>> {
        match self.0.get(key) {
            None => Some(None),
            Some(v) => v.as_i64().map(Some),
        }
    }
}

/// Node's tool host, for the state it still owns (Node agents, workspace minting).
pub struct NodeHost<'a> {
    pub proxy: &'a crate::http_proxy::HttpProxy,
    pub upstream: &'a str,
    pub secret: &'a str,
}

impl NodeHost<'_> {
    /// `/internal/front/mcp-host`: one op against Node's services.
    async fn op(&self, body: Value) -> Option<Value> {
        let header = (crate::http_proxy::FRONT_SECRET_HEADER, self.secret);
        match self
            .proxy
            .post_json(self.upstream, "/internal/front/mcp-host", header, &body)
            .await
        {
            Some((200, reply)) => Some(reply),
            _ => None,
        }
    }
}

/// The caller agent's cwd and workspace: native agents, then Node's agent manager.
/// Outer None: unknown (Node unreachable); inner None: no such agent.
async fn caller_place(
    services: &Services,
    node: &NodeHost<'_>,
    caller: &str,
) -> Option<Option<(String, Option<String>)>> {
    // Agents created through this endpoint before the agent tools are native live in
    // Node even with native agents on, so a miss here asks Node.
    if let Some(place) = services
        .agents
        .as_ref()
        .and_then(|hub| hub.agent_place(caller))
    {
        return Some(Some(place));
    }
    let reply = node
        .op(json!({ "op": "caller", "callerAgentId": caller }))
        .await?;
    let place = reply.get("caller").filter(|c| c.is_object());
    Some(place.and_then(|c| {
        Some((
            c.get("cwd")?.as_str()?.to_string(),
            c.get("workspaceId")
                .and_then(Value::as_str)
                .map(str::to_owned),
        ))
    }))
}

/// Answers `tools/call` params for `caller`, or None to leave it to Node.
pub async fn call(
    services: &Services,
    node: &NodeHost<'_>,
    caller: Option<&str>,
    params: &Value,
) -> Option<Value> {
    let name = params.get("name")?.as_str()?;
    let empty = Map::new();
    let args = match params.get("arguments") {
        None => &empty,
        Some(Value::Object(map)) => map,
        Some(_) => return None,
    };
    if name == "speak" {
        return speak_tool(caller, &Args(args)).await;
    }
    if name.starts_with("browser_") {
        return browser_tool(services, node, caller, name, args).await;
    }
    let outcome = match name {
        "list_terminals" | "create_terminal" | "kill_terminal" | "capture_terminal"
        | "send_terminal_keys" => terminal_tool(services, node, caller, name, &Args(args)).await?,
        "get_agent_status" | "cancel_agent" | "archive_agent" | "set_agent_mode" => {
            agent_tool(services, name, &Args(args)).await?
        }
        "create_agent"
        | "send_agent_prompt"
        | "list_agents"
        | "kill_agent"
        | "update_agent"
        | "get_agent_activity"
        | "list_pending_permissions"
        | "respond_to_permission" => agent_tools::call(services, caller, name, args).await?,
        "list_providers" | "list_models" | "inspect_provider" => {
            provider_tools::call(services, node, caller, name, args).await?
        }
        "create_workspace" | "list_workspaces" | "archive_workspace" | "rename_workspace" => {
            workspace_tools::call(services, node, caller, name, args).await?
        }
        "list_workspace_scripts" | "start_workspace_script" | "stop_workspace_script" => {
            script_tool(name, &Args(args)).await?
        }
        n if n.starts_with("todo_") => return todo_tool(services, node, caller, name, args).await,
        "list_connectors" | "call_connector_tool" => {
            return connector_tool(caller, name, &Args(args)).await
        }
        _ => return None,
    };
    tracing::debug!(tool = name, "agent MCP tool served natively");
    Some(to_result(outcome))
}

/// `speak`: plays through the caller's voice mode and returns once it has played.
/// Arguments outside the schema (Node's validation error) are left to Node.
async fn speak_tool(caller: Option<&str>, args: &Args<'_>) -> Option<Value> {
    let text = args.required_string("text")?.trim();
    if text.is_empty() || text.chars().count() > 4000 {
        return None;
    }
    let outcome = match caller {
        None => Outcome::Err("speak is only available to agent-scoped tool sessions".into()),
        Some(caller) => {
            match crate::voice::callers::speak(caller, text, crate::voice::callers::Source::Mcp) {
                Some(done) => {
                    done.await;
                    tracing::debug!(tool = "speak", "agent MCP tool served natively");
                    return Some(json!({ "content": [], "structuredContent": { "ok": true } }));
                }
                None => Outcome::Err(format!(
                    "No speak handler registered for your session '{caller}'"
                )),
            }
        }
    };
    Some(to_result(outcome))
}

/// `connector-tools.ts` `errorResult`.
fn connector_error(code: &str, message: &str) -> Value {
    let payload = json!({ "error": { "code": code, "message": message } });
    json!({ "content": [{ "type": "text", "text": payload.to_string() }],
        "structuredContent": payload, "isError": true })
}

/// `list_connectors` / `call_connector_tool` against the native plugin service; None (Node's
/// own plugin service answers) when plugins are not native.
async fn connector_tool(caller: Option<&str>, name: &str, args: &Args<'_>) -> Option<Value> {
    let service = crate::plugins::service::PluginService::global()?;
    if name == "list_connectors" {
        let connectors = service.list_agent_connectors().await;
        return Some(json!({ "content": [],
            "structuredContent": { "connectors": connectors } }));
    }
    let connector = args.required_string("connectorId")?;
    let tool = args.required_string("tool")?;
    let arguments = match args.0.get("arguments") {
        None => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        Some(_) => return None,
    };
    let Some(caller) = caller else {
        return Some(connector_error(
            "invalid_request",
            "Connector tools are only available to agents running on a Frogg host",
        ));
    };
    tracing::debug!(tool = name, "agent MCP tool served natively");
    Some(
        match service
            .call_agent_tool(connector, tool, arguments, caller)
            .await
        {
            Ok(result) => json!({ "content": [], "structuredContent": { "result": result } }),
            Err((code, message)) => connector_error(&code, &message),
        },
    )
}

/// Changes committed natively, waiting to be relayed to Node's to-do listeners.
static TODO_CHANGES: std::sync::Mutex<Vec<super::todo::TodoChange>> =
    std::sync::Mutex::new(Vec::new());

/// The store for `hub`'s home, built once per home: its lock serialises every native write.
pub(crate) fn todo_store(hub: &Arc<Hub>) -> Arc<super::todo::TodoStore> {
    type Stores = std::collections::HashMap<std::path::PathBuf, Arc<super::todo::TodoStore>>;
    static STORES: std::sync::OnceLock<std::sync::Mutex<Stores>> = std::sync::OnceLock::new();
    let weak = Arc::downgrade(hub);
    let mut stores = STORES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    stores
        .entry(hub.home().to_path_buf())
        .or_insert_with(|| {
            Arc::new(
                super::todo::TodoStore::new(hub.home())
                    .with_agent_running(move |id| {
                        weak.upgrade().is_some_and(|h| h.agent_running(id))
                    })
                    .with_on_change(|change| {
                        super::todo_session::publish(change.payload());
                        if change.removed_id.is_none() {
                            TODO_CHANGES.lock().unwrap().push(change);
                        }
                    }),
            )
        })
        .clone()
}

/// The to-do tools (`todo-tools.ts`), native when the hub holds the caller: claims and
/// `stale` flags then read the same agents clients see. Each committed change goes to
/// Node (`todo-changed`) so its session listeners push `project_todo_changed`.
async fn todo_tool(
    services: &Services,
    node: &NodeHost<'_>,
    caller: Option<&str>,
    name: &str,
    args: &Map<String, Value>,
) -> Option<Value> {
    let hub = services.agents.as_ref()?;
    let caller = caller?;
    let snapshot = hub.agent_snapshot(caller)?;
    let resolved = match snapshot.get("workspaceId").and_then(Value::as_str) {
        None => Err(format!("Caller agent {caller} has no current workspace")),
        Some(workspace_id) => {
            let record = crate::store::registry::load_workspaces(
                &hub.home().join("projects").join("workspaces.json"),
            )
            .into_iter()
            .find(|w| w.workspace_id == workspace_id);
            match record {
                None => Err(format!("Workspace not found: {workspace_id}")),
                Some(w) => Ok(super::todo::TodoCaller {
                    project_id: w.project_id,
                    agent_id: caller.to_string(),
                    session_id: snapshot
                        .pointer("/persistence/sessionId")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    workspace_id: workspace_id.to_string(),
                    branch: w.branch,
                }),
            }
        }
    };
    let store = todo_store(hub);
    let result = super::todo::call(&store, name, args, resolved).await;
    relay_todo_changes(node).await;
    if result.is_some() {
        tracing::debug!(tool = name, "agent MCP tool served natively");
    }
    result
}

/// Each committed native change goes to Node (`todo-changed`) for its session listeners.
async fn relay_todo_changes(node: &NodeHost<'_>) {
    let changes = std::mem::take(&mut *TODO_CHANGES.lock().unwrap());
    for change in changes {
        let body =
            json!({ "op": "todo-changed", "projectId": change.project_id, "item": change.item });
        if node.op(body).await.is_none() {
            tracing::warn!("could not relay a native to-do change to Node");
        }
    }
}

/// A to-do tool against `project_id` for a caller that is not an agent (the connector):
/// list, get and create only read the project from the caller.
pub(super) async fn todo_for_project(
    hub: &Arc<Hub>,
    node: &NodeHost<'_>,
    project_id: &str,
    name: &str,
    args: &Map<String, Value>,
) -> Option<Value> {
    if !matches!(name, "todo_list" | "todo_get" | "todo_create") {
        return None;
    }
    let caller = super::todo::TodoCaller {
        project_id: project_id.to_string(),
        agent_id: String::new(),
        session_id: None,
        workspace_id: String::new(),
        branch: None,
    };
    let result = super::todo::call(&todo_store(hub), name, args, Ok(caller)).await;
    relay_todo_changes(node).await;
    result
}

/// The `browser_*` tools, when a browser host is connected to this front (`browser`).
async fn browser_tool(
    services: &Services,
    node: &NodeHost<'_>,
    caller: Option<&str>,
    name: &str,
    args: &Map<String, Value>,
) -> Option<Value> {
    let standalone = node.upstream.is_empty();
    if crate::browser::global().host_count() == 0 && !standalone {
        return None;
    }
    let place = match caller {
        Some(caller) => caller_place(services, node, caller).await?,
        None => None,
    };
    let (cwd, workspace_id) = place.map_or((None, None), |(cwd, ws)| (Some(cwd), ws));
    let caller = crate::browser::tools::Caller {
        agent_id: caller.map(str::to_owned),
        cwd,
        workspace_id,
    };
    crate::browser::tools::call(name, args, caller, standalone).await
}

/// The workspace script tools, when scripts are native (`scripts::service`).
async fn script_tool(name: &str, args: &Args<'_>) -> Option<Outcome> {
    let scripts = crate::scripts::service::global()?;
    let workspace_id = args.required_string("workspaceId")?;
    if name == "list_workspace_scripts" {
        return Some(match scripts.payloads_for(workspace_id).await {
            Ok(list) => Outcome::Ok(json!({ "scripts": list })),
            Err(e) => Outcome::Err(e),
        });
    }
    let script_name = args
        .required_string("scriptName")
        .filter(|s| !s.is_empty())?;
    let result = if name == "start_workspace_script" {
        scripts.start(workspace_id, script_name).await
    } else {
        scripts.stop(workspace_id, script_name).await
    };
    Some(match result {
        Ok(script) => Outcome::Ok(json!({ "script": script })),
        Err(e) => Outcome::Err(e),
    })
}

/// `resolveScopedCwd`. None: a path form this module does not resolve.
async fn scoped_cwd(
    services: &Services,
    node: &NodeHost<'_>,
    caller: Option<&str>,
    requested: Option<&str>,
) -> Option<Result<(String, Option<String>), String>> {
    // A voice caller's `allowCustomCwd: false`: the parent's cwd.
    let requested = requested
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .filter(|_| !crate::voice::callers::locks_cwd(caller));
    let absolute = |path: &str| path.starts_with('/').then(|| normalize(path));
    match caller {
        Some(caller) => {
            let Some((parent_cwd, workspace)) = caller_place(services, node, caller).await? else {
                return Some(Err(format!("Parent agent {caller} not found")));
            };
            let cwd = match requested {
                None => parent_cwd,
                Some(path) if path.starts_with('~') => return None,
                Some(path) => {
                    absolute(path).unwrap_or_else(|| normalize(&format!("{parent_cwd}/{path}")))
                }
            };
            Some(Ok((cwd, workspace)))
        }
        None => match requested {
            None => Some(Err("cwd is required".into())),
            Some(path) => Some(Ok((absolute(path)?, None))),
        },
    }
}

/// `path.resolve` for an absolute POSIX path: lexical `.`/`..`, no trailing slash.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

fn terminal_summary(info: &crate::terminals::Info) -> Value {
    json!({ "id": info.id, "name": info.name, "cwd": info.cwd })
}

async fn terminal_tool(
    services: &Services,
    node: &NodeHost<'_>,
    caller: Option<&str>,
    name: &str,
    args: &Args<'_>,
) -> Option<Outcome> {
    let registry = services.terminals.as_ref()?;
    let not_found = |id: &str| Outcome::Err(format!("Terminal {id} not found"));
    let summaries = |list: Vec<crate::terminals::Info>| {
        Value::Array(list.iter().map(terminal_summary).collect())
    };
    Some(match name {
        "list_terminals" => {
            let cwd = args.string("cwd")?;
            if args.bool("all")?.unwrap_or(false) {
                Outcome::Ok(json!({ "terminals": summaries(registry.list(None, None)) }))
            } else {
                match scoped_cwd(services, node, caller, cwd).await? {
                    Err(e) => Outcome::Err(e),
                    Ok((cwd, _)) => Outcome::Ok(
                        json!({ "terminals": summaries(registry.list(Some(&cwd), None)) }),
                    ),
                }
            }
        }
        "create_terminal" => {
            let (cwd, name) = (args.string("cwd")?, args.string("name")?);
            let (cwd, caller_workspace) = match scoped_cwd(services, node, caller, cwd).await? {
                Err(e) => return Some(Outcome::Err(e)),
                Ok(place) => place,
            };
            // `resolveTerminalWorkspaceId`: the caller's workspace, else one minted for cwd.
            let workspace_id = match caller_workspace {
                Some(id) => id,
                None => {
                    let reply = node
                        .op(json!({ "op": "ensure-workspace", "cwd": cwd }))
                        .await?;
                    match (
                        reply.get("workspaceId").and_then(Value::as_str),
                        reply.get("error"),
                    ) {
                        (Some(id), _) => id.to_string(),
                        (None, Some(Value::String(e))) => return Some(Outcome::Err(e.clone())),
                        _ => return None,
                    }
                }
            };
            let launch = crate::terminals::resolve_launch_for_host(None, &[], None);
            let name = name.map(str::trim).filter(|n| !n.is_empty());
            match registry.create(crate::terminals::Create {
                cwd: &cwd,
                workspace_id: &workspace_id,
                name,
                launch: &launch,
                explicit_command: false,
                rows: 24,
                cols: 80,
            }) {
                Ok(info) => Outcome::Ok(terminal_summary(&info)),
                Err(e) => Outcome::Err(e.to_string()),
            }
        }
        // By id: a terminal this registry does not hold may be one Node made before.
        "kill_terminal" => {
            let id = args.required_string("terminalId")?;
            if !registry.contains(id) {
                return None;
            }
            if registry.kill(id) {
                Outcome::Ok(json!({ "success": true }))
            } else {
                not_found(id)
            }
        }
        "capture_terminal" => {
            let id = args.required_string("terminalId")?;
            let (start, end) = (args.int("start")?, args.int("end")?);
            let scrollback = args.bool("scrollback")?.unwrap_or(false);
            // Captures are always plain text here.
            args.bool("stripAnsi")?;
            if !registry.contains(id) {
                return None;
            }
            let start = if scrollback { Some(0) } else { start };
            match registry.capture(id, start, end) {
                None => not_found(id),
                Some((lines, total)) => Outcome::Ok(json!({
                    "terminalId": id, "lines": lines, "totalLines": total,
                })),
            }
        }
        "send_terminal_keys" => {
            let id = args.required_string("terminalId")?;
            let keys = args.required_string("keys")?;
            let literal = args.bool("literal")?.unwrap_or(false);
            let session = registry.session(id)?;
            let data = if literal { keys } else { key_token(keys) };
            if let Err(e) = session.write_input(data.as_bytes()) {
                return Some(Outcome::Err(e.to_string()));
            }
            Outcome::Ok(json!({ "success": true }))
        }
        _ => return None,
    })
}

/// One Hub request as a client would send it; the session message it answers with.
async fn hub_request(hub: &Arc<Hub>, request: Value) -> Option<Value> {
    let conn = crate::agents::ConnRef::default();
    let frames = match hub.dispatch(&request, &conn) {
        crate::agents::Dispatch::Now(frames) => frames,
        crate::agents::Dispatch::Later(future) => future.await,
    };
    frames
        .into_iter()
        .find_map(|frame| frame.get("message").cloned())
}

/// Agent tools for agents the native Hub holds (by exact id, as Node's `getAgent`). An id
/// it does not hold may be an agent Node made through this endpoint: Node answers.
async fn agent_tool(services: &Services, name: &str, args: &Args<'_>) -> Option<Outcome> {
    let hub = services.agents.as_ref()?;
    let id = args.required_string("agentId")?;
    hub.agent_place(id)?;
    let request_id = format!("mcp-{name}");
    let fetch = json!({ "type": "fetch_agent_request", "requestId": request_id, "agentId": id });
    let snapshot = hub_request(hub, fetch)
        .await?
        .pointer("/payload/agent")?
        .clone();
    let payload_error = |reply: &Value| {
        let payload = reply.get("payload")?;
        payload
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    Some(match name {
        "get_agent_status" => Outcome::Ok(json!({
            "status": snapshot.get("status").cloned().unwrap_or(Value::Null),
            "snapshot": snapshot,
        })),
        "cancel_agent" => {
            let running = snapshot.get("status").and_then(Value::as_str) == Some("running");
            let reply = hub_request(
                hub,
                json!({ "type": "cancel_agent_request", "requestId": request_id, "agentId": id }),
            )
            .await?;
            match payload_error(&reply) {
                Some(e) => Outcome::Err(e),
                None => Outcome::Ok(json!({ "success": running })),
            }
        }
        "archive_agent" => {
            let reply = hub_request(
                hub,
                json!({ "type": "archive_agent_request", "requestId": request_id, "agentId": id }),
            )
            .await?;
            match payload_error(&reply) {
                Some(e) => Outcome::Err(e),
                None => Outcome::Ok(json!({ "success": true })),
            }
        }
        "set_agent_mode" => {
            let mode = args.required_string("modeId")?;
            let reply = hub_request(
                hub,
                json!({ "type": "set_agent_mode_request", "requestId": request_id,
                        "agentId": id, "modeId": mode }),
            )
            .await?;
            match payload_error(&reply) {
                Some(e) => Outcome::Err(e),
                None => Outcome::Ok(json!({ "success": true, "newMode": mode })),
            }
        }
        _ => return None,
    })
}

/// `resolveTerminalKeyToken` for a non-literal key.
fn key_token(key: &str) -> &str {
    match key {
        "Enter" => "\r",
        "Tab" => "\t",
        "Escape" => "\u{1b}",
        "Space" => " ",
        "BSpace" => "\u{7f}",
        "C-c" => "\u{3}",
        "C-d" => "\u{4}",
        "C-z" => "\u{1a}",
        "C-l" => "\u{c}",
        "C-a" => "\u{1}",
        "C-e" => "\u{5}",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_text_matches_node_format() {
        // formatStructuredContentForModel({ terminals: [{ id: "a" }, { id: "b" }] })
        let text = model_text(&json!({ "terminals": [{ "id": "a" }, { "id": "b" }] }));
        assert_eq!(
            text,
            "terminals_count=2\nterminals_ids=a,b\n\n{\n  \"terminals\": [\n    {\n      \"id\": \"a\"\n    },\n    {\n      \"id\": \"b\"\n    }\n  ]\n}"
        );
        assert_eq!(
            model_text(&json!({ "success": true })),
            "{\n  \"success\": true\n}"
        );
        assert_eq!(
            model_text(&json!({ "terminals": [] })),
            "terminals_count=0\n\n{\n  \"terminals\": []\n}"
        );
    }

    #[test]
    fn normalizes_like_path_resolve() {
        assert_eq!(normalize("/a/b/../c/./"), "/a/c");
        assert_eq!(normalize("/"), "/");
    }

    #[tokio::test]
    async fn leaves_unparsed_and_unported_calls_to_node() {
        let proxy = crate::http_proxy::HttpProxy::new();
        let node = NodeHost {
            proxy: &proxy,
            upstream: "ws://127.0.0.1:1/ws",
            secret: "s",
        };
        let services = Services::default();
        let call = |services: Services, params: Value| {
            let node = &node;
            async move { call(&services, node, None, &params).await }
        };
        assert!(call(services.clone(), json!({ "name": "list_agents" }))
            .await
            .is_none());
        // No native terminals: Node's.
        let kill = json!({ "name": "kill_terminal", "arguments": { "terminalId": "t" } });
        assert!(call(services, kill.clone()).await.is_none());
        let services = Services {
            terminals: Some(Registry::new(None)),
            ..Default::default()
        };
        // A non-string id is Node's validation error; an unknown id may be Node's terminal.
        let bad = json!({ "name": "kill_terminal", "arguments": { "terminalId": 3 } });
        assert!(call(services.clone(), bad).await.is_none());
        assert!(call(services.clone(), kill).await.is_none());
        let list = json!({ "name": "list_terminals", "arguments": { "all": true } });
        let listed = call(services.clone(), list).await.unwrap();
        assert_eq!(listed["structuredContent"], json!({ "terminals": [] }));
        let top = json!({ "name": "list_terminals", "arguments": {} });
        let missing = call(services, top).await.unwrap();
        assert_eq!(missing["isError"], true);
        assert_eq!(missing["content"][0]["text"], "cwd is required");
    }
    #[tokio::test]
    async fn speak_plays_through_the_voice_caller() {
        let proxy = crate::http_proxy::HttpProxy::new();
        let node = NodeHost {
            proxy: &proxy,
            upstream: "ws://127.0.0.1:1/ws",
            secret: "s",
        };
        let services = Services::default();
        let id = uuid::Uuid::new_v4().to_string();
        let said = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = said.clone();
        let speak = json!({ "name": "speak", "arguments": { "text": "  hello  " } });
        let none = call(&services, &node, Some(&id), &speak).await.unwrap();
        assert_eq!(
            none["content"][0]["text"],
            format!("No speak handler registered for your session '{id}'")
        );
        let top = call(&services, &node, None, &speak).await.unwrap();
        assert_eq!(top["isError"], true);
        let token = crate::voice::callers::register(
            &id,
            Arc::new(move |text| {
                log.lock().unwrap().push(text);
                Box::pin(async {})
            }),
        );
        let ok = call(&services, &node, Some(&id), &speak).await.unwrap();
        assert_eq!(
            ok,
            json!({ "content": [], "structuredContent": { "ok": true } })
        );
        assert_eq!(*said.lock().unwrap(), vec!["hello".to_string()]);
        let blank = json!({ "name": "speak", "arguments": { "text": " " } });
        assert!(call(&services, &node, Some(&id), &blank).await.is_none());
        crate::voice::callers::unregister(&id, token);
    }
}
