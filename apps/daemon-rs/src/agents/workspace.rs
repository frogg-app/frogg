//! What workspace archive and restore (`workspaces/archive.rs`) need from the
//! native agent manager: Node's `archiveWorkspaceContents`, the archive bundle's
//! records and timelines, the purge after archiving, and archive delete's record removal.

use serde_json::{json, Value};

use super::Hub;

impl Hub {
    fn workspace_agent_ids(&self, workspace_id: &str) -> Vec<String> {
        let state = self.state.lock().unwrap();
        state
            .agents
            .iter()
            .filter(|(_, a)| a.str("workspaceId") == Some(workspace_id))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// `archiveWorkspaceContents`' agent side: archives every agent of the
    /// workspace that is not archived yet. Returns all of the workspace's agent ids.
    pub fn archive_workspace_agents(&self, workspace_id: &str) -> Vec<String> {
        let ids = self.workspace_agent_ids(workspace_id);
        for id in &ids {
            let archived = {
                let state = self.state.lock().unwrap();
                state
                    .agents
                    .get(id)
                    .is_some_and(|a| a.str("archivedAt").is_some())
            };
            if !archived {
                if let Err(error) = self.archive(id) {
                    tracing::warn!(agent = %id, %error, "workspace archive: agent archive failed");
                }
            }
        }
        ids
    }

    /// Each agent of the workspace as the archive bundle stores it: the record
    /// (`StoredAgentRecord`) and the committed timeline rows.
    pub fn workspace_archive_agents(&self, workspace_id: &str) -> Vec<Value> {
        let ids = self.workspace_agent_ids(workspace_id);
        let mut state = self.state.lock().unwrap();
        let mut out = Vec::new();
        for id in ids {
            let Some(agent) = state.agents.get_mut(&id) else {
                continue;
            };
            self.hydrate(agent);
            let rows: Vec<Value> = agent
                .timeline
                .rows
                .iter()
                .filter_map(|row| serde_json::to_value(row).ok())
                .collect();
            let mut record = agent.record.clone();
            record.insert("lastStatus".into(), json!(agent.status));
            out.push(json!({ "record": Value::Object(record), "timeline": rows }));
        }
        out
    }

    /// Deletes a session whose archive zip was written and read back.
    pub fn purge_archived(&self, id: &str) -> Result<(), String> {
        self.delete(id).map(|_| ())
    }

    /// `removeAgentsForWorkspace` (archive delete): archived agents whose cwd is
    /// `root` or inside it.
    pub fn remove_archived_under(&self, root: &str) {
        let inside = |cwd: &str| crate::workspaces::placement::relative_inside(root, cwd).is_some();
        let ids: Vec<String> = {
            let state = self.state.lock().unwrap();
            state
                .agents
                .iter()
                .filter(|(_, a)| a.str("archivedAt").is_some() && a.str("cwd").is_some_and(inside))
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in ids {
            let _ = self.delete(&id);
        }
    }
}
