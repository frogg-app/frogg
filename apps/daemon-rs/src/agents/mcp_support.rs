//! What the agent MCP tools (`mcp/agent_tools.rs`) need from the hub beyond the client
//! RPCs: creating an agent for a calling agent (`create-agent/create.ts`, MCP kind),
//! finish notices to that caller (`setupFinishNotification`, `agent-prompt.ts`), the
//! caller's provider options, waits with the tool timeout, closing (`kill_agent`),
//! listing, pending permissions and timelines.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::{expand_home, ConnRef, Dispatch, EventKind, Hub};

/// `PARENT_AGENT_ID_LABEL` (`@frogg/protocol/agent-labels`).
pub const PARENT_AGENT_ID_LABEL: &str = "frogg.parent-agent-id";

const FINISH_NOTIFICATION_MESSAGE_LIMIT: usize = 4000;

/// `wait_for_finish` as the tools see it.
pub struct WaitResult {
    /// `idle`, `error`, `permission` or `timeout`.
    pub status: String,
    pub snapshot: Value,
    pub last_message: Option<String>,
}

/// `formatSystemNotificationPrompt`.
pub fn system_notification_prompt(body: &str) -> String {
    format!("<frogg-system>\n{body}\n</frogg-system>")
}

/// `formatFinishNotificationBody`.
pub fn finish_notification_body(
    child: &str,
    title: &str,
    reason: &str,
    last_message: Option<&str>,
    permission: Option<&Value>,
) -> String {
    let mut sections = vec![format!("Agent {child} ({title}) {reason}.")];
    if reason == "needs permission" {
        if let Some(request) = permission {
            sections.push(
                "Respond with `respond_to_permission` using the `agentId` and `requestId` below."
                    .into(),
            );
            let payload = json!({
                "agentId": child,
                "requestId": request.get("id").cloned().unwrap_or(Value::Null),
                "request": request,
            });
            sections.push(format!(
                "<permission-request>\n{}\n</permission-request>",
                serde_json::to_string_pretty(&payload).unwrap_or_default()
            ));
        }
    }
    if let Some(text) = last_message.map(str::trim).filter(|t| !t.is_empty()) {
        // JS string lengths count UTF-16 units.
        let units: Vec<u16> = text.encode_utf16().collect();
        let text = if units.len() > FINISH_NOTIFICATION_MESSAGE_LIMIT {
            let omitted = units.len() - FINISH_NOTIFICATION_MESSAGE_LIMIT;
            format!(
                "{}\n[truncated {omitted} chars; use get_agent_activity for the full response]",
                String::from_utf16_lossy(&units[..FINISH_NOTIFICATION_MESSAGE_LIMIT])
            )
        } else {
            text.to_string()
        };
        sections.push(format!("<agent-response>\n{text}\n</agent-response>"));
    }
    sections.join("\n\n")
}

fn worktree_free(message: &Value) -> bool {
    message.get("worktree").is_none_or(Value::is_null)
}

impl Hub {
    /// Answers one client request the way a connection would.
    pub async fn request(self: &Arc<Self>, request: Value) -> Option<Value> {
        let conn = ConnRef::default();
        let frames = match self.dispatch(&request, &conn) {
            Dispatch::Now(frames) => frames,
            Dispatch::Later(future) => future.await,
        };
        frames
            .into_iter()
            .find_map(|frame| frame.get("message").cloned())
    }

    /// An agent's snapshot by exact id.
    pub fn agent_snapshot(&self, id: &str) -> Option<Value> {
        let state = self.state.lock().unwrap();
        state.agents.get(id).map(|agent| self.snapshot(agent))
    }

    /// Whether the agent record is `internal` (kept out of every listing).
    pub fn agent_internal(&self, id: &str) -> bool {
        let state = self.state.lock().unwrap();
        state
            .agents
            .get(id)
            .is_some_and(|a| a.record.get("internal") == Some(&Value::Bool(true)))
    }

    /// Every agent's snapshot (archived ones included).
    pub fn agent_snapshots(&self) -> Vec<Value> {
        let state = self.state.lock().unwrap();
        state.agents.values().map(|a| self.snapshot(a)).collect()
    }

    /// The daemon home the hub was loaded from (FROGG_HOME).
    pub fn home(&self) -> &std::path::Path {
        &self.home
    }

    /// `isAgentRunning` (bootstrap.ts): the hub holds the agent and it is neither closed
    /// nor archived.
    pub fn agent_running(&self, id: &str) -> bool {
        let state = self.state.lock().unwrap();
        state
            .agents
            .get(id)
            .is_some_and(|a| a.status != "closed" && a.str("archivedAt").is_none())
    }

    /// An archived agent gives up its to-do claims. In the background: this reads the to-do
    /// list of every project.
    pub(super) fn release_todo_claims(&self, id: &str) {
        let Some(hub) = self.me.upgrade() else { return };
        let id = id.to_string();
        let release = move || {
            crate::mcp::todo::release_agent(&crate::mcp::tools::todo_store(&hub), &id);
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(release)),
            Err(_) => release(),
        }
    }

    /// `resolveInheritedProviderConfig`: the caller's `providerOptions` when it runs
    /// the same provider.
    pub fn inherited_provider_options(&self, caller: &str, provider: &str) -> Option<Value> {
        let state = self.state.lock().unwrap();
        let agent = state.agents.get(caller)?;
        if agent.str("provider") != Some(provider) {
            return None;
        }
        agent
            .record
            .get("config")?
            .get("providerOptions")
            .filter(|o| !o.is_null())
            .cloned()
    }

    /// `create_agent_request` for the agent MCP. The caller has set labels (parent
    /// label included) and the place: `worktree` (session form) to branch from
    /// `config.cwd`, an existing `workspaceId`, or else a directory workspace for
    /// `config.cwd`; `_mcpCwd` overrides the cwd inside an existing workspace. With
    /// the worker connected Node makes or resolves the workspace (`mcp-host` ops); no
    /// client session is needed, unlike `create_in_workspace`.
    pub async fn create_for_mcp(self: &Arc<Self>, message: Value) -> Value {
        let request_id = message
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let failed = |error: String| {
            json!({ "type": "status", "payload": {
                "status": "agent_create_failed", "requestId": request_id, "error": error,
            }})
        };
        let mut message = message;
        if let Some(caller) = message.get("callerAgentId").and_then(Value::as_str) {
            let mut labels = message
                .get("labels")
                .cloned()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            labels[PARENT_AGENT_ID_LABEL] = json!(caller);
            message["labels"] = labels;
        }
        let provider = message
            .pointer("/config/provider")
            .and_then(Value::as_str)
            .unwrap_or("");
        if self.provider(provider).is_none() {
            return failed(format!("Provider {provider} is not available"));
        }
        // The front owns workspaces (FROGG_RS_NATIVE_WORKSPACES): provision natively, as
        // for a client's create, with the worktree setup reported in the agent's timeline
        // (Node's agent setup continuation for MCP-created worktrees).
        if crate::workspaces::registry::global().is_some() {
            message["_mcpAgentSetup"] = json!(true);
            return self.create_in_workspace(message, String::new()).await;
        }
        let cwd = message
            .pointer("/config/cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if self.node.get().is_some() {
            let worktree = message.get("worktree").filter(|w| w.is_object()).cloned();
            let body = match (
                &worktree,
                message.get("workspaceId").and_then(Value::as_str),
            ) {
                (Some(target), _) => json!({
                    "op": "create-worktree", "cwd": cwd, "target": target,
                    "prompt": message.get("initialPrompt"),
                }),
                (None, Some(id)) => json!({ "op": "workspace", "workspaceId": id }),
                (None, None) => {
                    if !expand_home(&cwd).is_dir() {
                        return failed(format!(
                            "Working directory does not exist or is not a directory: {cwd}"
                        ));
                    }
                    json!({ "op": "ensure-workspace", "cwd": cwd })
                }
            };
            let reply = match self.node_post("/internal/front/mcp-host", &body).await {
                Some((200, reply)) => reply,
                _ => return failed("The workspace service is unavailable".into()),
            };
            if let Some(error) = reply.get("error").and_then(Value::as_str) {
                return failed(error.to_string());
            }
            let Some(id) = reply.get("workspaceId").and_then(Value::as_str) else {
                return failed("The workspace service is unavailable".into());
            };
            message["workspaceId"] = json!(id);
            if let Some(dir) = reply.get("cwd").filter(|c| c.is_string()) {
                message["config"]["cwd"] = dir.clone();
            }
        }
        if worktree_free(&message) {
            if let Some(cwd) = message.get("_mcpCwd").cloned() {
                message["config"]["cwd"] = cwd;
            }
        }
        self.create(&message, &request_id, None)
    }

    /// `appendTimelineItemIfAgentKnown`: appends `item` to the agent's timeline and
    /// streams it. False when the agent is gone.
    pub fn append_timeline_item(&self, id: &str, item: Value) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(agent) = state.agents.get_mut(id) else {
            return false;
        };
        let frame = self.append_row(agent, id, item, None);
        self.emit(id, EventKind::Stream, frame);
        true
    }

    /// `sendPromptToAgent` for a tool: reopens an archived agent, sends `text` (framed as
    /// the calling agent's message when `sender` is set) and returns the agent's id.
    pub async fn prompt_for_mcp(
        self: &Arc<Self>,
        id: &str,
        text: &str,
        sender: Option<&str>,
    ) -> Result<String, String> {
        self.unarchive_for_prompt(id)?;
        self.ensure_history(id).await;
        let mut message = json!({ "text": text });
        if let Some(sender) = sender {
            message["senderAgentId"] = json!(sender);
        }
        self.send_with(id, &message, true, false)
    }

    /// `waitForAgentWithTimeout`: waits for the turn to end, a permission or `timeout`.
    pub async fn wait_for_mcp(self: &Arc<Self>, id: &str, timeout: Duration) -> WaitResult {
        let request = json!({
            "type": "wait_for_finish_request", "requestId": "mcp-wait", "agentId": id,
            "timeoutMs": timeout.as_millis() as u64,
        });
        let reply = self.request(request).await.unwrap_or(Value::Null);
        let payload = reply.get("payload").cloned().unwrap_or(Value::Null);
        WaitResult {
            status: payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_string(),
            snapshot: payload
                .get("final")
                .cloned()
                .filter(|f| !f.is_null())
                .or_else(|| self.agent_snapshot(id))
                .unwrap_or(Value::Null),
            last_message: payload
                .get("lastMessage")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    }

    /// The timeline items of an agent, its provider history loaded first.
    pub async fn timeline_items(&self, id: &str) -> Option<Vec<Value>> {
        self.ensure_history(id).await;
        let state = self.state.lock().unwrap();
        let agent = state.agents.get(id)?;
        Some(agent.timeline.rows.iter().map(|r| r.item.clone()).collect())
    }

    /// `closeAgentCommand` (`kill_agent`): ends the session; the record stays.
    pub fn close_for_mcp(&self, id: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let Some(agent) = state.agents.get_mut(id) else {
            return Err(format!("Agent {id} not found"));
        };
        agent.queue.clear();
        if let Some(cancel) = &agent.cancel {
            let _ = cancel.send(true);
        }
        self.clear_permissions(agent, id, false, None);
        agent.status = "closed";
        agent.record.insert("lastStatus".into(), json!("closed"));
        agent.active_turn = None;
        for waiter in agent.waiters.drain(..) {
            let _ = waiter.send(());
        }
        self.release(agent);
        self.persist(agent);
        self.publish(&mut state, id);
        drop(state);
        Ok(())
    }

    /// `setAgentFeature` for each value: stored in `config.featureValues`.
    pub fn set_features_for_mcp(
        &self,
        id: &str,
        features: &serde_json::Map<String, Value>,
    ) -> Result<String, String> {
        self.mutate(id, |agent| {
            let config = agent.record.entry("config").or_insert_with(|| json!({}));
            if let Some(config) = config.as_object_mut() {
                let values = config.entry("featureValues").or_insert_with(|| json!({}));
                if !values.is_object() {
                    *values = json!({});
                }
                if let Some(values) = values.as_object_mut() {
                    for (k, v) in features {
                        values.insert(k.clone(), v.clone());
                    }
                }
            }
            Ok(())
        })
    }

    /// `setupFinishNotification`: tells `caller` once `child`'s run finishes, errors,
    /// needs permission (not terminal) or the child is closed. With `require_parent`
    /// the notice goes only while `caller` is the child's parent.
    pub fn notify_on_finish(self: &Arc<Self>, child: &str, caller: &str, require_parent: bool) {
        let mut attention = self.attention();
        let mut events = self.subscribe();
        let (hub, child, caller) = (self.clone(), child.to_string(), caller.to_string());
        let status = |hub: &Arc<Hub>, id: &str| {
            let state = hub.state.lock().unwrap();
            state.agents.get(id).map(|a| a.status)
        };
        match status(self, &child) {
            None | Some("closed") => return,
            Some("error") => {
                hub.send_finish_notice(&child, &caller, "errored", None, require_parent);
                return;
            }
            // Callers arm this right after the prompt began its turn, so an idle agent
            // has already finished it (fast providers).
            Some("idle") => {
                hub.send_finish_notice(&child, &caller, "finished", None, require_parent);
                return;
            }
            _ => {}
        }
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    notice = attention.recv() => {
                        let notice = match notice {
                            Ok(n) => n,
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(_) => return,
                        };
                        if notice.agent_id != child {
                            continue;
                        }
                        match notice.reason {
                            "permission" => hub.send_finish_notice(
                                &child, &caller, "needs permission",
                                notice.permission.as_ref(), require_parent,
                            ),
                            "error" => {
                                hub.send_finish_notice(&child, &caller, "errored", None, require_parent);
                                return;
                            }
                            _ => {
                                hub.send_finish_notice(&child, &caller, "finished", None, require_parent);
                                return;
                            }
                        }
                    }
                    event = events.recv() => {
                        match event {
                            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                            Err(_) => return,
                        }
                        match status(&hub, &child) {
                            None => return,
                            Some("closed") => {
                                hub.send_finish_notice(&child, &caller, "was closed", None, require_parent);
                                return;
                            }
                            _ => {}
                        }
                    }
                }
            }
        });
    }

    fn send_finish_notice(
        self: &Arc<Self>,
        child: &str,
        caller: &str,
        reason: &str,
        permission: Option<&Value>,
        require_parent: bool,
    ) {
        let body = {
            let state = self.state.lock().unwrap();
            let Some(parent) = state.agents.get(caller) else {
                return;
            };
            if parent
                .record
                .get("archivedAt")
                .is_some_and(|a| !a.is_null())
            {
                return;
            }
            let Some(agent) = state.agents.get(child) else {
                return;
            };
            let parent_label = agent
                .record
                .get("labels")
                .and_then(|l| l.get(PARENT_AGENT_ID_LABEL))
                .and_then(Value::as_str);
            if require_parent && parent_label != Some(caller) {
                return;
            }
            let title = agent.str("title").unwrap_or(child).to_string();
            finish_notification_body(
                child,
                &title,
                reason,
                agent.last_message.as_deref(),
                permission,
            )
        };
        let prompt = system_notification_prompt(&body);
        let caller_id = caller.to_owned();
        let (hub, child, caller) = (self.clone(), child.to_owned(), caller.to_owned());
        let send = move |hub: &Arc<Hub>| {
            if let Err(error) = hub.send_system(&caller, &prompt, false) {
                tracing::warn!(%child, %caller, %error, "failed to notify caller agent");
            }
        };
        if self
            .pending_async_history(&json!({ "agentId": caller_id }))
            .is_none()
        {
            return send(&hub);
        }
        tokio::spawn(async move {
            hub.ensure_history(&caller_id).await;
            send(&hub);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn child_finish_notifies_the_parent() {
        let home = std::env::temp_dir().join(format!("frogg-mcp-hub-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let cwd = home.to_string_lossy().into_owned();
        let hub = Hub::load(&home);
        let make = |caller: Option<&str>, prompt: &str| {
            let mut m = json!({ "type": "create_agent_request", "requestId": "r",
                "config": { "provider": "mock", "cwd": cwd, "title": "Kid",
                            "providerOptions": { "a": 1 } },
                "initialPrompt": prompt });
            if let Some(c) = caller {
                m["callerAgentId"] = json!(c);
            }
            m
        };
        let parent = hub.create_for_mcp(make(None, "")).await;
        let parent = parent["payload"]["agentId"].as_str().unwrap().to_string();
        assert_eq!(
            hub.inherited_provider_options(&parent, "mock"),
            Some(json!({ "a": 1 }))
        );
        assert_eq!(hub.inherited_provider_options(&parent, "claude"), None);
        let child = hub
            .create_for_mcp(make(Some(&parent), "Say 'hello world' and nothing else"))
            .await;
        let child = child["payload"]["agentId"].as_str().unwrap().to_string();
        let snapshot = hub.agent_snapshot(&child).unwrap();
        assert_eq!(snapshot["labels"][PARENT_AGENT_ID_LABEL], json!(parent));
        hub.notify_on_finish(&child, &parent, true);
        let done = hub.wait_for_mcp(&child, Duration::from_secs(5)).await;
        assert_eq!(done.status, "idle");
        let mut text = String::new();
        for _ in 0..100 {
            let items = hub.timeline_items(&parent).await.unwrap();
            if let Some(t) = items.iter().find_map(|i| i["text"].as_str()) {
                text = t.to_string();
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            text,
            format!("<frogg-system>\nAgent {child} (Kid) finished.\n\n<agent-response>\nhello world\n</agent-response>\n</frogg-system>")
        );
        hub.close_for_mcp(&child).unwrap();
        assert_eq!(hub.agent_snapshot(&child).unwrap()["status"], "closed");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The child's finish reaches its parent only; the parent's own finish reaches the user.
    #[tokio::test]
    async fn a_delegated_child_does_not_notify_the_user() {
        let home = std::env::temp_dir().join(format!("frogg-quiet-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let cwd = home.to_string_lossy().into_owned();
        let hub = Hub::load(&home);
        let push = crate::push::native::PushService::new(&home, "srv".into());
        let frames: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
        let sink = frames.clone();
        let _conn = push.connect(
            Box::new(move |frame| {
                sink.lock()
                    .unwrap()
                    .push(serde_json::from_str(&frame).unwrap());
                true
            }),
            Box::new(|| true),
        );
        push.watch_agents(&hub);
        let mut plugins = hub.attention();
        let mut raw = hub.attention();

        let mut ids: Vec<String> = Vec::new();
        for _ in 0..2 {
            let mut m = json!({ "type": "create_agent_request", "requestId": "r",
                "config": { "provider": "mock", "cwd": cwd, "title": "Kid" } });
            if let Some(parent) = ids.first() {
                m["callerAgentId"] = json!(parent);
            }
            let made = hub.create_for_mcp(m).await;
            let id = made["payload"]["agentId"].as_str().unwrap().to_string();
            let mut state = hub.state.lock().unwrap();
            let agent = state.agents.get_mut(&id).unwrap();
            agent.record.insert("workspaceId".into(), json!("w1"));
            drop(state);
            ids.push(id);
        }
        let (parent, child) = (&ids[0], &ids[1]);
        hub.send_with(
            child,
            &json!({ "text": "Say 'hi' and nothing else" }),
            false,
            true,
        )
        .unwrap();
        hub.notify_on_finish(child, parent, true);

        // The first event the user hears of is the parent's, after it was told of the child.
        let limit = Duration::from_secs(10);
        let heard = tokio::time::timeout(limit, super::super::next_user_attention(&mut plugins))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((&heard.agent_id, heard.reason), (parent, "finished"));
        let first = raw.recv().await.unwrap();
        assert_eq!((&first.agent_id, first.quiet), (child, true));
        for _ in 0..100 {
            if !frames.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let told: Vec<Value> = frames
            .lock()
            .unwrap()
            .iter()
            .map(|f| f["message"]["payload"]["agentId"].clone())
            .collect();
        assert_eq!(told, vec![json!(parent)]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn finish_body_matches_node() {
        assert_eq!(
            finish_notification_body("a1", "Child", "finished", Some("  done \n"), None),
            "Agent a1 (Child) finished.\n\n<agent-response>\ndone\n</agent-response>"
        );
        let request = json!({ "id": "p1", "name": "Bash" });
        let body = finish_notification_body("a1", "a1", "needs permission", None, Some(&request));
        assert!(body.starts_with(
            "Agent a1 (a1) needs permission.\n\nRespond with `respond_to_permission`"
        ));
        assert!(body.contains("\"requestId\": \"p1\""));
        let long = "x".repeat(4005);
        let body = finish_notification_body("a", "t", "finished", Some(&long), None);
        assert!(body.ends_with(
            "[truncated 5 chars; use get_agent_activity for the full response]\n</agent-response>"
        ));
        assert_eq!(
            system_notification_prompt("b"),
            "<frogg-system>\nb\n</frogg-system>"
        );
    }
}
