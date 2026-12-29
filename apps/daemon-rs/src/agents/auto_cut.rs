//! The clean cut before the daemon resumes a chat by itself (`auto-clean-cut.ts`): after a
//! usage limit resets and after a restart cut a turn off. A conversation whose prompt cache has
//! expired is sent again at full price; a summary is much shorter. While the cache is warm,
//! resuming is cheaper, so nothing happens. Whatever goes wrong, the caller resumes the chat.
//!
//! Also the clean cut after a finished turn that left the context past its limit, instead of
//! the provider's own compaction, which runs early and in the middle of a turn.

use std::sync::Arc;

use serde_json::{json, Value};

use super::{Agent, Hub, NOTHING_TO_SUMMARISE};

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

/// The context limit when the settings name none, in tokens.
pub(crate) const DEFAULT_CONTEXT_LIMIT: u64 = 400_000;
/// The limit never sits above this share of the model's window: a turn needs room to finish.
const MAX_WINDOW_SHARE: f64 = 0.8;
/// The largest window Claude takes. It stops at the model's own, so a turn that outgrows even
/// that is still compacted rather than refused.
const CLAUDE_MAX_WINDOW: u64 = 1_000_000;
/// The smallest one it takes.
const CLAUDE_MIN_WINDOW: u64 = 100_000;

/// Whether Frogg cuts this provider's chats at the limit, rather than leave it to the provider.
fn cuts_at_limit(provider: &str, settings: &Value) -> bool {
    settings["providers"][provider]["contextLimit"] != false
}

/// The context size past which a finished turn is followed by a cut, None when Frogg makes none.
fn context_limit(provider: &str, settings: &Value, window: Option<f64>) -> Option<f64> {
    if !cuts_at_limit(provider, settings) {
        return None;
    }
    let own = settings["providers"][provider]["contextLimitTokens"].as_f64();
    let limit = own
        .or_else(|| settings["contextLimitTokens"].as_f64())
        .unwrap_or(DEFAULT_CONTEXT_LIMIT as f64);
    let window = window.filter(|w| *w > 0.0);
    Some(window.map_or(limit, |w| limit.min(w * MAX_WINDOW_SHARE)))
}

/// `TurnInput::auto_compact_window`: out of the way when Frogg cuts, else the size set for
/// Claude's own compaction, if one is.
pub(super) fn claude_window(provider: &str, settings: &Value) -> Option<u64> {
    if cuts_at_limit(provider, settings) {
        return Some(CLAUDE_MAX_WINDOW);
    }
    let own = settings["providers"][provider]["contextLimitTokens"].as_u64()?;
    Some(own.clamp(CLAUDE_MIN_WINDOW, CLAUDE_MAX_WINDOW))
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

/// Whether the daemon may cut this chat by itself now, else why not.
fn cuttable(agent: &Agent) -> Result<(), &'static str> {
    if agent.record.get("internal") == Some(&json!(true)) {
        return Err("internal_agent");
    }
    if agent.status == "running" {
        return Err("running");
    }
    if agent.has_session_work() {
        return Err("background_work");
    }
    let session = agent.record.get("persistence").map(|p| &p["sessionId"]);
    if session.and_then(Value::as_str).is_none_or(|s| s.is_empty()) {
        return Err("no_provider_session");
    }
    Ok(())
}

/// A clean cut under way: messages sent meanwhile wait here for the new conversation.
pub(super) struct Cutting {
    started_at: String,
    /// Cuts running at once (the user's and an automatic one).
    cuts: u32,
    /// Send requests as they came, and whether the user made them.
    held: Vec<(Value, bool)>,
}

impl Cutting {
    /// The agent snapshot's `cleanCutRunning`.
    pub(super) fn snapshot(&self) -> Value {
        json!({ "startedAt": self.started_at })
    }

    pub(super) fn hold(&mut self, message: Value, from_user: bool) {
        self.held.push((message, from_user));
    }

    pub(super) fn holds(&self) -> bool {
        !self.held.is_empty()
    }
}

impl Agent {
    /// Drops every message that waits for a turn (the agent is stopped, archived or rewound).
    pub(super) fn forget_queued(&mut self) {
        self.queue.clear();
        if let Some(cutting) = &mut self.cutting {
            cutting.held.clear();
        }
        self.release_waiters();
    }

    /// Answers whoever waits for the agent to finish, unless a turn still will.
    fn release_waiters(&mut self) {
        if self.status != "running" {
            for waiter in self.waiters.drain(..) {
                let _ = waiter.send(());
            }
        }
    }
}

/// Holds an agent's messages until dropped, then sends them.
pub(super) struct Hold {
    hub: Arc<Hub>,
    id: String,
}

impl Drop for Hold {
    fn drop(&mut self) {
        // The daemon is going down.
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let held = {
            let Ok(mut state) = self.hub.state.lock() else {
                return;
            };
            let Some(agent) = state.agents.get_mut(&self.id) else {
                return;
            };
            let Some(cutting) = &mut agent.cutting else {
                return;
            };
            cutting.cuts -= 1;
            if cutting.cuts > 0 {
                return;
            }
            let held = std::mem::take(&mut cutting.held);
            agent.cutting = None;
            self.hub.publish(&mut state, &self.id);
            held
        };
        // The cut may have failed: they then go to the conversation there is. The first starts
        // a turn, which the others must not interrupt.
        for (mut message, from_user) in held {
            if let Some(message) = message.as_object_mut() {
                message.remove("activeTurnBehavior");
            }
            if let Err(error) = self.hub.send_with(&self.id, &message, false, from_user) {
                tracing::warn!(agent = %self.id, %error, "a message held by a clean cut was not sent");
            }
        }
        if let Ok(mut state) = self.hub.state.lock() {
            if let Some(agent) = state.agents.get_mut(&self.id) {
                agent.release_waiters();
            }
        }
    }
}

impl Hub {
    /// Has messages to `id` wait until the result is dropped, and tells clients a cut runs.
    pub(super) fn hold_messages(self: &Arc<Self>, id: &str) -> Option<Hold> {
        let mut state = self.state.lock().unwrap();
        let agent = state.agents.get_mut(id)?;
        let cutting = agent.cutting.get_or_insert_with(|| Cutting {
            started_at: super::now(),
            cuts: 0,
            held: Vec::new(),
        });
        cutting.cuts += 1;
        self.publish(&mut state, id);
        Some(Hold {
            hub: self.clone(),
            id: id.to_owned(),
        })
    }

    /// After a turn finished with nothing queued behind it: cuts the chat when its context went
    /// past the limit. A message sent while the summary is written waits for the cut.
    pub(super) async fn cut_past_limit(self: &Arc<Self>, id: &str) {
        let settings = crate::daemon_config_store::get(&self.home)["cleanCut"].take();
        {
            let state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get(id) else {
                return;
            };
            let usage = agent.record.get("lastUsage").unwrap_or(&Value::Null);
            let used = usage["contextWindowUsedTokens"].as_f64().unwrap_or(0.0);
            let window = usage["contextWindowMaxTokens"].as_f64();
            let limit = context_limit(agent.str("provider").unwrap_or(""), &settings, window);
            if limit.is_none_or(|limit| used <= limit) {
                return;
            }
            // Over its usage limit it could not write the summary; it is about to resume.
            let skipped = match cuttable(agent) {
                Ok(()) if agent.is_archived() => Some("archived"),
                Ok(()) if !agent.permissions.is_empty() => Some("waiting_for_an_answer"),
                Ok(()) if agent.auto_resume.is_some() => Some("usage_limit"),
                Ok(()) => None,
                Err(reason) => Some(reason),
            };
            if let Some(reason) = skipped {
                tracing::info!(agent = %id, used, reason, "no clean cut at the context limit");
                return;
            }
        }
        match self.cut(id, &json!({}), "context-limit", false).await.1 {
            Ok(()) => tracing::info!(agent = %id, "clean cut at the context limit"),
            Err(error) if error == NOTHING_TO_SUMMARISE => {}
            Err(error) => {
                tracing::warn!(agent = %id, %error, "clean cut at the context limit failed")
            }
        }
    }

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
            if let Err(reason) = cuttable(agent) {
                return ("skipped", reason.into());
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
        match self.cut(id, &json!({}), "cold-cache", false).await.1 {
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
    fn the_context_limit_follows_the_provider_and_leaves_room() {
        let none = json!({});
        assert_eq!(context_limit("pi", &none, None), Some(400_000.0));
        assert_eq!(context_limit("claude", &none, Some(1e6)), Some(400_000.0));
        assert_eq!(context_limit("claude", &none, Some(2e5)), Some(160_000.0));
        assert_eq!(claude_window("claude", &none), Some(1_000_000));
        let set = json!({ "contextLimitTokens": 300_000, "providers": {
            "codex": { "contextLimitTokens": 90_000 },
            "claude": { "contextLimit": false },
            "claude-b": { "contextLimit": false, "contextLimitTokens": 60_000 } } });
        assert_eq!(context_limit("pi", &set, None), Some(300_000.0));
        assert_eq!(context_limit("codex", &set, None), Some(90_000.0));
        assert_eq!(context_limit("claude", &set, None), None);
        assert_eq!(claude_window("claude", &set), None);
        assert_eq!(claude_window("claude-b", &set), Some(100_000));
    }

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
