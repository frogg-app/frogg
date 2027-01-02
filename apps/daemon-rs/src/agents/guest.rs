//! What a guest's grants change in the manager (`guest_daemon/grants.rs`): every agent names a
//! granted model and effort before a turn starts, and a copied sign-in that ended says so.

use serde_json::{json, Value};

use super::provider::TurnInput;
use super::{Agent, Hub};
use crate::guest_daemon::Grants;

/// The last word before a provider runs, wherever the turn came from.
pub(super) fn check_launch(
    grants: &Grants,
    provider: &str,
    input: &TurnInput,
) -> Result<(), String> {
    grants.check_config(provider, &input.config)?;
    grants.check_model(provider, input.model.as_deref())?;
    grants.check_effort(provider, input.thinking_option_id.as_deref())?;
    match grants.sign_in_problem(provider) {
        Some(problem) => Err(problem),
        None => Ok(()),
    }
}

impl Hub {
    pub(super) fn check_guest_effort(&self, agent: &Agent, effort: &Value) -> Result<(), String> {
        match &self.guest {
            Some(g) => g.check_effort(agent.str("provider").unwrap_or(""), effort.as_str()),
            None => Ok(()),
        }
    }

    /// Fills in what an agent leaves to its provider, for one stored without it (an import).
    pub(super) fn settle_guest_agent(&self, agent: &mut Agent) {
        let Some(guest) = &self.guest else { return };
        let provider = agent.str("provider").unwrap_or("").to_string();
        let config = agent.record.entry("config").or_insert_with(|| json!({}));
        if let Some(config) = config.as_object_mut() {
            guest.settle(&provider, config);
        }
    }

    /// A settings change that goes back to the provider's default, with the granted one named
    /// instead: a live session is told at once.
    pub(super) fn settle_guest_change(&self, message: &Value, key: &str) -> Option<Value> {
        let guest = self.guest.as_ref()?;
        let provider = {
            let state = self.state.lock().unwrap();
            let id = Self::resolve(&state, key).ok()?;
            state.agents[&id].str("provider")?.to_string()
        };
        let mut defaults = serde_json::Map::new();
        guest.settle(&provider, &mut defaults);
        let mut out = message.clone();
        let fields = match message["type"].as_str()? {
            "agent.config.apply.request" => out.get_mut("config")?,
            _ => &mut out,
        };
        for (field, stored) in [
            ("modelId", "model"),
            ("thinkingOptionId", "thinkingOptionId"),
        ] {
            if let (Some(Value::Null), Some(value)) = (fields.get(field), defaults.get(stored)) {
                fields[field] = value.clone();
            }
        }
        Some(out)
    }

    /// The model and effort of one of the daemon's own runs, brought within the grant.
    pub(super) fn guest_one_shot(
        &self,
        provider: &str,
        model: Option<String>,
        effort: Option<String>,
    ) -> (Option<String>, Option<String>) {
        let Some(guest) = &self.guest else {
            return (model, effort);
        };
        let model = model.filter(|m| guest.check_model(provider, Some(m)).is_ok());
        let effort = effort.filter(|e| guest.check_effort(provider, Some(e)).is_ok());
        let mut config = serde_json::Map::new();
        config.insert("model".into(), json!(model));
        config.insert("thinkingOptionId".into(), json!(effort));
        guest.settle(provider, &mut config);
        let text = |key: &str| config[key].as_str().map(str::to_owned);
        (text("model"), text("thinkingOptionId"))
    }

    pub(super) fn explain_guest_failure(&self, id: &str, mut event: Value) -> Value {
        let Some(guest) = self
            .guest
            .as_ref()
            .filter(|_| event["type"] == "turn_failed")
        else {
            return event;
        };
        let provider = {
            let state = self.state.lock().unwrap();
            let agent = state.agents.get(id);
            agent.and_then(|a| a.str("provider")).map(str::to_owned)
        };
        let error = event["error"].as_str().unwrap_or("");
        let error = format!("{error} {}", event["code"].as_str().unwrap_or(""));
        if let Some(why) = provider.and_then(|p| guest.explain_failure(&p, &error)) {
            event = json!({ "type": "turn_failed", "error": why });
        }
        event
    }
}
