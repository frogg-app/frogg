//! The Companion's tool catalog (`companion/tools/`): the declarations come from
//! `tools.json` (generated from Node's zod schemas by `tools-fixture.test.ts`), validation
//! follows zod's rules and wording, and the agent-acting bodies reuse the agent MCP tools.

use std::sync::{Arc, OnceLock};

use serde_json::{json, Map, Value};

use super::backend::{BoxFut, ToolHost, ToolOutcome, ToolSpec};
use super::jobs::{self, Jobs};
use super::notebook::{NoteInput, Store};
use super::orchestrator::unknown_tool;

const TIMELINE_WINDOW: usize = 40;
const TIMELINE_ITEM_CHAR_LIMIT: usize = 600;

/// What the tools read and do on the daemon; the hub in production, a fake in tests.
pub trait Agents: Send + Sync {
    /// Every non-internal agent snapshot.
    fn snapshots(&self) -> Vec<Value>;
    /// One non-internal agent's snapshot.
    fn snapshot(&self, id: &str) -> Option<Value>;
    fn timeline(&self, id: &str) -> BoxFut<'_, Vec<Value>>;
    /// The workspace registry: `(workspaceId, record as JSON)`.
    fn workspaces(&self) -> Vec<Value>;
    /// An agent MCP `tools/call` with no caller: the result, or None when unanswered.
    fn mcp(&self, params: Value) -> BoxFut<'_, Option<Value>>;
}

/// The hub, with the MCP tool bodies behind `mcp`.
pub struct HubAgents {
    pub hub: Arc<crate::agents::Hub>,
    #[allow(clippy::type_complexity)]
    pub mcp: Arc<dyn Fn(Value) -> jobs::BoxFut<Option<Value>> + Send + Sync>,
}

impl Agents for HubAgents {
    fn snapshots(&self) -> Vec<Value> {
        self.hub
            .agent_snapshots()
            .into_iter()
            .filter(|s| !self.hub.agent_internal(s["id"].as_str().unwrap_or("")))
            .collect()
    }
    fn snapshot(&self, id: &str) -> Option<Value> {
        self.hub
            .agent_snapshot(id)
            .filter(|_| !self.hub.agent_internal(id))
    }
    fn timeline(&self, id: &str) -> BoxFut<'_, Vec<Value>> {
        let id = id.to_string();
        Box::pin(async move { self.hub.timeline_items(&id).await.unwrap_or_default() })
    }
    fn workspaces(&self) -> Vec<Value> {
        let layout = crate::store::Layout::new(self.hub.home());
        crate::store::registry::load_workspaces(&layout.workspaces_file())
            .into_iter()
            .filter_map(|w| serde_json::to_value(w).ok())
            .collect()
    }
    fn mcp(&self, params: Value) -> BoxFut<'_, Option<Value>> {
        (self.mcp)(params)
    }
}

pub fn catalog() -> &'static Vec<Value> {
    static CATALOG: OnceLock<Vec<Value>> = OnceLock::new();
    CATALOG.get_or_init(|| serde_json::from_str(include_str!("tools.json")).unwrap_or_default())
}

pub struct Tools {
    pub agents: Arc<dyn Agents>,
    pub jobs: Arc<Jobs>,
    pub notebook: Arc<Store>,
    pub conversation_id: Option<String>,
    pub end_conversation: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ToolHost for Tools {
    fn specs(&self) -> Vec<ToolSpec> {
        catalog()
            .iter()
            .filter(|t| t["name"] != "end_conversation" || self.end_conversation.is_some())
            .map(|t| ToolSpec {
                name: t["name"].as_str().unwrap_or("").to_string(),
                description: t["description"].as_str().unwrap_or("").to_string(),
                deferred: t["deferred"].as_bool().unwrap_or(false),
                input_schema: t["inputSchema"].clone(),
            })
            .collect()
    }

    fn invoke<'a>(&'a self, name: &'a str, input: Value) -> BoxFut<'a, ToolOutcome> {
        Box::pin(async move {
            let Some(spec) = self.specs().into_iter().find(|s| s.name == name) else {
                return Err(unknown_tool(name));
            };
            let args = validate(&spec.input_schema, &input)?;
            let value = self.run(name, args).await?;
            Ok(serde_json::to_string(&value).unwrap_or_default())
        })
    }
}

fn type_name(v: Option<&Value>) -> &'static str {
    match v {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

/// One property against its JSON Schema, zod's messages; None when valid.
fn check(schema: &Value, value: Option<&Value>) -> Option<String> {
    if let Some(any) = schema.get("anyOf").and_then(Value::as_array) {
        if value == Some(&Value::Null) && any.iter().any(|s| s["type"] == "null") {
            return None;
        }
        let string = any.iter().find(|s| s["type"] == "string")?;
        return check(string, value);
    }
    if let Some(options) = schema.get("enum").and_then(Value::as_array) {
        if value.is_some_and(|v| options.contains(v)) {
            return None;
        }
        let list: Vec<String> = options.iter().map(|o| o.to_string()).collect();
        return Some(format!(
            "Invalid option: expected one of {}",
            list.join("|")
        ));
    }
    if schema["type"] == "string" {
        let Some(text) = value.and_then(Value::as_str) else {
            return Some(format!(
                "Invalid input: expected string, received {}",
                type_name(value)
            ));
        };
        if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
            if (text.chars().count() as u64) < min {
                return Some(format!(
                    "Too small: expected string to have >={min} characters"
                ));
            }
        }
    }
    None
}

/// `schema.safeParse` + `formatIssues`: defaults applied, unknown keys stripped.
fn validate(schema: &Value, input: &Value) -> Result<Map<String, Value>, String> {
    let Some(object) = input.as_object() else {
        return Err(format!(
            "(root): Invalid input: expected object, received {}",
            type_name(Some(input))
        ));
    };
    let empty = Map::new();
    let properties = schema["properties"].as_object().unwrap_or(&empty);
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut out = Map::new();
    let mut issues = Vec::new();
    for (key, property) in properties {
        let given = object.get(key);
        let value = match (given, property.get("default")) {
            (None, Some(default)) => Some(default.clone()),
            (None, None) if !required.contains(&key.as_str()) => continue,
            (v, _) => v.cloned(),
        };
        match check(property, value.as_ref()) {
            Some(message) => issues.push(format!("{key}: {message}")),
            None => {
                if let Some(v) = value {
                    out.insert(key.clone(), v);
                }
            }
        }
    }
    if issues.is_empty() {
        Ok(out)
    } else {
        Err(issues.join("; "))
    }
}

fn s<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// `summarizeAgent`.
fn summarize(agent: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("agentId".into(), agent["id"].clone());
    out.insert(
        "title".into(),
        json!(agent["title"].as_str().unwrap_or("untitled")),
    );
    out.insert(
        "workspaceId".into(),
        agent.get("workspaceId").cloned().unwrap_or(Value::Null),
    );
    out.insert("provider".into(), agent["provider"].clone());
    out.insert("status".into(), agent["status"].clone());
    out.insert(
        "needsAttention".into(),
        json!(agent["requiresAttention"].as_bool().unwrap_or(false)),
    );
    out.insert("lastActivityAt".into(), agent["updatedAt"].clone());
    out
}

fn truncate(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > TIMELINE_ITEM_CHAR_LIMIT {
        let cut: String = collapsed.chars().take(TIMELINE_ITEM_CHAR_LIMIT).collect();
        format!("{cut}…")
    } else {
        collapsed
    }
}

/// `renderTimeline`: the last forty items, one line each.
pub fn render_timeline(items: &[Value]) -> String {
    let start = items.len().saturating_sub(TIMELINE_WINDOW);
    items[start..]
        .iter()
        .filter_map(|item| {
            let text = |k: &str| truncate(item[k].as_str().unwrap_or(""));
            match item["type"].as_str()? {
                "user_message" => Some(format!("user: {}", text("text"))),
                "assistant_message" => Some(format!("assistant: {}", text("text"))),
                "tool_call" => Some(format!(
                    "tool {}: {}",
                    item["name"].as_str().unwrap_or(""),
                    item["status"].as_str().unwrap_or("")
                )),
                "error" => Some(format!("error: {}", text("message"))),
                _ => None,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// An MCP tool result as the Companion sees it.
fn mcp_outcome(result: Option<Value>) -> Result<Value, String> {
    let result = result.ok_or_else(|| "The daemon could not run that action.".to_string())?;
    if result["isError"] == true {
        return Err(result
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("The action failed.")
            .to_string());
    }
    Ok(result
        .get("structuredContent")
        .cloned()
        .unwrap_or(Value::Null))
}

impl Tools {
    fn agent(&self, id: &str) -> Result<Value, String> {
        self.agents
            .snapshot(id)
            .ok_or_else(|| format!("No agent with id {id}"))
    }

    fn workspace(&self, id: &str) -> Result<Value, String> {
        self.agents
            .workspaces()
            .into_iter()
            .find(|w| w["workspaceId"] == id && w["archivedAt"].is_null())
            .ok_or_else(|| format!("No active workspace with id {id}"))
    }

    fn job(&self, entries: &[(&str, Option<Value>)]) -> Map<String, Value> {
        let mut request = Map::new();
        if let Some(c) = &self.conversation_id {
            request.insert("conversationId".into(), json!(c));
        }
        for (k, v) in entries {
            if let Some(v) = v {
                request.insert(k.to_string(), v.clone());
            }
        }
        request
    }

    async fn run(&self, name: &str, args: Map<String, Value>) -> Result<Value, String> {
        let opt = |k: &str| args.get(k).filter(|v| !v.is_null()).cloned();
        match name {
            "list_jobs" => {
                let all = self.jobs.list();
                let start = all.len().saturating_sub(20);
                Ok(Value::Array(
                    all[start..]
                        .iter()
                        .map(|j| {
                            json!({
                                "jobId": j["jobId"], "label": j["label"], "status": j["status"],
                                "agentId": j.get("agentId").cloned().unwrap_or(Value::Null),
                                "workspaceId": j.get("workspaceId"),
                            })
                        })
                        .map(|mut v| {
                            if v["workspaceId"].is_null() {
                                v.as_object_mut().map(|o| o.remove("workspaceId"));
                            }
                            v
                        })
                        .collect(),
                ))
            }
            "get_job_result" => self
                .jobs
                .get(s(&args, "jobId").unwrap_or(""))
                .ok_or_else(|| {
                    "That task receipt was not found. Use list_jobs to identify it.".to_string()
                }),
            "end_conversation" => {
                if let Some(end) = &self.end_conversation {
                    end();
                }
                Ok(json!({ "status": "ended" }))
            }
            "note" => {
                let input = NoteInput {
                    id: s(&args, "id").unwrap_or("").into(),
                    kind: s(&args, "kind").unwrap_or("").into(),
                    text: s(&args, "text").unwrap_or("").into(),
                    status: s(&args, "status").unwrap_or("open").into(),
                    agent_id: s(&args, "agentId").map(str::to_owned),
                };
                let updated = self.notebook.note(input).await?;
                Ok(json!({ "noteCount": updated.notes.len() }))
            }
            "respond_to_permission" => {
                let agent = self.agent(s(&args, "agentId").unwrap_or(""))?;
                let request_id = s(&args, "requestId").unwrap_or("");
                let pending = agent["pendingPermissions"]
                    .as_array()
                    .is_some_and(|p| p.iter().any(|r| r["id"] == request_id));
                if !pending {
                    return Err("That permission request is no longer pending.".into());
                }
                mcp_outcome(
                    self.agents
                        .mcp(json!({ "name": "respond_to_permission", "arguments": {
                            "agentId": agent["id"], "requestId": request_id,
                            "response": { "behavior": args["decision"] },
                        }}))
                        .await,
                )?;
                Ok(json!({ "status": "resolved", "requestId": request_id }))
            }
            "list_workspaces" => {
                let agents = self.agents.snapshots();
                let workspaces: Vec<Value> = self
                    .agents
                    .workspaces()
                    .into_iter()
                    .filter(|w| w["archivedAt"].is_null())
                    .map(|w| {
                        let id = w["workspaceId"].clone();
                        json!({
                            "workspaceId": id,
                            "name": if w["title"].is_string() { &w["title"] } else { &w["displayName"] },
                            "projectId": w["projectId"],
                            "branch": w.get("branch").cloned().unwrap_or(Value::Null),
                            "agentCount": agents.iter().filter(|a| a["workspaceId"] == id).count(),
                        })
                    })
                    .collect();
                Ok(json!({ "workspaces": workspaces }))
            }
            "list_agents" => {
                let filter = s(&args, "workspaceId");
                let mut agents: Vec<Value> = self
                    .agents
                    .snapshots()
                    .into_iter()
                    .filter(|a| filter.is_none_or(|w| a["workspaceId"] == w))
                    .collect();
                agents.sort_by(|l, r| {
                    r["updatedAt"]
                        .as_str()
                        .unwrap_or("")
                        .cmp(l["updatedAt"].as_str().unwrap_or(""))
                });
                let agents: Vec<Value> =
                    agents.iter().map(|a| Value::Object(summarize(a))).collect();
                Ok(json!({ "agents": agents }))
            }
            "get_agent_status" => {
                let agent = self.agent(s(&args, "agentId").unwrap_or(""))?;
                let mut out = summarize(&agent);
                out.insert("model".into(), agent["model"].clone());
                out.insert("modeId".into(), agent["currentModeId"].clone());
                out.insert(
                    "hasActiveTurn".into(),
                    json!(!agent["activeTurn"].is_null()),
                );
                let pending: Vec<Value> = agent["pendingPermissions"]
                    .as_array()
                    .map(|p| {
                        p.iter()
                            .map(|r| {
                                json!({ "requestId": r["id"], "name": r["name"], "title": r.get("title"),
                                    "description": r.get("description"), "kind": r["kind"] })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                out.insert("pendingPermissions".into(), json!(pending));
                let error = agent
                    .get("lastError")
                    .filter(|_| agent["status"] == "error");
                out.insert("lastError".into(), error.cloned().unwrap_or(Value::Null));
                Ok(Value::Object(out))
            }
            "send_agent_prompt" => {
                let agent = self.agent(s(&args, "agentId").unwrap_or(""))?;
                let id = agent["id"].as_str().unwrap_or("").to_string();
                let prompt = args["prompt"].clone();
                let request = self.job(&[
                    ("kind", Some(json!("agent"))),
                    (
                        "label",
                        Some(json!(agent["title"].as_str().unwrap_or("Agent task"))),
                    ),
                    ("question", Some(prompt.clone())),
                    ("agentId", Some(json!(id))),
                    ("workspaceId", agent.get("workspaceId").cloned()),
                ]);
                let (agents, jobs) = (self.agents.clone(), self.jobs.clone());
                self.jobs.start(
                    request,
                    Some(Box::new(move |job_id: String| {
                        Box::pin(async move {
                            mcp_outcome(
                                agents
                                    .mcp(json!({ "name": "send_agent_prompt", "arguments": {
                                        "agentId": id, "prompt": prompt, "background": true,
                                    }}))
                                    .await,
                            )?;
                            let snapshot = agents
                                .snapshot(&id)
                                .ok_or_else(|| format!("No agent with id {id}"))?;
                            jobs.attach_agent(&job_id, &snapshot);
                            Ok(())
                        })
                    })),
                )
            }
            "create_workspace" => {
                let source = self.workspace(s(&args, "fromWorkspaceId").unwrap_or(""))?;
                let mut arguments = json!({
                    "isolation": "worktree", "path": source["cwd"], "mode": "branch-off",
                });
                if let Some(title) = opt("title") {
                    arguments["title"] = title;
                }
                let created = mcp_outcome(
                    self.agents
                        .mcp(json!({ "name": "create_workspace", "arguments": arguments }))
                        .await,
                )?;
                Ok(json!({
                    "workspaceId": created["workspaceId"],
                    "title": created.get("title").cloned().unwrap_or(Value::Null),
                }))
            }
            "create_agent" => {
                let workspace = self.workspace(s(&args, "workspaceId").unwrap_or(""))?;
                let workspace_id = workspace["workspaceId"].clone();
                let mut arguments = json!({
                    "workspaceId": workspace_id, "provider": args["provider"],
                    "initialPrompt": args["prompt"], "background": true,
                });
                if let Some(title) = opt("title") {
                    arguments["title"] = title;
                }
                let request = self.job(&[
                    ("kind", Some(json!("agent"))),
                    (
                        "label",
                        Some(opt("title").unwrap_or(json!("New agent task"))),
                    ),
                    ("question", Some(args["prompt"].clone())),
                    ("agentId", Some(Value::Null)),
                    ("workspaceId", Some(workspace_id)),
                ]);
                let (agents, jobs) = (self.agents.clone(), self.jobs.clone());
                self.jobs.start(
                    request,
                    Some(Box::new(move |job_id: String| {
                        Box::pin(async move {
                            let created = mcp_outcome(
                                agents
                                    .mcp(json!({ "name": "create_agent", "arguments": arguments }))
                                    .await,
                            )?;
                            let id = created["agentId"].as_str().unwrap_or("").to_string();
                            let snapshot = agents
                                .snapshot(&id)
                                .ok_or_else(|| format!("No agent with id {id}"))?;
                            jobs.attach_agent(&job_id, &snapshot);
                            Ok(())
                        })
                    })),
                )
            }
            "cancel_agent" => {
                let agent = self.agent(s(&args, "agentId").unwrap_or(""))?;
                let running = agent["status"] == "running";
                mcp_outcome(
                    self.agents
                        .mcp(json!({ "name": "cancel_agent", "arguments": { "agentId": agent["id"] } }))
                        .await,
                )?;
                let result = if running { "settled" } else { "not_running" };
                Ok(json!({ "agentId": agent["id"], "result": result }))
            }
            "read_timeline" => {
                let id = s(&args, "agentId").unwrap_or("");
                Ok(json!({ "timeline": render_timeline(&self.agents.timeline(id).await) }))
            }
            "think" | "research" => {
                let request = self.job(&[
                    ("workspaceId", opt("workspaceId")),
                    ("kind", Some(json!(name))),
                    ("label", opt("label")),
                    ("question", opt("question")),
                    ("agentId", Some(Value::Null)),
                ]);
                self.jobs.start(request, None)
            }
            other => Err(unknown_tool(other)),
        }
    }
}

const CONTRACT: &str =
    "You are answering for a voice assistant that is going to read your answer out loud.\n\
Reply with one short paragraph, at most three sentences, in plain prose.\n\
No markdown, no lists, no code blocks, no file paths spelled out character by character.\n\
If the material does not answer the question, say so instead of guessing.";

/// `buildPrompt` of the subagent runner.
pub fn subagent_prompt(request: &Value, timeline: &str) -> String {
    let mut sections = vec![
        CONTRACT.to_string(),
        String::new(),
        format!("Question: {}", request["question"].as_str().unwrap_or("")),
    ];
    if !timeline.is_empty() {
        sections.push(String::new());
        sections.push(format!(
            "Recent activity for agent {}:",
            request["agentId"].as_str().unwrap_or("null")
        ));
        sections.push(timeline.to_string());
    }
    sections.push(String::new());
    sections.push("Return JSON only, with a single field 'answer'.".into());
    sections.join("\n")
}

/// `createCompanionSubagentRunner`: a structured one-shot over the hub's providers.
pub fn subagent_runner(hub: Arc<crate::agents::Hub>, default_cwd: String) -> jobs::Runner {
    Arc::new(move |request: Value| {
        let hub = hub.clone();
        let default_cwd = default_cwd.clone();
        Box::pin(async move {
            let mut cwd = default_cwd;
            let agent_id = request["agentId"].as_str().map(str::to_owned);
            if let Some((agent_cwd, _)) = agent_id.as_deref().and_then(|id| hub.agent_place(id)) {
                cwd = agent_cwd;
            }
            if let Some(ws) = request["workspaceId"].as_str() {
                let layout = crate::store::Layout::new(hub.home());
                if let Some(w) = crate::store::registry::load_workspaces(&layout.workspaces_file())
                    .into_iter()
                    .find(|w| w.workspace_id == ws)
                {
                    cwd = w.cwd;
                }
            }
            let timeline = match (&agent_id, request["kind"].as_str()) {
                (Some(id), Some("read_timeline")) => {
                    render_timeline(&hub.timeline_items(id).await.unwrap_or_default())
                }
                _ => String::new(),
            };
            let validate = |v: &Value| -> Result<(), Vec<String>> {
                match v["answer"].as_str() {
                    Some(a) if !a.is_empty() && a.chars().count() <= 1200 => Ok(()),
                    _ => Err(vec![
                        "answer: expected a string of 1 to 1200 characters".into()
                    ]),
                }
            };
            let schema = crate::agents::structured::Schema {
                json_schema: r#"{"type":"object","properties":{"answer":{"type":"string","minLength":1,"maxLength":1200}},"required":["answer"],"additionalProperties":false}"#,
                validate: &validate,
            };
            hub.generate_structured(&cwd, &subagent_prompt(&request, &timeline), &schema, None)
                .await
                .map(|v| v["answer"].as_str().unwrap_or("").to_string())
                .map_err(|e| format!("{e:?}"))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeAgents {
        agents: Vec<Value>,
        workspaces: Vec<Value>,
        calls: Mutex<Vec<Value>>,
    }

    impl Agents for FakeAgents {
        fn snapshots(&self) -> Vec<Value> {
            self.agents.clone()
        }
        fn snapshot(&self, id: &str) -> Option<Value> {
            self.agents.iter().find(|a| a["id"] == id).cloned()
        }
        fn timeline(&self, _id: &str) -> BoxFut<'_, Vec<Value>> {
            Box::pin(async {
                vec![
                    json!({"type":"user_message","text":"fix   the\ntest"}),
                    json!({"type":"tool_call","name":"Bash","status":"completed"}),
                    json!({"type":"reasoning","text":"x"}),
                    json!({"type":"assistant_message","text":"done"}),
                ]
            })
        }
        fn workspaces(&self) -> Vec<Value> {
            self.workspaces.clone()
        }
        fn mcp(&self, params: Value) -> BoxFut<'_, Option<Value>> {
            self.calls.lock().unwrap().push(params.clone());
            Box::pin(async move {
                let structured = match params["name"].as_str() {
                    Some("create_agent") => json!({ "agentId": "a1" }),
                    Some("create_workspace") => json!({ "workspaceId": "w2", "title": "T" }),
                    _ => json!({ "success": true }),
                };
                Some(json!({ "content": [], "structuredContent": structured }))
            })
        }
    }

    fn tools(agents: FakeAgents) -> (Arc<FakeAgents>, Tools, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("companion-tools-{}", uuid::Uuid::new_v4()));
        let agents = Arc::new(agents);
        let runner: jobs::Runner = Arc::new(|_| Box::pin(async { Ok("answer".to_string()) }));
        let tools = Tools {
            agents: agents.clone(),
            jobs: Jobs::load(Some(dir.join("jobs.json")), runner),
            notebook: Arc::new(Store::new(&dir)),
            conversation_id: None,
            end_conversation: None,
        };
        (agents, tools, dir)
    }

    fn agent() -> Value {
        json!({ "id": "a1", "title": "Fixer", "workspaceId": "w1", "provider": "claude",
            "status": "running", "requiresAttention": true, "updatedAt": "2026-01-01T00:00:00.000Z",
            "model": "m", "currentModeId": null, "activeTurn": {"turnId":"t"},
            "pendingPermissions": [{"id":"p1","name":"Bash","title":"Run","kind":"tool"}] })
    }

    #[tokio::test]
    async fn validation_uses_zod_wording_and_defaults() {
        let (_, tools, _) = tools(FakeAgents::default());
        assert_eq!(
            tools
                .invoke("get_agent_status", json!({}))
                .await
                .unwrap_err(),
            "agentId: Invalid input: expected string, received undefined"
        );
        assert_eq!(
            tools
                .invoke("respond_to_permission", json!({"agentId":"","requestId":"r","decision":"maybe"}))
                .await
                .unwrap_err(),
            "agentId: Too small: expected string to have >=1 characters; decision: Invalid option: expected one of \"allow\"|\"deny\""
        );
        assert_eq!(
            tools
                .invoke("note", json!({"id":"x","kind":"topic","text":"t"}))
                .await
                .unwrap(),
            r#"{"noteCount":1}"#
        );
        assert_eq!(
            tools.invoke("nope", json!({})).await.unwrap_err(),
            unknown_tool("nope")
        );
        assert!(!tools.specs().iter().any(|s| s.name == "end_conversation"));
    }

    #[tokio::test]
    async fn agent_tools_read_snapshots_and_act_through_mcp() {
        let (agents, tools, _) = tools(FakeAgents {
            agents: vec![agent()],
            workspaces: vec![json!({"workspaceId":"w1","title":null,"displayName":"repo",
                "projectId":"p","branch":"main","cwd":"/r","archivedAt":null})],
            ..Default::default()
        });
        let status: Value = serde_json::from_str(
            &tools
                .invoke("get_agent_status", json!({"agentId":"a1"}))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(status["hasActiveTurn"], true);
        assert_eq!(status["needsAttention"], true);
        assert_eq!(status["pendingPermissions"][0]["requestId"], "p1");
        assert_eq!(
            tools.invoke("list_workspaces", json!({})).await.unwrap(),
            r#"{"workspaces":[{"workspaceId":"w1","name":"repo","projectId":"p","branch":"main","agentCount":1}]}"#
        );
        assert_eq!(
            tools
                .invoke(
                    "respond_to_permission",
                    json!({"agentId":"a1","requestId":"p9","decision":"allow"})
                )
                .await
                .unwrap_err(),
            "That permission request is no longer pending."
        );
        tools
            .invoke(
                "respond_to_permission",
                json!({"agentId":"a1","requestId":"p1","decision":"deny"}),
            )
            .await
            .unwrap();
        assert_eq!(
            agents.calls.lock().unwrap()[0]["arguments"]["response"],
            json!({"behavior":"deny"})
        );
        let started: Value = serde_json::from_str(
            &tools
                .invoke(
                    "create_agent",
                    json!({"workspaceId":"w1","provider":"claude","prompt":"go"}),
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(started["status"], "started");
        assert_eq!(
            tools
                .invoke(
                    "create_agent",
                    json!({"workspaceId":"zz","provider":"c","prompt":"go"})
                )
                .await
                .unwrap_err(),
            "No active workspace with id zz"
        );
        assert_eq!(
            tools
                .invoke(
                    "read_timeline",
                    json!({"agentId":"a1","question":"q","label":"l"})
                )
                .await
                .unwrap(),
            r#"{"timeline":"user: fix the test\ntool Bash: completed\nassistant: done"}"#
        );
    }

    #[test]
    fn the_subagent_prompt_matches_node() {
        let prompt = subagent_prompt(&json!({"question":"why?","agentId":"a1"}), "user: hi");
        assert!(prompt.ends_with(
            "Question: why?\n\nRecent activity for agent a1:\nuser: hi\n\nReturn JSON only, with a single field 'answer'."
        ));
    }
}
