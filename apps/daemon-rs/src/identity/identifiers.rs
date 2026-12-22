//! Identifiers (email, Discord, …), one-time codes, attestation nonces and the small
//! audit log (user-profiles plan, phase 2). Only a `verified` identifier attributes
//! messages; at most one user holds a given verified identifier.

use rusqlite::{params, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::store::now_ms;
use super::IdentityStore;

/// A one-time code lives 10 minutes and takes 5 tries.
pub const OTP_TTL_MS: i64 = 10 * 60 * 1000;
pub const OTP_TRIES: i64 = 5;
/// A plugin link code lives 15 minutes.
pub const LINK_TTL_MS: i64 = 15 * 60 * 1000;
/// Sends per hour: per user, and per address.
pub const SENDS_PER_USER_HOUR: i64 = 5;
pub const SENDS_PER_ADDRESS_HOUR: i64 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identifier {
    pub id: String,
    pub user_id: String,
    pub kind: String,
    pub value_norm: String,
    pub display: Option<String>,
    /// `unverified | pending | verified`.
    pub state: String,
    /// `email_otp` or the attesting plugin's id.
    pub verifier: Option<String>,
    pub link_code: Option<String>,
    pub expires_at: Option<i64>,
    pub verified_at: Option<i64>,
}

impl Identifier {
    pub fn verified(&self) -> bool {
        self.state == "verified"
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum OtpCheck {
    Verified,
    Wrong { attempts_left: i64 },
    Expired,
    NoCode,
}

/// Lower-cased, trimmed; email must look like one; Discord is a snowflake.
pub fn normalize(kind: &str, value: &str) -> Option<String> {
    let v = value.trim();
    match kind {
        "email" => {
            let v = v.to_lowercase();
            let (local, domain) = v.split_once('@')?;
            (!local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && v.len() <= 254
                && !v
                    .chars()
                    .any(|c| c.is_whitespace() || c == '<' || c == '>' || c == ','))
            .then_some(v)
        }
        "discord" => (v.len() >= 15 && v.len() <= 21 && v.bytes().all(|b| b.is_ascii_digit()))
            .then(|| v.to_string()),
        _ => (!v.is_empty() && v.len() <= 200).then(|| v.to_lowercase()),
    }
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("OS randomness");
    b
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Six digits, uniform.
pub fn new_otp() -> String {
    loop {
        let n = u32::from_le_bytes(random_bytes::<4>());
        // Reject the tail so every code is equally likely.
        if n < u32::MAX - (u32::MAX % 1_000_000) {
            return format!("{:06}", n % 1_000_000);
        }
    }
}

/// Eight characters from an alphabet without look-alikes.
pub fn new_link_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    random_bytes::<8>()
        .iter()
        .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
        .collect()
}

fn hash_code(salt: &str, code: &str) -> String {
    hex(&Sha256::digest(format!("{salt}:{code}").as_bytes()))
}

fn row_to_identifier(r: &rusqlite::Row) -> rusqlite::Result<Identifier> {
    Ok(Identifier {
        id: r.get("id")?,
        user_id: r.get("user_id")?,
        kind: r.get("kind")?,
        value_norm: r.get("value_norm")?,
        display: r.get("display")?,
        state: r.get("state")?,
        verifier: r.get("verifier")?,
        link_code: r.get("link_code")?,
        expires_at: r.get("expires_at")?,
        verified_at: r.get("verified_at")?,
    })
}

impl IdentityStore {
    /// Sets the user's display name; bumps `profile_rev`.
    pub fn set_display_name(&self, user_id: &str, name: &str) -> bool {
        self.conn()
            .execute(
                "UPDATE users SET display_name = ?2, profile_rev = profile_rev + 1 WHERE id = ?1",
                params![user_id, name.trim()],
            )
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    pub fn bump_rev(&self, user_id: &str) {
        let _ = self.conn().execute(
            "UPDATE users SET profile_rev = profile_rev + 1 WHERE id = ?1",
            [user_id],
        );
    }

    pub fn set_device_name(&self, device_id: &str, name: &str) {
        let _ = self.conn().execute(
            "UPDATE devices SET device_name = ?2 WHERE id = ?1",
            params![device_id, name.trim()],
        );
    }

    pub fn identifiers(&self, user_id: &str) -> Vec<Identifier> {
        let conn = self.conn();
        let Ok(mut stmt) =
            conn.prepare("SELECT * FROM identifiers WHERE user_id = ?1 ORDER BY created_at, rowid")
        else {
            return Vec::new();
        };
        stmt.query_map([user_id], row_to_identifier)
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn identifier(&self, id: &str) -> Option<Identifier> {
        self.conn()
            .query_row(
                "SELECT * FROM identifiers WHERE id = ?1",
                [id],
                row_to_identifier,
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Adds an unverified identifier (or, with a link code, a pending one). The same
    /// kind+value already on this user is returned as is.
    pub fn add_identifier(
        &self,
        user_id: &str,
        kind: &str,
        value_norm: &str,
        display: Option<&str>,
        link_code: Option<&str>,
    ) -> rusqlite::Result<Identifier> {
        if !value_norm.is_empty() {
            if let Some(existing) = self
                .identifiers(user_id)
                .into_iter()
                .find(|i| i.kind == kind && i.value_norm == value_norm)
            {
                return Ok(existing);
            }
        }
        let id = format!("idn_{}", uuid::Uuid::new_v4().simple());
        let now = now_ms();
        let (state, expires) = match link_code {
            Some(_) => ("pending", Some(now + LINK_TTL_MS)),
            None => ("unverified", None),
        };
        self.conn().execute(
            "INSERT INTO identifiers(id, user_id, kind, value_norm, display, state, link_code, expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![id, user_id, kind, value_norm, display, state, link_code, expires, now],
        )?;
        Ok(self.identifier(&id).expect("just inserted"))
    }

    pub fn remove_identifier(&self, id: &str) -> bool {
        self.conn()
            .execute("DELETE FROM identifiers WHERE id = ?1", [id])
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    /// The user's email addresses, the one still to be confirmed first. At most one of each:
    /// a verified address stays until the one that replaces it is confirmed.
    pub fn emails_of(&self, user_id: &str) -> Vec<Identifier> {
        let mut emails = self.identifiers(user_id);
        emails.retain(|i| i.kind == "email");
        emails.sort_by_key(Identifier::verified);
        emails
    }

    /// Who holds a verified `kind`+`value`, with their display name.
    pub fn verified_holder(&self, kind: &str, value_norm: &str) -> Option<(String, String)> {
        self.conn()
            .query_row(
                "SELECT u.id, u.display_name FROM identifiers i JOIN users u ON u.id = i.user_id
                 WHERE i.kind = ?1 AND i.value_norm = ?2 AND i.state = 'verified'",
                params![kind, value_norm],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// A live pending plugin link with this code.
    pub fn pending_by_code(&self, kind: &str, code: &str) -> Option<Identifier> {
        self.conn()
            .query_row(
                "SELECT * FROM identifiers WHERE kind = ?1 AND link_code = ?2 AND state = 'pending'
                   AND expires_at > ?3",
                params![kind, code.trim().to_uppercase(), now_ms()],
                row_to_identifier,
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Marks an identifier verified. Fails when another user already holds it.
    pub fn mark_verified(
        &self,
        id: &str,
        verifier: &str,
        value_norm: Option<&str>,
        display: Option<&str>,
        attestation: Option<&[u8]>,
    ) -> Result<Identifier, String> {
        let current = self.identifier(id).ok_or("Unknown identifier")?;
        let value = value_norm.unwrap_or(&current.value_norm).to_string();
        if let Some((holder, _)) = self.verified_holder(&current.kind, &value) {
            if holder != current.user_id {
                return Err("Another user has already verified this identifier".into());
            }
        }
        {
            let conn = self.conn();
            // The same value pending or unverified elsewhere on this user is folded in.
            conn.execute(
                "DELETE FROM identifiers WHERE user_id = ?1 AND kind = ?2 AND value_norm = ?3 AND id != ?4",
                params![current.user_id, current.kind, value, id],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE identifiers SET state = 'verified', verifier = ?2, value_norm = ?3,
                    display = COALESCE(?4, display), attestation = ?5, verified_at = ?6,
                    link_code = NULL, expires_at = NULL
                 WHERE id = ?1",
                params![id, verifier, value, display, attestation, now_ms()],
            )
            .map_err(|e| e.to_string())?;
            // A user has one address: the confirmed one takes over from the one before it.
            if current.kind == "email" {
                conn.execute(
                    "DELETE FROM identifiers WHERE user_id = ?1 AND kind = 'email' AND id != ?2",
                    params![current.user_id, id],
                )
                .map_err(|e| e.to_string())?;
            }
            conn.execute("DELETE FROM otp_challenges WHERE identifier_id = ?1", [id])
                .map_err(|e| e.to_string())?;
        }
        self.bump_rev(&current.user_id);
        self.identifier(id)
            .ok_or_else(|| "Unknown identifier".into())
    }

    /// Room to send another code to `address` for `user_id` this hour.
    pub fn may_send(&self, user_id: &str, address: &str) -> bool {
        let since = now_ms() - 60 * 60 * 1000;
        let conn = self.conn();
        let count = |sql: &str, key: &str| -> i64 {
            conn.query_row(sql, params![key, since], |r| r.get(0))
                .unwrap_or(i64::MAX)
        };
        count(
            "SELECT COUNT(*) FROM otp_sends WHERE user_id = ?1 AND sent_at > ?2",
            user_id,
        ) < SENDS_PER_USER_HOUR
            && count(
                "SELECT COUNT(*) FROM otp_sends WHERE address = ?1 AND sent_at > ?2",
                address,
            ) < SENDS_PER_ADDRESS_HOUR
    }

    /// Stores a fresh code (hashed) for the identifier, replacing any earlier one, and
    /// counts the send. Returns the plain code to mail.
    pub fn issue_otp(&self, identifier: &Identifier) -> rusqlite::Result<String> {
        let code = new_otp();
        let salt = hex(&random_bytes::<16>());
        let now = now_ms();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO otp_challenges(identifier_id, code_hash, salt, expires_at, attempts)
             VALUES (?1, ?2, ?3, ?4, 0)
             ON CONFLICT(identifier_id) DO UPDATE SET code_hash = excluded.code_hash,
                salt = excluded.salt, expires_at = excluded.expires_at, attempts = 0",
            params![
                identifier.id,
                hash_code(&salt, &code),
                salt,
                now + OTP_TTL_MS
            ],
        )?;
        conn.execute(
            "INSERT INTO otp_sends(user_id, address, sent_at) VALUES (?1, ?2, ?3)",
            params![identifier.user_id, identifier.value_norm, now],
        )?;
        conn.execute(
            "DELETE FROM otp_sends WHERE sent_at < ?1",
            [now - 24 * 60 * 60 * 1000],
        )?;
        conn.execute(
            "UPDATE identifiers SET state = 'pending', expires_at = ?2 WHERE id = ?1 AND state != 'verified'",
            params![identifier.id, now + OTP_TTL_MS],
        )?;
        Ok(code)
    }

    /// Withdraws a code that could not be sent.
    pub fn drop_otp(&self, identifier_id: &str) {
        let conn = self.conn();
        let _ = conn.execute(
            "DELETE FROM otp_challenges WHERE identifier_id = ?1",
            [identifier_id],
        );
        let _ = conn.execute(
            "UPDATE identifiers SET state = 'unverified', expires_at = NULL WHERE id = ?1 AND state = 'pending'",
            [identifier_id],
        );
    }

    pub fn attempts_left(&self, identifier_id: &str) -> Option<i64> {
        self.conn()
            .query_row(
                "SELECT attempts FROM otp_challenges WHERE identifier_id = ?1 AND expires_at > ?2",
                params![identifier_id, now_ms()],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
            .map(|a| (OTP_TRIES - a).max(0))
    }

    /// Checks a submitted code. Each wrong try counts; the fifth wrong one burns it.
    pub fn check_otp(&self, identifier_id: &str, code: &str) -> OtpCheck {
        let row: Option<(String, String, i64, i64)> = self
            .conn()
            .query_row(
                "SELECT code_hash, salt, expires_at, attempts FROM otp_challenges WHERE identifier_id = ?1",
                [identifier_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .ok()
            .flatten();
        let Some((hash, salt, expires, attempts)) = row else {
            return OtpCheck::NoCode;
        };
        if expires <= now_ms() || attempts >= OTP_TRIES {
            self.drop_otp(identifier_id);
            return OtpCheck::Expired;
        }
        let code: String = code.chars().filter(char::is_ascii_digit).collect();
        let given = hash_code(&salt, &code);
        // Constant-time compare of the two hex digests.
        let same = given.len() == hash.len()
            && given
                .bytes()
                .zip(hash.bytes())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0;
        if same {
            return OtpCheck::Verified;
        }
        let attempts = attempts + 1;
        let _ = self.conn().execute(
            "UPDATE otp_challenges SET attempts = ?2 WHERE identifier_id = ?1",
            params![identifier_id, attempts],
        );
        if attempts >= OTP_TRIES {
            self.drop_otp(identifier_id);
        }
        OtpCheck::Wrong {
            attempts_left: (OTP_TRIES - attempts).max(0),
        }
    }

    /// Records an attestation nonce; false when it was seen before (replay).
    pub fn use_nonce(&self, nonce: &str) -> bool {
        let now = now_ms();
        let conn = self.conn();
        let _ = conn.execute(
            "DELETE FROM attest_nonces WHERE seen_at < ?1",
            [now - 24 * 60 * 60 * 1000],
        );
        conn.execute(
            "INSERT OR IGNORE INTO attest_nonces(nonce, seen_at) VALUES (?1, ?2)",
            params![nonce, now],
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        self.conn()
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> bool {
        self.conn()
            .execute(
                "INSERT INTO meta(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .is_ok()
    }

    /// Appends an audit event to the hash-chained log (`audit.rs`).
    pub fn audit(&self, user_id: Option<&str>, action: &str, detail: Value) {
        self.append_audit(user_id, None, action, None, detail);
    }

    #[cfg(test)]
    pub fn audit_events(&self) -> Vec<(String, Value)> {
        let conn = self.conn();
        let Ok(mut stmt) = conn.prepare("SELECT action, detail FROM audit_events ORDER BY seq")
        else {
            return Vec::new();
        };
        stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map(|rows| {
                rows.filter_map(Result::ok)
                    .map(|(a, d)| (a, serde_json::from_str(&d).unwrap_or(Value::Null)))
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        assert_eq!(
            normalize("email", " Ada@Example.DEV "),
            Some("ada@example.dev".into())
        );
        assert_eq!(normalize("email", "nope"), None);
        assert_eq!(normalize("email", "a@b"), None);
        assert_eq!(
            normalize("discord", "109312345678904412"),
            Some("109312345678904412".into())
        );
        assert_eq!(normalize("discord", "ada#0001"), None);
    }

    #[test]
    fn otp_is_hashed_and_limited() {
        let store = IdentityStore::open_in_memory().unwrap();
        let user = store.create_user("Ada").unwrap();
        let email = store
            .add_identifier(&user.id, "email", "ada@example.dev", None, None)
            .unwrap();
        let code = store.issue_otp(&email).unwrap();
        assert_eq!(code.len(), 6);
        let stored: String = store
            .conn()
            .query_row("SELECT code_hash FROM otp_challenges", [], |r| r.get(0))
            .unwrap();
        assert_ne!(stored, code);
        assert_eq!(store.identifier(&email.id).unwrap().state, "pending");
        let wrong = if code == "000000" { "111111" } else { "000000" };
        for left in (1..OTP_TRIES).rev() {
            assert_eq!(
                store.check_otp(&email.id, wrong),
                OtpCheck::Wrong {
                    attempts_left: left
                }
            );
        }
        assert_eq!(
            store.check_otp(&email.id, wrong),
            OtpCheck::Wrong { attempts_left: 0 }
        );
        // Burnt: even the right code no longer works.
        assert_eq!(store.check_otp(&email.id, &code), OtpCheck::NoCode);
        assert_eq!(store.identifier(&email.id).unwrap().state, "unverified");

        let code = store.issue_otp(&email).unwrap();
        assert_eq!(store.check_otp(&email.id, &code), OtpCheck::Verified);
    }

    #[test]
    fn send_rate_limits() {
        let store = IdentityStore::open_in_memory().unwrap();
        let user = store.create_user("Ada").unwrap();
        let email = store
            .add_identifier(&user.id, "email", "ada@example.dev", None, None)
            .unwrap();
        for _ in 0..SENDS_PER_ADDRESS_HOUR {
            assert!(store.may_send(&user.id, "ada@example.dev"));
            store.issue_otp(&email).unwrap();
        }
        assert!(!store.may_send(&user.id, "ada@example.dev"));
        assert!(store.may_send("someone-else", "other@example.dev"));
    }

    #[test]
    fn one_verified_owner_per_identifier() {
        let store = IdentityStore::open_in_memory().unwrap();
        let ada = store.create_user("Ada").unwrap();
        let eve = store.create_user("Eve").unwrap();
        let a = store
            .add_identifier(&ada.id, "discord", "109312345678904412", None, None)
            .unwrap();
        let e = store
            .add_identifier(&eve.id, "discord", "109312345678904412", None, None)
            .unwrap();
        store
            .mark_verified(&a.id, "frogg.discord", None, Some("ada"), None)
            .unwrap();
        assert!(store
            .mark_verified(&e.id, "frogg.discord", None, None, None)
            .is_err());
        assert_eq!(
            store.verified_holder("discord", "109312345678904412"),
            Some((ada.id.clone(), "Ada".into()))
        );
        assert_eq!(store.user(&ada.id).unwrap().profile_rev, 1);
    }

    #[test]
    fn nonces_are_single_use() {
        let store = IdentityStore::open_in_memory().unwrap();
        assert!(store.use_nonce("n1"));
        assert!(!store.use_nonce("n1"));
    }
}
