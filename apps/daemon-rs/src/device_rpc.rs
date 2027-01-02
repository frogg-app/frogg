//! The `auth.*` device-management session RPCs for a daemon with no Node worker
//! (`device-access-session.ts`, `device-access-service.ts` and
//! `Session.handleDeviceSetRoleRequest`): devices, pairing codes, pairing requests,
//! access settings and the daemon password. The stores are `device_store.rs` and
//! `config.json`; `AuthStore` picks up every write on the next request.
//!
//! Live connections follow changes through [`events`]: a revoked credential's
//! sockets close, a re-roled one's sessions take the new role.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::auth::{AuthConfig, Role};
use crate::device_store::{format_pairing_code, Devices};

const UNAVAILABLE: &str = "Device access is not available on this daemon";
/// `DEVICE_NAME_MAX_LENGTH`.
const NAME_MAX: usize = 120;
/// `DAEMON_PASSWORD_MIN_LENGTH`.
const PASSWORD_MIN: usize = 8;
/// `LAST_OWNER_ERROR`.
const LAST_OWNER_ERROR: &str = "This is the last owner device. Promote another device to owner first, or run `reset-claim` on the daemon host.";

/// A change live connections bound to `credential_id` must apply.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceEvent {
    Revoked(String),
    Role(String, Role),
    /// A user's profile or identifiers changed (`profile.changed`).
    Profile(String),
    /// A device's level or pending raise request changed (`device.changed`).
    Changed(String),
    /// A mention for a user, pushed to that user's live devices (`mention.new`).
    Mention(String, serde_json::Value),
    /// A mention for one device, pushed only to it (`mention.new`).
    MentionDevice(String, serde_json::Value),
    /// "Continue on <device>": pushed only to that device (`handoff`).
    Handoff(String, serde_json::Value),
}

pub fn events() -> &'static broadcast::Sender<DeviceEvent> {
    static TX: OnceLock<broadcast::Sender<DeviceEvent>> = OnceLock::new();
    TX.get_or_init(|| broadcast::channel(64).0)
}

static CONNECTED: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

/// Marks a credential connected while the guard lives (`listConnectedDeviceIds`).
pub struct Connected(String, Option<std::path::PathBuf>);

impl Connected {
    /// Stamps the device's last seen time when the connection ends: a phone connected for days
    /// was seen today, not when it said hello.
    pub fn stamping(mut self, home: Option<&Path>) -> Self {
        self.1 = home.map(Path::to_path_buf);
        self
    }
}

pub fn connect(credential_id: &str) -> Connected {
    let mut map = CONNECTED.lock().unwrap_or_else(|e| e.into_inner());
    *map.get_or_insert_with(HashMap::new)
        .entry(credential_id.to_string())
        .or_default() += 1;
    Connected(credential_id.to_string(), None)
}

impl Drop for Connected {
    fn drop(&mut self) {
        let home = self.1.as_deref();
        if let Some(store) = home.and_then(crate::identity::IdentityStore::shared) {
            store.touch(&self.0);
        }
        let mut map = CONNECTED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = map.as_mut() {
            if let Some(n) = map.get_mut(&self.0) {
                *n -= 1;
                if *n == 0 {
                    map.remove(&self.0);
                }
            }
        }
    }
}

pub(crate) fn is_connected(id: &str) -> bool {
    CONNECTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|m| m.contains_key(id))
}

pub fn parse_role(role: &str) -> Option<Role> {
    Role::parse(role)
}

pub fn claims(kind: &str) -> bool {
    matches!(
        kind,
        "auth.device.list.request"
            | "auth.device.rename.request"
            | "auth.device.revoke.request"
            | "auth.device.set_role.request"
            | "auth.pairing_code.create.request"
            | "auth.pairing_request.list.request"
            | "auth.pairing_request.decide.request"
            | "auth.settings.get.request"
            | "auth.settings.update.request"
            | "auth.password.set.request"
    )
}

/// What a handler needs from the daemon.
pub struct Ctx<'a> {
    pub devices: Option<&'a Devices>,
    pub home: &'a Path,
    pub auth: &'a AuthConfig,
    /// The credential this connection is bound to, if any.
    pub caller: Option<&'a str>,
    /// The role the session itself holds; what a connection bound to no device acts with.
    pub role: Role,
}

struct Denied(String);

fn deny<T>(message: &str) -> Result<T, Denied> {
    Err(Denied(message.to_string()))
}

impl Ctx<'_> {
    fn require(&self) -> Result<&Devices, Denied> {
        self.devices.ok_or_else(|| Denied(UNAVAILABLE.into()))
    }

    /// The device store, for a request that changes it.
    fn require_writable(&self) -> Result<&Devices, Denied> {
        let devices = self.require()?;
        devices.writable().map_err(Denied)?;
        Ok(devices)
    }

    /// `callerRole`: the bound device's role as stored now, or the session's own role when no
    /// device is bound. A bound device the store no longer has is never more than a viewer.
    pub(crate) fn caller_role(&self) -> String {
        let role = match (self.caller, self.devices) {
            (Some(id), Some(devices)) => devices
                .credential(id)
                .and_then(|d| d["role"].as_str().and_then(Role::parse))
                .unwrap_or(Role::Viewer),
            _ => self.role,
        };
        role.as_legacy().into()
    }

    fn require_owner(&self) -> Result<(), Denied> {
        if self.caller_role() != "owner" {
            return deny("Only an owner device can do that");
        }
        Ok(())
    }

    fn to_credential(&self, mut device: Value) -> Value {
        let id = device["id"].as_str().unwrap_or("").to_string();
        device["current"] = json!(self.caller == Some(id.as_str()));
        device["connected"] = json!(is_connected(&id));
        // Stamped in the identity store, in milliseconds.
        let seen = crate::identity::IdentityStore::shared(self.home)
            .and_then(|store| store.device(&id)?.last_seen_at);
        if let Some(seen) = seen {
            device["lastSeenAt"] = json!(crate::push::time::format_iso_ms(seen));
        }
        device
    }

    /// `overrideControlledPaths` for the access settings.
    fn locked(&self) -> Vec<&'static str> {
        [
            ("TRUST_LAN", "daemon.auth.trustLan"),
            ("CLAIM_MODE", "daemon.auth.claimMode"),
            ("PASSWORD", "daemon.auth.password"),
        ]
        .into_iter()
        .filter(|(env, _)| crate::branding::env_value(env).is_some())
        .map(|(_, path)| path)
        .collect()
    }

    /// `AuthSettings`, as the files now stand.
    fn settings(&self) -> Value {
        let persisted = read_config(self.home);
        let auth = persisted.pointer("/daemon/auth");
        let flag = |key: &str, fallback: bool| {
            auth.and_then(|a| a.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(fallback)
        };
        let locked = self.locked();
        let claim_mode = if locked.contains(&"daemon.auth.claimMode") {
            self.auth.claim_mode
        } else {
            flag("claimMode", self.auth.claim_mode)
        };
        let trust_lan = if locked.contains(&"daemon.auth.trustLan") {
            self.auth.trust_lan
        } else {
            flag("trustLan", self.auth.trust_lan)
        };
        let password_enabled = self.auth.password_hash.is_some()
            || auth
                .and_then(|a| a.get("password"))
                .is_some_and(Value::is_string);
        let claimed = password_enabled || self.devices.is_some_and(Devices::is_claimed);
        json!({
            "claimMode": claim_mode,
            "trustLan": trust_lan,
            "lanTrustEffective": trust_lan && !claim_mode,
            "claimed": claimed,
            "passwordEnabled": password_enabled,
            "overrideControlledPaths": locked,
            "deviceCount": self.devices.map(|d| d.list_credentials().len()).unwrap_or(0),
        })
    }
}

fn read_config(home: &Path) -> Value {
    crate::daemon_config::config_value(home)
}

/// Applies `f` to `daemon.auth` in config.json and writes it back.
fn patch_auth(
    home: &Path,
    f: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> Result<(), Denied> {
    let mut config = crate::daemon_config::config_for_write(home).map_err(Denied)?;
    if !config["daemon"].is_object() {
        config["daemon"] = json!({});
    }
    if !config["daemon"]["auth"].is_object() {
        config["daemon"]["auth"] = json!({});
    }
    f(config["daemon"]["auth"].as_object_mut().expect("object"));
    crate::daemon_config::save_config(home, &config).map_err(|e| {
        tracing::warn!(error = %e, "could not save the access settings");
        Denied("The request failed".into())
    })
}

fn env_locked(setting: &str, env: &str) -> String {
    format!("{setting} is set by the {env} environment variable on the daemon host. Change or remove it there and restart the daemon.")
}

fn assert_name(name: &str) -> Result<String, Denied> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > NAME_MAX {
        return deny("Invalid device name");
    }
    Ok(trimmed.to_string())
}

/// `hashDaemonPassword`: `scrypt$N$r$p$salt$hash`, base64url, N = 2^15, r = 8, p = 1.
pub fn hash_password(password: &str) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).expect("OS randomness");
    let params = scrypt::Params::new(15, 8, 1, 32).expect("scrypt params");
    let mut out = [0u8; 32];
    scrypt::scrypt(password.as_bytes(), &salt, &params, &mut out).expect("scrypt");
    format!(
        "scrypt${}$8$1${}${}",
        1u32 << 15,
        b64.encode(salt),
        b64.encode(out)
    )
}

/// `buildDirectPairingDeepLink`.
fn deep_link(
    host: &str,
    port: u16,
    fingerprint: &str,
    code: &str,
    server_id: &str,
    role: &str,
) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("v", "1")
        .append_pair("host", host)
        .append_pair("port", &port.to_string())
        .append_pair("fp", fingerprint)
        .append_pair("pairingCode", &format_pairing_code(code))
        .append_pair("sid", server_id)
        .append_pair("role", role)
        .finish();
    format!("{}://pair/direct?{query}", crate::branding::PAIRING_SCHEME)
}

fn str_field<'a>(message: &'a Value, key: &str) -> Option<&'a str> {
    message.get(key).and_then(Value::as_str)
}

/// The type of the answer to a request. Only the end changes: `device.request_raise.request`
/// has the word in its name as well.
pub fn response_kind(kind: &str) -> String {
    format!("{}.response", kind.strip_suffix(".request").unwrap_or(kind))
}

/// Answers one `auth.*` request (the response message, not the envelope).
pub fn handle(ctx: &Ctx, message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    if !claims(kind) {
        return None;
    }
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    let response = response_kind(kind);
    let reply = |fields: Value| {
        let mut payload = json!({ "requestId": request_id });
        for (k, v) in fields.as_object().into_iter().flatten() {
            payload[k] = v.clone();
        }
        json!({ "type": response, "payload": payload })
    };
    let outcome: Result<Value, (Denied, Value)> = match kind {
        "auth.device.list.request" => match ctx.devices {
            None => Err((Denied(UNAVAILABLE.into()), json!({ "devices": [] }))),
            Some(devices) => Ok(json!({
                "devices": devices.list_credentials().into_iter().map(|d| ctx.to_credential(d)).collect::<Vec<_>>(),
            })),
        },
        "auth.device.rename.request" => (|| {
            let devices = ctx.require_writable()?;
            let id = str_field(message, "deviceId").unwrap_or("");
            if devices.credential(id).is_none() {
                return deny("Unknown device");
            }
            if ctx.caller != Some(id) {
                ctx.require_owner()?;
            }
            let name = assert_name(str_field(message, "name").unwrap_or(""))?;
            let device = devices
                .rename(id, &name)
                .ok_or_else(|| Denied("Unknown device".into()))?;
            Ok(json!({ "device": ctx.to_credential(device) }))
        })()
        .map_err(|e| (e, json!({ "device": null }))),
        "auth.device.revoke.request" => (|| {
            let devices = ctx.require_writable()?;
            let id = str_field(message, "deviceId").unwrap_or("");
            if devices.credential(id).is_none() {
                return Ok(json!({ "revoked": false }));
            }
            if ctx.caller != Some(id) {
                ctx.require_owner()?;
            }
            if devices.is_last_owner(id) {
                return deny(LAST_OWNER_ERROR);
            }
            let revoked = devices.revoke(id);
            if revoked {
                let _ = events().send(DeviceEvent::Revoked(id.to_string()));
            }
            Ok(json!({ "revoked": revoked }))
        })()
        .map_err(|e| (e, json!({ "revoked": false }))),
        "auth.device.set_role.request" => {
            let id = str_field(message, "credentialId").unwrap_or("");
            let role = str_field(message, "role").unwrap_or("");
            (|| {
                let Some(devices) = ctx.devices else {
                    return deny("Device roles cannot be managed on this daemon");
                };
                devices.writable().map_err(Denied)?;
                let parsed = parse_role(role).ok_or_else(|| Denied("Invalid role".into()))?;
                // 1.7 reads only the old names in principals.json.
                let role = parsed.as_legacy();
                if role != "owner" && devices.is_last_owner(id) {
                    return deny(LAST_OWNER_ERROR);
                }
                if !devices.set_role(id, role) {
                    return deny("Unknown device credential");
                }
                let _ = events().send(DeviceEvent::Role(id.to_string(), parsed));
                Ok(json!({ "credentialId": id, "role": role }))
            })()
            .map_err(|e| (e, json!({ "credentialId": id, "role": null })))
        }
        "auth.pairing_code.create.request" => (|| {
            let devices = ctx.require_writable()?;
            let role = parse_role(str_field(message, "role").unwrap_or("operator"))
                .ok_or_else(|| Denied("Invalid role".into()))?
                .as_legacy();
            if role == "owner" {
                ctx.require_owner()?;
            }
            if ctx.caller_role() == "viewer" {
                return deny("A viewer device cannot pair other devices");
            }
            let ttl = message.get("ttlSeconds").and_then(Value::as_f64);
            let (code, expires_at) = devices.issue_code(role, ttl);
            let fingerprint = devices.fingerprint();
            let endpoints: Vec<Value> = devices
                .code_endpoints()
                .into_iter()
                .map(|(host, port)| {
                    let link =
                        deep_link(&host, port, &fingerprint, &code, devices.server_id(), role);
                    json!({ "host": host, "port": port, "deepLink": link })
                })
                .collect();
            Ok(json!({
                "code": format_pairing_code(&code),
                "expiresAt": expires_at,
                "role": role,
                "serverId": devices.server_id(),
                "fingerprint": fingerprint,
                "endpoints": endpoints,
            }))
        })()
        .map_err(|e| {
            (
                e,
                json!({
                    "code": null, "expiresAt": null, "role": null,
                    "serverId": ctx.devices.map(|d| d.server_id().to_string()).unwrap_or_default(),
                    "fingerprint": ctx.devices.map(Devices::fingerprint).unwrap_or_default(),
                    "endpoints": [],
                }),
            )
        }),
        "auth.pairing_request.list.request" => ctx
            .require()
            .map(|d| json!({ "requests": d.pending_requests() }))
            .map_err(|e| (e, json!({ "requests": [] }))),
        "auth.pairing_request.decide.request" => (|| {
            let devices = ctx.require_writable()?;
            let approve = str_field(message, "decision") == Some("approve");
            let role = match str_field(message, "role") {
                Some(role) => Some(
                    parse_role(role)
                        .ok_or_else(|| Denied("Invalid role".into()))?
                        .as_legacy(),
                ),
                None => None,
            };
            if approve {
                if role.unwrap_or("operator") == "owner" {
                    ctx.require_owner()?;
                }
                if ctx.caller_role() == "viewer" {
                    return deny("A viewer device cannot approve pairing requests");
                }
            }
            let name = match str_field(message, "name").filter(|n| !n.is_empty()) {
                Some(n) => Some(assert_name(n)?),
                None => None,
            };
            let id = str_field(message, "pairingRequestId").unwrap_or("");
            if !devices.decide_request(id, approve, role, name.as_deref()) {
                return deny("Unknown or expired pairing request");
            }
            Ok(json!({ "device": null }))
        })()
        .map_err(|e| (e, json!({ "device": null }))),
        "auth.settings.get.request" => ctx
            .require()
            .map(|_| json!({ "settings": ctx.settings() }))
            .map_err(|e| (e, json!({ "settings": null }))),
        "auth.settings.update.request" => (|| {
            ctx.require()?;
            ctx.require_owner()?;
            let locked = ctx.locked();
            let trust_lan = message.get("trustLan").and_then(Value::as_bool);
            let claim_mode = message.get("claimMode").and_then(Value::as_bool);
            if trust_lan.is_some() && locked.contains(&"daemon.auth.trustLan") {
                return Err(Denied(env_locked("Trust LAN", "FROGG_TRUST_LAN")));
            }
            if claim_mode.is_some() && locked.contains(&"daemon.auth.claimMode") {
                return Err(Denied(env_locked("Claim mode", "FROGG_CLAIM_MODE")));
            }
            patch_auth(ctx.home, |auth| {
                if let Some(v) = claim_mode {
                    auth.insert("claimMode".into(), json!(v));
                }
                if let Some(v) = trust_lan {
                    auth.insert("trustLan".into(), json!(v));
                }
            })?;
            Ok(json!({ "settings": ctx.settings() }))
        })()
        .map_err(|e| (e, json!({ "settings": null }))),
        "auth.password.set.request" => (|| {
            ctx.require()?;
            ctx.require_owner()?;
            if ctx.locked().contains(&"daemon.auth.password") {
                return Err(Denied(env_locked("The password", "FROGG_PASSWORD")));
            }
            let password = str_field(message, "password");
            if password.is_some_and(|p| p.chars().count() < PASSWORD_MIN) {
                return Err(Denied(format!(
                    "The password must be at least {PASSWORD_MIN} characters"
                )));
            }
            let hash = password.map(hash_password);
            patch_auth(ctx.home, |auth| match hash {
                Some(hash) => {
                    auth.insert("password".into(), json!(hash));
                }
                None => {
                    auth.remove("password");
                }
            })?;
            let mut settings = ctx.settings();
            // The cached AuthConfig still holds the previous hash until the next request.
            settings["passwordEnabled"] = json!(password.is_some());
            settings["claimed"] =
                json!(password.is_some() || ctx.devices.is_some_and(Devices::is_claimed));
            Ok(json!({ "settings": settings }))
        })()
        .map_err(|e| (e, json!({ "settings": null }))),
        _ => return None,
    };
    Some(match outcome {
        Ok(mut fields) => {
            fields["error"] = Value::Null;
            reply(fields)
        }
        Err((Denied(error), mut fields)) => {
            fields["error"] = json!(error);
            reply(fields)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn an_answer_is_named_after_its_request() {
        assert_eq!(response_kind("device.list.request"), "device.list.response");
        assert_eq!(
            response_kind("device.request_raise.request"),
            "device.request_raise.response"
        );
    }

    fn home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-devrpc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn principals(home: &Path, creds: &[(&str, &str)]) {
        let creds: Vec<Value> = creds
            .iter()
            .map(|(id, role)| json!({ "id": id, "sha256": "aa", "createdAt": "t", "name": id, "role": role, "pairedVia": "claim" }))
            .collect();
        let file = json!({ "version": 2, "claimedAt": "t", "principals": [
            { "id": "prn_1", "label": "l", "createdAt": "t", "permissions": [], "credentials": creds }
        ]});
        std::fs::write(home.join("principals.json"), file.to_string()).unwrap();
    }

    fn run(devices: &Devices, home: &Path, caller: Option<&str>, message: Value) -> Value {
        let auth = AuthConfig::default();
        let ctx = Ctx {
            devices: Some(devices),
            home,
            auth: &auth,
            caller,
            role: crate::auth::Role::Owner,
        };
        handle(&ctx, &message).unwrap()["payload"].clone()
    }

    fn setup(creds: &[(&str, &str)]) -> (PathBuf, Devices) {
        let home = home();
        principals(&home, creds);
        let devices = Devices::new(&home, "srv_t", "host", "0.0.0.0:7777");
        (home, devices)
    }

    #[test]
    fn a_damaged_config_refuses_access_changes() {
        let (home, devices) = setup(&[("crd_a", "owner")]);
        let path = home.join("config.json");
        // A trailing comma, and valid JSON whose access settings are not usable.
        for broken in [
            r#"{ "daemon": { "cors": { "allowedOrigins": ["http://a"] } }, }"#,
            r#"{ "daemon": "x", "features": { "keep": 1 } }"#,
        ] {
            std::fs::write(&path, broken).unwrap();
            for message in [
                json!({ "type": "auth.settings.update.request", "trustLan": true }),
                json!({ "type": "auth.password.set.request", "password": "long-enough" }),
                json!({ "type": "auth.password.set.request", "password": null }),
            ] {
                let p = run(&devices, &home, Some("crd_a"), message);
                let error = p["error"].as_str().unwrap_or_default();
                assert!(error.contains("config.json"), "{p}");
                assert_eq!(p["settings"], Value::Null);
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn device_list_marks_current_and_connected() {
        let (home, devices) = setup(&[("crd_a", "owner"), ("crd_b", "viewer")]);
        let _guard = connect("crd_b");
        let p = run(
            &devices,
            &home,
            Some("crd_a"),
            json!({ "type": "auth.device.list.request", "requestId": "r" }),
        );
        assert_eq!(p["requestId"], "r");
        assert_eq!(p["error"], Value::Null);
        let list = p["devices"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["current"], true);
        assert_eq!(list[0]["principalId"], "prn_1");
        assert_eq!(list[0]["lastSeenAt"], Value::Null);
        assert_eq!(list[0]["pairedVia"], "claim");
        assert_eq!(list[1]["connected"], true);
        assert_eq!(list[1]["role"], "viewer");
    }

    #[test]
    fn device_list_without_a_store_reports_unavailable() {
        let home = home();
        let auth = AuthConfig::default();
        let ctx = Ctx {
            devices: None,
            home: &home,
            auth: &auth,
            caller: None,
            role: crate::auth::Role::Owner,
        };
        let v = handle(
            &ctx,
            &json!({ "type": "auth.device.list.request", "requestId": "r" }),
        )
        .unwrap();
        assert_eq!(v["type"], "auth.device.list.response");
        assert_eq!(v["payload"]["error"], UNAVAILABLE);
        assert_eq!(v["payload"]["devices"], json!([]));
    }

    #[test]
    fn device_rename_self_or_as_owner() {
        let (home, devices) = setup(&[("crd_a", "owner"), ("crd_b", "viewer")]);
        let p = run(
            &devices,
            &home,
            Some("crd_b"),
            json!({ "type": "auth.device.rename.request", "requestId": "r", "deviceId": "crd_b", "name": "  Phone " }),
        );
        assert_eq!(p["device"]["name"], "Phone");
        let p = run(
            &devices,
            &home,
            Some("crd_b"),
            json!({ "type": "auth.device.rename.request", "requestId": "r", "deviceId": "crd_a", "name": "x" }),
        );
        assert_eq!(p["error"], "Only an owner device can do that");
        assert_eq!(p["device"], Value::Null);
        let p = run(
            &devices,
            &home,
            Some("crd_a"),
            json!({ "type": "auth.device.rename.request", "requestId": "r", "deviceId": "crd_a", "name": " " }),
        );
        assert_eq!(p["error"], "Invalid device name");
        let p = run(
            &devices,
            &home,
            None,
            json!({ "type": "auth.device.rename.request", "requestId": "r", "deviceId": "nope", "name": "x" }),
        );
        assert_eq!(p["error"], "Unknown device");
    }

    #[test]
    fn device_revoke_guards_the_last_owner_and_notifies() {
        let (home, devices) = setup(&[("crd_a", "owner"), ("crd_b", "operator")]);
        let mut rx = events().subscribe();
        let p = run(
            &devices,
            &home,
            Some("crd_a"),
            json!({ "type": "auth.device.revoke.request", "requestId": "r", "deviceId": "crd_a" }),
        );
        assert_eq!(p["error"], LAST_OWNER_ERROR);
        assert_eq!(p["revoked"], false);
        let p = run(
            &devices,
            &home,
            Some("crd_b"),
            json!({ "type": "auth.device.revoke.request", "requestId": "r", "deviceId": "crd_a" }),
        );
        assert_eq!(p["error"], "Only an owner device can do that");
        let p = run(
            &devices,
            &home,
            Some("crd_a"),
            json!({ "type": "auth.device.revoke.request", "requestId": "r", "deviceId": "crd_b" }),
        );
        assert_eq!(p["revoked"], true);
        assert_eq!(p["error"], Value::Null);
        assert!(devices.credential("crd_b").is_none());
        loop {
            if rx.try_recv().unwrap() == DeviceEvent::Revoked("crd_b".into()) {
                break;
            }
        }
        let p = run(
            &devices,
            &home,
            Some("crd_a"),
            json!({ "type": "auth.device.revoke.request", "requestId": "r", "deviceId": "crd_b" }),
        );
        assert_eq!(p["revoked"], false);
        assert_eq!(p["error"], Value::Null);
    }

    #[test]
    fn device_set_role_persists_and_protects_last_owner() {
        let (home, devices) = setup(&[("crd_a", "owner"), ("crd_b", "viewer")]);
        let p = run(
            &devices,
            &home,
            None,
            json!({ "type": "auth.device.set_role.request", "requestId": "r", "credentialId": "crd_a", "role": "viewer" }),
        );
        assert_eq!(p["error"], LAST_OWNER_ERROR);
        assert_eq!(p["role"], Value::Null);
        assert_eq!(p["credentialId"], "crd_a");
        let p = run(
            &devices,
            &home,
            None,
            json!({ "type": "auth.device.set_role.request", "requestId": "r", "credentialId": "crd_b", "role": "owner" }),
        );
        assert_eq!(p["role"], "owner");
        assert_eq!(devices.credential("crd_b").unwrap()["role"], "owner");
        let p = run(
            &devices,
            &home,
            None,
            json!({ "type": "auth.device.set_role.request", "requestId": "r", "credentialId": "crd_x", "role": "owner" }),
        );
        assert_eq!(p["error"], "Unknown device credential");
    }

    /// 1.7 refuses the whole file over a role named "developer".
    #[test]
    fn the_new_role_name_is_stored_as_the_old_one() {
        let (home, devices) = setup(&[("crd_a", "owner"), ("crd_b", "viewer")]);
        let ask = |message: Value| run(&devices, &home, Some("crd_a"), message);
        let p = ask(
            json!({ "type": "auth.device.set_role.request", "requestId": "r", "credentialId": "crd_b", "role": "developer" }),
        );
        assert_eq!(p["role"], "operator");
        assert_eq!(devices.credential("crd_b").unwrap()["role"], "operator");
        let p = ask(
            json!({ "type": "auth.pairing_code.create.request", "requestId": "r", "role": "developer" }),
        );
        assert_eq!(p["role"], "operator");
        let auth = AuthConfig::default();
        let code = json!({ "op": "code", "pairingCode": p["code"], "deviceName": "Tab" });
        assert_eq!(devices.op(&code, &auth).unwrap().1["role"], "operator");
        let (_, created) = devices
            .op(&json!({ "op": "request", "deviceName": "Laptop" }), &auth)
            .unwrap();
        let list = json!({ "type": "auth.pairing_request.list.request", "requestId": "r" });
        let id = ask(list)["requests"][0]["id"].clone();
        let decide = |role: &str| {
            ask(
                json!({ "type": "auth.pairing_request.decide.request", "requestId": "r", "pairingRequestId": id, "decision": "approve", "role": role }),
            )
        };
        assert_eq!(decide("admin")["error"], "Invalid role");
        assert_eq!(decide("developer")["error"], Value::Null);
        let (_, polled) = devices
            .op(&json!({ "op": "poll", "pollId": created["pollId"] }), &auth)
            .unwrap();
        assert_eq!(polled["result"]["role"], "operator");
    }

    #[test]
    fn a_stored_new_role_name_is_rewritten_at_start() {
        let (home, _) = setup(&[("crd_a", "owner"), ("crd_b", "developer")]);
        let raw = std::fs::read_to_string(home.join("principals.json")).unwrap();
        assert!(
            raw.contains("operator") && !raw.contains("developer"),
            "{raw}"
        );
    }

    #[test]
    fn pairing_code_create_is_redeemable_once() {
        let (home, devices) = setup(&[("crd_a", "owner"), ("crd_v", "viewer")]);
        let p = run(
            &devices,
            &home,
            Some("crd_v"),
            json!({ "type": "auth.pairing_code.create.request", "requestId": "r" }),
        );
        assert_eq!(p["error"], "A viewer device cannot pair other devices");
        assert_eq!(p["serverId"], "srv_t");
        assert_eq!(p["endpoints"], json!([]));
        let p = run(
            &devices,
            &home,
            Some("crd_a"),
            json!({ "type": "auth.pairing_code.create.request", "requestId": "r", "role": "viewer", "ttlSeconds": 5 }),
        );
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["role"], "viewer");
        let code = p["code"].as_str().unwrap().to_string();
        assert_eq!(code.len(), 9);
        assert_eq!(&code[4..5], "-");
        let link = p["endpoints"].as_array().unwrap().last().unwrap()["deepLink"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            link.contains("pair/direct?v=1&host=localhost&port=7777"),
            "{link}"
        );
        assert!(link.contains(&format!("pairingCode={code}")));
        let auth = AuthConfig::default();
        let (outcome, minted) = devices
            .op(
                &json!({ "op": "code", "pairingCode": code.to_lowercase(), "deviceName": "Tab" }),
                &auth,
            )
            .unwrap();
        assert_eq!(outcome, "ok");
        assert_eq!(minted["role"], "viewer");
        let (outcome, _) = devices
            .op(&json!({ "op": "code", "pairingCode": code }), &auth)
            .unwrap();
        assert_eq!(outcome, "invalid");
    }

    #[test]
    fn pairing_request_list_and_decide() {
        let (home, devices) = setup(&[("crd_a", "owner"), ("crd_o", "operator")]);
        let auth = AuthConfig::default();
        let (_, created) = devices
            .op(&json!({ "op": "request", "deviceName": "Laptop" }), &auth)
            .unwrap();
        let p = run(
            &devices,
            &home,
            None,
            json!({ "type": "auth.pairing_request.list.request", "requestId": "r" }),
        );
        let id = p["requests"][0]["id"].as_str().unwrap().to_string();
        assert_eq!(p["requests"][0]["deviceName"], "Laptop");
        let p = run(
            &devices,
            &home,
            Some("crd_o"),
            json!({ "type": "auth.pairing_request.decide.request", "requestId": "r", "pairingRequestId": id, "decision": "approve", "role": "owner" }),
        );
        assert_eq!(p["error"], "Only an owner device can do that");
        let p = run(
            &devices,
            &home,
            Some("crd_o"),
            json!({ "type": "auth.pairing_request.decide.request", "requestId": "r", "pairingRequestId": id, "decision": "approve", "name": "Work" }),
        );
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["device"], Value::Null);
        let (_, polled) = devices
            .op(&json!({ "op": "poll", "pollId": created["pollId"] }), &auth)
            .unwrap();
        assert_eq!(polled["status"], "approved");
        assert_eq!(polled["result"]["deviceName"], "Work");
        assert_eq!(polled["result"]["role"], "operator");
        let p = run(
            &devices,
            &home,
            None,
            json!({ "type": "auth.pairing_request.decide.request", "requestId": "r", "pairingRequestId": id, "decision": "deny" }),
        );
        assert_eq!(p["error"], "Unknown or expired pairing request");
    }

    #[test]
    fn settings_get_and_update() {
        let (home, devices) = setup(&[("crd_a", "owner"), ("crd_o", "operator")]);
        let p = run(
            &devices,
            &home,
            None,
            json!({ "type": "auth.settings.get.request", "requestId": "r" }),
        );
        assert_eq!(p["settings"]["claimed"], true);
        assert_eq!(p["settings"]["deviceCount"], 2);
        let p = run(
            &devices,
            &home,
            Some("crd_o"),
            json!({ "type": "auth.settings.update.request", "requestId": "r", "trustLan": true }),
        );
        assert_eq!(p["error"], "Only an owner device can do that");
        let p = run(
            &devices,
            &home,
            Some("crd_a"),
            json!({ "type": "auth.settings.update.request", "requestId": "r", "trustLan": true, "claimMode": true }),
        );
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["settings"]["trustLan"], true);
        assert_eq!(p["settings"]["claimMode"], true);
        assert_eq!(p["settings"]["lanTrustEffective"], false);
        assert_eq!(read_config(&home)["daemon"]["auth"]["trustLan"], true);
    }

    #[test]
    fn password_set_hashes_verifiably_and_clears() {
        let (home, devices) = setup(&[("crd_a", "owner")]);
        let p = run(
            &devices,
            &home,
            None,
            json!({ "type": "auth.password.set.request", "requestId": "r", "password": "short" }),
        );
        assert_eq!(p["error"], "The password must be at least 8 characters");
        let p = run(
            &devices,
            &home,
            None,
            json!({ "type": "auth.password.set.request", "requestId": "r", "password": "correct horse" }),
        );
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["settings"]["passwordEnabled"], true);
        let hash = read_config(&home)["daemon"]["auth"]["password"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(hash.starts_with("scrypt$32768$8$1$"));
        assert!(crate::auth::verify_password("correct horse", &hash));
        let p = run(
            &devices,
            &home,
            None,
            json!({ "type": "auth.password.set.request", "requestId": "r", "password": null }),
        );
        assert_eq!(p["settings"]["passwordEnabled"], false);
        assert!(read_config(&home)["daemon"]["auth"]
            .get("password")
            .is_none());
    }
}
