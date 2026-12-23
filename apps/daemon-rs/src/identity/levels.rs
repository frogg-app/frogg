//! `device.request_raise` / `device.raise` (user-profiles plan, phase 3).
//!
//! A device asks for a higher level; another device signs a grant with its Ed25519
//! key. The daemon checks:
//! - the signer is the calling device and holds a registered key (a bare token is not
//!   enough), and is not the target (no device raises itself);
//! - signer and target share a user, unless the signer is an owner (owner is absolute);
//! - the granted level is at most the signer's, and above the target's current level;
//! - the grant names the target's current key epoch and has not expired (at most
//!   [`GRANT_MAX_TTL_MS`] ahead), and each signature is used once.
//!
//! Grants are signed over [`grant_message`]; the client builds the same bytes.

use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use super::store::now_ms;
use super::IdentityStore;
use crate::auth::Role;
use crate::device_rpc::{events, Ctx, DeviceEvent};

/// How far ahead a grant may expire.
pub const GRANT_MAX_TTL_MS: i64 = 10 * 60 * 1000;

pub fn claims(kind: &str) -> bool {
    matches!(
        kind,
        "device.request_raise.request" | "device.raise.request" | "device.deny_raise.request"
    )
}

/// The exact bytes a grant signs.
pub fn grant_message(
    target: &str,
    level: &str,
    key_epoch: u32,
    expires_at: i64,
    signer: &str,
) -> String {
    format!("frogg.grant.v1\n{target}\n{level}\n{key_epoch}\n{expires_at}\n{signer}")
}

impl IdentityStore {
    pub fn raise_request(&self, device_id: &str) -> Option<(Role, i64)> {
        self.conn()
            .query_row(
                "SELECT level, requested_at FROM raise_requests WHERE device_id = ?1",
                [device_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|(l, at)| Role::parse(&l).map(|l| (l, at)))
    }

    pub fn set_raise_request(&self, device_id: &str, level: Option<Role>) {
        let conn = self.conn();
        let _ = match level {
            Some(l) => conn.execute(
                "INSERT INTO raise_requests(device_id, level, requested_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(device_id) DO UPDATE SET level = excluded.level,
                    requested_at = excluded.requested_at",
                params![device_id, l.as_wire(), now_ms()],
            ),
            None => conn.execute(
                "DELETE FROM raise_requests WHERE device_id = ?1",
                [device_id],
            ),
        };
    }

    /// Marks a grant signature used; false when it was already.
    fn spend_grant(&self, signature: &str) -> bool {
        let conn = self.conn();
        let _ = conn.execute(
            "DELETE FROM grant_nonces WHERE used_at < ?1",
            [now_ms() - 2 * GRANT_MAX_TTL_MS],
        );
        conn.execute(
            "INSERT OR IGNORE INTO grant_nonces(signature, used_at) VALUES (?1, ?2)",
            params![signature, now_ms()],
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    }
}

struct Caller {
    id: Option<String>,
    level: Role,
    user_id: Option<String>,
}

fn changed(device_id: &str) {
    let _ = events().send(DeviceEvent::Changed(device_id.to_string()));
}

/// Checks a grant and applies it. Pure apart from the store and `ctx.devices`.
fn raise(
    ctx: &Ctx,
    store: &IdentityStore,
    caller: &Caller,
    message: &Value,
) -> Result<Value, String> {
    let field = |k: &str| message.get(k).and_then(Value::as_str).unwrap_or("");
    let signer_id = caller
        .id
        .as_deref()
        .ok_or("Only a paired device can sign a grant")?;
    let signer = store
        .device(signer_id)
        .filter(|d| d.revoked_at.is_none())
        .ok_or("Unknown device")?;
    let key = signer
        .sign_pubkey
        .ok_or("This device has no signing key registered yet; reconnect and try again")?;
    let target_id = field("deviceId");
    if target_id == signer_id {
        return Err("A device cannot raise itself".into());
    }
    let target = store
        .device(target_id)
        .filter(|d| d.revoked_at.is_none())
        .ok_or("Unknown device")?;
    let level = Role::parse(field("level")).ok_or("Invalid level")?;
    if caller.level != Role::Owner && (caller.user_id.is_none() || caller.user_id != target.user_id)
    {
        return Err("You can only raise your own devices".into());
    }
    if level > caller.level {
        return Err("A device cannot grant more than it holds".into());
    }
    if level <= target.level {
        return Err("That device already has this level or higher".into());
    }
    let epoch = message
        .get("keyEpoch")
        .and_then(Value::as_u64)
        .ok_or("Missing keyEpoch")? as u32;
    if epoch != target.key_epoch {
        return Err("The grant is for an older key; refresh and sign again".into());
    }
    let expires_at = message
        .get("expiresAt")
        .and_then(Value::as_i64)
        .ok_or("Missing expiresAt")?;
    let now = now_ms();
    if expires_at <= now || expires_at > now + GRANT_MAX_TTL_MS {
        return Err("The grant has expired; sign again".into());
    }
    let sig_b64 = field("signature");
    let sig = base64::engine::general_purpose::STANDARD
        .decode(sig_b64.trim())
        .ok()
        .and_then(|s| <[u8; 64]>::try_from(s.as_slice()).ok())
        .map(|s| Signature::from_bytes(&s))
        .ok_or("Malformed signature")?;
    let vk = VerifyingKey::from_bytes(&key).map_err(|_| "Bad signing key on record")?;
    let msg = grant_message(target_id, level.as_wire(), epoch, expires_at, signer_id);
    vk.verify(msg.as_bytes(), &sig)
        .map_err(|_| "The grant signature does not verify")?;
    let devices = ctx
        .devices
        .ok_or("Device access is not available on this daemon")?;
    // Before the grant is used up.
    devices.writable()?;
    if !store.spend_grant(sig_b64.trim()) {
        return Err("This grant was already used".into());
    }
    if !devices.set_role(target_id, level.as_legacy()) {
        return Err("Unknown device".into());
    }
    store.set_level(target_id, level);
    store.set_raise_request(target_id, None);
    store.append_audit(
        caller.user_id.as_deref(),
        Some(signer_id),
        "device.raised",
        Some(target_id),
        json!({ "from": target.level.as_wire(), "to": level.as_wire(), "keyEpoch": epoch }),
    );
    let _ = events().send(DeviceEvent::Role(target_id.to_string(), level));
    changed(target_id);
    Ok(json!({ "deviceId": target_id, "level": level.as_wire() }))
}

/// Answers one grant request, or `None` when it is not one.
pub fn handle(ctx: &Ctx, store: &IdentityStore, message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    if !claims(kind) {
        return None;
    }
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    if let Err(error) = store.sync_file(ctx.home) {
        tracing::warn!(%error, "identity sync failed");
    }
    let level = Role::parse(&ctx.caller_role()).unwrap_or(Role::Viewer);
    let id = ctx.caller.map(str::to_string);
    let user_id = id
        .as_deref()
        .and_then(|i| store.device(i))
        .and_then(|d| d.user_id);
    let caller = Caller { id, level, user_id };
    let field = |k: &str| message.get(k).and_then(Value::as_str).unwrap_or("");
    let result: Result<Value, String> = (|| match kind {
        "device.request_raise.request" => {
            let me = caller
                .id
                .as_deref()
                .ok_or("This connection is not bound to a paired device")?;
            let wanted = field("level");
            if wanted.is_empty() {
                store.set_raise_request(me, None);
                changed(me);
                return Ok(json!({ "requested": Value::Null }));
            }
            let wanted = Role::parse(wanted).ok_or("Invalid level")?;
            if wanted <= caller.level {
                return Err("This device already has that level".into());
            }
            store.set_raise_request(me, Some(wanted));
            store.append_audit(
                caller.user_id.as_deref(),
                Some(me),
                "device.raise_requested",
                Some(me),
                json!({ "level": wanted.as_wire() }),
            );
            changed(me);
            Ok(json!({ "requested": wanted.as_wire() }))
        }
        "device.deny_raise.request" => {
            let target = store.device(field("deviceId")).ok_or("Unknown device")?;
            if caller.level != Role::Owner
                && (caller.user_id.is_none() || caller.user_id != target.user_id)
            {
                return Err("You can only answer requests from your own devices".into());
            }
            store.set_raise_request(&target.id, None);
            changed(&target.id);
            Ok(json!({ "deviceId": target.id }))
        }
        "device.raise.request" => raise(ctx, store, &caller, message),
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
    use ed25519_dalek::{Signer, SigningKey};
    use std::path::{Path, PathBuf};

    fn home(creds: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-levels-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let creds: Vec<Value> = creds
            .iter()
            .map(|(id, role)| json!({ "id": id, "sha256": format!("{id}aa"), "createdAt": "t", "name": id, "role": role, "pairedVia": "code" }))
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
            role: crate::auth::Role::Owner,
        };
        handle(&ctx, store, &message).unwrap()["payload"].clone()
    }

    fn grant(key: &SigningKey, target: &str, level: &str, epoch: u32, signer: &str) -> Value {
        let exp = now_ms() + 60_000;
        let sig = key.sign(grant_message(target, level, epoch, exp, signer).as_bytes());
        json!({ "type": "device.raise.request", "deviceId": target, "level": level,
            "keyEpoch": epoch, "expiresAt": exp,
            "signature": base64::engine::general_purpose::STANDARD.encode(sig.to_bytes()) })
    }

    fn keyed(store: &IdentityStore, id: &str, seed: u8) -> SigningKey {
        let key = SigningKey::from_bytes(&[seed; 32]);
        assert!(store.register_key(id, key.verifying_key().to_bytes()));
        key
    }

    #[test]
    fn same_user_developer_raises_viewer_up_to_its_level() {
        let home = home(&[
            ("crd_o", "owner"),
            ("crd_d", "operator"),
            ("crd_v", "viewer"),
        ]);
        let store = IdentityStore::open(&home).unwrap();
        let ada = store.create_user("Ada").unwrap();
        store.assign("crd_d", Some(&ada.id));
        store.assign("crd_v", Some(&ada.id));
        let key = keyed(&store, "crd_d", 7);

        let p = run(
            &home,
            &store,
            "crd_v",
            json!({ "type": "device.request_raise.request", "level": "developer" }),
        );
        assert_eq!(p["requested"], "developer", "{p}");
        assert_eq!(store.raise_request("crd_v").unwrap().0, Role::Developer);

        // Above its own level: refused.
        let p = run(
            &home,
            &store,
            "crd_d",
            grant(&key, "crd_v", "owner", 0, "crd_d"),
        );
        assert_eq!(p["error"], "A device cannot grant more than it holds");
        // Wrong epoch: refused.
        let p = run(
            &home,
            &store,
            "crd_d",
            grant(&key, "crd_v", "developer", 3, "crd_d"),
        );
        assert!(p["error"].as_str().unwrap().contains("older key"));
        // Signed by someone else's key: refused.
        let other = SigningKey::from_bytes(&[9; 32]);
        let p = run(
            &home,
            &store,
            "crd_d",
            grant(&other, "crd_v", "developer", 0, "crd_d"),
        );
        assert_eq!(p["error"], "The grant signature does not verify");

        let ok = grant(&key, "crd_v", "developer", 0, "crd_d");
        let p = run(&home, &store, "crd_d", ok.clone());
        assert_eq!(p["level"], "developer", "{p}");
        assert_eq!(store.device("crd_v").unwrap().level, Role::Developer);
        assert!(store.raise_request("crd_v").is_none());
        assert!(std::fs::read_to_string(home.join("principals.json"))
            .unwrap()
            .contains("operator"));
        assert!(store
            .audit_list(10, None)
            .iter()
            .any(|e| e.action == "device.raised"));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn other_users_and_bare_tokens_cannot_raise_but_owner_can() {
        let home = home(&[
            ("crd_o", "owner"),
            ("crd_d", "operator"),
            ("crd_v", "viewer"),
        ]);
        let store = IdentityStore::open(&home).unwrap();
        let ada = store.create_user("Ada").unwrap();
        let grace = store.create_user("Grace").unwrap();
        store.assign("crd_d", Some(&ada.id));
        store.assign("crd_v", Some(&grace.id));
        // No key registered: refused.
        let k = SigningKey::from_bytes(&[1; 32]);
        let p = run(
            &home,
            &store,
            "crd_d",
            grant(&k, "crd_v", "developer", 0, "crd_d"),
        );
        assert!(p["error"].as_str().unwrap().contains("no signing key"));
        let key = keyed(&store, "crd_d", 1);
        let p = run(
            &home,
            &store,
            "crd_d",
            grant(&key, "crd_v", "developer", 0, "crd_d"),
        );
        assert_eq!(p["error"], "You can only raise your own devices");
        // Self-raise: refused.
        let p = run(
            &home,
            &store,
            "crd_d",
            grant(&key, "crd_d", "owner", 0, "crd_d"),
        );
        assert_eq!(p["error"], "A device cannot raise itself");
        // An owner (unassigned) raises anyone's device.
        let okey = keyed(&store, "crd_o", 2);
        let g = grant(&okey, "crd_v", "owner", 0, "crd_o");
        assert_eq!(run(&home, &store, "crd_o", g.clone())["level"], "owner");
        // Replay is refused even after a level change.
        Devices::new(&home, "srv_t", "host", "127.0.0.1:0").set_role("crd_v", "viewer");
        assert_eq!(
            run(&home, &store, "crd_o", g)["error"],
            "This grant was already used"
        );
        std::fs::remove_dir_all(&home).ok();
    }
}
