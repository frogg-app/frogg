//! The audit trail (user-profiles plan, phase 3): an append-only table with a hash
//! chain (`prev_hash` → `hash`). Owners can list it; nothing edits it.
//!
//! Recorded: user/identifier changes (phase 2), level grants, and the launch / approve /
//! merge requests every connection sends ([`observe_session`]).

use rusqlite::params;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::store::now_ms;
use super::IdentityStore;

const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, PartialEq)]
pub struct AuditEvent {
    pub seq: i64,
    pub at: i64,
    pub user_id: Option<String>,
    pub device_id: Option<String>,
    pub action: String,
    pub target: Option<String>,
    pub detail: Value,
    pub prev_hash: String,
    pub hash: String,
}

fn link_hash(
    prev: &str,
    at: i64,
    user: Option<&str>,
    device: Option<&str>,
    action: &str,
    target: Option<&str>,
    detail: &str,
) -> String {
    let mut h = Sha256::new();
    for part in [
        prev,
        &at.to_string(),
        user.unwrap_or(""),
        device.unwrap_or(""),
        action,
        target.unwrap_or(""),
        detail,
    ] {
        h.update(part.as_bytes());
        h.update([0u8]);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Creates the table, or brings a phase-2 one (no chain columns) up to date.
fn ensure(conn: &rusqlite::Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS audit_events (
            seq INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL,
            user_id TEXT, action TEXT NOT NULL, detail TEXT NOT NULL)",
    );
    for col in [
        "device_id TEXT",
        "target TEXT",
        "prev_hash TEXT",
        "hash TEXT",
    ] {
        // Fails harmlessly when the column is already there.
        let _ = conn.execute_batch(&format!("ALTER TABLE audit_events ADD COLUMN {col}"));
    }
}

impl IdentityStore {
    /// Appends one event to the chain.
    pub fn append_audit(
        &self,
        user_id: Option<&str>,
        device_id: Option<&str>,
        action: &str,
        target: Option<&str>,
        detail: Value,
    ) {
        let mut conn = self.conn();
        ensure(&conn);
        let Ok(tx) = conn.transaction() else {
            return;
        };
        let prev: String = tx
            .query_row(
                "SELECT hash FROM audit_events WHERE hash IS NOT NULL ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| GENESIS.to_string());
        let at = now_ms();
        let detail = detail.to_string();
        let hash = link_hash(&prev, at, user_id, device_id, action, target, &detail);
        let _ = tx.execute(
            "INSERT INTO audit_events(at, user_id, device_id, action, target, detail, prev_hash, hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![at, user_id, device_id, action, target, detail, prev, hash],
        );
        let _ = tx.commit();
    }

    /// Newest first, at most `limit`, optionally before `before_seq`.
    pub fn audit_list(&self, limit: usize, before_seq: Option<i64>) -> Vec<AuditEvent> {
        let conn = self.conn();
        ensure(&conn);
        let Ok(mut stmt) = conn.prepare(
            "SELECT seq, at, user_id, device_id, action, target, detail,
                    COALESCE(prev_hash, ''), COALESCE(hash, '')
             FROM audit_events WHERE seq < ?1 ORDER BY seq DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![before_seq.unwrap_or(i64::MAX), limit as i64], |r| {
            let detail: String = r.get(6)?;
            Ok(AuditEvent {
                seq: r.get(0)?,
                at: r.get(1)?,
                user_id: r.get(2)?,
                device_id: r.get(3)?,
                action: r.get(4)?,
                target: r.get(5)?,
                detail: serde_json::from_str(&detail).unwrap_or(Value::Null),
                prev_hash: r.get(7)?,
                hash: r.get(8)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    /// Re-hashes the chained part of the log; false if any link was altered.
    pub fn audit_chain_ok(&self) -> bool {
        let conn = self.conn();
        ensure(&conn);
        let Ok(mut stmt) = conn.prepare(
            "SELECT at, user_id, device_id, action, target, detail, prev_hash, hash
             FROM audit_events WHERE hash IS NOT NULL ORDER BY seq",
        ) else {
            return false;
        };
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
            ))
        });
        let Ok(rows) = rows else {
            return false;
        };
        let mut expected_prev = GENESIS.to_string();
        for row in rows {
            let Ok((at, user, device, action, target, detail, prev, hash)) = row else {
                return false;
            };
            if prev != expected_prev
                || hash
                    != link_hash(
                        &prev,
                        at,
                        user.as_deref(),
                        device.as_deref(),
                        &action,
                        target.as_deref(),
                        &detail,
                    )
            {
                return false;
            }
            expected_prev = hash;
        }
        true
    }
}

pub fn to_wire(store: &IdentityStore, e: &AuditEvent) -> Value {
    json!({
        "seq": e.seq, "at": e.at, "userId": e.user_id,
        "userName": e.user_id.as_deref().and_then(|u| store.user(u)).map(|u| u.display_name),
        "deviceId": e.device_id,
        "deviceName": e.device_id.as_deref().and_then(|d| store.device(d)).map(|d| d.device_name),
        "action": e.action, "target": e.target, "detail": e.detail, "hash": e.hash,
    })
}

/// The audited session requests: `(action, target, detail)` for launch / approve / merge.
pub fn classify(message: &Value) -> Option<(&'static str, Option<String>, Value)> {
    let s = |k: &str| message.get(k).and_then(Value::as_str).map(str::to_string);
    match message.get("type")?.as_str()? {
        "create_agent_request" => {
            let config = message.get("config").cloned().unwrap_or(Value::Null);
            let c = |k: &str| config.get(k).and_then(Value::as_str);
            Some((
                "agent.launch",
                s("workspaceId").or_else(|| c("cwd").map(str::to_string)),
                json!({ "provider": c("provider"), "cwd": c("cwd"), "model": c("model"),
                        "worktree": s("worktreeName") }),
            ))
        }
        "agent_permission_response" => {
            let response = message.get("response").cloned().unwrap_or(Value::Null);
            let behavior = response
                .get("behavior")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            Some((
                "agent.approve",
                s("agentId"),
                json!({ "permissionRequestId": s("requestId"), "behavior": behavior }),
            ))
        }
        "checkout_merge_request" | "checkout_merge_from_base_request" => Some((
            if message["type"] == "checkout_merge_request" {
                "checkout.merge"
            } else {
                "checkout.merge_from_base"
            },
            s("cwd"),
            json!({ "strategy": s("strategy"), "baseRef": s("baseRef") }),
        )),
        _ => None,
    }
}

/// Records an audited request a connection sent (after admission). Cheap for anything
/// else: the raw text is checked before it is parsed.
pub fn observe_session(home: &std::path::Path, device_id: Option<&str>, raw: &str) {
    if !(raw.contains("create_agent_request")
        || raw.contains("agent_permission_response")
        || raw.contains("checkout_merge"))
    {
        return;
    }
    let Ok(message) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    let Some((action, target, detail)) = classify(&message) else {
        return;
    };
    let Some(store) = IdentityStore::shared(home) else {
        return;
    };
    let user = device_id
        .and_then(|d| store.device(d))
        .and_then(|d| d.user_id);
    store.append_audit(
        user.as_deref(),
        device_id,
        action,
        target.as_deref(),
        detail,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_links_and_detects_tampering() {
        let store = IdentityStore::open_in_memory().unwrap();
        store.audit(None, "user.created", json!({ "deviceId": "crd_a" }));
        store.append_audit(
            Some("usr_1"),
            Some("crd_a"),
            "agent.launch",
            Some("/x"),
            json!({}),
        );
        store.append_audit(None, Some("crd_b"), "checkout.merge", Some("/x"), json!({}));
        let events = store.audit_list(10, None);
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].action, "checkout.merge");
        assert_eq!(events[0].prev_hash, events[1].hash);
        assert_eq!(events[2].prev_hash, GENESIS);
        assert!(store.audit_chain_ok());
        store
            .conn()
            .execute("UPDATE audit_events SET target = '/y' WHERE seq = 2", [])
            .unwrap();
        assert!(!store.audit_chain_ok());
    }

    #[test]
    fn classifies_launch_approve_merge() {
        let launch = json!({ "type": "create_agent_request", "requestId": "r",
            "config": { "provider": "claude", "cwd": "/repo" } });
        assert_eq!(classify(&launch).unwrap().0, "agent.launch");
        assert_eq!(classify(&launch).unwrap().1.as_deref(), Some("/repo"));
        let approve = json!({ "type": "agent_permission_response", "agentId": "a1",
            "requestId": "p", "response": { "behavior": "allow" } });
        let (action, target, detail) = classify(&approve).unwrap();
        assert_eq!((action, target.as_deref()), ("agent.approve", Some("a1")));
        assert_eq!(detail["behavior"], "allow");
        let merge = json!({ "type": "checkout_merge_request", "cwd": "/r", "requestId": "m" });
        assert_eq!(classify(&merge).unwrap().0, "checkout.merge");
        assert!(classify(&json!({ "type": "ping" })).is_none());
    }
}
