//! Curated agent activity text for the `get_agent_activity` MCP tool and the
//! wait-timeout message, after Node's `curateAgentActivity`
//! (`agent/activity-curator.ts`) and `selectItemsByProjectedLimit`
//! (`agent/timeline-projection.ts`). Items are `AgentTimelineItem` JSON values.
//!
//! The projection here is a faithful copy of `projectTimelineRows` for flat item
//! lists (index = seq, no turn ids), kept separate from `agents::projection`
//! because curation output must stay byte-identical to Node.
#![allow(dead_code)]

use std::collections::HashMap;

use serde_json::{Map, Value};

const MAX_TOOL_INPUT_CHARS: usize = 400;
const MAX_TOOL_SUMMARY_CHARS: usize = 200;

/// `content` of the `get_agent_activity` tool result: count header, blank line,
/// curated text.
pub fn activity_content(items: &[Value], limit: Option<u64>) -> String {
    let selection = select_by_projected_limit(items, limit.unwrap_or(0) as usize);
    let curated = curate(&selection.items);
    let total = selection.total_projected;
    let shown = selection.shown_projected;
    let noun = if total == 1 { "activity" } else { "activities" };
    let header = match limit {
        Some(l) if l != 0 && shown < total => {
            format!("Showing {shown} of {total} {noun} (limited to {l})")
        }
        _ => format!("Showing all {total} {noun}"),
    };
    format!("{header}\n\n{curated}")
}

/// Curated text of the last five projected items (`waitForAgentWithTimeout`).
pub fn recent_activity(items: &[Value]) -> String {
    curate(&select_by_projected_limit(items, 5).items)
}

// ---------------------------------------------------------------------------
// Projection (timeline-projection.ts)

struct Entry {
    item: Value,
    seq_start: usize,
    seq_end: usize,
}

fn kind(item: &Value) -> &str {
    item.get("type").and_then(Value::as_str).unwrap_or("")
}

fn is_undefined(v: Option<&Value>) -> bool {
    v.is_none()
}

fn merge_tool_call_items(existing: &Value, incoming: &Value) -> Value {
    let empty = Map::new();
    let ex = existing.as_object().unwrap_or(&empty);
    let inc = incoming.as_object().unwrap_or(&empty);
    let ex_detail = ex.get("detail");
    let inc_detail = inc.get("detail");
    let dtype = |d: Option<&Value>| {
        d.and_then(|d| d.get("type"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let ex_t = dtype(ex_detail);
    let inc_t = dtype(inc_detail);
    let detail = if ex_t.as_deref() == Some("unknown") && inc_t.as_deref() != Some("unknown") {
        inc_detail
    } else if inc_t.as_deref() == Some("unknown") && ex_t.as_deref() != Some("unknown") {
        ex_detail
    } else {
        inc_detail
    };
    let truthy_obj = |v: Option<&Value>| matches!(v, Some(v) if truthy(v));
    let metadata = if truthy_obj(ex.get("metadata")) || truthy_obj(inc.get("metadata")) {
        let mut m = Map::new();
        for src in [ex.get("metadata"), inc.get("metadata")] {
            if let Some(Value::Object(o)) = src {
                for (k, v) in o {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
        Some(Value::Object(m))
    } else {
        None
    };
    let mut merged = ex.clone();
    for (k, v) in inc {
        merged.insert(k.clone(), v.clone());
    }
    match detail {
        Some(d) => merged.insert("detail".into(), d.clone()),
        None => merged.remove("detail"),
    };
    match metadata {
        Some(m) => merged.insert("metadata".into(), m),
        None => merged.remove("metadata"),
    };
    let status = inc.get("status").and_then(Value::as_str);
    if status == Some("failed") {
        match inc.get("error") {
            Some(e) => merged.insert("error".into(), e.clone()),
            None => merged.remove("error"),
        };
    } else if status == Some("completed") || status == Some("canceled") {
        merged.insert("error".into(), Value::Null);
    }
    Value::Object(merged)
}

fn project(items: &[Value]) -> Vec<Entry> {
    // collapseByIdentity
    let mut collapsed: Vec<Entry> = Vec::new();
    let mut index_by_identity: HashMap<String, usize> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        let entry = Entry {
            item: item.clone(),
            seq_start: i + 1,
            seq_end: i + 1,
        };
        if kind(item) != "tool_call" {
            collapsed.push(entry);
            continue;
        }
        let identity = match item.get("callId") {
            Some(Value::Null) => {
                collapsed.push(entry);
                continue;
            }
            None => "\u{0}undefined".to_string(),
            Some(Value::String(s)) => format!("s:{s}"),
            Some(other) => format!("v:{other}"),
        };
        match index_by_identity.get(&identity).copied() {
            None => {
                index_by_identity.insert(identity, collapsed.len());
                collapsed.push(entry);
            }
            Some(idx) => {
                let existing = &mut collapsed[idx];
                existing.item = merge_tool_call_items(&existing.item, &entry.item);
                existing.seq_end = existing.seq_end.max(entry.seq_end);
            }
        }
    }

    // mergeAssistantChunks
    let mut assistant: Vec<Entry> = Vec::new();
    for entry in collapsed {
        if let Some(prev) = assistant.last_mut() {
            if kind(&prev.item) == "assistant_message"
                && kind(&entry.item) == "assistant_message"
                && prev.seq_end + 1 == entry.seq_start
            {
                let inc_id = entry.item.get("messageId");
                if is_undefined(inc_id) || prev.item.get("messageId") == inc_id {
                    let text = format!(
                        "{}{}",
                        js_text(prev.item.get("text")),
                        js_text(entry.item.get("text"))
                    );
                    let mut m = Map::new();
                    m.insert("type".into(), Value::from("assistant_message"));
                    m.insert("text".into(), Value::from(text));
                    if let Some(id) = prev.item.get("messageId").filter(|v| truthy(v)) {
                        m.insert("messageId".into(), id.clone());
                    }
                    prev.item = Value::Object(m);
                    prev.seq_end = entry.seq_end;
                    continue;
                }
            }
        }
        assistant.push(entry);
    }

    // mergeReasoningChunks
    let mut out: Vec<Entry> = Vec::new();
    for entry in assistant {
        if let Some(prev) = out.last_mut() {
            if kind(&prev.item) == "reasoning"
                && kind(&entry.item) == "reasoning"
                && prev.seq_end + 1 == entry.seq_start
            {
                let text = format!(
                    "{}{}",
                    js_text(prev.item.get("text")),
                    js_text(entry.item.get("text"))
                );
                let mut m = Map::new();
                m.insert("type".into(), Value::from("reasoning"));
                m.insert("text".into(), Value::from(text));
                prev.item = Value::Object(m);
                prev.seq_end = entry.seq_end;
                continue;
            }
        }
        out.push(entry);
    }
    out
}

struct Selection {
    items: Vec<Value>,
    total_projected: usize,
    shown_projected: usize,
}

/// `selectItemsByProjectedLimit` with direction "tail".
fn select_by_projected_limit(items: &[Value], limit: usize) -> Selection {
    let all = project(items);
    let total = all.len();
    if total == 0 {
        return Selection {
            items: Vec::new(),
            total_projected: 0,
            shown_projected: 0,
        };
    }
    let start = if limit == 0 || limit >= total {
        0
    } else {
        total - limit
    };
    let bounds = |entries: &[&Entry]| {
        let min = entries.iter().map(|e| e.seq_start).min();
        let max = entries.iter().map(|e| e.seq_end).max();
        (min, max)
    };
    let mut expanded: Vec<&Entry> = all[start..].iter().collect();
    let (mut min, mut max) = bounds(&expanded);
    for _ in 0..=total {
        let (lo, hi) = (min.unwrap_or(usize::MAX), max.unwrap_or(0));
        let overlapping: Vec<&Entry> = all
            .iter()
            .filter(|e| e.seq_start <= hi && e.seq_end >= lo)
            .collect();
        let next = bounds(&overlapping);
        let same = overlapping.len() == expanded.len() && next == (min, max);
        expanded = overlapping;
        if same {
            break;
        }
        (min, max) = next;
    }
    let selected = match (min, max) {
        (Some(lo), Some(hi)) => items
            .iter()
            .enumerate()
            .filter(|(i, _)| i + 1 >= lo && i + 1 <= hi)
            .map(|(_, v)| v.clone())
            .collect(),
        _ => Vec::new(),
    };
    Selection {
        items: selected,
        total_projected: total,
        shown_projected: expanded.len(),
    }
}

// ---------------------------------------------------------------------------
// Curation (activity-curator.ts)

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// `${value}` for a string-typed field.
fn js_text(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) => "null".into(),
        Some(other) => other.to_string(),
    }
}

fn is_js_ws(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_ws)
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn utf16_slice(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

fn append_text(buffer: &mut String, text: &str) {
    let normalized = js_trim(text);
    if normalized.is_empty() {
        return;
    }
    if buffer.is_empty() {
        *buffer = normalized.to_string();
    } else {
        buffer.push('\n');
        buffer.push_str(normalized);
    }
}

/// `ActivityCuratorOptions`: the fork-context curation differs from the default.
#[derive(Clone, Copy, Default)]
struct Opts {
    label_assistant: bool,
    /// `includeKinds`; None takes every kind.
    kinds: Option<&'static [&'static str]>,
    /// `includeExternalToolInput` turned off.
    no_external_input: bool,
}

fn flush(entries: &mut Vec<String>, message: &mut String, thought: &mut String, opts: Opts) {
    let m = js_trim(message);
    if !m.is_empty() {
        entries.push(if opts.label_assistant {
            format!("[Assistant] {m}")
        } else {
            m.to_string()
        });
    }
    let t = js_trim(thought);
    if !t.is_empty() {
        entries.push(format!("[Thought] {t}"));
    }
    message.clear();
    thought.clear();
}

fn format_tool_input_json(input: Option<&Value>) -> Option<String> {
    let encoded = serde_json::to_string(input?).ok()?;
    if utf16_len(&encoded) <= MAX_TOOL_INPUT_CHARS {
        Some(encoded)
    } else {
        Some(format!(
            "{}...",
            utf16_slice(&encoded, MAX_TOOL_INPUT_CHARS)
        ))
    }
}

fn format_tool_summary(summary: Option<&str>) -> Option<String> {
    let summary = summary?;
    let mut collapsed = String::new();
    let mut in_ws = false;
    for c in summary.chars() {
        if is_js_ws(c) {
            if !in_ws {
                collapsed.push(' ');
            }
            in_ws = true;
        } else {
            collapsed.push(c);
            in_ws = false;
        }
    }
    let normalized = js_trim(&collapsed);
    if normalized.is_empty() {
        return None;
    }
    if utf16_len(normalized) <= MAX_TOOL_SUMMARY_CHARS {
        Some(normalized.to_string())
    } else {
        Some(format!(
            "{}...",
            utf16_slice(normalized, MAX_TOOL_SUMMARY_CHARS - 3)
        ))
    }
}

fn read_string(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

// tool-name-normalization.ts

fn normalize_tool_name(name: &str) -> String {
    js_trim(name).to_lowercase()
}

fn is_speak_tool_name(name: &str) -> bool {
    let normalized = normalize_tool_name(name);
    let last = normalized
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|t| !t.is_empty())
        .last();
    last == Some("speak")
}

fn is_likely_namespaced_tool_name(name: &str) -> bool {
    let normalized = normalize_tool_name(name);
    if normalized.contains(['.', ':', '/']) {
        return true;
    }
    if !normalized.contains("__") {
        return false;
    }
    let segments: Vec<&str> = normalized.split("__").filter(|s| !s.is_empty()).collect();
    segments.len() >= 3 || (segments.len() == 2 && segments[1].contains('_'))
}

fn is_likely_external_tool_name(name: &str) -> bool {
    let normalized = normalize_tool_name(name);
    if normalized.is_empty() {
        return false;
    }
    is_speak_tool_name(&normalized) || is_likely_namespaced_tool_name(&normalized)
}

fn is_frogg_prefix(segment: &str) -> bool {
    segment == "frogg" || segment.starts_with("frogg_")
}

/// `isFroggToolName` + `getFroggToolLeafName`: `Some(leaf)` for frogg tools.
fn frogg_tool_leaf(name: &str) -> Option<String> {
    let normalized = normalize_tool_name(name);
    if is_speak_tool_name(&normalized) {
        return None;
    }
    if normalized.contains("__") {
        let segments: Vec<&str> = normalized.split("__").filter(|s| !s.is_empty()).collect();
        if segments.len() >= 3 && segments[0] == "mcp" && is_frogg_prefix(segments[1]) {
            return Some(segments[2..].join("__"));
        }
        return None;
    }
    if normalized.contains('.') {
        let parts: Vec<&str> = normalized.split('.').collect();
        if is_frogg_prefix(parts[0]) {
            return Some(parts[1..].join("."));
        }
    }
    None
}

fn humanize_tool_name(name: &str) -> String {
    let trimmed = js_trim(name);
    if trimmed.is_empty() {
        return name.to_string();
    }
    if let Some(leaf) = frogg_tool_leaf(trimmed) {
        if !leaf.is_empty() {
            return humanize_tool_name(&leaf);
        }
    }
    if trimmed.contains([':', '.', '/']) || trimmed.contains("__") {
        return trimmed.to_string();
    }
    let joined = trimmed
        .split(['.', '_', '-', ' '])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let mut chars = joined.chars();
    match chars.next() {
        Some(first) if !matches!(first, '\n' | '\r' | '\u{2028}' | '\u{2029}') => {
            format!("{}{}", first.to_uppercase(), chars.as_str())
        }
        _ => joined,
    }
}

// tool-call-display.ts (cwd is never passed by the curator)

fn tool_display(item: &Value) -> (String, Option<String>) {
    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
    let detail = item.get("detail");
    let dtype = detail
        .and_then(|d| d.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let field = |k: &str| detail.and_then(|d| d.get(k));
    let str_field = |k: &str| field(k).and_then(Value::as_str).map(str::to_owned);
    let (canon_name, canon_summary): (Option<String>, Option<String>) = match dtype {
        "shell" => (Some("Shell".into()), str_field("command")),
        "read" => (Some("Read".into()), str_field("filePath")),
        "edit" => (Some("Edit".into()), str_field("filePath")),
        "write" => (Some("Write".into()), str_field("filePath")),
        "search" => (Some("Search".into()), str_field("query")),
        "fetch" => (Some("Fetch".into()), str_field("url")),
        "worktree_setup" => (Some("Worktree setup".into()), str_field("branchName")),
        "sub_agent" => (
            Some(read_string(field("subAgentType")).unwrap_or_else(|| "Task".into())),
            read_string(field("description")),
        ),
        "plain_text" => (None, str_field("label")),
        "plan" => (Some("Plan".into()), None),
        _ => (None, None),
    };
    let lower = normalize_tool_name(name);
    let (over_name, over_summary): (Option<String>, Option<String>) =
        if dtype == "unknown" && lower == "task" {
            let meta = item.get("metadata").filter(|m| m.is_object());
            (
                Some("Task".into()),
                read_string(meta.and_then(|m| m.get("subAgentActivity"))),
            )
        } else if dtype == "unknown" && lower == "thinking" {
            (Some("Thinking".into()), None)
        } else if lower == "terminal" {
            let summary = if dtype == "plain_text" {
                read_string(field("label"))
            } else {
                None
            };
            (Some("Terminal".into()), summary)
        } else {
            (None, None)
        };
    let display_name = over_name
        .or(canon_name)
        .unwrap_or_else(|| humanize_tool_name(name));
    let summary = over_summary.or(canon_summary).filter(|s| !s.is_empty());
    (display_name, summary)
}

fn format_tool_call_entry(item: &Value, opts: Opts) -> String {
    let detail = item.get("detail");
    let is_unknown = detail.and_then(|d| d.get("type")).and_then(Value::as_str) == Some("unknown");
    let null = Value::Null;
    let input = if is_unknown {
        detail.and_then(|d| d.get("input"))
    } else {
        Some(&null)
    };
    let input_json = format_tool_input_json(input);
    let (display_name, summary) = tool_display(item);
    let summary = format_tool_summary(summary.as_deref());
    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
    if let (true, Some(json)) = (
        !opts.no_external_input && is_likely_external_tool_name(name),
        input_json,
    ) {
        return format!("[{display_name}] {json}");
    }
    match summary {
        Some(s) => format!("[{display_name}] {s}"),
        None => format!("[{display_name}]"),
    }
}

/// `curateAgentActivity(timeline)` with default options.
fn curate(timeline: &[Value]) -> String {
    let projected: Vec<Value> = project(timeline).into_iter().map(|e| e.item).collect();
    let entries = curate_projected(&projected, Opts::default());
    if entries.is_empty() {
        "No activity to display.".into()
    } else {
        entries.join("\n")
    }
}

/// The body of `buildAgentForkContextAttachment`: already projected items, user and assistant
/// messages and tool calls only, assistant text labelled, no external tool input.
pub fn fork_context_body(projected: &[Value]) -> String {
    let entries = curate_projected(
        projected,
        Opts {
            label_assistant: true,
            kinds: Some(&["user_message", "assistant_message", "tool_call"]),
            no_external_input: true,
        },
    );
    if entries.is_empty() {
        "No chat history to display.".into()
    } else {
        entries.join("\n")
    }
}

/// `curateProjectedActivityEntries`.
fn curate_projected(projected: &[Value], opts: Opts) -> Vec<String> {
    let mut entries: Vec<String> = Vec::new();
    let mut message = String::new();
    let mut thought = String::new();
    for item in projected {
        if opts.kinds.is_some_and(|k| !k.contains(&kind(item))) {
            continue;
        }
        match kind(item) {
            "user_message" => {
                flush(&mut entries, &mut message, &mut thought, opts);
                entries.push(format!("[User] {}", js_trim(&js_text(item.get("text")))));
            }
            "assistant_message" => append_text(&mut message, &js_text(item.get("text"))),
            "reasoning" => append_text(&mut thought, &js_text(item.get("text"))),
            "tool_call" => {
                flush(&mut entries, &mut message, &mut thought, opts);
                entries.push(format_tool_call_entry(item, opts));
                let detail = item.get("detail");
                if detail.and_then(|d| d.get("type")).and_then(Value::as_str) == Some("sub_agent") {
                    let log = js_text(detail.and_then(|d| d.get("log")));
                    let log = js_trim(&log);
                    if !log.is_empty() {
                        entries.push(log.to_string());
                    }
                }
            }
            "todo" => {
                flush(&mut entries, &mut message, &mut thought, opts);
                entries.push("[Tasks]".into());
                for todo in item
                    .get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let done = todo.get("completed").is_some_and(truthy);
                    let checkbox = if done { "[x]" } else { "[ ]" };
                    entries.push(format!("- {checkbox} {}", js_text(todo.get("text"))));
                }
            }
            "error" => {
                flush(&mut entries, &mut message, &mut thought, opts);
                entries.push(format!("[Error] {}", js_text(item.get("message"))));
            }
            "compaction" => {
                flush(&mut entries, &mut message, &mut thought, opts);
                let summary = item
                    .get("cleanCut")
                    .and_then(|c| c.get("summary"))
                    .and_then(Value::as_str)
                    .map(js_trim)
                    .filter(|s| !s.is_empty());
                entries.push(match summary {
                    Some(s) => format!("[Clean cut: summary of the earlier conversation]\n{s}"),
                    None => "[Compacted]".into(),
                });
            }
            _ => {}
        }
    }
    flush(&mut entries, &mut message, &mut thought, opts);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tl() -> Vec<Value> {
        serde_json::from_str("[{\"type\":\"user_message\",\"text\":\"  please fix the bug  \"},{\"type\":\"reasoning\",\"text\":\"Thinking \"},{\"type\":\"reasoning\",\"text\":\"harder\"},{\"type\":\"assistant_message\",\"text\":\"Sure, \",\"messageId\":\"m1\"},{\"type\":\"assistant_message\",\"text\":\"on it.\"},{\"type\":\"assistant_message\",\"text\":\"Other msg\",\"messageId\":\"m2\"},{\"type\":\"tool_call\",\"callId\":\"c1\",\"name\":\"Bash\",\"status\":\"running\",\"error\":null,\"detail\":{\"type\":\"unknown\",\"input\":null}},{\"type\":\"tool_call\",\"callId\":\"c2\",\"name\":\"mcp__github__create_issue\",\"status\":\"running\",\"error\":null,\"detail\":{\"type\":\"unknown\",\"input\":{\"title\":\"t\",\"body\":\"yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy\"}}},{\"type\":\"tool_call\",\"callId\":\"c1\",\"name\":\"Bash\",\"status\":\"completed\",\"error\":null,\"detail\":{\"type\":\"shell\",\"command\":\"npm   test\\n --run\"}},{\"type\":\"tool_call\",\"callId\":\"c3\",\"name\":\"read_file\",\"status\":\"failed\",\"error\":\"boom\",\"detail\":{\"type\":\"read\",\"filePath\":\"/a/b.ts\"}},{\"type\":\"tool_call\",\"callId\":\"c4\",\"name\":\"Task\",\"status\":\"completed\",\"error\":null,\"detail\":{\"type\":\"unknown\",\"input\":{}},\"metadata\":{\"subAgentActivity\":\"Exploring\"}},{\"type\":\"tool_call\",\"callId\":\"c5\",\"name\":\"mcp__frogg__create_agent\",\"status\":\"completed\",\"error\":null,\"detail\":{\"type\":\"plain_text\",\"label\":\"x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x \\n\\t end\"}},{\"type\":\"tool_call\",\"callId\":\"c6\",\"name\":\"do-some_thing\",\"status\":\"completed\",\"error\":null,\"detail\":{\"type\":\"unknown\"}},{\"type\":\"tool_call\",\"callId\":\"c7\",\"name\":\"agent\",\"status\":\"completed\",\"error\":null,\"detail\":{\"type\":\"sub_agent\",\"subAgentType\":\"Explore\",\"description\":\"look\",\"log\":\"  line1\\nline2 \"}},{\"type\":\"tool_call\",\"callId\":\"c8\",\"name\":\"speak\",\"status\":\"completed\",\"error\":null,\"detail\":{\"type\":\"fetch\",\"url\":\"http://x\"}},{\"type\":\"todo\",\"items\":[{\"text\":\"one\",\"completed\":true},{\"text\":\"two\",\"completed\":false}]},{\"type\":\"error\",\"message\":\"Something broke\"},{\"type\":\"compaction\",\"status\":\"completed\",\"cleanCut\":{\"summary\":\"  earlier stuff \"}},{\"type\":\"compaction\",\"status\":\"completed\"},{\"type\":\"assistant_message\",\"text\":\"final\"},{\"type\":\"reasoning\",\"text\":\"tail thought\"}]").unwrap()
    }

    #[test]
    fn content_full() {
        assert_eq!(activity_content(&tl(), None), "Showing all 18 activities\n\n[User] please fix the bug\nSure, on it.\nOther msg\n[Thought] Thinking harder\n[Shell] npm test --run\n[mcp__github__create_issue] {\"title\":\"t\",\"body\":\"yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy...\n[Read] /a/b.ts\n[Task] Exploring\n[Create agent] null\n[Do some thing]\n[Explore] look\nline1\nline2\n[Fetch] null\n[Tasks]\n- [x] one\n- [ ] two\n[Error] Something broke\n[Clean cut: summary of the earlier conversation]\nearlier stuff\n[Compacted]\nfinal\n[Thought] tail thought");
    }

    #[test]
    fn content_limit0() {
        assert_eq!(activity_content(&tl(), Some(0)), "Showing all 18 activities\n\n[User] please fix the bug\nSure, on it.\nOther msg\n[Thought] Thinking harder\n[Shell] npm test --run\n[mcp__github__create_issue] {\"title\":\"t\",\"body\":\"yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy...\n[Read] /a/b.ts\n[Task] Exploring\n[Create agent] null\n[Do some thing]\n[Explore] look\nline1\nline2\n[Fetch] null\n[Tasks]\n- [x] one\n- [ ] two\n[Error] Something broke\n[Clean cut: summary of the earlier conversation]\nearlier stuff\n[Compacted]\nfinal\n[Thought] tail thought");
    }

    #[test]
    fn content_limit3() {
        assert_eq!(activity_content(&tl(), Some(3)), "Showing 3 of 18 activities (limited to 3)\n\n[Compacted]\nfinal\n[Thought] tail thought");
    }

    #[test]
    fn content_limit1() {
        assert_eq!(
            activity_content(&tl(), Some(1)),
            "Showing 1 of 18 activities (limited to 1)\n\n[Thought] tail thought"
        );
    }

    #[test]
    fn content_limit_big() {
        assert_eq!(activity_content(&tl(), Some(100)), "Showing all 18 activities\n\n[User] please fix the bug\nSure, on it.\nOther msg\n[Thought] Thinking harder\n[Shell] npm test --run\n[mcp__github__create_issue] {\"title\":\"t\",\"body\":\"yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy...\n[Read] /a/b.ts\n[Task] Exploring\n[Create agent] null\n[Do some thing]\n[Explore] look\nline1\nline2\n[Fetch] null\n[Tasks]\n- [x] one\n- [ ] two\n[Error] Something broke\n[Clean cut: summary of the earlier conversation]\nearlier stuff\n[Compacted]\nfinal\n[Thought] tail thought");
    }

    #[test]
    fn content_empty() {
        assert_eq!(
            activity_content(&serde_json::from_str::<Vec<Value>>("[]").unwrap(), None),
            "Showing all 0 activities\n\nNo activity to display."
        );
    }

    #[test]
    fn content_one() {
        assert_eq!(
            activity_content(
                &serde_json::from_str::<Vec<Value>>(
                    "[{\"type\":\"user_message\",\"text\":\"hi\"}]"
                )
                .unwrap(),
                Some(1)
            ),
            "Showing all 1 activity\n\n[User] hi"
        );
    }

    #[test]
    fn content_empty_limit() {
        assert_eq!(
            activity_content(&serde_json::from_str::<Vec<Value>>("[]").unwrap(), Some(4)),
            "Showing all 0 activities\n\nNo activity to display."
        );
    }

    #[test]
    fn content_lifecycle_split() {
        assert_eq!(activity_content(&serde_json::from_str::<Vec<Value>>("[{\"type\":\"tool_call\",\"callId\":\"c1\",\"name\":\"Bash\",\"status\":\"running\",\"error\":null,\"detail\":{\"type\":\"unknown\",\"input\":null}},{\"type\":\"tool_call\",\"callId\":\"c2\",\"name\":\"mcp__github__create_issue\",\"status\":\"running\",\"error\":null,\"detail\":{\"type\":\"unknown\",\"input\":{\"title\":\"t\",\"body\":\"yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy\"}}},{\"type\":\"user_message\",\"text\":\"  please fix the bug  \"},{\"type\":\"tool_call\",\"callId\":\"c1\",\"name\":\"Bash\",\"status\":\"completed\",\"error\":null,\"detail\":{\"type\":\"shell\",\"command\":\"npm   test\\n --run\"}}]").unwrap(), Some(1)), "Showing all 3 activities\n\n[Shell] npm test --run\n[mcp__github__create_issue] {\"title\":\"t\",\"body\":\"yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy...\n[User] please fix the bug");
    }

    #[test]
    fn recent_tl() {
        assert_eq!(recent_activity(&tl()), "[Error] Something broke\n[Clean cut: summary of the earlier conversation]\nearlier stuff\n[Compacted]\nfinal\n[Thought] tail thought");
        assert_eq!(recent_activity(&[]), "No activity to display.");
        let _ = json!(null);
    }
}
