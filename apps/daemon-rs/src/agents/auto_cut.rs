//! The clean cut before the daemon resumes a chat by itself (`auto-clean-cut.ts`): after a
//! usage limit resets and after a restart cut a turn off. A conversation whose prompt cache has
//! expired is sent again at full price; a summary is much shorter. While the cache is warm,
//! resuming is cheaper, so nothing happens. Whatever goes wrong, the caller resumes the chat.

use std::sync::Arc;

use serde_json::{json, Value};

use super::{Hub, NOTHING_TO_SUMMARISE};

const MINUTE_MS: f64 = 60_000.0;

/// The provider's prompt cache lifetime (`PROMPT_CACHE_TTL_MS`), where it is documented and a
/// cold one costs something.
fn cache_ttl_ms(provider: &str) -> Option<f64> {
    matches!(provider, "claude" | "codex").then_some(60.0 * MINUTE_MS)
}

/// `resolveIdleThresholdMs`: how long a conversation may sit idle before it counts as cold,
/// None when it never does. The threshold of the provider wins; the general one only replaces
/// a lifetime that is known.
fn idle_threshold_ms(provider: &str, settings: &Value) -> Option<f64> {
    let own = &settings["providers"][provider]["idleThresholdMinutes"];
    if let Some(minutes) = own.as_f64() {
        return Some(minutes * MINUTE_MS);
    }
    let ttl = cache_ttl_ms(provider)?;
    let general = settings["idleThresholdMinutes"].as_f64();
    Some(general.map_or(ttl, |minutes| minutes * MINUTE_MS))
}

/// Which resume asks.
#[derive(Clone, Copy)]
pub(super) enum Trigger {
    UsageLimit,
    DaemonRestart,
}

impl Trigger {
    fn setting(self) -> &'static str {
        match self {
            Self::UsageLimit => "usageLimit",
            Self::DaemonRestart => "daemonRestart",
        }
    }
}

impl Hub {
    /// `maybeAutoCleanCut`: cuts a chat that last reached its provider at `last_turn` when the
    /// settings ask for it and its cache is cold.
    pub(super) async fn auto_clean_cut(
        self: &Arc<Self>,
        id: &str,
        last_turn: Option<i64>,
        trigger: Trigger,
    ) {
        let setting = trigger.setting();
        let settings = crate::daemon_config_store::get(&self.home)["cleanCut"].take();
        let (outcome, reason) = self.try_auto_cut(id, last_turn, setting, &settings).await;
        if outcome == "failed" {
            tracing::warn!(agent = %id, trigger = setting, %reason,
                "automatic clean cut failed; resuming the existing conversation");
        } else {
            tracing::info!(agent = %id, trigger = setting, outcome, %reason, "automatic clean cut");
        }
    }

    async fn try_auto_cut(
        self: &Arc<Self>,
        id: &str,
        last_turn: Option<i64>,
        setting: &str,
        settings: &Value,
    ) -> (&'static str, String) {
        if settings["auto"][setting] == false {
            return ("disabled", format!("cleanCut.auto.{setting} is off"));
        }
        let provider = {
            let state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get(id) else {
                return ("skipped", "agent_not_loaded".into());
            };
            if agent.record.get("internal") == Some(&json!(true)) {
                return ("skipped", "internal_agent".into());
            }
            if agent.status == "running" {
                return ("skipped", "running".into());
            }
            if agent.has_session_work() {
                return ("skipped", "background_work".into());
            }
            let session = agent.record.get("persistence").map(|p| &p["sessionId"]);
            if session.and_then(Value::as_str).is_none_or(|s| s.is_empty()) {
                return ("skipped", "no_provider_session".into());
            }
            agent.str("provider").unwrap_or("").to_string()
        };
        let Some(threshold) = idle_threshold_ms(&provider, settings) else {
            return ("unknown", "no_threshold_for_provider".into());
        };
        let Some(last_turn) = last_turn else {
            return ("unknown", "last_turn_time_unknown".into());
        };
        if ((super::lifecycle::now_ms() - last_turn) as f64) <= threshold {
            return ("warm", "idle_within_threshold".into());
        }
        match self.cut(id, &json!({}), "cold-cache").await.1 {
            Ok(()) => ("cut", "idle_past_threshold".into()),
            Err(error) if error == NOTHING_TO_SUMMARISE => {
                ("unchanged", "nothing_new_since_last_cut".into())
            }
            Err(error) => ("failed", error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds_follow_the_provider_then_the_general_setting() {
        let minutes = |provider: &str, settings: Value| {
            idle_threshold_ms(provider, &settings).map(|ms| ms / MINUTE_MS)
        };
        assert_eq!(minutes("claude", json!({})), Some(60.0));
        assert_eq!(
            minutes("codex", json!({ "idleThresholdMinutes": 5 })),
            Some(5.0)
        );
        assert_eq!(minutes("pi", json!({ "idleThresholdMinutes": 5 })), None);
        let own = json!({ "idleThresholdMinutes": 5,
            "providers": { "pi": { "idleThresholdMinutes": 7 } } });
        assert_eq!(minutes("pi", own.clone()), Some(7.0));
        assert_eq!(minutes("claude", own), Some(5.0));
    }
}
