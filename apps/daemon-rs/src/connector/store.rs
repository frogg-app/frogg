//! `connector-store.ts`: registered clients (RFC 7591), grants with hashed tokens (persisted to
//! `$FROGG_HOME/connector.json`, byte-compatible with Node's `JSON.stringify(state, null, 2)`),
//! and in-memory pending consents and auth codes. Tokens are never stored in the clear.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const SCOPES: [&str; 2] = ["read", "operate"];
pub const ACCESS_TOKEN_TTL_MS: i64 = 60 * 60 * 1000;
pub const REFRESH_TOKEN_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
pub const AUTH_CODE_TTL_MS: i64 = 5 * 60 * 1000;
pub const CONSENT_TTL_MS: i64 = 10 * 60 * 1000;
const MAX_PENDING_CONSENTS: usize = 20;
const MAX_REGISTERED_CLIENTS: usize = 200;
const FILE_NAME: &str = "connector.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub grant_id: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub access_token_hash: String,
    pub access_token_expires_at: i64,
    pub refresh_token_hash: String,
    pub refresh_token_expires_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConsentStatus {
    Pending,
    Approved,
    Denied,
}

impl ConsentStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConsentStatus::Pending => "pending",
            ConsentStatus::Approved => "approved",
            ConsentStatus::Denied => "denied",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Consent {
    pub consent_id: String,
    pub user_code: String,
    pub client_id: String,
    pub client_name: String,
    pub redirect_uri: String,
    pub scopes: Vec<String>,
    pub state: Option<String>,
    pub code_challenge: String,
    #[allow(dead_code)]
    pub resource: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub status: ConsentStatus,
    pub redirect_to: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AuthCode {
    pub client_id: String,
    pub redirect_uri: String,
    pub scopes: Vec<String>,
    pub code_challenge: String,
    expires_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IssuedTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
    pub scopes: Vec<String>,
}

/// Key order is Node's `PersistedState`, so a re-save is byte-identical.
#[derive(Debug, Clone, Serialize, PartialEq)]
struct Persisted {
    version: u8,
    enabled: bool,
    clients: Vec<Client>,
    grants: Vec<Grant>,
}

struct Inner {
    state: Persisted,
    /// Insertion order, as Node's Map.
    consents: Vec<Consent>,
    codes: HashMap<String, AuthCode>,
}

pub struct Store {
    file: Option<PathBuf>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    inner: Mutex<Inner>,
}

/// `hashToken`: SHA-256, lowercase hex.
pub fn hash_token(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    getrandom::getrandom(&mut buf).expect("OS randomness");
    buf
}

fn random_b64(n: usize) -> String {
    URL_SAFE_NO_PAD.encode(random_bytes(n))
}

fn random_token(prefix: &str) -> String {
    format!("{prefix}{}", random_b64(32))
}

/// `createUserCode`: XXXX-XXXX with no 0/O/1/I. 256 is a multiple of 32, so `b & 31` is uniform.
fn user_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut out = String::new();
    for (i, b) in random_bytes(8).into_iter().enumerate() {
        if i == 4 {
            out.push('-');
        }
        out.push(ALPHABET[(b & 31) as usize] as char);
    }
    out
}

/// `normalizeScopes`: None for an unknown scope; empty means read; operate implies read.
pub fn normalize_scopes(raw: Option<&str>) -> Option<Vec<String>> {
    let parts: Vec<&str> = raw.unwrap_or("").split_whitespace().collect();
    if parts.is_empty() {
        return Some(vec!["read".into()]);
    }
    if parts.iter().any(|p| !SCOPES.contains(p)) {
        return None;
    }
    let operate = parts.contains(&"operate");
    Some(
        SCOPES
            .iter()
            .filter(|s| operate || parts.contains(s))
            .map(|s| s.to_string())
            .collect(),
    )
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Node keeps whatever `clients`/`grants` arrays hold; entries this front cannot read are
/// dropped rather than failing the whole file.
fn entries<T: for<'de> Deserialize<'de>>(value: Option<&Value>) -> Vec<T> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn load(file: Option<&Path>) -> Persisted {
    let parsed = file
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    Persisted {
        version: 1,
        enabled: parsed.as_ref().and_then(|p| p.get("enabled")) == Some(&Value::Bool(true)),
        clients: entries(parsed.as_ref().and_then(|p| p.get("clients"))),
        grants: entries(parsed.as_ref().and_then(|p| p.get("grants"))),
    }
}

impl Store {
    /// `home` None keeps state in memory (tests).
    pub fn new(home: Option<&Path>) -> Self {
        Self::with_clock(home, Box::new(now_ms))
    }

    pub fn with_clock(home: Option<&Path>, now: Box<dyn Fn() -> i64 + Send + Sync>) -> Self {
        let file = home.map(|h| h.join(FILE_NAME));
        let state = load(file.as_deref());
        Store {
            file,
            now,
            inner: Mutex::new(Inner {
                state,
                consents: Vec::new(),
                codes: HashMap::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `save`: write to a temp file (0600) and rename over, as Node does.
    fn save(&self, state: &Persisted) {
        let Some(file) = self.file.as_ref() else {
            return;
        };
        let text = serde_json::to_string_pretty(state).expect("connector state serialises");
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = file.with_file_name(format!("{FILE_NAME}.tmp"));
        let written =
            write_private(&tmp, text.as_bytes()).and_then(|_| std::fs::rename(&tmp, file));
        if let Err(err) = written {
            tracing::warn!(%err, "could not save connector.json");
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.lock().state.enabled
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut inner = self.lock();
        if inner.state.enabled == enabled {
            return;
        }
        inner.state.enabled = enabled;
        if !enabled {
            // Disabling cuts every client off; they re-consent when it is switched back on.
            inner.state.grants.clear();
            inner.consents.clear();
            inner.codes.clear();
        }
        self.save(&inner.state);
    }

    pub fn register_client(&self, client_name: &str, redirect_uris: Vec<String>) -> Client {
        let name: String = js_slice(client_name, 120);
        let client = Client {
            client_id: format!("fcc_{}", random_b64(12)),
            client_name: if name.is_empty() {
                "Unnamed client".into()
            } else {
                name
            },
            redirect_uris,
            created_at: (self.now)(),
        };
        let mut inner = self.lock();
        let granted: Vec<String> = inner
            .state
            .grants
            .iter()
            .map(|g| g.client_id.clone())
            .collect();
        inner.state.clients.push(client.clone());
        // Drop the oldest never-authorized registrations first so DCR cannot grow the file.
        while inner.state.clients.len() > MAX_REGISTERED_CLIENTS {
            let index = inner
                .state
                .clients
                .iter()
                .position(|c| !granted.contains(&c.client_id))
                .unwrap_or(0);
            inner.state.clients.remove(index);
        }
        self.save(&inner.state);
        client
    }

    pub fn client(&self, client_id: &str) -> Option<Client> {
        self.lock()
            .state
            .clients
            .iter()
            .find(|c| c.client_id == client_id)
            .cloned()
    }

    fn prune(&self, inner: &mut Inner) {
        let now = (self.now)();
        inner.consents.retain(|c| c.expires_at > now);
        inner.codes.retain(|_, c| c.expires_at > now);
    }

    pub fn create_consent(
        &self,
        client: &Client,
        redirect_uri: &str,
        scopes: Vec<String>,
        state: Option<String>,
        code_challenge: &str,
        resource: Option<String>,
    ) -> Consent {
        let mut inner = self.lock();
        self.prune(&mut inner);
        let pending = inner
            .consents
            .iter()
            .filter(|c| c.status == ConsentStatus::Pending);
        if pending.clone().count() >= MAX_PENDING_CONSENTS {
            if let Some(oldest) = pending
                .min_by_key(|c| c.created_at)
                .map(|c| c.consent_id.clone())
            {
                inner.consents.retain(|c| c.consent_id != oldest);
            }
        }
        let now = (self.now)();
        let consent = Consent {
            consent_id: random_b64(16),
            user_code: user_code(),
            client_id: client.client_id.clone(),
            client_name: client.client_name.clone(),
            redirect_uri: redirect_uri.to_string(),
            scopes,
            state,
            code_challenge: code_challenge.to_string(),
            resource,
            created_at: now,
            expires_at: now + CONSENT_TTL_MS,
            status: ConsentStatus::Pending,
            redirect_to: None,
        };
        inner.consents.push(consent.clone());
        consent
    }

    pub fn consent(&self, consent_id: &str) -> Option<Consent> {
        let mut inner = self.lock();
        self.prune(&mut inner);
        inner
            .consents
            .iter()
            .find(|c| c.consent_id == consent_id)
            .cloned()
    }

    pub fn pending_consents(&self) -> Vec<Consent> {
        let mut inner = self.lock();
        self.prune(&mut inner);
        inner
            .consents
            .iter()
            .filter(|c| c.status == ConsentStatus::Pending)
            .cloned()
            .collect()
    }

    /// `respondToConsent`: only reachable from an owner session, which is what ties connector
    /// consent to device pairing. The approver can narrow the requested scopes, never widen.
    pub fn respond_to_consent(
        &self,
        consent_id: &str,
        approve: bool,
        scopes: Option<&[String]>,
    ) -> Option<Consent> {
        let mut inner = self.lock();
        self.prune(&mut inner);
        let now = (self.now)();
        let index = inner
            .consents
            .iter()
            .position(|c| c.consent_id == consent_id && c.status == ConsentStatus::Pending)?;
        let mut params: Vec<(&str, String)> = Vec::new();
        let mut code_entry = None;
        {
            let consent = &mut inner.consents[index];
            if approve {
                let granted: Vec<String> = match scopes {
                    Some(allowed) => consent
                        .scopes
                        .iter()
                        .filter(|s| allowed.contains(s))
                        .cloned()
                        .collect(),
                    None => consent.scopes.clone(),
                };
                let final_scopes = if granted.is_empty() {
                    vec!["read".to_string()]
                } else {
                    granted
                };
                let code = random_token("fcac_");
                code_entry = Some((
                    code.clone(),
                    AuthCode {
                        client_id: consent.client_id.clone(),
                        redirect_uri: consent.redirect_uri.clone(),
                        scopes: final_scopes.clone(),
                        code_challenge: consent.code_challenge.clone(),
                        expires_at: now + AUTH_CODE_TTL_MS,
                    },
                ));
                params.push(("code", code));
                consent.scopes = final_scopes;
                consent.status = ConsentStatus::Approved;
            } else {
                params.push(("error", "access_denied".into()));
                consent.status = ConsentStatus::Denied;
            }
            if let Some(state) = consent.state.clone() {
                params.push(("state", state));
            }
            consent.redirect_to = Some(super::url::with_params(&consent.redirect_uri, &params));
        }
        if let Some((code, entry)) = code_entry {
            inner.codes.insert(code, entry);
        }
        Some(inner.consents[index].clone())
    }

    /// Single-use: the code is consumed whether or not the exchange succeeds.
    pub fn consume_auth_code(&self, code: &str) -> Option<AuthCode> {
        let mut inner = self.lock();
        self.prune(&mut inner);
        inner.codes.remove(code)
    }

    pub fn issue_tokens(&self, client_id: &str, scopes: Vec<String>) -> IssuedTokens {
        let now = (self.now)();
        let access_token = random_token("fcat_");
        let refresh_token = random_token("fcrt_");
        let grant = Grant {
            grant_id: random_b64(9),
            client_id: client_id.to_string(),
            scopes: scopes.clone(),
            created_at: now,
            last_used_at: None,
            access_token_hash: hash_token(&access_token),
            access_token_expires_at: now + ACCESS_TOKEN_TTL_MS,
            refresh_token_hash: hash_token(&refresh_token),
            refresh_token_expires_at: now + REFRESH_TOKEN_TTL_MS,
        };
        let mut inner = self.lock();
        inner.state.grants.push(grant);
        self.save(&inner.state);
        IssuedTokens {
            access_token,
            refresh_token,
            expires_in: ACCESS_TOKEN_TTL_MS / 1000,
            scopes,
        }
    }

    /// Rotates the refresh token; the old one stops working immediately.
    pub fn refresh(&self, client_id: &str, refresh_token: &str) -> Option<IssuedTokens> {
        let digest = hash_token(refresh_token);
        let now = (self.now)();
        let mut inner = self.lock();
        let grant = inner
            .state
            .grants
            .iter_mut()
            .find(|g| g.refresh_token_hash == digest)?;
        if grant.client_id != client_id || grant.refresh_token_expires_at <= now {
            return None;
        }
        let access_token = random_token("fcat_");
        let next_refresh = random_token("fcrt_");
        grant.access_token_hash = hash_token(&access_token);
        grant.access_token_expires_at = now + ACCESS_TOKEN_TTL_MS;
        grant.refresh_token_hash = hash_token(&next_refresh);
        grant.refresh_token_expires_at = now + REFRESH_TOKEN_TTL_MS;
        let scopes = grant.scopes.clone();
        self.save(&inner.state);
        Some(IssuedTokens {
            access_token,
            refresh_token: next_refresh,
            expires_in: ACCESS_TOKEN_TTL_MS / 1000,
            scopes,
        })
    }

    /// A bearer access token's grant, or None when unknown, expired or disabled.
    pub fn authenticate(&self, access_token: &str) -> Option<Grant> {
        let mut inner = self.lock();
        if !inner.state.enabled {
            return None;
        }
        let digest = hash_token(access_token);
        let now = (self.now)();
        let grant = inner
            .state
            .grants
            .iter_mut()
            .find(|g| g.access_token_hash == digest)?;
        if grant.access_token_expires_at <= now {
            return None;
        }
        // Persist last-used at most once a minute to avoid a disk write per tool call.
        let stale = grant
            .last_used_at
            .is_none_or(|t| t == 0 || now - t > 60_000);
        if stale {
            grant.last_used_at = Some(now);
        }
        let found = grant.clone();
        if stale {
            self.save(&inner.state);
        }
        Some(found)
    }

    /// RFC 7009: revoke by access or refresh token. Unknown tokens are not an error.
    pub fn revoke_token(&self, token: &str) {
        let digest = hash_token(token);
        let mut inner = self.lock();
        let before = inner.state.grants.len();
        inner
            .state
            .grants
            .retain(|g| g.access_token_hash != digest && g.refresh_token_hash != digest);
        if inner.state.grants.len() != before {
            self.save(&inner.state);
        }
    }

    pub fn revoke_grant(&self, grant_id: &str) -> bool {
        let mut inner = self.lock();
        let before = inner.state.grants.len();
        inner.state.grants.retain(|g| g.grant_id != grant_id);
        if inner.state.grants.len() == before {
            return false;
        }
        self.save(&inner.state);
        true
    }

    /// `listConnectedClients`, in the status RPC's shape.
    pub fn connected_clients(&self) -> Vec<Value> {
        let now = (self.now)();
        let inner = self.lock();
        inner
            .state
            .grants
            .iter()
            .filter(|g| g.refresh_token_expires_at > now)
            .map(|g| {
                let name = inner
                    .state
                    .clients
                    .iter()
                    .find(|c| c.client_id == g.client_id)
                    .map_or(g.client_id.clone(), |c| c.client_name.clone());
                serde_json::json!({
                    "grantId": g.grant_id,
                    "clientId": g.client_id,
                    "clientName": name,
                    "scopes": g.scopes,
                    "createdAt": g.created_at,
                    "lastUsedAt": g.last_used_at,
                })
            })
            .collect()
    }
}

/// `String.prototype.slice(0, n)` on UTF-16 code units, without splitting a pair.
fn js_slice(s: &str, n: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in s.chars() {
        units += c.len_utf16();
        if units > n {
            break;
        }
        out.push(c);
    }
    out
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;

    const NODE_FIXTURE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/connector/node-connector.json"
    ));
    /// Tokens Node issued when it wrote the fixture (connector-store.ts, clock 1765000000000).
    const NODE_ACCESS: &str = "fcat_R2ANP-_C0fqM9LmDqscCaEsRvov9dAMMM6q2yFqFVRU";
    const NODE_REFRESH: &str = "fcrt_tKooVaTtKghph-aD406SctzOs1ShDlTqbcgwOITbPGw";

    fn clocked(home: Option<&Path>, start: i64) -> (Store, Arc<AtomicI64>) {
        let clock = Arc::new(AtomicI64::new(start));
        let c = clock.clone();
        (
            Store::with_clock(home, Box::new(move || c.load(Ordering::SeqCst))),
            clock,
        )
    }

    fn temp_home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connector-store-{}", random_b64(6)));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn round_trips_a_node_written_file_byte_for_byte() {
        let home = temp_home();
        std::fs::write(home.join(FILE_NAME), NODE_FIXTURE).unwrap();
        let (store, _) = clocked(Some(&home), 1_765_000_130_000);
        assert!(store.is_enabled());
        // Node's tokens verify here; last-used is fresh, so this read writes nothing.
        let grant = store
            .authenticate(NODE_ACCESS)
            .expect("node token authenticates");
        assert_eq!(grant.scopes, vec!["read", "operate"]);
        assert_eq!(grant.last_used_at, Some(1_765_000_120_000));
        // Re-saving what was loaded reproduces Node's bytes.
        store.save(&store.lock().state.clone());
        assert_eq!(
            std::fs::read_to_string(home.join(FILE_NAME)).unwrap(),
            NODE_FIXTURE
        );
        let clients = store.connected_clients();
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0]["clientName"], "Claude");
        // A Node refresh token rotates here, and a fresh reload sees the rotation.
        let client_id = grant.client_id.clone();
        let rotated = store.refresh(&client_id, NODE_REFRESH).unwrap();
        assert!(store.refresh(&client_id, NODE_REFRESH).is_none());
        let (reloaded, _) = clocked(Some(&home), 1_765_000_140_000);
        assert!(reloaded.authenticate(&rotated.access_token).is_some());
        assert!(reloaded.authenticate(NODE_ACCESS).is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.join(FILE_NAME))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn unreadable_files_load_empty() {
        let home = temp_home();
        std::fs::write(home.join(FILE_NAME), "{not json").unwrap();
        let store = Store::new(Some(&home));
        assert!(!store.is_enabled());
        assert!(store.connected_clients().is_empty());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn scopes_normalize_like_node() {
        assert_eq!(normalize_scopes(None).unwrap(), vec!["read"]);
        assert_eq!(normalize_scopes(Some("  ")).unwrap(), vec!["read"]);
        assert_eq!(
            normalize_scopes(Some("operate")).unwrap(),
            vec!["read", "operate"]
        );
        assert_eq!(
            normalize_scopes(Some("operate read read")).unwrap(),
            vec!["read", "operate"]
        );
        assert!(normalize_scopes(Some("read admin")).is_none());
    }

    #[test]
    fn tokens_are_hashed_expire_and_rotate() {
        let (store, clock) = clocked(None, 1_000_000);
        store.set_enabled(true);
        let client = store.register_client("", vec!["https://x/cb".into()]);
        assert_eq!(client.client_name, "Unnamed client");
        assert!(client.client_id.starts_with("fcc_"));
        let tokens = store.issue_tokens(&client.client_id, vec!["read".into()]);
        assert!(tokens.access_token.starts_with("fcat_"));
        assert_eq!(tokens.expires_in, 3600);
        {
            let inner = store.lock();
            let g = &inner.state.grants[0];
            assert_eq!(g.access_token_hash, hash_token(&tokens.access_token));
            assert_ne!(g.access_token_hash, tokens.access_token);
        }
        assert!(store.authenticate(&tokens.access_token).is_some());
        assert!(store.authenticate("fcat_wrong").is_none());
        clock.fetch_add(ACCESS_TOKEN_TTL_MS, Ordering::SeqCst);
        assert!(store.authenticate(&tokens.access_token).is_none());
        // Another client cannot use this refresh token.
        assert!(store.refresh("fcc_other", &tokens.refresh_token).is_none());
        let next = store
            .refresh(&client.client_id, &tokens.refresh_token)
            .unwrap();
        assert!(store.authenticate(&next.access_token).is_some());
        store.revoke_token(&next.refresh_token);
        assert!(store.authenticate(&next.access_token).is_none());
        // Disabled: nothing authenticates, and grants are dropped.
        let again = store.issue_tokens(&client.client_id, vec!["read".into()]);
        store.set_enabled(false);
        assert!(store.authenticate(&again.access_token).is_none());
        assert!(store.connected_clients().is_empty());
    }

    #[test]
    fn consents_narrow_scopes_and_codes_are_single_use() {
        let (store, clock) = clocked(None, 5_000);
        store.set_enabled(true);
        let client = store.register_client("Claude", vec!["https://c/cb?x=1".into()]);
        let consent = store.create_consent(
            &client,
            "https://c/cb?x=1",
            vec!["read".into(), "operate".into()],
            Some("st ate".into()),
            "c",
            None,
        );
        assert_eq!(consent.user_code.len(), 9);
        assert_eq!(&consent.user_code[4..5], "-");
        assert_eq!(store.pending_consents().len(), 1);
        let answered = store
            .respond_to_consent(&consent.consent_id, true, Some(&["read".to_string()]))
            .unwrap();
        assert_eq!(answered.scopes, vec!["read"]);
        let redirect = answered.redirect_to.unwrap();
        assert!(redirect.starts_with("https://c/cb?x=1&code=fcac_"));
        assert!(redirect.ends_with("&state=st+ate"));
        // Answering twice fails; the code works once.
        assert!(store
            .respond_to_consent(&consent.consent_id, true, None)
            .is_none());
        let code = redirect
            .split("code=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        assert_eq!(store.consume_auth_code(code).unwrap().scopes, vec!["read"]);
        assert!(store.consume_auth_code(code).is_none());
        // Denial redirects with access_denied; consents expire.
        let other = store.create_consent(
            &client,
            "https://c/cb?x=1",
            vec!["read".into()],
            None,
            "c",
            None,
        );
        let denied = store
            .respond_to_consent(&other.consent_id, false, None)
            .unwrap();
        assert_eq!(
            denied.redirect_to.as_deref(),
            Some("https://c/cb?x=1&error=access_denied")
        );
        let late = store.create_consent(
            &client,
            "https://c/cb",
            vec!["read".into()],
            None,
            "c",
            None,
        );
        clock.fetch_add(CONSENT_TTL_MS, Ordering::SeqCst);
        assert!(store.consent(&late.consent_id).is_none());
    }

    #[test]
    fn pending_consents_and_registrations_are_capped() {
        let store = Store::new(None);
        let client = store.register_client("c", vec!["https://c/cb".into()]);
        for _ in 0..25 {
            store.create_consent(
                &client,
                "https://c/cb",
                vec!["read".into()],
                None,
                "c",
                None,
            );
        }
        assert_eq!(store.pending_consents().len(), MAX_PENDING_CONSENTS);
        store.issue_tokens(&client.client_id, vec!["read".into()]);
        for i in 0..MAX_REGISTERED_CLIENTS + 5 {
            store.register_client(&format!("n{i}"), vec!["https://c/cb".into()]);
        }
        // The granted client survives the cap; unauthorised ones go first.
        assert!(store.client(&client.client_id).is_some());
        assert_eq!(store.lock().state.clients.len(), MAX_REGISTERED_CLIENTS);
    }
}
