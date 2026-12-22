//! The endpoint's settings when no Node worker runs (`FROGG_TEST_RS_NO_WORKER`, Node
//! optional): the front owns the capability token and reads `config.json` itself, the
//! way bootstrap.ts does, instead of asking `/internal/front/mcp`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{json, Value};

/// `config.json` is read on each use, so a changed setting applies to the next request and
/// the next agent, as bootstrap.ts's `onFieldChange` does.
pub struct LocalMcp {
    /// The run's capability token (bootstrap.ts `agentMcpAuthToken`): a fresh UUID per run,
    /// and the secret every agent's `fam1.` token is derived from.
    pub token: String,
    home: Option<PathBuf>,
    /// `--no-mcp` and `--no-inject-mcp`: off for this run, whatever the settings say.
    no_mcp: bool,
    no_inject: bool,
    /// `createAgentMcpBaseUrl`, once the listener is bound.
    url: OnceLock<String>,
}

struct Settings {
    enabled: bool,
    inject: bool,
    browser: bool,
}

impl LocalMcp {
    /// [`LocalMcp::load_with`] against this process's arguments.
    pub fn load(home: Option<&Path>) -> Self {
        let args: Vec<String> = std::env::args().collect();
        Self::load_with(home, &args)
    }

    pub fn load_with(home: Option<&Path>, args: &[String]) -> Self {
        let has = |f: &str| args.iter().any(|a| a == f);
        LocalMcp {
            token: uuid::Uuid::new_v4().to_string(),
            home: home.map(Path::to_path_buf),
            no_mcp: has("--no-mcp"),
            no_inject: has("--no-inject-mcp"),
            url: OnceLock::new(),
        }
    }

    /// `daemon.mcp.enabled` (default on), `daemon.mcp.injectIntoAgents` (default off) and
    /// `daemon.browserTools.enabled` (default off), as config.ts resolves them, with the
    /// launch flags winning (daemon-cli-overrides.ts).
    fn settings(&self) -> Settings {
        let config = self
            .home
            .as_deref()
            .map_or(Value::Null, crate::daemon_config::config_value);
        let flag = |pointer: &str, default: bool| {
            config
                .pointer(pointer)
                .and_then(Value::as_bool)
                .unwrap_or(default)
        };
        let enabled = !self.no_mcp && flag("/daemon/mcp/enabled", true);
        Settings {
            enabled,
            inject: enabled && !self.no_inject && flag("/daemon/mcp/injectIntoAgents", false),
            browser: flag("/daemon/browserTools/enabled", false),
        }
    }

    /// Records the bound address.
    pub fn bind(&self, addr: SocketAddr) {
        self.url.get_or_init(|| base_url(addr));
    }

    /// What agents get injected now (URL, token); None when off or not yet bound.
    pub fn injection(&self) -> Option<(String, String)> {
        let url = self.url.get().filter(|_| self.settings().inject)?;
        Some((url.clone(), self.token.clone()))
    }

    /// The same shape as Node's `/internal/front/mcp`.
    pub fn info(&self) -> Value {
        let settings = self.settings();
        json!({
            "enabled": settings.enabled,
            "capabilityToken": self.token,
            "injectUrl": self.url.get().filter(|_| settings.inject),
            "toolGroups": { "browser": settings.browser, "todos": true, "connectors": true },
            "voiceCallers": crate::voice::callers::ids(),
        })
    }
}

/// `createAgentMcpBaseUrl`: a wildcard listen address becomes loopback.
fn base_url(addr: SocketAddr) -> String {
    let ip = addr.ip();
    let host = match ip {
        std::net::IpAddr::V4(v4) if v4.is_unspecified() => "127.0.0.1".to_string(),
        std::net::IpAddr::V6(v6) if v6.is_unspecified() => "[::1]".to_string(),
        std::net::IpAddr::V6(v6) => format!("[{v6}]"),
        std::net::IpAddr::V4(v4) => v4.to_string(),
    };
    format!("http://{host}:{}/mcp/agents", addr.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_config_and_binds_like_bootstrap() {
        let dir = std::env::temp_dir().join(format!("frogg-mcp-local-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"daemon":{"mcp":{"injectIntoAgents":true},"browserTools":{"enabled":true}}}"#,
        )
        .unwrap();
        let local = LocalMcp::load(Some(&dir));
        assert_eq!(local.injection(), None, "not bound yet");
        local.bind("0.0.0.0:4321".parse().unwrap());
        let (url, token) = local.injection().unwrap();
        assert_eq!(url, "http://127.0.0.1:4321/mcp/agents");
        assert_eq!(token, local.token);
        let info = local.info();
        assert_eq!(info["enabled"], true);
        assert_eq!(info["injectUrl"], url);
        assert_eq!(info["toolGroups"]["browser"], true);
        let bound = |local: LocalMcp| {
            local.bind("[::]:1".parse().unwrap());
            local
        };
        let bare = bound(LocalMcp::load(None));
        assert_eq!(bare.injection(), None);
        assert_eq!(bare.info()["injectUrl"], Value::Null);
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let no_inject = bound(LocalMcp::load_with(Some(&dir), &args(&["--no-inject-mcp"])));
        assert_eq!(no_inject.info()["enabled"], true);
        assert_eq!(no_inject.injection(), None);
        let no_mcp = bound(LocalMcp::load_with(Some(&dir), &args(&["--no-mcp"])));
        assert_eq!(no_mcp.injection(), None);
        assert_eq!(no_mcp.info()["enabled"], false);

        // Changed settings apply without a restart, but never over a launch flag.
        let set = |mcp: Value, browser: bool| {
            let config =
                json!({ "daemon": { "mcp": mcp, "browserTools": { "enabled": browser } } });
            crate::daemon_config::save_config(&dir, &config).unwrap();
        };
        set(json!({ "injectIntoAgents": false }), false);
        assert_eq!(local.injection(), None);
        assert_eq!(local.info()["toolGroups"]["browser"], false);
        set(json!({ "enabled": false, "injectIntoAgents": true }), true);
        assert_eq!(local.injection(), None);
        assert_eq!(local.info()["enabled"], false);
        set(json!({ "enabled": true, "injectIntoAgents": true }), true);
        assert!(local.injection().is_some());
        assert_eq!(no_mcp.info()["enabled"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
