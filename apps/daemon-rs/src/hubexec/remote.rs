//! `relationship-remote.ts`: the Hub's enrollment, permission and revocation
//! endpoints over HTTP(S), and the daemon's outbound WebSocket to the Hub.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub type HubStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct Enrollment {
    pub daemon_id: String,
    pub idempotency_key: String,
    pub hub_origin: String,
    pub token: String,
    pub hostname: String,
    pub server_id: String,
    pub daemon_public_key: String,
    pub credential_verifier: String,
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnrollmentResult {
    pub daemon_id: String,
    pub permissions: Vec<String>,
    pub web_socket_url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EnrollError {
    /// 401/403 (`HubEnrollmentRejectedError`): the pending enrollment is dropped.
    Rejected(u16),
    Other(String),
}

impl std::fmt::Display for EnrollError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EnrollError::Rejected(code) => write!(f, "Hub enrollment failed ({code})"),
            EnrollError::Other(message) => f.write_str(message),
        }
    }
}

/// How an outbound socket attempt ended before it opened (`HubSocketEvents`).
#[derive(Debug)]
pub enum OpenError {
    Rejected(u16),
    Closed(u16),
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct SocketCredentials {
    pub daemon_id: String,
    pub web_socket_url: String,
    pub credential: String,
}

/// `HubRelationshipRemote`.
pub trait Remote: Send + Sync {
    fn enroll(&self, input: Enrollment) -> BoxFuture<Result<EnrollmentResult, EnrollError>>;
    fn update_permissions(
        &self,
        daemon_id: String,
        hub_origin: String,
        credential: String,
        permissions: Vec<String>,
    ) -> BoxFuture<Result<Vec<String>, String>>;
    fn revoke(
        &self,
        daemon_id: String,
        hub_origin: String,
        credential: String,
    ) -> BoxFuture<Result<(), String>>;
    /// Opens the socket; `true` with the stream when the Hub speaks session v1.
    fn open_socket(
        &self,
        input: SocketCredentials,
    ) -> BoxFuture<Result<(HubStream, bool), OpenError>>;
}

/// `DirectHubRelationshipRemote`.
pub struct DirectRemote;

fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

async fn request(
    method: hyper::Method,
    url: &str,
    bearer: &str,
    body: Option<Value>,
) -> Result<(u16, Vec<u8>), String> {
    let uri: hyper::Uri = url.parse().map_err(|_| format!("Invalid URL: {url}"))?;
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = hyper_rustls::HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(provider)
        .map_err(|e| e.to_string())?
        .https_or_http()
        .enable_http1()
        .build();
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build(tls);
    let mut req = hyper::Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {bearer}"));
    let payload = match body {
        Some(body) => {
            req = req.header("content-type", "application/json");
            Bytes::from(body.to_string())
        }
        None => Bytes::new(),
    };
    let req = req.body(Full::new(payload)).map_err(|e| e.to_string())?;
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
        Ok((status, body))
    };
    tokio::time::timeout(REQUEST_TIMEOUT, work)
        .await
        .map_err(|_| "Hub request timed out".to_string())?
}

fn ok(status: u16) -> bool {
    (200..300).contains(&status)
}

fn string_list(value: Option<&Value>) -> Option<Vec<String>> {
    value?
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// `EnrollmentResultSchema` plus the origin check.
pub fn parse_enrollment(hub_origin: &str, body: &[u8]) -> Result<EnrollmentResult, String> {
    let value: Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    let daemon_id = value
        .get("daemonId")
        .and_then(Value::as_str)
        .ok_or("Invalid Hub enrollment response")?;
    let permissions =
        string_list(value.get("permissions")).ok_or("Invalid Hub enrollment response")?;
    let url = value
        .get("webSocketUrl")
        .and_then(Value::as_str)
        .ok_or("Invalid Hub enrollment response")?;
    super::record::check_web_socket_url(hub_origin, url)?;
    Ok(EnrollmentResult {
        daemon_id: daemon_id.to_string(),
        permissions,
        web_socket_url: url.to_string(),
    })
}

impl Remote for DirectRemote {
    fn enroll(&self, input: Enrollment) -> BoxFuture<Result<EnrollmentResult, EnrollError>> {
        Box::pin(async move {
            let body = json!({
                "daemonId": input.daemon_id,
                "idempotencyKey": input.idempotency_key,
                "hostname": input.hostname,
                "serverId": input.server_id,
                "daemonPublicKey": input.daemon_public_key,
                "credentialVerifier": input.credential_verifier,
                "permissions": input.permissions,
            });
            let url = format!("{}/api/daemons/enroll", input.hub_origin);
            let (status, body) = request(hyper::Method::POST, &url, &input.token, Some(body))
                .await
                .map_err(EnrollError::Other)?;
            if !ok(status) {
                if status == 401 || status == 403 {
                    return Err(EnrollError::Rejected(status));
                }
                return Err(EnrollError::Other(format!(
                    "Hub enrollment failed ({status})"
                )));
            }
            parse_enrollment(&input.hub_origin, &body).map_err(EnrollError::Other)
        })
    }

    fn update_permissions(
        &self,
        daemon_id: String,
        hub_origin: String,
        credential: String,
        permissions: Vec<String>,
    ) -> BoxFuture<Result<Vec<String>, String>> {
        Box::pin(async move {
            let url = format!("{hub_origin}/api/daemons/{}", encode(&daemon_id));
            let body = json!({ "permissions": permissions });
            let (status, body) =
                request(hyper::Method::PATCH, &url, &credential, Some(body)).await?;
            if !ok(status) {
                return Err(format!("Hub permission update failed ({status})"));
            }
            let value: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
            string_list(value.get("permissions"))
                .ok_or_else(|| "Invalid Hub permission response".to_string())
        })
    }

    fn revoke(
        &self,
        daemon_id: String,
        hub_origin: String,
        credential: String,
    ) -> BoxFuture<Result<(), String>> {
        Box::pin(async move {
            let url = format!("{hub_origin}/api/daemons/{}", encode(&daemon_id));
            let (status, _) = request(hyper::Method::DELETE, &url, &credential, None).await?;
            if !ok(status) && ![401, 403, 404].contains(&status) {
                return Err(format!("Hub revocation failed ({status})"));
            }
            Ok(())
        })
    }

    fn open_socket(
        &self,
        input: SocketCredentials,
    ) -> BoxFuture<Result<(HubStream, bool), OpenError>> {
        Box::pin(async move {
            use tokio_tungstenite::tungstenite::client::IntoClientRequest;
            use tokio_tungstenite::tungstenite::Error;
            let mut request = input
                .web_socket_url
                .as_str()
                .into_client_request()
                .map_err(|e| OpenError::Failed(e.to_string()))?;
            let headers = request.headers_mut();
            let header = |v: String| {
                v.parse::<hyper::header::HeaderValue>()
                    .map_err(|e| OpenError::Failed(e.to_string()))
            };
            headers.insert(
                "authorization",
                header(format!("Bearer {}", input.credential))?,
            );
            headers.insert("x-frogg-daemon-id", header(input.daemon_id.clone())?);
            headers.insert("x-frogg-session-protocol", header("1".into())?);
            let connect = tokio_tungstenite::connect_async_with_config(request, None, false);
            match tokio::time::timeout(REQUEST_TIMEOUT, connect).await {
                Err(_) => Err(OpenError::Failed("Opening handshake has timed out".into())),
                Ok(Ok((stream, response))) => {
                    let v1 = response
                        .headers()
                        .get("x-frogg-session-protocol")
                        .is_some_and(|v| v == "1");
                    Ok((stream, v1))
                }
                Ok(Err(Error::Http(response))) => {
                    let status = response.status().as_u16();
                    if status == 401 || status == 403 {
                        Err(OpenError::Rejected(status))
                    } else {
                        Err(OpenError::Closed(1006))
                    }
                }
                Ok(Err(error)) => Err(OpenError::Failed(error.to_string())),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrollment_response_is_checked_against_the_origin() {
        let body =
            br#"{"daemonId":"d","permissions":["hub.execute"],"webSocketUrl":"ws://h:1/ws"}"#;
        let parsed = parse_enrollment("http://h:1", body).unwrap();
        assert_eq!(parsed.web_socket_url, "ws://h:1/ws");
        assert!(parse_enrollment("https://h:1", body).is_err());
        assert!(parse_enrollment("http://h:1", br#"{"daemonId":"d"}"#).is_err());
    }

    #[test]
    fn daemon_ids_are_uri_component_encoded() {
        assert_eq!(encode("a b/c"), "a%20b%2Fc");
    }
}
