use super::service::{Service, MIN_MAX_AGE_MS};
use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;

fn f(id: &str) -> &'static Fetcher {
    FETCHERS.iter().find(|x| x.id == id).unwrap()
}

fn win<'a>(u: &'a Value, id: &str) -> &'a Value {
    u["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == id)
        .unwrap_or_else(|| panic!("no {id} in {u}"))
}

#[test]
fn helpers_match_usage_ts() {
    let w = window("a", "A", Some(95.5), None, Some(tone_from_used(Some(95.5))));
    assert_eq!(w["remainingPct"], json!(4.5));
    assert_eq!(w["tone"], "danger");
    assert_eq!(
        window("b", "B", Some(42.0), None, None)["usedPct"],
        json!(42)
    );
    assert!(window("c", "C", None, None, None)["remainingPct"].is_null());
    assert_eq!(tone_from_used(Some(70.0)), "warning");
    assert_eq!(tone_from_used(Some(69.9)), "ok");
    assert_eq!(tone_from_used(None), "default");
    assert_eq!(balance_tone_from_remaining(Some(0.0)), "danger");
    assert_eq!(used_pct_of(Some(5.0), Some(0.0)), None);
    assert_eq!(num(&json!("12.5")), Some(12.5));
    assert_eq!(num(&json!(null)), None);
    assert_eq!(normalize_name("  Fable Pro!! "), "fable_pro");
    assert_eq!(js_num_str(300.0), "300");
    let u = unavailable(f("zai"), Some("boom".into()));
    assert_eq!(u["status"], "error");
    assert_eq!(unavailable(f("zai"), None)["status"], "unavailable");
}

#[test]
fn retry_after_seconds_and_dates() {
    assert_eq!(http::parse_retry_after_ms(Some("120"), 0), Some(120_000));
    assert_eq!(http::parse_retry_after_ms(None, 0), None);
    assert_eq!(http::parse_retry_after_ms(Some("garbage"), 0), None);
    let at = crate::push::time::parse_iso_ms("2026-01-01T00:01:00Z").unwrap();
    assert_eq!(
        http::parse_retry_after_ms(Some("Thu, 01 Jan 2026 00:01:00 GMT"), at - 5_000),
        Some(5_000)
    );
}

#[test]
fn claude_plan_label() {
    assert_eq!(
        claude::plan_label(Some("max"), Some("default_claude_max_20x")).as_deref(),
        Some("Max 20x")
    );
    assert_eq!(
        claude::plan_label(Some("pro"), None).as_deref(),
        Some("Pro")
    );
    assert_eq!(claude::plan_label(None, Some("x")), None);
}

#[test]
fn claude_windows_reconcile_legacy_and_limits() {
    let resp = json!({
        "five_hour": { "utilization": 12, "resets_at": "2026-12-19T20:00:00Z" },
        "seven_day": { "utilization": "75", "resets_at": null },
        "seven_day_opus": { "utilization": 5 },
        "limits": [
            // Same limit as the legacy Opus key: wins on identity, keeps legacy reset.
            { "kind": "weekly_scoped", "percent": 6, "scope": { "model": { "display_name": "Opus" } } },
            { "kind": "weekly_scoped", "percent": null, "scope": { "surface": { "id": "omelette", "display_name": "Omelette" } } },
            { "kind": "weekly_scoped", "percent": 1, "scope": { "model": { "id": "fable-pro" } } },
            { "kind": "weekly_scoped", "percent": 2, "scope": { "model": { "id": "fable_pro" } } },
            { "kind": "session", "percent": 50 },
            { "percent": 3 },
            { "kind": "weekly_scoped", "percent": 4, "scope": {} },
        ],
        "extra_usage": { "is_enabled": false },
    });
    let oauth = claude::oauth_from(&json!({ "claudeAiOauth": {
        "accessToken": "t", "subscriptionType": "max", "rateLimitTier": "tier_5x" } }))
    .unwrap();
    let u = claude::to_usage(f("claude"), &oauth, &resp, Some("a@b.c".into())).unwrap();
    assert_eq!(u["status"], "available");
    assert_eq!(u["planLabel"], "Max 5x");
    assert_eq!(u["accountEmail"], "a@b.c");
    assert_eq!(win(&u, "five_hour")["label"], "Session");
    assert_eq!(win(&u, "five_hour")["resetsAt"], "2026-12-19T20:00:00Z");
    assert_eq!(win(&u, "weekly")["usedPct"], json!(75));
    assert_eq!(win(&u, "weekly")["tone"], "warning");
    let opus = win(&u, "weekly_model_opus");
    assert_eq!(opus["usedPct"], json!(6));
    assert_eq!(opus["label"], "Weekly \u{00b7} Opus");
    let surface = win(&u, "weekly_surface_omelette");
    assert!(surface["usedPct"].is_null());
    assert_eq!(win(&u, "weekly_model_fable-pro")["usedPct"], json!(1));
    assert_eq!(win(&u, "weekly_model_fable_pro")["usedPct"], json!(2));
    assert_eq!(u["windows"].as_array().unwrap().len(), 6);
    assert_eq!(
        u["details"],
        json!([{ "id": "extra_usage", "label": "Extra usage", "value": "Disabled" }])
    );
}

#[test]
fn claude_rejects_window_without_utilization() {
    assert!(claude::windows_from(&json!({ "five_hour": { "resets_at": "x" } })).is_err());
    assert_eq!(claude::windows_from(&json!({})).unwrap().len(), 0);
}

#[test]
fn claude_keychain_account() {
    assert_eq!(claude::keychain_account("frogg.dev"), "frogg.dev");
    assert_eq!(claude::keychain_account("a b"), "claude-code-user");
}

#[tokio::test]
async fn claude_scoped_read_without_credentials_is_unavailable() {
    let home = std::env::temp_dir().join(format!("usage-claude-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    let env = Env {
        home: home.clone(),
        vars: HashMap::new(),
    };
    let u = fetch(f("claude"), &env, Some(home.join("other")))
        .await
        .unwrap();
    assert_eq!(u["status"], "unavailable");
    std::fs::remove_dir_all(home).ok();
}

#[test]
fn codex_windows_and_credits() {
    let both = json!({
        "plan_type": "plus", "email": "x@y.z",
        "rate_limit": {
            "primary_window": { "used_percent": 20, "reset_at": 1_767_225_600 },
            "secondary_window": { "used_percent": 91 },
        },
        "code_review_rate_limit": { "primary_window": {} },
        "credits": { "balance": "0" },
    });
    let u = others::codex_usage(f("codex"), &both);
    assert_eq!(u["planLabel"], "plus");
    assert_eq!(u["accountEmail"], "x@y.z");
    assert_eq!(win(&u, "session")["resetsAt"], "2026-01-01T00:00:00.000Z");
    assert_eq!(win(&u, "weekly")["tone"], "danger");
    assert_eq!(win(&u, "code_review")["usedPct"], json!(0));
    assert_eq!(u["balances"][0]["remaining"], json!(0));
    assert_eq!(u["balances"][0]["tone"], "danger");

    let primary_only = json!({ "rate_limit": { "primary_window": { "used_percent": 3 } } });
    let u = others::codex_usage(f("codex"), &primary_only);
    assert_eq!(u["windows"].as_array().unwrap().len(), 1);
    assert_eq!(win(&u, "weekly")["label"], "Weekly");
    assert!(u["planLabel"].is_null());
    assert_eq!(u["balances"], json!([]));
}

#[test]
fn copilot_token_and_usage() {
    let yml =
        "github.com:\n    user: me\n    oauth_token: \"gho_abc-123\"\n    git_protocol: https\n";
    assert_eq!(others::gh_hosts_token(yml).as_deref(), Some("gho_abc-123"));
    assert_eq!(others::gh_hosts_token("github.com:\n  user: me\n"), None);
    let u = others::copilot_usage(
        f("copilot"),
        &json!({ "copilot_plan": "individual", "quota_reset_date": "2027-01-01" }),
    );
    assert_eq!(u["planLabel"], "individual");
    assert_eq!(u["details"][0]["value"], "2027-01-01");
    let u = others::copilot_usage(f("copilot"), &json!({}));
    assert!(u["planLabel"].is_null());
    assert_eq!(u["details"], json!([]));
}

#[test]
fn cursor_balance_in_dollars() {
    let u = others::cursor_usage(
        f("cursor"),
        &json!({
            "planUsage": { "totalSpend": 1500, "remaining": "500", "limit": 2000 },
            "billingCycleEnd": "1767225600000",
        }),
    );
    let b = &u["balances"][0];
    assert_eq!(b["used"], json!(15));
    assert_eq!(b["remaining"], json!(5));
    assert_eq!(b["limit"], json!(20));
    assert_eq!(b["tone"], "warning");
    assert_eq!(b["resetsAt"], "2026-01-01T00:00:00.000Z");
    assert_eq!(
        others::cursor_cycle_ts(&json!(1_767_225_600)).as_deref(),
        Some("2026-01-01T00:00:00.000Z")
    );
    assert_eq!(
        others::cursor_cycle_ts(&json!("2026-01-01T00:00:00Z")).as_deref(),
        Some("2026-01-01T00:00:00.000Z")
    );
    assert_eq!(others::cursor_cycle_ts(&json!(null)), None);
    assert_eq!(
        others::cursor_usage(f("cursor"), &json!({}))["balances"],
        json!([])
    );
}

#[test]
fn zai_first_subscription() {
    let u = others::zai_usage(
        f("zai"),
        &json!({ "data": [{ "productName": "GLM Coding Pro", "status": "VALID", "valid": "2027-01-01", "purchaseTime": 5 }] }),
    );
    assert_eq!(u["planLabel"], "GLM Coding Pro");
    assert_eq!(u["details"].as_array().unwrap().len(), 3);
    assert_eq!(
        u["details"][2],
        json!({ "id": "purchase_time", "label": "Purchased", "value": "5" })
    );
    assert_eq!(
        others::zai_usage(f("zai"), &json!({ "data": [] }))["status"],
        "unavailable"
    );
}

#[test]
fn grok_token_and_usage() {
    assert_eq!(
        others::grok_token_from_auth(&json!({ "access_token": "top" })).as_deref(),
        Some("top")
    );
    let nested = json!({ "other": { "key": "o" }, "https://auth.x.ai::abc": { "key": "pref" } });
    assert_eq!(
        others::grok_token_from_auth(&nested).as_deref(),
        Some("pref")
    );
    assert_eq!(
        others::grok_token_from_auth(&json!({ "x": { "key": "k" } })).as_deref(),
        Some("k")
    );
    assert_eq!(others::grok_token_from_auth(&json!([1])), None);

    let u = others::grok_usage(
        f("grok"),
        &json!({ "config": {
            "monthlyLimit": { "val": 100 }, "used": { "val": 120 },
            "creditUsagePercent": 40, "currentPeriod": { "type": "PERIOD_WEEKLY", "end": "2027-01-01T00:00:00Z" },
        }}),
    );
    assert_eq!(u["balances"][0]["remaining"], json!(0));
    assert_eq!(u["balances"][0]["tone"], "danger");
    assert_eq!(win(&u, "weekly")["resetsAt"], "2027-01-01T00:00:00Z");
    let u = others::grok_usage(f("grok"), &json!({ "usage": { "creditUsage": 3 } }));
    assert_eq!(u["balances"][0]["used"], json!(3));
    assert!(u["balances"][0]["limit"].is_null());
    assert_eq!(u["windows"], json!([]));
}

#[test]
fn kimi_windows_from_usage_and_limits() {
    let payload = json!({
        "usage": { "limit": "100", "remaining": "25", "resetTime": "2027-01-01T00:00:00Z" },
        "limits": [
            { "window": { "duration": 300, "timeUnit": "TIME_UNIT_MINUTE" }, "detail": { "limit": 50, "used": 10 } },
            { "name": "Daily", "limit": 10, "used": 20 },
            { "window": { "duration": 300, "timeUnit": "TIME_UNIT_MINUTE" }, "detail": { "limit": 1, "used": 0 } },
            { "detail": {} },
            "nope",
            { "limit": 4, "used": 1 },
        ],
    });
    let w = others::kimi_windows(&payload);
    let ids: Vec<_> = w.iter().map(|w| w["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "coding_usage",
            "coding_limit_300_time_unit_minute",
            "coding_limit_daily",
            "coding_limit_300_time_unit_minute_2",
            "coding_limit_6"
        ]
    );
    assert_eq!(w[0]["label"], "Weekly limit");
    assert_eq!(w[0]["usedPct"], json!(75));
    assert_eq!(w[0]["tone"], "warning");
    assert_eq!(w[1]["label"], "5-hour limit");
    assert_eq!(w[1]["usedPct"], json!(20));
    assert_eq!(w[2]["label"], "Daily");
    assert_eq!(w[2]["usedPct"], json!(100));
    assert_eq!(w[4]["label"], "Limit 6");
}

#[test]
fn minimax_windows_and_auth() {
    let u = others::minimax_usage(
        f("minimax"),
        &json!({ "model_remains": [{
            "model_name": "MiniMax-M2.7",
            "current_interval_total_count": 100, "current_interval_usage_count": 30,
            "end_time": 1_767_225_600_000_i64, "current_interval_status": 2,
            "current_weekly_remaining_percent": 80,
        }]}),
    );
    assert_eq!(u["status"], "available");
    let i = win(&u, "interval_MiniMax-M2.7");
    assert_eq!(i["usedPct"], json!(30));
    assert_eq!(i["tone"], "danger");
    assert_eq!(i["label"], "MiniMax-M2.7 \u{00b7} Interval");
    assert_eq!(i["resetsAt"], "2026-01-01T00:00:00.000Z");
    assert_eq!(win(&u, "weekly_MiniMax-M2.7")["usedPct"], json!(20));
    assert_eq!(
        others::minimax_usage(f("minimax"), &json!({}))["status"],
        "unavailable"
    );

    assert_eq!(
        others::minimax_base_url(Some("https://x"), Some("cn")),
        "https://x"
    );
    assert_eq!(
        others::minimax_base_url(None, Some("cn")),
        "https://api.minimaxi.com"
    );
    assert_eq!(
        others::minimax_base_url(Some("ftp"), None),
        "https://api.minimax.io"
    );

    let home = std::env::temp_dir().join(format!("usage-mmx-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(home.join(".mmx")).unwrap();
    std::fs::write(
        home.join(".mmx/credentials.json"),
        r#"{"access_token":"old","expires_at":"2020-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    std::fs::write(
        home.join(".mmx/config.json"),
        r#"{"api_key":"k","region":"cn"}"#,
    )
    .unwrap();
    let env = Env {
        home: home.clone(),
        vars: HashMap::new(),
    };
    let now = crate::push::time::parse_iso_ms("2026-01-01T00:00:00Z").unwrap();
    assert_eq!(
        others::minimax_auth(&env, now),
        Some(("k".into(), "https://api.minimaxi.com".into()))
    );
    let env = Env {
        home: home.clone(),
        vars: [("MINIMAX_API_KEY".to_string(), "e".to_string())]
            .into_iter()
            .collect(),
    };
    assert_eq!(others::minimax_auth(&env, now).unwrap().0, "e");
    std::fs::remove_dir_all(home).ok();
}

// ---- service ----

struct Harness {
    service: Service,
    clock: Arc<AtomicI64>,
    calls: Arc<AtomicUsize>,
}

fn harness(
    answer: impl Fn(usize, &Fetcher, Option<PathBuf>) -> FetchResult + Send + Sync + 'static,
) -> Harness {
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let calls = Arc::new(AtomicUsize::new(0));
    let answer = Arc::new(answer);
    let c = calls.clone();
    let fetch: service::FetchFn = Arc::new(move |f, dir| {
        let n = if f.id == "claude" {
            c.fetch_add(1, Ordering::SeqCst)
        } else {
            0
        };
        let r = answer(n, f, dir);
        Box::pin(async move { r })
    });
    let now = clock.clone();
    Harness {
        service: Service::new(
            fetch,
            service::DEFAULT_TTL_MS,
            Arc::new(move || now.load(Ordering::SeqCst)),
        ),
        clock,
        calls,
    }
}

fn good(f: &Fetcher, tag: &str) -> Value {
    available(f, Some(tag.into()), Vec::new(), Vec::new(), Vec::new())
}

#[tokio::test]
async fn service_caches_and_floors_max_age() {
    let h = harness(|n, f, _| Ok(good(f, &n.to_string())));
    let none = HashMap::new();
    let r = h.service.list(None, &none).await;
    assert_eq!(r.providers.len(), 8);
    assert_eq!(r.providers[0]["planLabel"], "0");
    // maxAgeMs 0 is floored to 30 s: still cached.
    h.clock.fetch_add(MIN_MAX_AGE_MS - 1, Ordering::SeqCst);
    assert_eq!(
        h.service.list(Some(0), &none).await.providers[0]["planLabel"],
        "0"
    );
    h.clock.fetch_add(1, Ordering::SeqCst);
    assert_eq!(
        h.service.list(Some(0), &none).await.providers[0]["planLabel"],
        "1"
    );
    // Default TTL is five minutes.
    h.clock
        .fetch_add(service::DEFAULT_TTL_MS - 1, Ordering::SeqCst);
    assert_eq!(
        h.service.list(None, &none).await.providers[0]["planLabel"],
        "1"
    );
    assert_eq!(h.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn service_keys_entries_by_config_dir() {
    let h = harness(|_, f, dir| {
        Ok(good(
            f,
            &dir.map(|d| d.display().to_string()).unwrap_or_default(),
        ))
    });
    let a: HashMap<_, _> = [("claude".to_string(), PathBuf::from("/a"))]
        .into_iter()
        .collect();
    let r = h.service.list(None, &a).await;
    assert_eq!(r.providers[0]["planLabel"], "/a");
    assert_eq!(r.providers[1]["planLabel"], "");
    assert_eq!(
        h.service.list(None, &HashMap::new()).await.providers[0]["planLabel"],
        ""
    );
    assert_eq!(h.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn service_backs_off_on_rate_limit_and_serves_last_good() {
    let h = harness(|n, f, _| match n {
        0 => Ok(good(f, "first")),
        _ => Err(FetchError::RateLimited(None)),
    });
    let none = HashMap::new();
    let first_at = h.clock.load(Ordering::SeqCst);
    h.service.list(None, &none).await;
    h.clock.fetch_add(service::DEFAULT_TTL_MS, Ordering::SeqCst);
    let r = h.service.list(None, &none).await;
    assert_eq!(r.providers[0]["planLabel"], "first");
    assert_eq!(r.fetched_at, crate::push::time::format_iso_ms(first_at));
    // Within the 60 s cooldown even a forced read does not call the provider.
    h.clock.fetch_add(59_000, Ordering::SeqCst);
    h.service.list(Some(0), &none).await;
    assert_eq!(h.calls.load(Ordering::SeqCst), 2);
    h.clock.fetch_add(1_000, Ordering::SeqCst);
    h.service.list(Some(0), &none).await;
    assert_eq!(h.calls.load(Ordering::SeqCst), 3);
    // Second consecutive 429 doubles the cooldown.
    h.clock.fetch_add(119_000, Ordering::SeqCst);
    h.service.list(Some(0), &none).await;
    assert_eq!(h.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn service_reports_failures_and_first_rate_limit_as_errors() {
    let h = harness(|n, f, _| match (f.id, n) {
        ("claude", _) => Err(FetchError::RateLimited(Some(1_000))),
        ("codex", _) => Err(FetchError::Failed("Codex usage API returned 500".into())),
        _ => Ok(unavailable(f, None)),
    });
    let r = h.service.list(None, &HashMap::new()).await;
    assert_eq!(r.providers[0]["status"], "error");
    assert_eq!(r.providers[0]["error"], "Usage API rate limited");
    assert_eq!(r.providers[1]["error"], "Codex usage API returned 500");
    assert_eq!(r.providers[2]["status"], "unavailable");
}
