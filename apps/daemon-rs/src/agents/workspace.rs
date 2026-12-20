//! What workspace archive and restore (`workspaces/archive.rs`) need from the
//! native agent manager: Node's `archiveWorkspaceContents`, the archive bundle's
//! records and timelines, the purge after archiving, and archive delete's record removal.

use serde_json::{json, Map, Value};

use super::{Agent, Hub};

/// Sessions archived within this window of their workspace count as archived with it.
const ARCHIVED_WITH_WORKSPACE_MS: i64 = 60_000;

impl Hub {
    /// What workspace descriptors aggregate (`listAgentPayloads`,
    /// `listProviderSubagentActivity`): every non-internal, unarchived agent's snapshot and
    /// the provider subagents' descriptors.
    pub fn directory_activity(&self) -> (Vec<Value>, Vec<Value>) {
        let state = self.state.lock().unwrap();
        let agents = state
            .agents
            .values()
            .filter(|a| a.record.get("internal") != Some(&Value::Bool(true)))
            .map(|a| {
                // Workspace status reads a stored agent's last status, as Node does.
                let mut snapshot = self.snapshot(a);
                snapshot["status"] = json!(a.last_status());
                snapshot
            })
            .filter(|s| s["archivedAt"].is_null())
            .collect();
        let subagents = state
            .subagents
            .values()
            .map(|s| s.descriptor.clone())
            .collect();
        (agents, subagents)
    }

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
            let chain: Vec<Value> = agent
                .record
                .get("cleanCutChain")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let rows =
                crate::workspaces::archive_bundle::chain_rows(&chain, rows, &|link, session| {
                    let name = link["previousProvider"].as_str().unwrap_or("");
                    self.provider(name)
                        .map(|p| p.history(session))
                        .unwrap_or_default()
                });
            let mut record = agent.record.clone();
            record.insert("lastStatus".into(), json!(agent.last_status()));
            out.push(json!({ "record": Value::Object(record), "timeline": rows }));
        }
        out
    }

    /// Workspace restore's agent side: `restoreSessionsFromArchive` (puts back the
    /// bundle's records that no longer exist, still archived) then
    /// `unarchiveSessionsArchivedWithWorkspace`. Returns the unarchived agent ids.
    pub fn restore_workspace_agents(
        &self,
        workspace_id: &str,
        workspace_archived_at: Option<&str>,
        bundle_records: Vec<Map<String, Value>>,
    ) -> Vec<String> {
        {
            let mut state = self.state.lock().unwrap();
            for record in bundle_records {
                let Some(id) = record.get("id").and_then(Value::as_str).map(str::to_owned) else {
                    continue;
                };
                if state.agents.contains_key(&id) {
                    continue;
                }
                let agent = Agent::restored(record, true);
                self.persist(&agent);
                state.agents.insert(id.clone(), agent);
                self.publish(&mut state, &id);
            }
        }
        let Some(cutoff) = workspace_archived_at
            .and_then(crate::workspaces::archive_bundle::parse_iso_ms)
            .map(|ms| ms - ARCHIVED_WITH_WORKSPACE_MS)
        else {
            return Vec::new();
        };
        let ids: Vec<String> = {
            let state = self.state.lock().unwrap();
            state
                .agents
                .iter()
                .filter(|(_, a)| a.str("workspaceId") == Some(workspace_id))
                .filter(|(_, a)| {
                    a.str("archivedAt")
                        .and_then(crate::workspaces::archive_bundle::parse_iso_ms)
                        .is_some_and(|at| at >= cutoff)
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        ids.into_iter()
            .filter(|id| {
                self.mutate(id, |agent| {
                    agent.record.insert("archivedAt".into(), Value::Null);
                    Ok(())
                })
                .is_ok()
            })
            .collect()
    }

    /// Deletes a session whose archive zip was written and read back.
    pub fn purge_archived(&self, id: &str) -> Result<(), String> {
        self.delete(id).map(|_| ())
    }

    /// A Node-owned worktree archive (native agents without native workspaces): archives
    /// the agents whose cwd is `root` or inside it. Returns all of their ids.
    pub fn archive_agents_under(&self, root: &str) -> Vec<String> {
        let inside = |cwd: &str| crate::workspaces::placement::relative_inside(root, cwd).is_some();
        let agents: Vec<(String, bool)> = {
            let state = self.state.lock().unwrap();
            state
                .agents
                .iter()
                .filter(|(_, a)| a.record.get("internal") != Some(&Value::Bool(true)))
                .filter(|(_, a)| a.str("cwd").is_some_and(inside))
                .map(|(id, a)| (id.clone(), a.str("archivedAt").is_some()))
                .collect()
        };
        for (id, archived) in &agents {
            if !archived {
                if let Err(error) = self.archive(id) {
                    tracing::warn!(agent = %id, %error, "worktree archive: agent archive failed");
                }
            }
        }
        agents.into_iter().map(|(id, _)| id).collect()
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
