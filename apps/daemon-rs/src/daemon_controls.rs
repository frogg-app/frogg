//! Host-control RPCs this daemon answers the way Node does when its runtime has no such
//! service (daemon-session.ts / session.ts), with no worker linked:
//!
//! - `daemon.service.*`: no `daemonRuntimeConfig.service` (`daemonService` stays `false`).
//! - `daemon.dev_daemon.*`: only with no FROGG_HOME; otherwise `dev_daemon.rs` serves them.
//! - `daemon.web_ui.*`: no `webUi` server (`webUiControl` is not advertised); the bundled web
//!   client is served in-process (`FROGG_RS_WEB_UI_DIST`), not as a separately controlled one.
//! - `list_available_editors_request` / `open_in_editor_request`: the legacy editor RPCs,
//!   which Node answers with a fixed "moved to the desktop app" error.

use serde_json::{json, Value};

const SERVICE_UNAVAILABLE: &str = "Background-service management is not available on this daemon.";
const DEV_DAEMON_UNAVAILABLE: &str =
    "Development daemon management is not available on this daemon.";
const WEB_UI_UNAVAILABLE: &str = "The web client is not available on this daemon.";
const EDITOR_MOVED: &str =
    "Editor opening moved to the desktop app and is no longer supported by the daemon";

/// Cheap pre-check on the raw frame before parsing.
pub fn may_claim(raw: &str) -> bool {
    raw.contains("daemon.service.")
        || raw.contains("daemon.dev_daemon.")
        || raw.contains("daemon.web_ui.")
        || raw.contains("editor")
}

/// The session message answering `message`, or None when it is not one of these.
pub fn handle(message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?;
    let rpc_error = |error: &str, code: Option<&str>| {
        let mut payload = json!({ "requestId": request_id, "requestType": kind, "error": error });
        if let Some(code) = code {
            payload["code"] = json!(code);
        }
        json!({ "type": "rpc_error", "payload": payload })
    };
    let response = |payload: Value| json!({ "type": kind.replace(".request", ".response"), "payload": payload });
    Some(match kind {
        "daemon.service.get_status.request" => response(json!({
            "requestId": request_id, "status": null, "error": SERVICE_UNAVAILABLE,
        })),
        "daemon.service.install.request" => response(json!({
            "requestId": request_id, "accepted": false, "restarting": false,
            "error": SERVICE_UNAVAILABLE,
        })),
        "daemon.dev_daemon.get_status.request" => rpc_error(DEV_DAEMON_UNAVAILABLE, None),
        "daemon.dev_daemon.start.request"
        | "daemon.dev_daemon.stop.request"
        | "daemon.dev_daemon.rebuild.request" => {
            response(json!({ "requestId": request_id, "error": DEV_DAEMON_UNAVAILABLE }))
        }
        "daemon.web_ui.get_status.request"
        | "daemon.web_ui.update.request"
        | "daemon.web_ui.start.request"
        | "daemon.web_ui.stop.request" => rpc_error(WEB_UI_UNAVAILABLE, Some("unsupported")),
        "list_available_editors_request" => json!({
            "type": "list_available_editors_response",
            "payload": { "requestId": request_id, "editors": [], "error": EDITOR_MOVED },
        }),
        "open_in_editor_request" => json!({
            "type": "open_in_editor_response",
            "payload": { "requestId": request_id, "error": EDITOR_MOVED },
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(kind: &str) -> Value {
        handle(&json!({ "type": kind, "requestId": "r" })).unwrap()
    }

    #[test]
    fn answers_like_node_without_the_services() {
        let s = ask("daemon.service.get_status.request");
        assert_eq!(s["type"], "daemon.service.get_status.response");
        assert_eq!(s["payload"]["status"], Value::Null);
        assert_eq!(s["payload"]["error"], SERVICE_UNAVAILABLE);
        let i = ask("daemon.service.install.request");
        assert_eq!(i["payload"]["accepted"], false);
        assert_eq!(i["payload"]["restarting"], false);
        let g = ask("daemon.dev_daemon.get_status.request");
        assert_eq!(g["type"], "rpc_error");
        assert_eq!(
            g["payload"]["requestType"],
            "daemon.dev_daemon.get_status.request"
        );
        let r = ask("daemon.dev_daemon.rebuild.request");
        assert_eq!(r["type"], "daemon.dev_daemon.rebuild.response");
        assert_eq!(r["payload"]["error"], DEV_DAEMON_UNAVAILABLE);
        let w = ask("daemon.web_ui.start.request");
        assert_eq!(w["type"], "rpc_error");
        assert_eq!(w["payload"]["code"], "unsupported");
        let e = ask("list_available_editors_request");
        assert_eq!(e["type"], "list_available_editors_response");
        assert_eq!(e["payload"]["editors"], json!([]));
        assert_eq!(
            ask("open_in_editor_request")["type"],
            "open_in_editor_response"
        );
        assert!(handle(&json!({ "type": "ping", "requestId": "r" })).is_none());
    }
}
