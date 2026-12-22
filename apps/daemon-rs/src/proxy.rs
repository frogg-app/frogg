//! Strangler-fig fallback: forward session messages we do not implement natively
//! to the Node daemon over its own WS endpoint, and pump its replies back.
//!
//! One upstream connection per downstream client, so per-connection state in the
//! Node daemon (session identity, subscriptions) keeps working unchanged.

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// Marks a forwarded browser connection; `BROWSER_VIA_FRONT_HEADER` in Node's websocket-server.ts.
pub const BROWSER_HEADER: &str = "x-frogg-browser";
/// `FRONT_RELAY_CONN_HEADER` in front-channel.ts.
pub const RELAY_CONN_HEADER: &str = "x-frogg-front-relay-conn";

/// A frame moving between the client and the Node daemon. Binary frames carry
/// terminal I/O and file transfers and must be relayed intact.
#[derive(Debug)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
}

/// The upstream socket, owned by the client's connection loop. No pump tasks or channels sit
/// between the two sockets: each forwarded frame is one write, and each reply one read, on the
/// task that already holds the client socket. A task hop costs a cross-thread wake-up per frame,
/// which is most of what a forwarded RPC would otherwise add.
pub struct Upstream {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    tap: Option<Tap>,
}

/// Env var naming a directory for the parity tap (docs/plans/rust-daemon-full-port.md, Phase 0).
/// When set, every forwarded text frame is appended to `<dir>/<session>.jsonl` as
/// `{"seq":n,"dir":"c2s"|"s2c","t":ms,"frame":<json or string>}`, so a replayer can drive a
/// Rust build with the client frames and diff its answers against the Node ones. Off unless
/// set; never enable it against a production daemon, it records message bodies verbatim.
pub const RECORD_DIR_ENV: &str = "FROGG_RS_RECORD_DIR";

/// One JSONL file per upstream connection, which is one client session.
pub struct Tap {
    file: std::io::BufWriter<std::fs::File>,
    seq: u64,
    started: std::time::Instant,
}

impl Tap {
    fn from_env() -> Option<Self> {
        let dir = std::env::var_os(RECORD_DIR_ENV).filter(|v| !v.is_empty())?;
        Self::open(std::path::Path::new(&dir))
            .map_err(|err| tracing::warn!(%err, "parity tap disabled"))
            .ok()
    }

    pub fn open(dir: &std::path::Path) -> std::io::Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        std::fs::create_dir_all(dir)?;
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let name = format!("session-{stamp}-{}-{n}.jsonl", std::process::id());
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(name))?;
        Ok(Self {
            file: std::io::BufWriter::new(file),
            seq: 0,
            started: std::time::Instant::now(),
        })
    }

    /// Text frames only: binary frames are terminal bytes and file chunks, which the replayer
    /// does not diff.
    pub fn record(&mut self, dir: &str, text: &str) {
        use std::io::Write;
        let frame = serde_json::from_str::<serde_json::Value>(text)
            .unwrap_or_else(|_| serde_json::Value::String(text.to_owned()));
        let line = serde_json::json!({
            "seq": self.seq,
            "dir": dir,
            "t": self.started.elapsed().as_millis() as u64,
            "frame": frame,
        });
        self.seq += 1;
        let ok = serde_json::to_writer(&mut self.file, &line).is_ok()
            && self.file.write_all(b"\n").is_ok()
            && self.file.flush().is_ok();
        if !ok {
            tracing::warn!("parity tap write failed");
        }
    }
}

/// Distinguishes "we have no upstream configured" from "the upstream we had has
/// gone away", which the connection loop must treat differently.
#[derive(Debug, PartialEq)]
pub enum SendOutcome {
    Delivered,
    /// The upstream connection is gone. The client should be disconnected so it
    /// reconnects rather than talking into a void.
    Disconnected,
}

/// `FRONT_HUB_*_HEADER` in front-channel.ts: the Hub session's relationship.
pub const HUB_DAEMON_HEADER: &str = "x-frogg-front-hub-daemon";
pub const HUB_PRINCIPAL_HEADER: &str = "x-frogg-front-hub-principal";
pub const HUB_PERMISSIONS_HEADER: &str = "x-frogg-front-hub-permissions";
pub const HUB_LEGACY_HEADER: &str = "x-frogg-front-hub-legacy";

/// The relationship a Hub session's upstream acts for.
pub struct HubSession<'a> {
    pub daemon_id: &'a str,
    pub principal_id: &'a str,
    pub permissions: &'a [String],
    pub legacy: bool,
}

/// Marks a relay session the front dialled into itself; it can only withdraw trust.
pub const RELAY_SESSION_HEADER: &str = "x-frogg-relay-session";

/// The one-time ticket of a Hub session the front dialled into itself.
pub const HUB_TICKET_HEADER: &str = "x-frogg-hub-ticket";

impl Upstream {
    /// Dials the Node daemon.
    ///
    /// `bearer` is the credential the client authenticated with, forwarded so the
    /// Node daemon resolves the same device and role rather than treating this
    /// loopback connection as trusted. `client_ip` travels as X-Forwarded-For,
    /// which Node honours when this front is one of its trusted proxies. `browser`
    /// (the client sent an `Origin`) travels as `x-frogg-browser`, so Node never
    /// takes a browser behind this front for a trusted local bridge; the header
    /// can only withdraw trust, so a caller setting it gains nothing.
    pub async fn connect(
        url: &str,
        bearer: Option<&str>,
        client: &crate::netclass::ClientAddr,
        browser: bool,
        front: Option<(&str, crate::auth::Via, &str)>,
    ) -> Result<Self> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = url
            .into_client_request()
            .with_context(|| format!("building upstream request for {url}"))?;
        let headers = request.headers_mut();
        // Node never treats a forwarded loopback address as loopback (the header is
        // caller-controlled), so a loopback client is sent as what it is: a loopback
        // connection from this front. Anyone else travels as X-Forwarded-For.
        if client.needs_forwarded_header() {
            headers.insert("x-forwarded-for", client.ip.parse()?);
        }
        if browser {
            headers.insert(BROWSER_HEADER, "1".parse()?);
        }
        // The session channel: Node takes this front's authentication as final
        // (`front-channel.ts`) instead of checking the bearer again.
        // The connection id lets the front run requests in this session's context
        // later (`live::session_request`).
        if let Some((secret, via, conn)) = front {
            headers.insert(crate::http_proxy::FRONT_SECRET_HEADER, secret.parse()?);
            headers.insert(
                crate::http_proxy::FRONT_VIA_HEADER,
                via.as_header().parse()?,
            );
            headers.insert(crate::http_proxy::FRONT_CONN_HEADER, conn.parse()?);
        }
        if let Some(token) = bearer {
            headers.insert(
                "sec-websocket-protocol",
                format!("frogg.bearer.{token}").parse()?,
            );
        }
        // The Node daemon is a trusted loopback peer and sends whole snapshots (a big
        // timeline or diff runs past tungstenite's 16 MiB frame default), so its frames
        // are not size-capped here.
        let mut config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
        config.max_message_size = None;
        config.max_frame_size = None;
        let stream = dial_bounded(request, config)
            .await
            .with_context(|| format!("dialing upstream daemon at {url}"))?;
        Ok(Self {
            stream,
            tap: Tap::from_env(),
        })
    }

    /// Dials this front's own `/ws` for a relay session it decrypted while Node is away
    /// (`FROGG_RS_NATIVE_RELAY`). [`RELAY_SESSION_HEADER`] makes the front admit it as a remote
    /// client: the hello's credential decides its role, never loopback trust.
    pub async fn connect_relay_loopback(url: &str, bearer: Option<&str>) -> Result<Self> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = url
            .into_client_request()
            .with_context(|| format!("building relay loopback request for {url}"))?;
        let headers = request.headers_mut();
        headers.insert(RELAY_SESSION_HEADER, "1".parse()?);
        if let Some(token) = bearer {
            headers.insert(
                "sec-websocket-protocol",
                format!("frogg.bearer.{token}").parse()?,
            );
        }
        let mut config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
        config.max_message_size = None;
        config.max_frame_size = None;
        let stream = dial_bounded(request, config)
            .await
            .with_context(|| format!("dialing the front at {url}"))?;
        Ok(Self { stream, tap: None })
    }

    /// Dials the Node daemon for a relay session this front decrypted (`FROGG_RS_NATIVE_RELAY`).
    /// Node attaches it as an external relay socket (`resolveFrontRelayConnection` in
    /// front-channel.ts), so the device credential in the hello decides its role, as it does
    /// for Node's own relay transport.
    pub async fn connect_relay(
        url: &str,
        secret: &str,
        conn: &str,
        relay_conn: &str,
    ) -> Result<Self> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = url
            .into_client_request()
            .with_context(|| format!("building upstream request for {url}"))?;
        let headers = request.headers_mut();
        headers.insert(crate::http_proxy::FRONT_SECRET_HEADER, secret.parse()?);
        headers.insert(crate::http_proxy::FRONT_VIA_HEADER, "relay".parse()?);
        headers.insert(crate::http_proxy::FRONT_CONN_HEADER, conn.parse()?);
        headers.insert(RELAY_CONN_HEADER, relay_conn.parse()?);
        let mut config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
        config.max_message_size = None;
        config.max_frame_size = None;
        let (stream, _) = tokio_tungstenite::connect_async_with_config(request, Some(config), true)
            .await
            .with_context(|| format!("dialing upstream daemon at {url}"))?;
        Ok(Self {
            stream,
            tap: Tap::from_env(),
        })
    }

    /// Dials the Node daemon for the Hub session this front opened (`hubexec`): Node attaches
    /// it as the Hub's external socket (`resolveFrontHubConnection` in front-channel.ts), with
    /// the relationship's principal and permissions, and makes the hello itself for a Hub on
    /// the legacy wire.
    pub async fn connect_hub(
        url: &str,
        secret: &str,
        conn: &str,
        hub: &HubSession<'_>,
    ) -> Result<Self> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = url
            .into_client_request()
            .with_context(|| format!("building upstream request for {url}"))?;
        let headers = request.headers_mut();
        headers.insert(crate::http_proxy::FRONT_SECRET_HEADER, secret.parse()?);
        headers.insert(crate::http_proxy::FRONT_VIA_HEADER, "hub".parse()?);
        headers.insert(crate::http_proxy::FRONT_CONN_HEADER, conn.parse()?);
        headers.insert(HUB_DAEMON_HEADER, hub.daemon_id.parse()?);
        headers.insert(HUB_PRINCIPAL_HEADER, hub.principal_id.parse()?);
        headers.insert(HUB_PERMISSIONS_HEADER, hub.permissions.join(",").parse()?);
        if hub.legacy {
            headers.insert(HUB_LEGACY_HEADER, "1".parse()?);
        }
        let mut config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
        config.max_message_size = None;
        config.max_frame_size = None;
        let (stream, _) = tokio_tungstenite::connect_async_with_config(request, Some(config), true)
            .await
            .with_context(|| format!("dialing upstream daemon at {url}"))?;
        Ok(Self { stream, tap: None })
    }

    /// Dials this front's own `/ws` for the Hub session it opened, when no Node runs. The
    /// one-time `ticket` (`hubexec::link::redeem`) admits it with the relationship's grant.
    pub async fn connect_hub_loopback(url: &str, ticket: &str) -> Result<Self> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = url
            .into_client_request()
            .with_context(|| format!("building Hub loopback request for {url}"))?;
        request
            .headers_mut()
            .insert(HUB_TICKET_HEADER, ticket.parse()?);
        let mut config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
        config.max_message_size = None;
        config.max_frame_size = None;
        let stream = dial_bounded(request, config)
            .await
            .with_context(|| format!("dialing the front at {url}"))?;
        Ok(Self { stream, tap: None })
    }

    /// Closes the socket with a code (the Hub session ending).
    pub async fn close(&mut self) {
        let _ = self.stream.close(None).await;
    }

    pub async fn send(&mut self, frame: Frame) -> SendOutcome {
        let message = match frame {
            Frame::Text(text) => {
                if let Some(tap) = self.tap.as_mut() {
                    tap.record("c2s", &text);
                }
                WsMessage::Text(text)
            }
            Frame::Binary(bytes) => WsMessage::Binary(bytes),
        };
        match self.stream.send(message).await {
            Ok(()) => SendOutcome::Delivered,
            Err(err) => {
                tracing::warn!(%err, "send to the Node daemon failed");
                SendOutcome::Disconnected
            }
        }
    }

    /// The next data frame from the Node daemon. Ping/Pong are answered by the transport
    /// itself.
    pub async fn recv(&mut self) -> Received {
        loop {
            match self.stream.next().await {
                Some(Ok(WsMessage::Text(text))) => {
                    if let Some(tap) = self.tap.as_mut() {
                        tap.record("s2c", &text);
                    }
                    return Received::Frame(Frame::Text(text));
                }
                Some(Ok(WsMessage::Binary(bytes))) => return Received::Frame(Frame::Binary(bytes)),
                Some(Ok(WsMessage::Close(frame))) => {
                    return Received::Closed(
                        frame.map(|f| (u16::from(f.code), f.reason.into_owned())),
                    )
                }
                Some(Err(err)) => {
                    tracing::warn!(%err, "read from the Node daemon failed");
                    return Received::Closed(None);
                }
                None => return Received::Closed(None),
                Some(Ok(_)) => continue,
            }
        }
    }
}

pub enum Received {
    Frame(Frame),
    /// The Node daemon closed the socket, with its close code and reason when it sent one
    /// (4401 "Password required" and the like, which clients show and classify).
    Closed(Option<(u16, String)>),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Provider accounts (#148) live in the Node daemon: the account store, the
    /// `accounts`/`defaultAccountId` snapshot fields and every `provider.account.*` RPC.
    /// This front must relay them byte for byte in both directions, never reshape them.
    #[tokio::test]
    async fn relays_provider_account_traffic_verbatim() {
        let request = r#"{"type":"session","message":{"type":"provider.account.set_active.request","requestId":"r1","provider":"claude","accountId":"work"}}"#;
        let snapshot = r#"{"type":"session","message":{"type":"providers_snapshot_update","payload":{"entries":[{"provider":"claude","status":"ready","accounts":[{"id":"default:claude","name":"default","authenticated":true},{"id":"work","name":"Work","authenticated":true,"preferences":{"model":"opus"}}],"defaultAccountId":"work"}]}}}"#;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let node = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let got = match ws.next().await.unwrap().unwrap() {
                WsMessage::Text(text) => text,
                other => panic!("unexpected frame {other:?}"),
            };
            ws.send(WsMessage::Text(snapshot.to_owned())).await.unwrap();
            got
        });

        let mut upstream = Upstream::connect(
            &format!("ws://{addr}/ws"),
            None,
            &crate::netclass::ClientAddr {
                ip: "127.0.0.1".into(),
                forwarded: false,
                peer_trusted: true,
            },
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            upstream.send(Frame::Text(request.to_owned())).await,
            SendOutcome::Delivered
        );
        match upstream.recv().await {
            Received::Frame(Frame::Text(text)) => assert_eq!(text, snapshot),
            _ => panic!("expected the snapshot text frame"),
        }
        assert_eq!(node.await.unwrap(), request);
    }

    #[test]
    fn tap_writes_one_jsonl_line_per_frame() {
        let dir = std::env::temp_dir().join(format!("frogg-tap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut tap = Tap::open(&dir).unwrap();
        tap.record(
            "c2s",
            r#"{"type":"session","message":{"type":"ping","requestId":"a"}}"#,
        );
        tap.record("s2c", "not json");
        drop(tap);
        let file = std::fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["dir"], "c2s");
        assert_eq!(lines[0]["frame"]["message"]["requestId"], "a");
        assert_eq!(lines[1]["seq"], 1);
        assert_eq!(lines[1]["frame"], "not json");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Receive buffer for the front's dial to Node. Linux autotunes loopback buffers to
/// several MiB, which would hide a slow client from Node: its `ws.bufferedAmount` must
/// grow so it can drop a terminal backlog for a snapshot. A fixed buffer keeps the
/// extra hop shallow; the connection loop stops reading Node while the client is behind.
const UPSTREAM_RECV_BUFFER: u32 = 256 * 1024;

async fn dial_bounded(
    request: tokio_tungstenite::tungstenite::handshake::client::Request,
    config: tokio_tungstenite::tungstenite::protocol::WebSocketConfig,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
    let uri = request.uri().clone();
    if uri.scheme_str() != Some("ws") {
        // TLS upstreams keep the library dial.
        let (stream, _) =
            tokio_tungstenite::connect_async_with_config(request, Some(config), true).await?;
        return Ok(stream);
    }
    let host = uri.host().context("upstream url has no host")?.to_owned();
    let host = host.as_str().trim_start_matches('[').trim_end_matches(']');
    let port = uri.port_u16().unwrap_or(80);
    let mut last = None;
    for addr in tokio::net::lookup_host((host, port)).await? {
        let socket = if addr.is_ipv4() {
            tokio::net::TcpSocket::new_v4()?
        } else {
            tokio::net::TcpSocket::new_v6()?
        };
        let _ = socket.set_recv_buffer_size(UPSTREAM_RECV_BUFFER);
        match socket.connect(addr).await {
            Ok(tcp) => {
                // Request/response frames must not wait on delayed ACKs.
                tcp.set_nodelay(true)?;
                let (stream, _) = tokio_tungstenite::client_async_with_config(
                    request,
                    tokio_tungstenite::MaybeTlsStream::Plain(tcp),
                    Some(config),
                )
                .await?;
                return Ok(stream);
            }
            Err(err) => last = Some(err),
        }
    }
    Err(last
        .map(Into::into)
        .unwrap_or_else(|| anyhow::anyhow!("no address for {host}")))
}
