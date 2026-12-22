//! The service proxy's request half (`proxyHttpRequest`/`proxyUpgradeRequest` in
//! `service-proxy.ts`): a registered service host goes to its loopback port with the
//! authority forwarded, upgrades (a dev server's HMR socket) spliced through.

use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode, Uri};
use http_body_util::BodyExt;
use hyper_util::client::legacy::{connect::HttpConnector, Client};
use hyper_util::rt::TokioExecutor;

use super::routes::HostClass;

/// `HOP_BY_HOP_HEADERS`.
const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

fn client() -> &'static Client<HttpConnector, Body> {
    static CLIENT: OnceLock<Client<HttpConnector, Body>> = OnceLock::new();
    CLIENT.get_or_init(|| Client::builder(TokioExecutor::new()).build(HttpConnector::new()))
}

fn strip_hop_by_hop(headers: &mut HeaderMap) {
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
}

/// `parseHostHeaderPort`: only a real TCP port.
fn host_port(host: &str) -> Option<&str> {
    let (_, port) = host.rsplit_once(':')?;
    let n: u32 = port
        .parse()
        .ok()
        .filter(|_| port.bytes().all(|b| b.is_ascii_digit()))?;
    (1..=65_535).contains(&n).then_some(port)
}

/// `buildForwardedHeaders`.
fn forwarded_headers(headers: &mut HeaderMap, client_ip: &str, protocol: &str) {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let mut set = |name: &'static str, value: &str| {
        if let Ok(value) = HeaderValue::from_str(value) {
            headers.insert(HeaderName::from_static(name), value);
        }
    };
    set("x-forwarded-for", client_ip);
    set("x-forwarded-host", &host);
    set("x-forwarded-proto", protocol);
    if let Some(port) = host_port(&host) {
        set("x-forwarded-port", port);
    }
}

/// `device` is the paired device that asked: its upgraded connections end when it is revoked.
pub async fn forward(
    mut request: Request<Body>,
    port: u16,
    client_ip: &str,
    protocol: &str,
    device: Option<String>,
) -> Response<Body> {
    let path = request
        .uri()
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/")
        .to_string();
    let Ok(uri) = format!("http://127.0.0.1:{port}{path}").parse::<Uri>() else {
        return status(StatusCode::BAD_GATEWAY);
    };
    *request.uri_mut() = uri;
    let upgrade = request.headers().get(header::UPGRADE).cloned();
    strip_hop_by_hop(request.headers_mut());
    forwarded_headers(
        request.headers_mut(),
        client_ip,
        if upgrade.is_some() { "http" } else { protocol },
    );
    let client_upgrade = upgrade.map(|value| {
        request
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        request.headers_mut().insert(header::UPGRADE, value);
        hyper::upgrade::on(&mut request)
    });
    // Subscribed before the upstream answers, so no revocation falls in between.
    let revoked = device
        .filter(|_| client_upgrade.is_some())
        .map(until_revoked);
    match client().request(request).await {
        Ok(mut response) => {
            if response.status() == StatusCode::SWITCHING_PROTOCOLS {
                if let Some(client_upgrade) = client_upgrade {
                    let upstream = hyper::upgrade::on(&mut response);
                    tokio::spawn(splice(client_upgrade, upstream, revoked));
                }
            } else {
                strip_hop_by_hop(response.headers_mut());
            }
            let (parts, body) = response.into_parts();
            Response::from_parts(parts, Body::new(body.map_err(axum::Error::new)))
        }
        Err(err) => {
            tracing::warn!(error = %err, port, "Service proxy: upstream unreachable");
            Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .header(header::CONTENT_TYPE, "text/plain")
                .body(Body::from("502 Bad Gateway"))
                .unwrap_or_default()
        }
    }
}

/// The separate listener (`startStandalone`), for an operator's own reverse proxy: it decides who
/// gets in and what the forwarded headers say, so nothing is checked here and nothing but a
/// registered service answers. No daemon route may be added to it.
pub fn separate_app(scripts: Arc<super::service::Scripts>) -> axum::Router {
    axum::Router::new().fallback(
        move |ConnectInfo(peer): ConnectInfo<SocketAddr>, request: Request<Body>| async move {
            let (class, https) = {
                let header = |name: &str| request.headers().get(name)?.to_str().ok();
                let proto = header("x-forwarded-proto").and_then(|v| v.split(',').next());
                let https = proto.is_some_and(|p| p.trim().eq_ignore_ascii_case("https"));
                (scripts.classify(header("host")), https)
            };
            let HostClass::Registered { port, .. } = class else {
                return not_found();
            };
            let scheme = if https { "https" } else { "http" };
            forward(request, port, &peer.ip().to_string(), scheme, None).await
        },
    )
}

/// Resolves once `device` is revoked, or once events that may have said so were missed.
fn until_revoked(device: String) -> impl std::future::Future<Output = ()> {
    let mut events = crate::device_rpc::events().subscribe();
    async move {
        while let Ok(event) = events.recv().await {
            if event == crate::device_rpc::DeviceEvent::Revoked(device.clone()) {
                break;
            }
        }
    }
}

async fn splice(
    client: hyper::upgrade::OnUpgrade,
    upstream: hyper::upgrade::OnUpgrade,
    revoked: Option<impl std::future::Future<Output = ()>>,
) {
    let (Ok(client), Ok(upstream)) = (client.await, upstream.await) else {
        return;
    };
    let mut client = hyper_util::rt::TokioIo::new(client);
    let mut upstream = hyper_util::rt::TokioIo::new(upstream);
    let copy = tokio::io::copy_bidirectional(&mut client, &mut upstream);
    match revoked {
        Some(revoked) => tokio::select! { _ = copy => {} _ = revoked => {} },
        None => drop(copy.await),
    }
}

pub fn status(code: StatusCode) -> Response<Body> {
    Response::builder()
        .status(code)
        .body(Body::empty())
        .unwrap_or_default()
}

/// `finishServiceRequest`'s miss: a service-shaped host with no route.
pub fn not_found() -> Response<Body> {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Body::from("404 Not Found"))
        .unwrap_or_default()
}

pub fn unauthorized() -> Response<Body> {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"error":"Unauthorized"}"#))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_ports_are_real_ports_only() {
        assert_eq!(host_port("web--app.localhost:6767"), Some("6767"));
        assert_eq!(host_port("web--app.localhost"), None);
        assert_eq!(host_port("a:0"), None);
        assert_eq!(host_port("a:70000"), None);
    }

    #[tokio::test]
    async fn an_upgraded_connection_ends_when_its_device_is_revoked() {
        use crate::device_rpc::{events, DeviceEvent};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // A service that upgrades and echoes.
        let service = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = service.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = service.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await.unwrap();
            let head =
                "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: echo\r\n\r\n";
            s.write_all(head.as_bytes()).await.unwrap();
            let (mut r, mut w) = s.split();
            let _ = tokio::io::copy(&mut r, &mut w).await;
        });
        let front = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = front.local_addr().unwrap();
        let app = axum::Router::new().fallback(move |request: Request<Body>| async move {
            forward(request, port, "10.0.0.2", "http", Some("crd_proxy".into())).await
        });
        tokio::spawn(async move { axum::serve(front, app).await.unwrap() });
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        c.write_all(b"GET / HTTP/1.1\r\nHost: a\r\nConnection: Upgrade\r\nUpgrade: echo\r\n\r\n")
            .await
            .unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(c.read_u8().await.unwrap());
        }
        let _ = events().send(DeviceEvent::Revoked("crd_other".into()));
        c.write_all(b"ping").await.unwrap();
        let mut echo = [0u8; 4];
        c.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"ping");
        let _ = events().send(DeviceEvent::Revoked("crd_proxy".into()));
        let end = tokio::time::timeout(std::time::Duration::from_secs(5), c.read(&mut echo)).await;
        assert!(matches!(end.expect("closed"), Ok(0) | Err(_)));
    }

    #[tokio::test]
    async fn forwards_with_the_authority_and_proxy_headers() {
        use axum::{routing::get, Router};
        let app = Router::new().route(
            "/p",
            get(|h: HeaderMap| async move {
                let g = |k: &str| {
                    h.get(k)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("-")
                        .to_string()
                };
                format!(
                    "{}|{}|{}|{}",
                    g("host"),
                    g("x-forwarded-host"),
                    g("x-forwarded-port"),
                    g("x-forwarded-for")
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let request = Request::get("/p?q=1")
            .header("host", "web--app.localhost:6767")
            .body(Body::empty())
            .unwrap();
        let response = forward(request, port, "10.0.0.2", "http", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            &body[..],
            b"web--app.localhost:6767|web--app.localhost:6767|6767|10.0.0.2"
        );
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let request = Request::get("/").body(Body::empty()).unwrap();
        assert_eq!(
            forward(request, closed, "1.1.1.1", "http", None)
                .await
                .status(),
            StatusCode::BAD_GATEWAY
        );
    }
}
