#![allow(dead_code)] // Used by the native agent hub once it raises attention (Phase 4).
//! `agent-attention-policy.ts`: who hears about an agent that needs attention.

use serde::Deserialize;

pub const PRESENCE_THRESHOLD_MS: i64 = 180_000;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientPresenceState {
    pub app_visible: bool,
    pub last_activity_at_ms: Option<i64>,
    pub focused_agent_id: Option<String>,
    pub focused_terminal_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum FocusTarget {
    Agent { id: String },
    Terminal { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPlan {
    pub in_app_recipient_index: Option<usize>,
    pub should_push: bool,
}

fn focused_on(state: &ClientPresenceState, target: Option<&FocusTarget>) -> bool {
    match target {
        None => false,
        Some(FocusTarget::Agent { id }) => state.focused_agent_id.as_deref() == Some(id),
        Some(FocusTarget::Terminal { id }) => state.focused_terminal_id.as_deref() == Some(id),
    }
}

/// `computeNotificationPlan`.
pub fn compute_notification_plan(
    all_states: &[ClientPresenceState],
    focus_target: Option<&FocusTarget>,
    push_eligible: bool,
    now_ms: i64,
) -> NotificationPlan {
    let mut most_recent: Option<(usize, i64)> = None;
    for (index, state) in all_states.iter().enumerate() {
        let Some(at) = state.last_activity_at_ms.map(|t| t.min(now_ms)) else {
            continue;
        };
        if now_ms - at > PRESENCE_THRESHOLD_MS {
            continue;
        }
        if state.app_visible && focused_on(state, focus_target) {
            return NotificationPlan {
                in_app_recipient_index: None,
                should_push: false,
            };
        }
        if most_recent.is_none_or(|(_, best)| at > best) {
            most_recent = Some((index, at));
        }
    }
    match most_recent {
        Some((index, _)) => NotificationPlan {
            in_app_recipient_index: Some(index),
            should_push: false,
        },
        None => NotificationPlan {
            in_app_recipient_index: None,
            should_push: push_eligible,
        },
    }
}

/// `isPushEligibleAttentionReason`.
pub fn is_push_eligible(reason: &str) -> bool {
    reason != "error"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn matches_the_ts_policy_vectors() {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/push/attention-plan.json"
        );
        let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        assert!(cases.len() >= 8);
        for case in cases {
            let input = &case["input"];
            let states: Vec<ClientPresenceState> =
                serde_json::from_value(input["allStates"].clone()).unwrap();
            let target: Option<FocusTarget> =
                serde_json::from_value(input["focusTarget"].clone()).unwrap();
            let plan = compute_notification_plan(
                &states,
                target.as_ref(),
                input["pushEligible"].as_bool().unwrap(),
                input["nowMs"].as_i64().unwrap(),
            );
            let want = &case["plan"];
            assert_eq!(
                plan.in_app_recipient_index.map(|i| i as u64),
                want["inAppRecipientIndex"].as_u64(),
                "{}",
                case["name"]
            );
            assert_eq!(
                plan.should_push,
                want["shouldPush"].as_bool().unwrap(),
                "{}",
                case["name"]
            );
        }
        assert!(!is_push_eligible("error"));
        assert!(is_push_eligible("finished"));
    }
}
