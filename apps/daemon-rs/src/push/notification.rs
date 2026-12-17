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

/// `resolveAgentAttentionGist`.
pub fn gist(
    reason: &str,
    assistant_message: Option<&str>,
    permission_request: Option<&Value>,
) -> Option<String> {
    match reason {
        "finished" => preview(assistant_message),
        "permission" => preview(permission_details(permission_request).as_deref()),
        _ => None,
    }
}

/// `SPOKEN_NOTIFICATION_MAX_CHARS`.
const SPOKEN_MAX_CHARS: usize = 200;

/// `trimToSentence` (spoken-text.ts).
fn trim_to_sentence(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return text.to_owned();
    }
    let window: String = chars[..limit].iter().collect();
    let last_stop = [". ", "? ", "! "]
        .iter()
        .filter_map(|p| window.rfind(p))
        .max()
        .map(|b| window[..b].chars().count());
    if let Some(stop) = last_stop.filter(|s| *s >= limit / 2) {
        return chars[..=stop].iter().collect();
    }
    let cut = match window.rfind(' ') {
        Some(b) if b > 0 => &window[..b],
        _ => window.as_str(),
    };
    let cut = cut.trim_end_matches(|c: char| c.is_whitespace() || ",;:.-".contains(c));
    format!("{cut}\u{2026}")
}

/// `speakable` (spoken-text.ts).
fn speakable(text: &str) -> String {
    static LINK: OnceLock<Regex> = OnceLock::new();
    let link = LINK.get_or_init(|| Regex::new(r"https?://\S+").unwrap());
    let text = link.replace_all(text, "a link");
    let text = text.strip_suffix("...").unwrap_or(&text);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `composeSpokenNotificationText`.
pub fn spoken_text(
    reason: &str,
    agent_title: Option<&str>,
    workspace_name: Option<&str>,
    assistant_message: Option<&str>,
    permission_request: Option<&Value>,
) -> String {
    let agent = agent_title.map(str::trim).filter(|s| !s.is_empty());
    let workspace = workspace_name.map(str::trim).filter(|s| !s.is_empty());
    let subject = match (agent, workspace) {
        (Some(a), Some(w)) => format!("{a} in {w}"),
        (Some(a), None) => a.to_owned(),
        (None, Some(w)) => format!("The agent in {w}"),
        (None, None) => "An agent".to_owned(),
    };
    let lead = match reason {
        "error" => format!("{subject} hit an error."),
        "permission" => match permission_request
            .and_then(|p| p.get("kind"))
            .and_then(Value::as_str)
        {
            Some("question") => format!("{subject} has a question."),
            Some("plan") => format!("{subject} wants you to review a plan."),
            _ => format!("{subject} needs permission."),
        },
        _ => format!("{subject} finished."),
    };
    let Some(gist) = gist(reason, assistant_message, permission_request) else {
        return trim_to_sentence(&lead, SPOKEN_MAX_CHARS);
    };
    let lead_len = lead.chars().count();
    if lead_len + 1 + 20 > SPOKEN_MAX_CHARS {
        return trim_to_sentence(&lead, SPOKEN_MAX_CHARS);
    }
    let remaining = SPOKEN_MAX_CHARS - lead_len - 1;
    format!("{lead} {}", trim_to_sentence(&speakable(&gist), remaining))
}

/// `withSpokenNotification` with `notificationAudioPath`.
pub fn with_spoken(mut payload: Value, id: &str, spoken_text: &str) -> Value {
    let audio_url = format!("/api/notifications/{}/audio", encode_component(id));
    let fields = [
        ("spokenText", json!(spoken_text)),
        ("audioUrl", json!(audio_url)),
    ];
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("id".into(), json!(id));
        for (k, v) in &fields {
            obj.insert((*k).into(), v.clone());
        }
        if let Some(data) = obj.get_mut("data").and_then(Value::as_object_mut) {
            data.insert("notificationId".into(), json!(id));
            for (k, v) in fields {
                data.insert(k.into(), v);
            }
        }
    }
    payload
}

/// `encodeURIComponent`.
fn encode_component(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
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
    let gist = gist(reason, assistant_message, permission_request);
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

    #[test]
    fn spoken_text_matches_the_ts_vectors() {
        assert_eq!(
            spoken_text(
                "finished",
                Some("Fix login bug"),
                Some("webapp"),
                Some("**Done**. Updated `auth.ts` and [the docs](https://example.com/docs)."),
                None,
            ),
            "Fix login bug in webapp finished. Done. Updated auth.ts and the docs."
        );
        assert_eq!(
            spoken_text("finished", None, None, None, None),
            "An agent finished."
        );
        assert_eq!(
            spoken_text("error", None, Some("api"), None, None),
            "The agent in api hit an error."
        );
        let question = json!({ "id": "p1", "provider": "claude", "name": "AskUserQuestion",
            "kind": "question", "title": "Which database should I use?" });
        assert_eq!(
            spoken_text("permission", Some("Refactor"), None, None, Some(&question)),
            "Refactor has a question. Which database should I use?"
        );
        let long = format!(
            "See https://example.com/very/long/path for details. {}",
            "Lorem ipsum dolor sit amet. ".repeat(20)
        );
        let text = spoken_text("finished", Some("A"), None, Some(&long), None);
        assert!(text.chars().count() <= SPOKEN_MAX_CHARS);
        assert!(text.contains("a link") && !text.contains("https://"));
    }

    #[test]
    fn with_spoken_adds_id_text_and_audio_path() {
        let payload = build_payload("finished", "srv", "w", "a", None, None);
        let out = with_spoken(payload, "n 1", "A finished.");
        assert_eq!(out["id"], "n 1");
        assert_eq!(out["audioUrl"], "/api/notifications/n%201/audio");
        assert_eq!(out["data"]["notificationId"], "n 1");
        assert_eq!(out["data"]["spokenText"], "A finished.");
        assert_eq!(out["data"]["agentId"], "a");
    }
}
