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

#[cfg(test)]
mod tests {
    use super::*;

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
