//! `daemon-executions.ts` and `execution-controller.ts`: agents a Hub relationship
//! creates and controls, one per execution id, created through the native agents
//! hub like any `create_agent_request` and owned by `{ kind: "daemon", daemonId,
//! executionId }`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::future::{FutureExt, Shared};
use serde_json::{json, Map, Value};

use super::remote::BoxFuture;
use crate::agents::Hub;

type SharedResult<T, E = String> = Shared<BoxFuture<Result<T, E>>>;

/// Archives a workspace for an `archive` control (`archiveWorkspaceByIdExternal`).
pub type ArchiveWorkspace =
    Arc<dyn Fn(String, String) -> BoxFuture<Result<(), String>> + Send + Sync>;

#[derive(Default)]
struct Inner {
    retired: bool,
    generation: u64,
    creates: HashMap<String, SharedResult<Value, CreateError>>,
    controls: HashMap<String, SharedResult<()>>,
    lanes: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
}

/// `DaemonExecutions` for one relationship daemon id.
pub struct Executions {
    daemon_id: String,
    hub: Arc<Hub>,
    archive: ArchiveWorkspace,
    /// The Hub session's front connection id, for Node's workspace provisioning.
    conn: Mutex<String>,
    inner: Mutex<Inner>,
}

const AUTHORITY_INACTIVE: &str = "Hub relationship authority is no longer active";

/// `HubExecutionAgentCreateError`: `code`, `message` and, for a refused configuration, the
/// provider and its issues.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateError(Value);

impl From<String> for CreateError {
    fn from(message: String) -> Self {
        Self(json!({ "code": "create_failed", "message": message }))
    }
}

impl Executions {
    pub fn new(daemon_id: &str, hub: Arc<Hub>, archive: ArchiveWorkspace) -> Arc<Self> {
        Arc::new(Self {
            daemon_id: daemon_id.to_string(),
            hub,
            archive,
            conn: Mutex::new(String::new()),
            inner: Mutex::default(),
        })
    }

    pub fn daemon_id(&self) -> &str {
        &self.daemon_id
    }

    pub fn set_conn(&self, conn: &str) {
        *self.conn.lock().unwrap() = conn.to_string();
    }

    fn owner(&self, execution_id: &str) -> Value {
        json!({ "kind": "daemon", "daemonId": self.daemon_id, "executionId": execution_id })
    }

    fn require_authority(&self, generation: u64, operation: &str) -> Result<(), String> {
        let inner = self.inner.lock().unwrap();
        if inner.retired || inner.generation != generation {
            return Err(format!(
                "Hub relationship authority ended during {operation}"
            ));
        }
        Ok(())
    }

    /// `invalidateAuthority`: no new work; in-flight work fails its next check.
    pub async fn invalidate_authority(&self) {
        let pending: Vec<BoxFuture<()>> = {
            let mut inner = self.inner.lock().unwrap();
            inner.retired = true;
            inner.generation += 1;
            let creates = inner
                .creates
                .values()
                .cloned()
                .map(|f| f.map(|_| ()).boxed());
            let controls = inner
                .controls
                .values()
                .cloned()
                .map(|f| f.map(|_| ()).boxed());
            creates.chain(controls).collect()
        };
        futures_util::future::join_all(pending).await;
    }

    /// Create (or find) the execution's agent; the snapshot on success.
    pub fn create(self: &Arc<Self>, input: Value) -> BoxFuture<Result<Value, CreateError>> {
        let execution_id = input
            .get("executionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut inner = self.inner.lock().unwrap();
        if inner.retired {
            return Box::pin(async { Err(AUTHORITY_INACTIVE.to_string().into()) });
        }
        if let Some(pending) = inner.creates.get(&execution_id) {
            return Box::pin(pending.clone());
        }
        let generation = inner.generation;
        let this = self.clone();
        let key = execution_id.clone();
        let work: BoxFuture<Result<Value, CreateError>> = Box::pin(async move {
            let result = this.create_or_resolve(&key, input, generation).await;
            this.inner.lock().unwrap().creates.remove(&key);
            result
        });
        let shared = work.shared();
        inner.creates.insert(execution_id, shared.clone());
        Box::pin(shared)
    }

    async fn create_or_resolve(
        self: &Arc<Self>,
        execution_id: &str,
        input: Value,
        generation: u64,
    ) -> Result<Value, CreateError> {
        if let Some(existing) = self.hub.find_owned(&self.daemon_id, execution_id) {
            require_workspace(&existing.id, existing.workspace_id.as_deref())?;
            self.require_authority(generation, "agent creation")?;
            return self
                .hub
                .agent_snapshot(&existing.id)
                .ok_or_else(|| format!("Agent {} not found", existing.id).into());
        }
        self.require_authority(generation, "agent creation")?;
        require_hub_mcp_namespace(input.get("mcpServers"))?;
        require_tool_policy_servers(input.get("toolPolicy"), input.get("mcpServers"))?;

        let message = create_agent_message(&input, self.owner(execution_id));
        if let Some(refused) = self.hub.refuse_owned(&message["config"]) {
            return Err(CreateError(refused));
        }
        let conn = self.conn.lock().unwrap().clone();
        let reply = self.hub.create_owned(message, conn).await;
        let payload = reply.get("payload").cloned().unwrap_or(Value::Null);
        if payload.get("status").and_then(Value::as_str) != Some("agent_created") {
            return Err(payload
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Failed to create agent")
                .to_string()
                .into());
        }
        let agent_id = payload
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let checked = self
            .require_authority(generation, "agent creation")
            .and_then(|()| {
                let snapshot = self.hub.agent_snapshot(&agent_id);
                let workspace = self
                    .hub
                    .find_owned(&self.daemon_id, execution_id)
                    .and_then(|a| a.workspace_id);
                require_workspace(&agent_id, workspace.as_deref())?;
                snapshot.ok_or_else(|| format!("Agent {agent_id} not found"))
            });
        if checked.is_err() {
            self.hub.interrupt_agent(&agent_id).ok();
            self.hub.discard_agent(&agent_id);
        }
        Ok(checked?)
    }

    /// Interrupt or archive the execution's agent, one action at a time per
    /// execution and after any create of it in flight. A repeat of an action
    /// still running joins it.
    pub fn control(
        self: &Arc<Self>,
        request_id: &str,
        execution_id: &str,
        action: &str,
    ) -> BoxFuture<Result<(), String>> {
        let mut inner = self.inner.lock().unwrap();
        if inner.retired {
            return Box::pin(async { Err(AUTHORITY_INACTIVE.to_string()) });
        }
        let action_key = format!("{execution_id}\0{action}");
        if let Some(pending) = inner.controls.get(&action_key) {
            return Box::pin(pending.clone());
        }
        let lane = inner
            .lanes
            .entry(execution_id.to_string())
            .or_default()
            .clone();
        let create = inner.creates.get(execution_id).cloned();
        let generation = inner.generation;
        let this = self.clone();
        let (request_id, execution_id, action) = (
            request_id.to_string(),
            execution_id.to_string(),
            action.to_string(),
        );
        let key = action_key.clone();
        let work: BoxFuture<Result<(), String>> = Box::pin(async move {
            let result = {
                let _turn = lane.lock().await;
                if let Some(create) = create {
                    let _ = create.await;
                }
                this.control_owned(&request_id, &execution_id, &action, generation)
                    .await
            };
            let mut inner = this.inner.lock().unwrap();
            inner.controls.remove(&key);
            if Arc::strong_count(&lane) <= 2 {
                inner.lanes.remove(&execution_id);
            }
            result
        });
        let shared = work.shared();
        inner.controls.insert(action_key, shared.clone());
        Box::pin(shared)
    }

    async fn control_owned(
        &self,
        request_id: &str,
        execution_id: &str,
        action: &str,
        generation: u64,
    ) -> Result<(), String> {
        self.require_authority(generation, "execution control")?;
        let Some(record) = self.hub.find_owned(&self.daemon_id, execution_id) else {
            return Ok(());
        };
        if action == "interrupt" {
            if !record.archived {
                self.hub.interrupt_agent(&record.id)?;
            }
            return Ok(());
        }
        let workspace = require_workspace(&record.id, record.workspace_id.as_deref())?;
        self.require_authority(generation, "execution control")?;
        (self.archive)(workspace.to_string(), request_id.to_string()).await
    }
}

fn require_workspace<'a>(agent_id: &str, workspace: Option<&'a str>) -> Result<&'a str, String> {
    workspace
        .filter(|w| !w.is_empty())
        .ok_or_else(|| format!("Hub execution agent {agent_id} has no workspaceId"))
}

fn require_hub_mcp_namespace(servers: Option<&Value>) -> Result<(), String> {
    if servers
        .and_then(Value::as_object)
        .is_some_and(|s| s.contains_key("frogg"))
    {
        return Err("Hub execution MCP server name \"frogg\" is reserved by the daemon".into());
    }
    Ok(())
}

fn require_tool_policy_servers(
    policy: Option<&Value>,
    servers: Option<&Value>,
) -> Result<(), String> {
    let Some(policy) = policy.filter(|p| p.is_object()) else {
        return Ok(());
    };
    let names = servers.and_then(Value::as_object);
    for grant in policy
        .get("preapproved")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let server = grant.get("server").and_then(Value::as_str).unwrap_or("");
        let tool = grant.get("tool").and_then(Value::as_str).unwrap_or("");
        if !names.is_some_and(|n| n.contains_key(server)) {
            return Err(format!(
                "Hub tool preapproval '{server}.{tool}' requires MCP server '{server}' in the same create request"
            ));
        }
    }
    Ok(())
}

/// The `create_agent_request` a Hub create stands for (`createAgentCommand` with
/// `kind: "mcp"`, the prompt as title and first message, in the background).
pub fn create_agent_message(input: &Value, owner: Value) -> Value {
    let mut config = Map::new();
    config.insert("provider".into(), input["provider"].clone());
    config.insert("cwd".into(), input["cwd"].clone());
    config.insert("title".into(), input["prompt"].clone());
    for key in [
        "model",
        "modeId",
        "thinkingOptionId",
        "featureValues",
        "providerOptions",
        "toolPolicy",
        "mcpServers",
    ] {
        if let Some(value) = input.get(key).filter(|v| !v.is_null()) {
            config.insert(key.into(), value.clone());
        }
    }
    let mut message = json!({
        "type": "create_agent_request",
        "requestId": format!("hub-exec-{}", uuid::Uuid::new_v4()),
        "config": Value::Object(config),
        "initialPrompt": input["prompt"].clone(),
        "_owner": owner,
    });
    if let Some(worktree) = input.get("worktree").filter(|v| v.is_object()) {
        message["worktree"] = worktree.clone();
    }
    if let Some(env) = input.get("env").filter(|v| v.is_object()) {
        message["env"] = env.clone();
    }
    message
}

fn blank(message: &Value, field: &str) -> Option<String> {
    let value = message.get(field).and_then(Value::as_str).unwrap_or("");
    value
        .trim()
        .is_empty()
        .then(|| format!("Hub agent {field} cannot be blank"))
}

fn is_absolute(path: &str) -> bool {
    std::path::Path::new(path).is_absolute()
}

/// `hub.execution.agent.create.request` → its response message.
pub async fn create_response(executions: Arc<Executions>, message: Value) -> Value {
    let request_id = message["requestId"].clone();
    let execution_id = message["executionId"].clone();
    let checked = ["executionId", "prompt", "cwd"]
        .iter()
        .find_map(|f| blank(&message, f))
        .map(Err)
        .unwrap_or_else(|| {
            if is_absolute(message["cwd"].as_str().unwrap_or("")) {
                Ok(())
            } else {
                Err("Hub agent cwd must be absolute".to_string())
            }
        });
    let tool_policy = message.get("toolPolicy").is_some_and(|p| !p.is_null());
    let result = match checked {
        Ok(()) => executions.create(message).await,
        Err(error) => Err(error.into()),
    };
    match result {
        Ok(agent) => {
            let mut payload = json!({
                "requestId": request_id, "executionId": execution_id,
                "agentId": agent["id"].clone(), "agent": agent, "success": true,
            });
            if tool_policy {
                payload["toolPolicyApplied"] = json!(true);
            }
            payload["error"] = Value::Null;
            json!({ "type": "hub.execution.agent.create.response", "payload": payload })
        }
        Err(error) => json!({ "type": "hub.execution.agent.create.response", "payload": {
            "requestId": request_id, "executionId": execution_id, "agentId": null, "agent": null,
            "success": false, "error": error.0,
        }}),
    }
}

/// `hub.execution.agent.validate.request` → its response message.
pub async fn validate_response(hub: Arc<Hub>, message: Value) -> Value {
    let issues = hub.validate_configuration(&message).await;
    json!({ "type": "hub.execution.agent.validate.response", "payload": {
        "requestId": message["requestId"], "valid": issues.is_empty(), "issues": issues,
        "error": null,
    }})
}

/// `hub.execution.control.request` → its response message.
pub async fn control_response(executions: Arc<Executions>, message: Value) -> Value {
    let request_id = message["requestId"].as_str().unwrap_or("").to_string();
    let execution_id = message["executionId"].as_str().unwrap_or("").to_string();
    let action = message["action"].as_str().unwrap_or("").to_string();
    let result = match blank(&message, "executionId") {
        Some(error) => Err(error),
        None if action != "interrupt" && action != "archive" => {
            Err(format!("Unknown Hub execution action: {action}"))
        }
        None => {
            executions
                .control(&request_id, &execution_id, &action)
                .await
        }
    };
    json!({ "type": "hub.execution.control.response", "payload": {
        "requestId": request_id, "executionId": execution_id, "action": action,
        "success": result.is_ok(), "error": result.err(),
    }})
}

/// An agent event as the Hub sees it (`OwnedAgentEvent`), when this relationship
/// owns the agent: `agent_update` → `hub.execution.agent.update`, `agent_stream` →
/// `hub.execution.agent.stream`.
pub fn project_event(hub: &Hub, daemon_id: &str, event: &crate::agents::Event) -> Option<Value> {
    use crate::agents::EventKind;
    if !matches!(event.kind, EventKind::Update | EventKind::Stream) {
        return None;
    }
    let execution = hub.owned_execution(&event.agent_id, daemon_id)?;
    let frame: Value = serde_json::from_str(&event.frame).ok()?;
    let message = frame.get("message")?;
    let payload = message.get("payload")?;
    match message.get("type")?.as_str()? {
        "agent_update" => {
            let agent = payload.get("agent")?;
            Some(json!({ "type": "hub.execution.agent.update", "payload": {
                "executionId": execution, "agentId": event.agent_id, "agent": agent,
            }}))
        }
        "agent_stream" => Some(json!({ "type": "hub.execution.agent.stream", "payload": {
            "executionId": execution, "agentId": event.agent_id, "event": payload.get("event")?,
        }})),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn hub() -> (Arc<Hub>, std::path::PathBuf) {
        let home = std::env::temp_dir().join(format!("frogg-hubexec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        (Hub::load(&home), home)
    }

    fn executions(hub: Arc<Hub>) -> (Arc<Executions>, Arc<AtomicUsize>) {
        let archived = Arc::new(AtomicUsize::new(0));
        let counter = archived.clone();
        let archive: ArchiveWorkspace = Arc::new(move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        });
        (Executions::new("daemon-1", hub, archive), archived)
    }

    fn create_request(execution: &str, cwd: &std::path::Path) -> Value {
        json!({ "type": "hub.execution.agent.create.request", "requestId": "r1",
                "executionId": execution, "provider": "mock",
                "cwd": cwd.to_string_lossy(), "prompt": "hello" })
    }

    #[tokio::test]
    async fn validates_fields_before_creating() {
        let (hub, home) = hub();
        let (exec, _) = executions(hub);
        let mut message = create_request("e1", &home);
        message["prompt"] = json!("  ");
        let reply = create_response(exec.clone(), message).await;
        assert_eq!(reply["payload"]["success"], json!(false));
        assert_eq!(
            reply["payload"]["error"],
            json!({ "code": "create_failed", "message": "Hub agent prompt cannot be blank" })
        );
        let mut relative = create_request("e1", &home);
        relative["cwd"] = json!("relative/dir");
        let reply = create_response(exec.clone(), relative).await;
        assert_eq!(
            reply["payload"]["error"]["message"],
            json!("Hub agent cwd must be absolute")
        );

        let mut reserved = create_request("e1", &home);
        reserved["mcpServers"] = json!({ "frogg": { "type": "http", "url": "http://x" } });
        let reply = create_response(exec.clone(), reserved).await;
        assert_eq!(
            reply["payload"]["error"]["message"],
            json!("Hub execution MCP server name \"frogg\" is reserved by the daemon")
        );
        let mut options = create_request("e1", &home);
        options["provider"] = json!("claude");
        options["providerOptions"] = json!({ "allowedTools": [1] });
        let reply = create_response(exec.clone(), options).await;
        let error = &reply["payload"]["error"];
        assert_eq!(error["code"], "provider_options_invalid", "{reply}");
        assert_eq!(error["provider"], "claude");
        assert_eq!(error["issues"][0]["path"], json!(["allowedTools", 0]));
        let mut grant = create_request("e1", &home);
        grant["toolPolicy"] = json!({ "preapproved": [{ "server": "s", "tool": "t" }] });
        let reply = create_response(exec, grant).await;
        assert_eq!(
            reply["payload"]["error"]["message"],
            json!("Hub tool preapproval 's.t' requires MCP server 's' in the same create request")
        );
    }

    #[tokio::test]
    async fn existing_owned_agent_is_resolved_not_recreated() {
        let (hub, home) = hub();
        hub.insert_owned_for_test(
            "agent-1",
            json!({ "kind": "daemon", "daemonId": "daemon-1", "executionId": "e1" }),
            Some("ws-1"),
        );
        let (exec, _) = executions(hub.clone());
        let reply = create_response(exec.clone(), create_request("e1", &home)).await;
        assert_eq!(reply["payload"]["success"], json!(true));
        assert_eq!(reply["payload"]["agentId"], json!("agent-1"));
        assert_eq!(reply["payload"]["error"], Value::Null);
        // Another relationship's agent is not this one's.
        assert!(hub.find_owned("daemon-2", "e1").is_none());
    }

    #[tokio::test]
    async fn owned_agent_without_workspace_fails() {
        let (hub, home) = hub();
        hub.insert_owned_for_test(
            "agent-1",
            json!({ "kind": "daemon", "daemonId": "daemon-1", "executionId": "e1" }),
            None,
        );
        let (exec, _) = executions(hub);
        let reply = create_response(exec, create_request("e1", &home)).await;
        assert_eq!(
            reply["payload"]["error"]["message"],
            json!("Hub execution agent agent-1 has no workspaceId")
        );
    }

    #[tokio::test]
    async fn concurrent_creates_share_one_agent_and_owner_is_stored() {
        let (hub, home) = hub();
        let (exec, _) = executions(hub.clone());
        let a = exec.create(create_request("e1", &home));
        let b = exec.create(create_request("e1", &home));
        let (a, b) = futures_util::future::join(a, b).await;
        // Without Node there is no workspace, which a Hub execution requires; the
        // half-made agent is discarded, and both callers see the one failure.
        assert_eq!(a, b);
        let error = a.unwrap_err().0;
        assert!(error.to_string().contains("has no workspaceId"), "{error}");
        assert!(hub.find_owned("daemon-1", "e1").is_none());
    }

    #[tokio::test]
    async fn control_interrupt_is_idempotent_and_unknown_execution_succeeds() {
        let (hub, _home) = hub();
        hub.insert_owned_for_test(
            "agent-1",
            json!({ "kind": "daemon", "daemonId": "daemon-1", "executionId": "e1" }),
            Some("ws-1"),
        );
        let (exec, archived) = executions(hub);
        let request = |id: &str, execution: &str, action: &str| {
            json!({ "type": "hub.execution.control.request", "requestId": id,
                    "executionId": execution, "action": action })
        };
        let first = control_response(exec.clone(), request("i1", "e1", "interrupt")).await;
        let again = control_response(exec.clone(), request("i2", "e1", "interrupt")).await;
        assert_eq!(
            first,
            json!({ "type": "hub.execution.control.response", "payload": {
                "requestId": "i1", "executionId": "e1", "action": "interrupt",
                "success": true, "error": null }})
        );
        assert_eq!(again["payload"]["success"], json!(true));
        let missing = control_response(exec.clone(), request("m", "nope", "archive")).await;
        assert_eq!(missing["payload"]["success"], json!(true));
        assert_eq!(archived.load(Ordering::SeqCst), 0);
        let archive = control_response(exec.clone(), request("a", "e1", "archive")).await;
        assert_eq!(archive["payload"]["success"], json!(true));
        assert_eq!(archived.load(Ordering::SeqCst), 1);
        let blank = control_response(exec, request("b", " ", "interrupt")).await;
        assert_eq!(
            blank["payload"]["error"],
            json!("Hub agent executionId cannot be blank")
        );
    }

    #[tokio::test]
    async fn retired_authority_refuses_new_work() {
        let (hub, home) = hub();
        let (exec, _) = executions(hub);
        exec.invalidate_authority().await;
        assert_eq!(
            exec.create(create_request("e1", &home)).await.unwrap_err(),
            CreateError::from(AUTHORITY_INACTIVE.to_string())
        );
        assert_eq!(
            exec.control("r", "e1", "interrupt").await.unwrap_err(),
            AUTHORITY_INACTIVE
        );
    }

    #[test]
    fn create_message_carries_owner_prompt_and_config() {
        let input = json!({ "executionId": "e1", "provider": "codex", "cwd": "/w",
            "prompt": "do it", "model": "m", "mcpServers": { "s": {} },
            "worktree": { "mode": "branch-off", "newBranch": "b", "base": "main" } });
        let message = create_agent_message(&input, json!({ "kind": "daemon" }));
        assert_eq!(message["type"], json!("create_agent_request"));
        assert_eq!(
            message["config"],
            json!({ "provider": "codex", "cwd": "/w", "title": "do it", "model": "m",
                    "mcpServers": { "s": {} } })
        );
        assert_eq!(message["initialPrompt"], json!("do it"));
        assert_eq!(message["_owner"], json!({ "kind": "daemon" }));
        assert_eq!(message["worktree"]["mode"], json!("branch-off"));
    }
}
