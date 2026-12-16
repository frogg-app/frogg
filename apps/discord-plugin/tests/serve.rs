//! The web UI: access control, config edits, daemon test and pairing.

mod common;

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

use frogg_discord::config::PluginConfig;
use frogg_discord::serve::{router, App};

/// Nothing in these tests may reach the real Discord or read the real plugin settings.
fn isolate() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::env::set_var("FROGG_DISCORD_SETTINGS", "/nonexistent/settings.json");
        std::env::set_var("FROGG_DISCORD_API", "http://127.0.0.1:9");
        std::env::set_var("FROGG_HOME", "/nonexistent/frogg-home");
        for k in [
            "DISCORD_BOT_TOKEN",
            "DISCORD_CHANNEL_ID",
            "FROGG_LISTEN",
            "FROGG_PASSWORD",
            "FROGG_SERVER_ID",
            "FROGG_DISCORD_REPO",
        ] {
            std::env::remove_var(k);
        }
    });
}

fn app() -> (tempfile::TempDir, App) {
    isolate();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new(
        dir.path().join("state"),
        dir.path().join("state/plugin.json"),
    );
    (dir, app)
}

async fn call(
    app: &App,
    peer: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let mut req = Request::builder().method(method).uri(uri);
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    let mut req = req
        .body(
            body.map(|b| Body::from(b.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap();
    let addr: SocketAddr = format!("{peer}:5555").parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    let res = router(app.clone()).oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::Null),
        text,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn loopback_is_trusted_and_others_need_the_key() {
    let (_d, app) = app();
    let cfg = PluginConfig {
        ui_key: Some("k123".into()),
        ..Default::default()
    };
    cfg.save(&app.config_path).unwrap();
    let (s, _, html) = call(&app, "127.0.0.1", "GET", "/", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("Frogg frogg-discord plugin"));
    assert_eq!(
        call(&app, "10.0.0.5", "GET", "/api/state", None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "10.0.0.5", "GET", "/api/state?key=bad", None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "10.0.0.5", "GET", "/api/state?key=k123", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "10.0.0.5",
            "POST",
            "/api/config",
            Some(json!({ "channelId": "1" }))
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn config_edits_are_saved_and_the_token_never_comes_back() {
    let (_d, app) = app();
    let (s, v, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/config",
        Some(json!({
            "botToken": "secret-token",
            "channelId": " 100 ",
            "allowedUserIds": "501, 502",
            "repo": "/repo",
            "agent": { "model": "sonnet", "providerAccountName": "" },
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(!v.to_string().contains("secret-token"));
    assert_eq!(v["config"]["botTokenSet"], true);
    assert_eq!(v["effective"]["botToken"], "set");
    assert_eq!(v["effective"]["channelId"], "100");
    assert_eq!(v["effective"]["allowedUserIds"], json!(["501", "502"]));
    assert!(v["effective"].get("pollSeconds").is_none());
    let saved = PluginConfig::load(&app.config_path).unwrap();
    assert_eq!(saved.bot_token.as_deref(), Some("secret-token"));
    assert_eq!(saved.agent.model.as_deref(), Some("sonnet"));
    assert_eq!(saved.agent.provider_account_name, None);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&app.config_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // A partial edit leaves the rest alone; unknown keys are refused.
    call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/config",
        Some(json!({ "repo": "/other" })),
    )
    .await;
    assert_eq!(
        PluginConfig::load(&app.config_path)
            .unwrap()
            .bot_token
            .as_deref(),
        Some("secret-token")
    );
    let (s, v, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/config",
        Some(json!({ "nope": 1 })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], "unknown key nope");
    // There is no poll interval any more.
    let (s, _, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/config",
        Some(json!({ "pollSeconds": 60 })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_test_uses_the_stored_credential() {
    let (_d, app) = app();
    let (daemon, url) = common::daemon().await;
    daemon.lock().unwrap().credential = Some("good".into());
    let mut cfg = PluginConfig::default();
    cfg.daemon.url = Some(url);
    cfg.daemon.credential = Some("bad".into());
    cfg.save(&app.config_path).unwrap();
    let (_, v, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/daemon/test",
        Some(json!({})),
    )
    .await;
    assert_eq!(v["ok"], false);
    cfg.daemon.credential = Some("good".into());
    cfg.save(&app.config_path).unwrap();
    let (_, v, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/daemon/test",
        Some(json!({})),
    )
    .await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["serverId"], "srv-test");
    let hello = &daemon.lock().unwrap().hellos[0];
    assert_eq!(hello["clientType"], "cli");
    assert_eq!(hello["protocolVersion"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_by_code_password_and_owner_approval() {
    let (_d, app) = app();
    let (seen, host) = common::pairing_server(1).await;
    let mut cfg = PluginConfig::default();
    cfg.daemon.url = Some(host);
    cfg.daemon.device_name = Some("test plugin".into());
    cfg.save(&app.config_path).unwrap();

    let (s, v, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/pair",
        Some(json!({ "method": "code", "pairingCode": "WRONG" })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], "Invalid pairing code");

    let (s, _, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/pair",
        Some(json!({ "method": "code", "pairingCode": "ABCD-EFGH" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let c = PluginConfig::load(&app.config_path).unwrap();
    assert_eq!(c.daemon.credential.as_deref(), Some("cred-code"));
    assert_eq!(c.daemon.server_id.as_deref(), Some("srv-remote"));
    assert_eq!(seen.lock().unwrap()[1]["deviceName"], "test plugin");

    call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/pair",
        Some(json!({ "method": "password", "password": "pw" })),
    )
    .await;
    assert_eq!(
        PluginConfig::load(&app.config_path)
            .unwrap()
            .daemon
            .credential
            .as_deref(),
        Some("cred-password")
    );
    let (_, v, _) = call(&app, "127.0.0.1", "GET", "/api/state", None).await;
    assert_eq!(v["effective"]["credential"], "paired");
    assert!(
        !v.to_string().contains("cred-password"),
        "the credential is never sent back"
    );

    let (_, v, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/pair",
        Some(json!({ "method": "request" })),
    )
    .await;
    assert_eq!(v["state"], "pending");
    assert_eq!(v["matchCode"], "4821");
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        if app.status.lock().unwrap().pairing["state"] == "approved" {
            break;
        }
    }
    assert_eq!(app.status.lock().unwrap().pairing["state"], "approved");
    assert_eq!(
        PluginConfig::load(&app.config_path)
            .unwrap()
            .daemon
            .credential
            .as_deref(),
        Some("cred-approval")
    );

    call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/pair",
        Some(json!({ "method": "local" })),
    )
    .await;
    assert_eq!(
        PluginConfig::load(&app.config_path)
            .unwrap()
            .daemon
            .credential,
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn projects_are_validated_saved_and_migrated() {
    let (_d, app) = app();
    // Legacy single channel: one default project.
    let (_, v, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/config",
        Some(json!({ "channelId": "100", "repo": "/legacy" })),
    )
    .await;
    assert_eq!(v["effective"]["projects"][0]["name"], "default");
    assert_eq!(v["effective"]["projects"][0]["channelIds"], json!(["100"]));
    assert_eq!(v["effective"]["projects"][0]["repo"], "/legacy");
    assert!(v["config"]["projects"].is_null());

    let (s, v, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/config",
        Some(json!({ "channelId": null, "repo": null, "projects": [
            { "name": " frogg ", "repo": "/f", "channelIds": ["200", "201"], "rules": "file issues\n" },
            { "name": "web", "channelIds": "300" }
        ] })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["effective"]["channelId"], "200");
    assert_eq!(v["effective"]["repo"], "/f");
    assert_eq!(v["effective"]["projects"][1]["channelIds"], json!(["300"]));
    let saved = PluginConfig::load(&app.config_path).unwrap();
    let p = saved.projects.unwrap();
    assert_eq!(p[0].name, "frogg");
    assert_eq!(p[0].rules.as_deref(), Some("file issues"));
    assert_eq!(p[1].rules, None);

    for bad in [
        json!([{ "name": "", "channelIds": ["1"] }]),
        json!([{ "name": "a", "channelIds": ["1"] }, { "name": "A", "channelIds": ["2"] }]),
        json!([{ "name": "a", "channels": [{ "id": "1" }] }]),
        json!([{ "name": "a", "channelIds": ["1"] }, { "name": "b", "channelIds": ["1"] }]),
        json!("nope"),
    ] {
        let (s, _, _) = call(
            &app,
            "127.0.0.1",
            "POST",
            "/api/config",
            Some(json!({ "projects": bad })),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
    // Without a token the channel list says so.
    let (s, v, _) = call(&app, "127.0.0.1", "GET", "/api/discord/channels", None).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert!(v["error"].as_str().unwrap().contains("no bot token"));
}

#[tokio::test(flavor = "multi_thread")]
async fn servers_keep_their_tokens_write_only() {
    let (_d, app) = app();
    call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/config",
        Some(json!({ "botToken": "legacy", "channelId": "1" })),
    )
    .await;
    let (_, v, _) = call(&app, "127.0.0.1", "GET", "/api/state", None).await;
    assert_eq!(v["effective"]["servers"][0]["id"], "default");
    assert_eq!(v["effective"]["servers"][0]["botToken"], "set");
    assert_eq!(v["effective"]["lanes"][0]["channel"], "1");

    let (s, v, _) = call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/config",
        Some(json!({
            "botToken": null,
            "channelId": null,
            "servers": [
                { "id": "a", "name": "A", "botToken": "tok-a" },
                { "name": "B", "botToken": "tok-b", "allowedUserIds": "7, 8" }
            ],
            "projects": [{ "name": "p", "repo": "/p", "channels": [{ "server": "a", "id": "10" }] }]
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(!v.to_string().contains("tok-a"));
    assert_eq!(v["config"]["servers"][1]["botTokenSet"], true);
    let b_id = v["config"]["servers"][1]["id"].as_str().unwrap().to_owned();
    assert_eq!(b_id.len(), 8);
    assert_eq!(v["effective"]["lanes"][0]["channel"], "10");
    assert_eq!(v["effective"]["lanes"][0]["server"], "a");
    // Renaming without a token keeps the stored one.
    call(
        &app,
        "127.0.0.1",
        "POST",
        "/api/config",
        Some(json!({ "servers": [
        { "id": "a", "name": "A2" }, { "id": b_id, "name": "B" }
    ] })),
    )
    .await;
    let saved = PluginConfig::load(&app.config_path).unwrap();
    let sv = saved.servers.unwrap();
    assert_eq!(sv[0].name, "A2");
    assert_eq!(sv[0].bot_token.as_deref(), Some("tok-a"));
    assert_eq!(sv[1].bot_token.as_deref(), Some("tok-b"));
    // Daemon options: unreachable daemon is a 502 the UI falls back on.
    let (s, _, _) = call(&app, "127.0.0.1", "GET", "/api/daemon/options", None).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    let (s, v, _) = call(
        &app,
        "127.0.0.1",
        "GET",
        "/api/discord/channels?server=zzz",
        None,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert!(v["error"].as_str().unwrap().contains("unknown server"));
}
