//! SSH hosts (#126): the desktop shell's `ssh_*` commands (src-tauri/src/ssh.rs). The system
//! OpenSSH client logs in with keys or ssh-agent; a loopback tunnel carries the daemon socket.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{invoke, is_tauri, platform, Platform};

/// Frogg Next's daemon port on the remote loopback.
pub const DEFAULT_DAEMON_PORT: u16 = 9969;

/// How to reach a host over SSH; saved on the host (`ssh` key).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshTarget {
    /// `host`, `user@host` or a `~/.ssh/config` alias.
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_port: Option<u16>,
}

impl SshTarget {
    /// `user@host:port` for labels.
    pub fn label(&self) -> String {
        let mut s = match self.user.as_deref().filter(|u| !u.is_empty()) {
            Some(u) => format!("{u}@{}", self.host),
            None => self.host.clone(),
        };
        if let Some(p) = self.ssh_port {
            s.push_str(&format!(":{p}"));
        }
        s
    }

    /// The host part alone, for naming the saved host.
    pub fn short_name(&self) -> String {
        self.host
            .rsplit('@')
            .next()
            .unwrap_or(&self.host)
            .to_owned()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    pub reachable: bool,
    pub os: Option<String>,
    pub frogg_path: Option<String>,
    pub frogg_version: Option<String>,
    pub daemon_running: Option<bool>,
    pub daemon_port: u16,
    pub error: Option<String>,
}

impl Probe {
    /// One line on what the probe found.
    pub fn summary(&self) -> String {
        if !self.reachable {
            return self
                .error
                .clone()
                .unwrap_or_else(|| "Couldn't log in".into());
        }
        let install = match (&self.frogg_path, &self.frogg_version) {
            (Some(_), Some(v)) => format!("Frogg {v} installed"),
            (Some(p), None) => format!("Frogg at {p}"),
            _ => "Frogg is not installed".into(),
        };
        let daemon = match self.daemon_running {
            Some(true) => format!("daemon running on port {}", self.daemon_port),
            Some(false) => format!("no daemon on port {}", self.daemon_port),
            None => "daemon state unknown (no curl or wget)".into(),
        };
        format!("Logged in. {install}; {daemon}.")
    }
}

/// SSH hosts need the desktop shell: a webview can't run ssh, and mobile has no OpenSSH.
pub fn available() -> bool {
    is_tauri()
        && matches!(
            platform(),
            Platform::Windows | Platform::Mac | Platform::Linux
        )
}

pub async fn probe(target: &SshTarget) -> Result<Probe, String> {
    invoke("ssh_probe", json!({ "target": target })).await
}

/// Opens (or reuses) the tunnel for `key`; returns the local `127.0.0.1:N` endpoint.
pub async fn tunnel_open(key: &str, target: &SshTarget) -> Result<String, String> {
    invoke("ssh_tunnel_open", json!({ "key": key, "target": target })).await
}

pub async fn tunnel_close(key: &str) {
    let _ = invoke::<bool>("ssh_tunnel_close", json!({ "key": key })).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialises_camel_case_without_empties() {
        let t = SshTarget {
            host: "box".into(),
            ssh_port: Some(2222),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&t).unwrap(),
            json!({ "host": "box", "sshPort": 2222 })
        );
        assert_eq!(t.label(), "box:2222");
        let u = SshTarget {
            host: "me@box.lan".into(),
            ..Default::default()
        };
        assert_eq!(u.short_name(), "box.lan");
    }

    #[test]
    fn summarises_a_probe() {
        let p = Probe {
            reachable: true,
            frogg_path: Some("/usr/bin/frogg".into()),
            frogg_version: Some("0.6.1".into()),
            daemon_running: Some(true),
            daemon_port: 9969,
            ..Default::default()
        };
        assert_eq!(
            p.summary(),
            "Logged in. Frogg 0.6.1 installed; daemon running on port 9969."
        );
        let bad = Probe {
            error: Some("Permission denied".into()),
            ..Default::default()
        };
        assert_eq!(bad.summary(), "Permission denied");
    }
}
