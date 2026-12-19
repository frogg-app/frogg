// Button clicks on `reply --ask` asks (custom_id `ask:<i>`), which arrive as INTERACTION_CREATE.
// Discord wants a callback within 3s. An allowed person's click is acked with UPDATE_MESSAGE: every
// ask button disabled, the picked one green (no emoji) and its custom_id rewritten to
// `ask:<i>:<username>`, so the message records the answer for discord.mjs to read. Anyone else gets
// a private "not yours" note and the ask stays open.
//
// Multiple-choice asks are a string select (custom_id `askm`). Submitting it closes the select the same
// way: disabled, the picked options kept as defaults, custom_id rewritten to `askm:<i,j>:<username>`.

use crate::filter::{Hit, Trigger};
use serde_json::{json, Value};
use std::collections::HashSet;

#[derive(Debug, PartialEq)]
pub struct Click {
    pub id: String,
    pub token: String,
    /// The interaction callback body.
    pub reply: Value,
    /// Wakes triage when the click answered the ask.
    pub hit: Option<Hit>,
}

/// MESSAGE_COMPONENT interactions; pings, slash commands and modals are not ours.
const MESSAGE_COMPONENT: u64 = 3;
const UPDATE_MESSAGE: u64 = 7;
const CHANNEL_MESSAGE: u64 = 4;
const EPHEMERAL: u64 = 1 << 6;
const IS_COMPONENTS_V2: u64 = 1 << 15;
const SUCCESS: u64 = 3;
const SECONDARY: u64 = 2;

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

pub fn on_interaction(d: &Value, allowed: &HashSet<String>) -> Option<Click> {
    if d.get("type").and_then(Value::as_u64) != Some(MESSAGE_COMPONENT) {
        return None;
    }
    let picked = d.pointer("/data/custom_id").and_then(Value::as_str)?;
    let multi = picked == "askm";
    if !multi && picked.strip_prefix("ask:").is_none_or(|i| i.contains(':')) {
        return None;
    }
    let user = d
        .pointer("/member/user")
        .or_else(|| d.get("user"))
        .unwrap_or(&Value::Null);
    let (user_id, username) = (s(user, "id")?, s(user, "username").unwrap_or("someone"));
    let message = d.get("message")?;
    let id = s(d, "id")?.to_owned();
    let token = s(d, "token")?.to_owned();
    if !allowed.contains(user_id) {
        return Some(Click {
            id,
            token,
            reply: json!({"type": CHANNEL_MESSAGE, "data": {
                "content": "This question is for the person who asked.",
                "flags": EPHEMERAL,
            }}),
            hit: None,
        });
    }
    let mut components = message.get("components").cloned().unwrap_or(json!([]));
    if multi {
        let values: Vec<&str> = d
            .pointer("/data/values")
            .and_then(Value::as_array)
            .map(|v| v.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        close_select(&mut components, &values, username);
    } else {
        close(&mut components, picked, username);
    }
    received(&mut components);
    let mut data = json!({ "components": components });
    let flags = message.get("flags").and_then(Value::as_u64).unwrap_or(0);
    if flags & IS_COMPONENTS_V2 != 0 {
        data["flags"] = json!(IS_COMPONENTS_V2);
    }
    let channel = s(d, "channel_id")?.to_owned();
    Some(Click {
        id,
        token,
        reply: json!({ "type": UPDATE_MESSAGE, "data": data }),
        hit: Some(Hit {
            trigger: Trigger::Reaction,
            message_id: s(message, "id").unwrap_or_default().to_owned(),
            triaged: false,
            burst: channel.clone(),
            channel_id: channel,
        }),
    })
}

/// Swaps a card's status line (`-# Needs you · <t:..:R>`) for `-# 👀 Seen · <t:..:R>`, so the card
/// shows the click landed before the agent picks it up. Only the first status line is touched.
pub fn received(v: &mut Value) -> bool {
    match v {
        Value::Array(items) => items.iter_mut().any(received),
        Value::Object(o) => {
            if o.get("type").and_then(Value::as_u64) == Some(10) {
                let Some(text) = o.get("content").and_then(Value::as_str) else {
                    return false;
                };
                let Some(at) = text.find("\n-# ") else {
                    return false;
                };
                let line_end = text[at + 1..].find('\n').map_or(text.len(), |i| at + 1 + i);
                let line = &text[at + 1..line_end];
                let Some(t) = line.find("<t:") else {
                    return false;
                };
                let next = format!(
                    "{}\n-# 👀 Seen · {}{}",
                    &text[..at],
                    &line[t..],
                    &text[line_end..]
                );
                o.insert("content".into(), json!(next));
                true
            } else {
                o.get_mut("components").is_some_and(received)
            }
        }
        _ => false,
    }
}

/// Disables the `askm` select under `v`, keeps `values` as its defaults and records them with `username`.
pub fn close_select(v: &mut Value, values: &[&str], username: &str) {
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
                        let on = opt
                            .get("value")
                            .and_then(Value::as_str)
                            .is_some_and(|x| values.contains(&x));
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

/// Disables every ask button under `v` and marks `picked` as chosen by `username`.
pub fn close(v: &mut Value, picked: &str, username: &str) {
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

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: &str = "100000000000000001";

    fn click(user: &str, custom_id: &str, flags: u64) -> Value {
        json!({
            "id": "i1", "token": "tok", "type": 3, "channel_id": "c1",
            "data": {"custom_id": custom_id, "component_type": 2},
            "member": {"user": {"id": user, "username": "alice"}},
            "message": {"id": "m1", "flags": flags, "components": [
                {"type": 17, "components": [
                    {"type": 10, "content": "### Ship it?\n-# Needs you · <t:5:R>"},
                    {"type": 1, "components": [
                        {"type": 2, "style": 1, "label": "Yes", "custom_id": "ask:0"},
                        {"type": 2, "style": 4, "label": "No", "custom_id": "ask:1"},
                    ]},
                    {"type": 1, "components": [
                        {"type": 2, "style": 5, "label": "PR", "url": "https://x"},
                    ]},
                ]},
            ]},
        })
    }

    fn allowed() -> HashSet<String> {
        [ALICE.to_string()].into()
    }

    #[test]
    fn allowed_click_closes_the_row_and_wakes_triage() {
        let c = on_interaction(&click(ALICE, "ask:1", 1 << 15), &allowed()).unwrap();
        assert_eq!((c.id.as_str(), c.token.as_str()), ("i1", "tok"));
        assert_eq!(c.reply["type"], 7);
        assert_eq!(c.reply["data"]["flags"], 1 << 15);
        let row = &c.reply["data"]["components"][0]["components"][1]["components"];
        assert_eq!(row[0]["disabled"], true);
        assert_eq!(row[0]["style"], 2);
        assert_eq!(row[0]["custom_id"], "ask:0");
        assert_eq!(row[1]["disabled"], true);
        assert_eq!(row[1]["style"], 3);
        assert_eq!(row[1]["custom_id"], "ask:1:alice");
        assert!(row[1].get("emoji").is_none());
        assert_eq!(
            c.reply["data"]["components"][0]["components"][0]["content"],
            "### Ship it?\n-# 👀 Seen · <t:5:R>"
        );
        let link = &c.reply["data"]["components"][0]["components"][2]["components"][0];
        assert!(link.get("disabled").is_none());
        let hit = c.hit.unwrap();
        assert_eq!(hit.trigger, Trigger::Reaction);
        assert_eq!(
            (hit.channel_id.as_str(), hit.message_id.as_str()),
            ("c1", "m1")
        );
    }

    #[test]
    fn multi_select_records_every_pick() {
        let d = json!({
            "id": "i1", "token": "tok", "type": 3, "channel_id": "c1",
            "data": {"custom_id": "askm", "component_type": 3, "values": ["0", "2"]},
            "member": {"user": {"id": ALICE, "username": "alice"}},
            "message": {"id": "m1", "flags": 1 << 15, "components": [
                {"type": 17, "components": [
                    {"type": 1, "components": [
                        {"type": 3, "custom_id": "askm", "max_values": 3, "options": [
                            {"label": "A", "value": "0"},
                            {"label": "B", "value": "1"},
                            {"label": "C", "value": "2"},
                        ]},
                    ]},
                ]},
            ]},
        });
        let c = on_interaction(&d, &allowed()).unwrap();
        let sel = &c.reply["data"]["components"][0]["components"][0]["components"][0];
        assert_eq!(sel["custom_id"], "askm:0,2:alice");
        assert_eq!(sel["disabled"], true);
        assert_eq!(sel["options"][0]["default"], true);
        assert_eq!(sel["options"][1]["default"], false);
        assert!(c.hit.is_some());
        let mut done = d.clone();
        done["data"]["custom_id"] = json!("askm:0:bob");
        assert!(on_interaction(&done, &allowed()).is_none());
    }

    #[test]
    fn plain_message_keeps_no_flags() {
        let c = on_interaction(&click(ALICE, "ask:0", 0), &allowed()).unwrap();
        assert!(c.reply["data"].get("flags").is_none());
    }

    #[test]
    fn stranger_gets_a_private_note_and_no_wake() {
        let c = on_interaction(&click("999", "ask:0", 0), &allowed()).unwrap();
        assert_eq!(c.reply["type"], 4);
        assert_eq!(c.reply["data"]["flags"], 64);
        assert!(c.hit.is_none());
    }

    #[test]
    fn ignores_other_interactions_and_answered_buttons() {
        assert!(on_interaction(&click(ALICE, "other", 0), &allowed()).is_none());
        assert!(on_interaction(&click(ALICE, "ask:0:bob", 0), &allowed()).is_none());
        let mut slash = click(ALICE, "ask:0", 0);
        slash["type"] = json!(2);
        assert!(on_interaction(&slash, &allowed()).is_none());
    }
}
