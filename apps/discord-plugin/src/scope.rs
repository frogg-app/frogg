//! Which gateway events are ours. The bot's session sees every channel in the guild, and other
//! clients (the live listener, a second sidecar) may share the bot. Messages and clicks are handled
//! only in the configured channel and its threads. Anything else is left alone: not acked, not
//! delivered.

use std::collections::HashMap;

use serde_json::Value;

use crate::state::State;

/// The configured channel, and the parent of every thread the session has seen.
#[derive(Debug, Default)]
pub struct Scope {
    channel: String,
    parents: HashMap<String, String>,
}

impl Scope {
    pub fn new(channel: impl Into<String>) -> Self {
        Scope {
            channel: channel.into(),
            parents: HashMap::new(),
        }
    }

    /// Learns thread parents from GUILD_CREATE, THREAD_CREATE/UPDATE/DELETE and THREAD_LIST_SYNC.
    pub fn observe(&mut self, t: &str, d: &Value) {
        let mut learn = |th: &Value| {
            if let (Some(id), Some(parent)) = (th["id"].as_str(), th["parent_id"].as_str()) {
                self.parents.insert(id.to_owned(), parent.to_owned());
            }
        };
        match t {
            "GUILD_CREATE" | "THREAD_LIST_SYNC" => d["threads"]
                .as_array()
                .into_iter()
                .flatten()
                .for_each(learn),
            "THREAD_CREATE" | "THREAD_UPDATE" => learn(d),
            "THREAD_DELETE" => {
                if let Some(id) = d["id"].as_str() {
                    self.parents.remove(id);
                }
            }
            _ => {}
        }
    }

    /// Whether a channel id is the configured channel or one of its threads, by what the session
    /// has seen. `None` when it can't tell (a thread it has no parent for).
    pub fn knows(&self, channel_id: &str) -> Option<bool> {
        if channel_id == self.channel {
            return Some(true);
        }
        self.parents.get(channel_id).map(|p| *p == self.channel)
    }

    /// Whether a MESSAGE_CREATE, INTERACTION_CREATE or THREAD_UPDATE is ours. The ledger settles a
    /// thread the session has no parent for: the bot only ever threads posts in its channel.
    pub fn admits(&self, d: &Value, state: impl FnOnce() -> Option<State>) -> bool {
        let Some(id) = event_channel(d) else {
            return false;
        };
        if id == self.channel {
            return true;
        }
        // A thread's parent is the channel; a plain channel's parent is its category.
        if let Some(parent) = d["channel"]["parent_id"]
            .as_str()
            .or_else(|| d["parent_id"].as_str())
        {
            return parent == self.channel;
        }
        match self.knows(id) {
            Some(k) => k,
            None => state().is_some_and(|s| in_ledger(&s, id)),
        }
    }
}

/// The channel (or thread) an event happened in.
fn event_channel(d: &Value) -> Option<&str> {
    d["channel_id"].as_str().or_else(|| {
        // THREAD_UPDATE carries the thread itself.
        d["thread_metadata"].is_object().then(|| d["id"].as_str())?
    })
}

/// A thread the ledger knows: one the bot replied in, or one started from a tracked post.
pub fn in_ledger(state: &State, thread_id: &str) -> bool {
    state.root_of_thread(thread_id).is_some() || state.ledger_get(thread_id).is_some()
}

/// Whether an interaction is in `channel` or one of its threads, without a session's thread map:
/// the payload's own channel, its parent, or the ledger.
pub fn interaction_in(channel: &str, d: &Value, state: Option<&State>) -> bool {
    let Some(id) = d["channel_id"].as_str() else {
        return false;
    };
    if id == channel {
        return true;
    }
    if let Some(parent) = d["channel"]["parent_id"].as_str() {
        return parent == channel;
    }
    state.is_some_and(|s| in_ledger(s, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tracked() -> State {
        serde_json::from_value(json!({
            "cursor": null,
            "ledger": { "300": { "threadId": "300", "repliedAt": "2026-12-05T09:00:00.000Z" } },
        }))
        .unwrap()
    }

    #[test]
    fn the_channel_and_its_threads_only() {
        let mut s = Scope::new("100");
        s.observe(
            "GUILD_CREATE",
            &json!({ "threads": [
                { "id": "201", "parent_id": "100" },
                { "id": "202", "parent_id": "999" },
            ]}),
        );
        s.observe("THREAD_CREATE", &json!({ "id": "203", "parent_id": "100" }));
        let none = || None;
        assert!(s.admits(&json!({ "channel_id": "100" }), none));
        assert!(s.admits(&json!({ "channel_id": "201" }), none));
        assert!(s.admits(&json!({ "channel_id": "203" }), none));
        assert!(!s.admits(&json!({ "channel_id": "202" }), none));
        assert!(!s.admits(&json!({ "channel_id": "555" }), none));
        assert!(!s.admits(&json!({}), none));
        // A thread the session hasn't seen: the ledger decides.
        assert!(s.admits(&json!({ "channel_id": "300" }), || Some(tracked())));
        assert!(!s.admits(&json!({ "channel_id": "301" }), || Some(tracked())));
        s.observe("THREAD_DELETE", &json!({ "id": "201", "parent_id": "100" }));
        assert!(!s.admits(&json!({ "channel_id": "201" }), none));
    }

    #[test]
    fn an_interaction_carries_its_parent() {
        let s = Scope::new("100");
        let click = |ch: &str, parent: Option<&str>| json!({ "channel_id": ch, "channel": { "id": ch, "parent_id": parent } });
        // The channel itself has its category as parent.
        assert!(s.admits(&click("100", Some("42")), || None));
        assert!(interaction_in("100", &click("100", Some("42")), None));
        assert!(!s.admits(&click("555", Some("42")), || None));
        assert!(s.admits(&click("201", Some("100")), || None));
        assert!(!s.admits(&click("201", Some("999")), || None));
        assert!(interaction_in("100", &click("201", Some("100")), None));
        assert!(!interaction_in("100", &click("201", Some("999")), None));
        assert!(!interaction_in("100", &click("555", None), None));
        assert!(interaction_in("100", &click("300", None), Some(&tracked())));
    }

    #[test]
    fn thread_updates_go_by_their_parent() {
        let s = Scope::new("100");
        let upd = |parent: &str| json!({ "id": "201", "parent_id": parent, "thread_metadata": { "archived": true } });
        assert!(s.admits(&upd("100"), || None));
        assert!(!s.admits(&upd("999"), || None));
    }
}
