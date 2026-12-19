//! `provider.usage.list`: a port of `ProviderUsageService` and the quota fetchers in
//! `packages/server/src/services/quota-fetcher/`. Each provider's credentials are read
//! the way its CLI writes them, its usage API is called, and the answer is normalized
//! to `ProviderUsage` (windows, balances, details, planLabel, status, error).

pub(crate) mod claude;
pub(crate) mod http;
pub(crate) mod others;
pub(crate) mod service;
#[cfg(test)]
mod tests;

pub use service::list;

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;

/// One provider's quota fetcher, in `PROVIDER_USAGE_FETCHERS` order.
#[derive(Debug)]
pub struct Fetcher {
    pub id: &'static str,
    pub name: &'static str,
}

pub const FETCHERS: &[Fetcher] = &[
    Fetcher {
        id: "claude",
        name: "Claude",
    },
    Fetcher {
        id: "codex",
        name: "Codex",
    },
    Fetcher {
        id: "copilot",
        name: "GitHub Copilot",
    },
    Fetcher {
        id: "cursor",
        name: "Cursor",
    },
    Fetcher {
        id: "zai",
        name: "Z.ai",
    },
    Fetcher {
        id: "grok",
        name: "Grok",
    },
    Fetcher {
        id: "kimi",
        name: "Kimi",
    },
    Fetcher {
        id: "minimax",
        name: "MiniMax",
    },
];

/// Why a fetch produced no usage: `ProviderRateLimitedError` or any other throw.
#[derive(Debug, Clone)]
pub enum FetchError {
    RateLimited(Option<u64>),
    Failed(String),
}

impl FetchError {
    pub fn message(&self) -> String {
        match self {
            FetchError::RateLimited(_) => "Usage API rate limited".into(),
            FetchError::Failed(m) => m.clone(),
        }
    }
}

pub type FetchResult = Result<Value, FetchError>;

/// What a fetcher reads from the host: the user's home and the process environment.
#[derive(Debug, Clone)]
pub struct Env {
    pub home: PathBuf,
    pub vars: HashMap<String, String>,
}

impl Env {
    pub fn host(home: PathBuf) -> Self {
        // Tests never see the host's tokens, so no test calls a real provider API.
        let vars = if cfg!(test) {
            HashMap::new()
        } else {
            std::env::vars().collect()
        };
        Env { home, vars }
    }
    /// The variable when set and non-empty (`process.env[k] || ...`).
    pub fn var(&self, k: &str) -> Option<String> {
        self.vars.get(k).filter(|v| !v.is_empty()).cloned()
    }
}

/// Run `fetcher` against the host. `config_dir` redirects the credential read for
/// providers whose sign-in lives in a config directory (Claude, Codex).
pub async fn fetch(fetcher: &Fetcher, env: &Env, config_dir: Option<PathBuf>) -> FetchResult {
    match fetcher.id {
        "claude" => claude::fetch(fetcher, env, config_dir).await,
        "codex" => others::codex_fetch(fetcher, env, config_dir).await,
        "copilot" => others::copilot_fetch(fetcher, env).await,
        "cursor" => others::cursor_fetch(fetcher, env).await,
        "zai" => others::zai_fetch(fetcher, env).await,
        "grok" => others::grok_fetch(fetcher, env).await,
        "kimi" => others::kimi_fetch(fetcher, env).await,
        "minimax" => others::minimax_fetch(fetcher, env).await,
        _ => Ok(unavailable(fetcher, None)),
    }
}

// ---- shared helpers (usage.ts) ----

/// `unavailableUsage`.
pub fn unavailable(f: &Fetcher, error: Option<String>) -> Value {
    json!({
        "providerId": f.id,
        "displayName": f.name,
        "status": if error.is_some() { "error" } else { "unavailable" },
        "planLabel": null,
        "windows": [],
        "balances": [],
        "details": [],
        "error": error,
    })
}

/// An `available` usage with the given parts.
pub fn available(
    f: &Fetcher,
    plan: Option<String>,
    windows: Vec<Value>,
    balances: Vec<Value>,
    details: Vec<Value>,
) -> Value {
    json!({
        "providerId": f.id,
        "displayName": f.name,
        "status": "available",
        "planLabel": plan,
        "windows": windows,
        "balances": balances,
        "details": details,
        "error": null,
    })
}

/// `windowFromUsedPct`.
pub fn window(
    id: &str,
    label: &str,
    used: Option<f64>,
    resets_at: Option<String>,
    tone: Option<&str>,
) -> Value {
    let mut w = Map::new();
    w.insert("id".into(), json!(id));
    w.insert("label".into(), json!(label));
    w.insert("usedPct".into(), num_json(used));
    w.insert(
        "remainingPct".into(),
        num_json(used.map(|u| (100.0 - u).max(0.0))),
    );
    w.insert("resetsAt".into(), json!(resets_at));
    if let Some(t) = tone {
        w.insert("tone".into(), json!(t));
    }
    Value::Object(w)
}

/// A JSON number written as an integer when it is one (`42`, not `42.0`), as JS would.
pub fn num_json(n: Option<f64>) -> Value {
    match n {
        Some(n) if n.is_finite() && n.fract() == 0.0 && n.abs() < 9.0e15 => json!(n as i64),
        Some(n) if n.is_finite() => json!(n),
        _ => Value::Null,
    }
}

/// `toneFromUsedPct`.
pub fn tone_from_used(used: Option<f64>) -> &'static str {
    match used {
        None => "default",
        Some(u) if u > 90.0 => "danger",
        Some(u) if u >= 70.0 => "warning",
        Some(_) => "ok",
    }
}

/// `balanceToneFromRemaining`.
pub fn balance_tone_from_remaining(remaining: Option<f64>) -> &'static str {
    match remaining {
        None => "default",
        Some(r) if r <= 0.0 => "danger",
        Some(_) => "ok",
    }
}

/// `usedPctOf`.
pub fn used_pct_of(used: Option<f64>, limit: Option<f64>) -> Option<f64> {
    match (used, limit) {
        (Some(u), Some(l)) if l > 0.0 => Some(u / l * 100.0),
        _ => None,
    }
}

/// `Number(text)` for a string: blank is 0, anything unparseable NaN (None).
pub fn js_number(text: &str) -> Option<f64> {
    let t = text.trim();
    if t.is_empty() {
        return Some(0.0);
    }
    t.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// `ApiNumberSchema` (`z.coerce.number().finite()`), with null/absent as None.
pub fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|n| n.is_finite()),
        Value::String(s) => js_number(s),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }
}

/// `ApiOptionalStringSchema`: null/absent is None, anything else coerced to a string.
pub fn opt_str(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(js_num_str(n.as_f64().unwrap_or(0.0))),
        Value::Bool(b) => Some(b.to_string()),
        Value::Array(_) | Value::Object(_) => Some("[object Object]".into()),
    }
}

/// `String(n)` for a number.
pub fn js_num_str(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e21 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// Lowercase, runs of anything but `[a-z0-9]` to `_`, edge underscores trimmed.
pub fn normalize_name(name: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push('_');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out
}

/// `toIsoStringOrNull`.
pub fn iso_from_ms(ms: f64) -> Option<String> {
    // Date's range: ±8.64e15 ms.
    (ms.is_finite() && ms.abs() <= 8.64e15).then(|| crate::push::time::format_iso_ms(ms as i64))
}

/// `Date.parse` for the ISO strings these APIs send.
pub fn parse_date_ms(text: &str) -> Option<i64> {
    crate::push::time::parse_iso_ms(text)
}

/// Parse a JSON file, None when missing or malformed.
pub fn read_json(path: &std::path::Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// `res.json()`: the body as JSON, or the error `fetch` would throw.
pub fn body_json(body: &str) -> FetchResult {
    serde_json::from_str(body)
        .map_err(|e| FetchError::Failed(format!("Invalid JSON in usage response: {e}")))
}
