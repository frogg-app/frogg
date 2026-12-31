//! Auto-titles an untitled session from its first prompt with the provider's
//! cheapest model; falls back to a snippet of the prompt.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::structured::{structured_response, Schema};
use super::{one_shot, Hub};

/// Substrings of a cheap model's id or label, best first.
const CHEAP: &[&str] = &[
    "haiku",
    "flash-lite",
    "flash",
    "nano",
    "mini",
    "lite",
    "fast",
    "small",
];
const MAX_CHARS: usize = 60;
const MAX_WORDS: usize = 6;

const SCHEMA: &str = r#"{"type":"object","properties":{"title":{"type":"string","maxLength":60}},"required":["title"]}"#;

fn validate(value: &Value) -> Result<(), Vec<String>> {
    match value.get("title").and_then(Value::as_str) {
        None => Err(vec!["title must be a string".into()]),
        Some(t) if t.trim().is_empty() => Err(vec!["title must not be empty".into()]),
        Some(t) if t.chars().count() > MAX_CHARS => Err(vec![format!(
            "title must be at most {MAX_CHARS} characters"
        )]),
        Some(_) => Ok(()),
    }
}

/// The cheapest catalog model's id, else `fallback`.
pub(super) fn pick_model(models: &[Value], fallback: Option<String>) -> Option<String> {
    for needle in CHEAP {
        let found = models.iter().find(|d| {
            ["id", "label"].iter().any(|k| {
                d.get(*k)
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.to_lowercase().contains(needle))
            })
        });
        if let Some(id) = found.and_then(|d| d.get("id")).and_then(Value::as_str) {
            return Some(id.to_string());
        }
    }
    fallback
}

/// Trims quotes and punctuation, collapses whitespace, keeps at most six words.
pub(super) fn clean_title(raw: &str) -> String {
    let words: Vec<&str> = raw.split_whitespace().take(MAX_WORDS).collect();
    words
        .join(" ")
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '.' | ':' | '*' | '#'))
        .trim()
        .to_string()
}

/// The prompt with whitespace collapsed, cut at a word boundary near 60 chars.
pub(super) fn fallback_title(prompt: &str) -> String {
    let collapsed = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= MAX_CHARS {
        return collapsed;
    }
    let cut: String = collapsed.chars().take(MAX_CHARS).collect();
    let head = match cut.rfind(' ') {
        Some(i) if i >= MAX_CHARS / 2 => &cut[..i],
        _ => cut.as_str(),
    };
    format!("{}…", head.trim_end())
}

/// `deriveInitialAgentTitle`: the prompt's first line, at most 60 characters.
pub(super) fn provisional_title(prompt: &str) -> Option<String> {
    let line = prompt.lines().find(|l| !l.trim().is_empty())?;
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = line.chars().take(MAX_CHARS).collect();
    Some(cut.trim_end().to_string())
}

/// True while an agent has no title, or still the one its prompt gave it: nobody has named it.
pub(super) fn untitled(record: &Map<String, Value>) -> bool {
    let title = record.get("title").and_then(Value::as_str).unwrap_or("");
    title.trim().is_empty() || record.get("provisionalTitle").and_then(Value::as_str) == Some(title)
}

/// Also how title runs from before they were deleted are kept out of the import list.
pub(super) const PROMPT_PREFIX: &str =
    "Write a short title (at most 6 words) for a coding session that starts with this request.";

fn prompt_for(text: &str) -> String {
    let excerpt: String = text.chars().take(4000).collect();
    format!(
        "{PROMPT_PREFIX} No quotes or trailing punctuation.\n\n<request>\n{excerpt}\n</request>"
    )
}

impl Hub {
    /// Titles `id` in the background if it is still untitled when the answer arrives.
    pub(super) fn spawn_auto_title(
        self: &Arc<Self>,
        id: String,
        provider_id: String,
        cwd: String,
        own_model: Option<String>,
        account: Option<String>,
        text: String,
    ) {
        // Unit tests drive scripted fake providers that count sessions and turns;
        // a background title one-shot would add to them.
        if cfg!(test) {
            return;
        }
        let hub = self.clone();
        tokio::spawn(async move {
            let title = hub
                .generate_title(&provider_id, &cwd, own_model, account, &text)
                .await
                .unwrap_or_else(|e| {
                    tracing::debug!(agent = %id, error = %e, "auto title fell back to the prompt");
                    fallback_title(&text)
                });
            if title.is_empty() {
                return;
            }
            let _ = hub.mutate_with(&id, false, |agent| {
                if !untitled(&agent.record) {
                    return Err("already titled".into());
                }
                agent.record.remove("provisionalTitle");
                agent.record.insert("title".into(), json!(title));
                Ok(())
            });
        });
    }

    async fn generate_title(
        &self,
        provider_id: &str,
        cwd: &str,
        own_model: Option<String>,
        account: Option<String>,
        text: &str,
    ) -> Result<String, String> {
        let provider = self
            .provider(provider_id)
            .ok_or_else(|| "provider unavailable".to_string())?;
        let models = self.catalog(&mut HashMap::new(), cwd, provider_id).await;
        let model = pick_model(&models, own_model);
        let (model, thinking) = self.guest_one_shot(provider_id, model, None);
        let schema = Schema {
            json_schema: SCHEMA,
            validate: &validate,
        };
        let value = structured_response(
            |prompt| {
                one_shot(
                    &self.home,
                    provider.clone(),
                    cwd,
                    model.clone(),
                    thinking.clone(),
                    Some(account.clone()),
                    prompt,
                )
            },
            &prompt_for(text),
            &schema,
            1,
        )
        .await?;
        let title = clean_title(value["title"].as_str().unwrap_or(""));
        if title.is_empty() {
            return Err("empty title".into());
        }
        Ok(title)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models(ids: &[&str]) -> Vec<Value> {
        ids.iter().map(|i| json!({ "id": i, "label": i })).collect()
    }

    #[test]
    fn picks_claude_haiku() {
        let m = models(&["claude-opus-4", "claude-sonnet-4", "claude-haiku-4-5"]);
        assert_eq!(pick_model(&m, None).as_deref(), Some("claude-haiku-4-5"));
    }

    #[test]
    fn picks_codex_mini() {
        let m = models(&["gpt-5-codex", "gpt-5", "gpt-5-codex-mini"]);
        assert_eq!(pick_model(&m, None).as_deref(), Some("gpt-5-codex-mini"));
    }

    #[test]
    fn picks_gemini_flash_lite_over_flash() {
        let m = models(&[
            "gemini-2.5-pro",
            "gemini-2.5-flash",
            "gemini-2.5-flash-lite",
        ]);
        assert_eq!(
            pick_model(&m, None).as_deref(),
            Some("gemini-2.5-flash-lite")
        );
    }

    #[test]
    fn falls_back_to_own_model() {
        let m = models(&["big-model"]);
        assert_eq!(pick_model(&m, Some("own".into())).as_deref(), Some("own"));
        assert_eq!(pick_model(&[], None), None);
    }

    #[test]
    fn fallback_snippet_cuts_at_word() {
        assert_eq!(fallback_title("  fix   the\nbug  "), "fix the bug");
        let long =
            "please refactor the websocket reconnection logic so that it retries with backoff";
        let t = fallback_title(long);
        assert!(t.ends_with('…'));
        assert!(t.chars().count() <= MAX_CHARS + 1);
        assert!(long.starts_with(t.trim_end_matches('…')));
        assert!(!t.trim_end_matches('…').ends_with(' '));
    }

    #[test]
    fn cleans_titles() {
        assert_eq!(clean_title("\"Fix login bug.\""), "Fix login bug");
        assert_eq!(
            clean_title("one two three four five six seven eight"),
            "one two three four five six"
        );
    }
}
