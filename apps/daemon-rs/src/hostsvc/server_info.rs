//! `server_info` host facts owned by the front (`FROGG_RS_NATIVE_SERVER_INFO`). Node still sends
//! the session-scoped body (role, permissions, features of the state it owns); the front is the
//! single source of the host facts it can read itself and stamps them on every `server_info`
//! frame on its way to the client: today the Tailscale node. A Tailscale change re-sends each
//! connection's last `server_info`, like Node's `broadcastServerInfoChanged`.

use super::tailscale::Monitor;
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use tokio::sync::broadcast;

pub fn enabled() -> bool {
    matches!(
        std::env::var("FROGG_RS_NATIVE_SERVER_INFO").as_deref(),
        Ok("1") | Ok("true")
    )
}

pub struct HostFacts {
    pub tailscale: Arc<Monitor>,
    changed: broadcast::Sender<()>,
}

static FACTS: OnceLock<Arc<HostFacts>> = OnceLock::new();

/// Starts the monitors once; None when the flag is off.
pub fn facts() -> Option<Arc<HostFacts>> {
    if !enabled() {
        return None;
    }
    Some(
        FACTS
            .get_or_init(|| {
                let facts = Arc::new(HostFacts {
                    tailscale: Arc::new(Monitor::default()),
                    changed: broadcast::channel(8).0,
                });
                let tx = facts.changed.clone();
                facts.tailscale.start(move |_| {
                    let _ = tx.send(());
                });
                facts
            })
            .clone(),
    )
}

impl HostFacts {
    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.changed.subscribe()
    }

    /// `Some(rewritten)` when `text` is a `server_info` status frame.
    pub fn patch(&self, text: &str) -> Option<String> {
        if !text.contains("\"server_info\"") {
            return None;
        }
        let mut frame: Value = serde_json::from_str(text).ok()?;
        let payload = frame.pointer_mut("/message/payload")?;
        if payload.get("status").and_then(Value::as_str) != Some("server_info") {
            return None;
        }
        let obj = payload.as_object_mut()?;
        match self.tailscale.get() {
            Some(ts) => {
                obj.insert("tailscale".into(), ts);
            }
            None => {
                obj.remove("tailscale");
            }
        }
        Some(frame.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_tailscale_on_server_info_only() {
        let facts = HostFacts {
            tailscale: Arc::new(Monitor::default()),
            changed: broadcast::channel(1).0,
        };
        let si = r#"{"type":"session","message":{"type":"status","payload":{"status":"server_info","serverId":"s","tailscale":{"online":true,"keyExpiry":null}}}}"#;
        let out: Value = serde_json::from_str(&facts.patch(si).unwrap()).unwrap();
        assert!(out["message"]["payload"].get("tailscale").is_none());
        facts.tailscale.apply(Some(
            r#"{"BackendState":"Running","Self":{"DNSName":"h.ts.net."}}"#,
        ));
        let out: Value = serde_json::from_str(&facts.patch(si).unwrap()).unwrap();
        assert_eq!(
            out["message"]["payload"]["tailscale"]["dnsName"],
            "h.ts.net"
        );
        assert_eq!(out["message"]["payload"]["serverId"], "s");
        assert!(facts.patch(r#"{"type":"session","message":{"type":"x","payload":{"status":"other","n":"server_info"}}}"#).is_none());
    }
}
