//! Port of `tailscale/node-status.ts` and `parseTailscaleStatus`: the machine's Tailscale node
//! from `tailscale status --json`, cached and refreshed hourly; None when Tailscale is absent.

use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const REFRESH: Duration = Duration::from_secs(60 * 60);
const TIMEOUT: Duration = Duration::from_secs(5);

/// `parseTailscaleStatus`: `{ online, dnsName?, keyExpiry }` or None.
pub fn parse_status(doc: &Value) -> Option<Value> {
    let me = doc.get("Self").filter(|s| s.is_object())?;
    let dns = me
        .get("DNSName")
        .and_then(Value::as_str)
        .map(|d| d.strip_suffix('.').unwrap_or(d))
        .unwrap_or("");
    let expiry = me
        .get("KeyExpiry")
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty() && !e.starts_with("0001-"));
    let mut out =
        json!({ "online": doc.get("BackendState").and_then(Value::as_str) == Some("Running") });
    if !dns.is_empty() {
        out["dnsName"] = json!(dns);
    }
    out["keyExpiry"] = json!(expiry);
    Some(out)
}

fn candidates() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &[
            "tailscale",
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ]
    } else if cfg!(windows) {
        &["tailscale", "C:\\Program Files\\Tailscale\\tailscale.exe"]
    } else {
        &["tailscale"]
    }
}

pub async fn run_tailscale() -> Option<String> {
    for bin in candidates() {
        let mut cmd = tokio::process::Command::new(bin);
        cmd.args(["status", "--json"]).kill_on_drop(true);
        if let Ok(Ok(out)) = tokio::time::timeout(TIMEOUT, cmd.output()).await {
            // Like execFile: a non-zero exit still counts when it printed status.
            if !out.stdout.is_empty() {
                return Some(String::from_utf8_lossy(&out.stdout).into_owned());
            }
        }
    }
    None
}

#[derive(Default)]
pub struct Monitor {
    current: Mutex<Option<Value>>,
}

impl Monitor {
    pub fn get(&self) -> Option<Value> {
        self.current.lock().unwrap().clone()
    }

    /// Applies one reading; true when it changed.
    pub fn apply(&self, raw: Option<&str>) -> bool {
        let next = raw
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
            .and_then(|v| parse_status(&v));
        let mut cur = self.current.lock().unwrap();
        let changed = *cur != next;
        *cur = next;
        changed
    }

    pub fn start(self: &Arc<Self>, on_change: impl Fn(Option<Value>) + Send + 'static) {
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let raw = run_tailscale().await;
                let Some(m) = me.upgrade() else { return };
                if m.apply(raw.as_deref()) {
                    on_change(m.get());
                }
                drop(m);
                tokio::time::sleep(REFRESH).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_like_node() {
        let doc = json!({"BackendState": "Running", "Self": {"DNSName": "box.tail.ts.net.", "KeyExpiry": "2027-01-01T00:00:00Z"}});
        assert_eq!(
            parse_status(&doc),
            Some(
                json!({"online": true, "dnsName": "box.tail.ts.net", "keyExpiry": "2027-01-01T00:00:00Z"})
            )
        );
        let off = json!({"BackendState": "Stopped", "Self": {"KeyExpiry": "0001-01-01T00:00:00Z"}});
        assert_eq!(
            parse_status(&off),
            Some(json!({"online": false, "keyExpiry": null}))
        );
        assert_eq!(parse_status(&json!({"BackendState": "Running"})), None);
        let m = Monitor::default();
        assert!(!m.apply(None));
        assert!(m.apply(Some(&doc.to_string())));
        assert!(!m.apply(Some(&doc.to_string())));
        assert!(m.apply(Some("not json")));
        assert_eq!(m.get(), None);
    }
}
