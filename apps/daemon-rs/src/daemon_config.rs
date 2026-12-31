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
    pub auth: AuthConfig,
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
    let text = crate::store::atomic::to_json_pretty(config) + "\n";
    crate::store::atomic::write_private_atomic(&path, text.as_bytes())
        .map_err(|e| e.to_string())?;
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

/// Err when config.json is damaged and was never seen whole: run on defaults, the daemon
/// would drop its password, listen address and allowed hosts, so it must not start.
pub fn load(home: Option<&Path>) -> Result<Loaded, String> {
    if let Some(state) = home.map(config_state).filter(FileState::is_unknown) {
        state.for_write()?;
    }
    let (daemon, unknown) = daemon_section(home);
    let auth = build_auth(home, &daemon, unknown, env_password_hash());
    let allow_pairing_hostname =
        parse_boolean_env(crate::branding::env_value("ALLOW_PAIRING_HOSTNAME"))
            .or(daemon.allow_pairing_hostname)
            .unwrap_or(true);

    Ok(Loaded {
        listen: daemon.listen,
        allow_pairing_hostname,
        server_id: read_or_create_server_id(home),
        auth,
    })
}

/// Which hosts and origins requests may name (`getHostnames`, `getAllowedOrigins`).
#[derive(Debug, Default, PartialEq)]
pub struct Access {
    /// `Host` allowlist: DNS-rebinding protection, shared with the Node daemon.
    pub hostnames: Hostnames,
    /// `daemon.cors.allowedOrigins` and the env, without the fixed ones.
    pub allowed_origins: Vec<String>,
}

fn build_access(daemon: DaemonSection) -> Access {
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
    let mut allowed_origins = daemon.cors.map(|c| c.allowed_origins).unwrap_or_default();
    if let Ok(extra) = std::env::var("FROGG_CORS_ORIGINS") {
        let extra = extra.split(',').map(|s| s.trim().to_string());
        allowed_origins.extend(extra.filter(|s| !s.is_empty()));
    }
    Access {
        hostnames,
        allowed_origins,
    }
}

/// `resolveTrustedProxiesConfig`: the env, then config.json, then loopback.
fn trusted_proxies(section: Option<&TrustedProxiesSection>) -> TrustedProxies {
    TrustedProxies::parse_env(std::env::var("FROGG_TRUSTED_PROXIES").ok().as_deref())
        .or(match section {
            Some(TrustedProxiesSection::Any(true)) => Some(TrustedProxies::All),
            Some(TrustedProxiesSection::List(list)) => Some(TrustedProxies::List(list.clone())),
            Some(TrustedProxiesSection::Any(false)) | None => None,
        })
        .unwrap_or_default()
}

/// FROGG_PASSWORD is plaintext in the env; the Node daemon bcrypts it at load.
/// Hashed once, since the auth store reloads far more often than the env changes.
fn env_password_hash() -> Option<String> {
    let plain = crate::branding::env_value("PASSWORD")?;
    bcrypt::hash(plain, 12).ok()
}

fn build_auth(
    home: Option<&Path>,
    daemon: &DaemonSection,
    config_unknown: bool,
    env_password_hash: Option<String>,
) -> AuthConfig {
    let section = daemon.auth.as_ref();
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
        trusted_proxies: trusted_proxies(daemon.trusted_proxies.as_ref()),
        password_hash: env_password_hash.or_else(|| section.and_then(|a| a.password.clone())),
        devices,
        claimed_at: principals.claimed_at.is_some() || unknown || config_unknown,
        local_token,
        // `<BRAND>_TRUST_LAN` / `<BRAND>_CLAIM_MODE` win over config.json (config.ts).
        trust_lan: parse_boolean_env(crate::branding::env_value("TRUST_LAN"))
            .or(section.and_then(|a| a.trust_lan))
            .or(daemon.trust_lan)
            .unwrap_or(crate::branding::DEFAULT_TRUST_LAN),
        claim_mode: parse_boolean_env(crate::branding::env_value("CLAIM_MODE"))
            .or(section.and_then(|a| a.claim_mode))
            .unwrap_or(false),
        guest: false,
    }
}

/// Auth state that follows the files the Node daemon writes: pairing, revoking,
/// re-roling or a password change takes effect on the next request, as it does
/// in Node, instead of waiting for a restart. So do the allowed hosts and origins.
pub struct AuthStore {
    home: Option<PathBuf>,
    env_password_hash: Option<String>,
    /// Every config, now and reloaded, goes through [`AuthConfig::for_guest`].
    guest: bool,
    cache: Mutex<Cached>,
}

struct Cached {
    stamps: Vec<Option<SystemTime>>,
    auth: Arc<AuthConfig>,
    access: Arc<Access>,
}

impl AuthStore {
    pub fn new(home: Option<PathBuf>, initial: AuthConfig) -> Self {
        let env_password_hash =
            crate::branding::env_value("PASSWORD").and(initial.password_hash.clone());
        let stamps = Self::stamps(home.as_deref());
        let access = build_access(daemon_section(home.as_deref()).0);
        Self {
            home,
            env_password_hash,
            guest: false,
            cache: Mutex::new(Cached {
                stamps,
                auth: Arc::new(initial),
                access: Arc::new(access),
            }),
        }
    }

    pub fn for_guest(mut self) -> Self {
        self.guest = true;
        let cache = self.cache.get_mut().unwrap_or_else(|e| e.into_inner());
        cache.auth = Arc::new((*cache.auth).clone().for_guest());
        self
    }

    /// A fixed config, for tests.
    #[cfg(test)]
    pub fn fixed(config: AuthConfig, access: Access) -> Self {
        Self {
            home: None,
            env_password_hash: None,
            guest: false,
            cache: Mutex::new(Cached {
                stamps: Vec::new(),
                auth: Arc::new(config),
                access: Arc::new(access),
            }),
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
        self.fresh().auth.clone()
    }

    pub fn access(&self) -> Arc<Access> {
        self.fresh().access.clone()
    }

    fn fresh(&self) -> std::sync::MutexGuard<'_, Cached> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if self.home.is_none() {
            return cache;
        }
        let stamps = Self::stamps(self.home.as_deref());
        if stamps != cache.stamps {
            let (daemon, unknown) = daemon_section(self.home.as_deref());
            let auth = build_auth(
                self.home.as_deref(),
                &daemon,
                unknown,
                self.env_password_hash.clone(),
            );
            let auth = if self.guest { auth.for_guest() } else { auth };
            *cache = Cached {
                stamps,
                auth: Arc::new(auth),
                access: Arc::new(build_access(daemon)),
            };
        }
        cache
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
        let loaded = load(Some(&dir)).unwrap();
        assert_eq!(
            loaded.server_id, "srv_fromdisk",
            "must reuse the Node daemon's id"
        );
        assert_eq!(loaded.listen.as_deref(), Some("0.0.0.0:9999"));
        let store = AuthStore::new(Some(dir.clone()), loaded.auth.clone());
        assert_eq!(store.access().allowed_origins, ["http://a"]);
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
        let store = AuthStore::new(Some(dir.clone()), load(Some(&dir)).unwrap().auth);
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
        let store = AuthStore::new(Some(dir.clone()), load(Some(&dir)).unwrap().auth);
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
        for text in ["{", "{}"] {
            let dir = tempdir();
            std::fs::write(dir.join("principals.json"), text).unwrap();
            std::fs::write(dir.join("local-token"), "tok").unwrap();
            let auth = load(Some(&dir)).unwrap().auth;
            assert!(auth.is_claimed(), "{text}");
            assert!(auth.devices.is_empty());
            assert_eq!(auth.local_token.as_deref(), Some("tok"), "the host gets in");
            std::fs::remove_dir_all(&dir).ok();
        }
        // A config.json that is damaged when it first appears may hold a password.
        let dir = tempdir();
        let store = AuthStore::new(Some(dir.clone()), load(Some(&dir)).unwrap().auth);
        assert!(!store.current().is_claimed());
        rewrite(dir.join("config.json"), "{ not json", 5);
        assert!(store.current().is_claimed());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn trusted_proxies_survive_a_reload_and_follow_the_file() {
        let dir = tempdir();
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"daemon":{"trustedProxies":["10.1.1.1"]}}"#).unwrap();
        let store = AuthStore::new(Some(dir.clone()), load(Some(&dir)).unwrap().auth);
        let trusts = |ip: &str| store.current().trusted_proxies.trusts(ip);
        assert!(trusts("10.1.1.1") && !trusts("127.0.0.1"));
        // An unrelated change keeps the list.
        let edited = r#"{"daemon":{"trustedProxies":["10.1.1.1"],"usageStats":true}}"#;
        rewrite(path.clone(), edited, 5);
        assert!(trusts("10.1.1.1") && !trusts("127.0.0.1"));
        rewrite(
            path.clone(),
            r#"{"daemon":{"trustedProxies":["10.2.2.2"]}}"#,
            10,
        );
        assert!(trusts("10.2.2.2") && !trusts("10.1.1.1"));
        rewrite(path, "{}", 15);
        assert!(trusts("127.0.0.1") && !trusts("10.2.2.2"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn allowed_hosts_and_origins_follow_the_file() {
        let dir = tempdir();
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"daemon":{"hostnames":["a.example"]}}"#).unwrap();
        let store = AuthStore::new(Some(dir.clone()), load(Some(&dir)).unwrap().auth);
        let hosts = |name: &str| Hostnames::List(vec![name.into()]);
        assert_eq!(store.access().hostnames, hosts("a.example"));
        assert!(store.access().allowed_origins.is_empty());
        let edited = r#"{"daemon":{"hostnames":["b.example"],
            "cors":{"allowedOrigins":["https://b.example"]}}}"#;
        rewrite(path.clone(), edited, 5);
        assert_eq!(store.access().hostnames, hosts("b.example"));
        assert_eq!(store.access().allowed_origins, ["https://b.example"]);
        // Damaged: what was last understood stays, nothing opens up.
        rewrite(path, "{ not json", 10);
        assert_eq!(store.access().hostnames, hosts("b.example"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn generates_and_persists_a_server_id_when_none_exists() {
        let dir = tempdir();
        let first = load(Some(&dir)).unwrap().server_id;
        assert!(first.starts_with("srv_"));
        assert_eq!(
            load(Some(&dir)).unwrap().server_id,
            first,
            "must be stable across restarts"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_missing_home_yields_defaults_but_a_damaged_config_fails() {
        let loaded = load(Some(Path::new("/nonexistent-frogg-home"))).unwrap();
        assert!(loaded.listen.is_none());
        assert!(loaded.auth.password_hash.is_none());
        assert_eq!(
            loaded.auth.trust_lan,
            crate::branding::DEFAULT_TRUST_LAN,
            "trustLan falls back to the brand default like the Node daemon"
        );

        let dir = tempdir();
        let path = dir.join("config.json");
        for bad in [
            "",
            "{ not json",
            "[]",
            r#"{"daemon":{"listen":7}}"#,
            r#"{"daemon":{"trustedProxies":"10.0.0.1"}}"#,
        ] {
            std::fs::write(&path, bad).unwrap();
            let error = load(Some(&dir)).err().expect(bad);
            assert!(error.contains("config.json"), "{error}");
        }
        std::fs::write(&path, r#"{"daemon":{"listen":"1.2.3.4:5"},"other":1}"#).unwrap();
        let listen = || load(Some(&dir)).unwrap().listen;
        assert_eq!(listen().as_deref(), Some("1.2.3.4:5"));
        // Damaged while running: the last good copy stays in force.
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(listen().as_deref(), Some("1.2.3.4:5"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
