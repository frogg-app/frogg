//! To-dos for plugins (`createPluginTodosBridge`, `front-plugin-routes.ts`): the calls
//! `ctx.todos` makes, over the shared [`super::todo::TodoStore`], and a numbered list of
//! recent changes the plugin hosts long-poll.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::watch;

use super::todo::{self, TodoStore, PRIORITIES, STATUSES};

const KEEP: usize = 500;
const POLL: Duration = Duration::from_secs(25);

static RECENT: Mutex<VecDeque<(u64, Value)>> = Mutex::new(VecDeque::new());

fn seq() -> &'static watch::Sender<u64> {
    static SEQ: OnceLock<watch::Sender<u64>> = OnceLock::new();
    SEQ.get_or_init(|| watch::channel(0).0)
}

type Refusal = (&'static str, String);

fn invalid(message: impl Into<String>) -> Refusal {
    ("invalid_request", message.into())
}

fn todo_view(project: &str, t: &Value) -> Value {
    let claimed: Vec<Value> = t["claims"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| json!({ "agentId": c["agentId"], "stale": c["stale"] }))
        .collect();
    json!({
        "id": t["id"],
        "projectId": project,
        "title": t["title"],
        "description": t["description"],
        "category": t["category"],
        "priority": t["priority"],
        "status": t["status"],
        "claimedBy": claimed,
        "progressCount": t["progressCount"],
        "createdAt": t["createdAt"],
        "updatedAt": t["updatedAt"],
    })
}

/// Records a committed change (`ProjectTodoChange` payload) for the plugin hosts.
pub fn record(change: &Value) {
    let project = change["projectId"].as_str().unwrap_or_default();
    let (id, todo) = match change["kind"].as_str() {
        Some("remove") => (&change["todoId"], Value::Null),
        _ => (&change["item"]["id"], todo_view(project, &change["item"])),
    };
    let view = json!({ "projectId": project, "kind": change["kind"], "todoId": id, "todo": todo });
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    let next = *seq().borrow() + 1;
    recent.push_back((next, view));
    if recent.len() > KEEP {
        recent.pop_front();
    }
    seq().send_replace(next);
}

/// Changes after `after`, waiting for one when there is none yet. Without `after` a poll
/// starts at the current position rather than replaying history.
pub async fn changes(after: Option<u64>) -> Value {
    let mut current = seq().subscribe();
    let after = after.unwrap_or_else(|| *current.borrow());
    let _ = tokio::time::timeout(POLL, current.wait_for(|seq| *seq > after)).await;
    let recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    let list: Vec<&Value> = recent
        .iter()
        .filter(|(seq, _)| *seq > after)
        .map(|(_, change)| change)
        .collect();
    json!({ "seq": *seq().borrow(), "changes": list })
}

/// One `ctx.todos` call. The error is a plugin error code and its message.
pub fn call(store: &TodoStore, method: &str, args: &[Value]) -> Result<Value, Refusal> {
    let arg = |n: usize| args.get(n).unwrap_or(&Value::Null);
    let project = arg(0).as_str().unwrap_or_default();
    let ask = |kind: &str, fields: Value| -> Result<Value, Refusal> {
        let mut request = json!({ "type": format!("project.todo.{kind}.request"),
            "requestId": "plugin", "projectId": project });
        for (key, value) in fields.as_object().into_iter().flatten() {
            if !value.is_null() || key == "category" {
                request[key] = value.clone();
            }
        }
        let (_, payload) = todo::session(store, &request);
        let Some(error) = payload["error"].as_object() else {
            return Ok(payload);
        };
        let message = error["message"].as_str().unwrap_or_default().to_string();
        Err(match error["code"].as_str() {
            Some("todo_not_found" | "project_not_found") => ("not_found", message),
            Some("invalid_request") => ("invalid_request", message),
            _ => ("internal", message),
        })
    };
    let priority = |v: &Value| match v.get("priority") {
        None => Ok(Value::Null),
        Some(p) if p.as_str().is_some_and(|p| PRIORITIES.contains(&p)) => Ok(p.clone()),
        Some(_) => Err(invalid(format!(
            "priority must be one of {}",
            PRIORITIES.join(", ")
        ))),
    };
    let text = |v: &Value, key: &str| v.get(key).filter(|t| t.is_string()).cloned();
    let view = |payload: Value| todo_view(project, &payload["item"]);
    match method {
        "list" => {
            let statuses: Vec<&str> = arg(1)["status"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| STATUSES.contains(s))
                .collect();
            let payload = ask("list", json!({ "statuses": statuses }))?;
            let items = payload["items"].as_array().into_iter().flatten();
            Ok(items.map(|t| todo_view(project, t)).collect())
        }
        "get" => {
            let item = ask("get", json!({ "todoId": arg(1) }))?["item"].clone();
            let mut out = todo_view(project, &item);
            out["progress"] = item["progress"].clone();
            out["plan"] = item["plan"].clone();
            Ok(out)
        }
        "create" => {
            let input = arg(1);
            let title = text(input, "title")
                .filter(|t| !t.as_str().unwrap_or_default().trim().is_empty())
                .ok_or_else(|| invalid("title is required"))?;
            let fields = json!({ "title": title, "description": text(input, "description"),
                "category": input["category"], "priority": priority(input)? });
            ask("create", fields).map(view)
        }
        "update" => {
            let patch = arg(2);
            let mut fields = json!({ "todoId": arg(1), "title": text(patch, "title"),
                "description": text(patch, "description"), "priority": priority(patch)? });
            if let Some(category) = patch.get("category") {
                fields["category"] = category.clone();
            }
            ask("update", fields).map(view)
        }
        "setStatus" => {
            let settable = STATUSES
                .iter()
                .filter(|s| !matches!(**s, "claimed" | "in_progress"));
            let status = arg(2);
            if !settable.clone().any(|s| status == s) {
                let names: Vec<&str> = settable.copied().collect();
                return Err(invalid(format!(
                    "status must be one of {}; claims belong to agents",
                    names.join(", ")
                )));
            }
            let fields = json!({ "todoId": arg(1), "status": status, "_note": arg(3) });
            ask("set_status", fields).map(view)
        }
        "addNote" => {
            if arg(2).as_str().unwrap_or_default().trim().is_empty() {
                return Err(invalid("note is required"));
            }
            ask("add_note", json!({ "todoId": arg(1), "_note": arg(2) }))?;
            Ok(Value::Null)
        }
        _ => Err(invalid("Unknown to-do call")),
    }
}
