//! Phase 6 host services: opt-in usage statistics (`usage_stats.rs`), the machine's Tailscale
//! node (`tailscale.rs`) and `server_info`. `FROGG_RS_NATIVE_HOST` moves the usage reporter here.
//! With a worker, Node builds `server_info` and the front patches host facts on
//! (`server_info.rs`); without one, `hello.rs` answers the handshake and builds it here.
//! What uses the machine, and advice about it: `usage/`.

#![allow(dead_code)]

pub mod hello;
pub mod security;
pub mod server_info;
pub mod tailscale;
pub mod usage;
pub mod usage_stats;

pub fn enabled() -> bool {
    matches!(
        std::env::var("FROGG_RS_NATIVE_HOST").as_deref(),
        Ok("1") | Ok("true")
    )
}

/// POSTs JSON over HTTP(S) with a timeout; returns the status.
pub async fn post_json(
    url: &str,
    body: &serde_json::Value,
    timeout: std::time::Duration,
) -> Result<u16, String> {
    use http_body_util::{BodyExt, Full};
    use hyper::body::Bytes;
    use hyper_util::client::legacy::Client;
    use hyper_util::rt::TokioExecutor;
    let uri: hyper::Uri = url.parse().map_err(|_| format!("Invalid URL: {url}"))?;
    #[allow(deprecated)]
    let tls = hyper_rustls::HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(rustls::crypto::ring::default_provider())
        .map_err(|e| e.to_string())?
        .https_or_http()
        .enable_http1()
        .build();
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build(tls);
    let req = hyper::Request::post(uri)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .map_err(|e| e.to_string())?;
    let work = async {
        let res = client.request(req).await.map_err(|e| e.to_string())?;
        let status = res.status().as_u16();
        let _ = res.into_body().collect().await;
        Ok(status)
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| "timeout".to_string())?
}
