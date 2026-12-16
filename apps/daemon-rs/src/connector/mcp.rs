//! `connector-mcp-server.ts` behind the stateless JSON-mode Streamable HTTP transport the
//! connector uses (`enableJsonResponse`, no SSE, so replies survive the relay's tunnel).
//!
//! `initialize` and `tools/list` come from `tools.json`, generated from Node's connector server
//! per scope set by `connector-tools-fixture.test.ts`. Catalog tools run through the agent MCP
//! tool bodies (`crate::mcp::call_tool_without_caller`: native over the agents hub, Node's tool
//! host for anything not native); the Duet summaries and to-dos are built here.

use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

use axum::http::{header, HeaderMap};
use serde_json::{json, Map, Value};

use super::HttpResponse;

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What tool calls run against: the hub and Node in the daemon, fakes in tests.
pub trait Backend: Send + Sync {
    /// A catalog tool's `tools/call` result (`{ name, arguments }` params).
    fn call<'a>(&'a self, params: Value) -> BoxFuture<'a, Option<Value>>;
    /// Non-archived projects as (projectId, displayName), in registry order.
    fn projects(&self) -> Vec<(String, String)>;
    /// `todo_list` / `todo_get` / `todo_create` against a project.
    fn todo<'a>(
        &'a self,
        project_id: String,
        name: &'static str,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Option<Value>>;
    fn now_ms(&self) -> i64;
}

/// `CONNECTOR_CATALOG_TOOLS`: the catalog slice clients may see.
const CATALOG_TOOLS: [&str; 11] = [
    "list_agents",
    "get_agent_status",
    "get_agent_activity",
    "list_pending_permissions",
    "list_workspaces",
    "list_providers",
    "list_models",
    "create_agent",
    "send_agent_prompt",
    "respond_to_permission",
    "cancel_agent",
];

fn fixture() -> &'static Value {
    static FIXTURE: OnceLock<Value> = OnceLock::new();
    FIXTURE.get_or_init(|| serde_json::from_str(include_str!("tools.json")).expect("tools.json"))
}

/// `tools/list` for a grant's scopes (stored normalized, in `read`, `operate` order).
pub fn tools(scopes: &[String]) -> Vec<Value> {
    fixture()["tools"][scopes.join(" ")]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn initialize(requested: Option<&str>, version: &str) -> Value {
    let mut result = fixture()["initialize"].clone();
    let supported = fixture()["protocolVersions"]
        .as_array()
        .is_some_and(|v| requested.is_some_and(|r| v.iter().any(|x| x == r)));
    if supported {
        result["protocolVersion"] = json!(requested);
    }
    result["serverInfo"]["version"] = json!(version);
    result
}

fn json_response(status: u16, body: &Value) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![("content-type".into(), "application/json".into())],
        body: body.to_string().into_bytes(),
    }
}

fn transport_error(status: u16, code: i64, message: &str) -> HttpResponse {
    json_response(
        status,
        &json!({ "jsonrpc": "2.0", "error": { "code": code, "message": message }, "id": null }),
    )
}

fn header_str<'a>(headers: &'a HeaderMap, name: impl axum::http::header::AsHeaderName) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

/// One authenticated POST to `/mcp` (`WebStandardStreamableHTTPServerTransport`, stateless,
/// JSON responses).
pub async fn handle(
    backend: &dyn Backend,
    scopes: &[String],
    version: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> HttpResponse {
    let accept = header_str(headers, header::ACCEPT);
    if !accept.contains("application/json") || !accept.contains("text/event-stream") {
        return transport_error(
            406,
            -32000,
            "Not Acceptable: Client must accept both application/json and text/event-stream",
        );
    }
    if !header_str(headers, header::CONTENT_TYPE).contains("application/json") {
        return transport_error(
            415,
            -32000,
            "Unsupported Media Type: Content-Type must be application/json",
        );
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(body) else {
        return transport_error(400, -32700, "Parse error: Invalid JSON");
    };
    let messages = match parsed {
        Value::Array(items) => items,
        single => vec![single],
    };
    if messages.iter().any(|m| !crate::mcp::is_jsonrpc_message(m)) {
        return transport_error(400, -32700, "Parse error: Invalid JSON-RPC message");
    }
    let initializing = messages.iter().any(|m| m["method"] == "initialize");
    if initializing && messages.len() > 1 {
        return transport_error(
            400,
            -32600,
            "Invalid Request: Only one initialization request is allowed",
        );
    }
    let protocol = header_str(headers, "mcp-protocol-version");
    let versions = fixture()["protocolVersions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !initializing && !protocol.is_empty() && !versions.iter().any(|v| v == protocol) {
        let list: Vec<&str> = versions.iter().filter_map(Value::as_str).collect();
        return transport_error(
            400,
            -32000,
            &format!(
                "Bad Request: Unsupported protocol version: {protocol} (supported versions: {})",
                list.join(", ")
            ),
        );
    }
    if !messages.iter().any(crate::mcp::is_request) {
        return HttpResponse {
            status: 202,
            headers: Vec::new(),
            body: Vec::new(),
        };
    }
    let mut replies = Vec::new();
    for message in messages {
        if let Some(reply) = dispatch(backend, scopes, version, &message).await {
            replies.push(reply);
        }
    }
    let body = if replies.len() == 1 {
        replies.pop().unwrap()
    } else {
        Value::Array(replies)
    };
    json_response(200, &body)
}

async fn dispatch(
    backend: &dyn Backend,
    scopes: &[String],
    version: &str,
    message: &Value,
) -> Option<Value> {
    if !crate::mcp::is_request(message) {
        return None;
    }
    let id = message["id"].clone();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let result = match message["method"].as_str().unwrap_or("") {
        "ping" => json!({}),
        "initialize" => initialize(params["protocolVersion"].as_str(), version),
        "tools/list" => json!({ "tools": tools(scopes) }),
        "tools/call" => match params.get("name").and_then(Value::as_str) {
            Some(name) => call_tool(backend, scopes, name, &params).await,
            None => {
                return Some(json!({ "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32602, "message": "Invalid params" } }))
            }
        },
        _ => {
            return Some(json!({ "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": "Method not found" } }))
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// `McpServer.createToolError`.
fn error_result(message: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

fn invalid_args(tool: &str, detail: &str) -> Value {
    error_result(&format!(
        "MCP error -32602: Input validation error: Invalid arguments for tool {tool}: {detail}"
    ))
}

/// `tools/call` for a tool this grant lists.
pub async fn call_tool(
    backend: &dyn Backend,
    scopes: &[String],
    name: &str,
    params: &Value,
) -> Value {
    if !tools(scopes).iter().any(|t| t["name"] == name) {
        return error_result(&format!("MCP error -32602: Tool {name} not found"));
    }
    let empty = Map::new();
    let args = match params.get("arguments") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(map)) => map,
        Some(_) => return invalid_args(name, "expected an object"),
    };
    if CATALOG_TOOLS.contains(&name) {
        let params = json!({ "name": name, "arguments": args });
        return backend
            .call(params)
            .await
            .unwrap_or_else(|| error_result("Internal error: the tool host is unavailable"));
    }
    match name {
        "changes_since" => changes_since(backend, args).await,
        "approvals_inbox" => approvals_inbox(backend).await,
        "list_todos" => match opt_str(args, "projectId") {
            Some(project) => {
                let todos = collect_todos(backend, project).await;
                crate::mcp::structured_result(json!({ "todos": todos }))
            }
            None => invalid_args(name, "projectId must be a string"),
        },
        "get_todo" => get_todo(backend, args).await,
        "create_todo" => create_todo(backend, args).await,
        _ => error_result(&format!("MCP error -32602: Tool {name} not found")),
    }
}

/// Outer None: present but not a string (invalid); inner None: absent.
fn opt_str<'a>(args: &'a Map<String, Value>, key: &str) -> Option<Option<&'a str>> {
    match args.get(key) {
        None => Some(None),
        Some(Value::String(s)) => Some(Some(s)),
        Some(_) => None,
    }
}

/// `structured(catalog, name, input)`: the call's structuredContent, or {}.
async fn structured(backend: &dyn Backend, name: &str, input: Value) -> Value {
    let result = backend
        .call(json!({ "name": name, "arguments": input }))
        .await;
    result
        .and_then(|r| r.get("structuredContent").cloned())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

/// `toMillis`: `Date.parse` of a string, 0 for anything else.
fn to_millis(value: Option<&Value>) -> i64 {
    let Some(text) = value.and_then(Value::as_str) else {
        return 0;
    };
    let trimmed = text.trim();
    let date_only = trimmed.len() == 10 && trimmed.as_bytes().get(4) == Some(&b'-');
    let parsed = if date_only {
        crate::pair_page::parse_iso_ms(&format!("{trimmed}T00:00:00Z"))
    } else {
        crate::pair_page::parse_iso_ms(trimmed)
    };
    parsed.unwrap_or(0)
}

fn iso(ms: i64) -> String {
    crate::workspaces::worktrees::iso_millis(ms)
}

fn activity_time(agent: &Value) -> i64 {
    [
        "updatedAt",
        "lastUserMessageAt",
        "attentionTimestamp",
        "archivedAt",
        "createdAt",
    ]
    .iter()
    .map(|k| to_millis(agent.get(*k)))
    .max()
    .unwrap_or(0)
}

/// `{ a: x.a, b: x.b }` as `JSON.stringify` writes it: undefined (absent) keys are dropped.
fn pick(source: &Value, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|k| source.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect()
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(_) => true,
    }
}

fn array(value: &Value, key: &str) -> Vec<Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

async fn changes_since(backend: &dyn Backend, args: &Map<String, Value>) -> Value {
    let Some(since) = opt_str(args, "since") else {
        return invalid_args("changes_since", "since must be a string");
    };
    let limit = match args.get("limit") {
        None => 50,
        Some(v) => match v.as_f64() {
            Some(f) if f.fract() == 0.0 && f > 0.0 && f <= 200.0 => f as usize,
            _ => {
                return invalid_args(
                    "changes_since",
                    "limit must be a positive integer of at most 200",
                )
            }
        },
    };
    let now = backend.now_ms();
    let since = since.filter(|s| !s.is_empty());
    let since_ms = match since {
        Some(s) => to_millis(Some(&json!(s))),
        None => now - 24 * 60 * 60 * 1000,
    };
    if since.is_some() && since_ms == 0 {
        return error_result("`since` must be an ISO timestamp");
    }
    let cursor = iso(now);
    let hours = ((now - since_ms) as f64 / 3_600_000.0).ceil() as i64;
    let since_hours = hours.clamp(1, 24 * 30);
    let listed = structured(
        backend,
        "list_agents",
        json!({ "includeArchived": true, "sinceHours": since_hours, "limit": 200 }),
    )
    .await;
    let mut agents: Vec<Value> = array(&listed, "agents")
        .into_iter()
        .filter(|a| activity_time(a) > since_ms)
        .collect();
    agents.sort_by_key(|a| std::cmp::Reverse(activity_time(a)));
    let agents: Vec<Value> = agents
        .iter()
        .take(limit)
        .map(|agent| {
            let mut out = pick(
                agent,
                &[
                    "id",
                    "title",
                    "status",
                    "provider",
                    "cwd",
                    "requiresAttention",
                    "attentionReason",
                ],
            );
            out.insert("archived".into(), json!(truthy(agent.get("archivedAt"))));
            out.insert("lastActivityAt".into(), json!(iso(activity_time(agent))));
            Value::Object(out)
        })
        .collect();
    let todos: Vec<Value> = collect_todos(backend, None)
        .await
        .into_iter()
        .filter(|t| to_millis(t.get("updatedAt")) > since_ms)
        .take(limit)
        .map(|t| {
            Value::Object(pick(
                &t,
                &[
                    "id",
                    "title",
                    "status",
                    "projectId",
                    "projectName",
                    "updatedAt",
                ],
            ))
        })
        .collect();
    crate::mcp::structured_result(json!({
        "since": iso(since_ms),
        "cursor": cursor,
        "agents": agents,
        "todos": todos,
    }))
}

async fn approvals_inbox(backend: &dyn Backend) -> Value {
    let permissions = structured(backend, "list_pending_permissions", json!({})).await;
    let listed = structured(
        backend,
        "list_agents",
        json!({ "sinceHours": 24 * 7, "limit": 200 }),
    )
    .await;
    let needs_attention: Vec<Value> = array(&listed, "agents")
        .iter()
        .filter(|a| a.get("requiresAttention") == Some(&Value::Bool(true)))
        .map(|a| {
            Value::Object(pick(
                a,
                &[
                    "id",
                    "title",
                    "status",
                    "attentionReason",
                    "attentionTimestamp",
                ],
            ))
        })
        .collect();
    crate::mcp::structured_result(json!({
        "permissions": permissions.get("permissions").cloned().unwrap_or_else(|| json!([])),
        "needsAttention": needs_attention,
    }))
}

/// `collectTodos`: every project's (or one project's) to-dos, tagged with the project.
async fn collect_todos(backend: &dyn Backend, project_id: Option<&str>) -> Vec<Value> {
    let mut out = Vec::new();
    for (id, name) in backend.projects() {
        if project_id.is_some_and(|p| p != id) {
            continue;
        }
        let Some(result) = backend.todo(id.clone(), "todo_list", Map::new()).await else {
            continue;
        };
        // A project whose root is gone has no readable to-dos; skip it.
        if result.get("isError") == Some(&Value::Bool(true)) {
            continue;
        }
        for item in array(&result["structuredContent"], "items") {
            let Value::Object(mut item) = item else {
                continue;
            };
            item.insert("projectId".into(), json!(id));
            item.insert("projectName".into(), json!(name));
            out.push(Value::Object(item));
        }
    }
    out
}

/// A to-do tool's outcome as the connector words it: `{ item }`, or the thrown message.
fn todo_outcome(result: Option<Value>) -> Value {
    let Some(result) = result else {
        return error_result("Project to-dos are unavailable");
    };
    if result.get("isError") == Some(&Value::Bool(true)) {
        let message = result
            .pointer("/structuredContent/error/message")
            .or_else(|| result.pointer("/content/0/text"))
            .and_then(Value::as_str)
            .unwrap_or("Unknown error");
        return error_result(message);
    }
    let item = result
        .pointer("/structuredContent/item")
        .cloned()
        .unwrap_or(Value::Null);
    crate::mcp::structured_result(json!({ "item": item }))
}

async fn get_todo(backend: &dyn Backend, args: &Map<String, Value>) -> Value {
    let (Some(Some(project)), Some(Some(todo))) =
        (opt_str(args, "projectId"), opt_str(args, "todoId"))
    else {
        return invalid_args("get_todo", "projectId and todoId are required strings");
    };
    let mut todo_args = Map::new();
    todo_args.insert("todoId".into(), json!(todo));
    todo_outcome(
        backend
            .todo(project.to_string(), "todo_get", todo_args)
            .await,
    )
}

async fn create_todo(backend: &dyn Backend, args: &Map<String, Value>) -> Value {
    let (Some(Some(project)), Some(Some(title)), Some(description), Some(plan)) = (
        opt_str(args, "projectId"),
        opt_str(args, "title"),
        opt_str(args, "description"),
        opt_str(args, "plan"),
    ) else {
        return invalid_args("create_todo", "projectId and title are required strings");
    };
    if title.is_empty() {
        return invalid_args("create_todo", "title must not be empty");
    }
    let mut todo_args = Map::new();
    todo_args.insert("title".into(), json!(title));
    if let Some(d) = description {
        todo_args.insert("description".into(), json!(d));
    }
    if let Some(p) = plan {
        todo_args.insert("plan".into(), json!(p));
    }
    todo_outcome(
        backend
            .todo(project.to_string(), "todo_create", todo_args)
            .await,
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A fake catalog, as connector.test.ts builds one.
    #[derive(Default)]
    pub struct Fake {
        pub calls: Mutex<Vec<String>>,
        pub now: i64,
    }

    pub const NOW: i64 = 1_765_000_000_000;

    impl Backend for Fake {
        fn call<'a>(&'a self, params: Value) -> BoxFuture<'a, Option<Value>> {
            Box::pin(async move {
                let name = params["name"].as_str().unwrap().to_string();
                self.calls.lock().unwrap().push(name.clone());
                let fresh = iso(self.now - 60_000);
                let old = iso(self.now - 3 * 24 * 3_600_000);
                let structured = match name.as_str() {
                    "list_agents" => json!({ "agents": [
                        { "id": "a1", "title": "fresh", "status": "idle", "createdAt": fresh,
                          "updatedAt": fresh, "lastUserMessageAt": null,
                          "requiresAttention": true, "attentionReason": "permission" },
                        { "id": "a2", "title": "stale", "status": "idle", "createdAt": old,
                          "updatedAt": old, "lastUserMessageAt": null },
                    ] }),
                    "list_pending_permissions" => {
                        json!({ "permissions": [{ "agentId": "a1", "request": { "id": "p1" } }] })
                    }
                    _ => json!({ "ok": true, "args": params["arguments"] }),
                };
                Some(crate::mcp::structured_result(structured))
            })
        }
        fn projects(&self) -> Vec<(String, String)> {
            vec![("p1".into(), "One".into()), ("gone".into(), "Gone".into())]
        }
        fn todo<'a>(
            &'a self,
            project_id: String,
            name: &'static str,
            args: Map<String, Value>,
        ) -> BoxFuture<'a, Option<Value>> {
            Box::pin(async move {
                self.calls
                    .lock()
                    .unwrap()
                    .push(format!("{name}:{project_id}"));
                if project_id == "gone" {
                    return Some(json!({ "isError": true, "content": [{ "type": "text",
                        "text": "x" }], "structuredContent": { "error": {
                        "code": "project_not_found", "message": "Project not found: gone" } } }));
                }
                Some(crate::mcp::structured_result(match name {
                    "todo_list" => json!({ "projectId": project_id, "items": [
                        { "id": "t1", "title": "T", "status": "backlog",
                          "updatedAt": iso(self.now) }], "categories": [] }),
                    _ => json!({ "item": { "id": "t2", "args": args } }),
                }))
            })
        }
        fn now_ms(&self) -> i64 {
            self.now
        }
    }

    fn fake() -> Fake {
        Fake {
            now: NOW,
            ..Default::default()
        }
    }

    fn scopes(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    fn names(s: &[&str]) -> Vec<String> {
        tools(&scopes(s))
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn tool_list_follows_scopes() {
        let read = names(&["read"]);
        assert!(read.contains(&"list_agents".into()));
        assert!(read.contains(&"approvals_inbox".into()));
        assert!(!read.contains(&"send_agent_prompt".into()));
        assert!(!read.contains(&"create_todo".into()));
        let all = names(&["read", "operate"]);
        assert!(all.contains(&"send_agent_prompt".into()));
        assert!(all.contains(&"create_todo".into()));
        // Host-acting tools never appear.
        for scope in [&["read"][..], &["operate"], &["read", "operate"]] {
            assert!(names(scope)
                .iter()
                .all(|n| !n.starts_with("browser_") && !n.contains("terminal")));
        }
        // Operate alone gets only the operate catalog tools.
        assert_eq!(
            names(&["operate"]),
            vec![
                "create_agent",
                "send_agent_prompt",
                "respond_to_permission",
                "cancel_agent"
            ]
        );
        let annotated = &tools(&scopes(&["read"]))[0];
        assert_eq!(annotated["annotations"]["readOnlyHint"], true);
    }

    #[tokio::test]
    async fn refuses_unlisted_tools_and_routes_catalog_calls() {
        let backend = fake();
        let read = scopes(&["read"]);
        let denied = call_tool(&backend, &read, "send_agent_prompt", &json!({})).await;
        assert_eq!(denied["isError"], true);
        assert_eq!(
            denied["content"][0]["text"],
            "MCP error -32602: Tool send_agent_prompt not found"
        );
        let terminal = call_tool(&backend, &read, "create_terminal", &json!({})).await;
        assert_eq!(terminal["isError"], true);
        assert!(backend.calls.lock().unwrap().is_empty());
        let all = scopes(&["read", "operate"]);
        let sent = call_tool(
            &backend,
            &all,
            "send_agent_prompt",
            &json!({ "name": "send_agent_prompt", "arguments": { "agentId": "a1", "prompt": "hi" } }),
        )
        .await;
        assert_eq!(sent["structuredContent"]["args"]["prompt"], "hi");
        assert_eq!(*backend.calls.lock().unwrap(), vec!["send_agent_prompt"]);
    }

    #[tokio::test]
    async fn summaries_match_node() {
        let backend = fake();
        let read = scopes(&["read"]);
        let inbox = call_tool(&backend, &read, "approvals_inbox", &json!({})).await;
        let s = &inbox["structuredContent"];
        assert_eq!(s["permissions"][0]["request"]["id"], "p1");
        assert_eq!(
            s["needsAttention"],
            json!([{ "id": "a1", "title": "fresh", "status": "idle", "attentionReason": "permission" }])
        );
        let changes = call_tool(&backend, &read, "changes_since", &json!({})).await;
        let s = &changes["structuredContent"];
        assert_eq!(s["cursor"], iso(NOW));
        assert_eq!(s["since"], iso(NOW - 24 * 3_600_000));
        let agents = s["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0]["id"], "a1");
        assert_eq!(agents[0]["archived"], false);
        assert!(agents[0].get("provider").is_none());
        assert_eq!(s["todos"][0]["projectName"], "One");
        let bad = call_tool(
            &backend,
            &read,
            "changes_since",
            &json!({ "arguments": { "since": "yesterday" } }),
        )
        .await;
        assert_eq!(
            bad["content"][0]["text"],
            "`since` must be an ISO timestamp"
        );
        let over = call_tool(
            &backend,
            &read,
            "changes_since",
            &json!({ "arguments": { "limit": 500 } }),
        )
        .await;
        assert_eq!(over["isError"], true);
    }

    #[tokio::test]
    async fn todos_go_through_projects() {
        let backend = fake();
        let all = scopes(&["read", "operate"]);
        let listed = call_tool(&backend, &all, "list_todos", &json!({})).await;
        // The project whose root is gone is skipped.
        assert_eq!(
            listed["structuredContent"]["todos"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let missing = call_tool(
            &backend,
            &all,
            "get_todo",
            &json!({ "arguments": { "projectId": "gone", "todoId": "t" } }),
        )
        .await;
        assert_eq!(missing["content"][0]["text"], "Project not found: gone");
        let created = call_tool(
            &backend,
            &all,
            "create_todo",
            &json!({ "arguments": { "projectId": "p1", "title": "New", "plan": "# p" } }),
        )
        .await;
        assert_eq!(created["structuredContent"]["item"]["args"]["plan"], "# p");
        assert!(backend
            .calls
            .lock()
            .unwrap()
            .contains(&"todo_create:p1".to_string()));
    }

    fn post_headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::ACCEPT,
            "application/json, text/event-stream".parse().unwrap(),
        );
        h.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        h
    }

    #[tokio::test]
    async fn json_mode_transport() {
        let backend = fake();
        let read = scopes(&["read"]);
        let body = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"c","version":"1"}}}"#;
        let r = handle(&backend, &read, "9.9.9", &post_headers(), body).await;
        assert_eq!(r.status, 200);
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(v["result"]["serverInfo"]["name"], "frogg");
        assert_eq!(v["result"]["serverInfo"]["version"], "9.9.9");
        let batch = br#"[{"jsonrpc":"2.0","id":1,"method":"tools/list"},{"jsonrpc":"2.0","id":2,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"}]"#;
        let r = handle(&backend, &read, "1", &post_headers(), batch).await;
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 2);
        assert_eq!(v[1]["result"], json!({}));
        let note = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        assert_eq!(
            handle(&backend, &read, "1", &post_headers(), note)
                .await
                .status,
            202
        );
        let mut sse_only = post_headers();
        sse_only.insert(header::ACCEPT, "text/event-stream".parse().unwrap());
        assert_eq!(
            handle(&backend, &read, "1", &sse_only, note).await.status,
            406
        );
        assert_eq!(
            handle(&backend, &read, "1", &post_headers(), b"{")
                .await
                .status,
            400
        );
        let mut old = post_headers();
        old.insert("mcp-protocol-version", "1999-01-01".parse().unwrap());
        assert_eq!(handle(&backend, &read, "1", &old, note).await.status, 400);
        let unknown = br#"{"jsonrpc":"2.0","id":3,"method":"resources/list"}"#;
        let r = handle(&backend, &read, "1", &post_headers(), unknown).await;
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(v["error"]["code"], -32601);
    }
}
