//! Port of `plugins/plugin-logs.ts`: recent log lines per plugin for the Logs tab, in memory
//! only. Readers long-poll `read` with the last sequence they saw.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::Notify;

const MAX_ENTRIES: usize = 500;
const MAX_MESSAGE_CHARS: usize = 4000;
pub const MAX_LOG_WAIT_MS: u64 = 20_000;

fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_MESSAGE_CHARS) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

/// `describe`: null for nothing (or `{}`), strings as-is, other values as JSON.
fn describe(detail: &Value) -> Value {
    match detail {
        Value::Null => Value::Null,
        Value::String(s) => json!(clip(s)),
        other => {
            let text = other.to_string();
            if text == "{}" {
                Value::Null
            } else {
                json!(clip(&text))
            }
        }
    }
}

#[derive(Default)]
struct Inner {
    // One counter for every plugin, so a reinstall never reuses a sequence a reader has seen.
    seq: u64,
    entries: HashMap<String, VecDeque<Value>>,
}

#[derive(Default)]
pub struct Logs {
    inner: Mutex<Inner>,
    wake: Notify,
}

impl Logs {
    pub fn append(&self, id: &str, level: &str, message: &str, detail: &Value) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.seq += 1;
            let seq = inner.seq;
            let list = inner.entries.entry(id.to_string()).or_default();
            list.push_back(json!({
                "seq": seq,
                "time": crate::companion::now_iso(),
                "level": level,
                "message": clip(message),
                "detail": describe(detail),
            }));
            while list.len() > MAX_ENTRIES {
                list.pop_front();
            }
        }
        self.wake.notify_waiters();
    }

    fn newer(&self, id: &str, after: u64) -> (Vec<Value>, u64) {
        let inner = self.inner.lock().unwrap();
        // A cursor from before a daemon restart is ahead of this process: start over.
        let from = if after > inner.seq { 0 } else { after };
        let entries: Vec<Value> = inner
            .entries
            .get(id)
            .map(|l| {
                l.iter()
                    .filter(|e| e["seq"].as_u64().unwrap_or(0) > from)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        (entries, from)
    }

    /// `{ entries, next }` after `after`; with none yet, waits up to `wait_ms` for the next one.
    pub async fn read(&self, id: &str, after: u64, wait_ms: u64) -> Value {
        let woken = self.wake.notified();
        tokio::pin!(woken);
        woken.as_mut().enable();
        let (mut entries, mut from) = self.newer(id, after);
        if entries.is_empty() && wait_ms > 0 {
            let wait = Duration::from_millis(wait_ms.min(MAX_LOG_WAIT_MS));
            let deadline = tokio::time::Instant::now() + wait;
            loop {
                if tokio::time::timeout_at(deadline, woken.as_mut())
                    .await
                    .is_err()
                {
                    break;
                }
                (entries, from) = self.newer(id, after);
                if !entries.is_empty() {
                    break;
                }
                woken.set(self.wake.notified());
                woken.as_mut().enable();
            }
        }
        let next = entries
            .last()
            .and_then(|e| e["seq"].as_u64())
            .unwrap_or(from);
        json!({ "entries": entries, "next": next })
    }

    pub fn drop_plugin(&self, id: &str) {
        self.inner.lock().unwrap().entries.remove(id);
        self.wake.notify_waiters();
    }

    /// Releases every waiting reader (daemon stop).
    pub fn close(&self) {
        self.wake.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn appends_reads_and_long_polls() {
        let logs = Arc::new(Logs::default());
        logs.append("a", "info", "one", &json!({}));
        logs.append("b", "warn", "other", &json!({ "x": 1 }));
        let r = logs.read("a", 0, 0).await;
        assert_eq!(r["entries"][0]["message"], "one");
        assert_eq!(r["entries"][0]["detail"], Value::Null);
        assert_eq!(r["next"], 1);
        assert_eq!(
            logs.read("b", 0, 0).await["entries"][0]["detail"],
            "{\"x\":1}"
        );
        // Ahead of this process: start over.
        assert_eq!(
            logs.read("a", 99, 0).await["entries"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        let l = logs.clone();
        let reader = tokio::spawn(async move { l.read("a", 1, 5_000).await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        logs.append("b", "info", "not a's", &Value::Null);
        logs.append("a", "info", "two", &Value::Null);
        let r = reader.await.unwrap();
        assert_eq!(r["entries"][0]["message"], "two");
        assert_eq!(r["next"], 4);
        let r = logs.read("a", 4, 20).await;
        assert_eq!(r["entries"], json!([]));
        assert_eq!(r["next"], 4);
    }
}
