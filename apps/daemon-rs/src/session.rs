//! Per-connection session state owned by the Rust front: who the client is
//! (from `hello`), what it can do (client capabilities) and what it may do
//! (`SessionAuthorization`). Ported from the hello handling in `server/session.ts`
//! and `protocol/client-capabilities.ts`.
//!
//! Requests the front refuses never reach Node. Requests it allows and does not
//! serve natively are forwarded on the client's upstream connection, which carries
//! the session context (bearer, client address, browser flag) as headers.

use crate::auth::Role;
use crate::authz::{self, SessionAuthorization};
use frogg_protocol::inbound::{Hello, HelloCapabilities, HelloClientType};
use serde::Deserialize;
use serde_json::Value;

/// What the client said about itself in `hello`. Read by native handlers as they
/// are ported (capability-gated replies); recorded now so the session is Rust's.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ClientInfo {
    pub client_id: String,
    pub client_type: HelloClientType,
    pub protocol_version: i64,
    pub app_version: Option<String>,
    pub capabilities: HelloCapabilities,
}

#[derive(Debug)]
pub struct SessionState {
    /// None: the front could not authorize the connection, so Node decides
    /// everything and the front enforces nothing.
    authorization: Option<SessionAuthorization>,
    client: Option<ClientInfo>,
    /// No Node behind this front: a type nobody knows is refused here, not passed on.
    pub workerless: bool,
    /// The paired-device credential this connection is bound to (no-worker mode).
    pub device_id: Option<String>,
    /// Guest mode: a developer at most, who may also sign out of what they signed in to.
    guest: Option<std::sync::Arc<crate::guest_daemon::Grants>>,
}

/// What to do with an inbound session message.
#[derive(Debug, PartialEq)]
pub enum Admission {
    Allowed,
    /// Refused here; send this `rpc_error` (or nothing, when the message has no requestId).
    Denied(Option<Value>),
}

#[derive(Deserialize)]
struct Head<'a> {
    #[serde(rename = "type", borrow)]
    kind: std::borrow::Cow<'a, str>,
    #[serde(rename = "requestId", default)]
    request_id: Option<String>,
}

impl SessionState {
    pub fn new(role: Option<Role>) -> Self {
        Self {
            authorization: role.map(SessionAuthorization::owner_permissions),
            client: None,
            workerless: false,
            device_id: None,
            guest: None,
        }
    }

    pub fn restrict_to_guest(&mut self, grants: std::sync::Arc<crate::guest_daemon::Grants>) {
        self.guest = Some(grants);
        self.set_role(self.role().unwrap_or(Role::Viewer));
    }

    /// An owner session with only the named permissions (a Hub relationship's grant).
    pub fn set_permissions(&mut self, permissions: &[String]) {
        self.authorization = Some(crate::hubexec::link::authorization(permissions));
    }

    /// `session.setRole`: a re-roled credential's live session takes the new role.
    pub fn set_role(&mut self, role: Role) {
        let role = match self.guest {
            Some(_) => role.min(Role::Developer),
            None => role,
        };
        if self.authorization.is_some() {
            self.authorization = Some(SessionAuthorization::owner_permissions(role));
        }
    }

    /// Whether the session holds `permission` (false before the handshake).
    pub fn allows(&self, permission: authz::Permission) -> bool {
        self.authorization
            .as_ref()
            .is_some_and(|a| a.allows_permission(permission))
    }

    pub fn role(&self) -> Option<Role> {
        self.authorization.as_ref().map(SessionAuthorization::role)
    }

    #[allow(dead_code)]
    pub fn client(&self) -> Option<&ClientInfo> {
        self.client.as_ref()
    }

    /// Whether the connection may open a terminal, and so run commands on this host.
    pub fn may_use_terminals(&self) -> bool {
        self.guest.is_none()
            && self
                .authorization
                .as_ref()
                .is_some_and(|a| a.allows_inbound("create_terminal_request"))
    }

    /// `session.allowsPermission`; false when the front did not authorize the connection.
    pub fn allows_permission(&self, permission: authz::Permission) -> bool {
        self.authorization
            .as_ref()
            .is_some_and(|a| a.allows_permission(permission))
    }

    /// Records a `hello`. Malformed hellos are left for Node to reject.
    pub fn observe_hello(&mut self, text: &str) {
        // `Hello` ignores the envelope's `type` field.
        let Ok(hello) = serde_json::from_str::<Hello>(text) else {
            return;
        };
        let Hello {
            client_id,
            client_type,
            protocol_version,
            app_version,
            capabilities,
            ..
        } = hello;
        tracing::debug!(
            %client_id,
            ?client_type,
            protocol_version,
            ?app_version,
            "session hello"
        );
        self.client = Some(ClientInfo {
            client_id,
            client_type,
            protocol_version,
            app_version,
            capabilities: capabilities.unwrap_or_else(no_capabilities),
        });
    }

    /// Checks a raw session message (the envelope's `message`) against the table.
    pub fn admit(&self, raw_message: &str) -> Admission {
        let Some(authorization) = &self.authorization else {
            return Admission::Allowed;
        };
        let Ok(head) = serde_json::from_str::<Head>(raw_message) else {
            // Refused, never passed on: the native handlers read the text more leniently than
            // `Head` does (they take the last of two `type`s), so they would run it unchecked.
            return Admission::Denied(Some(crate::standalone::invalid_frame(raw_message)));
        };
        if authz::requirement(&head.kind).is_none() {
            if self.workerless {
                return Admission::Denied(crate::standalone::unsupported(raw_message));
            }
            // Unknown types go to Node, which answers with its own schema error.
            return Admission::Allowed;
        }
        if self.guest.is_some() && crate::guest_daemon::refuses(&head.kind) {
            return Admission::Denied(
                head.request_id
                    .map(|id| authz::access_denied(&id, &head.kind)),
            );
        }
        if self.guest.is_some() && !self.may_touch_device(&head.kind, raw_message) {
            return Admission::Denied(
                head.request_id
                    .map(|id| authz::access_denied(&id, &head.kind)),
            );
        }
        if authorization.allows_inbound(&head.kind) {
            return Admission::Allowed;
        }
        if head.kind == "provider.account.sign_out.request" {
            let account = serde_json::from_str::<Value>(raw_message).unwrap_or_default();
            let account = account["accountId"].as_str().unwrap_or("");
            if self.guest.as_ref().is_some_and(|g| g.may_sign_out(account)) {
                return Admission::Allowed;
            }
        }
        Admission::Denied(
            head.request_id
                .map(|id| authz::access_denied(&id, &head.kind)),
        )
    }
}

impl SessionState {
    /// Of the devices, a guest reaches only the one it is on: to see it and to sign it out.
    /// `device.list`'s answer is cut to that one where it is sent (`guest_daemon::own_device`).
    fn may_touch_device(&self, kind: &str, raw_message: &str) -> bool {
        match kind {
            "device.list.request" => true,
            "device.revoke.request" => {
                let message = serde_json::from_str::<Value>(raw_message).unwrap_or_default();
                let asked = message["deviceId"].as_str();
                asked.is_some() && asked == self.device_id.as_deref()
            }
            _ => !kind.starts_with("device.") && !kind.starts_with("auth.device."),
        }
    }
}

fn no_capabilities() -> HelloCapabilities {
    HelloCapabilities {
        voice: None,
        push_notifications: None,
        reasoning_merge_enum: None,
        selective_agent_timeline: None,
        custom_mode_icons: None,
        terminal_reflowable_snapshot: None,
        provider_subagents: None,
        project_updates: None,
        compact_provider_snapshots: None,
        timeline_replacement_invalidation: None,
        browser_host: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_hello_and_capabilities() {
        let mut s = SessionState::new(Some(Role::Owner));
        s.observe_hello(
            r#"{"type":"hello","clientId":"c1","clientType":"cli","protocolVersion":3,
                "capabilities":{"voice":true}}"#,
        );
        let client = s.client().unwrap();
        assert_eq!(client.client_id, "c1");
        assert_eq!(client.client_type, HelloClientType::Cli);
        assert_eq!(client.protocol_version, 3);
        assert_eq!(client.capabilities.voice, Some(true));
    }

    #[test]
    fn malformed_hello_is_ignored() {
        let mut s = SessionState::new(Some(Role::Owner));
        s.observe_hello(r#"{"type":"hello","clientId":1}"#);
        assert!(s.client().is_none());
    }

    #[test]
    fn viewer_is_refused_operator_rpcs_with_nodes_error() {
        let s = SessionState::new(Some(Role::Viewer));
        assert_eq!(
            s.admit(r#"{"type":"fetch_agents_request","requestId":"r0"}"#),
            Admission::Allowed
        );
        match s.admit(r#"{"type":"kill_terminal_request","terminalId":"t","requestId":"r1"}"#) {
            Admission::Denied(Some(err)) => {
                assert_eq!(err["message"]["payload"]["code"], "access_denied")
            }
            other => panic!("expected a denial, got {other:?}"),
        }
        assert_eq!(
            s.admit(r#"{"type":"terminal_input","terminalId":"t","data":"x"}"#),
            Admission::Denied(None)
        );
    }

    #[test]
    fn operator_cannot_reach_owner_rpcs() {
        let s = SessionState::new(Some(Role::Developer));
        assert!(matches!(
            s.admit(r#"{"type":"shutdown_server_request","requestId":"r"}"#),
            Admission::Denied(Some(_))
        ));
        assert_eq!(
            s.admit(r#"{"type":"create_agent_request","requestId":"r"}"#),
            Admission::Allowed
        );
    }

    #[test]
    fn unauthorized_here_or_unknown_types_go_to_node() {
        let s = SessionState::new(None);
        assert_eq!(
            s.admit(r#"{"type":"shutdown_server_request","requestId":"r"}"#),
            Admission::Allowed
        );
        let viewer = SessionState::new(Some(Role::Viewer));
        assert!(!viewer.may_use_terminals());
        assert!(SessionState::new(Some(Role::Developer)).may_use_terminals());
        assert!(!SessionState::new(None).may_use_terminals());
        assert_eq!(
            viewer.admit(r#"{"type":"brand_new_request"}"#),
            Admission::Allowed
        );
    }

    /// A message the role check cannot read is refused, for every role: the handlers might read it.
    #[test]
    fn a_message_whose_type_cannot_be_read_is_refused() {
        for role in [Role::Viewer, Role::Developer, Role::Owner] {
            for workerless in [true, false] {
                let mut s = SessionState::new(Some(role));
                s.workerless = workerless;
                for raw in [
                    r#"{"type":"ping","type":"shutdown_server_request","requestId":"r"}"#,
                    r#"{"type":"shutdown_server_request","type":"ping","requestId":"r"}"#,
                    r#"{"type":"shutdown_server_request","requestId":1}"#,
                    r#"{"type":"shutdown_server_request","requestId":"r","requestId":"r"}"#,
                    r#"{"type":["shutdown_server_request"]}"#,
                    r#"{}"#,
                ] {
                    assert!(
                        matches!(s.admit(raw), Admission::Denied(Some(_))),
                        "{role:?} {raw}"
                    );
                }
            }
        }
    }

    #[test]
    fn without_a_worker_unknown_types_are_refused() {
        let mut owner = SessionState::new(Some(Role::Owner));
        owner.workerless = true;
        match owner.admit(r#"{"type":"brand_new_request","requestId":"r"}"#) {
            Admission::Denied(Some(err)) => {
                // The code 1.7 sends for a type outside its schema.
                assert_eq!(err["message"]["payload"]["code"], "unknown_schema")
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        // With no request to answer, 1.7 sends an error status.
        match owner.admit(r#"{"type":"brand_new_event"}"#) {
            Admission::Denied(Some(err)) => {
                assert_eq!(err["message"]["type"], "status");
                assert_eq!(err["message"]["payload"]["status"], "error");
            }
            other => panic!("expected an error status, got {other:?}"),
        }
        assert_eq!(
            owner.admit(r#"{"type":"device.set_level.request","requestId":"r"}"#),
            Admission::Allowed
        );
    }
}
