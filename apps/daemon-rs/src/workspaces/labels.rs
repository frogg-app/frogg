//! Workspace labels (`workspace-labels/` + `workspace-labels-session.ts`): a host-wide catalog
//! of named, coloured labels in `projects/workspace-labels.json`, assigned to workspaces by name
//! (`WorkspaceRecord.labels`). `workspace.label.list` subscribes the connection to
//! `workspace.label.update` pushes, numbered within a generation so a reconnecting client can
//! catch up from its cursor (`WorkspaceLabelSequence`).
//!
//! The catalog is written before the workspace records, inside the registry lock. Node's
//! two-phase transaction file is not reproduced: a crash between the two writes leaves the
//! catalog ahead, which only adds an unassigned label.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc::Sender};

use super::registry::{self, Registry};
use crate::store::atomic::{to_json_pretty, write_file_atomic};
use crate::store::registry::WorkspaceRecord;

const JOURNAL_LIMIT: usize = 256;
const COLORS: &[&str] = &[
    "violet", "sky", "emerald", "orange", "pink", "indigo", "teal", "red", "amber", "blue",
];

struct Sequence {
    generation: String,
    head: i64,
    journal: VecDeque<(i64, Value)>,
}

static SEQUENCE: Mutex<Option<Sequence>> = Mutex::new(None);
static UPDATES: std::sync::OnceLock<broadcast::Sender<Value>> = std::sync::OnceLock::new();

struct Subscription {
    channel: Box<dyn std::any::Any + Send>,
    task: tokio::task::AbortHandle,
}
static SUBSCRIPTIONS: Mutex<Vec<Subscription>> = Mutex::new(Vec::new());

fn updates() -> &'static broadcast::Sender<Value> {
    UPDATES.get_or_init(|| broadcast::channel(256).0)
}

fn with_sequence<R>(f: impl FnOnce(&mut Sequence) -> R) -> R {
    let mut guard = SEQUENCE.lock().unwrap_or_else(|e| e.into_inner());
    let seq = guard.get_or_insert_with(|| Sequence {
        generation: uuid::Uuid::new_v4().to_string(),
        head: 0,
        journal: VecDeque::new(),
    });
    f(seq)
}

/// Sequences a change and pushes it to subscribers. `change` is the payload minus generation/seq.
fn publish(mut change: Value) {
    let payload = with_sequence(|s| {
        s.head += 1;
        change["generation"] = json!(s.generation);
        change["seq"] = json!(s.head);
        s.journal.push_back((s.head, change.clone()));
        if s.journal.len() > JOURNAL_LIMIT {
            s.journal.pop_front();
        }
        change
    });
    let _ = updates().send(payload);
}

/// `WorkspaceLabelSequence.synchronize`.
fn synchronize(catalog: &[Value], cursor: Option<&Value>) -> Value {
    with_sequence(|s| {
        let oldest = s.journal.front().map_or(s.head + 1, |(seq, _)| *seq);
        let after = cursor
            .and_then(|c| c.get("afterSeq"))
            .and_then(Value::as_i64);
        let same_gen = cursor
            .and_then(|c| c.get("generation"))
            .and_then(Value::as_str)
            == Some(s.generation.as_str());
        let catch_up = match after {
            Some(after) => same_gen && after <= s.head && after >= oldest - 1,
            None => false,
        };
        if !catch_up {
            return json!({ "labels": catalog, "sync": { "mode": "snapshot",
                "generation": s.generation, "headSeq": s.head, "removals": [] } });
        }
        let after = after.unwrap_or_default();
        let mut upserts: Vec<(String, Value)> = Vec::new();
        let mut removals: Vec<(String, Value)> = Vec::new();
        let remove_key = |list: &mut Vec<(String, Value)>, key: &str| -> bool {
            let before = list.len();
            list.retain(|(k, _)| k != key);
            before != list.len()
        };
        for (seq, change) in s.journal.iter().filter(|(seq, _)| *seq > after) {
            if change["kind"] == "remove" {
                let name = change["name"].as_str().unwrap_or_default();
                let key = name.to_lowercase();
                if !remove_key(&mut upserts, &key) {
                    remove_key(&mut removals, &key);
                    removals.push((key, json!({ "name": name, "seq": seq })));
                }
                continue;
            }
            if let Some(previous) = change.get("previousName").and_then(Value::as_str) {
                let key = previous.to_lowercase();
                if !remove_key(&mut upserts, &key) {
                    remove_key(&mut removals, &key);
                    removals.push((key, json!({ "name": previous, "seq": seq })));
                }
            }
            let key = change["label"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase();
            remove_key(&mut removals, &key);
            remove_key(&mut upserts, &key);
            upserts.push((key, change["label"].clone()));
        }
        json!({
            "labels": upserts.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
            "sync": { "mode": "changes", "generation": s.generation, "headSeq": s.head,
                "removals": removals.into_iter().map(|(_, v)| v).collect::<Vec<_>>() },
        })
    })
}

/// `normalizeWorkspaceLabelName`.
fn normalize(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn key(name: &str) -> String {
    normalize(name).to_lowercase()
}

type LabelError = (&'static str, String);

fn require_name(raw: &str) -> Result<String, LabelError> {
    let name = normalize(raw);
    if name.is_empty() {
        return Err(("label_name_empty", "Label name cannot be empty".into()));
    }
    Ok(name)
}

fn catalog_path(registry: &Registry) -> std::path::PathBuf {
    registry
        .home()
        .join("projects")
        .join("workspace-labels.json")
}

fn load_catalog(registry: &Registry) -> Result<Vec<Value>, LabelError> {
    match std::fs::read_to_string(catalog_path(registry)) {
        Ok(text) => serde_json::from_str::<Vec<Value>>(&text)
            .map_err(|e| ("workspace_label_failed", e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(("workspace_label_failed", e.to_string())),
    }
}

fn save_catalog(registry: &Registry, catalog: &[Value]) -> Result<(), LabelError> {
    let path = catalog_path(registry);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| ("workspace_label_failed", e.to_string()))?;
    }
    write_file_atomic(&path, to_json_pretty(&json!(catalog)).as_bytes())
        .map_err(|e| ("workspace_label_failed", e.to_string()))
}

/// Runs `plan` over the catalog and workspace records under the registry lock; the catalog is
/// saved when the plan changed it. Returns the plan's result and the workspaces it touched.
async fn commit<R>(
    registry: &Registry,
    plan: impl FnOnce(&mut Vec<Value>, &mut Vec<WorkspaceRecord>) -> Result<R, LabelError>,
) -> Result<(R, Vec<String>), LabelError> {
    let result = registry
        .mutate_workspaces(|records| {
            let mut catalog = load_catalog(registry)?;
            let before_catalog = catalog.clone();
            let before = records.clone();
            let mut staged = records.clone();
            let result = plan(&mut catalog, &mut staged)?;
            if catalog != before_catalog {
                save_catalog(registry, &catalog)?;
            }
            let touched: Vec<String> = staged
                .iter()
                .filter(|r| !before.contains(r))
                .map(|r| r.workspace_id.clone())
                .collect();
            *records = staged;
            Ok((result, touched))
        })
        .await
        .map_err(|e| ("workspace_label_failed", e.to_string()))??;
    if !result.1.is_empty() {
        registry.notify_node().await;
        super::directory::flush(result.1.clone()).await;
    }
    Ok(result)
}

fn rewrite(records: &mut [WorkspaceRecord], from_key: &str, to: Option<&str>) -> usize {
    let now = crate::now_iso8601();
    let mut count = 0;
    for record in records.iter_mut() {
        let labels = record.labels.clone().unwrap_or_default();
        if !labels.iter().any(|l| key(l) == from_key) {
            continue;
        }
        let next: Vec<String> = labels
            .into_iter()
            .filter_map(|l| {
                if key(&l) == from_key {
                    to.map(str::to_owned)
                } else {
                    Some(l)
                }
            })
            .collect();
        record.labels = (!next.is_empty()).then_some(next);
        record.updated_at = now.clone();
        count += 1;
    }
    count
}

const TYPES: &[&str] = &[
    "workspace.label.list.request",
    "workspace.label.assignment.set.request",
    "workspace.label.update.request",
    "workspace.label.delete.request",
    "workspace.label.delete.inspect.request",
];

pub fn claims(message: &Value) -> bool {
    registry::global().is_some()
        && message.get("requestId").is_some_and(Value::is_string)
        && message
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| TYPES.contains(&t))
}

fn s<'a>(m: &'a Value, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or_default()
}

fn frame(kind: &str, payload: Value) -> String {
    json!({ "type": "session", "message": { "type": kind, "payload": payload } }).to_string()
}

/// One request against the registry; the reply payload or a coded error.
pub async fn apply(message: &Value, registry: &Registry) -> Result<(String, Value), LabelError> {
    let kind = s(message, "type");
    let response = kind.replace(".request", ".response");
    let payload = match kind {
        "workspace.label.assignment.set.request" => {
            let name = require_name(
                message
                    .pointer("/label/name")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            )?;
            let color = message
                .pointer("/label/color")
                .cloned()
                .unwrap_or(json!("violet"));
            if !color.as_str().is_some_and(|c| COLORS.contains(&c)) {
                return Err(("workspace_label_failed", "Invalid label color".into()));
            }
            let workspace_id = s(message, "workspaceId").to_string();
            let assigned = message
                .get("assigned")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let k = key(&name);
            let ((definition, labels, created), _) = commit(registry, |catalog, records| {
                let record = records
                    .iter_mut()
                    .find(|r| r.workspace_id == workspace_id && r.archived_at.is_none())
                    .ok_or(("workspace_not_found", "Workspace not found".to_string()))?;
                let existing = catalog
                    .iter()
                    .find(|l| key(l["name"].as_str().unwrap_or_default()) == k)
                    .cloned();
                let definition = existing
                    .clone()
                    .unwrap_or_else(|| json!({ "name": name, "color": color }));
                let display = definition["name"].as_str().unwrap_or_default().to_string();
                let current = record.labels.clone().unwrap_or_default();
                let index = current.iter().position(|l| key(l) == k);
                let next = match (assigned, index) {
                    (true, None) => [current.clone(), vec![display]].concat(),
                    (false, Some(i)) => {
                        let mut n = current.clone();
                        n.remove(i);
                        n
                    }
                    _ => current.clone(),
                };
                if next != current {
                    record.labels = (!next.is_empty()).then(|| next.clone());
                    record.updated_at = crate::now_iso8601();
                }
                let created = existing.is_none() && assigned;
                if created {
                    catalog.push(definition.clone());
                }
                Ok((definition, next, created))
            })
            .await?;
            if created {
                publish(json!({ "kind": "upsert", "label": definition }));
            }
            json!({ "label": definition, "workspaceLabels": labels })
        }
        "workspace.label.update.request" => {
            let from = key(&require_name(s(message, "name"))?);
            let new_name = match message.get("newName").and_then(Value::as_str) {
                Some(n) => Some(require_name(n)?),
                None => None,
            };
            let color = message
                .get("color")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if color.as_deref().is_some_and(|c| !COLORS.contains(&c)) {
                return Err(("workspace_label_failed", "Invalid label color".into()));
            }
            let ((label, count, change), _) = commit(registry, |catalog, records| {
                let index = catalog
                    .iter()
                    .position(|l| key(l["name"].as_str().unwrap_or_default()) == from)
                    .ok_or(("label_not_found", "Label not found".to_string()))?;
                let existing = catalog[index].clone();
                if let Some(n) = &new_name {
                    let to = key(n);
                    if to != from
                        && catalog
                            .iter()
                            .any(|l| key(l["name"].as_str().unwrap_or_default()) == to)
                    {
                        return Err((
                            "label_name_taken",
                            "A label with that name already exists".into(),
                        ));
                    }
                }
                let old_name = existing["name"].as_str().unwrap_or_default().to_string();
                let name_changed = new_name.as_ref().is_some_and(|n| *n != old_name);
                let color_changed = color
                    .as_ref()
                    .is_some_and(|c| existing["color"] != json!(c));
                if !name_changed && !color_changed {
                    return Ok((existing, 0, None));
                }
                let label = json!({
                    "name": if name_changed { new_name.clone().unwrap() } else { old_name.clone() },
                    "color": color.clone().map_or(existing["color"].clone(), |c| json!(c)),
                });
                let count = if name_changed {
                    rewrite(records, &from, label["name"].as_str())
                } else {
                    0
                };
                catalog[index] = label.clone();
                let mut change = json!({ "kind": "upsert", "label": label });
                if name_changed {
                    change["previousName"] = json!(old_name);
                }
                Ok((label, count, Some(change)))
            })
            .await?;
            if let Some(change) = change {
                publish(change);
            }
            json!({ "label": label, "affectedWorkspaceCount": count })
        }
        "workspace.label.delete.request" => {
            let k = key(&require_name(s(message, "name"))?);
            let ((count, deleted), _) = commit(registry, |catalog, records| {
                let Some(index) = catalog
                    .iter()
                    .position(|l| key(l["name"].as_str().unwrap_or_default()) == k)
                else {
                    return Ok((0, None));
                };
                let removed = catalog.remove(index);
                Ok((
                    rewrite(records, &k, None),
                    removed["name"].as_str().map(str::to_owned),
                ))
            })
            .await?;
            if let Some(name) = deleted {
                publish(json!({ "kind": "remove", "name": name }));
            }
            json!({ "affectedWorkspaceCount": count })
        }
        "workspace.label.delete.inspect.request" => {
            let k = key(&require_name(s(message, "name"))?);
            let count = registry
                .workspaces()
                .iter()
                .filter(|w| {
                    w.labels
                        .as_ref()
                        .is_some_and(|l| l.iter().any(|l| key(l) == k))
                })
                .count();
            json!({ "affectedWorkspaceCount": count })
        }
        _ => {
            let catalog = load_catalog(registry)?;
            synchronize(&catalog, message.get("sync"))
        }
    };
    Ok((response, payload))
}

/// Answers a claimed request on the connection's channel; a list request (re)subscribes it.
pub async fn handle<T: Send + 'static>(message: Value, tx: Sender<T>, wrap: fn(String) -> T) {
    let Some(registry) = registry::global() else {
        return;
    };
    let is_list = s(&message, "type") == "workspace.label.list.request";
    let mut rx = is_list.then(|| {
        // Replace this connection's subscription before reading, so no change is missed.
        let mut subs = SUBSCRIPTIONS.lock().unwrap_or_else(|e| e.into_inner());
        subs.retain(|e| {
            let same = e
                .channel
                .downcast_ref::<Sender<T>>()
                .is_some_and(|c| c.same_channel(&tx));
            if same {
                e.task.abort();
            }
            !same
        });
        updates().subscribe()
    });
    let request_id = s(&message, "requestId").to_string();
    let reply = match apply(&message, &registry).await {
        Ok((kind, mut payload)) => {
            payload["requestId"] = json!(request_id);
            let head = payload.pointer("/sync/headSeq").and_then(Value::as_i64);
            let out = frame(&kind, payload);
            if tx.send(wrap(out)).await.is_err() {
                return;
            }
            if let (Some(mut rx), Some(head)) = (rx.take(), head) {
                let forward = tx.clone();
                let task = tokio::spawn(async move {
                    loop {
                        match rx.recv().await {
                            Ok(change) => {
                                if change["seq"].as_i64().unwrap_or(0) <= head {
                                    continue;
                                }
                                let out = frame("workspace.label.update", change);
                                if forward.send(wrap(out)).await.is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                let lagged = crate::fanout::LAGGED.to_string();
                                let _ = forward.send(wrap(lagged)).await;
                            }
                            Err(_) => break,
                        }
                    }
                });
                SUBSCRIPTIONS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(Subscription {
                        channel: Box::new(tx),
                        task: task.abort_handle(),
                    });
            }
            return;
        }
        Err((code, error)) => json!({ "type": "session", "message": { "type": "rpc_error",
            "payload": { "requestId": request_id, "requestType": s(&message, "type"),
                "code": code, "error": error } } })
        .to_string(),
    };
    let _ = tx.send(wrap(reply)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::temp_dir;

    fn seed(home: &std::path::Path) -> Registry {
        let path = crate::store::Layout::new(home).workspaces_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            json!([
                {"workspaceId":"w1","projectId":"p","cwd":"/w1","kind":"directory",
                 "displayName":"w","createdAt":"c","updatedAt":"u","archivedAt":null},
                {"workspaceId":"w2","projectId":"p","cwd":"/w2","kind":"directory",
                 "displayName":"w","createdAt":"c","updatedAt":"u","archivedAt":null}])
            .to_string(),
        )
        .unwrap();
        Registry::new(home, None)
    }

    async fn run(registry: &Registry, m: Value) -> Result<Value, LabelError> {
        apply(&m, registry).await.map(|(_, p)| p)
    }

    #[tokio::test]
    async fn assign_rename_recolour_and_delete() {
        let home = temp_dir();
        let registry = seed(&home);
        let assign = |ws: &str, name: &str, assigned: bool| {
            json!({
            "type": "workspace.label.assignment.set.request", "requestId": "r",
            "workspaceId": ws, "label": { "name": name, "color": "sky" }, "assigned": assigned })
        };
        let p = run(&registry, assign("w1", "  Bug   fix ", true))
            .await
            .unwrap();
        assert_eq!(p["label"], json!({ "name": "Bug fix", "color": "sky" }));
        assert_eq!(p["workspaceLabels"], json!(["Bug fix"]));
        // The catalog's spelling wins on a second assignment.
        let p = run(&registry, assign("w2", "bug FIX", true)).await.unwrap();
        assert_eq!(p["workspaceLabels"], json!(["Bug fix"]));
        assert_eq!(
            run(&registry, assign("nope", "x", true))
                .await
                .unwrap_err()
                .0,
            "workspace_not_found"
        );
        assert_eq!(
            run(&registry, assign("w1", "  ", true))
                .await
                .unwrap_err()
                .0,
            "label_name_empty"
        );

        let inspect = json!({ "type": "workspace.label.delete.inspect.request", "requestId": "r", "name": "bug fix" });
        assert_eq!(
            run(&registry, inspect).await.unwrap()["affectedWorkspaceCount"],
            2
        );

        run(&registry, assign("w1", "Other", true)).await.unwrap();
        let taken = json!({ "type": "workspace.label.update.request", "requestId": "r",
            "name": "bug fix", "newName": "other" });
        assert_eq!(
            run(&registry, taken).await.unwrap_err().0,
            "label_name_taken"
        );
        let rename = json!({ "type": "workspace.label.update.request", "requestId": "r",
            "name": "bug fix", "newName": "Fix", "color": "red" });
        let p = run(&registry, rename).await.unwrap();
        assert_eq!(p["label"], json!({ "name": "Fix", "color": "red" }));
        assert_eq!(p["affectedWorkspaceCount"], 2);
        let w1 = registry
            .workspaces()
            .into_iter()
            .find(|w| w.workspace_id == "w1")
            .unwrap();
        assert_eq!(w1.labels, Some(vec!["Fix".into(), "Other".into()]));

        let delete =
            json!({ "type": "workspace.label.delete.request", "requestId": "r", "name": "fix" });
        assert_eq!(
            run(&registry, delete.clone()).await.unwrap()["affectedWorkspaceCount"],
            2
        );
        assert_eq!(
            run(&registry, delete).await.unwrap()["affectedWorkspaceCount"],
            0
        );
        let w2 = registry
            .workspaces()
            .into_iter()
            .find(|w| w.workspace_id == "w2")
            .unwrap();
        assert_eq!(w2.labels, None);

        let unassign = run(&registry, assign("w1", "other", false)).await.unwrap();
        assert_eq!(unassign["workspaceLabels"], json!([]));
        let list = json!({ "type": "workspace.label.list.request", "requestId": "r",
            "subscribe": { "subscriptionId": "s" } });
        let p = run(&registry, list).await.unwrap();
        assert_eq!(p["labels"], json!([{ "name": "Other", "color": "sky" }]));
        assert_eq!(p["sync"]["mode"], "snapshot");
    }

    #[test]
    fn synchronize_catches_up_from_a_cursor() {
        let generation = with_sequence(|s| s.generation.clone());
        let head = with_sequence(|s| s.head);
        publish(json!({ "kind": "upsert", "label": { "name": "Zed", "color": "red" } }));
        publish(
            json!({ "kind": "upsert", "label": { "name": "Zed2", "color": "red" }, "previousName": "Zed" }),
        );
        publish(json!({ "kind": "remove", "name": "Gone" }));
        let out = synchronize(
            &[],
            Some(&json!({ "generation": generation, "afterSeq": head })),
        );
        assert_eq!(out["sync"]["mode"], "changes");
        // Other tests may publish meanwhile; only this test's changes are checked.
        let labels = out["labels"].as_array().unwrap();
        assert!(labels.contains(&json!({ "name": "Zed2", "color": "red" })));
        assert!(!labels.iter().any(|l| l["name"] == "Zed"));
        let removed: Vec<&str> = out["sync"]["removals"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(removed.contains(&"Gone") && !removed.contains(&"Zed"));
        let stale = synchronize(&[], Some(&json!({ "generation": "other", "afterSeq": 0 })));
        assert_eq!(stale["sync"]["mode"], "snapshot");
    }
}
