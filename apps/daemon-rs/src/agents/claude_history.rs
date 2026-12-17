//! Claude Code's on-disk session reader (`claude/agent.ts` history replay,
//! `claude/project-dir.ts`): a session's JSONL under
//! `$CLAUDE_CONFIG_DIR/projects/<encoded cwd>/<sessionId>.jsonl` as timeline items.

use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// `claudeProjectDirSync`.
#[allow(dead_code)] // For the Claude provider's by-cwd lookup.
pub fn project_dir(config_dir: &Path, cwd: &str) -> PathBuf {
    let canonical = std::fs::canonicalize(cwd)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| cwd.to_string());
    config_dir.join("projects").join(encode(&canonical))
}

/// `resolveConfigDir`: `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn config_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".claude"))
}

const PROJECT_DIR_LENGTH_CAP: usize = 200;

fn encode(input: &str) -> String {
    let replaced: String = input
        .encode_utf16()
        .map(|u| {
            let c = char::from_u32(u32::from(u)).unwrap_or('-');
            if c.is_ascii_alphanumeric() {
                c
            } else {
                '-'
            }
        })
        .collect();
    if replaced.len() <= PROJECT_DIR_LENGTH_CAP {
        return replaced;
    }
    format!(
        "{}-{}",
        &replaced[..PROJECT_DIR_LENGTH_CAP],
        hash_suffix(input)
    )
}

fn hash_suffix(input: &str) -> String {
    let mut hash: i32 = 0;
    for u in input.encode_utf16() {
        hash = (hash << 5).wrapping_sub(hash).wrapping_add(i32::from(u));
    }
    let mut n = i64::from(hash).unsigned_abs();
    if n == 0 {
        return "0".into();
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while n > 0 {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

/// The session's timeline items, or None when there is no transcript on disk.
#[allow(dead_code)] // For the Claude provider's by-cwd lookup.
pub fn read(config_dir: &Path, cwd: &str, session_id: &str) -> Option<Vec<Value>> {
    let path = project_dir(config_dir, cwd).join(format!("{session_id}.jsonl"));
    let text = std::fs::read_to_string(path).ok()?;
    Some(convert(&text))
}

/// JSONL text to timeline items (`parseClaudeHistoryRecords` + `convertClaudeHistoryEntry`).
///
/// Main-thread replay only: sidechain (`isSidechain: true`) records are skipped. Tool state
/// (`toolUseCache`) carries across entries so a `tool_result` resolves its earlier `tool_use`.
pub fn convert(text: &str) -> Vec<Value> {
    let mut converter = Converter::default();
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter(Value::is_object)
        .filter(|e| !truthy(e.get("isSidechain")))
        .flat_map(|e| converter.convert_entry(&e))
        .collect()
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static regex"))
}

const INTERRUPT_TOOL_USE_PLACEHOLDER: &str = "[Request interrupted by user for tool use]";
const NO_RESPONSE_REQUESTED_PLACEHOLDER: &str = "No response requested.";

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn non_empty(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn trimmed_non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

// ---- transcript noise -------------------------------------------------------------------------

fn is_noise_text(value: &str) -> bool {
    static AVAIL: OnceLock<Regex> = OnceLock::new();
    static INTERRUPT: OnceLock<Regex> = OnceLock::new();
    static STDOUT: OnceLock<Regex> = OnceLock::new();
    let Some(n) = trimmed_non_empty(value) else {
        return false;
    };
    re(
        &AVAIL,
        r"^(?:<system-reminder>\s*)?(?:The following (?:deferred )?tools (?:just became available|are now available|are no longer available)|The following MCP servers (?:have disconnected|require authentication)|\d+ deferred tools are available again)",
    )
    .is_match(&n)
        || re(&INTERRUPT, r"^\[Request interrupted by user(?:[^\]]*)\]$").is_match(&n)
        || n == NO_RESPONSE_REQUESTED_PLACEHOLDER
        || re(
            &STDOUT,
            r"^\s*<local-command-stdout>[\s\S]*</local-command-stdout>\s*$",
        )
        .is_match(&n)
}

fn collect_text_parts(content: &Value) -> Vec<String> {
    match content {
        Value::String(s) => trimmed_non_empty(s).into_iter().collect(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.is_object())
            .filter_map(|b| {
                str_field(b, "text")
                    .and_then(trimmed_non_empty)
                    .or_else(|| str_field(b, "input").and_then(trimmed_non_empty))
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn is_noise_content(content: &Value) -> bool {
    let parts = collect_text_parts(content);
    !parts.is_empty() && parts.iter().all(|p| is_noise_text(p))
}

fn command_prompt_name(text: &str) -> Option<String> {
    static NAME: OnceLock<Regex> = OnceLock::new();
    static MESSAGE: OnceLock<Regex> = OnceLock::new();
    let slash = |s: &str| {
        if s.starts_with('/') {
            s.to_string()
        } else {
            format!("/{s}")
        }
    };
    if let Some(name) = re(&NAME, r"<command-name>([\s\S]*?)</command-name>")
        .captures(text)
        .and_then(|c| trimmed_non_empty(&c[1]))
    {
        return Some(slash(&name));
    }
    re(&MESSAGE, r"<command-message>([\s\S]*?)</command-message>")
        .captures(text)
        .and_then(|c| trimmed_non_empty(&c[1]))
        .map(|m| slash(&m))
}

/// `normalizeClaudeUserPromptText`: slash-command transcripts become `/name args`.
fn normalize_user_prompt(text: &str) -> Option<String> {
    static MESSAGE: OnceLock<Regex> = OnceLock::new();
    static ARGS: OnceLock<Regex> = OnceLock::new();
    let n = text.trim();
    if !re(&MESSAGE, r"<command-message>([\s\S]*?)</command-message>").is_match(n) {
        return (!n.is_empty()).then(|| n.to_string());
    }
    let command = command_prompt_name(n)?;
    match re(&ARGS, r"<command-args>([\s\S]*?)</command-args>")
        .captures(n)
        .and_then(|c| trimmed_non_empty(&c[1]))
    {
        Some(args) => Some(format!("{command} {args}")),
        None => Some(command),
    }
}

/// `extractUserMessageText`.
fn extract_user_message_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => {
            let n = s.trim();
            if n.is_empty() || is_noise_text(n) {
                return None;
            }
            normalize_user_prompt(n)
        }
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for block in blocks.iter().filter(|b| b.is_object()) {
                let source = match str_field(block, "text").filter(|t| !t.trim().is_empty()) {
                    Some(t) => Some(t),
                    None => str_field(block, "input").filter(|t| !t.trim().is_empty()),
                };
                if let Some(t) = source {
                    let t = t.trim();
                    if !is_noise_text(t) {
                        parts.extend(normalize_user_prompt(t));
                    }
                }
            }
            let combined = parts.join("\n\n");
            trimmed_non_empty(&combined)
        }
        _ => None,
    }
}

// ---- entry classification ---------------------------------------------------------------------

fn content_blocks(entry: &Value) -> Option<&Vec<Value>> {
    entry.pointer("/message/content").and_then(Value::as_array)
}

fn is_tool_result_user_entry(entry: &Value) -> bool {
    content_blocks(entry).is_some_and(|blocks| {
        blocks
            .iter()
            .any(|b| str_field(b, "type") == Some("tool_result"))
    })
}

/// `isSyntheticHistoryUserEntry`.
fn is_synthetic_history_user_entry(entry: &Value) -> bool {
    let synthetic = entry.get("isSynthetic") == Some(&Value::Bool(true))
        || entry.get("isMeta") == Some(&Value::Bool(true))
        || truthy(entry.get("toolUseResult"));
    synthetic && !is_tool_result_user_entry(entry)
}

fn is_content_chunk(v: &Value) -> bool {
    v.get("type").is_some_and(Value::is_string)
}

fn has_tool_like_block(block: &Value) -> bool {
    str_field(block, "type").is_some_and(|t| t.to_lowercase().contains("tool"))
}

fn compaction_item(entry: &Value) -> Value {
    let metadata = ["compact_metadata", "compactMetadata", "compactionMetadata"]
        .iter()
        .find_map(|k| entry.get(*k).filter(|v| v.is_object()));
    let trigger = metadata.and_then(|m| str_field(m, "trigger"));
    let pre_tokens = metadata.and_then(|m| {
        let raw = m.get("preTokens").filter(|v| !v.is_null());
        raw.or_else(|| m.get("pre_tokens"))
            .filter(|v| v.is_number())
            .cloned()
    });
    let mut item = json!({
        "type": "compaction",
        "status": "completed",
        "trigger": if trigger == Some("manual") { "manual" } else { "auto" },
    });
    if let Some(p) = pre_tokens {
        item["preTokens"] = p;
    }
    item
}

// ---- task notifications (`task-notification-tool-call.ts`) ------------------------------------

const TASK_NOTIFICATION_MARKER: &str = "<task-notification>";

#[derive(Default)]
struct TaskNotification {
    message_id: Option<String>,
    task_id: Option<String>,
    status: Option<String>,
    summary: Option<String>,
    output_file: Option<String>,
    raw_text: Option<String>,
}

fn tag_value(text: &str, tag: &str) -> Option<String> {
    let pattern = format!(r"(?i)<{t}>\s*([\s\S]*?)\s*</{t}>", t = regex::escape(tag));
    Regex::new(&pattern)
        .ok()?
        .captures(text)
        .and_then(|c| trimmed_non_empty(&c[1]))
}

fn trimmed_field(v: &Value, key: &str) -> Option<String> {
    str_field(v, key).and_then(trimmed_non_empty)
}

fn task_notification_from_user_content(
    content: &Value,
    message_id: Option<&str>,
) -> Option<TaskNotification> {
    let parts: Vec<String> = match content {
        Value::String(s) => trimmed_non_empty(s).into_iter().collect(),
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for b in blocks {
                let obj = b.as_object()?;
                for key in ["text", "input"] {
                    match obj.get(key) {
                        None => {}
                        Some(Value::String(s)) => parts.extend(trimmed_non_empty(s)),
                        Some(_) => return None,
                    }
                }
            }
            parts
        }
        _ => return None,
    };
    if parts.is_empty() {
        return None;
    }
    let raw = parts.join("\n\n");
    if !raw.contains(TASK_NOTIFICATION_MARKER) {
        return None;
    }
    Some(TaskNotification {
        message_id: message_id.and_then(trimmed_non_empty),
        task_id: tag_value(&raw, "task-id"),
        status: tag_value(&raw, "status"),
        summary: tag_value(&raw, "summary"),
        output_file: tag_value(&raw, "output-file").or_else(|| tag_value(&raw, "output_file")),
        raw_text: Some(raw),
    })
}

fn task_notification_from_system_record(entry: &Value) -> Option<TaskNotification> {
    const STRING_FIELDS: [&str; 10] = [
        "type",
        "subtype",
        "uuid",
        "message_id",
        "task_id",
        "tool_use_id",
        "status",
        "summary",
        "output_file",
        "content",
    ];
    if STRING_FIELDS
        .iter()
        .any(|k| entry.get(*k).is_some_and(|v| !v.is_string()))
        || entry.get("message").is_some_and(|m| !m.is_object())
    {
        return None;
    }
    let kind = str_field(entry, "type");
    let is_system =
        kind == Some("system") && str_field(entry, "subtype") == Some("task_notification");
    let is_queue = kind == Some("queue-operation");
    if !is_system && !is_queue {
        return None;
    }
    let raw = trimmed_field(entry, "content");
    if is_queue
        && !raw
            .as_deref()
            .is_some_and(|r| r.contains(TASK_NOTIFICATION_MARKER))
    {
        return None;
    }
    let from_raw = |tag: &str| raw.as_deref().and_then(|r| tag_value(r, tag));
    Some(TaskNotification {
        message_id: trimmed_field(entry, "uuid").or_else(|| trimmed_field(entry, "message_id")),
        task_id: trimmed_field(entry, "task_id").or_else(|| from_raw("task-id")),
        status: trimmed_field(entry, "status").or_else(|| from_raw("status")),
        summary: trimmed_field(entry, "summary").or_else(|| from_raw("summary")),
        output_file: trimmed_field(entry, "output_file")
            .or_else(|| from_raw("output-file"))
            .or_else(|| from_raw("output_file")),
        raw_text: raw.clone(),
    })
}

fn call_id_segment(segment: &str) -> Option<String> {
    static UNSAFE: OnceLock<Regex> = OnceLock::new();
    let n = re(&UNSAFE, r"[^a-zA-Z0-9._:-]+").replace_all(segment.trim(), "_");
    (!n.is_empty()).then(|| n.into_owned())
}

fn task_notification_tool_call(n: TaskNotification) -> Value {
    let call_id = if let Some(seg) = n.message_id.as_deref().and_then(call_id_segment) {
        format!("task_notification_{seg}")
    } else if let Some(seg) = n.task_id.as_deref().and_then(call_id_segment) {
        format!("task_notification_{seg}")
    } else {
        let seed = [&n.status, &n.summary, &n.output_file, &n.raw_text]
            .iter()
            .filter_map(|v| v.as_deref())
            .collect::<Vec<_>>()
            .join("|");
        let seed = if seed.is_empty() {
            "task_notification".to_string()
        } else {
            seed
        };
        format!("task_notification_{}", &sha1_hex(seed.as_bytes())[..12])
    };
    let label = match (&n.summary, &n.status) {
        (Some(s), _) => s.clone(),
        (None, Some(st)) => format!("Background task {}", st.to_lowercase()),
        _ => "Background task notification".to_string(),
    };
    let mut detail = json!({ "type": "plain_text", "label": label, "icon": "wrench" });
    if let Some(text) = n.raw_text.as_ref().or(n.summary.as_ref()) {
        detail["text"] = json!(text);
    }
    let mut metadata = json!({ "synthetic": true, "source": "claude_task_notification" });
    if let Some(t) = &n.task_id {
        metadata["taskId"] = json!(t);
    }
    if let Some(s) = &n.status {
        metadata["status"] = json!(s);
    }
    if let Some(o) = &n.output_file {
        metadata["outputFile"] = json!(o);
    }
    let normalized = n.status.as_deref().map(str::to_lowercase);
    let (status, error) = match normalized.as_deref() {
        Some("failed" | "error") => (
            "failed",
            json!({ "message": n.summary.clone().unwrap_or_else(|| "Background task failed".into()) }),
        ),
        Some("canceled" | "cancelled") => ("canceled", Value::Null),
        _ => ("completed", Value::Null),
    };
    json!({
        "type": "tool_call",
        "callId": call_id,
        "name": "task_notification",
        "detail": detail,
        "metadata": metadata,
        "status": status,
        "error": error,
    })
}

/// Minimal SHA-1 for the task-notification call id fallback (`createHash("sha1")`).
fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

// ---- conversion -------------------------------------------------------------------------------

struct ToolUseEntry {
    name: String,
    server: String,
    input: Option<Value>,
    started: bool,
}

#[derive(Default)]
struct Converter {
    tool_uses: HashMap<String, ToolUseEntry>,
}

impl Converter {
    /// `convertClaudeHistoryEntry` with `mapBlocksToTimeline` as the block mapper.
    fn convert_entry(&mut self, entry: &Value) -> Vec<Value> {
        let kind = str_field(entry, "type").unwrap_or("");
        // Preamble.
        if kind == "system" && str_field(entry, "subtype") == Some("compact_boundary") {
            return vec![compaction_item(entry)];
        }
        if let Some(n) = task_notification_from_system_record(entry) {
            return vec![task_notification_tool_call(n)];
        }
        if truthy(entry.get("isCompactSummary")) {
            return Vec::new();
        }
        if kind != "user" && kind != "assistant" {
            return Vec::new();
        }
        if kind == "user" && is_synthetic_history_user_entry(entry) {
            return Vec::new();
        }
        let Some(content) = entry.get("message").and_then(|m| m.get("content")) else {
            return Vec::new();
        };
        if is_noise_content(content) {
            return Vec::new();
        }

        let blocks: Option<Vec<Value>> = match content {
            Value::Array(a) => {
                let b: Vec<Value> = a.iter().filter(|v| is_content_chunk(v)).cloned().collect();
                (!b.is_empty()).then_some(b)
            }
            v if is_content_chunk(v) => Some(vec![v.clone()]),
            _ => None,
        };
        let has_tool_block = blocks
            .as_ref()
            .is_some_and(|b| b.iter().any(has_tool_like_block));
        let uuid = str_field(entry, "uuid").filter(|u| !u.is_empty());

        let mut timeline = Vec::new();
        if kind == "user" {
            if let Some(n) = task_notification_from_user_content(content, uuid) {
                return vec![task_notification_tool_call(n)];
            }
            if let Some(text) = extract_user_message_text(content) {
                let mut item = json!({ "type": "user_message", "text": text });
                if let Some(u) = uuid {
                    item["messageId"] = json!(u);
                }
                timeline.push(item);
            }
        }

        if has_tool_block {
            let mapped = self.map_blocks(blocks.as_deref().unwrap_or_default());
            if kind == "user" {
                // Text in a tool-result user entry stays suppressed; keep only tool calls.
                timeline.extend(
                    mapped
                        .into_iter()
                        .filter(|i| str_field(i, "type") == Some("tool_call")),
                );
                return timeline;
            }
            return mapped;
        }

        if kind == "assistant" {
            let mut items = match content {
                Value::String(s) => map_string_content(s),
                _ => match &blocks {
                    Some(b) => self.map_blocks(b),
                    None => return timeline,
                },
            };
            if let Some(u) = uuid {
                for item in &mut items {
                    if str_field(item, "type") == Some("assistant_message")
                        && item.get("messageId").is_none()
                    {
                        item["messageId"] = json!(u);
                    }
                }
            }
            return items;
        }
        timeline
    }

    /// `mapBlocksToTimeline` for history (assistant_message text type).
    fn map_blocks(&mut self, blocks: &[Value]) -> Vec<Value> {
        let mut items = Vec::new();
        for block in blocks {
            match str_field(block, "type").unwrap_or("") {
                "text" | "text_delta" => {
                    let text = str_field(block, "text").unwrap_or("");
                    if !text.is_empty()
                        && text != INTERRUPT_TOOL_USE_PLACEHOLDER
                        && !is_noise_text(text)
                    {
                        items.push(json!({ "type": "assistant_message", "text": text }));
                    }
                }
                "thinking" | "thinking_delta" => {
                    if let Some(t) = str_field(block, "thinking").filter(|t| !t.is_empty()) {
                        items.push(json!({ "type": "reasoning", "text": t }));
                    }
                }
                "tool_use" | "server_tool_use" | "mcp_tool_use" => {
                    self.tool_use_start(block, &mut items)
                }
                "tool_result"
                | "mcp_tool_result"
                | "web_fetch_tool_result"
                | "web_search_tool_result"
                | "code_execution_tool_result"
                | "bash_code_execution_tool_result"
                | "text_editor_code_execution_tool_result" => self.tool_result(block, &mut items),
                _ => {}
            }
        }
        items
    }

    fn tool_use_start(&mut self, block: &Value, items: &mut Vec<Value>) {
        let Some(id) = str_field(block, "id") else {
            return;
        };
        let block_name = str_field(block, "name").filter(|n| !n.is_empty());
        let block_server = str_field(block, "server").filter(|s| !s.is_empty());
        let entry = self
            .tool_uses
            .entry(id.to_string())
            .or_insert_with(|| ToolUseEntry {
                name: block_name.unwrap_or("tool").to_string(),
                server: block_server.or(block_name).unwrap_or("tool").to_string(),
                input: None,
                started: false,
            });
        if let Some(n) = block_name {
            entry.name = n.to_string();
        }
        if let Some(s) = block_server {
            entry.server = s.to_string();
        }
        if let Some(input) = block.get("input").filter(|i| i.is_object()) {
            entry.input = Some(input.clone());
        }
        if entry.started {
            return;
        }
        entry.started = true;
        let input = entry.input.clone().unwrap_or(Value::Null);
        items.extend(map_tool_call(
            &entry.name,
            Some(id),
            input,
            Value::Null,
            "running",
            Value::Null,
        ));
    }

    fn tool_result(&mut self, block: &Value, items: &mut Vec<Value>) {
        let tool_use_id = str_field(block, "tool_use_id");
        let entry = tool_use_id.and_then(|id| self.tool_uses.get(id));
        let block_tool_name = str_field(block, "tool_name");
        let tool_name = entry
            .map(|e| e.name.as_str())
            .or(block_tool_name)
            .unwrap_or("tool")
            .to_string();
        let call_id = tool_use_id.filter(|id| !id.is_empty());
        let input = entry.and_then(|e| e.input.clone()).unwrap_or(Value::Null);
        let text = split_tool_result_images(block.get("content"));

        if truthy(block.get("is_error")) {
            let mut error = block.as_object().cloned().unwrap_or_default();
            match &text {
                Some(t) => {
                    error.insert("content".into(), t.clone());
                }
                None => {
                    error.remove("content");
                }
            }
            items.extend(map_tool_call(
                &tool_name,
                call_id,
                input,
                Value::Null,
                "failed",
                Value::Object(error),
            ));
        } else {
            let server = entry
                .map(|e| e.server.as_str())
                .or(str_field(block, "server"))
                .unwrap_or("tool");
            let output = build_tool_output(
                server,
                &tool_name,
                text.as_ref(),
                entry.and_then(|e| e.input.as_ref()),
            );
            items.extend(map_tool_call(
                &tool_name,
                call_id,
                input,
                output.unwrap_or(Value::Null),
                "completed",
                Value::Null,
            ));
        }
        if let Some(id) = tool_use_id {
            self.tool_uses.remove(id);
        }
    }
}

fn map_string_content(content: &str) -> Vec<Value> {
    if content.is_empty() || content == INTERRUPT_TOOL_USE_PLACEHOLDER || is_noise_text(content) {
        return Vec::new();
    }
    vec![json!({ "type": "assistant_message", "text": content })]
}

/// `splitClaudeToolResultImages`: base64 image blocks become `[image]` text placeholders.
/// (TS also renders each image as an assistant_message markdown image; not ported.)
fn split_tool_result_images(content: Option<&Value>) -> Option<Value> {
    let content = content?;
    let Value::Array(blocks) = content else {
        return Some(content.clone());
    };
    Some(Value::Array(
        blocks
            .iter()
            .map(|b| {
                let is_image = str_field(b, "type") == Some("image")
                    && b.get("source").is_some_and(|s| {
                        str_field(s, "type") == Some("base64")
                            && s.get("data").is_some_and(Value::is_string)
                    });
                if is_image {
                    json!({ "type": "text", "text": "[image]" })
                } else {
                    b.clone()
                }
            })
            .collect(),
    ))
}

fn sorted_value(v: &Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(sorted_value).collect()),
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), sorted_value(&o[k]));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `coerceToolResultContentToString`.
fn coerce_content_to_string(content: Option<&Value>) -> String {
    match content {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks))
            if blocks.iter().all(|b| {
                str_field(b, "type") == Some("text") && b.get("text").is_some_and(Value::is_string)
            }) =>
        {
            blocks.iter().filter_map(|b| str_field(b, "text")).collect()
        }
        Some(v) => serde_json::to_string(&sorted_value(v)).unwrap_or_default(),
    }
}

fn extract_command_text(input: Option<&Value>) -> Option<String> {
    let input = input?;
    match input.get("command") {
        Some(Value::String(s)) if !s.is_empty() => return Some(s.clone()),
        Some(Value::Array(a)) => {
            let tokens: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
            if !tokens.is_empty() {
                return Some(tokens.join(" "));
            }
        }
        _ => {}
    }
    non_empty(input.get("description"))
}

/// `buildToolOutput` + `buildStructuredToolResult` (non-error results).
///
/// Not ported: the generic fallback's `files` list (file changes tracked from tool input), which
/// needs the agent's cwd and filesystem probes.
fn build_tool_output(
    server: &str,
    tool: &str,
    content: Option<&Value>,
    input: Option<&Value>,
) -> Option<Value> {
    let output = coerce_content_to_string(content);
    let server_l = server.to_lowercase();
    let tool_l = tool.to_lowercase();
    let mentions_command =
        |s: &str| s.contains("bash") || s.contains("shell") || s.contains("command");
    let input_has_command = input
        .and_then(|i| i.get("command"))
        .is_some_and(|c| c.is_string() || c.is_array());
    if mentions_command(&server_l) || mentions_command(&tool_l) || input_has_command {
        let mut v = json!({
            "type": "command",
            "command": extract_command_text(input).unwrap_or_else(|| "command".into()),
            "output": output,
        });
        if let Some(cwd) = input.and_then(|i| str_field(i, "cwd")) {
            v["cwd"] = json!(cwd);
        }
        return Some(v);
    }
    let file_path = input.and_then(|i| str_field(i, "file_path"));
    if let Some(fp) = file_path {
        let input = input.expect("file_path implies input");
        if tool_l.contains("write") || tool_l == "write_file" || tool_l == "create_file" {
            return Some(json!({
                "type": "file_write",
                "filePath": fp,
                "oldContent": "",
                "newContent": str_field(input, "content").map(str::to_string).unwrap_or(output),
            }));
        }
        if tool_l.contains("edit") || tool_l.contains("patch") {
            let first = |a: &str, b: &str| str_field(input, a).or_else(|| str_field(input, b));
            let mut v = json!({ "type": "file_edit", "filePath": fp });
            if let Some(d) = first("patch", "diff") {
                v["diff"] = json!(d);
            }
            if let Some(o) = first("old_str", "old_string") {
                v["oldContent"] = json!(o);
            }
            if let Some(n) = first("new_str", "new_string") {
                v["newContent"] = json!(n);
            }
            return Some(v);
        }
        if tool_l.contains("read") || tool_l == "view_file" {
            return Some(json!({ "type": "file_read", "filePath": fp, "content": output }));
        }
    }
    if output.is_empty() {
        return None;
    }
    let parsed = serde_json::from_str::<Value>(&output).unwrap_or(Value::String(output));
    Some(json!({ "output": parsed }))
}

// ---- tool-call-mapper.ts / tool-call-detail-parser.ts -----------------------------------------

fn is_speak_tool_name(name: &str) -> bool {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    let lower = name.trim().to_lowercase();
    re(&TOKEN, r"[a-z0-9]+")
        .find_iter(&lower)
        .last()
        .is_some_and(|m| m.as_str() == "speak")
}

/// `mapClaudeToolCall`; None when the call id is missing.
fn map_tool_call(
    raw_name: &str,
    call_id: Option<&str>,
    input: Value,
    output: Value,
    status: &str,
    error: Value,
) -> Option<Value> {
    if raw_name.is_empty() {
        return None;
    }
    let call_id = call_id.filter(|c| !c.trim().is_empty())?;
    let trimmed = raw_name.trim();
    let detail_name = match trimmed {
        "Bash" | "bash" | "shell" | "exec_command" => "shell",
        "Read" | "read" | "read_file" | "view_file" => "read_file",
        "Write" | "write" | "write_file" | "create_file" => "write_file",
        "Edit" | "MultiEdit" | "multi_edit" | "edit" | "apply_patch" | "apply_diff"
        | "str_replace_editor" => "apply_patch",
        n if is_speak_tool_name(n) => "speak",
        n => n,
    };
    let name = if detail_name == "speak" {
        "speak"
    } else {
        trimmed
    };
    let detail = derive_detail(detail_name, &input, &output);
    let error = if status == "failed" && error.is_null() {
        json!({ "message": "Tool call failed" })
    } else {
        error
    };
    Some(json!({
        "type": "tool_call",
        "callId": call_id,
        "name": name,
        "detail": detail,
        "status": status,
        "error": error,
    }))
}

/// A schema result: Err = the schema rejected the value (whole detail falls back to unknown).
type Parsed<T> = Result<T, ()>;

fn opt_string(obj: &Map<String, Value>, key: &str) -> Parsed<Option<String>> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(()),
    }
}

fn opt_finite(obj: &Map<String, Value>, key: &str) -> Parsed<Option<Value>> {
    match obj.get(key) {
        None => Ok(None),
        Some(v) if v.as_f64().is_some_and(f64::is_finite) => Ok(Some(v.clone())),
        Some(_) => Err(()),
    }
}

fn opt_nonneg_int(obj: &Map<String, Value>, key: &str) -> Parsed<Option<Value>> {
    match obj.get(key) {
        None => Ok(None),
        Some(v) if v.as_f64().is_some_and(|f| f >= 0.0 && f.fract() == 0.0) => Ok(Some(v.clone())),
        Some(_) => Err(()),
    }
}

fn req<T>(v: Parsed<Option<T>>) -> Parsed<T> {
    v?.ok_or(())
}

fn ne(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

fn derive_detail(name: &str, input: &Value, output: &Value) -> Value {
    let parsed = match name {
        "shell" => shell_detail(input, output),
        "read_file" => read_detail(input, output),
        "write_file" => write_detail(input, output),
        "apply_patch" => edit_detail(input, output),
        "WebSearch" | "web_search" => search_detail(input, output, "web_search"),
        "search" => search_input(input).map(|i| search_from(i, "search", Map::new())),
        "Grep" | "grep" => search_detail(input, output, "grep"),
        "Glob" | "glob" => search_detail(input, output, "glob"),
        "WebFetch" | "web_fetch" | "WebFetchTool" | "web_fetch_tool" | "webfetch" => {
            fetch_detail(input, output)
        }
        "Skill" => skill_detail(input, output),
        "speak" => speak_detail(input),
        _ => Err(()),
    };
    match parsed {
        Ok(Some(d)) => d,
        _ => json!({ "type": "unknown", "input": input, "output": output }),
    }
}

/// Insert `key` when `value` is Some.
fn put(target: &mut Value, key: &str, value: Option<impl Into<Value>>) {
    if let Some(v) = value {
        target[key] = v.into();
    }
}

// Shell.

fn command_value(v: &Value) -> Option<Option<String>> {
    match v {
        Value::String(s) => Some(ne(Some(s.clone()))),
        Value::Array(a) if a.iter().all(Value::is_string) => {
            let joined = a
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            Some(ne(Some(joined)))
        }
        _ => None,
    }
}

fn shell_input(input: &Value) -> Parsed<Option<(Option<String>, Option<String>)>> {
    let Some(obj) = input.as_object() else {
        return if input.is_null() { Ok(None) } else { Err(()) };
    };
    let (cwd, dir) = (opt_string(obj, "cwd")?, opt_string(obj, "directory")?);
    let command = obj
        .get("command")
        .and_then(command_value)
        .or_else(|| obj.get("cmd").and_then(command_value))
        .ok_or(())?;
    Ok(Some((command, ne(cwd).or(ne(dir)))))
}

fn shell_output(output: &Value) -> Parsed<Option<(Option<String>, Option<String>, Option<Value>)>> {
    let obj = match output {
        Value::Null => return Ok(None),
        Value::String(s) => return Ok(Some((None, extract_codex_shell_output(Some(s)), None))),
        Value::Object(o) => o,
        _ => return Err(()),
    };
    let mut texts = Vec::new();
    for key in [
        "output",
        "text",
        "content",
        "aggregated_output",
        "aggregatedOutput",
    ] {
        texts.push(opt_string(obj, key)?);
    }
    let command = opt_string(obj, "command")?;
    let exit_field = |o: &Map<String, Value>, k: &str| -> Parsed<Option<Value>> {
        match o.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) if v.as_f64().is_some_and(f64::is_finite) => Ok(Some(v.clone())),
            Some(_) => Err(()),
        }
    };
    let mut exit = exit_field(obj, "exitCode")?.or(exit_field(obj, "exit_code")?);
    if let Some(meta) = obj.get("metadata") {
        let m = meta.as_object().ok_or(())?;
        exit = exit
            .or(exit_field(m, "exitCode")?)
            .or(exit_field(m, "exit_code")?);
    }
    let mut result_command = None;
    for key in ["structuredContent", "structured_content", "result"] {
        if let Some(nested) = obj.get(key) {
            let n = nested.as_object().ok_or(())?;
            if key == "result" {
                result_command = opt_string(n, "command")?;
            }
            for k in ["output", "text", "content"] {
                texts.push(opt_string(n, k)?);
            }
        }
    }
    let raw = texts.into_iter().find_map(ne);
    Ok(Some((
        ne(command).or(ne(result_command)),
        extract_codex_shell_output(raw.as_deref()),
        exit,
    )))
}

fn extract_codex_shell_output(value: Option<&str>) -> Option<String> {
    let text = value.filter(|v| !v.is_empty())?;
    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let lower: Vec<String> = lines.iter().map(|l| l.trim().to_lowercase()).collect();
    let header = |l: &str| {
        [
            "chunk id:",
            "wall time:",
            "process exited with code",
            "original token count:",
        ]
        .iter()
        .any(|p| l.starts_with(p))
    };
    let envelope = lower.first().is_some_and(|f| f.starts_with("chunk id:"))
        && lower.iter().take(8).any(|l| l.starts_with("wall time:"))
        && lower
            .iter()
            .take(8)
            .any(|l| l.starts_with("process exited with code"));
    if !envelope {
        return Some(text.to_string());
    }
    if let Some(i) = lines.iter().position(|l| l.trim() == "Output:") {
        return ne(Some(lines[i + 1..].join("\n")));
    }
    let first_body = (1..lines.len()).find(|&i| !header(&lower[i]))?;
    ne(Some(lines[first_body..].join("\n")))
}

fn shell_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let input = shell_input(input)?;
    let output = shell_output(output)?;
    let Some(command) = input
        .as_ref()
        .and_then(|i| i.0.clone())
        .or_else(|| output.as_ref().and_then(|o| o.0.clone()))
    else {
        return Ok(None);
    };
    let mut d = json!({ "type": "shell", "command": command });
    put(&mut d, "cwd", input.and_then(|i| i.1));
    if let Some((_, out, exit)) = output {
        put(&mut d, "output", ne(out));
        put(&mut d, "exitCode", exit);
    }
    Ok(Some(d))
}

// Read.

fn read_input(input: &Value) -> Parsed<Option<(String, Option<Value>, Option<Value>)>> {
    let Some(obj) = input.as_object() else {
        return if input.is_null() { Ok(None) } else { Err(()) };
    };
    let offset = opt_finite(obj, "offset")?;
    let limit = opt_finite(obj, "limit")?;
    ["path", "file_path", "filePath"]
        .iter()
        .find_map(|k| str_field(input, k))
        .map(|p| Some((p.to_string(), offset, limit)))
        .ok_or(())
}

fn is_read_chunk(v: &Value) -> bool {
    let Some(o) = v.as_object() else {
        return false;
    };
    let keys = ["text", "content", "output"];
    keys.iter()
        .all(|k| o.get(*k).map_or(true, Value::is_string))
        && keys.iter().any(|k| o.get(*k).is_some())
}

fn is_read_content(v: &Value) -> bool {
    v.is_string() || is_read_chunk(v) || v.as_array().is_some_and(|a| a.iter().all(is_read_chunk))
}

fn flatten_read_content(v: Option<&Value>) -> Option<String> {
    let chunk = |c: &Value| {
        non_empty(c.get("text"))
            .or_else(|| non_empty(c.get("content")))
            .or_else(|| non_empty(c.get("output")))
    };
    match v? {
        Value::String(s) => ne(Some(s.clone())),
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().filter_map(chunk).collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        o @ Value::Object(_) => chunk(o),
        _ => None,
    }
}

fn read_payload(v: &Value) -> Option<Option<String>> {
    let o = v.as_object()?;
    let keys = ["content", "text", "output"];
    if !keys.iter().any(|k| o.get(*k).is_some())
        || !keys.iter().all(|k| o.get(*k).map_or(true, is_read_content))
    {
        return None;
    }
    Some(
        flatten_read_content(o.get("content"))
            .or_else(|| flatten_read_content(o.get("text")))
            .or_else(|| flatten_read_content(o.get("output"))),
    )
}

fn decode_xml_text(value: &str) -> String {
    static ENTITY: OnceLock<Regex> = OnceLock::new();
    re(
        &ENTITY,
        r"&(?:#(\d+)|#x([0-9a-fA-F]+)|amp|lt|gt|quot|apos);",
    )
    .replace_all(value, |c: &regex::Captures| {
        if let Some(d) = c.get(1) {
            return d
                .as_str()
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .map(String::from)
                .unwrap_or_else(|| c[0].to_string());
        }
        if let Some(h) = c.get(2) {
            return u32::from_str_radix(h.as_str(), 16)
                .ok()
                .and_then(char::from_u32)
                .map(String::from)
                .unwrap_or_else(|| c[0].to_string());
        }
        match &c[0] {
            "&amp;" => "&",
            "&lt;" => "<",
            "&gt;" => ">",
            "&quot;" => "\"",
            "&apos;" => "'",
            other => other,
        }
        .to_string()
    })
    .into_owned()
}

fn parse_xml_read_output(value: &str) -> Option<(Option<String>, Option<String>)> {
    static PATH: OnceLock<Regex> = OnceLock::new();
    static CONTENT: OnceLock<Regex> = OnceLock::new();
    static HAS_CONTENT: OnceLock<Regex> = OnceLock::new();
    let t = value.trim();
    if !t.starts_with("<path>") || !re(&HAS_CONTENT, r"(?i)<content>").is_match(t) {
        return None;
    }
    let path = re(&PATH, r"(?i)<path>([\s\S]*?)</path>")
        .captures(t)
        .and_then(|c| trimmed_non_empty(&c[1]));
    let content = re(&CONTENT, r"(?i)<content>([\s\S]*?)</content>")
        .captures(t)
        .map(|c| c[1].to_string());
    if path.is_none() && content.is_none() {
        return None;
    }
    let content = content.map(|c| {
        let c = c
            .strip_prefix("\r\n")
            .or(c.strip_prefix('\n'))
            .unwrap_or(&c);
        let c = c.strip_suffix("\r\n").or(c.strip_suffix('\n')).unwrap_or(c);
        decode_xml_text(c)
    });
    Some((path.map(|p| decode_xml_text(&p)), content))
}

/// `ToolReadOutputSchema`; None when the output doesn't match (detail then uses input only).
fn read_output(output: &Value) -> Option<(Option<String>, Option<String>)> {
    match output {
        Value::String(s) => {
            Some(parse_xml_read_output(s).unwrap_or_else(|| (None, ne(Some(s.clone())))))
        }
        v if is_read_chunk(v) => Some((None, flatten_read_content(Some(v)))),
        Value::Array(a) if a.iter().all(is_read_chunk) => {
            Some((None, flatten_read_content(Some(output))))
        }
        v => {
            if let Some(c) = read_payload(v) {
                return Some((None, c));
            }
            ["data", "structuredContent", "structured_content"]
                .iter()
                .find_map(|k| v.get(*k).and_then(read_payload))
                .map(|c| (None, c))
        }
    }
}

fn strip_read_gutter(content: &str) -> Option<(String, Option<u64>)> {
    static GUTTER: OnceLock<Regex> = OnceLock::new();
    let gutter = re(&GUTTER, r"^\s*(\d+)\t(.*)$");
    if content.is_empty() {
        return None;
    }
    let normalized = content.replace("\r\n", "\n");
    let mut stripped = Vec::new();
    let (mut non_empty_lines, mut matched) = (0usize, 0usize);
    let mut start = None;
    let mut prev: Option<u64> = None;
    let mut sequential = true;
    let mut first_matched = false;
    let mut saw = false;
    for line in normalized.split('\n') {
        if line.is_empty() {
            stripped.push(line.to_string());
            continue;
        }
        non_empty_lines += 1;
        let Some(c) = gutter.captures(line) else {
            if !saw {
                return None;
            }
            stripped.push(line.to_string());
            continue;
        };
        if !saw {
            first_matched = true;
        }
        saw = true;
        matched += 1;
        let n: u64 = c[1].parse().unwrap_or(0);
        start.get_or_insert(n);
        if prev.is_some_and(|p| n != p + 1) {
            sequential = false;
        }
        prev = Some(n);
        stripped.push(c[2].to_string());
    }
    if !first_matched || !sequential || non_empty_lines == 0 {
        return None;
    }
    if (matched as f64) / (non_empty_lines as f64) < 0.5 {
        return None;
    }
    Some((stripped.join("\n"), start))
}

fn read_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let input = read_input(input)?;
    let output = read_output(output);
    let file_path = input
        .as_ref()
        .map(|i| i.0.clone())
        .or_else(|| output.as_ref().and_then(|o| o.0.clone()));
    let Some(file_path) = file_path.and_then(|p| trimmed_non_empty(&p)) else {
        return Ok(None);
    };
    let raw = output.and_then(|o| o.1);
    let stripped = raw.as_deref().and_then(strip_read_gutter);
    let content = stripped.as_ref().map(|s| s.0.clone()).or(raw);
    let offset = input
        .as_ref()
        .and_then(|i| i.1.clone())
        .or_else(|| stripped.and_then(|s| s.1).map(Value::from));
    let mut d = json!({ "type": "read", "filePath": file_path });
    put(&mut d, "content", ne(content));
    put(&mut d, "offset", offset);
    put(&mut d, "limit", input.and_then(|i| i.2));
    Ok(Some(d))
}

// Write / edit.

fn path_input(obj: &Map<String, Value>) -> Option<String> {
    ["path", "file_path", "filePath"]
        .iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .map(str::to_string)
}

fn write_content(obj: &Map<String, Value>) -> Parsed<Option<String>> {
    let c = opt_string(obj, "content")?;
    let n1 = opt_string(obj, "new_content")?;
    let n2 = opt_string(obj, "newContent")?;
    Ok(ne(c).or(ne(n1)).or(ne(n2)))
}

fn write_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let input = match input {
        Value::Null => None,
        Value::Object(o) => Some((path_input(o).ok_or(())?, write_content(o)?)),
        _ => return Err(()),
    };
    let output = match output {
        Value::Null => None,
        Value::String(_) => Some((None, None)),
        Value::Object(o) => Some((path_input(o), write_content(o)?)),
        _ => return Err(()),
    };
    let file_path = input
        .as_ref()
        .map(|i| i.0.clone())
        .or_else(|| output.as_ref().and_then(|o| o.0.clone()));
    let Some(file_path) = file_path.and_then(|p| trimmed_non_empty(&p)) else {
        return Ok(None);
    };
    let content = input.and_then(|i| i.1).or_else(|| output.and_then(|o| o.1));
    let mut d = json!({ "type": "write", "filePath": file_path });
    put(&mut d, "content", content);
    Ok(Some(d))
}

const EDIT_TEXT_KEYS: [&str; 13] = [
    "old_string",
    "old_str",
    "oldContent",
    "old_content",
    "new_string",
    "new_str",
    "newContent",
    "new_content",
    "content",
    "patch",
    "diff",
    "unified_diff",
    "unifiedDiff",
];

fn edit_text_ok(obj: &Map<String, Value>) -> bool {
    EDIT_TEXT_KEYS
        .iter()
        .all(|k| obj.get(*k).map_or(true, Value::is_string))
}

fn first_ne(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| non_empty(obj.get(*k)))
}

fn truncate_diff(text: Option<String>) -> Option<String> {
    const MAX: usize = 12_000;
    let text = text?;
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= MAX {
        return Some(text);
    }
    Some(format!(
        "{}\n...[truncated {} chars]",
        String::from_utf16_lossy(&units[..MAX]),
        units.len() - MAX
    ))
}

const DIFF_KEYS: [&str; 4] = ["patch", "diff", "unified_diff", "unifiedDiff"];

/// (filePath, oldString, newString, unifiedDiff)
type EditFields = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn edit_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let input: Option<EditFields> = match input {
        Value::Null => None,
        Value::Object(o) if edit_text_ok(o) => Some((
            Some(path_input(o).ok_or(())?),
            first_ne(o, &["old_string", "old_str", "oldContent", "old_content"]),
            first_ne(
                o,
                &[
                    "new_string",
                    "new_str",
                    "newContent",
                    "new_content",
                    "content",
                ],
            ),
            truncate_diff(first_ne(o, &DIFF_KEYS)),
        )),
        _ => return Err(()),
    };
    let output: Option<EditFields> = match output {
        Value::Null => None,
        Value::Object(o) => {
            let new_string = first_ne(o, &["newContent", "new_content", "content"]);
            let diff = truncate_diff(first_ne(o, &DIFF_KEYS));
            match (edit_text_ok(o), path_input(o)) {
                (true, Some(p)) => Some((Some(p), None, new_string, diff)),
                _ => {
                    let files = o
                        .get("files")
                        .and_then(Value::as_array)
                        .filter(|f| !f.is_empty());
                    let file = files.and_then(|f| f[0].as_object());
                    match file.and_then(|f| path_input(f).map(|p| (p, f))) {
                        Some((p, f))
                            if DIFF_KEYS
                                .iter()
                                .all(|k| f.get(*k).map_or(true, Value::is_string)) =>
                        {
                            Some((Some(p), None, None, truncate_diff(first_ne(f, &DIFF_KEYS))))
                        }
                        _ if edit_text_ok(o) => Some((None, None, new_string, diff)),
                        _ => return Err(()),
                    }
                }
            }
        }
        _ => return Err(()),
    };
    let file_path = input
        .as_ref()
        .and_then(|i| i.0.clone())
        .or_else(|| output.as_ref().and_then(|o| o.0.clone()));
    let Some(file_path) = file_path.and_then(|p| trimmed_non_empty(&p)) else {
        return Ok(None);
    };
    let new_string = input
        .as_ref()
        .and_then(|i| i.2.clone())
        .or_else(|| output.as_ref().and_then(|o| o.2.clone()));
    let diff = input
        .as_ref()
        .and_then(|i| i.3.clone())
        .or_else(|| output.and_then(|o| o.3));
    let mut d = json!({ "type": "edit", "filePath": file_path });
    put(&mut d, "oldString", input.and_then(|i| i.1));
    put(&mut d, "newString", new_string);
    put(&mut d, "unifiedDiff", diff);
    Ok(Some(d))
}

// Search / fetch / skill / speak.

fn search_input(input: &Value) -> Parsed<Option<String>> {
    if input.is_null() {
        return Ok(None);
    }
    ["query", "q", "pattern"]
        .iter()
        .find_map(|k| str_field(input, k))
        .map(|q| Some(q.to_string()))
        .ok_or(())
}

fn search_from(query: Option<String>, tool_name: &str, extra: Map<String, Value>) -> Option<Value> {
    let query = query.filter(|q| !q.is_empty())?;
    let mut d = json!({ "type": "search", "query": query, "toolName": tool_name });
    for (k, v) in extra {
        d[k] = v;
    }
    Some(d)
}

fn string_array(v: Option<&Value>) -> Parsed<Vec<Value>> {
    let a = v.and_then(Value::as_array).ok_or(())?;
    if a.iter().all(Value::is_string) {
        Ok(a.clone())
    } else {
        Err(())
    }
}

fn grep_output(o: &Map<String, Value>) -> Parsed<Map<String, Value>> {
    let num_files = req(opt_nonneg_int(o, "numFiles"))?;
    let filenames = string_array(o.get("filenames"))?;
    let content = opt_string(o, "content")?;
    for k in ["numLines", "appliedLimit", "appliedOffset"] {
        opt_nonneg_int(o, k)?;
    }
    let num_matches = opt_nonneg_int(o, "numMatches")?;
    let mode = match o.get("mode") {
        None => None,
        Some(Value::String(m))
            if ["content", "files_with_matches", "count"].contains(&m.as_str()) =>
        {
            Some(m.clone())
        }
        Some(_) => return Err(()),
    };
    let mut extra = Map::new();
    if let Some(c) = ne(content) {
        extra.insert("content".into(), json!(c));
    }
    if !filenames.is_empty() {
        extra.insert("filePaths".into(), Value::Array(filenames));
    }
    extra.insert("numFiles".into(), num_files);
    if let Some(n) = num_matches {
        extra.insert("numMatches".into(), n);
    }
    if let Some(m) = mode {
        extra.insert("mode".into(), json!(m));
    }
    Ok(extra)
}

fn search_output(output: &Value, tool: &str) -> Parsed<Map<String, Value>> {
    let o = match output {
        Value::Null => return Ok(Map::new()),
        Value::Object(o) => o,
        _ => return Err(()),
    };
    match tool {
        "grep" => grep_output(o).or_else(|_| {
            let text = req(opt_string(o, "output"))?;
            let mut extra = Map::new();
            if !text.is_empty() {
                extra.insert("content".into(), json!(text));
            }
            extra.insert("numFiles".into(), json!(0));
            Ok(extra)
        }),
        "glob" => {
            let duration = req(opt_finite(o, "durationMs"))?;
            let num_files = req(opt_nonneg_int(o, "numFiles"))?;
            let filenames = string_array(o.get("filenames"))?;
            let truncated = o.get("truncated").filter(|t| t.is_boolean()).ok_or(())?;
            let mut extra = Map::new();
            if !filenames.is_empty() {
                extra.insert("filePaths".into(), Value::Array(filenames));
            }
            extra.insert("numFiles".into(), num_files);
            extra.insert("durationMs".into(), duration);
            extra.insert("truncated".into(), truncated.clone());
            Ok(extra)
        }
        _ => {
            req(opt_string(o, "query"))?;
            let duration = req(opt_finite(o, "durationSeconds"))?;
            let results = o.get("results").and_then(Value::as_array).ok_or(())?;
            let (mut hits, mut notes) = (Vec::new(), Vec::new());
            for r in results {
                match r {
                    Value::String(_) => notes.push(r.clone()),
                    Value::Object(e) => {
                        req(opt_string(e, "tool_use_id"))?;
                        let content = e.get("content").and_then(Value::as_array).ok_or(())?;
                        for hit in content {
                            let ok = hit.as_object().is_some_and(|h| {
                                h.get("title").is_some_and(Value::is_string)
                                    && h.get("url").is_some_and(Value::is_string)
                            });
                            if !ok {
                                return Err(());
                            }
                            hits.push(hit.clone());
                        }
                    }
                    _ => return Err(()),
                }
            }
            let mut extra = Map::new();
            if !hits.is_empty() {
                extra.insert("webResults".into(), Value::Array(hits));
            }
            if !notes.is_empty() {
                extra.insert("annotations".into(), Value::Array(notes));
            }
            extra.insert("durationSeconds".into(), duration);
            Ok(extra)
        }
    }
}

fn search_detail(input: &Value, output: &Value, tool: &str) -> Parsed<Option<Value>> {
    let query = search_input(input)?;
    let extra = search_output(output, tool)?;
    Ok(search_from(query, tool, extra))
}

fn fetch_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let input = match input {
        Value::Null => None,
        Value::Object(o) => Some((req(opt_string(o, "url"))?, req(opt_string(o, "prompt"))?)),
        _ => return Err(()),
    };
    let output = match output {
        Value::Null => None,
        Value::Object(o) => {
            let bytes = req(opt_nonneg_int(o, "bytes"))?;
            let code = o
                .get("code")
                .filter(|c| c.as_f64().is_some_and(|f| f.fract() == 0.0))
                .cloned()
                .ok_or(())?;
            let code_text = req(opt_string(o, "codeText"))?;
            let result = req(opt_string(o, "result"))?;
            let duration = req(opt_finite(o, "durationMs"))?;
            let url = req(opt_string(o, "url"))?;
            Some((bytes, code, code_text, result, duration, url))
        }
        _ => return Err(()),
    };
    let url = input
        .as_ref()
        .map(|i| i.0.clone())
        .or_else(|| output.as_ref().map(|o| o.5.clone()))
        .filter(|u| !u.is_empty());
    let Some(url) = url else {
        return Ok(None);
    };
    let mut d = json!({ "type": "fetch", "url": url });
    put(&mut d, "prompt", input.and_then(|i| ne(Some(i.1))));
    if let Some((bytes, code, code_text, result, duration, _)) = output {
        put(&mut d, "result", ne(Some(result)));
        d["code"] = code;
        put(&mut d, "codeText", ne(Some(code_text)));
        d["bytes"] = bytes;
        d["durationMs"] = duration;
    }
    Ok(Some(d))
}

fn skill_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let skill = match input {
        Value::Null => None,
        Value::Object(o) => Some(req(opt_string(o, "skill"))?),
        _ => return Err(()),
    };
    let text = match output {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => Some(req(opt_string(o, "output"))?),
        _ => return Err(()),
    };
    let Some(skill) = skill.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut d = json!({ "type": "plain_text", "label": skill, "icon": "sparkles" });
    put(&mut d, "text", ne(text));
    Ok(Some(d))
}

fn speak_detail(input: &Value) -> Parsed<Option<Value>> {
    let text = match input {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => Some(req(opt_string(o, "text"))?),
        _ => return Err(()),
    };
    let text = text.map(|t| t.trim().to_string()).unwrap_or_default();
    if text.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        json!({ "type": "unknown", "input": text, "output": null }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(entries: &[Value]) -> String {
        entries
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn extracts_user_text_like_extract_user_message_text() {
        assert_eq!(
            extract_user_message_text(&json!("  Hello world  ")).as_deref(),
            Some("Hello world")
        );
        assert_eq!(
            extract_user_message_text(&json!([
                { "type": "text", "text": "First line" },
                { "type": "text", "text": "Second line" }
            ]))
            .as_deref(),
            Some("First line\n\nSecond line")
        );
        assert_eq!(
            extract_user_message_text(&json!("<command-message>diagnose</command-message>\n<command-name>/diagnose</command-name>\n<command-args>recently the PR data does not update</command-args>")).as_deref(),
            Some("/diagnose recently the PR data does not update")
        );
        assert_eq!(
            extract_user_message_text(&json!("<command-message>caveman:caveman</command-message>\n<command-name>/caveman:caveman</command-name>")).as_deref(),
            Some("/caveman:caveman")
        );
        assert_eq!(
            extract_user_message_text(&json!([{ "type": "image", "source": "foo.png" }])),
            None
        );
    }

    #[test]
    fn user_and_assistant_messages_carry_uuid() {
        let out = convert(&lines(&[
            json!({ "type": "user", "uuid": "u1", "message": { "role": "user", "content": "Run npm test" } }),
            json!({ "type": "assistant", "uuid": "a1", "message": { "content": [
                { "type": "thinking", "thinking": "Let me reason about this..." },
                { "type": "text", "text": "Here is my answer." }
            ] } }),
        ]));
        assert_eq!(
            out,
            vec![
                json!({ "type": "user_message", "text": "Run npm test", "messageId": "u1" }),
                json!({ "type": "reasoning", "text": "Let me reason about this..." }),
                json!({ "type": "assistant_message", "text": "Here is my answer.", "messageId": "a1" }),
            ]
        );
    }

    #[test]
    fn compaction_metadata_variants() {
        let out = convert(&lines(&[
            json!({ "type": "system", "subtype": "compact_boundary", "compactMetadata": { "trigger": "manual", "preTokens": 12 } }),
            json!({ "type": "system", "subtype": "compact_boundary", "compact_metadata": { "trigger": "manual", "pre_tokens": 34 } }),
            json!({ "type": "system", "subtype": "compact_boundary", "compactionMetadata": { "trigger": "auto", "preTokens": 56 } }),
            json!({ "type": "user", "isCompactSummary": true, "message": { "content": "summary" } }),
        ]));
        assert_eq!(
            out,
            vec![
                json!({ "type": "compaction", "status": "completed", "trigger": "manual", "preTokens": 12 }),
                json!({ "type": "compaction", "status": "completed", "trigger": "manual", "preTokens": 34 }),
                json!({ "type": "compaction", "status": "completed", "trigger": "auto", "preTokens": 56 }),
            ]
        );
    }

    #[test]
    fn skips_synthetic_meta_noise_bookkeeping_and_sidechain() {
        let out = convert(&lines(&[
            json!({ "type": "user", "isSynthetic": true, "message": { "content": [{ "type": "text", "text": "Base directory for this skill: /tmp/skill" }] } }),
            json!({ "type": "user", "isMeta": true, "message": { "content": [{ "type": "text", "text": "Base directory" }] } }),
            json!({ "type": "user", "message": { "content": [{ "type": "text", "text": "[Request interrupted by user]" }] } }),
            json!({ "type": "assistant", "message": { "content": "No response requested." } }),
            json!({ "type": "api-request-blob", "message": { "content": [{ "type": "text", "text": "system" }] } }),
            json!({ "type": "user", "message": { "content": "<local-command-stdout>Set model to claude-opus-4-6</local-command-stdout>" } }),
            json!({ "type": "user", "message": { "content": "<local-command-stdout></local-command-stdout>" } }),
            json!({ "type": "user", "isSidechain": true, "message": { "content": "sub-agent prompt" } }),
            json!({ "type": "user", "message": { "content": "fix the bug in auth.ts" } }),
        ]));
        assert_eq!(
            out,
            vec![json!({ "type": "user_message", "text": "fix the bug in auth.ts" })]
        );
    }

    #[test]
    fn task_notifications_become_synthetic_tool_calls() {
        let content = "<task-notification>\n<task-id>bg-queue-1</task-id>\n<status>completed</status>\n<summary>Background task completed</summary>\n<output-file>/tmp/bg-queue-1.txt</output-file>\n</task-notification>";
        let out = convert(&lines(&[
            json!({ "type": "system", "subtype": "task_notification", "uuid": "task-note-system-1", "task_id": "bg-fail-1", "status": "failed", "summary": "Background task failed", "output_file": "/tmp/bg-fail-1.txt" }),
            json!({ "type": "queue-operation", "operation": "enqueue", "uuid": "task-note-queue-1", "content": content }),
            json!({ "type": "queue-operation", "operation": "enqueue" }),
        ]));
        assert_eq!(
            out,
            vec![
                json!({
                    "type": "tool_call", "callId": "task_notification_task-note-system-1", "name": "task_notification",
                    "status": "failed", "error": { "message": "Background task failed" },
                    "detail": { "type": "plain_text", "label": "Background task failed", "icon": "wrench", "text": "Background task failed" },
                    "metadata": { "synthetic": true, "source": "claude_task_notification", "taskId": "bg-fail-1", "status": "failed", "outputFile": "/tmp/bg-fail-1.txt" }
                }),
                json!({
                    "type": "tool_call", "callId": "task_notification_task-note-queue-1", "name": "task_notification",
                    "status": "completed", "error": null,
                    "detail": { "type": "plain_text", "label": "Background task completed", "icon": "wrench", "text": content },
                    "metadata": { "synthetic": true, "source": "claude_task_notification", "taskId": "bg-queue-1", "status": "completed", "outputFile": "/tmp/bg-queue-1.txt" }
                }),
            ]
        );
    }

    #[test]
    fn bash_tool_use_and_result_pair() {
        let out = convert(&lines(&[
            json!({ "type": "assistant", "uuid": "a1", "message": { "content": [
                { "type": "text", "text": "Running it." },
                { "type": "tool_use", "id": "toolu_1", "name": "Bash", "input": { "command": "echo done", "description": "Echo" } }
            ] } }),
            json!({ "type": "user", "uuid": "u2", "toolUseResult": { "stdout": "done" }, "message": { "content": [
                { "type": "tool_result", "tool_use_id": "toolu_1", "content": "done" }
            ] } }),
        ]));
        assert_eq!(
            out,
            vec![
                // Assistant entries with tool blocks keep the mapper output untouched (no messageId).
                json!({ "type": "assistant_message", "text": "Running it." }),
                json!({ "type": "tool_call", "callId": "toolu_1", "name": "Bash", "status": "running", "error": null,
                        "detail": { "type": "shell", "command": "echo done" } }),
                json!({ "type": "tool_call", "callId": "toolu_1", "name": "Bash", "status": "completed", "error": null,
                        "detail": { "type": "shell", "command": "echo done", "output": "done" } }),
            ]
        );
    }

    #[test]
    fn read_strips_gutter_and_edit_write_details() {
        let out = convert(&lines(&[
            json!({ "type": "assistant", "message": { "content": [
                { "type": "tool_use", "id": "r1", "name": "Read", "input": { "file_path": "/tmp/a.ts" } },
                { "type": "tool_use", "id": "e1", "name": "Edit", "input": { "file_path": "/tmp/a.ts", "old_string": "a", "new_string": "b" } },
                { "type": "tool_use", "id": "w1", "name": "Write", "input": { "file_path": "/tmp/b.ts", "content": "hello" } }
            ] } }),
            json!({ "type": "user", "message": { "content": [
                { "type": "tool_result", "tool_use_id": "r1", "content": "     3\tconst a = 1;\n     4\tconst b = 2;" },
                { "type": "tool_result", "tool_use_id": "e1", "content": "updated" },
                { "type": "tool_result", "tool_use_id": "w1", "content": "written", "is_error": true }
            ] } }),
        ]));
        let completed: Vec<&Value> = out.iter().skip(3).collect();
        assert_eq!(
            completed[0]["detail"],
            json!({ "type": "read", "filePath": "/tmp/a.ts", "content": "const a = 1;\nconst b = 2;", "offset": 3 })
        );
        assert_eq!(
            completed[1]["detail"],
            json!({ "type": "edit", "filePath": "/tmp/a.ts", "oldString": "a", "newString": "b" })
        );
        assert_eq!(completed[2]["status"], "failed");
        assert_eq!(
            completed[2]["detail"],
            json!({ "type": "write", "filePath": "/tmp/b.ts", "content": "hello" })
        );
        assert_eq!(
            completed[2]["error"],
            json!({ "type": "tool_result", "tool_use_id": "w1", "content": "written", "is_error": true })
        );
    }

    #[test]
    fn search_fetch_skill_and_unknown_details() {
        assert_eq!(
            derive_detail(
                "Grep",
                &json!({ "pattern": "foo" }),
                &json!({ "output": "a.ts:1:foo" })
            ),
            json!({ "type": "search", "query": "foo", "toolName": "grep", "content": "a.ts:1:foo", "numFiles": 0 })
        );
        assert_eq!(
            derive_detail(
                "Glob",
                &json!({ "pattern": "**/*.ts" }),
                &json!({ "durationMs": 5, "numFiles": 1, "filenames": ["a.ts"], "truncated": false })
            ),
            json!({ "type": "search", "query": "**/*.ts", "toolName": "glob", "filePaths": ["a.ts"], "numFiles": 1, "durationMs": 5, "truncated": false })
        );
        assert_eq!(
            derive_detail(
                "WebFetch",
                &json!({ "url": "https://example.com", "prompt": "summarize" }),
                &json!({ "bytes": 10, "code": 200, "codeText": "OK", "result": "page", "durationMs": 3, "url": "https://example.com" })
            ),
            json!({ "type": "fetch", "url": "https://example.com", "prompt": "summarize", "result": "page", "code": 200, "codeText": "OK", "bytes": 10, "durationMs": 3 })
        );
        assert_eq!(
            derive_detail(
                "Skill",
                &json!({ "skill": "pdf" }),
                &json!({ "output": "loaded" })
            ),
            json!({ "type": "plain_text", "label": "pdf", "icon": "sparkles", "text": "loaded" })
        );
        assert_eq!(
            derive_detail("Task", &json!({ "prompt": "go" }), &Value::Null),
            json!({ "type": "unknown", "input": { "prompt": "go" }, "output": null })
        );
        // Plain-text Glob output fails the schema, exactly as the TS union does.
        assert_eq!(
            derive_detail(
                "Glob",
                &json!({ "pattern": "x" }),
                &json!({ "output": "a.ts" })
            )["type"],
            "unknown"
        );
        let speak = map_tool_call(
            "mcp__frogg__speak",
            Some("s1"),
            json!({ "text": " hi " }),
            Value::Null,
            "running",
            Value::Null,
        )
        .unwrap();
        assert_eq!(speak["name"], "speak");
        assert_eq!(
            speak["detail"],
            json!({ "type": "unknown", "input": "hi", "output": null })
        );
        assert!(map_tool_call(
            "Bash",
            None,
            Value::Null,
            Value::Null,
            "running",
            Value::Null
        )
        .is_none());
    }

    #[test]
    fn user_text_beside_tool_results_is_kept_first() {
        let out = convert(&lines(&[
            json!({ "type": "user", "uuid": "u9", "message": { "content": [
            { "type": "tool_result", "tool_use_id": "orphan", "content": "{\"ok\":true}" },
            { "type": "text", "text": "and also this" }
        ] } }),
        ]));
        assert_eq!(
            out,
            vec![
                json!({ "type": "user_message", "text": "and also this", "messageId": "u9" }),
                json!({ "type": "tool_call", "callId": "orphan", "name": "tool", "status": "completed", "error": null,
                        "detail": { "type": "unknown", "input": null, "output": { "output": { "ok": true } } } }),
            ]
        );
    }

    #[test]
    fn sha1_matches_known_vector() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }
}
