//! `$FROGG_HOME/identity/identity.db`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use rusqlite::{params, Connection, OptionalExtension};

use super::model::{Credential, DeviceRecord, User};
use crate::auth::Role;

const SCHEMA_VERSION: i64 = 5;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS users (
    id           TEXT PRIMARY KEY,
    display_name TEXT NOT NULL DEFAULT '',
    profile_rev  INTEGER NOT NULL DEFAULT 0,
    created_at   INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS devices (
    id           TEXT PRIMARY KEY,
    user_id      TEXT REFERENCES users(id) ON DELETE SET NULL,
    token_sha256 TEXT NOT NULL,
    sign_pubkey  BLOB,
    level        TEXT NOT NULL,
    device_name  TEXT NOT NULL DEFAULT '',
    paired_via   TEXT,
    key_epoch    INTEGER NOT NULL DEFAULT 0,
    created_at   INTEGER NOT NULL,
    last_seen_at INTEGER,
    revoked_at   INTEGER
);
CREATE INDEX IF NOT EXISTS devices_user ON devices(user_id);
CREATE TABLE IF NOT EXISTS identifiers (
    id          TEXT PRIMARY KEY,
    user_id     TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind        TEXT NOT NULL,
    value_norm  TEXT NOT NULL DEFAULT '',
    display     TEXT,
    state       TEXT NOT NULL DEFAULT 'unverified',
    verifier    TEXT,
    attestation BLOB,
    link_code   TEXT,
    expires_at  INTEGER,
    verified_at INTEGER,
    created_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS identifiers_user ON identifiers(user_id);
CREATE UNIQUE INDEX IF NOT EXISTS identifiers_verified
    ON identifiers(kind, value_norm) WHERE state = 'verified';
CREATE TABLE IF NOT EXISTS otp_challenges (
    identifier_id TEXT PRIMARY KEY REFERENCES identifiers(id) ON DELETE CASCADE,
    code_hash     TEXT NOT NULL,
    salt          TEXT NOT NULL,
    expires_at    INTEGER NOT NULL,
    attempts      INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS otp_sends (
    user_id    TEXT NOT NULL,
    address    TEXT NOT NULL,
    sent_at    INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS attest_nonces (
    nonce   TEXT PRIMARY KEY,
    seen_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS raise_requests (
    device_id    TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    level        TEXT NOT NULL,
    requested_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS grant_nonces (
    signature TEXT PRIMARY KEY,
    used_at   INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS notify_prefs (
    user_id     TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    channels    TEXT NOT NULL,
    quiet_from  TEXT,
    quiet_to    TEXT,
    tz          TEXT,
    tz_offset   INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS mentions (
    id           TEXT PRIMARY KEY,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    from_user    TEXT,
    from_device  TEXT,
    session_id   TEXT,
    kind         TEXT NOT NULL,
    excerpt      TEXT NOT NULL DEFAULT '',
    created_at   INTEGER NOT NULL,
    delivered_at INTEGER,
    held         INTEGER NOT NULL DEFAULT 0,
    acked_at     INTEGER
);
CREATE INDEX IF NOT EXISTS mentions_user ON mentions(user_id, created_at);
";

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub struct IdentityStore {
    conn: Mutex<Connection>,
    /// When each sender last named devices, for the mention rate limit (`mentions.rs`).
    pub(super) device_mentions: Mutex<Vec<(String, i64)>>,
}

fn level_str(role: Role) -> &'static str {
    role.as_wire()
}

fn row_to_device(row: &rusqlite::Row) -> rusqlite::Result<DeviceRecord> {
    let key: Option<Vec<u8>> = row.get("sign_pubkey")?;
    let level: String = row.get("level")?;
    Ok(DeviceRecord {
        id: row.get("id")?,
        user_id: row.get("user_id")?,
        token_sha256: row.get("token_sha256")?,
        sign_pubkey: key.and_then(|k| <[u8; 32]>::try_from(k.as_slice()).ok()),
        level: Role::parse(&level).unwrap_or(Role::Viewer),
        device_name: row.get("device_name")?,
        paired_via: row.get("paired_via")?,
        key_epoch: row.get::<_, i64>("key_epoch")? as u32,
        created_at: row.get("created_at")?,
        last_seen_at: row.get("last_seen_at")?,
        revoked_at: row.get("revoked_at")?,
    })
}

impl IdentityStore {
    pub fn db_path(home: &Path) -> PathBuf {
        home.join("identity").join("identity.db")
    }

    /// Opens (creating) the database under `home` and imports `principals.json`.
    pub fn open(home: &Path) -> anyhow::Result<Self> {
        let path = Self::db_path(home);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
        }
        let store = Self::with_connection(Connection::open(&path)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        store.sync_file(home)?;
        Ok(store)
    }

    #[cfg_attr(not(test), allow(dead_code))] // owner assignment lands with phase 2 profile RPCs
    pub fn open_in_memory() -> anyhow::Result<Self> {
        Self::with_connection(Connection::open_in_memory()?)
    }

    fn with_connection(conn: Connection) -> anyhow::Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(super::usage::SCHEMA)?;
        conn.execute_batch(super::join::SCHEMA)?;
        // Fails harmlessly when the column is already there.
        let _ = conn.execute_batch(super::usage::ADD_UNPRICED);
        conn.execute(
            "INSERT INTO meta(key, value) VALUES ('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SCHEMA_VERSION.to_string()],
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            device_mentions: Mutex::default(),
        })
    }

    /// One store per home for the life of the process; `None` when it cannot open
    /// (the daemon then runs exactly as before, without identity).
    pub fn shared(home: &Path) -> Option<Arc<IdentityStore>> {
        static STORES: OnceLock<Mutex<HashMap<PathBuf, Arc<IdentityStore>>>> = OnceLock::new();
        let mut stores = STORES
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(store) = stores.get(home) {
            return Some(store.clone());
        }
        match IdentityStore::open(home) {
            Ok(store) => {
                let store = Arc::new(store);
                stores.insert(home.to_path_buf(), store.clone());
                Some(store)
            }
            Err(error) => {
                tracing::warn!(%error, "identity store unavailable; devices stay as they are");
                None
            }
        }
    }

    pub(super) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// [`Self::sync`] with `home`'s `principals.json`, unless its content is unknown.
    pub fn sync_file(&self, home: &Path) -> rusqlite::Result<()> {
        match read_principals(home) {
            Some(credentials) => self.sync(&credentials),
            None => Ok(()),
        }
    }

    /// Mirrors `principals.json`: new credentials come in unassigned, existing ones take
    /// the file's token, level and name, and ones gone from the file count as revoked
    /// (epoch bumped). Nobody re-pairs.
    pub fn sync(&self, credentials: &[Credential]) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let now = now_ms();
        for c in credentials {
            tx.execute(
                "INSERT INTO devices(id, token_sha256, level, device_name, paired_via, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                    token_sha256 = excluded.token_sha256,
                    level = excluded.level,
                    device_name = excluded.device_name,
                    paired_via = excluded.paired_via,
                    revoked_at = NULL",
                params![
                    c.id,
                    c.sha256,
                    level_str(c.level),
                    c.name,
                    c.paired_via,
                    now
                ],
            )?;
        }
        let live: Vec<&str> = credentials.iter().map(|c| c.id.as_str()).collect();
        let gone: Vec<String> = {
            let mut stmt = tx.prepare("SELECT id FROM devices WHERE revoked_at IS NULL")?;
            let ids = stmt.query_map([], |r| r.get::<_, String>(0))?;
            ids.filter_map(Result::ok)
                .filter(|id| !live.contains(&id.as_str()))
                .collect()
        };
        for id in gone {
            tx.execute(
                "UPDATE devices SET revoked_at = ?2, key_epoch = key_epoch + 1 WHERE id = ?1",
                params![id, now],
            )?;
        }
        tx.commit()
    }

    pub fn device(&self, id: &str) -> Option<DeviceRecord> {
        self.conn()
            .query_row("SELECT * FROM devices WHERE id = ?1", [id], row_to_device)
            .optional()
            .ok()
            .flatten()
    }

    /// Every device that is not revoked, oldest first.
    pub fn devices(&self) -> Vec<DeviceRecord> {
        let conn = self.conn();
        let Ok(mut stmt) = conn
            .prepare("SELECT * FROM devices WHERE revoked_at IS NULL ORDER BY created_at, rowid")
        else {
            return Vec::new();
        };
        stmt.query_map([], row_to_device)
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Registers a device's signing key the first time it shows one. A registered key
    /// is never replaced by a bare token holder; it changes only after a revoke.
    pub fn register_key(&self, id: &str, pubkey: [u8; 32]) -> bool {
        self.conn()
            .execute(
                "UPDATE devices SET sign_pubkey = ?2
                 WHERE id = ?1 AND sign_pubkey IS NULL AND revoked_at IS NULL",
                params![id, pubkey.to_vec()],
            )
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    pub fn touch(&self, id: &str) {
        let _ = self.conn().execute(
            "UPDATE devices SET last_seen_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        );
    }

    /// Marks the device revoked and rotates its key: epoch bumped, key cleared.
    pub fn revoke(&self, id: &str) -> bool {
        self.conn()
            .execute(
                "UPDATE devices SET revoked_at = ?2, key_epoch = key_epoch + 1, sign_pubkey = NULL
                 WHERE id = ?1 AND revoked_at IS NULL",
                params![id, now_ms()],
            )
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    pub fn set_level(&self, id: &str, level: Role) -> bool {
        self.conn()
            .execute(
                "UPDATE devices SET level = ?2 WHERE id = ?1",
                params![id, level_str(level)],
            )
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    pub fn create_user(&self, display_name: &str) -> rusqlite::Result<User> {
        let user = User {
            id: format!("usr_{}", uuid::Uuid::new_v4().simple()),
            display_name: display_name.trim().to_string(),
            profile_rev: 0,
            created_at: now_ms(),
        };
        self.conn().execute(
            "INSERT INTO users(id, display_name, profile_rev, created_at) VALUES (?1, ?2, 0, ?3)",
            params![user.id, user.display_name, user.created_at],
        )?;
        Ok(user)
    }

    pub fn user(&self, id: &str) -> Option<User> {
        self.conn()
            .query_row(
                "SELECT id, display_name, profile_rev, created_at FROM users WHERE id = ?1",
                [id],
                |r| {
                    Ok(User {
                        id: r.get(0)?,
                        display_name: r.get(1)?,
                        profile_rev: r.get::<_, i64>(2)? as u64,
                        created_at: r.get(3)?,
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Only who the device belongs to; [`Self::join_user`] brings its spend along.
    #[cfg(test)]
    pub fn assign(&self, device_id: &str, user_id: Option<&str>) -> bool {
        self.conn()
            .execute(
                "UPDATE devices SET user_id = ?2 WHERE id = ?1",
                params![device_id, user_id],
            )
            .map(|n| n > 0)
            .unwrap_or(false)
    }
}

/// Every credential in `principals.json` (local registrations included). None when the file
/// is damaged and no good copy is known: that must not read as "every device was revoked".
fn read_principals(home: &Path) -> Option<Vec<Credential>> {
    let state = crate::daemon_config::principals_state(home);
    if state.is_unknown() {
        return None;
    }
    let Some(file) = state.usable() else {
        return Some(Vec::new());
    };
    let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let credentials = file
        .get("principals")
        .and_then(|p| p.as_array())
        .into_iter()
        .flatten()
        .flat_map(|p| {
            p.get("credentials")
                .and_then(|c| c.as_array())
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|c| {
            Some(Credential {
                id: s(&c, "id")?,
                sha256: s(&c, "sha256")?,
                // A v1 file has no role: owner, as claim-store.ts reads it.
                level: s(&c, "role")
                    .and_then(|r| Role::parse(&r))
                    .unwrap_or(Role::Owner),
                name: s(&c, "name").or_else(|| s(&c, "label")).unwrap_or_default(),
                paired_via: s(&c, "pairedVia"),
            })
        })
        .collect();
    Some(credentials)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cred(id: &str, level: Role) -> Credential {
        Credential {
            id: id.into(),
            sha256: format!("{id}-sha"),
            level,
            name: format!("{id} name"),
            paired_via: Some("code".into()),
        }
    }

    #[test]
    fn sync_imports_unassigned_and_revokes_missing() {
        let store = IdentityStore::open_in_memory().unwrap();
        store
            .sync(&[cred("a", Role::Owner), cred("b", Role::Developer)])
            .unwrap();
        let devices = store.devices();
        assert_eq!(devices.len(), 2);
        assert!(devices
            .iter()
            .all(|d| d.user_id.is_none() && d.key_epoch == 0));
        assert_eq!(store.device("b").unwrap().level, Role::Developer);

        store.sync(&[cred("a", Role::Owner)]).unwrap();
        assert_eq!(store.devices().len(), 1);
        let b = store.device("b").unwrap();
        assert!(b.revoked_at.is_some());
        assert_eq!(b.key_epoch, 1);
    }

    #[test]
    fn a_registered_key_is_not_replaced_until_revoke() {
        let store = IdentityStore::open_in_memory().unwrap();
        store.sync(&[cred("a", Role::Viewer)]).unwrap();
        assert!(store.register_key("a", [1; 32]));
        assert!(!store.register_key("a", [2; 32]));
        assert_eq!(store.device("a").unwrap().sign_pubkey, Some([1; 32]));
        assert!(store.revoke("a"));
        let a = store.device("a").unwrap();
        assert_eq!((a.sign_pubkey, a.key_epoch), (None, 1));
        assert!(!store.revoke("a"));
    }

    #[test]
    fn users_and_assignment() {
        let store = IdentityStore::open_in_memory().unwrap();
        store.sync(&[cred("a", Role::Owner)]).unwrap();
        let user = store.create_user("  Ada ").unwrap();
        assert_eq!(store.user(&user.id).unwrap().display_name, "Ada");
        assert!(store.assign("a", Some(&user.id)));
        assert_eq!(store.device("a").unwrap().user_id, Some(user.id));
    }

    #[test]
    fn migrates_principals_json_on_open() {
        let home = std::env::temp_dir().join(format!("frogg-identity-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("principals.json"),
            r#"{"version":2,"principals":[{"id":"prn_1","credentials":[
                {"id":"crd_1","sha256":"aa","name":"Laptop","role":"operator","pairedVia":"code"},
                {"id":"crd_2","sha256":"bb","name":"CLI","pairedVia":"local"}]}]}"#,
        )
        .unwrap();
        let store = IdentityStore::open(&home).unwrap();
        assert!(IdentityStore::db_path(&home).exists());
        let devices = store.devices();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].level, Role::Developer);
        assert_eq!(devices[1].level, Role::Owner);
        assert!(devices.iter().all(|d| d.user_id.is_none()));
        drop(store);
        // Reopening is idempotent.
        assert_eq!(IdentityStore::open(&home).unwrap().devices().len(), 2);
        // A damaged file revokes nobody, with or without a good copy to go by.
        std::fs::write(home.join("principals.json"), "{").unwrap();
        assert_eq!(IdentityStore::open(&home).unwrap().devices().len(), 2);
        std::fs::remove_file(home.join("principals.json")).unwrap();
        crate::daemon_config::principals_state(&home);
        std::fs::write(home.join("principals.json"), "{").unwrap();
        assert_eq!(IdentityStore::open(&home).unwrap().devices().len(), 2);
        std::fs::remove_dir_all(&home).ok();
    }
}
