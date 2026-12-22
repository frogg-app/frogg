//! Sub-agent child-thread routing (`registerSubAgentToolCall`,
//! `dispatchSubAgentNotification` and `emitSubAgentActivityUpdate` in
//! `codex-app-server-agent.ts`).
//!
//! A `collabAgentToolCall` (or `subAgentActivity`) item names the child threads
//! it spawned. Notifications from those threads fold into the parent tool call:
//! their items become its curated `detail.log`, and each one is also streamed
//! as a `provider_subagent` event keyed by the child thread id. Notifications
//! from a child thread that is not known yet are buffered until its tool call
//! arrives.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::{mapper, TurnMapper};

const MAX_PENDING_THREADS: usize = 32;
const MAX_PENDING_PER_THREAD: usize = 128;

/// `CodexSubAgentCallState`.
#[derive(Debug, Default, Clone)]
pub struct SubCall {
    tool_call: Value,
    parent: Option<String>,
    threads: Vec<String>,
    order: Vec<String>,
    items: HashMap<String, Value>,
    activity_ids: HashSet<String>,
}

/// Sub-agent routes of one agent; outlives a turn (children can keep running).
#[derive(Debug, Default)]
pub struct SubAgents {
    calls: HashMap<String, SubCall>,
    by_thread: HashMap<String, String>,
    pending: Vec<(String, Vec<(String, Value)>)>,
    user_keys: HashSet<String>,
}

impl SubAgents {
    pub fn call_for(&self, thread: &str) -> Option<String> {
        self.by_thread.get(thread).cloned()
    }

    pub fn clear_pending(&mut self) {
        self.pending.clear();
        self.user_keys.clear();
    }

    fn buffer(&mut self, thread: &str, method: &str, params: &Value) {
        let index = match self.pending.iter().position(|(t, _)| t == thread) {
            Some(i) => i,
            None => {
                if self.pending.len() >= MAX_PENDING_THREADS {
                    self.pending.remove(0);
                }
                self.pending.push((thread.to_string(), Vec::new()));
                self.pending.len() - 1
            }
        };
        let queue = &mut self.pending[index].1;
        if queue.len() >= MAX_PENDING_PER_THREAD {
            queue.remove(0);
        }
        queue.push((method.to_string(), params.clone()));
    }
}

fn is_terminal_status(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "canceled")
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

impl TurnMapper {
    /// Routes a notification from a thread that is not the agent's own.
    pub(super) fn on_child_notification(
        &mut self,
        thread: &str,
        method: &str,
        params: &Value,
        out: &mut Vec<Value>,
    ) {
        match self.subs.call_for(thread) {
            Some(call) => self.dispatch_child(&call, thread, method, params, out),
            None => self.subs.buffer(thread, method, params),
        }
    }

    fn dispatch_child(
        &mut self,
        call: &str,
        thread: &str,
        method: &str,
        params: &Value,
        out: &mut Vec<Value>,
    ) {
        match method {
            "thread/started" | "turn/started" => self.update_sub(call, Some("running"), true, out),
            "turn/completed" => {
                let status = match params.pointer("/turn/status").and_then(Value::as_str) {
                    Some("failed") => "failed",
                    Some("interrupted") => "canceled",
                    _ => "completed",
                };
                self.update_sub(call, Some(status), false, out);
            }
            "item/agentMessage/delta" | "item/reasoning/summaryTextDelta" => {
                let (Some(item), Some(delta)) = (str_of(params, "itemId"), str_of(params, "delta"))
                else {
                    return;
                };
                let message = method == "item/agentMessage/delta";
                let store = if message {
                    &mut self.agent_messages
                } else {
                    &mut self.reasoning
                };
                let full = store.entry(item.into()).or_default();
                full.push_str(delta);
                let full = full.clone();
                let (row, whole) = if message {
                    (
                        json!({ "type": "assistant_message", "messageId": item, "text": delta }),
                        json!({ "type": "assistant_message", "messageId": item, "text": full }),
                    )
                } else {
                    (
                        json!({ "type": "reasoning", "text": delta }),
                        json!({ "type": "reasoning", "text": full }),
                    )
                };
                out.push(self.subagent_timeline(thread, row));
                self.upsert_child(call, item, whole);
                self.update_sub(call, Some("running"), false, out);
            }
            "item/started" | "item/completed" => {
                let Some(item) = params.get("item") else {
                    return;
                };
                let completed = method == "item/completed";
                let kind = mapper::normalize_item_type(
                    item.get("type").and_then(Value::as_str).unwrap_or(""),
                );
                let id = str_of(item, "id").map(str::to_owned);
                if kind == "userMessage" {
                    self.child_user_message(call, thread, item, out);
                    return;
                }
                if kind == "contextCompaction" {
                    if let Some(id) = &id {
                        let status = if completed { "completed" } else { "loading" };
                        self.upsert_child(
                            call,
                            id,
                            json!({ "type": "compaction", "status": status }),
                        );
                    }
                    self.update_sub(call, None, false, out);
                    return;
                }
                if !completed && self.registered_activity(item, out) {
                    return;
                }
                let Some(row) = mapper::thread_item_to_timeline(item, false, self.cwd.as_deref())
                else {
                    return;
                };
                let is_tool = row.get("type").and_then(Value::as_str) == Some("tool_call");
                if !completed && !is_tool {
                    return;
                }
                let children = if is_tool {
                    self.register_sub(&row, item, Some(call), out)
                } else {
                    Vec::new()
                };
                if completed {
                    self.child_item_completed(call, thread, id.as_deref(), row, out);
                    for image in mapper::tool_result_images(item) {
                        out.push(self.subagent_timeline(thread, image));
                    }
                } else {
                    out.push(self.subagent_timeline(thread, row.clone()));
                    if let Some(id) = &id {
                        self.upsert_child(call, id, row);
                    }
                    self.update_sub(call, Some("running"), false, out);
                }
                self.replay(&children, out);
            }
            // Aggregate child telemetry stays out of the root timeline.
            _ => {}
        }
    }

    fn child_item_completed(
        &mut self,
        call: &str,
        thread: &str,
        id: Option<&str>,
        mut row: Value,
        out: &mut Vec<Value>,
    ) {
        let kind = row["type"].as_str().unwrap_or("").to_string();
        let streamed = id.and_then(|id| match kind.as_str() {
            "assistant_message" => self.agent_messages.remove(id),
            "reasoning" => self.reasoning.remove(id),
            _ => None,
        });
        match &streamed {
            Some(text) => {
                let full = row["text"].as_str().unwrap_or("").to_string();
                if let Some(suffix) = full.strip_prefix(text.as_str()) {
                    if !suffix.is_empty() {
                        let mut tail = row.clone();
                        tail["text"] = json!(suffix);
                        out.push(self.subagent_timeline(thread, tail));
                    }
                }
                if full.is_empty() {
                    row["text"] = json!(text);
                }
            }
            None => out.push(self.subagent_timeline(thread, row.clone())),
        }
        if let Some(id) = id {
            self.upsert_child(call, id, row);
        }
        self.update_sub(call, None, false, out);
    }

    fn child_user_message(&mut self, call: &str, thread: &str, item: &Value, out: &mut Vec<Value>) {
        let Some(row) = mapper::thread_item_to_timeline(item, true, self.cwd.as_deref()) else {
            return;
        };
        let Some(message) = str_of(item, "id")
            .or_else(|| str_of(&row, "messageId"))
            .map(str::to_owned)
        else {
            return;
        };
        if !self.subs.user_keys.insert(format!("{thread}:{message}")) {
            return;
        }
        out.push(self.subagent_timeline(thread, row.clone()));
        if str_of(item, "id").is_some() {
            self.upsert_child(call, &message, row);
        }
        self.update_sub(call, Some("running"), false, out);
    }

    /// `handleRegisteredSubAgentActivity`: a `subAgentActivity` item for a known
    /// child updates its call rather than adding a row.
    pub(super) fn registered_activity(&mut self, item: &Value, out: &mut Vec<Value>) -> bool {
        let kind =
            mapper::normalize_item_type(item.get("type").and_then(Value::as_str).unwrap_or(""));
        if kind != "subAgentActivity" {
            return false;
        }
        let Some(thread) = str_of(item, "agentThreadId") else {
            return false;
        };
        let Some(call) = self.subs.call_for(thread) else {
            return false;
        };
        let Some(state) = self.subs.calls.get_mut(&call) else {
            return false;
        };
        if let Some(id) = str_of(item, "id") {
            if !state.activity_ids.insert(id.to_string()) {
                return true;
            }
        }
        if let Some(activity) = mapper::tool_call_from_item(item, self.cwd.as_deref()) {
            if let Some(t) = activity.pointer("/detail/subAgentType") {
                state.tool_call["detail"]["subAgentType"] = t.clone();
            }
        }
        let current = state.tool_call["status"].as_str().unwrap_or("").to_string();
        let status = if str_of(item, "kind") == Some("interrupted") {
            Some("canceled")
        } else if is_terminal_status(&current) {
            None
        } else {
            Some("running")
        };
        self.update_sub(&call, status, false, out);
        true
    }

    /// `registerSubAgentToolCall`: returns the child threads it routes.
    pub(super) fn register_sub(
        &mut self,
        row: &Value,
        raw: &Value,
        parent: Option<&str>,
        out: &mut Vec<Value>,
    ) -> Vec<String> {
        if row.pointer("/detail/type").and_then(Value::as_str) != Some("sub_agent") {
            return Vec::new();
        }
        let Some(call) = str_of(row, "callId").map(str::to_owned) else {
            return Vec::new();
        };
        let state = self.subs.calls.entry(call.clone()).or_default();
        let previous_log = state
            .tool_call
            .pointer("/detail/log")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut next = row.clone();
        if next
            .pointer("/detail/log")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            next["detail"]["log"] = json!(previous_log);
        }
        state.tool_call = next;
        if state.parent.is_none() {
            state.parent = parent.map(str::to_owned);
        }
        if mapper::normalize_item_type(raw.get("type").and_then(Value::as_str).unwrap_or(""))
            == "subAgentActivity"
        {
            if let Some(id) = str_of(raw, "id") {
                state.activity_ids.insert(id.to_string());
            }
        }
        let mut children: Vec<String> = raw
            .get("receiverThreadIds")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(t) = str_of(raw, "agentThreadId") {
            children.push(t.to_string());
        }
        let mut seen = HashSet::new();
        children.retain(|t| *t != self.thread_id && seen.insert(t.clone()));
        let status = row["status"].as_str().unwrap_or("running").to_string();
        for thread in &children {
            self.subs.by_thread.insert(thread.clone(), call.clone());
            let state = self.subs.calls.get_mut(&call).unwrap();
            if !state.threads.contains(thread) {
                state.threads.push(thread.clone());
            }
            let state = state.clone();
            out.push(self.subagent_upsert(thread, &call, &state, &status));
        }
        children
    }

    /// A registered sub-agent row with its folded log (the raw item has none).
    pub(super) fn with_sub_log(&self, row: Value) -> Value {
        let call = row.get("callId").and_then(Value::as_str).unwrap_or("");
        match self.subs.calls.get(call) {
            Some(state)
                if row.pointer("/detail/type").and_then(Value::as_str) == Some("sub_agent") =>
            {
                state.tool_call.clone()
            }
            _ => row,
        }
    }

    /// `replayPendingSubAgentNotifications`.
    pub(super) fn replay(&mut self, threads: &[String], out: &mut Vec<Value>) {
        for thread in threads {
            let Some(index) = self.subs.pending.iter().position(|(t, _)| t == thread) else {
                continue;
            };
            let (_, queue) = self.subs.pending.remove(index);
            let Some(call) = self.subs.call_for(thread) else {
                continue;
            };
            for (method, params) in queue {
                self.dispatch_child(&call, thread, &method, &params, out);
            }
        }
    }

    fn upsert_child(&mut self, call: &str, item_id: &str, item: Value) {
        if let Some(state) = self.subs.calls.get_mut(call) {
            if !state.items.contains_key(item_id) {
                state.order.push(item_id.to_string());
            }
            state.items.insert(item_id.to_string(), item);
        }
    }

    /// `emitSubAgentActivityUpdate`.
    fn update_sub(&mut self, call: &str, status: Option<&str>, reopen: bool, out: &mut Vec<Value>) {
        let Some(state) = self.subs.calls.get(call) else {
            return;
        };
        if state
            .tool_call
            .pointer("/detail/type")
            .and_then(Value::as_str)
            != Some("sub_agent")
        {
            return;
        }
        let children: Vec<Value> = state
            .order
            .iter()
            .filter_map(|id| state.items.get(id).cloned())
            .collect();
        let log = if children.is_empty() {
            String::new()
        } else {
            curate(&children)
        };
        let current = state.tool_call["status"]
            .as_str()
            .unwrap_or("running")
            .to_string();
        let mut resolved = status.map(str::to_owned).unwrap_or(current.clone());
        if status == Some("running") && !reopen && is_terminal_status(&current) {
            resolved = current;
        }
        let threads = state.threads.clone();
        let parent = state.parent.clone();
        let mut next = state.tool_call.clone();
        next["detail"]["log"] = json!(log);
        next["status"] = json!(resolved);
        next["error"] = if resolved == "failed" {
            match state.tool_call.get("error") {
                Some(e) if !e.is_null() => e.clone(),
                _ => json!({ "message": "Sub-agent failed" }),
            }
        } else {
            Value::Null
        };
        let state = self.subs.calls.get_mut(call).unwrap();
        state.tool_call = next.clone();
        let snapshot = state.clone();
        for thread in &threads {
            out.push(self.subagent_upsert(thread, call, &snapshot, &resolved));
        }
        match parent {
            Some(parent) if parent != call => {
                self.upsert_child(&parent, call, next);
                self.update_sub(&parent, None, false, out);
            }
            _ => out.push(super::timeline(&self.provider, next)),
        }
    }

    fn subagent_upsert(&self, thread: &str, call: &str, state: &SubCall, status: &str) -> Value {
        let detail = &state.tool_call["detail"];
        let status = match status {
            "completed" | "failed" | "canceled" => status,
            _ => "running",
        };
        json!({
            "type": "provider_subagent", "provider": self.provider,
            "event": {
                "type": "upsert", "id": thread,
                "title": detail.get("subAgentType").and_then(Value::as_str).unwrap_or("Codex subagent"),
                "description": detail.get("description").cloned().unwrap_or(Value::Null),
                "status": status, "toolCallId": call,
            },
        })
    }

    pub(super) fn subagent_timeline(&self, thread: &str, item: Value) -> Value {
        json!({
            "type": "provider_subagent", "provider": self.provider,
            "event": { "type": "timeline", "id": thread, "item": item },
        })
    }
}

/// A condensed `curateAgentActivity(..., { labelAssistantMessages: true })`:
/// one line per user message, tool call, task list, error or compaction, with
/// assistant text and thoughts grouped between them.
pub fn curate(items: &[Value]) -> String {
    let mut entries: Vec<String> = Vec::new();
    let mut message = String::new();
    let mut thought = String::new();
    fn append(buffer: &mut String, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(text);
    }
    fn flush(entries: &mut Vec<String>, message: &mut String, thought: &mut String) {
        if !message.trim().is_empty() {
            entries.push(format!("[Assistant] {}", message.trim()));
        }
        if !thought.trim().is_empty() {
            entries.push(format!("[Thought] {}", thought.trim()));
        }
        message.clear();
        thought.clear();
    }
    for item in items {
        let text = item.get("text").and_then(Value::as_str).unwrap_or("");
        match item.get("type").and_then(Value::as_str).unwrap_or("") {
            "user_message" => {
                flush(&mut entries, &mut message, &mut thought);
                entries.push(format!("[User] {}", text.trim()));
            }
            // Streamed messages arrive as growing snapshots of one id; keep the latest.
            "assistant_message" => append(&mut message, text),
            "reasoning" => append(&mut thought, text),
            "tool_call" => {
                flush(&mut entries, &mut message, &mut thought);
                let (name, summary) = tool_display(item);
                entries.push(match summary {
                    Some(s) => format!("[{name}] {s}"),
                    None => format!("[{name}]"),
                });
                if let Some(log) = item.pointer("/detail/log").and_then(Value::as_str) {
                    if item.pointer("/detail/type").and_then(Value::as_str) == Some("sub_agent")
                        && !log.trim().is_empty()
                    {
                        entries.push(log.trim().to_string());
                    }
                }
            }
            "todo" => {
                flush(&mut entries, &mut message, &mut thought);
                entries.push("[Tasks]".into());
                for entry in item
                    .get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let done = entry.get("completed").and_then(Value::as_bool) == Some(true);
                    let text = entry.get("text").and_then(Value::as_str).unwrap_or("");
                    entries.push(format!("- [{}] {text}", if done { "x" } else { " " }));
                }
            }
            "error" => {
                flush(&mut entries, &mut message, &mut thought);
                let m = item.get("message").and_then(Value::as_str).unwrap_or("");
                entries.push(format!("[Error] {m}"));
            }
            "compaction" => {
                flush(&mut entries, &mut message, &mut thought);
                entries.push("[Compacted]".into());
            }
            _ => {}
        }
    }
    flush(&mut entries, &mut message, &mut thought);
    if entries.is_empty() {
        "No activity to display.".into()
    } else {
        entries.join("\n")
    }
}

fn summarize(text: &str) -> Option<String> {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return None;
    }
    if normalized.chars().count() <= 200 {
        return Some(normalized);
    }
    Some(format!(
        "{}...",
        normalized.chars().take(197).collect::<String>()
    ))
}

/// The display name and one-line summary of a tool call.
fn tool_display(item: &Value) -> (String, Option<String>) {
    let detail = &item["detail"];
    let get = |k: &str| detail.get(k).and_then(Value::as_str).unwrap_or("");
    let name = item.get("name").and_then(Value::as_str).unwrap_or("Tool");
    match get("type") {
        "shell" => ("Shell".into(), summarize(get("command"))),
        "edit" => ("Edit".into(), summarize(get("filePath"))),
        "write" => ("Write".into(), summarize(get("filePath"))),
        "read" => ("Read".into(), summarize(get("filePath"))),
        "search" => ("Search".into(), summarize(get("query"))),
        "plan" => ("Plan".into(), None),
        "sub_agent" => {
            let kind = get("subAgentType");
            (
                if kind.is_empty() {
                    "Sub-agent".into()
                } else {
                    kind.into()
                },
                summarize(get("description")),
            )
        }
        _ => (name.to_string(), None),
    }
}
