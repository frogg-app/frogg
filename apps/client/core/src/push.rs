//! Push notification subscription: `register_push_token` (with provider and per-event
//! preferences when the daemon advertises `features.pushPreferences`) and
//! `push.unregister.request`.

use frogg_protocol::inbound::{
    PushUnregisterRequest, RegisterPushToken, RegisterPushTokenPreferences,
    RegisterPushTokenProvider, SessionMessage,
};
use serde_json::Value;

use crate::{DaemonClient, Result};

/// The `server_info.features` key that says the daemon takes provider and preferences.
pub const PUSH_PREFERENCES_FEATURE: &str = "pushPreferences";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushProvider {
    Expo,
    Fcm,
    Apns,
}

impl PushProvider {
    fn wire(self) -> RegisterPushTokenProvider {
        match self {
            PushProvider::Expo => RegisterPushTokenProvider::Expo,
            PushProvider::Fcm => RegisterPushTokenProvider::Fcm,
            PushProvider::Apns => RegisterPushTokenProvider::Apns,
        }
    }
}

/// Which agent events this device wants pushed. Defaults match the daemon's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushPreferences {
    pub finished: bool,
    pub permission: bool,
    pub error: bool,
    pub muted_agent_ids: Vec<String>,
}

impl Default for PushPreferences {
    fn default() -> Self {
        Self {
            finished: true,
            permission: true,
            error: false,
            muted_agent_ids: Vec::new(),
        }
    }
}

/// The `register_push_token` session message, or None when this daemon can't take it: an old
/// daemon (no `pushPreferences`) only knows Expo tokens, so FCM/APNs tokens are skipped there.
pub fn register_message(
    token: &str,
    provider: PushProvider,
    prefs: &PushPreferences,
    supports_preferences: bool,
) -> Option<Value> {
    let msg = if supports_preferences {
        RegisterPushToken {
            token: token.to_owned(),
            provider: Some(provider.wire()),
            preferences: Some(RegisterPushTokenPreferences {
                finished: Some(prefs.finished),
                permission: Some(prefs.permission),
                error: Some(prefs.error),
                muted_agent_ids: Some(prefs.muted_agent_ids.clone()),
            }),
        }
    } else if provider == PushProvider::Expo {
        RegisterPushToken {
            token: token.to_owned(),
            provider: None,
            preferences: None,
        }
    } else {
        return None;
    };
    serde_json::to_value(SessionMessage::RegisterPushToken(msg)).ok()
}

/// The `push.unregister.request` session message.
pub fn unregister_message(token: &str, request_id: &str) -> Value {
    serde_json::to_value(SessionMessage::PushUnregisterRequest(
        PushUnregisterRequest {
            token: token.to_owned(),
            request_id: request_id.to_owned(),
        },
    ))
    .unwrap_or(Value::Null)
}

impl DaemonClient {
    /// Whether the connected daemon takes provider and preferences on `register_push_token`.
    pub fn supports_push_preferences(&self) -> bool {
        self.has_feature(PUSH_PREFERENCES_FEATURE)
    }

    /// Registers (or re-registers, replacing stored preferences) this device's push token.
    /// `Ok(false)` when the daemon can't take this provider; needs a live connection.
    pub fn register_push_token(
        &self,
        token: &str,
        provider: PushProvider,
        prefs: &PushPreferences,
    ) -> Result<bool> {
        match register_message(token, provider, prefs, self.supports_push_preferences()) {
            Some(m) => self.send_session(m).map(|_| true),
            None => Ok(false),
        }
    }

    /// Removes this device's push token from the daemon.
    pub async fn unregister_push_token(&self, token: &str) -> Result<()> {
        self.rpc_frame(
            "push.unregister.request",
            serde_json::json!({ "token": token }),
            "push.unregister.response",
            None,
        )
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn full_message_when_supported() {
        let prefs = PushPreferences {
            muted_agent_ids: vec!["a1".into()],
            ..Default::default()
        };
        let m = register_message("tok", PushProvider::Fcm, &prefs, true).unwrap();
        assert_eq!(
            m,
            json!({
                "type": "register_push_token", "token": "tok", "provider": "fcm",
                "preferences": { "finished": true, "permission": true, "error": false,
                                 "mutedAgentIds": ["a1"] }
            })
        );
        let apns = register_message("t", PushProvider::Apns, &prefs, true).unwrap();
        assert_eq!(apns["provider"], "apns");
    }

    #[test]
    fn gated_without_feature() {
        let p = PushPreferences::default();
        assert!(register_message("t", PushProvider::Fcm, &p, false).is_none());
        assert!(register_message("t", PushProvider::Apns, &p, false).is_none());
        assert_eq!(
            register_message("t", PushProvider::Expo, &p, false).unwrap(),
            json!({ "type": "register_push_token", "token": "t" })
        );
    }

    #[test]
    fn unregister_shape() {
        assert_eq!(
            unregister_message("t", "r1"),
            json!({ "type": "push.unregister.request", "token": "t", "requestId": "r1" })
        );
    }
}
