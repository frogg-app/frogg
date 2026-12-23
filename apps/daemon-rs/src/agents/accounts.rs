//! The provider sign-in accounts the providers snapshot carries
//! (`Session.listProviderSnapshotAccounts`, `ProviderAccountStore.list` with the
//! implicit default), read from `config.json`'s `providerAccounts`.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// `PROVIDER_ACCOUNT_CAPABILITIES`: (provider, primary dir, credential files, enabled).
const CAPABILITIES: &[(&str, &str, &[&str], bool)] = &[
    ("claude", ".claude", &[".credentials.json"], true),
    ("codex", ".codex", &["auth.json"], true),
    (
        "gemini",
        ".gemini",
        &[".gemini/oauth_creds.json", ".gemini/google_accounts.json"],
        false,
    ),
    (
        "antigravity",
        ".gemini/antigravity-cli",
        &[".gemini/antigravity-cli/antigravity-oauth-token-unified"],
        false,
    ),
    ("opencode", ".config/opencode", &["auth.json"], false),
    ("pi", ".pi", &["auth.json"], false),
    ("copilot", ".copilot", &["apps.json", "hosts.json"], false),
];

const DEFAULT_NAME: &str = "default";

fn default_id(provider: &str) -> String {
    format!("default:{provider}")
}

/// `preferences.hidden`: an account another program manages. Sessions run on it, but Frogg
/// neither lists it nor moves a session on or off it.
pub fn is_hidden(account: &Value) -> bool {
    account["preferences"]["hidden"] == true
}

/// `{ accounts, defaultAccountId }` for a provider, or None when it has no
/// enabled accounts capability.
pub fn snapshot_accounts(frogg_home: &Path, user_home: &Path, provider: &str) -> Option<Value> {
    let &(_, primary, credentials, enabled) = CAPABILITIES.iter().find(|(p, ..)| *p == provider)?;
    let config = std::fs::read_to_string(frogg_home.join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or(Value::Null);
    let entry = config
        .pointer(&format!("/providerAccounts/{provider}"))
        .cloned()
        .unwrap_or(Value::Null);
    let enabled = entry
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(enabled);
    if !enabled {
        return None;
    }
    let stored: Vec<Value> = entry
        .get("accounts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|a| !is_hidden(a))
        .cloned()
        .collect();
    let authenticated = |dir: &str| credentials.iter().any(|f| Path::new(dir).join(f).exists());
    let active = entry
        .get("activeAccountId")
        .and_then(Value::as_str)
        .filter(|id| stored.iter().any(|a| a["id"] == *id))
        .map(str::to_owned);
    let mut accounts: Vec<Value> = stored
        .iter()
        .map(|a| {
            let mut out = json!({
                "id": a["id"],
                "name": a["name"],
                "authenticated": authenticated(a["configDir"].as_str().unwrap_or("")),
            });
            if let Some(p) = a.get("preferences").filter(|p| p.is_object()) {
                out["preferences"] = p.clone();
            }
            out
        })
        .collect();
    let did = default_id(provider);
    if entry.get("defaultRemoved") != Some(&Value::Bool(true))
        && !accounts.iter().any(|a| a["id"] == did.as_str())
    {
        // Home-mode credential files are named from the home itself.
        let from_home = credentials
            .iter()
            .any(|f| Path::new(f).starts_with(primary));
        let dir: PathBuf = if from_home {
            user_home.to_path_buf()
        } else {
            user_home.join(primary)
        };
        accounts.push(json!({
            "id": did,
            "name": DEFAULT_NAME,
            "authenticated": authenticated(&dir.to_string_lossy()),
        }));
    }
    // The default heads the list, then by name.
    accounts.sort_by(|a, b| {
        let rank = |v: &Value| {
            v["id"]
                .as_str()
                .is_some_and(|id| id.strip_prefix("default:").is_some_and(|p| !p.is_empty()))
        };
        rank(b)
            .cmp(&rank(a))
            .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    Some(json!({ "accounts": accounts, "defaultAccountId": active }))
}

/// Config dirs of every provider account (`ProviderAccountStore.list` with the implicit
/// default, `.configDir`): stored accounts plus each enabled provider's primary dir.
pub fn account_config_dirs(frogg_home: &Path, user_home: &Path) -> Vec<PathBuf> {
    let config = std::fs::read_to_string(frogg_home.join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or(Value::Null);
    let configured = config
        .get("providerAccounts")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |d: PathBuf| {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    };
    for entry in configured.values() {
        for a in entry
            .get("accounts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(dir) = a.get("configDir").and_then(Value::as_str) {
                push(PathBuf::from(dir));
            }
        }
    }
    for &(provider, primary, _, enabled) in CAPABILITIES {
        let entry = configured.get(provider).cloned().unwrap_or(Value::Null);
        let enabled = entry
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(enabled);
        if enabled && entry.get("defaultRemoved") != Some(&Value::Bool(true)) {
            push(user_home.join(primary));
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_hidden_accounts_out() {
        let home = std::env::temp_dir().join(format!("frogg-acc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.json"),
            json!({ "providerAccounts": { "claude": { "activeAccountId": "h", "accounts": [
                { "id": "w", "name": "work", "configDir": "/w" },
                { "id": "h", "name": "site", "configDir": "/h", "preferences": { "hidden": true } },
            ]}}})
            .to_string(),
        )
        .unwrap();
        let got = snapshot_accounts(&home, &home, "claude").unwrap();
        let ids: Vec<_> = got["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| &a["id"])
            .collect();
        assert_eq!(ids, [&json!("default:claude"), &json!("w")]);
        assert_eq!(got["defaultAccountId"], Value::Null);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn lists_stored_and_implicit_default_accounts() {
        let home = std::env::temp_dir().join(format!("frogg-acc-{}", uuid::Uuid::new_v4()));
        let user = home.join("user");
        std::fs::create_dir_all(user.join(".claude")).unwrap();
        std::fs::write(user.join(".claude/.credentials.json"), "{}").unwrap();
        let work = home.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(
            home.join("config.json"),
            json!({ "providerAccounts": { "claude": { "activeAccountId": "w",
                "accounts": [{ "id": "w", "name": "Work", "provider": "claude",
                    "configDir": work, "preferences": { "color": "red" } }] } } })
            .to_string(),
        )
        .unwrap();
        let got = snapshot_accounts(&home, &user, "claude").unwrap();
        assert_eq!(got["defaultAccountId"], "w");
        assert_eq!(got["accounts"][0]["id"], "default:claude");
        assert_eq!(got["accounts"][0]["authenticated"], true);
        assert_eq!(got["accounts"][1]["name"], "Work");
        assert_eq!(got["accounts"][1]["authenticated"], false);
        assert_eq!(got["accounts"][1]["preferences"]["color"], "red");
        assert!(snapshot_accounts(&home, &user, "pi").is_none());
        assert!(snapshot_accounts(&home, &user, "mock").is_none());
        let _ = std::fs::remove_dir_all(&home);
    }
}
