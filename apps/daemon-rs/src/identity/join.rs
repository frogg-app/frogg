//! One person, several devices: `device.request_join` / `device.approve_join` /
//! `device.deny_join`, and `device.separate` for a device set up from another one's backup.
//!
//! A device asks to join a person's profile. An owner device answers, or any device already in
//! that profile; proving an email address is not enough, since a mailbox can be shared or
//! lost. Joining changes who the device belongs to and never its level.
//!
//! What the device booked before comes along. A profile it was the last device of goes with
//! it: spend and mentions move over, its identifiers and quota end ([`IdentityStore::join_user`]).
//!
//! A backup carries its host's credential, so a restored device arrives as the device the
//! backup was made on. `device.separate` gives it a credential of its own at the same level and
//! in the same profile. The two can then be told apart, revoked apart, and each has its own
//! signing key.

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use super::store::now_ms;
use super::IdentityStore;
use crate::auth::Role;
use crate::device_rpc::{events, Ctx, DeviceEvent};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS join_requests (
    device_id    TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    requested_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS owner_moves (
    from_owner TEXT PRIMARY KEY,
    to_owner   TEXT NOT NULL
);
";

/// `pairedVia` of a separated device. Older clients refuse a device list with a value they do
/// not know, so it has none of its own; the audit trail says where the device came from.
const VIA: &str = "code";

pub fn claims(kind: &str) -> bool {
    matches!(
        kind,
        "device.request_join.request"
            | "device.approve_join.request"
            | "device.deny_join.request"
            | "device.separate.request"
    )
}

/// Books what `from` spent to `to`, and what sessions still attribute to it from now on.
fn move_usage(tx: &rusqlite::Transaction, from: &str, to: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO usage_ledger(owner, shared, provider, account, month,
                                  input_tokens, output_tokens, cost_usd, turns, unpriced_tokens)
         SELECT ?2, shared, provider, account, month,
                input_tokens, output_tokens, cost_usd, turns, unpriced_tokens
         FROM usage_ledger WHERE owner = ?1
         ON CONFLICT(owner, shared, provider, account, month) DO UPDATE SET
            input_tokens = input_tokens + excluded.input_tokens,
            output_tokens = output_tokens + excluded.output_tokens,
            cost_usd = cost_usd + excluded.cost_usd,
            turns = turns + excluded.turns,
            unpriced_tokens = unpriced_tokens + excluded.unpriced_tokens",
        [from, to],
    )?;
    tx.execute("DELETE FROM usage_ledger WHERE owner = ?1", [from])?;
    tx.execute(
        "UPDATE owner_moves SET to_owner = ?2 WHERE to_owner = ?1",
        [from, to],
    )?;
    tx.execute("DELETE FROM owner_moves WHERE from_owner = ?1", [to])?;
    tx.execute(
        "INSERT INTO owner_moves(from_owner, to_owner) VALUES (?1, ?2)
         ON CONFLICT(from_owner) DO UPDATE SET to_owner = excluded.to_owner",
        [from, to],
    )?;
    Ok(())
}

impl IdentityStore {
    /// Puts a device in a person's profile, with what it booked on its own. When it was the last
    /// device of another profile, that profile's spend and mentions follow and the profile goes.
    pub fn join_user(&self, device_id: &str, user_id: &str) -> rusqlite::Result<()> {
        let previous = self.device(device_id).and_then(|d| d.user_id);
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        move_usage(&tx, &format!("device:{device_id}"), user_id)?;
        tx.execute(
            "UPDATE devices SET user_id = ?2 WHERE id = ?1",
            [device_id, user_id],
        )?;
        tx.execute(
            "DELETE FROM join_requests WHERE device_id = ?1",
            [device_id],
        )?;
        if let Some(old) = previous.filter(|p| p != user_id) {
            let left: i64 = tx.query_row(
                "SELECT COUNT(*) FROM devices WHERE user_id = ?1 AND revoked_at IS NULL",
                [&old],
                |r| r.get(0),
            )?;
            if left == 0 {
                move_usage(&tx, &old, user_id)?;
                for column in ["user_id", "from_user"] {
                    tx.execute(
                        &format!("UPDATE mentions SET {column} = ?2 WHERE {column} = ?1"),
                        [old.as_str(), user_id],
                    )?;
                }
                tx.execute("DELETE FROM users WHERE id = ?1", [&old])?;
            }
        }
        tx.commit()
    }

    /// Who `owner` is now: sessions keep the owner of their last message, which may since have
    /// joined a profile.
    pub fn current_owner(&self, owner: &str) -> String {
        self.conn()
            .query_row(
                "SELECT to_owner FROM owner_moves WHERE from_owner = ?1",
                [owner],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| owner.to_owned())
    }

    /// The profile a device asks to join, and since when.
    pub fn join_request(&self, device_id: &str) -> Option<(String, i64)> {
        self.conn()
            .query_row(
                "SELECT user_id, requested_at FROM join_requests WHERE device_id = ?1",
                [device_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    }

    fn set_join_request(&self, device_id: &str, user_id: Option<&str>) -> rusqlite::Result<()> {
        let conn = self.conn();
        match user_id {
            Some(user) => conn.execute(
                "INSERT INTO join_requests(device_id, user_id, requested_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(device_id) DO UPDATE SET user_id = excluded.user_id,
                    requested_at = excluded.requested_at",
                params![device_id, user, now_ms()],
            ),
            None => conn.execute(
                "DELETE FROM join_requests WHERE device_id = ?1",
                [device_id],
            ),
        }
        .map(|_| ())
    }
}

struct Caller {
    id: Option<String>,
    level: Role,
    user_id: Option<String>,
}

impl Caller {
    /// Whether this caller may answer a request to join `user`.
    fn answers_for(&self, user: &str) -> bool {
        self.level == Role::Owner || self.user_id.as_deref() == Some(user)
    }
}

fn changed(device_id: &str, users: &[Option<&str>]) {
    let _ = events().send(DeviceEvent::Changed(device_id.to_string()));
    for user in users.iter().flatten() {
        let _ = events().send(DeviceEvent::Profile(user.to_string()));
    }
}

/// Joins `device_id` to `user` and records who allowed it.
fn join(store: &IdentityStore, caller: &Caller, device: &str, user: &str) -> Result<Value, String> {
    let previous = store.device(device).and_then(|d| d.user_id);
    store.join_user(device, user).map_err(|e| e.to_string())?;
    store.append_audit(
        caller.user_id.as_deref(),
        caller.id.as_deref(),
        "device.joined",
        Some(device),
        json!({ "userId": user, "previousUserId": previous }),
    );
    changed(device, &[Some(user), previous.as_deref()]);
    Ok(json!({ "deviceId": device, "userId": user }))
}

/// `device.separate`: a credential of its own for a device using a copied one. Null when it has
/// its own already.
fn separate(
    ctx: &Ctx,
    store: &IdentityStore,
    caller: &Caller,
    message: &Value,
) -> Result<Value, String> {
    let none = json!({ "credential": Value::Null });
    let id = caller
        .id
        .as_deref()
        .ok_or("This connection is not bound to a paired device")?;
    let original = store
        .device(id)
        .filter(|d| d.revoked_at.is_none())
        .ok_or("Unknown device")?;
    let field = |k: &str| message.get(k).and_then(Value::as_str).unwrap_or("").trim();
    let key = super::rpc::parse_key(field("signPublicKey"))
        .ok_or("This device has no signing key to tell it apart by")?;
    // A password or the local token is not one device's credential.
    if matches!(original.paired_via.as_deref(), Some("password" | "local"))
        || original.sign_pubkey == Some(key)
    {
        return Ok(none);
    }
    let devices = ctx
        .devices
        .ok_or("Device access is not available on this daemon")?;
    devices.writable()?;
    let name = match field("deviceName") {
        "" => original.device_name.as_str(),
        name => name,
    };
    let minted = devices
        .mint(name, caller.level.as_legacy(), VIA)
        .ok_or("The new credential could not be saved")?;
    let new_id = minted["credentialId"].as_str().unwrap_or_default();
    store.sync_file(ctx.home).map_err(|e| e.to_string())?;
    store.register_key(new_id, key);
    if let Some(user) = &original.user_id {
        store.join_user(new_id, user).map_err(|e| e.to_string())?;
    }
    store.append_audit(
        caller.user_id.as_deref(),
        Some(id),
        "device.separated",
        Some(new_id),
        json!({ "level": caller.level.as_wire() }),
    );
    changed(new_id, &[original.user_id.as_deref()]);
    Ok(
        json!({ "credential": minted["credential"], "deviceId": new_id,
        "level": caller.level.as_wire() }),
    )
}

/// Answers one of these requests, or `None` when it is not one.
pub fn handle(ctx: &Ctx, store: &IdentityStore, message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    if !claims(kind) {
        return None;
    }
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    if let Err(error) = store.sync_file(ctx.home) {
        tracing::warn!(%error, "identity sync failed");
    }
    let id = ctx.caller.map(str::to_string);
    let caller = Caller {
        level: Role::parse(&ctx.caller_role()).unwrap_or(Role::Viewer),
        user_id: id
            .as_deref()
            .and_then(|i| store.device(i))
            .and_then(|d| d.user_id),
        id,
    };
    let field = |k: &str| message.get(k).and_then(Value::as_str).unwrap_or("");
    let result: Result<Value, String> = (|| match kind {
        "device.request_join.request" => {
            let me = caller
                .id
                .as_deref()
                .ok_or("This connection is not bound to a paired device")?;
            let user = field("userId");
            if user.is_empty() {
                store
                    .set_join_request(me, None)
                    .map_err(|e| e.to_string())?;
                changed(me, &[]);
                return Ok(json!({ "requested": Value::Null, "joined": false }));
            }
            store.user(user).ok_or("No such person on this host")?;
            if caller.user_id.as_deref() == Some(user) {
                return Err("This device is already in that profile".into());
            }
            // An owner device is one of those who may allow it.
            if caller.level == Role::Owner {
                join(store, &caller, me, user)?;
                return Ok(json!({ "requested": Value::Null, "joined": true }));
            }
            store
                .set_join_request(me, Some(user))
                .map_err(|e| e.to_string())?;
            store.append_audit(
                caller.user_id.as_deref(),
                Some(me),
                "device.join_requested",
                Some(me),
                json!({ "userId": user }),
            );
            changed(me, &[]);
            Ok(json!({ "requested": user, "joined": false }))
        }
        "device.approve_join.request" | "device.deny_join.request" => {
            let target = store
                .device(field("deviceId"))
                .filter(|d| d.revoked_at.is_none())
                .ok_or("Unknown device")?;
            let (user, _) = store
                .join_request(&target.id)
                .ok_or("That device no longer asks to join")?;
            if !caller.answers_for(&user) {
                return Err("Only an owner or a device already in that profile can answer".into());
            }
            if kind == "device.deny_join.request" {
                store
                    .set_join_request(&target.id, None)
                    .map_err(|e| e.to_string())?;
                changed(&target.id, &[]);
                return Ok(json!({ "deviceId": target.id }));
            }
            // The device may have asked for someone else since the answerer looked.
            if field("userId") != user {
                return Err("The request changed; look at it again".into());
            }
            join(store, &caller, &target.id, &user)
        }
        "device.separate.request" => separate(ctx, store, &caller, message),
        _ => Err("Unknown request".into()),
    })();
    let mut payload = match result {
        Ok(mut p) => {
            p["error"] = Value::Null;
            p
        }
        Err(error) => json!({ "error": error }),
    };
    payload["requestId"] = request_id;
    Some(json!({ "type": crate::device_rpc::response_kind(kind), "payload": payload }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AuthConfig;
    use crate::device_store::Devices;
    use base64::Engine;
    use std::path::{Path, PathBuf};

    fn home(creds: &[(&str, &str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-join-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let creds: Vec<Value> = creds
            .iter()
            .map(|(id, role, via)| json!({ "id": id, "sha256": format!("{id}aa"), "createdAt": "t", "name": id, "role": role, "pairedVia": via }))
            .collect();
        let file = json!({ "version": 2, "claimedAt": "t", "principals": [
            { "id": "prn_1", "label": "l", "createdAt": "t", "permissions": [], "credentials": creds }
        ]});
        std::fs::write(dir.join("principals.json"), file.to_string()).unwrap();
        dir
    }

    fn run(home: &Path, store: &IdentityStore, caller: &str, message: Value) -> Value {
        let devices = Devices::new(home, "srv_t", "host", "127.0.0.1:0");
        let auth = AuthConfig::default();
        let ctx = Ctx {
            devices: Some(&devices),
            home,
            auth: &auth,
            caller: Some(caller),
            role: Role::Viewer,
        };
        let answer = handle(&ctx, store, &message).unwrap();
        let kind = message["type"].as_str().unwrap();
        assert_eq!(answer["type"], crate::device_rpc::response_kind(kind));
        answer["payload"].clone()
    }

    fn ask(user: &str) -> Value {
        json!({ "type": "device.request_join.request", "userId": user })
    }

    fn approve(device: &str, user: &str) -> Value {
        json!({ "type": "device.approve_join.request", "deviceId": device, "userId": user })
    }

    fn key(seed: u8) -> String {
        let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
        base64::engine::general_purpose::STANDARD.encode(key.verifying_key().to_bytes())
    }

    #[test]
    fn the_owner_or_the_persons_own_device_lets_one_in() {
        let home = home(&[
            ("crd_o", "owner", "code"),
            ("crd_a", "viewer", "code"),
            ("crd_b", "operator", "code"),
            ("crd_c", "viewer", "code"),
            ("crd_d", "viewer", "code"),
        ]);
        let store = IdentityStore::open(&home).unwrap();
        let ada = store.create_user("Ada").unwrap().id;
        let bob = store.create_user("Bob").unwrap().id;
        store.assign("crd_a", Some(&ada));
        store.assign("crd_b", Some(&bob));

        assert_eq!(run(&home, &store, "crd_c", ask(&ada))["requested"], ada);
        // Neither the device itself nor somebody else's.
        for caller in ["crd_c", "crd_b", "crd_d"] {
            let p = run(&home, &store, caller, approve("crd_c", &ada));
            assert!(
                p["error"].as_str().unwrap().contains("Only an owner"),
                "{p}"
            );
        }
        assert_eq!(store.device("crd_c").unwrap().user_id, None);
        // Not for another person than was asked for.
        let p = run(&home, &store, "crd_o", approve("crd_c", &bob));
        assert!(p["error"].as_str().unwrap().contains("changed"), "{p}");

        let p = run(&home, &store, "crd_a", approve("crd_c", &ada));
        assert_eq!(p["error"], Value::Null, "{p}");
        let joined = store.device("crd_c").unwrap();
        assert_eq!(joined.user_id.as_deref(), Some(ada.as_str()));
        assert_eq!(joined.level, Role::Viewer, "joining raises nobody");
        assert!(store.join_request("crd_c").is_none());
        // Answered once.
        let p = run(&home, &store, "crd_a", approve("crd_c", &ada));
        assert!(p["error"].as_str().unwrap().contains("no longer"), "{p}");

        run(&home, &store, "crd_d", ask(&bob));
        let p = run(&home, &store, "crd_o", approve("crd_d", &bob));
        assert_eq!(p["userId"], bob, "{p}");
        // An owner device needs nobody else.
        let p = run(&home, &store, "crd_o", ask(&ada));
        assert_eq!(p["joined"], true, "{p}");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn a_request_can_be_denied_or_withdrawn() {
        let home = home(&[("crd_a", "viewer", "code"), ("crd_c", "viewer", "code")]);
        let store = IdentityStore::open(&home).unwrap();
        let ada = store.create_user("Ada").unwrap().id;
        store.assign("crd_a", Some(&ada));
        let deny = json!({ "type": "device.deny_join.request", "deviceId": "crd_c" });
        run(&home, &store, "crd_c", ask(&ada));
        assert_eq!(run(&home, &store, "crd_a", deny)["error"], Value::Null);
        assert!(store.join_request("crd_c").is_none());
        run(&home, &store, "crd_c", ask(&ada));
        run(&home, &store, "crd_c", ask(""));
        assert!(store.join_request("crd_c").is_none());
        let p = run(&home, &store, "crd_c", ask("usr_nobody"));
        assert!(p["error"].as_str().unwrap().contains("No such person"));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn spend_and_mentions_follow_the_last_device_of_a_profile() {
        let home = home(&[
            ("crd_a", "viewer", "code"),
            ("crd_b", "viewer", "code"),
            ("crd_c", "viewer", "code"),
        ]);
        let store = IdentityStore::open(&home).unwrap();
        let now = now_ms();
        let cost = json!({ "inputTokens": 10, "totalCostUsd": 2.0 });
        let ada = store.create_user("Ada").unwrap().id;
        let old = store.create_user("Ada's phone").unwrap().id;
        store.assign("crd_a", Some(&ada));
        store.assign("crd_b", Some(&old));
        store.assign("crd_c", Some(&old));
        for owner in [ada.as_str(), old.as_str(), "device:crd_b"] {
            store.record_usage(owner, false, "claude", "default", &cost, now);
        }
        store
            .conn()
            .execute(
                "INSERT INTO mentions(id, user_id, kind, created_at) VALUES ('m', ?1, 'mention', 1)",
                [&old],
            )
            .unwrap();

        // Another device keeps the old profile.
        store.join_user("crd_b", &ada).unwrap();
        assert_eq!(store.month_spend(&ada, now), 4.0);
        assert_eq!(store.month_spend(&old, now), 2.0);
        assert_eq!(store.current_owner("device:crd_b"), ada);

        store.join_user("crd_c", &ada).unwrap();
        assert_eq!(store.month_spend(&ada, now), 6.0);
        assert!(store.user(&old).is_none());
        assert_eq!(store.current_owner(&old), ada);
        let held: String = store
            .conn()
            .query_row("SELECT user_id FROM mentions WHERE id = 'm'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(held, ada);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn a_restored_device_gets_its_own_credential_once() {
        let home = home(&[
            ("crd_a", "operator", "code"),
            ("crd_p", "owner", "password"),
        ]);
        let store = IdentityStore::open(&home).unwrap();
        let ada = store.create_user("Ada").unwrap().id;
        store.assign("crd_a", Some(&ada));
        super::super::rpc::parse_key(&key(1)).map(|k| store.register_key("crd_a", k));
        let separate = |seed: u8| json!({ "type": "device.separate.request", "deviceName": "New phone", "signPublicKey": key(seed) });

        // The device the credential was made for keeps it.
        let p = run(&home, &store, "crd_a", separate(1));
        assert_eq!(
            (&p["credential"], &p["error"]),
            (&Value::Null, &Value::Null)
        );
        // A password is nobody's own.
        let p = run(&home, &store, "crd_p", separate(2));
        assert_eq!(p["credential"], Value::Null, "{p}");

        let p = run(&home, &store, "crd_a", separate(2));
        let devices = Devices::new(&home, "srv_t", "host", "127.0.0.1:0");
        let new = devices
            .find_by_token(p["credential"].as_str().unwrap())
            .unwrap();
        assert_ne!(new.id, "crd_a");
        let record = store.device(&new.id).unwrap();
        assert_eq!(record.level, Role::Developer);
        assert_eq!(record.user_id.as_deref(), Some(ada.as_str()));
        assert_eq!(record.device_name, "New phone");
        assert!(record.sign_pubkey.is_some());
        assert_ne!(
            record.sign_pubkey,
            store.device("crd_a").unwrap().sign_pubkey
        );
        // Revoking the old one leaves the new one.
        assert!(devices.revoke("crd_a"));
        assert!(devices.credential(&new.id).is_some());
        // With its own key it is not a copy any more.
        let p = run(&home, &store, &new.id, separate(2));
        assert_eq!(p["credential"], Value::Null, "{p}");
        std::fs::remove_dir_all(&home).ok();
    }
}
