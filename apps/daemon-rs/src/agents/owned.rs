//! What Hub executions (`hubexec/`) need from the native agent manager: agents a
//! Hub relationship owns (`DaemonAgentOwner` in agent-owner.ts, stored as the
//! record's `owner`), found by execution, projected and controlled.

use std::sync::Arc;

use serde_json::Value;

use super::Hub;

/// A stored agent owned by a Hub execution.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnedAgent {
    pub id: String,
    pub workspace_id: Option<String>,
    pub archived: bool,
}

fn owned_by(record: &serde_json::Map<String, Value>, daemon_id: &str) -> Option<String> {
    let owner = record.get("owner")?;
    if owner.get("kind").and_then(Value::as_str) != Some("daemon")
        || owner.get("daemonId").and_then(Value::as_str) != Some(daemon_id)
    {
        return None;
    }
    owner
        .get("executionId")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

impl Hub {
    /// `AgentStorage.findByDaemonExecution`.
    pub fn find_owned(&self, daemon_id: &str, execution_id: &str) -> Option<OwnedAgent> {
        let state = self.state.lock().unwrap();
        state.agents.iter().find_map(|(id, agent)| {
            (owned_by(&agent.record, daemon_id).as_deref() == Some(execution_id)).then(|| {
                OwnedAgent {
                    id: id.clone(),
                    workspace_id: agent.str("workspaceId").map(str::to_owned),
                    archived: agent.record.get("archivedAt").is_some_and(|v| !v.is_null()),
                }
            })
        })
    }

    /// The execution owning `agent_id` for this daemon relationship, if any.
    pub fn owned_execution(&self, agent_id: &str, daemon_id: &str) -> Option<String> {
        let state = self.state.lock().unwrap();
        owned_by(&state.agents.get(agent_id)?.record, daemon_id)
    }

    /// Every agent this relationship owns, as (executionId, agentId, snapshot):
    /// the `replayState` a new Hub session starts with.
    pub fn owned_agents(&self, daemon_id: &str) -> Vec<(String, String, Value)> {
        let state = self.state.lock().unwrap();
        state
            .agents
            .iter()
            .filter_map(|(id, agent)| {
                let execution = owned_by(&agent.record, daemon_id)?;
                Some((execution, id.clone(), self.snapshot(agent)))
            })
            .collect()
    }

    /// `cancelAgentRunCommand`: stops the running turn and the queue.
    pub fn interrupt_agent(&self, id: &str) -> Result<(), String> {
        self.cancel(id).map(|_| ())
    }

    /// Drops an agent a failed Hub create left behind (record and state).
    pub fn discard_agent(&self, id: &str) {
        if let Err(error) = self.delete(id) {
            tracing::debug!(agent = %id, %error, "discarding a failed Hub agent");
        }
    }

    /// `create_agent_request` for a Hub execution: the workspace side through Node
    /// when there is one, as for any client create.
    pub async fn create_owned(self: &Arc<Self>, message: Value, conn: String) -> Value {
        if self.node.get().is_some() || crate::workspaces::registry::global().is_some() {
            return self.create_in_workspace(message, conn).await;
        }
        let request_id = message
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.create(&message, &request_id, None)
    }

    #[cfg(test)]
    pub fn insert_owned_for_test(&self, id: &str, owner: Value, workspace_id: Option<&str>) {
        use serde_json::json;
        let mut record = serde_json::Map::new();
        record.insert("id".into(), json!(id));
        record.insert("provider".into(), json!("mock"));
        record.insert("cwd".into(), json!("/tmp"));
        if let Some(ws) = workspace_id {
            record.insert("workspaceId".into(), json!(ws));
        }
        record.insert("owner".into(), owner);
        let agent = super::Agent::restored(record, false);
        self.state.lock().unwrap().agents.insert(id.into(), agent);
    }
}
