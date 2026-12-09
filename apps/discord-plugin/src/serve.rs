//! `serve`: the long-lived plugin. A poll loop runs `dispatch` every `pollSeconds` (and on demand),
//! replacing the hourly systemd timer, and a small local web UI edits the bot token, channel,
//! allowlist, agent settings and the daemon pairing.
//!
//! The web UI answers loopback requests directly; anything else must carry the UI key
//! (`?key=` or `X-Frogg-Key`), which is generated on first start and printed in the log.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{ConnectInfo, Query, State as AxState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Notify;

use crate::config::{http_origin, plugin_settings_path, PluginConfig, Settings};
use crate::ctx::Ctx;
use crate::state::Store;

#[derive(Default, Clone)]
pub struct Status {
    pub last_run: Option<String>,
    pub last_report: Vec<String>,
    pub last_error: Option<String>,
    pub runs: u64,
    pub pairing: Value,
}

#[derive(Clone)]
pub struct App {
    pub state_dir: PathBuf,
    pub config_path: PathBuf,
    pub status: Arc<Mutex<Status>>,
    pub kick: Arc<Notify>,
    pub http: reqwest::Client,
}

impl App {
    pub fn new(state_dir: PathBuf, config_path: PathBuf) -> Self {
        App {
            state_dir,
            config_path,
            status: Arc::default(),
            kick: Arc::new(Notify::new()),
            http: crate::discord::client(),
        }
    }

    pub fn config(&self) -> PluginConfig {
        PluginConfig::load(&self.config_path).unwrap_or_else(|e| {
            eprintln!("config: {e}");
            PluginConfig::default()
        })
    }

    /// A fresh context per pass, so config edits apply on the next run.
    pub fn ctx(&self) -> Ctx {
        let settings = Settings::resolve(&self.config());
        Ctx::new(settings, Store::new(&self.state_dir), None)
    }

    /// One dispatch pass, recorded for the UI.
    pub async fn run_once(&self) {
        let ctx = self.ctx();
        let r = ctx.dispatch(false).await;
        // Remember the daemon's server id for session links on remote daemons.
        if let Ok(d) = ctx.daemon().await {
            if let Some(id) = &d.server_id {
                let mut cfg = self.config();
                if cfg.daemon.server_id.as_deref() != Some(id) {
                    cfg.daemon.server_id = Some(id.clone());
                    let _ = cfg.save(&self.config_path);
                }
            }
        }
        let mut s = self.status.lock().unwrap();
        s.runs += 1;
        s.last_run = Some(crate::state::now_iso());
        match r {
            Ok(rep) => {
                s.last_report = rep;
                s.last_error = None;
            }
            Err(e) => {
                eprintln!("dispatch: {e}");
                s.last_error = Some(e);
            }
        }
    }

    /// Runs dispatch every `pollSeconds`, or at once when kicked.
    pub async fn poll_loop(self) {
        loop {
            self.run_once().await;
            let secs = Settings::resolve(&self.config()).poll_seconds;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(secs)) => {}
                _ = self.kick.notified() => {}
            }
        }
    }
}

/// Why `serve` stopped: `Config` means restarting won't help until the settings change (exit 2).
#[derive(Debug)]
pub enum ServeError {
    Config(String),
    Other(String),
}

impl From<String> for ServeError {
    fn from(e: String) -> Self {
        ServeError::Other(e)
    }
}

/// Exits the process once stdin closes: a supervising host (the frogg.discord plugin) holds the
/// pipe, so the service goes when the host does, even if the host is killed.
pub async fn exit_on_stdin_eof() {
    use tokio::io::AsyncReadExt;
    let mut stdin = tokio::io::stdin();
    let mut buf = [0u8; 256];
    loop {
        match stdin.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
    eprintln!("frogg-discord: stdin closed, exiting");
    std::process::exit(0);
}

pub async fn serve(app: App, listen: Option<String>, no_poll: bool) -> Result<(), ServeError> {
    let mut cfg = app.config();
    if cfg.ui_key.is_none() {
        cfg.ui_key = Some(uuid::Uuid::new_v4().simple().to_string());
        cfg.save(&app.config_path).map_err(ServeError::Config)?;
    }
    let settings = Settings::resolve(&cfg);
    let addr = listen.unwrap_or(settings.ui_listen.clone());
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .map_err(|e| ServeError::Config(format!("web UI {addr}: {e}")))?;
    let local = listener.local_addr().map_err(|e| e.to_string())?;
    eprintln!(
        "frogg-discord: web UI on http://{local}/ (from another machine: http://<host>:{}/?key={})",
        local.port(),
        cfg.ui_key.as_deref().unwrap_or("")
    );
    eprintln!(
        "frogg-discord: state {}, polling every {}s",
        app.state_dir.display(),
        settings.poll_seconds
    );
    if !no_poll {
        tokio::spawn(app.clone().poll_loop());
    }
    axum::serve(
        listener,
        router(app).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .map_err(|e| ServeError::Other(e.to_string()))
}

pub fn router(app: App) -> Router {
    Router::new()
        .route("/", get(page))
        .route("/api/state", get(get_state))
        .route("/api/config", post(set_config))
        .route("/api/dispatch", post(kick))
        .route("/api/daemon/test", post(daemon_test))
        .route("/api/pair", post(pair))
        .with_state(app)
}

#[derive(Deserialize, Default)]
struct KeyQuery {
    key: Option<String>,
}

fn authorized(app: &App, peer: &SocketAddr, headers: &HeaderMap, q: &KeyQuery) -> bool {
    if peer.ip().is_loopback() {
        return true;
    }
    let Some(want) = app.config().ui_key else {
        return false;
    };
    let got = q.key.clone().or_else(|| {
        headers
            .get("x-frogg-key")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    });
    got.as_deref() == Some(want.as_str())
}

fn deny() -> Response {
    (StatusCode::UNAUTHORIZED, "missing or wrong ?key=").into_response()
}

macro_rules! guard {
    ($app:expr, $peer:expr, $headers:expr, $q:expr) => {
        if !authorized(&$app, &$peer, &$headers, &$q) {
            return deny();
        }
    };
}

async fn page(
    AxState(app): AxState<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<KeyQuery>,
) -> Response {
    guard!(app, peer, headers, q);
    Html(include_str!("ui.html")).into_response()
}

fn credential_source(cfg: &PluginConfig, s: &Settings) -> &'static str {
    if cfg
        .daemon
        .credential
        .as_deref()
        .is_some_and(|c| !c.trim().is_empty())
    {
        "paired"
    } else if std::env::var("FROGG_PASSWORD").is_ok_and(|v| !v.trim().is_empty()) {
        "FROGG_PASSWORD"
    } else if s.daemon_credential.is_some() {
        "local token"
    } else {
        "none"
    }
}

pub fn view(app: &App) -> Value {
    let cfg = app.config();
    let s = Settings::resolve(&cfg);
    let st = app.status.lock().unwrap().clone();
    json!({
        "config": {
            "botTokenSet": cfg.bot_token.as_deref().is_some_and(|t| !t.is_empty()),
            "channelId": cfg.channel_id,
            "allowedUserIds": cfg.allowed_user_ids,
            "repo": cfg.repo,
            "pollSeconds": cfg.poll_seconds,
            "daemonUrl": cfg.daemon.url,
            "deviceName": cfg.daemon.device_name,
            "agent": cfg.agent,
        },
        "effective": {
            "botToken": if s.token.is_some() { "set" } else { "missing" },
            "channelId": s.channel_id,
            "allowedUserIds": s.allowed,
            "repo": s.repo,
            "pollSeconds": s.poll_seconds,
            "daemonUrl": s.daemon_url,
            "credential": credential_source(&cfg, &s),
            "serverId": s.server_id,
            "providerAccountId": s.provider_account_id(),
            "pluginSettings": plugin_settings_path().map(|p| p.display().to_string()),
            "stateDir": app.state_dir.display().to_string(),
        },
        "status": {
            "lastRun": st.last_run,
            "lastReport": st.last_report,
            "lastError": st.last_error,
            "runs": st.runs,
            "pairing": st.pairing,
        },
    })
}

async fn get_state(
    AxState(app): AxState<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<KeyQuery>,
) -> Response {
    guard!(app, peer, headers, q);
    Json(view(&app)).into_response()
}

fn opt_str(v: &Value) -> Option<Option<String>> {
    match v {
        Value::Null => Some(None),
        Value::String(s) if s.trim().is_empty() => Some(None),
        Value::String(s) => Some(Some(s.trim().to_owned())),
        _ => None,
    }
}

/// Applies a partial update. Absent keys are left alone; `""`/`null` clears. The bot token is
/// write-only: it is never sent back.
pub fn apply_config(cfg: &mut PluginConfig, p: &Value) -> Result<(), String> {
    let o = p.as_object().ok_or("expected a JSON object")?;
    for (k, v) in o {
        match k.as_str() {
            "botToken" => cfg.bot_token = opt_str(v).ok_or("botToken: string")?,
            "channelId" => cfg.channel_id = opt_str(v).ok_or("channelId: string")?,
            "allowedUserIds" => {
                cfg.allowed_user_ids = match v {
                    Value::Null => None,
                    Value::String(s) => Some(json!(crate::config::parse_ids(Some(&json!(s))))),
                    Value::Array(_) => Some(json!(crate::config::parse_ids(Some(v)))),
                    _ => return Err("allowedUserIds: string or array".into()),
                }
            }
            "repo" => cfg.repo = opt_str(v).ok_or("repo: string")?,
            "pollSeconds" => {
                cfg.poll_seconds = match v {
                    Value::Null => None,
                    Value::Number(n) => n.as_u64(),
                    Value::String(s) if s.trim().is_empty() => None,
                    Value::String(s) => Some(s.trim().parse().map_err(|_| "pollSeconds: number")?),
                    _ => return Err("pollSeconds: number".into()),
                }
            }
            "daemonUrl" => cfg.daemon.url = opt_str(v).ok_or("daemonUrl: string")?,
            "deviceName" => cfg.daemon.device_name = opt_str(v).ok_or("deviceName: string")?,
            "agent" => {
                let a = v.as_object().ok_or("agent: object")?;
                for (k, v) in a {
                    let val = opt_str(v).ok_or(format!("agent.{k}: string"))?;
                    match k.as_str() {
                        "provider" => cfg.agent.provider = val,
                        "model" => cfg.agent.model = val,
                        "thinkingOptionId" => cfg.agent.thinking_option_id = val,
                        "modeId" => cfg.agent.mode_id = val,
                        "providerAccountId" => cfg.agent.provider_account_id = val,
                        "providerAccountName" => cfg.agent.provider_account_name = val,
                        _ => return Err(format!("unknown key agent.{k}")),
                    }
                }
            }
            _ => return Err(format!("unknown key {k}")),
        }
    }
    Ok(())
}

async fn set_config(
    AxState(app): AxState<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<KeyQuery>,
    Json(p): Json<Value>,
) -> Response {
    guard!(app, peer, headers, q);
    let mut cfg = app.config();
    if let Err(e) = apply_config(&mut cfg, &p).and_then(|_| cfg.save(&app.config_path)) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response();
    }
    Json(view(&app)).into_response()
}

async fn kick(
    AxState(app): AxState<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<KeyQuery>,
) -> Response {
    guard!(app, peer, headers, q);
    app.kick.notify_one();
    Json(json!({ "ok": true })).into_response()
}

async fn daemon_test(
    AxState(app): AxState<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<KeyQuery>,
) -> Response {
    guard!(app, peer, headers, q);
    let ctx = app.ctx();
    match ctx.daemon().await {
        Ok(d) => Json(json!({ "ok": true, "serverId": d.server_id, "serverInfo": d.server_info }))
            .into_response(),
        Err(e) => Json(json!({ "ok": false, "error": e })).into_response(),
    }
}

/// Stores a minted device credential (and the server id it came with).
fn store_credential(app: &App, r: &Value) -> Result<(), String> {
    let cred = r["credential"]
        .as_str()
        .ok_or("no credential in the response")?;
    let mut cfg = app.config();
    cfg.daemon.credential = Some(cred.to_owned());
    if let Some(id) = r["serverId"].as_str() {
        cfg.daemon.server_id = Some(id.to_owned());
    }
    cfg.save(&app.config_path)
}

async fn post_json(app: &App, url: &str, body: &Value) -> Result<Value, String> {
    let res = app
        .http
        .post(url)
        .json(body)
        .send()
        .await
        .map_err(|e| format!("{url}: {e}"))?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(v["error"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{url}: HTTP {}", status.as_u16())));
    }
    Ok(v)
}

/// Pairs the plugin with the daemon as its own device:
/// - `local`: forget any stored credential and use the loopback daemon's local token
/// - `code`: redeem a pairing code (`POST /api/setup/claim`)
/// - `password`: log in once with the daemon password (`POST /api/auth/login`); only the minted
///   device credential is kept
/// - `request`: ask the owner to approve (`POST /api/setup/request`), then poll until they do
pub async fn pair_with(app: &App, p: &Value) -> Result<Value, String> {
    let settings = Settings::resolve(&app.config());
    let origin = http_origin(&settings.daemon_url);
    let device = settings.device_name.clone();
    match p["method"].as_str().unwrap_or("") {
        "local" => {
            let mut cfg = app.config();
            cfg.daemon.credential = None;
            cfg.save(&app.config_path)?;
            Ok(json!({ "ok": true }))
        }
        "code" => {
            let code = p["pairingCode"].as_str().ok_or("pairingCode required")?;
            let r = post_json(
                app,
                &format!("{origin}/api/setup/claim"),
                &json!({ "pairingCode": code.trim(), "deviceName": device }),
            )
            .await?;
            store_credential(app, &r)?;
            Ok(json!({ "ok": true, "role": r["role"], "serverId": r["serverId"] }))
        }
        "password" => {
            let pw = p["password"].as_str().ok_or("password required")?;
            let r = post_json(
                app,
                &format!("{origin}/api/auth/login"),
                &json!({ "password": pw, "deviceName": device }),
            )
            .await?;
            store_credential(app, &r)?;
            Ok(json!({ "ok": true, "role": r["role"], "serverId": r["serverId"] }))
        }
        "request" => {
            let r = post_json(
                app,
                &format!("{origin}/api/setup/request"),
                &json!({ "deviceName": device }),
            )
            .await?;
            let poll_id = r["pollId"].as_str().ok_or("no pollId")?.to_owned();
            let pending = json!({ "state": "pending", "matchCode": r["matchCode"], "expiresAt": r["expiresAt"] });
            app.status.lock().unwrap().pairing = pending.clone();
            let app2 = app.clone();
            tokio::spawn(async move {
                let url = format!("{origin}/api/setup/request/{poll_id}");
                for _ in 0..900 {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let Ok(res) = app2.http.get(&url).send().await else {
                        continue;
                    };
                    let Ok(v) = res.json::<Value>().await else {
                        continue;
                    };
                    let state = v["status"].as_str().unwrap_or("").to_owned();
                    if state == "pending" {
                        continue;
                    }
                    let next = if state == "approved" {
                        match store_credential(&app2, &v["result"]) {
                            Ok(()) => json!({ "state": "approved" }),
                            Err(e) => json!({ "state": "error", "error": e }),
                        }
                    } else {
                        json!({ "state": state })
                    };
                    app2.status.lock().unwrap().pairing = next;
                    return;
                }
                app2.status.lock().unwrap().pairing = json!({ "state": "expired" });
            });
            Ok(pending)
        }
        other => Err(format!("unknown pairing method {other:?}")),
    }
}

async fn pair(
    AxState(app): AxState<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<KeyQuery>,
    Json(p): Json<Value>,
) -> Response {
    guard!(app, peer, headers, q);
    match pair_with(&app, &p).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    }
}
