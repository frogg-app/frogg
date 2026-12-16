//! `buildAgentAttentionNotificationPayload` (`@frogg/protocol/agent-attention-notification`):
//! the title, one-line body and tap data of an attention notification.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};

const PREVIEW_LIMIT: usize = 220;

fn rules() -> &'static [(Regex, &'static str)] {
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    RULES.get_or_init(|| {
        [
            (r"(?m)^\s*```[^\n]*$", ""),
            (r"(?m)^\s*~~~[^\n]*$", ""),
            (r"!\[([^\]]*)\]\((?:[^()\\]|\\.)*\)", "$1"),
            (r"\[([^\]]+)\]\((?:[^()\\]|\\.)*\)", "$1"),
            (r"(?m)^\s{0,3}#{1,6}\s+", ""),
            (r"(?m)^\s{0,3}>+\s?", ""),
            (r"(?m)^\s{0,3}(?:[*+-]|\d+\.)\s+", ""),
            (r"(?m)^\s{0,3}(?:[-*_]\s*){3,}$", ""),
            (r"`([^`]+)`", "$1"),
            (r"\*\*([^*]+)\*\*", "$1"),
            (r"__([^_]+)__", "$1"),
            (r"\*([^*\n]+)\*", "$1"),
            (r"_([^_\n]+)_", "$1"),
            (r"~~([^~]+)~~", "$1"),
            (r"<([^>\n]+)>", "$1"),
        ]
        .into_iter()
        .map(|(re, to)| (Regex::new(re).expect("static regex"), to))
        .collect()
    })
}

fn strip_markdown(markdown: &str) -> String {
    let mut text = markdown.replace("\r\n", "\n");
    for (re, to) in rules() {
        text = re.replace_all(&text, *to).into_owned();
    }
    text
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit.saturating_sub(3)).collect();
    let trimmed = head.trim_end();
    if trimmed.is_empty() {
        text.chars().take(limit).collect()
    } else {
        format!("{trimmed}...")
    }
}

fn preview(text: Option<&str>) -> Option<String> {
    let text = text.filter(|t| !t.is_empty())?;
    let normalized = strip_markdown(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!normalized.is_empty()).then(|| truncate(&normalized, PREVIEW_LIMIT))
}

fn permission_details(request: Option<&Value>) -> Option<String> {
    let request = request.filter(|r| r.is_object())?;
    let field = |k: &str| request.get(k).and_then(Value::as_str).map(str::trim);
    let title = field("title").filter(|t| !t.is_empty());
    let description = field("description").filter(|d| !d.is_empty());
    let mut details = Vec::new();
    if let Some(title) = title {
        details.push(title);
    }
    if let Some(description) = description.filter(|d| Some(*d) != title) {
        details.push(description);
    }
    if !details.is_empty() {
        return Some(details.join(" - "));
    }
    for key in ["input", "metadata"] {
        if let Some(value) = request.get(key).filter(|v| !v.is_null()) {
            return Some(value.to_string());
        }
    }
    field("name")
        .filter(|n| !n.is_empty())
        .or_else(|| request.get("kind").and_then(Value::as_str))
        .map(str::to_owned)
}

/// The notification payload for `reason` (`finished`, `error`, `permission`).
pub fn build_payload(
    reason: &str,
    server_id: &str,
    workspace_id: &str,
    agent_id: &str,
    assistant_message: Option<&str>,
    permission_request: Option<&Value>,
) -> Value {
    let (title, fallback) = match reason {
        "permission" => ("Agent needs permission", "Permission requested."),
        "error" => ("Agent needs attention", "Encountered an error."),
        _ => ("Agent finished", "Finished working."),
    };
    let gist = match reason {
        "finished" => preview(assistant_message),
        "permission" => preview(permission_details(permission_request).as_deref()),
        _ => None,
    };
    json!({
        "title": title,
        "body": gist.as_deref().unwrap_or(fallback),
        "data": {
            "serverId": server_id,
            "workspaceId": workspace_id,
            "agentId": agent_id,
            "reason": reason,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_ts_notification_vectors() {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/push/attention-notification.json"
        );
        let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        assert!(cases.len() >= 8);
        for case in cases {
            let i = &case["input"];
            let s = |k: &str| i[k].as_str().unwrap().to_string();
            let got = build_payload(
                &s("reason"),
                &s("serverId"),
                &s("workspaceId"),
                &s("agentId"),
                i["assistantMessage"].as_str(),
                i.get("permissionRequest").filter(|v| !v.is_null()),
            );
            assert_eq!(got, case["payload"], "{}", case["name"]);
        }
    }
}
