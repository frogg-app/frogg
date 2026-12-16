//! Which model backs the Companion and whether it can run at all (`model-config.ts`,
//! `capability.ts`): config.json's `features.companion` and `providers.anthropic`, the
//! `FROGG_COMPANION_*` / `ANTHROPIC_*` environment, and whether the Claude Code or Codex CLI
//! is signed in to a subscription.

use std::time::Duration;

use serde_json::{json, Value};

pub const DEFAULT_MODEL: &str = "claude-haiku-4-5";
pub const CODEX_DEFAULT_MODEL: &str = "gpt-5.6-luna";
pub const BACKEND_MISSING: &str = "companion_backend_missing";
pub const DISABLED_MESSAGE: &str = "The Companion is turned off on this daemon.";
pub const PLUGIN_ID: &str = "frogg.companion";
pub const PLUGIN_REQUIRED_MESSAGE: &str =
    "Install the Companion plugin on this daemon to use the Companion.";
const UNAVAILABLE_MESSAGE: &str = "Sign in to Claude Code or Codex on this daemon. API usage requires explicitly selecting the API backend.";

#[derive(Debug, Clone, PartialEq)]
pub enum ModelConfig {
    Api {
        api_key: String,
        base_url: Option<String>,
        model: String,
    },
    Cli {
        model: String,
    },
    Codex {
        model: String,
    },
    Unavailable {
        message: String,
    },
}

impl ModelConfig {
    pub fn backend(&self) -> Option<&'static str> {
        match self {
            Self::Api { .. } => Some("api"),
            Self::Cli { .. } => Some("cli"),
            Self::Codex { .. } => Some("codex"),
            Self::Unavailable { .. } => None,
        }
    }

    pub fn model(&self) -> Option<&str> {
        match self {
            Self::Api { model, .. } | Self::Cli { model } | Self::Codex { model } => Some(model),
            Self::Unavailable { .. } => None,
        }
    }
}

/// `CompanionModelInputs`: persisted config, env and the CLI probes, from one snapshot.
pub struct Inputs<'a> {
    pub persisted: &'a Value,
    pub env: &'a dyn Fn(&str) -> Option<String>,
    pub claude_cli: bool,
    pub codex_cli: bool,
}

/// `firstDefined`: skips missing and blank strings, trims the rest.
fn first_defined(values: &[Option<String>]) -> Option<String> {
    values
        .iter()
        .flatten()
        .map(|v| v.trim())
        .find(|v| !v.is_empty())
        .map(str::to_owned)
}

impl Inputs<'_> {
    fn p(&self, path: &str) -> Option<String> {
        self.persisted
            .pointer(path)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    fn configured_model(&self) -> Option<String> {
        first_defined(&[
            self.p("/features/companion/model"),
            (self.env)("FROGG_COMPANION_MODEL"),
        ])
    }

    /// `features.companion.backend ?? FROGG_COMPANION_BACKEND ?? "subscription"` (nullish,
    /// so an empty string still counts as a choice).
    pub fn selection(&self) -> String {
        self.p("/features/companion/backend")
            .or_else(|| (self.env)("FROGG_COMPANION_BACKEND"))
            .unwrap_or_else(|| "subscription".into())
    }

    fn api_key(&self) -> Option<String> {
        first_defined(&[
            self.p("/providers/anthropic/apiKey"),
            (self.env)("ANTHROPIC_API_KEY"),
        ])
    }

    pub fn native_voice_enabled(&self) -> bool {
        self.persisted
            .pointer("/features/companion/nativeVoicePreview")
            == Some(&json!(true))
    }

    /// `isCompanionNativeVoiceAvailable`.
    pub fn native_voice_available(&self) -> bool {
        self.native_voice_enabled() && self.codex_cli
    }

    /// `resolveCompanionModelConfig`: subscription first; API billing only when chosen.
    pub fn model_config(&self) -> ModelConfig {
        let model = self
            .configured_model()
            .unwrap_or_else(|| DEFAULT_MODEL.into());
        let selection = self.selection();
        if selection == "api" {
            if let Some(api_key) = self.api_key() {
                let base_url = first_defined(&[
                    self.p("/providers/anthropic/baseUrl"),
                    (self.env)("ANTHROPIC_BASE_URL"),
                ]);
                return ModelConfig::Api {
                    api_key,
                    base_url,
                    model,
                };
            }
        }
        if (selection == "subscription" || selection == "claude") && self.claude_cli {
            return ModelConfig::Cli { model };
        }
        if (selection == "subscription" || selection == "codex") && self.codex_cli {
            return ModelConfig::Codex {
                model: self
                    .configured_model()
                    .unwrap_or_else(|| CODEX_DEFAULT_MODEL.into()),
            };
        }
        ModelConfig::Unavailable {
            message: UNAVAILABLE_MESSAGE.into(),
        }
    }

    /// `resolveCompanionFeatureEnabled`: on unless the voice umbrella or the Companion's own
    /// switch says off.
    pub fn feature_enabled(&self) -> bool {
        let flag = |env: &str, path: &str| {
            let v = (self.env)(env).map(Value::String).or_else(|| {
                self.persisted
                    .pointer(path)
                    .filter(|v| !v.is_null())
                    .cloned()
            });
            crate::voice::config::flag(v.as_ref())
        };
        if flag("FROGG_VOICE", "/features/voice/enabled") == Some(false) {
            return false;
        }
        flag("FROGG_COMPANION_ENABLED", "/features/companion/enabled").unwrap_or(true)
    }

    /// `resolveCompanionCapability` (before the plugin gate).
    pub fn capability(&self) -> Value {
        if !self.feature_enabled() {
            return json!({ "enabled": false, "reason": DISABLED_MESSAGE });
        }
        if self.native_voice_available() {
            return json!({ "enabled": true, "reason": "" });
        }
        match self.model_config() {
            ModelConfig::Unavailable { message } => json!({ "enabled": false, "reason": message }),
            _ => json!({ "enabled": true, "reason": "" }),
        }
    }

    /// Which CLIs the answer depends on, so probing (seconds, a process each) is skipped
    /// when it cannot change anything: `(claude, codex)`.
    pub fn probes_needed(&self) -> (bool, bool) {
        let selection = self.selection();
        let api = selection == "api" && self.api_key().is_some();
        let claude = !api && (selection == "subscription" || selection == "claude");
        let codex = self.native_voice_enabled()
            || (!api && (selection == "subscription" || selection == "codex"));
        (claude, codex)
    }
}

/// `applyCompanionPluginGate`: a lock wins over every other reason.
pub fn apply_plugin_gate(capability: Value, unlocked: bool, source: Option<Value>) -> Value {
    if unlocked {
        return capability;
    }
    let mut out = json!({ "enabled": false, "reason": PLUGIN_REQUIRED_MESSAGE });
    if let Some(source) = source.filter(Value::is_object) {
        out["plugin"] = source;
    }
    out
}

async fn run_probe(command: &str, args: &[&str]) -> Option<(String, String)> {
    let mut cmd = tokio::process::Command::new(command);
    cmd.args(args)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(5), cmd.output())
        .await
        .ok()?
        .ok()?;
    out.status.success().then(|| {
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    })
}

pub fn claude_command() -> String {
    std::env::var("FROGG_CLAUDE_BIN")
        .ok()
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| "claude".into())
}

pub fn codex_command() -> String {
    crate::agents::codex::CodexLaunch::from_env().command
}

/// `probeSubscription("claude")`: logged in through claude.ai, not an API key.
pub async fn claude_signed_in() -> bool {
    let Some((stdout, _)) = run_probe(&claude_command(), &["auth", "status", "--json"]).await
    else {
        return false;
    };
    serde_json::from_str::<Value>(&stdout).is_ok_and(|auth| {
        auth.get("loggedIn") == Some(&json!(true))
            && auth.get("authMethod") == Some(&json!("claude.ai"))
    })
}

/// `probeSubscription("codex")`: `codex login status` mentions ChatGPT.
pub async fn codex_signed_in() -> bool {
    run_probe(&codex_command(), &["login", "status"])
        .await
        .is_some_and(|(out, err)| format!("{out} {err}").to_lowercase().contains("chatgpt"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    fn inputs<'a>(
        persisted: &'a Value,
        env: &'a dyn Fn(&str) -> Option<String>,
        claude: bool,
        codex: bool,
    ) -> Inputs<'a> {
        Inputs {
            persisted,
            env,
            claude_cli: claude,
            codex_cli: codex,
        }
    }

    // model-config.test.ts
    #[test]
    fn subscription_is_the_default_and_api_needs_an_explicit_choice() {
        let none = json!({});
        let key = env_of(&[("ANTHROPIC_API_KEY", "sk-ant")]);
        assert_eq!(
            inputs(&none, &key, true, false).model_config(),
            ModelConfig::Cli {
                model: DEFAULT_MODEL.into()
            }
        );
        // A key alone never selects API billing.
        assert!(matches!(
            inputs(&none, &key, false, false).model_config(),
            ModelConfig::Unavailable { .. }
        ));
        let api = env_of(&[
            ("ANTHROPIC_API_KEY", " sk-ant "),
            ("FROGG_COMPANION_BACKEND", "api"),
            ("ANTHROPIC_BASE_URL", "  "),
        ]);
        assert_eq!(
            inputs(&none, &api, true, true).model_config(),
            ModelConfig::Api {
                api_key: "sk-ant".into(),
                base_url: None,
                model: DEFAULT_MODEL.into()
            }
        );
        let persisted = json!({
            "features": { "companion": { "backend": "api", "model": "claude-sonnet-4-5" } },
            "providers": { "anthropic": { "apiKey": "sk-p", "baseUrl": "http://127.0.0.1:9" } },
        });
        let empty = env_of(&[("ANTHROPIC_API_KEY", "")]);
        assert_eq!(
            inputs(&persisted, &empty, false, false).model_config(),
            ModelConfig::Api {
                api_key: "sk-p".into(),
                base_url: Some("http://127.0.0.1:9".into()),
                model: "claude-sonnet-4-5".into()
            }
        );
    }

    #[test]
    fn codex_backs_subscription_without_claude_and_keeps_its_own_default() {
        let none = json!({});
        let env = env_of(&[]);
        assert_eq!(
            inputs(&none, &env, false, true).model_config(),
            ModelConfig::Codex {
                model: CODEX_DEFAULT_MODEL.into()
            }
        );
        let claude_only = env_of(&[("FROGG_COMPANION_BACKEND", "claude")]);
        assert!(matches!(
            inputs(&none, &claude_only, false, true).model_config(),
            ModelConfig::Unavailable { .. }
        ));
    }

    // capability.test.ts
    #[test]
    fn capability_and_plugin_gate() {
        let none = json!({});
        let env = env_of(&[]);
        assert_eq!(
            inputs(&none, &env, true, false).capability(),
            json!({ "enabled": true, "reason": "" })
        );
        assert_eq!(
            inputs(&none, &env, false, false).capability(),
            json!({ "enabled": false, "reason": UNAVAILABLE_MESSAGE })
        );
        let off = json!({ "features": { "voice": { "enabled": false } } });
        assert_eq!(
            inputs(&off, &env, true, true).capability(),
            json!({ "enabled": false, "reason": DISABLED_MESSAGE })
        );
        let env_off = env_of(&[("FROGG_COMPANION_ENABLED", "0")]);
        assert_eq!(
            inputs(&none, &env_off, true, true).capability()["enabled"],
            false
        );
        let preview = json!({ "features": { "companion": { "nativeVoicePreview": true } } });
        assert_eq!(
            inputs(&preview, &env, false, true).capability()["enabled"],
            true
        );

        let open = json!({ "enabled": true, "reason": "" });
        assert_eq!(apply_plugin_gate(open.clone(), true, None), open);
        let source = json!({ "id": PLUGIN_ID, "repoUrl": "https://example.test/repo" });
        assert_eq!(
            apply_plugin_gate(open.clone(), false, Some(source.clone())),
            json!({ "enabled": false, "reason": PLUGIN_REQUIRED_MESSAGE, "plugin": source })
        );
        assert_eq!(
            apply_plugin_gate(open, false, None),
            json!({ "enabled": false, "reason": PLUGIN_REQUIRED_MESSAGE })
        );
    }

    #[test]
    fn probes_only_what_can_change_the_answer() {
        let api = json!({ "features": { "companion": { "backend": "api" } },
                          "providers": { "anthropic": { "apiKey": "k" } } });
        let env = env_of(&[]);
        assert_eq!(
            inputs(&api, &env, false, false).probes_needed(),
            (false, false)
        );
        let none = json!({});
        assert_eq!(
            inputs(&none, &env, false, false).probes_needed(),
            (true, true)
        );
    }
}
