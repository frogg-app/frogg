//! `archive.chats.search.request` / `archive.chats.get_transcript.request`
//! (`searchMinimalTranscripts` and `readArchivedChat` in `workspace-archive-bundle.ts`): browse
//! and search archived chats from each archive's minimal `transcript.json`.

use std::path::Path;

use serde_json::{json, Value};

use super::archive_bundle::{bundle_dir, MINIMAL_TRANSCRIPT_FILE};
use super::{envelope, has_str, Outcome};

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

fn read(dir: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(dir.join(MINIMAL_TRANSCRIPT_FILE)).ok()?;
    serde_json::from_str::<Value>(&raw)
        .ok()
        .filter(Value::is_object)
}

/// `listMinimalTranscripts`: newest first.
fn list(home: &Path) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(home.join("archives")) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = entries
        .filter_map(Result::ok)
        .filter_map(|e| read(&e.path()))
        .collect();
    let at = |t: &Value| t["archivedAt"].as_str().unwrap_or_default().to_string();
    out.sort_by_key(|t| std::cmp::Reverse(at(t)));
    out
}

/// `snippetAround`, in characters.
fn snippet_around(text: &str, at: usize, length: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = at.saturating_sub(60);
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
        .map(|m| m.iter().filter_map(|m| m["text"].as_str()).collect())
        .unwrap_or_default()
}

/// `searchMinimalTranscripts`: every term must appear in the title or a message.
fn search(transcripts: &[Value], query: &str, limit: usize) -> Vec<Value> {
    let lowered = query.to_lowercase();
    let terms: Vec<&str> = lowered.split_whitespace().collect();
    let mut hits = Vec::new();
    for t in transcripts {
        for session in t["sessions"].as_array().into_iter().flatten() {
            let messages = texts(session);
            let mut parts = vec![session["title"].as_str().unwrap_or_default()];
            parts.extend(&messages);
            let haystack = parts.join("\n").to_lowercase();
            if !terms.iter().all(|term| haystack.contains(term)) {
                continue;
            }
            let snippet = terms
                .first()
                .and_then(|term| {
                    messages.iter().find_map(|m| {
                        let lower = m.to_lowercase();
                        let byte = lower.find(term)?;
                        let at = lower[..byte].chars().count();
                        Some(snippet_around(m, at, term.chars().count()))
                    })
                })
                .or_else(|| messages.first().map(|m| snippet_around(m, 0, 0)));
            hits.push(json!({
                "workspaceId": t["workspaceId"], "agentId": session["agentId"],
                "title": session["title"], "provider": session["provider"],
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
    let request_id = message["requestId"].clone();
    if message["type"] == "archive.chats.search.request" {
        let query = message["query"].as_str().unwrap_or_default();
        let limit = message["limit"].as_u64().unwrap_or(200) as usize;
        let chats = search(&list(home), query, limit);
        return Outcome::reply(
            "archive.chats.search.response",
            json!({ "requestId": request_id, "chats": chats, "error": null }),
        );
    }
    let workspace_id = message["workspaceId"].as_str().unwrap_or_default();
    let agent_id = &message["agentId"];
    let found = read(&bundle_dir(home, workspace_id)).and_then(|mut t| {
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
        let all = search(&list(&home), "", 200);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0]["branch"], "main");
        let hit = search(&list(&home), "NEEDLE fix", 200);
        let snippet = hit[0]["snippet"].as_str().unwrap();
        assert!(
            snippet.starts_with('…') && snippet.ends_with("needle here"),
            "{snippet}"
        );
        assert!(search(&list(&home), "absent", 200).is_empty());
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
}
