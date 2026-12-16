//! Minimal HTTP(S) GET client for the native workspace handlers (Jenkins CI
//! listing). hyper 1 + rustls with the webpki root set; no OpenSSL.

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use std::time::Duration;

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// GET `url` with `headers`, failing after `timeout` (`AbortSignal.timeout`).
/// Errors read like Node's `fetch` failures so they surface the same way.
pub async fn get(
    url: &str,
    headers: &[(&str, String)],
    timeout: Duration,
) -> Result<Response, String> {
    let uri: hyper::Uri = url.parse().map_err(|_| format!("Invalid URL: {url}"))?;
    // ring, not aws-lc-rs: no C toolchain beyond what the crate already needs.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = hyper_rustls::HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(provider)
        .map_err(|e| e.to_string())?
        .https_or_http()
        .enable_http1()
        .build();
    let client: Client<_, Empty<Bytes>> = Client::builder(TokioExecutor::new()).build(tls);
    let mut req = hyper::Request::get(uri);
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let req = req.body(Empty::new()).map_err(|e| e.to_string())?;
    let work = async {
        let res = client
            .request(req)
            .await
            .map_err(|_| "fetch failed".to_string())?;
        let status = res.status().as_u16();
        let body = res
            .into_body()
            .collect()
            .await
            .map_err(|_| "fetch failed".to_string())?
            .to_bytes()
            .to_vec();
        Ok(Response { status, body })
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| "The operation was aborted due to timeout".to_string())?
}

pub fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A tiny HTTP/1.1 server for tests: answers each request from `route(path)`
/// with `(status, body)` (`{BASE}` in a body becomes the server's own base URL) and records the request lines and headers it saw.
#[cfg(test)]
pub mod mock {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    pub type Seen = Arc<Mutex<Vec<String>>>;

    pub async fn serve(
        route: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> (String, Seen) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Seen = Arc::default();
        let route = Arc::new(route);
        let log = seen.clone();
        let own = base.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let route = route.clone();
                let log = log.clone();
                let own = own.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buf).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    log.lock().unwrap().push(head);
                    let (status, body) = route(&path);
                    let body = body.replace("{BASE}", &own);
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (base, seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_buffer_encoding() {
        assert_eq!(base64(b"u:t"), "dTp0");
        assert_eq!(base64(b"user:tok"), "dXNlcjp0b2s=");
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[tokio::test]
    async fn get_reads_status_body_and_sends_headers() {
        let (base, seen) = mock::serve(|p| {
            if p == "/ok" {
                (200, "{\"a\":1}".into())
            } else {
                (404, "nope".into())
            }
        })
        .await;
        let r = get(
            &format!("{base}/ok"),
            &[("Accept", "application/json".into())],
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert!(r.ok());
        assert_eq!(r.body, b"{\"a\":1}");
        assert!(seen.lock().unwrap()[0]
            .to_ascii_lowercase()
            .contains("accept: application/json"));
        let r = get(&format!("{base}/x"), &[], Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(r.status, 404);
    }

    #[tokio::test]
    async fn get_times_out_and_reports_unreachable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Accepts but never answers.
        tokio::spawn(async move {
            let _keep = listener.accept().await;
            tokio::time::sleep(Duration::from_secs(10)).await;
        });
        let err = get(&format!("http://{addr}/"), &[], Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(err.contains("timeout"));
        let err = get("http://127.0.0.1:1/", &[], Duration::from_secs(2))
            .await
            .unwrap_err();
        assert_eq!(err, "fetch failed");
    }
}
