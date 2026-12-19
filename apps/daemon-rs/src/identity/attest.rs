//! Plugin attestation: a plugin (the Discord listener first) vouches that the person
//! holding a link code controls an outside account, signing with its registered key.
//!
//! Registered keys: `$FROGG_HOME/identity/verifiers.json`
//! `{ "verifiers": { "frogg.discord": { "publicKey": "<b64 ed25519>", "kinds": ["discord"] } } }`.
//! An attestation is `{ pluginId, payload, signature }` where `payload` is the JSON text
//! `{ kind, value, display?, code, iat, nonce }` (`iat` in Unix seconds) and `signature`
//! is the base64 Ed25519 signature of exactly those bytes. Accepted when the key and
//! signature check out, `iat` is within five minutes, the nonce is new, the plugin may
//! verify that kind, and the code names a live pending link. Plugins on the host drop
//! attestations into `$FROGG_HOME/identity/attest-inbox/`; `identifier.attest` takes one
//! over the socket too.
//!
//! On success the identifier turns verified and past messages from that account are
//! re-stamped to the user (one audit event with the count).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{json, Value};

use super::identifiers::{normalize, Identifier};
use super::IdentityStore;
use crate::plugins::signing::verify_index_signature;

const MAX_SKEW_SECS: i64 = 300;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Verifier {
    pub public_key: String,
    #[serde(default)]
    pub kinds: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    pub plugin_id: String,
    pub payload: String,
    pub signature: String,
}

#[derive(Debug, Deserialize)]
struct Claim {
    kind: String,
    value: String,
    #[serde(default)]
    display: Option<String>,
    code: String,
    iat: i64,
    nonce: String,
}

pub fn verifiers_path(home: &Path) -> PathBuf {
    home.join("identity").join("verifiers.json")
}

pub fn inbox_dir(home: &Path) -> PathBuf {
    home.join("identity").join("attest-inbox")
}

/// Registered verifiers, by plugin id.
pub fn verifiers(home: &Path) -> Vec<(String, Verifier)> {
    let Some(file) = std::fs::read_to_string(verifiers_path(home))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    else {
        return Vec::new();
    };
    file.get("verifiers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(id, v)| Some((id.clone(), serde_json::from_value(v.clone()).ok()?)))
        .collect()
}

/// Plugins that can verify `kind`.
pub fn verifier_for(home: &Path, kind: &str) -> Option<String> {
    verifiers(home)
        .into_iter()
        .find(|(_, v)| v.kinds.iter().any(|k| k == kind))
        .map(|(id, _)| id)
}

/// Re-stamps past `user_message` rows whose sender is `principal` to `user`; returns
/// the count. Installed by the agent hub; absent (0) without one.
pub type Restamp = dyn Fn(&str, &str, &str) -> usize + Send + Sync;

static RESTAMP: OnceLock<Box<Restamp>> = OnceLock::new();

pub fn install_restamp(hook: Box<Restamp>) {
    let _ = RESTAMP.set(hook);
}

/// After `identifier` turned verified: re-stamp history from it and audit the count.
pub fn after_verified(store: &IdentityStore, identifier: &Identifier) {
    let name = store
        .user(&identifier.user_id)
        .map(|u| u.display_name)
        .unwrap_or_default();
    let principal = format!("{}:{}", identifier.kind, identifier.value_norm);
    let restamped = if identifier.kind == "email" {
        0
    } else {
        RESTAMP
            .get()
            .map(|hook| hook(&principal, &identifier.user_id, &name))
            .unwrap_or(0)
    };
    store.audit(
        Some(&identifier.user_id),
        "identifier.verified",
        json!({
            "identifierId": identifier.id, "kind": identifier.kind,
            "verifier": identifier.verifier, "restamped": restamped,
        }),
    );
}

fn now_secs() -> i64 {
    super::store::now_ms() / 1000
}

/// Checks and applies one attestation. Returns the verified identifier.
pub fn accept(home: &Path, store: &IdentityStore, env: &Envelope) -> Result<Identifier, String> {
    let verifier = verifiers(home)
        .into_iter()
        .find(|(id, _)| *id == env.plugin_id)
        .map(|(_, v)| v)
        .ok_or("Unknown verifier plugin")?;
    if !verify_index_signature(env.payload.as_bytes(), &env.signature, &verifier.public_key) {
        return Err("Bad attestation signature".into());
    }
    let claim: Claim =
        serde_json::from_str(&env.payload).map_err(|_| "Malformed attestation payload")?;
    if (now_secs() - claim.iat).abs() > MAX_SKEW_SECS {
        return Err("Attestation expired".into());
    }
    if claim.nonce.len() < 16 || !store.use_nonce(&format!("{}:{}", env.plugin_id, claim.nonce)) {
        return Err("Attestation replayed".into());
    }
    if !verifier.kinds.iter().any(|k| *k == claim.kind) {
        return Err("This plugin may not verify that kind".into());
    }
    let value = normalize(&claim.kind, &claim.value).ok_or("Invalid identifier value")?;
    let pending = store
        .pending_by_code(&claim.kind, &claim.code)
        .ok_or("Unknown or expired link code")?;
    if !pending.value_norm.is_empty() && pending.value_norm != value {
        return Err("The link code was issued for a different account".into());
    }
    let display = claim
        .display
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty() && d.len() <= 100);
    let verified = store.mark_verified(
        &pending.id,
        &env.plugin_id,
        Some(&value),
        display,
        Some(
            json!({ "pluginId": env.plugin_id, "payload": env.payload, "signature": env.signature })
                .to_string()
                .as_bytes(),
        ),
    )?;
    after_verified(store, &verified);
    Ok(verified)
}

/// Applies every attestation waiting in the inbox (each file is consumed whatever the
/// outcome). Returns the users whose profile changed.
pub fn drain_inbox(home: &Path, store: &IdentityStore) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(inbox_dir(home)) else {
        return Vec::new();
    };
    let mut changed = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let raw = std::fs::read_to_string(&path);
        let _ = std::fs::remove_file(&path);
        let result = raw
            .map_err(|e| e.to_string())
            .and_then(|r| serde_json::from_str::<Envelope>(&r).map_err(|e| e.to_string()))
            .and_then(|env| accept(home, store, &env));
        match result {
            Ok(identifier) => {
                tracing::info!(kind = %identifier.kind, "identifier verified by plugin attestation");
                changed.push(identifier.user_id);
            }
            Err(error) => tracing::warn!(%error, file = %path.display(), "attestation rejected"),
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::signing::{generate_key_pair, sign_index};

    fn home_with_key() -> (PathBuf, String) {
        let home = std::env::temp_dir().join(format!("frogg-attest-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(home.join("identity")).unwrap();
        let keys = generate_key_pair();
        std::fs::write(
            verifiers_path(&home),
            json!({ "verifiers": { "frogg.discord": { "publicKey": keys.public_key, "kinds": ["discord"] } } })
                .to_string(),
        )
        .unwrap();
        (home, keys.private_key)
    }

    fn envelope(key: &str, code: &str, value: &str, iat: i64, nonce: &str) -> Envelope {
        let payload = json!({ "kind": "discord", "value": value, "display": "ada", "code": code,
            "iat": iat, "nonce": nonce })
        .to_string();
        Envelope {
            plugin_id: "frogg.discord".into(),
            signature: sign_index(payload.as_bytes(), key).unwrap(),
            payload,
        }
    }

    #[test]
    fn accepts_a_signed_fresh_attestation_once() {
        let (home, key) = home_with_key();
        let store = IdentityStore::open_in_memory().unwrap();
        let user = store.create_user("Ada").unwrap();
        let pending = store
            .add_identifier(&user.id, "discord", "", None, Some("ABCD2345"))
            .unwrap();
        let env = envelope(
            &key,
            "abcd2345",
            "109312345678904412",
            now_secs(),
            "nonce-0123456789ab",
        );
        let ok = accept(&home, &store, &env).unwrap();
        assert_eq!(ok.id, pending.id);
        assert!(ok.verified());
        assert_eq!(ok.value_norm, "109312345678904412");
        assert_eq!(ok.display.as_deref(), Some("ada"));
        // Replay: the code is used up and the nonce seen.
        assert!(accept(&home, &store, &env).is_err());
        assert_eq!(store.audit_events()[0].0, "identifier.verified");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn rejects_bad_signature_stale_iat_and_unknown_plugins() {
        let (home, key) = home_with_key();
        let store = IdentityStore::open_in_memory().unwrap();
        let user = store.create_user("Ada").unwrap();
        store
            .add_identifier(&user.id, "discord", "", None, Some("ABCD2345"))
            .unwrap();
        let mut env = envelope(
            &key,
            "ABCD2345",
            "109312345678904412",
            now_secs(),
            "nonce-aaaaaaaaaaaa",
        );
        env.payload = env.payload.replace("ada", "eve");
        assert_eq!(
            accept(&home, &store, &env).unwrap_err(),
            "Bad attestation signature"
        );
        let stale = envelope(
            &key,
            "ABCD2345",
            "109312345678904412",
            now_secs() - 3600,
            "nonce-bbbbbbbbbbbb",
        );
        assert_eq!(
            accept(&home, &store, &stale).unwrap_err(),
            "Attestation expired"
        );
        let mut other = envelope(
            &key,
            "ABCD2345",
            "109312345678904412",
            now_secs(),
            "nonce-cccccccccccc",
        );
        other.plugin_id = "frogg.evil".into();
        assert_eq!(
            accept(&home, &store, &other).unwrap_err(),
            "Unknown verifier plugin"
        );
        let wrong_code = envelope(
            &key,
            "ZZZZ2345",
            "109312345678904412",
            now_secs(),
            "nonce-dddddddddddd",
        );
        assert!(accept(&home, &store, &wrong_code).is_err());
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn inbox_files_are_consumed() {
        let (home, key) = home_with_key();
        let store = IdentityStore::open_in_memory().unwrap();
        let user = store.create_user("Ada").unwrap();
        store
            .add_identifier(&user.id, "discord", "", None, Some("ABCD2345"))
            .unwrap();
        let env = envelope(
            &key,
            "ABCD2345",
            "109312345678904412",
            now_secs(),
            "nonce-eeeeeeeeeeee",
        );
        std::fs::create_dir_all(inbox_dir(&home)).unwrap();
        std::fs::write(
            inbox_dir(&home).join("a.json"),
            json!({ "pluginId": env.plugin_id, "payload": env.payload, "signature": env.signature })
                .to_string(),
        )
        .unwrap();
        std::fs::write(inbox_dir(&home).join("junk.json"), "not json").unwrap();
        assert_eq!(drain_inbox(&home, &store), vec![user.id.clone()]);
        assert_eq!(std::fs::read_dir(inbox_dir(&home)).unwrap().count(), 0);
        std::fs::remove_dir_all(&home).ok();
    }
}
