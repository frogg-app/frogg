//! Hub relationships and executions (`server/hub/`), native with
//! `FROGG_RS_NATIVE_AGENTS`: the agents a Hub creates are native agents, so the
//! relationship (its file, enrollment, socket and permissions) and the
//! executions it runs live here too. What else a Hub may ask goes to Node when
//! one runs, else to this front's own `/ws`, over the Hub session's upstream.
//!
//! - `hub.management.daemon.{connect,get_status,disconnect,permissions.update}.request`
//!   from a client: [`handle_management`].
//! - `hub.execution.agent.{create,validate}.request` and `hub.execution.control.request`
//!   from the Hub: [`link`].

pub mod executions;
pub mod link;
pub mod record;
pub mod relationship;
pub mod remote;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};
use tokio::sync::mpsc;

use executions::{ArchiveWorkspace, Executions};
use relationship::Controller;

/// Client requests this module answers.
pub const MANAGEMENT: &[&str] = &[
    "hub.management.daemon.connect.request",
    "hub.management.daemon.get_status.request",
    "hub.management.daemon.disconnect.request",
    "hub.management.daemon.permissions.update.request",
];

static GLOBAL: OnceLock<Arc<Controller>> = OnceLock::new();
type InternalSenders = Mutex<HashMap<String, mpsc::Sender<String>>>;
static INTERNAL: OnceLock<InternalSenders> = OnceLock::new();

pub fn global() -> Option<Arc<Controller>> {
    GLOBAL.get().cloned()
}

pub fn claims(message: &Value) -> bool {
    message
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| MANAGEMENT.contains(&t))
}

/// The open Hub session's channel, for requests this front makes of Node in it.
pub(crate) fn set_internal_sender(daemon_id: &str, sender: Option<mpsc::Sender<String>>) {
    let senders = INTERNAL.get_or_init(Mutex::default);
    let mut senders = senders.lock().unwrap();
    match sender {
        Some(sender) => {
            senders.insert(daemon_id.to_string(), sender);
        }
        None => {
            senders.remove(daemon_id);
        }
    }
}

fn internal_sender(daemon_id: &str) -> Option<mpsc::Sender<String>> {
    INTERNAL.get()?.lock().unwrap().get(daemon_id).cloned()
}

/// `archiveWorkspaceByIdExternal` for an `archive` control: the native workspace
/// archive when this front owns workspaces; otherwise the agents here and the
/// workspace by Node, asked in the Hub's own session.
fn archive_workspace(hub: Arc<crate::agents::Hub>, daemon_id: String) -> ArchiveWorkspace {
    Arc::new(move |workspace_id: String, request_id: String| {
        let (hub, daemon_id) = (hub.clone(), daemon_id.clone());
        Box::pin(async move {
            if let Some(registry) = crate::workspaces::registry::global() {
                let deps = crate::workspaces::archive::Deps {
                    registry,
                    ctx: crate::workspaces::git::Ctx::load(),
                    hub: Some(hub),
                    conn: None,
                };
                let message = json!({ "type": "archive_workspace_request",
                    "workspaceId": workspace_id, "requestId": request_id });
                crate::workspaces::archive::handle(&message, deps).await;
                return Ok(());
            }
            hub.archive_workspace_agents(&workspace_id);
            let Some(tx) = internal_sender(&daemon_id) else {
                return Err("The Hub session to archive the workspace in is closed".into());
            };
            let message = json!({ "type": "archive_workspace_request",
                "workspaceId": workspace_id,
                "requestId": format!("{}{}", link::INTERNAL_PREFIX, uuid::Uuid::new_v4()) });
            let frame = json!({ "type": "session", "message": message }).to_string();
            tx.send(frame)
                .await
                .map_err(|_| "The Hub session to archive the workspace in is closed".to_string())
        })
    })
}

fn public_key(home: &Path) -> String {
    std::fs::read_to_string(home.join("daemon-keypair.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| {
            v.get("publicKeyB64")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            crate::relay::config::load_or_create_key_pair(home)
                .map(|pair| crate::relay::crypto::export_key(&pair.public_key))
        })
        .unwrap_or_default()
}

/// Starts the relationship controller (native agents only).
pub fn install(
    home: &Path,
    server_id: &str,
    hostname: &str,
    hub: Arc<crate::agents::Hub>,
    node: Option<Arc<crate::live::LiveCtx>>,
) {
    let ctx = Arc::new(link::LinkCtx {
        hub: hub.clone(),
        node: node
            .as_ref()
            .map(|n| (n.secret.clone(), n.upstream.clone())),
        front: Box::new(crate::relay::transport::front_ws_url),
    });
    let permissions_node = node.clone();
    let controller = Controller::new(relationship::Options {
        home: home.to_path_buf(),
        hostname: hostname.to_string(),
        server_id: server_id.to_string(),
        daemon_public_key: public_key(home),
        remote: Arc::new(remote::DirectRemote),
        retry: relationship::default_retry(),
        attach: Arc::new(move |attach| link::spawn(ctx.clone(), attach)),
        executions: Arc::new(move |daemon_id| {
            Executions::new(
                daemon_id,
                hub.clone(),
                archive_workspace(hub.clone(), daemon_id.into()),
            )
        }),
        permissions_changed: Arc::new(move |principal, permissions| {
            let Some(node) = permissions_node.clone() else {
                return;
            };
            tokio::spawn(async move {
                let Some(url) = node.upstream.borrow().clone() else {
                    return;
                };
                let body = json!({ "principalId": principal, "permissions": permissions });
                let header = (crate::http_proxy::FRONT_SECRET_HEADER, node.secret.as_str());
                let _ = node
                    .proxy
                    .post_json_timeout(
                        &url,
                        "/internal/front/hub-permissions",
                        header,
                        &body,
                        std::time::Duration::from_secs(10),
                    )
                    .await;
            });
        }),
    });
    if GLOBAL.set(controller.clone()).is_ok() {
        tokio::spawn(async move { controller.start().await });
    }
}

fn strings(message: &Value, key: &str) -> Vec<String> {
    message
        .get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// `DaemonSession.handleHubRelationshipRequest`: the reply message.
pub async fn handle_management(controller: Option<Arc<Controller>>, message: &Value) -> Value {
    let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
    let request_id = message["requestId"].clone();
    let result: Result<Value, String> = async {
        let controller =
            controller.ok_or_else(|| "Hub relationship management is unavailable".to_string())?;
        match kind {
            "hub.management.daemon.connect.request" => {
                let status = controller
                    .connect(
                        message["hubUrl"].as_str().unwrap_or(""),
                        message["token"].as_str().unwrap_or(""),
                        &strings(message, "permissions"),
                    )
                    .await?;
                Ok(json!({ "type": "hub.management.daemon.connect.response",
                           "payload": { "requestId": request_id, "status": status } }))
            }
            "hub.management.daemon.permissions.update.request" => {
                let status = controller
                    .update_permissions(&strings(message, "grant"), &strings(message, "revoke"))
                    .await?;
                Ok(json!({ "type": "hub.management.daemon.permissions.update.response",
                           "payload": { "requestId": request_id, "status": status } }))
            }
            "hub.management.daemon.disconnect.request" => {
                let force = message.get("force").and_then(Value::as_bool).unwrap_or(false);
                let (status, warning) = controller.disconnect(force).await;
                let mut payload = json!({ "requestId": request_id, "status": status });
                if let Some(warning) = warning {
                    payload["warning"] = json!(warning);
                }
                Ok(json!({ "type": "hub.management.daemon.disconnect.response", "payload": payload }))
            }
            _ => Ok(json!({ "type": "hub.management.daemon.get_status.response",
                            "payload": { "requestId": request_id, "status": controller.status() } })),
        }
    }
    .await;
    result.unwrap_or_else(|error| {
        tracing::error!(%error, "Failed to handle Hub relationship request");
        json!({ "type": "rpc_error", "payload": {
            "requestId": request_id, "requestType": kind, "error": error, "code": "handler_error",
        }})
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn management_without_a_controller_is_a_handler_error() {
        let message =
            json!({ "type": "hub.management.daemon.get_status.request", "requestId": "r" });
        assert!(claims(&message));
        assert_eq!(
            handle_management(None, &message).await,
            json!({ "type": "rpc_error", "payload": { "requestId": "r",
                "requestType": "hub.management.daemon.get_status.request",
                "error": "Hub relationship management is unavailable", "code": "handler_error" } })
        );
        assert!(!claims(&json!({ "type": "hub.execution.control.request" })));
    }

    #[tokio::test]
    async fn get_status_reports_not_connected() {
        let home = std::env::temp_dir().join(format!("frogg-hubmgmt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let hub = crate::agents::Hub::load(&home);
        let controller = Controller::new(relationship::Options {
            home: home.clone(),
            hostname: "h".into(),
            server_id: "s".into(),
            daemon_public_key: "k".into(),
            remote: Arc::new(remote::DirectRemote),
            retry: relationship::default_retry(),
            attach: Arc::new(|_| {}),
            executions: Arc::new(move |id| {
                Executions::new(id, hub.clone(), archive_workspace(hub.clone(), id.into()))
            }),
            permissions_changed: Arc::new(|_, _| {}),
        });
        let message =
            json!({ "type": "hub.management.daemon.get_status.request", "requestId": "r" });
        assert_eq!(
            handle_management(Some(controller), &message).await,
            json!({ "type": "hub.management.daemon.get_status.response", "payload": {
                "requestId": "r", "status": { "state": "not_connected", "daemonId": null,
                "hubOrigin": null, "permissions": [], "connectedAt": null, "lastError": null } } })
        );
    }
}
