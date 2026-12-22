//! `archive.chats.search.request` / `archive.chats.get_transcript.request`
//! (`searchMinimalTranscripts` and `readArchivedChat` in `workspace-archive-bundle.ts`): browse
//! and search archived chats from each archive's minimal `transcript.json`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use serde_json::{json, Value};

use super::archive_bundle::{bundle_dir, minimal_session, MINIMAL_TRANSCRIPT_FILE};
use super::{envelope, has_str, Outcome};
use crate::agents::text_index::fold;
use crate::agents::workspace::History;

pub fn claims(message: &Value) -> bool {
    if !has_str(message, "requestId") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("archive.chats.search.request") => {
            message
                .get("query")
                .is_none_or(|q| q.is_null() || q.is_string())
                && message
                    .get("limit")
                    .is_none_or(|l| l.is_null() || l.is_u64())
        }
        Some("archive.chats.get_transcript.request") => {
            has_str(message, "workspaceId") && has_str(message, "agentId")
        }
        _ => false,
    }
}

/// Parsed transcripts by path, kept while the file's mtime holds, so search and the
/// list don't re-read and re-parse every archive on each keystroke.
type Cache = Mutex<HashMap<PathBuf, (SystemTime, Value)>>;
fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn read(dir: &Path) -> Option<Value> {
    let path = dir.join(MINIMAL_TRANSCRIPT_FILE);
    let mtime = std::fs::metadata(&path).ok()?.modified().ok()?;
    if let Some((at, v)) = cache().lock().unwrap().get(&path) {
        if *at == mtime {
            return Some(v.clone());
        }
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    let v = serde_json::from_str::<Value>(&raw)
        .ok()
        .filter(Value::is_object)?;
    cache().lock().unwrap().insert(path, (mtime, v.clone()));
    Some(v)
}

/// Writes the minimal `transcript.json` for archived workspaces that have none (archived
/// before bundles existed), from the agents the hub still holds. Runs in the background.
pub fn backfill(
    deps: &super::archive::Deps,
    workspaces: &[crate::store::registry::WorkspaceRecord],
) {
    let Some(hub) = deps.hub.clone() else { return };
    let home = deps.ctx.home.clone();
    let missing: Vec<(String, Value, String)> = workspaces
        .iter()
        .filter(|w| {
            !bundle_dir(&home, &w.workspace_id)
                .join(MINIMAL_TRANSCRIPT_FILE)
                .exists()
        })
        .map(|w| {
            (
                w.workspace_id.clone(),
                json!({ "cwd": w.cwd, "branch": w.branch,
                    "title": w.title.clone().unwrap_or_else(|| w.display_name.clone()) }),
                w.archived_at
                    .clone()
                    .unwrap_or_else(|| w.updated_at.clone()),
            )
        })
        .collect();
    if missing.is_empty() {
        return;
    }
    static RUNNING: OnceLock<Mutex<bool>> = OnceLock::new();
    {
        let mut r = RUNNING.get_or_init(Default::default).lock().unwrap();
        if *r {
            return;
        }
        *r = true;
    }
    tokio::spawn(async move {
        for (id, workspace, archived_at) in missing {
            let agents = hub.workspace_archive_histories(&id).await;
            // Written once, so not while a chat cannot be read: the next listing tries again.
            if agents
                .iter()
                .any(|(_, history)| *history == History::Failed)
            {
                continue;
            }
            let sessions: Vec<Value> = agents
                .iter()
                .map(|(agent, _)| minimal_session(agent))
                .filter(|s| s["messages"].as_array().is_some_and(|m| !m.is_empty()))
                .collect();
            if sessions.is_empty() {
                continue;
            }
            let dir = bundle_dir(&home, &id);
            let minimal = json!({ "version": 1, "workspaceId": id, "archivedAt": archived_at,
                "workspace": workspace, "sessions": sessions });
            if let Err(error) = std::fs::create_dir_all(&dir).and_then(|_| {
                std::fs::write(dir.join(MINIMAL_TRANSCRIPT_FILE), minimal.to_string())
            }) {
                tracing::warn!(workspace = %id, %error, "failed to backfill archived chat");
            }
        }
        *RUNNING.get().unwrap().lock().unwrap() = false;
    });
}

/// The archived agents of a workspace as the bundle stores them (`{record, timeline}`), from
/// whoever owns the agents; `&no_agents` when the transcripts are the only source.
pub type Agents<'a> = &'a dyn Fn(&str) -> Vec<Value>;

pub fn no_agents(_: &str) -> Vec<Value> {
    Vec::new()
}

/// Fills sessions the transcript holds no messages for from `agents`: with native agents and
/// Node-owned workspaces, Node writes `transcript.json` but cannot read the agents' timelines.
fn fill(mut transcript: Value, agents: Agents) -> Value {
    let Some(workspace_id) = transcript["workspaceId"].as_str().map(str::to_owned) else {
        return transcript;
    };
    let empty = |s: &Value| s["messages"].as_array().is_none_or(Vec::is_empty);
    let Some(sessions) = transcript["sessions"].as_array_mut() else {
        return transcript;
    };
    if !sessions.iter().any(empty) {
        return transcript;
    }
    let live: Vec<Value> = agents(&workspace_id).iter().map(minimal_session).collect();
    for session in sessions.iter_mut().filter(|s| empty(s)) {
        if let Some(found) = live
            .iter()
            .find(|l| l["agentId"] == session["agentId"] && !empty(l))
        {
            session["messages"] = found["messages"].clone();
        }
    }
    transcript
}

/// Writes the archive bundle of `workspace_id` from `agents` (the hub's), for a workspace Node
/// archives while this front owns its agents. Nothing when it has no chat.
pub fn write_from_agents(home: &Path, workspace_id: &str, agents: Vec<Value>) {
    let has_chat = agents
        .iter()
        .map(minimal_session)
        .any(|s| s["messages"].as_array().is_some_and(|m| !m.is_empty()));
    if !has_chat {
        return;
    }
    let bundle = json!({ "version": 1, "workspaceId": workspace_id,
        "archivedAt": crate::now_iso8601(), "workspace": null, "agents": agents });
    if let Err(error) = super::archive_bundle::write_bundle(home, &bundle) {
        tracing::warn!(workspace = %workspace_id, %error, "failed to write archived chats");
    }
}

/// `listMinimalTranscripts`: newest first.
fn list(home: &Path, agents: Agents) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(home.join("archives")) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = entries
        .filter_map(Result::ok)
        .filter_map(|e| read(&e.path()))
        .map(|t| fill(t, agents))
        .collect();
    let at = |t: &Value| t["archivedAt"].as_str().unwrap_or_default().to_string();
    out.sort_by_key(|t| std::cmp::Reverse(at(t)));
    out
}

/// `snippetAround`, in characters.
fn snippet_around(text: &str, at: usize, length: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = at.saturating_sub(60).min(chars.len());
    let end = (at + length + 100).min(chars.len());
    let body: String = chars[start..end].iter().collect();
    let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "{}{body}{}",
        if start > 0 { "…" } else { "" },
        if end < chars.len() { "…" } else { "" }
    )
}

fn texts(session: &Value) -> Vec<&str> {
    session["messages"]
        .as_array()
        .map(|m| {
            m.iter()
                .filter(|m| m["role"] != "cut" && m["role"] != "tool")
                .filter_map(|m| m["text"].as_str())
                .collect()
        })
        .unwrap_or_default()
}

/// The most chats one search returns, as the protocol says.
const MAX_CHATS: usize = 500;

/// `searchMinimalTranscripts`: every term must appear in the title or a message.
fn search(transcripts: &[Value], query: &str, limit: usize) -> Vec<Value> {
    // Lowercasing can lengthen a text, and a place in it would then be past the original's end.
    let lowered = fold(query);
    let terms: Vec<&str> = lowered.split_whitespace().collect();
    let mut hits = Vec::new();
    for t in transcripts {
        for session in t["sessions"].as_array().into_iter().flatten() {
            let messages = texts(session);
            let mut parts = vec![session["title"].as_str().unwrap_or_default()];
            parts.extend(&messages);
            let haystack = fold(&parts.join("\n"));
            if !terms.iter().all(|term| haystack.contains(term)) {
                continue;
            }
            let snippet = terms
                .first()
                .and_then(|term| {
                    messages.iter().find_map(|m| {
                        let lower = fold(m);
                        let byte = lower.find(term)?;
                        let at = lower[..byte].chars().count();
                        Some(snippet_around(m, at, term.chars().count()))
                    })
                })
                .or_else(|| messages.first().map(|m| snippet_around(m, 0, 0)));
            hits.push(json!({
                "workspaceId": t["workspaceId"], "agentId": session["agentId"],
                "title": session["title"], "provider": session["provider"],
                "model": session["model"], "status": session["status"],
                "archivedAt": t["archivedAt"], "createdAt": session["createdAt"],
                "branch": t.pointer("/workspace/branch").cloned().unwrap_or(Value::Null),
                "workspaceTitle": t.pointer("/workspace/title").cloned().unwrap_or(Value::Null),
                "messageCount": messages.len(), "snippet": snippet,
            }));
            if hits.len() >= limit {
                return hits;
            }
        }
    }
    hits
}

pub fn handle(message: &Value, home: &Path) -> Outcome {
    handle_with(message, home, &no_agents)
}

/// `handle`, filling empty archived sessions from `agents`.
pub fn handle_with(message: &Value, home: &Path, agents: Agents) -> Outcome {
    let request_id = message["requestId"].clone();
    if message["type"] == "archive.chats.search.request" {
        let query = message["query"].as_str().unwrap_or_default();
        // Released clients ask for more; they get what there may be.
        let limit = message["limit"].as_u64().unwrap_or(200) as usize;
        let mut transcripts = list(home, agents);
        if let Some(id) = message["workspaceId"].as_str() {
            transcripts.retain(|t| t["workspaceId"] == id);
        }
        let chats = search(&transcripts, query, limit.min(MAX_CHATS));
        return Outcome::reply(
            "archive.chats.search.response",
            json!({ "requestId": request_id, "chats": chats, "error": null }),
        );
    }
    let workspace_id = message["workspaceId"].as_str().unwrap_or_default();
    let agent_id = &message["agentId"];
    let found = read(&bundle_dir(home, workspace_id)).and_then(|t| {
        let mut t = fill(t, agents);
        let session = t["sessions"]
            .as_array()?
            .iter()
            .find(|s| s["agentId"] == *agent_id)?
            .clone();
        t["sessions"] = json!([session.clone()]);
        let chat = search(&[t], "", 1).pop()?;
        Some((chat, session["messages"].clone()))
    });
    let payload = match found {
        Some((chat, messages)) => json!({ "requestId": request_id, "chat": chat,
            "messages": messages, "error": null }),
        None => json!({ "requestId": request_id, "chat": null, "messages": [],
            "error": "Archived chat not found" }),
    };
    Outcome {
        reply: envelope("archive.chats.get_transcript.response", payload),
        refresh: Vec::new(),
        publish: false,
        after: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_and_reads_archived_chats() {
        let home = std::env::temp_dir().join(format!("frogg-chats-{}", uuid::Uuid::new_v4()));
        let dir = bundle_dir(&home, "w1");
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!("{} needle here", "x ".repeat(50));
        std::fs::write(
            dir.join(MINIMAL_TRANSCRIPT_FILE),
            json!({ "version": 1, "workspaceId": "w1", "archivedAt": "2026-01-01T00:00:00Z",
                "workspace": { "branch": "main", "title": "W" },
                "sessions": [{ "agentId": "a1", "title": "Fix", "provider": "claude",
                    "createdAt": "2025-12-31T00:00:00Z",
                    "messages": [{ "role": "user", "text": text, "timestamp": "t" }] }] })
            .to_string(),
        )
        .unwrap();
        let all = search(&list(&home, &no_agents), "", 200);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0]["branch"], "main");
        let hit = search(&list(&home, &no_agents), "NEEDLE fix", 200);
        let snippet = hit[0]["snippet"].as_str().unwrap();
        assert!(
            snippet.starts_with('…') && snippet.ends_with("needle here"),
            "{snippet}"
        );
        assert!(search(&list(&home, &no_agents), "absent", 200).is_empty());
        let read = handle(
            &json!({ "type": "archive.chats.get_transcript.request", "requestId": "r",
                "workspaceId": "w1", "agentId": "a1" }),
            &home,
        );
        let p = &read.reply["message"]["payload"];
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["chat"]["messageCount"], 1);
        let missing = handle(
            &json!({ "type": "archive.chats.get_transcript.request", "requestId": "r",
                "workspaceId": "w1", "agentId": "zz" }),
            &home,
        );
        assert_eq!(
            missing.reply["message"]["payload"]["error"],
            "Archived chat not found"
        );
        let _ = std::fs::remove_dir_all(home);
    }

    /// Each of these letters lowercases to two characters, and the search used to panic.
    #[test]
    fn a_text_that_grows_when_lowercased_keeps_its_excerpt() {
        let text = format!("{} Needle.", "\u{130}".repeat(80));
        let transcript = json!({ "workspaceId": "w1", "sessions": [{ "agentId": "a1",
            "title": "T", "messages": [{ "role": "user", "text": text }] }] });
        let hits = search(&[transcript], "needle", 10);
        let snippet = hits[0]["snippet"].as_str().unwrap();
        assert!(snippet.ends_with("\u{130} Needle."), "{snippet}");
        assert_eq!(snippet_around("ab", 90, 5), "…");
    }

    #[test]
    fn writes_and_fills_chats_from_hub_agents() {
        let home = std::env::temp_dir().join(format!("frogg-chats-{}", uuid::Uuid::new_v4()));
        let agent = |text: &str| {
            json!({ "record": { "id": "a1", "title": "T", "provider": "codex" },
                "timeline": [{ "item": { "type": "user_message", "text": text },
                    "timestamp": "t" }] })
        };
        write_from_agents(&home, "w1", vec![agent("")]);
        assert!(list(&home, &no_agents).is_empty(), "no chat, no archive");
        write_from_agents(&home, "w1", vec![agent("zebra crossing")]);
        assert_eq!(search(&list(&home, &no_agents), "ZEBRA", 10).len(), 1);
        // A transcript Node wrote without the hub's messages is filled from the hub.
        let dir = bundle_dir(&home, "w2");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(MINIMAL_TRANSCRIPT_FILE),
            json!({ "version": 1, "workspaceId": "w2", "archivedAt": "2026-01-01T00:00:00Z",
                "sessions": [{ "agentId": "a1", "messages": [] }] })
            .to_string(),
        )
        .unwrap();
        let hub = |id: &str| {
            if id == "w2" {
                vec![agent("zebra two")]
            } else {
                Vec::new()
            }
        };
        assert!(search(&list(&home, &no_agents), "two", 10).is_empty());
        assert_eq!(search(&list(&home, &hub), "two", 10).len(), 1);
        // One workspace's chats, however many others there are; released clients ask for more
        // than the protocol allows.
        let request = json!({ "type": "archive.chats.search.request", "requestId": "r",
            "limit": 10_000, "workspaceId": "w1" });
        assert!(claims(&request));
        let reply = handle_with(&request, &home, &hub).reply;
        let chats = reply["message"]["payload"]["chats"].as_array().unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0]["workspaceId"], "w1");
        let _ = std::fs::remove_dir_all(home);
    }
}
