//! Event-driven dispatch: gateway events go straight to `deliver`, with no REST read.
//!
//! Each MESSAGE_CREATE and ask answer joins the carry, the set of events not yet delivered. A
//! run classifies the carry against the current state, delivers what routes, and keeps whatever
//! did not land:
//! - a post whose delivery failed, or a context reply with nothing to ride with yet. The channel
//!   cursor never passes these, so a restart's catch-up finds them again;
//! - a reply in a thread that isn't tracked yet (the agent hasn't replied there) or is closed. It
//!   is delivered once the thread is tracked or reopened.
//!
//! Everything else (bots, people off the allowlist, other channels, anything already delivered) is
//! dropped.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::ctx::Ctx;
use crate::discord::{self, id_of};
use crate::read::Answer;
use crate::state::{snowflake, State};

/// Undelivered events, messages oldest first.
#[derive(Default, Debug)]
pub struct Carry {
    pub messages: Vec<Carried>,
    pub answers: Vec<Answer>,
}

/// A message and when it arrived.
#[derive(Debug, Clone)]
pub struct Carried {
    pub m: Value,
    pub at: Instant,
}

/// The carry is bounded; what falls off the front is still behind the cursor for catch-up.
const CARRY_MAX: usize = 300;
/// How long a reply waits for its thread to be tracked or reopened.
const ORPHAN_WAIT: Duration = Duration::from_secs(3600);

/// What a carried message is right now.
enum Class {
    /// A post (or a context reply) in the channel.
    Post,
    /// A reply in a tracked thread, for its root.
    Reply(String),
    /// Ours, but it can't route yet.
    Wait,
    Drop,
}

impl Carry {
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty() && self.answers.is_empty()
    }

    pub fn push_message(&mut self, m: Value) {
        let id = id_of(&m).to_owned();
        if id.is_empty() || self.messages.iter().any(|x| id_of(&x.m) == id) {
            return;
        }
        let pos = self
            .messages
            .iter()
            .position(|x| snowflake(id_of(&x.m)) > snowflake(&id))
            .unwrap_or(self.messages.len());
        self.messages.insert(
            pos,
            Carried {
                m,
                at: Instant::now(),
            },
        );
        let n = self.messages.len();
        if n > CARRY_MAX {
            self.messages.drain(..n - CARRY_MAX);
        }
    }

    pub fn push_answer(&mut self, a: Answer) {
        self.answers.retain(|x| x.ask_id != a.ask_id);
        self.answers.push(a);
    }
}

fn classify(state: &State, channel_id: &str, allowed: &[String], c: &Carried) -> Class {
    let m = &c.m;
    if discord::is_bot(m)
        || !(allowed.is_empty() || allowed.iter().any(|a| a == discord::author_id(m)))
    {
        return Class::Drop;
    }
    let id = id_of(m);
    let chan = m["channel_id"].as_str().unwrap_or_default();
    if chan == channel_id {
        // A queued post is the catch-up's to deliver, once a slot frees.
        let queued = state
            .queued
            .as_ref()
            .is_some_and(|q| q.iter().any(|x| x == id));
        return if state.agent_of(id).is_some() || queued {
            Class::Drop
        } else {
            Class::Post
        };
    }
    // A thread started from a post has the post's id; the ledger records it as `threadId` once
    // the bot has replied there.
    let Some(root) = state
        .root_of_thread(chan)
        .or_else(|| state.ledger_get(chan).map(|_| chan.to_owned()))
    else {
        return Class::Drop;
    };
    let Some(v) = state.ledger_get(&root) else {
        return Class::Drop;
    };
    let after = v.thread_cursor.as_deref().unwrap_or(chan);
    if snowflake(id) <= snowflake(after) {
        return Class::Drop;
    }
    if v.replied_at.is_some() && v.closed != Some(true) {
        return Class::Reply(root);
    }
    if c.at.elapsed() < ORPHAN_WAIT {
        Class::Wait
    } else {
        Class::Drop
    }
}

impl Ctx {
    /// Delivers what the carry holds that can route now, and drops what no longer needs
    /// delivering. `None` when there was nothing to deliver (no Discord or daemon calls made).
    pub async fn deliver_events(&self, carry: &mut Carry) -> Result<Option<Vec<String>>, String> {
        let r = self.deliver_carry(carry).await;
        // Whatever happened, keep only what still needs delivering.
        if let Ok(state) = self.store.load() {
            self.prune(&state, carry);
        }
        r
    }

    fn prune(&self, state: &State, carry: &mut Carry) {
        let Ok(channel_id) = self.channel() else {
            return;
        };
        let allowed = &self.settings.allowed;
        carry
            .messages
            .retain(|c| !matches!(classify(state, &channel_id, allowed, c), Class::Drop));
        carry.answers.retain(|a| {
            state
                .asks
                .as_ref()
                .and_then(|x| x.get(&a.ask_id))
                .is_some_and(|x| x.answered != Some(true))
        });
    }

    async fn deliver_carry(&self, carry: &mut Carry) -> Result<Option<Vec<String>>, String> {
        let channel_id = self.channel()?;
        let state = self.store.load()?;
        self.prune(&state, carry);
        let allowed = self.settings.allowed.clone();
        let mut channel = Vec::new();
        let mut replies = Vec::new();
        for c in &carry.messages {
            match classify(&state, &channel_id, &allowed, c) {
                Class::Post => channel.push(c.m.clone()),
                Class::Reply(root) => replies.push((root, c.m.clone())),
                Class::Wait | Class::Drop => {}
            }
        }
        if channel.is_empty() && replies.is_empty() && carry.answers.is_empty() {
            return Ok(None);
        }
        let lock = self.run_lock().await?;
        // Another run (a catch-up, a hand-run dispatch) may have delivered some while we waited.
        let state = self.store.load()?;
        channel.retain(|m| state.agent_of(id_of(m)).is_none());
        replies.retain(|(root, m)| {
            let after = state
                .ledger_get(root)
                .and_then(|v| v.thread_cursor.clone())
                .unwrap_or_default();
            snowflake(id_of(m)) > snowflake(&after)
        });
        let answers: Vec<Answer> = carry
            .answers
            .iter()
            .filter(|a| {
                state
                    .asks
                    .as_ref()
                    .and_then(|x| x.get(&a.ask_id))
                    .is_some_and(|x| x.answered != Some(true))
            })
            .cloned()
            .collect();
        let r = self
            .deliver(&state, &channel, &replies, &answers, false)
            .await;
        if r.is_ok() {
            self.reap_idle().await;
        }
        lock.release();
        r.map(|(_, report, _)| Some(report))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn carry_keeps_id_order_and_drops_duplicates() {
        let mut c = Carry::default();
        for id in ["30", "10", "20", "10"] {
            c.push_message(json!({ "id": id }));
        }
        let ids: Vec<&str> = c.messages.iter().map(|x| id_of(&x.m)).collect();
        assert_eq!(ids, ["10", "20", "30"]);
    }
}
