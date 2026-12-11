//! Routing new messages to agents. Each thread belongs to one agent, which keeps its context: a
//! reply goes to that agent (steered into its turn if it is working, a new turn if idle or
//! archived). Only a new post, or a thread with no live owner, boots a new agent. The messages go
//! into the agent's conversation, and state commits only once delivery succeeded, so a failure is
//! retried (the service's backoff, or the next catch-up).

use std::collections::HashMap;
use std::time::Duration;

use futures_util::future::join_all;
use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::discord::{self, id_of};
use crate::prompt::{first_head, HOWTO, WAKE_HEAD};
use crate::read::Answer;
use crate::relay::prompts;
use crate::route::Job;
use crate::state::{snowflake, Current, DirLock, ItemRef, State};

/// Holds `dispatch.lock` for a run, so the service's event runs, its catch-up and a hand-run
/// `dispatch` never deliver the same messages twice. Refreshed while held; broken if a holder
/// died.
pub(crate) struct RunLock {
    _lock: DirLock,
    stop: tokio::sync::oneshot::Sender<()>,
}

const RUN_LOCK_STALE: Duration = Duration::from_secs(120);

impl RunLock {
    pub(crate) fn release(self) {
        let _ = self.stop.send(());
    }
}

impl Ctx {
    fn run_lock_path(&self) -> std::path::PathBuf {
        self.store.dir.join("dispatch.lock")
    }

    pub(crate) async fn run_lock(&self) -> Result<RunLock, String> {
        std::fs::create_dir_all(&self.store.dir).map_err(|e| e.to_string())?;
        let path = self.run_lock_path();
        let lock = loop {
            if let Some(l) = DirLock::try_acquire(&path, RUN_LOCK_STALE)? {
                break l;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        let (stop, mut rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    _ = tokio::time::sleep(Duration::from_secs(20)) => DirLock::touch(&path),
                }
            }
        });
        Ok(RunLock { _lock: lock, stop })
    }

    /// `dispatch [--dry-run]`. Returns the pass reports.
    pub async fn dispatch(&self, dry: bool) -> Result<Vec<String>, String> {
        self.catch_up(dry).await.map(|(reports, _)| reports)
    }

    /// The full read-route-deliver run (`dispatch`, and the service's catch-up when the gateway
    /// connects). Returns the pass reports and the posts held for later (context replies with
    /// nothing to ride with yet).
    pub async fn catch_up(&self, dry: bool) -> Result<(Vec<String>, Vec<Value>), String> {
        let lock = if dry {
            None
        } else {
            Some(self.run_lock().await?)
        };
        let r = self.dispatch_locked(dry).await;
        if let Some(l) = lock {
            l.release();
        }
        r
    }

    async fn dispatch_locked(&self, dry: bool) -> Result<(Vec<String>, Vec<Value>), String> {
        if !dry {
            self.migrate_sent().await?;
        }
        let mut reports = Vec::new();
        let mut held = Vec::new();
        // Delivering can surface more (a reopened thread's replies), so keep going until a pass
        // finds nothing.
        for pass in 0..5 {
            let (found, report, h) = self.dispatch_pass(dry, pass == 0).await?;
            reports.extend(report);
            held = h;
            if !found || dry {
                break;
            }
        }
        if !dry {
            let checked = self.check_back().await;
            if !checked.is_empty() {
                self.println(checked.join("\n"));
                reports.extend(checked);
            }
            let woke = self.watchdog().await;
            if !woke.is_empty() {
                self.println(woke.join("\n"));
                reports.extend(woke);
            }
            self.reap_idle().await;
        }
        Ok((reports, held))
    }

    /// Older dispatch tracked delivery in a "sent" list. Commit what it delivered into the
    /// cursors, so nothing is sent twice, then drop the old bookkeeping.
    pub async fn migrate_sent(&self) -> Result<(), String> {
        let state = self.store.load()?;
        if state.sent.is_none() && state.pulled.is_none() && state.steered.is_none() {
            return Ok(());
        }
        let old: std::collections::HashSet<String> = state
            .sent
            .clone()
            .or_else(|| state.steered.clone())
            .unwrap_or_default()
            .into_iter()
            .collect();
        let (replies, picked) = tokio::join!(
            self.thread_replies(&state, &[], None),
            self.answers(&state, &[], None)
        );
        self.store.mutate(move |s| {
            // Oldest first, and only up to the first reply never sent, so none is skipped.
            let mut blocked = std::collections::HashSet::new();
            for (root, m) in &replies {
                if blocked.contains(root) || !old.contains(id_of(m)) {
                    blocked.insert(root.clone());
                    continue;
                }
                s.entry(root).thread_cursor = Some(id_of(m).to_owned());
            }
            for a in &picked {
                if old.contains(&format!("answer:{}", a.ask_id)) {
                    if let Some(x) = s.asks.as_mut().and_then(|x| x.get_mut(&a.ask_id)) {
                        x.answered = Some(true);
                    }
                }
            }
            s.sent = None;
            s.steered = None;
            s.pulled = None;
        })
    }

    /// One read-route-deliver pass: whether it found anything, and what it did. The REST read
    /// here is the catch-up; while the gateway is up, events feed `deliver` directly.
    async fn dispatch_pass(
        &self,
        dry: bool,
        sweep: bool,
    ) -> Result<(bool, Vec<String>, Vec<Value>), String> {
        let channel_id = self.channel()?;
        let allowed = self.settings.allowed.clone();
        let state = self.store.load()?;
        let (channel, replies, picked, reopened) = tokio::join!(
            self.discord
                .fetch_after(&channel_id, state.cursor.as_deref(), 500),
            self.thread_replies(&state, &allowed, None),
            self.answers(&state, &allowed, None),
            async {
                if dry || !sweep {
                    return 0;
                }
                self.sweep_closed(&state).await.unwrap_or_else(|e| {
                    eprintln!("sweep: {e}");
                    0
                })
            }
        );
        let channel = channel?;
        let (found, report, held) = self
            .deliver(&state, &channel, &replies, &picked, dry)
            .await?;
        // A thread reopened this pass was still read as closed: go again so its replies route.
        Ok((found || reopened > 0, report, held))
    }

    /// Routes and delivers one batch (channel posts, thread replies, ask answers), commits what
    /// was delivered and moves the channel cursor up to the first post that wasn't. Whether it
    /// delivered anything, what it did, and the posts it held back.
    pub(crate) async fn deliver(
        &self,
        state: &State,
        channel: &[Value],
        replies: &[(String, Value)],
        picked: &[Answer],
        dry: bool,
    ) -> Result<(bool, Vec<String>, Vec<Value>), String> {
        let channel_id = self.channel()?;
        let allowed = self.settings.allowed.clone();
        let (mut jobs, held) =
            crate::route::route(state, &channel_id, channel, replies, picked, &allowed);
        if dry {
            let mut out = Vec::new();
            for (k, j) in &jobs {
                let line = format!(
                    "{k}: {}\n{}",
                    j.owner.as_deref().unwrap_or("new agent"),
                    self.render(j).await
                );
                self.println(line.clone());
                out.push(line);
            }
            return Ok((!jobs.is_empty(), out, Vec::new()));
        }
        // Render every job first, then send one message per live owner.
        for j in jobs.values_mut() {
            j.parts = self.parts(j).await;
        }
        let relay = self.relays().await;
        let owner_ids: Vec<String> = {
            let mut v: Vec<String> = jobs.values().filter_map(|j| j.owner.clone()).collect();
            v.dedup();
            let mut seen = std::collections::HashSet::new();
            v.retain(|x| seen.insert(x.clone()));
            v
        };
        let owners: HashMap<String, Option<String>> = join_all(
            owner_ids
                .iter()
                .map(|id| async move { (id.clone(), self.agent_status(id).await) }),
        )
        .await
        .into_iter()
        .collect();
        // New agents read the brief from the checkout: refresh it once per run that boots one.
        if jobs.values().any(|j| {
            j.owner
                .as_ref()
                .and_then(|o| owners.get(o).cloned().flatten())
                .is_none()
        }) {
            self.refresh_repo().await;
        }
        let mut sends: IndexMap<String, Vec<&Job>> = IndexMap::new();
        for j in jobs.values() {
            if let Some(o) = &j.owner {
                if owners.get(o).cloned().flatten().is_some() {
                    sends.entry(o.clone()).or_default().push(j);
                }
            }
        }
        let sent: HashMap<String, bool> = join_all(sends.iter().map(|(id, js)| async move {
            let parts: Vec<crate::relay::Part> = js.iter().flat_map(|j| j.parts.clone()).collect();
            let list = prompts(&parts, WAKE_HEAD, HOWTO, relay);
            let ok = match self.steer_prompts(id, &list).await {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("steer {id}: {e}; spawning new agents");
                    false
                }
            };
            (id.clone(), ok)
        }))
        .await
        .into_iter()
        .collect();
        let entries: Vec<(String, Job)> = jobs.clone().into_iter().collect();
        let results: Vec<Result<String, String>> = join_all(entries.iter().map(|(key, j)| {
            let owners = &owners;
            let sent = &sent;
            let state = &state;
            async move {
                let live = j
                    .owner
                    .as_ref()
                    .and_then(|o| owners.get(o).cloned().flatten());
                if let (Some(owner), Some(live)) = (&j.owner, &live) {
                    if sent.get(owner) == Some(&true) {
                        self.supersede_asks(j).await;
                        self.commit(j, owner)?;
                        let busy = live == "running" || live == "initializing";
                        let heads = self.all_heads(state, j);
                        let rs = join_all(heads.iter().map(|(c, id)| async move {
                            if busy {
                                self.seen(c, id).await
                            } else {
                                self.set_react(c, id, "thinking").await.map(|_| ())
                            }
                        }))
                        .await;
                        if let Some(Err(e)) = rs.into_iter().find(Result::is_err) {
                            eprintln!("{key}: react: {e}");
                        }
                        return Ok(format!(
                            "{} {owner} ({key})",
                            if busy { "steered" } else { "woke" }
                        ));
                    }
                }
                let topic = match &j.title {
                    Some(t) => Some(t.clone()),
                    None => {
                        let root = &j.roots[0];
                        let ch = state.thread_of(root).unwrap_or_else(|| root.clone());
                        self.discord
                            .get(&format!("/channels/{ch}"))
                            .await
                            .ok()
                            .and_then(|t| t["name"].as_str().map(str::to_owned))
                    }
                };
                let list = prompts(&j.parts, &first_head(j), HOWTO, relay);
                let first = &list[0];
                let agent = self
                    .spawn(
                        &first.text,
                        topic.as_deref(),
                        &first.images,
                        first.on_behalf_of.as_ref(),
                    )
                    .await?;
                let agent_id = agent["id"].as_str().unwrap_or_default().to_owned();
                // The agent has the first author's messages: a failed follow-up is logged, not
                // retried, or the next run would spawn a second agent for the same posts.
                if list.len() > 1 {
                    if let Err(e) = self.steer_prompts(&agent_id, &list[1..]).await {
                        eprintln!("spawn {agent_id}: later authors not sent: {e}");
                    }
                }
                self.supersede_asks(j).await;
                self.commit(j, &agent_id)?;
                let heads = self.all_heads(state, j);
                let rs = join_all(
                    heads
                        .iter()
                        .map(|(c, id)| async move { self.set_react(c, id, "thinking").await }),
                )
                .await;
                if let Some(Err(e)) = rs.into_iter().find(Result::is_err) {
                    eprintln!("{key}: thinking react failed: {e}");
                }
                Ok(format!("spawned {agent_id} ({key})"))
            }
        }))
        .await;
        // The channel cursor stops before the first post that wasn't delivered (or is held).
        let mut stop: Vec<String> = held.clone();
        for ((key, j), r) in entries.iter().zip(&results) {
            if let Err(e) = r {
                eprintln!("{key}: {e}");
                stop.extend(
                    j.posts
                        .iter()
                        .chain(&j.context)
                        .map(|m| id_of(m).to_owned()),
                );
            }
        }
        let stop = stop.into_iter().min_by_key(|s| snowflake(s));
        let up_to = channel
            .iter()
            .rev()
            .find(|m| {
                stop.as_ref()
                    .map_or(true, |s| snowflake(id_of(m)) < snowflake(s))
            })
            .map(|m| id_of(m).to_owned());
        if let Some(u) = up_to {
            self.store.mutate(move |s| {
                if s.cursor
                    .as_deref()
                    .map_or(true, |c| snowflake(&u) > snowflake(c))
                {
                    s.cursor = Some(u);
                }
            })?;
        }
        let done: Vec<String> = results.into_iter().filter_map(Result::ok).collect();
        let report = if done.is_empty() {
            vec!["nothing new".to_owned()]
        } else {
            done.clone()
        };
        self.println(report.join("\n"));
        let held: Vec<Value> = channel
            .iter()
            .filter(|m| held.iter().any(|h| h == id_of(m)))
            .cloned()
            .collect();
        Ok((!done.is_empty(), report, held))
    }

    /// A typed reply in a thread supersedes its open ask cards: their buttons and dropdowns are
    /// disabled and the ask closed, so nobody clicks an option after answering in words. Runs
    /// before `commit`; failures are logged.
    async fn supersede_asks(&self, j: &Job) {
        let roots: std::collections::HashSet<&str> =
            j.replies.iter().map(|(r, _)| r.as_str()).collect();
        if roots.is_empty() {
            return;
        }
        let picked: std::collections::HashSet<&str> =
            j.answers.iter().map(|a| a.ask_id.as_str()).collect();
        let Ok(state) = self.store.load() else { return };
        let open: Vec<(String, String)> = state
            .asks
            .unwrap_or_default()
            .into_iter()
            .filter(|(id, a)| {
                a.buttons == Some(true)
                    && a.answered != Some(true)
                    && roots.contains(a.root_id.as_str())
                    && !picked.contains(id.as_str())
            })
            .map(|(id, a)| (id, a.thread_id))
            .collect();
        for (ask_id, thread) in open {
            if let Ok(m) = self.discord.message(&thread, &ask_id).await {
                if m["components"].is_array() {
                    let body = json!({
                        "flags": m["flags"],
                        "components": disable_rows(&m["components"]),
                    });
                    if let Err(e) = self
                        .discord
                        .patch(&format!("/channels/{thread}/messages/{ask_id}"), &body)
                        .await
                    {
                        eprintln!("supersede {ask_id}: {e}");
                    }
                }
            }
            let id = ask_id.clone();
            let _ = self.store.mutate(move |s| {
                if let Some(a) = s.asks.as_mut().and_then(|x| x.get_mut(&id)) {
                    a.answered = Some(true);
                }
            });
        }
    }

    /// The job's status messages plus the ask cards it answers.
    fn all_heads(&self, state: &State, j: &Job) -> Vec<(String, String)> {
        let mut h = j.heads.clone();
        for a in &j.answers {
            if let Some(t) = state.asks.as_ref().and_then(|x| x.get(&a.ask_id)) {
                h.push((t.thread_id.clone(), a.ask_id.clone()));
            }
        }
        h
    }

    /// Records a delivered job: its posts open for that agent, its threads owned by it, thread
    /// cursors past the delivered replies, answered asks closed. Runs only after delivery.
    fn commit(&self, j: &Job, agent_id: &str) -> Result<(), String> {
        let j = j.clone();
        let agent = agent_id.to_owned();
        self.store.mutate(move |s| {
            for m in &j.posts {
                let e = s.entry(id_of(m));
                e.agent_id = Some(agent.clone());
                e.open = Some(true);
                e.author_id = Some(discord::author_id(m).to_owned());
            }
            for m in &j.context {
                let e = s.entry(id_of(m));
                e.agent_id = Some(agent.clone());
                if e.status.is_none() {
                    e.status = Some("skip".into());
                }
            }
            for r in &j.roots {
                s.entry(r).agent_id = Some(agent.clone());
            }
            for (root, m) in &j.replies {
                let e = s.entry(root);
                if e.thread_cursor
                    .as_deref()
                    .map_or(true, |c| snowflake(id_of(m)) > snowflake(c))
                {
                    e.thread_cursor = Some(id_of(m).to_owned());
                }
            }
            for a in &j.answers {
                if let Some(x) = s.asks.as_mut().and_then(|x| x.get_mut(&a.ask_id)) {
                    x.answered = Some(true);
                }
            }
            // What `triage` acts on by default: this job's thread and its latest message.
            let root = j
                .roots
                .first()
                .cloned()
                .or_else(|| j.posts.last().map(|m| id_of(m).to_owned()))
                .unwrap_or_default();
            let last = j.heads.last().map(|(_, id)| id.clone());
            let items = s.items.get_or_insert_with(Default::default);
            for m in j.posts.iter().chain(j.replies.iter().map(|(_, m)| m)) {
                items.insert(
                    id_of(m).to_owned(),
                    ItemRef {
                        root: root.clone(),
                        agent_id: Some(agent.clone()),
                    },
                );
            }
            let n = items.len();
            if n > 300 {
                items.drain(..n - 300);
            }
            s.current.get_or_insert_with(Default::default).insert(
                agent.clone(),
                Current {
                    root,
                    item: last,
                    in_thread: !j.roots.is_empty(),
                },
            );
        })
    }
}

/// Every non-link button and every dropdown disabled, at any depth.
pub(crate) fn disable_rows(v: &Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(disable_rows).collect()),
        Value::Object(o) => {
            let mut o = o.clone();
            let t = o.get("type").and_then(Value::as_u64);
            let link = o.get("style").and_then(Value::as_u64) == Some(5);
            if (t == Some(2) && !link) || t == Some(3) {
                o.insert("disabled".into(), Value::Bool(true));
            } else if let Some(c) = o.get("components").cloned() {
                o.insert("components".into(), disable_rows(&c));
            }
            Value::Object(o)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod supersede_tests {
    use super::disable_rows;
    use serde_json::json;

    #[test]
    fn disables_ask_controls_not_links() {
        let v = json!([{ "type": 17, "components": [
            { "type": 10, "content": "x" },
            { "type": 1, "components": [
                { "type": 2, "style": 2, "custom_id": "ask:0" },
                { "type": 2, "style": 5, "url": "https://x" }
            ]},
            { "type": 1, "components": [{ "type": 3, "custom_id": "askm" }] }
        ]}]);
        let d = disable_rows(&v);
        let rows = &d[0]["components"];
        assert_eq!(rows[1]["components"][0]["disabled"], true);
        assert!(rows[1]["components"][1].get("disabled").is_none());
        assert_eq!(rows[2]["components"][0]["disabled"], true);
        assert!(rows[0].get("disabled").is_none());
    }
}
