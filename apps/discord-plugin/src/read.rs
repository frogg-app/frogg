//! Reading: posts, thread replies and ask answers, as the `pull`, `thread` and dispatch views.

use futures_util::future::join_all;
use serde_json::{json, Value};

use crate::args::{take_flag, take_switch};
use crate::cards::{self};
use crate::ctx::Ctx;
use crate::discord::{self, enc, id_of};
use crate::state::{now_ms, parse_ms, snowflake, Ledger, State};

/// A click on an open ask.
#[derive(Debug, Clone)]
pub struct Answer {
    pub ask_id: String,
    pub root_id: String,
    pub author: String,
    pub choice: Value,
    pub label: String,
}

/// Root posts with a thread the bot replied in and nobody closed.
pub fn tracked(state: &State) -> Vec<(String, Ledger)> {
    state
        .ledger
        .iter()
        .filter(|(_, v)| v.thread_id.is_some() && v.replied_at.is_some() && v.closed != Some(true))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn allowed_by(allowed: &[String], m: &Value) -> bool {
    allowed.is_empty() || allowed.iter().any(|a| a == discord::author_id(m))
}

impl Ctx {
    pub async fn summarise(&self, m: &Value, state: &State) -> Value {
        let id = id_of(m);
        let atts: Vec<String> = self
            .discord
            .download(&self.store.dir, m)
            .await
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        json!({
            "id": id,
            "ts": m["timestamp"],
            "author": discord::username(m),
            "authorId": discord::author_id(m),
            "text": discord::text(m),
            "replyTo": m["message_reference"]["message_id"].as_str(),
            "replyToAuthor": m["referenced_message"]["author"]["username"].as_str(),
            "contextOnly": discord::reply_to_user(m),
            "threadId": m["thread"]["id"].as_str().map(str::to_owned).or_else(|| state.thread_of(id)),
            "attachments": atts,
            "ledger": state.status_of(id),
        })
    }

    /// New human replies in tracked threads, as (root id, message), oldest first.
    pub async fn thread_replies(
        &self,
        state: &State,
        allowed: &[String],
        owner: Option<&str>,
    ) -> Vec<(String, Value)> {
        let jobs = tracked(state)
            .into_iter()
            .filter(|(_, v)| owner.is_none() || v.agent_id.as_deref() == owner)
            .map(|(root, v)| async move {
                let tid = v.thread_id.clone().unwrap_or_default();
                let after = v.thread_cursor.clone().unwrap_or_else(|| tid.clone());
                let msgs = self
                    .discord
                    .fetch_after(&tid, Some(&after), 500)
                    .await
                    .unwrap_or_default();
                msgs.into_iter()
                    .filter(|m| !discord::is_bot(m) && allowed_by(allowed, m))
                    .map(|m| (root.clone(), m))
                    .collect::<Vec<_>>()
            });
        let mut all: Vec<(String, Value)> = join_all(jobs).await.into_iter().flatten().collect();
        all.sort_by_key(|(_, m)| snowflake(id_of(m)));
        all
    }

    /// Clicks on open asks from allowed people, one per ask. Button asks are read off the message
    /// (the listener marks the pick there); older asks fall back to number reacts. Asks stay open
    /// for a week.
    pub async fn answers(
        &self,
        state: &State,
        allowed: &[String],
        owner: Option<&str>,
    ) -> Vec<Answer> {
        let mut out = Vec::new();
        let week = 7 * 86_400_000;
        for (ask_id, a) in state.asks.iter().flatten() {
            if a.answered == Some(true) || parse_ms(&a.at).map_or(true, |t| now_ms() - t > week) {
                continue;
            }
            if let Some(o) = owner {
                if state.agent_of(&a.root_id).as_deref() != Some(o) {
                    continue;
                }
            }
            let m = self.discord.message(&a.thread_id, ask_id).await.ok();
            if a.buttons == Some(true) {
                if let Some(p) = m
                    .as_ref()
                    .and_then(|m| cards::picked_button(&m["components"]))
                {
                    let label = match &p.picks {
                        Some(picks) => picks
                            .iter()
                            .map(|i| {
                                a.options
                                    .get(*i)
                                    .map(|o| o.label.clone())
                                    .unwrap_or_else(|| format!("#{}", i + 1))
                            })
                            .collect::<Vec<_>>()
                            .join(", "),
                        None => {
                            let n = p.choice.as_u64().unwrap_or(0) as usize;
                            n.checked_sub(1)
                                .and_then(|i| a.options.get(i))
                                .map(|o| o.label.clone())
                                .or(p.label.clone())
                                .unwrap_or_default()
                        }
                    };
                    out.push(Answer {
                        ask_id: ask_id.clone(),
                        root_id: a.root_id.clone(),
                        author: p.author,
                        choice: p.choice,
                        label,
                    });
                }
                continue;
            }
            for opt in &a.options {
                let Some(emoji) = &opt.emoji else { continue };
                let r = m.as_ref().and_then(|m| {
                    m["reactions"]
                        .as_array()?
                        .iter()
                        .find(|r| r["emoji"]["name"].as_str() == Some(emoji))
                        .cloned()
                });
                let Some(r) = r else { continue };
                let me = if r["me"].as_bool().unwrap_or(false) {
                    1
                } else {
                    0
                };
                if r["count"].as_u64().unwrap_or(0) <= me {
                    continue;
                }
                let users = self
                    .discord
                    .get(&format!(
                        "/channels/{}/messages/{ask_id}/reactions/{}",
                        a.thread_id,
                        enc(emoji)
                    ))
                    .await
                    .unwrap_or(Value::Null);
                let u = users.as_array().and_then(|us| {
                    us.iter().find(|u| {
                        !u["bot"].as_bool().unwrap_or(false)
                            && (allowed.is_empty()
                                || allowed.iter().any(|x| Some(x.as_str()) == u["id"].as_str()))
                    })
                });
                if let Some(u) = u {
                    out.push(Answer {
                        ask_id: ask_id.clone(),
                        root_id: a.root_id.clone(),
                        author: u["username"].as_str().unwrap_or_default().to_owned(),
                        choice: json!(emoji),
                        label: opt.label.clone(),
                    });
                    break;
                }
            }
        }
        out
    }

    /// `pull [--all] [--limit N] [--start]`: the recovery view, as JSON lines.
    pub async fn pull(&self, mut args: Vec<String>) -> Result<(), String> {
        let channel = self.channel()?;
        let state = self.store.load()?;
        let all = take_switch(&mut args, "--all");
        let start_flag = take_switch(&mut args, "--start");
        let limit = take_flag(&mut args, "--limit")
            .and_then(|n| n.parse().ok())
            .filter(|n| *n > 0)
            .unwrap_or(500);
        let msgs = match &self.me {
            Some(me) => {
                let ids: Vec<String> = state
                    .ledger
                    .iter()
                    .filter(|(_, v)| v.agent_id.as_deref() == Some(me) && v.open == Some(true))
                    .map(|(k, _)| k.clone())
                    .collect();
                let mut got: Vec<Value> =
                    join_all(ids.iter().map(|id| self.discord.message(&channel, id)))
                        .await
                        .into_iter()
                        .filter_map(Result::ok)
                        .collect();
                discord::sort_by_id(&mut got);
                got
            }
            None => {
                self.discord
                    .fetch_after(
                        &channel,
                        if all { None } else { state.cursor.as_deref() },
                        limit,
                    )
                    .await?
            }
        };
        // (burst key, message id, thread root)
        let mut start: Vec<(String, String, Option<String>)> = Vec::new();
        for m in &msgs {
            if discord::is_bot(m) {
                continue;
            }
            let item = self.summarise(m, &state).await;
            self.println(item.to_string());
            if item["contextOnly"] != true && state.status_of(id_of(m)).is_none() {
                start.push((discord::author_id(m).to_owned(), id_of(m).to_owned(), None));
            }
        }
        for (root, m) in self.thread_replies(&state, &[], self.me.as_deref()).await {
            let mut item = self.summarise(&m, &state).await;
            item["inThread"] = json!(root);
            self.println(item.to_string());
            if state.status_of(id_of(&m)).is_none() {
                start.push((
                    format!("thread:{root}"),
                    id_of(&m).to_owned(),
                    Some(root.clone()),
                ));
            }
        }
        for a in self
            .answers(&state, &self.settings.allowed, self.me.as_deref())
            .await
        {
            self.println(
                json!({
                    "type": "answer",
                    "id": a.ask_id,
                    "inThread": a.root_id,
                    "author": a.author,
                    "choice": a.choice,
                    "answer": a.label,
                })
                .to_string(),
            );
        }
        // --start: 🤔 before the agent has read anything. A burst shows one status, on its latest.
        if start_flag {
            let mut last = std::collections::HashMap::new();
            for (k, id, _) in &start {
                last.insert(k.clone(), id.clone());
            }
            join_all(start.iter().map(|(k, id, root)| {
                let kind = if last.get(k) == Some(id) {
                    "thinking"
                } else {
                    "clear"
                };
                async move {
                    if let Err(e) = self.react(id, kind, root.clone()).await {
                        eprintln!("react {id}: {e}");
                    }
                }
            }))
            .await;
        }
        Ok(())
    }

    /// `thread <msgId>`: the messages in the thread hanging off it.
    pub async fn thread(&self, msg_id: &str) -> Result<(), String> {
        let state = self.store.load()?;
        let tid = state.thread_of(msg_id).unwrap_or_else(|| msg_id.to_owned());
        let msgs = self
            .discord
            .get(&format!("/channels/{tid}/messages?limit=100"))
            .await
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        for m in msgs.iter().rev() {
            let s = self.summarise(m, &state).await;
            self.println(s.to_string());
        }
        Ok(())
    }
}
