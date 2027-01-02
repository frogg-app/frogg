//! Sandboxes: a project shared as a daemon of its own in a container (`docs/plans/guest-access.md`).
//! This is the owner's side: the `guests.*` requests, the copy of the project, the container, the
//! model gateway, the way out and the tunnel. What runs inside is `guest_daemon/`.
//!
//! Everything a sandbox reaches on the host is a unix socket made here. Any step that fails means
//! no sandbox: nothing falls back to running on the host.

pub mod accounts;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod models;

#[cfg(target_os = "linux")]
mod clone;
#[cfg(target_os = "linux")]
mod cloudflare;
#[cfg(target_os = "linux")]
mod connect;
#[cfg(target_os = "linux")]
mod container;
#[cfg(target_os = "linux")]
mod disk;
#[cfg(target_os = "linux")]
mod egress;
#[cfg(target_os = "linux")]
mod gateway;
#[cfg(target_os = "linux")]
mod manager;
#[cfg(target_os = "linux")]
mod policy;
#[cfg(target_os = "linux")]
mod probe;
#[cfg(target_os = "linux")]
mod records;
#[cfg(target_os = "linux")]
mod sock;
#[cfg(target_os = "linux")]
mod spend;
#[cfg(target_os = "linux")]
mod tunnel;

use std::path::Path;

use serde_json::{json, Value};

const TYPES: &[&str] = &[
    "guests.create.request",
    "guests.domain.cancel.request",
    "guests.domain.connect.request",
    "guests.domain.disconnect.request",
    "guests.domain.get.request",
    "guests.list.request",
    "guests.remove.request",
    "guests.set_password.request",
    "guests.start.request",
    "guests.stop.request",
];

pub fn claims(kind: &str) -> bool {
    TYPES.contains(&kind)
}

/// Takes over the sandboxes of this home, and starts those that ran. `enabled` is the brand's
/// `guestAccess.enabled`; nothing at run time can change it.
pub fn init(enabled: bool, home: &Path) {
    #[cfg(target_os = "linux")]
    manager::init(enabled, home);
    #[cfg(not(target_os = "linux"))]
    let _ = (enabled, home);
}

/// Whether this daemon can run sandboxes at all (`server_info.features.guestAccess`).
pub fn available() -> bool {
    cfg!(target_os = "linux") && crate::branding::GUEST_ACCESS_ENABLED
}

/// Stops every sandbox, before the daemon leaves.
pub async fn shutdown() {
    #[cfg(target_os = "linux")]
    if let Some(guests) = manager::global() {
        guests.shutdown().await;
    }
}

/// Answers a `guests.*` request. `owner` is the role the caller's device has now. It is checked
/// here as well as by the session's own gate: a sandbox holds copies of the owner's sign-ins.
pub async fn handle(message: &Value, device: Option<&str>, owner: bool) -> Value {
    if !owner {
        return reply(
            message,
            Err("Only an owner device can manage sandboxes".into()),
        );
    }
    #[cfg(target_os = "linux")]
    let result = match manager::global() {
        Some(guests) => guests.handle(message, device).await,
        None => Err("Sandboxes are not available on this daemon".into()),
    };
    #[cfg(not(target_os = "linux"))]
    let result: Result<Value, String> = {
        let _ = device;
        Err("Sandboxes need a daemon on Linux with Docker".into())
    };
    reply(message, result)
}

fn reply(message: &Value, result: Result<Value, String>) -> Value {
    let kind = message["type"].as_str().unwrap_or("");
    let mut payload = json!({ "requestId": message["requestId"], "error": null });
    match result {
        Ok(Value::Object(fields)) => payload.as_object_mut().expect("object").extend(fields),
        Ok(_) => {}
        Err(error) => {
            let list = kind == "guests.list.request";
            payload[if list { "guests" } else { "guest" }] =
                if list { json!([]) } else { json!(null) };
            payload["error"] = json!(error);
        }
    }
    json!({ "type": crate::device_rpc::response_kind(kind), "payload": payload })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_an_owner_is_answered() {
        for kind in TYPES {
            let ask = json!({ "type": kind, "requestId": "r" });
            let reply = handle(&ask, Some("crd_x"), false).await;
            let error = reply["payload"]["error"].as_str().unwrap();
            assert!(error.contains("owner"), "{kind}: {error}");
            assert_eq!(reply["type"], crate::device_rpc::response_kind(kind));
        }
    }
}
