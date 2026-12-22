//! The Hub's session over the socket this daemon opened to it. Hub executions
//! (create and control) and native agent RPCs are answered here; everything else
//! goes to Node on an upstream that Node attaches as the Hub's external socket,
//! with the relationship's principal and permissions, so Node's session bootstrap
//! (`server_info`, the hello rules, scoped broadcasts) stays the one the Hub sees.

use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

use super::executions::{self, project_event};
use super::relationship::Attach;
use crate::agents;
use crate::auth::Role;
use crate::authz::{self, SessionAuthorization};
use crate::proxy;

/// Requests this front sends Node on the Hub's behalf; their replies are not the Hub's.
pub const INTERNAL_PREFIX: &str = "hub-exec-internal-";

/// What a Hub session needs from the daemon around it.
pub struct LinkCtx {
    pub hub: Arc<agents::Hub>,
    /// The worker's session channel (secret, upstream URL); None: native only.
    pub node: Option<(String, watch::Receiver<Option<String>>)>,
}

fn authorization(permissions: &[String]) -> SessionAuthorization {
    let granted: Vec<authz::Permission> = permissions
        .iter()
        .filter_map(|p| super::record::permission(p))
        .collect();
    SessionAuthorization::new(&granted, Role::Owner)
}

fn session_frame(message: Value) -> String {
    json!({ "type": "session", "message": message }).to_string()
}

/// How one inbound Hub frame is handled.
#[derive(Debug, PartialEq)]
pub enum Route {
    /// Answered by Hub executions.
    Execution,
    /// A native agent RPC.
    Agent,
    /// Refused here, with the reply when the request has an id.
    Denied(Option<Value>),
    Forward,
}

/// Routes a text frame from the Hub by its session message type and the
/// relationship's grant. Execution validation stays with Node, which owns the
/// provider catalog.
pub fn route(message: Option<&Value>, authz: &SessionAuthorization) -> Route {
    let Some(message) = message else {
        return Route::Forward;
    };
    let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
    let native = match kind {
        "hub.execution.agent.create.request" | "hub.execution.control.request" => Route::Execution,
        _ if agents::claims(message) => Route::Agent,
        _ => return Route::Forward,
    };
    if authz.allows_inbound(kind) {
        return native;
    }
    let request_id = message.get("requestId").and_then(Value::as_str);
    Route::Denied(request_id.map(|id| authz::access_denied(id, kind)))
}

/// The Hub session's `hello` (answered with `server_info` at the relationship's grant;
/// a Hub session acts as owner, `TRANSPORT_DEFAULT_ROLE`) and transport `ping`, for a
/// front with no worker. None for anything else.
fn native_reply(text: &str, permissions: &[String]) -> Option<String> {
    let kind = crate::envelope::peek(text)?.kind;
    match kind.as_ref() {
        "ping" => Some(json!({ "type": "pong" }).to_string()),
        "hello" => {
            let daemon = crate::hostsvc::hello::daemon()?;
            let client_id = crate::hostsvc::hello::check(text).ok()?;
            let frame = crate::hostsvc::hello::server_info(&crate::hostsvc::hello::Facts {
                server_id: &daemon.server_id,
                hostname: &daemon.hostname,
                version: &daemon.version,
                role: Role::Owner,
                client_id: &client_id,
                native: daemon.native,
                device: None,
                security: None,
                permissions: Some(permissions),
                voice: Some(crate::voice::mode::capability(
                    &crate::voice::service::shared(),
                )),
                spoken_notifications: crate::hostsvc::hello::spoken_notifications(),
            });
            Some(frame.to_string())
        }
        _ => None,
    }
}

pub fn spawn(ctx: Arc<LinkCtx>, attach: Attach) {
    tokio::spawn(run(ctx, attach));
}

async fn dial_node(ctx: &LinkCtx, attach: &Attach, conn: &str) -> Option<proxy::Upstream> {
    let (secret, upstream) = ctx.node.as_ref()?;
    let mut upstream = upstream.clone();
    let url = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        upstream.wait_for(Option::is_some),
    )
    .await
    .ok()?
    .ok()?
    .clone()?;
    let permissions = attach.permissions.borrow().clone();
    let session = proxy::HubSession {
        daemon_id: &attach.daemon_id,
        principal_id: &attach.principal_id,
        permissions: &permissions,
        legacy: !attach.session_v1,
    };
    match proxy::Upstream::connect_hub(&url, secret, conn, &session).await {
        Ok(upstream) => Some(upstream),
        Err(error) => {
            tracing::warn!(%error, "Hub session: Node is unreachable; serving executions only");
            None
        }
    }
}

async fn recv_node(node: &mut Option<proxy::Upstream>) -> proxy::Received {
    match node {
        Some(node) => node.recv().await,
        None => std::future::pending().await,
    }
}

fn is_internal_reply(text: &str) -> bool {
    text.contains(INTERNAL_PREFIX)
        && serde_json::from_str::<Value>(text).ok().is_some_and(|v| {
            v.pointer("/message/payload/requestId")
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with(INTERNAL_PREFIX))
        })
}

async fn run(ctx: Arc<LinkCtx>, attach: Attach) {
    let conn = uuid::Uuid::new_v4().to_string();
    attach.executions.set_conn(&conn);
    let daemon_id = attach.daemon_id.clone();
    let executions = attach.executions.clone();
    let mut node = dial_node(&ctx, &attach, &conn).await;
    tracing::info!(daemon_id = %daemon_id, v1 = attach.session_v1, node = node.is_some(),
        "Hub session opened");
    let session_v1 = attach.session_v1;
    let Attach {
        stream,
        mut permissions,
        mut stop,
        closed,
        ..
    } = attach;
    let (mut sink, mut source) = stream.split();
    let mut authz = authorization(&permissions.borrow());
    let (out_tx, mut out_rx) = mpsc::channel::<String>(64);
    super::set_internal_sender(&daemon_id, Some(out_tx.clone()));
    let mut events = ctx.hub.subscribe();
    let agent_conn: agents::ConnRef = Arc::default();
    agent_conn.lock().unwrap().front = conn.clone();

    // A legacy Hub sends no hello; Node bootstraps its session (`frontHubHello`), and so
    // does this front when there is no Node.
    if node.is_none() && !session_v1 {
        let hello = json!({ "type": "hello", "clientId": format!("hub:{daemon_id}"),
            "clientType": "hub", "protocolVersion": 1 })
        .to_string();
        let info = native_reply(&hello, &permissions.borrow());
        if let Some(info) = info {
            let _ = sink.send(Message::Text(info)).await;
        }
    }
    // `replayState`: the Hub learns every agent it owns as the session starts.
    for (execution, agent_id, agent) in ctx.hub.owned_agents(&daemon_id) {
        let update = json!({ "type": "hub.execution.agent.update", "payload": {
            "executionId": execution, "agentId": agent_id, "agent": agent } });
        if sink
            .send(Message::Text(session_frame(update)))
            .await
            .is_err()
        {
            break;
        }
    }

    let code = loop {
        tokio::select! {
            _ = stop.changed() => {
                let _ = sink.send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Normal, reason: "".into() }))).await;
                super::set_internal_sender(&daemon_id, None);
                if let Some(node) = node.as_mut() {
                    node.close().await;
                }
                return;
            }
            Ok(()) = permissions.changed() => {
                authz = authorization(&permissions.borrow());
            }
            Some(text) = out_rx.recv() => {
                // Internal requests go to Node; replies and events to the Hub.
                let to_node = text.contains(INTERNAL_PREFIX)
                    && serde_json::from_str::<Value>(&text).ok()
                        .and_then(|v| v.pointer("/message/requestId").cloned())
                        .is_some();
                if to_node {
                    if let Some(upstream) = node.as_mut() {
                        let _ = upstream.send(proxy::Frame::Text(text)).await;
                    }
                } else if sink.send(Message::Text(text)).await.is_err() {
                    break 1006;
                }
            }
            event = events.recv() => {
                // Events the Hub never got, or a timeline to refetch: it reconnects and resyncs.
                let stale = match &event {
                    Ok(event) => event.kind == agents::EventKind::Resync
                        && agent_conn.lock().unwrap().accepts(event),
                    Err(_) => true,
                };
                if stale {
                    tracing::warn!("ending a Hub session that fell behind on agent events");
                    let _ = sink.send(Message::Close(Some(CloseFrame {
                        code: CloseCode::Restart, reason: "".into() }))).await;
                    break 1012;
                }
                let Ok(event) = event else { continue };
                if let Some(message) = project_event(&ctx.hub, &daemon_id, &event) {
                    if sink.send(Message::Text(session_frame(message))).await.is_err() {
                        break 1006;
                    }
                } else if authz.allows_permission(authz::Permission::WorkspaceRead)
                    && agent_conn.lock().unwrap().accepts(&event)
                    && sink.send(Message::Text(event.frame.clone())).await.is_err()
                {
                    break 1006;
                }
            }
            received = recv_node(&mut node) => {
                match received {
                    proxy::Received::Frame(proxy::Frame::Text(text)) => {
                        if is_internal_reply(&text) {
                            continue;
                        }
                        if sink.send(Message::Text(text)).await.is_err() {
                            break 1006;
                        }
                    }
                    proxy::Received::Frame(proxy::Frame::Binary(bytes)) => {
                        if sink.send(Message::Binary(bytes)).await.is_err() {
                            break 1006;
                        }
                    }
                    proxy::Received::Closed(_) => {
                        // Node went away (restart): end the session so the Hub reconnects.
                        let _ = sink.send(Message::Close(Some(CloseFrame {
                            code: CloseCode::Restart, reason: "".into() }))).await;
                        break 1012;
                    }
                }
            }
            incoming = source.next() => {
                let text = match incoming {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Some(upstream) = node.as_mut() {
                            let _ = upstream.send(proxy::Frame::Binary(bytes)).await;
                        }
                        continue;
                    }
                    Some(Ok(Message::Close(frame))) => {
                        break frame.map(|f| u16::from(f.code)).unwrap_or(1005);
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(_)) | None => break 1006,
                };
                let parsed: Option<Value> = serde_json::from_str(&text).ok();
                let message = parsed
                    .as_ref()
                    .filter(|v| v.get("type").and_then(Value::as_str) == Some("session"))
                    .and_then(|v| v.get("message"));
                match route(message, &authz) {
                    Route::Forward => {
                        if let Some(upstream) = node.as_mut() {
                            let _ = upstream.send(proxy::Frame::Text(text)).await;
                        } else if let Some(reply) = {
                            let granted = permissions.borrow().clone();
                            native_reply(&text, &granted)
                        } {
                            // No worker: the hello and transport ping are answered here.
                            if sink.send(Message::Text(reply)).await.is_err() {
                                break 1006;
                            }
                        }
                    }
                    Route::Denied(reply) => {
                        if let Some(reply) = reply {
                            if sink.send(Message::Text(reply.to_string())).await.is_err() {
                                break 1006;
                            }
                        }
                    }
                    Route::Execution => {
                        let message = message.cloned().unwrap_or(Value::Null);
                        let (executions, tx) = (executions.clone(), out_tx.clone());
                        tokio::spawn(async move {
                            let reply = if message["type"] == "hub.execution.control.request" {
                                executions::control_response(executions, message).await
                            } else {
                                executions::create_response(executions, message).await
                            };
                            let _ = tx.send(session_frame(reply)).await;
                        });
                    }
                    Route::Agent => {
                        let message = message.cloned().unwrap_or(Value::Null);
                        match ctx.hub.dispatch(&message, &agent_conn) {
                            agents::Dispatch::Now(frames) => {
                                for frame in frames {
                                    let _ = out_tx.send(frame.to_string()).await;
                                }
                            }
                            agents::Dispatch::Later(future) => {
                                let tx = out_tx.clone();
                                tokio::spawn(async move {
                                    for frame in future.await {
                                        let _ = tx.send(frame.to_string()).await;
                                    }
                                });
                            }
                        }
                    }
                }
            }
        }
    };
    super::set_internal_sender(&daemon_id, None);
    if let Some(node) = node.as_mut() {
        node.close().await;
    }
    closed(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn execute_only() -> SessionAuthorization {
        authorization(&["hub.execute".to_string()])
    }

    #[test]
    fn executions_need_the_hub_execute_grant() {
        let create = json!({ "type": "hub.execution.agent.create.request", "requestId": "c1" });
        assert_eq!(route(Some(&create), &execute_only()), Route::Execution);
        let none = authorization(&[]);
        let Route::Denied(Some(reply)) = route(Some(&create), &none) else {
            panic!("expected a denial");
        };
        assert_eq!(
            reply["message"]["payload"]["error"],
            json!("Session is not authorized for hub.execution.agent.create.request")
        );
    }

    #[test]
    fn agent_rpcs_follow_the_grant_and_the_rest_goes_to_node() {
        let steer = json!({ "type": "send_agent_message_request", "requestId": "s",
                            "agentId": "a", "text": "x" });
        let Route::Denied(Some(reply)) = route(Some(&steer), &execute_only()) else {
            panic!("expected a denial");
        };
        assert_eq!(
            reply["message"]["payload"],
            json!({ "requestId": "s", "requestType": "send_agent_message_request",
                    "error": "Session is not authorized for send_agent_message_request",
                    "code": "access_denied" })
        );
        let write = authorization(&["workspace.write".into(), "workspace.read".into()]);
        assert_eq!(route(Some(&steer), &write), Route::Agent);
        let validate = json!({ "type": "hub.execution.agent.validate.request", "requestId": "v" });
        assert_eq!(route(Some(&validate), &execute_only()), Route::Forward);
        assert_eq!(route(None, &execute_only()), Route::Forward);
    }

    #[test]
    fn internal_replies_are_recognised() {
        let reply = json!({ "type": "session", "message": { "type": "archive_workspace_response",
            "payload": { "requestId": format!("{INTERNAL_PREFIX}1") } } });
        assert!(is_internal_reply(&reply.to_string()));
        let other = json!({ "type": "session", "message": { "type": "x",
            "payload": { "requestId": "r" } } });
        assert!(!is_internal_reply(&other.to_string()));
    }
}
