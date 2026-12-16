//! The service proxy's request half (`proxyHttpRequest`/`proxyUpgradeRequest` in
//! `service-proxy.ts`): a registered service host goes to its loopback port with the
//! authority forwarded, upgrades (a dev server's HMR socket) spliced through.

use std::sync::OnceLock;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode, Uri};
use http_body_util::BodyExt;
use hyper_util::client::legacy::{connect::HttpConnector, Client};
use hyper_util::rt::TokioExecutor;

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

pub async fn forward(
    mut request: Request<Body>,
    port: u16,
    client_ip: &str,
    protocol: &str,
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
    match client().request(request).await {
        Ok(mut response) => {
            if response.status() == StatusCode::SWITCHING_PROTOCOLS {
                if let Some(client_upgrade) = client_upgrade {
                    let upstream = hyper::upgrade::on(&mut response);
                    tokio::spawn(splice(client_upgrade, upstream));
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

async fn splice(client: hyper::upgrade::OnUpgrade, upstream: hyper::upgrade::OnUpgrade) {
    let (Ok(client), Ok(upstream)) = (client.await, upstream.await) else {
        return;
    };
    let mut client = hyper_util::rt::TokioIo::new(client);
    let mut upstream = hyper_util::rt::TokioIo::new(upstream);
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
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
        let response = forward(request, port, "10.0.0.2", "http").await;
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
            forward(request, closed, "1.1.1.1", "http").await.status(),
            StatusCode::BAD_GATEWAY
        );
    }
}
