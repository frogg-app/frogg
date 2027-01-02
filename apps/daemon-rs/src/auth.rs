//! Bearer/origin authorization, ported from `server/auth.ts` and the
//! `verifyWsUpgrade` path in `server/websocket-server.ts`.

use crate::netclass::{self, Locality};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Device roles, ordered so a higher role satisfies a lower requirement.
/// Mirrors `DEVICE_ROLES` in `server/claim-store.ts`.
///
/// The middle level is `developer` on the wire; `operator` (its old name, still what
/// `principals.json` and old clients carry) is read as the same level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    // COMPAT(role-developer): "operator" accepted from old clients and stored files.
    #[serde(alias = "operator")]
    Developer,
    Owner,
}

impl Role {
    /// The wire name for new messages (`developer`, not `operator`).
    pub fn as_wire(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Developer => "developer",
            Role::Owner => "owner",
        }
    }

    /// The name stored in `principals.json` and sent by the legacy `auth.*` RPCs and
    /// `server_info`, which old apps parse with a closed enum.
    pub fn as_legacy(self) -> &'static str {
        match self {
            Role::Developer => "operator",
            other => other.as_wire(),
        }
    }

    /// Either name.
    pub fn parse(name: &str) -> Option<Role> {
        match name {
            "owner" => Some(Role::Owner),
            "developer" | "operator" => Some(Role::Developer),
            "viewer" => Some(Role::Viewer),
            _ => None,
        }
    }
}

/// One paired device: the sha256 of its credential and the role it carries, plus what
/// the identity store (`identity/`) knows about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub sha256: String,
    pub role: Role,
    /// The user this device belongs to; `None` while unassigned (every device starts so).
    pub user_id: Option<String>,
    /// Ed25519 signing key the client registered, if any.
    pub pubkey: Option<[u8; 32]>,
    /// Bumped on every revoke; grants signed under an older epoch are void.
    pub key_epoch: u32,
}

impl Device {
    pub fn new(sha256: impl Into<String>, role: Role) -> Self {
        Self {
            sha256: sha256.into(),
            role,
            user_id: None,
            pubkey: None,
            key_epoch: 0,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct AuthConfig {
    /// scrypt (or legacy bcrypt) hash of the daemon password; check it with
    /// [`verify_password`], never one format alone.
    pub password_hash: Option<String>,
    /// Paired devices from `principals.json`.
    pub devices: Vec<Device>,
    /// `principals.json` `claimedAt`: the claim latch. Once claimed, a daemon
    /// stays claimed after every device is revoked, until a local reset.
    pub claimed_at: bool,
    /// Contents of `$FROGG_HOME/local-token`, honoured from loopback only.
    pub local_token: Option<String>,
    pub trust_lan: bool,
    /// Claim mode switches LAN trust off, as `access-policy.ts` does.
    pub claim_mode: bool,
    /// `trustedProxies`: whose X-Forwarded-For is believed when resolving the caller.
    pub trusted_proxies: netclass::TrustedProxies,
    /// Guest mode (`guest_daemon/`): see [`AuthConfig::for_guest`].
    pub guest: bool,
}

/// How an admitted bearer authenticated, for the front's session channel to Node
/// (`front-channel.ts`): Node trusts this and does not check the bearer again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Device,
    LocalToken,
    Password,
}

impl Via {
    pub fn as_header(self) -> &'static str {
        match self {
            Via::Device => "device",
            Via::LocalToken => "local_token",
            Via::Password => "password",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// Admitted, carrying the role the connection acts with.
    Ok(Role),
    Unclaimed,
    MissingToken,
    InvalidToken,
    /// Too many failed attempts from this client; the secret was not checked.
    RateLimited,
}

impl AuthConfig {
    /// What a guest daemon admits, whatever its files and environment say: devices, as developers
    /// at most. No password, no local token, and never open for claiming.
    pub fn for_guest(mut self) -> Self {
        self.guest = true;
        self.password_hash = None;
        self.local_token = None;
        self.claimed_at = true;
        self.claim_mode = false;
        self.trust_lan = false;
        for device in &mut self.devices {
            device.role = device.role.min(Role::Developer);
        }
        self
    }

    /// Matches `claimStore.isClaimed()`: latched by `claimedAt`, or any device.
    /// A password alone does not claim the daemon.
    pub fn is_claimed(&self) -> bool {
        self.claimed_at || !self.devices.is_empty()
    }

    fn has_secrets(&self) -> bool {
        self.password_hash.is_some() || self.is_claimed()
    }

    /// Mirrors `preDecide` + `finishPassword` (`authorizeBearerSync`). Every
    /// connection carries a credential: a paired device, the local token (loopback
    /// only) or the daemon password. Locality never admits a caller on its own.
    pub fn authorize(&self, client: Locality, token: Option<&str>) -> Decision {
        if let Some(role) = token.and_then(|t| self.known_credential(client, t)) {
            return Decision::Ok(role);
        }
        if !self.has_secrets() {
            return Decision::Unclaimed;
        }
        let Some(token) = token else {
            return Decision::MissingToken;
        };
        // The KDF is deliberately slow; that cost is the point.
        if self.password_matches(token) {
            Decision::Ok(Role::Owner)
        } else {
            Decision::InvalidToken
        }
    }

    /// `authorize` behind the failed-attempt throttle, as `preDecide` and
    /// `finishPassword` in auth.ts: known credentials always pass, a blocked
    /// client is refused before anything else, and a presented token that fails
    /// is recorded against `key` (the resolved client address).
    pub fn authorize_throttled(
        &self,
        limiter: &crate::auth_rate_limit::AuthFailureLimiter,
        key: &str,
        client: Locality,
        token: Option<&str>,
    ) -> Decision {
        if let Some(role) = token.and_then(|t| self.known_credential(client, t)) {
            return Decision::Ok(role);
        }
        let key = netclass::throttle_key(key);
        if limiter.is_blocked(&key) {
            return Decision::RateLimited;
        }
        let decision = self.authorize(client, token);
        if token.is_some() {
            match decision {
                Decision::Ok(_) => limiter.record_success(&key),
                Decision::InvalidToken => limiter.record_failure(&key),
                _ => {}
            }
        }
        decision
    }

    /// A device credential or the loopback-only local token.
    /// Which credential admitted `token`. Only meaningful after `authorize`
    /// returned `Ok` for it: a token that is neither a device nor the local
    /// token can only have passed as the password, so the slow hash is not rerun.
    pub fn via(&self, client: Locality, token: &str) -> Via {
        if match_device(token, &self.devices).is_some() {
            return Via::Device;
        }
        let local = self
            .local_token
            .as_deref()
            .is_some_and(|l| bool::from(l.as_bytes().ct_eq(token.as_bytes())));
        if local && client == Locality::Loopback {
            Via::LocalToken
        } else {
            Via::Password
        }
    }

    fn known_credential(&self, client: Locality, token: &str) -> Option<Role> {
        if let Some(role) = match_device(token, &self.devices) {
            return Some(role);
        }
        let local = self.local_token.as_deref()?;
        (client == Locality::Loopback && bool::from(local.as_bytes().ct_eq(token.as_bytes())))
            .then_some(Role::Owner)
    }
}

impl AuthConfig {
    /// The role of the paired device this token belongs to (`resolveDevice` in auth.ts).
    pub fn device_role(&self, token: &str) -> Option<Role> {
        match_device(token, &self.devices)
    }

    /// The daemon password check alone, without locality or local-token trust.
    pub fn password_matches(&self, token: &str) -> bool {
        self.password_hash
            .as_deref()
            .is_some_and(|hash| verify_password(token, hash))
    }
}

/// `verifyDaemonPasswordSync`: a legacy bcrypt hash or Node's
/// `scrypt$<N>$<r>$<p>$<salt>$<hash>`. Successes are memoised per (hash, token digest), as
/// in Node, so repeated requests do not each pay the KDF.
pub fn verify_password(token: &str, hash: &str) -> bool {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    static VERIFIED: Mutex<VecDeque<[u8; 32]>> = Mutex::new(VecDeque::new());
    let key: [u8; 32] = {
        let mut h = Sha256::new();
        h.update(hash.as_bytes());
        h.update([0]);
        h.update(Sha256::digest(token.as_bytes()));
        h.finalize().into()
    };
    if VERIFIED.lock().unwrap().contains(&key) {
        return true;
    }
    let ok = if hash.starts_with("$2") {
        bcrypt::verify(token, hash).unwrap_or(false)
    } else {
        verify_scrypt(token, hash).unwrap_or(false)
    };
    if ok {
        let mut verified = VERIFIED.lock().unwrap();
        verified.push_back(key);
        while verified.len() > 64 {
            verified.pop_front();
        }
    }
    ok
}

/// Whether [`verify_password`] can check against `hash` as scrypt.
pub fn is_scrypt_hash(hash: &str) -> bool {
    verify_scrypt("", hash).is_some()
}

fn verify_scrypt(token: &str, hash: &str) -> Option<bool> {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let parts: Vec<&str> = hash.split('$').collect();
    let ["scrypt", n, r, p, salt, expected] = parts.as_slice() else {
        return None;
    };
    let n: u64 = n.parse().ok()?;
    if !n.is_power_of_two() || n < 2 {
        return None;
    }
    let params = scrypt::Params::new(
        n.trailing_zeros() as u8,
        r.parse().ok()?,
        p.parse().ok()?,
        32,
    )
    .ok()?;
    let salt = b64.decode(salt).ok()?;
    let expected = b64.decode(expected).ok()?;
    if expected.is_empty() {
        return None;
    }
    let mut actual = vec![0u8; expected.len()];
    scrypt::scrypt(token.as_bytes(), &salt, &params, &mut actual).ok()?;
    Some(bool::from(actual.as_slice().ct_eq(&expected)))
}

/// Constant-time comparison against every device, matching the Node code's
/// deliberate non-short-circuit loop. The last match wins, as in Node.
fn match_device(token: &str, devices: &[Device]) -> Option<Role> {
    let provided = Sha256::digest(token.as_bytes());
    let mut matched = None;
    for device in devices {
        let Ok(expected) = hex_decode(&device.sha256) else {
            continue;
        };
        if expected.len() == provided.len() && bool::from(provided.as_slice().ct_eq(&expected)) {
            matched = Some(device.role);
        }
    }
    matched
}

fn hex_decode(value: &str) -> Result<Vec<u8>, ()> {
    if value.len() % 2 != 0 {
        return Err(());
    }
    (0..value.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&value[i..i + 2], 16).map_err(|_| ()))
        .collect()
}

/// `extractWsBearerProtocol` + `extractWsBearerToken`: the token rides in
/// `Sec-WebSocket-Protocol` as `frogg.bearer.<token>`.
#[cfg(test)]
mod via_tests {
    use super::*;

    #[test]
    fn verifies_node_scrypt_hashes() {
        // scrypt("pw-1", 16 bytes of 7, N=1024, r=8, p=1, 32), as hashDaemonPassword lays it out.
        let hash =
            "scrypt$1024$8$1$BwcHBwcHBwcHBwcHBwcHBw$j_V8ldW7LEBtQ3V422K4iHWokgqNz7P0MV3FY2TqLHY";
        assert!(verify_password("pw-1", hash));
        assert!(verify_password("pw-1", hash));
        assert!(!verify_password("pw-2", hash));
        assert!(!verify_password("pw-1", "scrypt$1000$8$1$AA$AA"));
    }

    #[test]
    fn via_names_the_credential_that_passed() {
        let token = "device-secret";
        let config = AuthConfig {
            trusted_proxies: Default::default(),
            devices: vec![Device::new(
                Sha256::digest(token.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
                Role::Viewer,
            )],
            local_token: Some("local".into()),
            ..AuthConfig::default()
        };
        assert_eq!(config.via(Locality::Public, token), Via::Device);
        assert_eq!(config.via(Locality::Loopback, "local"), Via::LocalToken);
        // The local token never counts from off the machine.
        assert_eq!(config.via(Locality::Public, "local"), Via::Password);
        assert_eq!(config.via(Locality::Public, "pw"), Via::Password);
        assert_eq!(Via::LocalToken.as_header(), "local_token");
    }
}

pub fn extract_ws_bearer_token(header: Option<&str>) -> Option<String> {
    let header = header?;
    for protocol in header.split(',') {
        let trimmed = protocol.trim();
        let mut segments = trimmed.split('.');
        if segments.next() == Some("frogg") && segments.next() == Some("bearer") {
            let rest: Vec<&str> = segments.collect();
            if !rest.is_empty() {
                // The token may itself contain dots; rejoin them.
                return Some(rest.join("."));
            }
        }
    }
    None
}

/// `extractHttpBearerToken`: exactly `Bearer <token>`, one whitespace-separated arg.
pub fn extract_http_bearer_token(header: Option<&str>) -> Option<String> {
    let parts: Vec<&str> = header?.split_whitespace().collect();
    match parts.as_slice() {
        ["Bearer", token] => Some((*token).to_string()),
        _ => None,
    }
}

/// `isWebSocketSameOrigin`: an exact scheme+host match, or loopback-to-loopback
/// on the same port.
pub fn is_same_origin(origin: Option<&str>, request_host: Option<&str>) -> bool {
    let (Some(origin), Some(host)) = (origin, request_host) else {
        return false;
    };
    if origin == format!("http://{host}") || origin == format!("https://{host}") {
        return true;
    }
    let Some((scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    let default_port = match scheme {
        "http" | "ws" => "80",
        "https" | "wss" => "443",
        _ => return false,
    };
    let (origin_host, origin_port) = split_authority(rest, default_port);
    let (host_name, host_port) = split_authority(host, default_port);
    origin_port == host_port
        && netclass::is_loopback_alias(&origin_host)
        && netclass::is_loopback_alias(&host_name)
}

/// Splits `host[:port]`, tolerating a bracketed IPv6 literal.
fn split_authority(value: &str, default_port: &str) -> (String, String) {
    let value = value.split('/').next().unwrap_or(value);
    if let Some(rest) = value.strip_prefix('[') {
        if let Some((host, tail)) = rest.split_once(']') {
            let port = tail.strip_prefix(':').unwrap_or(default_port);
            return (host.to_string(), port.to_string());
        }
    }
    match value.rsplit_once(':') {
        Some((host, port)) if !port.contains(':') => (host.to_string(), port.to_string()),
        // A bare IPv6 literal has many colons and no port.
        _ => (value.to_string(), default_port.to_string()),
    }
}

/// Origins every daemon accepts on top of `daemon.cors.allowedOrigins`, as the Node daemon's
/// `createFixedAllowedOrigins`: the brand's Electron scheme, stock and Frogg Next renderers, the
/// Tauri shells (WebKit `tauri://localhost`, WebView2 `http(s)://tauri.localhost`) and the
/// listener's own http origins.
pub fn fixed_allowed_origins(scheme: &str, listen: &crate::listen::Target) -> Vec<String> {
    let mut origins = vec![
        format!("{scheme}://app"),
        "frogg://app".to_string(),
        "frogg-next://app".to_string(),
        "tauri://localhost".to_string(),
        "http://tauri.localhost".to_string(),
        "https://tauri.localhost".to_string(),
    ];
    if let Some(port) = listen.port() {
        origins.push(format!("http://{listen}"));
        origins.push(format!("http://localhost:{port}"));
        origins.push(format!("http://127.0.0.1:{port}"));
    }
    origins.dedup();
    origins
}

/// The origin half of `verifyWsUpgrade`: no Origin at all is allowed (non-browser
/// clients), otherwise it must be allow-listed or same-origin.
pub fn origin_allowed(
    origin: Option<&str>,
    request_host: Option<&str>,
    allowed: &[String],
) -> bool {
    let Some(origin) = origin else { return true };
    allowed.iter().any(|a| a == "*" || a == origin) || is_same_origin(Some(origin), request_host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_a_ws_bearer_token() {
        assert_eq!(
            extract_ws_bearer_token(Some("frogg.bearer.abc123")).as_deref(),
            Some("abc123")
        );
        // Tokens containing dots (e.g. JWTs) must survive rejoining.
        assert_eq!(
            extract_ws_bearer_token(Some("other, frogg.bearer.a.b.c")).as_deref(),
            Some("a.b.c")
        );
        assert_eq!(extract_ws_bearer_token(Some("frogg.bearer")), None);
        assert_eq!(extract_ws_bearer_token(None), None);
    }

    #[test]
    fn extracts_an_http_bearer_token() {
        assert_eq!(
            extract_http_bearer_token(Some("Bearer tok")).as_deref(),
            Some("tok")
        );
        assert_eq!(extract_http_bearer_token(Some("bearer tok")), None);
        assert_eq!(extract_http_bearer_token(Some("Bearer a b")), None);
    }

    #[test]
    fn an_unclaimed_daemon_asks_loopback_to_pair_too() {
        let cfg = AuthConfig::default();
        assert_eq!(cfg.authorize(Locality::Loopback, None), Decision::Unclaimed);
    }

    #[test]
    fn repeated_bad_tokens_are_throttled_but_paired_devices_still_pass() {
        use crate::auth_rate_limit::AuthFailureLimiter;
        let limiter = AuthFailureLimiter::default();
        let cfg = AuthConfig {
            trusted_proxies: Default::default(),
            devices: vec![device(b"s3cret", Role::Developer)],
            ..Default::default()
        };
        for _ in 0..crate::auth_rate_limit::DEFAULT_MAX_FAILURES {
            assert_eq!(
                cfg.authorize_throttled(&limiter, "1.2.3.4", Locality::Public, Some("wrong")),
                Decision::InvalidToken
            );
        }
        assert_eq!(
            cfg.authorize_throttled(&limiter, "1.2.3.4", Locality::Public, Some("wrong")),
            Decision::RateLimited
        );
        assert_eq!(
            cfg.authorize_throttled(&limiter, "1.2.3.4", Locality::Public, None),
            Decision::RateLimited
        );
        assert_eq!(
            cfg.authorize_throttled(&limiter, "1.2.3.4", Locality::Public, Some("s3cret")),
            Decision::Ok(Role::Developer)
        );
        assert_eq!(
            cfg.authorize_throttled(&limiter, "5.6.7.8", Locality::Public, Some("wrong")),
            Decision::InvalidToken
        );
    }

    #[test]
    fn public_clients_without_secrets_are_unclaimed() {
        let cfg = AuthConfig::default();
        assert_eq!(cfg.authorize(Locality::Public, None), Decision::Unclaimed);
    }

    #[test]
    fn accepts_a_matching_credential_hash() {
        let cfg = AuthConfig {
            trusted_proxies: Default::default(),
            devices: vec![device(b"s3cret", Role::Developer)],
            ..Default::default()
        };
        assert_eq!(
            cfg.authorize(Locality::Public, Some("s3cret")),
            Decision::Ok(Role::Developer)
        );
        assert_eq!(
            cfg.authorize(Locality::Public, Some("wrong")),
            Decision::InvalidToken
        );
        assert_eq!(
            cfg.authorize(Locality::Public, None),
            Decision::MissingToken
        );
    }

    #[test]
    fn accepts_a_bcrypt_password_and_forces_auth_on_loopback() {
        let cfg = AuthConfig {
            trusted_proxies: Default::default(),
            // Cost 4 keeps the test fast; production uses 12.
            password_hash: Some(bcrypt::hash("hunter2", 4).unwrap()),
            ..Default::default()
        };
        assert_eq!(
            cfg.authorize(Locality::Loopback, Some("hunter2")),
            Decision::Ok(Role::Owner)
        );
        assert_eq!(
            cfg.authorize(Locality::Loopback, Some("nope")),
            Decision::InvalidToken
        );
        assert_eq!(
            cfg.authorize(Locality::Loopback, None),
            Decision::MissingToken
        );
    }

    /// The format 1.7, the CLI and `auth.password.set` write.
    #[test]
    fn accepts_a_scrypt_password_from_anywhere() {
        let cfg = AuthConfig {
            password_hash: Some(crate::device_rpc::hash_password("correct horse")),
            ..Default::default()
        };
        let limiter = crate::auth_rate_limit::AuthFailureLimiter::default();
        for client in [Locality::Loopback, Locality::Public] {
            assert_eq!(
                cfg.authorize(client, Some("correct horse")),
                Decision::Ok(Role::Owner)
            );
            assert_eq!(
                cfg.authorize_throttled(&limiter, "192.0.2.7", client, Some("correct horse")),
                Decision::Ok(Role::Owner)
            );
            for wrong in ["wrong horse", ""] {
                assert_eq!(cfg.authorize(client, Some(wrong)), Decision::InvalidToken);
            }
            assert_eq!(cfg.authorize(client, None), Decision::MissingToken);
        }
        // The stored hash is not itself a credential, and a broken one admits nobody.
        let hash = cfg.password_hash.clone().unwrap();
        assert_eq!(
            cfg.authorize(Locality::Public, Some(&hash)),
            Decision::InvalidToken
        );
        let broken = AuthConfig {
            password_hash: Some("scrypt$x".into()),
            ..Default::default()
        };
        assert_eq!(
            broken.authorize(Locality::Loopback, Some("scrypt$x")),
            Decision::InvalidToken
        );
    }

    #[test]
    fn same_origin_covers_loopback_aliases_on_a_shared_port() {
        assert!(is_same_origin(
            Some("http://127.0.0.1:9999"),
            Some("127.0.0.1:9999")
        ));
        assert!(is_same_origin(
            Some("http://localhost:9999"),
            Some("127.0.0.1:9999")
        ));
        assert!(!is_same_origin(
            Some("http://localhost:9999"),
            Some("127.0.0.1:8888")
        ));
        assert!(!is_same_origin(
            Some("http://evil.com"),
            Some("127.0.0.1:9999")
        ));
        assert!(!is_same_origin(None, Some("127.0.0.1:9999")));
    }

    #[test]
    fn origin_gate_matches_the_node_rules() {
        let allowed = vec!["http://tauri.localhost".to_string()];
        // Non-browser clients send no Origin and are allowed through.
        assert!(origin_allowed(None, Some("127.0.0.1:9999"), &allowed));
        assert!(origin_allowed(
            Some("http://tauri.localhost"),
            None,
            &allowed
        ));
        assert!(!origin_allowed(
            Some("http://evil.com"),
            Some("127.0.0.1:9999"),
            &allowed
        ));
        assert!(origin_allowed(
            Some("http://evil.com"),
            None,
            &["*".to_string()]
        ));
    }

    #[test]
    fn fixed_origins_admit_every_shipped_client() {
        let listen = crate::listen::Target::parse("127.0.0.1:9999").unwrap();
        let allowed = fixed_allowed_origins("frogg", &listen);
        for origin in [
            "frogg://app",
            "frogg-next://app",
            "tauri://localhost",
            "http://tauri.localhost",
            "https://tauri.localhost",
            "http://localhost:9999",
        ] {
            assert!(
                origin_allowed(Some(origin), Some("127.0.0.1:9999"), &allowed),
                "{origin} should be allowed"
            );
        }
        assert!(!origin_allowed(
            Some("http://evil.com"),
            Some("127.0.0.1:9999"),
            &allowed
        ));
        let branded = fixed_allowed_origins("acme", &listen);
        assert!(branded.contains(&"acme://app".to_string()));
    }

    fn device(secret: &[u8], role: Role) -> Device {
        Device::new(hex_encode(&Sha256::digest(secret)), role)
    }

    #[test]
    fn an_unknown_bearer_is_rejected_on_every_network() {
        let cfg = AuthConfig {
            trusted_proxies: Default::default(),
            devices: vec![device(b"known", Role::Viewer)],
            trust_lan: true,
            ..Default::default()
        };
        // Presenting nothing is never trusted, even on loopback...
        assert_eq!(
            cfg.authorize(Locality::Loopback, None),
            Decision::MissingToken
        );
        // ...and a revoked or wrong credential is never upgraded to that trust.
        assert_eq!(
            cfg.authorize(Locality::Loopback, Some("revoked")),
            Decision::InvalidToken
        );
        assert_eq!(
            cfg.authorize(Locality::Lan, Some("revoked")),
            Decision::InvalidToken
        );
        // A known device keeps its own role rather than locality's owner.
        assert_eq!(
            cfg.authorize(Locality::Loopback, Some("known")),
            Decision::Ok(Role::Viewer)
        );
    }

    #[test]
    fn the_claim_latch_keeps_a_daemon_claimed_after_every_device_is_revoked() {
        let cfg = AuthConfig {
            trusted_proxies: Default::default(),
            claimed_at: true,
            ..Default::default()
        };
        assert!(cfg.is_claimed());
        assert_eq!(
            cfg.authorize(Locality::Public, None),
            Decision::MissingToken
        );
    }

    #[test]
    fn locality_never_admits_a_tokenless_caller() {
        let unclaimed = AuthConfig {
            trust_lan: true,
            ..Default::default()
        };
        assert_eq!(
            unclaimed.authorize(Locality::Loopback, None),
            Decision::Unclaimed
        );
        assert_eq!(
            unclaimed.authorize(Locality::Lan, None),
            Decision::Unclaimed
        );
        let claimed = AuthConfig {
            trust_lan: true,
            claimed_at: true,
            ..Default::default()
        };
        assert_eq!(
            claimed.authorize(Locality::Loopback, None),
            Decision::MissingToken
        );
        assert_eq!(
            claimed.authorize(Locality::Lan, Some("x")),
            Decision::InvalidToken
        );
    }

    #[test]
    fn the_local_token_is_honoured_from_loopback_only() {
        let cfg = AuthConfig {
            trusted_proxies: Default::default(),
            local_token: Some("local".into()),
            devices: vec![device(b"x", Role::Owner)],
            ..Default::default()
        };
        assert_eq!(
            cfg.authorize(Locality::Loopback, Some("local")),
            Decision::Ok(Role::Owner)
        );
        assert_eq!(
            cfg.authorize(Locality::Lan, Some("local")),
            Decision::InvalidToken
        );
    }

    #[test]
    fn roles_are_ordered() {
        assert!(Role::Owner > Role::Developer && Role::Developer > Role::Viewer);
        let old: Role = serde_json::from_str("\"operator\"").unwrap();
        assert_eq!(old, Role::Developer);
        assert_eq!(
            serde_json::to_string(&Role::Developer).unwrap(),
            "\"developer\""
        );
        assert_eq!(Role::parse("operator"), Some(Role::Developer));
        assert_eq!(Role::Developer.as_legacy(), "operator");
    }

    fn hex_encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn hex_decode_rejects_malformed_hashes() {
        assert!(hex_decode("abc").is_err());
        assert!(hex_decode("zz").is_err());
        assert_eq!(hex_decode("ff00").unwrap(), vec![255, 0]);
    }
}
