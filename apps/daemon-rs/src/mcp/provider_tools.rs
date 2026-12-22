//! The provider tools over the native hub's providers (`FROGG_RS_NATIVE_AGENTS=1`,
//! `frogg-tools.ts`): list_providers, list_models and inspect_provider, read from
//! [`Hub::provider_snapshot`] the way Node reads its `ProviderSnapshotManager`.
//!
//! As in `tools.rs`, a call returns None when this module cannot answer exactly as Node
//! would: arguments zod rejects, or draft features the provider does not compute
//! natively (inspect_provider for the real providers).

use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::{scoped_cwd, Args, NodeHost, Outcome, Services};
use crate::agents::Hub;

pub(super) async fn call(
    services: &Services,
    node: &NodeHost<'_>,
    caller: Option<&str>,
    name: &str,
    args: &Map<String, Value>,
) -> Option<Outcome> {
    let hub = services.agents.as_ref()?;
    match name {
        "list_providers" => {
            let cwd = home_cwd();
            let providers: Vec<Value> = hub
                .provider_snapshot(&cwd, None)
                .await
                .iter()
                .map(summary)
                .collect();
            Some(Outcome::Ok(json!({ "providers": providers })))
        }
        "list_models" => {
            let provider = Args(args).required_string("provider")?;
            let entry = match ready_entry(hub, &home_cwd(), provider).await {
                Ok(entry) => entry,
                Err(e) => return Some(Outcome::Err(e)),
            };
            let models: Vec<Value> = entry
                .get("models")
                .and_then(Value::as_array)
                .map(|m| {
                    m.iter()
                        .filter(|m| m.get("isSelectable") != Some(&json!(false)))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            Some(Outcome::Ok(
                json!({ "provider": provider, "models": models }),
            ))
        }
        "inspect_provider" => inspect(hub, services, node, caller, args).await,
        _ => None,
    }
}

/// The snapshot's cwd when a tool names none (`resolveProviderSnapshotTarget(undefined)`).
fn home_cwd() -> String {
    crate::agents::user_home()
}

/// `toProviderSummary`.
fn summary(entry: &Value) -> Value {
    let id = entry["provider"].clone();
    let status = match entry["status"].as_str() {
        Some("ready") => json!("available"),
        _ => entry["status"].clone(),
    };
    let mut out = json!({
        "id": id,
        "label": entry.get("label").filter(|l| l.is_string()).unwrap_or(&id),
        "description": entry.get("description").filter(|d| d.is_string()).cloned().unwrap_or(json!("")),
        "enabled": entry["enabled"],
        "modes": entry.get("modes").filter(|m| m.is_array()).cloned().unwrap_or(json!([])),
        "status": status,
    });
    if let Some(error) = entry
        .get("error")
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty())
    {
        out["error"] = json!(error);
    }
    out
}

/// `getProvider` then `getReadyProvider`'s checks.
async fn ready_entry(hub: &Arc<Hub>, cwd: &str, provider: &str) -> Result<Value, String> {
    let entry = configured(hub, cwd, provider).await?;
    if entry["enabled"] != json!(true) {
        return Err(format!("Provider '{provider}' is disabled"));
    }
    match entry["status"].as_str() {
        Some("ready") => Ok(entry),
        Some("error") => Err(entry
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Failed to load provider '{provider}'"))),
        _ => Err(format!("Provider '{provider}' is not available")),
    }
}

/// `getProvider`: the entry, or "not configured".
async fn configured(hub: &Arc<Hub>, cwd: &str, provider: &str) -> Result<Value, String> {
    hub.provider_snapshot(cwd, Some(provider))
        .await
        .into_iter()
        .next()
        .ok_or_else(|| format!("Provider {provider} is not configured"))
}

async fn inspect(
    hub: &Arc<Hub>,
    services: &Services,
    node: &NodeHost<'_>,
    caller: Option<&str>,
    args: &Map<String, Value>,
) -> Option<Outcome> {
    let a = Args(args);
    let raw = a.required_string("provider")?.trim();
    if raw.is_empty() {
        return None;
    }
    // `resolveProviderAndModel` after the schema's refine (which rejects a bad slash form).
    let (provider, model) = match raw.find('/') {
        None => (raw.to_string(), None),
        Some(i) => {
            let (p, m) = (raw[..i].trim(), raw[i + 1..].trim());
            if p.is_empty() || m.is_empty() {
                return None;
            }
            (p.to_string(), Some(m.to_string()))
        }
    };
    let settings = match args.get("settings") {
        None => Map::new(),
        Some(Value::Object(s)) => s.clone(),
        Some(_) => return None,
    };
    if settings
        .keys()
        .any(|k| !["modeId", "model", "thinkingOptionId", "features"].contains(&k.as_str()))
    {
        return None;
    }
    let s = Args(&settings);
    let mode = s.string("modeId")?;
    let selected_model = s.string("model")?.map(str::to_owned).or(model);
    let thinking = s.string("thinkingOptionId")?;
    let features = match settings.get("features") {
        None => None,
        Some(Value::Object(f)) => Some(f.clone()),
        Some(_) => return None,
    };
    // Features Rust cannot compute for this provider stay Node's whole answer.
    let computed = hub.provider_draft_features_supported(&provider);
    if !computed && !node.absent() {
        return None;
    }
    let cwd = match scoped_cwd(services, node, caller, a.string("cwd")?).await? {
        Ok((cwd, _)) => cwd,
        Err(e) => return Some(Outcome::Err(e)),
    };
    let entry = match configured(hub, &cwd, &provider).await {
        Ok(entry) => entry,
        Err(e) => return Some(Outcome::Err(e)),
    };
    let summary = summary(&entry);
    if entry["enabled"] != json!(true) {
        return Some(Outcome::Err(format!("Provider '{provider}' is disabled")));
    }
    if entry["status"] != json!("ready") {
        return Some(Outcome::Err(
            entry
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Provider '{provider}' is unavailable")),
        ));
    }
    let mut config = json!({ "provider": provider, "cwd": cwd });
    if let Some(mode) = mode.filter(|m| !m.is_empty()) {
        config["modeId"] = json!(mode);
    }
    if let Some(model) = selected_model.as_ref().filter(|m| !m.is_empty()) {
        config["model"] = json!(model);
    }
    if let Some(thinking) = thinking.filter(|t| !t.is_empty()) {
        config["thinkingOptionId"] = json!(thinking);
    }
    if let Some(features) = features {
        config["featureValues"] = Value::Object(features);
    }
    let features = match hub.draft_features(&provider, &cwd, &config).await {
        Some(Ok(features)) => features,
        Some(Err(e)) => return Some(Outcome::Err(e)),
        // As `list_provider_features_request` answers for such a provider.
        None => json!([]),
    };
    Some(Outcome::Ok(json!({
        "provider": provider,
        "label": summary["label"],
        "description": summary["description"],
        "enabled": summary["enabled"],
        "status": summary["status"],
        "modes": summary["modes"],
        "selectedModel": selected_model,
        "features": features,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_follow_to_provider_summary() {
        let ready = json!({ "provider": "claude", "label": "Claude", "description": "d",
            "enabled": true, "status": "ready", "modes": [{ "id": "a" }], "models": [] });
        assert_eq!(
            summary(&ready),
            json!({ "id": "claude", "label": "Claude", "description": "d", "enabled": true,
                "modes": [{ "id": "a" }], "status": "available" })
        );
        let broken = json!({ "provider": "pi", "label": "Pi", "description": "p",
            "enabled": true, "status": "error", "error": "boom" });
        assert_eq!(summary(&broken)["error"], json!("boom"));
        assert_eq!(summary(&broken)["modes"], json!([]));
    }
}
