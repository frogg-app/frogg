//! The provider sign-ins the host copied into the sandbox: whether one is there and whether it is
//! over. The provider's own CLI is what uses and renews it.

use std::path::{Path, PathBuf};

use base64::Engine;
use serde_json::Value;

#[derive(Debug, PartialEq)]
pub enum State {
    Usable,
    Missing,
    /// Past its time, with nothing in it to renew it.
    Expired,
}

/// Where each CLI keeps it, from the user's home.
fn file(provider: &str, user_home: &Path) -> Option<PathBuf> {
    let path = match provider {
        "claude" => ".claude/.credentials.json",
        "codex" => ".codex/auth.json",
        "antigravity" => ".gemini/antigravity-cli/antigravity-oauth-token-unified",
        "opencode" => ".local/share/opencode/auth.json",
        "pi" => ".pi/agent/auth.json",
        _ => return None,
    };
    Some(user_home.join(path))
}

fn has(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.is_empty())
}

/// The `exp` of a JWT, in milliseconds.
fn jwt_expiry(token: &str) -> Option<i64> {
    let payload = token.split('.').nth(1)?;
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims: Value = serde_json::from_slice(&raw).ok()?;
    claims["exp"].as_i64()?.checked_mul(1000)
}

/// When it ends, and whether it can renew itself. None: it does not say, so it is tried.
fn expiry(provider: &str, models: &[String], file: &Value) -> Option<(i64, bool)> {
    match provider {
        "claude" => {
            let login = &file["claudeAiOauth"];
            Some((login["expiresAt"].as_i64()?, has(&login["refreshToken"])))
        }
        "codex" if !has(&file["OPENAI_API_KEY"]) => {
            let tokens = &file["tokens"];
            let ends = jwt_expiry(tokens["access_token"].as_str()?)?;
            Some((ends, has(&tokens["refresh_token"])))
        }
        "antigravity" => {
            let token = if file["token"].is_object() {
                &file["token"]
            } else {
                file
            };
            let ends = crate::push::time::parse_iso_ms(token["expiry"].as_str()?)?;
            Some((ends, has(&token["refresh_token"])))
        }
        // One entry per vendor; the first to end among those the grant uses.
        "opencode" | "pi" => {
            let used = models.iter().filter_map(|m| m.split_once('/'));
            let entries = used.map(|(vendor, _)| &file[vendor]);
            let ends = entries.filter(|e| e["type"] == "oauth");
            ends.filter_map(|e| Some((e["expires"].as_i64()?, has(&e["refresh"]))))
                .filter(|(_, renews)| !renews)
                .min()
        }
        _ => None,
    }
}

pub fn state(provider: &str, models: &[String], user_home: &Path, now_ms: i64) -> State {
    let Some(path) = file(provider, user_home) else {
        return State::Usable;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return State::Missing;
    };
    // Half written, or in a shape of its own: the CLI decides.
    let Ok(file) = serde_json::from_str::<Value>(&text) else {
        return State::Usable;
    };
    match expiry(provider, models, &file) {
        Some((ends, false)) if ends <= now_ms => State::Expired,
        _ => State::Usable,
    }
}

/// Whether a provider's error is about its sign-in.
pub fn is_refusal(error: &str) -> bool {
    let error = error.to_lowercase();
    [
        "401",
        "unauthorized",
        "authentication",
        "failed to authenticate",
        "oauth",
        "not logged in",
        "not signed in",
        "/login",
        "refresh token",
        "access token",
        "bearer token",
        "token expired",
        "token has expired",
        "invalid_grant",
    ]
    .iter()
    .any(|sign| error.contains(sign))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn jwt(exp: i64) -> String {
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        format!("h.{}.s", b64.encode(json!({ "exp": exp }).to_string()))
    }

    #[test]
    fn each_provider_says_when_its_sign_in_ends() {
        let home = super::super::tests::home();
        let models = vec!["anthropic/m".to_string()];
        let check = |provider: &str, content: Value| {
            let path = file(provider, &home).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content.to_string()).unwrap();
            state(provider, &models, &home, 5_000_000)
        };
        assert_eq!(state("claude", &models, &home, 0), State::Missing);
        assert_eq!(state("omp", &models, &home, 0), State::Usable);
        let claude = |ends: i64, refresh: Value| json!({ "claudeAiOauth": { "expiresAt": ends, "refreshToken": refresh } });
        let codex = |ends: i64| json!({ "tokens": { "access_token": jwt(ends) } });
        let agy = |ends: &str| json!({ "token": { "expiry": ends } });
        let vendor = |ends: i64| json!({ "anthropic": { "type": "oauth", "expires": ends } });
        for (provider, live, over) in [
            (
                "claude",
                claude(6_000_000, json!(null)),
                claude(5_000_000, json!("")),
            ),
            ("codex", codex(6_000), codex(4_000)),
            (
                "antigravity",
                agy("2030-01-01T00:00:00Z"),
                agy("1970-01-01T00:00:01Z"),
            ),
            ("opencode", vendor(6_000_000), vendor(1)),
            (
                "pi",
                json!({ "anthropic": { "type": "api_key" } }),
                vendor(1),
            ),
        ] {
            assert_eq!(check(provider, live), State::Usable, "{provider}");
            assert_eq!(check(provider, over), State::Expired, "{provider}");
        }
        // One that renews itself, or that says nothing.
        assert_eq!(check("claude", claude(1, json!("r"))), State::Usable);
        assert_eq!(
            check("codex", json!({ "OPENAI_API_KEY": "k" })),
            State::Usable
        );
        assert_eq!(
            check(
                "opencode",
                json!({ "other": { "type": "oauth", "expires": 1 } })
            ),
            State::Usable
        );
        let _ = std::fs::remove_dir_all(home);
    }
}
