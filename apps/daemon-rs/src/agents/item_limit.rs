//! How much of a tool's output a timeline row keeps (`agent-timeline-content.ts`).

use serde_json::{json, Value};

/// `TOOL_CALL_CONTENT_MAX_LENGTH`, in UTF-16 units.
const MAX_LENGTH: usize = 64 * 1024;

/// `limitAgentTimelineItemContent`: cuts long shell output, plain text and shell errors.
pub fn limit(mut item: Value) -> Value {
    if item["type"] != "tool_call" {
        return item;
    }
    let (shell, text) = match item["detail"]["type"].as_str() {
        Some("shell") => (true, "/detail/output"),
        Some("plain_text") => (false, "/detail/text"),
        _ => return item,
    };
    cut(item.pointer_mut(text));
    if shell && item["status"] == "failed" {
        cut(item.pointer_mut("/error/content"));
    }
    item
}

fn cut(value: Option<&mut Value>) {
    let Some(value) = value else { return };
    let Some(text) = value.as_str().filter(|t| t.len() > MAX_LENGTH) else {
        return;
    };
    let mut units = 0;
    let end = text.char_indices().find(|(_, c)| {
        units += c.len_utf16();
        units > MAX_LENGTH
    });
    if let Some((end, _)) = end {
        *value = json!(text[..end]);
    }
}

/// Output up to this many bytes goes out whole. Clients read a background command's id from its
/// output, and take none longer than this for one.
const PREVIEW_OVER: usize = 1500;
/// Characters a preview keeps.
const PREVIEW_CHARS: usize = 400;

/// Cuts a tool call's long output to its start and marks the detail `outputOmitted`, for a client
/// that asks for the rest once the call is opened (`previewToolOutput`).
pub fn preview(item: &mut Value) {
    if item["type"] != "tool_call" {
        return;
    }
    let field = match item["detail"]["type"].as_str() {
        Some("shell") => "output",
        Some("read" | "write" | "search") => "content",
        Some("fetch") => "result",
        Some("sub_agent") => "log",
        _ => return,
    };
    let Some(text) = item["detail"][field]
        .as_str()
        .filter(|t| t.len() > PREVIEW_OVER)
    else {
        return;
    };
    let head: String = text.chars().take(PREVIEW_CHARS).collect();
    item["detail"][field] = json!(head);
    item["detail"]["outputOmitted"] = json!(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_only_long_output() {
        let call = |kind: &str, field: &str, text: String| {
            let mut item = json!({ "type": "tool_call", "detail": { "type": kind } });
            item["detail"][field] = json!(text);
            item
        };
        let mut short = call("shell", "output", "a".repeat(PREVIEW_OVER));
        let before = short.clone();
        preview(&mut short);
        assert_eq!(short, before);
        for (kind, field) in [
            ("shell", "output"),
            ("read", "content"),
            ("fetch", "result"),
        ] {
            let mut long = call(kind, field, "\u{e9}".repeat(PREVIEW_OVER));
            preview(&mut long);
            assert_eq!(long["detail"][field], "\u{e9}".repeat(PREVIEW_CHARS));
            assert_eq!(long["detail"]["outputOmitted"], true);
        }
        // A diff is counted in the collapsed row: it stays whole.
        let mut edit = call("edit", "unifiedDiff", "+a\n".repeat(PREVIEW_OVER));
        let before = edit.clone();
        preview(&mut edit);
        assert_eq!(edit, before);
    }

    #[test]
    fn cuts_long_output_between_characters() {
        let shell = |output: String| {
            json!({ "type": "tool_call", "status": "completed",
                "detail": { "type": "shell", "command": "x", "output": output } })
        };
        let kept = |item: Value| limit(item)["detail"]["output"].as_str().unwrap().to_owned();
        assert_eq!(kept(shell("a".repeat(MAX_LENGTH))).len(), MAX_LENGTH);
        assert_eq!(kept(shell("a".repeat(MAX_LENGTH + 5))).len(), MAX_LENGTH);
        // Longer in bytes, not in units.
        let accents = "\u{e9}".repeat(MAX_LENGTH);
        assert_eq!(kept(shell(accents.clone())), accents);
        // A pair that does not fit whole is left out.
        let pairs = format!("a{}", "\u{1f600}".repeat(MAX_LENGTH));
        assert_eq!(kept(shell(pairs)).encode_utf16().count(), MAX_LENGTH - 1);

        let long = "e".repeat(MAX_LENGTH + 1);
        let failed = json!({ "type": "tool_call", "status": "failed",
            "error": { "content": long }, "detail": { "type": "shell", "command": "x" } });
        let content = limit(failed)["error"]["content"].as_str().unwrap().len();
        assert_eq!(content, MAX_LENGTH);
        let text = json!({ "type": "tool_call", "status": "completed",
            "detail": { "type": "plain_text", "text": long } });
        let text = limit(text)["detail"]["text"].as_str().unwrap().len();
        assert_eq!(text, MAX_LENGTH);
        let said = json!({ "type": "assistant_message", "text": long });
        assert_eq!(limit(said.clone()), said);
    }
}
