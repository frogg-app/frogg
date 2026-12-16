//! The Claude connector (remote MCP over OAuth 2.1), ported from
//! `packages/server/src/server/connector/`. Native with the agents hub
//! (`FROGG_RS_NATIVE_AGENTS=1`); Node then serves none of it (`rustFrontOwnsConnector`).
//!
//! - `store`: `connector.json` (Node's file and format) plus in-memory consents and codes.
//! - `http`: OAuth endpoints, metadata and the bearer-protected `/mcp`.
//! - `mcp`: the curated tool slice, run over the hub through the agent MCP tool bodies.
//!
//! Requests arrive three ways: the local `/connector/*` route and its RFC 8414/9728
//! `/.well-known/<kind>/connector` discovery paths (main.rs), `http_request` frames the
//! native relay tunnels from `https://<relay>/d/<serverId>` (relay/transport.rs), and frames
//! Node's relay transport hands over (`/internal/front/connector-relay`). The owner manages it
//! with `daemon.connector.get_status` / `daemon.connector.update` (claimed in `handle_text`).

pub mod http;
pub mod mcp;
pub mod store;
mod url;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Map, Value};

use crate::agents::Hub;
use crate::http_proxy::HttpProxy;

pub const LOCAL_PREFIX: &str = "/connector";
const UNAVAILABLE: &str = "The Claude connector is not available on this daemon";

/// A response before it is written to axum or a relay frame.
#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn into_axum(self) -> axum::response::Response {
        let mut builder = axum::response::Response::builder().status(self.status);
        for (k, v) in &self.headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        builder
            .body(axum::body::Body::from(self.body))
            .unwrap_or_else(|_| {
                axum::response::IntoResponse::into_response(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                )
            })
    }
}

pub struct Connector {
    store: store::Store,
    hub: Arc<Hub>,
    home: PathBuf,
    server_id: String,
}

static GLOBAL: OnceLock<Arc<Connector>> = OnceLock::new();

/// Called once at boot when native agents own the hub.
pub fn install(home: &Path, server_id: &str, hub: Arc<Hub>) -> Arc<Connector> {
    GLOBAL
        .get_or_init(|| {
            Arc::new(Connector {
                store: store::Store::new(Some(home)),
                hub,
                home: home.to_path_buf(),
                server_id: server_id.to_string(),
            })
        })
        .clone()
}

pub fn global() -> Option<Arc<Connector>> {
    GLOBAL.get().cloned()
}

/// How tool calls reach Node for what is not native yet.
#[derive(Clone)]
pub struct NodeLink {
    pub proxy: HttpProxy,
    pub upstream: Option<String>,
    pub secret: Option<String>,
}

struct NativeBackend<'a> {
    hub: &'a Arc<Hub>,
    node: &'a NodeLink,
}

impl mcp::Backend for NativeBackend<'_> {
    fn call<'a>(
        &'a self,
        params: Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Value>> + Send + 'a>> {
        Box::pin(async move {
            // A connector client is not an agent: no caller id, so no cwd/mode inheritance.
            let services = crate::mcp::Services {
                agents: Some(self.hub.clone()),
                terminals: None,
            };
            crate::mcp::call_tool_without_caller(
                &services,
                &self.node.proxy,
                self.node.upstream.as_deref(),
                self.node.secret.as_deref(),
                &params,
            )
            .await
        })
    }

    fn projects(&self) -> Vec<(String, String)> {
        crate::store::registry::load_projects(
            &self.hub.home().join("projects").join("projects.json"),
        )
        .into_iter()
        .filter(|p| p.archived_at.is_none())
        .map(|p| (p.project_id, p.display_name))
        .collect()
    }

    fn todo<'a>(
        &'a self,
        project_id: String,
        name: &'static str,
        args: Map<String, Value>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Value>> + Send + 'a>> {
        Box::pin(async move {
            crate::mcp::todo_for_project(
                self.hub,
                &self.node.proxy,
                self.node.upstream.as_deref(),
                self.node.secret.as_deref(),
                &project_id,
                name,
                &args,
            )
            .await
        })
    }

    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
}

impl Connector {
    /// `ConnectorService.getStatus`.
    pub fn status(&self) -> Value {
        let pending: Vec<Value> = self
            .store
            .pending_consents()
            .into_iter()
            .map(|c| {
                json!({
                    "consentId": c.consent_id,
                    "userCode": c.user_code,
                    "clientName": c.client_name,
                    "scopes": c.scopes,
                    "createdAt": c.created_at,
                    "expiresAt": c.expires_at,
                })
            })
            .collect();
        json!({
            "enabled": self.store.is_enabled(),
            "url": crate::relay::config::current_connector_url(&self.home, &self.server_id),
            "clients": self.store.connected_clients(),
            "pendingConsents": pending,
        })
    }

    /// `daemon.connector.get_status` / `daemon.connector.update` (`daemon-session.ts`). The
    /// session's per-RPC table has already admitted only owners. None: not a connector RPC.
    pub fn handle_session(&self, message: &Value) -> Option<Value> {
        let kind = message.get("type")?.as_str()?;
        let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
        match kind {
            "daemon.connector.get_status.request" => Some(json!({
                "type": "daemon.connector.get_status.response",
                "payload": { "requestId": request_id, "status": self.status(), "error": null },
            })),
            "daemon.connector.update.request" => {
                let error = self.apply(message.get("change"));
                Some(json!({
                    "type": "daemon.connector.update.response",
                    "payload": { "requestId": request_id, "status": self.status(), "error": error },
                }))
            }
            _ => None,
        }
    }

    fn apply(&self, change: Option<&Value>) -> Option<&'static str> {
        let change = change?;
        let str_field = |k: &str| change.get(k).and_then(Value::as_str);
        match str_field("action")? {
            "set_enabled" => {
                if let Some(enabled) = change.get("enabled").and_then(Value::as_bool) {
                    self.store.set_enabled(enabled);
                }
                None
            }
            "respond_consent" => {
                let scopes: Option<Vec<String>> =
                    change.get("scopes").and_then(Value::as_array).map(|s| {
                        s.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    });
                let approve = change.get("approve").and_then(Value::as_bool) == Some(true);
                let answered = self.store.respond_to_consent(
                    str_field("consentId").unwrap_or(""),
                    approve,
                    scopes.as_deref(),
                );
                answered
                    .is_none()
                    .then_some("That connection request has expired or was already answered")
            }
            "revoke_client" => (!self.store.revoke_grant(str_field("grantId").unwrap_or("")))
                .then_some("Unknown connected client"),
            _ => Some(UNAVAILABLE),
        }
    }

    /// One request below `base` (`ConnectorService.handle`).
    pub async fn serve(&self, node: &NodeLink, req: http::Request<'_>, base: &str) -> HttpResponse {
        let backend = NativeBackend {
            hub: &self.hub,
            node,
        };
        http::handle(&self.store, &backend, env!("CARGO_PKG_VERSION"), req, base).await
    }

    /// `handleRelayFrame`: an `http_request` frame from the relay's `/d/<serverId>` route.
    pub async fn serve_relay_frame(&self, node: &NodeLink, frame: &Value) -> Value {
        let id = frame.get("id").cloned().unwrap_or(Value::Null);
        let s = |k: &str| frame.get(k).and_then(Value::as_str).unwrap_or("");
        let base_url = s("baseUrl");
        let method = s("method").to_ascii_uppercase();
        // frame.path is absolute below the base; the base's own path is stripped again.
        let full = format!("{base_url}{}", s("path"));
        let after_origin = |u: &str| -> String {
            u.split_once("://")
                .and_then(|(_, rest)| rest.find('/').map(|i| rest[i..].to_string()))
                .unwrap_or_else(|| "/".into())
        };
        let full_path = after_origin(&full);
        let (path_only, query) = full_path.split_once('?').unwrap_or((&full_path, ""));
        let path_only = path_only.split('#').next().unwrap_or("");
        let base_path = after_origin(base_url);
        let base_path = base_path.split(['?', '#']).next().unwrap_or("");
        let base_path = if base_path == "/" { "" } else { base_path };
        let below = path_only.strip_prefix(base_path).unwrap_or(path_only);
        let below = if below.is_empty() { "/" } else { below };
        let mut headers = HeaderMap::new();
        if let Some(map) = frame.get("headers").and_then(Value::as_object) {
            for (k, v) in map {
                if let (Ok(name), Some(Ok(value))) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    v.as_str().map(HeaderValue::from_str),
                ) {
                    headers.insert(name, value);
                }
            }
        }
        let body = match frame.get("bodyBase64").and_then(Value::as_str) {
            Some(b64) if method != "GET" && method != "HEAD" => {
                STANDARD.decode(b64).unwrap_or_default()
            }
            _ => Vec::new(),
        };
        let response = self
            .serve(
                node,
                http::Request {
                    method: &method,
                    path: below,
                    query: query.split('#').next().unwrap_or(""),
                    headers: &headers,
                    body: &body,
                },
                base_url,
            )
            .await;
        let headers: Map<String, Value> = response
            .headers
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), json!(v)))
            .collect();
        json!({
            "type": "http_response",
            "id": id,
            "status": response.status,
            "headers": headers,
            "bodyBase64": (!response.body.is_empty()).then(|| STANDARD.encode(&response.body)),
        })
    }
}

/// The connector path for a local request, or None when the path is not the connector's:
/// `/connector/<rest>` and `/.well-known/<kind>/connector[/<rest>]` (GET, `oauth-*` kinds).
pub fn local_path(method: &str, path: &str) -> Option<String> {
    if let Some(rest) = path.strip_prefix("/.well-known/") {
        let (kind, issuer) = rest.split_once('/')?;
        let tail = issuer.strip_prefix("connector")?;
        let kind_ok = kind.starts_with("oauth-")
            && kind.len() > "oauth-".len()
            && kind.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
        if method != "GET" || !kind_ok || !(tail.is_empty() || tail.starts_with('/')) {
            return None;
        }
        return Some(format!("/.well-known/{kind}{tail}"));
    }
    let rest = path.strip_prefix(LOCAL_PREFIX)?;
    rest.starts_with('/').then(|| rest.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_paths_match_node_routes() {
        assert_eq!(
            local_path("POST", "/connector/oauth/token").as_deref(),
            Some("/oauth/token")
        );
        assert_eq!(local_path("GET", "/connector/").as_deref(), Some("/"));
        assert_eq!(local_path("GET", "/connectorx/mcp"), None);
        assert_eq!(
            local_path("GET", "/.well-known/oauth-authorization-server/connector").as_deref(),
            Some("/.well-known/oauth-authorization-server")
        );
        assert_eq!(
            local_path("GET", "/.well-known/oauth-protected-resource/connector/mcp").as_deref(),
            Some("/.well-known/oauth-protected-resource/mcp")
        );
        assert_eq!(
            local_path("POST", "/.well-known/oauth-authorization-server/connector"),
            None
        );
        assert_eq!(
            local_path("GET", "/.well-known/openid-configuration/connector"),
            None
        );
        assert_eq!(local_path("GET", "/.well-known/oauth-x/connectorx"), None);
    }

    fn connector() -> (Connector, PathBuf) {
        let home = std::env::temp_dir().join(format!("connector-mod-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let c = Connector {
            store: store::Store::new(Some(&home)),
            hub: Hub::load(&home),
            home: home.clone(),
            server_id: "srv_1".into(),
        };
        (c, home)
    }

    fn rpc(c: &Connector, change: Value) -> Value {
        c.handle_session(&json!({ "type": "daemon.connector.update.request",
            "requestId": "r", "change": change }))
            .unwrap()["payload"]
            .clone()
    }

    #[test]
    fn session_rpcs_manage_the_connector() {
        let (c, home) = connector();
        let status = c
            .handle_session(
                &json!({ "type": "daemon.connector.get_status.request", "requestId": "s" }),
            )
            .unwrap();
        assert_eq!(status["type"], "daemon.connector.get_status.response");
        assert_eq!(
            status["payload"]["status"],
            json!({ "enabled": false, "url": null, "clients": [], "pendingConsents": [] })
        );
        assert!(c
            .handle_session(&json!({ "type": "daemon.other.request" }))
            .is_none());
        let on = rpc(&c, json!({ "action": "set_enabled", "enabled": true }));
        assert_eq!(on["status"]["enabled"], true);
        assert_eq!(on["error"], Value::Null);
        // The file is Node's: it reads back as enabled.
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(home.join("connector.json")).unwrap())
                .unwrap();
        assert_eq!(saved["enabled"], true);
        let client = c
            .store
            .register_client("Claude", vec!["https://c/cb".into()]);
        let consent = c.store.create_consent(
            &client,
            "https://c/cb",
            vec!["read".into(), "operate".into()],
            None,
            "c",
            None,
        );
        let listed = rpc(&c, json!({ "action": "set_enabled", "enabled": true }));
        assert_eq!(
            listed["status"]["pendingConsents"][0]["userCode"],
            json!(consent.user_code)
        );
        let ok = rpc(
            &c,
            json!({ "action": "respond_consent", "consentId": consent.consent_id,
            "approve": true, "scopes": ["read"] }),
        );
        assert_eq!(ok["error"], Value::Null);
        assert_eq!(ok["status"]["pendingConsents"], json!([]));
        let twice = rpc(
            &c,
            json!({ "action": "respond_consent", "consentId": consent.consent_id,
            "approve": true }),
        );
        assert_eq!(
            twice["error"],
            "That connection request has expired or was already answered"
        );
        let tokens = c.store.issue_tokens(&client.client_id, vec!["read".into()]);
        let grant = c.store.authenticate(&tokens.access_token).unwrap();
        let clients = rpc(&c, json!({ "action": "set_enabled", "enabled": true }));
        assert_eq!(clients["status"]["clients"][0]["clientName"], "Claude");
        let revoked = rpc(
            &c,
            json!({ "action": "revoke_client", "grantId": grant.grant_id }),
        );
        assert_eq!(revoked["error"], Value::Null);
        assert_eq!(revoked["status"]["clients"], json!([]));
        let unknown = rpc(&c, json!({ "action": "revoke_client", "grantId": "nope" }));
        assert_eq!(unknown["error"], "Unknown connected client");
        let _ = std::fs::remove_dir_all(home);
    }

    #[tokio::test]
    async fn relay_frames_strip_the_base_path_and_call_native_tools() {
        let (c, home) = connector();
        c.store.set_enabled(true);
        let node = NodeLink {
            proxy: HttpProxy::new(),
            upstream: None,
            secret: None,
        };
        let frame = json!({ "type": "http_request", "id": "req-1", "method": "GET",
            "path": "/.well-known/oauth-protected-resource", "baseUrl": "https://relay.test/d/srv",
            "headers": { "accept": "application/json" }, "bodyBase64": null });
        let reply = c.serve_relay_frame(&node, &frame).await;
        assert_eq!(reply["id"], "req-1");
        assert_eq!(reply["status"], 200);
        let body: Value = serde_json::from_slice(
            &STANDARD
                .decode(reply["bodyBase64"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["resource"], "https://relay.test/d/srv/mcp");
        // A read grant's list_agents runs on the native hub (no Node behind it here).
        let client = c.store.register_client("c", vec!["https://c/cb".into()]);
        let tokens = c.store.issue_tokens(&client.client_id, vec!["read".into()]);
        let call = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": "list_agents", "arguments": {} } });
        let frame = json!({ "type": "http_request", "id": "req-2", "method": "POST",
            "path": "/mcp", "baseUrl": "https://relay.test/d/srv",
            "headers": { "authorization": format!("Bearer {}", tokens.access_token),
                "accept": "application/json, text/event-stream",
                "content-type": "application/json" },
            "bodyBase64": STANDARD.encode(call.to_string()) });
        let reply = c.serve_relay_frame(&node, &frame).await;
        assert_eq!(reply["status"], 200);
        let body: Value = serde_json::from_slice(
            &STANDARD
                .decode(reply["bodyBase64"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["id"], 7);
        assert_eq!(body["result"]["structuredContent"]["agents"], json!([]));
        let _ = std::fs::remove_dir_all(home);
    }
}
