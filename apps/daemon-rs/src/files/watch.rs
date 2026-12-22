//! `fs.file.subscribe` / `fs.file.unsubscribe` (`handleFileSubscribeRequest` and
//! `file-explorer/observer.ts`): an open editor learns when its file changes on disk.
//!
//! Each subscription polls the file's version and pushes `fs.file.update` when its fingerprint
//! changes. A subscription belongs to the connection's outbound channel: re-subscribing an id
//! replaces it, and it ends on unsubscribe or once the connection's channel closes.

use std::any::Any;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::mpsc::Sender;

use super::{expand_user_path, iso, normalize_relative, resolve_scoped, revision, FilesCtx};
use crate::auth::Role;

const POLL: Duration = Duration::from_millis(500);

struct Entry {
    id: String,
    cwd: String,
    channel: Box<dyn Any + Send>,
    task: tokio::task::AbortHandle,
}

static SUBSCRIPTIONS: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

pub fn claims(message: &Value) -> bool {
    let is_str = |k: &str| message.get(k).is_some_and(Value::is_string);
    match message.get("type").and_then(Value::as_str) {
        Some("fs.file.subscribe.request") => {
            is_str("subscriptionId") && is_str("cwd") && is_str("path") && is_str("requestId")
        }
        Some("fs.file.unsubscribe.request") => is_str("subscriptionId") && is_str("requestId"),
        _ => false,
    }
}

fn s<'a>(m: &'a Value, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or_default()
}

/// `getExplorerFileVersion`.
pub(crate) fn file_version(root: &str, relative_path: &str) -> Value {
    let cwd = expand_user_path(root).to_string_lossy().into_owned();
    let scoped = match resolve_scoped(root, relative_path) {
        Ok(scoped) => scoped,
        Err(e) if e.is_missing() => {
            return json!({ "status": "missing", "cwd": cwd, "path": relative_path })
        }
        Err(e) => {
            return json!({ "status": "error", "cwd": cwd, "path": relative_path, "error": e.text() })
        }
    };
    match std::fs::metadata(&scoped.resolved) {
        Ok(meta) if !meta.is_file() => json!({
            "status": "error", "cwd": cwd, "path": relative_path,
            "error": "Requested path is not a file",
        }),
        Ok(meta) => json!({
            "status": "ready",
            "cwd": cwd,
            "path": normalize_relative(root, &scoped.requested),
            "size": meta.len(),
            "modifiedAt": meta.modified().map(iso).unwrap_or_default(),
            "revision": revision(&meta),
        }),
        Err(e) => {
            let err = super::io_err(e, "stat", &scoped.resolved);
            if err.is_missing() {
                json!({ "status": "missing", "cwd": cwd, "path": relative_path })
            } else {
                json!({ "status": "error", "cwd": cwd, "path": relative_path, "error": err.text() })
            }
        }
    }
}

fn fingerprint(version: &Value) -> String {
    let status = s(version, "status");
    if status != "ready" {
        return status.into();
    }
    format!("{status}:{}", s(version, "revision"))
}

fn session(kind: &str, payload: Value) -> String {
    json!({ "type": "session", "message": { "type": kind, "payload": payload } }).to_string()
}

fn remove<T: Send + 'static>(tx: &Sender<T>, id: &str) {
    let mut subs = SUBSCRIPTIONS.lock().unwrap_or_else(|e| e.into_inner());
    subs.retain(|e| {
        let same = e.id == id
            && e.channel
                .downcast_ref::<Sender<T>>()
                .is_some_and(|c| c.same_channel(tx));
        if same {
            e.task.abort();
        }
        !same
    });
}

/// The connection was lowered to viewer: ends its subscriptions a viewer could not open.
pub fn restrict_to_workspaces<T: Send + 'static>(tx: &Sender<T>, ctx: &FilesCtx) {
    let mut subs = SUBSCRIPTIONS.lock().unwrap_or_else(|e| e.into_inner());
    subs.retain(|e| {
        let ends = e
            .channel
            .downcast_ref::<Sender<T>>()
            .is_some_and(|c| c.same_channel(tx))
            && ctx.assert_inside_workspace(&e.cwd).is_err();
        if ends {
            e.task.abort();
        }
        !ends
    });
}

/// Answers a claimed request on the connection's channel; `wrap` makes a text frame.
pub async fn handle<T: Send + 'static>(
    message: Value,
    role: Role,
    ctx: std::sync::Arc<FilesCtx>,
    tx: Sender<T>,
    wrap: fn(String) -> T,
) {
    let id = s(&message, "subscriptionId").to_string();
    let request_id = s(&message, "requestId").to_string();
    remove(&tx, &id);
    if s(&message, "type") == "fs.file.unsubscribe.request" {
        let reply = session(
            "fs.file.unsubscribe.response",
            json!({ "subscriptionId": id, "requestId": request_id }),
        );
        let _ = tx.send(wrap(reply)).await;
        return;
    }
    let (cwd, path) = (
        s(&message, "cwd").to_string(),
        s(&message, "path").to_string(),
    );
    let (c, p) = (cwd.clone(), path.clone());
    let initial = tokio::task::spawn_blocking(move || {
        ctx.assert_accessible(&c, &p)?;
        if role == Role::Viewer {
            ctx.assert_inside_workspace(&c)?;
        }
        Ok::<_, super::FsError>(file_version(&c, &p))
    })
    .await
    .unwrap_or_else(|e| Err(super::FsError::Message(e.to_string())));
    let initial = match initial {
        Ok(v) => v,
        Err(e) => {
            let reply = session(
                "fs.file.subscribe.response",
                json!({ "subscriptionId": id, "requestId": request_id, "initial": {
                    "status": "error", "cwd": cwd, "path": path, "error": e.text(),
                } }),
            );
            let _ = tx.send(wrap(reply)).await;
            return;
        }
    };
    // Updates keep the subscriber's own cwd and path, as `observer.ts` does.
    let identity = (
        initial["cwd"].as_str().unwrap_or_default().to_string(),
        initial["path"].as_str().unwrap_or_default().to_string(),
    );
    let mut seen = fingerprint(&initial);
    let reply = session(
        "fs.file.subscribe.response",
        json!({ "subscriptionId": id, "initial": initial, "requestId": request_id }),
    );
    if tx.send(wrap(reply)).await.is_err() {
        return;
    }
    let (task_tx, task_id) = (tx.clone(), id.clone());
    let watched = cwd.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::time::sleep(POLL).await;
            if task_tx.is_closed() {
                break;
            }
            let (c, p) = (cwd.clone(), path.clone());
            let Ok(mut version) = tokio::task::spawn_blocking(move || file_version(&c, &p)).await
            else {
                continue;
            };
            let next = fingerprint(&version);
            if next == seen {
                continue;
            }
            seen = next;
            version["cwd"] = json!(identity.0);
            version["path"] = json!(identity.1);
            let update = session(
                "fs.file.update",
                json!({ "subscriptionId": task_id, "version": version }),
            );
            if task_tx.send(wrap(update)).await.is_err() {
                break;
            }
        }
        remove(&task_tx, &task_id);
    });
    SUBSCRIPTIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Entry {
            id,
            cwd: watched,
            channel: Box::new(tx),
            task: task.abort_handle(),
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(text: &str) -> Value {
        serde_json::from_str::<Value>(text).unwrap()["message"].clone()
    }

    #[tokio::test]
    async fn pushes_updates_until_unsubscribed() {
        let root = std::env::temp_dir().join(format!("frogg-watch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "1").unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let ctx = std::sync::Arc::new(FilesCtx::for_test(&home));
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(8);
        let sub = json!({ "type": "fs.file.subscribe.request", "subscriptionId": "s1",
            "cwd": root.to_string_lossy(), "path": "./a.txt", "requestId": "r1" });
        assert!(claims(&sub));
        handle(sub, Role::Owner, ctx.clone(), tx.clone(), |s| s).await;
        let first = frame(&rx.recv().await.unwrap());
        assert_eq!(first["type"], "fs.file.subscribe.response");
        assert_eq!(first["payload"]["initial"]["status"], "ready");
        assert_eq!(first["payload"]["initial"]["path"], "a.txt");

        std::fs::write(root.join("a.txt"), "22").unwrap();
        let update = frame(
            &tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap(),
        );
        assert_eq!(update["type"], "fs.file.update");
        assert_eq!(update["payload"]["subscriptionId"], "s1");
        assert_eq!(update["payload"]["version"]["size"], 2);

        std::fs::remove_file(root.join("a.txt")).unwrap();
        let gone = frame(
            &tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap(),
        );
        assert_eq!(gone["payload"]["version"]["status"], "missing");

        let unsub = json!({ "type": "fs.file.unsubscribe.request", "subscriptionId": "s1", "requestId": "r2" });
        handle(unsub, Role::Owner, ctx, tx.clone(), |s| s).await;
        let done = frame(&rx.recv().await.unwrap());
        assert_eq!(done["type"], "fs.file.unsubscribe.response");
        std::fs::write(root.join("a.txt"), "333").unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(1200), rx.recv())
            .await
            .is_err());
        assert!(!SUBSCRIPTIONS.lock().unwrap().iter().any(|e| e.id == "s1"));
    }

    #[tokio::test]
    async fn a_lowered_connection_keeps_only_its_workspace_files() {
        let root = std::env::temp_dir().join(format!("frogg-watch-{}", uuid::Uuid::new_v4()));
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(root.join("a.txt"), "1").unwrap();
        let ctx = std::sync::Arc::new(FilesCtx::for_test(&home));
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(8);
        let (other, mut other_rx) = tokio::sync::mpsc::channel::<String>(8);
        for tx in [&tx, &other] {
            let sub = json!({ "type": "fs.file.subscribe.request", "subscriptionId": "low",
                "cwd": root.to_string_lossy(), "path": "a.txt", "requestId": "r1" });
            handle(sub, Role::Owner, ctx.clone(), tx.clone(), |s| s).await;
        }
        rx.recv().await.unwrap();
        other_rx.recv().await.unwrap();
        restrict_to_workspaces(&tx, &ctx);
        std::fs::write(root.join("a.txt"), "22").unwrap();
        assert!(other_rx.recv().await.unwrap().contains("fs.file.update"));
        assert!(tokio::time::timeout(Duration::from_millis(1200), rx.recv())
            .await
            .is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_denied_subscription_reports_an_error_version() {
        let home = std::env::temp_dir().join(format!("frogg-watch-home-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let ctx = std::sync::Arc::new(FilesCtx::for_test(&home));
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(8);
        let sub = json!({ "type": "fs.file.subscribe.request", "subscriptionId": "s2",
            "cwd": home.to_string_lossy(), "path": "config.json", "requestId": "r1" });
        handle(sub, Role::Owner, ctx, tx, |s| s).await;
        let reply = frame(&rx.recv().await.unwrap());
        assert_eq!(reply["payload"]["initial"]["status"], "error");
        assert_eq!(
            reply["payload"]["initial"]["error"],
            "Access to the daemon home is not allowed"
        );
    }
}
