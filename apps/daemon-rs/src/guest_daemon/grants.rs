//! What a guest may run: per provider, its models and highest effort, and how that provider's
//! CLI reaches the model gateway ([`super::gateway`]).

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::gateway::{self, Api};
use super::sign_ins;
use crate::agents::provider::ProviderSpec;

/// Effort levels of every provider, lowest first. One not listed is refused: it may be any size.
const EFFORTS: &[&[&str]] = &[
    &["off", "none"],
    &["minimal"],
    &["low"],
    &["medium"],
    &["high"],
    &["xhigh"],
    &["max"],
    &["ultracode"],
];

const ANOTHER: &str = "Sign in on the computer it came from, then create the sandbox again.";

fn rank(effort: &str) -> Option<usize> {
    EFFORTS.iter().position(|names| names.contains(&effort))
}

/// The level an Antigravity model name ends with ("gemini-4-pro-low"), which it then runs at.
pub fn level_in_name(model: &str) -> Option<&str> {
    let (_, level) = model.rsplit_once('-')?;
    ["minimal", "low", "medium", "high", "xhigh"]
        .contains(&level)
        .then_some(level)
}

/// Whose sign-in a provider runs on, when not through the gateway. Its models and efforts are
/// then limited by this daemon alone.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Login {
    /// The guest signs in to the provider in here, and may sign out again.
    Guest,
    /// The host put a copy of the owner's credential files in place when it made the sandbox. The
    /// provider's CLI renews it in here.
    Copied,
}

/// One entry of `grants` in the config file. Never `Debug`: it holds the token.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Grant {
    pub provider: String,
    /// The first one is the default.
    pub models: Vec<String>,
    /// None when its models have no effort levels: none may then be chosen.
    #[serde(default)]
    pub max_effort: Option<String>,
    /// A gateway (both), or a `login`: exactly one of the two.
    pub gateway_url: Option<String>,
    pub gateway_token: Option<String>,
    pub login: Option<Login>,
    /// The API the gateway speaks for this provider; most providers imply theirs.
    pub api: Option<Api>,
    /// A provider that is not built in: the implementation it runs on, as in `config.json`.
    pub extends: Option<String>,
    pub label: Option<String>,
    pub command: Option<Vec<String>>,
}

impl Grant {
    pub fn implementation(&self) -> &str {
        match self.extends.as_deref() {
            Some(extends) => extends,
            None if self.provider == "antigravity" => "acp",
            None => &self.provider,
        }
    }

    pub fn within(&self, effort: &str) -> bool {
        let max = self.max_effort.as_deref().and_then(rank);
        rank(effort).is_some_and(|r| Some(r) <= max)
    }

    /// What runs when no effort is chosen: medium, or less when less is allowed.
    fn default_effort(&self) -> Option<&str> {
        if self.within("medium") {
            Some("medium")
        } else {
            self.max_effort.as_deref()
        }
    }
}

pub struct Grants {
    grants: Vec<Grant>,
    specs: Vec<ProviderSpec>,
    /// Where the providers keep their sign-ins.
    user_home: PathBuf,
}

impl Grants {
    pub fn new(grants: Vec<Grant>, home: &Path, user_home: &Path) -> Result<Self, String> {
        if grants.is_empty() {
            return Err("The guest config grants no provider".into());
        }
        let mut specs: Vec<ProviderSpec> = Vec::new();
        for grant in &grants {
            let id = &grant.provider;
            if specs.iter().any(|s| s.id == *id) {
                return Err(format!("Provider {id} is granted twice"));
            }
            if grant.models.is_empty() || grant.models.iter().any(|m| m.trim().is_empty()) {
                return Err(format!("The grant for {id} needs model names"));
            }
            if grant
                .max_effort
                .as_deref()
                .is_some_and(|e| rank(e).is_none())
            {
                let known: Vec<&str> = EFFORTS.iter().map(|names| names[0]).collect();
                return Err(format!(
                    "The grant for {id} needs a maxEffort: {}",
                    known.join(", ")
                ));
            }
            let antigravity = id == "antigravity";
            let command = antigravity.then(|| vec!["agy".to_string(), "acp".to_string()]);
            let mut spec = crate::agents::providers::granted_spec(
                id,
                grant.implementation(),
                grant
                    .label
                    .as_deref()
                    .or(antigravity.then_some("Antigravity")),
                grant.command.clone().or(command),
            )?;
            if grant.login == Some(Login::Guest) && super::provider_login::command(id).is_none() {
                return Err(format!(
                    "{id} has no sign-in that works without a terminal, so a guest cannot sign in to it"
                ));
            }
            if antigravity {
                let mut levels = grant.models.iter().filter_map(|m| level_in_name(m));
                if let Some(level) = levels.find(|l| !grant.within(l)) {
                    return Err(format!("A model granted for {id} runs at {level} effort"));
                }
            }
            gateway::wire(grant, &mut spec, home)?;
            specs.push(spec);
        }
        let user_home = user_home.to_path_buf();
        Ok(Self {
            grants,
            specs,
            user_home,
        })
    }

    pub fn specs(&self) -> &[ProviderSpec] {
        &self.specs
    }

    fn label(&self, provider: &str) -> String {
        let spec = self.specs.iter().find(|s| s.id == provider);
        spec.map_or_else(
            || provider.to_string(),
            |s| crate::agents::providers::granted_listing(s).label,
        )
    }

    /// Why a provider on a copied sign-in cannot run now. The copy is
    /// made once, with the sandbox, so what helps is another sandbox, not a sign-in here.
    pub fn sign_in_problem(&self, provider: &str) -> Option<String> {
        let grant = self.get(provider).ok()?;
        if grant.login != Some(Login::Copied) {
            return None;
        }
        let label = self.label(provider);
        match sign_ins::state(provider, &grant.models, &self.user_home, now_ms()) {
            sign_ins::State::Usable => None,
            sign_ins::State::Missing => Some(format!(
                "{label}'s sign-in is missing from this sandbox. {ANOTHER}"
            )),
            sign_ins::State::Expired => Some(format!(
                "The {label} sign-in copied into this sandbox has expired. {ANOTHER}"
            )),
        }
    }

    /// The same for a turn the provider refused: its own words ask for a sign-in, which is not
    /// how a copied one is renewed.
    pub fn explain_failure(&self, provider: &str, error: &str) -> Option<String> {
        let grant = self.get(provider).ok()?;
        if grant.login != Some(Login::Copied) || !sign_ins::is_refusal(error) {
            return None;
        }
        self.sign_in_problem(provider).or_else(|| {
            let label = self.label(provider);
            Some(format!(
                "{label} no longer accepts the sign-in copied into this sandbox. {ANOTHER}"
            ))
        })
    }

    /// Whether the guest may sign out of the account `id`: a provider's own one, on a sign-in the
    /// guest made. Every other account setting is the owner's, and there is none in here.
    pub fn may_sign_out(&self, id: &str) -> bool {
        let provider = id.strip_prefix("default:");
        provider.is_some_and(|p| self.get(p).is_ok_and(|g| g.login == Some(Login::Guest)))
    }

    pub fn may_sign_in(&self, provider: &str) -> bool {
        self.may_sign_out(&format!("default:{provider}"))
    }

    pub fn info(&self) -> Value {
        self.grants
            .iter()
            .map(|g| {
                let mut out = json!({ "provider": g.provider, "models": g.models });
                if let Some(max) = &g.max_effort {
                    out["maxEffort"] = json!(max);
                }
                if let Some(login) = g.login {
                    out["login"] = json!(login);
                }
                out
            })
            .collect()
    }

    fn get(&self, provider: &str) -> Result<&Grant, String> {
        self.grants
            .iter()
            .find(|g| g.provider == provider)
            .ok_or_else(|| format!("This guest may not use {provider}"))
    }

    /// Whether a named model may run; none named is for [`Self::settle`] to fill in.
    pub fn check_model(&self, provider: &str, model: Option<&str>) -> Result<(), String> {
        let grant = self.get(provider)?;
        match model {
            Some(model) if !grant.models.iter().any(|m| m == model) => {
                Err(format!("This guest may not use {model} on {provider}"))
            }
            _ => Ok(()),
        }
    }

    pub fn check_effort(&self, provider: &str, effort: Option<&str>) -> Result<(), String> {
        let grant = self.get(provider)?;
        match effort {
            Some(effort) if !grant.within(effort) => Err(match &grant.max_effort {
                Some(max) => {
                    format!("This guest may use {provider} up to {max} effort, not {effort}")
                }
                None => format!("This guest may not choose an effort on {provider}"),
            }),
            _ => Ok(()),
        }
    }

    /// An agent's stored `config`: its model, its effort, no launch flags, which could name others,
    /// and no programs to start beside it.
    pub fn check_config(&self, provider: &str, config: &Value) -> Result<(), String> {
        self.check_model(provider, config["model"].as_str())?;
        self.check_effort(provider, config["thinkingOptionId"].as_str())?;
        let flags = &config["providerOptions"]["extraArgs"];
        if flags.as_object().is_some_and(|f| !f.is_empty()) {
            return Err("This guest may not set launch flags".into());
        }
        let servers = config["mcpServers"].as_object();
        if servers.is_some_and(|s| s.values().any(|s| !s["command"].is_null())) {
            return Err("This guest may not add programs as MCP servers".into());
        }
        Ok(())
    }

    /// Names the model and effort of a config that leaves them to the provider, whose own
    /// defaults may be outside the grant. An effort only where every model takes one.
    pub fn settle(&self, provider: &str, config: &mut Map<String, Value>) {
        let Ok(grant) = self.get(provider) else {
            return;
        };
        let unset = |config: &Map<String, Value>, key: &str| {
            !config
                .get(key)
                .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
        };
        if unset(config, "model") {
            config.insert("model".into(), json!(grant.models[0]));
        }
        let takes_effort = match provider {
            "antigravity" => config["model"]
                .as_str()
                .is_some_and(|m| level_in_name(m).is_none()),
            _ => ["claude", "codex", "pi"].contains(&grant.implementation()),
        };
        let effort = grant.default_effort().filter(|_| takes_effort);
        if let Some(effort) = effort.filter(|_| unset(config, "thinkingOptionId")) {
            config.insert("thinkingOptionId".into(), json!(effort));
        }
    }

    /// The granted models as a provider's list shows them: its own rows where it has them, under
    /// the granted name, with only the allowed efforts.
    pub fn offered(&self, provider: &str, models: Vec<Value>) -> Vec<Value> {
        let Ok(grant) = self.get(provider) else {
            return Vec::new();
        };
        let has_alias = |m: &Value, name: &str| {
            m["aliases"]
                .as_array()
                .is_some_and(|a| a.iter().any(|a| a == name))
        };
        let row = |name: &str| {
            let find = |wanted: &dyn Fn(&&Value) -> bool| models.iter().find(wanted).cloned();
            find(&|m| m["id"] == name)
                .or_else(|| find(&|m| has_alias(m, name) && m["id"] != "default"))
                .or_else(|| find(&|m| has_alias(m, name)))
                .unwrap_or_else(|| {
                    let mut row = json!({ "label": name });
                    if ["claude", "codex"].contains(&grant.implementation()) {
                        let levels = ["low", "medium", "high", "xhigh"];
                        row["thinkingOptions"] = levels
                            .iter()
                            .map(|l| json!({ "id": l, "label": l }))
                            .collect();
                    }
                    row
                })
        };
        let mut out = Vec::new();
        for (i, name) in grant.models.iter().enumerate() {
            let mut row = row(name);
            row["provider"] = json!(provider);
            row["id"] = json!(name);
            row["isDefault"] = json!(i == 0);
            if let Some(row) = row.as_object_mut() {
                row.remove("aliases");
                row.remove("isSelectable");
                let options = row.remove("thinkingOptions");
                row.remove("defaultThinkingOptionId");
                let mut options = match options {
                    Some(Value::Array(options)) => options,
                    _ => Vec::new(),
                };
                options.retain(|o| o["id"].as_str().is_some_and(|id| grant.within(id)));
                let highest = options
                    .iter()
                    .max_by_key(|o| o["id"].as_str().and_then(rank));
                if let Some(highest) = highest {
                    let usual = options
                        .iter()
                        .find(|o| o["id"].as_str() == grant.default_effort());
                    let default = usual.unwrap_or(highest)["id"].clone();
                    row.insert("defaultThinkingOptionId".into(), default);
                    row.insert("thinkingOptions".into(), Value::Array(options));
                }
            }
            out.push(row);
        }
        out
    }
}

impl std::fmt::Debug for Grants {
    /// Without the gateway tokens.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Grants({})", self.info())
    }
}

fn now_ms() -> i64 {
    crate::agents::lifecycle::now_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grants() -> std::sync::Arc<Grants> {
        super::super::tests::guest(&super::super::tests::home())
            .grants
            .clone()
    }

    #[test]
    fn only_the_grant_passes() {
        let grants = grants();
        let ok = |provider: &str, config: Value| grants.check_config(provider, &config).is_ok();
        assert!(ok(
            "claude",
            json!({ "model": "claude-sonnet-5", "thinkingOptionId": "medium" })
        ));
        assert!(ok("claude", json!({ "thinkingOptionId": "off" })));
        assert!(ok(
            "codex",
            json!({ "model": "gpt-6", "thinkingOptionId": "high" })
        ));
        // Each provider has its own limits.
        assert!(!ok("claude", json!({ "thinkingOptionId": "high" })));
        assert!(!ok("claude", json!({ "model": "gpt-6" })));
        assert!(!ok("claude", json!({ "model": "claude-opus-5" })));
        assert!(!ok("codex", json!({ "thinkingOptionId": "xhigh" })));
        assert!(!ok("codex", json!({ "thinkingOptionId": "made-up" })));
        assert!(!ok("opencode", json!({})));
        let flags = json!({ "providerOptions": { "extraArgs": { "effort": "max" } } });
        assert!(!ok("claude", flags));
        let server = |s: Value| json!({ "mcpServers": { "x": s } });
        assert!(!ok(
            "claude",
            server(json!({ "type": "stdio", "command": "sh" }))
        ));
        assert!(ok(
            "claude",
            server(json!({ "type": "http", "url": "https://x" }))
        ));
    }

    #[test]
    fn a_config_without_a_model_gets_one_within_the_grant() {
        let grants = grants();
        let settled = |provider: &str, config: Value| {
            let mut config = config.as_object().unwrap().clone();
            grants.settle(provider, &mut config);
            Value::Object(config)
        };
        assert_eq!(
            settled("claude", json!({ "model": null })),
            json!({ "model": "claude-sonnet-5", "thinkingOptionId": "medium" })
        );
        let own = json!({ "model": "claude-haiku-5", "thinkingOptionId": "low" });
        assert_eq!(settled("claude", own.clone()), own);
    }

    #[test]
    fn lists_offer_the_granted_models_and_efforts() {
        let levels = |ids: &[&str]| ids.iter().map(|id| json!({ "id": id })).collect::<Value>();
        let found = vec![
            json!({ "id": "default", "label": "Default", "aliases": ["claude-sonnet-5"] }),
            json!({ "id": "opus", "label": "Opus", "isDefault": true }),
            json!({ "id": "sonnet", "label": "Sonnet", "aliases": ["claude-sonnet-5"],
                "thinkingOptions": levels(&["off", "low", "medium", "high", "ultracode"]),
                "defaultThinkingOptionId": "high" }),
        ];
        let offered = grants().offered("claude", found);
        assert_eq!(
            offered[0],
            json!({ "provider": "claude", "id": "claude-sonnet-5", "label": "Sonnet",
                "isDefault": true, "thinkingOptions": levels(&["off", "low", "medium"]),
                "defaultThinkingOptionId": "medium" })
        );
        // Offered although the CLI did not list it.
        assert_eq!(offered[1]["id"], "claude-haiku-5");
        assert_eq!(offered[1]["thinkingOptions"].as_array().unwrap().len(), 2);
        assert_eq!(offered.len(), 2);
        assert!(grants()
            .offered("pi", vec![json!({ "id": "x" })])
            .is_empty());
    }

    fn with_logins(user_home: &Path) -> Grants {
        let grant = |provider: &str, login: &str| -> Grant {
            let grant = json!({ "provider": provider, "models": ["m"], "maxEffort": "low",
                "login": login });
            serde_json::from_value(grant).unwrap()
        };
        let grants = vec![grant("claude", "copied"), grant("codex", "guest")];
        Grants::new(grants, user_home, user_home).unwrap()
    }

    #[test]
    fn a_hub_offers_the_grants_and_not_the_configured_providers() {
        let home = super::super::tests::home();
        let config = json!({ "agents": { "providers": {
            "mine": { "extends": "claude", "label": "Mine" }, "claude": { "enabled": false } } } });
        std::fs::write(home.join("config.json"), config.to_string()).unwrap();
        let grants = super::super::tests::guest(&home).grants.clone();
        let hub = crate::agents::Hub::load_granted(&home, Vec::new(), Some(grants));
        let listed = hub.provider_availability();
        let ids: Vec<_> = listed.iter().map(|p| p["provider"].clone()).collect();
        assert_eq!(ids, ["claude", "codex"]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_sign_in_of_any_kind_keeps_the_limits() {
        let home = super::super::tests::home();
        let grants = with_logins(&home);
        for provider in ["claude", "codex"] {
            assert!(grants
                .check_config(provider, &json!({ "model": "m" }))
                .is_ok());
            assert!(grants
                .check_config(provider, &json!({ "model": "n" }))
                .is_err());
            let high = json!({ "thinkingOptionId": "high" });
            assert!(grants.check_config(provider, &high).is_err());
            assert_eq!(grants.offered(provider, Vec::new()).len(), 1);
        }
        assert_eq!(grants.info()[0]["login"], "copied");
        // On their normal endpoints.
        assert!(!grants.specs()[0].env.contains_key("ANTHROPIC_BASE_URL"));
        assert!(grants.specs()[1].env.is_empty());
        // Only the guest's own sign-in is theirs to end.
        assert!(grants.may_sign_out("default:codex"));
        for id in ["default:claude", "default:pi", "codex", "work", ""] {
            assert!(!grants.may_sign_out(id), "{id}");
        }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_copied_sign_in_says_when_it_is_missing_or_over() {
        let home = super::super::tests::home();
        let grants = with_logins(&home);
        let file = home.join(".claude/.credentials.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let write = |expires: i64| {
            let text = json!({ "claudeAiOauth": { "accessToken": "a", "expiresAt": expires } });
            std::fs::write(&file, text.to_string()).unwrap();
        };
        assert!(grants
            .sign_in_problem("claude")
            .unwrap()
            .contains("is missing"));
        write(now_ms() - 1000);
        let expired = grants.sign_in_problem("claude").unwrap();
        assert!(expired.contains("has expired"), "{expired}");
        write(now_ms() + 10_000_000);
        assert_eq!(grants.sign_in_problem("claude"), None);
        let refused = grants.explain_failure("claude", "API Error: 401 Please run /login");
        assert!(refused.unwrap().contains("no longer accepts"));
        assert_eq!(grants.explain_failure("claude", "Overloaded"), None);
        assert_eq!(grants.explain_failure("codex", "401 Unauthorized"), None);
        assert_eq!(grants.sign_in_problem("codex"), None);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn info_names_no_secret() {
        let info = grants().info();
        assert_eq!(
            info[1],
            json!({ "provider": "codex", "models": ["gpt-6"], "maxEffort": "high" })
        );
        assert!(!info.to_string().contains("tok"));
    }
}
