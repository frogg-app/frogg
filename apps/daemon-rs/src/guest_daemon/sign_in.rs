//! The guest's sign-in, and how often it may fail.
//!
//! Behind a tunnel every visitor can have the same address, so a stranger's failures could keep
//! the guest out. Blocks are therefore short, a stranger who does not know the username only
//! uses up the address's tries, and a browser that signed in before counts on its own.

use std::time::Duration;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};

use super::Guest;
use crate::auth_rate_limit::AuthFailureLimiter;
use crate::device_store::Devices;

/// Failures in five minutes that start a block. With one-minute blocks, at most some 14,000
/// guesses a day: far too few for a password of any strength.
pub const MAX_FAILURES: usize = 10;
const WINDOW: Duration = Duration::from_secs(5 * 60);
const BLOCK: Duration = Duration::from_secs(60);
/// How long a try waits for others being checked.
const TURN: Duration = Duration::from_secs(10);

pub struct Attempts {
    limiter: AuthFailureLimiter,
    /// One check at a time: tries sent at once must each see the failures before them, and the
    /// KDF takes memory.
    turn: tokio::sync::Mutex<()>,
}

impl Default for Attempts {
    fn default() -> Self {
        Self {
            limiter: AuthFailureLimiter::new(MAX_FAILURES, WINDOW, BLOCK, 4096),
            turn: Default::default(),
        }
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn too_many(seconds: u64) -> Response {
    let mut response = error(StatusCode::TOO_MANY_REQUESTS, "Too many failed attempts");
    let headers = response.headers_mut();
    headers.insert("Retry-After", seconds.max(1).into());
    response
}

impl Guest {
    /// `{ username, password }`: 201 with a new developer device, named after the guest.
    /// `address` is the caller's throttle key; `browser` the mark of one that signed in before.
    pub async fn sign_in(
        &self,
        devices: &Devices,
        address: &str,
        browser: Option<&str>,
        body: &Map<String, Value>,
    ) -> Response {
        let text = |key: &str, max: usize| {
            let value = body.get(key).and_then(Value::as_str);
            value.filter(|v| (1..=max).contains(&v.chars().count()))
        };
        let (Some(username), Some(password)) = (text("username", 256), text("password", 1024))
        else {
            return error(StatusCode::BAD_REQUEST, "Invalid login request");
        };
        let known_name = username.trim().eq_ignore_ascii_case(&self.username);
        let mut keys = Vec::new();
        match browser {
            Some(mark) => keys.push(format!("browser:{mark}")),
            None => {
                keys.push(format!("address:{address}"));
                if known_name {
                    keys.push("username".into());
                }
            }
        }
        let limiter = &self.attempts.limiter;
        let Ok(_turn) = tokio::time::timeout(TURN, self.attempts.turn.lock()).await else {
            return too_many(TURN.as_secs());
        };
        if let Some(key) = keys.iter().find(|key| limiter.is_blocked(key)) {
            return too_many(limiter.retry_after_seconds(key));
        }
        // With another name the password is checked all the same, but can never match: the answer
        // and the time it takes do not tell which of the two was wrong.
        let password = if known_name {
            password.to_string()
        } else {
            format!("\0{password}")
        };
        let hash = self.password_hash.clone();
        let check = move || crate::auth::verify_password(&password, &hash);
        let passed = tokio::task::spawn_blocking(check).await.unwrap_or(false);
        if !(passed && known_name) {
            for key in &keys {
                limiter.record_failure(key);
            }
            return error(StatusCode::UNAUTHORIZED, "Unauthorized");
        }
        for key in &keys {
            limiter.record_success(key);
        }
        let role = crate::auth::Role::Developer.as_legacy();
        match devices.mint(&self.username, role, "password") {
            Some(device) => (StatusCode::CREATED, Json(device)).into_response(),
            None => error(
                StatusCode::SERVICE_UNAVAILABLE,
                crate::device_store::DAMAGED_MESSAGE,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{guest, home};
    use super::*;

    struct Door {
        guest: std::sync::Arc<Guest>,
        devices: Devices,
        home: std::path::PathBuf,
    }

    impl Door {
        fn new() -> Self {
            let home = home();
            Self {
                guest: guest(&home),
                devices: Devices::new(&home, "srv", "host", "127.0.0.1:0"),
                home,
            }
        }
        async fn knock(&self, from: &str, browser: Option<&str>, user: &str, pw: &str) -> u16 {
            let body = json!({ "username": user, "password": pw, "deviceName": "Mallory" });
            let body = body.as_object().unwrap();
            let reply = self.guest.sign_in(&self.devices, from, browser, body).await;
            reply.status().as_u16()
        }
    }

    impl Drop for Door {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    #[tokio::test]
    async fn a_sign_in_makes_a_developer_named_after_the_guest() {
        let door = Door::new();
        assert_eq!(door.knock("a", None, "anna", "pw-2").await, 401);
        assert_eq!(door.knock("a", None, "bob", "pw-1").await, 401);
        assert!(door.devices.list_credentials().is_empty());
        assert_eq!(door.knock("a", None, " Anna", "pw-1").await, 201);
        // The right password is remembered as checked; another name still fails.
        assert_eq!(door.knock("a", None, "bob", "pw-1").await, 401);
        let devices = door.devices.list_credentials();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0]["name"], "anna");
        assert_eq!(devices[0]["role"], "operator");
        let body = Map::new();
        let reply = door.guest.sign_in(&door.devices, "a", None, &body).await;
        assert_eq!(reply.status(), 400);
    }

    #[tokio::test]
    async fn tries_are_counted_by_address_and_by_username() {
        let door = Door::new();
        // One address, whatever the names.
        for _ in 0..MAX_FAILURES {
            assert_eq!(door.knock("tunnel", None, "bob", "x").await, 401);
        }
        assert_eq!(door.knock("tunnel", None, "anna", "pw-1").await, 429);
        // Not knowing the username, it held up nobody elsewhere.
        assert_eq!(door.knock("home", None, "anna", "pw-1").await, 201);
        // The username, from many addresses.
        for n in 0..MAX_FAILURES {
            assert_eq!(door.knock(&format!("bot{n}"), None, "anna", "x").await, 401);
        }
        assert_eq!(door.knock("new", None, "anna", "pw-1").await, 429);
        // A browser that was here before gets in through both, and has its own limit.
        assert_eq!(door.knock("tunnel", Some("m"), "anna", "pw-1").await, 201);
        for _ in 0..MAX_FAILURES {
            assert_eq!(door.knock("tunnel", Some("m"), "anna", "x").await, 401);
        }
        assert_eq!(door.knock("tunnel", Some("m"), "anna", "pw-1").await, 429);
    }

    #[tokio::test]
    async fn tries_at_once_do_not_get_past_the_limit() {
        let door = Door::new();
        let tries = (0..40).map(|_| door.knock("a", None, "anna", "x"));
        let replies = futures_util::future::join_all(tries).await;
        assert_eq!(replies.iter().filter(|s| **s == 401).count(), MAX_FAILURES);
    }

    #[test]
    fn a_block_is_short() {
        assert!(BLOCK <= Duration::from_secs(60));
    }
}
