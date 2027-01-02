//! The real providers, registered when `FROGG_RS_NATIVE_AGENTS` is on: the
//! built-ins plus `config.json` `agents.providers` (custom-providers.mdx), which
//! override a built-in by id or derive a new id from an implementation
//! (`extends`). The test fakes (`FROGG_RS_FAKE_PROVIDERS`) replace claude, codex
//! and opencode when set.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use super::provider::{Provider, ProviderSpec};

/// Built-in ids, their implementation, and whether they are on without config
/// (`enabledByDefault` in provider-manifest.ts). Cursor is an ACP agent Rust
/// ships as a built-in.
pub fn is_builtin(id: &str) -> bool {
    BUILTINS.iter().any(|(builtin, _)| *builtin == id)
}

const BUILTINS: &[(&str, bool)] = &[
    ("claude", true),
    ("codex", true),
    ("copilot", true),
    ("cursor", true),
    ("opencode", true),
    ("pi", true),
    ("omp", false),
];

const IMPLEMENTATIONS: &[&str] = &[
    "claude", "codex", "copilot", "cursor", "opencode", "pi", "omp", "acp",
];

/// A provider an active plugin registered (`ctx.providers.register`). It lives only as long as
/// the registration: nothing is written to config.json.
#[derive(Debug, Clone)]
pub struct PluginProvider {
    pub plugin_id: String,
    pub plugin_name: String,
    /// Names one registration, so a late unregister can't drop its replacement.
    pub token: String,
    pub spec: ProviderSpec,
}

/// Variables an active plugin adds to agents (`ctx.providers.setEnvironment`).
#[derive(Debug, Clone)]
pub struct PluginEnv {
    pub plugin_id: String,
    pub vars: Vec<(String, String)>,
}

const MAX_PLUGIN_VARS: usize = 20;
const MAX_PLUGIN_VAR: usize = 4000;

/// Checks `environment.register`: the registration's token and its variables.
pub fn env_from_plugin(params: &Value) -> Result<(String, PluginEnv), String> {
    let text = |key: &str| params[key].as_str().filter(|s| !s.is_empty());
    let (Some(token), Some(plugin_id)) = (text("token"), text("pluginId")) else {
        return Err("token and pluginId are required".into());
    };
    let all = params["env"].as_object().ok_or("env must be an object")?;
    if all.len() > MAX_PLUGIN_VARS {
        return Err(format!("At most {MAX_PLUGIN_VARS} variables"));
    }
    let mut vars = Vec::new();
    for (name, value) in all {
        let plain = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        // The daemon's own, and what decides which programs run.
        let ours = name == "PATH" || name.starts_with("FROGG_AGENT_") || name == "FROGG_HOME";
        if name.is_empty() || !name.bytes().all(plain) || ours {
            return Err(format!("A plugin can't set {name}"));
        }
        match value.as_str() {
            Some(v) if v.len() <= MAX_PLUGIN_VAR && !v.contains(['\0', '\n']) => {
                vars.push((name.clone(), v.to_string()))
            }
            _ => return Err(format!("{name} must be a line of text")),
        }
    }
    let plugin_id = plugin_id.to_string();
    Ok((token.to_string(), PluginEnv { plugin_id, vars }))
}

/// `own` with the variables of a plugin it doesn't set itself. NODE_OPTIONS is a list, so both count.
pub fn with_plugin_env(
    own: &[(String, String)],
    plugin: &[(String, String)],
) -> Vec<(String, String)> {
    let mut env = own.to_vec();
    for (k, v) in plugin {
        match env.iter_mut().find(|(name, _)| name == k) {
            Some((_, had)) if k == "NODE_OPTIONS" => *had = format!("{had} {v}"),
            Some(_) => {}
            None => env.push((k.clone(), v.clone())),
        }
    }
    env
}

/// Checks a plugin's provider definition (the shape of an `agents.providers` entry plus `id`).
/// The error is shown to the plugin.
pub fn from_plugin(home: &Path, params: &Value) -> Result<PluginProvider, String> {
    let need = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("{key} is required"))
    };
    let def = &params["provider"];
    let id = need(def, "id")?;
    if !valid_id(&id) {
        return Err(format!(
            "Provider id {id} must be lowercase letters, digits and dashes"
        ));
    }
    if id == "acp" || id == "mock" || listing(home).iter().any(|l| l.id == id) {
        return Err(format!("This host already has a provider {id}"));
    }
    let extends = need(def, "extends")?;
    if !IMPLEMENTATIONS.contains(&extends.as_str()) {
        return Err(format!(
            "Provider {id} extends an unknown provider {extends}"
        ));
    }
    need(def, "label")?;
    let mut spec = ProviderSpec {
        id: id.clone(),
        extends: extends.clone(),
        ..Default::default()
    };
    apply(&mut spec, def);
    if extends == "acp" && spec.command.is_none() {
        return Err(format!("Provider {id} extends acp, so it needs a command"));
    }
    let plugin_id = need(params, "pluginId")?;
    Ok(PluginProvider {
        plugin_name: need(params, "pluginName").unwrap_or_else(|_| plugin_id.clone()),
        plugin_id,
        token: need(params, "token")?,
        spec,
    })
}

impl PluginProvider {
    pub fn listed(&self) -> Listed {
        let spec = &self.spec;
        Listed {
            id: spec.id.clone(),
            extends: spec.extends.clone(),
            label: spec.label.clone().unwrap_or_else(|| spec.id.clone()),
            description: spec.description.clone().unwrap_or_default(),
            enabled: true,
            default_mode: default_mode(
                &spec.extends,
                Some(&serde_json::json!({ "env": spec.env })),
            ),
            plugin: Some((self.plugin_id.clone(), self.plugin_name.clone())),
        }
    }
}

/// The configured providers, in registration order: built-ins (with any
/// override applied), then derived ids. Disabled ones and invalid entries are
/// left out, as `buildProviderRegistry` drops them.
pub fn specs(home: &Path) -> Vec<ProviderSpec> {
    let config = crate::daemon_config::config_value(home);
    let overrides = config
        .pointer("/agents/providers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for (id, on) in BUILTINS {
        let entry = overrides.get(*id);
        let enabled = entry
            .and_then(|e| e.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(*on);
        if !enabled {
            continue;
        }
        let mut spec = ProviderSpec {
            id: (*id).into(),
            extends: (*id).into(),
            ..Default::default()
        };
        if let Some(entry) = entry {
            apply(&mut spec, entry);
        }
        out.push(spec);
    }
    for (id, entry) in &overrides {
        if BUILTINS.iter().any(|(b, _)| b == id) || !valid_id(id) {
            continue;
        }
        let Some(extends) = entry.get("extends").and_then(Value::as_str) else {
            tracing::warn!(provider = %id, "custom provider without extends skipped");
            continue;
        };
        if !IMPLEMENTATIONS.contains(&extends) {
            tracing::warn!(provider = %id, %extends, "custom provider extends an unknown provider");
            continue;
        }
        if entry.get("enabled") == Some(&Value::Bool(false)) {
            continue;
        }
        let mut spec = ProviderSpec {
            id: id.clone(),
            extends: extends.into(),
            ..Default::default()
        };
        apply(&mut spec, &inherit(entry, overrides.get(extends)));
        if extends == "acp" && spec.command.is_none() {
            tracing::warn!(provider = %id, "ACP provider without a command skipped");
            continue;
        }
        out.push(spec);
    }
    out
}

/// Labels and descriptions of the built-ins (`AGENT_PROVIDER_DEFINITIONS`). Cursor is
/// Rust-only.
const META: &[(&str, &str, &str)] = &[
    (
        "claude",
        "Claude",
        "Anthropic's multi-tool assistant with MCP support, streaming, and deep reasoning",
    ),
    (
        "codex",
        "Codex",
        "OpenAI's Codex workspace agent with sandbox controls and optional network access",
    ),
    (
        "copilot",
        "Copilot",
        "GitHub Copilot via Agent Client Protocol with dynamic modes and session support",
    ),
    (
        "cursor",
        "Cursor",
        "Cursor's agent via Agent Client Protocol",
    ),
    (
        "opencode",
        "OpenCode",
        "Open-source coding assistant with multi-provider model support",
    ),
    (
        "pi",
        "Pi",
        "Minimal terminal-based coding agent with multi-provider LLM support",
    ),
    (
        "omp",
        "Oh My Pi",
        "Multi-provider coding agent with native approvals, host tools, and subagents",
    ),
    ("acp", "ACP", "Custom ACP provider"),
];

/// One provider as the snapshot lists it, enabled or not.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub id: String,
    /// The implementation it runs on: its own id for a built-in one.
    pub extends: String,
    pub label: String,
    pub description: String,
    pub enabled: bool,
    /// `defaultModeId`: the permission mode a new agent starts in.
    pub default_mode: Option<&'static str>,
    /// The plugin that registered it: (id, name).
    pub plugin: Option<(String, String)>,
}

/// `defaultModeId` of an implementation (`AGENT_PROVIDER_DEFINITIONS`), which derived
/// providers inherit. Claude's Auto mode needs the Anthropic API, so its default is
/// "Always Ask" on Bedrock and Vertex (`claudeModeCatalog`).
pub(super) fn default_mode(extends: &str, entry: Option<&Value>) -> Option<&'static str> {
    let env_on = |key: &str| {
        let configured = entry
            .and_then(|e| e.get("env"))
            .and_then(|e| e.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned);
        configured
            .or_else(|| std::env::var(key).ok())
            .is_some_and(|v| {
                let v = v.trim().to_ascii_lowercase();
                !["", "0", "false", "no", "off"].contains(&v.as_str())
            })
    };
    match extends {
        "claude" if env_on("CLAUDE_CODE_USE_BEDROCK") || env_on("CLAUDE_CODE_USE_VERTEX") => {
            Some("default")
        }
        "claude" => Some("auto"),
        "codex" => Some("auto-review"),
        "copilot" => Some(super::acp::COPILOT_AGENT_MODE_ID),
        "omp" => Some("full"),
        _ => None,
    }
}

/// Every configured provider in registry order (built-ins, then derived ids), the
/// disabled ones included, with the label and description the snapshot shows
/// (`applyOverrideToDefinition` / `createDerivedDefinition`).
pub fn listing(home: &Path) -> Vec<Listed> {
    let config = crate::daemon_config::config_value(home);
    let overrides = config
        .pointer("/agents/providers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let meta = |id: &str| META.iter().find(|(m, _, _)| *m == id).copied();
    let text = |entry: Option<&Value>, key: &str| {
        entry
            .and_then(|e| e.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let mut out = Vec::new();
    for (id, on) in BUILTINS {
        let entry = overrides.get(*id);
        let (_, label, description) = meta(id).unwrap_or((id, id, ""));
        out.push(Listed {
            id: (*id).into(),
            extends: (*id).into(),
            label: text(entry, "label").unwrap_or_else(|| label.into()),
            description: text(entry, "description").unwrap_or_else(|| description.into()),
            enabled: entry
                .and_then(|e| e.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(*on),
            default_mode: default_mode(id, entry),
            plugin: None,
        });
    }
    for (id, entry) in &overrides {
        if BUILTINS.iter().any(|(b, _)| b == id) || !valid_id(id) {
            continue;
        }
        let Some(extends) = entry.get("extends").and_then(Value::as_str) else {
            continue;
        };
        let Some((_, _, description)) =
            meta(extends).filter(|_| IMPLEMENTATIONS.contains(&extends))
        else {
            continue;
        };
        let Some(label) = text(Some(entry), "label") else {
            continue;
        };
        let base = overrides.get(extends);
        out.push(Listed {
            id: id.clone(),
            extends: extends.into(),
            label,
            description: text(Some(entry), "description")
                .or_else(|| text(base, "description"))
                .unwrap_or_else(|| description.into()),
            enabled: entry.get("enabled") != Some(&Value::Bool(false)),
            default_mode: default_mode(extends, Some(&inherit(entry, base))),
            plugin: None,
        });
    }
    out
}

/// A provider a guest was granted (`guest_daemon/grants.rs`), before its launch settings.
/// `config.json` has no part in it.
pub fn granted_spec(
    id: &str,
    extends: &str,
    label: Option<&str>,
    command: Option<Vec<String>>,
) -> Result<ProviderSpec, String> {
    if !valid_id(id) || !IMPLEMENTATIONS.contains(&extends) || (is_builtin(id) && extends != id) {
        return Err(format!("Unknown provider {id}"));
    }
    let command = command.filter(|c| !c.is_empty());
    if extends == "acp" && command.is_none() {
        return Err(format!("Provider {id} needs a command"));
    }
    Ok(ProviderSpec {
        id: id.into(),
        extends: extends.into(),
        label: label.map(str::to_owned),
        command,
        ..Default::default()
    })
}

pub fn granted_listing(spec: &ProviderSpec) -> Listed {
    let meta = META.iter().find(|(m, _, _)| *m == spec.extends);
    let (_, label, description) = meta.copied().unwrap_or(("", &spec.id, ""));
    let label = if is_builtin(&spec.id) {
        label
    } else {
        &spec.id
    };
    Listed {
        id: spec.id.clone(),
        extends: spec.extends.clone(),
        label: spec.label.clone().unwrap_or_else(|| label.into()),
        description: description.into(),
        enabled: true,
        default_mode: default_mode(&spec.extends, Some(&serde_json::json!({ "env": spec.env }))),
        plugin: None,
    }
}

fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `entry` with what it takes over from the entry of the provider it extends
/// (`mergeRuntimeSettings`): the command and params it does not set, the environment under its
/// own, and the disallowed tools. Its models, label and state stay its own.
fn inherit(entry: &Value, base: Option<&Value>) -> Value {
    let mut out = entry.clone();
    let (Some(base), Some(own)) = (base, out.as_object_mut()) else {
        return out;
    };
    for key in ["command", "params"] {
        if let Some(value) = base.get(key).filter(|_| own.get(key).is_none()) {
            own.insert(key.into(), value.clone());
        }
    }
    if let Some(env) = base.get("env").and_then(Value::as_object) {
        let mut env = env.clone();
        let set = own.get("env").and_then(Value::as_object);
        env.extend(set.cloned().unwrap_or_default());
        own.insert("env".into(), Value::Object(env));
    }
    if let Some(tools) = base.get("disallowedTools").and_then(Value::as_array) {
        let mut tools = tools.clone();
        let more = own.get("disallowedTools").and_then(Value::as_array);
        tools.extend(more.cloned().unwrap_or_default());
        own.insert("disallowedTools".into(), Value::Array(tools));
    }
    out
}

fn apply(spec: &mut ProviderSpec, entry: &Value) {
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    spec.label = entry
        .get("label")
        .and_then(Value::as_str)
        .map(str::to_owned);
    spec.description = entry
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);
    spec.command = entry
        .get("command")
        .map(strings)
        .filter(|c: &Vec<String>| !c.is_empty());
    spec.env = entry
        .get("env")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    spec.params = entry.get("params").cloned().unwrap_or(Value::Null);
    spec.models = entry.get("models").and_then(Value::as_array).cloned();
    spec.additional_models = entry
        .get("additionalModels")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    spec.disallowed_tools = entry
        .get("disallowedTools")
        .map(strings)
        .unwrap_or_default();
}

/// One provider per spec, built by its implementation.
pub fn build(specs: &[ProviderSpec]) -> Vec<Arc<dyn Provider>> {
    let mut out: Vec<Arc<dyn Provider>> = Vec::new();
    for spec in specs {
        match spec.extends.as_str() {
            "copilot" | "cursor" | "acp" => {
                out.push(Arc::new(super::acp::AcpProvider::new(
                    super::acp::AcpConfig::from_spec(spec),
                )));
            }
            "codex" => out.push(Arc::new(super::codex::CodexProvider::from_spec(spec))),
            "pi" | "omp" => out.push(Arc::new(super::pi::PiProvider::from_spec(spec))),
            "opencode" => out.push(Arc::new(super::opencode::OpenCodeProvider::from_spec(spec))),
            "claude" => {
                out.push(super::sidecar::claude_provider(spec));
            }
            _ => {}
        }
    }
    out
}

/// The models a spec pins (`models`, an empty list pins none), else `discovered`; then
/// `additionalModels` adds models and changes the ones there (`mergeModels`).
pub fn effective_models(spec: Option<&ProviderSpec>, discovered: Value) -> Vec<Value> {
    let Some(spec) = spec else {
        return discovered.as_array().cloned().unwrap_or_default();
    };
    let mut models = spec
        .models
        .clone()
        .filter(|models| !models.is_empty())
        .unwrap_or_else(|| discovered.as_array().cloned().unwrap_or_default());
    for extra in &spec.additional_models {
        let known = models.iter_mut().find(|m| m.get("id") == extra.get("id"));
        let Some(Value::Object(known)) = known else {
            models.push(extra.clone());
            continue;
        };
        for (key, value) in extra.as_object().into_iter().flatten() {
            known.insert(key.clone(), value.clone());
        }
        // Naming a model that is only kept for old chats makes it selectable.
        if extra.get("isSelectable").is_none() && known.contains_key("isSelectable") {
            known.insert("isSelectable".into(), Value::Bool(true));
        }
    }
    let is_default = |m: &Value| m.get("isDefault") == Some(&Value::Bool(true));
    let added = &spec.additional_models;
    if added.iter().any(is_default) {
        for model in &mut models {
            let named = added
                .iter()
                .any(|m| is_default(m) && m.get("id") == model.get("id"));
            if let Some(model) = model.as_object_mut().filter(|_| !named) {
                model.insert("isDefault".into(), Value::Bool(false));
            }
        }
    }
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_overrides_and_derives_providers() {
        let home = std::env::temp_dir().join(format!("frogg-specs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.as_path().join("config.json"),
            serde_json::json!({ "agents": { "providers": {
                "copilot": { "enabled": false },
                "omp": { "enabled": true },
                "codex": { "command": ["/opt/codex"], "env": { "A": "1" } },
                "gemini": { "extends": "acp", "label": "Gemini", "command": ["gemini", "--acp"] },
                "zai": { "extends": "claude", "label": "Z", "models": [{ "id": "glm", "label": "GLM" }] },
                "nocmd": { "extends": "acp", "label": "x" },
                "Bad": { "extends": "acp", "command": ["x"] },
            }}})
            .to_string(),
        )
        .unwrap();
        let specs = specs(home.as_path());
        let ids: Vec<&str> = specs.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            ["claude", "codex", "cursor", "opencode", "pi", "omp", "gemini", "zai"]
        );
        let codex = &specs[1];
        assert_eq!(
            codex.command.as_deref(),
            Some(&["/opt/codex".to_string()][..])
        );
        assert_eq!(codex.env.get("A").map(String::as_str), Some("1"));
        let zai = specs.iter().find(|s| s.id == "zai").unwrap();
        assert_eq!(zai.extends, "claude");
        let models = effective_models(Some(zai), serde_json::json!([{ "id": "other" }]));
        assert_eq!(models.len(), 1);
        let mut spec = zai.clone();
        spec.models = Some(Vec::new());
        spec.additional_models = vec![
            serde_json::json!({ "id": "a", "label": "Mine", "isDefault": true }),
            serde_json::json!({ "id": "c" }),
        ];
        let found = serde_json::json!([
            { "id": "a", "label": "A", "contextWindow": 5, "isSelectable": false },
            { "id": "b", "isDefault": true },
        ]);
        assert_eq!(
            Value::Array(effective_models(Some(&spec), found)),
            serde_json::json!([
                { "id": "a", "label": "Mine", "contextWindow": 5, "isSelectable": true, "isDefault": true },
                { "id": "b", "isDefault": false },
                { "id": "c", "isDefault": false },
            ])
        );
        let listed = listing(home.as_path());
        let mode = |id: &str| listed.iter().find(|l| l.id == id).unwrap().default_mode;
        assert_eq!(mode("codex"), Some("auto-review"));
        assert_eq!(mode("omp"), Some("full"));
        assert!(mode("copilot").unwrap().ends_with("#agent"), "disabled too");
        assert_eq!((mode("opencode"), mode("gemini")), (None, None));
        let bedrock = |on: &str| serde_json::json!({ "env": { "CLAUDE_CODE_USE_BEDROCK": on } });
        assert_eq!(default_mode("claude", Some(&bedrock("1"))), Some("default"));
        assert_eq!(default_mode("claude", Some(&bedrock("0"))), Some("auto"));
    }

    #[test]
    fn a_derived_provider_inherits_the_launch_settings_of_its_base() {
        let home = std::env::temp_dir().join(format!("frogg-specs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.json"),
            serde_json::json!({ "agents": { "providers": {
                "claude": { "env": { "CLAUDE_CODE_USE_BEDROCK": "1" } },
                "codex": { "enabled": false, "label": "Base", "command": ["/opt/codex", "-x"],
                    "env": { "A": "1", "B": "1" }, "params": { "p": 1 },
                    "models": [{ "id": "m" }], "disallowedTools": ["Bash"] },
                "zwork": { "extends": "codex", "label": "Work", "env": { "B": "2" },
                    "disallowedTools": ["Edit"] },
                "zown": { "extends": "codex", "label": "Own", "command": ["own"] },
                "zclaude": { "extends": "claude", "label": "C" },
            }}})
            .to_string(),
        )
        .unwrap();
        let specs = specs(&home);
        let spec = |id: &str| specs.iter().find(|s| s.id == id).unwrap();
        let work = spec("zwork");
        assert_eq!(work.command.as_deref().unwrap(), ["/opt/codex", "-x"]);
        assert_eq!(work.env["A"], "1");
        assert_eq!(work.env["B"], "2");
        assert_eq!(work.params["p"], 1);
        assert_eq!(work.disallowed_tools, ["Bash", "Edit"]);
        assert_eq!(work.label.as_deref(), Some("Work"));
        assert_eq!(work.models, None);
        assert_eq!(spec("zown").command.as_deref().unwrap(), ["own"]);
        let listed = listing(&home);
        let derived = listed.iter().find(|l| l.id == "zclaude").unwrap();
        assert_eq!(derived.default_mode, Some("default"));
        let _ = std::fs::remove_dir_all(home);
    }
}
