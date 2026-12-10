//! SSH hosts (#126): the desktop shell's `ssh_*` commands (src-tauri/src/ssh.rs). The system
//! OpenSSH client logs in with keys or ssh-agent; a loopback tunnel carries the daemon socket.
//! Deploy to host adds the target form's helpers and the install run (`ssh_deploy_*`).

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

// ----- Deploy to host (src-tauri/src/ssh_deploy.rs) ---------------------------------------------

/// One concrete `Host` entry of `~/.ssh/config`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigHost {
    pub alias: String,
    pub host_name: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
}

impl ConfigHost {
    /// `frogg@build-box.lan:22 · id_ed25519` for the picker.
    pub fn hint(&self) -> String {
        let host = self.host_name.clone().unwrap_or_else(|| self.alias.clone());
        let mut s = match &self.user {
            Some(u) => format!("{u}@{host}"),
            None => host,
        };
        s.push_str(&format!(":{}", self.port.unwrap_or(22)));
        let key = self
            .identity_file
            .as_deref()
            .map(|k| k.rsplit(['/', '\\']).next().unwrap_or(k).to_owned())
            .unwrap_or_else(|| "agent".into());
        format!("{s} · {key}")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyInfo {
    pub path: String,
    pub kind: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyScan {
    pub keys: Vec<KeyInfo>,
    pub agent: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reach {
    pub ok: bool,
    pub ms: Option<u64>,
    pub address: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub path: Option<String>,
    pub version: Option<String>,
    pub running: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployProbe {
    pub reachable: bool,
    pub ms: u64,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub pretty: Option<String>,
    pub stable: Installed,
    pub next: Installed,
    pub systemd: bool,
    pub curl: bool,
    pub wget: bool,
    pub disk_free_kb: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Releases {
    pub stable: Option<String>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairCode {
    pub source: String,
    pub code: Option<String>,
    pub deep_link: Option<String>,
    pub fingerprint: Option<String>,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Deployed {
    pub pair: PairCode,
    pub identity_file: Option<String>,
    pub lan_locked: bool,
}

/// A `frogg://ssh-deploy` event of a running deploy.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployEvent {
    pub job: String,
    /// `step` or `log`.
    pub kind: String,
    pub step: Option<String>,
    pub status: Option<String>,
    pub text: Option<String>,
    #[serde(default)]
    pub stderr: bool,
}

pub async fn config_hosts() -> Vec<ConfigHost> {
    invoke("ssh_config_hosts", json!({}))
        .await
        .unwrap_or_default()
}

pub async fn keys() -> KeyScan {
    invoke("ssh_keys", json!({})).await.unwrap_or_default()
}

/// A key file from the picker, as a `~/` path; None when cancelled.
pub async fn pick_key() -> Option<String> {
    invoke::<Option<String>>("ssh_pick_key", json!({}))
        .await
        .ok()
        .flatten()
}

pub async fn reach(target: &SshTarget) -> Reach {
    invoke("ssh_reach", json!({ "target": target }))
        .await
        .unwrap_or_else(|e| Reach {
            error: Some(e),
            ..Default::default()
        })
}

pub async fn deploy_probe(
    target: &SshTarget,
    password: Option<&str>,
) -> Result<DeployProbe, String> {
    invoke(
        "ssh_deploy_probe",
        json!({ "target": target, "password": password }),
    )
    .await
}

pub async fn deploy_releases() -> Releases {
    invoke("ssh_deploy_releases", json!({}))
        .await
        .unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInput {
    pub job: String,
    pub target: SshTarget,
    pub password: Option<String>,
    /// `stable` or `next`.
    pub channel: String,
    pub tag: Option<String>,
    pub fresh: bool,
    pub skip_install: bool,
}

pub async fn deploy_run(input: &RunInput) -> Result<Deployed, String> {
    invoke("ssh_deploy_run", json!({ "input": input })).await
}

pub async fn deploy_cancel(job: &str) {
    let _ = invoke::<bool>("ssh_deploy_cancel", json!({ "job": job })).await;
}

/// Where deploy events go; see [`on_deploy_event`].
pub type DeploySink = std::rc::Rc<dyn Fn(DeployEvent)>;

thread_local! {
    static DEPLOY_SINK: std::cell::RefCell<Option<DeploySink>> =
        const { std::cell::RefCell::new(None) };
    static DEPLOY_LISTENING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Routes deploy events to `sink` (one wizard at a time); `None` stops routing.
pub fn on_deploy_event(sink: Option<DeploySink>) {
    DEPLOY_SINK.with(|s| *s.borrow_mut() = sink);
    if DEPLOY_LISTENING.with(|l| l.replace(true)) {
        return;
    }
    super::listen("frogg://ssh-deploy", |payload| {
        let Ok(ev) = serde_json::from_value::<DeployEvent>(payload) else {
            return;
        };
        if let Some(f) = DEPLOY_SINK.with(|s| s.borrow().clone()) {
            f(ev);
        }
    });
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

    #[test]
    fn config_host_hint() {
        let h = ConfigHost {
            alias: "bb".into(),
            host_name: Some("build-box.lan".into()),
            user: Some("frogg".into()),
            identity_file: Some("~/.ssh/id_ed25519".into()),
            ..Default::default()
        };
        assert_eq!(h.hint(), "frogg@build-box.lan:22 · id_ed25519");
        let a = ConfigHost {
            alias: "nas".into(),
            port: Some(2222),
            ..Default::default()
        };
        assert_eq!(a.hint(), "nas:2222 · agent");
    }
}
