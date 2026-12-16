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
}
