//! Push notifications, ported from `packages/server/src/server/push/push-service.ts` and
//! `agent-attention-policy.ts`, behind `FROGG_RS_NATIVE_PUSH=1`.
//!
//! The front sends Expo pushes: batching (100 per request), ticket handling and revocation of
//! tokens Expo rejects. Node keeps the decision, since client presence lives in its sessions,
//! and the token store (single writer); it queues each delivery at `/internal/front/push`,
//! which this module long-polls. The attention policy is ported here for the native agent hub.

pub mod policy;

use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{json, Value};

use crate::http_proxy::{HttpProxy, FRONT_SECRET_HEADER};
use crate::supervisor::UpstreamUrl;

const EXPO_PUSH_URL: &str = "https://exp.host/--/api/v2/push/send";
const MAX_BATCH_SIZE: usize = 100;
const EXPO_TIMEOUT: Duration = Duration::from_secs(30);

pub fn enabled() -> bool {
    std::env::var("FROGG_RS_NATIVE_PUSH").is_ok_and(|v| v == "1")
}

/// Test hook shared with push-service.ts: a local stand-in for Expo. Never set in production.
fn expo_url() -> String {
    std::env::var("FROGG_EXPO_PUSH_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| EXPO_PUSH_URL.to_string())
}

/// `sendPush` messages: one per token, in order.
pub fn expo_messages(tokens: &[String], payload: &Value) -> Vec<Value> {
    tokens
        .iter()
        .map(|token| {
            let mut message = serde_json::Map::new();
            message.insert("to".into(), json!(token));
            message.insert(
                "title".into(),
                payload.get("title").cloned().unwrap_or(Value::Null),
            );
            message.insert(
                "body".into(),
                payload.get("body").cloned().unwrap_or(Value::Null),
            );
            // JSON.stringify drops an undefined `data`.
            if let Some(data) = payload.get("data").filter(|d| !d.is_null()) {
                message.insert("data".into(), data.clone());
            }
            message.insert("sound".into(), json!("default"));
            Value::Object(message)
        })
        .collect()
}

/// `handleTickets`: the tokens to revoke for this batch.
pub fn revoked_tokens(messages: &[Value], tickets: &[Value]) -> Vec<String> {
    tickets
        .iter()
        .zip(messages)
        .filter(|(ticket, _)| ticket.get("status").and_then(Value::as_str) == Some("error"))
        .filter_map(|(ticket, message)| {
            let error = ticket.pointer("/details/error").and_then(Value::as_str);
            let token = message.get("to").and_then(|v| v.as_str()).unwrap_or("");
            let detail = ticket.get("message").and_then(|v| v.as_str()).unwrap_or("");
            tracing::error!(token, detail, "Push failed for token");
            matches!(
                error,
                Some("DeviceNotRegistered") | Some("InvalidCredentials")
            )
            .then(|| message.get("to").and_then(Value::as_str).map(str::to_owned))
            .flatten()
        })
        .collect()
}

async fn post_json(url: &str, body: &Value) -> Result<(u16, Vec<u8>), String> {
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
    let req = hyper::Request::post(uri)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .map_err(|e| e.to_string())?;
    let work = async {
        let res = client.request(req).await.map_err(|e| e.to_string())?;
        let status = res.status().as_u16();
        let bytes = res
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes();
        Ok((status, bytes.to_vec()))
    };
    tokio::time::timeout(EXPO_TIMEOUT, work)
        .await
        .map_err(|_| "timeout".to_string())?
}

/// `sendPush`: every batch in parallel; returns the tokens Expo rejected.
pub async fn send_push(url: &str, tokens: &[String], payload: &Value) -> Vec<String> {
    if tokens.is_empty() {
        return Vec::new();
    }
    let messages = expo_messages(tokens, payload);
    let batches = messages.chunks(MAX_BATCH_SIZE).map(|batch| async move {
        match post_json(url, &Value::Array(batch.to_vec())).await {
            Ok((status, body)) if (200..300).contains(&status) => {
                let tickets = serde_json::from_slice::<Value>(&body)
                    .ok()
                    .and_then(|v| v.get("data").and_then(Value::as_array).cloned())
                    .unwrap_or_default();
                revoked_tokens(batch, &tickets)
            }
            Ok((status, _)) => {
                tracing::error!(status, "Expo push API error");
                Vec::new()
            }
            Err(err) => {
                tracing::error!(%err, "Failed to send push notifications");
                Vec::new()
            }
        }
    });
    futures_util::future::join_all(batches)
        .await
        .into_iter()
        .flatten()
        .collect()
}

pub struct PushCtx {
    pub secret: String,
    pub upstream: UpstreamUrl,
    pub proxy: HttpProxy,
}

/// Drains Node's push outbox for as long as the process runs.
pub fn spawn(ctx: Arc<PushCtx>) {
    tokio::spawn(async move {
        let mut after: i64 = 0;
        let mut worker: Option<String> = None;
        loop {
            let Some(url) = ctx.upstream.borrow().clone() else {
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            };
            // A new worker numbers its outbox from one again.
            if worker.as_deref() != Some(url.as_str()) {
                after = 0;
                worker = Some(url.clone());
            }
            let header = (FRONT_SECRET_HEADER, ctx.secret.as_str());
            let Some(body) = ctx
                .proxy
                .get_json(&url, &format!("/internal/front/push?after={after}"), header)
                .await
            else {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            let deliveries = body
                .get("deliveries")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if deliveries.iter().any(|d| {
                d.get("seq")
                    .and_then(Value::as_i64)
                    .is_some_and(|s| s < after)
            }) {
                // The worker restarted behind the same address.
                after = 0;
            }
            let expo = expo_url();
            for delivery in deliveries {
                let seq = delivery.get("seq").and_then(Value::as_i64).unwrap_or(after);
                after = after.max(seq);
                let tokens: Vec<String> = delivery
                    .get("tokens")
                    .and_then(Value::as_array)
                    .map(|t| {
                        t.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let payload = delivery.get("payload").cloned().unwrap_or(Value::Null);
                let ctx = ctx.clone();
                let expo = expo.clone();
                let url = url.clone();
                tokio::spawn(async move {
                    let revoked = send_push(&expo, &tokens, &payload).await;
                    if !revoked.is_empty() {
                        let header = (FRONT_SECRET_HEADER, ctx.secret.as_str());
                        let _ = ctx
                            .proxy
                            .post_json(
                                &url,
                                "/internal/front/push-revoke",
                                header,
                                &json!({ "tokens": revoked }),
                            )
                            .await;
                    }
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_expo_messages_like_node() {
        let msgs = expo_messages(
            &["a".into(), "b".into()],
            &json!({ "title": "T", "body": "B" }),
        );
        assert_eq!(
            Value::Array(msgs).to_string(),
            r#"[{"to":"a","title":"T","body":"B","sound":"default"},{"to":"b","title":"T","body":"B","sound":"default"}]"#
        );
        let with_data = expo_messages(
            &["a".into()],
            &json!({ "title": "T", "body": "B", "data": { "k": 1 } }),
        );
        assert_eq!(with_data[0]["data"], json!({ "k": 1 }));
    }

    #[test]
    fn revokes_only_unregistered_or_bad_credentials() {
        let msgs = expo_messages(
            &["a".into(), "b".into(), "c".into()],
            &json!({ "title": "", "body": "" }),
        );
        let tickets = [
            json!({ "status": "ok", "id": "1" }),
            json!({ "status": "error", "details": { "error": "DeviceNotRegistered" } }),
            json!({ "status": "error", "details": { "error": "MessageRateExceeded" } }),
        ];
        assert_eq!(revoked_tokens(&msgs, &tickets), vec!["b".to_string()]);
    }
}
