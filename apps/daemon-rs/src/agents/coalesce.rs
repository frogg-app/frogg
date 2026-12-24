//! Merges a turn's streamed text into one event per window, as Node's `AgentStreamCoalescer`
//! does: providers stream a few characters at a time, and each event costs a timeline row, a
//! frame per connection and a render in every client.
use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

/// `AGENT_STREAM_COALESCE_DEFAULT_WINDOW_MS`.
pub const WINDOW: Duration = Duration::from_millis(60);

/// Text waiting for its window to end. Only one stream (kind and message id) waits at a time:
/// the caller takes it out before it applies anything else, so the order never changes.
#[derive(Default)]
pub struct TextCoalescer {
    pending: Option<Value>,
    due: Option<Instant>,
    last_flush: Option<Instant>,
}

impl TextCoalescer {
    /// When `take` must be called, while text waits.
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// Adds an event and returns those to apply now, in order.
    pub fn push(&mut self, event: Value, now: Instant) -> Vec<Value> {
        if !is_text(&event) {
            return self.take(now).into_iter().chain([event]).collect();
        }
        let mut ready = Vec::new();
        match &mut self.pending {
            Some(pending) if same_stream(pending, &event) => append(pending, &event),
            _ => {
                ready.extend(self.pending.take());
                self.pending = Some(event);
            }
        }
        if self.due.is_none() {
            // The first text after a quiet window goes out at once.
            if self.last_flush.is_none_or(|at| now - at >= WINDOW) {
                ready.extend(self.take(now));
            } else {
                self.due = Some(now + WINDOW);
            }
        }
        ready
    }

    /// The waiting text, if any.
    pub fn take(&mut self, now: Instant) -> Option<Value> {
        self.due = None;
        let pending = self.pending.take()?;
        self.last_flush = Some(now);
        Some(pending)
    }
}

fn is_text(event: &Value) -> bool {
    event["type"] == "timeline"
        && matches!(
            event["item"]["type"].as_str(),
            Some("assistant_message" | "reasoning")
        )
        && event["item"]["text"].is_string()
}

/// Everything but the text is equal: same kind, message id and provider.
fn same_stream(a: &Value, b: &Value) -> bool {
    let equal = |a: &Value, b: &Value, except: &str| match (a.as_object(), b.as_object()) {
        (Some(a), Some(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| k == except || b.get(k).is_some_and(|w| w == v))
        }
        _ => false,
    };
    equal(a, b, "item") && equal(&a["item"], &b["item"], "text")
}

fn append(pending: &mut Value, event: &Value) {
    if let (Some(Value::String(text)), Some(more)) = (
        pending.pointer_mut("/item/text"),
        event["item"]["text"].as_str(),
    ) {
        text.push_str(more);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(id: &str, t: &str) -> Value {
        json!({ "type": "timeline", "provider": "p",
                "item": { "type": "assistant_message", "messageId": id, "text": t } })
    }

    #[test]
    fn first_text_is_immediate_and_a_burst_is_one_event() {
        let (mut c, t0) = (TextCoalescer::default(), Instant::now());
        assert_eq!(c.push(text("m", "a"), t0), vec![text("m", "a")]);
        let t1 = t0 + Duration::from_millis(5);
        assert!(c.push(text("m", "b"), t1).is_empty());
        assert!(c
            .push(text("m", "c"), t1 + Duration::from_millis(5))
            .is_empty());
        // The window runs from the first waiting text; later text does not push it back.
        assert_eq!(c.due(), Some(t1 + WINDOW));
        assert_eq!(c.take(t1 + WINDOW), Some(text("m", "bc")));
        assert_eq!((c.due(), c.take(t1 + WINDOW)), (None, None));
    }

    #[test]
    fn other_events_and_other_messages_keep_their_order() {
        let (mut c, now) = (TextCoalescer::default(), Instant::now());
        c.push(text("m", "a"), now);
        c.push(text("m", "b"), now);
        let tool = json!({ "type": "timeline", "item": { "type": "tool_call", "callId": "t" } });
        assert_eq!(c.push(tool.clone(), now), vec![text("m", "b"), tool]);
        assert!(c.push(text("m", "c"), now).is_empty());
        assert_eq!(c.push(text("n", "d"), now), vec![text("m", "c")]);
        assert!(c.due().is_some());
        let done = json!({ "type": "turn_completed" });
        assert_eq!(c.push(done.clone(), now), vec![text("n", "d"), done]);
        assert_eq!(c.due(), None);
    }
}
