//! Clicks on `reply --ask` asks, which arrive over the gateway as INTERACTION_CREATE. Discord
//! wants a callback within 3 s, so a click is acked at once with a deferred update. An allowed
//! person's pick is then written onto the ask itself: every button disabled, the picked one green
//! with its custom_id rewritten to `ask:<i>:<username>` (a dropdown becomes
//! `askm:<i,j>:<username>`), and the card's status line set to 👀 Seen. That is the record the
//! answer path reads, so an answer whose delivery fails is still found by the next catch-up.
//! Anyone else gets a private "not yours" note and the ask stays open.

use serde_json::{json, Value};

use crate::cards;
use crate::ctx::Ctx;
use crate::read::{button_answer, Answer};

/// MESSAGE_COMPONENT interactions; pings, slash commands and modals are not ours.
const MESSAGE_COMPONENT: u64 = 3;
const CHANNEL_MESSAGE: u64 = 4;
const DEFERRED_UPDATE_MESSAGE: u64 = 6;
const EPHEMERAL: u64 = 1 << 6;
const SUCCESS: u64 = 3;
const SECONDARY: u64 = 2;

/// An ask click, as read off the interaction.
#[derive(Debug, PartialEq)]
pub struct Click {
    pub id: String,
    pub token: String,
    pub custom_id: String,
    pub values: Vec<String>,
    pub user_id: String,
    pub username: String,
    pub channel_id: String,
    pub message: Value,
}

/// The ask click in an interaction, if it is one: `ask:<i>` buttons and the `askm` dropdown, not
/// yet answered.
pub fn parse(d: &Value) -> Option<Click> {
    if d["type"].as_u64() != Some(MESSAGE_COMPONENT) {
        return None;
    }
    let custom_id = d["data"]["custom_id"].as_str()?;
    let open = custom_id == "askm"
        || custom_id
            .strip_prefix("ask:")
            .is_some_and(|i| !i.contains(':'));
    if !open {
        return None;
    }
    let user = if d["member"]["user"].is_object() {
        &d["member"]["user"]
    } else {
        &d["user"]
    };
    Some(Click {
        id: d["id"].as_str()?.to_owned(),
        token: d["token"].as_str()?.to_owned(),
        custom_id: custom_id.to_owned(),
        values: d["data"]["values"]
            .as_array()
            .map(|v| {
                v.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        user_id: user["id"].as_str()?.to_owned(),
        username: user["username"].as_str().unwrap_or("someone").to_owned(),
        channel_id: d["channel_id"].as_str()?.to_owned(),
        message: d.get("message").cloned()?,
    })
}

/// The ask's components with the pick recorded: every ask button disabled, the picked one green
/// and marked with `username`, or the dropdown closed on `values`.
pub fn closed(components: &Value, c: &Click) -> Value {
    let mut v = components.clone();
    if c.custom_id == "askm" {
        let values: Vec<&str> = c.values.iter().map(String::as_str).collect();
        close_select(&mut v, &values, &c.username);
    } else {
        close(&mut v, &c.custom_id, &c.username);
    }
    seen(&mut v);
    v
}

/// The first status line on the card (`-# Needs you · <t:..:R>`) becomes `👀 Seen`, so the card
/// shows the click landed before the agent picks it up.
fn seen(v: &mut Value) -> bool {
    match v {
        Value::Array(items) => items.iter_mut().any(seen),
        Value::Object(o) => {
            if o.get("type").and_then(Value::as_u64) == Some(10) {
                let next = o
                    .get("content")
                    .and_then(Value::as_str)
                    .and_then(|t| cards::restatus(t, "👀 Seen"));
                match next {
                    Some(n) => {
                        o.insert("content".into(), json!(n));
                        true
                    }
                    None => false,
                }
            } else {
                o.get_mut("components").is_some_and(seen)
            }
        }
        _ => false,
    }
}

fn close_select(v: &mut Value, values: &[&str], username: &str) {
    match v {
        Value::Array(items) => items
            .iter_mut()
            .for_each(|c| close_select(c, values, username)),
        Value::Object(o) => {
            if o.get("type").and_then(Value::as_u64) == Some(3)
                && o.get("custom_id").and_then(Value::as_str) == Some("askm")
            {
                o.insert("disabled".into(), json!(true));
                o.insert(
                    "custom_id".into(),
                    json!(format!("askm:{}:{username}", values.join(","))),
                );
                if let Some(Value::Array(opts)) = o.get_mut("options") {
                    for opt in opts {
                        let on = opt["value"].as_str().is_some_and(|x| values.contains(&x));
                        opt["default"] = json!(on);
                    }
                }
            } else if let Some(c) = o.get_mut("components") {
                close_select(c, values, username);
            }
        }
        _ => {}
    }
}

fn close(v: &mut Value, picked: &str, username: &str) {
    match v {
        Value::Array(items) => items.iter_mut().for_each(|c| close(c, picked, username)),
        Value::Object(o) => {
            let ask = o.get("type").and_then(Value::as_u64) == Some(2)
                && o.get("custom_id")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.starts_with("ask:"));
            if ask {
                let chosen = o.get("custom_id").and_then(Value::as_str) == Some(picked);
                o.insert("disabled".into(), json!(true));
                o.remove("emoji");
                if chosen {
                    o.insert("style".into(), json!(SUCCESS));
                    o.insert("custom_id".into(), json!(format!("{picked}:{username}")));
                } else {
                    o.insert("style".into(), json!(SECONDARY));
                }
            } else if let Some(c) = o.get_mut("components") {
                close(c, picked, username);
            }
        }
        _ => {}
    }
}

impl Ctx {
    async fn interaction_callback(&self, c: &Click, body: &Value) -> Result<(), String> {
        self.discord
            .post(
                &format!("/interactions/{}/{}/callback", c.id, c.token),
                body,
            )
            .await
            .map(|_| ())
    }

    /// Handles an INTERACTION_CREATE: acks it, records an allowed person's pick on the ask, and
    /// returns the answer for dispatch (`None` for anything else, or an ask it doesn't track).
    pub async fn on_interaction(&self, d: &Value) -> Option<Answer> {
        let c = parse(d)?;
        // Not our channel: another client's click, left for it to answer.
        let channel = self.channel().ok()?;
        let state = self.store.load().ok();
        if !crate::scope::interaction_in(&channel, d, state.as_ref()) {
            return None;
        }
        let allowed = &self.settings.allowed;
        if !allowed.is_empty() && !allowed.contains(&c.user_id) {
            let note = json!({ "type": CHANNEL_MESSAGE, "data": {
                "content": "This question is for the person who asked.",
                "flags": EPHEMERAL,
            }});
            if let Err(e) = self.interaction_callback(&c, &note).await {
                eprintln!("click {}: {e}", c.id);
            }
            return None;
        }
        // Another client (an older listener) may have answered it first; then it owns the click.
        if let Err(e) = self
            .interaction_callback(&c, &json!({ "type": DEFERRED_UPDATE_MESSAGE }))
            .await
        {
            eprintln!("click {}: {e}", c.id);
            return None;
        }
        let msg_id = c.message["id"].as_str()?.to_owned();
        let components = closed(&c.message["components"], &c);
        let mut body = json!({ "components": components });
        if c.message["flags"].is_u64() {
            body["flags"] = c.message["flags"].clone();
        }
        if let Err(e) = self
            .discord
            .patch(
                &format!("/channels/{}/messages/{msg_id}", c.channel_id),
                &body,
            )
            .await
        {
            eprintln!("click {}: recording the pick: {e}", c.id);
        }
        let state = self.store.load().ok()?;
        let ask = state.asks.as_ref()?.get(&msg_id)?;
        if ask.answered == Some(true) {
            return None;
        }
        let picked = cards::picked_button(&components)?;
        Some(button_answer(&msg_id, ask, picked))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(user: &str, custom_id: &str) -> Value {
        json!({
            "id": "i1", "token": "tok", "type": 3, "channel_id": "c1",
            "data": {"custom_id": custom_id, "component_type": 2},
            "member": {"user": {"id": user, "username": "alice"}},
            "message": {"id": "m1", "flags": 1 << 15, "components": [
                {"type": 17, "components": [
                    {"type": 10, "content": "### Ship it?\n-# Needs you · <t:5:R>"},
                    {"type": 1, "components": [
                        {"type": 2, "style": 1, "label": "Yes", "custom_id": "ask:0", "emoji": {"name": "1️⃣"}},
                        {"type": 2, "style": 4, "label": "No", "custom_id": "ask:1"},
                    ]},
                    {"type": 1, "components": [
                        {"type": 2, "style": 5, "label": "PR", "url": "https://x"},
                    ]},
                ]},
            ]},
        })
    }

    #[test]
    fn a_pick_closes_the_row_and_marks_the_card_seen() {
        let c = parse(&click("1", "ask:1")).unwrap();
        assert_eq!((c.id.as_str(), c.token.as_str()), ("i1", "tok"));
        let v = closed(&c.message["components"], &c);
        let row = &v[0]["components"][1]["components"];
        assert_eq!(row[0]["disabled"], true);
        assert_eq!(row[0]["style"], 2);
        assert_eq!(row[0]["custom_id"], "ask:0");
        assert!(row[0].get("emoji").is_none());
        assert_eq!(row[1]["style"], 3);
        assert_eq!(row[1]["custom_id"], "ask:1:alice");
        assert_eq!(
            v[0]["components"][0]["content"],
            "### Ship it?\n-# 👀 Seen · <t:5:R>"
        );
        assert!(v[0]["components"][2]["components"][0]
            .get("disabled")
            .is_none());
        let p = cards::picked_button(&v).unwrap();
        assert_eq!((p.choice, p.author.as_str()), (json!(2), "alice"));
    }

    #[test]
    fn a_dropdown_records_every_pick() {
        let mut d = click("1", "askm");
        d["data"]["values"] = json!(["0", "2"]);
        d["message"]["components"] = json!([{"type": 1, "components": [
            {"type": 3, "custom_id": "askm", "options": [
                {"label": "A", "value": "0"}, {"label": "B", "value": "1"}, {"label": "C", "value": "2"},
            ]},
        ]}]);
        let c = parse(&d).unwrap();
        let v = closed(&c.message["components"], &c);
        let sel = &v[0]["components"][0];
        assert_eq!(sel["custom_id"], "askm:0,2:alice");
        assert_eq!(sel["disabled"], true);
        assert_eq!(sel["options"][0]["default"], true);
        assert_eq!(sel["options"][1]["default"], false);
    }

    #[test]
    fn ignores_answered_asks_and_other_interactions() {
        assert!(parse(&click("1", "ask:0:bob")).is_none());
        assert!(parse(&click("1", "other")).is_none());
        let mut slash = click("1", "ask:0");
        slash["type"] = json!(2);
        assert!(parse(&slash).is_none());
    }
}
