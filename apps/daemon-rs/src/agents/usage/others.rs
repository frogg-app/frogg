//! Codex, Copilot, Cursor, Z.ai, Grok, Kimi and MiniMax quota fetchers
//! (providers/*.ts). Each `*_usage` function is the pure response → usage step.

use super::{
    available, balance_tone_from_remaining, http, iso_from_ms, js_num_str, js_number,
    normalize_name, num, num_json, opt_str, read_json, tone_from_used, unavailable, used_pct_of,
    window, Env, FetchError, FetchResult, Fetcher,
};
use serde_json::{json, Value};
use std::path::PathBuf;

fn bearer(token: &str) -> (&'static str, String) {
    ("Authorization", format!("Bearer {token}"))
}

fn accept_json() -> (&'static str, String) {
    ("Accept", "application/json".into())
}

// ---- Codex ----

/// `codexWindow`: used_percent defaults to 0, reset_at is epoch seconds.
fn codex_window(v: &Value) -> Option<(f64, Option<String>)> {
    if !v.is_object() {
        return None;
    }
    let used = num(&v["used_percent"]).unwrap_or(0.0);
    let resets = num(&v["reset_at"]).and_then(|s| iso_from_ms(s * 1000.0));
    Some((used, resets))
}

pub fn codex_usage(f: &Fetcher, resp: &Value) -> Value {
    let primary = codex_window(&resp["rate_limit"]["primary_window"]);
    let weekly = codex_window(&resp["rate_limit"]["secondary_window"]);
    let review = codex_window(&resp["code_review_rate_limit"]["primary_window"]);
    let mut windows = Vec::new();
    // An account reporting only `primary_window` has its weekly allowance there.
    if let Some((u, r)) = primary {
        let (id, label) = if weekly.is_some() {
            ("session", "Session")
        } else {
            ("weekly", "Weekly")
        };
        windows.push(window(id, label, Some(u), r, Some(tone_from_used(Some(u)))));
    }
    if let Some((u, r)) = weekly {
        windows.push(window(
            "weekly",
            "Weekly",
            Some(u),
            r,
            Some(tone_from_used(Some(u))),
        ));
    }
    if let Some((u, r)) = review {
        windows.push(window(
            "code_review",
            "Code review",
            Some(u),
            r,
            Some(tone_from_used(Some(u))),
        ));
    }
    let mut balances = Vec::new();
    if let Some(b) = num(&resp["credits"]["balance"]) {
        balances.push(json!({
            "id": "credits", "label": "Credits", "remaining": num_json(Some(b)), "unit": "usd",
            "tone": balance_tone_from_remaining(Some(b)),
        }));
    }
    let mut usage = available(
        f,
        resp["plan_type"].as_str().map(str::to_owned),
        windows,
        balances,
        Vec::new(),
    );
    usage["accountEmail"] = json!(resp["email"].as_str());
    usage
}

pub async fn codex_fetch(f: &Fetcher, env: &Env, config_dir: Option<PathBuf>) -> FetchResult {
    // A scoped read names exactly one directory; never fall back to the default sign-in.
    let candidates: Vec<PathBuf> = match config_dir {
        Some(d) => vec![d.join("auth.json")],
        None => {
            let mut c = Vec::new();
            if let Some(h) = env.var("CODEX_HOME") {
                c.push(PathBuf::from(h).join("auth.json"));
            }
            c.push(env.home.join(".config").join("codex").join("auth.json"));
            c.push(env.home.join(".codex").join("auth.json"));
            c
        }
    };
    let auth = candidates.iter().find_map(|p| {
        let a = read_json(p)?;
        a["tokens"]["access_token"]
            .as_str()
            .filter(|t| !t.is_empty())?;
        Some(a)
    });
    let Some(auth) = auth else {
        return Ok(unavailable(f, None));
    };
    let token = auth["tokens"]["access_token"].as_str().unwrap_or_default();
    let mut headers = vec![
        bearer(token),
        accept_json(),
        (
            "User-Agent",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)".into(),
        ),
    ];
    if let Some(acct) = auth["tokens"]["account_id"]
        .as_str()
        .filter(|a| !a.is_empty())
    {
        headers.push(("ChatGPT-Account-Id", acct.into()));
    }
    let res = http::get("https://chatgpt.com/backend-api/wham/usage", &headers).await?;
    if res.status == 401 || res.status == 403 {
        return Ok(unavailable(f, None));
    }
    if !res.ok() {
        return Err(FetchError::Failed(format!(
            "Codex usage API returned {}",
            res.status
        )));
    }
    if res.body.trim_start().starts_with('<') {
        return Ok(unavailable(f, None));
    }
    Ok(codex_usage(f, &super::body_json(&res.body)?))
}

// ---- GitHub Copilot ----

/// The first `oauth_token:` in the GitHub CLI's hosts.yml.
pub fn gh_hosts_token(raw: &str) -> Option<String> {
    let re = regex::Regex::new(r#"oauth_token:\s*["']?([a-zA-Z0-9_-]+)["']?"#).ok()?;
    re.captures(raw).map(|c| c[1].to_owned())
}

pub fn copilot_usage(f: &Fetcher, resp: &Value) -> Value {
    let details = match opt_str(&resp["quota_reset_date"]).filter(|s| !s.is_empty()) {
        Some(d) => vec![json!({ "id": "reset", "label": "Quota reset", "value": d })],
        None => Vec::new(),
    };
    available(
        f,
        opt_str(&resp["copilot_plan"]).filter(|s| !s.is_empty()),
        Vec::new(),
        Vec::new(),
        details,
    )
}

pub async fn copilot_fetch(f: &Fetcher, env: &Env) -> FetchResult {
    let token = env
        .var("COPILOT_TOKEN")
        .or_else(|| env.var("GITHUB_TOKEN"))
        .or_else(|| env.var("GITHUB_PAT"))
        .or_else(|| {
            let mut paths = Vec::new();
            if let Some(a) = env.var("APPDATA") {
                paths.push(PathBuf::from(a).join("GitHub CLI").join("hosts.yml"));
            }
            paths.push(env.home.join(".config").join("gh").join("hosts.yml"));
            paths
                .iter()
                .find_map(|p| gh_hosts_token(&std::fs::read_to_string(p).ok()?))
        });
    let Some(token) = token else {
        return Ok(unavailable(f, None));
    };
    let res = http::get(
        "https://api.github.com/copilot_internal/user",
        &[
            ("Authorization", format!("token {token}")),
            accept_json(),
            ("Editor-Version", "vscode/1.96.2".into()),
            ("Editor-Plugin-Version", "copilot-chat/0.26.7".into()),
            ("User-Agent", "GitHubCopilotChat/0.26.7".into()),
            ("X-Github-Api-Version", "2025-04-01".into()),
        ],
    )
    .await?;
    if !res.ok() {
        tracing::debug!(status = res.status, "Copilot usage fetch failed");
        return Ok(unavailable(f, None));
    }
    Ok(copilot_usage(f, &super::body_json(&res.body)?))
}

// ---- Cursor ----

/// `parseCursorBillingCycleTimestamp`: epoch seconds or ms, or a date string.
pub fn cursor_cycle_ts(v: &Value) -> Option<String> {
    let raw = match v {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => js_num_str(n.as_f64()?),
        _ => return None,
    };
    if raw.is_empty() {
        return None;
    }
    if let Ok(n) = raw.parse::<f64>() {
        if n.is_finite() {
            return iso_from_ms(if n.abs() < 10_000_000_000.0 {
                n * 1000.0
            } else {
                n
            });
        }
    }
    super::parse_date_ms(&raw).and_then(|ms| iso_from_ms(ms as f64))
}

pub fn cursor_usage(f: &Fetcher, resp: &Value) -> Value {
    let mut balances = Vec::new();
    let plan = &resp["planUsage"];
    if plan.is_object() {
        let dollars = |k: &str| num(&plan[k]).map(|c| c / 100.0);
        let (spend, remaining, limit) = (
            dollars("totalSpend"),
            dollars("remaining"),
            dollars("limit"),
        );
        balances.push(json!({
            "id": "plan_usage", "label": "Plan usage",
            "used": num_json(spend), "remaining": num_json(remaining), "limit": num_json(limit),
            "unit": "usd", "resetsAt": cursor_cycle_ts(&resp["billingCycleEnd"]),
            "tone": tone_from_used(used_pct_of(spend, limit)),
        }));
    }
    available(f, None, Vec::new(), balances, Vec::new())
}

/// Cursor desktop's VS Code ItemTable: `cursorAuth/accessToken`, or legacy `cursorAuthStatus`.
fn cursor_token_from_db(path: &std::path::Path) -> Option<String> {
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()?;
    let read = |key: &str| -> Option<String> {
        db.query_row("SELECT value FROM ItemTable WHERE key = ?", [key], |row| {
            let v: rusqlite::types::Value = row.get(0)?;
            Ok(match v {
                rusqlite::types::Value::Text(t) => Some(t),
                rusqlite::types::Value::Blob(b) => Some(String::from_utf8_lossy(&b).into_owned()),
                _ => None,
            })
        })
        .ok()
        .flatten()
    };
    if let Some(t) = read("cursorAuth/accessToken")
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
    {
        return Some(t);
    }
    let legacy: Value = serde_json::from_str(&read("cursorAuthStatus")?).ok()?;
    legacy["accessToken"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

fn cursor_token(env: &Env) -> Option<String> {
    if let Some(t) = env
        .var("CURSOR_ACCESS_TOKEN")
        .or_else(|| env.var("CURSOR_TOKEN"))
    {
        return Some(t);
    }
    let tail = ["Cursor", "User", "globalStorage", "state.vscdb"];
    let mut dbs: Vec<PathBuf> = Vec::new();
    if let Some(a) = env.var("APPDATA") {
        dbs.push(tail.iter().fold(PathBuf::from(a), |p, s| p.join(s)));
    }
    dbs.push(tail.iter().fold(
        env.home.join("Library").join("Application Support"),
        |p, s| p.join(s),
    ));
    dbs.push(tail.iter().fold(env.home.join(".config"), |p, s| p.join(s)));
    for p in dbs.iter().filter(|p| p.exists()) {
        if let Some(t) = cursor_token_from_db(p) {
            return Some(t);
        }
    }
    read_json(&env.home.join(".config").join("cursor").join("auth.json"))?["accessToken"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

pub async fn cursor_fetch(f: &Fetcher, env: &Env) -> FetchResult {
    let env2 = env.clone();
    let token = tokio::task::spawn_blocking(move || cursor_token(&env2))
        .await
        .ok()
        .flatten();
    let Some(token) = token else {
        return Ok(unavailable(f, None));
    };
    let res = http::send(
        "POST",
        "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage",
        &[
            bearer(&token),
            ("Content-Type", "application/json".into()),
            ("Connect-Protocol-Version", "1".into()),
        ],
        Some("{}".into()),
    )
    .await?;
    if !res.ok() {
        tracing::debug!(status = res.status, "Cursor usage fetch failed");
        return Ok(unavailable(f, None));
    }
    Ok(cursor_usage(f, &super::body_json(&res.body)?))
}

// ---- Z.ai ----

pub fn zai_usage(f: &Fetcher, resp: &Value) -> Value {
    let sub = &resp["data"][0];
    if !sub.is_object() {
        return unavailable(f, None);
    }
    let mut details = Vec::new();
    for (key, id, label) in [
        ("status", "status", "Status"),
        ("valid", "valid", "Valid"),
        ("purchaseTime", "purchase_time", "Purchased"),
    ] {
        if let Some(v) = opt_str(&sub[key]).filter(|s| !s.is_empty()) {
            details.push(json!({ "id": id, "label": label, "value": v }));
        }
    }
    available(
        f,
        opt_str(&sub["productName"]).filter(|s| !s.is_empty()),
        Vec::new(),
        Vec::new(),
        details,
    )
}

pub async fn zai_fetch(f: &Fetcher, env: &Env) -> FetchResult {
    let Some(token) = env.var("ZAI_API_KEY").or_else(|| env.var("GLM_API_KEY")) else {
        return Ok(unavailable(f, None));
    };
    let res = http::get(
        "https://api.z.ai/api/biz/subscription/list",
        &[bearer(&token), accept_json()],
    )
    .await?;
    if !res.ok() {
        tracing::debug!(status = res.status, "Z.ai usage fetch failed");
        return Ok(unavailable(f, None));
    }
    Ok(zai_usage(f, &super::body_json(&res.body)?))
}

// ---- Grok ----

/// `extractGrokTokenFromAuth`: a top-level `access_token`, else a nested `key`
/// (preferring `https://auth.x.ai::` entries).
pub fn grok_token_from_auth(auth: &Value) -> Option<String> {
    let rec = auth.as_object()?;
    if let Some(t) = rec
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
    {
        return Some(t.into());
    }
    let preferred: Vec<_> = rec
        .iter()
        .filter(|(k, _)| k.starts_with("https://auth.x.ai::"))
        .collect();
    let candidates: Vec<_> = if preferred.is_empty() {
        rec.iter().collect()
    } else {
        preferred
    };
    candidates.into_iter().find_map(|(_, v)| {
        v.as_object()?
            .get("key")?
            .as_str()
            .filter(|k| !k.is_empty())
            .map(str::to_owned)
    })
}

pub fn grok_usage(f: &Fetcher, resp: &Value) -> Value {
    let config = &resp["config"];
    let limit = num(&config["monthlyLimit"]["val"]);
    let used = num(&config["used"]["val"]).or_else(|| num(&resp["usage"]["creditUsage"]));
    let mut balances = Vec::new();
    if limit.is_some() || used.is_some() {
        let remaining = match (limit, used) {
            (Some(l), Some(u)) => Some((l - u).max(0.0)),
            _ => None,
        };
        balances.push(json!({
            "id": "monthly_credits", "label": "Monthly credits",
            "used": num_json(used), "remaining": num_json(remaining), "limit": num_json(limit),
            "unit": "credits", "tone": tone_from_used(used_pct_of(used, limit)),
        }));
    }
    let mut windows = Vec::new();
    if let Some(pct) = num(&config["creditUsagePercent"]) {
        let period = &config["currentPeriod"];
        let weekly = opt_str(&period["type"])
            .unwrap_or_default()
            .to_uppercase()
            .contains("WEEKLY");
        let (id, label) = if weekly {
            ("weekly", "Weekly")
        } else {
            ("monthly", "Monthly")
        };
        windows.push(window(
            id,
            label,
            Some(pct),
            opt_str(&period["end"]),
            Some(tone_from_used(Some(pct))),
        ));
    }
    available(f, None, windows, balances, Vec::new())
}

pub async fn grok_fetch(f: &Fetcher, env: &Env) -> FetchResult {
    let token = env
        .var("GROK_API_KEY")
        .or_else(|| env.var("GROK_TOKEN"))
        .or_else(|| grok_token_from_auth(&read_json(&env.home.join(".grok").join("auth.json"))?));
    let Some(token) = token else {
        return Ok(unavailable(f, None));
    };
    // ?format=credits: without it unified-billing accounts get a zeroed legacy shape.
    let res = http::get(
        "https://cli-chat-proxy.grok.com/v1/billing?format=credits",
        &[
            bearer(&token),
            ("X-XAI-Token-Auth", "xai-grok-cli".into()),
            accept_json(),
        ],
    )
    .await?;
    if !res.ok() {
        tracing::debug!(status = res.status, "Grok usage fetch failed");
        return Ok(unavailable(f, None));
    }
    Ok(grok_usage(f, &super::body_json(&res.body)?))
}

// ---- Kimi ----

/// `KimiUsageFieldsSchema` over an object; None for anything else.
#[derive(Debug, Default, Clone)]
struct KimiFields {
    limit: Option<String>,
    used: Option<String>,
    remaining: Option<String>,
    reset: Option<String>,
    label: Option<String>,
    duration: Option<Value>,
    time_unit: Option<String>,
}

fn kimi_fields(v: &Value) -> Option<KimiFields> {
    if !v.is_object() {
        return None;
    }
    let s = |k: &str| opt_str(&v[k]);
    let label = ["name", "title", "scope"]
        .iter()
        .find_map(|k| s(k))
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty());
    Some(KimiFields {
        limit: s("limit"),
        used: s("used"),
        remaining: s("remaining"),
        reset: s("resetTime")
            .or_else(|| s("resetAt"))
            .or_else(|| s("reset_time"))
            .or_else(|| s("reset_at")),
        label,
        duration: v.get("duration").filter(|d| !d.is_null()).cloned(),
        time_unit: s("timeUnit"),
    })
}

fn kimi_has_data(f: &Option<KimiFields>) -> bool {
    f.as_ref()
        .is_some_and(|f| f.limit.is_some() || f.used.is_some() || f.remaining.is_some())
}

fn kimi_used_pct(f: &KimiFields) -> Option<f64> {
    let limit = js_number(f.limit.as_deref()?).filter(|l| *l > 0.0)?;
    let used = f.used.as_deref().and_then(js_number).or_else(|| {
        f.remaining
            .as_deref()
            .and_then(js_number)
            .map(|r| limit - r)
    })?;
    Some((used / limit * 100.0).clamp(0.0, 100.0))
}

fn kimi_duration(v: &Value) -> Option<f64> {
    let d = match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => js_number(s),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }?;
    (d.is_finite() && d > 0.0).then_some(d)
}

fn kimi_duration_label(d: f64, unit: &str) -> Option<String> {
    let upper = unit.to_uppercase();
    let unit = upper.strip_prefix("TIME_UNIT_").unwrap_or(&upper);
    let n = js_num_str(d);
    if unit.contains("MINUTE") {
        if d % 60.0 == 0.0 {
            return Some(format!("{}-hour limit", js_num_str(d / 60.0)));
        }
        return Some(format!("{n}-minute limit"));
    }
    for (key, word) in [
        ("HOUR", "hour"),
        ("DAY", "day"),
        ("WEEK", "week"),
        ("SECOND", "second"),
    ] {
        if unit.contains(key) {
            return Some(format!("{n}-{word} limit"));
        }
    }
    None
}

fn kimi_window(id: String, label: String, f: &KimiFields) -> Value {
    let used = kimi_used_pct(f);
    window(
        &id,
        &label,
        used,
        f.reset.clone(),
        Some(tone_from_used(used)),
    )
}

fn unique_id(base: String, seen: &mut Vec<String>) -> String {
    let mut id = base.clone();
    let mut n = 2;
    while seen.contains(&id) {
        id = format!("{base}_{n}");
        n += 1;
    }
    seen.push(id.clone());
    id
}

/// `kimiUsageWindowsFromPayload`.
pub fn kimi_windows(payload: &Value) -> Vec<Value> {
    let mut windows = Vec::new();
    let mut seen = Vec::new();
    let usage = kimi_fields(&payload["usage"]);
    if kimi_has_data(&usage) {
        let u = usage.unwrap();
        let label = u.label.clone().unwrap_or_else(|| "Weekly limit".into());
        windows.push(kimi_window(
            unique_id("coding_usage".into(), &mut seen),
            label,
            &u,
        ));
    }
    for (index, raw) in payload["limits"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if !raw.is_object() {
            tracing::debug!(index, "Ignoring malformed Kimi usage limit window");
            continue;
        }
        let metadata = kimi_fields(raw);
        let detail = kimi_fields(&raw["detail"]);
        let fields = if kimi_has_data(&detail) {
            detail
        } else {
            metadata.clone()
        };
        if !kimi_has_data(&fields) {
            tracing::debug!(index, "Ignoring malformed Kimi usage limit window");
            continue;
        }
        let fields = fields.unwrap();
        let win = kimi_fields(&raw["window"]);
        let label = metadata
            .as_ref()
            .and_then(|m| m.label.clone())
            .or_else(|| fields.label.clone());
        let duration = win
            .as_ref()
            .and_then(|w| w.duration.clone())
            .or_else(|| metadata.as_ref().and_then(|m| m.duration.clone()))
            .or_else(|| fields.duration.clone())
            .and_then(|d| kimi_duration(&d));
        let unit = win
            .as_ref()
            .and_then(|w| w.time_unit.clone())
            .or_else(|| metadata.as_ref().and_then(|m| m.time_unit.clone()))
            .or_else(|| fields.time_unit.clone());
        let generated = match (duration, unit.as_deref()) {
            (Some(d), Some(u)) if !u.is_empty() => kimi_duration_label(d, u),
            _ => None,
        };
        let fallback = format!("Limit {}", index + 1);
        let (id, label) = match (duration, unit.as_deref().filter(|u| !u.is_empty())) {
            (Some(d), Some(u)) => (
                format!(
                    "coding_limit_{}_{}",
                    normalize_name(&js_num_str(d)),
                    normalize_name(u)
                ),
                label.or(generated).unwrap_or(fallback),
            ),
            _ => match label {
                Some(l) => (format!("coding_limit_{}", normalize_name(&l)), l),
                None => (
                    format!("coding_limit_{}", index + 1),
                    generated.unwrap_or(fallback),
                ),
            },
        };
        windows.push(kimi_window(unique_id(id, &mut seen), label, &fields));
    }
    windows
}

pub async fn kimi_fetch(f: &Fetcher, env: &Env) -> FetchResult {
    let token = env
        .var("KIMI_TOKEN")
        .or_else(|| env.var("KIMI_API_KEY"))
        .or_else(|| {
            let code_home = env
                .var("KIMI_CODE_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| env.home.join(".kimi-code"));
            [
                code_home.join("credentials").join("kimi-code.json"),
                env.home
                    .join(".kimi")
                    .join("credentials")
                    .join("kimi-code.json"),
            ]
            .iter()
            .find_map(|p| {
                read_json(p)?["access_token"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned)
            })
        });
    let Some(token) = token else {
        return Ok(unavailable(f, None));
    };
    let res = http::get(
        "https://api.kimi.com/coding/v1/usages",
        &[bearer(&token), accept_json()],
    )
    .await?;
    if !res.ok() {
        tracing::debug!(status = res.status, "Kimi usage fetch failed");
        return Ok(unavailable(f, None));
    }
    let payload = super::body_json(&res.body)?;
    if !payload.is_object() {
        return Err(FetchError::Failed("Invalid Kimi usage response".into()));
    }
    Ok(available(
        f,
        None,
        kimi_windows(&payload),
        Vec::new(),
        Vec::new(),
    ))
}

// ---- MiniMax ----

const MINIMAX_GLOBAL: &str = "https://api.minimax.io";
const MINIMAX_CN: &str = "https://api.minimaxi.com";

pub fn minimax_base_url(base: Option<&str>, region: Option<&str>) -> String {
    match base {
        Some(b) if b.starts_with("http") => b.into(),
        _ if region == Some("cn") => MINIMAX_CN.into(),
        _ => MINIMAX_GLOBAL.into(),
    }
}

fn minimax_used(remaining_pct: Option<f64>, total: Option<f64>, used: Option<f64>) -> Option<f64> {
    if let Some(rp) = remaining_pct {
        return Some((100.0 - rp).clamp(0.0, 100.0));
    }
    let (t, u) = (total?, used?);
    if t <= 0.0 {
        return None;
    }
    Some((u / t * 100.0).clamp(0.0, 100.0))
}

fn epoch_ms_iso(v: Option<f64>) -> Option<String> {
    v.filter(|ms| *ms > 0.0).and_then(iso_from_ms)
}

fn minimax_tone(status: Option<f64>) -> &'static str {
    match status {
        Some(s) if s == 2.0 => "danger",
        Some(s) if s == 3.0 => "default",
        _ => "ok",
    }
}

pub fn minimax_usage(f: &Fetcher, resp: &Value) -> Value {
    let mut windows = Vec::new();
    for m in resp["model_remains"].as_array().into_iter().flatten() {
        let name = opt_str(&m["model_name"]).unwrap_or_else(|| "token-plan".into());
        let n = |k: &str| num(&m[k]);
        for (kind, label, prefix, end) in [
            ("interval", "Interval", "current_interval", "end_time"),
            ("weekly", "Weekly", "current_weekly", "weekly_end_time"),
        ] {
            let used = minimax_used(
                n(&format!("{prefix}_remaining_percent")),
                n(&format!("{prefix}_total_count")),
                n(&format!("{prefix}_usage_count")),
            );
            if let Some(u) = used {
                windows.push(window(
                    &format!("{kind}_{name}"),
                    &format!("{name} \u{00b7} {label}"),
                    Some(u),
                    epoch_ms_iso(n(end)),
                    Some(minimax_tone(n(&format!("{prefix}_status")))),
                ));
            }
        }
    }
    let mut usage = available(f, None, Vec::new(), Vec::new(), Vec::new());
    if windows.is_empty() {
        usage["status"] = json!("unavailable");
    }
    usage["windows"] = json!(windows);
    usage
}

fn expired(expires_at: Option<String>, now_ms: i64) -> bool {
    expires_at
        .and_then(|e| super::parse_date_ms(&e))
        .is_some_and(|t| t <= now_ms)
}

/// `resolveAuth`: (token, base URL).
pub fn minimax_auth(env: &Env, now_ms: i64) -> Option<(String, String)> {
    if let Some(t) = env.var("MINIMAX_API_KEY") {
        return Some((
            t,
            minimax_base_url(env.var("MINIMAX_BASE_URL").as_deref(), None),
        ));
    }
    let dir = env.home.join(".mmx");
    if let Some(c) = read_json(&dir.join("credentials.json")) {
        if let Some(t) = c["access_token"].as_str().filter(|t| !t.is_empty()) {
            if !expired(opt_str(&c["expires_at"]), now_ms) {
                return Some((
                    t.into(),
                    minimax_base_url(opt_str(&c["resource_url"]).as_deref(), None),
                ));
            }
        }
    }
    let config = read_json(&dir.join("config.json"))?;
    let region = config["region"].as_str();
    if let Some(k) = config["api_key"].as_str().filter(|k| !k.is_empty()) {
        return Some((
            k.into(),
            minimax_base_url(opt_str(&config["base_url"]).as_deref(), region),
        ));
    }
    let o = &config["oauth"];
    let t = o["access_token"].as_str().filter(|t| !t.is_empty())?;
    if expired(opt_str(&o["expires_at"]), now_ms) {
        return None;
    }
    let base = opt_str(&o["resource_url"]).or_else(|| opt_str(&config["base_url"]));
    Some((t.into(), minimax_base_url(base.as_deref(), region)))
}

pub async fn minimax_fetch(f: &Fetcher, env: &Env) -> FetchResult {
    let Some((token, base)) = minimax_auth(env, crate::push::time::now_ms()) else {
        return Ok(unavailable(f, None));
    };
    let res = http::get(
        &format!("{base}/v1/token_plan/remains"),
        &[bearer(&token), accept_json()],
    )
    .await?;
    if !res.ok() {
        tracing::debug!(status = res.status, "MiniMax usage fetch failed");
        return Ok(unavailable(f, None));
    }
    Ok(minimax_usage(f, &super::body_json(&res.body)?))
}
