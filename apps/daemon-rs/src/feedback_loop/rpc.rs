//! `feedback_loop.*` session RPCs, answered natively and never forwarded. Viewers read;
//! Operators and Owners write.

use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use frogg_protocol::feedback_loop::{self as fl, msg};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use super::node_link::NodeApi;
use super::store::{Actor, ItemOp};
use super::FeedbackLoop;
use crate::auth::Role;

/// Per-connection state the RPCs need.
#[derive(Default)]
pub struct Conn {
    pub sub: Option<broadcast::Receiver<fl::Change>>,
    /// `server_info.callerPrincipalId`, used as the author id of this connection's messages.
    pub principal: Option<String>,
}

pub fn is_feedback_loop(kind: &str) -> bool {
    kind.starts_with(fl::PREFIX) && kind.ends_with(".request")
}

pub fn allowed(name: &str, role: Role) -> bool {
    role >= Role::Operator || msg::READ_ONLY.contains(&name)
}

fn reply(name: &str, rid: &str, body: Result<Value>) -> Value {
    let mut payload = match body {
        Ok(Value::Object(m)) => Value::Object(m),
        Ok(v) => json!({"data": v}),
        Err(e) => {
            let text = e.to_string();
            let code = if text.starts_with("forbidden") {
                "forbidden"
            } else if text.starts_with("no ")
                || text.contains("Unknown")
                || text.contains("not archived")
            {
                "not_found"
            } else {
                "failed"
            };
            json!({"ok": false, "error": {"code": code, "message": text}})
        }
    };
    if payload.get("ok").is_none() {
        payload["ok"] = true.into();
    }
    payload["requestId"] = rid.into();
    json!({"type": "session", "message": {"type": msg::response(name), "payload": payload}})
}

/// Reply when the plugin is off or the front could not authorize the connection.
pub fn unavailable(m: &Value) -> Value {
    let kind = m.get("type").and_then(Value::as_str).unwrap_or_default();
    let rid = m
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut r = reply(
        kind.trim_end_matches(".request"),
        rid,
        Err(anyhow!("Feedback Loop is not available on this daemon")),
    );
    r["message"]["payload"]["error"]["code"] = "unavailable".into();
    r
}

/// Push frame for a subscription.
pub fn change_frame(c: &fl::Change) -> Value {
    json!({"type": "session", "message": {"type": msg::CHANGED, "payload": c}})
}

fn str_field<'a>(m: &'a Value, k: &str) -> Result<&'a str> {
    m.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing {k}"))
}

/// Handles one `feedback_loop.*.request`. Always returns a reply frame.
pub async fn handle<N: NodeApi>(
    svc: &Arc<FeedbackLoop<N>>,
    m: &Value,
    role: Role,
    conn: &mut Conn,
) -> Value {
    let kind = m.get("type").and_then(Value::as_str).unwrap_or_default();
    let name = kind.trim_end_matches(".request");
    let rid = m
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !allowed(name, role) {
        return reply(
            name,
            &rid,
            Err(anyhow!("forbidden: this device's role is read-only")),
        );
    }
    let res = dispatch(svc, name, m, conn).await;
    reply(name, &rid, res)
}

fn actor_for(m: &Value, conn: &Conn) -> Actor {
    let id = conn
        .principal
        .clone()
        .or_else(|| {
            m.get("authorId")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "app".into());
    let name = m
        .get("author")
        .and_then(Value::as_str)
        .map(|s| s.chars().take(60).collect::<String>())
        .unwrap_or_else(|| id.clone());
    Actor::user(&name, &id)
}

const MOVE_LABELS: &[(&str, &str)] = &[
    ("open", "Backlog"),
    ("todo", "To do"),
    ("iterating", "In progress"),
    ("in-review", "Review"),
    ("done", "Done"),
];

/// Column ids and statuses both work as a move target.
pub fn move_target(to: &str) -> Option<&'static str> {
    let st = match to {
        "backlog" => "open",
        "in-progress" => "iterating",
        "review" => "in-review",
        t => t,
    };
    MOVE_LABELS.iter().find(|(k, _)| *k == st).map(|(k, _)| *k)
}

async fn dispatch<N: NodeApi>(
    svc: &Arc<FeedbackLoop<N>>,
    name: &str,
    m: &Value,
    conn: &mut Conn,
) -> Result<Value> {
    let store = &svc.store;
    match name {
        msg::SNAPSHOT => Ok(serde_json::to_value(svc.snapshot())?),
        msg::SUBSCRIBE => {
            conn.sub = Some(svc.tx.subscribe());
            Ok(json!({"subscribed": true, "revs": svc.revs()}))
        }
        msg::UNSUBSCRIBE => {
            conn.sub = None;
            Ok(json!({"subscribed": false, "revs": svc.revs()}))
        }
        msg::CONFIG_GET => Ok(json!({"config": svc.public_config()})),
        msg::CONFIG_SET => {
            let req: fl::ConfigSetRequest = serde_json::from_value(m.clone())?;
            svc.set_config(req.config, req.passphrase)?;
            Ok(json!({"config": svc.public_config()}))
        }
        msg::PEOPLE => Ok(json!({"people": svc.people()})),
        msg::WORKER_STATUS => Ok(json!({"worker": svc.worker_status()})),
        msg::WORKER_RESTART => {
            svc.restart_tasks();
            Ok(json!({"worker": svc.worker_status()}))
        }
        msg::ITEM_MOVE => item_move(svc, m, conn).await,
        msg::ITEM_DONE => {
            let id = str_field(m, "itemId")?;
            if store.item(id).is_none() {
                bail!("Unknown item.");
            }
            let a = actor_for(m, conn);
            let it = store.item_op(
                id,
                ItemOp::Status {
                    status: "done".into(),
                    note: format!("marked done by {}", a.email.clone().unwrap_or_default()),
                },
                &a,
            )?;
            svc.publish_all();
            Ok(json!({"item": it}))
        }
        msg::ITEM_ASSIGN => {
            let req: fl::ItemAssignRequest = serde_json::from_value(m.clone())?;
            if req.assignees.len() > 10 {
                bail!("Bad assignees.");
            }
            let it = store
                .item(&req.item_id)
                .ok_or_else(|| anyhow!("Unknown item."))?;
            let ppl = svc.people();
            let cur: Vec<String> = it["assignees"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(u) = req
                .assignees
                .iter()
                .find(|n| !ppl.iter().any(|p| &p.name == *n) && !cur.contains(n))
            {
                bail!("Unknown person: {u}");
            }
            svc.gh_assign(&it, &cur, &req.assignees, &ppl).await?;
            let it = store.item_op(&req.item_id, ItemOp::Assign(req.assignees), &Actor::agent())?;
            svc.publish_all();
            Ok(json!({"item": it}))
        }
        msg::ITEM_ARCHIVE => {
            let moved = store.archive(str_field(m, "itemId")?, &actor_for(m, conn))?;
            svc.publish_all();
            Ok(json!({"moved": moved}))
        }
        msg::ITEM_RESTORE => {
            let moved = store.restore(str_field(m, "itemId")?)?;
            svc.publish_all();
            Ok(json!({"moved": moved}))
        }
        msg::ITEM_ARCHIVE_DONE => {
            let days = m.get("days").and_then(Value::as_f64).unwrap_or(0.0);
            let moved = store.archive_done(days, &actor_for(m, conn))?;
            svc.publish_all();
            Ok(json!({"moved": moved}))
        }
        msg::THREAD_POST => {
            let req: fl::ThreadPostRequest = serde_json::from_value(m.clone())?;
            let text = req.text.replace("\r\n", "\n").trim().to_string();
            let atts = svc.check_atts(&req.attachments);
            if text.is_empty() && atts.is_empty() {
                bail!("Empty feedback.");
            }
            if text.chars().count() > 4000 {
                bail!("Keep it under 4000 characters.");
            }
            let item: String = req.item_id.chars().take(20).collect();
            if item != fl::LEAD_ITEM_ID && store.item(&item).is_none() {
                bail!("Unknown item.");
            }
            let a = actor_for(m, conn);
            let t = store.add_thread(&item, &text, a.email.as_deref().unwrap_or(""), &atts, &a)?;
            svc.publish_all();
            svc.kick.notify_one();
            Ok(json!({"thread": t}))
        }
        msg::THREAD_REPLY => {
            let req: fl::ThreadReplyRequest = serde_json::from_value(m.clone())?;
            let atts = svc.check_atts(&req.attachments);
            if req.text.trim().is_empty() && atts.is_empty() {
                bail!("Empty reply.");
            }
            let a = actor_for(m, conn);
            let t = store.msg(
                &req.thread_id,
                "reviewer",
                a.email.as_deref().unwrap_or("reviewer"),
                &req.text,
                &atts,
                &a,
            )?;
            let message = t["messages"].as_array().and_then(|ms| ms.last()).cloned();
            svc.publish_all();
            svc.kick.notify_one();
            Ok(json!({"thread": t, "message": message}))
        }
        msg::THREAD_APPROVE => {
            let fid = str_field(m, "threadId")?;
            let a = actor_for(m, conn);
            let note = m.get("note").and_then(Value::as_str);
            let t = store.set_state(fid, "approve", None, note, None, None, false, &a)?;
            let item = t["itemId"].as_str().unwrap_or_default().to_string();
            if !item.is_empty() && item != fl::LEAD_ITEM_ID {
                store.item_op(
                    &item,
                    ItemOp::Status {
                        status: "done".into(),
                        note: format!("approved by {}", a.email.clone().unwrap_or_default()),
                    },
                    &a,
                )?;
            }
            svc.publish_all();
            Ok(json!({"thread": t}))
        }
        msg::ACTION_DECIDE => {
            let req: fl::ActionDecideRequest = serde_json::from_value(m.clone())?;
            let act = store.decide(&req.action_id, &req.decision, &actor_for(m, conn))?;
            svc.publish_all();
            svc.kick.notify_one();
            Ok(json!({"action": act}))
        }
        msg::UPLOAD => {
            let req: fl::UploadRequest = serde_json::from_value(m.clone())?;
            let bytes =
                base64::engine::general_purpose::STANDARD.decode(req.data_base64.as_bytes())?;
            svc.upload_chunk(&req, &bytes)
        }
        msg::FILE => read_site_file(&svc.site, str_field(m, "path")?),
        _ => bail!("unknown feedback_loop request {name}"),
    }
}

async fn item_move<N: NodeApi>(
    svc: &Arc<FeedbackLoop<N>>,
    m: &Value,
    conn: &Conn,
) -> Result<Value> {
    let req: fl::ItemMoveRequest = serde_json::from_value(m.clone())?;
    let store = &svc.store;
    let to = match req.to.as_deref() {
        None => None,
        Some(t) => Some(move_target(t).ok_or_else(|| anyhow!("Bad status."))?),
    };
    if let Some(o) = req.order {
        if !o.is_finite() {
            bail!("Bad order.");
        }
    }
    if to.is_none() && req.order.is_none() {
        bail!("Nothing to do.");
    }
    if store.item(&req.item_id).is_none() {
        bail!("Unknown item.");
    }
    let a = actor_for(m, conn);
    let by = a.email.clone().unwrap_or_else(|| "reviewer".into());
    if let Some(to) = to {
        let threads: Vec<Value> = store
            .threads()
            .into_iter()
            .filter(|f| f["itemId"].as_str() == Some(&req.item_id))
            .collect();
        let last = threads.last().cloned();
        let busy = threads
            .iter()
            .rev()
            .find(|f| {
                f["state"] == "in-progress" && f["agentId"].as_str().is_some_and(|s| !s.is_empty())
            })
            .cloned();
        if to == "iterating" {
            if busy.is_none() {
                svc.lead_start(&req.item_id, &by).await?;
            }
        } else {
            if let Some(b) = &busy {
                let aid = b["agentId"].as_str().unwrap_or_default().to_string();
                if req.cancel != Some(true) {
                    return Ok(json!({"ok": false, "needsCancel": true, "agentId": aid}));
                }
                svc.node
                    .cancel_agent(&aid)
                    .await
                    .map_err(|e| anyhow!("Could not cancel the agent: {e}"))?;
                store.cancelled(b["id"].as_str().unwrap_or_default(), &by, &a)?;
            }
            let label = MOVE_LABELS
                .iter()
                .find(|(k, _)| *k == to)
                .map(|(_, l)| *l)
                .unwrap_or(to);
            let approve = to == "done" && last.as_ref().is_some_and(|l| l["state"] == "in-review");
            if approve {
                store.set_state(
                    last.as_ref().unwrap()["id"].as_str().unwrap_or_default(),
                    "approve",
                    None,
                    None,
                    None,
                    None,
                    false,
                    &a,
                )?;
                store.item_op(
                    &req.item_id,
                    ItemOp::Status {
                        status: "done".into(),
                        note: format!("approved by {by}"),
                    },
                    &a,
                )?;
            } else {
                let note = if to == "done" {
                    format!("marked done by {by}")
                } else {
                    format!("moved to {label} by {by}")
                };
                store.item_op(
                    &req.item_id,
                    ItemOp::Status {
                        status: to.into(),
                        note,
                    },
                    &a,
                )?;
            }
            let chip = if approve {
                format!("Approved by {by}")
            } else {
                format!("Moved to {label} by {by}")
            };
            store.moved(&req.item_id, &chip, &a)?;
        }
    }
    if let Some(o) = req.order {
        store.item_op(&req.item_id, ItemOp::Order(o), &a)?;
    }
    svc.publish_all();
    Ok(json!({"ok": true, "needsCancel": false, "item": store.item(&req.item_id)}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_is_read_only() {
        assert!(allowed(msg::SNAPSHOT, Role::Viewer));
        assert!(allowed(msg::SUBSCRIBE, Role::Viewer));
        assert!(!allowed(msg::ITEM_MOVE, Role::Viewer));
        assert!(!allowed(msg::THREAD_POST, Role::Viewer));
        assert!(!allowed(msg::ACTION_DECIDE, Role::Viewer));
        assert!(!allowed(msg::CONFIG_SET, Role::Viewer));
        for n in msg::ALL {
            assert!(allowed(n, Role::Operator));
        }
    }

    #[test]
    fn routing() {
        assert!(is_feedback_loop("feedback_loop.snapshot.request"));
        assert!(!is_feedback_loop("feedback_loop.changed"));
        assert!(!is_feedback_loop("fetch_agents_request"));
        assert_eq!(move_target("backlog"), Some("open"));
        assert_eq!(move_target("in-progress"), Some("iterating"));
        assert_eq!(move_target("blocked"), None);
    }
}

/// Largest file `feedback_loop.file` returns (renders and uploads are capped at 25 MB).
const FILE_MAX: u64 = 25 * 1024 * 1024;

/// Resolves a store path (relative to the site, `/…/site/img/x.png` from another install, or
/// `uploads/…`) to a file inside `site`. Anything that escapes the site dir is refused.
pub fn resolve_site_path(site: &std::path::Path, raw: &str) -> Result<std::path::PathBuf> {
    let raw = raw.trim().trim_start_matches("./");
    let rel = if raw.starts_with('/') {
        // Absolute paths from an adopted or copied page: keep the part from `img/` or `uploads/`.
        ["/img/", "/uploads/"]
            .iter()
            .find_map(|k| raw.rfind(k).map(|i| raw[i + 1..].to_string()))
            .ok_or_else(|| anyhow!("forbidden: outside the site directory"))?
    } else {
        raw.to_string()
    };
    let site_c = site.canonicalize()?;
    let full = site_c
        .join(&rel)
        .canonicalize()
        .map_err(|_| anyhow!("no such file {rel}"))?;
    if !full.starts_with(&site_c) || !full.is_file() {
        bail!("forbidden: outside the site directory");
    }
    Ok(full)
}

fn read_site_file(site: &std::path::Path, raw: &str) -> Result<Value> {
    let full = resolve_site_path(site, raw)?;
    let size = std::fs::metadata(&full)?.len();
    if size > FILE_MAX {
        bail!("file too large");
    }
    let bytes = std::fs::read(&full)?;
    let ext = full
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" | "log" | "md" => "text/plain",
        "json" => "application/json",
        _ => "application/octet-stream",
    };
    Ok(json!({
        "mime": mime,
        "size": size,
        "dataBase64": base64::engine::general_purpose::STANDARD.encode(bytes),
    }))
}

#[cfg(test)]
mod file_tests {
    use super::resolve_site_path;

    #[test]
    fn site_paths_resolve_and_escapes_are_refused() {
        let d = std::env::temp_dir().join(format!("fl-f-{}", uuid::Uuid::new_v4().simple()));
        let site = d.join("site");
        std::fs::create_dir_all(site.join("img")).unwrap();
        std::fs::write(site.join("img/a.png"), b"x").unwrap();
        std::fs::write(d.join("secret"), b"x").unwrap();
        assert!(resolve_site_path(&site, "img/a.png").is_ok());
        assert!(resolve_site_path(&site, "/elsewhere/site/img/a.png").is_ok());
        assert!(resolve_site_path(&site, "../secret").is_err());
        assert!(resolve_site_path(&site, "/etc/passwd").is_err());
        assert!(resolve_site_path(&site, "img/../../secret").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
