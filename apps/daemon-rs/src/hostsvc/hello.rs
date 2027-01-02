//! The session handshake when this front runs with no Node worker: the `hello` checks of
//! `handleVerifiedHello` and the `server_info` status of `buildServerInfoStatusPayload`
//! (websocket-server.ts). With a worker, Node answers `hello` and this is unused.
//!
//! Only what the native runtime serves is advertised. Node features gated on services
//! the front does not run (device access RPCs, presence, update/service control,
//! dev channel, web UI control, spoken alerts, relay config RPCs) are left out.

use crate::auth::Role;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// `WS_PROTOCOL_VERSION` in websocket-server.ts.
pub const PROTOCOL_VERSION: i64 = 1;
/// `WS_CLOSE_INVALID_HELLO`.
pub const CLOSE_INVALID_HELLO: u16 = 4002;
/// `WS_CLOSE_INCOMPATIBLE_PROTOCOL`.
pub const CLOSE_INCOMPATIBLE_PROTOCOL: u16 = 4003;

/// Why a `hello` is refused, as the close Node sends.
#[derive(Debug, PartialEq)]
pub struct Refusal {
    pub code: u16,
    pub reason: &'static str,
}

/// Checks a raw `hello` frame. `Ok(client_id)` when it is accepted.
pub fn check(text: &str) -> Result<String, Refusal> {
    let invalid = Refusal {
        code: CLOSE_INVALID_HELLO,
        reason: "Invalid hello",
    };
    let hello: Value = serde_json::from_str(text).map_err(|_| invalid)?;
    if hello.get("protocolVersion").and_then(Value::as_i64) != Some(PROTOCOL_VERSION) {
        return Err(Refusal {
            code: CLOSE_INCOMPATIBLE_PROTOCOL,
            reason: "Incompatible protocol version",
        });
    }
    let client_id = hello
        .get("clientId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if client_id.is_empty() {
        return Err(Refusal {
            code: CLOSE_INVALID_HELLO,
            reason: "Invalid hello",
        });
    }
    Ok(client_id.to_string())
}

/// `session.clientKey()`.
pub fn client_key(client_id: &str) -> String {
    let digest = Sha256::digest(format!("frogg-client:{client_id}").as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex[..16].to_string()
}

/// What the native runtime serves, from the per-module flags.
#[derive(Debug, Default, Clone, Copy)]
pub struct Native {
    pub workspaces: bool,
    pub files: bool,
    pub agents: bool,
    pub terminals: bool,
    pub plugins: bool,
    pub connector: bool,
    /// Hub relationships (`hubexec`) are running.
    pub hub: bool,
    /// The identity store (`identity/`) is open and the `device.*` RPCs are served.
    pub user_profiles: bool,
    /// The device store is open: `auth.device.*`, pairing and `set_role` (device_rpc.rs).
    pub devices: bool,
    /// `daemon.dev_daemon.*` are served (dev_daemon.rs): a home is set.
    pub dev_daemon: bool,
    /// `daemon.service.*` are served (service_installer.rs): a home is set.
    pub service: bool,
    /// `daemon.web_ui.*` are served (web_ui_server.rs): a home and no worker.
    pub web_ui: bool,
}

fn on_dev(f: &mut Map<String, Value>, served: bool) {
    if served {
        f.insert("daemonChannelControl".into(), json!(true));
        f.insert("devDaemonRebuild".into(), json!(true));
    }
}

/// The paired device the connection is bound to (`serverInfoDevice`).
pub struct CallerDevice<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub role: &'a str,
    pub principal_id: &'a str,
}

pub struct Facts<'a> {
    pub server_id: &'a str,
    pub hostname: &'a str,
    pub version: &'a str,
    pub role: Role,
    pub client_id: &'a str,
    pub native: Native,
    pub device: Option<CallerDevice<'a>>,
    /// The owner-only security posture (`hostsvc::security`).
    pub security: Option<Value>,
    /// A scoped grant (a Hub relationship) instead of the role's permissions.
    pub permissions: Option<&'a [String]>,
    /// `capabilities.voice` (`voice::mode::capability`); absent when speech is not loaded.
    pub voice: Option<Value>,
    /// Alerts can be spoken (`spokenAlerts.isAvailable()`): see [`spoken_notifications`].
    pub spoken_notifications: bool,
}

/// `spokenAlerts.isAvailable()`: native voice is on, spoken notifications are enabled and a
/// TTS route is servable. Read at each hello so config changes show on reconnect.
pub fn spoken_notifications() -> bool {
    crate::voice::conn::enabled() && crate::voice::alerts::Alerts::shared().available()
}

/// This daemon's identity and native modules, for sessions served away from a
/// client connection (the Hub's).
pub struct Daemon {
    pub server_id: String,
    pub hostname: String,
    pub version: String,
    pub native: Native,
}

static DAEMON: std::sync::OnceLock<Daemon> = std::sync::OnceLock::new();

pub fn set_daemon(daemon: Daemon) {
    let _ = DAEMON.set(daemon);
}

pub fn daemon() -> Option<&'static Daemon> {
    DAEMON.get()
}

fn role_str(role: Role) -> &'static str {
    // Old apps parse server_info's role as a closed enum without "developer".
    role.as_legacy()
}

/// The `server_info` status frame, field order as Node's.
pub fn server_info(facts: &Facts) -> Value {
    let permissions: Vec<&str> = match facts.permissions {
        Some(granted) => granted.iter().map(String::as_str).collect(),
        None => crate::authz::Permission::ALL
            .iter()
            .filter(|p| facts.role >= p.min_role())
            .map(|p| p.as_str())
            .collect(),
    };
    let mut payload = Map::new();
    payload.insert("status".into(), json!("server_info"));
    payload.insert("brand".into(), crate::branding::identity());
    payload.insert("serverId".into(), json!(facts.server_id));
    payload.insert("hostname".into(), json!(facts.hostname));
    payload.insert("version".into(), json!(facts.version));
    payload.insert("permissions".into(), json!(permissions));
    if let Some(device) = facts.device.as_ref() {
        payload.insert(
            "device".into(),
            json!({ "id": device.id, "name": device.name, "role": device.role }),
        );
    }
    payload.insert("callerRole".into(), json!(role_str(facts.role)));
    // `getSenderPrincipalId`: an owner's messages are stamped as the "owner" principal,
    // anyone else's as the principal of the device it paired as.
    if facts.role == Role::Owner {
        payload.insert("callerPrincipalId".into(), json!("owner"));
    } else if let Some(device) = facts.device.as_ref() {
        payload.insert("callerPrincipalId".into(), json!(device.principal_id));
    }
    payload.insert("callerClientKey".into(), json!(client_key(facts.client_id)));
    payload.insert(
        "desktopManaged".into(),
        json!(crate::daemon_update::desktop_managed()),
    );
    // The Companion patch (companion/mod.rs) replaces `companion` when it runs here.
    let mut capabilities = Map::new();
    capabilities.insert(
        "companion".into(),
        json!({ "enabled": false, "reason": crate::companion::model::DISABLED_MESSAGE }),
    );
    if let Some(voice) = facts.voice.as_ref() {
        capabilities.insert("voice".into(), voice.clone());
    }
    payload.insert("capabilities".into(), Value::Object(capabilities));
    if facts.role == Role::Owner {
        if let Some(security) = facts.security.as_ref() {
            payload.insert("security".into(), security.clone());
        }
    }
    payload.insert("chatProviders".into(), json!(["claude"]));
    payload.insert(
        "features".into(),
        Value::Object(features(
            &facts.native,
            facts.role,
            facts.spoken_notifications,
        )),
    );
    json!({ "type": "session", "message": { "type": "status", "payload": payload } })
}

/// Features whose requests no native module answers yet: a client gated on one of these would
/// get `unsupported` errors, so they stay off until the handler lands (drop the key then).
pub const NOT_SERVED: &[&str] = &[];

fn features(n: &Native, role: Role, spoken: bool) -> Map<String, Value> {
    let mut f = Map::new();
    let mut on = |key: &str, cond: bool| {
        if cond && !NOT_SERVED.contains(&key) {
            f.insert(key.into(), json!(true));
        }
    };
    on("deviceRoles", true);
    // COMPAT(spokenNotifications): added in v0.1.14; `spokenAlerts.isAvailable()`.
    on("spokenNotifications", spoken);
    on("deviceAccess", n.devices);
    // Only the owner can set roles, so only an owner is told it can.
    on("deviceRoleManagement", n.devices && role == Role::Owner);
    // daemon.skills.* (skills/mod.rs) and the legacy skill RPCs.
    on("skillsManagement", true);
    on("skillManagement", true);
    // The posture is computed here and acknowledgements are written to config.json.
    on("securityPosture", true);
    on("securityAcknowledge", true);
    on("hubRelationship", n.hub);
    // COMPAT(userProfiles): added in v1.8.0-next.9; gates device.* and the Profile page.
    on("userProfiles", n.user_profiles);
    // COMPAT(userProfilesV2): phase 2 (profile.*, identifier.*, email.config.*); next.9 hosts
    // advertise userProfiles without these handlers.
    on("userProfilesV2", n.user_profiles);
    // COMPAT(userProfilesV3): phase 3 (device.raise, users.directory, mention.*, notify.prefs.*,
    // audit.list).
    on("userProfilesV3", n.user_profiles);
    // COMPAT(userProfilesV4): phase 4 (usage.by_user, user.policy.*, account.access.*,
    // handoff.send, per-user quotas and default accounts).
    on("userProfilesV4", n.user_profiles);
    // COMPAT(userProfilesV5): added in v1.8.0-next.25: device.request_join, approve_join,
    // deny_join and separate, and unpricedTokens in usage.
    on("userProfilesV5", n.user_profiles);
    // COMPAT(mentionDevices): added in v1.8.0-next.67: `devices` in users.directory and
    // `deviceIds` in mention.create.
    on("mentionDevices", n.user_profiles);
    // Served from the front's own stores with no worker (main.rs `workerless_rpc`,
    // `daemon_config_store.rs`): `daemon.get_status`, `daemon.get_pairing_offer` and relay
    // changes through `set_daemon_config`.
    on("daemonStatusRpc", true);
    on("relayConfig", true);
    // `daemon.config.reload` (daemon_config_store.rs).
    on("daemonConfigReload", true);
    on("relayEndpointConfig", true);
    // presence.report / presence.get / presence.update (session_presence.rs), set up at the
    // native hello this server_info answers.
    on("sessionPresence", true);
    // COMPAT(bugReport): the "Report bug" button; only when a destination is configured
    // (config.json `bugReports` or the brand's `services.bugReports`, bug_report.rs).
    on("bugReport", crate::bug_report::enabled());
    // guests.* (guests/): only its owner can make a sandbox.
    on(
        "guestAccess",
        crate::guests::available() && role == Role::Owner,
    );
    // presence.list_connections, from the same connections (session_presence.rs).
    on("connectedClients", true);
    on("chats", n.agents);
    on("messageSender", n.agents);
    on("messageOnBehalfOf", n.agents);
    on("messageFromPlugin", n.agents);
    on("claudeConnector", n.connector);
    on("directorySync", n.files);
    on("directoryZip", n.files);
    on("terminalStartCommand", n.terminals);
    on("archivedChats", n.workspaces);
    on("providerAgentDefinitions", n.agents);
    on("agentCleanCut", n.agents);
    on("agentShellEscape", n.agents);
    on("agentMessageSender", n.agents);
    // COMPAT(messageToPeople): added in v1.8.0-next.67: `toPeople` on send_agent_message_request
    // (held_note.rs).
    on("messageToPeople", n.agents);
    on("plugins", n.plugins);
    on("pluginPolicy", n.plugins);
    on("pluginLogs", n.plugins);
    // plugins.dev.get_client (plugins/service/dev.rs): the client half of a dev-linked plugin.
    on("pluginDevClient", n.plugins);
    on("workspaceCreatedAt", n.workspaces);
    on("providersSnapshot", n.agents);
    // A null provider entry in `set_daemon_config` (daemon_config_store.rs).
    on("providerRemoval", n.agents);
    // `import_agent_request` with a workspaceId (agents/mod.rs `import_workspace`).
    on("importSessionWorkspaceTarget", n.agents && n.workspaces);
    // diagnostics.request (agents/diagnostics.rs).
    on("daemonDiagnostics", n.agents);
    // Claude Code's own MCP and plugin files (agents/account_mcp.rs, agents/marketplace.rs).
    on("providerMcpServers", n.agents);
    on("projectMarketplace", n.agents);
    on("providersSnapshotCwd", n.agents);
    on("checkoutRefresh", n.workspaces);
    // checkout.ci.list_runs and watch_runs/unwatch_runs (workspaces/forge/ci_watch.rs).
    on("ciRuns", n.workspaces);
    on("ciRunWatch", n.workspaces);
    on("ciJobLogs", n.workspaces);
    on("ciJobLogTail", n.workspaces);
    // workspaces/forge.rs and streams.rs.
    on("forgeSearch", n.workspaces);
    // GitLab and Gitea (workspaces/forge/).
    on("forgeProviders", n.workspaces);
    // workspaces/forge/repo_search.rs.
    on("workspaceGithubRepositorySearch", n.workspaces);
    on("forgeCheckDetails", n.workspaces);
    on("githubCheckDetails", n.workspaces);
    on("checkoutForgeSetAutoMerge", n.workspaces);
    on("checkoutGithubSetAutoMerge", n.workspaces);
    on("releaseStreams", n.workspaces);
    // push/native.rs.
    on("pushTokenRevocation", true);
    on("workspaceMultiplicity", n.workspaces);
    on("projectRemove", n.workspaces);
    on("projectAdd", n.workspaces);
    on("projectImport", n.workspaces);
    on("projectList", n.workspaces);
    on("worktreeRestore", n.workspaces);
    on("workspaceRecovery", n.workspaces);
    on("archiveView", n.workspaces);
    on("workspaceFileEditing", n.files);
    on("terminal-restore-modes", n.terminals);
    on("terminal-input-mode-replay", n.terminals);
    on("terminal-size-ownership", n.terminals);
    on("rewind", n.agents);
    on("agentTimelinePromptIndex", n.agents);
    on("agentHistorySearch", n.agents);
    on("agentDetach", n.agents);
    on("agentThinkingUpdate", n.agents);
    on("agentForkContext", n.agents);
    on("agentForkContextCursor", n.agents);
    on("agentSideChat", n.agents);
    on("providerSubagents", n.agents);
    // provider.account.* and provider.usage.list are native (agents/provider_rpc.rs,
    // agents/usage/); the client reads per-account usage only with both.
    on("providerAccounts", n.agents);
    on("providerUsageAccountScoped", n.agents);
    on("providerUsageList", n.agents);
    // provider.account.* rename/sign-out/export/import/set_enabled/preferences/allowed models
    // and agent.provider_account.transfer (agents/provider_rpc.rs, agents/mod.rs).
    on("providerAccountManagement", n.agents);
    on("providerAccountAllowedModels", n.agents);
    on("providerAccountSetEnabled", n.agents);
    on("providerAccountPreferences", n.agents);
    on("providerAccountLaunchArgs", n.agents);
    on("agentProviderAccountTransfer", n.agents);
    on("providerUpdates", n.agents);
    on("claudePluginUpdates", n.agents);
    on("claudeExtraArgs", n.agents);
    on("workspacePinning", n.workspaces);
    on("projectCreateDirectory", n.workspaces);
    on("commitsList", n.workspaces);
    // `project.branches.*` and the report_progress ticker (workspaces/branch_hygiene.rs).
    on("branchHygiene", n.workspaces);
    on("branchReportProgress", n.workspaces);
    // `workspace.forgotten.*` (workspaces/forgotten.rs): reads both workspaces and agents.
    on("forgottenWork", n.workspaces && n.agents);
    on("commitBaseClassification", n.workspaces);
    on("selectiveAgentTimeline", n.agents);
    on("canonicalSubmittedPrompts", n.agents);
    on("stableProjectIdentity", n.workspaces);
    on("workspaceScriptManagement", n.workspaces);
    on("projectCustomIcon", n.workspaces);
    on("fsEntryOps", n.files);
    on("fsEntryDuplicate", n.files);
    on("checkoutDiscardChanges", n.workspaces);
    on("agentConfigApply", n.agents);
    on("agentProcessLifecycle", n.agents);
    on("workspaceLabels", n.workspaces);
    on("projectGithubClone", n.workspaces);
    // Storage and host resources answer on any native session (main.rs, workspaces/storage.rs
    // and owned_storage.rs): daemon.storage.*, daemon.host.get_metrics and the storage_alert
    // status the no-worker front broadcasts.
    let storage = n.workspaces || n.files || n.agents;
    on("hostResources", storage);
    // daemon.host.get_usage, apply_fix and the pressure push (hostsvc/usage).
    on("hostUsage", storage);
    on("storageAlerts", storage);
    on("storageScan", storage);
    on("storageListDir", storage);
    // Node advertises these as booleans even when off.
    // project.todo.* run on the native agents' to-do store (`mcp::todo_session`).
    f.insert("projectTodos".into(), json!(n.agents));
    f.insert("projectTodoOrder".into(), json!(n.agents));
    // daemon.update.* are answered natively wherever a native session is (main.rs).
    let (runs, legacy) = crate::daemon_update::advertised(n.files || n.agents);
    f.insert("daemonSelfUpdate".into(), json!(legacy));
    f.insert("daemonUpdateRuns".into(), json!(runs));
    f.insert("daemonService".into(), json!(n.service));
    // daemon.dev_daemon.* are served wherever a home is (dev_daemon.rs).
    // COMPAT(daemonChannelControl): added in v1.6.7, remove after 2027-09-29.
    on_dev(&mut f, n.dev_daemon);
    // COMPAT(webUiControl): added in v1.6.7, remove after 2027-09-29.
    if n.web_ui {
        f.insert("webUiControl".into(), json!(true));
        // COMPAT(webUiPassword): added in v1.8.0-next.51, remove after 2027-12-31.
        f.insert("webUiPassword".into(), json!(n.devices));
    }
    f.insert("daemonUpdateProgressBytes".into(), json!(runs));
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_version_and_client_id() {
        assert_eq!(
            check(r#"{"type":"hello","clientId":" c1 ","protocolVersion":1}"#),
            Ok("c1".into())
        );
        assert_eq!(
            check(r#"{"type":"hello","clientId":"c","protocolVersion":2}"#)
                .unwrap_err()
                .code,
            CLOSE_INCOMPATIBLE_PROTOCOL
        );
        assert_eq!(
            check(r#"{"type":"hello","clientId":"  ","protocolVersion":1}"#)
                .unwrap_err()
                .code,
            CLOSE_INVALID_HELLO
        );
    }

    #[test]
    fn announces_what_the_native_handlers_serve() {
        let native = Native {
            agents: true,
            workspaces: true,
            ..Native::default()
        };
        let on = features(&native, Role::Owner, false);
        for flag in [
            "daemonConfigReload",
            "forgeProviders",
            "importSessionWorkspaceTarget",
            "providerRemoval",
            "workspaceGithubRepositorySearch",
        ] {
            assert_eq!(on.get(flag), Some(&json!(true)), "{flag}");
        }
    }

    #[test]
    fn client_key_matches_node() {
        // createHash("sha256").update("frogg-client:abc").digest("hex").slice(0, 16)
        assert_eq!(client_key("abc"), "763b8b9f93429435");
    }

    #[test]
    fn spoken_notifications_follow_alert_availability() {
        let facts = |spoken| Facts {
            server_id: "srv",
            hostname: "h",
            version: "1",
            role: Role::Owner,
            client_id: "c",
            native: Native::default(),
            device: None,
            security: None,
            permissions: None,
            voice: None,
            spoken_notifications: spoken,
        };
        let on = server_info(&facts(true));
        assert_eq!(
            on["message"]["payload"]["features"]["spokenNotifications"],
            true
        );
        let off = server_info(&facts(false));
        assert!(off["message"]["payload"]["features"]
            .get("spokenNotifications")
            .is_none());
    }

    #[test]
    fn server_info_follows_role_and_flags() {
        let facts = Facts {
            server_id: "srv",
            hostname: "h",
            version: "1",
            role: Role::Viewer,
            client_id: "c",
            native: Native {
                agents: true,
                ..Native::default()
            },
            device: Some(CallerDevice {
                id: "crd_1",
                name: "Phone",
                role: "viewer",
                principal_id: "prn_1",
            }),
            security: Some(json!({ "findings": [] })),
            permissions: None,
            voice: Some(json!({ "dictation": { "enabled": false, "reason": "d" } })),
            spoken_notifications: false,
        };
        let frame = server_info(&facts);
        let p = &frame["message"]["payload"];
        assert_eq!(p["status"], "server_info");
        assert_eq!(p["callerRole"], "viewer");
        assert_eq!(p["callerPrincipalId"], "prn_1");
        assert_eq!(p["desktopManaged"], false);
        assert_eq!(p["capabilities"]["voice"]["dictation"]["reason"], "d");
        assert!(p["capabilities"]["companion"].is_object());
        assert_eq!(
            p["device"],
            json!({ "id": "crd_1", "name": "Phone", "role": "viewer" })
        );
        assert!(p.get("security").is_none());
        assert_eq!(p["permissions"], json!(["daemon.read", "workspace.read"]));
        assert_eq!(p["features"]["rewind"], true);
        for key in [
            "agentDetach",
            "agentTimelinePromptIndex",
            "providerAgentDefinitions",
            "hostResources",
            "storageAlerts",
            "storageScan",
            "storageListDir",
        ] {
            assert_eq!(p["features"][key], true, "{key}");
        }
        assert!(p["features"].get("projectList").is_none());
        for key in [
            "providerAccountPreferences",
            "agentProviderAccountTransfer",
            "claudePluginUpdates",
            "providerUsageList",
            "skillManagement",
        ] {
            assert_eq!(p["features"][key], true, "{key}");
        }
        // A viewer is never offered role management.
        assert!(p["features"].get("deviceRoleManagement").is_none());
        // The test binary is no versioned install, so the legacy RPC is offered too.
        assert_eq!(p["features"]["daemonUpdateRuns"], true);
        assert_eq!(p["features"]["daemonUpdateProgressBytes"], true);
        assert_eq!(p["features"]["daemonSelfUpdate"], true);
        assert_eq!(p["features"]["daemonService"], false);
        for key in NOT_SERVED {
            assert!(
                p["features"].get(*key).is_none(),
                "{key} advertised but not served"
            );
        }
        let keys: Vec<_> = p.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys[..5],
            ["status", "brand", "serverId", "hostname", "version"]
        );
    }
}
