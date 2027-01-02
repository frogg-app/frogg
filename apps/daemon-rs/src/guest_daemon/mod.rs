//! Guest mode: a daemon that serves one guest, in a container of its own
//! (`docs/plans/guest-access.md`). On when `FROGG_GUEST_CONFIG` names a file, in a build whose
//! brand has guest access; with the variable unset, nothing here runs.
//!
//! In this mode nobody is an owner. The only way in is the sign-in page's username and password
//! ([`sign_in`]), which makes a `developer` device; the daemon password, the local token, claiming
//! and pairing are off (`AuthConfig::for_guest`), and any stored device is a developer at most.
//! The page and the daemon answer on one port, so one tunnel hostname is enough.
//!
//! The container is what holds a guest, and the model gateway outside it what limits a provider on
//! an API key. This only matches them: whoever can prompt the agent can also run programs as this
//! daemon's user, so a provider on a sign-in ([`grants::Login`]) is limited by nothing stronger.

pub mod gateway;
pub mod grants;
pub mod provider_login;
pub mod sign_in;
mod sign_ins;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

pub use grants::Grants;

pub const CONFIG_ENV: &str = "FROGG_GUEST_CONFIG";
const USERNAME_MAX: usize = 64;

/// The file as written. Never `Debug`: it holds the password hash and the gateway tokens.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConfigFile {
    username: String,
    password_hash: String,
    project_path: PathBuf,
    grants: Vec<grants::Grant>,
}

pub struct Guest {
    pub username: String,
    pub password_hash: String,
    pub project_path: PathBuf,
    pub grants: Arc<Grants>,
    pub attempts: sign_in::Attempts,
    logins: provider_login::Logins,
}

impl Guest {
    /// `enabled` is the brand's `guestAccess.enabled`. Set but unusable is always an error:
    /// starting without the restrictions instead would be a daemon anyone in here owns.
    pub fn from_env(
        enabled: bool,
        file: Option<std::ffi::OsString>,
        home: Option<&Path>,
    ) -> Result<Option<Arc<Self>>, String> {
        let Some(file) = file else { return Ok(None) };
        if !enabled {
            return Err(format!(
                "{CONFIG_ENV} is set, but this build has no guest access"
            ));
        }
        let home = home.ok_or("Guest mode needs a daemon home")?;
        let text = std::fs::read_to_string(&file)
            .map_err(|e| format!("Cannot read {}: {e}", file.to_string_lossy()))?;
        let user_home = PathBuf::from(crate::agents::user_home());
        let guest = Self::parse(&text, home, &user_home)?;
        Ok(Some(Arc::new(guest)))
    }

    pub fn parse(text: &str, home: &Path, user_home: &Path) -> Result<Self, String> {
        let config: ConfigFile =
            serde_json::from_str(text).map_err(|e| format!("Invalid guest config: {e}"))?;
        let username = config.username.trim().to_string();
        let length = username.chars().count();
        if !(1..=USERNAME_MAX).contains(&length) || username.chars().any(char::is_control) {
            return Err(format!(
                "The guest's username must be 1 to {USERNAME_MAX} plain characters"
            ));
        }
        if !crate::auth::is_scrypt_hash(&config.password_hash) {
            return Err("The guest's passwordHash is not an scrypt hash".into());
        }
        if !config.project_path.is_absolute() {
            return Err("The guest's projectPath must be absolute".into());
        }
        Ok(Self {
            username,
            password_hash: config.password_hash,
            project_path: config.project_path,
            grants: Arc::new(Grants::new(config.grants, home, user_home)?),
            attempts: Default::default(),
            logins: Default::default(),
        })
    }

    /// `server_info.guest`.
    pub fn info(&self) -> Value {
        json!({ "username": self.username, "grants": self.grants.info() })
    }

    /// Signs everyone out when the username or password is not the one from the last start: a
    /// device outlives the password it signed in with. Call before the device store opens.
    pub fn sign_out_if_changed(&self, home: &Path) -> Result<(), String> {
        let mark = Sha256::new()
            .chain_update(self.username.as_bytes())
            .chain_update([0])
            .chain_update(self.password_hash.as_bytes())
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let file = home.join("guest-sign-in");
        if std::fs::read_to_string(&file).is_ok_and(|old| old.trim() == mark) {
            return Ok(());
        }
        match std::fs::remove_file(home.join("principals.json")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("Cannot sign the guest's old devices out: {e}"))
            }
            _ => {}
        }
        crate::store::atomic::write_private_atomic(&file, mark.as_bytes())
            .map_err(|e| format!("Cannot write {}: {e}", file.display()))
    }

    /// Lists the shared project, so the guest finds it without adding it.
    pub async fn add_project(&self) {
        let request = json!({ "type": "project.add.request", "requestId": "guest",
            "cwd": self.project_path.to_string_lossy() });
        let (pushes, _keep) = tokio::sync::mpsc::channel(8);
        let session = crate::workspaces::Session::new(pushes);
        match crate::workspaces::handle(&request, session.handle_ctx(&request)).await {
            Some(outcome) => {
                let error = &outcome.reply["message"]["payload"]["error"];
                if !error.is_null() {
                    tracing::warn!(%error, "could not add the guest's project");
                }
            }
            None => tracing::warn!("could not add the guest's project"),
        }
    }
}

/// Requests a guest daemon refuses whatever the role: everything that opens or drives a terminal
/// or runs a command the user wrote (scripts, services, loops, the Hub, plugins, an editor), and
/// the Companion, which runs on a model outside the grants. The agent keeps its own tools.
pub fn refuses(kind: &str) -> bool {
    kind.contains("terminal")
        || [
            "workspace.script.",
            "loop/",
            "hub.",
            "plugins.",
            "companion.",
        ]
        .iter()
        .any(|prefix| kind.starts_with(prefix))
        || matches!(
            kind,
            "start_workspace_script_request"
                | "open_in_editor_request"
                | "list_available_editors_request"
        )
}

/// Leaves only the caller's own device in a `device.list` answer.
pub fn own_device(reply: &mut Value) {
    if reply["type"] == "device.list.response" {
        if let Some(devices) = reply["payload"]["devices"].as_array_mut() {
            devices.retain(|d| d["current"] == true);
        }
    }
}

/// Takes what [`refuses`] refuses out of `server_info`'s features.
pub fn trim_features(features: &mut Map<String, Value>) {
    features.retain(|name, _| {
        let name = name.to_lowercase();
        !["terminal", "shell", "script", "plugin", "hub", "companion"]
            .iter()
            .any(|gone| name.contains(gone))
            || name.contains("github")
    });
}

static COMMANDS_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Turns off the commands a project's `frogg.json` runs around a worktree, for this process: the
/// guest can write that file.
pub fn turn_project_commands_off() {
    COMMANDS_OFF.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// `commands` of a `frogg.json`, unless they are off.
pub fn project_commands(commands: Vec<String>) -> Vec<String> {
    if COMMANDS_OFF.load(std::sync::atomic::Ordering::Relaxed) {
        return Vec::new();
    }
    commands
}

/// Which daemon routes a guest daemon answers. Everything else under a daemon prefix is 404:
/// claiming, pairing, the owner-minting password login, the connector and whatever is added later.
pub fn serves(path: &str) -> bool {
    matches!(
        path,
        "/ws"
            | "/api/health"
            | "/api/identity"
            | "/api/identity/proof"
            | "/api/setup/status"
            | "/api/status"
            | "/api/files/download"
            | "/mcp/agents"
    ) || path
        .strip_prefix("/api/notifications/")
        .is_some_and(|rest| rest.ends_with("/audio"))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn home() -> PathBuf {
        let home = std::env::temp_dir().join(format!("frogg-guest-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    /// scrypt("pw-1"), cheap on purpose.
    pub const HASH: &str =
        "scrypt$1024$8$1$BwcHBwcHBwcHBwcHBwcHBw$j_V8ldW7LEBtQ3V422K4iHWokgqNz7P0MV3FY2TqLHY";

    pub fn config() -> Value {
        json!({
            "username": "anna",
            "passwordHash": HASH,
            "projectPath": "/workspace/app",
            "grants": [
                { "provider": "claude", "models": ["claude-sonnet-5", "claude-haiku-5"],
                  "maxEffort": "medium", "gatewayUrl": "http://gateway:8080/", "gatewayToken": "tok" },
                { "provider": "codex", "models": ["gpt-6"], "maxEffort": "high",
                  "gatewayUrl": "http://gateway:8080", "gatewayToken": "tok" },
            ],
        })
    }

    pub fn guest(home: &Path) -> Arc<Guest> {
        Arc::new(Guest::parse(&config().to_string(), home, home).unwrap())
    }

    #[test]
    fn inert_when_unset_and_refused_without_the_brand_switch() {
        let home = home();
        let file = home.join("guest.json");
        std::fs::write(&file, config().to_string()).unwrap();
        let read = |enabled, file: Option<&Path>| {
            Guest::from_env(enabled, file.map(Into::into), Some(&home)).map(|g| g.is_some())
        };
        assert_eq!(read(false, None), Ok(false));
        assert_eq!(read(true, None), Ok(false));
        assert_eq!(read(true, Some(&file)), Ok(true));
        assert!(read(false, Some(&file)).unwrap_err().contains("no guest"));
        // Never a fall back to an unrestricted daemon.
        assert!(read(true, Some(Path::new(""))).is_err());
        assert!(read(true, Some(&home.join("missing"))).is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_config_that_cannot_be_held_to_is_refused() {
        let home = home();
        let with = |path: &str, value: Value| {
            let mut config = config();
            let (at, key) = path.rsplit_once('/').unwrap();
            match config.pointer_mut(path) {
                Some(old) => *old = value,
                None => config.pointer_mut(at).unwrap()[key] = value,
            }
            Guest::parse(&config.to_string(), &home, &home)
                .map(|_| ())
                .err()
        };
        assert_eq!(with("/username", json!(" anna ")), None);
        for (path, bad) in [
            ("/username", json!("")),
            ("/username", json!("a\nb")),
            ("/passwordHash", json!("plain")),
            ("/passwordHash", json!("scrypt$1000$8$1$AA$AA")),
            ("/projectPath", json!("app")),
            ("/grants", json!([])),
            ("/grants/0/models", json!([])),
            ("/grants/0/maxEffort", json!("huge")),
            ("/grants/0/provider", json!("codex")),
            ("/grants/0/provider", json!("nothing")),
            ("/grants/0/login", json!("copied")),
            // No known way to send these through a gateway.
            ("/grants/0/provider", json!("copilot")),
            ("/grants/0/provider", json!("cursor")),
            ("/grants/0/gatewayToken", Value::Null),
            ("/grants/0/gatewayUrl", json!("ftp://x")),
        ] {
            assert!(with(path, bad.clone()).is_some(), "{path} {bad}");
        }
        let mut extra = config();
        extra["owner"] = json!(true);
        assert!(Guest::parse(&extra.to_string(), &home, &home).is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_new_password_signs_the_old_devices_out() {
        let home = home();
        let guest = guest(&home);
        let principals = home.join("principals.json");
        std::fs::write(&principals, "{}").unwrap();
        guest.sign_out_if_changed(&home).unwrap();
        assert!(!principals.exists(), "devices nobody signed in for");
        std::fs::write(&principals, "{}").unwrap();
        guest.sign_out_if_changed(&home).unwrap();
        assert!(principals.exists(), "a restart keeps them");
        let mut changed = config();
        changed["passwordHash"] = json!(crate::device_rpc::hash_password("another one"));
        let changed = Guest::parse(&changed.to_string(), &home, &home).unwrap();
        changed.sign_out_if_changed(&home).unwrap();
        assert!(!principals.exists());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn every_way_to_a_terminal_or_a_command_is_refused() {
        let refused: Vec<&str> = crate::authz_table::INBOUND
            .iter()
            .map(|(kind, _, _)| *kind)
            .filter(|kind| refuses(kind))
            .collect();
        for kind in [
            "create_terminal_request",
            "subscribe_terminal_request",
            "subscribe_terminals_request",
            "list_terminals_request",
            "terminal_input",
            "kill_terminal_request",
            "capture_terminal_request",
            "terminal.rename.request",
            "start_workspace_script_request",
            "workspace.script.start.request",
            "workspace.script.stop.request",
            "loop/run",
            "hub.execution.agent.create.request",
            "plugins.rpc.call.request",
            "open_in_editor_request",
        ] {
            assert!(refused.contains(&kind), "{kind}");
        }
        for kind in [
            "create_agent_request",
            "send_agent_message_request",
            "file_explorer_request",
        ] {
            assert!(!refuses(kind), "{kind}");
        }
        let mut features = json!({ "terminalStartCommand": true, "terminal-restore-modes": true,
            "agentShellEscape": true, "workspaceScriptManagement": true, "plugins": true,
            "chats": true, "checkoutGithubSetAutoMerge": true, "hubRelationship": true });
        trim_features(features.as_object_mut().unwrap());
        assert_eq!(
            features,
            json!({ "chats": true, "checkoutGithubSetAutoMerge": true })
        );
    }

    #[test]
    fn only_named_routes_are_served() {
        for path in ["/ws", "/api/health", "/api/notifications/n1/audio"] {
            assert!(serves(path), "{path}");
        }
        for path in [
            "/api/auth/login",
            "/api/setup/claim",
            "/api/setup/offer",
            "/api/setup/request",
            "/api/setup/request/x",
            "/connector/mcp",
            "/internal/front/connector-relay",
            "/public/x",
            // Terminals are off.
            "/api/terminal-activity",
            "/api/anything-new",
        ] {
            assert!(!serves(path), "{path}");
        }
    }
}
