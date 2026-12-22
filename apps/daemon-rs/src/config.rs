//! Env-var parity with the Node daemon. Same names, same defaults, so the Rust
//! daemon can be dropped into an existing install without touching the unit file.

use crate::listen::Target;

pub struct Config {
    /// What to listen on. `FROGG_LISTEN` wins over `FROGG_PORT`.
    pub listen: Target,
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
            Some(v) => Target::parse(&v)?,
            _ => match persisted_listen.map(str::trim).filter(|v| !v.is_empty()) {
                Some(value) => Target::parse(value)?,
                None => {
                    let port = std::env::var("FROGG_PORT")
                        .ok()
                        .and_then(|p| p.trim().parse::<u16>().ok())
                        .unwrap_or(DEFAULT_PORT);
                    Target::Tcp("0.0.0.0".into(), port)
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
            // Default on; FROGG_RS_NATIVE_TERMINALS=0 hands terminals back to Node.
            native_terminals: std::env::var("FROGG_RS_NATIVE_TERMINALS")
                .map(|v| !matches!(v.trim(), "0" | "false" | "off" | "no"))
                .unwrap_or(true),
            native_workspaces: std::env::var("FROGG_RS_NATIVE_WORKSPACES")
                .map(|v| v == "1" || v == "true")
                .unwrap_or(false),
            validate_protocol: std::env::var("FROGG_RS_VALIDATE_PROTOCOL")
                .map(|v| v == "1" || v == "true")
                .unwrap_or(false),
        })
    }
}
