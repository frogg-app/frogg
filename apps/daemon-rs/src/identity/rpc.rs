//! `device.list` / `device.revoke` / `device.revoke_all` / `device.set_level`, the
//! phase-1 device RPCs behind `server_info.features.userProfiles`.
//!
//! Levels go out as `viewer | developer | owner`. Rules:
//! - an owner device sees, lowers, raises and revokes any device (owner is absolute);
//! - any device may revoke itself;
//! - a non-owner sees and revokes only its own user's devices at or below its level;
//! - the last owner device can never be lowered or revoked.
//!
//! These do not reach Node: `authz::NATIVE_INBOUND` holds the least role each one needs, and
//! this handler makes the narrower level checks above.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::model::DeviceRecord;
use super::IdentityStore;
use crate::auth::Role;
use crate::device_rpc::{events, is_connected, Ctx, DeviceEvent};

const LAST_OWNER: &str = "This is the last owner device. Promote another device to owner first, or run `reset-claim` on the daemon host.";

pub fn claims(kind: &str) -> bool {
    matches!(
        kind,
        "device.list.request"
            | "device.revoke.request"
            | "device.revoke_all.request"
            | "device.set_level.request"
    )
}

fn fingerprint(key: &[u8; 32]) -> String {
    let digest = Sha256::digest(key);
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("ed25519:{hex}")
}

struct Caller {
    id: Option<String>,
    level: Role,
    user_id: Option<String>,
}

impl Caller {
    fn of(ctx: &Ctx, store: &IdentityStore) -> Self {
        let level = Role::parse(&ctx.caller_role()).unwrap_or(Role::Viewer);
        let id = ctx.caller.map(str::to_string);
        let user_id = id
            .as_deref()
            .and_then(|i| store.device(i))
            .and_then(|d| d.user_id);
        Self { id, level, user_id }
    }

    fn is(&self, device: &DeviceRecord) -> bool {
        self.id.as_deref() == Some(device.id.as_str())
    }

    fn same_user(&self, device: &DeviceRecord) -> bool {
        self.user_id.is_some() && self.user_id == device.user_id
    }

    fn sees(&self, device: &DeviceRecord) -> bool {
        self.level == Role::Owner || self.is(device) || self.same_user(device)
    }

    /// A device that asks to join this caller's profile shows up for the answer.
    fn answers(&self, store: &IdentityStore, device: &DeviceRecord) -> bool {
        self.user_id.is_some()
            && store.join_request(&device.id).map(|(user, _)| user) == self.user_id
    }

    fn may_revoke(&self, device: &DeviceRecord) -> bool {
        self.level == Role::Owner
            || self.is(device)
            || (self.same_user(device) && device.level <= self.level)
    }
}

fn to_wire(store: &IdentityStore, caller: &Caller, d: &DeviceRecord) -> Value {
    let join = store.join_request(&d.id);
    let join_name = join.as_ref().and_then(|(u, _)| store.user(u));
    json!({
        "id": d.id,
        "name": d.device_name,
        "level": d.level.as_wire(),
        "userId": d.user_id,
        "userName": d.user_id.as_deref().and_then(|u| store.user(u)).map(|u| u.display_name),
        "keyEpoch": d.key_epoch,
        "hasKey": d.sign_pubkey.is_some(),
        "keyFingerprint": d.sign_pubkey.as_ref().map(fingerprint),
        "pairedVia": d.paired_via,
        "createdAt": d.created_at,
        "lastSeenAt": d.last_seen_at,
        "current": caller.is(d),
        "connected": is_connected(&d.id),
        "requestedLevel": store.raise_request(&d.id).map(|(l, _)| l.as_wire()),
        "requestedAt": store.raise_request(&d.id).map(|(_, at)| at),
        "joinUserId": join.as_ref().map(|(user, _)| user),
        "joinUserName": join_name.map(|u| u.display_name),
    })
}

/// A base64 Ed25519 public key.
pub(super) fn parse_key(key_b64: &str) -> Option<[u8; 32]> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(key_b64.trim())
        .ok()
        .and_then(|k| <[u8; 32]>::try_from(k.as_slice()).ok())
        .filter(|k| ed25519_dalek::VerifyingKey::from_bytes(k).is_ok())
}

/// Registers a base64 Ed25519 key for `device_id` if it has none yet (pairing body or
/// hello). Anything malformed is ignored: the key is optional.
pub fn register_key_b64(home: &std::path::Path, device_id: &str, key_b64: &str) {
    let Some(key) = parse_key(key_b64) else {
        return;
    };
    let Some(store) = IdentityStore::shared(home) else {
        return;
    };
    if store.device(device_id).is_none() {
        let _ = store.sync_file(home);
    }
    if store.register_key(device_id, key) {
        tracing::info!(device_id, "device signing key registered");
    }
}

/// Answers one `device.*` request, or `None` when it is not one.
pub fn handle(ctx: &Ctx, store: &IdentityStore, message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    if !claims(kind) {
        return None;
    }
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    // Pick up pairings and revokes made through principals.json since the last call.
    if let Err(error) = store.sync_file(ctx.home) {
        tracing::warn!(%error, "identity sync failed");
    }
    let caller = Caller::of(ctx, store);
    let field = |k: &str| message.get(k).and_then(Value::as_str).unwrap_or("");
    let result: Result<Value, String> = match kind {
        "device.list.request" => {
            let devices: Vec<Value> = store
                .devices()
                .iter()
                .filter(|d| caller.sees(d) || caller.answers(store, d))
                .map(|d| to_wire(store, &caller, d))
                .collect();
            Ok(json!({ "devices": devices, "callerLevel": caller.level.as_wire() }))
        }
        "device.revoke.request" => revoke_one(ctx, store, &caller, field("deviceId"))
            .map(|revoked| json!({ "revoked": revoked })),
        "device.revoke_all.request" => {
            let mut revoked = Vec::new();
            for device in store.devices() {
                // The CLI's loopback registration holds no usable secret; leave it.
                if caller.is(&device)
                    || device.paired_via.as_deref() == Some("local")
                    || !caller.may_revoke(&device)
                {
                    continue;
                }
                if let Ok(true) = revoke_one(ctx, store, &caller, &device.id) {
                    revoked.push(device.id);
                }
            }
            Ok(json!({ "revoked": revoked }))
        }
        "device.set_level.request" => (|| {
            let id = field("deviceId");
            let level = Role::parse(field("level")).ok_or("Invalid level")?;
            if caller.level != Role::Owner {
                return Err("Only an owner device can change levels".to_string());
            }
            let devices = ctx
                .devices
                .ok_or("Device access is not available on this daemon")?;
            store
                .device(id)
                .filter(|d| d.revoked_at.is_none())
                .ok_or("Unknown device")?;
            if level != Role::Owner && devices.is_last_owner(id) {
                return Err(LAST_OWNER.into());
            }
            devices.writable()?;
            if !devices.set_role(id, level.as_legacy()) {
                return Err("Unknown device".into());
            }
            store.set_level(id, level);
            let _ = events().send(DeviceEvent::Role(id.to_string(), level));
            Ok(json!({ "deviceId": id, "level": level.as_wire() }))
        })(),
        _ => return None,
    };
    let mut payload = match result {
        Ok(fields) => {
            let mut p = fields;
            p["error"] = Value::Null;
            p
        }
        Err(error) => json!({ "error": error }),
    };
    payload["requestId"] = request_id;
    Some(json!({ "type": crate::device_rpc::response_kind(kind), "payload": payload }))
}

fn revoke_one(ctx: &Ctx, store: &IdentityStore, caller: &Caller, id: &str) -> Result<bool, String> {
    let devices = ctx
        .devices
        .ok_or("Device access is not available on this daemon")?;
    let Some(device) = store.device(id).filter(|d| d.revoked_at.is_none()) else {
        return Ok(false);
    };
    if !caller.may_revoke(&device) {
        return Err("This device cannot revoke that one".into());
    }
    if devices.is_last_owner(id) {
        return Err(LAST_OWNER.into());
    }
    devices.writable()?;
    if !devices.revoke(id) {
        return Ok(false);
    }
    store.revoke(id);
    let _ = events().send(DeviceEvent::Revoked(id.to_string()));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AuthConfig;
    use crate::device_store::Devices;
    use std::path::{Path, PathBuf};

    fn home(creds: &[(&str, &str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-idrpc-{}", uuid::Uuid::new_v4()));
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
            role: crate::auth::Role::Owner,
        };
        handle(&ctx, store, &message).unwrap()["payload"].clone()
    }

    #[test]
    fn list_shows_developer_and_scopes_non_owners() {
        let home = home(&[
            ("crd_o", "owner", "code"),
            ("crd_d", "operator", "code"),
            ("crd_v", "viewer", "code"),
        ]);
        let store = IdentityStore::open(&home).unwrap();
        let p = run(
            &home,
            &store,
            "crd_o",
            json!({ "type": "device.list.request", "requestId": "r" }),
        );
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["requestId"], "r");
        assert_eq!(p["devices"].as_array().unwrap().len(), 3);
        assert_eq!(p["devices"][1]["level"], "developer");
        assert_eq!(p["devices"][1]["userId"], Value::Null);
        assert_eq!(p["devices"][0]["current"], true);

        let p = run(
            &home,
            &store,
            "crd_v",
            json!({ "type": "device.list.request" }),
        );
        assert_eq!(
            p["devices"].as_array().unwrap().len(),
            1,
            "a lone viewer sees itself"
        );

        let user = store.create_user("Ada").unwrap();
        store.assign("crd_v", Some(&user.id));
        store.assign("crd_d", Some(&user.id));
        let p = run(
            &home,
            &store,
            "crd_v",
            json!({ "type": "device.list.request" }),
        );
        assert_eq!(p["devices"].as_array().unwrap().len(), 2);
        assert_eq!(p["devices"][0]["userName"], "Ada");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn revoke_rules() {
        let home = home(&[
            ("crd_o", "owner", "code"),
            ("crd_d", "operator", "code"),
            ("crd_v", "viewer", "code"),
        ]);
        let store = IdentityStore::open(&home).unwrap();
        // A viewer cannot revoke another device…
        let p = run(
            &home,
            &store,
            "crd_v",
            json!({ "type": "device.revoke.request", "deviceId": "crd_d" }),
        );
        assert!(p["error"].is_string());
        // …nor the last owner, even an owner.
        let p = run(
            &home,
            &store,
            "crd_o",
            json!({ "type": "device.revoke.request", "deviceId": "crd_o" }),
        );
        assert_eq!(p["error"], LAST_OWNER);
        // An owner revokes any device; the key epoch moves on.
        let p = run(
            &home,
            &store,
            "crd_o",
            json!({ "type": "device.revoke.request", "deviceId": "crd_d" }),
        );
        assert_eq!(p["revoked"], true);
        assert_eq!(store.device("crd_d").unwrap().key_epoch, 1);
        assert!(!std::fs::read_to_string(home.join("principals.json"))
            .unwrap()
            .contains("crd_d"));
        // A device may revoke itself.
        let p = run(
            &home,
            &store,
            "crd_v",
            json!({ "type": "device.revoke.request", "deviceId": "crd_v" }),
        );
        assert_eq!(p["revoked"], true);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn revoke_all_keeps_caller_and_local() {
        let home = home(&[
            ("crd_o", "owner", "code"),
            ("crd_l", "owner", "local"),
            ("crd_a", "viewer", "code"),
            ("crd_b", "operator", "code"),
        ]);
        let store = IdentityStore::open(&home).unwrap();
        let p = run(
            &home,
            &store,
            "crd_o",
            json!({ "type": "device.revoke_all.request" }),
        );
        assert_eq!(p["revoked"], json!(["crd_a", "crd_b"]));
        let left: Vec<_> = store.devices().into_iter().map(|d| d.id).collect();
        assert_eq!(left, vec!["crd_o", "crd_l"]);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn owner_sets_levels_but_not_below_last_owner() {
        let home = home(&[("crd_o", "owner", "code"), ("crd_d", "operator", "code")]);
        let store = IdentityStore::open(&home).unwrap();
        let p = run(
            &home,
            &store,
            "crd_d",
            json!({ "type": "device.set_level.request", "deviceId": "crd_o", "level": "viewer" }),
        );
        assert!(p["error"].is_string());
        let p = run(
            &home,
            &store,
            "crd_o",
            json!({ "type": "device.set_level.request", "deviceId": "crd_o", "level": "developer" }),
        );
        assert_eq!(p["error"], LAST_OWNER);
        let p = run(
            &home,
            &store,
            "crd_o",
            json!({ "type": "device.set_level.request", "deviceId": "crd_d", "level": "viewer" }),
        );
        assert_eq!(p["level"], "viewer");
        assert_eq!(store.device("crd_d").unwrap().level, Role::Viewer);
        // Stored with the legacy name Node and old apps read.
        let p = run(
            &home,
            &store,
            "crd_o",
            json!({ "type": "device.set_level.request", "deviceId": "crd_d", "level": "developer" }),
        );
        assert_eq!(p["level"], "developer");
        assert!(std::fs::read_to_string(home.join("principals.json"))
            .unwrap()
            .contains("\"operator\""));
        std::fs::remove_dir_all(&home).ok();
    }
}
