//! `serve`: the long-lived plugin. It holds a Discord gateway session and dispatches each event as
//! it arrives (see `live`), replacing the systemd timer, and a small local web UI edits the bot
//! token, channel, allowlist, agent settings and the daemon pairing.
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

use crate::config::{
    http_origin, plugin_settings_path, ChannelRef, PluginConfig, ProjectConfig, ServerConfig,
    Settings,
};
use crate::ctx::Ctx;
use crate::state::Store;

#[derive(Default, Clone)]
pub struct Status {
    pub last_run: Option<String>,
    pub last_report: Vec<String>,
    pub last_error: Option<String>,
    pub runs: u64,
    pub pairing: Value,
    /// The gateway session, for the UI.
    pub gateway: String,
    /// The session stopped for good (bad token, refused intents) until settings change.
    pub gateway_failed: bool,
    /// Each lane's gateway state, by channel id.
    pub lanes: std::collections::BTreeMap<String, String>,
}

#[derive(Clone)]
pub struct App {
    pub state_dir: PathBuf,
    pub config_path: PathBuf,
    pub status: Arc<Mutex<Status>>,
    /// "Dispatch now": a catch-up run.
    pub kick: Arc<Notify>,
    /// Reconnects the gateway (the token or channel changed).
    pub reconnect: Arc<Notify>,
    pub http: reqwest::Client,
}

impl App {
    pub fn new(state_dir: PathBuf, config_path: PathBuf) -> Self {
        App {
            state_dir,
            config_path,
            status: Arc::default(),
            kick: Arc::new(Notify::new()),
            reconnect: Arc::new(Notify::new()),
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

/// Runs the web UI and, unless `offline`, the gateway session and its dispatch worker.
pub async fn serve(app: App, listen: Option<String>, offline: bool) -> Result<(), ServeError> {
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
    eprintln!("frogg-discord: state {}", app.state_dir.display());
    if !offline {
        app.start_live();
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
        .route("/api/report", post(report))
        .route("/api/daemon/test", post(daemon_test))
        .route("/api/pair", post(pair))
        .route("/api/discord/channels", get(discord_channels))
        .route("/api/daemon/options", get(daemon_options))
        .with_state(app)
}

#[derive(Deserialize, Default)]
struct KeyQuery {
    key: Option<String>,
    /// `/api/discord/channels?server=<id>`: which registered server's bot to ask.
    server: Option<String>,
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
            "daemonUrl": cfg.daemon.url,
            "deviceName": cfg.daemon.device_name,
            "maxAgents": cfg.max_agents.unwrap_or(crate::config::DEFAULT_MAX_AGENTS),
            "agent": cfg.agent,
            "projects": cfg.projects,
            "servers": cfg.servers.as_ref().map(|l| l.iter().map(|sv| json!({
                "id": sv.id,
                "name": sv.name,
                "botTokenSet": sv.bot_token.as_deref().is_some_and(|t| !t.is_empty()),
                "allowedUserIds": sv.allowed_user_ids,
            })).collect::<Vec<_>>()),
        },
        "effective": {
            "botToken": if s.token.is_some() { "set" } else { "missing" },
            "channelId": s.channel_id,
            "allowedUserIds": s.allowed,
            "repo": s.repo,
            "projects": s.projects,
            "servers": s.servers.iter().map(|sv| json!({
                "id": sv.id,
                "name": sv.name,
                "botToken": if sv.token.is_some() { "set" } else { "missing" },
                "allowedUserIds": sv.allowed,
            })).collect::<Vec<_>>(),
            "lanes": s.lanes.iter().map(|l| json!({
                "server": l.server,
                "channel": l.channel,
                "project": l.project,
                "primary": l.primary,
                "gateway": st.lanes.get(&l.channel),
            })).collect::<Vec<_>>(),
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
            "gateway": st.gateway,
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
            "maxAgents" => {
                cfg.max_agents = match v {
                    Value::Null => None,
                    v => Some(
                        v.as_u64()
                            .filter(|n| *n >= 1)
                            .ok_or("maxAgents: positive integer")? as usize,
                    ),
                }
            }
            "repo" => cfg.repo = opt_str(v).ok_or("repo: string")?,
            "projects" => cfg.projects = parse_projects(v)?,
            "servers" => cfg.servers = parse_servers(v, cfg.servers.as_ref())?,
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

/// `projects`: `null` (or `[]`) drops them, falling back to the legacy channel; else an array of
/// `{ name, repo?, rules?, channels: [{ server, id }], channelIds? }` (`channelIds`: channels on
/// the first server). Names are unique, and a channel belongs to one project only. A project with
/// no channels yet is kept but listens nowhere.
fn parse_projects(v: &Value) -> Result<Option<Vec<ProjectConfig>>, String> {
    let arr = match v {
        Value::Null => return Ok(None),
        Value::Array(a) => a,
        _ => return Err("projects: array".into()),
    };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    for (i, p) in arr.iter().enumerate() {
        let name = p["name"].as_str().map(str::trim).unwrap_or_default();
        if name.is_empty() {
            return Err(format!("projects[{i}]: name required"));
        }
        if !names.insert(name.to_lowercase()) {
            return Err(format!("two projects are named {name}"));
        }
        let channel_ids = crate::config::parse_ids(p.get("channelIds"));
        let mut channels = Vec::new();
        for c in p["channels"].as_array().into_iter().flatten() {
            let server = c["server"].as_str().map(str::trim).unwrap_or_default();
            let id = c["id"].as_str().map(str::trim).unwrap_or_default();
            if server.is_empty() || id.is_empty() {
                return Err(format!("project {name}: channels need a server and an id"));
            }
            channels.push(ChannelRef {
                server: server.to_owned(),
                id: id.to_owned(),
            });
        }
        for c in channel_ids.iter().chain(channels.iter().map(|c| &c.id)) {
            if !seen.insert(c.clone()) {
                return Err(format!("channel {c} is in more than one project"));
            }
        }
        let text = |k: &str| match p.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => opt_str(v).ok_or(format!("project {name}: {k}: string")),
        };
        out.push(ProjectConfig {
            name: name.to_owned(),
            repo: text("repo")?,
            channel_ids,
            channels,
            rules: match p.get("rules") {
                Some(Value::String(r)) if !r.trim().is_empty() => Some(r.trim_end().to_owned()),
                None | Some(Value::Null) | Some(Value::String(_)) => None,
                _ => return Err(format!("project {name}: rules: string")),
            },
        });
    }
    Ok((!out.is_empty()).then_some(out))
}

/// `servers`: `null` drops them (back to the single legacy token); else `[{ id?, name,
/// botToken?, allowedUserIds? }]`. Tokens are write-only: an absent `botToken` keeps the stored
/// one for that id, `""` clears it. A server without an id gets a fresh one.
fn parse_servers(
    v: &Value,
    before: Option<&Vec<ServerConfig>>,
) -> Result<Option<Vec<ServerConfig>>, String> {
    let arr = match v {
        Value::Null => return Ok(None),
        Value::Array(a) => a,
        _ => return Err("servers: array".into()),
    };
    let mut out: Vec<ServerConfig> = Vec::new();
    for (i, sv) in arr.iter().enumerate() {
        let name = sv["name"].as_str().map(str::trim).unwrap_or_default();
        if name.is_empty() {
            return Err(format!("servers[{i}]: name required"));
        }
        let id = sv["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()[..8].to_owned());
        if out.iter().any(|o| o.id == id) {
            return Err(format!("two servers have id {id}"));
        }
        let old = before.and_then(|b| b.iter().find(|o| o.id == id));
        let bot_token = match sv.get("botToken") {
            None => old.and_then(|o| o.bot_token.clone()),
            Some(v) => opt_str(v).ok_or(format!("server {name}: botToken: string"))?,
        };
        let allowed_user_ids = match sv.get("allowedUserIds") {
            None | Some(Value::Null) => None,
            Some(v @ (Value::String(_) | Value::Array(_))) => {
                Some(json!(crate::config::parse_ids(Some(v))))
            }
            _ => return Err(format!("server {name}: allowedUserIds: string or array")),
        };
        out.push(ServerConfig {
            id,
            name: name.to_owned(),
            bot_token,
            allowed_user_ids,
        });
    }
    Ok((!out.is_empty()).then_some(out))
}

/// The guilds the bot is in and their text and forum channels, for the channel pickers.
pub async fn list_channels(app: &App, server: Option<&str>) -> Result<Value, String> {
    let mut ctx = app.ctx();
    if let Some(id) = server {
        let sv = ctx
            .settings
            .server(id)
            .ok_or(format!("unknown server {id}"))?;
        let token = sv.token.clone();
        ctx.discord = crate::discord::Discord::new(
            crate::discord::client(),
            ctx.settings.api_base.clone(),
            token.clone(),
        );
        ctx.settings.token = token;
    }
    ctx.settings.token()?;
    let guilds = ctx.discord.get("/users/@me/guilds").await?;
    let mut out = Vec::new();
    for g in guilds.as_array().into_iter().flatten() {
        let id = g["id"].as_str().unwrap_or_default();
        let chans = ctx
            .discord
            .get(&format!("/guilds/{id}/channels"))
            .await
            .unwrap_or(Value::Null);
        let cats: std::collections::HashMap<&str, &str> = chans
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["type"] == 4)
            .filter_map(|c| Some((c["id"].as_str()?, c["name"].as_str()?)))
            .collect();
        let mut list: Vec<&Value> = chans
            .as_array()
            .into_iter()
            .flatten()
            // Text, announcement and forum channels.
            .filter(|c| matches!(c["type"].as_u64(), Some(0 | 5 | 15)))
            .collect();
        list.sort_by_key(|c| c["position"].as_i64().unwrap_or(0));
        out.push(json!({
            "id": id,
            "name": g["name"],
            "icon": g["icon"],
            "channels": list.iter().map(|c| json!({
                "id": c["id"],
                "name": c["name"],
                "type": c["type"],
                "category": c["parent_id"].as_str().and_then(|p| cats.get(p)),
            })).collect::<Vec<_>>(),
        }));
    }
    Ok(json!({ "guilds": out }))
}

async fn discord_channels(
    AxState(app): AxState<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<KeyQuery>,
) -> Response {
    guard!(app, peer, headers, q);
    match list_channels(&app, q.server.as_deref()).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": e }))).into_response(),
    }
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
    let before = Settings::resolve(&cfg);
    if let Err(e) = apply_config(&mut cfg, &p).and_then(|_| cfg.save(&app.config_path)) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response();
    }
    let after = Settings::resolve(&cfg);
    if before.token != after.token
        || before.channel_id != after.channel_id
        || before.servers != after.servers
        || before.lanes != after.lanes
    {
        app.reconnect.notify_one();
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
    if app.status.lock().unwrap().gateway_failed {
        app.reconnect.notify_one();
    }
    Json(json!({ "ok": true })).into_response()
}

/// A team bug report forwarded by the daemon (`daemon.bug_report.submit`).
async fn report(
    AxState(app): AxState<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<KeyQuery>,
    Json(body): Json<Value>,
) -> Response {
    guard!(app, peer, headers, q);
    match crate::bug_report::post(&app.ctx(), &body).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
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

/// What the agent pickers offer: the daemon's providers (models, thinking options, modes,
/// accounts) and the directories of its workspaces, for repo pickers.
pub async fn agent_options(app: &App) -> Result<Value, String> {
    let d = app.ctx().daemon().await?;
    let (snap, ws) = tokio::join!(d.providers_snapshot(), d.fetch_workspaces());
    let snap = snap?;
    let providers: Vec<Value> = snap["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["enabled"] != false)
        .map(|e| {
            json!({
                "id": e["provider"],
                "label": e["label"].as_str().or(e["provider"].as_str()),
                "status": e["status"],
                "defaultModeId": e["defaultModeId"],
                "models": e["models"].as_array().into_iter().flatten()
                    .filter(|m| m["isSelectable"] != false)
                    .map(|m| json!({
                        "id": m["id"],
                        "label": m["label"],
                        "thinking": m["thinkingOptions"].as_array().into_iter().flatten()
                            .map(|t| json!({ "id": t["id"], "label": t["label"] }))
                            .collect::<Vec<_>>(),
                    }))
                    .collect::<Vec<_>>(),
                "modes": e["modes"].as_array().into_iter().flatten()
                    .map(|m| json!({ "id": m["id"], "label": m["label"] }))
                    .collect::<Vec<_>>(),
                "accounts": e["accounts"].as_array().into_iter().flatten()
                    .map(|a| json!({ "id": a["id"], "name": a["name"] }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    let mut repos: Vec<String> = ws
        .unwrap_or_default()
        .iter()
        .filter_map(|w| w["workspaceDirectory"].as_str().map(str::to_owned))
        .collect();
    repos.sort();
    repos.dedup();
    Ok(json!({ "providers": providers, "repos": repos }))
}

async fn daemon_options(
    AxState(app): AxState<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<KeyQuery>,
) -> Response {
    guard!(app, peer, headers, q);
    match agent_options(&app).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": e }))).into_response(),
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
