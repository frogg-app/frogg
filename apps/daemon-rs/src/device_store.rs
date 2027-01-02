//! The device-access stores, for a front with no Node worker. With a worker these
//! live in Node and the front reaches them over its session channel
//! (`device_access.rs`); without one the front runs the same store steps here:
//!
//! - claim offers (`claim-offer-store.ts`): single-use tokens, in memory
//! - pairing requests (`pairing-request-store.ts`): owner approval, in memory
//! - `principals.json` (`claim-store.ts`): minting a device, and registering the
//!   device a password or local-token connection is bound to, in Node's format
//! - the direct claim offer (`claim-offer.ts`) and the relay pairing offer
//!   (`pairing-offer.ts`, `daemon.get_pairing_offer`)
//!
//! - pairing codes (`pairing-code-store.ts`): issued by `auth.pairing_code.create`
//!   (`device_rpc.rs`), redeemed by the claim route, in memory

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::auth::AuthConfig;

/// `CLAIM_OFFER_TTL_MS`.
const OFFER_TTL_MS: i64 = 10 * 60 * 1000;
/// `DEFAULT_MAX_LIVE_OFFERS`.
const MAX_LIVE_OFFERS: usize = 16;
/// `PAIRING_REQUEST_TTL_MS`.
const REQUEST_TTL_MS: i64 = 5 * 60 * 1000;
/// `DEFAULT_MAX_PENDING`.
const MAX_PENDING_REQUESTS: usize = 8;
/// `PAIRING_CODE_ALPHABET`.
const CODE_ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// The outcome of a step that needs principals.json while it cannot be read or saved.
pub const DAMAGED: &str = "damaged";
pub const DAMAGED_MESSAGE: &str = "The daemon's list of paired devices (principals.json) is damaged or cannot be saved. Repair or restore that file on the daemon host.";
const DEFAULT_DEVICE_NAME: &str = "Paired device";
/// `DAEMON_PERMISSIONS`.
const ALL_PERMISSIONS: [&str; 9] = [
    "daemon.read",
    "daemon.manage",
    "tunnel.manage",
    "access.manage",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
    "hub.execute",
];

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes).expect("OS randomness");
    bytes
}

fn base64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn iso(ms: i64) -> String {
    crate::workspaces::worktrees::iso_millis(ms)
}

/// `hashCredential`.
pub fn hash_credential(secret: &str) -> String {
    Sha256::digest(secret.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `generateId`.
fn generate_id(prefix: &str) -> String {
    format!("{prefix}_{}", base64url(&random_bytes::<9>()))
}

/// `daemonKeyFingerprint`.
pub fn key_fingerprint(public_key_b64: &str) -> String {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(public_key_b64)
        .unwrap_or_default();
    format!("sha256:{}", base64url(&Sha256::digest(raw)))
}

// ---------------------------------------------------------------------------
// Claim offers.

/// `createClaimOfferStore`: insertion-ordered so the oldest is dropped first.
#[derive(Default)]
struct Offers {
    live: Vec<(String, i64)>,
}

impl Offers {
    fn prune(&mut self, now: i64) {
        self.live.retain(|(_, expires)| *expires > now);
        while self.live.len() > MAX_LIVE_OFFERS {
            self.live.remove(0);
        }
    }

    fn issue(&mut self, now: i64) -> (String, i64) {
        self.prune(now);
        let token = base64url(&random_bytes::<24>());
        let expires = now + OFFER_TTL_MS;
        self.live.push((token.clone(), expires));
        self.prune(now);
        (token, expires)
    }

    fn consume(&mut self, token: &str, now: i64) -> bool {
        self.prune(now);
        match self.live.iter().position(|(t, _)| t == token) {
            Some(index) => self.live.remove(index).1 > now,
            None => false,
        }
    }

    fn is_live(&mut self, token: &str, now: i64) -> bool {
        self.prune(now);
        self.live.iter().any(|(t, e)| t == token && *e > now)
    }
}

// ---------------------------------------------------------------------------
// Pairing requests.

struct Request {
    id: String,
    poll_id: String,
    device_name: String,
    match_code: String,
    remote_address: Option<String>,
    created_at: String,
    expires_at: String,
    expires_ms: i64,
    /// None while pending; else the outcome the poller collects once.
    outcome: Option<Value>,
}

#[derive(Default)]
struct Requests {
    entries: Vec<Request>,
}

impl Requests {
    /// `decide`: records the outcome for the poller; false when not pending.
    fn decide(
        &mut self,
        id: &str,
        approve: bool,
        role: Option<&str>,
        name: Option<&str>,
        now: i64,
    ) -> bool {
        self.prune(now);
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.outcome.is_none() && e.id == id)
        else {
            return false;
        };
        entry.outcome = Some(if approve {
            json!({
                "status": "approved",
                "role": role.unwrap_or("operator"),
                "name": name.unwrap_or(&entry.device_name),
            })
        } else {
            json!({ "status": "denied" })
        });
        true
    }

    fn prune(&mut self, now: i64) {
        self.entries.retain(|e| e.expires_ms > now);
    }

    fn create(&mut self, device_name: &str, remote: Option<&str>, now: i64) -> Option<Value> {
        self.prune(now);
        if self.entries.iter().filter(|e| e.outcome.is_none()).count() >= MAX_PENDING_REQUESTS {
            return None;
        }
        let match_code: String = random_bytes::<4>()
            .iter()
            .map(|b| CODE_ALPHABET[(*b as usize) % CODE_ALPHABET.len()] as char)
            .collect();
        let request = Request {
            id: format!("pr_{}", base64url(&random_bytes::<9>())),
            poll_id: base64url(&random_bytes::<32>()),
            device_name: device_name.to_string(),
            match_code,
            remote_address: remote.map(str::to_owned),
            created_at: iso(now),
            expires_at: iso(now + REQUEST_TTL_MS),
            expires_ms: now + REQUEST_TTL_MS,
            outcome: None,
        };
        let reply = json!({
            "pollId": request.poll_id,
            "matchCode": request.match_code,
            "expiresAt": request.expires_at,
        });
        self.entries.push(request);
        Some(reply)
    }

    /// `poll`: pending, or the outcome (collected once); None when unknown.
    fn poll(&mut self, poll_id: &str, now: i64) -> Option<Value> {
        self.prune(now);
        let index = self.entries.iter().position(|e| {
            bool::from(subtle::ConstantTimeEq::ct_eq(
                e.poll_id.as_bytes(),
                poll_id.as_bytes(),
            ))
        })?;
        if self.entries[index].outcome.is_none() {
            return Some(
                json!({ "status": "pending", "expiresAt": self.entries[index].expires_at }),
            );
        }
        self.entries.remove(index).outcome
    }

    fn list(&mut self, now: i64) -> Vec<Value> {
        self.prune(now);
        self.entries
            .iter()
            .filter(|e| e.outcome.is_none())
            .map(|e| {
                json!({
                    "id": e.id,
                    "deviceName": e.device_name,
                    "matchCode": e.match_code,
                    "remoteAddress": e.remote_address,
                    "createdAt": e.created_at,
                    "expiresAt": e.expires_at,
                })
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Pairing codes.

/// `PAIRING_CODE_DEFAULT_TTL_SECONDS` / `_MIN_` / `_MAX_`.
const CODE_TTL_DEFAULT_S: i64 = 600;
const CODE_TTL_MIN_S: i64 = 30;
const CODE_TTL_MAX_S: i64 = 3600;
/// `DEFAULT_MAX_LIVE_CODES`.
const MAX_LIVE_CODES: usize = 8;
/// `PAIRING_CODE_LENGTH`.
const CODE_LENGTH: usize = 8;

/// `normalizePairingCode`.
pub fn normalize_pairing_code(input: &str) -> Option<String> {
    let cleaned: String = input
        .trim()
        .to_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c {
            'I' | 'L' => '1',
            'O' => '0',
            other => other,
        })
        .collect();
    (cleaned.chars().count() == CODE_LENGTH && cleaned.bytes().all(|b| CODE_ALPHABET.contains(&b)))
        .then_some(cleaned)
}

/// `formatPairingCode`.
pub fn format_pairing_code(code: &str) -> String {
    let normalized = normalize_pairing_code(code).unwrap_or_else(|| code.to_string());
    let split = normalized.len().min(4);
    format!("{}-{}", &normalized[..split], &normalized[split..])
}

/// `clampPairingCodeTtlSeconds`.
fn clamp_code_ttl(ttl: Option<f64>) -> i64 {
    match ttl.filter(|t| t.is_finite()) {
        None => CODE_TTL_DEFAULT_S,
        Some(t) => (t.floor() as i64).clamp(CODE_TTL_MIN_S, CODE_TTL_MAX_S),
    }
}

/// `createPairingCodeStore`: insertion-ordered (code, role, expires).
#[derive(Default)]
struct Codes {
    live: Vec<(String, String, i64)>,
}

impl Codes {
    fn prune(&mut self, now: i64) {
        self.live.retain(|(_, _, e)| *e > now);
        while self.live.len() > MAX_LIVE_CODES {
            self.live.remove(0);
        }
    }

    fn generate() -> String {
        // 32 symbols: a byte mod 32 is uniform.
        random_bytes::<CODE_LENGTH>()
            .iter()
            .map(|b| CODE_ALPHABET[(*b as usize) % CODE_ALPHABET.len()] as char)
            .collect()
    }

    fn issue(&mut self, role: &str, ttl: Option<f64>, now: i64) -> (String, i64) {
        self.prune(now);
        let expires = now + clamp_code_ttl(ttl) * 1000;
        let mut code = Self::generate();
        while self.live.iter().any(|(c, ..)| *c == code) {
            code = Self::generate();
        }
        self.live.push((code.clone(), role.to_string(), expires));
        self.prune(now);
        (code, expires)
    }

    /// Consumes the code; the role it carries, or None.
    fn redeem(&mut self, input: &str, now: i64) -> Option<String> {
        self.prune(now);
        let normalized = normalize_pairing_code(input)?;
        let mut found = None;
        for (index, (code, ..)) in self.live.iter().enumerate() {
            if bool::from(subtle::ConstantTimeEq::ct_eq(
                code.as_bytes(),
                normalized.as_bytes(),
            )) {
                found = Some(index);
            }
        }
        let (_, role, expires) = self.live.remove(found?);
        (expires > now).then_some(role)
    }
}

// ---------------------------------------------------------------------------
// principals.json.

/// A paired device as server_info and the access rules see it (`DeviceRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceRecord {
    pub id: String,
    pub name: String,
    pub role: String,
    pub principal_id: String,
    pub principal_label: String,
}

fn to_device(principal: &Value, credential: &Value) -> DeviceRecord {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    DeviceRecord {
        id: s(credential, "id"),
        name: s(credential, "name"),
        role: credential
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("owner")
            .to_string(),
        principal_id: s(principal, "id"),
        principal_label: s(principal, "label"),
    }
}

/// `upgradePrincipalsFile`: v1 credentials become owner devices named after their
/// label. Returns the file and whether it was upgraded.
fn upgrade(raw: Value) -> (Value, bool) {
    if raw.get("version").and_then(Value::as_i64) != Some(1) {
        return (raw, false);
    }
    let principals: Vec<Value> = raw
        .get("principals")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            let label = p
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let credentials: Vec<Value> = p
                .get("credentials")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|c| {
                    let name = c
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .unwrap_or(&label)
                        .to_string();
                    json!({
                        "id": c["id"], "sha256": c["sha256"], "createdAt": c["createdAt"],
                        "name": name, "role": "owner", "pairedVia": "legacy",
                    })
                })
                .collect();
            json!({
                "id": p["id"], "label": p["label"], "createdAt": p["createdAt"],
                "permissions": p["permissions"], "credentials": credentials,
            })
        })
        .collect();
    let mut file = Map::new();
    file.insert("version".into(), json!(2));
    if let Some(claimed) = raw.get("claimedAt").filter(|v| v.is_string()) {
        file.insert("claimedAt".into(), claimed.clone());
    }
    file.insert("principals".into(), json!(principals));
    (Value::Object(file), true)
}

struct Principals {
    home: PathBuf,
    path: PathBuf,
    backup: PathBuf,
}

impl Principals {
    fn new(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            path: home.join("principals.json"),
            backup: home.join("principals.v1.bak.json"),
        }
    }

    fn parse(raw: Option<std::sync::Arc<Value>>) -> (Value, bool) {
        match raw {
            Some(raw) => upgrade((*raw).clone()),
            None => (json!({ "version": 2, "principals": [] }), false),
        }
    }

    /// For looking only: a damaged file reads as its last good copy.
    fn read(&self) -> Value {
        Self::parse(crate::daemon_config::principals_state(&self.home).usable()).0
    }

    /// For a change that is written back: refused while the file is damaged, or the write
    /// would erase every device it still holds.
    fn read_for_write(&self) -> Result<(Value, bool), String> {
        crate::daemon_config::principals_state(&self.home)
            .for_write()
            .map(Self::parse)
    }

    fn write(&self, value: &Value, upgraded: bool) -> std::io::Result<()> {
        if upgraded && self.path.exists() && !self.backup.exists() {
            std::fs::copy(&self.path, &self.backup)?;
            set_private(&self.backup);
        }
        let text = crate::store::atomic::to_json_pretty(value) + "\n";
        crate::store::atomic::write_private_atomic(&self.path, text.as_bytes())?;
        crate::store::guarded::wrote(&self.path, value);
        Ok(())
    }

    fn principals(file: &Value) -> Vec<Value> {
        file.get("principals")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    /// `isClaimed`: the latch, or any device that is not a local registration.
    fn is_claimed(file: &Value) -> bool {
        file.get("claimedAt").is_some_and(|v| v.is_string())
            || Self::principals(file).iter().any(|p| {
                p.get("credentials")
                    .and_then(Value::as_array)
                    .is_some_and(|cs| cs.iter().any(|c| c["pairedVia"] != "local"))
            })
    }
}

/// 1.7 refuses the whole file over a role it does not know, and earlier builds could store
/// "developer". Nothing is written when there is none.
fn write_old_role_names(home: &Path) {
    let store = Principals::new(home);
    if !store.path.exists() {
        return;
    }
    let Ok((mut file, upgraded)) = store.read_for_write() else {
        return;
    };
    let mut changed = false;
    let principals = file.get_mut("principals").and_then(Value::as_array_mut);
    for credential in principals
        .into_iter()
        .flatten()
        .filter_map(|p| p.get_mut("credentials").and_then(Value::as_array_mut))
        .flatten()
    {
        if credential["role"] == "developer" {
            credential["role"] = json!(crate::auth::Role::Developer.as_legacy());
            changed = true;
        }
    }
    if changed {
        if let Err(error) = store.write(&file, upgraded) {
            tracing::warn!(%error, "could not write principals.json");
        }
    }
}

#[cfg(unix)]
fn set_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_private(_path: &Path) {}

// ---------------------------------------------------------------------------
// The service.

pub struct Devices {
    home: PathBuf,
    server_id: String,
    hostname: String,
    /// The address this front listens on (`listenTarget`).
    listen: String,
    offers: Mutex<Offers>,
    requests: Mutex<Requests>,
    codes: Mutex<Codes>,
    /// One writer of principals.json at a time within this process.
    write: Mutex<()>,
}

impl Devices {
    pub fn new(home: &Path, server_id: &str, hostname: &str, listen: &str) -> Self {
        write_old_role_names(home);
        Self {
            home: home.to_path_buf(),
            server_id: server_id.into(),
            hostname: hostname.into(),
            listen: listen.into(),
            offers: Mutex::default(),
            requests: Mutex::default(),
            codes: Mutex::default(),
            write: Mutex::default(),
        }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    fn public_key(&self) -> Option<String> {
        let pair = crate::relay::config::load_or_create_key_pair(&self.home)?;
        Some(crate::relay::crypto::export_key(&pair.public_key))
    }

    /// `claimStore.mintPrincipal` and the claim response around it.
    pub fn mint(&self, device_name: &str, role: &str, via: &str) -> Option<Value> {
        let _guard = self.write.lock().unwrap();
        let store = Principals::new(&self.home);
        let (mut file, upgraded) = store.read_for_write().ok()?;
        let now = iso(now_ms());
        let credential = base64url(&random_bytes::<32>());
        let label = match device_name.trim() {
            "" => DEFAULT_DEVICE_NAME,
            trimmed => trimmed,
        };
        let principal_id = generate_id("prn");
        let credential_id = generate_id("crd");
        let principal = json!({
            "id": principal_id,
            "label": label,
            "createdAt": now,
            "permissions": ALL_PERMISSIONS,
            "credentials": [{
                "id": credential_id,
                "sha256": hash_credential(&credential),
                "createdAt": now,
                "name": label,
                "role": role,
                "pairedVia": via,
            }],
        });
        let mut principals = Principals::principals(&file);
        principals.push(principal);
        let claimed_at = file
            .get("claimedAt")
            .filter(|v| v.is_string())
            .cloned()
            .unwrap_or(json!(now));
        file = json!({ "version": 2, "claimedAt": claimed_at, "principals": principals });
        if let Err(error) = store.write(&file, upgraded) {
            tracing::warn!(%error, "could not write principals.json");
            return None;
        }
        tracing::info!(principal_id, role, via, "Device paired");
        Some(json!({
            "serverId": self.server_id,
            "principalId": principal_id,
            "credentialId": credential_id,
            "credential": credential,
            "role": role,
            "deviceName": label,
            "fingerprint": self.public_key().map(|k| key_fingerprint(&k)).unwrap_or_default(),
            "permissions": ALL_PERMISSIONS,
        }))
    }

    /// `registerClientDevice`: the device a password or local-token connection is
    /// bound to, keyed by its hello clientId; registered on first sight.
    pub fn register_client_device(
        &self,
        client_id: &str,
        name: &str,
        via: &str,
    ) -> Option<DeviceRecord> {
        let _guard = self.write.lock().unwrap();
        let store = Principals::new(&self.home);
        // While the file is damaged a known device is still found in its last good copy; a
        // new one cannot be registered.
        let target = store.read_for_write();
        let (file, upgraded) = target.clone().unwrap_or_else(|_| (store.read(), false));
        let mut principals = Principals::principals(&file);
        for principal in &principals {
            let found = principal
                .get("credentials")
                .and_then(Value::as_array)
                .and_then(|cs| {
                    cs.iter()
                        .find(|c| c["clientId"] == client_id && c["pairedVia"] == via)
                });
            if let Some(credential) = found {
                return Some(to_device(principal, credential));
            }
        }
        target.ok()?;
        let now = iso(now_ms());
        let device_name = match name.trim() {
            "" => "Unnamed device",
            trimmed => trimmed,
        };
        let principal = json!({
            "id": generate_id("prn"),
            "label": device_name,
            "createdAt": now,
            "permissions": ALL_PERMISSIONS,
            "credentials": [{
                "id": generate_id("crd"),
                // A random secret nobody holds.
                "sha256": hash_credential(&base64url(&random_bytes::<32>())),
                "createdAt": now,
                "name": device_name,
                "role": "owner",
                "pairedVia": via,
                "clientId": client_id,
            }],
        });
        let device = to_device(&principal, &principal["credentials"][0]);
        principals.push(principal);
        let mut next = file.as_object().cloned().unwrap_or_default();
        next.insert("version".into(), json!(2));
        // A local registration does not claim the daemon; a password one already is.
        if via == "password" && !next.get("claimedAt").is_some_and(Value::is_string) {
            next.insert("claimedAt".into(), json!(now));
        }
        next.insert("principals".into(), json!(principals));
        // Keep Node's key order: version, claimedAt, principals.
        let mut ordered = Map::new();
        for key in ["version", "claimedAt", "principals"] {
            if let Some(value) = next.remove(key) {
                ordered.insert(key.into(), value);
            }
        }
        if let Err(error) = store.write(&Value::Object(ordered), upgraded) {
            tracing::warn!(%error, "could not register the client device");
            return None;
        }
        Some(device)
    }

    /// `findDeviceByToken`.
    pub fn find_by_token(&self, token: &str) -> Option<DeviceRecord> {
        let digest = hash_credential(token);
        let file = Principals::new(&self.home).read();
        let mut found = None;
        for principal in Principals::principals(&file) {
            for credential in principal
                .get("credentials")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let sha = credential
                    .get("sha256")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if bool::from(subtle::ConstantTimeEq::ct_eq(
                    sha.as_bytes(),
                    digest.as_bytes(),
                )) {
                    found = Some(to_device(&principal, credential));
                }
            }
        }
        found
    }

    /// `daemon.auth.claimScope`: the env, then config.json, then the brand.
    fn claim_scope_local(&self) -> bool {
        if let Some(scope) = crate::branding::env_value("CLAIM_SCOPE") {
            match scope.to_ascii_lowercase().as_str() {
                "local" => return true,
                "any" => return false,
                _ => {}
            }
        }
        let config = crate::daemon_config::config_state(&self.home);
        if config.is_unknown() {
            return true;
        }
        match config
            .usable()
            .as_deref()
            .and_then(|c| c.pointer("/daemon/auth/claimScope"))
            .and_then(Value::as_str)
        {
            Some("local") => true,
            Some("any") => false,
            _ => crate::branding::DEFAULT_CLAIM_SCOPE_LOCAL,
        }
    }

    /// The public relay endpoint offers carry, when the relay is on.
    fn public_relay(&self) -> Option<(String, bool)> {
        crate::relay::config::current_public_relay(&self.home)
    }

    /// `buildDirectClaimOffer`: `{url, expiresAt, endpoints}`, or the error message.
    fn issue_offer(&self, request_host: Option<&str>, use_tls: bool) -> Result<Value, String> {
        let mut endpoints: Vec<String> = Vec::new();
        if let Some(host) = request_host.filter(|h| !h.is_empty()) {
            endpoints.push(host.to_string());
        }
        endpoints.extend(offer_endpoints(&self.listen));
        let mut unique: Vec<String> = Vec::new();
        for endpoint in endpoints {
            if !unique.contains(&endpoint) {
                unique.push(endpoint);
            }
        }
        if unique.is_empty() {
            return Err("The daemon has no TCP endpoint to pair against".into());
        }
        let public_key = self
            .public_key()
            .ok_or_else(|| "The daemon keypair is unavailable".to_string())?;
        let (token, expires_ms) = self.offers.lock().unwrap().issue(now_ms());
        let expires_at = iso(expires_ms);
        let mut direct = Map::new();
        direct.insert("endpoints".into(), json!(unique));
        if use_tls {
            direct.insert("useTls".into(), json!(true));
        }
        let mut offer = Map::new();
        offer.insert("v".into(), json!(3));
        offer.insert("product".into(), json!("frogg"));
        offer.insert("serverId".into(), json!(self.server_id));
        offer.insert("hostname".into(), json!(self.hostname));
        offer.insert("daemonPublicKeyB64".into(), json!(public_key));
        offer.insert("direct".into(), Value::Object(direct));
        offer.insert(
            "claim".into(),
            json!({ "token": token, "expiresAt": expires_at }),
        );
        if let Some((endpoint, tls)) = self.public_relay() {
            offer.insert(
                "relay".into(),
                json!({ "endpoint": endpoint, "useTls": tls }),
            );
        }
        let url = self.pairing_url(&Value::Object(offer));
        Ok(json!({ "url": url, "expiresAt": expires_at, "endpoints": unique }))
    }

    /// `encodeOfferToPairingUrl`.
    fn pairing_url(&self, offer: &Value) -> String {
        let encoded = base64url(offer.to_string().as_bytes());
        let base = crate::pair_page::daemon_pairing_base_url(Some(&self.home));
        let base = base.trim().trim_end_matches('/');
        if base.is_empty() {
            format!("{}://pair#offer={encoded}", crate::branding::PAIRING_SCHEME)
        } else if base.ends_with("/code") {
            format!("{base}/{encoded}")
        } else {
            format!("{base}/code/{encoded}")
        }
    }

    /// `generateLocalPairingOffer` for `daemon.get_pairing_offer`: a v2 relay offer,
    /// or relay disabled. `{url, qr, relayEnabled}`.
    pub fn relay_pairing_offer(&self) -> Value {
        let Some((endpoint, use_tls)) = self.public_relay() else {
            return json!({ "url": "", "qr": null, "relayEnabled": false });
        };
        let Some(public_key) = self.public_key() else {
            return json!({ "url": "", "qr": null, "relayEnabled": false });
        };
        let offer = json!({
            "v": 2,
            "serverId": self.server_id,
            "daemonPublicKeyB64": public_key,
            "relay": { "endpoint": endpoint, "useTls": use_tls },
        });
        let url = self.pairing_url(&offer);
        let qr = crate::pairing_qr::terminal(&url);
        json!({ "url": url, "qr": qr, "relayEnabled": true })
    }

    /// Whether a claim offer token is live, without consuming it.
    pub fn offer_live(&self, token: &str) -> bool {
        self.offers.lock().unwrap().is_live(token, now_ms())
    }

    /// One store step, with the contract of Node's `/internal/front/device-access`
    /// (`createFrontDeviceAccessHandler`): `(outcome, result)`.
    pub fn op(&self, body: &Value, auth: &AuthConfig) -> Option<(String, Value)> {
        let name = body
            .get("deviceName")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            .unwrap_or(DEFAULT_DEVICE_NAME);
        let ok = |result: Value| Some(("ok".to_string(), result));
        let outcome = |o: &str| Some((o.to_string(), Value::Null));
        let refused = || Some((DAMAGED.to_string(), json!({ "error": DAMAGED_MESSAGE })));
        let minted = |result: Option<Value>| result.map_or_else(refused, ok);
        let op = body.get("op").and_then(Value::as_str)?;
        // A guest daemon makes devices at its own sign-in only.
        if auth.guest {
            return outcome("guest");
        }
        // Before a token, a code or an approval is used up on a device that cannot be saved.
        if op != "offer_live" && self.writable().is_err() {
            return refused();
        }
        match op {
            "offer" => {
                let token = body.get("token").and_then(Value::as_str).unwrap_or("");
                if !self.offers.lock().unwrap().consume(token, now_ms()) {
                    return outcome("invalid");
                }
                minted(self.mint(name, "owner", "claim"))
            }
            "code" => {
                let code = body
                    .get("pairingCode")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match self.codes.lock().unwrap().redeem(code, now_ms()) {
                    Some(role) => minted(self.mint(name, &role, "code")),
                    None => outcome("invalid"),
                }
            }
            "open" => {
                if !auth.claim_mode {
                    return outcome("not_claim_mode");
                }
                if self.claim_scope_local() && body.get("localClaimant") != Some(&json!(true)) {
                    return outcome("not_local");
                }
                if auth.password_hash.is_some() || auth.is_claimed() || self.is_claimed() {
                    return outcome("claimed");
                }
                minted(self.mint(name, "owner", "claim"))
            }
            "request" => {
                if !self.is_claimed() {
                    return outcome("unclaimed");
                }
                let remote = body.get("remoteAddress").and_then(Value::as_str);
                match self.requests.lock().unwrap().create(name, remote, now_ms()) {
                    Some(result) => ok(result),
                    None => outcome("full"),
                }
            }
            "poll" => {
                let poll_id = body.get("pollId").and_then(Value::as_str).unwrap_or("");
                let state = self.requests.lock().unwrap().poll(poll_id, now_ms());
                match state {
                    None => ok(json!({ "status": "expired" })),
                    Some(state) if state["status"] == "approved" => {
                        let device_name = state["name"].as_str().unwrap_or(DEFAULT_DEVICE_NAME);
                        let role = state["role"].as_str().unwrap_or("operator");
                        minted(
                            self.mint(device_name, role, "approval")
                                .map(|m| json!({ "status": "approved", "result": m })),
                        )
                    }
                    Some(state) => ok(state),
                }
            }
            "login" => minted(self.mint(name, "owner", "password")),
            "offer_live" => {
                let token = body.get("token").and_then(Value::as_str).unwrap_or("");
                ok(json!({ "live": self.offer_live(token) }))
            }
            "issue_offer" => {
                let host = body.get("requestHost").and_then(Value::as_str);
                let use_tls = body.get("useTls") == Some(&json!(true));
                match self.issue_offer(host, use_tls) {
                    Ok(result) => ok(result),
                    Err(error) => Some(("error".into(), json!({ "error": error }))),
                }
            }
            _ => None,
        }
    }
}

/// The `auth.*` management steps (`claim-store.ts`, `device-access-service.ts`), for
/// `device_rpc.rs`. Credentials are reported as `DeviceCredential` JSON minus the
/// per-connection `current`/`connected` flags.
impl Devices {
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    /// `createIdentityProofHandler` (`device-access-routes.ts`): proves the daemon
    /// holds the secret half of its advertised key by sealing the client's challenge
    /// to the client's key. Err is the 400 message Node sends.
    pub fn identity_proof(&self, body: &Map<String, Value>) -> Result<Value, &'static str> {
        use crate::relay::crypto;
        // IdentityProofRequestSchema: two strings of 1..=128 characters.
        let field = |name: &str| {
            body.get(name)
                .and_then(Value::as_str)
                .filter(|s| (1..=128).contains(&s.encode_utf16().count()))
        };
        let (Some(challenge_b64), Some(client_key_b64)) =
            (field("challengeB64"), field("clientPublicKeyB64"))
        else {
            return Err("Invalid identity proof request");
        };
        const BAD: &str = "Invalid client key or challenge";
        let pair = crate::relay::config::load_or_create_key_pair(&self.home).ok_or(BAD)?;
        let client_key = crypto::import_public_key(client_key_b64).map_err(|_| BAD)?;
        let shared = crypto::derive_shared_key(&pair.secret_key, &client_key).map_err(|_| BAD)?;
        let challenge = crypto::lenient_base64_decode(challenge_b64).map_err(|_| BAD)?;
        if challenge.is_empty() {
            return Err(BAD);
        }
        // Node seals `challenge.toString("base64")`, the canonical re-encoding.
        let sealed = crypto::encrypt(&shared, crypto::base64_encode(&challenge).as_bytes());
        let public_key = crypto::export_key(&pair.public_key);
        Ok(json!({
            "serverId": self.server_id,
            "daemonPublicKeyB64": public_key,
            "fingerprint": key_fingerprint(&public_key),
            "proofB64": crypto::base64_encode(&sealed),
        }))
    }

    /// `daemonKeyFingerprint` of the daemon key, or empty when it is unavailable.
    pub fn fingerprint(&self) -> String {
        self.public_key()
            .map(|k| key_fingerprint(&k))
            .unwrap_or_default()
    }

    /// `claimStore.isClaimed()`. A damaged file nobody has a good copy of counts as claimed.
    pub fn is_claimed(&self) -> bool {
        crate::daemon_config::principals_state(&self.home).is_unknown()
            || Principals::is_claimed(&Principals::new(&self.home).read())
    }

    /// Err, with what to tell the user, while principals.json is damaged: devices can then
    /// be looked up but not added, changed or removed.
    pub fn writable(&self) -> Result<(), String> {
        match crate::daemon_config::principals_state(&self.home).for_write() {
            Ok(_) => Ok(()),
            Err(_) => Err(DAMAGED_MESSAGE.into()),
        }
    }

    /// `claimStore.listDevices()`, in file order.
    pub fn list_credentials(&self) -> Vec<Value> {
        let file = Principals::new(&self.home).read();
        let mut out = Vec::new();
        for principal in Principals::principals(&file) {
            for credential in principal
                .get("credentials")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let mut device = json!({
                    "id": credential["id"],
                    "name": credential.get("name").cloned().unwrap_or(json!("")),
                    "role": credential.get("role").and_then(Value::as_str).unwrap_or("owner"),
                    "principalId": principal["id"],
                    "createdAt": credential.get("createdAt").cloned().unwrap_or(json!("")),
                    "lastSeenAt": credential.get("lastSeenAt").filter(|v| v.is_string()).cloned().unwrap_or(Value::Null),
                });
                if let Some(via) = credential.get("pairedVia").filter(|v| v.is_string()) {
                    device["pairedVia"] = via.clone();
                }
                out.push(device);
            }
        }
        out
    }

    pub fn credential(&self, id: &str) -> Option<Value> {
        self.list_credentials().into_iter().find(|d| d["id"] == id)
    }

    /// `isLastOwner`.
    pub fn is_last_owner(&self, id: &str) -> bool {
        let owners: Vec<Value> = self
            .list_credentials()
            .into_iter()
            .filter(|d| d["role"] == "owner")
            .collect();
        owners.len() == 1 && owners[0]["id"] == id
    }

    /// `mutateCredential`: applies `f` to the credential and writes the file.
    fn mutate_credential(&self, id: &str, f: impl FnOnce(&mut Map<String, Value>)) -> bool {
        let _guard = self.write.lock().unwrap();
        let store = Principals::new(&self.home);
        let Ok((mut file, upgraded)) = store.read_for_write() else {
            return false;
        };
        let mut f = Some(f);
        let mut changed = false;
        if let Some(principals) = file.get_mut("principals").and_then(Value::as_array_mut) {
            for principal in principals {
                for credential in principal
                    .get_mut("credentials")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    if credential["id"] == id {
                        if let (Some(f), Some(map)) = (f.take(), credential.as_object_mut()) {
                            f(map);
                            changed = true;
                        }
                    }
                }
            }
        }
        if !changed {
            return false;
        }
        if let Err(error) = store.write(&file, upgraded) {
            tracing::warn!(%error, "could not write principals.json");
            return false;
        }
        true
    }

    /// `renameDevice`.
    pub fn rename(&self, id: &str, name: &str) -> Option<Value> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.mutate_credential(id, |c| {
            c.insert("name".into(), json!(trimmed));
        })
        .then(|| self.credential(id))
        .flatten()
    }

    /// `setCredentialRole`.
    pub fn set_role(&self, id: &str, role: &str) -> bool {
        self.mutate_credential(id, |c| {
            c.insert("role".into(), json!(role));
        })
    }

    /// `revokeDevice`: drops the credential, and its principal when it was the last.
    pub fn revoke(&self, id: &str) -> bool {
        let _guard = self.write.lock().unwrap();
        let store = Principals::new(&self.home);
        let Ok((mut file, upgraded)) = store.read_for_write() else {
            return false;
        };
        let mut removed = false;
        let principals: Vec<Value> = Principals::principals(&file)
            .into_iter()
            .filter_map(|mut principal| {
                if let Some(credentials) = principal
                    .get_mut("credentials")
                    .and_then(Value::as_array_mut)
                {
                    let before = credentials.len();
                    credentials.retain(|c| c["id"] != id);
                    removed |= credentials.len() != before;
                    if credentials.is_empty() {
                        return None;
                    }
                }
                Some(principal)
            })
            .collect();
        if !removed {
            return false;
        }
        file["principals"] = json!(principals);
        if let Err(error) = store.write(&file, upgraded) {
            tracing::warn!(%error, "could not write principals.json");
            return false;
        }
        true
    }

    /// `pairingCodes.issue`: the raw code and its expiry.
    pub fn issue_code(&self, role: &str, ttl_seconds: Option<f64>) -> (String, String) {
        let (code, expires) = self
            .codes
            .lock()
            .unwrap()
            .issue(role, ttl_seconds, now_ms());
        (code, iso(expires))
    }

    /// `pairingRequests.list()`.
    pub fn pending_requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().list(now_ms())
    }

    /// `pairingRequests.decide()`.
    pub fn decide_request(
        &self,
        id: &str,
        approve: bool,
        role: Option<&str>,
        name: Option<&str>,
    ) -> bool {
        self.requests
            .lock()
            .unwrap()
            .decide(id, approve, role, name, now_ms())
    }

    /// The `host:port` pairs a pairing code is offered on (`buildOfferEndpoints`).
    pub fn code_endpoints(&self) -> Vec<(String, u16)> {
        offer_endpoints(&self.listen)
            .into_iter()
            .filter_map(|e| {
                let (host, port) = e.rsplit_once(':')?;
                Some((host.to_string(), port.parse().ok()?))
            })
            .collect()
    }
}

/// `buildOfferEndpoints` for the listen address.
fn offer_endpoints(listen: &str) -> Vec<String> {
    let Some((host, port)) = listen.rsplit_once(':') else {
        return Vec::new();
    };
    if port.parse::<u16>().is_err() {
        return Vec::new();
    }
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let mut out = Vec::new();
    match host {
        "127.0.0.1" | "localhost" => {}
        "0.0.0.0" | "::" => {
            if let Some(ip) = primary_lan_ip() {
                out.push(format!("{ip}:{port}"));
            }
        }
        other => out.push(format!("{other}:{port}")),
    }
    let local = format!("localhost:{port}");
    if !out.contains(&local) {
        out.push(local);
    }
    out
}

/// `getPrimaryLanIp`: `FROGG_PRIMARY_LAN_IP`, else the address the default
/// route leaves from (no packet is sent).
pub(crate) fn primary_lan_ip() -> Option<String> {
    if let Some(ip) = std::env::var("FROGG_PRIMARY_LAN_IP")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        return Some(ip);
    }
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then(|| ip.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-devices-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open(_home: &Path) -> AuthConfig {
        AuthConfig {
            claim_mode: true,
            ..AuthConfig::default()
        }
    }

    #[test]
    fn identity_proof_seals_the_challenge_to_the_client_key() {
        use crate::relay::crypto;
        let dir = home();
        let devices = Devices::new(&dir, "srv", "host", "127.0.0.1:7000");
        let client = crypto::generate_key_pair();
        let challenge = crypto::base64_encode(b"0123456789abcdef");
        let body = json!({
            "challengeB64": challenge,
            "clientPublicKeyB64": crypto::export_key(&client.public_key),
        });
        let proof = devices.identity_proof(body.as_object().unwrap()).unwrap();
        assert_eq!(proof["serverId"], "srv");
        let daemon_key = proof["daemonPublicKeyB64"].as_str().unwrap();
        assert_eq!(proof["fingerprint"], key_fingerprint(daemon_key));
        assert_eq!(proof["fingerprint"], devices.fingerprint());
        let shared = crypto::derive_shared_key(
            &client.secret_key,
            &crypto::import_public_key(daemon_key).unwrap(),
        )
        .unwrap();
        let sealed = crypto::lenient_base64_decode(proof["proofB64"].as_str().unwrap()).unwrap();
        assert_eq!(
            crypto::decrypt(&shared, &sealed).unwrap(),
            challenge.as_bytes()
        );
    }

    #[test]
    fn identity_proof_rejects_bad_requests_like_node() {
        let dir = home();
        let devices = Devices::new(&dir, "srv", "host", "127.0.0.1:7000");
        let key =
            crate::relay::crypto::export_key(&crate::relay::crypto::generate_key_pair().public_key);
        let call = |v: Value| devices.identity_proof(v.as_object().unwrap()).unwrap_err();
        assert_eq!(call(json!({})), "Invalid identity proof request");
        assert_eq!(
            call(json!({ "challengeB64": "", "clientPublicKeyB64": key })),
            "Invalid identity proof request"
        );
        assert_eq!(
            call(json!({ "challengeB64": "x".repeat(129), "clientPublicKeyB64": key })),
            "Invalid identity proof request"
        );
        assert_eq!(
            call(json!({ "challengeB64": "AAAA", "clientPublicKeyB64": "nope" })),
            "Invalid client key or challenge"
        );
        assert_eq!(
            call(
                json!({ "challengeB64": "AAAA", "clientPublicKeyB64": crate::relay::crypto::base64_encode(&[0u8; 32]) })
            ),
            "Invalid client key or challenge"
        );
        assert_eq!(
            call(json!({ "challengeB64": "====", "clientPublicKeyB64": key })),
            "Invalid client key or challenge"
        );
    }

    #[test]
    fn an_offer_is_redeemed_once_and_mints_an_owner_in_nodes_format() {
        let dir = home();
        let devices = Devices::new(&dir, "srv", "host", "127.0.0.1:7000");
        let auth = open(&dir);
        let (outcome, issued) = devices
            .op(
                &json!({ "op": "issue_offer", "requestHost": "127.0.0.1:7000" }),
                &auth,
            )
            .unwrap();
        assert_eq!(outcome, "ok");
        assert_eq!(
            issued["endpoints"],
            json!(["127.0.0.1:7000", "localhost:7000"])
        );
        let url = issued["url"].as_str().unwrap();
        let encoded = url.rsplit('/').next().unwrap();
        let offer: Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(encoded)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(offer["v"], 3);
        let token = offer["claim"]["token"].as_str().unwrap().to_string();
        assert!(devices.offer_live(&token));
        let (outcome, minted) = devices
            .op(
                &json!({ "op": "offer", "token": token, "deviceName": "Phone" }),
                &auth,
            )
            .unwrap();
        assert_eq!(outcome, "ok");
        assert_eq!(minted["role"], "owner");
        assert_eq!(minted["deviceName"], "Phone");
        assert!(minted["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"));
        assert!(!devices.offer_live(&token));
        let (again, _) = devices
            .op(&json!({ "op": "offer", "token": token }), &auth)
            .unwrap();
        assert_eq!(again, "invalid");

        let raw = std::fs::read_to_string(dir.join("principals.json")).unwrap();
        assert!(raw.ends_with("}\n"));
        let file: Value = serde_json::from_str(&raw).unwrap();
        let keys: Vec<_> = file.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["version", "claimedAt", "principals"]);
        let credential = &file["principals"][0]["credentials"][0];
        assert_eq!(
            credential["sha256"],
            hash_credential(minted["credential"].as_str().unwrap())
        );
        assert_eq!(credential["pairedVia"], "claim");
        let device = devices
            .find_by_token(minted["credential"].as_str().unwrap())
            .unwrap();
        assert_eq!(device.name, "Phone");
        assert_eq!(device.principal_id, minted["principalId"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_file_refuses_every_change_and_is_left_alone() {
        // With a last good copy, and damaged before this process ever read it.
        for known in [true, false] {
            let dir = home();
            let path = dir.join("principals.json");
            let devices = Devices::new(&dir, "srv", "host", "127.0.0.1:7000");
            let auth = open(&dir);
            let (_, issued) = devices.op(&json!({ "op": "issue_offer" }), &auth).unwrap();
            assert!(issued["url"].is_string());
            let (token, _) = devices.offers.lock().unwrap().issue(now_ms());
            let (code, _) = devices.issue_code("owner", None);
            let mut id = "crd_x".to_string();
            if known {
                let (_, minted) = devices
                    .op(&json!({ "op": "open", "localClaimant": true }), &auth)
                    .unwrap();
                id = minted["credentialId"].as_str().unwrap().into();
                devices
                    .register_client_device("cli", "CLI", "local")
                    .unwrap();
            }
            let broken = r#"{"version":2,"principals":[,]}"#;
            std::fs::write(&path, broken).unwrap();
            for body in [
                json!({ "op": "offer", "token": token }),
                json!({ "op": "code", "pairingCode": code }),
                json!({ "op": "open", "localClaimant": true }),
                json!({ "op": "request" }),
                json!({ "op": "poll", "pollId": "x" }),
                json!({ "op": "login" }),
                json!({ "op": "issue_offer" }),
            ] {
                assert_eq!(devices.op(&body, &auth).unwrap().0, DAMAGED, "{body}");
            }
            assert!(devices.is_claimed());
            assert!(devices.writable().is_err());
            assert!(!devices.set_role(&id, "viewer"));
            assert!(!devices.revoke(&id));
            assert!(devices.rename(&id, "n").is_none());
            assert!(devices
                .register_client_device("new", "n", "local")
                .is_none());
            // Known devices are still found.
            assert_eq!(devices.credential(&id).is_some(), known);
            assert_eq!(
                devices
                    .register_client_device("cli", "CLI", "local")
                    .is_some(),
                known
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
            // Neither the token nor the code was used up.
            std::fs::remove_file(&path).unwrap();
            let offer = json!({ "op": "offer", "token": token });
            assert_eq!(devices.op(&offer, &auth).unwrap().0, "ok");
            let redeem = json!({ "op": "code", "pairingCode": code });
            assert_eq!(devices.op(&redeem, &auth).unwrap().0, "ok");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn open_is_refused_when_the_auth_state_says_claimed() {
        let dir = home();
        let devices = Devices::new(&dir, "srv", "host", "127.0.0.1:7000");
        let auth = AuthConfig {
            claimed_at: true,
            ..open(&dir)
        };
        let body = json!({ "op": "open", "localClaimant": true });
        assert_eq!(devices.op(&body, &auth).unwrap().0, "claimed");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn requests_need_a_claimed_daemon_and_poll_pending() {
        let dir = home();
        let devices = Devices::new(&dir, "srv", "host", "127.0.0.1:7000");
        let auth = open(&dir);
        let request = json!({ "op": "request", "deviceName": "Tablet" });
        assert_eq!(devices.op(&request, &auth).unwrap().0, "unclaimed");
        // A local registration does not claim the daemon.
        let local = devices
            .register_client_device("c1", "CLI", "local")
            .unwrap();
        assert_eq!(
            devices.register_client_device("c1", "other", "local"),
            Some(local)
        );
        assert_eq!(devices.op(&request, &auth).unwrap().0, "unclaimed");
        assert_eq!(devices.op(&json!({ "op": "open" }), &auth).unwrap().0, "ok");
        assert_eq!(
            devices.op(&json!({ "op": "open" }), &auth).unwrap().0,
            "claimed"
        );
        let (outcome, created) = devices.op(&request, &auth).unwrap();
        assert_eq!(outcome, "ok");
        let poll = json!({ "op": "poll", "pollId": created["pollId"] });
        assert_eq!(devices.op(&poll, &auth).unwrap().1["status"], "pending");
        let unknown = json!({ "op": "poll", "pollId": "nope" });
        assert_eq!(
            devices.op(&unknown, &auth).unwrap().1,
            json!({ "status": "expired" })
        );
        assert_eq!(
            devices
                .op(&json!({ "op": "code", "pairingCode": "AAAA-BBBB" }), &auth)
                .unwrap()
                .0,
            "invalid"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn offers_expire_and_are_bounded() {
        let mut offers = Offers::default();
        let (first, _) = offers.issue(0);
        assert!(offers.is_live(&first, OFFER_TTL_MS - 1));
        assert!(!offers.is_live(&first, OFFER_TTL_MS));
        let (oldest, _) = offers.issue(0);
        for _ in 0..MAX_LIVE_OFFERS {
            offers.issue(0);
        }
        assert!(!offers.is_live(&oldest, 1));
    }

    #[test]
    fn endpoints_follow_the_listen_host() {
        assert_eq!(offer_endpoints("127.0.0.1:9"), ["localhost:9"]);
        assert_eq!(offer_endpoints("10.0.0.2:9"), ["10.0.0.2:9", "localhost:9"]);
        assert!(offer_endpoints("/tmp/sock").is_empty());
    }
}
