//! `profile.*`, `identifier.*` and `email.config.*` (user-profiles plan, phase 2).
//!
//! Optional throughout: a device gets a user only when it saves a name or email (or
//! adds an identifier). Reads are open to any level; profile and identifier writes need
//! developer or owner; the SMTP settings are owner only. `identifier.attest` is open to
//! any caller because the plugin signature, not the socket, is what it checks.

use serde_json::{json, Value};

use super::attest::{self, Envelope};
use super::identifiers::{new_link_code, normalize, Identifier, OtpCheck};
use super::mailer::{self, SmtpConfig};
use super::IdentityStore;
use crate::auth::Role;
use crate::device_rpc::{events, Ctx, DeviceEvent};

const NAME_MAX: usize = 80;

pub fn claims(kind: &str) -> bool {
    matches!(
        kind,
        "profile.get.request"
            | "profile.update.request"
            | "identifier.add.request"
            | "identifier.send_otp.request"
            | "identifier.verify_otp.request"
            | "identifier.remove.request"
            | "identifier.attest.request"
            | "email.config.get.request"
            | "email.config.set.request"
            | "email.config.test.request"
    )
}

struct Caller {
    device_id: Option<String>,
    level: Role,
    user_id: Option<String>,
}

fn changed(user_id: &str) {
    let _ = events().send(DeviceEvent::Profile(user_id.to_string()));
}

fn identifier_wire(store: &IdentityStore, i: &Identifier) -> Value {
    let live = i.expires_at.filter(|e| *e > super::store::now_ms());
    json!({
        "id": i.id, "kind": i.kind, "value": i.value_norm, "display": i.display,
        "state": if i.state == "pending" && live.is_none() { "unverified" } else { i.state.as_str() },
        "verifier": i.verifier, "verifiedAt": i.verified_at,
        "linkCode": i.link_code.as_ref().filter(|_| live.is_some()),
        "expiresAt": live,
        "attemptsLeft": if i.kind == "email" && !i.verified() { store.attempts_left(&i.id) } else { None },
    })
}

fn profile(ctx: &Ctx, store: &IdentityStore, caller: &Caller) -> Value {
    let device = caller.device_id.as_deref().and_then(|d| store.device(d));
    let user = caller.user_id.as_deref().and_then(|u| store.user(u));
    let mut identifiers = caller
        .user_id
        .as_deref()
        .map(|u| store.identifiers(u))
        .unwrap_or_default();
    // Clients show and confirm the first address: the one still to be confirmed.
    identifiers.sort_by_key(|i| i.kind == "email" && i.verified());
    let identifiers: Vec<Value> = identifiers
        .iter()
        .map(|i| identifier_wire(store, i))
        .collect();
    let verifiers: Vec<Value> = attest::verifiers(ctx.home)
        .into_iter()
        .map(|(id, v)| json!({ "pluginId": id, "kinds": v.kinds }))
        .collect();
    json!({
        "userId": user.as_ref().map(|u| &u.id),
        "displayName": user.as_ref().map(|u| u.display_name.clone()).unwrap_or_default(),
        "profileRev": user.as_ref().map(|u| u.profile_rev).unwrap_or(0),
        "deviceId": caller.device_id,
        "deviceName": device.as_ref().map(|d| d.device_name.clone()).unwrap_or_default(),
        "level": caller.level.as_wire(),
        "identifiers": identifiers,
        "emailDelivery": SmtpConfig::load(store).is_some(),
        "verifiers": verifiers,
    })
}

/// Mails a fresh code for an email identifier. `sent | no_mailer | rate_limited | failed`.
fn send_code(store: &IdentityStore, identifier: &Identifier) -> &'static str {
    let Some(config) = SmtpConfig::load(store) else {
        return "no_mailer";
    };
    if !store.may_send(&identifier.user_id, &identifier.value_norm) {
        return "rate_limited";
    }
    let Ok(code) = store.issue_otp(identifier) else {
        return "failed";
    };
    let (subject, body) = mailer::otp_mail(&code);
    match mailer::send_blocking(&config, &identifier.value_norm, &subject, &body) {
        Ok(()) => "sent",
        Err(error) => {
            tracing::warn!(%error, "could not mail a one-time code");
            store.drop_otp(&identifier.id);
            "failed"
        }
    }
}

impl Caller {
    fn of(ctx: &Ctx, store: &IdentityStore) -> Self {
        let level = Role::parse(&ctx.caller_role()).unwrap_or(Role::Viewer);
        let device_id = ctx.caller.map(str::to_string);
        let user_id = device_id
            .as_deref()
            .and_then(|i| store.device(i))
            .and_then(|d| d.user_id);
        Self {
            device_id,
            level,
            user_id,
        }
    }

    fn require_developer(&self) -> Result<(), String> {
        if self.level < Role::Developer {
            return Err("Viewer devices cannot edit profiles".into());
        }
        Ok(())
    }

    /// The caller's user, created (named after the device) on first use: the opt-in.
    fn ensure_user(&mut self, store: &IdentityStore, name: Option<&str>) -> Result<String, String> {
        if let Some(u) = &self.user_id {
            return Ok(u.clone());
        }
        let device_id = self
            .device_id
            .clone()
            .ok_or("This connection is not bound to a paired device")?;
        let device = store.device(&device_id).ok_or("Unknown device")?;
        let name = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&device.device_name);
        let user = store.create_user(name).map_err(|e| e.to_string())?;
        store
            .join_user(&device_id, &user.id)
            .map_err(|e| e.to_string())?;
        store.audit(
            Some(&user.id),
            "user.created",
            json!({ "deviceId": device_id }),
        );
        self.user_id = Some(user.id.clone());
        Ok(user.id)
    }

    fn owned(&self, store: &IdentityStore, id: &str) -> Result<Identifier, String> {
        store
            .identifier(id)
            .filter(|i| self.user_id.as_deref() == Some(i.user_id.as_str()))
            .ok_or_else(|| "Unknown identifier".into())
    }
}

fn clean_name(v: &str) -> Result<String, String> {
    let v = v.trim();
    if v.chars().count() > NAME_MAX || v.chars().any(char::is_control) {
        return Err("Names are up to 80 characters".into());
    }
    Ok(v.to_string())
}

/// Changes the user's email to `value` (empty clears it). A verified address stays until the
/// new one is confirmed (`mark_verified`). Returns the send outcome.
fn set_email(
    store: &IdentityStore,
    user_id: &str,
    value: &str,
) -> Result<Option<&'static str>, String> {
    let current = store.emails_of(user_id);
    let norm = if value.trim().is_empty() {
        None
    } else {
        Some(normalize("email", value).ok_or("Enter a valid email address")?)
    };
    let known = current.iter().any(|c| Some(&c.value_norm) == norm.as_ref());
    let mut removed = false;
    for c in &current {
        let same = Some(&c.value_norm) == norm.as_ref();
        if !same && (norm.is_none() || !c.verified()) {
            removed |= store.remove_identifier(&c.id);
        }
    }
    let Some(norm) = norm.filter(|_| !known) else {
        if removed {
            store.bump_rev(user_id);
        }
        return Ok(None);
    };
    let added = store
        .add_identifier(user_id, "email", &norm, None, None)
        .map_err(|e| e.to_string())?;
    store.bump_rev(user_id);
    Ok(Some(send_code(store, &added)))
}

/// Answers one phase-2 identity request, or `None` when it is not one.
pub fn handle(ctx: &Ctx, store: &IdentityStore, message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    if !claims(kind) {
        return None;
    }
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    if let Err(error) = store.sync_file(ctx.home) {
        tracing::warn!(%error, "identity sync failed");
    }
    for user in attest::drain_inbox(ctx.home, store) {
        changed(&user);
    }
    let mut caller = Caller::of(ctx, store);
    let field = |k: &str| message.get(k).and_then(Value::as_str);
    let result: Result<Value, String> = (|| match kind {
        "profile.get.request" => Ok(profile(ctx, store, &caller)),
        "profile.update.request" => {
            caller.require_developer()?;
            let name = field("displayName").map(clean_name).transpose()?;
            let device_name = field("deviceName").map(clean_name).transpose()?;
            let email = field("email");
            // Validate everything before writing anything, so a bad email never half-applies.
            if let Some(e) = email.filter(|e| !e.trim().is_empty()) {
                normalize("email", e).ok_or("Enter a valid email address")?;
            }
            if let Some(devices) = ctx
                .devices
                .filter(|_| device_name.as_deref().is_some_and(|n| !n.is_empty()))
            {
                devices.writable()?;
            }
            let mut outcome = None;
            if name.as_deref().is_some_and(|n| !n.is_empty())
                || email.is_some_and(|e| !e.trim().is_empty())
            {
                caller.ensure_user(store, name.as_deref())?;
            }
            if let Some(user) = caller.user_id.clone() {
                if let Some(n) = name.as_deref().filter(|n| !n.is_empty()) {
                    store.set_display_name(&user, n);
                }
                if let Some(e) = email {
                    outcome = set_email(store, &user, e)?;
                }
                changed(&user);
            }
            if let (Some(n), Some(id)) = (
                device_name.filter(|n| !n.is_empty()),
                caller.device_id.as_deref(),
            ) {
                if let Some(devices) = ctx.devices {
                    devices.rename(id, &n);
                }
                store.set_device_name(id, &n);
                if let Some(user) = &caller.user_id {
                    changed(user);
                }
            }
            let mut out = profile(ctx, store, &caller);
            out["emailVerification"] = json!(outcome);
            Ok(out)
        }
        "identifier.add.request" => {
            caller.require_developer()?;
            let id_kind = field("kind").unwrap_or("").trim().to_lowercase();
            if id_kind.is_empty() || id_kind.len() > 40 {
                return Err("Unknown identifier kind".into());
            }
            let raw = field("value").unwrap_or("");
            let user = caller.ensure_user(store, None)?;
            if id_kind == "email" {
                // An empty value here must not fall through to set_email's "clear" path.
                let norm = normalize("email", raw).ok_or("Enter a valid email address")?;
                let sent = set_email(store, &user, raw)?;
                let identifier = store
                    .emails_of(&user)
                    .into_iter()
                    .find(|i| i.value_norm == norm)
                    .ok_or("Enter a valid email address")?;
                changed(&user);
                return Ok(json!({ "identifier": identifier_wire(store, &identifier),
                    "method": "otp", "sent": sent, "instruction": Value::Null }));
            }
            let value = if raw.trim().is_empty() {
                String::new()
            } else {
                normalize(&id_kind, raw).ok_or("Invalid value for that identifier")?
            };
            let verifier = attest::verifier_for(ctx.home, &id_kind);
            let code = verifier.as_ref().map(|_| new_link_code());
            if code.is_none() && value.is_empty() {
                return Err("No plugin on this host can verify that kind; enter a value to keep it unverified".into());
            }
            // A fresh link replaces an older unfinished one of the same kind.
            for old in store.identifiers(&user) {
                if old.kind == id_kind && !old.verified() && old.link_code.is_some() {
                    store.remove_identifier(&old.id);
                }
            }
            let identifier = store
                .add_identifier(&user, &id_kind, &value, None, code.as_deref())
                .map_err(|e| e.to_string())?;
            store.bump_rev(&user);
            changed(&user);
            let instruction = code.as_ref().map(|c| match id_kind.as_str() {
                "discord" => {
                    format!("Send `!frogg link {c}` in a channel of the Frogg Discord server (not a DM) within 15 minutes.")
                }
                _ => format!(
                    "Finish linking with the {} plugin using code {c} within 15 minutes.",
                    verifier.clone().unwrap_or_default()
                ),
            });
            Ok(json!({ "identifier": identifier_wire(store, &identifier),
                "method": if code.is_some() { "plugin" } else { "none" },
                "sent": Value::Null, "instruction": instruction }))
        }
        "identifier.send_otp.request" => {
            caller.require_developer()?;
            let identifier = caller.owned(store, field("identifierId").unwrap_or(""))?;
            if identifier.kind != "email" || identifier.verified() {
                return Err("Nothing to send for that identifier".into());
            }
            match send_code(store, &identifier) {
                "sent" => Ok(json!({ "sent": true })),
                "no_mailer" => Err("This host has no mailer set up (Settings › Email)".into()),
                "rate_limited" => Err("Too many codes sent; try again in an hour".into()),
                _ => Err("The code could not be sent".into()),
            }
        }
        "identifier.verify_otp.request" => {
            caller.require_developer()?;
            let identifier = caller.owned(store, field("identifierId").unwrap_or(""))?;
            match store.check_otp(&identifier.id, field("code").unwrap_or("")) {
                OtpCheck::Verified => {
                    let verified =
                        store.mark_verified(&identifier.id, "email_otp", None, None, None)?;
                    attest::after_verified(store, &verified);
                    changed(&verified.user_id);
                    Ok(json!({ "verified": true, "attemptsLeft": 0 }))
                }
                OtpCheck::Wrong { attempts_left } => {
                    Ok(json!({ "verified": false, "attemptsLeft": attempts_left }))
                }
                OtpCheck::Expired | OtpCheck::NoCode => {
                    Err("That code has expired; send a new one".into())
                }
            }
        }
        "identifier.remove.request" => {
            caller.require_developer()?;
            let identifier = caller.owned(store, field("identifierId").unwrap_or(""))?;
            let removed = store.remove_identifier(&identifier.id);
            store.bump_rev(&identifier.user_id);
            store.audit(
                Some(&identifier.user_id),
                "identifier.removed",
                json!({ "identifierId": identifier.id, "kind": identifier.kind }),
            );
            changed(&identifier.user_id);
            Ok(json!({ "removed": removed }))
        }
        "identifier.attest.request" => {
            let env: Envelope = serde_json::from_value(message.clone())
                .map_err(|_| "Expected pluginId, payload and signature")?;
            let verified = attest::accept(ctx.home, store, &env)?;
            changed(&verified.user_id);
            Ok(json!({ "verified": true }))
        }
        "email.config.get.request" => {
            if caller.level != Role::Owner {
                return Err("Only an owner device can see the mail settings".into());
            }
            Ok(SmtpConfig::to_wire(SmtpConfig::load(store).as_ref()))
        }
        "email.config.set.request" => {
            if caller.level != Role::Owner {
                return Err("Only an owner device can change the mail settings".into());
            }
            if field("host").unwrap_or("").trim().is_empty() {
                SmtpConfig::clear(store);
                return Ok(SmtpConfig::to_wire(None));
            }
            let previous = SmtpConfig::load(store).unwrap_or_default();
            let mut config = SmtpConfig {
                host: field("host").unwrap_or("").trim().to_string(),
                port: message
                    .get("port")
                    .and_then(Value::as_u64)
                    .and_then(|p| u16::try_from(p).ok())
                    .unwrap_or(587),
                security: field("security").unwrap_or("starttls").to_string(),
                username: field("username").unwrap_or("").trim().to_string(),
                password: field("password").unwrap_or("").to_string(),
                from: field("from").unwrap_or("").trim().to_string(),
            };
            if field("password").is_none() && !previous.password.is_empty() {
                // The saved password goes only where it was saved for: the caller may not know it.
                if config.same_sign_in(&previous) {
                    config.password = previous.password;
                } else if !config.username.is_empty() {
                    return Err("Enter the password again: the saved one is only for the server, port, security and username it was saved with".into());
                }
            }
            config.validate()?;
            config.save(store);
            store.audit(
                caller.user_id.as_deref(),
                "email.config.set",
                json!({ "host": config.host }),
            );
            Ok(SmtpConfig::to_wire(Some(&config)))
        }
        "email.config.test.request" => {
            if caller.level != Role::Owner {
                return Err("Only an owner device can test the mail settings".into());
            }
            let config = SmtpConfig::load(store).ok_or("Save the mail settings first")?;
            let to =
                normalize("email", field("to").unwrap_or("")).ok_or("Enter a valid address")?;
            mailer::send_blocking(
                &config,
                &to,
                "Frogg test mail",
                "Mail from your Frogg host works.",
            )?;
            Ok(json!({ "sent": true }))
        }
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
    use std::path::{Path, PathBuf};

    fn home(creds: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-profile-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let creds: Vec<Value> = creds
            .iter()
            .map(|(id, role)| json!({ "id": id, "sha256": format!("{id}aa"), "createdAt": "t", "name": format!("{id} laptop"), "role": role, "pairedVia": "code" }))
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
    fn empty_profile_until_opt_in() {
        let home = home(&[("crd_d", "operator")]);
        let store = IdentityStore::open(&home).unwrap();
        let p = run(
            &home,
            &store,
            "crd_d",
            json!({ "type": "profile.get.request" }),
        );
        assert_eq!(p["userId"], Value::Null);
        assert_eq!(p["deviceName"], "crd_d laptop");
        assert_eq!(p["emailDelivery"], false);
        assert_eq!(store.devices()[0].user_id, None);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn update_creates_user_and_email_stays_unverified_without_mailer() {
        let home = home(&[("crd_d", "operator"), ("crd_v", "viewer")]);
        let store = IdentityStore::open(&home).unwrap();
        let p = run(
            &home,
            &store,
            "crd_v",
            json!({ "type": "profile.update.request", "displayName": "Ada" }),
        );
        assert_eq!(p["error"], "Viewer devices cannot edit profiles");
        let p = run(
            &home,
            &store,
            "crd_d",
            json!({ "type": "profile.update.request",
            "displayName": "Ada", "email": "Ada@Example.dev", "deviceName": "Ada's Mac" }),
        );
        assert_eq!(p["error"], Value::Null, "{p}");
        assert_eq!(p["displayName"], "Ada");
        assert_eq!(p["deviceName"], "Ada's Mac");
        assert_eq!(p["emailVerification"], "no_mailer");
        assert_eq!(p["identifiers"][0]["value"], "ada@example.dev");
        assert_eq!(p["identifiers"][0]["state"], "unverified");
        let user = p["userId"].as_str().unwrap().to_string();
        assert_eq!(
            store.device("crd_d").unwrap().user_id.as_deref(),
            Some(user.as_str())
        );
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn otp_verifies_only_the_callers_identifier() {
        let home = home(&[("crd_a", "operator"), ("crd_b", "operator")]);
        let store = IdentityStore::open(&home).unwrap();
        let p = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "profile.update.request", "email": "ada@example.dev" }),
        );
        let id = p["identifiers"][0]["id"].as_str().unwrap().to_string();
        let code = store.issue_otp(&store.identifier(&id).unwrap()).unwrap();
        let other = run(
            &home,
            &store,
            "crd_b",
            json!({ "type": "identifier.verify_otp.request", "identifierId": id, "code": code }),
        );
        assert_eq!(other["error"], "Unknown identifier");
        let ok = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "identifier.verify_otp.request", "identifierId": id, "code": code }),
        );
        assert_eq!(ok["verified"], true, "{ok}");
        assert!(store.identifier(&id).unwrap().verified());
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn a_verified_email_stays_until_the_new_one_is_confirmed() {
        let home = home(&[("crd_a", "operator")]);
        let store = IdentityStore::open(&home).unwrap();
        let set = |email: &str| {
            run(
                &home,
                &store,
                "crd_a",
                json!({ "type": "profile.update.request", "email": email }),
            )
        };
        let emails = |p: &Value| -> Vec<(String, bool)> {
            let list = p["identifiers"].as_array().unwrap().iter();
            list.map(|i| {
                let value = i["value"].as_str().unwrap().to_string();
                (value, i["state"] == "verified")
            })
            .collect()
        };
        let verify = |id: &str| {
            let code = store.issue_otp(&store.identifier(id).unwrap()).unwrap();
            run(
                &home,
                &store,
                "crd_a",
                json!({ "type": "identifier.verify_otp.request", "identifierId": id, "code": code }),
            )
        };
        let p = set("ada@example.dev");
        verify(p["identifiers"][0]["id"].as_str().unwrap());

        let p = set("typo@example.dev");
        let old = ("ada@example.dev".to_string(), true);
        assert_eq!(
            emails(&p),
            [("typo@example.dev".to_string(), false), old.clone()]
        );
        // Another change replaces the unconfirmed one.
        let p = set("new@example.dev");
        assert_eq!(
            emails(&p),
            [("new@example.dev".to_string(), false), old.clone()]
        );
        // Going back to the verified one drops the change.
        assert_eq!(emails(&set("ada@example.dev")), [old]);
        let p = set("new@example.dev");
        assert_eq!(
            verify(p["identifiers"][0]["id"].as_str().unwrap())["verified"],
            true
        );
        let p = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "profile.get.request" }),
        );
        assert_eq!(emails(&p), [("new@example.dev".to_string(), true)]);
        assert!(emails(&set("")).is_empty());
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn discord_link_needs_a_verifier() {
        let home = home(&[("crd_a", "operator")]);
        let store = IdentityStore::open(&home).unwrap();
        let p = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "identifier.add.request", "kind": "discord" }),
        );
        assert!(p["error"].as_str().unwrap().contains("No plugin"));
        std::fs::write(
            attest::verifiers_path(&home),
            json!({ "verifiers": { "frogg.discord": { "publicKey": crate::plugins::signing::generate_key_pair().public_key, "kinds": ["discord"] } } }).to_string(),
        )
        .unwrap();
        let p = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "identifier.add.request", "kind": "discord" }),
        );
        assert_eq!(p["method"], "plugin", "{p}");
        assert_eq!(p["identifier"]["state"], "pending");
        assert_eq!(p["identifier"]["linkCode"].as_str().unwrap().len(), 8);
        assert!(p["instruction"].as_str().unwrap().contains("!frogg link"));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn mail_settings_are_owner_only_and_hide_the_password() {
        let home = home(&[("crd_o", "owner"), ("crd_d", "operator")]);
        let store = IdentityStore::open(&home).unwrap();
        let set = json!({ "type": "email.config.set.request", "host": "smtp.example.com", "port": 465,
            "security": "tls", "username": "u", "password": "secret", "from": "frogg@example.com" });
        assert!(run(&home, &store, "crd_d", set.clone())["error"].is_string());
        let p = run(&home, &store, "crd_o", set);
        assert_eq!(p["hasPassword"], true);
        assert!(p.get("password").is_none());
        let p = run(
            &home,
            &store,
            "crd_o",
            json!({ "type": "email.config.set.request",
            "host": "smtp.example.com", "port": 465, "security": "tls", "username": "u", "from": "frogg@example.com" }),
        );
        assert_eq!(p["hasPassword"], true, "omitted password keeps the old one");
        for (key, value) in [
            ("host", json!("mail.example.org")),
            ("port", json!(587)),
            ("security", json!("starttls")),
            ("username", json!("other")),
        ] {
            let mut moved = json!({ "type": "email.config.set.request", "host": "smtp.example.com",
                "port": 465, "security": "tls", "username": "u", "from": "frogg@example.com" });
            moved[key] = value;
            let p = run(&home, &store, "crd_o", moved.clone());
            assert!(
                p["error"].as_str().unwrap().contains("password again"),
                "{key}: {p}"
            );
            let kept = SmtpConfig::load(&store).unwrap();
            assert_eq!((kept.host.as_str(), kept.port), ("smtp.example.com", 465));
            // Without a sign-in there is nothing to send, and nothing is kept.
            if key == "host" {
                moved["username"] = json!("");
                let p = run(&home, &store, "crd_o", moved);
                assert_eq!(p["hasPassword"], false, "{p}");
                kept.save(&store);
            }
        }
        let p = run(
            &home,
            &store,
            "crd_d",
            json!({ "type": "profile.get.request" }),
        );
        assert_eq!(p["emailDelivery"], true);
        std::fs::remove_dir_all(&home).ok();
    }
}
