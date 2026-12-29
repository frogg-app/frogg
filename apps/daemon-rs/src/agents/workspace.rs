//! What workspace archive and restore (`workspaces/archive.rs`) need from the
//! native agent manager: Node's `archiveWorkspaceContents`, the archive bundle's
//! records and timelines, the purge after archiving, and archive delete's record removal.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::{item_limit, Agent, Hub};
use crate::workspaces::archive_bundle::{is_cut, links_before, split_clean_cut_prompt};

/// Sessions archived within this window of their workspace count as archived with it.
const ARCHIVED_WITH_WORKSPACE_MS: i64 = 60_000;

/// How long after a chat was created its first prompt may come, for [`Hub::find_cut_links`].
const FIRST_PROMPT_MS: i64 = 10 * 60_000;

/// The longest chain [`Hub::find_cut_links`] looks for.
const MAX_FOUND_CUTS: usize = 30;

/// `cleanCutChain`: the clean cuts of a chat, oldest first.
pub(crate) fn cut_links(record: &Map<String, Value>) -> &[Value] {
    let chain = record.get("cleanCutChain").and_then(Value::as_array);
    chain.map(Vec::as_slice).unwrap_or_default()
}

/// The session a clean cut ended: its provider, its id and its handle.
pub(super) fn link_session(
    record: &Map<String, Value>,
    link: &Value,
) -> Option<(String, String, Value)> {
    let provider = link["previousProvider"].as_str()?;
    let session = link["previousSessionId"].as_str()?;
    let own = link.get("previousHandle").cloned();
    let handle = own.unwrap_or_else(|| {
        json!({ "provider": provider, "sessionId": session, "nativeHandle": session,
            "metadata": { "cwd": record.get("cwd") } })
    });
    let current = record
        .get("config")
        .and_then(|c| c.get("providerAccountId"));
    let account = link.get("previousProviderAccountId").or(current);
    let handle = super::provider::with_account(handle, account);
    Some((provider.to_owned(), session.to_owned(), handle))
}

/// The provider sessions of a chat: its own, and those its clean cuts ended.
pub(crate) fn held_sessions(record: &Map<String, Value>) -> Vec<String> {
    let own = record.get("persistence");
    let own = ["sessionId", "nativeHandle"].map(|k| own.and_then(|p| p.get(k)));
    let ended = cut_links(record).iter().map(|l| l.get("previousSessionId"));
    let ids = own.into_iter().chain(ended).flatten();
    ids.filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Leaves the first prompt of a session a clean cut began as the user typed it.
fn without_cut_summary(items: &mut [Value]) {
    let Some(first) = items.iter_mut().find(|i| i["type"] == "user_message") else {
        return;
    };
    let text = first["text"].as_str().and_then(split_clean_cut_prompt);
    if let Some(prompt) = text.map(|(_, prompt)| prompt.to_owned()) {
        first["text"] = json!(prompt);
    }
}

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
        self.archive_histories(ids).await
    }

    /// One agent of [`Hub::workspace_archive_histories`], while the hub has its record.
    pub async fn archive_history(&self, id: &str) -> Option<(Value, History)> {
        self.archive_histories(vec![id.to_owned()]).await.pop()
    }

    async fn archive_histories(&self, ids: Vec<String>) -> Vec<(Value, History)> {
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
            // Nothing after the latest cut: its session is unreadable, unless no prompt
            // followed the cut and it has none to miss.
            let bare = agent.timeline.rows.last().is_none_or(|r| is_cut(&r.item));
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
            let chain = cut_links(&agent.record);
            let rows = crate::workspaces::archive_bundle::chain_rows(chain, rows, &|_, session| {
                earlier.get(session).cloned().unwrap_or_default()
            });
            let mut record = agent.record.clone();
            record.insert("lastStatus".into(), json!(agent.last_status()));
            let agent = json!({ "record": Value::Object(record), "timeline": rows,
                "joined": history == History::Complete });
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
        let (record, missing) = {
            let state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get(id) else {
                return History::Complete;
            };
            let cuts = agent.timeline.rows.iter().map(|r| is_cut(&r.item));
            let links = cut_links(&agent.record).len();
            (agent.record.clone(), links_before(links, cuts))
        };
        self.load_links(&record, missing, earlier).await
    }

    /// Reads the sessions the first `count` clean cuts of `record` ended into `earlier`.
    pub(crate) async fn load_links(
        &self,
        record: &Map<String, Value>,
        count: usize,
        earlier: &mut HashMap<String, Vec<Value>>,
    ) -> History {
        let mut history = History::Complete;
        for link in &cut_links(record)[..count] {
            // Nothing was said in a session whose summary was carried over.
            let Some((provider, session, handle)) =
                link_session(record, link).filter(|_| link["reusedSummary"] != true)
            else {
                continue;
            };
            if earlier.contains_key(&session) {
                continue;
            }
            let items = match self.session_items(&provider, &session, handle).await {
                Ok(items) => items,
                Err(error) => {
                    tracing::warn!(agent = ?record.get("id"), %error, "failed to load a session before a clean cut");
                    history = History::Failed;
                    Vec::new()
                }
            };
            if items.is_empty() && history == History::Complete {
                history = History::Missing;
            }
            earlier.insert(session, items);
        }
        history
    }

    /// `current` (the items of an agent's session) behind what its clean cuts ended: each
    /// earlier session's items and the cut's marker, oldest first.
    pub(super) async fn join_cut_sessions(&self, id: &str, mut current: Vec<Value>) -> Vec<Value> {
        let record = {
            let state = self.state.lock().unwrap();
            match state.agents.get(id) {
                Some(agent) => agent.record.clone(),
                None => return current,
            }
        };
        let side_chat = super::side_chat::parent_of(&record).is_some();
        let links = cut_links(&record);
        if links.is_empty() {
            if side_chat {
                super::side_chat::own_history(&mut current);
            }
            return current;
        }
        let mut earlier = HashMap::new();
        self.load_links(&record, links.len(), &mut earlier).await;
        let mut out = Vec::new();
        for (index, link) in links.iter().enumerate() {
            // A session joins once, whatever the links say.
            let session = link["previousSessionId"].as_str();
            if let Some(mut items) = session.and_then(|s| earlier.remove(s)) {
                // Starts after one that could not be read, so the timeline has no gap and
                // begins with a marker: that is how `links_before` knows what is missing.
                if items.is_empty() {
                    out.clear();
                }
                if index > 0 {
                    without_cut_summary(&mut items);
                } else if side_chat {
                    super::side_chat::own_history(&mut items);
                }
                out.append(&mut items);
            }
            let mut marker = link.clone();
            let at = marker.as_object_mut().and_then(|m| {
                m.remove("previousHandle");
                m.remove("at")
            });
            let mut item = super::clean_cut_item(marker);
            if let Some(at) = at {
                item["_ts"] = at;
            }
            out.push(item);
        }
        without_cut_summary(&mut current);
        out.append(&mut current);
        out
    }

    /// A provider session's items, cut to what a timeline keeps.
    async fn session_items(
        &self,
        provider: &str,
        session: &str,
        handle: Value,
    ) -> Result<Vec<Value>, String> {
        let provider = self
            .provider(provider)
            .ok_or_else(|| format!("Provider {provider} is not available"))?;
        let items = if provider.async_history() {
            provider.load_history(handle).await?
        } else {
            provider.history(session)
        };
        // Sub-agent events are not rows.
        let items = items
            .into_iter()
            .filter(|i| i["type"] != "provider_subagent");
        Ok(items.map(item_limit::limit).collect())
    }

    /// The clean cuts of a chat whose record does not name them (cut before 1.8.0-next.12, or
    /// restarted before 1.8.0-next.20), found in the provider's own store: `rows` begin with a
    /// prompt that carries a cut's summary. Walks back over the sessions of the same folder to
    /// the one that began as the chat was created. Returns nothing unless every session of that
    /// time which no other chat holds takes part, so another chat's is never shown.
    pub(crate) async fn find_cut_links(
        &self,
        record: &Map<String, Value>,
        rows: &[Value],
        others: &[String],
        earlier: &mut HashMap<String, Vec<Value>>,
    ) -> Vec<Value> {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let of = |k: &str| record.get(k).map(&text).unwrap_or_default();
        let ms = |v: &Value| crate::workspaces::archive_bundle::parse_iso_ms(v.as_str()?);
        let (name, cwd) = (of("provider"), of("cwd"));
        let start = rows.iter().find(|r| r["item"]["type"] == "user_message");
        let mut next = match start {
            Some(row) => (text(&row["item"]["text"]), row["timestamp"].clone()),
            None => return Vec::new(),
        };
        let (Some(created), Some(began), Some(provider)) = (
            record.get("createdAt").and_then(ms),
            ms(&next.1),
            self.provider(&name),
        ) else {
            return Vec::new();
        };
        let listed = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            provider.earlier_sessions(cwd.clone(), 300),
        );
        let Ok(Ok(Value::Array(sessions))) = listed.await else {
            return Vec::new();
        };
        let mut held: HashSet<String> = others.iter().cloned().collect();
        {
            let state = self.state.lock().unwrap();
            let records = state.agents.values().map(|a| &a.record);
            for r in records.chain([record]) {
                held.extend(held_sessions(r));
            }
        }
        // Newest first: what the folder's sessions were at before this one began.
        let mut left: Vec<(i64, String)> = sessions
            .iter()
            .filter(|s| !super::is_internal_prompt(&text(&s["firstPromptPreview"])))
            .map(|s| {
                (
                    s["lastActivityMs"].as_i64().unwrap_or(0),
                    text(&s["providerHandleId"]),
                )
            })
            .filter(|(at, id)| *at >= created && *at <= began && !held.contains(id))
            .collect();
        left.sort_unstable_by_key(|(at, _)| std::cmp::Reverse(*at));
        // Moving a chat between accounts copies its session.
        let mut listed = HashSet::new();
        left.retain(|(_, id)| listed.insert(id.clone()));
        if left.len() > MAX_FOUND_CUTS {
            return Vec::new();
        }
        let mut links = Vec::new();
        let mut found = HashMap::new();
        let mut rooted = false;
        for (at, session) in left {
            let Some((summary, _)) = split_clean_cut_prompt(&next.0) else {
                return Vec::new();
            };
            let mut link = json!({ "summary": summary, "previousProvider": name,
                "provider": name, "previousSessionId": session, "at": next.1 });
            let account = record
                .get("config")
                .and_then(|c| c.get("providerAccountId"));
            if let Some(account) = account {
                link["previousProviderAccountId"] = account.clone();
            }
            let Some((_, _, handle)) = link_session(record, &link) else {
                return Vec::new();
            };
            let Ok(items) = self.session_items(&name, &session, handle).await else {
                return Vec::new();
            };
            let Some(first) = items.iter().find(|i| i["type"] == "user_message") else {
                return Vec::new();
            };
            let Some(first_at) = ms(&first["_ts"]) else {
                return Vec::new();
            };
            // Two sessions at once are two chats.
            if ms(&next.1).is_none_or(|began| at > began) {
                return Vec::new();
            }
            next = (text(&first["text"]), first["_ts"].clone());
            rooted = split_clean_cut_prompt(&next.0).is_none()
                && (created - 5_000..=created + FIRST_PROMPT_MS).contains(&first_at);
            links.push(link);
            found.insert(session, items);
        }
        if !rooted {
            return Vec::new();
        }
        links.reverse();
        earlier.extend(found);
        links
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
