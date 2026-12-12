//! `state.json`, in discord.mjs's format so the plugin takes over an existing state dir in place.
//! Keys the plugin does not model (older bookkeeping such as `agent`, `reacts`, `pulledThreads`)
//! are kept through `extra`. Writers share discord.mjs's lock: a `state.lock` directory, taken
//! with mkdir and broken after 5 seconds.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub type Obj = Map<String, Value>;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub cursor: Option<String>,
    #[serde(default)]
    pub ledger: IndexMap<String, Ledger>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asks: Option<IndexMap<String, Ask>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kinds: Option<IndexMap<String, Kind>>,
    #[serde(rename = "statusOn", skip_serializing_if = "Option::is_none")]
    pub status_on: Option<IndexMap<String, Loc>>,
    #[serde(rename = "workspaceId", skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<IndexMap<String, ItemRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<IndexMap<String, Current>>,
    /// New posts waiting for a triage slot (`maxAgents`), oldest first. The channel cursor stays
    /// before the oldest, so a restart's catch-up reads them again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queued: Option<Vec<String>>,
    #[serde(rename = "progressCard", skip_serializing_if = "Option::is_none")]
    pub progress_card: Option<IndexMap<String, String>>,
    #[serde(rename = "progressLog", skip_serializing_if = "Option::is_none")]
    pub progress_log: Option<IndexMap<String, Vec<String>>>,
    /// Older dispatch's delivery bookkeeping, migrated away by `migrate_sent`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steered: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pulled: Option<Value>,
    #[serde(flatten)]
    pub extra: Obj,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Ledger {
    #[serde(rename = "threadId", skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(rename = "repliedAt", skip_serializing_if = "Option::is_none")]
    pub replied_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(rename = "threadCursor", skip_serializing_if = "Option::is_none")]
    pub thread_cursor: Option<String>,
    #[serde(rename = "agentId", skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<bool>,
    #[serde(rename = "authorId", skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub react: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<bool>,
    #[serde(flatten)]
    pub extra: Obj,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Ask {
    #[serde(rename = "rootId")]
    pub root_id: String,
    #[serde(rename = "threadId")]
    pub thread_id: String,
    #[serde(default)]
    pub options: Vec<AskOption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buttons: Option<bool>,
    #[serde(default)]
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered: Option<bool>,
    #[serde(flatten)]
    pub extra: Obj,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AskOption {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Kind {
    pub kind: String,
    #[serde(rename = "channelId", skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Loc {
    #[serde(rename = "channelId")]
    pub channel_id: Option<String>,
    #[serde(rename = "msgId")]
    pub msg_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ItemRef {
    pub root: String,
    #[serde(rename = "agentId", skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Current {
    pub root: String,
    pub item: Option<String>,
    #[serde(rename = "inThread", default)]
    pub in_thread: bool,
}

impl State {
    pub fn fresh() -> Self {
        let mut s = State::default();
        s.extra.insert("agent".into(), Value::Null);
        s
    }

    pub fn entry(&mut self, id: &str) -> &mut Ledger {
        self.ledger.entry(id.to_owned()).or_default()
    }

    pub fn ledger_get(&self, id: &str) -> Option<&Ledger> {
        self.ledger.get(id)
    }

    pub fn thread_of(&self, id: &str) -> Option<String> {
        self.ledger.get(id).and_then(|l| l.thread_id.clone())
    }

    pub fn agent_of(&self, id: &str) -> Option<String> {
        self.ledger.get(id).and_then(|l| l.agent_id.clone())
    }

    pub fn status_of(&self, id: &str) -> Option<String> {
        self.ledger.get(id).and_then(|l| l.status.clone())
    }

    /// The root post a thread hangs off: the ledger entry whose `threadId` it is.
    pub fn root_of_thread(&self, thread_id: &str) -> Option<String> {
        self.ledger
            .iter()
            .find(|(_, v)| v.thread_id.as_deref() == Some(thread_id))
            .map(|(k, _)| k.clone())
    }
}

/// The state directory and its files.
#[derive(Debug, Clone)]
pub struct Store {
    pub dir: PathBuf,
}

const LOCK_STALE: Duration = Duration::from_secs(5);

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Store { dir: dir.into() }
    }

    pub fn file(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    fn lock_path(&self) -> PathBuf {
        self.dir.join("state.lock")
    }

    pub fn load(&self) -> Result<State, String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        match std::fs::read_to_string(self.file()) {
            Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("state.json: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::fresh()),
            Err(e) => Err(format!("state.json: {e}")),
        }
    }

    fn save(&self, s: &State) -> Result<(), String> {
        let tmp = self.dir.join(format!(
            "state.json.{}.{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let body = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
        // Windows refuses to replace a file another process has open for a moment (an agent's
        // CLI reading state.json outside the lock), so retry briefly.
        let mut tries = 0;
        loop {
            match std::fs::rename(&tmp, self.file()) {
                Ok(()) => return Ok(()),
                Err(_) if tries < 50 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(format!("state.json: {e}"));
                }
            }
        }
    }

    /// Read-modify-write under the lock: thread agents and dispatch share state.json.
    pub fn mutate<R>(&self, f: impl FnOnce(&mut State) -> R) -> Result<R, String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let _guard = DirLock::acquire(&self.lock_path(), LOCK_STALE, Duration::from_millis(20))?;
        let mut s = self.load()?;
        let r = f(&mut s);
        self.save(&s)?;
        Ok(r)
    }
}

/// A lock held by creating a directory, as discord.mjs takes it. Broken once older than `stale`.
pub struct DirLock {
    path: PathBuf,
}

impl DirLock {
    pub fn acquire(path: &Path, stale: Duration, poll: Duration) -> Result<Self, String> {
        loop {
            match Self::try_acquire(path, stale)? {
                Some(l) => return Ok(l),
                None => std::thread::sleep(poll),
            }
        }
    }

    /// One attempt: `None` while someone else holds a fresh lock.
    pub fn try_acquire(path: &Path, stale: Duration) -> Result<Option<Self>, String> {
        match std::fs::create_dir(path) {
            Ok(()) => Ok(Some(DirLock {
                path: path.to_owned(),
            })),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let old = std::fs::metadata(path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| SystemTime::now().duration_since(t).ok())
                    .is_some_and(|age| age > stale);
                if old {
                    let _ = std::fs::remove_dir_all(path);
                }
                Ok(None)
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Marks the lock as still held (a long dispatch run).
    pub fn touch(path: &Path) {
        let marker = path.join("held");
        let _ = std::fs::write(&marker, b"");
        let _ = std::fs::remove_file(&marker);
    }
}

impl Drop for DirLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// `new Date().toISOString()`.
pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// `Date.parse`, for the ISO strings this file stores. `None` when unparsable.
pub fn parse_ms(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp_millis())
}

/// Snowflake order (`BigInt(a) < BigInt(b)`).
pub fn snowflake(id: &str) -> u128 {
    id.trim().parse().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_unknown_keys_and_nulls() {
        let raw = r#"{
  "cursor": "5",
  "ledger": {
    "1": { "threadId": "1", "repliedAt": "2026-12-04T05:18:31.507Z", "custom": 7 }
  },
  "agent": { "id": "x" },
  "pulledThreads": {},
  "asks": { "9": { "rootId": "1", "threadId": "1", "options": [{ "emoji": "1️⃣", "label": "A" }], "at": "2026-12-01T00:00:00.000Z" } },
  "current": { "a": { "root": "1", "item": null, "inThread": false } }
}"#;
        let s: State = serde_json::from_str(raw).unwrap();
        let back: Value = serde_json::to_value(&s).unwrap();
        let orig: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(back, orig);
    }

    #[test]
    fn fresh_state_matches_discord_mjs() {
        assert_eq!(
            serde_json::to_value(State::fresh()).unwrap(),
            serde_json::json!({ "cursor": null, "ledger": {}, "agent": null })
        );
    }
}
