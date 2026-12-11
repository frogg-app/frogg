//! Who each prompt the bridge sends is from, so Frogg shows "<author> via Discord" rather than the
//! bridge's own connection. A daemon with `features.messageOnBehalfOf` stamps the sender from
//! `onBehalfOf`, and only for a trusted local bridge connection like this one. A batch can mix
//! authors, so it goes out as one prompt per run of same-author messages, each carrying its own
//! author. A port of discord.mjs's `relay.mjs`.

use serde_json::{json, Value};

/// The person behind a Discord user: their id, and the name Discord shows for them.
#[derive(Debug, Clone, PartialEq)]
pub struct Who {
    pub id: String,
    pub name: String,
}

/// One message's part of a prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub who: Who,
    pub lines: Vec<String>,
    pub images: Vec<Value>,
}

/// One prompt to send: its text, images and, when the daemon stamps authors, who it is from.
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub text: String,
    pub images: Vec<Value>,
    pub on_behalf_of: Option<Value>,
}

fn s(v: &Value) -> Option<String> {
    match v {
        Value::String(x) if !x.is_empty() => Some(x.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// `global_name`, else `username`, else the id.
pub fn who_of(user: &Value) -> Who {
    let id = s(&user["id"]).unwrap_or_default();
    let name = s(&user["global_name"])
        .or_else(|| s(&user["username"]))
        .unwrap_or_else(|| id.clone());
    Who { id, name }
}

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `onBehalfOf` for a send or create request.
pub fn on_behalf_of(who: &Who) -> Value {
    let name = clip(who.name.trim(), 80);
    json!({
        "source": "discord",
        "externalId": clip(&who.id, 64),
        "displayName": if name.is_empty() { clip(&who.id, 80) } else { name },
    })
}

/// Joins adjacent parts from the same person, keeping their order. Parts with no lines are dropped.
pub fn merge_parts(parts: &[Part]) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    for p in parts {
        if p.lines.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.who.id == p.who.id => {
                last.lines.extend(p.lines.iter().cloned());
                last.images.extend(p.images.iter().cloned());
            }
            _ => out.push(p.clone()),
        }
    }
    out
}

/// The prompts for one delivery: `head` before the messages and `foot` after, as one prompt when
/// the daemon can't stamp authors (`relay` false) or only one person wrote; otherwise one prompt
/// per author run, the head on the first and the foot on the last.
pub fn prompts(parts: &[Part], head: &str, foot: &str, relay: bool) -> Vec<Prompt> {
    let runs = merge_parts(parts);
    let wrap = |lines: &[String], first: bool, last: bool| {
        let mut v: Vec<String> = Vec::new();
        if first {
            v.push(head.to_owned());
            v.push(String::new());
        }
        v.extend(lines.iter().cloned());
        if last {
            v.push(String::new());
            v.push(foot.to_owned());
        }
        v.join("\n")
    };
    if !relay || runs.len() <= 1 {
        let lines: Vec<String> = runs.iter().flat_map(|r| r.lines.clone()).collect();
        return vec![Prompt {
            text: wrap(&lines, true, true),
            images: runs.iter().flat_map(|r| r.images.clone()).collect(),
            on_behalf_of: (relay && runs.len() == 1).then(|| on_behalf_of(&runs[0].who)),
        }];
    }
    let n = runs.len();
    runs.iter()
        .enumerate()
        .map(|(i, r)| Prompt {
            text: wrap(&r.lines, i == 0, i + 1 == n),
            images: r.images.clone(),
            on_behalf_of: Some(on_behalf_of(&r.who)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alice() -> Who {
        who_of(&json!({ "id": "111", "username": "alice", "global_name": "Alice" }))
    }
    fn bob() -> Who {
        who_of(&json!({ "id": "222", "username": "bob" }))
    }
    fn part(who: Who, line: &str, images: &[&str]) -> Part {
        Part {
            who,
            lines: vec![line.into()],
            images: images.iter().map(|i| json!(i)).collect(),
        }
    }

    #[test]
    fn who_of_prefers_the_display_name() {
        assert_eq!(
            alice(),
            Who {
                id: "111".into(),
                name: "Alice".into()
            }
        );
        assert_eq!(
            bob(),
            Who {
                id: "222".into(),
                name: "bob".into()
            }
        );
    }

    #[test]
    fn on_behalf_of_is_the_protocol_shape_clipped() {
        assert_eq!(
            on_behalf_of(&alice()),
            json!({ "source": "discord", "externalId": "111", "displayName": "Alice" })
        );
        let long = Who {
            id: "1".into(),
            name: "x".repeat(200),
        };
        assert_eq!(
            on_behalf_of(&long)["displayName"].as_str().unwrap().len(),
            80
        );
    }

    #[test]
    fn adjacent_messages_from_one_person_merge_in_order() {
        let runs = merge_parts(&[
            part(alice(), "a1", &[]),
            part(alice(), "a2", &["img"]),
            part(bob(), "b1", &[]),
            part(alice(), "a3", &[]),
        ]);
        let got: Vec<(String, Vec<String>, usize)> = runs
            .iter()
            .map(|r| (r.who.id.clone(), r.lines.clone(), r.images.len()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("111".into(), vec!["a1".into(), "a2".into()], 1),
                ("222".into(), vec!["b1".into()], 0),
                ("111".into(), vec!["a3".into()], 0),
            ]
        );
    }

    #[test]
    fn one_author_one_stamped_prompt() {
        let out = prompts(
            &[part(alice(), "a1", &[]), part(alice(), "a2", &[])],
            "HEAD",
            "FOOT",
            true,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "HEAD\n\na1\na2\n\nFOOT");
        assert_eq!(out[0].on_behalf_of, Some(on_behalf_of(&alice())));
    }

    #[test]
    fn a_mixed_burst_goes_out_per_author_run() {
        let out = prompts(
            &[
                part(alice(), "a1", &["i1"]),
                part(bob(), "b1", &[]),
                part(alice(), "a2", &[]),
            ],
            "HEAD",
            "FOOT",
            true,
        );
        let got: Vec<(String, Value, usize)> = out
            .iter()
            .map(|p| {
                (
                    p.text.clone(),
                    p.on_behalf_of.clone().unwrap()["externalId"].clone(),
                    p.images.len(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("HEAD\n\na1".into(), json!("111"), 1),
                ("b1".into(), json!("222"), 0),
                ("a2\n\nFOOT".into(), json!("111"), 0),
            ]
        );
    }

    #[test]
    fn a_daemon_without_on_behalf_of_gets_one_unstamped_prompt() {
        let out = prompts(
            &[part(alice(), "a1", &["i1"]), part(bob(), "b1", &[])],
            "HEAD",
            "FOOT",
            false,
        );
        assert_eq!(
            out,
            vec![Prompt {
                text: "HEAD\n\na1\nb1\n\nFOOT".into(),
                images: vec![json!("i1")],
                on_behalf_of: None,
            }]
        );
    }
}
