//! Live worker state the front reads over its session channel
//! (`front-channel.ts` in the server): loopback HTTP to the supervised worker,
//! authenticated by the per-daemon channel secret. Used for state Node holds
//! only in memory, so the front can answer the request itself.

use serde_json::{json, Value};

use crate::http_proxy::{HttpProxy, FRONT_SECRET_HEADER};
use crate::supervisor::UpstreamUrl;

pub struct LiveCtx {
    pub secret: String,
    pub upstream: UpstreamUrl,
    pub proxy: HttpProxy,
}

impl LiveCtx {
    /// Node's CORS rule for a browser origin (`/internal/front/cors`): configured
    /// origins, public origins and the web client's own. None: the worker did not say.
    pub async fn cors_allowed(&self, origin: &str, host: Option<&str>) -> Option<bool> {
        let mut name = format!("cors?origin={}", encode_component(origin));
        if let Some(host) = host {
            name.push_str(&format!("&host={}", encode_component(host)));
        }
        self.query(&name).await?.get("allowed")?.as_bool()
    }

    /// `GET /internal/front/<name>` on the worker, as JSON. None when the worker
    /// is not up or does not answer, so the caller can fall back to forwarding.
    pub async fn query(&self, name: &str) -> Option<Value> {
        let url = self.upstream.borrow().clone()?;
        self.proxy
            .get_json(
                &url,
                &format!("/internal/front/{name}"),
                (FRONT_SECRET_HEADER, &self.secret),
            )
            .await
    }
}

/// Session reads the front answers by running them in the client's own worker
/// session over the channel (`/internal/front/session-request`): the reply is
/// computed with that session's role, client capabilities and client id, but
/// travels back on this connection rather than the worker socket. Subscribing
/// variants stay on the socket, so their updates can't overtake the reply.
const SESSION_REQUESTS: &[&str] = &[
    "fetch_agents_request",
    "fetch_agent_request",
    "fetch_agent_timeline_request",
    "fetch_agent_history_request",
    "fetch_workspaces_request",
];

/// Cheap pre-check on the raw frame before parsing.
pub fn may_claim_session(raw: &str) -> bool {
    raw.contains("fetch_agent") || raw.contains("fetch_workspaces_request")
}

pub fn claims_session(message: &Value) -> bool {
    let Some(kind) = message.get("type").and_then(Value::as_str) else {
        return false;
    };
    SESSION_REQUESTS.contains(&kind)
        && message.get("requestId").is_some_and(Value::is_string)
        && message
            .get("subscribe")
            .is_none_or(|v| v.is_null() || v == &Value::Bool(false))
}

/// Runs `message` in the worker session dialled as `conn`. Some(replies) as
/// `session` envelopes; None when the worker or that session is not there,
/// so the caller forwards the request instead.
pub async fn session_request(message: &Value, ctx: &LiveCtx, conn: &str) -> Option<Vec<Value>> {
    let url = ctx.upstream.borrow().clone()?;
    let (status, body) = ctx
        .proxy
        .post_json(
            &url,
            "/internal/front/session-request",
            (FRONT_SECRET_HEADER, &ctx.secret),
            &json!({ "conn": conn, "message": message }),
        )
        .await?;
    if status != 200 {
        return None;
    }
    let replies = body.get("messages")?.as_array()?;
    if replies.is_empty() {
        return None;
    }
    Some(
        replies
            .iter()
            .map(|m| json!({ "type": "session", "message": m }))
            .collect(),
    )
}

/// The request types answered from live worker state.
pub fn claims(message: &Value) -> bool {
    message.get("type").and_then(Value::as_str) == Some("get_daemon_config_request")
        && message.get("requestId").is_some_and(Value::is_string)
}

/// `get_daemon_config_request` in `session.ts`: the worker's live mutable config.
/// None (worker unreachable) sends the request on to Node unchanged.
pub async fn handle(message: &Value, ctx: &LiveCtx) -> Option<Value> {
    let request_id = message.get("requestId")?.as_str()?;
    let body = ctx.query("daemon-config").await?;
    let config = body.get("config")?.clone();
    Some(json!({ "type": "session", "message": {
        "type": "get_daemon_config_response",
        "payload": { "requestId": request_id, "config": config },
    } }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::HeaderMap, routing::get, Json, Router};

    /// A stand-in worker on a free loopback port that answers only the secret.
    async fn worker(secret: &'static str) -> String {
        let app = Router::new().route(
            "/internal/front/daemon-config",
            get(move |headers: HeaderMap| async move {
                if headers
                    .get(FRONT_SECRET_HEADER)
                    .and_then(|v| v.to_str().ok())
                    == Some(secret)
                {
                    Ok(Json(
                        json!({ "config": { "mcp": { "injectIntoAgents": true } } }),
                    ))
                } else {
                    Err(axum::http::StatusCode::NOT_FOUND)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("ws://{addr}/ws")
    }

    fn ctx(url: Option<String>, secret: &str) -> LiveCtx {
        let (tx, rx) = tokio::sync::watch::channel(url);
        std::mem::forget(tx);
        LiveCtx {
            secret: secret.into(),
            upstream: rx,
            proxy: HttpProxy::new(),
        }
    }

    #[tokio::test]
    async fn daemon_config_comes_from_the_live_worker() {
        let url = worker("s3cret").await;
        let request = json!({ "type": "get_daemon_config_request", "requestId": "r9" });
        assert!(claims(&request));
        let reply = handle(&request, &ctx(Some(url.clone()), "s3cret"))
            .await
            .unwrap();
        assert_eq!(
            reply,
            json!({ "type": "session", "message": { "type": "get_daemon_config_response",
                "payload": { "requestId": "r9", "config": { "mcp": { "injectIntoAgents": true } } } } })
        );
        // A wrong secret or no worker: None, so the request goes on to Node.
        assert!(handle(&request, &ctx(Some(url), "wrong")).await.is_none());
        assert!(handle(&request, &ctx(None, "s3cret")).await.is_none());
        assert!(!claims(&json!({ "type": "get_daemon_config_request" })));
    }

    #[tokio::test]
    async fn session_reads_run_in_the_named_worker_session() {
        use axum::routing::post;
        let app = Router::new().route(
            "/internal/front/session-request",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                if headers.get(FRONT_SECRET_HEADER).and_then(|v| v.to_str().ok()) != Some("s3cret") {
                    return (axum::http::StatusCode::NOT_FOUND, Json(json!({})));
                }
                if body["conn"] != "c1" {
                    return (axum::http::StatusCode::CONFLICT, Json(json!({ "error": "Unknown session" })));
                }
                let id = body["message"]["requestId"].clone();
                (axum::http::StatusCode::OK, Json(json!({ "messages": [
                    { "type": "fetch_agents_response", "payload": { "requestId": id, "entries": [] } }
                ] })))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let url = format!("ws://{addr}/ws");

        let request = json!({ "type": "fetch_agents_request", "requestId": "r1" });
        assert!(claims_session(&request));
        let replies = session_request(&request, &ctx(Some(url.clone()), "s3cret"), "c1")
            .await
            .unwrap();
        assert_eq!(
            replies,
            vec![
                json!({ "type": "session", "message": { "type": "fetch_agents_response",
                "payload": { "requestId": "r1", "entries": [] } } })
            ]
        );
        // Unknown session, wrong secret, no worker: None, so the request is forwarded.
        assert!(
            session_request(&request, &ctx(Some(url.clone()), "s3cret"), "c2")
                .await
                .is_none()
        );
        assert!(session_request(&request, &ctx(Some(url), "wrong"), "c1")
            .await
            .is_none());
        assert!(session_request(&request, &ctx(None, "s3cret"), "c1")
            .await
            .is_none());
        // Subscribing reads and unknown types stay on the socket.
        assert!(!claims_session(
            &json!({ "type": "fetch_agents_request", "requestId": "r", "subscribe": { "subscriptionId": "s" } })
        ));
        assert!(claims_session(
            &json!({ "type": "fetch_workspaces_request", "requestId": "r", "subscribe": null })
        ));
        assert!(!claims_session(&json!({ "type": "fetch_agents_request" })));
        assert!(!claims_session(
            &json!({ "type": "create_agent_request", "requestId": "r" })
        ));
    }
}

/// `encodeURIComponent`.
fn encode_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod encode_tests {
    #[test]
    fn encodes_like_encode_uri_component() {
        assert_eq!(
            super::encode_component("http://a.b:8/x?y=1&z"),
            "http%3A%2F%2Fa.b%3A8%2Fx%3Fy%3D1%26z"
        );
    }
}
