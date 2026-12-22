//! The session side of project to-dos (`project-todos-session.ts`): `project.todo.*` requests
//! answered from the shared [`super::todo::TodoStore`], and `project.todo.changed` pushed to
//! connections that listed a project with `subscribe: true`. Changes from agents' to-do tools
//! reach the same subscribers.

use std::any::Any;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc::Sender};

use crate::agents::Hub;

static CHANGES: OnceLock<broadcast::Sender<Value>> = OnceLock::new();

struct Subscriber {
    channel: Box<dyn Any + Send>,
    projects: Arc<Mutex<HashSet<String>>>,
    task: tokio::task::AbortHandle,
}

static SUBSCRIBERS: Mutex<Vec<Subscriber>> = Mutex::new(Vec::new());

fn changes() -> &'static broadcast::Sender<Value> {
    CHANGES.get_or_init(|| broadcast::channel(256).0)
}

/// A committed change (`ProjectTodoChange`), for every subscribed connection and the plugins.
pub fn publish(payload: Value) {
    super::todo_plugins::record(&payload);
    let _ = changes().send(payload);
}

pub fn claims(message: &Value) -> bool {
    super::todo::session_claims(message)
}

fn same<T: Send + 'static>(s: &Subscriber, tx: &Sender<T>) -> bool {
    s.channel
        .downcast_ref::<Sender<T>>()
        .is_some_and(|c| c.same_channel(tx))
}

/// The connection's watched projects, creating its forwarder on first use.
fn subscribe<T: Send + 'static>(
    tx: &Sender<T>,
    wrap: fn(String) -> T,
) -> Arc<Mutex<HashSet<String>>> {
    let mut subs = SUBSCRIBERS.lock().unwrap_or_else(|e| e.into_inner());
    subs.retain(|s| !s.task.is_finished());
    if let Some(s) = subs.iter().find(|s| same(s, tx)) {
        return s.projects.clone();
    }
    let projects: Arc<Mutex<HashSet<String>>> = Arc::default();
    let (watched, forward, mut rx) = (projects.clone(), tx.clone(), changes().subscribe());
    let task = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(change) => {
                    let project = change["projectId"].as_str().unwrap_or_default().to_string();
                    if !watched.lock().unwrap().contains(&project) {
                        continue;
                    }
                    let frame = json!({ "type": "session", "message": {
                        "type": "project.todo.changed", "payload": change } });
                    if forward.send(wrap(frame.to_string())).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let _ = forward.send(wrap(crate::fanout::LAGGED.into())).await;
                }
                Err(_) => break,
            }
        }
    });
    subs.push(Subscriber {
        channel: Box::new(tx.clone()),
        projects: projects.clone(),
        task: task.abort_handle(),
    });
    projects
}

fn unsubscribe<T: Send + 'static>(tx: &Sender<T>, project: &str) {
    let mut subs = SUBSCRIBERS.lock().unwrap_or_else(|e| e.into_inner());
    subs.retain(|s| {
        if !same(s, tx) {
            return true;
        }
        let mut projects = s.projects.lock().unwrap();
        projects.remove(project);
        if projects.is_empty() {
            s.task.abort();
            return false;
        }
        true
    });
}

/// Answers a claimed request on the connection's channel.
pub async fn handle<T: Send + 'static>(
    hub: Arc<Hub>,
    message: Value,
    tx: Sender<T>,
    wrap: fn(String) -> T,
) {
    let kind = message["type"].as_str().unwrap_or_default().to_string();
    let project = message["projectId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let subscribing =
        kind == "project.todo.list.request" && message.get("subscribe") == Some(&json!(true));
    if subscribing {
        subscribe(&tx, wrap).lock().unwrap().insert(project.clone());
    }
    if kind == "project.todo.unsubscribe.request" {
        unsubscribe(&tx, &project);
    }
    let store = super::tools::todo_store(&hub);
    let reply = tokio::task::spawn_blocking(move || super::todo::session(&store, &message)).await;
    let Ok((response, payload)) = reply else {
        return;
    };
    if subscribing && !payload["error"].is_null() {
        unsubscribe(&tx, &project);
    }
    let frame = json!({ "type": "session", "message": { "type": response, "payload": payload } });
    let _ = tx.send(wrap(frame.to_string())).await;
}
