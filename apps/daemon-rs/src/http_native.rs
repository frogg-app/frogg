//! Native discovery and setup HTTP bodies (phase 2 of rust-daemon-full-port.md).
//!
//! `/api/identity` mirrors `identity-route.ts`; `/api/setup/status` mirrors the
//! public shape of `createSetupStatusHandler` in `setup-routes.ts` and is served
//! here only when `FROGG_RS_NATIVE_STORE` is on and the caller sends no
//! `Authorization` header (owner callers get security posture, which Node owns).
//!
//! `/api/setup/claim` and `/api/setup/request[/:pollId]` are served over the
//! session channel (`device_access.rs`), and the pairing-code pages by the front
//! (`pair_page.rs`). Still proxied: `/api/auth/login` (mints a device) and
//! `/api/identity/proof` (relay E2EE, phase 5); `/api/setup/offer` is gated and
//! rendered here but the worker issues the offer into its store.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use crate::auth::AuthConfig;

/// Distinct hello `clientId`s on live sockets: Node's
/// `getConnectedClientCount` counts sessions, and a session is one client id.
fn clients() -> &'static Mutex<HashMap<String, usize>> {
    static CLIENTS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    CLIENTS.get_or_init(Default::default)
}

pub fn connected_clients() -> usize {
    clients().lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// One socket's registration; unregisters on drop, whatever ends the socket.
#[derive(Default)]
pub struct Presence {
    client_id: Option<String>,
}

impl Presence {
    /// Called after each frame with the session's client id, once known.
    pub fn observe(&mut self, client_id: Option<&str>) {
        let Some(id) = client_id else { return };
        if self.client_id.as_deref() == Some(id) {
            return;
        }
        let mut map = clients().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(previous) = self.client_id.take() {
            release(&mut map, &previous);
        }
        *map.entry(id.to_string()).or_insert(0) += 1;
        self.client_id = Some(id.to_string());
    }
}

fn release(map: &mut HashMap<String, usize>, id: &str) {
    if let Some(count) = map.get_mut(id) {
        *count -= 1;
        if *count == 0 {
            map.remove(id);
        }
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        if let Some(id) = self.client_id.take() {
            release(
                &mut clients().lock().unwrap_or_else(|e| e.into_inner()),
                &id,
            );
        }
    }
}

/// `isDaemonClaimed`: a password counts, unlike `AuthConfig::is_claimed`.
pub fn daemon_claimed(auth: &AuthConfig) -> bool {
    auth.password_hash.is_some() || auth.is_claimed()
}

/// `daemonHostname`: `FROGG_HOSTNAME` overrides the machine name.
pub fn hostname_override() -> Option<String> {
    std::env::var("FROGG_HOSTNAME")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
}

pub struct IdentityInput<'a> {
    pub brand: Value,
    pub server_id: &'a str,
    pub hostname: &'a str,
    pub version: &'a str,
    pub listen: &'a str,
    pub connected_clients: usize,
}

/// `describeDaemonIdentity`, field for field and in the same order.
pub fn identity_body(input: IdentityInput<'_>, auth: &AuthConfig) -> Value {
    json!({
        "product": "frogg",
        "brand": input.brand,
        "serverId": input.server_id,
        "hostname": input.hostname,
        "version": input.version,
        "listen": input.listen,
        "connectedClients": input.connected_clients,
        // Every device registers, whatever its network, so an unclaimed daemon asks everyone.
        "pairingRequired": !daemon_claimed(auth),
        // `requestNeedsBearer` is unconditionally true.
        "credentialRequired": true,
        // `access.trustLan()` already folds claim mode in.
        "lanTrusted": auth.trust_lan && !auth.claim_mode,
    })
}

/// The unauthenticated `/api/setup/status` body.
pub fn setup_status_body(auth: &AuthConfig) -> Value {
    let claimed = daemon_claimed(auth);
    json!({ "claimed": claimed, "pairingRequired": !claimed })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{Device, Role};

    fn device() -> Device {
        Device {
            sha256: "0".repeat(64),
            role: Role::Owner,
        }
    }

    // identity-route.test.ts
    #[test]
    fn identity_matches_the_ts_shape_and_order() {
        let body = identity_body(
            IdentityInput {
                brand: json!({"name": "Frogg"}),
                server_id: "srv_1",
                hostname: "box",
                version: "1.2.3",
                listen: "0.0.0.0:6767",
                connected_clients: 2,
            },
            &AuthConfig {
                trusted_proxies: Default::default(),
                trust_lan: true,
                ..Default::default()
            },
        );
        let keys: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys,
            [
                "product",
                "brand",
                "serverId",
                "hostname",
                "version",
                "listen",
                "connectedClients",
                "pairingRequired",
                "credentialRequired",
                "lanTrusted"
            ]
        );
        assert_eq!(body["pairingRequired"], true);
        assert_eq!(body["credentialRequired"], true);
        assert_eq!(body["lanTrusted"], true);
        assert_eq!(body["connectedClients"], 2);
    }

    #[test]
    fn a_password_or_a_device_claims_and_claim_mode_drops_lan_trust() {
        let password = AuthConfig {
            trusted_proxies: Default::default(),
            password_hash: Some("$2b$x".into()),
            ..Default::default()
        };
        assert_eq!(
            setup_status_body(&password),
            json!({"claimed": true, "pairingRequired": false})
        );
        let paired = AuthConfig {
            trusted_proxies: Default::default(),
            devices: vec![device()],
            ..Default::default()
        };
        assert_eq!(setup_status_body(&paired)["claimed"], true);
        let latched = AuthConfig {
            trusted_proxies: Default::default(),
            claimed_at: true,
            ..Default::default()
        };
        assert_eq!(setup_status_body(&latched)["claimed"], true);
        assert_eq!(
            setup_status_body(&AuthConfig::default()),
            json!({"claimed": false, "pairingRequired": true})
        );
        let claim_mode = AuthConfig {
            trusted_proxies: Default::default(),
            trust_lan: true,
            claim_mode: true,
            ..Default::default()
        };
        let input = IdentityInput {
            brand: Value::Null,
            server_id: "s",
            hostname: "h",
            version: "v",
            listen: "l",
            connected_clients: 0,
        };
        assert_eq!(identity_body(input, &claim_mode)["lanTrusted"], false);
    }

    #[test]
    fn presence_counts_distinct_client_ids_and_releases_on_drop() {
        let id = format!("c-{}", uuid::Uuid::new_v4());
        let before = connected_clients();
        let mut a = Presence::default();
        let mut b = Presence::default();
        a.observe(Some(&id));
        a.observe(Some(&id));
        b.observe(Some(&id));
        // Other tests may run concurrently, so check this id only.
        assert_eq!(clients().lock().unwrap()[&id], 2);
        drop(a);
        assert_eq!(clients().lock().unwrap()[&id], 1);
        drop(b);
        assert!(!clients().lock().unwrap().contains_key(&id));
        let _ = before;
    }
}
