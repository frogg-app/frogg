//! A stored thread as history (`loadCodexThreadHistoryTimeline` and
//! `loadPersistedSubAgentHistories` in `codex-app-server-agent.ts`): the timeline items with
//! their own times (`_ts`), and the sub-agents' transcripts as `provider_subagent` events.

use std::collections::{HashSet, VecDeque};

use serde_json::{json, Value};

use super::{mapper, CodexLaunch, RpcProcess, TurnMapper, HISTORY_TIMEOUT};
use crate::agents::claude_history::replay_timestamp;

const MAX_THREADS: usize = 100;

fn first_time(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| replay_timestamp(v.get(*k)))
}

/// The item's own time, else when its turn began (a prompt) or ended.
fn item_time(turn: &Value, item: &Value, row: &Value) -> Option<String> {
    first_time(item, &["timestamp", "createdAt", "created_at"]).or_else(|| {
        let started = first_time(turn, &["startedAt", "started_at"]);
        let completed = first_time(turn, &["completedAt", "completed_at"]);
        if row["type"] == "user_message" {
            started.or(completed)
        } else {
            completed.or(started)
        }
    })
}

/// A `subAgentActivity` item's child thread and kind (`readCodexSubAgentActivity`).
fn activity(item: &Value) -> Option<(&str, &str)> {
    let kind = item.get("type").and_then(Value::as_str)?;
    if mapper::normalize_item_type(kind) != "subAgentActivity" {
        return None;
    }
    let kind = item.get("kind").and_then(Value::as_str)?;
    matches!(kind, "started" | "interacted" | "interrupted")
        .then_some((item.get("agentThreadId").and_then(Value::as_str)?, kind))
}

/// The child threads an item started (`readCodexHistoricalSubAgentThreadIds`).
fn child_threads(item: &Value) -> Vec<String> {
    if let Some((thread, _)) = activity(item) {
        return vec![thread.to_owned()];
    }
    let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
    if mapper::normalize_item_type(kind) != "collabAgentToolCall" {
        return Vec::new();
    }
    let threads = item.get("receiverThreadIds").and_then(Value::as_array);
    let threads = threads.into_iter().flatten().filter_map(Value::as_str);
    threads
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

/// What is stored has ended: only an explicit interruption is anything but completed.
fn settle(row: &mut Value, kind: &str) {
    let canceled = kind == "interrupted";
    row["status"] = json!(if canceled { "canceled" } else { "completed" });
    row["error"] = Value::Null;
}

/// A `thread/read` response's timeline items, and the row that stands for each child thread.
fn rows(response: &Value) -> (Vec<Value>, Vec<(String, usize)>) {
    let mut rows: Vec<Value> = Vec::new();
    let mut children: Vec<(String, usize)> = Vec::new();
    let turns = response.pointer("/thread/turns").and_then(Value::as_array);
    for turn in turns.into_iter().flatten() {
        let items = turn.get("items").and_then(Value::as_array);
        for item in items.into_iter().flatten() {
            let Some(mut row) = mapper::thread_item_to_timeline(item, true, None) else {
                continue;
            };
            if let Some((thread, kind)) = activity(item) {
                // News of a child that already has a row updates that row.
                if let Some((_, at)) = children.iter().find(|(t, _)| t == thread) {
                    let known = &mut rows[*at];
                    settle(known, kind);
                    if let Some(name) = row.pointer("/detail/subAgentType") {
                        known["detail"]["subAgentType"] = name.clone();
                    }
                    continue;
                }
                settle(&mut row, kind);
            }
            if let Some(time) = item_time(turn, item, &row) {
                row["_ts"] = json!(time);
            }
            rows.push(row);
            for thread in child_threads(item) {
                children.retain(|(t, _)| *t != thread);
                children.push((thread, rows.len() - 1));
            }
            for mut image in mapper::tool_result_images(item) {
                if let Some(time) = item_time(turn, item, &image) {
                    image["_ts"] = json!(time);
                }
                rows.push(image);
            }
        }
    }
    children.retain(|(_, at)| rows[*at].pointer("/detail/type") == Some(&json!("sub_agent")));
    (rows, children)
}

async fn read(rpc: &RpcProcess, thread: &str) -> Result<Value, String> {
    let params = json!({ "threadId": thread, "includeTurns": true });
    rpc.request("thread/read", params, Some(HISTORY_TIMEOUT))
        .await
}

fn take_time(row: &mut Value) -> Option<Value> {
    row.as_object_mut().and_then(|r| r.remove("_ts"))
}

/// A thread's items; with `sub_agents`, also what its sub-agents did.
pub(super) async fn load(
    rpc: &RpcProcess,
    launch: &CodexLaunch,
    thread: &str,
    sub_agents: bool,
) -> Result<Vec<Value>, String> {
    let (items, children) = rows(&read(rpc, thread).await?);
    if !sub_agents || children.is_empty() {
        return Ok(items);
    }
    let mut events = Vec::new();
    let mut mapper = TurnMapper::new(thread, None);
    mapper.provider = launch.provider_id().to_string();
    let routes = |children: Vec<(String, usize)>, rows: &[Value], parent: Option<&str>| {
        let parent = parent.map(str::to_owned);
        children
            .into_iter()
            .map(|(thread, at)| (thread, rows[at].clone(), parent.clone()))
            .collect::<Vec<_>>()
    };
    let mut queue: VecDeque<_> = routes(children, &items, None).into();
    let mut seen = HashSet::from([thread.to_owned()]);
    // The chat itself is read by now: a child that takes too long only leaves itself out.
    let deadline = tokio::time::Instant::now() + HISTORY_TIMEOUT;
    while let Some((child, mut call, parent)) = queue.pop_front() {
        if seen.len() >= MAX_THREADS {
            break;
        }
        if !seen.insert(child.clone()) {
            continue;
        }
        let at = take_time(&mut call);
        let from = events.len();
        let raw = json!({ "agentThreadId": child });
        mapper.register_sub(&call, &raw, parent.as_deref(), &mut events);
        if let Some(at) = at {
            for event in &mut events[from..] {
                event["event"]["timestamp"] = at.clone();
            }
        }
        let response = match tokio::time::timeout_at(deadline, read(rpc, &child)).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                tracing::debug!(%child, %error, "failed to read a Codex sub-agent's history");
                continue;
            }
            Err(_) => {
                tracing::debug!(%child, "ran out of time reading Codex sub-agents");
                continue;
            }
        };
        let (rows, children) = rows(&response);
        queue.extend(routes(children, &rows, call["callId"].as_str()));
        for mut row in rows {
            let at = take_time(&mut row);
            let mut event = mapper.subagent_timeline(&child, row);
            if let Some(at) = at {
                event["event"]["timestamp"] = at;
            }
            events.push(event);
        }
    }
    events.extend(items);
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_keep_their_own_time_else_their_turns() {
        let text = |t: &str| json!([{ "type": "text", "text": t }]);
        let response = json!({ "thread": { "turns": [
            { "startedAt": 1_767_225_600, "completedAt": 1_767_225_660, "items": [
                { "type": "userMessage", "id": "u", "content": text("hi") },
                { "type": "agentMessage", "id": "a", "text": "hello" },
                { "type": "agentMessage", "id": "b", "text": "own",
                  "createdAt": "2026-01-01T00:00:30.000Z" }] },
            { "items": [{ "type": "agentMessage", "id": "c", "text": "undated" }] }] } });
        let (rows, children) = rows(&response);
        let times: Vec<_> = rows.iter().map(|r| r["_ts"].as_str()).collect();
        assert_eq!(
            times,
            [
                Some("2026-01-01T00:00:00.000Z"),
                Some("2026-01-01T00:01:00.000Z"),
                Some("2026-01-01T00:00:30.000Z"),
                None
            ]
        );
        assert!(children.is_empty());
    }

    #[test]
    fn news_of_a_child_settles_its_one_row() {
        let news = |kind: &str| {
            json!({ "type": "subAgentActivity", "id": kind, "kind": kind,
                    "agentThreadId": "c1", "agentPath": "/root/fix_tests" })
        };
        let response = json!({ "thread": { "turns": [
            { "items": [news("started"), news("interacted")] },
            { "items": [news("interrupted")] }] } });
        let (rows, children) = rows(&response);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["status"], "canceled");
        assert_eq!(children, [("c1".to_string(), 0)]);
    }
}
