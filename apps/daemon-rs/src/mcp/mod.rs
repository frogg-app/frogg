//! The agent MCP endpoint (`/mcp/agents`, bootstrap.ts), behind `FROGG_RS_NATIVE_MCP=1`.
//!
//! Served here: the stateless Streamable HTTP transport (method, Accept and content checks,
//! SSE framing, batches, 202 for notifications), caller authentication (per-agent
//! `fam1.` tokens, the run capability token, operator devices, the password behind the
//! failed-attempt throttle), `ping`, `initialize` and `tools/list` (from `tools.json`,
//! generated from Node's catalog by `mcp-tools-fixture.test.ts`). `tools/call` runs in
//! Node over the session channel (`/internal/front/mcp-rpc`) until the services behind
//! each tool are native; the caller identity always comes from the credential, never the
//! URL.

pub(crate) mod activity;
mod catalog;
mod local;
mod schema;
pub(crate) mod todo;
pub(crate) mod todo_plugins;
pub(crate) mod todo_session;
pub(crate) mod tools;

pub use local::LocalMcp;
pub use tools::Services;

use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use base64::{alphabet, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::auth::{AuthConfig, Role};
use crate::auth_rate_limit::AuthFailureLimiter;
use crate::http_proxy::{HttpProxy, FRONT_SECRET_HEADER};

pub fn enabled() -> bool {
    std::env::var("FROGG_RS_NATIVE_MCP").is_ok_and(|v| v == "1")
}

/// Tools can wait on agents for a long time; the front never cuts one short first.
const TOOL_CALL_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
const AGENT_MCP_TOKEN_PREFIX: &str = "fam1";
/// `defaultRoleForTransport("mcp")`.
const MCP_MINIMUM_ROLE: Role = Role::Developer;

const B64URL: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

/// `deriveAgentMcpToken`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn derive_agent_token(secret: &str, agent_id: &str) -> String {
    let id = B64URL.encode(agent_id.as_bytes());
    let mac = B64URL.encode(hmac_sha256(secret.as_bytes(), agent_id.as_bytes()));
    format!("{AGENT_MCP_TOKEN_PREFIX}.{id}.{mac}")
}

/// `verifyAgentMcpToken`: the agent id when the token is that agent's.
pub fn verify_agent_token(secret: &str, token: &str) -> Option<String> {
    let parts: Vec<&str> = token.split('.').collect();
    let [prefix, id, mac] = parts.as_slice() else {
        return None;
    };
    if *prefix != AGENT_MCP_TOKEN_PREFIX || id.is_empty() || mac.is_empty() {
        return None;
    }
    let agent_id = String::from_utf8_lossy(&B64URL.decode(id).ok()?).into_owned();
    let expected = B64URL.encode(hmac_sha256(secret.as_bytes(), agent_id.as_bytes()));
    (expected.len() == mac.len() && bool::from(expected.as_bytes().ct_eq(mac.as_bytes())))
        .then_some(agent_id)
}

#[derive(Debug, PartialEq)]
pub enum McpAuth {
    Ok(Option<String>),
    Denied(StatusCode),
}

/// `authorizeAgentMcpRequest`.
pub fn authorize(
    auth: &AuthConfig,
    limiter: &AuthFailureLimiter,
    client_key: &str,
    capability_token: Option<&str>,
    authorization: Option<&str>,
) -> McpAuth {
    let Some(token) = crate::auth::extract_http_bearer_token(authorization) else {
        return McpAuth::Denied(StatusCode::UNAUTHORIZED);
    };
    if let Some(capability) = capability_token.filter(|c| !c.is_empty()) {
        if let Some(agent) = verify_agent_token(capability, &token) {
            return McpAuth::Ok(Some(agent));
        }
        if capability.len() == token.len()
            && bool::from(capability.as_bytes().ct_eq(token.as_bytes()))
        {
            return McpAuth::Ok(None);
        }
    }
    if let Some(role) = auth.device_role(&token) {
        return if role >= MCP_MINIMUM_ROLE {
            McpAuth::Ok(None)
        } else {
            McpAuth::Denied(StatusCode::FORBIDDEN)
        };
    }
    if limiter.is_blocked(client_key) {
        return McpAuth::Denied(StatusCode::TOO_MANY_REQUESTS);
    }
    if auth.password_matches(&token) {
        limiter.record_success(client_key);
        return McpAuth::Ok(None);
    }
    limiter.record_failure(client_key);
    McpAuth::Denied(StatusCode::UNAUTHORIZED)
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        body.to_string(),
    )
        .into_response()
}

fn rpc_error(status: StatusCode, code: i64, message: &str) -> Response {
    json_response(
        status,
        json!({ "jsonrpc": "2.0", "error": { "code": code, "message": message }, "id": null }),
    )
}

pub struct McpCtx<'a> {
    pub auth: &'a AuthConfig,
    pub limiter: &'a AuthFailureLimiter,
    pub client_ip: &'a str,
    pub upstream: Option<String>,
    pub secret: Option<&'a str>,
    pub proxy: &'a HttpProxy,
    /// Native services behind `tools/call`; an area left None stays in Node.
    pub services: Services,
    /// Set when no worker runs: the front's own token and settings, and nothing to forward to.
    pub local: Option<&'a LocalMcp>,
}

/// Handles one `/mcp/agents` request. None: a credential this front cannot verify (a
/// password Node holds only in memory, say); the caller forwards the request and Node
/// decides, as the WebSocket path does.
pub async fn handle(
    ctx: McpCtx<'_>,
    method: &Method,
    headers: &HeaderMap,
    body: &bytes_body::Bytes,
) -> Option<Response> {
    let response = handle_inner(ctx, method, headers, body).await;
    match &response {
        Some(r) => tracing::debug!(status = %r.status(), "agent MCP served natively"),
        None => tracing::debug!("agent MCP credential left to Node"),
    }
    response
}

async fn handle_inner(
    ctx: McpCtx<'_>,
    method: &Method,
    headers: &HeaderMap,
    body: &bytes_body::Bytes,
) -> Option<Response> {
    let node = ctx.upstream.as_deref().zip(ctx.secret);
    let info = match (node, ctx.local) {
        (Some((upstream, secret)), _) => {
            ctx.proxy
                .get_json(
                    upstream,
                    "/internal/front/mcp",
                    (FRONT_SECRET_HEADER, secret),
                )
                .await
        }
        (None, Some(local)) => Some(local.info()),
        (None, None) => None,
    };
    let Some(info) = info else {
        return Some(rpc_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            -32603,
            "Internal MCP server error",
        ));
    };
    if info.get("enabled") == Some(&Value::Bool(false)) {
        return Some(json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "Agent MCP endpoint disabled" }),
        ));
    }
    let capability = info.get("capabilityToken").and_then(Value::as_str);
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let caller = match authorize(
        ctx.auth,
        ctx.limiter,
        ctx.client_ip,
        capability,
        authorization,
    ) {
        McpAuth::Ok(caller) => caller,
        // Node may hold a credential this front cannot check; with no worker the front's
        // answer is final.
        McpAuth::Denied(StatusCode::UNAUTHORIZED) if node.is_some() => return None,
        McpAuth::Denied(status) => {
            let error = if status == StatusCode::TOO_MANY_REQUESTS {
                "Too many failed attempts"
            } else {
                "Unauthorized"
            };
            return Some(json_response(status, json!({ "error": error })));
        }
    };
    if method != Method::POST {
        return Some(rpc_error(
            StatusCode::METHOD_NOT_ALLOWED,
            -32000,
            "Method not allowed",
        ));
    }
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !accept.contains("application/json") || !accept.contains("text/event-stream") {
        return Some(rpc_error(
            StatusCode::NOT_ACCEPTABLE,
            -32000,
            "Not Acceptable: Client must accept both application/json and text/event-stream",
        ));
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !content_type.contains("application/json") {
        return Some(rpc_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            -32000,
            "Unsupported Media Type: Content-Type must be application/json",
        ));
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(body) else {
        return Some(rpc_error(
            StatusCode::BAD_REQUEST,
            -32700,
            "Parse error: Invalid JSON",
        ));
    };
    let messages = match parsed {
        Value::Array(items) => items,
        single => vec![single],
    };
    if messages.iter().any(|m| !is_jsonrpc_message(m)) {
        return Some(rpc_error(
            StatusCode::BAD_REQUEST,
            -32700,
            "Parse error: Invalid JSON-RPC message",
        ));
    }
    let has_requests = messages.iter().any(is_request);
    let host = catalog::Host::from_info(&info, caller.as_deref());
    let mut replies = Vec::new();
    for message in messages {
        let reply = dispatch(&ctx, &host, node, caller.as_deref(), message).await;
        if let Some(reply) = reply {
            replies.push(reply);
        }
    }
    if !has_requests {
        return Some(StatusCode::ACCEPTED.into_response());
    }
    let mut sse = String::new();
    for reply in replies {
        sse.push_str("event: message\ndata: ");
        sse.push_str(&reply.to_string());
        sse.push_str("\n\n");
    }
    Some(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache")
            .header(header::CONNECTION, "keep-alive")
            .body(Body::from(sse))
            .unwrap(),
    )
}

pub(crate) fn is_jsonrpc_message(m: &Value) -> bool {
    m.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
        && (m.get("method").is_some_and(Value::is_string)
            || m.get("result").is_some()
            || m.get("error").is_some())
}

pub(crate) fn is_request(m: &Value) -> bool {
    m.get("method").is_some_and(Value::is_string)
        && m.get("id")
            .is_some_and(|id| id.is_string() || id.is_number())
}

/// Answers one message: `ping`, `initialize` and `tools/list` here, the rest in Node's
/// tool host.
async fn dispatch(
    ctx: &McpCtx<'_>,
    host: &catalog::Host,
    node: Option<(&str, &str)>,
    caller: Option<&str>,
    message: Value,
) -> Option<Value> {
    let (upstream, secret) = node.unwrap_or(("", ""));
    let request = is_request(&message);
    if request && message.get("method").and_then(Value::as_str) == Some("ping") {
        return Some(json!({ "jsonrpc": "2.0", "id": message["id"], "result": {} }));
    }
    if let Some(result) = request.then(|| host.answer(&message)).flatten() {
        tracing::debug!(method = %message["method"], "agent MCP method served natively");
        return Some(json!({ "jsonrpc": "2.0", "id": message["id"], "result": result }));
    }
    if request
        && host.native()
        && message.get("method").and_then(Value::as_str) == Some("tools/call")
    {
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let listed = params
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| host.tool(name).is_some());
        let node = tools::NodeHost {
            proxy: ctx.proxy,
            upstream,
            secret,
        };
        if listed {
            if let Some(result) = tools::call(&ctx.services, &node, caller, &params).await {
                return Some(json!({ "jsonrpc": "2.0", "id": message["id"], "result": result }));
            }
        }
    }
    if !request && message.get("method").is_some_and(Value::is_string) {
        // Notifications (`notifications/initialized`, cancellations of calls this front
        // made in one request) need no answer: each request is stateless.
        return None;
    }
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    if node.is_none() {
        return request.then(|| without_worker(id, &message));
    }
    let body = json!({ "callerAgentId": caller, "message": message });
    let reply = ctx
        .proxy
        .post_json_timeout(
            upstream,
            "/internal/front/mcp-rpc",
            (FRONT_SECRET_HEADER, secret),
            &body,
            TOOL_CALL_TIMEOUT,
        )
        .await;
    match reply {
        Some((200, body)) => body.get("reply").filter(|r| !r.is_null()).cloned(),
        _ if request => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32603, "message": "Internal MCP server error" },
        })),
        _ => None,
    }
}

/// A request no native path answers and no worker can take: a tool the front does not run
/// yet is a tool error (as the SDK reports a failing tool), anything else the SDK's
/// "Method not found".
fn without_worker(id: Value, message: &Value) -> Value {
    if message.get("method").and_then(Value::as_str) == Some("tools/call") {
        let name = message
            .pointer("/params/name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let text = format!("MCP error -32601: Tool {name} is not available on this daemon");
        return json!({ "jsonrpc": "2.0", "id": id,
            "result": { "content": [{ "type": "text", "text": text }], "isError": true } });
    }
    json!({ "jsonrpc": "2.0", "id": id,
        "error": { "code": -32601, "message": "Method not found" } })
}

// ---------------------------------------------------------------------------------------
// Hooks for the Claude connector's MCP endpoint (`connector/mcp.rs`), which serves a curated
// slice of the same catalog to callers that are not agents.

/// `tools/call` params with no caller agent: the native tool bodies first, then Node's tool
/// host (`/internal/front/mcp-rpc`, top-level catalog) for what is not native. None when
/// neither can answer.
pub(crate) async fn call_tool_without_caller(
    services: &Services,
    proxy: &HttpProxy,
    upstream: Option<&str>,
    secret: Option<&str>,
    params: &Value,
) -> Option<Value> {
    let node = tools::NodeHost {
        proxy,
        upstream: upstream.unwrap_or(""),
        secret: secret.unwrap_or(""),
    };
    if let Some(result) = tools::call(services, &node, None, params).await {
        return Some(result);
    }
    let (upstream, secret) = (upstream?, secret?);
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params });
    let body = json!({ "callerAgentId": null, "message": message });
    let (status, reply) = proxy
        .post_json_timeout(
            upstream,
            "/internal/front/mcp-rpc",
            (FRONT_SECRET_HEADER, secret),
            &body,
            TOOL_CALL_TIMEOUT,
        )
        .await?;
    let reply = reply.get("reply").filter(|_| status == 200)?;
    if let Some(result) = reply.get("result") {
        return Some(result.clone());
    }
    let message = reply.pointer("/error/message").and_then(Value::as_str)?;
    Some(json!({ "content": [{ "type": "text", "text": message }], "isError": true }))
}

/// The to-do tools (`todo_list`, `todo_get`, `todo_create`) against an explicit project, for
/// callers with no workspace of their own. Changes are relayed to Node as agent calls are.
pub(crate) async fn todo_for_project(
    hub: &std::sync::Arc<crate::agents::Hub>,
    proxy: &HttpProxy,
    upstream: Option<&str>,
    secret: Option<&str>,
    project_id: &str,
    name: &str,
    args: &serde_json::Map<String, Value>,
) -> Option<Value> {
    let node = tools::NodeHost {
        proxy,
        upstream: upstream.unwrap_or(""),
        secret: secret.unwrap_or(""),
    };
    tools::todo_for_project(hub, &node, project_id, name, args).await
}

/// `addModelVisibleStructuredContent` for a structured payload.
pub(crate) fn structured_result(structured: Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": tools::model_text(&structured) }],
        "structuredContent": structured,
    })
}

/// Re-exported so `main.rs` does not need its own bytes import.
pub mod bytes_body {
    pub use axum::body::Bytes;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_tokens_match_node() {
        // node -e 'const c=require("crypto");const id="agent-1";console.log(`fam1.${Buffer.from(id).toString("base64url")}.${c.createHmac("sha256","secret").update(id).digest("base64url")}`)'
        assert_eq!(
            derive_agent_token("secret", "agent-1"),
            "fam1.YWdlbnQtMQ.fRhojHI5FdO_zLoS7o5hkWzYNJPUAQ7o3n9g69jYeBQ"
        );
        let token = derive_agent_token("cap", "a/b");
        assert_eq!(verify_agent_token("cap", &token).as_deref(), Some("a/b"));
        assert_eq!(verify_agent_token("other", &token), None);
        assert_eq!(verify_agent_token("cap", &format!("{token}.x")), None);
    }

    #[test]
    fn authorizes_like_node() {
        let auth = AuthConfig::default();
        let limiter = AuthFailureLimiter::default();
        let t = derive_agent_token("cap", "agent-9");
        let ok = |h: &str| authorize(&auth, &limiter, "1.2.3.4", Some("cap"), Some(h));
        assert_eq!(
            ok(&format!("Bearer {t}")),
            McpAuth::Ok(Some("agent-9".into()))
        );
        assert_eq!(ok("Bearer cap"), McpAuth::Ok(None));
        assert_eq!(
            authorize(&auth, &limiter, "k", Some("cap"), None),
            McpAuth::Denied(StatusCode::UNAUTHORIZED)
        );
        assert_eq!(
            ok("Bearer wrong"),
            McpAuth::Denied(StatusCode::UNAUTHORIZED)
        );
    }

    /// bootstrap.ts mounts GET/DELETE, then (stateless transport) answers them 405 with a
    /// JSON-RPC error after auth; unauthenticated callers still get 401 first (#297).
    #[tokio::test]
    async fn get_and_delete_answer_405_like_node() {
        let auth = AuthConfig::default();
        let limiter = AuthFailureLimiter::default();
        let proxy = HttpProxy::new();
        let local = LocalMcp::load(None);
        let body = bytes_body::Bytes::new();
        for method in [Method::GET, Method::DELETE] {
            let ctx = || McpCtx {
                auth: &auth,
                limiter: &limiter,
                client_ip: "1.2.3.4",
                upstream: None,
                secret: None,
                proxy: &proxy,
                services: Services::default(),
                local: Some(&local),
            };
            let mut headers = HeaderMap::new();
            let denied = handle(ctx(), &method, &headers, &body).await.unwrap();
            assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
            headers.insert(
                header::AUTHORIZATION,
                format!("Bearer {}", local.token).parse().unwrap(),
            );
            let r = handle(ctx(), &method, &headers, &body).await.unwrap();
            assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
            let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
                .await
                .unwrap();
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                v,
                json!({ "jsonrpc": "2.0", "error": { "code": -32000, "message": "Method not allowed" }, "id": null })
            );
        }
    }
}
