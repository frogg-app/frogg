//! Searchable session text: what was said in each session, in one format whatever the provider.
//!
//! `$FROGG_HOME/session-text/<agentId>.jsonl` holds a header line (`{"v":1,"at":<ISO time>}`)
//! and then one `{"role","text","at"}` line per user or assistant message. Tool calls and
//! reasoning are left out. A session is rewritten whole when a turn ends, when its history is
//! loaded and after a rewind; [`Hub::spawn_text_backfill`] covers sessions from before the index.
//!
//! Queries scan the files, so the index costs no memory while nobody searches.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{now, Agent, Hub};
use crate::store::{atomic, timeline::Row};

const VERSION: u32 = 1;
/// Matching messages returned per session, newest first.
const MAX_MATCHES: usize = 3;
/// Shorter queries match nearly everything; they search titles only.
const MIN_QUERY_CHARS: usize = 2;
const SNIPPET_BEFORE: usize = 40;
const SNIPPET_CHARS: usize = 200;

#[derive(Serialize, Deserialize)]
struct Header {
    v: u32,
    at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    role: String,
    text: String,
    at: String,
}

/// The user and assistant messages of a timeline, streamed chunks joined.
pub fn messages<'a>(items: impl Iterator<Item = (&'a Value, &'a str)>) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::new();
    let mut joining = false;
    for (item, at) in items {
        let role = match item["type"].as_str() {
            Some("user_message") => "user",
            Some("assistant_message") => "assistant",
            _ => {
                joining = false;
                continue;
            }
        };
        let text = item["text"].as_str().unwrap_or("");
        match out.last_mut() {
            Some(last) if joining && role == "assistant" => last.text.push_str(text),
            _ => out.push(Message {
                role: role.into(),
                text: text.into(),
                at: at.into(),
            }),
        }
        joining = role == "assistant";
    }
    out.retain(|m| !m.text.trim().is_empty());
    out
}

fn row_messages(rows: &[Row]) -> Vec<Message> {
    messages(rows.iter().map(|r| (&r.item, r.timestamp.as_str())))
}

/// One lowercase char per char, so offsets hold between the text and its folded form.
fn fold(text: &str) -> String {
    text.chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

/// The query's words; empty when it is too short to search text with.
fn terms(query: &str) -> Vec<String> {
    let query = query.trim();
    if query.chars().count() < MIN_QUERY_CHARS {
        return Vec::new();
    }
    query.split_whitespace().map(fold).collect()
}

/// A one-line excerpt around the first matched word, with every match in it marked (UTF-16
/// offsets, as `searchMatches`). None unless the message has every word.
fn excerpt(message: &Message, terms: &[String]) -> Option<Value> {
    let folded = fold(&message.text);
    let mut first = usize::MAX;
    for term in terms {
        first = first.min(folded.find(term.as_str())?);
    }
    let at = folded[..first].chars().count();
    let start = at.saturating_sub(SNIPPET_BEFORE);
    let mut rest = message.text.chars().skip(start);
    let window: String = rest.by_ref().take(SNIPPET_CHARS).collect();
    let mut snippet = window.split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 {
        snippet.insert(0, '…');
    }
    if rest.next().is_some() {
        snippet.push('…');
    }
    Some(json!({
        "role": message.role, "at": message.at,
        "ranges": ranges(&snippet, terms), "snippet": snippet,
    }))
}

/// Where the words occur in `text`: UTF-16 offsets, sorted, overlaps merged.
pub fn ranges(text: &str, terms: &[String]) -> Vec<Value> {
    let folded = fold(text);
    let mut found: Vec<(usize, usize)> = terms
        .iter()
        .filter(|t| !t.is_empty())
        .flat_map(|t| folded.match_indices(t.as_str()))
        .map(|(byte, hit)| {
            let start = folded[..byte].chars().count();
            (start, start + hit.chars().count())
        })
        .collect();
    found.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in found {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    let units = |from: usize, to: usize| -> usize {
        text.chars()
            .skip(from)
            .take(to - from)
            .map(char::len_utf16)
            .sum()
    };
    merged
        .into_iter()
        .map(|(s, e)| json!({ "start": units(0, s), "length": units(s, e) }))
        .collect()
}

pub struct TextIndex {
    dir: PathBuf,
    /// One writer at a time, so an older copy never replaces a newer one.
    write: Mutex<()>,
}

impl TextIndex {
    pub fn new(home: &Path) -> Self {
        Self {
            dir: home.join("session-text"),
            write: Mutex::new(()),
        }
    }

    /// None for an id that is not a plain file name.
    fn path(&self, id: &str) -> Option<PathBuf> {
        let plain = !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        plain.then(|| self.dir.join(format!("{id}.jsonl")))
    }

    /// When the session was last indexed, if it was, in this format.
    fn indexed_at(&self, id: &str) -> Option<String> {
        let file = std::fs::File::open(self.path(id)?).ok()?;
        let mut line = String::new();
        BufReader::new(file).read_line(&mut line).ok()?;
        let header: Header = serde_json::from_str(&line).ok()?;
        (header.v == VERSION).then_some(header.at)
    }

    /// Stores the session's text as of `at`, unless a newer copy is there.
    fn store(&self, id: &str, at: &str, messages: &[Message]) -> std::io::Result<()> {
        let Some(path) = self.path(id) else {
            return Ok(());
        };
        let mut data = serde_json::to_string(&Header {
            v: VERSION,
            at: at.into(),
        })?;
        for message in messages {
            data.push('\n');
            data.push_str(&serde_json::to_string(message)?);
        }
        data.push('\n');
        let _writing = self.write.lock().unwrap();
        if self.indexed_at(id).is_some_and(|have| have.as_str() > at) {
            return Ok(());
        }
        std::fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
        }
        atomic::write_file_atomic(&path, data.as_bytes())
    }

    pub fn remove(&self, id: &str) {
        let _writing = self.write.lock().unwrap();
        if let Some(path) = self.path(id) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// `textMatches` by agent id, for the sessions with a message holding every word.
    pub fn search(&self, query: &str) -> HashMap<String, Vec<Value>> {
        let terms = terms(query);
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return HashMap::new();
        };
        if terms.is_empty() {
            return HashMap::new();
        }
        entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let id = name.strip_suffix(".jsonl")?;
                let data = std::fs::read_to_string(e.path()).ok()?;
                let hits: Vec<Value> = data
                    .lines()
                    .skip(1)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .filter_map(|line| excerpt(&serde_json::from_str(line).ok()?, &terms))
                    .take(MAX_MATCHES)
                    .collect();
                (!hits.is_empty()).then(|| (id.to_owned(), hits))
            })
            .collect()
    }
}

impl Hub {
    /// Queues a write of the agent's text as its timeline now stands. Call with the state held;
    /// the write happens off the runtime.
    pub(super) fn index_text(&self, id: &str, agent: &Agent) {
        // A timeline without the session's history says nothing about what it holds.
        if !agent.hydrated {
            return;
        }
        let (index, id, at) = (self.text.clone(), id.to_owned(), now());
        let messages = row_messages(&agent.timeline.rows);
        tokio::task::spawn_blocking(move || {
            if let Err(error) = index.store(&id, &at, &messages) {
                tracing::warn!(%error, agent = %id, "failed to index session text");
            }
        });
    }

    /// Indexes stored sessions that have no current text, one at a time, and drops the text of
    /// sessions that are gone.
    pub fn spawn_text_backfill(self: &Arc<Self>) {
        let hub = self.clone();
        tokio::spawn(async move {
            // Let startup and the first clients go ahead.
            tokio::time::sleep(Duration::from_secs(20)).await;
            hub.backfill_text().await;
        });
    }

    pub(super) async fn backfill_text(self: &Arc<Self>) {
        let mut stored: Vec<(String, String, Value, String)> = {
            let state = self.state.lock().unwrap();
            if let Ok(entries) = std::fs::read_dir(&self.text.dir) {
                for entry in entries.filter_map(Result::ok) {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if let Some(id) = name.strip_suffix(".jsonl") {
                        if !state.agents.contains_key(id) {
                            self.text.remove(id);
                        }
                    }
                }
            }
            state
                .agents
                .iter()
                .filter(|(_, a)| a.status == "closed")
                .filter_map(|(id, a)| {
                    let persistence = a.record.get("persistence").filter(|p| p.is_object())?;
                    let active = a.str("lastActivityAt").or_else(|| a.str("updatedAt"));
                    Some((
                        id.clone(),
                        a.str("provider")?.to_owned(),
                        persistence.clone(),
                        active.unwrap_or("").to_owned(),
                    ))
                })
                .collect()
        };
        // Newest first: the sessions most likely to be looked for.
        stored.sort_by(|a, b| b.3.cmp(&a.3));
        let mut indexed = 0;
        for (id, provider, persistence, active) in stored {
            if self.text.indexed_at(&id).is_some_and(|at| at >= active) {
                continue;
            }
            let Some(provider) = self.provider(&provider) else {
                continue;
            };
            // The history may grow while it loads: date the copy from before.
            let at = now();
            let items = provider
                .stored_history(persistence)
                .await
                .unwrap_or_default();
            // Nothing readable: keep what an earlier run stored. Otherwise an empty copy is
            // stored, so the next start does not ask again; opening the session replaces it.
            if items.is_empty() && self.text.indexed_at(&id).is_some() {
                continue;
            }
            let index = self.text.clone();
            let key = id.clone();
            let written = tokio::task::spawn_blocking(move || {
                let messages = messages(
                    items
                        .iter()
                        .map(|i| (i, i["_ts"].as_str().unwrap_or_default())),
                );
                index.store(&key, &at, &messages)
            })
            .await;
            match written {
                Ok(Ok(())) => indexed += 1,
                Ok(Err(error)) => {
                    tracing::warn!(%error, agent = %id, "failed to index session text")
                }
                Err(_) => {}
            }
            // Deleted while its history loaded.
            if !self.state.lock().unwrap().agents.contains_key(&id) {
                self.text.remove(&id);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tracing::info!(indexed, "session text index is current");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> TextIndex {
        TextIndex::new(
            &std::env::temp_dir().join(format!("frogg-text-index-{}", uuid::Uuid::new_v4())),
        )
    }

    fn said(role: &str, text: &str) -> Message {
        Message {
            role: role.into(),
            text: text.into(),
            at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn joins_chunks_and_drops_tools() {
        let items = [
            json!({ "type": "user_message", "text": "fix it" }),
            json!({ "type": "assistant_message", "text": "Look" }),
            json!({ "type": "assistant_message", "text": "ing" }),
            json!({ "type": "tool_call", "name": "Bash" }),
            json!({ "type": "reasoning", "text": "secret" }),
            json!({ "type": "assistant_message", "text": "Done" }),
            json!({ "type": "assistant_message", "text": "" }),
        ];
        let got = messages(items.iter().map(|i| (i, "t")));
        let got: Vec<_> = got
            .iter()
            .map(|m| (m.role.as_str(), m.text.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("user", "fix it"),
                ("assistant", "Looking"),
                ("assistant", "Done")
            ]
        );
    }

    #[test]
    fn finds_every_word_newest_first() {
        let index = index();
        index
            .store(
                "a1",
                "1",
                &[
                    said("user", "The Relay tunnel drops"),
                    said("assistant", "only the relay"),
                    said("assistant", "Tunnel fixed in the RELAY"),
                ],
            )
            .unwrap();
        index.store("a2", "1", &[said("user", "other")]).unwrap();
        let hits = index.search("relay tunnel");
        assert_eq!(hits.len(), 1);
        let a1 = &hits["a1"];
        assert_eq!(a1.len(), 2);
        assert_eq!(a1[0]["snippet"], "Tunnel fixed in the RELAY");
        assert_eq!(
            a1[0]["ranges"],
            json!([{ "start": 0, "length": 6 }, { "start": 20, "length": 5 }])
        );
        assert_eq!(a1[1]["role"], "user");
        assert!(index.search("t").is_empty(), "too short");
        assert!(index.search("  ").is_empty());
        index.remove("a1");
        assert!(index.search("relay").is_empty());
        let _ = std::fs::remove_dir_all(&index.dir);
    }

    #[test]
    fn snippets_are_cut_and_offsets_are_utf16() {
        let text = format!(
            "{} 🐸\n İstanbul needle {}",
            "x".repeat(90),
            "y".repeat(400)
        );
        let hit = excerpt(&said("user", &text), &terms("NEEDLE")).unwrap();
        let snippet = hit["snippet"].as_str().unwrap();
        assert!(snippet.starts_with('…') && snippet.ends_with('…'));
        let units: Vec<u16> = snippet.encode_utf16().collect();
        let (s, l) = (
            hit["ranges"][0]["start"].as_u64().unwrap() as usize,
            hit["ranges"][0]["length"].as_u64().unwrap() as usize,
        );
        assert_eq!(String::from_utf16_lossy(&units[s..s + l]), "needle");
    }

    #[test]
    fn keeps_the_newer_copy_and_rejects_odd_ids() {
        let index = index();
        index.store("a", "2", &[said("user", "newer")]).unwrap();
        index.store("a", "1", &[said("user", "older")]).unwrap();
        assert_eq!(index.indexed_at("a").as_deref(), Some("2"));
        assert_eq!(index.search("newer").len(), 1);
        index.store("../x", "1", &[said("user", "newer")]).unwrap();
        assert_eq!(index.search("newer").len(), 1);
        let _ = std::fs::remove_dir_all(&index.dir);
    }
}
