//! Structured generation through the native agent manager, ported from
//! `agent/structured-generation-providers.ts` (`resolveStructuredGenerationProviders`)
//! and `agent/agent-response-loop.ts` (`getStructuredAgentResponse`,
//! `generateStructuredAgentResponseWithFallback`).
//!
//! Differences from TS, on purpose:
//! - Each attempt (first try and schema retries) is a fresh internal one-shot turn;
//!   TS reuses one internal agent across retries. The retry prompt restates the
//!   whole base prompt, so the model sees the same text either way.
//! - The focused agent's selection (`getFocusedAgentSelectionForCwd`) comes from
//!   the connection's last `client_heartbeat` (`workspaces::Session`), and is the
//!   last candidate after the configured providers and the cheap defaults, as in TS.

use super::{one_shot, thinking_for, Hub};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// `DEFAULT_STRUCTURED_GENERATION_PROVIDERS`: (model substring, thinking option).
const DEFAULTS: [(&str, Option<&str>); 4] = [
    ("haiku", None),
    ("gpt-5.4-mini", Some("low")),
    ("minimax-m3", None),
    ("nemotron-3-super", None),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub provider: String,
    pub model: Option<String>,
    pub thinking: Option<String>,
}

/// What a schema check needs: the JSON Schema text for the prompt and a validator
/// returning zod-style `path: message` errors.
pub struct Schema<'a> {
    pub json_schema: &'a str,
    pub validate: &'a (dyn Fn(&Value) -> Result<(), Vec<String>> + Sync),
}

#[derive(Debug)]
pub enum StructuredError {
    /// `StructuredAgentFallbackError` / `StructuredAgentResponseError`: callers use
    /// their product fallback text.
    Exhausted(Vec<String>),
}

fn default_model(models: &[Value]) -> Option<&Value> {
    models
        .iter()
        .find(|m| m.get("isDefault") == Some(&Value::Bool(true)))
        .or_else(|| models.first())
}

fn model_id(m: &Value) -> Option<String> {
    m.get("id").and_then(Value::as_str).map(str::to_owned)
}

/// `resolveConfiguredCandidate`: one `{provider, model?, thinkingOptionId?}` entry.
fn resolve_configured(
    c: &Value,
    entries: &[(String, Vec<Value>)],
    by_provider: &HashMap<&str, &Vec<Value>>,
) -> Option<Candidate> {
    let Some(provider) = c
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return None;
    };
    let model = c
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty());
    let thinking = c.get("thinkingOptionId").and_then(Value::as_str);
    if let Some(models) = by_provider.get(provider) {
        if let Some(model) = model {
            return Some(Candidate {
                provider: provider.into(),
                model: Some(model.into()),
                thinking: thinking.map(str::to_owned),
            });
        }
        let def = default_model(models);
        return Some(Candidate {
            provider: provider.into(),
            model: def.and_then(model_id),
            thinking: def.and_then(|d| thinking_for(d, thinking)),
        });
    }
    let Some(model) = model else {
        return Some(Candidate {
            provider: provider.into(),
            model: None,
            thinking: thinking.map(str::to_owned),
        });
    };
    Some(
        nested(provider, model, thinking, entries).unwrap_or(Candidate {
            provider: provider.into(),
            model: Some(model.into()),
            thinking: thinking.map(str::to_owned),
        }),
    )
}

/// `resolveStructuredGenerationProviders` over (provider, models) entries in order:
/// configured providers, the cheap defaults, then `current` (the focused agent's
/// `{provider, model, thinkingOptionId}`, `resolveCurrentSelection`).
pub fn resolve_candidates(
    configured: &[Value],
    entries: &[(String, Vec<Value>)],
    current: Option<&Value>,
) -> Vec<Candidate> {
    let by_provider: HashMap<&str, &Vec<Value>> =
        entries.iter().map(|(p, m)| (p.as_str(), m)).collect();
    let mut out = Vec::new();
    out.extend(
        configured
            .iter()
            .filter_map(|c| resolve_configured(c, entries, &by_provider)),
    );
    for (needle, thinking) in DEFAULTS {
        'search: for (provider, models) in entries {
            for m in models {
                let hit = ["id", "label"].iter().any(|k| {
                    m.get(*k)
                        .and_then(Value::as_str)
                        .is_some_and(|v| v.to_lowercase().contains(needle))
                });
                if hit {
                    out.push(Candidate {
                        provider: provider.clone(),
                        model: model_id(m),
                        thinking: thinking_for(m, thinking),
                    });
                    break 'search;
                }
            }
        }
    }
    out.extend(current.and_then(|c| resolve_configured(c, entries, &by_provider)));
    let mut seen = HashSet::new();
    out.retain(|c| {
        seen.insert(format!(
            "{}\0{}\0{}",
            c.provider,
            c.model.as_deref().unwrap_or(""),
            c.thinking.as_deref().unwrap_or("")
        ))
    });
    out
}

/// `resolveNestedProviderModel`: a gateway provider's model carrying
/// `metadata.providerId` / `metadata.modelId`.
fn nested(
    provider: &str,
    model: &str,
    thinking: Option<&str>,
    entries: &[(String, Vec<Value>)],
) -> Option<Candidate> {
    let (p, m) = (provider.to_lowercase(), model.to_lowercase());
    for (entry, models) in entries {
        for def in models {
            let meta = |k: &str| {
                def.pointer(&format!("/metadata/{k}"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_lowercase)
            };
            if meta("providerId").as_deref() != Some(p.as_str()) {
                continue;
            }
            let id = def.get("id").and_then(Value::as_str).unwrap_or("");
            if m == id.to_lowercase()
                || meta("modelId").as_deref() == Some(m.as_str())
                || id.to_lowercase() == format!("{p}/{m}")
            {
                return Some(Candidate {
                    provider: entry.clone(),
                    model: Some(id.to_string()),
                    thinking: thinking_for(def, thinking),
                });
            }
        }
    }
    None
}

/// `buildBasePrompt`.
pub fn base_prompt(prompt: &str, json_schema: &str) -> String {
    format!(
        "{}\n\nYou must respond with JSON only that matches this JSON Schema:\n{json_schema}",
        prompt.trim()
    )
}

fn retry_prompt(base: &str, errors: &[String]) -> String {
    let formatted = if errors.is_empty() {
        "- Unknown validation error".to_string()
    } else {
        errors
            .iter()
            .map(|e| format!("- {e}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "{base}\n\nPrevious response was invalid with validation errors:\n{formatted}\n\nRespond again with JSON only that matches the schema."
    )
}

/// `extractJsonFromMarkdown`.
pub fn extract_json(text: &str) -> String {
    if let Some(start) = text.find("```") {
        let after = &text[start + 3..];
        let after = after.strip_prefix("json").unwrap_or(after);
        let ws_len = after.len() - after.trim_start().len();
        // ```(?:json)?\s*\n — the whitespace run must end in a newline.
        if let Some(nl) = after[..ws_len].rfind('\n') {
            let body = &after[nl + 1..];
            if let Some(end) = body.find("\n```") {
                return body[..end].trim().to_string();
            }
        }
    }
    let source = text.trim();
    for (i, ch) in source.char_indices() {
        if ch == '{' || ch == '[' {
            if let Some(c) = balanced(source, i) {
                return c;
            }
        }
    }
    source.to_string()
}

fn balanced(source: &str, start: usize) -> Option<String> {
    let bytes = source.as_bytes();
    let (open, close) = if bytes[start] == b'{' {
        (b'{', b'}')
    } else {
        (b'[', b']')
    };
    let (mut depth, mut in_string, mut escaped) = (0i32, false, false);
    for i in start..bytes.len() {
        let ch = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == b'\\' {
                escaped = true;
            } else if ch == b'"' {
                in_string = false;
            }
            continue;
        }
        if ch == b'"' {
            in_string = true;
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                let candidate = source[start..=i].trim();
                if serde_json::from_str::<Value>(candidate).is_ok() {
                    return Some(candidate.to_string());
                }
            }
        }
    }
    None
}

/// `getStructuredAgentResponse`: the caller answers a prompt; up to `max_retries`
/// re-asks with the validation errors.
pub async fn structured_response<F, Fut>(
    mut caller: F,
    prompt: &str,
    schema: &Schema<'_>,
    max_retries: usize,
) -> Result<Value, String>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    let base = base_prompt(prompt, schema.json_schema);
    let mut attempt_prompt = base.clone();
    for attempt in 0..=max_retries {
        let response = caller(attempt_prompt.clone()).await?;
        let errors = match serde_json::from_str::<Value>(&extract_json(&response)) {
            Err(e) => vec![format!("Invalid JSON: {e}")],
            Ok(parsed) => match (schema.validate)(&parsed) {
                Ok(()) => return Ok(parsed),
                Err(errors) => errors,
            },
        };
        if attempt == max_retries {
            break;
        }
        attempt_prompt = retry_prompt(&base, &errors);
    }
    Err("Agent response did not match the required JSON schema".into())
}

impl Hub {
    /// Enabled providers with models, in a stable order, plus `agents.metadataGeneration`.
    pub(crate) async fn structured_candidates(
        &self,
        cwd: &str,
        focused: Option<&str>,
    ) -> Vec<Candidate> {
        let configured = std::fs::read_to_string(self.home.join("config.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|c| c.pointer("/agents/metadataGeneration/providers").cloned())
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let ids = self.provider_ids();
        let mut cache = HashMap::new();
        let mut entries = Vec::new();
        for id in ids {
            let models = self.catalog(&mut cache, cwd, &id).await;
            if !models.is_empty() {
                entries.push((id, models));
            }
        }
        let current = focused.and_then(|id| self.focused_selection(id, cwd));
        resolve_candidates(&configured, &entries, current.as_ref())
    }

    /// `getFocusedAgentSelectionForCwd`: the focused agent's provider, model and
    /// thinking option, when it runs in `cwd`.
    pub fn focused_selection(&self, agent_id: &str, cwd: &str) -> Option<Value> {
        let state = self.state.lock().unwrap();
        let agent = state.agents.get(agent_id)?;
        if agent.str("cwd")? != cwd {
            return None;
        }
        let runtime = |k: &str| {
            agent
                .record
                .get("runtimeInfo")
                .and_then(|r| r.get(k))
                .and_then(Value::as_str)
        };
        Some(serde_json::json!({
            "provider": agent.str("provider"),
            "model": runtime("model").or_else(|| agent.config_str("model")),
            "thinkingOptionId": runtime("thinkingOptionId")
                .or_else(|| agent.config_str("thinkingOptionId")),
        }))
    }

    /// `generateStructuredAgentResponseWithFallback` with two schema retries.
    pub async fn generate_structured(
        &self,
        cwd: &str,
        prompt: &str,
        schema: &Schema<'_>,
        focused_agent: Option<&str>,
    ) -> Result<Value, StructuredError> {
        let mut attempts = Vec::new();
        for c in self.structured_candidates(cwd, focused_agent).await {
            let Some(provider) = self.provider(&c.provider) else {
                attempts.push(format!("{}: unavailable", c.provider));
                continue;
            };
            let (model, thinking) =
                self.guest_one_shot(&c.provider, c.model.clone(), c.thinking.clone());
            let caller = |p: String| {
                one_shot(
                    &self.home,
                    provider.clone(),
                    cwd,
                    model.clone(),
                    thinking.clone(),
                    None,
                    p,
                )
            };
            match structured_response(caller, prompt, schema, 2).await {
                Ok(v) => return Ok(v),
                Err(e) => {
                    tracing::warn!(provider = %c.provider, model = ?c.model, error = %e,
                        "structured generation: provider failed, trying next");
                    attempts.push(format!("{}: {e}", c.provider));
                }
            }
        }
        Err(StructuredError::Exhausted(attempts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn candidates_follow_ts_order_and_dedupe() {
        let entries = vec![
            (
                "claude".to_string(),
                vec![
                    json!({"id":"opus","label":"Opus","isDefault":true}),
                    json!({"id":"claude-haiku-4","label":"Haiku","thinkingOptions":[{"id":"low"}],"defaultThinkingOptionId":"low"}),
                ],
            ),
            (
                "codex".to_string(),
                vec![
                    json!({"id":"gpt-5.4-mini","label":"mini","thinkingOptions":[{"id":"low"},{"id":"high"}],"defaultThinkingOptionId":"high"}),
                ],
            ),
            (
                "gateway".to_string(),
                vec![
                    json!({"id":"or/x","label":"x","metadata":{"providerId":"acme","modelId":"m1"}}),
                ],
            ),
        ];
        let configured = vec![
            json!({"provider":"claude"}),
            json!({"provider":"acme","model":"M1"}),
            json!({"provider":"ghost","model":"z","thinkingOptionId":"t"}),
            json!({"provider":"  "}),
            json!({"provider":"claude","model":"claude-haiku-4"}),
        ];
        let got = resolve_candidates(&configured, &entries, None);
        let c = |p: &str, m: Option<&str>, t: Option<&str>| Candidate {
            provider: p.into(),
            model: m.map(Into::into),
            thinking: t.map(Into::into),
        };
        assert_eq!(
            got,
            vec![
                c("claude", Some("opus"), None),
                c("gateway", Some("or/x"), None),
                c("ghost", Some("z"), Some("t")),
                c("claude", Some("claude-haiku-4"), None),
                c("claude", Some("claude-haiku-4"), Some("low")),
                c("codex", Some("gpt-5.4-mini"), Some("low")),
            ]
        );
    }

    #[test]
    fn focused_selection_is_last_like_ts() {
        let entries = vec![(
            "claude".to_string(),
            vec![
                json!({"id":"opus","isDefault":true}),
                json!({"id":"claude-haiku-4"}),
            ],
        )];
        let c = |p: &str, m: &str| Candidate {
            provider: p.into(),
            model: Some(m.into()),
            thinking: None,
        };
        let focused = json!({"provider":"claude","model":"opus","thinkingOptionId":null});
        assert_eq!(
            resolve_candidates(&[], &entries, Some(&focused)),
            vec![c("claude", "claude-haiku-4"), c("claude", "opus")]
        );
        // A focused model the catalog doesn't list is still tried as given.
        let other = json!({"provider":"codex","model":"gpt-x"});
        assert_eq!(
            resolve_candidates(&[], &entries, Some(&other)).last(),
            Some(&c("codex", "gpt-x"))
        );
    }

    #[test]
    fn json_extraction_matches_ts() {
        assert_eq!(extract_json("x ```json\n{\"a\":1}\n``` y"), "{\"a\":1}");
        assert_eq!(extract_json("Sure: {\"a\":\"}\"} done"), "{\"a\":\"}\"}");
        assert_eq!(extract_json("  nope "), "nope");
        assert_eq!(extract_json("{bad} [1]"), "[1]");
    }

    #[tokio::test]
    async fn retries_with_validation_errors_then_gives_up() {
        let validate = |v: &Value| {
            if v.get("ok") == Some(&json!(true)) {
                Ok(())
            } else {
                Err(vec!["ok: bad".to_string()])
            }
        };
        let schema = Schema {
            json_schema: "{}",
            validate: &validate,
        };
        let prompts = std::sync::Mutex::new(Vec::new());
        let answers = std::sync::Mutex::new(vec!["{\"ok\":true}", "{\"ok\":false}", "nope"]);
        let caller = |p: String| {
            prompts.lock().unwrap().push(p);
            let a = answers.lock().unwrap().pop().unwrap().to_string();
            async move { Ok(a) }
        };
        let v = structured_response(caller, " Do it ", &schema, 2)
            .await
            .unwrap();
        assert_eq!(v, json!({"ok": true}));
        let prompts = prompts.into_inner().unwrap();
        assert_eq!(
            prompts[0],
            "Do it\n\nYou must respond with JSON only that matches this JSON Schema:\n{}"
        );
        assert!(prompts[1].contains("validation errors:\n- Invalid JSON: "));
        assert!(prompts[2].ends_with(
            "validation errors:\n- ok: bad\n\nRespond again with JSON only that matches the schema."
        ));

        let caller = |_p: String| async { Ok("{}".to_string()) };
        assert!(structured_response(caller, "x", &schema, 1).await.is_err());
    }
}
