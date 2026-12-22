//! Relay transport, ported from `packages/server/src/server/relay-transport.ts`, behind
//! `FROGG_RS_NATIVE_RELAY=1`.
//!
//! The front resolves what to run itself (`config.rs`: launch flags, `FROGG_RELAY_*`,
//! `daemon.relay.*` in config.json, re-read as host settings change it) and owns the keypair,
//! so the relay runs with or without Node. It owns the sockets: one control socket to the
//! relay, one data socket per client connection, and the E2EE handshake on each. A decrypted
//! session is dialled into Node as an external relay socket when Node is up; otherwise into
//! this front's own `/ws`, where native handlers serve it and the hello's credential decides
//! its role. Connector HTTP the relay tunnels over the control socket is answered natively
//! when the connector is (`crate::connector`, with native agents), else by Node at
//! `/internal/front/relay-http` (404 with no Node, as relay-transport.ts with no handler).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::channel::{Action, DaemonChannel, Frame};
use super::crypto::{self, KeyPair};
use crate::http_proxy::{HttpProxy, FRONT_SECRET_HEADER};
use crate::proxy;
use crate::supervisor::UpstreamUrl;

const CONTROL_PING_INTERVAL: Duration = Duration::from_secs(10);
const CONTROL_STALE_TIMEOUT: Duration = Duration::from_secs(30);
const CONTROL_READY_TIMEOUT: Duration = Duration::from_secs(8);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const DATA_OPEN_TIMEOUT: Duration = Duration::from_secs(15);

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub fn enabled() -> bool {
    std::env::var("FROGG_RS_NATIVE_RELAY").is_ok_and(|v| v == "1")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayConfig {
    pub endpoint: String,
    pub use_tls: bool,
    pub server_id: String,
}

pub struct RelayCtx {
    /// The session channel to Node (secret, worker URL); None for a front without one.
    pub node: Option<(String, UpstreamUrl)>,
    pub proxy: HttpProxy,
    pub home: std::path::PathBuf,
    pub server_id: String,
}

impl RelayCtx {
    /// Node's address and the channel secret, while a worker is up.
    fn node(&self) -> Option<(String, &str)> {
        let (secret, upstream) = self.node.as_ref()?;
        let url = upstream.borrow().clone()?;
        Some((url, secret.as_str()))
    }
}

static FRONT_ADDR: std::sync::OnceLock<std::net::SocketAddr> = std::sync::OnceLock::new();

/// This front's listening address, for relay sessions served without Node.
pub fn set_front_addr(addr: std::net::SocketAddr) {
    let _ = FRONT_ADDR.set(addr);
}

pub(crate) fn front_ws_url() -> Option<String> {
    let addr = *FRONT_ADDR.get()?;
    let ip = match addr.ip() {
        ip if ip.is_unspecified() && ip.is_ipv4() => "127.0.0.1".to_string(),
        ip if ip.is_unspecified() => "[::1]".to_string(),
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
        ip => ip.to_string(),
    };
    Some(format!("ws://{ip}:{}/ws", addr.port()))
}

/// `{"type":"ping"}`, the transport keepalive (`WSPingMessageSchema`).
fn is_transport_ping(frame: &Frame) -> bool {
    let Frame::Text(text) = frame else {
        return false;
    };
    text.contains("ping")
        && serde_json::from_str::<Value>(text)
            .is_ok_and(|v| v.get("type").and_then(Value::as_str) == Some("ping"))
}

/// The reply to a transport `ping` on an open session, answered by this front whoever serves
/// the session: `{"type":"pong"}`, as websocket-server.ts sends for any ping.
fn local_pong(open: bool, frame: &Frame) -> Option<Frame> {
    (open && is_transport_ping(frame)).then(|| Frame::Text(json!({ "type": "pong" }).to_string()))
}

/// The credential a relay client's `hello` carries (`auth.token`).
fn hello_token(frame: &proxy::Frame) -> Option<String> {
    let proxy::Frame::Text(text) = frame else {
        return None;
    };
    let value: Value = serde_json::from_str(text).ok()?;
    if value.get("type").and_then(Value::as_str) != Some("hello") {
        return None;
    }
    value
        .pointer("/auth/token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

/// How long a relay session still answers pings after its upstream closed.
const CLOSE_PING_GRACE: Duration = Duration::from_millis(250);

/// How often config.json and the environment are re-read for relay changes.
const CONFIG_POLL: Duration = Duration::from_secs(2);

/// `form-urlencoded` the way `URLSearchParams` writes it.
fn form_encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `buildRelayWebSocketUrl` (protocol daemon-endpoints.ts) for role `server`, version 2.
pub fn relay_ws_url(cfg: &RelayConfig, connection_id: Option<&str>) -> Option<String> {
    let endpoint = cfg.endpoint.trim();
    let (host, port, ipv6) = if let Some(rest) = endpoint.strip_prefix('[') {
        let (host, port) = rest.split_once("]:")?;
        (host.trim().to_string(), port, true)
    } else {
        let (host, port) = endpoint.rsplit_once(':')?;
        (host.trim().to_string(), port, false)
    };
    if host.is_empty()
        || port.is_empty()
        || port.len() > 5
        || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let port: u16 = port.parse().ok().filter(|p| *p > 0)?;
    let scheme = if cfg.use_tls { "wss" } else { "ws" };
    let host = host.to_ascii_lowercase();
    let host_part = if ipv6 { format!("[{host}]") } else { host };
    let default_port = if cfg.use_tls { 443 } else { 80 };
    let authority = if port == default_port {
        host_part
    } else {
        format!("{host_part}:{port}")
    };
    let mut url = format!(
        "{scheme}://{authority}/ws?serverId={}&role=server&v=2",
        form_encode(&cfg.server_id)
    );
    if let Some(id) = connection_id {
        url.push_str("&connectionId=");
        url.push_str(&form_encode(id));
    }
    Some(url)
}

/// `$FROGG_HOME/daemon-keypair.json` (daemon-keypair.ts, v2). Node creates it at startup.
pub fn load_key_pair(home: &std::path::Path) -> Option<KeyPair> {
    let raw = std::fs::read_to_string(home.join("daemon-keypair.json")).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    if value.get("v").and_then(Value::as_u64) != Some(2) {
        return None;
    }
    let public = crypto::import_public_key(value.get("publicKeyB64")?.as_str()?).ok()?;
    let secret = crypto::import_secret_key(value.get("secretKeyB64")?.as_str()?).ok()?;
    let pair = crypto::key_pair_from_secret(secret);
    (pair.public_key == public).then_some(pair)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    Sync(Vec<String>),
    Connected(String),
    Disconnected(String),
    Ping,
    Pong,
    HttpRequest(Value),
}

/// `tryParseControlMessage`.
pub fn parse_control(text: &str) -> Option<Control> {
    let value: Value = serde_json::from_str(text).ok()?;
    let map = value.as_object()?;
    let s = |k: &str| map.get(k).and_then(Value::as_str);
    match s("type")? {
        "ping" => Some(Control::Ping),
        "pong" => Some(Control::Pong),
        "http_request"
            if s("id").is_some()
                && s("method").is_some()
                && s("path").is_some_and(|p| p.starts_with('/'))
                && s("baseUrl").is_some() =>
        {
            let headers: serde_json::Map<String, Value> = map
                .get("headers")
                .and_then(Value::as_object)
                .map(|h| {
                    h.iter()
                        .filter(|(_, v)| v.is_string())
                        .map(|(k, v)| (k.to_lowercase(), v.clone()))
                        .collect()
                })
                .unwrap_or_default();
            Some(Control::HttpRequest(json!({
                "type": "http_request",
                "id": s("id"),
                "method": s("method"),
                "path": s("path"),
                "baseUrl": s("baseUrl"),
                "headers": headers,
                "bodyBase64": s("bodyBase64"),
            })))
        }
        "sync" => Some(Control::Sync(
            map.get("connectionIds")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .map(str::to_owned)
                .collect(),
        )),
        "connected" => {
            let id = s("connectionId")?.trim();
            (!id.is_empty()).then(|| Control::Connected(id.to_owned()))
        }
        "disconnected" => {
            let id = s("connectionId")?.trim();
            (!id.is_empty()).then(|| Control::Disconnected(id.to_owned()))
        }
        _ => None,
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Follows the resolved relay config and runs at most one transport at a time.
pub fn spawn(ctx: Arc<RelayCtx>) {
    tokio::spawn(async move {
        let mut current: Option<(RelayConfig, tokio::task::JoinHandle<()>)> = None;
        loop {
            let desired = super::config::current(&ctx.home, &ctx.server_id);
            if current.as_ref().map(|(c, _)| c) != desired.as_ref() {
                if let Some((_, task)) = current.take() {
                    task.abort();
                    tracing::info!("native relay transport stopped");
                }
                if let Some(cfg) = desired {
                    if super::config::load_or_create_key_pair(&ctx.home).is_none() {
                        tracing::warn!("daemon keypair unavailable; relay not started");
                    } else {
                        tracing::info!(endpoint = %cfg.endpoint, "native relay transport starting");
                        let task = tokio::spawn(run_transport(ctx.clone(), cfg.clone()));
                        current = Some((cfg, task));
                    }
                }
            }
            tokio::time::sleep(CONFIG_POLL).await;
        }
    });
}

async fn dial(url: &str) -> anyhow::Result<Ws> {
    let mut config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
    config.max_message_size = None;
    config.max_frame_size = None;
    let (ws, _) = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        tokio_tungstenite::connect_async_tls_with_config(url, Some(config), true, None),
    )
    .await
    .map_err(|_| anyhow::anyhow!("relay handshake timed out"))??;
    Ok(ws)
}

/// `startRelayTransport`: the control socket and its reconnect loop. Aborting the task drops
/// every data socket with it (`stop`).
async fn run_transport(ctx: Arc<RelayCtx>, cfg: RelayConfig) {
    let Some(control_url) = relay_ws_url(&cfg, None) else {
        tracing::warn!(endpoint = %cfg.endpoint, "invalid relay endpoint");
        return;
    };
    let mut data: JoinSet<String> = JoinSet::new();
    let mut sockets: HashMap<String, AbortHandle> = HashMap::new();
    let mut attempt: u32 = 0;
    loop {
        match dial(&control_url).await {
            Ok(ws) => {
                if run_control(&ctx, &cfg, ws, &mut data, &mut sockets).await {
                    attempt = 0;
                }
            }
            Err(err) => tracing::warn!(%err, "relay_error"),
        }
        tracing::warn!(url = %control_url, "relay_control_disconnected");
        attempt += 1;
        let delay = Duration::from_millis(30_000.min(1_000 * attempt as u64));
        let deadline = tokio::time::Instant::now() + delay;
        // Keep reaping finished data sockets while waiting.
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                Some(done) = data.join_next() => {
                    if let Ok(id) = done { sockets.remove(&id); }
                }
            }
        }
    }
}

/// One control connection. True when it became ready (resets the backoff).
async fn run_control(
    ctx: &Arc<RelayCtx>,
    cfg: &RelayConfig,
    ws: Ws,
    data: &mut JoinSet<String>,
    sockets: &mut HashMap<String, AbortHandle>,
) -> bool {
    let (mut sink, mut stream) = ws.split();
    let mut ready = false;
    let mut last_seen = Instant::now();
    let opened = tokio::time::Instant::now();
    let mut ping = tokio::time::interval_at(opened + CONTROL_PING_INTERVAL, CONTROL_PING_INTERVAL);
    let (http_tx, mut http_rx) = mpsc::channel::<Value>(32);
    if sink.send(Message::Ping(Vec::new())).await.is_err() {
        return false;
    }
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(opened + CONTROL_READY_TIMEOUT), if !ready => {
                tracing::warn!("relay_control_ready_timeout_terminating");
                return false;
            }
            _ = ping.tick() => {
                if last_seen.elapsed() > CONTROL_STALE_TIMEOUT {
                    tracing::warn!("relay_control_stale_terminating");
                    return ready;
                }
                if sink.send(Message::Ping(Vec::new())).await.is_err() {
                    return ready;
                }
            }
            Some(frame) = http_rx.recv() => {
                if sink.send(Message::Text(frame.to_string())).await.is_err() {
                    return ready;
                }
            }
            Some(done) = data.join_next() => {
                if let Ok(id) = done { sockets.remove(&id); }
            }
            msg = stream.next() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => { last_seen = Instant::now(); t }
                    Some(Ok(Message::Binary(b))) => { last_seen = Instant::now(); String::from_utf8_lossy(&b).into_owned() }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Ping(_))) => { last_seen = Instant::now(); continue }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return ready,
                    Some(Ok(_)) => continue,
                };
                let Some(control) = parse_control(&text) else { continue };
                if !ready {
                    ready = true;
                    tracing::info!("relay_control_connected");
                }
                match control {
                    Control::Ping => {
                        let pong = json!({ "type": "pong", "ts": now_ms() as u64 });
                        let _ = sink.send(Message::Text(pong.to_string())).await;
                    }
                    Control::Pong => {}
                    Control::HttpRequest(request) => {
                        let ctx = ctx.clone();
                        let tx = http_tx.clone();
                        tokio::spawn(async move {
                            let _ = tx.send(forward_http(&ctx, request).await).await;
                        });
                    }
                    Control::Sync(ids) => {
                        for id in ids { ensure_data_socket(ctx, cfg, id, data, sockets); }
                    }
                    Control::Connected(id) => ensure_data_socket(ctx, cfg, id, data, sockets),
                    Control::Disconnected(id) => {
                        if let Some(handle) = sockets.remove(&id) {
                            handle.abort();
                        }
                    }
                }
            }
        }
    }
}

async fn forward_http(ctx: &RelayCtx, request: Value) -> Value {
    // The Claude connector is native with the agents hub: answer here, Node or not.
    if let Some(connector) = crate::connector::global() {
        let node = crate::connector::NodeLink {
            proxy: ctx.proxy.clone(),
            upstream: ctx.node().map(|(url, _)| url),
            secret: ctx.node().map(|(_, secret)| secret.to_string()),
        };
        return connector.serve_relay_frame(&node, &request).await;
    }
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let failed = |status: u16| json!({ "type": "http_response", "id": id, "status": status, "headers": {}, "bodyBase64": null });
    let Some((url, secret)) = ctx.node() else {
        // No connector and no Node: relay-transport.ts with no HTTP handler answers 404.
        return failed(404);
    };
    match ctx
        .proxy
        .post_json(
            &url,
            "/internal/front/relay-http",
            (FRONT_SECRET_HEADER, secret),
            &request,
        )
        .await
    {
        Some((200, body)) if body.get("type").and_then(Value::as_str) == Some("http_response") => {
            body
        }
        _ => failed(502),
    }
}

fn ensure_data_socket(
    ctx: &Arc<RelayCtx>,
    cfg: &RelayConfig,
    id: String,
    data: &mut JoinSet<String>,
    sockets: &mut HashMap<String, AbortHandle>,
) {
    if id.is_empty() || sockets.contains_key(&id) {
        return;
    }
    let Some(url) = relay_ws_url(cfg, Some(&id)) else {
        return;
    };
    let ctx = ctx.clone();
    let task_id = id.clone();
    let handle = data.spawn(async move {
        if let Err(err) = run_data(&ctx, &url, &task_id).await {
            tracing::warn!(%err, connection_id = %task_id, "relay_data_disconnected");
        }
        task_id
    });
    sockets.insert(id, handle);
}

/// Why the upstream went away, when it said (an auth refusal's 4401 must reach the client).
async fn upstream_close(up: &mut proxy::Upstream) -> (u16, String) {
    let fallback = (1011, "Upstream closed".to_string());
    loop {
        match tokio::time::timeout(Duration::from_millis(500), up.recv()).await {
            Ok(proxy::Received::Closed(Some(close))) => return close,
            Ok(proxy::Received::Frame(_)) => continue,
            _ => return fallback,
        }
    }
}

fn to_ws(frame: Frame) -> Message {
    match frame {
        Frame::Text(t) => Message::Text(t),
        Frame::Binary(b) => Message::Binary(b),
    }
}

fn close_msg(code: u16, reason: String) -> Message {
    Message::Close(Some(CloseFrame {
        code: CloseCode::from(code),
        reason: reason.into(),
    }))
}

/// One relay client: E2EE handshake, then the decrypted session dialled into Node.
async fn run_data(ctx: &RelayCtx, url: &str, connection_id: &str) -> anyhow::Result<()> {
    let ws = tokio::time::timeout(DATA_OPEN_TIMEOUT, dial(url))
        .await
        .map_err(|_| anyhow::anyhow!("relay_data_open_timeout_terminating"))??;
    tracing::info!(connection_id, "relay_data_connected");
    let (mut sink, mut stream) = ws.split();
    let Some(key_pair) = super::config::load_or_create_key_pair(&ctx.home) else {
        let _ = sink
            .send(close_msg(1011, "E2EE handshake failed".into()))
            .await;
        anyhow::bail!("daemon keypair unavailable");
    };
    let mut channel = DaemonChannel::new(key_pair);
    // Decrypted frames held until Node's socket is up.
    let mut pending: Vec<proxy::Frame> = Vec::new();
    let mut upstream: Option<proxy::Upstream> = None;
    let conn = uuid::Uuid::new_v4().to_string();
    loop {
        tokio::select! {
            msg = stream.next() => {
                let frame = match msg {
                    Some(Ok(Message::Text(t))) => Frame::Text(t),
                    Some(Ok(Message::Binary(b))) => Frame::Binary(b),
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return Ok(()),
                    Some(Ok(_)) => continue,
                };
                for action in channel.receive(frame) {
                    match action {
                        Action::Send(f) => sink.send(to_ws(f)).await?,
                        Action::Close(code, reason) => {
                            tracing::warn!(connection_id, %reason, "relay_e2ee_closed");
                            // attachEncryptedSocket: a failed handshake closes with a fixed reason.
                            let reason = if channel.is_open() || code != 1011 || upstream.is_some() {
                                reason
                            } else {
                                "E2EE handshake failed".to_string()
                            };
                            let _ = sink.send(close_msg(code, reason)).await;
                            return Ok(());
                        }
                        Action::Open => {
                            // Node, when it is up; else this front, once the hello says who.
                            if let Some((url, secret)) = ctx.node() {
                                match proxy::Upstream::connect_relay(&url, secret, &conn, connection_id).await {
                                    Ok(up) => {
                                        upstream = Some(up);
                                    }
                                    Err(err) => tracing::info!(%err, "Node unreachable; serving the relay session here"),
                                }
                            }
                            if upstream.is_none() && front_ws_url().is_none() {
                                let _ = sink.send(close_msg(1011, "E2EE handshake failed".into())).await;
                                return Ok(());
                            }
                            if let Some(up) = upstream.as_mut() {
                                for f in pending.drain(..) {
                                    if matches!(up.send(f).await, proxy::SendOutcome::Disconnected) {
                                        return Ok(());
                                    }
                                }
                            }
                        }
                        Action::Deliver(f) => {
                            // Served here, Node or not: Node pongs any `ping` ahead of the hello's
                            // credential check, but a ping forwarded behind a refused hello races
                            // Node's close and is lost (#256). Answering here is deterministic.
                            if let Some(pong) = local_pong(channel.is_open(), &f) {
                                match channel.send(pong) {
                                    Ok(out) => sink.send(to_ws(out)).await?,
                                    Err(_) => return Ok(()),
                                }
                                continue;
                            }
                            let f = match f { Frame::Text(t) => proxy::Frame::Text(t), Frame::Binary(b) => proxy::Frame::Binary(b) };
                            if upstream.is_none() && channel.is_open() {
                                if let Some(url) = front_ws_url() {
                                    let token = hello_token(&f);
                                    upstream = Some(proxy::Upstream::connect_relay_loopback(&url, token.as_deref()).await?);
                                    pending.insert(0, f);
                                    let up = upstream.as_mut().expect("just connected");
                                    for f in pending.drain(..) {
                                        if matches!(up.send(f).await, proxy::SendOutcome::Disconnected) {
                                            return Ok(());
                                        }
                                    }
                                    continue;
                                }
                            }
                            match upstream.as_mut() {
                                Some(up) => if matches!(up.send(f).await, proxy::SendOutcome::Disconnected) {
                                    let (code, reason) = upstream_close(up).await;
                                    let _ = sink.send(close_msg(code, reason)).await;
                                    return Ok(());
                                },
                                None => pending.push(f),
                            }
                        }
                    }
                }
            }
            received = async { upstream.as_mut().unwrap().recv().await }, if upstream.is_some() => {
                match received {
                    proxy::Received::Frame(f) => {
                        let f = match f { proxy::Frame::Text(t) => Frame::Text(t), proxy::Frame::Binary(b) => Frame::Binary(b) };
                        match channel.send(f) {
                            Ok(out) => sink.send(to_ws(out)).await?,
                            Err(_) => return Ok(()),
                        }
                    }
                    proxy::Received::Closed(close) => {
                        let (code, reason) = close.unwrap_or((1000, "Normal closure".into()));
                        // Node pongs a ping sent right behind a refused hello before the
                        // socket closes; the refusal can win this select, so keep answering
                        // pings for a moment rather than dropping one already on its way.
                        let grace = tokio::time::sleep(CLOSE_PING_GRACE);
                        tokio::pin!(grace);
                        loop {
                            let frame = tokio::select! {
                                _ = &mut grace => break,
                                msg = stream.next() => match msg {
                                    Some(Ok(Message::Text(t))) => Frame::Text(t),
                                    Some(Ok(Message::Binary(b))) => Frame::Binary(b),
                                    Some(Ok(_)) => continue,
                                    _ => break,
                                },
                            };
                            for action in channel.receive(frame) {
                                if let Action::Deliver(f) = action {
                                    if let Some(pong) = local_pong(channel.is_open(), &f) {
                                        if let Ok(out) = channel.send(pong) {
                                            let _ = sink.send(to_ws(out)).await;
                                        }
                                    }
                                }
                            }
                        }
                        let _ = sink.send(close_msg(code, reason)).await;
                        return Ok(());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(endpoint: &str, tls: bool) -> RelayConfig {
        RelayConfig {
            endpoint: endpoint.into(),
            use_tls: tls,
            server_id: "srv_a b".into(),
        }
    }

    #[test]
    fn builds_relay_urls_like_url_search_params() {
        assert_eq!(
            relay_ws_url(&cfg("Relay.Example.com:443", true), None).unwrap(),
            "wss://relay.example.com/ws?serverId=srv_a+b&role=server&v=2"
        );
        assert_eq!(
            relay_ws_url(&cfg("127.0.0.1:8787", false), Some("c/1")).unwrap(),
            "ws://127.0.0.1:8787/ws?serverId=srv_a+b&role=server&v=2&connectionId=c%2F1"
        );
        assert_eq!(
            relay_ws_url(&cfg("[::1]:80", false), None).unwrap(),
            "ws://[::1]/ws?serverId=srv_a+b&role=server&v=2"
        );
        assert!(relay_ws_url(&cfg("nohost", true), None).is_none());
    }

    #[test]
    fn parses_control_messages_like_node() {
        assert_eq!(parse_control(r#"{"type":"ping"}"#), Some(Control::Ping));
    }

    #[test]
    fn transport_ping_is_answered_here_once_the_session_is_open() {
        let ping = Frame::Text(r#"{"type":"ping"}"#.into());
        match local_pong(true, &ping) {
            Some(Frame::Text(t)) => assert_eq!(
                serde_json::from_str::<Value>(&t).unwrap(),
                json!({ "type": "pong" })
            ),
            other => panic!("expected a pong, got {other:?}"),
        }
        assert!(local_pong(false, &ping).is_none());
        assert!(local_pong(
            true,
            &Frame::Text(r#"{"type":"hello","clientId":"ping"}"#.into())
        )
        .is_none());
        assert!(local_pong(true, &Frame::Binary(b"{\"type\":\"ping\"}".to_vec())).is_none());
        assert_eq!(
            parse_control(r#"{"type":"sync","connectionIds":["a"," ",3,"b"]}"#),
            Some(Control::Sync(vec!["a".into(), "b".into()]))
        );
        assert_eq!(
            parse_control(r#"{"type":"connected","connectionId":" x "}"#),
            Some(Control::Connected("x".into()))
        );
        assert_eq!(
            parse_control(r#"{"type":"connected","connectionId":"  "}"#),
            None
        );
        assert_eq!(
            parse_control(
                r#"{"type":"http_request","id":"1","method":"GET","path":"x","baseUrl":"b"}"#
            ),
            None
        );
        let Some(Control::HttpRequest(r)) = parse_control(
            r#"{"type":"http_request","id":"1","method":"GET","path":"/mcp","baseUrl":"https://r/d/s","headers":{"Accept":"a","X":1}}"#,
        ) else {
            panic!()
        };
        assert_eq!(r["headers"], json!({ "accept": "a" }));
        assert_eq!(r["bodyBase64"], Value::Null);
        assert_eq!(parse_control("nope"), None);
    }

    #[test]
    fn loads_the_node_keypair_file() {
        let dir = std::env::temp_dir().join(format!("frogg-relay-kp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let pair = crypto::generate_key_pair();
        let body = json!({
            "v": 2,
            "publicKeyB64": crypto::export_key(&pair.public_key),
            "secretKeyB64": crypto::export_key(&pair.secret_key),
        });
        std::fs::write(dir.join("daemon-keypair.json"), body.to_string()).unwrap();
        assert_eq!(load_key_pair(&dir).unwrap().public_key, pair.public_key);
        std::fs::write(dir.join("daemon-keypair.json"), r#"{"v":1}"#).unwrap();
        assert!(load_key_pair(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
