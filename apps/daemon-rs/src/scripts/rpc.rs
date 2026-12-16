//! The script RPCs (`workspace.script.list/start/stop`, `start_workspace_script_request`),
//! answered by the native script owner when it is installed (`session.ts` handlers).

use serde_json::{json, Value};

use crate::workspaces::{has_str, Outcome};

const TYPES: [&str; 4] = [
    "workspace.script.list.request",
    "workspace.script.start.request",
    "workspace.script.stop.request",
    "start_workspace_script_request",
];

/// Ours when scripts are native and the request is well formed; otherwise Node answers.
pub fn claims(message: &Value) -> bool {
    let Some(kind) = message.get("type").and_then(Value::as_str) else {
        return false;
    };
    TYPES.contains(&kind)
        && super::service::global().is_some()
        && has_str(message, "requestId")
        && has_str(message, "workspaceId")
        && (kind == "workspace.script.list.request" || has_str(message, "scriptName"))
}

pub async fn handle(message: &Value) -> Option<Outcome> {
    let scripts = super::service::global()?;
    let kind = message.get("type")?.as_str()?;
    let text = |k: &str| message.get(k).and_then(Value::as_str).unwrap_or_default();
    let (request_id, workspace_id, script_name) =
        (text("requestId"), text("workspaceId"), text("scriptName"));
    let outcome = match kind {
        "workspace.script.list.request" => {
            let (scripts, error) = match scripts.payloads_for(workspace_id).await {
                Ok(list) => (json!(list), Value::Null),
                Err(e) => (json!([]), json!(e)),
            };
            Outcome::reply(
                "workspace.script.list.response",
                json!({ "requestId": request_id, "workspaceId": workspace_id,
                        "scripts": scripts, "error": error }),
            )
        }
        "workspace.script.start.request" | "workspace.script.stop.request" => {
            let start = kind == "workspace.script.start.request";
            let result = if start {
                scripts.start(workspace_id, script_name).await
            } else {
                scripts.stop(workspace_id, script_name).await
            };
            let (script, error) = match result {
                Ok(script) => (script, Value::Null),
                Err(e) => (Value::Null, json!(e)),
            };
            Outcome::reply(
                if start {
                    "workspace.script.start.response"
                } else {
                    "workspace.script.stop.response"
                },
                json!({ "requestId": request_id, "workspaceId": workspace_id,
                        "scriptName": script_name, "script": script, "error": error }),
            )
        }
        _ => {
            let (terminal_id, error) = match scripts.launch(workspace_id, script_name).await {
                Ok(id) => {
                    scripts.publish(workspace_id).await;
                    (json!(id), Value::Null)
                }
                Err(e) => {
                    tracing::error!(workspace_id, script_name, error = %e, "Failed to start workspace script");
                    (Value::Null, json!(e))
                }
            };
            Outcome::reply(
                "start_workspace_script_response",
                json!({ "requestId": request_id, "workspaceId": workspace_id,
                        "scriptName": script_name, "terminalId": terminal_id, "error": error }),
            )
        }
    };
    Some(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_requests_to_node_without_a_native_owner() {
        let message =
            json!({"type":"workspace.script.list.request","requestId":"r","workspaceId":"w"});
        assert!(!claims(&message));
    }
}
