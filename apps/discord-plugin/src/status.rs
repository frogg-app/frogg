//! The single status react per message (or a card's status line), and typing.

use serde_json::{json, Value};

use crate::cards::{self};
use crate::ctx::Ctx;
use crate::discord::{enc, id_of};
use crate::state::Kind;

pub const FINAL: [&str; 3] = ["done", "error", "clear"];

impl Ctx {
    /// `react <msgId> <kind> [--in <rootId>]`: the bot's single status react on a message.
    pub async fn react(
        &self,
        msg_id: &str,
        kind: &str,
        root: Option<String>,
    ) -> Result<(), String> {
        if kind != "clear" && cards::react_emoji(kind).is_none() {
            return Err(format!(
                "react must be one of {}, clear",
                cards::REACT_KINDS.join(", ")
            ));
        }
        let state = self.store.load()?;
        // A thread reply lives in the thread's channel.
        let channel = match &root {
            Some(r) => state.thread_of(r).unwrap_or_else(|| r.clone()),
            None => self.channel()?,
        };
        // After an interim reply the status lives on that reply; it comes back to the item for
        // the final ✅ / ❌ / clear.
        let holder = state
            .status_on
            .as_ref()
            .and_then(|s| s.get(msg_id))
            .cloned();
        let fin = FINAL.contains(&kind);
        let m = match (&holder, fin) {
            (Some(h), false) => {
                self.set_react(h.channel_id.as_deref().unwrap_or(&channel), &h.msg_id, kind)
                    .await?
            }
            _ => {
                let m = self.set_react(&channel, msg_id, kind).await?;
                if let Some(h) = &holder {
                    // The holder may be gone (a progress card replaced after someone replied below
                    // it); that must not fail the reply that is already posted.
                    if let Err(e) = self
                        .set_react(
                            h.channel_id.as_deref().unwrap_or(&channel),
                            &h.msg_id,
                            "clear",
                        )
                        .await
                    {
                        eprintln!("clear status on {}: {e}", h.msg_id);
                    }
                    let id = msg_id.to_owned();
                    self.store.mutate(move |st| {
                        if let Some(s) = st.status_on.as_mut() {
                            s.shift_remove(&id);
                        }
                    })?;
                }
                m
            }
        };
        // Typing shows where the reply will land: the thread, else the channel.
        if kind == "writing" {
            let at = if root.is_some() {
                channel.clone()
            } else {
                self.store
                    .load()?
                    .thread_of(msg_id)
                    .or_else(|| m["thread"]["id"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| channel.clone())
            };
            self.typing_start(&at);
        } else {
            self.typing_stop();
        }
        let (id, k, ch, in_root) = (msg_id.to_owned(), kind.to_owned(), channel, root.is_some());
        self.store.mutate(move |st| {
            st.kinds.get_or_insert_with(Default::default).insert(
                id.clone(),
                Kind {
                    kind: k.clone(),
                    channel_id: Some(ch),
                },
            );
            if !in_root {
                st.entry(&id).react = Some(k);
            }
        })?;
        Ok(())
    }

    /// Sets the bot's single status react on one message and returns the message as read. Cards
    /// carry the status in their subtitle instead of a react.
    pub async fn set_react(
        &self,
        channel: &str,
        msg_id: &str,
        kind: &str,
    ) -> Result<Value, String> {
        let base = format!("/channels/{channel}/messages/{msg_id}/reactions");
        let m = self.discord.message(channel, msg_id).await?;
        let mut kind = kind;
        if cards::is_card(&m) {
            let _ = self.card_status(channel, &m, kind).await;
            kind = "clear";
        } else if let Some(e) = cards::react_emoji(kind) {
            self.discord.put(&format!("{base}/{}/@me", enc(e))).await?;
        }
        let want = cards::react_emoji(kind);
        for r in m["reactions"].as_array().into_iter().flatten() {
            let name = r["emoji"]["name"].as_str().unwrap_or("");
            if !r["me"].as_bool().unwrap_or(false) || Some(name) == want {
                continue;
            }
            let e = match r["emoji"]["id"].as_str() {
                Some(id) => format!("{name}:{id}"),
                None => name.to_owned(),
            };
            self.discord
                .delete(&format!("{base}/{}/@me", enc(&e)))
                .await?;
        }
        Ok(m)
    }

    /// A card's status line follows the react, so a card shows the agent has picked it up.
    pub async fn card_status(&self, channel: &str, m: &Value, kind: &str) -> Result<(), String> {
        if !cards::is_card(m) {
            return Ok(());
        }
        let mut comps = m["components"].clone();
        let bx = &mut comps[0];
        if bx["components"][0]["type"] != 10 {
            return Ok(());
        }
        let label = match cards::card_status_label(kind) {
            Some(l) => l,
            None if cards::has_pick(&bx["components"]) => "✅ Answered",
            None => return Ok(()),
        };
        let content = bx["components"][0]["content"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        let Some(next) = cards::restatus(&content, label) else {
            return Ok(());
        };
        bx["components"][0]["content"] = json!(next);
        self.discord
            .patch(
                &format!("/channels/{channel}/messages/{}", id_of(m)),
                &json!({ "flags": m["flags"], "components": comps }),
            )
            .await?;
        Ok(())
    }

    /// 👀 on a new item the bot hasn't reacted to yet; an agent's 🤔 is never downgraded.
    pub async fn seen(&self, channel: &str, msg_id: &str) -> Result<(), String> {
        let m = self.discord.message(channel, msg_id).await?;
        if cards::is_card(&m) {
            return self.card_status(channel, &m, "eyes").await;
        }
        if m["reactions"]
            .as_array()
            .is_some_and(|rs| rs.iter().any(|r| r["me"] == true))
        {
            return Ok(());
        }
        self.discord
            .put(&format!(
                "/channels/{channel}/messages/{msg_id}/reactions/{}/@me",
                enc("👀")
            ))
            .await
            .map(|_| ())
    }
}
