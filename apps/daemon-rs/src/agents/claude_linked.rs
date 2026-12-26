//! Linked conversations (`linked-transcript.ts`): two processes, say two daemons or a daemon and
//! `claude --resume` in a terminal, can hold the same Claude conversation. Each keeps its own
//! place in it, so without this they would fork the transcript and never see each other.
//!
//! - [`Follower`] reads what others append to the transcript while the session is idle.
//! - [`Lease`] lets one process run a turn at a time: a small file beside the transcript, the
//!   same one the Node sidecar and older daemons use.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::daemon_update::now_ms;

pub(super) const POLL: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 1000 });
/// How long new lines are left alone: the session's own process writes a wake-up to the
/// transcript a moment before it says it is working.
const SETTLE: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 3000 });
const HEARTBEAT: Duration = Duration::from_secs(15);
/// A lease not refreshed for this long belongs to a process that died mid-turn.
const STALE_MS: i64 = 60_000;
const WAIT: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 500 });
/// Messages of the session's own that are remembered, to tell its late writes from others'.
const OWN: usize = 256;

#[derive(Default)]
pub(super) struct Follower {
    path: Option<PathBuf>,
    offset: u64,
    noticed: Option<Instant>,
    own: VecDeque<String>,
}

/// What another process added.
#[derive(Debug, PartialEq)]
pub(super) struct Foreign {
    pub lines: String,
    /// The conversation moved on, so a running Claude has to resume from its new end.
    pub advanced: bool,
}

impl Follower {
    /// Remembers a message as the session's own.
    pub fn sent(&mut self, uuid: &str) {
        if self.own.len() == OWN {
            self.own.pop_front();
        }
        self.own.push_back(uuid.into());
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Everything written so far is known.
    pub fn skip_to_end(&mut self, path: Option<PathBuf>) {
        self.offset = path.as_deref().map_or(0, size);
        self.path = path;
        self.noticed = None;
    }

    /// What was added since, once it has settled or at once with `force`.
    pub fn poll(&mut self, path: Option<PathBuf>, force: bool) -> Option<Foreign> {
        if path != self.path {
            // A new session: followed from its current end.
            self.skip_to_end(path);
            return None;
        }
        let path = self.path.clone()?;
        let size = size(&path);
        if size <= self.offset {
            self.offset = size;
            self.noticed = None;
            return None;
        }
        let since = *self.noticed.get_or_insert_with(Instant::now);
        if !force && since.elapsed() < SETTLE {
            return None;
        }
        let added = read_range(&path, self.offset, size)?;
        // A partly written last line is left for the next time.
        let end = added.iter().rposition(|b| *b == b'\n')? + 1;
        self.offset += end as u64;
        self.noticed = None;
        let lines = String::from_utf8_lossy(&added[..end]).into_owned();
        let entries = || {
            lines
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        };
        // A message of this session means its own Claude wrote these.
        let own = |e: &Value| {
            let uuid = e["uuid"].as_str();
            uuid.is_some_and(|uuid| self.own.iter().any(|own| own == uuid))
        };
        if entries().any(|e| own(&e)) {
            return None;
        }
        let advanced = entries().any(|e| {
            matches!(e["type"].as_str(), Some("user" | "assistant"))
                && e["isSidechain"] != json!(true)
        });
        Some(Foreign { lines, advanced })
    }
}

fn size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

fn read_range(path: &Path, start: u64, end: u64) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?;
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut out = Vec::new();
    file.take(end - start).read_to_end(&mut out).ok()?;
    Some(out)
}

/// The right to run a turn in a conversation, given up when dropped.
pub(super) struct Lease {
    path: PathBuf,
    owner: String,
    heartbeat: tokio::task::JoinHandle<()>,
}

impl Lease {
    /// None while another process runs a turn.
    pub fn take(transcript: &Path) -> Option<Self> {
        let mut path = transcript.as_os_str().to_owned();
        path.push(".frogg-turn");
        let path = PathBuf::from(path);
        if held(&path).is_some() {
            return None;
        }
        let host = crate::hostname();
        let pid = std::process::id();
        let owner = format!("{host}:{pid}:{}", uuid::Uuid::new_v4());
        let write = {
            let (path, owner) = (path.clone(), owner.clone());
            move || {
                let record = json!({ "owner": owner, "host": host, "pid": pid, "label": host,
                    "at": now_ms() });
                if let Err(error) = std::fs::write(&path, record.to_string()) {
                    tracing::warn!(%error, path = %path.display(), "could not write a turn lease");
                }
            }
        };
        write();
        // Two can pass the check together: the last to write has it.
        if read(&path).is_some_and(|r| r["owner"] != json!(owner)) {
            return None;
        }
        let heartbeat = tokio::spawn(async move {
            loop {
                tokio::time::sleep(HEARTBEAT).await;
                write();
            }
        });
        Some(Self {
            path,
            owner,
            heartbeat,
        })
    }

    /// Waits for the other process's turn to end.
    pub async fn wait(transcript: &Path) -> Self {
        loop {
            if let Some(lease) = Self::take(transcript) {
                return lease;
            }
            tokio::time::sleep(WAIT).await;
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.heartbeat.abort();
        if read(&self.path).is_some_and(|r| r["owner"] == json!(self.owner)) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn read(path: &Path) -> Option<Value> {
    let record: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    (record["owner"].is_string() && record["at"].is_number()).then_some(record)
}

/// The lease of a process that is still running its turn.
fn held(path: &Path) -> Option<Value> {
    let record = read(path)?;
    let age = now_ms() - record["at"].as_f64()? as i64;
    let here = record["host"] == json!(crate::hostname());
    let pid = record["pid"].as_u64().unwrap_or(0) as u32;
    let dead = here && !crate::workspaces::owned_storage::pid_alive(pid);
    (age <= STALE_MS && !dead).then_some(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transcript() -> PathBuf {
        let path = std::env::temp_dir().join(format!("linked-{}.jsonl", uuid::Uuid::new_v4()));
        std::fs::write(&path, "{\"type\":\"user\",\"uuid\":\"old\"}\n").unwrap();
        path
    }

    fn append(path: &Path, text: &str) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn only_what_others_add_is_reported() {
        let path = transcript();
        let at = || Some(path.clone());
        let mut follower = Follower::default();
        assert_eq!(follower.poll(at(), true), None);
        assert_eq!(follower.poll(at(), true), None);

        // Held back until it settles, and until its line is complete.
        append(
            &path,
            "{\"type\":\"user\",\"uuid\":\"u1\"}\n{\"type\":\"assis",
        );
        assert_eq!(follower.poll(at(), false), None);
        let foreign = follower.poll(at(), true).unwrap();
        assert_eq!(foreign.lines, "{\"type\":\"user\",\"uuid\":\"u1\"}\n");
        assert!(foreign.advanced);
        append(&path, "tant\",\"isSidechain\":true}\n");
        assert!(!follower.poll(at(), true).unwrap().advanced);

        // The session's own late writes, and a background task's record.
        follower.sent("mine");
        append(&path, "{\"type\":\"assistant\",\"uuid\":\"mine\"}\n");
        assert_eq!(follower.poll(at(), true), None);
        append(&path, "{\"type\":\"queue-operation\"}\n");
        assert!(!follower.poll(at(), true).unwrap().advanced);
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn one_process_runs_a_turn_at_a_time() {
        let path = transcript();
        let file = PathBuf::from(format!("{}.frogg-turn", path.display()));
        let lease = Lease::take(&path).unwrap();
        assert!(Lease::take(&path).is_none());
        drop(lease);
        assert!(!file.exists());

        let record = |host: &str, pid: u32, age: i64| {
            let at = now_ms() - age;
            let record =
                json!({ "owner": "other", "host": host, "pid": pid, "label": "x", "at": at });
            std::fs::write(&file, record.to_string()).unwrap();
        };
        record("elsewhere", 1, 0);
        assert!(Lease::take(&path).is_none());
        // Left by a process that died.
        record("elsewhere", 1, STALE_MS + 1000);
        drop(Lease::take(&path).unwrap());
        #[cfg(unix)]
        {
            record(&crate::hostname(), 0, 0);
            drop(Lease::take(&path).unwrap());
        }

        // Another's lease is not removed with ours.
        let lease = Lease::take(&path).unwrap();
        record("elsewhere", 1, 0);
        drop(lease);
        assert!(file.exists());
        std::fs::remove_file(&file).ok();
        std::fs::remove_file(&path).ok();
    }
}
