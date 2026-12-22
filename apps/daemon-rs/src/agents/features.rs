//! The Auto Accept toggle of the providers whose permission prompts Frogg itself answers
//! (ACP agents and OpenCode).

use serde_json::{json, Value};

pub(super) const AUTO_ACCEPT: &str = "auto_accept";

/// What the agent's config says about it, if anything.
pub(super) fn auto_accept(config: &Value) -> Option<bool> {
    let value = config.get("featureValues")?.get(AUTO_ACCEPT)?;
    (!value.is_null()).then_some(*value == json!(true))
}

/// `approves` names what it does, for the description.
pub(super) fn auto_accept_feature(approves: &str, on: bool) -> Value {
    json!({
        "type": "toggle",
        "id": AUTO_ACCEPT,
        "label": "Auto Accept",
        "description": format!("Automatically approves {approves} permission prompts."),
        "tooltip": "Auto accept permission prompts",
        "icon": "shield-check",
        "value": on,
    })
}
