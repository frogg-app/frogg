//! What workspace archive and restore (`workspaces/archive.rs`) need from the
//! native agent manager: Node's `archiveWorkspaceContents`, the archive bundle's
//! records and timelines, the purge after archiving, and archive delete's record removal.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::{Agent, Hub};

/// Sessions archived within this window of their workspace count as archived with it.
const ARCHIVED_WITH_WORKSPACE_MS: i64 = 60_000;

/// How much of a chat an archive could read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum History {
    Complete,
    /// Nothing came back although the chat had a session or a prompt: its provider may have
    /// lost the file, or may not see it now.
    Missing,
    /// The provider could not read it this time.
    Failed,
}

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

    /// The workspace an agent runs in.
    pub(crate) fn agent_workspace_id(&self, id: &str) -> Option<String> {
        let state = self.state.lock().unwrap();
        let agent = state.agents.get(id)?;
        agent.str("workspaceId").map(str::to_owned)
    }

    pub(crate) fn workspace_agent_ids(&self, workspace_id: &str) -> Vec<String> {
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
    pub async fn workspace_archive_agents(&self, workspace_id: &str) -> Vec<Value> {
        let agents = self.workspace_archive_histories(workspace_id).await;
        agents.into_iter().map(|(agent, _)| agent).collect()
    }

    /// [`Hub::workspace_archive_agents`], and whether each timeline is all there is. A record
    /// may only be deleted for its copy in the bundle when it is.
    pub async fn workspace_archive_histories(&self, workspace_id: &str) -> Vec<(Value, History)> {
        let ids = self.workspace_agent_ids(workspace_id);
        let mut earlier: HashMap<String, Vec<Value>> = HashMap::new();
        let mut cuts = Vec::new();
        for id in &ids {
            self.ensure_history(id).await;
            cuts.push(self.load_cut_sessions(id, &mut earlier).await);
        }
        let mut state = self.state.lock().unwrap();
        let mut out = Vec::new();
        for (id, cuts) in ids.into_iter().zip(cuts) {
            let Some(agent) = state.agents.get_mut(&id) else {
                continue;
            };
            let set = |v: Option<&Value>| v.and_then(Value::as_str).is_some_and(|v| !v.is_empty());
            let used = set(agent.record.get("lastUserMessageAt"))
                || set(agent
                    .record
                    .get("persistence")
                    .and_then(|p| p.get("sessionId")));
            // A cut put back in front of an unreadable session is not its content; one that
            // no prompt followed has none to miss.
            let mut rows = agent.timeline.rows.iter();
            let bare = rows.all(|r| crate::workspaces::archive_bundle::is_cut(&r.item));
            let unsent = super::pending_clean_cut_summary(&agent.timeline.rows).is_some()
                && super::cut_is_unsent(&agent.record);
            let history = if !agent.hydrated {
                History::Failed
            } else if used && bare && !unsent {
                History::Missing
            } else {
                cuts
            };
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
                crate::workspaces::archive_bundle::chain_rows(&chain, rows, &|_, session| {
                    earlier.get(session).cloned().unwrap_or_default()
                });
            let mut record = agent.record.clone();
            record.insert("lastStatus".into(), json!(agent.last_status()));
            let agent = json!({ "record": Value::Object(record), "timeline": rows });
            out.push((agent, history));
        }
        out
    }

    /// Reads the sessions an agent's clean cuts ended into `earlier`, by session id. Those the
    /// timeline still holds are skipped (`links_before`).
    async fn load_cut_sessions(
        &self,
        id: &str,
        earlier: &mut HashMap<String, Vec<Value>>,
    ) -> History {
        let links: Vec<(String, String, Value)> = {
            let state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get(id) else {
                return History::Complete;
            };
            let rows = agent.timeline.rows.iter();
            let chain = agent.record.get("cleanCutChain").and_then(Value::as_array);
            let chain = chain.map(Vec::as_slice).unwrap_or_default();
            let cuts = rows.map(|r| crate::workspaces::archive_bundle::is_cut(&r.item));
            let missing = crate::workspaces::archive_bundle::links_before(chain.len(), cuts);
            chain[..missing]
                .iter()
                .filter_map(|link| {
                    let provider = link["previousProvider"].as_str()?;
                    let session = link["previousSessionId"].as_str()?;
                    let handle = json!({ "provider": provider, "sessionId": session,
                        "metadata": { "cwd": agent.str("cwd") } });
                    let current = agent
                        .record
                        .get("config")
                        .and_then(|c| c.get("providerAccountId"));
                    let account = link.get("previousProviderAccountId").or(current);
                    let handle = super::provider::with_account(handle, account);
                    Some((provider.to_owned(), session.to_owned(), handle))
                })
                .collect()
        };
        let mut history = History::Complete;
        for (provider, session, handle) in links {
            let Some(provider) = self.provider(&provider) else {
                history = History::Failed;
                continue;
            };
            let items = if provider.async_history() {
                provider.load_history(handle).await.unwrap_or_else(|error| {
                    tracing::warn!(agent = %id, %error, "failed to load a session before a clean cut");
                    history = History::Failed;
                    Vec::new()
                })
            } else {
                provider.history(&session)
            };
            if items.is_empty() && history == History::Complete {
                history = History::Missing;
            }
            earlier.insert(session, items);
        }
        history
    }

    /// Workspace restore's agent side: `restoreSessionsFromArchive` (puts back the
    /// bundle's records that no longer exist, still archived) then
    /// `unarchiveSessionsArchivedWithWorkspace`. Returns the unarchived agent ids.
    pub fn restore_workspace_agents(
        self: &Arc<Self>,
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
        let ids: Vec<String> = ids
            .into_iter()
            .filter(|id| {
                self.mutate(id, |agent| {
                    agent.record.insert("archivedAt".into(), Value::Null);
                    Self::unarchive_native(agent);
                    Ok(())
                })
                .is_ok()
            })
            .collect();
        if tokio::runtime::Handle::try_current().is_ok() {
            let (hub, ids) = (self.clone(), ids.clone());
            tokio::spawn(async move {
                for id in ids {
                    // Tried again before its next turn.
                    if let Err(error) = hub.restore_native(&id).await {
                        tracing::warn!(agent = %id, %error, "a restored chat stays archived in its provider");
                    }
                }
            });
        }
        ids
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
    /// `root` or inside it; only `workspace`'s own when given.
    pub fn remove_archived_under(&self, root: &str, workspace: Option<&str>) {
        let inside = |cwd: &str| crate::workspaces::placement::relative_inside(root, cwd).is_some();
        let ids: Vec<String> = {
            let state = self.state.lock().unwrap();
            state
                .agents
                .iter()
                .filter(|(_, a)| a.str("archivedAt").is_some() && a.str("cwd").is_some_and(inside))
                .filter(|(_, a)| workspace.is_none() || a.str("workspaceId") == workspace)
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in ids {
            let _ = self.delete(&id);
        }
    }
}
