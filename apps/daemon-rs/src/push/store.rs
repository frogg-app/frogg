//! `push/token-store.ts`: Expo push tokens with a renewable lease, kept in
//! `$FROGG_HOME/push-tokens.json` in the same format Node writes, so either daemon reads the
//! other's file. Each token also carries the paired device that registered it (`deviceId`, absent when
//! unknown and in Node's file), so a notification for one person reaches only their devices.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{json, Value};

/// `PUSH_TOKEN_LEASE_MS`: a token not renewed (heartbeat or registration) in 48 hours lapses.
pub const LEASE_MS: i64 = 48 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq)]
struct Lease {
    /// Epoch ms.
    expires: i64,
    /// The paired device the token belongs to; None when it is not known.
    device: Option<String>,
}

pub struct TokenStore {
    path: PathBuf,
    lease_ms: i64,
    /// By token. Ordered by insertion in Node; sorted here (order is not observable beyond the
    /// file).
    subscriptions: BTreeMap<String, Lease>,
}

impl TokenStore {
    pub fn load(path: PathBuf, now_ms: i64) -> Self {
        let mut store = Self {
            path,
            lease_ms: LEASE_MS,
            subscriptions: BTreeMap::new(),
        };
        let Ok(raw) = std::fs::read_to_string(&store.path) else {
            return store;
        };
        let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
            tracing::warn!("Failed to load push tokens");
            return store;
        };
        for entry in parsed
            .get("subscriptions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let token = entry.get("token").and_then(Value::as_str).map(str::trim);
            let expires = entry
                .get("expiresAt")
                .and_then(Value::as_str)
                .and_then(super::time::parse_iso_ms);
            if let (Some(token), Some(expires)) = (token.filter(|t| !t.is_empty()), expires) {
                let device = entry
                    .get("deviceId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                store
                    .subscriptions
                    .insert(token.to_string(), Lease { expires, device });
            }
        }
        // Legacy `{ tokens: [...] }`: migrated with a fresh lease.
        let legacy: Vec<String> = parsed
            .get("tokens")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        if !legacy.is_empty() {
            let mut next = store.subscriptions.clone();
            for token in legacy {
                next.insert(
                    token,
                    Lease {
                        expires: now_ms + store.lease_ms,
                        device: None,
                    },
                );
            }
            store.commit(next);
        }
        tracing::info!(total = store.subscriptions.len(), "Loaded push tokens");
        store
    }

    /// Renews the token's lease for `device`, the paired device it came in from now.
    pub fn renew(&mut self, token: &str, device: Option<&str>, now_ms: i64) {
        let token = token.trim();
        if token.is_empty() {
            return;
        }
        if let Some(lease) = self.subscriptions.get(token) {
            if lease.expires - now_ms > self.lease_ms / 2 && lease.device.as_deref() == device {
                return;
            }
        }
        let mut next = self.subscriptions.clone();
        next.insert(
            token.to_string(),
            Lease {
                expires: now_ms + self.lease_ms,
                device: device.map(str::to_owned),
            },
        );
        self.commit(next);
    }

    /// Drops every token of the devices `gone` names.
    pub fn revoke_devices(&mut self, gone: impl Fn(&str) -> bool) {
        let mut next = self.subscriptions.clone();
        next.retain(|_, lease| !lease.device.as_deref().is_some_and(&gone));
        if next.len() != self.subscriptions.len() {
            self.commit(next);
        }
    }

    /// Unexpired tokens of the devices `of` names. A token of no known device is never among them.
    pub fn active_of(&self, of: impl Fn(&str) -> bool, now_ms: i64) -> Vec<String> {
        self.subscriptions
            .iter()
            .filter(|(_, lease)| lease.expires > now_ms)
            .filter(|(_, lease)| lease.device.as_deref().is_some_and(&of))
            .map(|(token, _)| token.clone())
            .collect()
    }

    pub fn revoke(&mut self, token: &str) {
        let token = token.trim();
        if !self.subscriptions.contains_key(token) {
            return;
        }
        let mut next = self.subscriptions.clone();
        next.remove(token);
        self.commit(next);
    }

    /// Unexpired tokens; expired ones are pruned from the file.
    pub fn active(&mut self, now_ms: i64) -> Vec<String> {
        let active: BTreeMap<String, Lease> = self
            .subscriptions
            .iter()
            .filter(|(_, lease)| lease.expires > now_ms)
            .map(|(t, l)| (t.clone(), l.clone()))
            .collect();
        let tokens = active.keys().cloned().collect();
        if active.len() != self.subscriptions.len() {
            self.commit(active);
        }
        tokens
    }

    /// Persists, then adopts `next`; a failed write keeps the previous state, as in Node.
    fn commit(&mut self, next: BTreeMap<String, Lease>) {
        let body = json!({
            "subscriptions": next.iter().map(|(token, lease)| {
                let mut entry = json!({
                    "token": token,
                    "expiresAt": super::time::format_iso_ms(lease.expires),
                });
                if let Some(device) = &lease.device {
                    entry["deviceId"] = json!(device);
                }
                entry
            }).collect::<Vec<_>>(),
        });
        let text = crate::store::atomic::to_json_pretty(&body) + "\n";
        match crate::store::atomic::write_private_atomic(&self.path, text.as_bytes()) {
            Ok(()) => self.subscriptions = next,
            Err(error) => tracing::warn!(%error, "Failed to persist push tokens"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-push-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("push-tokens.json")
    }

    #[test]
    fn renews_revokes_and_expires_like_node() {
        let path = temp_file();
        let mut store = TokenStore::load(path.clone(), 0);
        store.renew(" a ", None, 1_000);
        store.renew("b", None, 1_000);
        assert_eq!(store.active(2_000), vec!["a", "b"]);
        store.revoke("b");
        let reloaded = TokenStore::load(path.clone(), 2_000);
        assert_eq!(reloaded.subscriptions.len(), 1);
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["subscriptions"][0]["token"], "a");
        assert_eq!(
            raw["subscriptions"][0]["expiresAt"],
            "1970-01-03T00:00:01.000Z"
        );
        assert!(store.active(1_000 + LEASE_MS).is_empty());
    }

    #[test]
    fn a_token_belongs_to_the_device_that_registered_it_last() {
        let path = temp_file();
        let mut store = TokenStore::load(path.clone(), 0);
        store.renew("a", Some("d1"), 1_000);
        store.renew("b", Some("d2"), 1_000);
        store.renew("c", None, 1_000);
        // Read back from the file, and nothing for a device nobody registered.
        let mut store = TokenStore::load(path.clone(), 1_000);
        assert_eq!(store.active_of(|d| d == "d1", 2_000), vec!["a"]);
        assert_eq!(store.active_of(|_| true, 2_000), vec!["a", "b"]);
        assert!(store.active_of(|_| true, 1_000 + LEASE_MS).is_empty());
        // The lease is young, but the phone paired again as another device.
        store.renew("a", Some("d3"), 1_001);
        assert!(store.active_of(|d| d == "d1", 2_000).is_empty());
        store.revoke_devices(|d| d == "d3");
        assert_eq!(store.active(2_000), vec!["b", "c"]);
        assert_eq!(TokenStore::load(path, 2_000).subscriptions.len(), 2);
    }

    #[test]
    fn migrates_legacy_tokens() {
        let path = temp_file();
        std::fs::write(&path, r#"{"tokens":["x"]}"#).unwrap();
        let mut store = TokenStore::load(path, 5);
        assert_eq!(store.active(6), vec!["x"]);
    }
}
