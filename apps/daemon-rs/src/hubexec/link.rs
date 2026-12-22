//! The Hub's session over the socket this daemon opened to it. Hub executions
//! (create, validate and control) and native agent RPCs are answered here;
//! everything else goes to an upstream session with the relationship's grant: Node's,
//! attached as the Hub's external socket, or with no Node this front's own `/ws`,
//! which admits it by a one-time ticket. That session does the hello, `server_info`
//! and the workspace, file and terminal requests.
//!
//! The grant is checked here in both directions, as 1.7 did (`SessionAuthorization`):
//! a request the Hub may not make goes no further, and a frame it may not see is dropped.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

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
use crate::standalone;

/// Requests this front sends Node on the Hub's behalf; their replies are not the Hub's.
pub const INTERNAL_PREFIX: &str = "hub-exec-internal-";

/// What a Hub session needs from the daemon around it.
pub struct LinkCtx {
    pub hub: Arc<agents::Hub>,
    /// The worker's session channel (secret, upstream URL); None: native only.
    pub node: Option<(String, watch::Receiver<Option<String>>)>,
    /// This front's own `/ws`, once it listens.
    pub front: Box<dyn Fn() -> Option<String> + Send + Sync>,
}

type Grant = watch::Receiver<Vec<String>>;

/// Hub sessions being dialled into this front's own `/ws`, by one-time ticket. A ticket is a
/// random id that never leaves this process but for that dial.
static TICKETS: LazyLock<Mutex<HashMap<String, Grant>>> = LazyLock::new(Mutex::default);

/// The grant a dial presenting `ticket` stands for; good once.
pub fn redeem(ticket: &str) -> Option<Grant> {
    TICKETS.lock().unwrap().remove(ticket)
}

/// Requests and frames added since 1.7: a Hub's grant does not cover them.
const SINCE_1_7: &[&str] = &[
    "agent.processes.list.request",
    "agent.processes.unload_idle.request",
    "agent.processes.warning",
    "plugins.get_logs.request",
    "plugins.policy.set.request",
    "project.marketplace.add.request",
    "project.marketplace.list.request",
    "project.marketplace.set_installed.request",
    "provider.mcp.add.request",
    "provider.mcp.list.request",
    "provider.mcp.remove.request",
];

fn may_ask(authz: &SessionAuthorization, kind: &str) -> bool {
    let native = authz::NATIVE_INBOUND.iter().any(|(op, _, _)| *op == kind);
    authz.allows_inbound(kind) && !native && !SINCE_1_7.contains(&kind)
}

/// Whether the Hub may get this text frame. `server_info` and transport frames always go.
fn may_see(authz: &SessionAuthorization, text: &str) -> bool {
    let Some(raw) = crate::envelope::peek(text)
        .filter(|p| p.kind == "session")
        .and_then(|p| p.message)
    else {
        return true;
    };
    #[derive(serde::Deserialize)]
    struct Head<'a> {
        #[serde(rename = "type", borrow)]
        kind: std::borrow::Cow<'a, str>,
        #[serde(borrow, default)]
        payload: Option<&'a serde_json::value::RawValue>,
    }
    #[derive(serde::Deserialize)]
    struct Status<'a> {
        #[serde(borrow)]
        status: std::borrow::Cow<'a, str>,
    }
    let Ok(head) = serde_json::from_str::<Head>(raw.get()) else {
        return false;
    };
    let server_info = || {
        let payload = head.payload.map_or("", |p| p.get());
        serde_json::from_str::<Status>(payload).is_ok_and(|s| s.status == "server_info")
    };
    (authz.allows_outbound(&head.kind) && !SINCE_1_7.contains(&&*head.kind))
        || (head.kind == "status" && server_info())
}

pub fn authorization(permissions: &[String]) -> SessionAuthorization {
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
    /// For the upstream session, which answers requests nobody knows.
    Forward,
    /// Refused here, with the reply when the request has an id.
    Denied(Option<Value>),
}

/// Routes a text frame from the Hub by its session message type and the
/// relationship's grant.
pub fn route(message: Option<&Value>, authz: &SessionAuthorization) -> Route {
    let Some(message) = message else {
        return Route::Forward;
    };
    let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
    let native = match kind {
        "hub.execution.agent.create.request"
        | "hub.execution.agent.validate.request"
        | "hub.execution.control.request" => Route::Execution,
        _ if agents::claims(message) => Route::Agent,
        _ => Route::Forward,
    };
    if authz::requirement(kind).is_none() || may_ask(authz, kind) {
        return native;
    }
    let request_id = message.get("requestId").and_then(Value::as_str);
    Route::Denied(request_id.map(|id| authz::access_denied(id, kind)))
}

/// The Hub session's `hello` (answered with `server_info` at the relationship's grant;
/// a Hub session acts as owner, `TRANSPORT_DEFAULT_ROLE`) and transport `ping`, when no
/// upstream session could be opened. None for anything else.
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

/// A session on this front's own `/ws`, as the daemon has no Node to give it one.
async fn dial_front(ctx: &LinkCtx, attach: &Attach) -> Option<proxy::Upstream> {
    // The relationship is restored before the daemon listens.
    let listening = async {
        loop {
            match (ctx.front)() {
                Some(url) => return url,
                None => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
    };
    let url = tokio::time::timeout(std::time::Duration::from_secs(60), listening)
        .await
        .ok()?;
    let ticket = uuid::Uuid::new_v4().to_string();
    let grant = attach.permissions.clone();
    TICKETS.lock().unwrap().insert(ticket.clone(), grant);
    let dialled = proxy::Upstream::connect_hub_loopback(&url, &ticket).await;
    redeem(&ticket);
    let mut upstream = dialled
        .map_err(|error| tracing::warn!(%error, "Hub session: this daemon refused its own dial"))
        .ok()?;
    // A legacy Hub sends no hello; Node bootstraps its session (`frontHubHello`), and so
    // does this front.
    if !attach.session_v1 {
        let hello = legacy_hello(&attach.daemon_id);
        upstream.send(proxy::Frame::Text(hello)).await;
    }
    Some(upstream)
}

fn legacy_hello(daemon_id: &str) -> String {
    json!({ "type": "hello", "clientId": format!("hub:{daemon_id}"),
        "clientType": "hub", "protocolVersion": 1 })
    .to_string()
}

async fn dial(ctx: &LinkCtx, attach: &Attach, conn: &str) -> Option<proxy::Upstream> {
    let Some((secret, upstream)) = ctx.node.as_ref() else {
        return dial_front(ctx, attach).await;
    };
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
    let mut node = dial(&ctx, &attach, &conn).await;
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

    if node.is_none() && !session_v1 {
        let info = native_reply(&legacy_hello(&daemon_id), &permissions.borrow());
        if let Some(info) = info {
            let _ = sink.send(Message::Text(info)).await;
        }
    }
    // `replayState`: the Hub learns every agent it owns as the session starts.
    for (execution, agent_id, agent) in ctx.hub.owned_agents(&daemon_id) {
        let update = json!({ "type": "hub.execution.agent.update", "payload": {
            "executionId": execution, "agentId": agent_id, "agent": agent } });
        let frame = session_frame(update);
        if may_see(&authz, &frame) && sink.send(Message::Text(frame)).await.is_err() {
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
                } else if may_see(&authz, &text) && sink.send(Message::Text(text)).await.is_err() {
                    break 1006;
                }
            }
            event = events.recv() => {
                // Events the Hub never got: it reconnects and resyncs.
                let Ok(event) = event else {
                    tracing::warn!("ending a Hub session that fell behind on agent events");
                    let _ = sink.send(Message::Close(Some(CloseFrame {
                        code: CloseCode::Restart, reason: "".into() }))).await;
                    break 1012;
                };
                if let Some(message) = project_event(&ctx.hub, &daemon_id, &event) {
                    let frame = session_frame(message);
                    if may_see(&authz, &frame) && sink.send(Message::Text(frame)).await.is_err() {
                        break 1006;
                    }
                } else if authz.allows_permission(authz::Permission::WorkspaceRead)
                    && agent_conn.lock().unwrap().accepts(&event)
                {
                    let mut ok = true;
                    for frame in event.frames() {
                        if may_see(&authz, frame) && sink.send(Message::Text(frame.to_owned())).await.is_err() {
                            ok = false;
                            break;
                        }
                    }
                    if !ok {
                        break 1006;
                    }
                }
            }
            received = recv_node(&mut node) => {
                match received {
                    proxy::Received::Frame(proxy::Frame::Text(text)) => {
                        if is_internal_reply(&text) || !may_see(&authz, &text) {
                            continue;
                        }
                        if sink.send(Message::Text(text)).await.is_err() {
                            break 1006;
                        }
                    }
                    // Terminal output and file contents.
                    proxy::Received::Frame(proxy::Frame::Binary(bytes)) => {
                        if authz.allows_permission(authz::Permission::WorkspaceRead) && sink.send(Message::Binary(bytes)).await.is_err() {
                            break 1006;
                        }
                    }
                    proxy::Received::Closed(_) => {
                        // Node went away (restart), or this front ended the session (it fell
                        // behind, or said no hello): end it here too, so the Hub reconnects.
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
                        // `handleBinaryFrame`: terminal input and uploads.
                        let allowed = authz.allows_permission(authz::Permission::WorkspaceWrite);
                        if let Some(upstream) = node.as_mut().filter(|_| allowed) {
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
                            // The hello and transport ping are answered here, nothing else is.
                            native_reply(&text, &granted).or_else(|| {
                                let refused = standalone::unsupported(&message?.to_string())?;
                                Some(refused.to_string())
                            })
                        } {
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
                        let hub = ctx.hub.clone();
                        tokio::spawn(async move {
                            let reply = match message["type"].as_str() {
                                Some("hub.execution.control.request") => {
                                    executions::control_response(executions, message).await
                                }
                                Some("hub.execution.agent.validate.request") => {
                                    executions::validate_response(hub, message).await
                                }
                                _ => executions::create_response(executions, message).await,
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
    fn requests_follow_the_grant() {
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
        assert_eq!(route(Some(&validate), &execute_only()), Route::Execution);
        let files = json!({ "type": "file_explorer_request", "requestId": "f" });
        assert_eq!(route(Some(&files), &write), Route::Forward);
        assert!(matches!(
            route(Some(&files), &execute_only()),
            Route::Denied(Some(_))
        ));
        // The upstream session says it is not supported.
        let unknown = json!({ "type": "frobnicate.request", "requestId": "u" });
        assert_eq!(route(Some(&unknown), &execute_only()), Route::Forward);
        // Whatever the grant, only what a Hub could ask of 1.7.
        let everything: Vec<String> = authz::Permission::ALL
            .iter()
            .map(|p| p.as_str().to_string())
            .collect();
        let everything = authorization(&everything);
        for kind in ["device.list.request", "provider.mcp.add.request"] {
            let request = json!({ "type": kind, "requestId": "n" });
            assert!(
                matches!(route(Some(&request), &everything), Route::Denied(Some(_))),
                "{kind}"
            );
        }
        for kind in SINCE_1_7 {
            assert!(
                authz::requirement(kind).is_some() || everything.allows_outbound(kind),
                "{kind}"
            );
        }
        assert_eq!(route(None, &execute_only()), Route::Forward);
    }

    #[test]
    fn a_hub_sees_what_its_grant_covers() {
        let see =
            |authz: &SessionAuthorization, message: Value| may_see(authz, &session_frame(message));
        let reader = authorization(&["workspace.read".to_string()]);
        assert!(see(&reader, json!({ "type": "workspace_update" })));
        assert!(!see(&execute_only(), json!({ "type": "workspace_update" })));
        assert!(see(
            &execute_only(),
            json!({ "type": "rpc_error", "payload": {} })
        ));
        let status = |s: &str| json!({ "type": "status", "payload": { "status": s } });
        assert!(see(&execute_only(), status("server_info")));
        assert!(!see(&reader, status("daemon_config_changed")));
        // Not in the protocol a Hub knows.
        assert!(!see(
            &reader,
            json!({ "type": "mention.new", "payload": {} })
        ));
        assert!(!see(&reader, json!({ "type": "agent.processes.warning" })));
        assert!(may_see(&execute_only(), r#"{"type":"pong"}"#));
    }

    #[test]
    fn a_ticket_is_good_once() {
        let (_grant, rx) = watch::channel(vec!["hub.execute".to_string()]);
        TICKETS.lock().unwrap().insert("t-once".into(), rx);
        assert!(redeem("t-once").is_some());
        assert!(redeem("t-once").is_none());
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
