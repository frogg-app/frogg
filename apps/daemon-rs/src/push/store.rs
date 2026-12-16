//! `push/token-store.ts`: Expo push tokens with a renewable lease, kept in
//! `$FROGG_HOME/push-tokens.json` in the same format Node writes, so either daemon reads the
//! other's file.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{json, Value};

/// `PUSH_TOKEN_LEASE_MS`: a token not renewed (heartbeat or registration) in 48 hours lapses.
pub const LEASE_MS: i64 = 48 * 60 * 60 * 1000;

pub struct TokenStore {
    path: PathBuf,
    lease_ms: i64,
    /// token -> expiry (epoch ms). Ordered by insertion in Node; sorted here (order is not
    /// observable beyond the file).
    subscriptions: BTreeMap<String, i64>,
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
                store.subscriptions.insert(token.to_string(), expires);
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
                next.insert(token, now_ms + store.lease_ms);
            }
            store.commit(next);
        }
        tracing::info!(total = store.subscriptions.len(), "Loaded push tokens");
        store
    }

    pub fn renew(&mut self, token: &str, now_ms: i64) {
        let token = token.trim();
        if token.is_empty() {
            return;
        }
        if let Some(expiry) = self.subscriptions.get(token) {
            if expiry - now_ms > self.lease_ms / 2 {
                return;
            }
        }
        let mut next = self.subscriptions.clone();
        next.insert(token.to_string(), now_ms + self.lease_ms);
        self.commit(next);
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
        let active: BTreeMap<String, i64> = self
            .subscriptions
            .iter()
            .filter(|(_, expiry)| **expiry > now_ms)
            .map(|(t, e)| (t.clone(), *e))
            .collect();
        let tokens = active.keys().cloned().collect();
        if active.len() != self.subscriptions.len() {
            self.commit(active);
        }
        tokens
    }

    /// Persists, then adopts `next`; a failed write keeps the previous state, as in Node.
    fn commit(&mut self, next: BTreeMap<String, i64>) {
        let body = json!({
            "subscriptions": next.iter().map(|(token, expiry)| json!({
                "token": token,
                "expiresAt": super::time::format_iso_ms(*expiry),
            })).collect::<Vec<_>>(),
        });
        let text = crate::store::atomic::to_json_pretty(&body) + "\n";
        match crate::store::atomic::write_file_atomic(&self.path, text.as_bytes()) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(
                        &self.path,
                        std::fs::Permissions::from_mode(0o600),
                    );
                }
                self.subscriptions = next;
            }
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
        store.renew(" a ", 1_000);
        store.renew("b", 1_000);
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
    fn migrates_legacy_tokens() {
        let path = temp_file();
        std::fs::write(&path, r#"{"tokens":["x"]}"#).unwrap();
        let mut store = TokenStore::load(path, 5);
        assert_eq!(store.active(6), vec!["x"]);
    }
}
