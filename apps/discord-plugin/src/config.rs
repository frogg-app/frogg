//! Settings: the plugin's own `plugin.json` (written by the web UI), environment overrides, and
//! the frogg.discord plugin's `settings.json` as the fallback, so the plugin can take over from
//! `discord.mjs` without any new configuration.
//!
//! Precedence per key:
//! - bot token: `DISCORD_BOT_TOKEN`, `plugin.json` `botToken`, plugin `botToken`
//! - channel: `DISCORD_CHANNEL_ID`, `plugin.json` `channelId`, plugin `channelId`
//! - allowlist: `plugin.json` `allowedUserIds`, plugin `allowedUserIds`
//! - channel falls back to the first project channel before the plugin's
//! - repo (agents' cwd): `FROGG_DISCORD_REPO`, `plugin.json` `repo`, the listened channel's
//!   project repo, the current directory
//! - projects: `plugin.json` `projects`, else the channel and repo as one `default` project
//! - daemon: `plugin.json` `daemon.url`, `FROGG_LISTEN`, `127.0.0.1:9999`
//! - daemon credential: `plugin.json` `daemon.credential`, `FROGG_PASSWORD`, then a loopback
//!   daemon's `$FROGG_HOME/local-token`

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DISCORD_API: &str = "https://discord.com/api/v10";
pub const DEFAULT_DAEMON: &str = "127.0.0.1:9999";
pub const DEFAULT_UI_LISTEN: &str = "127.0.0.1:7464";

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// `$FROGG_HOME`, else `~/.frogg`.
pub fn frogg_home() -> PathBuf {
    env("FROGG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".frogg"))
}

/// `FROGG_DISCORD_STATE_DIR`, else an existing `~/.frogg/discord-triage` (installs from before this),
/// else `<daemon home>/discord-triage`, so a white-label daemon keeps it under its own home.
/// discord.mjs resolves it the same way.
pub fn default_state_dir() -> PathBuf {
    if let Some(dir) = env("FROGG_DISCORD_STATE_DIR") {
        return PathBuf::from(dir);
    }
    let legacy = home().join(".frogg/discord-triage");
    if legacy.exists() {
        return legacy;
    }
    frogg_home().join("discord-triage")
}

/// `FROGG_DISCORD_CONFIG`, else `<state dir>/plugin.json`. A `sidecar.json` left by the
/// earlier "Discord sidecar" build is moved to `plugin.json`; if the move fails it is used
/// in place.
pub fn config_path(state_dir: &Path) -> PathBuf {
    if let Some(p) = env("FROGG_DISCORD_CONFIG") {
        return PathBuf::from(p);
    }
    let current = state_dir.join("plugin.json");
    let legacy = state_dir.join("sidecar.json");
    if !current.exists() && legacy.is_file() && std::fs::rename(&legacy, &current).is_err() {
        return legacy;
    }
    current
}

/// The plugin's settings file: `FROGG_DISCORD_SETTINGS`, else the first that exists of
/// `$FROGG_HOME`, `~/.frogg` and `~/.frogg-beta` `/plugins/data/frogg.discord/settings.json`
/// (the listener's order).
pub fn plugin_settings_path() -> Option<PathBuf> {
    if let Some(p) = env("FROGG_DISCORD_SETTINGS") {
        return Some(PathBuf::from(p));
    }
    let rel = Path::new("plugins/data/frogg.discord/settings.json");
    let mut c = Vec::new();
    if let Some(h) = env("FROGG_HOME") {
        c.push(PathBuf::from(h).join(rel));
    }
    c.push(home().join(".frogg").join(rel));
    c.push(home().join(".frogg-beta").join(rel));
    c.into_iter().find(|p| p.is_file())
}

/// What the web UI edits. Every key is optional; unset keys fall through to env and the plugin.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_user_ids: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui_listen: Option<String>,
    /// Required by the web UI for requests that don't come from loopback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui_key: Option<String>,
    /// Most triage agents running at once; new posts over it queue (⏳). Default 3.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_agents: Option<usize>,
    pub daemon: DaemonConfig,
    pub agent: AgentConfig,
    /// Projects: each maps one or more channels to a repo and the rules its agents are given.
    /// Absent: the legacy `channelId`/`repo` pair stands as one default project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projects: Option<Vec<ProjectConfig>>,
    /// Registered Discord servers, each with its own bot. Absent: the top-level `botToken` (or
    /// env/plugin token) stands as one `default` server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub servers: Option<Vec<ServerConfig>>,
    #[serde(skip_serializing_if = "RepoRefreshConfig::is_empty")]
    pub repo_refresh: RepoRefreshConfig,
}

/// Keeping the agents' checkout current: before booting agents, fetch `branch` and check it out
/// detached, as the old timer's `ExecStartPre` did. Off unless enabled.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RepoRefreshConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Default `main`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl RepoRefreshConfig {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

fn env_bool(name: &str) -> Option<bool> {
    env(name).map(|v| {
        matches!(
            v.trim().to_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// One registered Discord server: its own bot token and allowlist.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerConfig {
    /// Stable key projects refer to.
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_token: Option<String>,
    /// Else the top-level `allowedUserIds`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_user_ids: Option<Value>,
}

/// A channel on a registered server.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase", default)]
pub struct ChannelRef {
    pub server: String,
    pub id: String,
}

pub const DEFAULT_SERVER: &str = "default";
/// Set on every triage agent: the channel (lane) it serves, so its CLI calls use that lane's bot,
/// channel, repo and state.
pub const LANE_ENV: &str = "FROGG_DISCORD_LANE";

/// One project: its channels, the repo (agents' cwd) and free-text rules prepended to every
/// prompt an agent gets for a message from those channels.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectConfig {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Legacy: channels on the first (default) server. Folded into `channels` on resolve.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub channel_ids: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<ChannelRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<String>,
}

impl ProjectConfig {
    /// Every channel, legacy `channelIds` placed on `default_server`.
    pub fn all_channels(&self, default_server: &str) -> Vec<ChannelRef> {
        let mut out: Vec<ChannelRef> = self
            .channel_ids
            .iter()
            .map(|id| ChannelRef {
                server: default_server.to_owned(),
                id: id.clone(),
            })
            .collect();
        for c in &self.channels {
            if !out.iter().any(|o| o.id == c.id) {
                out.push(c.clone());
            }
        }
        out
    }

    pub fn rules(&self) -> Option<&str> {
        self.rules
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct DaemonConfig {
    /// `host:port`, `ws(s)://host:port/ws` or `http(s)://host:port`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A paired device credential (or the daemon password).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    /// Remembered from the daemon's `server_info`, for session links.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_option_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    /// Used as is when set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_account_id: Option<String>,
    /// Else looked up by name in `$FROGG_HOME/config.json` (default `paz`, as discord.mjs did).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_account_name: Option<String>,
}

impl PluginConfig {
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Written atomically and, on Unix, readable only by the owner: it holds the bot token.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension(format!("json.{}", std::process::id()));
        let body = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_private(&tmp, body.as_bytes()).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?.write_all(bytes)
}

/// Ids from a comma (or whitespace) separated string or an array, as the plugin stores them.
pub fn parse_ids(v: Option<&Value>) -> Vec<String> {
    let raw = match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    raw.split(',')
        .map(|x| x.trim().to_owned())
        .filter(|x| !x.is_empty())
        .collect()
}

#[derive(Debug, Clone)]
pub struct AgentSettings {
    pub provider: String,
    pub model: String,
    pub thinking_option_id: String,
    pub mode_id: String,
    pub provider_account_id: Option<String>,
    pub provider_account_name: Option<String>,
}

/// Everything resolved. Discord calls fail only when they run, so `status` works without a token.
#[derive(Debug, Clone)]
pub struct Settings {
    pub token: Option<String>,
    pub channel_id: Option<String>,
    pub allowed: Vec<String>,
    pub api_base: String,
    pub repo: String,
    pub daemon_url: String,
    pub daemon_credential: Option<String>,
    pub device_name: String,
    pub server_id: Option<String>,
    pub frogg_home: PathBuf,
    pub agent: AgentSettings,
    pub ui_listen: String,
    pub ui_key: Option<String>,
    /// The branch to refresh the agents' checkout to before booting agents; `None` when off.
    pub repo_refresh: Option<String>,
    /// `plugin.json` `maxAgents`: the cap on concurrently running triage agents (at least 1).
    pub max_agents: usize,
    /// Configured projects, or the legacy channel/repo migrated into one `default` project.
    pub projects: Vec<ProjectConfig>,
    /// Resolved servers (at least the default one when a token is known).
    pub servers: Vec<Server>,
    /// Every channel listened on: one per project channel, plus the legacy channel.
    pub lanes: Vec<Lane>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub token: Option<String>,
    pub allowed: Vec<String>,
}

/// One listened channel: its server's bot, its project, its own state.
#[derive(Debug, Clone, PartialEq)]
pub struct Lane {
    pub server: String,
    pub channel: String,
    pub project: Option<String>,
    /// The legacy/primary channel keeps the root state dir.
    pub primary: bool,
}

/// The state dir for a lane: the root for the primary channel, else `lanes/<channel>`.
pub fn lane_dir(state_dir: &Path, lane: &Lane) -> PathBuf {
    if lane.primary {
        state_dir.to_path_buf()
    } else {
        state_dir.join("lanes").join(&lane.channel)
    }
}

/// The configured projects; with none, a `default` project from the legacy channel and repo.
pub fn effective_projects(
    cfg: &PluginConfig,
    channel: Option<&str>,
    repo: Option<&str>,
) -> Vec<ProjectConfig> {
    if let Some(p) = cfg.projects.as_ref().filter(|p| !p.is_empty()) {
        return p.clone();
    }
    match channel {
        Some(c) => vec![ProjectConfig {
            name: "default".into(),
            repo: repo.map(str::to_owned),
            channel_ids: vec![c.to_owned()],
            channels: Vec::new(),
            rules: None,
        }],
        None => Vec::new(),
    }
}

pub const DEFAULT_MAX_AGENTS: usize = 10;

impl Settings {
    /// Resolves from the environment, `plugin.json` and the plugin settings.
    pub fn resolve(cfg: &PluginConfig) -> Self {
        let plugin: Value = plugin_settings_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or(Value::Null);
        let pstr = |k: &str| {
            plugin
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let frogg_home = frogg_home();
        let daemon_url = normalize_daemon_url(
            &cfg.daemon
                .url
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| env("FROGG_LISTEN"))
                .unwrap_or_else(|| DEFAULT_DAEMON.to_owned()),
        );
        let daemon_credential = cfg
            .daemon
            .credential
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| env("FROGG_PASSWORD"))
            .or_else(|| {
                is_loopback_url(&daemon_url)
                    .then(|| read_trimmed(&frogg_home.join("local-token")))
                    .flatten()
            });
        let server_id = env("FROGG_SERVER_ID")
            .or_else(|| read_trimmed(&frogg_home.join("server-id")))
            .or_else(|| cfg.daemon.server_id.clone());
        let first_project_channel = cfg
            .projects
            .iter()
            .flatten()
            .flat_map(|p| p.channel_ids.iter().chain(p.channels.iter().map(|c| &c.id)))
            .map(|c| c.trim())
            .find(|c| !c.is_empty())
            .map(str::to_owned);
        let channel_id = env("DISCORD_CHANNEL_ID")
            .or_else(|| cfg.channel_id.clone().filter(|s| !s.trim().is_empty()))
            .or(first_project_channel)
            .or_else(|| pstr("channelId"));
        let explicit_repo =
            env("FROGG_DISCORD_REPO").or_else(|| cfg.repo.clone().filter(|s| !s.trim().is_empty()));
        let projects = effective_projects(cfg, channel_id.as_deref(), explicit_repo.as_deref());
        let project_repo = channel_id.as_deref().and_then(|c| {
            projects
                .iter()
                .find(|p| p.all_channels("").iter().any(|x| x.id == c))
                .and_then(|p| p.repo.clone())
                .filter(|r| !r.trim().is_empty())
        });
        let legacy_token = env("DISCORD_BOT_TOKEN")
            .or_else(|| cfg.bot_token.clone().filter(|s| !s.trim().is_empty()))
            .or_else(|| pstr("botToken"));
        let global_allowed = match &cfg.allowed_user_ids {
            Some(v) => parse_ids(Some(v)),
            None => parse_ids(plugin.get("allowedUserIds")),
        };
        let servers: Vec<Server> = match cfg.servers.as_ref().filter(|s| !s.is_empty()) {
            Some(list) => list
                .iter()
                .enumerate()
                .map(|(i, sv)| Server {
                    id: sv.id.clone(),
                    name: sv.name.clone(),
                    // The first server inherits the legacy token when it has none of its own.
                    token: sv
                        .bot_token
                        .clone()
                        .filter(|t| !t.trim().is_empty())
                        .or_else(|| (i == 0).then(|| legacy_token.clone()).flatten()),
                    allowed: match &sv.allowed_user_ids {
                        Some(v) => parse_ids(Some(v)),
                        None => global_allowed.clone(),
                    },
                })
                .collect(),
            None => vec![Server {
                id: DEFAULT_SERVER.into(),
                name: "Discord".into(),
                token: legacy_token.clone(),
                allowed: global_allowed.clone(),
            }],
        };
        let default_server = servers[0].id.clone();
        let mut lanes: Vec<Lane> = Vec::new();
        for p in &projects {
            for c in p.all_channels(&default_server) {
                if c.id.trim().is_empty() || lanes.iter().any(|l| l.channel == c.id) {
                    continue;
                }
                lanes.push(Lane {
                    primary: channel_id.as_deref() == Some(c.id.as_str()),
                    server: c.server,
                    channel: c.id,
                    project: Some(p.name.clone()),
                });
            }
        }
        if let Some(c) = &channel_id {
            if !lanes.iter().any(|l| &l.channel == c) {
                lanes.insert(
                    0,
                    Lane {
                        server: default_server.clone(),
                        channel: c.clone(),
                        project: None,
                        primary: true,
                    },
                );
            }
        }
        let primary_server = lanes
            .iter()
            .find(|l| l.primary)
            .and_then(|l| servers.iter().find(|s| s.id == l.server))
            .unwrap_or(&servers[0]);
        let token = primary_server.token.clone();
        let allowed = primary_server.allowed.clone();
        Settings {
            projects,
            servers: servers.clone(),
            lanes,
            token,
            channel_id,
            allowed,
            api_base: env("FROGG_DISCORD_API").unwrap_or_else(|| DISCORD_API.to_owned()),
            repo: explicit_repo.or(project_repo).unwrap_or_else(|| {
                std::env::current_dir()
                    .map(|d| d.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| ".".into())
            }),
            daemon_url,
            daemon_credential,
            device_name: cfg
                .daemon
                .device_name
                .clone()
                .unwrap_or_else(default_device_name),
            server_id,
            frogg_home,
            agent: AgentSettings {
                provider: cfg
                    .agent
                    .provider
                    .clone()
                    .unwrap_or_else(|| "claude".into()),
                model: cfg.agent.model.clone().unwrap_or_else(|| "opus".into()),
                thinking_option_id: cfg
                    .agent
                    .thinking_option_id
                    .clone()
                    .unwrap_or_else(|| "low".into()),
                mode_id: cfg
                    .agent
                    .mode_id
                    .clone()
                    .unwrap_or_else(|| "bypassPermissions".into()),
                provider_account_id: cfg
                    .agent
                    .provider_account_id
                    .clone()
                    .filter(|s| !s.trim().is_empty()),
                provider_account_name: match &cfg.agent.provider_account_name {
                    Some(n) if n.trim().is_empty() => None,
                    Some(n) => Some(n.clone()),
                    None => Some("paz".into()),
                },
            },
            ui_listen: env("FROGG_DISCORD_UI_LISTEN")
                .or_else(|| cfg.ui_listen.clone())
                .unwrap_or_else(|| DEFAULT_UI_LISTEN.into()),
            ui_key: cfg.ui_key.clone(),
            repo_refresh: env_bool("FROGG_DISCORD_REPO_REFRESH_ENABLED")
                .or(cfg.repo_refresh.enabled)
                .unwrap_or(false)
                .then(|| {
                    env("FROGG_DISCORD_REPO_REFRESH_BRANCH")
                        .or_else(|| cfg.repo_refresh.branch.clone())
                        .filter(|b| !b.trim().is_empty())
                        .unwrap_or_else(|| "main".into())
                }),
            max_agents: cfg.max_agents.unwrap_or(DEFAULT_MAX_AGENTS).max(1),
        }
    }

    /// The project a channel belongs to.
    pub fn project_for(&self, channel: &str) -> Option<&ProjectConfig> {
        self.projects
            .iter()
            .find(|p| p.all_channels("").iter().any(|c| c.id == channel))
    }

    pub fn server(&self, id: &str) -> Option<&Server> {
        self.servers.iter().find(|s| s.id == id)
    }

    pub fn lane(&self, channel: &str) -> Option<&Lane> {
        self.lanes.iter().find(|l| l.channel == channel)
    }

    /// These settings narrowed to one lane: its server's token and allowlist, its channel, and
    /// its project's repo. Env overrides of the token and repo apply to the primary lane only.
    pub fn for_lane(&self, lane: &Lane) -> Settings {
        let mut s = self.clone();
        if lane.primary {
            return s;
        }
        if let Some(sv) = self.server(&lane.server) {
            s.token = sv.token.clone();
            s.allowed = sv.allowed.clone();
        } else {
            s.token = None;
        }
        s.channel_id = Some(lane.channel.clone());
        if let Some(r) = self
            .project_for(&lane.channel)
            .and_then(|p| p.repo.clone())
            .filter(|r| !r.trim().is_empty())
        {
            s.repo = r;
        }
        s
    }

    /// The rules for messages from `channel`, if its project has any.
    pub fn rules_for(&self, channel: &str) -> Option<&str> {
        self.project_for(channel).and_then(ProjectConfig::rules)
    }

    pub fn token(&self) -> Result<&str, String> {
        self.token
            .as_deref()
            .ok_or_else(|| "no bot token: set DISCORD_BOT_TOKEN or configure frogg.discord".into())
    }

    pub fn channel(&self) -> Result<&str, String> {
        self.channel_id
            .as_deref()
            .ok_or_else(|| "no channel: set DISCORD_CHANNEL_ID or configure frogg.discord".into())
    }

    /// The provider account triage agents run on: the configured id, else the named account in the
    /// daemon's `config.json` (discord.mjs's `paz()`).
    pub fn provider_account_id(&self) -> Option<String> {
        if let Some(id) = &self.agent.provider_account_id {
            return Some(id.clone());
        }
        let name = self.agent.provider_account_name.as_deref()?.to_lowercase();
        let cfg: Value = serde_json::from_str(
            &std::fs::read_to_string(self.frogg_home.join("config.json")).ok()?,
        )
        .ok()?;
        let provider = &self.agent.provider;
        cfg["providerAccounts"][provider]["accounts"]
            .as_array()?
            .iter()
            .find(|a| a["name"].as_str().map(str::to_lowercase).as_deref() == Some(&name))
            .and_then(|a| a["id"].as_str())
            .map(str::to_owned)
    }
}

fn read_trimmed(p: &Path) -> Option<String> {
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub fn default_device_name() -> String {
    let host = env("HOSTNAME")
        .or_else(|| env("COMPUTERNAME"))
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_owned())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "host".into());
    format!("{host} frogg-discord plugin")
}

/// `host:port` → `ws://host:port/ws`; `http(s)://` → `ws(s)://`; a bare origin gets `/ws`.
pub fn normalize_daemon_url(input: &str) -> String {
    let t = input.trim().trim_end_matches('/');
    let t = t.strip_prefix("tcp://").unwrap_or(t);
    let (scheme, rest) = if let Some(r) = t.strip_prefix("wss://") {
        ("wss", r)
    } else if let Some(r) = t.strip_prefix("ws://") {
        ("ws", r)
    } else if let Some(r) = t.strip_prefix("https://") {
        ("wss", r)
    } else if let Some(r) = t.strip_prefix("http://") {
        ("ws", r)
    } else {
        ("ws", t)
    };
    if rest.contains('/') {
        format!("{scheme}://{rest}")
    } else {
        format!("{scheme}://{rest}/ws")
    }
}

/// The daemon's HTTP origin, for the pairing endpoints.
pub fn http_origin(ws_url: &str) -> String {
    let (scheme, rest) = if let Some(r) = ws_url.strip_prefix("wss://") {
        ("https", r)
    } else {
        ("http", ws_url.strip_prefix("ws://").unwrap_or(ws_url))
    };
    let host = rest.split('/').next().unwrap_or(rest);
    format!("{scheme}://{host}")
}

pub fn is_loopback_url(ws_url: &str) -> bool {
    let rest = ws_url.split("://").nth(1).unwrap_or(ws_url);
    let host_port = rest.split('/').next().unwrap_or("");
    let host = if let Some(h) = host_port.strip_prefix('[') {
        h.split(']').next().unwrap_or("")
    } else {
        host_port
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(host_port)
    };
    matches!(host, "localhost" | "::1") || host.starts_with("127.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn daemon_urls() {
        assert_eq!(
            normalize_daemon_url("127.0.0.1:9999"),
            "ws://127.0.0.1:9999/ws"
        );
        assert_eq!(
            normalize_daemon_url("https://h.example:443"),
            "wss://h.example:443/ws"
        );
        assert_eq!(normalize_daemon_url("ws://a:1/ws"), "ws://a:1/ws");
        assert_eq!(http_origin("wss://h:1/ws"), "https://h:1");
        assert!(is_loopback_url("ws://127.0.0.1:9999/ws"));
        assert!(is_loopback_url("ws://[::1]:9999/ws"));
        assert!(!is_loopback_url("ws://10.0.0.2:9999/ws"));
    }

    #[test]
    fn legacy_sidecar_config_moves_to_plugin_json() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sidecar.json"), r#"{"repo":"/r"}"#).unwrap();
        let p = config_path(dir.path());
        assert_eq!(p, dir.path().join("plugin.json"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), r#"{"repo":"/r"}"#);
        assert!(!dir.path().join("sidecar.json").exists());
        std::fs::write(dir.path().join("sidecar.json"), "{}").unwrap();
        assert_eq!(config_path(dir.path()), dir.path().join("plugin.json"));
        assert!(dir.path().join("sidecar.json").exists());
    }

    #[test]
    fn legacy_channel_migrates_to_a_default_project() {
        let cfg: PluginConfig =
            serde_json::from_value(json!({ "channelId": "c1", "repo": "/r" })).unwrap();
        let p = effective_projects(&cfg, Some("c1"), Some("/r"));
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].name, "default");
        assert_eq!(p[0].channel_ids, vec!["c1"]);
        assert_eq!(p[0].repo.as_deref(), Some("/r"));
        assert!(effective_projects(&PluginConfig::default(), None, None).is_empty());
        // Saved back unchanged: no projects key appears until the UI writes one.
        assert!(!serde_json::to_string(&cfg).unwrap().contains("projects"));
    }

    #[test]
    fn projects_round_trip_and_rules_trim() {
        let cfg: PluginConfig = serde_json::from_value(json!({
            "projects": [
                { "name": "frogg", "repo": "/f", "channelIds": ["1", "2"], "rules": "  file issues  " },
                { "name": "other", "channelIds": ["3"], "rules": "   " }
            ]
        }))
        .unwrap();
        let p = effective_projects(&cfg, Some("legacy"), None);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].rules(), Some("file issues"));
        assert_eq!(p[1].rules(), None);
        let back: PluginConfig =
            serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn servers_and_lanes() {
        let cfg: PluginConfig = serde_json::from_value(json!({
            "botToken": "legacy",
            "allowedUserIds": ["9"],
            "servers": [
                { "id": "a", "name": "A" },
                { "id": "b", "name": "B", "botToken": "tok-b", "allowedUserIds": "7" }
            ],
            "projects": [
                { "name": "frogg", "repo": "/f", "channelIds": ["1"], "rules": "R1",
                  "channels": [{ "server": "b", "id": "2" }] },
                { "name": "web", "repo": "/w", "channels": [{ "server": "b", "id": "3" }] }
            ]
        }))
        .unwrap();
        let s = Settings::resolve(&cfg);
        assert_eq!(s.servers[0].token.as_deref(), Some("legacy"));
        assert_eq!(s.servers[1].allowed, vec!["7"]);
        let lanes: Vec<(&str, &str, bool)> = s
            .lanes
            .iter()
            .map(|l| (l.server.as_str(), l.channel.as_str(), l.primary))
            .collect();
        assert_eq!(
            lanes,
            vec![("a", "1", true), ("b", "2", false), ("b", "3", false)]
        );
        let web = s.for_lane(&s.lanes[2]);
        assert_eq!(web.token.as_deref(), Some("tok-b"));
        assert_eq!(web.channel_id.as_deref(), Some("3"));
        assert_eq!(web.repo, "/w");
        assert_eq!(web.allowed, vec!["7"]);
        assert_eq!(s.for_lane(&s.lanes[1]).rules_for("2"), Some("R1"));
        let dir = Path::new("/st");
        assert_eq!(lane_dir(dir, &s.lanes[0]), dir);
        assert_eq!(lane_dir(dir, &s.lanes[2]), dir.join("lanes/3"));
    }

    #[test]
    fn legacy_token_becomes_the_default_server() {
        let cfg: PluginConfig =
            serde_json::from_value(json!({ "botToken": "t", "channelId": "5" })).unwrap();
        let s = Settings::resolve(&cfg);
        assert_eq!(s.servers.len(), 1);
        assert_eq!(s.servers[0].id, DEFAULT_SERVER);
        assert_eq!(s.servers[0].token.as_deref(), Some("t"));
        assert_eq!(s.lanes.len(), 1);
        assert!(s.lanes[0].primary);
        assert_eq!(s.lanes[0].project.as_deref(), Some("default"));
    }

    #[test]
    fn repo_refresh_is_off_unless_enabled() {
        let mut cfg = PluginConfig::default();
        assert_eq!(Settings::resolve(&cfg).repo_refresh, None);
        cfg.repo_refresh.enabled = Some(true);
        assert_eq!(
            Settings::resolve(&cfg).repo_refresh.as_deref(),
            Some("main")
        );
        cfg.repo_refresh.branch = Some("frogg-next".into());
        assert_eq!(
            Settings::resolve(&cfg).repo_refresh.as_deref(),
            Some("frogg-next")
        );
        let raw: PluginConfig =
            serde_json::from_str(r#"{"repoRefresh":{"enabled":true,"branch":"x"}}"#).unwrap();
        assert_eq!(raw.repo_refresh.branch.as_deref(), Some("x"));
        assert!(!serde_json::to_string(&PluginConfig::default())
            .unwrap()
            .contains("repoRefresh"));
    }

    #[test]
    fn ids_from_string_or_array() {
        assert_eq!(parse_ids(Some(&json!("1, 2,,3"))), vec!["1", "2", "3"]);
        assert_eq!(parse_ids(Some(&json!(["4", "5"]))), vec!["4", "5"]);
        assert!(parse_ids(None).is_empty());
    }
}
