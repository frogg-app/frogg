//! The mock provider: deterministic turns with no model behind them, for the
//! agent e2e suites and the `rust:agents` parity mode. Its replies follow the
//! test fake in `test-utils/fake-agent-client.ts` (`buildAssistantText`), so the
//! suites that run against the Node fakes see the same text from Rust.
//!
//! Registered as `mock` always; with `FROGG_RS_FAKE_PROVIDERS=1` (test harness
//! only) also under `claude`, `codex` and `opencode`, mirroring
//! `createTestAgentClients()`.
//!
//! Prompt hooks:
//! - "emit a turn failure": the turn fails.
//! - "request permission": asks a tool permission and reports the answer.
//! - "wait for interrupt" / "slow": streams nothing until canceled (30 s cap).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};

use super::provider::{BoxFut, Provider, ProviderEvent, TurnInput};

pub struct MockProvider {
    id: String,
    /// Per-session memory ("remember marker ...").
    markers: Arc<Mutex<HashMap<String, String>>>,
}

impl MockProvider {
    pub fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            markers: Arc::default(),
        }
    }
}

/// Resolves once the turn is canceled (the watch guard never crosses an await).
async fn until_canceled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await.map(|_| ());
}

/// `buildAssistantText` from the test fake.
pub fn assistant_text(prompt: &str, cwd: &str, marker: Option<&str>) -> String {
    let lower = prompt.to_lowercase();
    if lower.contains("run `pwd`") && lower.contains("respond with exactly: cwd:") {
        return format!("CWD: {cwd}");
    }
    if let Some(index) = lower.find("respond with exactly:") {
        let rest = &prompt[index + "respond with exactly:".len()..];
        let line = rest.trim_start().lines().next().unwrap_or("");
        return line.trim().to_string();
    }
    let table: &[(&[&str], &str)] = &[
        (&["state saved"], "state saved"),
        (&["timeline test"], "timeline test"),
        (
            &["quick brown fox", "lazy dog"],
            "The quick brown fox jumps over the lazy dog. Then the fox ran away.",
        ),
        (
            &["what did i ask you to say earlier"],
            "You asked me to say state saved.",
        ),
        (&["schema-valid json"], "{\"ok\":true}"),
    ];
    for (needles, reply) in table {
        if needles.iter().all(|n| lower.contains(n)) {
            return (*reply).to_string();
        }
    }
    if lower.contains("what was the marker") || lower.contains("what was the project name") {
        return marker.unwrap_or("unknown").to_string();
    }
    if lower.contains("hello world") {
        return "hello world".into();
    }
    "Done.".into()
}

fn remembered_marker(prompt: &str) -> Option<String> {
    let lower = prompt.to_lowercase();
    let at = lower.find("remember ")?;
    let rest = &prompt[at..];
    let open = rest.find('"')?;
    let tail = &rest[open + 1..];
    let close = tail.find('"')?;
    let kind = &lower[at..at + open];
    if !(kind.contains("marker") || kind.contains("string") || kind.contains("project name")) {
        return None;
    }
    Some(tail[..close].to_string())
}

/// Splits at a char boundary at or before `at` bytes.
fn split_chars(text: &str, at: usize) -> (&str, &str) {
    let mut cut = at.min(text.len());
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.split_at(cut)
}

/// Where a session's history is kept, like the TS fake's `frogg-fake-provider-history`.
fn history_path(provider: &str, session_id: &str) -> std::path::PathBuf {
    let safe: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    std::env::temp_dir()
        .join("frogg-rs-mock-history")
        .join(provider)
        .join(format!("{safe}.jsonl"))
}

fn record_history(provider: &str, session_id: &str, item: &Value) {
    use std::io::Write;
    let path = history_path(provider, session_id);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{item}");
    }
}

/// `sleep N` in a prompt: a shell tool call that takes up to a second.
fn sleep_secs(lower: &str) -> Option<u64> {
    let at = lower.find("sleep ")?;
    let digits: String = lower[at + 6..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

impl Provider for MockProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn history(&self, session_id: &str) -> Vec<Value> {
        std::fs::read_to_string(history_path(&self.id, session_id))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    fn modes(&self) -> Value {
        json!([
            { "id": "default", "label": "Default" },
            { "id": "plan", "label": "Plan" },
        ])
    }

    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        mut cancel: watch::Receiver<bool>,
    ) -> BoxFut {
        let provider = self.id.clone();
        let markers = self.markers.clone();
        Box::pin(async move {
            let session = input.session_id.clone();
            let history_provider = provider.clone();
            let send = |event: Value| {
                let out = out.clone();
                if event.get("type").and_then(Value::as_str) == Some("timeline") {
                    if let Some(item) = event.get("item") {
                        record_history(&history_provider, &session, item);
                    }
                }
                async move { out.send(ProviderEvent::Stream(event)).await.is_ok() }
            };
            let canceled = |reason: &str| json!({ "type": "turn_canceled", "provider": provider, "reason": reason });
            let prompt = input.prompt.clone();
            let lower = prompt.to_lowercase();
            if let Some(marker) = remembered_marker(&prompt) {
                markers
                    .lock()
                    .unwrap()
                    .insert(input.session_id.clone(), marker);
            }
            record_history(
                &provider,
                &input.session_id,
                &json!({ "type": "user_message", "text": prompt }),
            );
            send(json!({ "type": "thread_started", "provider": provider, "sessionId": input.session_id })).await;
            send(json!({ "type": "turn_started", "provider": provider })).await;

            if lower.contains("emit a turn failure") {
                send(json!({ "type": "turn_failed", "provider": provider, "error": "Requested fake provider failure" })).await;
                return;
            }

            if lower.contains("wait for interrupt") || lower.contains("slow") {
                let wait = tokio::time::sleep(Duration::from_secs(30));
                tokio::pin!(wait);
                tokio::select! {
                    _ = &mut wait => {}
                    _ = until_canceled(&mut cancel) => {
                        send(canceled("interrupted")).await;
                        return;
                    }
                }
            }

            if let Some(secs) = sleep_secs(&lower) {
                let call_id = format!("mock-call-{}", uuid::Uuid::new_v4());
                let command = format!("sleep {secs}");
                let tool = |status: &str| {
                    json!({ "type": "timeline", "provider": provider, "item": {
                        "type": "tool_call", "callId": call_id, "name": "shell", "status": status,
                        "detail": { "type": "unknown", "input": { "command": command },
                                    "output": if status == "running" { Value::Null } else { json!({ "ok": true }) } },
                        "error": null,
                    }})
                };
                send(tool("running")).await;
                let wait = tokio::time::sleep(Duration::from_millis(secs.min(1) * 1000));
                tokio::pin!(wait);
                tokio::select! {
                    _ = &mut wait => {}
                    _ = until_canceled(&mut cancel) => {
                        send(canceled("interrupted")).await;
                        return;
                    }
                }
                send(tool("completed")).await;
            }

            if lower.contains("request permission") {
                let call_id = format!("mock-call-{}", uuid::Uuid::new_v4());
                let (tx, rx) = oneshot::channel();
                let request = json!({
                    "id": format!("perm-{}", uuid::Uuid::new_v4()),
                    "provider": provider,
                    "name": "Bash",
                    "kind": "tool",
                    "title": "Run echo mock",
                    "input": { "command": "echo mock" },
                });
                if out
                    .send(ProviderEvent::Permission { request, reply: tx })
                    .await
                    .is_err()
                {
                    return;
                }
                let answer = tokio::select! {
                    answer = rx => answer.ok(),
                    _ = until_canceled(&mut cancel) => None,
                };
                let Some(answer) = answer else {
                    send(canceled("interrupted")).await;
                    return;
                };
                let allowed = answer.get("behavior").and_then(Value::as_str) == Some("allow");
                send(json!({ "type": "timeline", "provider": provider, "item": {
                    "type": "tool_call", "callId": call_id, "name": "Bash",
                    "status": if allowed { "completed" } else { "failed" },
                    "detail": { "type": "shell", "command": "echo mock",
                                "output": if allowed { "mock\n" } else { "" } },
                    "error": if allowed { Value::Null } else { json!({ "message": "Permission denied" }) },
                } }))
                .await;
            }

            let marker = markers.lock().unwrap().get(&input.session_id).cloned();
            let text = assistant_text(&prompt, &input.cwd, marker.as_deref());
            let (a, b) = split_chars(&text, 6);
            send(json!({ "type": "timeline", "provider": provider, "item": { "type": "assistant_message", "text": a } })).await;
            if !b.is_empty() {
                send(json!({ "type": "timeline", "provider": provider, "item": { "type": "assistant_message", "text": b } })).await;
            }
            if *cancel.borrow() {
                send(canceled("interrupted")).await;
                return;
            }
            send(json!({ "type": "turn_completed", "provider": provider,
                         "usage": { "inputTokens": 1, "outputTokens": 1 } }))
            .await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_like_the_test_fake() {
        assert_eq!(
            assistant_text("Respond with exactly: PONG", "/", None),
            "PONG"
        );
        assert_eq!(
            assistant_text("Say 'hello world' and nothing else", "/", None),
            "hello world"
        );
        assert_eq!(
            assistant_text("what was the marker?", "/", Some("m1")),
            "m1"
        );
        assert_eq!(
            remembered_marker("Please remember this marker: \"abc\"").as_deref(),
            Some("abc")
        );
        assert_eq!(split_chars("héllo world", 2), ("h", "éllo world"));
    }
}
