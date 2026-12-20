//! Posting a reply in an item's thread: plain chunks or a card, asks, the status hand-over and
//! settling the item.

use serde_json::{json, Value};

use crate::args::{take_all, take_flag, take_switch};
use crate::cards::{self, Ask};
use crate::ctx::Ctx;
use crate::discord::{self, id_of};
use crate::state::{now_iso, Ask as AskRec, AskOption, Loc};
use crate::status::FINAL;
use crate::triage::agent_name;

/// What `reply` posts.
#[derive(Debug, Clone, Default)]
pub struct ReplyOpts {
    pub msg_id: String,
    pub body: String,
    pub title: Option<String>,
    pub done_id: Option<String>,
    pub ask: Option<String>,
    pub multi: bool,
    pub status_id: Option<String>,
    pub card: Option<String>,
    pub fields: Vec<String>,
    pub images: Vec<String>,
    pub sessions: Vec<String>,
}

impl Ctx {
    pub fn parse_reply_args(&self, mut args: Vec<String>) -> Result<ReplyOpts, String> {
        let fields = take_all(&mut args, "--field");
        let images = take_all(&mut args, "--image");
        let sessions = take_all(&mut args, "--session");
        let card = take_flag(&mut args, "--card");
        let status_id = take_flag(&mut args, "--status");
        let multi = take_switch(&mut args, "--multi");
        let ask = take_flag(&mut args, "--ask");
        let title = take_flag(&mut args, "--title");
        let done_id = take_flag(&mut args, "--done");
        let msg_id = args.first().cloned().ok_or("reply: pass a message id")?;
        let mut body = args[1..].join(" ");
        if body == "-" {
            body = self.read_stdin()?;
        }
        Ok(ReplyOpts {
            msg_id,
            body,
            title,
            done_id,
            ask,
            multi,
            status_id,
            card,
            fields,
            images,
            sessions,
        })
    }

    /// Posts in `msg_id`'s thread (creating it), as plain text or a card; returns the thread id.
    pub async fn reply(&self, o: ReplyOpts) -> Result<String, String> {
        if o.body.trim().is_empty() {
            return Err("empty reply".into());
        }
        let ask: Option<Ask> = match &o.ask {
            Some(opts) => Some(cards::parse_ask(opts, o.multi)?),
            None => None,
        };
        let msg_id = o.msg_id.as_str();
        let tid = self.thread_for(msg_id, o.title.as_deref()).await?;
        self.typing_stop();
        let last = match &o.card {
            Some(kind) => self.post_card(&tid, kind, &o, ask.as_ref()).await?,
            None => self.post_plain(&tid, &o.body, ask.as_ref()).await?,
        };
        let last_id = id_of(&last).to_owned();
        if let Some(status_id) = &o.status_id {
            self.take_over_status(status_id, &tid, &last_id).await?;
        }
        if let Some(a) = &ask {
            self.record_ask(a, msg_id, &tid, &last_id, &o.body)?;
        }
        // The replying agent owns the thread unless dispatch already gave it to one.
        let me = self.me.clone();
        let t = tid.clone();
        self.store.mutate(move |after| {
            let e = after.entry(msg_id);
            e.thread_id = Some(t);
            e.replied_at = Some(now_iso());
            if e.agent_id.is_none() {
                e.agent_id = me;
            }
        })?;
        if let Some(done_id) = &o.done_id {
            self.settle(done_id, msg_id, &tid, &last_id, ask.is_some())
                .await?;
        }
        self.println(tid.clone());
        Ok(tid)
    }

    /// The item's thread, opened off the post (named `title`, else its first line) if missing.
    async fn thread_for(&self, msg_id: &str, title: Option<&str>) -> Result<String, String> {
        if let Some(t) = self.store.load()?.thread_of(msg_id) {
            return Ok(t);
        }
        let channel = self.channel()?;
        let m = self.discord.message(&channel, msg_id).await?;
        if let Some(t) = m["thread"]["id"].as_str() {
            return Ok(t.to_owned());
        }
        let first = discord::text(&m)
            .split('\n')
            .next()
            .unwrap_or("")
            .to_owned();
        let name = cards::cut(
            title
                .filter(|t| !t.is_empty())
                .or(Some(first.as_str()).filter(|s| !s.is_empty()))
                .unwrap_or("frogg triage"),
            90,
        );
        let t = self
            .discord
            .post(
                &format!("/channels/{channel}/messages/{msg_id}/threads"),
                &json!({ "name": name, "auto_archive_duration": 10080 }),
            )
            .await?;
        // The agent's session takes the thread's name, so it reads as the task.
        if let Some(me) = &self.me {
            self.rename(me, &name).await;
        }
        Ok(t["id"].as_str().unwrap_or_default().to_owned())
    }

    /// Plain chunks, the ask's buttons on the last one.
    async fn post_plain(&self, tid: &str, body: &str, ask: Option<&Ask>) -> Result<Value, String> {
        // A plain message after a progress card: the outcome would land above it, so the next
        // card posts fresh.
        let t = tid.to_owned();
        self.store.mutate(move |s1| {
            if let Some(p) = s1.progress_card.as_mut() {
                p.shift_remove(&t);
            }
        })?;
        let parts = cards::chunks(body, 1900);
        let n = parts.len();
        let mut posted = Value::Null;
        for (k, c) in parts.into_iter().enumerate() {
            let mut b = json!({ "content": c, "allowed_mentions": { "parse": [] } });
            if let (Some(a), true) = (ask, k + 1 == n) {
                b["components"] = Value::Array(cards::ask_rows(a));
            }
            posted = self
                .discord
                .post(&format!("/channels/{tid}/messages"), &b)
                .await?;
        }
        Ok(posted)
    }

    /// `--status <item>`: an interim reply takes over the item's status react, so it sits on the
    /// thread's latest message.
    async fn take_over_status(
        &self,
        status_id: &str,
        tid: &str,
        last_id: &str,
    ) -> Result<(), String> {
        let status_id = &status_id.to_owned();
        let tid = tid.to_owned();
        let last_id = last_id.to_owned();
        let s0 = self.store.load()?;
        let cur = s0.kinds.as_ref().and_then(|k| k.get(status_id)).cloned();
        let from = s0
            .status_on
            .as_ref()
            .and_then(|x| x.get(status_id))
            .cloned()
            .unwrap_or_else(|| Loc {
                channel_id: cur
                    .as_ref()
                    .and_then(|c| c.channel_id.clone())
                    .or_else(|| (status_id != &tid).then(|| tid.clone())),
                msg_id: status_id.clone(),
            });
        let kind = cur
            .as_ref()
            .map(|c| c.kind.as_str())
            .filter(|k| !FINAL.contains(k))
            .unwrap_or("working");
        self.set_react(&tid, &last_id, kind).await?;
        let again = Loc {
            channel_id: from.channel_id.clone(),
            msg_id: status_id.clone(),
        };
        for at in [from, again] {
            if let Some(ch) = &at.channel_id {
                if at.msg_id != last_id {
                    let _ = self.set_react(ch, &at.msg_id, "clear").await;
                }
            }
        }
        let (sid, t, l) = (status_id.clone(), tid.clone(), last_id.clone());
        self.store.mutate(move |s1| {
            s1.status_on.get_or_insert_with(Default::default).insert(
                sid,
                Loc {
                    channel_id: Some(t),
                    msg_id: l,
                },
            );
        })?;
        Ok(())
    }

    fn record_ask(
        &self,
        a: &Ask,
        msg_id: &str,
        tid: &str,
        last_id: &str,
        body: &str,
    ) -> Result<(), String> {
        // The question's headline, so clients can quote it beside the answer.
        let question: String = body
            .lines()
            .map(|l| l.trim().trim_start_matches('#').trim())
            .find(|l| !l.is_empty())
            .unwrap_or_default()
            .chars()
            .take(500)
            .collect();
        let mut extra = crate::state::Obj::default();
        if !question.is_empty() {
            extra.insert("question".into(), serde_json::Value::String(question));
        }
        let rec = AskRec {
            root_id: msg_id.to_owned(),
            thread_id: tid.to_owned(),
            options: a
                .opts
                .iter()
                .map(|x| AskOption {
                    emoji: None,
                    label: x.label.clone(),
                })
                .collect(),
            buttons: Some(true),
            at: now_iso(),
            answered: None,
            extra,
        };
        let l = last_id.to_owned();
        self.store.mutate(move |st| {
            st.asks.get_or_insert_with(Default::default).insert(l, rec);
        })?;
        Ok(())
    }

    /// The final reply: answered ask cards settle, the item is marked (done, or needs-user for an
    /// ask) and its react cleared, and so is every other working status in the thread.
    async fn settle(
        &self,
        done_id: &str,
        msg_id: &str,
        tid: &str,
        last_id: &str,
        asked: bool,
    ) -> Result<(), String> {
        let done_id = &done_id.to_owned();
        // Every answered ask card in the thread settles on "✅ Answered".
        let asks: Vec<(String, AskRec)> = self
            .store
            .load()?
            .asks
            .unwrap_or_default()
            .into_iter()
            .filter(|(id, a)| a.thread_id == tid && id != last_id)
            .collect();
        for (ask_id, _) in asks {
            if let Ok(m) = self.discord.message(tid, &ask_id).await {
                let _ = self.card_status(tid, &m, "clear").await;
            }
        }
        if self.store.load()?.status_of(done_id).is_none() {
            self.mark(done_id, if asked { "needs-user" } else { "done" }, None)?;
        }
        // The reply card is the outcome, so the item's react is cleared, not turned into ✅.
        if done_id == msg_id {
            self.react(msg_id, "clear", None).await?;
        } else {
            self.react(done_id, "clear", Some(msg_id.to_owned()))
                .await?;
        }
        // The final reply closes the thread's burst: any other message still showing a
        // working status is cleared too.
        let open: Vec<String> = self
            .store
            .load()?
            .kinds
            .unwrap_or_default()
            .into_iter()
            .filter(|(id, k)| {
                id != done_id
                    && (k.channel_id.as_deref() == Some(tid) || id == msg_id)
                    && !FINAL.contains(&k.kind.as_str())
            })
            .map(|(id, _)| id)
            .collect();
        for id in open {
            let r = if id == msg_id {
                self.react(&id, "clear", None).await
            } else {
                self.react(&id, "clear", Some(msg_id.to_owned())).await
            };
            if let Err(e) = r {
                eprintln!("clear {id}: {e}");
            }
        }
        Ok(())
    }

    pub async fn rename(&self, agent_id: &str, name: &str) {
        let r = match self.daemon().await {
            Ok(d) => {
                d.update_agent_name(agent_id, &agent_name(&self.bot_name().await, name))
                    .await
            }
            Err(e) => Err(e),
        };
        if let Err(e) = r {
            eprintln!("rename: {e}");
        }
    }

    /// `typing <channelId>`: re-sends the typing indicator for up to three minutes.
    pub async fn typing_loop(&self, channel: &str) {
        for _ in 0..22 {
            let _ = self
                .discord
                .post_empty(&format!("/channels/{channel}/typing"))
                .await;
            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
        }
    }
}
