//! `fetchProviderApi`: one HTTPS request with a 15 s timeout; a 429 becomes
//! `FetchError::RateLimited` carrying Retry-After.

use super::FetchError;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(15);

pub struct Response {
    pub status: u16,
    pub body: String,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

pub async fn get(url: &str, headers: &[(&str, String)]) -> Result<Response, FetchError> {
    send("GET", url, headers, None).await
}

pub async fn send(
    method: &str,
    url: &str,
    headers: &[(&str, String)],
    body: Option<String>,
) -> Result<Response, FetchError> {
    let failed = |m: String| FetchError::Failed(m);
    let uri: hyper::Uri = url
        .parse()
        .map_err(|_| failed(format!("Invalid URL: {url}")))?;
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = hyper_rustls::HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(provider)
        .map_err(|e| failed(e.to_string()))?
        .https_or_http()
        .enable_http1()
        .build();
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build(tls);
    let mut req = hyper::Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let req = req
        .body(Full::new(Bytes::from(body.unwrap_or_default())))
        .map_err(|e| failed(e.to_string()))?;
    let work = async {
        let res = client
            .request(req)
            .await
            .map_err(|_| failed("fetch failed".into()))?;
        let status = res.status().as_u16();
        let retry_after = res
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if status == 429 {
            return Err(FetchError::RateLimited(parse_retry_after_ms(
                retry_after.as_deref(),
                crate::push::time::now_ms(),
            )));
        }
        let bytes = res
            .into_body()
            .collect()
            .await
            .map_err(|_| failed("fetch failed".into()))?
            .to_bytes();
        Ok(Response {
            status,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        })
    };
    tokio::time::timeout(TIMEOUT, work)
        .await
        .map_err(|_| failed("The operation was aborted due to timeout".into()))?
}

/// `parseRetryAfterMs`: delta-seconds or an HTTP date.
pub fn parse_retry_after_ms(value: Option<&str>, now_ms: i64) -> Option<u64> {
    let v = value?.trim();
    if v.is_empty() {
        return None;
    }
    if let Some(s) = super::js_number(v) {
        return Some((s * 1000.0).max(0.0) as u64);
    }
    let date = parse_http_date_ms(v)?;
    Some((date - now_ms).max(0) as u64)
}

/// IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`), the form Retry-After dates take.
fn parse_http_date_ms(v: &str) -> Option<i64> {
    let parts: Vec<&str> = v.split_whitespace().collect();
    if parts.len() != 6 {
        return None;
    }
    let day: u32 = parts[1].parse().ok()?;
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(parts[2]))?
        + 1;
    let year: u32 = parts[3].parse().ok()?;
    crate::push::time::parse_iso_ms(&format!("{year:04}-{month:02}-{day:02}T{}Z", parts[4]))
}
