//! Reads the same on-disk state as the Node daemon: `$FROGG_HOME/config.json` for
//! listen/CORS/password, and `$FROGG_HOME/principals.json` for issued credentials.
//!
//! A missing file yields defaults. A damaged one never does: the last good copy stays in
//! force, and with none the daemon counts as claimed (`store/guarded.rs`).

use crate::auth::{AuthConfig, Device, Role};
use crate::hostnames::{merge_hostnames, parse_hostnames_env, Hostnames};
use crate::netclass::TrustedProxies;
use crate::store::guarded::{self, Loaded as FileState};
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[derive(Debug, Default, Deserialize)]
struct PersistedConfig {
    #[serde(default)]
    daemon: Option<DaemonSection>,
}

#[derive(Debug, Default, Deserialize)]
struct DaemonSection {
    #[serde(default)]
    listen: Option<String>,
    #[serde(default)]
    cors: Option<CorsSection>,
    #[serde(default)]
    auth: Option<AuthSection>,
    #[serde(default, rename = "trustLan")]
    trust_lan: Option<bool>,
    #[serde(default)]
    hostnames: Option<HostnamesSection>,
    /// The pre-rename name for `hostnames`; still read, as the Node daemon does.
    #[serde(default, rename = "allowedHosts")]
    allowed_hosts: Option<HostnamesSection>,
    #[serde(default, rename = "allowPairingHostname")]
    allow_pairing_hostname: Option<bool>,
    #[serde(default, rename = "trustedProxies")]
    trusted_proxies: Option<TrustedProxiesSection>,
}

/// `daemon.trustedProxies`: `true` or a list.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum TrustedProxiesSection {
    Any(bool),
    List(Vec<String>),
}

/// `daemon.hostnames` is `true` or an array of patterns.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum HostnamesSection {
    Any(bool),
    List(Vec<String>),
}

impl From<HostnamesSection> for Hostnames {
    fn from(value: HostnamesSection) -> Self {
        match value {
            // Only `true` means "any"; `false` is not a documented value and
            // degrades to the defaults rather than opening the daemon up.
            HostnamesSection::Any(true) => Hostnames::Any,
            HostnamesSection::Any(false) => Hostnames::List(Vec::new()),
            HostnamesSection::List(list) => Hostnames::List(list),
        }
    }
}

/// `parseBooleanEnv`: the same accepted spellings the Node daemon takes.
fn parse_boolean_env(value: Option<String>) -> Option<bool> {
    let normalized = value?.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[derive(Debug, Default, Deserialize)]
struct CorsSection {
    #[serde(default, rename = "allowedOrigins")]
    allowed_origins: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct AuthSection {
    /// Already a hash (scrypt, or legacy bcrypt) on disk; never a plaintext password.
    #[serde(default)]
    password: Option<String>,
    #[serde(default, rename = "trustLan")]
    trust_lan: Option<bool>,
    #[serde(default, rename = "claimMode")]
    claim_mode: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct PrincipalsFile {
    #[serde(default, rename = "claimedAt")]
    claimed_at: Option<String>,
    principals: Vec<Principal>,
}

#[derive(Debug, Default, Deserialize)]
struct Principal {
    credentials: Vec<Credential>,
}

#[derive(Debug, Deserialize)]
struct Credential {
    #[serde(default)]
    id: Option<String>,
    sha256: String,
    /// Absent reads as owner, matching `claim-store.ts`.
    #[serde(default)]
    role: Option<Role>,
    #[serde(default, rename = "pairedVia")]
    paired_via: Option<String>,
}

pub struct Loaded {
    pub listen: Option<String>,
    /// Stable id shared with the Node daemon via $FROGG_HOME/server-id.
    pub server_id: String,
    pub allowed_origins: Vec<String>,
    pub auth: AuthConfig,
    /// `Host` allowlist: DNS-rebinding protection, shared with the Node daemon.
    pub hostnames: Hostnames,
    /// Whether the brand's pairing hostname is allowed without being listed.
    pub allow_pairing_hostname: bool,
}

/// `$FROGG_HOME` (brand-prefixed), else `~/.frogg`. An absolute `$FROGG_HOME` needs no
/// user home: a service environment can set it without `HOME`.
pub fn resolve_home() -> Option<PathBuf> {
    let explicit = crate::branding::env_value("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    if explicit.is_some() {
        return explicit;
    }
    let base = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()?;
    Some(crate::branding::home_path(PathBuf::from(base)))
}

/// `config.json`: an object whose access fields have the types they are read as.
pub fn config_state(home: &Path) -> FileState {
    guarded::read(&home.join("config.json"), |value| {
        if !value.is_object() {
            return Err("expected an object".into());
        }
        PersistedConfig::deserialize(value)
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
}

/// config.json as readers see it: `{}` when missing, the last good copy while damaged.
pub fn config_value(home: &Path) -> Value {
    config_state(home)
        .usable()
        .map_or_else(|| Value::Object(Default::default()), |v| (*v).clone())
}

/// config.json to change and hand to [`save_config`]. Err while it is damaged: written back,
/// the change would replace everything the file holds.
pub fn config_for_write(home: &Path) -> Result<Value, String> {
    Ok(config_state(home)
        .for_write()?
        .map_or_else(|| Value::Object(Default::default()), |v| (*v).clone()))
}

pub fn save_config(home: &Path, config: &Value) -> Result<(), String> {
    let path = home.join("config.json");
    crate::store::atomic::write_json_atomic(&path, config).map_err(|e| e.to_string())?;
    guarded::wrote(&path, config);
    Ok(())
}

/// `principals.json`, version 1 or 2. Anything else is damaged: read leniently, it would
/// look like a daemon nobody owns.
pub fn principals_state(home: &Path) -> FileState {
    guarded::read(&home.join("principals.json"), |value| {
        if !matches!(value["version"].as_i64(), Some(1 | 2)) {
            return Err("unknown version".into());
        }
        PrincipalsFile::deserialize(value)
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
}

/// The `daemon` section in force, and whether config.json is damaged with no good copy to
/// go by: it may hold the password.
fn daemon_section(home: Option<&Path>) -> (DaemonSection, bool) {
    let Some(state) = home.map(config_state) else {
        return Default::default();
    };
    let unknown = state.is_unknown();
    let section = state
        .usable()
        .and_then(|v| PersistedConfig::deserialize(&*v).ok())
        .and_then(|c| c.daemon)
        .unwrap_or_default();
    (section, unknown)
}

pub fn load(home: Option<&Path>) -> Loaded {
    let (daemon, unknown) = daemon_section(home);
    let mut auth = build_auth(
        home,
        daemon.auth.as_ref(),
        daemon.trust_lan,
        env_password_hash(),
    );
    auth.claimed_at |= unknown;
    // `resolveTrustedProxiesConfig`: the env, then config.json, then loopback.
    auth.trusted_proxies =
        TrustedProxies::parse_env(std::env::var("FROGG_TRUSTED_PROXIES").ok().as_deref())
            .or(match daemon.trusted_proxies.clone() {
                Some(TrustedProxiesSection::Any(true)) => Some(TrustedProxies::All),
                Some(TrustedProxiesSection::Any(false)) => None,
                Some(TrustedProxiesSection::List(list)) => Some(TrustedProxies::List(list)),
                None => None,
            })
            .unwrap_or_default();

    // `mergeHostnames`: config.json and the env append rather than replace, so
    // a launch-time value does not silence a persisted entry.
    let hostnames = merge_hostnames([
        daemon
            .hostnames
            .or(daemon.allowed_hosts)
            .map(Hostnames::from)
            .unwrap_or_default(),
        parse_hostnames_env(
            std::env::var("FROGG_HOSTNAMES")
                .or_else(|_| std::env::var("FROGG_ALLOWED_HOSTS"))
                .ok()
                .as_deref(),
        )
        .unwrap_or_default(),
    ]);
    let allow_pairing_hostname =
        parse_boolean_env(crate::branding::env_value("ALLOW_PAIRING_HOSTNAME"))
            .or(daemon.allow_pairing_hostname)
            .unwrap_or(true);

    Loaded {
        listen: daemon.listen,
        hostnames,
        allow_pairing_hostname,
        server_id: read_or_create_server_id(home),
        allowed_origins: daemon.cors.map(|c| c.allowed_origins).unwrap_or_default(),
        auth,
    }
}

/// FROGG_PASSWORD is plaintext in the env; the Node daemon bcrypts it at load.
/// Hashed once, since the auth store reloads far more often than the env changes.
fn env_password_hash() -> Option<String> {
    let plain = crate::branding::env_value("PASSWORD")?;
    bcrypt::hash(plain, 12).ok()
}

fn build_auth(
    home: Option<&Path>,
    section: Option<&AuthSection>,
    legacy_trust_lan: Option<bool>,
    env_password_hash: Option<String>,
) -> AuthConfig {
    let state = home.map(principals_state).unwrap_or(FileState::Missing);
    // Who owns the daemon is not known: it is not up for claiming.
    let unknown = state.is_unknown();
    let principals: PrincipalsFile = state
        .usable()
        .and_then(|v| PrincipalsFile::deserialize(&*v).ok())
        .unwrap_or_default();
    // What the identity store adds (user, signing key, key epoch); absent fields stay
    // unassigned, so a missing or unreadable identity.db changes nothing.
    let identity = home
        .filter(|h| h.join("principals.json").exists())
        .and_then(crate::identity::IdentityStore::shared);
    let devices = principals
        .principals
        .into_iter()
        .flat_map(|p| p.credentials)
        // A device registered for a local-token connection holds a secret nobody has
        // and does not claim the daemon (`isClaimed` in claim-store.ts).
        .filter(|c| c.paired_via.as_deref() != Some("local"))
        .map(|c| {
            let mut device = Device::new(c.sha256, c.role.unwrap_or(Role::Owner));
            if let Some(record) = identity
                .as_ref()
                .zip(c.id.as_deref())
                .and_then(|(store, id)| store.device(id))
            {
                device.user_id = record.user_id;
                device.pubkey = record.sign_pubkey;
                device.key_epoch = record.key_epoch;
            }
            device
        })
        .collect();
    let local_token = home
        .and_then(|h| std::fs::read_to_string(h.join("local-token")).ok())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    AuthConfig {
        trusted_proxies: Default::default(),
        password_hash: env_password_hash.or_else(|| section.and_then(|a| a.password.clone())),
        devices,
        claimed_at: principals.claimed_at.is_some() || unknown,
        local_token,
        // `<BRAND>_TRUST_LAN` / `<BRAND>_CLAIM_MODE` win over config.json (config.ts).
        trust_lan: parse_boolean_env(crate::branding::env_value("TRUST_LAN"))
            .or(section.and_then(|a| a.trust_lan))
            .or(legacy_trust_lan)
            .unwrap_or(crate::branding::DEFAULT_TRUST_LAN),
        claim_mode: parse_boolean_env(crate::branding::env_value("CLAIM_MODE"))
            .or(section.and_then(|a| a.claim_mode))
            .unwrap_or(false),
    }
}

/// Auth state that follows the files the Node daemon writes: pairing, revoking,
/// re-roling or a password change takes effect on the next request, as it does
/// in Node, instead of waiting for a restart.
pub struct AuthStore {
    home: Option<PathBuf>,
    env_password_hash: Option<String>,
    cache: Mutex<(Vec<Option<SystemTime>>, Arc<AuthConfig>)>,
}

impl AuthStore {
    pub fn new(home: Option<PathBuf>, initial: AuthConfig) -> Self {
        let env_password_hash =
            crate::branding::env_value("PASSWORD").and(initial.password_hash.clone());
        let stamps = Self::stamps(home.as_deref());
        Self {
            home,
            env_password_hash,
            cache: Mutex::new((stamps, Arc::new(initial))),
        }
    }

    /// A fixed config, for tests.
    #[cfg(test)]
    pub fn fixed(config: AuthConfig) -> Self {
        Self {
            home: None,
            env_password_hash: None,
            cache: Mutex::new((Vec::new(), Arc::new(config))),
        }
    }

    fn stamps(home: Option<&Path>) -> Vec<Option<SystemTime>> {
        let Some(home) = home else { return Vec::new() };
        ["config.json", "principals.json", "local-token"]
            .iter()
            .map(|f| {
                std::fs::metadata(home.join(f))
                    .and_then(|m| m.modified())
                    .ok()
            })
            .collect()
    }

    pub fn current(&self) -> Arc<AuthConfig> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if self.home.is_none() {
            return cache.1.clone();
        }
        let stamps = Self::stamps(self.home.as_deref());
        if stamps != cache.0 {
            let (daemon, unknown) = daemon_section(self.home.as_deref());
            let mut auth = build_auth(
                self.home.as_deref(),
                daemon.auth.as_ref(),
                daemon.trust_lan,
                self.env_password_hash.clone(),
            );
            auth.claimed_at |= unknown;
            *cache = (stamps, Arc::new(auth));
        }
        cache.1.clone()
    }
}

/// Reuses the Node daemon's server-id so both report the same identity for the
/// same home. Falls back to an ephemeral id when there is no writable home.
fn read_or_create_server_id(home: Option<&Path>) -> String {
    // `<BRAND>_SERVER_ID` wins, and is persisted when no id is on disk yet (server-id.ts).
    let env_override = crate::branding::env_value("SERVER_ID");
    let Some(path) = home.map(|h| h.join("server-id")) else {
        return env_override.unwrap_or_else(ephemeral_server_id);
    };
    if let Some(id) = env_override {
        if !path.exists() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = crate::store::atomic::write_file_atomic(&path, format!("{id}\n").as_bytes());
        }
        return id;
    }
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let generated = ephemeral_server_id();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, &generated);
    generated
}

fn ephemeral_server_id() -> String {
    // Matches the Node daemon's srv_<token> shape.
    format!("srv_{}", uuid::Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-rs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_listen_origins_and_credentials() {
        let dir = tempdir();
        std::fs::write(
            dir.join("config.json"),
            r#"{"daemon":{"listen":"0.0.0.0:9999","cors":{"allowedOrigins":["http://a"]},
                "auth":{"password":"$2b$12$abc","trustLan":false,"claimMode":true}}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("principals.json"),
            r#"{"version":2,"claimedAt":"t","principals":[{"id":"p","label":"l","createdAt":"t","permissions":[],
                "credentials":[{"id":"c","sha256":"aa","createdAt":"t","name":"n"},
                               {"id":"d","sha256":"bb","createdAt":"t","name":"m","role":"viewer"}]}]}"#,
        )
        .unwrap();

        std::fs::write(dir.join("server-id"), "srv_fromdisk\n").unwrap();
        let loaded = load(Some(&dir));
        assert_eq!(
            loaded.server_id, "srv_fromdisk",
            "must reuse the Node daemon's id"
        );
        assert_eq!(loaded.listen.as_deref(), Some("0.0.0.0:9999"));
        assert_eq!(loaded.allowed_origins, vec!["http://a".to_string()]);
        assert_eq!(loaded.auth.password_hash.as_deref(), Some("$2b$12$abc"));
        assert_eq!(
            loaded.auth.devices,
            vec![
                Device::new("aa", Role::Owner),
                Device::new("bb", Role::Viewer),
            ],
            "an absent role reads as owner"
        );
        assert!(loaded.auth.claimed_at);
        assert!(!loaded.auth.trust_lan);
        assert!(loaded.auth.claim_mode);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_store_follows_revocations_without_a_restart() {
        let dir = tempdir();
        let principals = |creds: &str| {
            format!(
                r#"{{"version":2,"principals":[{{"id":"p","label":"l","createdAt":"t","permissions":[],"credentials":[{creds}]}}]}}"#
            )
        };
        std::fs::write(
            dir.join("principals.json"),
            principals(r#"{"id":"c","sha256":"aa","createdAt":"t","name":"n"}"#),
        )
        .unwrap();
        let store = AuthStore::new(Some(dir.clone()), load(Some(&dir)).auth);
        assert_eq!(store.current().devices.len(), 1);
        // Revoke; make sure the mtime moves even on coarse-grained filesystems.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("principals.json"), principals("")).unwrap();
        let file = std::fs::File::options()
            .write(true)
            .open(dir.join("principals.json"))
            .unwrap();
        file.set_modified(SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        assert!(store.current().devices.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Writes a file and moves its mtime, so the store looks again.
    fn rewrite(path: PathBuf, text: &str, tick: u64) {
        std::fs::write(&path, text).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() + std::time::Duration::from_secs(tick))
            .unwrap();
    }

    #[test]
    fn a_damaged_file_keeps_the_last_good_auth_state() {
        let dir = tempdir();
        let principals =
            r#"{"version":2,"principals":[{"id":"p","credentials":[{"id":"c","sha256":"aa"}]}]}"#;
        let config = r#"{"daemon":{"auth":{"password":"$2b$12$abc"}}}"#;
        std::fs::write(dir.join("principals.json"), principals).unwrap();
        std::fs::write(dir.join("config.json"), config).unwrap();
        let store = AuthStore::new(Some(dir.clone()), load(Some(&dir)).auth);
        let mut tick = 0;
        for bad in [
            "",
            "{",
            "{}",
            r#"{"version":2}"#,
            r#"{"daemon":{"auth":[7]}}"#,
        ] {
            for name in ["principals.json", "config.json"] {
                // `{}` and unknown keys are fine in config.json.
                if name == "config.json" && matches!(bad, "{}" | r#"{"version":2}"#) {
                    continue;
                }
                tick += 5;
                rewrite(dir.join(name), bad, tick);
                let auth = store.current();
                assert_eq!(
                    auth.devices,
                    [Device::new("aa", Role::Owner)],
                    "{name} {bad}"
                );
                assert_eq!(
                    auth.password_hash.as_deref(),
                    Some("$2b$12$abc"),
                    "{name} {bad}"
                );
            }
        }
        // Repaired: the file counts again.
        rewrite(dir.join("config.json"), "{}", tick + 5);
        assert!(store.current().password_hash.is_none());
        std::fs::remove_file(dir.join("principals.json")).unwrap();
        assert!(!store.current().is_claimed(), "a deleted file is a reset");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_file_damaged_from_the_start_counts_as_claimed() {
        for (name, text) in [
            ("principals.json", "{"),
            ("principals.json", "{}"),
            ("config.json", "{ not json"),
        ] {
            let dir = tempdir();
            std::fs::write(dir.join(name), text).unwrap();
            std::fs::write(dir.join("local-token"), "tok").unwrap();
            let auth = load(Some(&dir)).auth;
            assert!(auth.is_claimed(), "{name}");
            assert!(auth.devices.is_empty());
            assert_eq!(auth.local_token.as_deref(), Some("tok"), "the host gets in");
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    #[test]
    fn generates_and_persists_a_server_id_when_none_exists() {
        let dir = tempdir();
        let first = load(Some(&dir)).server_id;
        assert!(first.starts_with("srv_"));
        assert_eq!(
            load(Some(&dir)).server_id,
            first,
            "must be stable across restarts"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_missing_or_malformed_home_yields_defaults_rather_than_failing() {
        let loaded = load(Some(Path::new("/nonexistent-frogg-home")));
        assert!(loaded.listen.is_none());
        assert!(loaded.auth.password_hash.is_none());
        assert_eq!(
            loaded.auth.trust_lan,
            crate::branding::DEFAULT_TRUST_LAN,
            "trustLan falls back to the brand default like the Node daemon"
        );

        let dir = tempdir();
        std::fs::write(dir.join("config.json"), "{ not json").unwrap();
        assert!(load(Some(&dir)).listen.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }
}
