//! The endpoint's settings when no Node worker runs (`FROGG_TEST_RS_NO_WORKER`, Node
//! optional): the front owns the capability token and reads `config.json` itself, the
//! way bootstrap.ts does, instead of asking `/internal/front/mcp`.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::OnceLock;

use serde_json::{json, Value};

pub struct LocalMcp {
    /// The run's capability token (bootstrap.ts `agentMcpAuthToken`): a fresh UUID per run,
    /// and the secret every agent's `fam1.` token is derived from.
    pub token: String,
    pub enabled: bool,
    inject: bool,
    browser: bool,
    /// `createAgentMcpBaseUrl`, once the listener is bound.
    url: OnceLock<String>,
}

impl LocalMcp {
    /// [`LocalMcp::load_with`] against this process's arguments.
    pub fn load(home: Option<&Path>) -> Self {
        let args: Vec<String> = std::env::args().collect();
        Self::load_with(home, &args)
    }

    /// `daemon.mcp.enabled` (default on), `daemon.mcp.injectIntoAgents` (default off) and
    /// `daemon.browserTools.enabled` (default off), as config.ts resolves them, with the
    /// `--no-mcp` / `--no-inject-mcp` launch flags winning (daemon-cli-overrides.ts).
    pub fn load_with(home: Option<&Path>, args: &[String]) -> Self {
        let has = |f: &str| args.iter().any(|a| a == f);
        let config: Value = home
            .map(|h| h.join("config.json"))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or(Value::Null);
        let flag = |pointer: &str, default: bool| {
            config
                .pointer(pointer)
                .and_then(Value::as_bool)
                .unwrap_or(default)
        };
        LocalMcp {
            token: uuid::Uuid::new_v4().to_string(),
            enabled: !has("--no-mcp") && flag("/daemon/mcp/enabled", true),
            inject: !has("--no-inject-mcp") && flag("/daemon/mcp/injectIntoAgents", false),
            browser: flag("/daemon/browserTools/enabled", false),
            url: OnceLock::new(),
        }
    }

    /// Records the bound address; returns what agents get injected (URL, token) when on.
    pub fn bind(&self, addr: SocketAddr) -> Option<(String, String)> {
        let url = self.url.get_or_init(|| base_url(addr)).clone();
        (self.enabled && self.inject).then(|| (url, self.token.clone()))
    }

    /// The same shape as Node's `/internal/front/mcp`.
    pub fn info(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "capabilityToken": self.token,
            "injectUrl": (self.enabled && self.inject).then(|| self.url.get().cloned()).flatten(),
            "toolGroups": { "browser": self.browser, "todos": true, "connectors": true },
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
        assert!(local.enabled);
        let (url, token) = local.bind("0.0.0.0:4321".parse().unwrap()).unwrap();
        assert_eq!(url, "http://127.0.0.1:4321/mcp/agents");
        assert_eq!(token, local.token);
        let info = local.info();
        assert_eq!(info["injectUrl"], url);
        assert_eq!(info["toolGroups"]["browser"], true);
        let bare = LocalMcp::load(None);
        assert!(bare.bind("[::]:1".parse().unwrap()).is_none());
        assert_eq!(bare.info()["injectUrl"], Value::Null);
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let no_inject = LocalMcp::load_with(Some(&dir), &args(&["--no-inject-mcp"]));
        assert!(no_inject.enabled);
        assert!(no_inject.bind("127.0.0.1:1".parse().unwrap()).is_none());
        let no_mcp = LocalMcp::load_with(Some(&dir), &args(&["--no-mcp"]));
        assert!(!no_mcp.enabled);
        assert!(no_mcp.bind("127.0.0.1:1".parse().unwrap()).is_none());
        assert_eq!(no_mcp.info()["enabled"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
