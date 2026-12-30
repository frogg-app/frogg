//! The web client's sign-in: a password of its own (`features.webUi.passwordHash`), the page
//! that asks for it, and the cookie that remembers a signed-in browser.
//!
//! Signing in registers the browser as a device, like the daemon password does, and hands the
//! page that device's credential, which the app then connects with. The cookie only unlocks the
//! app's static files. Browsers send cookies to every port of a host, so it must never be the
//! credential itself.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::branding;
use crate::pair_page::escape_html;

pub const PASSWORD_MIN: usize = 8;
pub const PASSWORD_MAX: usize = 1024;
const SESSION_SECS: u64 = 30 * 24 * 60 * 60;

/// Checks a sign-in body against the password hash and registers the browser
/// (`device_access::login`): 201 with the new credential, or the refusal.
pub type SignIn = Arc<
    dyn Fn(SocketAddr, HeaderMap, Vec<u8>, String) -> Pin<Box<dyn Future<Output = Response> + Send>>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct Hooks {
    pub sign_in: SignIn,
    /// Whether a device (by credential id) is still registered; removing it signs it out.
    pub device_known: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// HMAC-SHA256 (RFC 2104) as hex.
fn hmac_hex(key: &[u8], message: &[u8]) -> String {
    let mut block = [0u8; 64];
    if key.len() > block.len() {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let inner = Sha256::new()
        .chain_update(block.map(|b| b ^ 0x36))
        .chain_update(message)
        .finalize();
    Sha256::new()
        .chain_update(block.map(|b| b ^ 0x5c))
        .chain_update(inner)
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Named by port: cookies are shared by every port of a host, and it may run two daemons.
fn cookie_name(port: u16) -> String {
    format!("{}_web_{port}", branding::ID.replace('-', "_"))
}

/// `<expires>.<device>.<mac>`, keyed by the password hash: a new password ends every session.
fn session_value(hash: &str, device: &str, expires: u64) -> String {
    let body = format!("{expires}.{device}");
    let mac = hmac_hex(hash.as_bytes(), body.as_bytes());
    format!("{body}.{mac}")
}

/// The device a session value was made for, while it is genuine and not expired.
fn session_device(hash: &str, value: &str, now: u64) -> Option<String> {
    let (body, mac) = value.rsplit_once('.')?;
    let expected = hmac_hex(hash.as_bytes(), body.as_bytes());
    if !bool::from(expected.as_bytes().ct_eq(mac.as_bytes())) {
        return None;
    }
    let (expires, device) = body.split_once('.')?;
    (expires.parse::<u64>().ok()? > now).then(|| device.to_string())
}

pub fn signed_in(headers: &HeaderMap, port: u16, hash: &str, hooks: &Hooks) -> bool {
    let name = cookie_name(port);
    headers
        .get_all("cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(key, _)| *key == name)
        .filter_map(|(_, value)| session_device(hash, value, now_secs()))
        .any(|device| (hooks.device_known)(&device))
}

/// `POST /login`: on success the reply also carries the session cookie.
pub async fn sign_in(
    hooks: &Hooks,
    peer: SocketAddr,
    headers: HeaderMap,
    body: axum::body::Body,
    hash: String,
    port: u16,
    https: bool,
) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, crate::device_access::BODY_LIMIT).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let reply = (hooks.sign_in)(peer, headers, bytes.to_vec(), hash.clone()).await;
    let (mut parts, body) = reply.into_parts();
    parts
        .headers
        .insert("Cache-Control", "no-store".parse().unwrap());
    let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if parts.status == StatusCode::CREATED {
        let device = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v["credentialId"].as_str().map(str::to_string));
        let cookie = device.and_then(|device| {
            format!(
                "{}={}; Path=/; Max-Age={SESSION_SECS}; HttpOnly; SameSite=Lax{}",
                cookie_name(port),
                session_value(&hash, &device, now_secs() + SESSION_SECS),
                if https { "; Secure" } else { "" }
            )
            .parse()
            .ok()
        });
        let Some(cookie) = cookie else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        parts.headers.insert("Set-Cookie", cookie);
    }
    Response::from_parts(parts, bytes.into())
}

/// What a browser that has not signed in gets: the page for a navigation, else a bare 401.
pub fn locked(headers: &HeaderMap, label: &str) -> Response {
    let wants_page = headers
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"));
    if !wants_page {
        return (StatusCode::UNAUTHORIZED, [("Cache-Control", "no-store")]).into_response();
    }
    (
        [
            ("Content-Type", "text/html; charset=utf-8"),
            ("Cache-Control", "no-store"),
            ("Content-Security-Policy", PAGE_CSP),
            ("Referrer-Policy", "no-referrer"),
            ("X-Content-Type-Options", "nosniff"),
        ],
        render(label),
    )
        .into_response()
}

const PAGE_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// The gem of the app's `Logo`, still.
const GEM: &str = r##"<polygon points="12,1 22,7 22,17 12,23 2,17 2,7" fill="currentColor"/><polygon points="12,1 22,7 12,12" fill="#fff" opacity=".28"/><polygon points="2,17 12,12 12,23" fill="#000" opacity=".25"/>"##;

fn render(label: &str) -> String {
    use branding::*;
    let colors = format!(
        ":root{{color-scheme:light dark;--accent:{COLOR_DARK_ACCENT};--accent-fg:{COLOR_DARK_ACCENT_FOREGROUND};--bg:{COLOR_DARK_BACKGROUND};--fg:{COLOR_DARK_FOREGROUND};--bad:#f0928a}}\n@media (prefers-color-scheme:light){{:root{{--accent:{COLOR_LIGHT_ACCENT};--accent-fg:{COLOR_LIGHT_ACCENT_FOREGROUND};--bg:{COLOR_LIGHT_BACKGROUND};--fg:{COLOR_LIGHT_FOREGROUND};--bad:#b3261e}}}}"
    );
    include_str!("web_login.html")
        .replace("{{colors}}", &colors)
        .replace("{{gem}}", GEM)
        .replace("{{name}}", &escape_html(NAME))
        // Last: the label is the host's own name and must not be expanded again.
        .replace("{{host}}", &escape_html(label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc_4231() {
        assert_eq!(
            hmac_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn a_session_ends_with_its_time_its_password_or_a_change_to_it() {
        let value = session_value("hash", "crd_1", 100);
        assert_eq!(session_device("hash", &value, 99).as_deref(), Some("crd_1"));
        assert_eq!(session_device("hash", &value, 100), None);
        assert_eq!(session_device("other", &value, 99), None);
        let forged = value.replacen("crd_1", "crd_2", 1);
        assert_eq!(session_device("hash", &forged, 99), None);
        assert_eq!(session_device("hash", "", 0), None);
    }

    #[test]
    fn the_page_escapes_the_host_name() {
        let html = render("<b>{{name}}");
        assert!(html.contains("&lt;b&gt;{{name}}"));
        assert!(!html.contains("{{colors}}") && !html.contains("{{gem}}"));
    }
}
