//! OpenCode events and stored messages to timeline items: `translateOpenCodeEvent`,
//! `mapOpencodeToolCall` / `deriveOpencodeToolDetail` and
//! `buildOpenCodeReplayTimelineEvents` in `providers/opencode-agent.ts` and
//! `providers/opencode/`.
//!
//! Live user messages are not emitted: the Rust manager records the prompt row
//! itself. A `task` tool call becomes a `sub_agent` item linked to its child
//! session. Child sessions of this one are also published as
//! `provider_subagent` events (`appendOpenCodeChildSessionDetected`,
//! `translateProviderSubagentEvent`): an upsert when the child appears or links
//! to its `task` call, its activity as timeline rows, its status from its own
//! turn events, and a remove when it is deleted.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use super::PROVIDER;
use crate::agents::codex::mapper::normalize_status;

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn ne<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    s(v, key).filter(|t| !t.trim().is_empty())
}

fn first_ne(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| ne(v, k)).map(str::to_owned)
}

fn positive(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
}

pub fn timeline(item: Value) -> Value {
    json!({ "type": "timeline", "provider": PROVIDER, "item": item })
}

fn event(kind: &str) -> Value {
    json!({ "type": kind, "provider": PROVIDER })
}

// ---------------------------------------------------------------------------
// Tool calls

fn path_of(v: &Value) -> Option<String> {
    first_ne(v, &["path", "file_path", "filePath"])
}

/// `ToolShellInputSchema` + `toShellToolDetail`.
fn shell_detail(input: &Value, output: &Value) -> Option<Value> {
    let command = match input.get("command").or_else(|| input.get("cmd"))? {
        Value::String(c) if !c.trim().is_empty() => c.clone(),
        Value::Array(parts) => {
            let joined = parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            if joined.trim().is_empty() {
                return None;
            }
            joined
        }
        _ => return None,
    };
    let mut d = json!({ "type": "shell", "command": command });
    if let Some(cwd) = first_ne(input, &["cwd", "workdir", "directory"]) {
        d["cwd"] = json!(cwd);
    }
    let text = match output {
        Value::String(t) => Some(t.clone()),
        Value::Object(_) => first_ne(output, &["output", "stdout", "text"]),
        _ => None,
    };
    if let Some(t) = text.filter(|t| !t.is_empty()) {
        d["output"] = json!(t);
    }
    if let Some(code) = output
        .get("exitCode")
        .or_else(|| output.get("exit_code"))
        .and_then(Value::as_i64)
    {
        d["exitCode"] = json!(code);
    }
    Some(d)
}

fn read_detail(input: &Value, output: &Value) -> Option<Value> {
    let file = path_of(input).or_else(|| path_of(output))?;
    let mut d = json!({ "type": "read", "filePath": file });
    if let Some(c) = first_ne(output, &["content", "text"]) {
        d["content"] = json!(c);
    }
    if let Some(o) = input.get("offset").and_then(Value::as_f64) {
        d["offset"] = json!(o);
    }
    if let Some(l) = input.get("limit").and_then(Value::as_f64) {
        d["limit"] = json!(l);
    }
    Some(d)
}

fn write_detail(input: &Value, output: &Value) -> Option<Value> {
    let file = path_of(input).or_else(|| path_of(output))?;
    let mut d = json!({ "type": "write", "filePath": file });
    if let Some(c) = first_ne(input, &["content", "new_content", "newContent"]) {
        d["content"] = json!(c);
    }
    Some(d)
}

fn edit_detail(input: &Value, output: &Value) -> Option<Value> {
    let file = path_of(input).or_else(|| path_of(output))?;
    let mut d = json!({ "type": "edit", "filePath": file });
    if let Some(o) = first_ne(input, &["old_string", "oldString", "old_str"]) {
        d["oldString"] = json!(o);
    }
    if let Some(n) = first_ne(input, &["new_string", "newString", "new_str", "content"]) {
        d["newString"] = json!(n);
    }
    if let Some(diff) = first_ne(input, &["patch", "diff", "unified_diff", "unifiedDiff"])
        .or_else(|| first_ne(output, &["diff", "patch"]))
    {
        d["unifiedDiff"] = json!(crate::agents::codex::mapper::truncate_diff(&diff));
    }
    Some(d)
}

fn search_detail(name: &str, input: &Value) -> Option<Value> {
    let query = first_ne(input, &["pattern", "query", "q"])?;
    Some(json!({ "type": "search", "query": query, "toolName": name }))
}

/// `deriveOpencodeToolDetail`, less the `task` (sub-agent) detail.
pub fn tool_detail(name: &str, input: &Value, output: &Value) -> Value {
    let derived = match name {
        "shell" | "bash" | "exec_command" => shell_detail(input, output),
        "read" | "read_file" => read_detail(input, output),
        "write" | "write_file" | "create_file" => write_detail(input, output),
        "edit" | "multiedit" | "apply_patch" | "apply_diff" => edit_detail(input, output),
        "grep" | "glob" | "search" | "websearch" | "web_search" => search_detail(name, input),
        _ => None,
    };
    derived.unwrap_or_else(|| json!({ "type": "unknown", "input": input, "output": output }))
}

/// `normalizeSubAgentText`.
fn sub_text(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

/// `extractOpenCodeTaskSessionId`.
fn task_session_id(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        let lower = text.to_ascii_lowercase();
        let at = lower.find("task_id:")?;
        let rest = text[at + "task_id:".len()..].trim_start();
        let id: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        return (id.starts_with("ses_") && id.len() > 4).then_some(id);
    }
    if !value.is_object() {
        return None;
    }
    ["task_id", "taskId", "sessionID", "sessionId"]
        .iter()
        .find_map(|k| sub_text(value.get(*k)))
        .or_else(|| {
            ["output", "text", "content", "result"]
                .iter()
                .find_map(|k| value.get(*k).and_then(task_session_id))
        })
}

/// `deriveOpencodeTaskDetail`: a `task` tool as a `sub_agent` detail.
pub fn task_detail(
    input: &Value,
    output: &Value,
    error: &Value,
    metadata: &Value,
) -> Option<Value> {
    if !input.is_object() {
        return None;
    }
    let agent_type =
        sub_text(input.get("subagent_type")).or_else(|| sub_text(input.get("subAgentType")));
    let description = sub_text(input.get("description"));
    if agent_type.is_none() && description.is_none() {
        return None;
    }
    let entry = |v: &Value| -> Option<String> {
        match v {
            Value::Null => None,
            Value::String(t) if t.is_empty() => None,
            Value::String(t) => Some(t.clone()),
            other => Some(serde_json::to_string_pretty(other).unwrap_or_default()),
        }
    };
    let log: Vec<String> = [entry(output), entry(error)]
        .into_iter()
        .flatten()
        .collect();
    let child = sub_text(metadata.get("sessionId")).or_else(|| task_session_id(output));
    let mut detail = json!({ "type": "sub_agent", "log": log.join("\n"), "actions": [] });
    if let Some(t) = agent_type {
        detail["subAgentType"] = json!(t);
    }
    if let Some(d) = description {
        detail["description"] = json!(d);
    }
    if let Some(c) = child {
        detail["childSessionId"] = json!(c);
    }
    Some(detail)
}

/// A `tool` part to a `tool_call` item (`mapOpencodeToolCall`).
pub fn tool_call(part: &Value) -> Option<Value> {
    let name = ne(part, "tool")?.trim().to_string();
    let call_id = ne(part, "callID")
        .or_else(|| ne(part, "id"))?
        .trim()
        .to_string();
    let state = part.get("state").cloned().unwrap_or(Value::Null);
    let input = state.get("input").cloned().unwrap_or(Value::Null);
    let output = state.get("output").cloned().unwrap_or(Value::Null);
    let error = state.get("error").cloned().unwrap_or(Value::Null);
    let status = normalize_status(s(&state, "status"), &error, &output);
    let metadata = state.get("metadata").cloned().unwrap_or(Value::Null);
    let detail = if name.to_lowercase() == "task" {
        task_detail(&input, &output, &error, &metadata)
    } else {
        None
    }
    .unwrap_or_else(|| tool_detail(&name, &input, &output));
    let mut item = json!({
        "type": "tool_call", "callId": call_id, "name": name, "status": status,
        "detail": detail, "error": Value::Null,
    });
    if status == "failed" {
        item["error"] = if error.is_null() {
            json!({ "message": "Tool call failed" })
        } else {
            error
        };
    }
    if let Some(m) = state.get("metadata").filter(|m| m.is_object()) {
        item["metadata"] = m.clone();
    }
    Some(item)
}

fn is_todo_write(part: &Value) -> bool {
    s(part, "type") == Some("tool")
        && s(part, "tool").map(|t| t.trim().to_lowercase()) == Some("todowrite".into())
}

fn todo_items(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::String(t) => serde_json::from_str::<Value>(t)
            .ok()
            .and_then(|v| todo_items(&v)),
        Value::Array(items) => Some(
            items
                .iter()
                .filter(|e| ne(e, "content").is_some())
                .cloned()
                .collect(),
        ),
        Value::Object(_) => todo_items(value.get("todos")?),
        _ => None,
    }
}

/// `mapOpenCodeTodosToTimelineItems`.
pub fn todo_item(todos: &[Value]) -> Value {
    let items: Vec<Value> = todos
        .iter()
        .filter_map(|t| {
            let text = ne(t, "content")?;
            let raw = s(t, "status");
            let status = match raw {
                Some("completed") => "completed",
                Some("in_progress" | "inProgress") => "in_progress",
                _ => "pending",
            };
            Some(json!({ "text": text, "status": status, "completed": raw == Some("completed") }))
        })
        .collect();
    json!({ "type": "todo", "items": items })
}

// ---------------------------------------------------------------------------
// Permissions

const COMMAND_KEYS: &[&str] = &["command", "cmd", "shellCommand"];
const CWD_KEYS: &[&str] = &["cwd", "directory", "path", "workdir"];
const REASON_KEYS: &[&str] = &["reason", "purpose", "description", "message"];
pub const ALLOW_ONCE: &str = "allow_once";
pub const ALLOW_ALWAYS: &str = "allow_always";

/// `toHumanReadablePermissionTitle`.
pub fn permission_title(permission: &str) -> String {
    let mapped = match permission {
        "external_directory" => Some("Access external directory"),
        "bash" => Some("Run shell command"),
        "read" | "read_file" => Some("Read files"),
        "write" | "write_file" | "create_file" => Some("Write files"),
        "edit" | "apply_patch" | "apply_diff" => Some("Edit files"),
        _ => None,
    };
    if let Some(m) = mapped {
        return m.into();
    }
    let words: Vec<String> = permission
        .split(|c: char| c.is_whitespace() || c == '_' || c == '-')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            let first = c.next().map(|f| f.to_uppercase().to_string());
            format!("{}{}", first.unwrap_or_default(), c.as_str())
        })
        .collect();
    if words.is_empty() {
        "Permission request".into()
    } else {
        words.join(" ")
    }
}

fn permission_field(metadata: &Value, keys: &[&str]) -> Option<String> {
    first_ne(metadata, keys).or_else(|| first_ne(metadata.get("input")?, keys))
}

/// `buildOpenCodePermissionActions`.
pub fn permission_actions() -> Value {
    json!([
        { "id": "deny", "label": "Deny", "behavior": "deny", "variant": "danger", "intent": "dismiss" },
        { "id": ALLOW_ALWAYS, "label": "Allow always", "behavior": "allow", "variant": "secondary" },
        { "id": ALLOW_ONCE, "label": "Allow once", "behavior": "allow", "variant": "primary" },
    ])
}

/// The `AgentPermissionRequest` for a `permission.asked` event.
pub fn permission_request(props: &Value) -> Value {
    let permission = s(props, "permission").unwrap_or("");
    let metadata = props.get("metadata").filter(|m| m.is_object());
    let meta = metadata.cloned().unwrap_or(Value::Null);
    let tool = props.get("tool").filter(|m| m.is_object());
    let patterns: Vec<String> = props
        .get("patterns")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let command = permission_field(&meta, COMMAND_KEYS);
    let cwd = permission_field(&meta, CWD_KEYS);
    let reason = permission_field(&meta, REASON_KEYS);
    let mut input = Map::new();
    if !patterns.is_empty() {
        input.insert("patterns".into(), json!(patterns));
    }
    if let Some(m) = metadata {
        input.insert("metadata".into(), m.clone());
    }
    if let Some(t) = tool {
        input.insert("tool".into(), t.clone());
    }
    if let Some(c) = &command {
        input.insert("command".into(), json!(c));
    }
    let detail = match &command {
        Some(c) => {
            let mut d = json!({ "type": "shell", "command": c });
            if let Some(cwd) = &cwd {
                d["cwd"] = json!(cwd);
            }
            d
        }
        None => {
            let mut i = Map::new();
            i.insert("permission".into(), json!(permission));
            i.extend(input.clone());
            json!({ "type": "unknown", "input": i, "output": null })
        }
    };
    let mut parts = Vec::new();
    if let Some(r) = reason {
        parts.push(r);
    }
    if !patterns.is_empty() {
        parts.push(format!("Scope: {}", patterns.join(", ")));
    }
    let mut request = json!({
        "id": s(props, "id").unwrap_or(""), "provider": PROVIDER, "name": permission,
        "kind": "tool", "title": permission_title(permission),
        "input": input, "detail": detail, "actions": permission_actions(),
    });
    if !parts.is_empty() {
        request["description"] = json!(parts.join(" - "));
    }
    request
}

/// The `AgentPermissionRequest` for a `question.asked` event, or None when no
/// question is usable.
pub fn question_request(props: &Value) -> Option<Value> {
    let questions: Vec<Value> = props
        .get("questions")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|q| {
            let question = ne(q, "question")?;
            let header = ne(q, "header")?;
            let options: Vec<Value> = q
                .get("options")
                .and_then(Value::as_array)
                .map(|o| {
                    o.iter()
                        .map(|o| {
                            let mut v =
                                json!({ "label": o.get("label").cloned().unwrap_or(Value::Null) });
                            if let Some(d) = ne(o, "description") {
                                v["description"] = json!(d);
                            }
                            v
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut v = json!({ "question": question, "header": header, "options": options });
            if q.get("multiple").and_then(Value::as_bool) == Some(true) {
                v["multiSelect"] = json!(true);
            }
            v["allowOther"] = json!(true);
            Some(v)
        })
        .collect();
    if questions.is_empty() {
        return None;
    }
    let mut metadata = json!({ "source": "opencode_question" });
    if let Some(Value::Object(tool)) = props.get("tool") {
        for (k, v) in tool {
            metadata[k] = v.clone();
        }
    }
    Some(json!({
        "id": s(props, "id").unwrap_or(""), "provider": PROVIDER, "name": "question",
        "kind": "question", "title": "Question", "input": { "questions": questions },
        "metadata": metadata,
    }))
}

/// `resolveOpenCodePermissionReply`.
pub fn permission_reply(answer: &Value) -> &'static str {
    if s(answer, "behavior") != Some("allow") {
        "reject"
    } else if s(answer, "selectedActionId") == Some(ALLOW_ALWAYS) {
        "always"
    } else {
        "once"
    }
}

/// The `answers` of `question.reply`: per question, the comma-split answer
/// keyed by its header.
pub fn question_answers(request: &Value, answer: &Value) -> Value {
    let given = answer.pointer("/updatedInput/answers");
    let questions = request
        .pointer("/input/questions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rows: Vec<Value> = questions
        .iter()
        .map(|q| {
            let raw = ne(q, "header")
                .and_then(|h| given.and_then(|g| ne(g, h)))
                .unwrap_or("");
            json!(raw
                .split(',')
                .map(str::trim)
                .filter(|e| !e.is_empty())
                .collect::<Vec<_>>())
        })
        .collect();
    json!(rows)
}

// ---------------------------------------------------------------------------
// Live events

/// A `/global/event` record's inner event (`unwrapOpenCodeGlobalEvent`).
pub fn unwrap_global(record: &Value) -> Option<Value> {
    if let Some(p) = record.get("payload").filter(|p| s(p, "type").is_some()) {
        return Some(p.clone());
    }
    s(record, "type").map(|_| record.clone())
}

struct Materialized {
    message_id: String,
    emitted: String,
    closed: bool,
    /// Some of it was missed: its deltas wait for the finished text.
    held: bool,
}

/// What a translated event asks the turn runner to do besides streaming.
#[derive(Debug)]
pub enum Action {
    Stream(Value),
    /// A `permission.asked` / `question.asked` request for the client.
    Permission(Value),
}

/// The context window of each model the server lists, by `provider/model`.
pub(super) type ContextWindows = Arc<Mutex<HashMap<String, f64>>>;

/// `OpenCodeEventTranslationState`, for one session.
pub struct Translator {
    pub session_id: String,
    /// The model that answers, as a key of `windows`.
    pub model: Option<String>,
    pub windows: ContextWindows,
    message_roles: HashMap<String, String>,
    part_types: HashMap<String, String>,
    materialized: HashMap<String, Materialized>,
    compaction_messages: HashSet<String>,
    compaction_parts: HashSet<String>,
    structured_messages: HashSet<String>,
    /// `step-finish` parts whose usage was counted.
    finished_steps: HashSet<String>,
    usage: Map<String, Value>,
    session_cost: Option<f64>,
    /// `suppressAssistantMessagesUntilIdle`: set while `/compact` runs.
    pub suppress_assistant: bool,
    /// Sub-agent `task` calls by call id, with the child session linked to each.
    tasks: HashMap<String, (Value, Option<String>)>,
    /// Known child sessions, grandchildren included, each with its own
    /// translation state.
    children: HashMap<String, Translator>,
    /// Each known child's descriptor presentation, kept across turns.
    presentation: HashMap<String, Presentation>,
    /// `pendingUserMessageText`: the prompt this turn sent, echoed once as a
    /// `user_message` carrying OpenCode's message id (the rewind target).
    pub pending_user_text: Option<String>,
    echoed_users: HashSet<String>,
}

/// `OpenCodeSubagentPresentationState` plus the last status sent, for one
/// child session.
#[derive(Debug, Clone, Default)]
pub struct Presentation {
    facts: Facts,
    last_subtitle: Option<String>,
    /// A descriptor title has been sent (detection, link or assistant facts).
    title_emitted: bool,
    /// The parent `task` call linked to this child.
    linked_tool_call: Option<String>,
    /// The link carried a description; detection must not overwrite it.
    description_from_link: bool,
    pub status: Option<String>,
}

/// `OpenCodeSubagentPresentationFacts`.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    agent_name: Option<String>,
    model_id: Option<String>,
    variant: Option<String>,
    total_tokens: Option<f64>,
}

impl Facts {
    fn is_empty(&self) -> bool {
        self.agent_name.is_none()
            && self.model_id.is_none()
            && self.variant.is_none()
            && self.total_tokens.is_none()
    }

    /// The facts of a child session record (`agent`, `model.id`, `model.variant`).
    pub fn of_session(info: &Value) -> Self {
        let model = info.get("model").filter(|m| ne(m, "id").is_some());
        Self {
            agent_name: ne(info, "agent").map(str::to_owned),
            model_id: model.and_then(|m| ne(m, "id")).map(str::to_owned),
            variant: model.and_then(|m| ne(m, "variant")).map(str::to_owned),
            total_tokens: None,
        }
    }

    /// `readOpenCodeAssistantPresentationFacts`: tokens count only once the
    /// message completes.
    pub fn of_assistant(info: &Value) -> Self {
        let tokens = info.get("tokens").unwrap_or(&Value::Null);
        let total = [
            tokens.get("input"),
            tokens.get("output"),
            tokens.get("reasoning"),
            tokens.pointer("/cache/read"),
            tokens.pointer("/cache/write"),
        ]
        .into_iter()
        .map(|v| positive(v).unwrap_or(0.0))
        .sum::<f64>();
        Self {
            agent_name: ne(info, "agent").map(str::to_owned),
            model_id: ne(info, "modelID").map(str::to_owned),
            variant: ne(info, "variant").map(str::to_owned),
            total_tokens: (info.pointer("/time/completed").is_some() && total > 0.0)
                .then_some(total),
        }
    }
}

/// `formatVariant`.
fn format_variant(variant: &str) -> String {
    if variant == "xhigh" {
        return "Extra High".into();
    }
    variant
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut chars = p.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `formatTokens`.
fn format_tokens(total: f64) -> String {
    if total < 1000.0 {
        format!("{} tokens", total.round())
    } else {
        format!("{}k tokens", (total / 100.0).round() / 10.0)
    }
}

impl Presentation {
    /// `foldOpenCodeSubagentPresentation`: merges `patch` and returns the
    /// subtitle when it changed.
    pub fn fold(&mut self, patch: Facts) -> Option<String> {
        let f = &mut self.facts;
        f.agent_name = patch.agent_name.or(f.agent_name.take());
        f.model_id = patch.model_id.or(f.model_id.take());
        f.variant = patch.variant.or(f.variant.take());
        f.total_tokens = patch.total_tokens.or(f.total_tokens.take());
        let parts: Vec<String> = [
            f.agent_name.clone(),
            f.model_id.clone(),
            f.variant.as_deref().map(format_variant),
            f.total_tokens.filter(|t| *t > 0.0).map(format_tokens),
        ]
        .into_iter()
        .flatten()
        .filter(|p| !p.trim().is_empty())
        .collect();
        let subtitle = (!parts.is_empty()).then(|| parts.join(" · "))?;
        if self.last_subtitle.as_ref() == Some(&subtitle) {
            return None;
        }
        self.last_subtitle = Some(subtitle.clone());
        Some(subtitle)
    }

    /// `claimOpenCodeSubagentFallbackTitle`: the agent name as the title,
    /// once, when no stronger title was sent.
    pub fn claim_title(&mut self, agent: Option<&str>) -> Option<String> {
        let title = agent.map(str::trim).filter(|t| !t.is_empty())?;
        if self.title_emitted {
            return None;
        }
        self.title_emitted = true;
        Some(title.to_string())
    }

    /// The facts of a child's assistant message as a presentation upsert
    /// (title and/or subtitle, never a status), if anything changed.
    pub fn assistant_upsert(&mut self, child: &str, info: &Value) -> Option<Value> {
        let facts = Facts::of_assistant(info);
        if facts.is_empty() {
            return None;
        }
        let agent = facts.agent_name.clone();
        let subtitle = self.fold(facts);
        let title = self.claim_title(agent.as_deref());
        if subtitle.is_none() && title.is_none() {
            return None;
        }
        let mut e = json!({ "type": "upsert", "id": child });
        if let Some(t) = title {
            e["title"] = json!(t);
        }
        if let Some(st) = subtitle {
            e["subtitle"] = json!(st);
        }
        Some(subagent(e))
    }
}

/// `appendOpenCodeChildSessionDetected`'s descriptor for a child session
/// record, with `status` when given.
pub fn detected_upsert(
    info: &Value,
    presentation: &mut Presentation,
    status: Option<&str>,
) -> Value {
    let child = s(info, "id").unwrap_or("");
    let subtitle = presentation.fold(Facts::of_session(info));
    let title = presentation.claim_title(ne(info, "agent"));
    let mut e = json!({ "type": "upsert", "id": child });
    if let Some(t) = title {
        e["title"] = json!(t);
    }
    if let Some(d) = ne(info, "title").filter(|_| !presentation.description_from_link) {
        e["description"] = json!(d);
    }
    if let Some(st) = status {
        presentation.status = Some(st.to_string());
        e["status"] = json!(st);
    }
    if let Some(dir) = ne(info, "directory") {
        e["cwd"] = json!(dir);
    }
    if let Some(st) = subtitle {
        e["subtitle"] = json!(st);
    }
    subagent(e)
}

/// A status-only child upsert.
pub fn status_upsert(child: &str, status: &str) -> Value {
    subagent(json!({ "type": "upsert", "id": child, "status": status }))
}

fn subagent(event: Value) -> Value {
    json!({ "type": "provider_subagent", "provider": PROVIDER, "event": event })
}

/// `getOpenCodeEventSessionId`.
fn event_session(props: &Value) -> Option<&str> {
    s(props, "sessionID")
        .or_else(|| props.get("info").and_then(|i| s(i, "sessionID")))
        .or_else(|| props.get("part").and_then(|p| s(p, "sessionID")))
}

impl Translator {
    pub fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.into(),
            model: None,
            windows: ContextWindows::default(),
            message_roles: HashMap::new(),
            part_types: HashMap::new(),
            materialized: HashMap::new(),
            compaction_messages: HashSet::new(),
            compaction_parts: HashSet::new(),
            structured_messages: HashSet::new(),
            finished_steps: HashSet::new(),
            usage: Map::new(),
            session_cost: None,
            suppress_assistant: false,
            tasks: HashMap::new(),
            children: HashMap::new(),
            presentation: HashMap::new(),
            pending_user_text: None,
            echoed_users: HashSet::new(),
        }
    }

    /// The child sessions this translator follows, with their presentation,
    /// to carry into the next turn's translator.
    pub fn known_children(&self) -> HashMap<String, Presentation> {
        self.children
            .keys()
            .map(|c| {
                let p = self.presentation.get(c).cloned().unwrap_or_default();
                (c.clone(), p)
            })
            .collect()
    }

    /// Follows a child session found earlier (a previous turn or recovery).
    pub fn adopt_child(&mut self, child: &str, presentation: Presentation) {
        if child == self.session_id {
            return;
        }
        self.children
            .entry(child.to_string())
            .or_insert_with(|| Translator::new(child));
        self.presentation.insert(child.to_string(), presentation);
    }

    /// Starts a turn of the same session. What was already said stays known, so an event that
    /// comes late or again does not repeat it.
    pub fn next_turn(&mut self) {
        self.reset();
        self.usage.clear();
        self.session_cost = None;
        self.tasks.clear();
        self.pending_user_text = None;
        for part in self.materialized.values_mut() {
            part.closed = true;
            part.emitted = String::new();
        }
    }

    /// True when an event of the child session `child` named `message`.
    pub fn child_saw(&self, child: &str, message: &str) -> bool {
        self.children
            .get(child)
            .is_some_and(|c| c.message_roles.contains_key(message))
    }

    /// Text that was missed while the event stream was down: an unfinished part shows nothing
    /// more until it is complete, as its next deltas do not follow what was shown.
    pub fn hold(&mut self, part: &Value) {
        let state = match s(part, "sessionID").filter(|c| *c != self.session_id) {
            Some(child) => match self.children.get_mut(child) {
                Some(state) => state,
                None => return,
            },
            None => self,
        };
        let text = matches!(s(part, "type"), Some("text" | "reasoning"));
        let (Some(id), true) = (s(part, "id"), text) else {
            return;
        };
        if part.pointer("/time/end").is_some() {
            return;
        }
        state
            .materialized
            .entry(id.to_string())
            .or_insert_with(|| Materialized {
                message_id: s(part, "messageID").unwrap_or("").into(),
                emitted: String::new(),
                closed: false,
                held: false,
            })
            .held = true;
    }

    fn reset(&mut self) {
        self.part_types.clear();
        self.compaction_messages.clear();
        self.compaction_parts.clear();
        self.suppress_assistant = false;
    }

    fn mine(&self, v: &Value) -> bool {
        s(v, "sessionID") == Some(self.session_id.as_str())
    }

    fn usage(&self) -> Option<Value> {
        (!self.usage.is_empty()).then(|| Value::Object(self.usage.clone()))
    }

    fn completed(&mut self) -> Value {
        self.reset();
        let mut e = event("turn_completed");
        if let Some(u) = self.usage() {
            e["usage"] = u;
        }
        e
    }

    /// `translateOpenCodeEvent`.
    pub fn translate(&mut self, ev: &Value) -> Vec<Action> {
        let mut out = Vec::new();
        let props = ev.get("properties").cloned().unwrap_or(Value::Null);
        let kind = s(ev, "type").unwrap_or("");
        if kind != "session.created" && kind != "session.updated" {
            if let Some(child) = event_session(&props)
                .filter(|c| *c != self.session_id && self.children.contains_key(*c))
                .map(str::to_owned)
            {
                self.child_event(&child, ev, &mut out);
                return out;
            }
        }
        match kind {
            "session.deleted" => {
                let info = props.get("info").cloned().unwrap_or(Value::Null);
                if let Some(child) = ne(&info, "id").filter(|c| self.children.contains_key(*c)) {
                    let child = child.to_string();
                    self.children.remove(&child);
                    self.presentation.remove(&child);
                    out.push(Action::Stream(subagent(
                        json!({ "type": "remove", "id": child }),
                    )));
                }
            }
            "session.created" | "session.updated" => {
                let info = props.get("info").cloned().unwrap_or(Value::Null);
                if s(&info, "id") == Some(self.session_id.as_str()) {
                    if let Some(cost) = positive(info.get("cost")) {
                        let total = self.session_cost.map_or(cost, |c| c.max(cost));
                        self.session_cost = Some(total);
                        self.usage.insert("totalCostUsd".into(), json!(total));
                    }
                } else if let Some(parent) = first_ne(&info, &["parentID", "parentId"]) {
                    // `isOpenCodeSessionTrackedByParent`: a child of this session
                    // or of a child it follows (grandchildren).
                    let tracked = parent == self.session_id || self.children.contains_key(&parent);
                    if let Some(child) = ne(&info, "id").map(str::to_owned).filter(|_| tracked) {
                        self.child_detected(&child, &info, &mut out);
                        if parent == self.session_id {
                            self.link_child(&child, &mut out);
                        }
                    }
                }
            }
            "message.updated" => self.message_updated(&props, &mut out),
            "message.part.updated" => self.part_updated(&props, &mut out),
            "message.part.delta" => self.part_delta(&props, &mut out),
            "permission.asked" if self.mine(&props) => {
                out.push(Action::Permission(permission_request(&props)));
            }
            "question.asked" if self.mine(&props) => {
                if let Some(r) = question_request(&props) {
                    out.push(Action::Permission(r));
                }
            }
            "todo.updated" if self.mine(&props) => {
                let todos = props
                    .get("todos")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                out.push(Action::Stream(timeline(todo_item(&todos))));
            }
            "session.compacted" if self.mine(&props) => {
                out.push(Action::Stream(timeline(
                    json!({ "type": "compaction", "status": "completed" }),
                )));
            }
            "session.idle" if self.mine(&props) => {
                let e = self.completed();
                out.push(Action::Stream(e));
            }
            "session.error" if self.mine(&props) => {
                self.reset();
                let error = props.get("error").cloned().unwrap_or(Value::Null);
                if s(&error, "name") == Some("MessageAbortedError") {
                    let mut e = event("turn_canceled");
                    e["reason"] = json!("interrupted");
                    out.push(Action::Stream(e));
                } else {
                    let mut e = event("turn_failed");
                    e["error"] = json!(error_message(&error));
                    out.push(Action::Stream(e));
                }
            }
            "session.status" if self.mine(&props) => {
                let status = props.get("status").cloned().unwrap_or(Value::Null);
                match s(&status, "type") {
                    Some("idle") => {
                        let e = self.completed();
                        out.push(Action::Stream(e));
                    }
                    Some("retry") => {
                        let attempt = status.get("attempt").cloned().unwrap_or(Value::Null);
                        let attempt = match attempt {
                            Value::String(a) => a,
                            other => other.to_string(),
                        };
                        let message = s(&status, "message").map(str::trim).unwrap_or("");
                        let text = if message.is_empty() {
                            format!("Provider retry (attempt {attempt})")
                        } else {
                            format!("Provider retry (attempt {attempt}): {message}")
                        };
                        out.push(Action::Stream(timeline(
                            json!({ "type": "error", "message": text }),
                        )));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        out
    }

    fn message_updated(&mut self, props: &Value, out: &mut Vec<Action>) {
        let info = props.get("info").unwrap_or(&Value::Null);
        if !self.mine(info) {
            return;
        }
        let id = s(info, "id").unwrap_or("").to_string();
        let role = s(info, "role").unwrap_or("").to_string();
        let seen = self.message_roles.insert(id.clone(), role.clone());
        if role == "user" {
            // `appendOpenCodeUserMessageUpdated`. One seen before is not this turn's prompt.
            if seen.is_none() && !self.echoed_users.contains(&id) {
                if let Some(text) = self
                    .pending_user_text
                    .take()
                    .filter(|t| !t.trim().is_empty())
                {
                    self.echoed_users.insert(id.clone());
                    out.push(Action::Stream(timeline(
                        json!({ "type": "user_message", "text": text, "messageId": id }),
                    )));
                }
            }
            return;
        }
        if role != "assistant" {
            return;
        }
        if is_compaction_summary(info) {
            self.compaction_messages.insert(id);
            return;
        }
        if let (Some(provider), Some(model)) = (s(info, "providerID"), s(info, "modelID")) {
            self.model = Some(format!("{provider}/{model}"));
        }
        if self.structured_messages.contains(&id) || info.pointer("/time/completed").is_none() {
            return;
        }
        if let Some(text) = structured_text(info.get("structured")) {
            self.structured_messages.insert(id.clone());
            out.push(Action::Stream(timeline(
                json!({ "type": "assistant_message", "text": text, "messageId": id }),
            )));
        }
    }

    fn part_updated(&mut self, props: &Value, out: &mut Vec<Action>) {
        let part = props.get("part").unwrap_or(&Value::Null);
        if is_todo_write(part) || !self.mine(part) {
            return;
        }
        let id = s(part, "id").unwrap_or("").to_string();
        let message = s(part, "messageID").unwrap_or("").to_string();
        let kind = s(part, "type").unwrap_or("").to_string();
        self.part_types.insert(id.clone(), kind.clone());
        if self.compaction_messages.contains(&message) {
            return;
        }
        let role = self.message_roles.get(&message).map(String::as_str);
        match kind.as_str() {
            "text" | "reasoning" => {
                if role == Some("user") || part.pointer("/time/end").is_none() {
                    return;
                }
                let text = s(part, "text").unwrap_or("");
                let suffix = match self.materialized.get(&id) {
                    Some(m) if m.closed => return,
                    Some(m) if m.message_id == message => {
                        if !text.starts_with(&m.emitted) {
                            return;
                        }
                        text[m.emitted.len()..].to_string()
                    }
                    _ => text.to_string(),
                };
                self.materialized.insert(
                    id,
                    Materialized {
                        message_id: message.clone(),
                        emitted: String::new(),
                        closed: true,
                        held: false,
                    },
                );
                if kind == "text" && self.suppress_assistant {
                    return;
                }
                if !suffix.is_empty() {
                    let item = if kind == "text" {
                        json!({ "type": "assistant_message", "text": suffix, "messageId": message })
                    } else {
                        json!({ "type": "reasoning", "text": suffix })
                    };
                    out.push(Action::Stream(timeline(item)));
                }
            }
            "tool" => {
                if let Some(item) = tool_call(part) {
                    let item = self.register_task(item);
                    out.push(Action::Stream(timeline(item.clone())));
                    if let Some(c) = sub_text(item["detail"].get("childSessionId")) {
                        self.link_presentation(&c, &item, out);
                    }
                }
            }
            "compaction" => {
                if self.compaction_parts.insert(id) {
                    let trigger = if part.get("auto").and_then(Value::as_bool) == Some(true) {
                        "auto"
                    } else {
                        "manual"
                    };
                    out.push(Action::Stream(timeline(
                        json!({ "type": "compaction", "status": "loading", "trigger": trigger }),
                    )));
                }
            }
            "step-finish" => {
                // Read again after a gap in the events: counted already.
                if !self.finished_steps.insert(id) {
                    return;
                }
                if let Some(cost) = positive(part.get("cost")) {
                    self.session_cost = Some(self.session_cost.unwrap_or(0.0) + cost);
                }
                self.merge_step_usage(part);
                if let Some(u) = self.usage() {
                    let mut e = event("usage_updated");
                    e["usage"] = u;
                    out.push(Action::Stream(e));
                }
            }
            _ => {}
        }
    }

    /// `mergeOpenCodeStepFinishUsage`.
    fn merge_step_usage(&mut self, part: &Value) {
        let tokens = part.get("tokens").cloned().unwrap_or(Value::Null);
        let input = positive(tokens.get("input"));
        let output = positive(tokens.get("output"));
        let reasoning = positive(tokens.get("reasoning"));
        let cache_read = positive(tokens.pointer("/cache/read"));
        let cache_write = positive(tokens.pointer("/cache/write"));
        let total = [input, output, reasoning, cache_read, cache_write]
            .iter()
            .map(|v| v.unwrap_or(0.0))
            .sum::<f64>();
        for (key, v) in [
            ("inputTokens", input),
            ("cachedInputTokens", cache_read),
            ("outputTokens", output),
        ] {
            if let Some(n) = v {
                self.usage.insert(key.into(), json!(n));
            }
        }
        if total > 0.0 {
            self.usage
                .insert("contextWindowUsedTokens".into(), json!(total));
        }
        let windows = self.windows.lock().unwrap();
        match self.model.as_ref().and_then(|m| windows.get(m)) {
            Some(max) => {
                self.usage
                    .insert("contextWindowMaxTokens".into(), json!(max));
            }
            None => {
                self.usage.remove("contextWindowMaxTokens");
            }
        }
        drop(windows);
        if let Some(cost) = positive(part.get("cost")) {
            let previous = self
                .usage
                .get("totalCostUsd")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let value = self.session_cost.unwrap_or(previous + cost);
            self.usage.insert("totalCostUsd".into(), json!(value));
        }
    }

    fn part_delta(&mut self, props: &Value, out: &mut Vec<Action>) {
        if !self.mine(props) {
            return;
        }
        let (Some(field), Some(delta)) = (ne(props, "field"), s(props, "delta")) else {
            return;
        };
        if delta.is_empty() {
            return;
        }
        let message = s(props, "messageID").unwrap_or("").to_string();
        let part = s(props, "partID").map(str::to_owned);
        let reasoning = field == "reasoning"
            || part
                .as_ref()
                .and_then(|p| self.part_types.get(p))
                .is_some_and(|t| t == "reasoning");
        if !message.is_empty() && self.compaction_messages.contains(&message) {
            return;
        }
        if reasoning {
            if self.materialize(part.as_deref(), &message, delta) {
                out.push(Action::Stream(timeline(
                    json!({ "type": "reasoning", "text": delta }),
                )));
            }
            return;
        }
        if field != "text"
            || self.suppress_assistant
            || self.message_roles.get(&message).map(String::as_str) == Some("user")
        {
            return;
        }
        let target = if message.is_empty() {
            part.clone().unwrap_or_default()
        } else {
            message
        };
        if target.is_empty() {
            return;
        }
        if self.materialize(part.as_deref(), &target, delta) {
            out.push(Action::Stream(timeline(
                json!({ "type": "assistant_message", "text": delta, "messageId": target }),
            )));
        }
    }

    /// `registerOpenCodeSubAgentToolCall`: remembers a `task` call and fills in
    /// the child session linked to it.
    fn register_task(&mut self, mut item: Value) -> Value {
        if item["detail"]["type"] != "sub_agent" {
            return item;
        }
        let call = s(&item, "callId").unwrap_or("").to_string();
        let linked = self.tasks.get(&call).and_then(|(_, c)| c.clone());
        let child = sub_text(item["detail"].get("childSessionId")).or(linked);
        if let Some(c) = &child {
            item["detail"]["childSessionId"] = json!(c);
        }
        self.tasks.insert(call, (item.clone(), child.clone()));
        item
    }

    /// `appendOpenCodeChildSessionDetected`: the first sighting of a child
    /// session becomes a running descriptor.
    fn child_detected(&mut self, child: &str, info: &Value, out: &mut Vec<Action>) {
        if child == self.session_id || self.children.contains_key(child) {
            return;
        }
        self.children
            .insert(child.to_string(), Translator::new(child));
        let presentation = self.presentation.entry(child.to_string()).or_default();
        out.push(Action::Stream(detected_upsert(
            info,
            presentation,
            Some("running"),
        )));
    }

    /// `appendOpenCodeSubAgentLinkPresentation`: the `task` call's identity onto
    /// the child descriptor, once, without a status.
    fn link_presentation(&mut self, child: &str, task: &Value, out: &mut Vec<Action>) {
        let call = s(task, "callId").unwrap_or("").to_string();
        if !self.children.contains_key(child) {
            return;
        }
        let presentation = self.presentation.entry(child.to_string()).or_default();
        if presentation.linked_tool_call.as_deref() == Some(call.as_str()) {
            return;
        }
        presentation.linked_tool_call = Some(call);
        let mut e = json!({ "type": "upsert", "id": child, "toolCallId": task["callId"] });
        let kind = sub_text(task["detail"].get("subAgentType"));
        if let Some(t) = &kind {
            presentation.title_emitted = true;
            e["title"] = json!(t);
        }
        if let Some(d) = sub_text(task["detail"].get("description")) {
            presentation.description_from_link = true;
            e["description"] = json!(d);
        }
        let subtitle = presentation.fold(Facts {
            agent_name: kind,
            ..Facts::default()
        });
        if let Some(st) = subtitle {
            e["subtitle"] = json!(st);
        }
        out.push(Action::Stream(subagent(e)));
    }

    /// `translateProviderSubagentEvent`: a child session's event, translated in
    /// its own state, as subagent timeline rows and status upserts.
    fn child_event(&mut self, child: &str, ev: &Value, out: &mut Vec<Action>) {
        let Some(state) = self.children.get_mut(child) else {
            return;
        };
        let translated = state.translate(ev);
        let presentation = self.presentation.entry(child.to_string()).or_default();
        let mut running = false;
        let mut mark_running = |out: &mut Vec<Action>, p: &mut Presentation| {
            if !running {
                running = true;
                p.status = Some("running".into());
                out.push(Action::Stream(status_upsert(child, "running")));
            }
        };
        if s(ev, "type") == Some("session.status")
            && ev.pointer("/properties/status/type") == Some(&json!("busy"))
        {
            mark_running(out, presentation);
        }
        // `appendChildAssistantPresentationUpsert`.
        if s(ev, "type") == Some("message.updated") {
            let info = ev.pointer("/properties/info").unwrap_or(&Value::Null);
            if s(info, "sessionID") == Some(child) && s(info, "role") == Some("assistant") {
                if let Some(e) = presentation.assistant_upsert(child, info) {
                    out.push(Action::Stream(e));
                }
            }
        }
        for action in translated {
            match action {
                Action::Stream(e) => match s(&e, "type").unwrap_or("") {
                    "timeline" => {
                        mark_running(out, presentation);
                        let mut row = json!({ "type": "timeline", "id": child, "item": e["item"] });
                        if let Some(ts) = e.get("timestamp").filter(|t| t.is_string()) {
                            row["timestamp"] = ts.clone();
                        }
                        out.push(Action::Stream(subagent(row)));
                    }
                    "turn_started" => mark_running(out, presentation),
                    kind @ ("turn_completed" | "turn_failed" | "turn_canceled") => {
                        let status = match kind {
                            "turn_completed" => "completed",
                            "turn_failed" => "failed",
                            _ => "canceled",
                        };
                        presentation.status = Some(status.into());
                        out.push(Action::Stream(status_upsert(child, status)));
                    }
                    _ => {}
                },
                Action::Permission(request) if request["kind"] == "question" => {
                    out.push(Action::Permission(request));
                }
                Action::Permission(_) => {}
            }
        }
    }

    /// `appendOpenCodeSubAgentChildSessionLinked`: a child session of this one
    /// belongs to the only running `task` call not linked yet.
    fn link_child(&mut self, child: &str, out: &mut Vec<Action>) {
        if self
            .tasks
            .values()
            .any(|(_, c)| c.as_deref() == Some(child))
        {
            return;
        }
        let waiting: Vec<String> = self
            .tasks
            .iter()
            .filter(|(_, (item, c))| c.is_none() && item["status"] == "running")
            .map(|(k, _)| k.clone())
            .collect();
        let [call] = waiting.as_slice() else {
            return;
        };
        if let Some((item, linked)) = self.tasks.get_mut(call) {
            *linked = Some(child.to_string());
            item["detail"]["childSessionId"] = json!(child);
            let item = item.clone();
            out.push(Action::Stream(timeline(item.clone())));
            self.link_presentation(child, &item, out);
        }
    }

    fn materialize(&mut self, part: Option<&str>, message: &str, delta: &str) -> bool {
        let Some(part) = part else { return true };
        let previous = self.materialized.get(part);
        if previous.is_some_and(|m| m.closed || m.held) {
            return false;
        }
        let emitted = format!("{}{delta}", previous.map_or("", |m| m.emitted.as_str()));
        self.materialized.insert(
            part.into(),
            Materialized {
                message_id: message.into(),
                emitted,
                closed: false,
                held: false,
            },
        );
        true
    }
}

/// `toDiagnosticErrorMessage` for OpenCode's `{ name, data: { message } }` errors.
pub fn error_message(error: &Value) -> String {
    match error {
        Value::String(t) => t.clone(),
        Value::Null => "OpenCode session failed".into(),
        _ => error
            .pointer("/data/message")
            .and_then(Value::as_str)
            .or_else(|| s(error, "message"))
            .or_else(|| s(error, "name"))
            .map(str::to_owned)
            .unwrap_or_else(|| error.to_string()),
    }
}

fn is_compaction_summary(info: &Value) -> bool {
    s(info, "role") == Some("assistant")
        && (info.get("summary").and_then(Value::as_bool) == Some(true)
            || s(info, "mode") == Some("compaction")
            || s(info, "agent") == Some("compaction"))
}

/// `stringifyStructuredAssistantMessage`.
fn structured_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::String(t) => (!t.trim().is_empty()).then(|| t.clone()),
        other => serde_json::to_string_pretty(other).ok(),
    }
}

// ---------------------------------------------------------------------------
// History

/// `buildOpenCodeReplayTimelineEvents` over `session.messages`: timeline items,
/// oldest first (replay timestamps are not carried).
/// `filterOpenCodeRevertedMessages`: the messages before a whole-message
/// revert point (`session.revert`); all of them for none, a part revert or an
/// unknown message.
pub fn unreverted(messages: Value, revert: Option<&Value>) -> Value {
    let Some(target) = revert
        .filter(|r| r.get("partID").and_then(Value::as_str).is_none())
        .and_then(|r| r.get("messageID"))
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
    else {
        return messages;
    };
    match messages.as_array().and_then(|list| {
        list.iter()
            .position(|m| m.pointer("/info/id").and_then(Value::as_str) == Some(target))
            .map(|i| Value::Array(list[..i].to_vec()))
    }) {
        Some(kept) => kept,
        None => messages,
    }
}

pub fn history_items(messages: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    for message in messages.as_array().into_iter().flatten() {
        let info = message.get("info").unwrap_or(&Value::Null);
        let parts = message
            .get("parts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if is_compaction_summary(info) {
            continue;
        }
        let id = s(info, "id").unwrap_or("");
        if s(info, "role") == Some("user") {
            let text: String = parts
                .iter()
                .filter(|p| s(p, "type") == Some("text"))
                .filter_map(|p| s(p, "text"))
                .collect();
            if !text.is_empty() {
                out.push(json!({ "type": "user_message", "text": text, "messageId": id }));
            }
            continue;
        }
        let mut had_text = false;
        for part in &parts {
            let text = ne(part, "text");
            let item = match s(part, "type") {
                Some("text") if text.is_some() => {
                    had_text = true;
                    Some(json!({ "type": "assistant_message", "text": text, "messageId": id }))
                }
                Some("reasoning") if text.is_some() => {
                    Some(json!({ "type": "reasoning", "text": text }))
                }
                Some("tool") if is_todo_write(part) => {
                    let state = part.get("state").unwrap_or(&Value::Null);
                    ["input", "output", "metadata"]
                        .iter()
                        .find_map(|k| todo_items(state.get(*k)?))
                        .map(|t| todo_item(&t))
                }
                Some("tool") => tool_call(part),
                _ => None,
            };
            if let Some(item) = item {
                out.push(item);
            }
        }
        if !had_text {
            if let Some(text) = structured_text(info.get("structured")) {
                out.push(json!({ "type": "assistant_message", "text": text, "messageId": id }));
            }
        }
    }
    out
}
