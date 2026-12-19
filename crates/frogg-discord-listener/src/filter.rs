// Which gateway events wake the triage command. Pure state machine over Gateway dispatch payloads,
// so it is tested without a connection.

use crate::config::Config;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trigger {
    /// A new top-level post in a watched channel. Debounced.
    Post,
    /// A reply in a thread the bot is in, or under a watched channel. Debounced.
    ThreadReply,
    /// Someone reacted on one of the bot's messages in triage's channel or threads: an answer to a
    /// `reply --ask` question. Fires immediately.
    Reaction,
    /// The bot was @mentioned. Fires immediately.
    Mention,
}

impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Trigger::Post => "post",
            Trigger::ThreadReply => "thread",
            Trigger::Reaction => "reaction",
            Trigger::Mention => "mention",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub trigger: Trigger,
    pub channel_id: String,
    pub message_id: String,
    /// The triage command will see this message (watched channel or a thread under it / joined),
    /// so the listener can react 👀 on receipt. False for mentions elsewhere.
    pub triaged: bool,
    /// Messages in a row that triage treats as one item share a burst: one author's posts in a
    /// channel, or any replies in one thread. The 👀 sits on the burst's latest message only.
    pub burst: String,
}

/// Message types that are people talking: DEFAULT and REPLY. Skips joins, pins, thread-created notices.
const HUMAN_TYPES: [u64; 2] = [0, 19];

#[derive(Debug, Default)]
pub struct Filter {
    pub bot_id: Option<String>,
    guild_id: Option<String>,
    channels: HashSet<String>,
    allowed: HashSet<String>,
    /// Threads the bot is a member of.
    joined: HashSet<String>,
    /// Known thread -> parent channel.
    parents: HashMap<String, String>,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

impl Filter {
    pub fn new(cfg: &Config) -> Self {
        Filter {
            guild_id: cfg.guild_id.clone(),
            channels: cfg.channels.clone(),
            allowed: cfg.allowed.clone(),
            ..Default::default()
        }
    }

    /// `!frogg link CODE` from a human in our guild: (author id, username, code). Anyone may
    /// link, not only allowed users; the daemon checks the code against a pending link.
    pub fn link_request(&self, t: &str, m: &Value) -> Option<(String, String, String)> {
        if t != "MESSAGE_CREATE" || !self.our_guild(m) {
            return None;
        }
        let author = m.get("author")?;
        let id = s(author, "id")?;
        if self.is_bot(Some(id))
            || author.get("bot").and_then(Value::as_bool) == Some(true)
            || m.get("webhook_id").is_some_and(|w| !w.is_null())
        {
            return None;
        }
        let code = crate::attest::link_code(s(m, "content")?)?;
        let name = s(author, "username").unwrap_or(id).to_owned();
        Some((id.to_owned(), name, code))
    }

    #[cfg(test)]
    pub fn joined_count(&self) -> usize {
        self.joined.len()
    }

    fn our_guild(&self, d: &Value) -> bool {
        match (&self.guild_id, s(d, "guild_id")) {
            (Some(want), Some(got)) => want == got,
            (Some(_), None) => false, // DMs and unknown
            (None, g) => g.is_some(),
        }
    }

    fn is_bot(&self, id: Option<&str>) -> bool {
        id.is_some() && id == self.bot_id.as_deref()
    }

    fn learn_thread(&mut self, t: &Value) {
        let Some(id) = s(t, "id") else { return };
        // 10, 11, 12: announcement, public and private threads.
        if !matches!(t.get("type").and_then(Value::as_u64), Some(10..=12)) {
            return;
        }
        if let Some(p) = s(t, "parent_id") {
            self.parents.insert(id.to_owned(), p.to_owned());
        }
        let ours = t.get("member").is_some_and(|m| !m.is_null())
            || (t.get("newly_created").and_then(Value::as_bool) == Some(true)
                && self.is_bot(s(t, "owner_id")));
        if ours {
            self.joined.insert(id.to_owned());
        }
    }

    fn forget_thread(&mut self, id: &str) {
        self.joined.remove(id);
        self.parents.remove(id);
    }

    /// Feeds one Gateway dispatch (op 0) event. Returns a hit when it should wake the command.
    pub fn on_dispatch(&mut self, t: &str, d: &Value) -> Option<Hit> {
        match t {
            "READY" => {
                self.bot_id = d
                    .pointer("/user/id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.joined.clear();
                self.parents.clear();
                None
            }
            "GUILD_CREATE" => {
                if self.our_guild(&serde_json::json!({ "guild_id": s(d, "id") })) {
                    for th in d
                        .get("threads")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        self.learn_thread(th);
                    }
                }
                None
            }
            "THREAD_CREATE" | "THREAD_UPDATE" => {
                self.learn_thread(d);
                None
            }
            "THREAD_DELETE" => {
                if let Some(id) = s(d, "id") {
                    self.forget_thread(id);
                }
                None
            }
            "THREAD_LIST_SYNC" => {
                for th in d
                    .get("threads")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    self.learn_thread(th);
                }
                for m in d
                    .get("members")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(id) = s(m, "id") {
                        self.joined.insert(id.to_owned());
                    }
                }
                None
            }
            "THREAD_MEMBERS_UPDATE" => {
                let id = s(d, "id")?.to_owned();
                let me = self.bot_id.clone()?;
                let added = d
                    .get("added_members")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten();
                if added
                    .into_iter()
                    .any(|m| s(m, "user_id") == Some(me.as_str()))
                {
                    self.joined.insert(id.clone());
                }
                let removed = d
                    .get("removed_member_ids")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten();
                if removed.into_iter().any(|v| v.as_str() == Some(me.as_str())) {
                    self.joined.remove(&id);
                }
                None
            }
            "MESSAGE_CREATE" => self.on_message(d),
            "MESSAGE_REACTION_ADD" => self.on_reaction(d),
            _ => None,
        }
    }

    /// A button click on one of the bot's asks in this server; see `interaction`.
    pub fn on_click(&self, d: &Value) -> Option<crate::interaction::Click> {
        if !self.our_guild(d) {
            return None;
        }
        crate::interaction::on_interaction(d, &self.allowed)
    }

    fn on_reaction(&self, d: &Value) -> Option<Hit> {
        let channel = s(d, "channel_id")?;
        let user = s(d, "user_id")?;
        let on_bot_message =
            self.bot_id.is_some() && s(d, "message_author_id") == self.bot_id.as_deref();
        let bot_user = d
            .get("member")
            .and_then(|m| m.get("user"))
            .and_then(|u| u.get("bot"))
            .and_then(Value::as_bool)
            == Some(true);
        if !on_bot_message || self.is_bot(Some(user)) || bot_user {
            return None;
        }
        if !self.our_guild(d) || !self.allowed.contains(user) {
            return None;
        }
        let in_thread = self.joined.contains(channel)
            || self
                .parents
                .get(channel)
                .is_some_and(|p| self.channels.contains(p));
        if !(in_thread || self.channels.contains(channel)) {
            return None;
        }
        Some(Hit {
            trigger: Trigger::Reaction,
            channel_id: channel.to_owned(),
            message_id: s(d, "message_id").unwrap_or_default().to_owned(),
            // The 👀 goes on people's messages, never on the bot's own.
            triaged: false,
            burst: channel.to_owned(),
        })
    }

    fn on_message(&mut self, m: &Value) -> Option<Hit> {
        let channel = s(m, "channel_id")?;
        let author = m.get("author")?;
        let author_id = s(author, "id");
        if self.is_bot(author_id) {
            // Posting in a thread joins it, so a restart still finds the threads the bot replied in.
            if self.parents.contains_key(channel) {
                self.joined.insert(channel.to_owned());
            }
            return None;
        }
        if author.get("bot").and_then(Value::as_bool) == Some(true)
            || m.get("webhook_id").is_some_and(|w| !w.is_null())
        {
            return None;
        }
        if !HUMAN_TYPES.contains(&m.get("type").and_then(Value::as_u64).unwrap_or(0)) {
            return None;
        }
        if !self.our_guild(m) || !self.allowed.contains(author_id?) {
            return None;
        }
        let watched_parent = self
            .parents
            .get(channel)
            .is_some_and(|p| self.channels.contains(p));
        let in_thread = self.joined.contains(channel) || watched_parent;
        let in_channel = self.channels.contains(channel);
        let hit = |trigger| {
            Some(Hit {
                trigger,
                channel_id: channel.to_owned(),
                message_id: s(m, "id").unwrap_or_default().to_owned(),
                triaged: in_channel || in_thread,
                burst: if in_channel {
                    format!("{channel}:{}", author_id.unwrap_or_default())
                } else {
                    channel.to_owned()
                },
            })
        };
        let me = self.bot_id.as_deref();
        let mentioned = m
            .get("mentions")
            .and_then(Value::as_array)
            .is_some_and(|ms| ms.iter().any(|u| me.is_some() && s(u, "id") == me));
        if mentioned {
            return hit(Trigger::Mention);
        }
        if in_channel {
            // A reply to another person is conversation, not a new item (same rule as discord.mjs).
            let replied_to_human = m
                .get("referenced_message")
                .and_then(|r| r.get("author"))
                .is_some_and(|a| a.get("bot").and_then(Value::as_bool) != Some(true));
            return if replied_to_human {
                None
            } else {
                hit(Trigger::Post)
            };
        }
        if in_thread {
            return hit(Trigger::ThreadReply);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    const BOT: &str = "900000000000000001";
    const ALICE: &str = "100000000000000001";
    const MALLORY: &str = "100000000000000002";
    const CHAN: &str = "200000000000000001";
    const OTHER: &str = "200000000000000002";
    const GUILD: &str = "300000000000000001";
    const THREAD: &str = "400000000000000001";

    fn filter() -> Filter {
        let cfg = Config {
            token: "x".into(),
            guild_id: Some(GUILD.into()),
            channels: [CHAN.to_string()].into(),
            allowed: [ALICE.to_string()].into(),
            command: vec![],
            home: None,
            cwd: None,
            debounce: Duration::ZERO,
            max_wait: Duration::ZERO,
            command_timeout: Duration::ZERO,
            exit_on_stdin_eof: false,
        };
        let mut f = Filter::new(&cfg);
        f.on_dispatch("READY", &json!({"user": {"id": BOT}, "session_id": "s"}));
        f
    }

    fn msg(channel: &str, author: &str) -> Value {
        json!({"id": "500000000000000001", "type": 0, "guild_id": GUILD, "channel_id": channel,
               "author": {"id": author}, "mentions": []})
    }

    fn trig(f: &mut Filter, m: &Value) -> Option<Trigger> {
        f.on_dispatch("MESSAGE_CREATE", m).map(|h| h.trigger)
    }

    #[test]
    fn post_in_watched_channel() {
        let mut f = filter();
        assert_eq!(trig(&mut f, &msg(CHAN, ALICE)), Some(Trigger::Post));
        assert!(
            f.on_dispatch("MESSAGE_CREATE", &msg(CHAN, ALICE))
                .unwrap()
                .triaged
        );
        assert_eq!(trig(&mut f, &msg(OTHER, ALICE)), None);
    }

    #[test]
    fn link_requests_from_anyone_human_in_our_guild() {
        let f = filter();
        let mut m = msg(CHAN, "stranger");
        m["content"] = json!("!frogg link abcd2345");
        m["author"]["username"] = json!("ada");
        assert_eq!(
            f.link_request("MESSAGE_CREATE", &m),
            Some(("stranger".into(), "ada".into(), "ABCD2345".into()))
        );
        m["author"]["bot"] = json!(true);
        assert_eq!(f.link_request("MESSAGE_CREATE", &m), None);
        let mut other = msg(CHAN, "stranger");
        other["content"] = json!("hello");
        assert_eq!(f.link_request("MESSAGE_CREATE", &other), None);
    }

    #[test]
    fn ignores_bots_webhooks_strangers_system_and_other_guilds() {
        let mut f = filter();
        assert_eq!(trig(&mut f, &msg(CHAN, BOT)), None);
        let mut m = msg(CHAN, ALICE);
        m["author"]["bot"] = json!(true);
        assert_eq!(trig(&mut f, &m), None);
        let mut m = msg(CHAN, ALICE);
        m["webhook_id"] = json!("1");
        assert_eq!(trig(&mut f, &m), None);
        assert_eq!(trig(&mut f, &msg(CHAN, MALLORY)), None);
        let mut m = msg(CHAN, ALICE);
        m["type"] = json!(18); // THREAD_CREATED notice
        assert_eq!(trig(&mut f, &m), None);
        let mut m = msg(CHAN, ALICE);
        m["guild_id"] = json!("300000000000000009");
        assert_eq!(trig(&mut f, &m), None);
        let mut m = msg(CHAN, ALICE);
        m.as_object_mut().unwrap().remove("guild_id");
        assert_eq!(trig(&mut f, &m), None);
    }

    #[test]
    fn empty_allowlist_denies_everyone() {
        let mut f = filter();
        f.allowed.clear();
        assert_eq!(trig(&mut f, &msg(CHAN, ALICE)), None);
    }

    #[test]
    fn reply_to_a_person_is_context_but_reply_to_bot_counts() {
        let mut f = filter();
        let mut m = msg(CHAN, ALICE);
        m["type"] = json!(19);
        m["referenced_message"] = json!({"author": {"id": MALLORY}});
        assert_eq!(trig(&mut f, &m), None);
        m["referenced_message"] = json!({"author": {"id": BOT, "bot": true}});
        assert_eq!(trig(&mut f, &m), Some(Trigger::Post));
    }

    fn reaction(channel: &str, user: &str, author: &str) -> Value {
        json!({"channel_id": channel, "guild_id": GUILD, "message_id": "9", "user_id": user,
               "message_author_id": author, "emoji": {"name": "1️⃣"}})
    }

    #[test]
    fn reaction_on_bot_message_by_allowed_user() {
        let mut f = filter();
        let hit = f
            .on_dispatch("MESSAGE_REACTION_ADD", &reaction(CHAN, ALICE, BOT))
            .unwrap();
        assert_eq!(hit.trigger, Trigger::Reaction);
        assert!(!hit.triaged);
        // Not on the bot's message, by the bot itself, or by a stranger: ignored.
        assert!(f
            .on_dispatch("MESSAGE_REACTION_ADD", &reaction(CHAN, ALICE, ALICE))
            .is_none());
        assert!(f
            .on_dispatch("MESSAGE_REACTION_ADD", &reaction(CHAN, BOT, BOT))
            .is_none());
        assert!(f
            .on_dispatch("MESSAGE_REACTION_ADD", &reaction(CHAN, "stranger", BOT))
            .is_none());
        assert!(f
            .on_dispatch("MESSAGE_REACTION_ADD", &reaction("elsewhere", ALICE, BOT))
            .is_none());
    }

    #[test]
    fn burst_is_per_author_in_channel() {
        let mut f = filter();
        let a = f.on_dispatch("MESSAGE_CREATE", &msg(CHAN, ALICE)).unwrap();
        assert_eq!(a.burst, format!("{CHAN}:{ALICE}"));
    }

    #[test]
    fn mention_anywhere_in_guild() {
        let mut f = filter();
        let mut m = msg(OTHER, ALICE);
        m["mentions"] = json!([{"id": BOT}]);
        assert_eq!(trig(&mut f, &m), Some(Trigger::Mention));
        // Outside the triage channel: wakes dispatch but triage won't see it, so no 👀.
        assert!(!f.on_dispatch("MESSAGE_CREATE", &m).unwrap().triaged);
        m["channel_id"] = json!(CHAN);
        assert_eq!(trig(&mut f, &m), Some(Trigger::Mention));
        assert!(f.on_dispatch("MESSAGE_CREATE", &m).unwrap().triaged);
        m["author"]["id"] = json!(MALLORY);
        assert_eq!(trig(&mut f, &m), None);
    }

    #[test]
    fn thread_created_by_bot_or_joined() {
        let mut f = filter();
        assert_eq!(trig(&mut f, &msg(THREAD, ALICE)), None);
        f.on_dispatch(
            "THREAD_CREATE",
            &json!({"id": THREAD, "type": 11, "parent_id": OTHER, "owner_id": BOT, "newly_created": true}),
        );
        assert_eq!(
            trig(&mut f, &msg(THREAD, ALICE)),
            Some(Trigger::ThreadReply)
        );
        f.on_dispatch(
            "THREAD_MEMBERS_UPDATE",
            &json!({"id": THREAD, "removed_member_ids": [BOT]}),
        );
        assert_eq!(trig(&mut f, &msg(THREAD, ALICE)), None);
        f.on_dispatch(
            "THREAD_MEMBERS_UPDATE",
            &json!({"id": THREAD, "added_members": [{"user_id": BOT}]}),
        );
        assert_eq!(
            trig(&mut f, &msg(THREAD, ALICE)),
            Some(Trigger::ThreadReply)
        );
        f.on_dispatch("THREAD_DELETE", &json!({"id": THREAD}));
        assert_eq!(trig(&mut f, &msg(THREAD, ALICE)), None);
    }

    #[test]
    fn thread_under_watched_channel_and_guild_create_members() {
        let mut f = filter();
        f.on_dispatch(
            "GUILD_CREATE",
            &json!({"id": GUILD, "threads": [
                {"id": THREAD, "type": 11, "parent_id": CHAN},
                {"id": "400000000000000002", "type": 11, "parent_id": OTHER, "member": {"user_id": BOT}},
                {"id": "400000000000000003", "type": 11, "parent_id": OTHER}
            ]}),
        );
        assert_eq!(
            trig(&mut f, &msg(THREAD, ALICE)),
            Some(Trigger::ThreadReply)
        );
        assert_eq!(
            trig(&mut f, &msg("400000000000000002", ALICE)),
            Some(Trigger::ThreadReply)
        );
        assert_eq!(trig(&mut f, &msg("400000000000000003", ALICE)), None);
        // The bot replying there joins it.
        assert_eq!(trig(&mut f, &msg("400000000000000003", BOT)), None);
        assert_eq!(
            trig(&mut f, &msg("400000000000000003", ALICE)),
            Some(Trigger::ThreadReply)
        );
        assert_eq!(f.joined_count(), 2);
    }

    #[test]
    fn thread_list_sync_members() {
        let mut f = filter();
        f.on_dispatch(
            "THREAD_LIST_SYNC",
            &json!({"threads": [], "members": [{"id": THREAD, "user_id": BOT}]}),
        );
        assert_eq!(
            trig(&mut f, &msg(THREAD, ALICE)),
            Some(Trigger::ThreadReply)
        );
    }

    #[test]
    fn ready_resets_thread_state() {
        let mut f = filter();
        f.on_dispatch("THREAD_LIST_SYNC", &json!({"members": [{"id": THREAD}]}));
        f.on_dispatch("READY", &json!({"user": {"id": BOT}}));
        assert_eq!(trig(&mut f, &msg(THREAD, ALICE)), None);
    }
}
