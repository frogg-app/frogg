//! Env-var parity with the Node daemon. Same names, same defaults, so the Rust
//! daemon can be dropped into an existing install without touching the unit file.

use std::net::SocketAddr;

pub struct Config {
    /// Address to bind. `FROGG_LISTEN` (host:port) wins over `FROGG_PORT`.
    pub listen: SocketAddr,
    /// Upstream Node daemon for message types not yet implemented natively.
    /// `None` means run standalone and reject unknown types instead of proxying.
    pub upstream: Option<String>,
    /// Directory of the bundled browser UI, if it is enabled and present.
    pub web_ui_dist: Option<std::path::PathBuf>,
    /// Serve terminal streams from in-process PTYs instead of proxying them.
    /// Opt-in: the Node daemon still owns the terminal registry.
    pub native_terminals: bool,
    /// Serve the ported workspace/checkout RPCs (`workspaces.rs`) natively.
    pub native_workspaces: bool,
    /// Shadow-parse inbound traffic with the generated protocol types and log
    /// mismatches. Observational; does not change how messages are handled.
    pub validate_protocol: bool,
}

const DEFAULT_PORT: u16 = crate::branding::DEFAULT_PORT;

impl Config {
    /// `persisted_listen` is `daemon.listen` from config.json; env wins over it,
    /// matching the Node daemon's precedence.
    pub fn from_env(persisted_listen: Option<&str>) -> anyhow::Result<Self> {
        // Brand-prefixed (`FROGG_LISTEN` upstream), as the CLI writes it for a branded build.
        let listen = match crate::branding::env_value("LISTEN") {
            Some(v) => parse_listen(&v)?,
            _ => match persisted_listen.map(str::trim).filter(|v| !v.is_empty()) {
                Some(value) => parse_listen(value)?,
                None => {
                    let port = std::env::var("FROGG_PORT")
                        .ok()
                        .and_then(|p| p.trim().parse::<u16>().ok())
                        .unwrap_or(DEFAULT_PORT);
                    SocketAddr::from(([0, 0, 0, 0], port))
                }
            },
        };

        let web_ui_enabled = crate::branding::env_value("WEB_UI_ENABLED")
            .map(|v| v != "0" && v != "false")
            .unwrap_or(true);
        // Ships next to the daemon in a release build; overridable for dev.
        let web_ui_dist = std::env::var("FROGG_RS_WEB_UI_DIST")
            .ok()
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_dir());

        Ok(Self {
            listen,
            upstream: std::env::var("FROGG_RS_UPSTREAM")
                .ok()
                .filter(|v| !v.is_empty()),
            web_ui_dist: web_ui_dist.filter(|_| web_ui_enabled),
            // Opt-in until the rust:terminals parity mode passes (snapshot frames are
            // still ANSI bytes, not the TerminalState JSON clients decode).
            native_terminals: std::env::var("FROGG_RS_NATIVE_TERMINALS")
                .map(|v| v == "1" || v == "true")
                .unwrap_or(false),
            native_workspaces: std::env::var("FROGG_RS_NATIVE_WORKSPACES")
                .map(|v| v == "1" || v == "true")
                .unwrap_or(false),
            validate_protocol: std::env::var("FROGG_RS_VALIDATE_PROTOCOL")
                .map(|v| v == "1" || v == "true")
                .unwrap_or(false),
        })
    }
}

/// Accepts `host:port` and a bare `port`. Default and bare port bind all interfaces.
fn parse_listen(value: &str) -> anyhow::Result<SocketAddr> {
    if let Ok(port) = value.parse::<u16>() {
        return Ok(SocketAddr::from(([0, 0, 0, 0], port)));
    }
    let (host, port) = value
        .rsplit_once(':')
        .ok_or_else(|| anyhow::anyhow!("FROGG_LISTEN must be host:port or port, got {value:?}"))?;
    let port: u16 = port
        .parse()
        .map_err(|_| anyhow::anyhow!("FROGG_LISTEN has a non-numeric port: {value:?}"))?;
    let host = host.trim_matches(|c| c == '[' || c == ']');
    let ip = if host == "localhost" {
        "127.0.0.1".parse()?
    } else {
        host.parse()?
    };
    Ok(SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::parse_listen;

    #[test]
    fn parses_the_forms_the_node_daemon_accepts() {
        assert_eq!(
            parse_listen("0.0.0.0:9999").unwrap().to_string(),
            "0.0.0.0:9999"
        );
        assert_eq!(parse_listen("9999").unwrap().to_string(), "0.0.0.0:9999");
        assert_eq!(
            parse_listen("localhost:80").unwrap().to_string(),
            "127.0.0.1:80"
        );
        assert_eq!(
            parse_listen("[::1]:9999").unwrap().to_string(),
            "[::1]:9999"
        );
        assert!(parse_listen("0.0.0.0:not-a-port").is_err());
    }
}
