//! Per-RPC authorization for inbound session messages, ported from
//! `server/authorization/{operation-permissions,roles,index}.ts`.
//!
//! The table itself is generated (`authz_table.rs`); the tests below fail when it
//! drifts from the TS sources or misses a message in the generated protocol enum.

use crate::auth::Role;
use serde_json::{json, Value};

/// `DAEMON_PERMISSIONS` in `@frogg/protocol/messages`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    DaemonRead,
    DaemonManage,
    TunnelManage,
    AccessManage,
    WorkspaceRead,
    WorkspaceWrite,
    WorkspaceManage,
    AutomationManage,
    HubExecute,
}

// `as_str`/`min_role`/`allows_permission` serve binary-frame and outbound checks as
// those move to Rust; the tests use them today.
#[allow(dead_code)]
impl Permission {
    pub const ALL: [Permission; 9] = [
        Permission::DaemonRead,
        Permission::DaemonManage,
        Permission::TunnelManage,
        Permission::AccessManage,
        Permission::WorkspaceRead,
        Permission::WorkspaceWrite,
        Permission::WorkspaceManage,
        Permission::AutomationManage,
        Permission::HubExecute,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Permission::DaemonRead => "daemon.read",
            Permission::DaemonManage => "daemon.manage",
            Permission::TunnelManage => "tunnel.manage",
            Permission::AccessManage => "access.manage",
            Permission::WorkspaceRead => "workspace.read",
            Permission::WorkspaceWrite => "workspace.write",
            Permission::WorkspaceManage => "workspace.manage",
            Permission::AutomationManage => "automation.manage",
            Permission::HubExecute => "hub.execute",
        }
    }

    /// `PERMISSION_MIN_ROLE` in roles.ts: the role needed when a permission is
    /// checked outside a named RPC (binary frames, outbound frames).
    pub fn min_role(self) -> Role {
        match self {
            Permission::DaemonRead | Permission::WorkspaceRead => Role::Viewer,
            Permission::WorkspaceWrite
            | Permission::WorkspaceManage
            | Permission::AutomationManage
            | Permission::HubExecute => Role::Developer,
            Permission::DaemonManage | Permission::AccessManage | Permission::TunnelManage => {
                Role::Owner
            }
        }
    }
}

/// Requests only this daemon defines (`identity/`, `guests/`, `plugins/service/dev.rs`), so the generated table has no row for
/// them. The role is the least any use of the request needs; the handlers narrow it further
/// (own devices, own user). Sorted by type.
pub const NATIVE_INBOUND: &[(&str, Permission, Role)] = {
    use Permission::{AccessManage, DaemonManage, DaemonRead, WorkspaceWrite};
    &[
        ("account.access.list.request", AccessManage, Role::Owner),
        ("account.access.set.request", AccessManage, Role::Owner),
        ("audit.list.request", AccessManage, Role::Owner),
        ("device.approve_join.request", DaemonRead, Role::Viewer),
        ("device.deny_join.request", DaemonRead, Role::Viewer),
        ("device.deny_raise.request", DaemonRead, Role::Viewer),
        ("device.list.request", DaemonRead, Role::Viewer),
        ("device.raise.request", DaemonRead, Role::Viewer),
        ("device.request_join.request", DaemonRead, Role::Viewer),
        ("device.request_raise.request", DaemonRead, Role::Viewer),
        ("device.revoke.request", DaemonRead, Role::Viewer),
        ("device.revoke_all.request", DaemonRead, Role::Viewer),
        ("device.separate.request", DaemonRead, Role::Viewer),
        ("device.set_level.request", AccessManage, Role::Owner),
        ("email.config.get.request", DaemonManage, Role::Owner),
        ("email.config.set.request", DaemonManage, Role::Owner),
        ("email.config.test.request", DaemonManage, Role::Owner),
        // Answered by a guest daemon only (`guest_daemon/provider_login.rs`).
        (
            "guest.provider_login.cancel.request",
            DaemonRead,
            Role::Developer,
        ),
        (
            "guest.provider_login.get.request",
            DaemonRead,
            Role::Developer,
        ),
        (
            "guest.provider_login.start.request",
            DaemonRead,
            Role::Developer,
        ),
        (
            "guest.provider_login.submit_code.request",
            DaemonRead,
            Role::Developer,
        ),
        ("guests.create.request", AccessManage, Role::Owner),
        ("guests.domain.cancel.request", AccessManage, Role::Owner),
        ("guests.domain.connect.request", AccessManage, Role::Owner),
        (
            "guests.domain.disconnect.request",
            AccessManage,
            Role::Owner,
        ),
        ("guests.domain.get.request", AccessManage, Role::Owner),
        ("guests.list.request", AccessManage, Role::Owner),
        ("guests.remove.request", AccessManage, Role::Owner),
        ("guests.set_password.request", AccessManage, Role::Owner),
        ("guests.start.request", AccessManage, Role::Owner),
        ("guests.stop.request", AccessManage, Role::Owner),
        ("handoff.send.request", DaemonRead, Role::Viewer),
        ("identifier.add.request", DaemonRead, Role::Developer),
        ("identifier.attest.request", DaemonRead, Role::Viewer),
        ("identifier.remove.request", DaemonRead, Role::Developer),
        ("identifier.send_otp.request", DaemonRead, Role::Developer),
        ("identifier.verify_otp.request", DaemonRead, Role::Developer),
        ("mention.ack.request", DaemonRead, Role::Viewer),
        ("mention.create.request", DaemonRead, Role::Viewer),
        ("mention.list.request", DaemonRead, Role::Viewer),
        ("notify.prefs.get.request", DaemonRead, Role::Viewer),
        ("notify.prefs.set.request", DaemonRead, Role::Viewer),
        // As `plugins.rpc.call`: the code it returns is of no use without that.
        (
            "plugins.dev.get_client.request",
            WorkspaceWrite,
            Role::Developer,
        ),
        ("profile.get.request", DaemonRead, Role::Viewer),
        ("profile.update.request", DaemonRead, Role::Developer),
        ("usage.by_user.request", DaemonRead, Role::Viewer),
        ("user.policy.list.request", DaemonRead, Role::Viewer),
        ("user.policy.set.request", DaemonRead, Role::Viewer),
        ("users.directory.request", DaemonRead, Role::Viewer),
    ]
};

/// Frames a client gets without asking that a viewer must not see, with the permission each
/// needs (`operation-permissions.ts`). Everything not listed is for every role. Sorted by type.
const UNASKED: &[(&str, Permission)] = {
    use Permission::{AccessManage, DaemonManage, HubExecute, WorkspaceWrite};
    &[
        ("audio_output", WorkspaceWrite),
        ("auth.pairing_request.update", AccessManage),
        ("browser.automation.execute.request", WorkspaceWrite),
        ("companion.audio.output", WorkspaceWrite),
        ("companion.input.state", WorkspaceWrite),
        ("companion.job.update", WorkspaceWrite),
        ("companion.reply", WorkspaceWrite),
        ("companion.transcript", WorkspaceWrite),
        ("daemon.storage.cleanup_progress", WorkspaceWrite),
        ("daemon.update.progress", DaemonManage),
        ("daemon.update.run.progress", DaemonManage),
        ("dictation_stream_ack", WorkspaceWrite),
        ("dictation_stream_error", WorkspaceWrite),
        ("dictation_stream_final", WorkspaceWrite),
        ("dictation_stream_finish_accepted", WorkspaceWrite),
        ("dictation_stream_partial", WorkspaceWrite),
        ("hub.execution.agent.stream", HubExecute),
        ("hub.execution.agent.update", HubExecute),
        ("transcription_result", WorkspaceWrite),
        ("voice_input_state", WorkspaceWrite),
    ]
};

/// `requiredRoleForOutbound` for a frame the client did not ask for: the least role it is for.
pub fn outbound_role(frame: &str) -> Role {
    #[derive(serde::Deserialize)]
    struct Frame<'a> {
        #[serde(borrow, default)]
        message: Option<Message<'a>>,
    }
    #[derive(serde::Deserialize)]
    struct Message<'a> {
        #[serde(borrow, rename = "type")]
        kind: std::borrow::Cow<'a, str>,
        #[serde(borrow, default)]
        payload: Option<&'a serde_json::value::RawValue>,
    }
    #[derive(serde::Deserialize)]
    struct Status {
        status: String,
    }
    let Some(message) = serde_json::from_str::<Frame>(frame)
        .ok()
        .and_then(|f| f.message)
    else {
        return Role::Viewer;
    };
    if message.kind == "status" {
        // `STATUS_ROLE_OVERRIDES`: `status` frames share one type.
        let status = message
            .payload
            .and_then(|p| serde_json::from_str::<Status>(p.get()).ok());
        return match status.as_ref().map(|s| s.status.as_str()) {
            Some("daemon_config_changed" | "storage_alert") => Role::Developer,
            _ => Role::Viewer,
        };
    }
    UNASKED
        .binary_search_by(|(kind, _)| (*kind).cmp(&message.kind))
        .map_or(Role::Viewer, |i| UNASKED[i].1.min_role())
}

/// The permission and role an inbound session message type requires, or None for
/// a type the protocol does not define.
pub fn requirement(message_type: &str) -> Option<(Permission, Role)> {
    [crate::authz_table::INBOUND, NATIVE_INBOUND]
        .into_iter()
        .find_map(|table| {
            let i = table
                .binary_search_by(|(op, _, _)| (*op).cmp(message_type))
                .ok()?;
            Some((table[i].1, table[i].2))
        })
}

/// A session's authority: granted permissions narrowed by the device role.
/// Mirrors `SessionAuthorization`. Connections the front authorizes carry every
/// permission (owner authority); Hub principals with narrower grants are still
/// resolved and enforced by Node.
#[derive(Debug, Clone)]
pub struct SessionAuthorization {
    permissions: Vec<Permission>,
    role: Role,
}

#[allow(dead_code)]
impl SessionAuthorization {
    pub fn new(permissions: &[Permission], role: Role) -> Self {
        Self {
            permissions: permissions.to_vec(),
            role,
        }
    }

    pub fn owner_permissions(role: Role) -> Self {
        Self::new(&Permission::ALL, role)
    }

    pub fn role(&self) -> Role {
        self.role
    }

    /// Unknown types are refused: the protocol schema would reject them anyway.
    pub fn allows_inbound(&self, message_type: &str) -> bool {
        match requirement(message_type) {
            Some((permission, role)) => self.permissions.contains(&permission) && self.role >= role,
            None => false,
        }
    }

    /// `allowsOutbound` for an owner session with a narrowed grant (a Hub). Types without a
    /// row are not for it.
    pub fn allows_outbound(&self, message_type: &str) -> bool {
        let table = crate::authz_table::OUTBOUND;
        table
            .binary_search_by(|(op, _)| (*op).cmp(message_type))
            .is_ok_and(|i| table[i].1.is_none_or(|p| self.permissions.contains(&p)))
    }

    pub fn allows_permission(&self, permission: Permission) -> bool {
        self.permissions.contains(&permission) && self.role >= permission.min_role()
    }
}

/// The `rpc_error` Node emits for a refused request (session.ts `access_denied`).
pub fn access_denied(request_id: &str, message_type: &str) -> Value {
    json!({
        "type": "session",
        "message": {
            "type": "rpc_error",
            "payload": {
                "requestId": request_id,
                "requestType": message_type,
                "error": format!("Session is not authorized for {message_type}"),
                "code": "access_denied",
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn renames_in_enum(source: &str, enum_header: &str) -> BTreeSet<String> {
        let start = source.find(enum_header).expect("enum present");
        let body = &source[start..];
        let body = &body[..body.find("\n}\n").expect("enum end")];
        body.lines()
            .filter_map(|l| l.trim().strip_prefix("#[serde(rename = \""))
            .map(|l| l[..l.find('"').unwrap()].to_string())
            .collect()
    }

    fn ts_table(source: &str, name: &str) -> BTreeSet<(String, String)> {
        let start = source
            .find(&format!("const {name} = {{"))
            .expect("table present");
        let body = &source[start..];
        let body = &body[body.find('\n').unwrap()..body.find("\n}").unwrap()];
        body.lines()
            .map(str::trim)
            .filter(|l| !l.starts_with("//") && l.contains(':'))
            .map(|l| {
                let (k, v) = l.split_once(':').unwrap();
                let clean = |s: &str| s.trim().trim_end_matches(',').trim_matches('"').to_string();
                (clean(k), clean(v))
            })
            .collect()
    }

    /// Exhaustiveness: every inbound session message in the generated protocol
    /// enum has exactly one row, and no row names a message that does not exist.
    #[test]
    fn table_covers_every_generated_session_message() {
        let generated = renames_in_enum(
            include_str!("../../../crates/frogg-protocol/src/inbound.rs"),
            "pub enum SessionMessage {",
        );
        let table: BTreeSet<String> = crate::authz_table::INBOUND
            .iter()
            .map(|(op, _, _)| op.to_string())
            .collect();
        let missing: Vec<_> = generated.difference(&table).collect();
        let extra: Vec<_> = table.difference(&generated).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "authz table out of date (run apps/daemon-rs/scripts/gen-authz-table.py): \
             missing {missing:?}, extra {extra:?}"
        );
    }

    #[test]
    fn table_is_sorted_for_binary_search() {
        for table in [crate::authz_table::INBOUND, NATIVE_INBOUND] {
            let ops: Vec<_> = table.iter().map(|r| r.0).collect();
            assert!(ops.windows(2).all(|w| w[0] < w[1]));
        }
        let outbound = crate::authz_table::OUTBOUND;
        assert!(outbound.windows(2).all(|w| w[0].0 < w[1].0));
    }

    /// Every request the native handlers claim has a row, so none is served unchecked.
    #[test]
    fn every_identity_request_has_a_row() {
        let sources = [
            include_str!("identity/mod.rs"),
            include_str!("identity/rpc.rs"),
            include_str!("identity/profile_rpc.rs"),
            include_str!("identity/levels.rs"),
            include_str!("identity/join.rs"),
            include_str!("identity/mentions.rs"),
            include_str!("identity/usage.rs"),
            include_str!("plugins/service/dev.rs"),
            include_str!("guest_daemon/provider_login.rs"),
            include_str!("guests/mod.rs"),
        ];
        let named: BTreeSet<&str> = sources
            .iter()
            .flat_map(|s| s.split('"'))
            .filter(|s| s.ends_with(".request") && s.len() > ".request".len())
            .collect();
        let rows: BTreeSet<&str> = NATIVE_INBOUND.iter().map(|r| r.0).collect();
        assert_eq!(named, rows);
    }

    /// Drift: the Rust table matches the TS permission and role tables row for row.
    #[test]
    fn table_matches_the_ts_sources() {
        let perms = ts_table(
            include_str!(
                "../../../packages/server/src/server/authorization/operation-permissions.ts"
            ),
            "INBOUND_PERMISSION",
        );
        let roles = ts_table(
            include_str!("../../../packages/server/src/server/authorization/roles.ts"),
            "INBOUND_ROLE",
        );
        let rust_perms: BTreeSet<_> = crate::authz_table::INBOUND
            .iter()
            .map(|(op, p, _)| (op.to_string(), p.as_str().to_string()))
            .collect();
        let role_name = |r: Role| r.as_legacy().to_string();
        let rust_roles: BTreeSet<_> = crate::authz_table::INBOUND
            .iter()
            .map(|(op, _, r)| (op.to_string(), role_name(*r)))
            .collect();
        let outbound = ts_table(
            include_str!(
                "../../../packages/server/src/server/authorization/operation-permissions.ts"
            ),
            "OUTBOUND_PERMISSION",
        );
        let rust_outbound: BTreeSet<_> = crate::authz_table::OUTBOUND
            .iter()
            .map(|(op, p)| (op.to_string(), p.map_or("null", |p| p.as_str()).to_string()))
            .collect();
        assert_eq!(
            rust_outbound, outbound,
            "run apps/daemon-rs/scripts/gen-authz-table.py"
        );
        assert_eq!(
            rust_perms, perms,
            "run apps/daemon-rs/scripts/gen-authz-table.py"
        );
        assert_eq!(
            rust_roles, roles,
            "run apps/daemon-rs/scripts/gen-authz-table.py"
        );
    }

    // Twins of authorization/index.test.ts.

    #[test]
    fn owner_authority_covers_every_session_operation() {
        let owner = SessionAuthorization::owner_permissions(Role::Owner);
        assert!(crate::authz_table::INBOUND
            .iter()
            .all(|(op, _, _)| owner.allows_inbound(op)));
    }

    #[test]
    fn semantic_permissions_authorize_operations_not_namespaces() {
        let hub = SessionAuthorization::new(&[Permission::HubExecute], Role::Owner);
        assert!(hub.allows_inbound("hub.execution.agent.create.request"));
        assert!(!hub.allows_inbound("ping"));
        assert!(!hub.allows_inbound("hub.management.daemon.get_status.request"));
    }

    #[test]
    fn permission_names_are_semantic() {
        assert!(Permission::ALL
            .iter()
            .all(|p| !p.as_str().contains('*') && !p.as_str().contains("request")));
    }

    #[test]
    fn daemon_update_rpcs_need_daemon_manage() {
        let reader = SessionAuthorization::new(
            &[Permission::DaemonRead, Permission::WorkspaceWrite],
            Role::Owner,
        );
        let manager = SessionAuthorization::new(&[Permission::DaemonManage], Role::Owner);
        for op in [
            "daemon.update.check.request",
            "daemon.update.start.request",
            "daemon.update.get_status.request",
        ] {
            assert!(!reader.allows_inbound(op));
            assert!(manager.allows_inbound(op));
        }
    }

    #[test]
    fn roles_narrow_owner_permissions() {
        let viewer = SessionAuthorization::owner_permissions(Role::Viewer);
        let operator = SessionAuthorization::owner_permissions(Role::Developer);
        assert!(viewer.allows_inbound("fetch_agents_request"));
        assert!(!viewer.allows_inbound("create_terminal_request"));
        assert!(operator.allows_inbound("create_terminal_request"));
        assert!(!operator.allows_inbound("set_daemon_config_request"));
        assert!(!operator.allows_permission(Permission::AccessManage));
        assert!(!viewer.allows_inbound("not_a_real_request"));
    }

    #[test]
    fn access_denied_matches_nodes_rpc_error() {
        let v = access_denied("r1", "shutdown_server_request");
        assert_eq!(v["message"]["type"], "rpc_error");
        assert_eq!(v["message"]["payload"]["code"], "access_denied");
        assert_eq!(v["message"]["payload"]["requestId"], "r1");
        assert_eq!(
            v["message"]["payload"]["error"],
            "Session is not authorized for shutdown_server_request"
        );
    }

    #[test]
    fn unasked_frames_need_the_role_node_asks_for() {
        assert!(UNASKED.windows(2).all(|w| w[0].0 < w[1].0), "sorted");
        let role = |message: Value| {
            outbound_role(&json!({ "type": "session", "message": message }).to_string())
        };
        for status in ["storage_alert", "daemon_config_changed"] {
            let frame = json!({ "type": "status", "payload": { "status": status, "x": {} } });
            assert_eq!(role(frame), Role::Developer);
        }
        assert_eq!(
            role(json!({ "type": "daemon.update.run.progress" })),
            Role::Owner
        );
        assert_eq!(
            role(json!({ "type": "daemon.update.progress" })),
            Role::Owner
        );
        assert_eq!(
            role(json!({ "type": "companion.job.update" })),
            Role::Developer
        );
        // What a read-only view needs stays.
        for kind in [
            "plugins.event",
            "plugins.changed",
            "script_status_update",
            "project.branches.prompt",
            "agent_update",
        ] {
            assert_eq!(role(json!({ "type": kind, "payload": {} })), Role::Viewer);
        }
        let info = json!({ "type": "status", "payload": { "status": "server_info" } });
        assert_eq!(role(info), Role::Viewer);
        assert_eq!(outbound_role(crate::fanout::LAGGED), Role::Viewer);
    }
}
