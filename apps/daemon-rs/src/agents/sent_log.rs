//! What was sent to each session, and by whom, kept across restarts.
//!
//! A timeline lives in memory and is read back from the provider's history, which holds only the
//! raw prompt: not who sent it, nor the text the user typed when attachments or a clean cut's
//! summary went along. `$FROGG_HOME/session-sent/<agentId>.jsonl` has one line per prompt,
//! `{"prompt": <sha256>, "item": {text, sender, images, files}}`, and [`SentLog::restore`] puts
//! those back on the history's `user_message` items.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::timeline::Row;
use crate::device_store::hash_credential as digest;
use crate::store::atomic;

/// What a row shows that the provider's history does not have.
const KEPT: [&str; 4] = ["text", "sender", "images", "files"];
const SUMMARY_START: &str = "<clean_cut_summary>";
/// The end of `prepend_clean_cut_summary`'s preamble.
const SUMMARY_END: &str = "</clean_cut_summary>\n\nThe user's message follows.\n\n";

pub struct SentLog {
    dir: PathBuf,
}

/// The prompt as it was before a clean cut's summary went ahead of it.
fn without_summary(text: &str) -> &str {
    text.trim_start()
        .strip_prefix(SUMMARY_START)
        .and_then(|t| t.split_once(SUMMARY_END))
        .map_or(text, |(_, prompt)| prompt)
}

fn is_prompt(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("user_message")
}

impl SentLog {
    pub fn new(home: &Path) -> Self {
        Self {
            dir: home.join("session-sent"),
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

    fn read(&self, id: &str) -> Vec<Value> {
        self.path(id)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|data| {
                data.lines()
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Notes a prompt handed to the provider and the row that shows it.
    pub fn record(&self, id: &str, prompt: &str, item: &Value) {
        let Some(path) = self.path(id).filter(|_| !prompt.trim().is_empty()) else {
            return;
        };
        let kept: Map<String, Value> = KEPT
            .iter()
            .filter_map(|k| Some((k.to_string(), item.get(*k)?.clone())))
            .collect();
        let line = json!({ "prompt": digest(prompt.trim()), "item": kept });
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&self.dir)?;
            let mut options = std::fs::File::options();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
                options.mode(0o600);
            }
            options
                .open(path)?
                .write_all(format!("{line}\n").as_bytes())
        };
        if let Err(error) = write() {
            tracing::warn!(%error, agent = id, "failed to record a sent prompt");
        }
    }

    /// Puts what was recorded back on the history's prompts. Newest first, each record once, so
    /// the same words sent twice keep their own senders.
    pub fn restore(&self, id: &str, items: &mut [Value]) {
        let mut sent = self.read(id);
        if sent.is_empty() {
            return;
        }
        for item in items.iter_mut().rev().filter(|i| is_prompt(i)) {
            let text = item.get("text").and_then(Value::as_str).unwrap_or("");
            let hash = digest(without_summary(text).trim());
            let Some(at) = sent.iter().rposition(|s| s["prompt"] == hash.as_str()) else {
                continue;
            };
            let mut found = sent.remove(at);
            if let (Some(item), Some(kept)) = (item.as_object_mut(), found["item"].as_object_mut())
            {
                item.append(kept);
            }
        }
    }

    /// [`super::sender::restamp`] for the prompts on disk.
    pub fn restamp(&self, principal: &str, user_id: &str, user_name: &str) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for path in entries.filter_map(Result::ok).map(|e| e.path()) {
            let Ok(data) = std::fs::read_to_string(&path) else {
                continue;
            };
            if !data.contains(principal) {
                continue;
            }
            let mut lines: Vec<Value> = data
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            let mut rows: Vec<Row> = lines
                .iter()
                .map(|l| {
                    let mut item = l["item"].clone();
                    item["type"] = json!("user_message");
                    Row {
                        seq: 0,
                        timestamp: String::new(),
                        item,
                        turn_id: None,
                        provider_message_id: None,
                    }
                })
                .collect();
            if super::sender::restamp(&mut rows, principal, user_id, user_name) == 0 {
                continue;
            }
            for (line, row) in lines.iter_mut().zip(rows) {
                line["item"]["sender"] = row.item["sender"].clone();
            }
            let data: String = lines.iter().map(|l| format!("{l}\n")).collect();
            if let Err(error) = atomic::write_private_atomic(&path, data.as_bytes()) {
                tracing::warn!(%error, "failed to update who sent a prompt");
            }
        }
    }

    pub fn remove(&self, id: &str) {
        if let Some(path) = self.path(id) {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log() -> SentLog {
        SentLog::new(&std::env::temp_dir().join(format!("frogg-sent-{}", uuid::Uuid::new_v4())))
    }

    fn from(principal: &str, text: &str) -> Value {
        json!({ "type": "user_message", "text": text, "messageId": "client",
                "sender": { "principalId": principal, "clientKey": "k" } })
    }

    fn history(text: &str, id: &str) -> Value {
        json!({ "type": "user_message", "text": text, "messageId": id })
    }

    #[test]
    fn history_gets_its_senders_back() {
        let log = log();
        log.record("a", "go", &from("one", "go"));
        log.record("a", "lost", &from("one", "lost"));
        log.record("a", "go", &from("two", "go"));
        log.record("a", "look\n\nFile: x", &from("two", "look"));
        let cut = crate::agents::prepend_clean_cut_summary("after", "sum");
        log.record("a", "after", &from("two", "after"));
        let mut items = vec![
            history("go", "u1"),
            json!({ "type": "assistant_message", "text": "go" }),
            history("go", "u2"),
            history("look\n\nFile: x", "u3"),
            history("typed in a terminal, go", "u4"),
            history(&cut, "u5"),
        ];
        log.restore("a", &mut items);
        assert_eq!(items[0]["sender"]["principalId"], "one");
        assert_eq!(items[0]["messageId"], "u1", "the provider's id, for rewind");
        assert!(items[1].get("sender").is_none());
        assert_eq!(items[2]["sender"]["principalId"], "two");
        assert_eq!(items[3]["text"], "look");
        assert!(items[4].get("sender").is_none());
        assert_eq!(items[5]["text"], "after");
        assert_eq!(items[5]["sender"]["principalId"], "two");
        log.remove("a");
        let mut items = vec![history("go", "u1")];
        log.restore("a", &mut items);
        assert!(items[0].get("sender").is_none());
        std::fs::remove_dir_all(&log.dir).ok();
    }

    #[test]
    fn a_verified_sender_is_updated_on_disk() {
        let log = log();
        log.record("a", "hi", &from("discord:7", "hi"));
        log.record("a", "yo", &from("discord:8", "yo"));
        log.restamp("discord:7", "u_1", "Ada");
        let mut items = vec![history("hi", "1"), history("yo", "2")];
        log.restore("a", &mut items);
        assert_eq!(items[0]["sender"]["userId"], "u_1");
        assert!(items[1]["sender"].get("userId").is_none());
        std::fs::remove_dir_all(&log.dir).ok();
    }
}
