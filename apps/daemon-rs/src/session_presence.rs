//! Who is looking at an agent or a terminal right now, daemon-wide: the `presence.report`
//! and `presence.get` RPCs, the `presence.update` push and `presence.list_connections`.
//! Ported from
//! `packages/server/src/server/presence-service.ts` and the presence half of
//! `session/device-access/device-access-session.ts`.
//!
//! Clients report `viewing` / `typing` / `idle` / `left` for a target and re-report while
//! they stay; the daemon adds what it sees itself (`sending` a message, terminal `input`).
//! Entries expire, so a client that vanishes without `left` stops showing up.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

pub const ENTRY_TTL_MS: i64 = 90_000;
/// How long a daemon-observed `sending` / `input` outranks the client's own state.
pub const DERIVED_ACTIVITY_MS: i64 = 6_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    /// Stable for the life of a connection.
    pub participant_id: String,
    pub device_id: Option<String>,
    pub device_name: String,
    pub client_type: Option<String>,
    pub client_key: Option<String>,
}

#[derive(Debug, Clone)]
struct Entry {
    identity: Identity,
    reported: String,
    reported_at: i64,
    derived: Option<String>,
    derived_at: i64,
    expires_at: i64,
}

impl Entry {
    fn visible(&self, now: i64) -> &str {
        match &self.derived {
            Some(d) if now - self.derived_at < DERIVED_ACTIVITY_MS => d,
            _ => &self.reported,
        }
    }
}

/// What `presence.list_connections` shows of a connection besides its identity.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConnMeta {
    /// The paired device's role; None for an unpaired connection.
    pub role: Option<String>,
    pub app_version: Option<String>,
}

#[derive(Debug, Clone)]
struct Connected {
    identity: Identity,
    paired: bool,
    meta: ConnMeta,
    connected_at: String,
}

pub struct Service {
    targets: Mutex<HashMap<String, HashMap<String, Entry>>>,
    /// Open connections, in connect order (Node's session map).
    connections: Mutex<Vec<Connected>>,
    changes: broadcast::Sender<String>,
    now: fn() -> i64,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn global() -> &'static Service {
    static SERVICE: OnceLock<Service> = OnceLock::new();
    SERVICE.get_or_init(|| Service::new(now_ms))
}

/// `presenceTargetKey`; None for a malformed target.
pub fn target_key(target: &Value) -> Option<String> {
    let id = |k: &str| {
        target
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    match target.get("kind")?.as_str()? {
        "agent" => Some(format!("agent:{}", id("agentId")?)),
        "terminal" => Some(format!("terminal:{}", id("terminalId")?)),
        _ => None,
    }
}

fn target_of(key: &str) -> Value {
    match key.split_once(':') {
        Some(("agent", id)) => json!({ "kind": "agent", "agentId": id }),
        Some((_, id)) => json!({ "kind": "terminal", "terminalId": id }),
        None => json!({ "kind": "terminal", "terminalId": key }),
    }
}

fn iso(ms: i64) -> String {
    crate::files::iso_from_ms(ms)
}

impl Service {
    pub fn new(now: fn() -> i64) -> Self {
        Self {
            targets: Mutex::new(HashMap::new()),
            connections: Mutex::new(Vec::new()),
            changes: broadcast::channel(256).0,
            now,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.changes.subscribe()
    }

    fn notify(&self, key: &str) {
        let _ = self.changes.send(key.to_string());
    }

    fn prune(targets: &mut HashMap<String, HashMap<String, Entry>>, key: &str, now: i64) {
        if let Some(entries) = targets.get_mut(key) {
            entries.retain(|_, e| e.expires_at > now);
            if entries.is_empty() {
                targets.remove(key);
            }
        }
    }

    fn upsert(
        &self,
        identity: &Identity,
        key: &str,
        update: impl FnOnce(Entry, i64) -> Option<Entry>,
    ) {
        let now = (self.now)();
        let changed = {
            let mut targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
            Self::prune(&mut targets, key, now);
            let entries = targets.entry(key.to_string()).or_default();
            let existing = entries.get(&identity.participant_id).cloned();
            let mut base = existing.clone().unwrap_or(Entry {
                identity: identity.clone(),
                reported: "viewing".into(),
                reported_at: now,
                derived: None,
                derived_at: 0,
                expires_at: now + ENTRY_TTL_MS,
            });
            base.identity = identity.clone();
            let changed = match update(base, now) {
                None => {
                    entries.remove(&identity.participant_id);
                    existing.is_some()
                }
                Some(next) => {
                    // A re-report that changes nothing visible still renews the lease, but
                    // there is no reason to wake every other client for it.
                    let changed = existing.as_ref().is_none_or(|e| {
                        e.identity.device_name != next.identity.device_name
                            || e.visible(now) != next.visible(now)
                    });
                    entries.insert(identity.participant_id.clone(), next);
                    changed
                }
            };
            if entries.is_empty() {
                targets.remove(key);
            }
            changed
        };
        if changed {
            self.notify(key);
        }
    }

    pub fn report(&self, identity: &Identity, key: &str, state: &str) {
        if state == "left" {
            self.upsert(identity, key, |_, _| None);
            return;
        }
        let state = state.to_string();
        self.upsert(identity, key, |mut e, now| {
            e.reported = state;
            e.reported_at = now;
            e.expires_at = now + ENTRY_TTL_MS;
            Some(e)
        });
    }

    /// An activity the daemon saw rather than one the client claimed.
    pub fn note_activity(&self, identity: &Identity, key: &str, activity: &str) {
        let activity = activity.to_string();
        self.upsert(identity, key, |mut e, now| {
            e.derived = Some(activity);
            e.derived_at = now;
            e.expires_at = now + ENTRY_TTL_MS;
            Some(e)
        });
    }

    /// Drops every entry for a connection (disconnect, revocation).
    pub fn leave_all(&self, participant_id: &str) {
        let left: Vec<String> = {
            let mut targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
            let mut left = Vec::new();
            targets.retain(|key, entries| {
                if entries.remove(participant_id).is_some() {
                    left.push(key.clone());
                }
                !entries.is_empty()
            });
            left
        };
        for key in left {
            self.notify(&key);
        }
    }

    /// `targetsFor`: the targets a participant has live presence on.
    fn targets_for(&self, participant_id: &str) -> Vec<Value> {
        let now = (self.now)();
        let mut targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
        let mut keys: Vec<String> = targets.keys().cloned().collect();
        keys.sort();
        let mut result = Vec::new();
        for key in keys {
            Self::prune(&mut targets, &key, now);
            if targets
                .get(&key)
                .is_some_and(|m| m.contains_key(participant_id))
            {
                result.push(target_of(&key));
            }
        }
        result
    }

    fn connected(&self, identity: &Identity, paired: bool, meta: ConnMeta) {
        let mut connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        connections.push(Connected {
            identity: identity.clone(),
            paired,
            meta,
            connected_at: iso((self.now)()),
        });
    }

    fn renamed(&self, participant_id: &str, name: &str) {
        let mut connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        for c in connections
            .iter_mut()
            .filter(|c| c.identity.participant_id == participant_id)
        {
            c.identity.device_name = name.to_string();
        }
    }

    fn disconnected(&self, participant_id: &str) {
        let mut connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        connections.retain(|c| c.identity.participant_id != participant_id);
    }

    /// `handleListConnectionsRequest`: self first, then oldest first.
    pub fn list_connections(&self, viewer: &str) -> Vec<Value> {
        let connections = self
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut rows: Vec<(bool, String, Value)> = connections
            .into_iter()
            .map(|c| {
                let is_self = c.identity.participant_id == viewer;
                let row = json!({
                    "participantId": c.identity.participant_id,
                    "clientKey": c.identity.client_key.clone().unwrap_or_default(),
                    "deviceId": c.identity.device_id,
                    "deviceName": c.identity.device_name,
                    "paired": c.paired,
                    "role": if c.paired { c.meta.role.clone() } else { None },
                    "clientType": c.identity.client_type,
                    "appVersion": c.meta.app_version,
                    "connectedAt": c.connected_at,
                    "targets": self.targets_for(&c.identity.participant_id),
                    "isSelf": is_self,
                });
                (is_self, c.connected_at, row)
            })
            .collect();
        rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        rows.into_iter().map(|(_, _, row)| row).collect()
    }

    pub fn snapshot(&self, key: &str, self_participant: Option<&str>) -> Value {
        let now = (self.now)();
        let mut targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune(&mut targets, key, now);
        let mut participants: Vec<&Entry> = targets
            .get(key)
            .map(|m| m.values().collect())
            .unwrap_or_default();
        participants.sort_by(|a, b| a.identity.device_name.cmp(&b.identity.device_name));
        let participants: Vec<Value> = participants
            .into_iter()
            .map(|e| {
                let mut p = json!({
                    "participantId": e.identity.participant_id,
                    "deviceId": e.identity.device_id,
                    "deviceName": e.identity.device_name,
                    "clientType": e.identity.client_type,
                    "activity": e.visible(now),
                    "activityAt": iso(e.reported_at.max(e.derived_at)),
                    "isSelf": Some(e.identity.participant_id.as_str()) == self_participant,
                });
                if let Some(k) = &e.identity.client_key {
                    p["clientKey"] = json!(k);
                }
                p
            })
            .collect();
        json!({ "target": target_of(key), "participants": participants })
    }
}

/// One connection's presence: its identity and the targets it reported itself on.
pub struct Conn {
    pub identity: Identity,
    /// A paired device's name belongs to its record; a self-rename does not apply.
    paired: bool,
    reported: HashSet<String>,
}

fn frame(kind: &str, payload: Value) -> Value {
    json!({ "type": "session", "message": { "type": kind, "payload": payload } })
}

/// Control characters would let a name forge extra lines in other clients.
fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !(('\u{0}'..='\u{1f}').contains(c) || *c == '\u{7f}'))
        .collect::<String>()
        .trim()
        .to_string()
}

impl Conn {
    pub fn new(identity: Identity, paired: bool, meta: ConnMeta) -> Self {
        global().connected(&identity, paired, meta);
        Self {
            identity,
            paired,
            reported: HashSet::new(),
        }
    }

    /// Answers `presence.report.request` / `presence.get.request`; notes the activities the
    /// daemon sees for itself (and returns None for them, so they are handled as usual).
    pub fn handle(&mut self, message: &Value) -> Option<Value> {
        let service = global();
        let kind = message.get("type")?.as_str()?;
        match kind {
            "send_agent_message_request" | "terminal_input" => {
                let key = if kind == "terminal_input" {
                    format!("terminal:{}", message.get("terminalId")?.as_str()?)
                } else {
                    format!("agent:{}", message.get("agentId")?.as_str()?)
                };
                if self.reported.contains(&key) {
                    let activity = if kind == "terminal_input" {
                        "input"
                    } else {
                        "sending"
                    };
                    service.note_activity(&self.identity, &key, activity);
                }
                None
            }
            "presence.report.request" => {
                let request_id = message.get("requestId")?.as_str()?;
                let key = target_key(message.get("target")?)?;
                let state = message.get("state")?.as_str()?;
                if !matches!(state, "viewing" | "typing" | "idle" | "left") {
                    return None;
                }
                if let Some(name) = message.get("deviceName").and_then(Value::as_str) {
                    let name = clean_name(name);
                    if !name.is_empty() && !self.paired {
                        service.renamed(&self.identity.participant_id, &name);
                        self.identity.device_name = name;
                    }
                }
                if state == "left" {
                    self.reported.remove(&key);
                } else {
                    self.reported.insert(key.clone());
                }
                service.report(&self.identity, &key, state);
                Some(frame(
                    "presence.report.response",
                    json!({ "requestId": request_id, "error": null }),
                ))
            }
            "presence.list_connections.request" => {
                let request_id = message.get("requestId")?.as_str()?;
                Some(frame(
                    "presence.list_connections.response",
                    json!({
                        "requestId": request_id,
                        "connections": service.list_connections(&self.identity.participant_id),
                        "error": null,
                    }),
                ))
            }
            "presence.get.request" => {
                let request_id = message.get("requestId")?.as_str()?;
                let key = target_key(message.get("target")?)?;
                Some(frame(
                    "presence.get.response",
                    json!({
                        "requestId": request_id,
                        "snapshot": service.snapshot(&key, Some(&self.identity.participant_id)),
                        "error": null,
                    }),
                ))
            }
            _ => None,
        }
    }

    /// A `presence.update` for a changed target this connection reported itself on.
    pub fn update(&self, key: &str) -> Option<Value> {
        self.reported.contains(key).then(|| {
            frame(
                "presence.update",
                global().snapshot(key, Some(&self.identity.participant_id)),
            )
        })
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        global().disconnected(&self.identity.participant_id);
        global().leave_all(&self.identity.participant_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};

    static CLOCK: AtomicI64 = AtomicI64::new(1_000_000);
    fn clock() -> i64 {
        CLOCK.load(Ordering::SeqCst)
    }

    fn who(id: &str, name: &str) -> Identity {
        Identity {
            participant_id: id.into(),
            device_id: None,
            device_name: name.into(),
            client_type: Some("browser".into()),
            client_key: None,
        }
    }

    #[test]
    fn reports_derives_expires_and_leaves() {
        let s = Service::new(clock);
        let mut rx = s.subscribe();
        let (a, b) = (who("p1", "Zed"), who("p2", "Amy"));
        s.report(&a, "agent:x", "viewing");
        s.report(&b, "agent:x", "typing");
        assert_eq!(rx.try_recv().unwrap(), "agent:x");
        let snap = s.snapshot("agent:x", Some("p1"));
        assert_eq!(snap["target"], json!({ "kind": "agent", "agentId": "x" }));
        let p = snap["participants"].as_array().unwrap();
        assert_eq!(p[0]["deviceName"], "Amy");
        assert_eq!(p[0]["activity"], "typing");
        assert_eq!(p[1]["isSelf"], true);

        // A re-report that changes nothing wakes nobody.
        while rx.try_recv().is_ok() {}
        s.report(&a, "agent:x", "viewing");
        assert!(rx.try_recv().is_err());

        s.note_activity(&a, "agent:x", "sending");
        assert_eq!(
            s.snapshot("agent:x", None)["participants"][1]["activity"],
            "sending"
        );
        CLOCK.fetch_add(DERIVED_ACTIVITY_MS, Ordering::SeqCst);
        assert_eq!(
            s.snapshot("agent:x", None)["participants"][1]["activity"],
            "viewing"
        );

        s.report(&b, "agent:x", "left");
        assert_eq!(
            s.snapshot("agent:x", None)["participants"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        CLOCK.fetch_add(ENTRY_TTL_MS, Ordering::SeqCst);
        assert!(s.snapshot("agent:x", None)["participants"]
            .as_array()
            .unwrap()
            .is_empty());

        s.report(&a, "terminal:t", "idle");
        while rx.try_recv().is_ok() {}
        s.leave_all("p1");
        assert_eq!(rx.try_recv().unwrap(), "terminal:t");
    }

    #[test]
    fn lists_connections_self_first_with_targets() {
        let s = Service::new(clock);
        let (a, b) = (who("p1", "Old"), who("p2", "Me"));
        let owner = ConnMeta {
            role: Some("owner".into()),
            app_version: Some("1.2.3".into()),
        };
        s.connected(&a, true, owner);
        CLOCK.fetch_add(1, Ordering::SeqCst);
        s.connected(&b, false, ConnMeta::default());
        s.report(&a, "agent:x", "viewing");
        s.renamed("p2", "Renamed");
        let rows = s.list_connections("p2");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["participantId"], "p2");
        assert_eq!(rows[0]["isSelf"], true);
        assert_eq!(rows[0]["deviceName"], "Renamed");
        assert_eq!(rows[0]["role"], Value::Null);
        assert_eq!(rows[0]["clientKey"], "");
        assert_eq!(rows[1]["role"], "owner");
        assert_eq!(rows[1]["appVersion"], "1.2.3");
        assert_eq!(rows[1]["paired"], true);
        assert_eq!(
            rows[1]["targets"],
            json!([{ "kind": "agent", "agentId": "x" }])
        );
        assert_eq!(
            rows[1].as_object().unwrap().keys().count(),
            11,
            "every ConnectedClient field"
        );
        s.disconnected("p1");
        assert_eq!(s.list_connections("p2").len(), 1);
    }

    #[test]
    fn target_keys_round_trip() {
        let t = json!({ "kind": "terminal", "terminalId": "a:b" });
        let key = target_key(&t).unwrap();
        assert_eq!(key, "terminal:a:b");
        assert_eq!(target_of(&key), t);
        assert!(target_key(&json!({ "kind": "agent", "agentId": "" })).is_none());
        assert_eq!(clean_name(" a\u{7}b\n "), "ab");
    }
}
