//! The ledger: marks, acks, closing threads, and threads closed or reopened in Discord (a
//! THREAD_UPDATE while the gateway is up; the catch-up sweep after it was down).

use futures_util::future::join_all;
use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::read::tracked;
use crate::state::{now_iso, now_ms, parse_ms, snowflake, State};

impl Ctx {
    /// `mark <msgId> <status> [note]`.
    pub fn mark(&self, msg_id: &str, status: &str, note: Option<String>) -> Result<(), String> {
        const OK: [&str; 4] = ["done", "skip", "in-progress", "needs-user"];
        if !OK.contains(&status) {
            return Err(format!("status must be one of {}", OK.join(", ")));
        }
        let (id, st) = (msg_id.to_owned(), status.to_owned());
        self.store.mutate(move |state| {
            let e = state.entry(&id);
            e.status = Some(st);
            e.note = note;
            e.at = Some(now_iso());
            e.open = None;
            // A new status restarts the held-thread check-back clock.
            e.extra.remove("checkedAt");
            e.extra.remove("checkBacks");
        })
    }

    /// `ack [msgId]`: closes the caller's open posts; by hand also moves the cursor.
    pub fn ack(&self, msg_id: Option<&str>) -> Result<(), String> {
        let me = self.me.clone();
        let id = msg_id.map(str::to_owned);
        self.store.mutate(move |state| {
            if let (None, Some(id)) = (&me, &id) {
                if state
                    .cursor
                    .as_deref()
                    .map_or(true, |c| snowflake(id) > snowflake(c))
                {
                    state.cursor = Some(id.clone());
                }
            }
            for v in state.ledger.values_mut() {
                if me.is_none() || v.agent_id == me {
                    v.open = None;
                }
            }
        })
    }

    /// `close <msgId>`: archives the thread, and its agent once that is idle.
    pub async fn close(&self, msg_id: &str) -> Result<(), String> {
        let state = self.store.load()?;
        let tid = state.thread_of(msg_id).unwrap_or_else(|| msg_id.to_owned());
        self.discord
            .patch(&format!("/channels/{tid}"), &json!({ "archived": true }))
            .await?;
        let id = msg_id.to_owned();
        self.store
            .mutate(move |s| s.entry(&id).closed = Some(true))?;
        self.archive_owner(state.agent_of(msg_id).as_deref()).await;
        Ok(())
    }

    /// A closed thread's agent is archived too, unless it is working (or is the caller).
    pub async fn archive_owner(&self, agent_id: Option<&str>) {
        let Some(id) = agent_id else { return };
        if Some(id) == self.me.as_deref() {
            return;
        }
        let r: Result<(), String> = async {
            let d = self.daemon().await?;
            if let Some(a) = d.fetch_agent(id).await? {
                let busy = matches!(a["status"].as_str(), Some("running") | Some("initializing"));
                if !has(&a["archivedAt"]) && !busy {
                    d.archive_agent(id).await?;
                }
            }
            Ok(())
        }
        .await;
        if let Err(e) = r {
            eprintln!("archive {id}: {e}");
        }
    }

    /// Threads someone closed in Discord: stop tracking them and archive their agents. Recently
    /// closed threads someone reopened are tracked again. Returns how many reopened.
    pub async fn sweep_closed(&self, state: &State) -> Result<usize, String> {
        let closed: Vec<(String, Option<String>)> =
            join_all(tracked(state).into_iter().map(|(root, v)| async move {
                let t = self
                    .discord
                    .get(&format!(
                        "/channels/{}",
                        v.thread_id.as_deref().unwrap_or_default()
                    ))
                    .await
                    .ok()?;
                (t["thread_metadata"]["archived"] == true).then_some((root, v.agent_id))
            }))
            .await
            .into_iter()
            .flatten()
            .collect();
        let recent = now_ms() - 30 * 86_400_000;
        let reopened: Vec<String> = join_all(
            state
                .ledger
                .iter()
                .filter(|(_, v)| {
                    v.closed == Some(true)
                        && v.thread_id.is_some()
                        && v.replied_at
                            .as_deref()
                            .and_then(parse_ms)
                            .is_some_and(|t| t > recent)
                })
                .map(|(root, v)| async move {
                    let t = self
                        .discord
                        .get(&format!(
                            "/channels/{}",
                            v.thread_id.as_deref().unwrap_or_default()
                        ))
                        .await
                        .ok()?;
                    (t["thread_metadata"].is_object() && t["thread_metadata"]["archived"] != true)
                        .then(|| root.clone())
                }),
        )
        .await
        .into_iter()
        .flatten()
        .collect();
        if closed.is_empty() && reopened.is_empty() {
            return Ok(0);
        }
        let (c, r) = (closed.clone(), reopened.clone());
        self.store.mutate(move |s| {
            for (root, _) in &c {
                s.entry(root).closed = Some(true);
            }
            for root in &r {
                s.entry(root).closed = Some(false);
            }
        })?;
        join_all(closed.iter().map(|(_, a)| self.archive_owner(a.as_deref()))).await;
        Ok(reopened.len())
    }

    /// A THREAD_UPDATE from the gateway: a tracked thread someone archived stops being tracked
    /// and its agent is archived; a closed one someone reopened is tracked again. What changed,
    /// if anything.
    pub async fn on_thread_update(&self, t: &Value) -> Result<Option<String>, String> {
        let Some(tid) = t["id"].as_str() else {
            return Ok(None);
        };
        let Some(archived) = t["thread_metadata"]["archived"].as_bool() else {
            return Ok(None);
        };
        let tid = tid.to_owned();
        let change = self.store.mutate(move |s| {
            let root = s.root_of_thread(&tid)?;
            let e = s.entry(&root);
            let closed = e.closed == Some(true);
            if archived && !closed {
                e.closed = Some(true);
                Some((root, true, e.agent_id.clone()))
            } else if !archived && closed {
                e.closed = Some(false);
                Some((root, false, None))
            } else {
                None
            }
        })?;
        let Some((root, closed, agent)) = change else {
            return Ok(None);
        };
        if closed {
            self.archive_owner(agent.as_deref()).await;
            Ok(Some(format!("closed {root}")))
        } else {
            Ok(Some(format!("reopened {root}")))
        }
    }

    pub fn status(&self) -> Result<(), String> {
        let s = self.store.load()?;
        self.println(serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?);
        Ok(())
    }
}

/// JS truthiness for the fields triage checks (`archivedAt`).
pub fn has(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}
