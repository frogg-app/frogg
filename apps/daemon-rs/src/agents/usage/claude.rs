//! `ClaudeQuotaProvider` (providers/claude.ts).

use super::{
    available, http, num, read_json, tone_from_used, unavailable, window, Env, FetchError,
    FetchResult, Fetcher,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const OAUTH_BETA: &str = "oauth-2025-04-20";
const KEYCHAIN_SERVICE: &str = "Claude Code-credentials";
const SCOPED_WEEKLY_KIND: &str = "weekly_scoped";

/// The OAuth record from `.credentials.json` or the keychain (`claudeAiOauth`).
#[derive(Debug, Clone, PartialEq)]
pub struct Oauth {
    pub access_token: String,
    pub subscription_type: Option<String>,
    pub rate_limit_tier: Option<String>,
}

pub fn oauth_from(creds: &Value) -> Option<Oauth> {
    let o = creds.get("claudeAiOauth")?;
    let token = o.get("accessToken")?.as_str().filter(|t| !t.is_empty())?;
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_owned);
    Some(Oauth {
        access_token: token.into(),
        subscription_type: s("subscriptionType"),
        rate_limit_tier: s("rateLimitTier"),
    })
}

/// `buildClaudePlan`.
pub fn plan_label(subscription: Option<&str>, tier: Option<&str>) -> Option<String> {
    let sub = subscription.filter(|s| !s.is_empty())?;
    let mut chars = sub.chars();
    let first = chars.next()?;
    let label = format!("{}{}", first.to_uppercase(), chars.as_str());
    match tier
        .and_then(|t| t.split('_').next_back())
        .filter(|t| !t.is_empty())
    {
        Some(t) => Some(format!("{label} {t}")),
        None => Some(label),
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ScopedLimit {
    dimension: &'static str,
    id: Option<String>,
    name: String,
    used: Option<f64>,
    resets_at: Option<String>,
}

fn is_same_limit(a: &ScopedLimit, b: &ScopedLimit) -> bool {
    if a.dimension != b.dimension {
        return false;
    }
    if let (Some(x), Some(y)) = (&a.id, &b.id) {
        return x == y;
    }
    super::normalize_name(&a.name) == super::normalize_name(&b.name)
}

fn reconcile(legacy: Vec<ScopedLimit>, from_array: Vec<ScopedLimit>) -> Vec<ScopedLimit> {
    let mut out = legacy;
    for limit in from_array {
        match out.iter().position(|c| is_same_limit(c, &limit)) {
            None => out.push(limit),
            Some(i) => {
                let twin = out[i].clone();
                out[i] = ScopedLimit {
                    used: limit.used.or(twin.used),
                    resets_at: limit.resets_at.clone().or(twin.resets_at),
                    ..limit
                };
            }
        }
    }
    out
}

/// A `{ utilization, resets_at }` window, or None when absent. A present window
/// with no number is the shape error zod would throw on.
fn usage_window(v: &Value) -> Result<Option<(f64, Option<String>)>, FetchError> {
    if v.is_null() {
        return Ok(None);
    }
    let used = num(&v["utilization"])
        .ok_or_else(|| FetchError::Failed("Invalid Claude usage response".into()))?;
    Ok(Some((used, v["resets_at"].as_str().map(str::to_owned))))
}

fn trimmed(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// `scopedLimitsFromResponse`: entries validated one at a time.
fn limits_from_array(limits: &Value) -> Vec<ScopedLimit> {
    let mut out = Vec::new();
    for entry in limits.as_array().into_iter().flatten() {
        let Some(kind) = entry.get("kind").and_then(Value::as_str) else {
            tracing::warn!("Skipping unparseable Claude usage limit entry");
            continue;
        };
        let percent = &entry["percent"];
        if !percent.is_null() && num(percent).is_none() {
            tracing::warn!("Skipping unparseable Claude usage limit entry");
            continue;
        }
        if kind != SCOPED_WEEKLY_KIND {
            continue;
        }
        let mut found = None;
        for dimension in ["model", "surface"] {
            let scope = &entry["scope"][dimension];
            let id = trimmed(&scope["id"]);
            if let Some(name) = trimmed(&scope["display_name"]).or_else(|| id.clone()) {
                found = Some(ScopedLimit {
                    dimension,
                    id,
                    name,
                    used: num(percent),
                    resets_at: entry["resets_at"].as_str().map(str::to_owned),
                });
                break;
            }
        }
        match found {
            Some(l) => out.push(l),
            None => {
                tracing::warn!("Skipping scoped Claude usage limit with no resolvable scope name")
            }
        }
    }
    out
}

/// The windows of an `/api/oauth/usage` answer.
pub fn windows_from(resp: &Value) -> Result<Vec<Value>, FetchError> {
    let mut windows = Vec::new();
    for (field, id, label) in [
        ("five_hour", "five_hour", "Session"),
        ("seven_day", "weekly", "Weekly"),
    ] {
        if let Some((used, resets)) = usage_window(&resp[field])? {
            windows.push(window(
                id,
                label,
                Some(used),
                resets,
                Some(tone_from_used(Some(used))),
            ));
        }
    }
    let mut legacy = Vec::new();
    for (field, name) in [
        ("seven_day_opus", "Opus"),
        ("seven_day_omelette", "Omelette"),
    ] {
        if let Some((used, resets)) = usage_window(&resp[field])? {
            legacy.push(ScopedLimit {
                dimension: "model",
                id: None,
                name: name.into(),
                used: Some(used),
                resets_at: resets,
            });
        }
    }
    let scoped = reconcile(legacy, limits_from_array(&resp["limits"]));
    let mut taken: Vec<String> = Vec::new();
    for l in scoped {
        let base = format!(
            "weekly_{}_{}",
            l.dimension,
            l.id.clone()
                .unwrap_or_else(|| super::normalize_name(&l.name))
        );
        let mut id = base.clone();
        let mut suffix = 2;
        while taken.contains(&id) {
            id = format!("{base}_{suffix}");
            suffix += 1;
        }
        taken.push(id.clone());
        windows.push(window(
            &id,
            &format!("Weekly \u{00b7} {}", l.name),
            l.used,
            l.resets_at,
            Some(tone_from_used(l.used)),
        ));
    }
    Ok(windows)
}

/// The usage for a parsed response.
pub fn to_usage(f: &Fetcher, oauth: &Oauth, resp: &Value, email: Option<String>) -> FetchResult {
    let windows = windows_from(resp)?;
    if windows.is_empty() {
        tracing::warn!("Claude usage response parsed but produced no windows");
    }
    let mut details = Vec::new();
    if let Some(enabled) = resp["extra_usage"]["is_enabled"].as_bool() {
        details.push(json!({
            "id": "extra_usage", "label": "Extra usage",
            "value": if enabled { "Enabled" } else { "Disabled" },
        }));
    }
    let mut usage = available(
        f,
        plan_label(
            oauth.subscription_type.as_deref(),
            oauth.rate_limit_tier.as_deref(),
        ),
        windows,
        Vec::new(),
        details,
    );
    usage["accountEmail"] = json!(email);
    Ok(usage)
}

fn claude_home(env: &Env) -> PathBuf {
    env.var("CLAUDE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| env.home.join(".claude"))
}

pub async fn fetch(f: &Fetcher, env: &Env, config_dir: Option<PathBuf>) -> FetchResult {
    let primary = claude_home(env);
    let home = config_dir.unwrap_or_else(|| primary.clone());
    let oauth = match read_json(&home.join(".credentials.json"))
        .as_ref()
        .and_then(oauth_from)
    {
        Some(o) => Some(o),
        // The keychain holds the primary sign-in only; a scoped read never falls back to it.
        None if home == primary && cfg!(target_os = "macos") && !cfg!(test) => {
            read_keychain(env).await
        }
        None => None,
    };
    let Some(oauth) = oauth else {
        return Ok(unavailable(f, None));
    };
    let res = http::get(
        "https://api.anthropic.com/api/oauth/usage",
        &[
            ("Authorization", format!("Bearer {}", oauth.access_token)),
            ("Accept", "application/json".into()),
            ("anthropic-beta", OAUTH_BETA.into()),
        ],
    )
    .await?;
    if res.status == 401 || res.status == 403 {
        // Read-only on credentials; the Claude CLI owns refresh.
        return Ok(unavailable(f, None));
    }
    if !res.ok() {
        return Err(FetchError::Failed(format!(
            "Claude usage API returned {}",
            res.status
        )));
    }
    let resp = super::body_json(&res.body)?;
    if !resp.is_object() {
        return Err(FetchError::Failed("Invalid Claude usage response".into()));
    }
    let email = account_email(env, &home, &primary);
    to_usage(f, &oauth, &resp, email)
}

/// `readAccountEmail`: `.claude.json`'s `oauthAccount.emailAddress`.
fn account_email(env: &Env, home: &Path, primary: &Path) -> Option<String> {
    let candidates = if home == primary {
        vec![env.home.join(".claude.json"), home.join(".claude.json")]
    } else {
        vec![home.join(".claude.json")]
    };
    candidates.iter().find_map(|p| {
        read_json(p)?["oauthAccount"]["emailAddress"]
            .as_str()
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(str::to_owned)
    })
}

/// `claudeKeychainAccount`.
pub fn keychain_account(user: &str) -> String {
    let ok = !user.is_empty()
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        user.into()
    } else {
        "claude-code-user".into()
    }
}

/// `readClaudeKeychainCredentials`: the account-specific item, then the legacy lookup.
async fn read_keychain(env: &Env) -> Option<Oauth> {
    let account = keychain_account(&env.var("USER").unwrap_or_default());
    let lookups: [Vec<&str>; 2] = [
        vec![
            "find-generic-password",
            "-a",
            &account,
            "-w",
            "-s",
            KEYCHAIN_SERVICE,
        ],
        vec!["find-generic-password", "-w", "-s", KEYCHAIN_SERVICE],
    ];
    for args in lookups {
        let run = tokio::process::Command::new("security")
            .args(&args)
            .output();
        let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(2), run).await else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if let Some(o) = serde_json::from_str::<Value>(&raw)
            .ok()
            .as_ref()
            .and_then(oauth_from)
        {
            return Some(o);
        }
    }
    None
}
