//! `archive.chats.search.request` / `archive.chats.get_transcript.request`
//! (`searchMinimalTranscripts` and `readArchivedChat` in `workspace-archive-bundle.ts`): browse
//! and search archived chats from each archive's minimal `transcript.json`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use serde_json::{json, Value};

use super::archive_bundle::{self, bundle_dir, minimal_session, MINIMAL_TRANSCRIPT_FILE};
use super::{envelope, has_str, Outcome};
use crate::agents::text_index::fold;
use crate::agents::workspace::{cut_links, held_sessions, History};
use crate::agents::Hub;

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
/// list don't re-read and re-parse every archive on each keystroke. Bounded: one Archive
/// listing used to leave every transcript the host has in memory for good.
#[derive(Default)]
struct Cache {
    map: HashMap<PathBuf, Cached>,
    /// File sizes of what is held, the measure of the bound.
    bytes: usize,
    tick: u64,
}

struct Cached {
    at: SystemTime,
    value: Value,
    bytes: usize,
    used: u64,
}

const CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

impl Cache {
    fn get(&mut self, path: &Path, at: SystemTime) -> Option<Value> {
        self.tick += 1;
        let tick = self.tick;
        let hit = self.map.get_mut(path).filter(|c| c.at == at)?;
        hit.used = tick;
        Some(hit.value.clone())
    }

    fn remove(&mut self, path: &Path) {
        if let Some(gone) = self.map.remove(path) {
            self.bytes -= gone.bytes;
        }
    }

    fn put(&mut self, path: PathBuf, at: SystemTime, value: Value, bytes: usize, max: usize) {
        self.tick += 1;
        let cached = Cached {
            at,
            value,
            bytes,
            used: self.tick,
        };
        if let Some(old) = self.map.insert(path, cached) {
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
        // Least recently used first, down to the bound.
        while self.bytes > max && self.map.len() > 1 {
            let Some(oldest) = self
                .map
                .iter()
                .min_by_key(|(_, c)| c.used)
                .map(|(p, _)| p.clone())
            else {
                break;
            };
            if let Some(gone) = self.map.remove(&oldest) {
                self.bytes -= gone.bytes;
            }
        }
    }
}

fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// What the transcript cache holds, in file bytes, for the diagnostics report.
pub fn cache_bytes() -> usize {
    cache().lock().unwrap().bytes
}

fn read(dir: &Path) -> Option<Value> {
    let path = dir.join(MINIMAL_TRANSCRIPT_FILE);
    let mtime = std::fs::metadata(&path).ok()?.modified().ok()?;
    if let Some(v) = cache().lock().unwrap().get(&path, mtime) {
        return Some(v);
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    let v = serde_json::from_str::<Value>(&raw)
        .ok()
        .filter(Value::is_object)?;
    cache()
        .lock()
        .unwrap()
        .put(path, mtime, v.clone(), raw.len(), CACHE_MAX_BYTES);
    Some(v)
}

/// Just what [`last_activity`] needs, so the texts are skipped rather than kept in memory.
#[derive(serde::Deserialize)]
struct Times {
    #[serde(default)]
    sessions: Vec<SessionTimes>,
}

#[derive(serde::Deserialize)]
struct SessionTimes {
    #[serde(default)]
    messages: Vec<MessageTime>,
}

#[derive(serde::Deserialize)]
struct MessageTime {
    role: Option<String>,
    timestamp: Option<String>,
}

/// When the newest message of an archived workspace's chats was written, in epoch ms. None
/// without a saved chat. Blocks on the file, once per version of it.
pub fn last_activity(home: &Path, workspace_id: &str) -> Option<i64> {
    type Seen = Mutex<HashMap<PathBuf, (SystemTime, Option<i64>)>>;
    static SEEN: OnceLock<Seen> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    let path = bundle_dir(home, workspace_id).join(MINIMAL_TRANSCRIPT_FILE);
    let mtime = std::fs::metadata(&path).ok()?.modified().ok()?;
    if let Some((at, last)) = seen.lock().unwrap().get(&path) {
        if *at == mtime {
            return *last;
        }
    }
    let times: Times = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    let last = times
        .sessions
        .iter()
        .flat_map(|s| &s.messages)
        // A cut is the app's own doing, and can come with the archiving.
        .filter(|m| m.role.as_deref() != Some("cut"))
        .filter_map(|m| archive_bundle::parse_iso_ms(m.timestamp.as_deref()?))
        .max();
    seen.lock().unwrap().insert(path, (mtime, last));
    last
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
            if let Err(error) = std::fs::create_dir_all(&dir).and_then(|_| write(&dir, &minimal)) {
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

/// Joins an archived chat to the conversations its clean cuts ended, for one archived before
/// archives held them. Done as the chat is first opened: it reads the archive zip and the
/// provider's own files. What it finds is saved in `transcript.json`.
pub async fn join_earlier(message: &Value, home: &Path, hub: Option<&Arc<Hub>>) {
    if message["type"] != "archive.chats.get_transcript.request" {
        return;
    }
    let (Some(workspace), Some(agent)) = (
        message["workspaceId"].as_str().map(str::to_owned),
        message["agentId"].as_str().map(str::to_owned),
    ) else {
        return;
    };
    // One at a time: a second request then finds it done.
    static ORDER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _order = ORDER.lock().await;
    let dir = bundle_dir(home, &workspace);
    let id = agent.clone();
    let stored = tokio::task::spawn_blocking({
        let (home, dir) = (home.to_path_buf(), dir.clone());
        move || {
            let session = session_of(&read(&dir)?, &id)?.clone();
            if session["joined"] == true {
                return None;
            }
            Some((session, archive_bundle::read_bundle(&home, &workspace)))
        }
    });
    let Ok(Some((session, bundle))) = stored.await else {
        return;
    };
    let bundled = bundle.as_ref().and_then(|b| b["agents"].as_array());
    let bundled = bundled.map(Vec::as_slice).unwrap_or_default();
    let found = joined(&session, bundled, &agent, hub).await;
    let saved = tokio::task::spawn_blocking(move || {
        // Read again: the workspace may have been archived anew meanwhile.
        let mut transcript = read(&dir)?;
        let now = session_of(&transcript, &agent)?;
        let count = |v: &Value| v["messages"].as_array().map_or(0, Vec::len);
        if *now != session || count(&found) < count(&session) {
            return None;
        }
        let sessions = transcript["sessions"].as_array_mut()?;
        let now = sessions.iter_mut().find(|s| s["agentId"] == *agent)?;
        now["messages"] = found["messages"].clone();
        if found["joined"] == true {
            now["joined"] = json!(true);
        }
        Some(write(&dir, &transcript))
    });
    if let Ok(Some(Err(error))) = saved.await {
        tracing::warn!(%error, "failed to save the joined archived chat");
    }
}

fn session_of<'a>(transcript: &'a Value, agent: &str) -> Option<&'a Value> {
    let sessions = transcript["sessions"].as_array()?;
    sessions.iter().find(|s| s["agentId"] == agent)
}

fn write(dir: &Path, transcript: &Value) -> std::io::Result<()> {
    let path = dir.join(MINIMAL_TRANSCRIPT_FILE);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, transcript.to_string())?;
    std::fs::rename(&tmp, &path)?;
    // A second write within the clock's step keeps the file's time.
    cache().lock().unwrap().remove(&path);
    Ok(())
}

/// The minimal session of `agent` with every conversation before it that can still be read.
async fn joined(session: &Value, bundled: &[Value], agent: &str, hub: Option<&Arc<Hub>>) -> Value {
    // The hub still has the chats whose history could not be read as they were archived.
    if let Some(hub) = hub {
        if let Some((mut found, History::Complete)) = hub.archive_history(agent).await {
            let rows = found["timeline"].as_array().cloned().unwrap_or_default();
            if find_links(&mut found, rows, bundled, hub).await {
                let mut minimal = minimal_session(&found);
                minimal["joined"] = json!(true);
                return minimal;
            }
        }
    }
    let stored = bundled.iter().find(|a| a["record"]["id"] == agent);
    let mut found = stored.cloned().unwrap_or_else(|| json!({ "record": {} }));
    let mut rows = found["timeline"].as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        let messages = session["messages"].as_array();
        rows = archive_bundle::rows_of_messages(messages.map(Vec::as_slice).unwrap_or_default());
    }
    let read = match hub {
        Some(hub) => find_links(&mut found, rows, bundled, hub).await,
        None => {
            found["timeline"] = json!(rows);
            true
        }
    };
    let mut minimal = minimal_session(&found);
    if read {
        // Looked for, whether or not anything was left to find.
        minimal["joined"] = json!(true);
    }
    minimal
}

/// Puts what came before the clean cuts of `agent` in front of its `rows`. False when some of
/// it could not be read this time.
async fn find_links(agent: &mut Value, rows: Vec<Value>, bundled: &[Value], hub: &Hub) -> bool {
    let record = agent["record"].as_object().cloned().unwrap_or_default();
    let mut earlier = HashMap::new();
    let mut chain = cut_links(&record).to_vec();
    let history = if chain.is_empty() {
        let id = record.get("id");
        let others = bundled.iter().filter(|a| a["record"].get("id") != id);
        let others = others.filter_map(|a| a["record"].as_object());
        let others: Vec<String> = others.flat_map(held_sessions).collect();
        chain = hub
            .find_cut_links(&record, &rows, &others, &mut earlier)
            .await;
        History::Complete
    } else {
        let cuts = rows.iter().map(|r| archive_bundle::is_cut(&r["item"]));
        let missing = archive_bundle::links_before(chain.len(), cuts);
        hub.load_links(&record, missing, &mut earlier).await
    };
    let read = |_: &Value, session: &str| earlier.get(session).cloned().unwrap_or_default();
    agent["timeline"] = json!(archive_bundle::chain_rows(&chain, rows, &read));
    history != History::Failed
}

pub fn handle(message: &Value, home: &Path) -> Outcome {
    handle_with(message, home, &no_agents)
}

/// The most text one page carries, however few messages that is.
const PAGE_BYTES: usize = 512 * 1024;

/// The `limit` messages before message `before` (the end when not given), and where they begin.
/// Without a limit, all of them.
fn page(mut messages: Vec<Value>, message: &Value) -> (usize, Vec<Value>) {
    let end = message["before"]
        .as_u64()
        .map_or(usize::MAX, |b| b as usize);
    messages.truncate(end);
    let Some(limit) = message["limit"].as_u64() else {
        return (0, messages);
    };
    let mut start = messages.len();
    let mut bytes = 0;
    while start > 0 && messages.len() - start < (limit as usize).max(1) {
        bytes += messages[start - 1].to_string().len();
        if bytes > PAGE_BYTES && start < messages.len() {
            break;
        }
        start -= 1;
    }
    (start, messages.split_off(start))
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
        Some((chat, messages)) => {
            let messages = messages.as_array().cloned().unwrap_or_default();
            let total = messages.len();
            let (start, page) = page(messages, message);
            json!({ "requestId": request_id, "chat": chat, "messages": page,
                "start": start, "total": total, "error": null })
        }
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

    #[test]
    fn last_activity_is_the_newest_message_of_any_chat() {
        let home = std::env::temp_dir().join(format!("frogg-chats-{}", uuid::Uuid::new_v4()));
        assert_eq!(last_activity(&home, "w1"), None);
        let dir = bundle_dir(&home, "w1");
        std::fs::create_dir_all(&dir).unwrap();
        let said = |role: &str, at: &str| json!({ "role": role, "text": "x", "timestamp": at });
        let transcript = |messages: Value| {
            json!({ "sessions": [{ "messages": messages },
                { "messages": [said("user", "2026-01-02T00:00:00.000Z"), said("user", "t")] }] })
        };
        let messages = json!([
            said("assistant", "2026-01-03T00:00:00Z"),
            said("cut", "2026-01-09T00:00:00.000Z")
        ]);
        std::fs::write(
            dir.join(MINIMAL_TRANSCRIPT_FILE),
            transcript(messages).to_string(),
        )
        .unwrap();
        let day = 86_400_000;
        let start = archive_bundle::parse_iso_ms("2026-01-01T00:00:00.000Z").unwrap();
        assert_eq!(last_activity(&home, "w1"), Some(start + 2 * day));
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
