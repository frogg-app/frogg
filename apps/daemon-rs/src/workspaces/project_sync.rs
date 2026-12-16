//! Project directory sync, ported from `directory-sync/index.ts` (projects only).
//!
//! The front owns the daemon-global project sequence: `project.list` with `sync`
//! answers from it, and every `project.update` Node publishes is sequenced here on
//! its way to the client, stamped only for connections that synced (Node's
//! per-session `projectSyncEnabled`).

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

const MAX_TOMBSTONES: usize = 5_000;

struct Stored {
    seq: u64,
    fingerprint: String,
    value: Value,
}

/// `VersionedCollection`, keyed by the `key` field of its values.
pub struct Collection {
    key: &'static str,
    values: HashMap<String, Stored>,
    /// Insertion-ordered tombstones (id, seq); the oldest trims first.
    tombstones: Vec<(String, u64)>,
    expired_through: u64,
    next: u64,
}

impl Collection {
    pub fn new(key: &'static str) -> Self {
        Self {
            key,
            values: HashMap::new(),
            tombstones: Vec::new(),
            expired_through: 0,
            next: 0,
        }
    }

    fn id_of(&self, value: &Value) -> Option<String> {
        value[self.key].as_str().map(str::to_string)
    }

    fn advance(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn tombstone(&self, id: &str) -> Option<u64> {
        self.tombstones
            .iter()
            .find(|(t, _)| t == id)
            .map(|(_, s)| *s)
    }

    pub fn sequence_for(&self, id: &str) -> Option<u64> {
        self.values
            .get(id)
            .map(|s| s.seq)
            .or_else(|| self.tombstone(id))
    }

    pub fn replace(&mut self, value: Value) {
        let Some(id) = self.id_of(&value) else { return };
        let fingerprint = value.to_string();
        if self
            .values
            .get(&id)
            .is_some_and(|s| s.fingerprint == fingerprint)
        {
            return;
        }
        let seq = self.advance();
        self.values.insert(
            id.clone(),
            Stored {
                seq,
                fingerprint,
                value,
            },
        );
        self.tombstones.retain(|(t, _)| *t != id);
    }

    pub fn remove(&mut self, id: &str) {
        if self.values.remove(id).is_none() {
            return;
        }
        let seq = self.advance();
        self.tombstones.retain(|(t, _)| t != id);
        self.tombstones.push((id.to_string(), seq));
        while self.tombstones.len() > MAX_TOMBSTONES {
            let (_, seq) = self.tombstones.remove(0);
            self.expired_through = self.expired_through.max(seq);
        }
    }

    pub fn replace_all(&mut self, values: Vec<Value>) {
        let mut kept = HashSet::new();
        for value in values {
            if let Some(id) = self.id_of(&value) {
                kept.insert(id);
                self.replace(value);
            }
        }
        let gone: Vec<String> = self
            .values
            .keys()
            .filter(|id| !kept.contains(*id))
            .cloned()
            .collect();
        for id in gone {
            self.remove(&id);
        }
    }

    fn sorted(&self) -> Vec<(u64, &String, &Value)> {
        let mut out: Vec<_> = self
            .values
            .iter()
            .map(|(id, s)| (s.seq, id, &s.value))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
        out
    }
}

pub struct Sync {
    generation: String,
    projects: Collection,
    /// Connections that asked for a synced list, so their updates carry versions.
    enabled: HashSet<String>,
}

fn global() -> &'static Mutex<Sync> {
    static SYNC: OnceLock<Mutex<Sync>> = OnceLock::new();
    SYNC.get_or_init(|| {
        Mutex::new(Sync {
            generation: uuid::Uuid::new_v4().to_string(),
            projects: Collection::new("projectId"),
            enabled: HashSet::new(),
        })
    })
}

impl Sync {
    /// `synchronizeProjects`: the `projects` and `sync` fields of the response.
    fn synchronize(&mut self, snapshot: Vec<Value>, cursor: &Value) -> Value {
        self.projects.replace_all(snapshot);
        let (projects, sync) = self.projects.read(&self.generation, cursor);
        json!({ "projects": projects, "sync": sync })
    }
}

impl Collection {
    /// `DirectorySyncService.read` + `metadata`: the values after the cursor (each with
    /// `syncSeq`) and the `sync` block.
    pub fn read(&self, generation: &str, cursor: &Value) -> (Vec<Value>, Value) {
        let head = self.next;
        let after = cursor["afterSeq"].as_u64();
        let reason = match (cursor["generation"].as_str(), after) {
            (Some(g), _) if g != generation => Some("generation_changed"),
            (None, _) | (_, None) => Some("no_cursor"),
            (_, Some(a)) if a < self.expired_through || a > head => Some("cursor_expired"),
            _ => None,
        };
        let after = if reason.is_some() {
            0
        } else {
            after.unwrap_or(0)
        };
        let values: Vec<Value> = self
            .sorted()
            .into_iter()
            .filter(|(seq, _, _)| *seq > after)
            .map(|(seq, _, value)| {
                let mut v = value.clone();
                v["syncSeq"] = json!(seq);
                v
            })
            .collect();
        let removals: Vec<Value> = if reason.is_some() {
            Vec::new()
        } else {
            let mut r: Vec<_> = self.tombstones.iter().filter(|(_, s)| *s > after).collect();
            r.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            r.into_iter()
                .map(|(id, seq)| json!({ "id": id, "seq": seq }))
                .collect()
        };
        let mut sync = json!({
            "generation": generation,
            "headSeq": head,
            "mode": if reason.is_some() { "snapshot" } else { "changes" },
            "removals": removals,
        });
        if let Some(reason) = reason {
            sync["reason"] = json!(reason);
        }
        (values, sync)
    }
}

/// Answer a synced `project.list`, and turn versions on for this connection.
pub fn synchronize(conn: Option<&str>, snapshot: Vec<Value>, cursor: &Value) -> Value {
    let mut sync = global().lock().unwrap();
    if let Some(conn) = conn {
        sync.enabled.insert(conn.to_string());
    }
    sync.synchronize(snapshot, cursor)
}

pub fn forget(conn: &str) {
    global().lock().unwrap().enabled.remove(conn);
}

/// `sequenceProjectUpdate` for a Node frame on its way to `conn`. `None`: pass it on as is.
pub fn sequence_frame(conn: &str, text: &str) -> Option<String> {
    if !text.contains("\"project.update\"") {
        return None;
    }
    let mut frame: Value = serde_json::from_str(text).ok()?;
    let message = frame.get_mut("message")?;
    if message["type"] != "project.update" {
        return None;
    }
    let payload = message.get_mut("payload")?;
    let mut sync = global().lock().unwrap();
    let id = match payload["kind"].as_str()? {
        "upsert" => {
            let project = payload["project"].clone();
            let id = sync.projects.id_of(&project)?;
            sync.projects.replace(project);
            id
        }
        _ => {
            let id = payload["projectId"].as_str()?.to_string();
            sync.projects.remove(&id);
            id
        }
    };
    let obj = payload.as_object_mut()?;
    // Node's own stamp (never set under this flag) is not ours to keep.
    obj.remove("generation");
    obj.remove("seq");
    if sync.enabled.contains(conn) {
        if let Some(seq) = sync.projects.sequence_for(&id) {
            obj.insert("generation".into(), json!(sync.generation));
            obj.insert("seq".into(), json!(seq));
        }
    }
    drop(sync);
    Some(frame.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str, name: &str) -> Value {
        json!({ "projectId": id, "name": name })
    }

    #[test]
    fn snapshot_then_changes_and_removals() {
        let mut s = Sync {
            generation: "g".into(),
            projects: Collection::new("projectId"),
            enabled: HashSet::new(),
        };
        let first = s.synchronize(vec![p("a", "A"), p("b", "B")], &json!({}));
        assert_eq!(first["sync"]["mode"], "snapshot");
        assert_eq!(first["sync"]["reason"], "no_cursor");
        assert_eq!(first["sync"]["headSeq"], 2);
        assert_eq!(first["projects"][1]["syncSeq"], 2);

        let next = s.synchronize(
            vec![p("a", "A2")],
            &json!({ "generation": "g", "afterSeq": 2 }),
        );
        assert_eq!(next["sync"]["mode"], "changes");
        assert_eq!(next["projects"].as_array().unwrap().len(), 1);
        assert_eq!(next["projects"][0]["name"], "A2");
        assert_eq!(next["sync"]["removals"][0]["id"], "b");

        let other = s.synchronize(
            vec![p("a", "A2")],
            &json!({ "generation": "x", "afterSeq": 1 }),
        );
        assert_eq!(other["sync"]["reason"], "generation_changed");
        let ahead = s.synchronize(
            vec![p("a", "A2")],
            &json!({ "generation": "g", "afterSeq": 99 }),
        );
        assert_eq!(ahead["sync"]["reason"], "cursor_expired");
    }

    #[test]
    fn stamps_updates_only_for_synced_connections() {
        let frame = json!({ "type": "session", "message": { "type": "project.update",
            "payload": { "kind": "upsert", "project": p("prj_stamp", "S") } } })
        .to_string();
        let plain = sequence_frame("conn-plain", &frame).unwrap();
        assert!(
            serde_json::from_str::<Value>(&plain).unwrap()["message"]["payload"]["seq"].is_null()
        );
        synchronize(Some("conn-sync"), vec![], &json!({}));
        let stamped: Value =
            serde_json::from_str(&sequence_frame("conn-sync", &frame).unwrap()).unwrap();
        assert!(stamped["message"]["payload"]["seq"].as_u64().is_some());
        forget("conn-sync");
        assert!(
            sequence_frame("conn-x", r#"{"type":"session","message":{"type":"other"}}"#).is_none()
        );
    }
}
