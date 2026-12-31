//! Points each provider's CLI at the guest's model gateway, through that CLI's own environment
//! or config file. The token only works on the gateway, so the guest may read it.
//!
//! `gatewayUrl` is the root; the paths under it are the APIs' own: `/v1/messages` (Anthropic),
//! `/v1/responses` and `/v1/chat/completions` (OpenAI), `/v1beta/models/...` (Gemini).

use std::path::Path;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::grants::{level_in_name, Grant};
use crate::agents::provider::ProviderSpec;
use crate::guests::models::claude_alias;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Api {
    AnthropicMessages,
    OpenaiResponses,
    OpenaiChat,
    Gemini,
}

impl Api {
    /// For OpenCode and Pi, whose model names start with the vendor.
    fn of_vendor(vendor: &str) -> Self {
        match vendor {
            "anthropic" => Self::AnthropicMessages,
            "openai" => Self::OpenaiResponses,
            "google" => Self::Gemini,
            _ => Self::OpenaiChat,
        }
    }

    /// OpenCode's bundled client for it, and the path that client expects in its base URL.
    fn opencode(self) -> (&'static str, &'static str) {
        match self {
            Self::AnthropicMessages => ("@ai-sdk/anthropic", "/v1"),
            Self::OpenaiResponses => ("@ai-sdk/openai", "/v1"),
            Self::OpenaiChat => ("@ai-sdk/openai-compatible", "/v1"),
            Self::Gemini => ("@ai-sdk/google", "/v1beta"),
        }
    }

    /// Pi's name for it (`api` in `models.json`), and the path as above.
    fn pi(self) -> (&'static str, &'static str) {
        match self {
            Self::AnthropicMessages => ("anthropic-messages", ""),
            Self::OpenaiResponses => ("openai-responses", "/v1"),
            Self::OpenaiChat => ("openai-completions", "/v1"),
            Self::Gemini => ("google-generative-ai", "/v1beta"),
        }
    }
}

/// `vendor/model` names, by vendor.
fn vendors(grant: &Grant) -> Result<Vec<(&str, Vec<&str>)>, String> {
    let mut out: Vec<(&str, Vec<&str>)> = Vec::new();
    for name in &grant.models {
        let (vendor, model) = name
            .split_once('/')
            .filter(|(v, m)| !v.is_empty() && !m.is_empty())
            .ok_or_else(|| format!("{name}: {} models are named vendor/model", grant.provider))?;
        match out.iter_mut().find(|(v, _)| *v == vendor) {
            Some((_, models)) => models.push(model),
            None => out.push((vendor, vec![model])),
        }
    }
    Ok(out)
}

/// Claude's background work and sub-agents name model families of their own: a family that is not
/// granted runs on the first model that is. These variables take full names only. The API is asked
/// for whatever they hold, so a short name such as `haiku` is written out, or, for its own family,
/// left to Claude Code, which knows the newest one.
fn pin_claude_families(grant: &Grant, spec: &mut ProviderSpec) {
    for family in ["HAIKU", "SONNET", "OPUS", "FABLE"] {
        let lower = family.to_lowercase();
        let granted = grant
            .models
            .iter()
            .find(|m| claude_alias(m).contains(&lower));
        let model = granted.unwrap_or(&grant.models[0]);
        let name = claude_alias(model);
        if granted.is_none() || name == model {
            let key = format!("ANTHROPIC_DEFAULT_{family}_MODEL");
            spec.env.insert(key, name.to_string());
        }
    }
}

/// OpenCode's config: only the granted vendors, and no other model for its own small tasks.
fn opencode_config(grant: &Grant, vendors: &[&str]) -> Value {
    json!({
        "enabled_providers": vendors,
        "model": grant.models[0],
        "small_model": grant.models[0],
        "share": "disabled",
        "autoupdate": false,
    })
}

/// A provider on a sign-in of its own stays on its normal addresses.
fn wire_login(grant: &Grant, spec: &mut ProviderSpec) -> Result<(), String> {
    match grant.implementation() {
        "claude" => pin_claude_families(grant, spec),
        "opencode" => {
            let vendors: Vec<&str> = vendors(grant)?.into_iter().map(|(v, _)| v).collect();
            let config = opencode_config(grant, &vendors).to_string();
            spec.env.insert("OPENCODE_CONFIG_CONTENT".into(), config);
        }
        _ => {}
    }
    Ok(())
}

/// Adds the gateway to a granted provider's launch settings. An error for a provider that has
/// no way to be sent there: running it anyway would skip the gateway's limits.
pub fn wire(grant: &Grant, spec: &mut ProviderSpec, home: &Path) -> Result<(), String> {
    let id = &grant.provider;
    let (url, token) = match (grant.login, &grant.gateway_url, &grant.gateway_token) {
        (Some(_), None, None) => return wire_login(grant, spec),
        (None, Some(url), Some(token)) if !token.trim().is_empty() => (url, token.trim()),
        _ => {
            return Err(format!(
                "The grant for {id} needs a gatewayUrl and a gatewayToken, or a login"
            ))
        }
    };
    let url = url.trim().trim_end_matches('/');
    if !["http://", "https://"].iter().any(|s| url.starts_with(s)) {
        return Err(format!("The grant for {id} has an invalid gatewayUrl"));
    }
    let only = |api: Api| match grant.api {
        Some(other) if other != api => Err(format!("{id} cannot use a gateway for {other:?}")),
        _ => Ok(()),
    };
    let mut set = |key: &str, value: &str| {
        spec.env.insert(key.into(), value.into());
    };
    match grant.implementation() {
        "claude" => {
            only(Api::AnthropicMessages)?;
            set("ANTHROPIC_BASE_URL", url);
            set("ANTHROPIC_AUTH_TOKEN", token);
            set("ANTHROPIC_API_KEY", "");
            set("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
            pin_claude_families(grant, spec);
        }
        "codex" => {
            only(Api::OpenaiResponses)?;
            // `codex::custom_provider_config` makes a model provider of these.
            set("OPENAI_BASE_URL", url);
            set("OPENAI_API_KEY", token);
            spec.gateway = true;
        }
        "opencode" => {
            let mut providers = Map::new();
            for (vendor, models) in vendors(grant)? {
                let (npm, path) = grant.api.unwrap_or(Api::of_vendor(vendor)).opencode();
                let models: Map<String, Value> =
                    models.iter().map(|m| (m.to_string(), json!({}))).collect();
                providers.insert(
                    vendor.into(),
                    json!({ "npm": npm, "models": models,
                        "options": { "baseURL": format!("{url}{path}"), "apiKey": token } }),
                );
            }
            let vendors: Vec<&str> = providers.keys().map(String::as_str).collect();
            let mut config = opencode_config(grant, &vendors);
            config["provider"] = json!(providers);
            set("OPENCODE_CONFIG_CONTENT", &config.to_string());
        }
        "pi" => {
            let mut providers = Map::new();
            for (vendor, models) in vendors(grant)? {
                let (api, path) = grant.api.unwrap_or(Api::of_vendor(vendor)).pi();
                let models: Vec<Value> = models
                    .iter()
                    .map(|m| json!({ "id": m, "reasoning": true, "input": ["text", "image"] }))
                    .collect();
                providers.insert(
                    vendor.into(),
                    json!({ "baseUrl": format!("{url}{path}"), "api": api, "apiKey": token,
                        "models": models }),
                );
            }
            let dir = home.join("guest").join(id);
            write(&dir.join("models.json"), &json!({ "providers": providers }))?;
            set("PI_CODING_AGENT_DIR", &dir.to_string_lossy());
        }
        "acp" if id == "antigravity" => {
            only(Api::Gemini)?;
            // It refuses plain http to another machine, and would then not start at all.
            if !(url.starts_with("https://") || is_loopback(url)) {
                return Err(format!(
                    "{id} needs a gatewayUrl on https, or on this machine"
                ));
            }
            set("AGY_LLM_GATEWAY_URL", url);
            set("AGY_LLM_GATEWAY_API_KEY", token);
            let models = antigravity_models(grant)?;
            set("AGY_LLM_GATEWAY_MODELS", &models.join(","));
            for tier in ["PRO", "FLASH", "FLASH_LITE"] {
                set(&format!("AGY_LLM_GATEWAY_TIER_{tier}"), &models[0]);
            }
        }
        _ => {
            return Err(format!(
                "{id} cannot be sent through a model gateway, so it cannot be granted with one"
            ))
        }
    }
    Ok(())
}

/// Through a gateway Antigravity knows a model's levels only from the names it is given, and runs
/// one without a level at medium. Two or more of one model it lists as that model, with levels to
/// choose from.
fn antigravity_models(grant: &Grant) -> Result<Vec<String>, String> {
    let named = grant.models.iter().filter(|m| level_in_name(m).is_some());
    match named.count() {
        0 if grant.within("medium") => {}
        n if n == grant.models.len() => return Ok(grant.models.clone()),
        _ => {
            return Err(format!(
                "Name {}'s models with their level, like {}-low",
                grant.provider, grant.models[0]
            ))
        }
    }
    let levels = ["low", "medium", "high", "xhigh"];
    let levels = levels.iter().filter(|l| grant.within(l));
    let levels: Vec<_> = levels.collect();
    let of_model = |m: &String| {
        levels
            .iter()
            .map(|l| format!("{m}-{l}"))
            .collect::<Vec<_>>()
    };
    Ok(grant.models.iter().flat_map(of_model).collect())
}

fn is_loopback(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split(['/', ':']).next().unwrap_or("");
    host == "localhost" || host.starts_with("127.") || rest.starts_with("[::1]")
}

fn write(file: &Path, value: &Value) -> Result<(), String> {
    let write = || {
        std::fs::create_dir_all(file.parent().expect("a file in a folder"))?;
        crate::store::atomic::write_private_atomic(file, value.to_string().as_bytes())
    };
    write().map_err(|e| format!("Cannot write {}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::super::{tests::home, Grants};
    use super::*;

    fn spec(home: &Path, grant: Value) -> Result<ProviderSpec, String> {
        let grant: Grant = serde_json::from_value(grant).unwrap();
        Grants::new(vec![grant], home, home).map(|g| g.specs()[0].clone())
    }

    fn grant(provider: &str, models: &[&str]) -> Value {
        json!({ "provider": provider, "models": models, "maxEffort": "low",
            "gatewayUrl": "http://gw:1/", "gatewayToken": "tok" })
    }

    #[test]
    fn claude_and_codex_get_the_gateway_in_their_environment() {
        let home = home();
        let claude = spec(&home, grant("claude", &["claude-opus-5", "claude-haiku-5"])).unwrap();
        assert_eq!(claude.env["ANTHROPIC_BASE_URL"], "http://gw:1");
        assert_eq!(claude.env["ANTHROPIC_AUTH_TOKEN"], "tok");
        assert_eq!(
            claude.env["ANTHROPIC_DEFAULT_HAIKU_MODEL"],
            "claude-haiku-5"
        );
        assert_eq!(
            claude.env["ANTHROPIC_DEFAULT_SONNET_MODEL"],
            "claude-opus-5"
        );

        let codex = spec(&home, grant("codex", &["gpt-6"])).unwrap();
        let config = crate::agents::codex::custom_provider_config(&codex).unwrap();
        assert_eq!(config["model_provider"], "codex");
        let provider = &config["model_providers"]["codex"];
        assert_eq!(provider["base_url"], "http://gw:1/v1");
        assert_eq!(provider["env_key"], "OPENAI_API_KEY");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn opencode_and_pi_get_a_provider_per_vendor() {
        let home = home();
        let models = ["anthropic/claude-opus-5", "local/qwen/3"];
        let opencode = spec(&home, grant("opencode", &models)).unwrap();
        let config: Value = serde_json::from_str(&opencode.env["OPENCODE_CONFIG_CONTENT"]).unwrap();
        assert_eq!(config["enabled_providers"], json!(["anthropic", "local"]));
        assert_eq!(config["small_model"], models[0]);
        let local = &config["provider"]["local"];
        assert_eq!(local["npm"], "@ai-sdk/openai-compatible");
        assert_eq!(local["options"]["baseURL"], "http://gw:1/v1");
        assert!(local["models"]["qwen/3"].is_object());

        let pi = spec(&home, grant("pi", &models)).unwrap();
        let file = Path::new(&pi.env["PI_CODING_AGENT_DIR"]).join("models.json");
        let config: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let anthropic = &config["providers"]["anthropic"];
        assert_eq!(anthropic["api"], "anthropic-messages");
        assert_eq!(anthropic["baseUrl"], "http://gw:1");
        assert_eq!(config["providers"]["local"]["models"][0]["id"], "qwen/3");
        assert!(spec(&home, grant("pi", &["claude-opus-5"])).is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn antigravity_gets_its_gateway_and_the_rest_need_a_login() {
        let home = home();
        let mut agy = grant("antigravity", &["gemini-4-pro", "gemini-4-flash"]);
        agy["maxEffort"] = json!("medium");
        assert!(spec(&home, agy.clone()).is_err(), "plain http elsewhere");
        for url in ["https://gw:1", "http://127.0.0.1:9/", "http://localhost:9"] {
            agy["gatewayUrl"] = json!(url);
            let spec = spec(&home, agy.clone()).unwrap();
            assert_eq!(spec.command.unwrap(), ["agy", "acp"]);
            assert_eq!(spec.env["AGY_LLM_GATEWAY_URL"], url.trim_end_matches('/'));
            assert_eq!(
                spec.env["AGY_LLM_GATEWAY_MODELS"],
                "gemini-4-pro-low,gemini-4-pro-medium,gemini-4-flash-low,gemini-4-flash-medium"
            );
        }
        // Below medium the names have to say it, and never more than granted.
        agy["maxEffort"] = json!("low");
        assert!(spec(&home, agy.clone()).is_err());
        agy["models"] = json!(["gemini-4-pro-low"]);
        let low = spec(&home, agy.clone()).unwrap();
        assert_eq!(low.env["AGY_LLM_GATEWAY_MODELS"], "gemini-4-pro-low");
        agy["models"] = json!(["gemini-4-pro-high"]);
        assert!(spec(&home, agy).is_err());
        for id in ["copilot", "cursor", "omp"] {
            let mut own = grant(id, &["m"]);
            assert!(spec(&home, own.clone()).is_err(), "{id}");
            own["login"] = json!("copied");
            assert!(spec(&home, own.clone()).is_err(), "{id}: one or the other");
            let fields = own.as_object_mut().unwrap();
            fields.remove("gatewayUrl");
            fields.remove("gatewayToken");
            assert!(spec(&home, own).unwrap().env.is_empty(), "{id}");
        }
        let mut wrong = grant("claude", &["m"]);
        wrong["api"] = json!("openai-chat");
        assert!(spec(&home, wrong).is_err());
        let copied = json!({ "provider": "opencode", "models": ["anthropic/a"],
            "maxEffort": "low", "login": "copied" });
        let config = spec(&home, copied).unwrap().env["OPENCODE_CONFIG_CONTENT"].clone();
        assert!(config.contains("enabled_providers") && !config.contains("baseURL"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn claude_families_are_never_pinned_to_a_short_name() {
        let home = std::env::temp_dir();
        let pins = |models: &[&str]| {
            let grant = json!({ "provider": "claude", "models": models, "maxEffort": "low",
                "login": "copied" });
            let env = spec(&home, grant).unwrap().env;
            ["HAIKU", "SONNET", "OPUS", "FABLE"]
                .map(|f| env.get(&format!("ANTHROPIC_DEFAULT_{f}_MODEL")).cloned())
        };
        let name = |n: &str| Some(n.to_string());
        // Its own family is Claude Code's to resolve; the others run on it.
        let haiku = name("claude-haiku-5-5");
        assert_eq!(
            pins(&["haiku"]),
            [None, haiku.clone(), haiku.clone(), haiku]
        );
        assert_eq!(
            pins(&["default", "opus", "fable", "sonnet", "haiku"]),
            [None, None, None, None]
        );
        let full = name("claude-opus-5-5");
        assert_eq!(
            pins(&["claude-opus-5-5"]),
            [full.clone(), full.clone(), full.clone(), full]
        );
    }
}
