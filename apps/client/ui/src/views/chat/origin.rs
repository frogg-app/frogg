//! Which side a user turn sits on, and how this agent's own sends to other agents show.
//!
//! Right means "sent from this device", or by my verified user (profiles) from another device
//! or a source like Discord. Otherwise messages typed on another device, sent
//! through the CLI or a bridge, from other agents (framed or the legacy "From the X agent" prefix)
//! all sit on the left. A row with no origin at all is not this device's unless this run of the
//! app sent it.

use serde_json::Value;

use super::relay::{parse_peer_message, parse_relay};
use super::sender::{Sender, Viewer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Right,
    Left,
}

/// Whether the text is another agent's message (the daemon's envelope or the legacy prefix).
pub fn from_agent(text: &str) -> bool {
    parse_peer_message(text).is_some() || parse_relay(text).is_some()
}

/// The ids a user_message row carries for the send that made it.
fn message_ids(item: &Value) -> impl Iterator<Item = &str> {
    ["messageId", "clientMessageId"]
        .into_iter()
        .filter_map(|k| item.get(k).and_then(Value::as_str))
}

/// Where a user_message row sits. `local` says whether this device sent a given message id.
pub fn align(item: &Value, viewer: Option<&Viewer>, local: impl Fn(&str) -> bool) -> Align {
    let text = item.get("text").and_then(Value::as_str).unwrap_or("");
    if from_agent(text) {
        return Align::Left;
    }
    let here = match (Sender::of(item), viewer) {
        (Some(s), Some(v)) => v.side(&s).right(&s),
        _ => message_ids(item).any(local),
    };
    if here {
        Align::Right
    } else {
        Align::Left
    }
}

/// The user's side of the chat with no record of who sent it: a row from before daemons stamped
/// senders, provider history, or a subagent's prompt from its parent. It renders as a plain
/// left-aligned message, no bubble. Another agent's message keeps its own bubble.
pub fn legacy_user(item: &Value, align: Align) -> bool {
    let text = item.get("text").and_then(Value::as_str).unwrap_or("");
    align == Align::Left && Sender::of(item).is_none() && !from_agent(text)
}

/// A message this session's agent sent another agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutgoingSend {
    /// The receiving agent's id (full, a prefix or an `s_…` id), as the call named it.
    pub target: String,
    pub text: String,
}

/// The Frogg `send_agent_prompt` tool (any MCP prefix), or `frogg agent send <id> <text>` run in a
/// shell.
pub fn outgoing_send(name: &str, detail: &Value) -> Option<OutgoingSend> {
    if name.ends_with("send_agent_prompt") {
        let input = detail.get("input").unwrap_or(detail);
        let s = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_owned);
        return Some(OutgoingSend {
            target: s("agentId")?,
            text: s("prompt").unwrap_or_default(),
        });
    }
    if detail.get("type").and_then(Value::as_str) == Some("shell") {
        return shell_send(detail.get("command").and_then(Value::as_str)?);
    }
    None
}

/// `… agent send [flags] <id> <text> [flags]` in a shell command.
fn shell_send(cmd: &str) -> Option<OutgoingSend> {
    let words = shell_words(cmd);
    let at = words
        .windows(2)
        .position(|w| w[0] == "agent" && w[1] == "send")?;
    // The binary before "agent" must be a Frogg CLI.
    let bin = at.checked_sub(1).and_then(|i| words.get(i))?;
    let base = bin.rsplit('/').next().unwrap_or(bin);
    if !base.contains("frogg") {
        return None;
    }
    let mut args = Vec::new();
    let mut flag_text = None;
    let mut rest = words[at + 2..].iter();
    while let Some(w) = rest.next() {
        if matches!(w.as_str(), "&&" | "||" | ";" | "|") {
            break;
        }
        if let Some(t) = w.strip_prefix("--prompt=") {
            flag_text = Some(t.to_owned());
            continue;
        }
        if w == "--prompt" {
            flag_text = rest.next().cloned();
            continue;
        }
        if w.starts_with("--") {
            // Flags that take a value.
            if matches!(
                w.as_str(),
                "--host" | "--image" | "--prompt-file" | "--format"
            ) {
                rest.next();
            }
            continue;
        }
        args.push(w.clone());
    }
    let mut args = args.into_iter();
    Some(OutgoingSend {
        target: args.next()?,
        text: flag_text.unwrap_or_else(|| args.collect::<Vec<_>>().join(" ")),
    })
}

/// Splits a command on whitespace, honouring single and double quotes. A backslash escapes a quote,
/// a space or a backslash, and is kept before anything else, so `C:\tools\x` survives.
pub fn shell_words(cmd: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote, mut any) = (Vec::new(), String::new(), None, false);
    let mut chars = cmd.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '\'' | '"') => {
                quote = Some(c);
                any = true;
            }
            (Some(q), c) if c == q => quote = None,
            (Some('"') | None, '\\') => match chars.clone().next() {
                Some(n) if matches!(n, '\'' | '"' | '\\') || n.is_whitespace() => {
                    cur.push(n);
                    chars.next();
                }
                _ => cur.push('\\'),
            },
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            (_, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn viewer() -> Viewer {
        Viewer {
            principal_id: Some("owner".into()),
            client_key: Some("here".into()),
            user_id: Some("u_me".into()),
        }
    }

    fn msg(text: &str, sender: Option<(&str, &str)>, id: &str) -> Value {
        let mut v = json!({"type": "user_message", "text": text, "messageId": id});
        if let Some((p, k)) = sender {
            v["sender"] = json!({"principalId": p, "clientKey": k});
        }
        v
    }

    const NONE: fn(&str) -> bool = |_| false;

    #[test]
    fn right_only_from_this_device() {
        let v = viewer();
        assert_eq!(
            align(&msg("hi", Some(("owner", "here")), "m1"), Some(&v), NONE),
            Align::Right
        );
        // Mine, but typed on my other device, the CLI or Discord.
        assert_eq!(
            align(&msg("hi", Some(("owner", "phone")), "m1"), Some(&v), NONE),
            Align::Left
        );
        assert_eq!(
            align(&msg("hi", Some(("prn_b", "x")), "m1"), Some(&v), NONE),
            Align::Left
        );
        // The stamp decides even when this run sent an id like it.
        assert_eq!(
            align(&msg("hi", Some(("owner", "phone")), "m1"), Some(&v), |_| {
                true
            }),
            Align::Left
        );
    }

    #[test]
    fn verified_mine_from_elsewhere_sits_right() {
        let v = viewer();
        let mut m = msg("hi", Some(("discord:1", "bridge")), "m1");
        m["sender"]["source"] = json!("discord");
        m["sender"]["userId"] = json!("u_me");
        m["sender"]["verified"] = json!(true);
        assert_eq!(align(&m, Some(&v), NONE), Align::Right);
        m["sender"]["verified"] = json!(false);
        assert_eq!(align(&m, Some(&v), NONE), Align::Left);
        m["sender"]["verified"] = json!(true);
        m["sender"]["userId"] = json!("u_other");
        assert_eq!(align(&m, Some(&v), NONE), Align::Left);
    }

    #[test]
    fn other_agents_always_left() {
        let v = viewer();
        let peer = "<cross-session-message from-session=\"s_H8EF6C0B\" from-name=\"G\">\nhi\n</cross-session-message>";
        assert_eq!(
            align(&msg(peer, Some(("owner", "here")), "m1"), Some(&v), |_| {
                true
            }),
            Align::Left
        );
        let legacy = "From the Google Suite agent (cf989ce): carry on.";
        assert_eq!(
            align(
                &msg(legacy, Some(("owner", "here")), "m1"),
                Some(&v),
                |_| true
            ),
            Align::Left
        );
    }

    #[test]
    fn no_origin_is_left_unless_sent_from_here() {
        assert_eq!(align(&msg("hi", None, "m1"), None, NONE), Align::Left);
        assert_eq!(
            align(&msg("hi", None, "m1"), Some(&viewer()), NONE),
            Align::Left
        );
        assert_eq!(
            align(&msg("hi", None, "m1"), None, |id| id == "m1"),
            Align::Right
        );
        let echoed = json!({"type": "user_message", "text": "hi", "messageId": "uuid", "clientMessageId": "m2"});
        assert_eq!(align(&echoed, None, |id| id == "m2"), Align::Right);
        // A stamp with no viewer (older daemon info) falls back to this run's sends.
        assert_eq!(
            align(&msg("hi", Some(("owner", "here")), "m1"), None, NONE),
            Align::Left
        );
    }

    #[test]
    fn unstamped_user_rows_on_the_left_are_legacy() {
        let legacy = |item: &Value, local: fn(&str) -> bool| {
            legacy_user(item, align(item, Some(&viewer()), local))
        };
        assert!(legacy(&msg("hi", None, "m1"), NONE));
        // Sent by this run of the app: on the right, whatever the daemon stamped.
        assert!(!legacy(&msg("hi", None, "m1"), |id| id == "m1"));
        // Another device's message is on the left too, but its sender is known.
        assert!(!legacy(&msg("hi", Some(("owner", "phone")), "m1"), NONE));
        let peer = "<cross-session-message from=\"agent:cf989ce1\">\nhi\n</cross-session-message>";
        assert!(!legacy(&msg(peer, None, "m1"), NONE));
    }

    #[test]
    fn finds_outgoing_sends() {
        let d =
            json!({"type": "unknown", "input": {"agentId": "s_H8EF6C0B", "prompt": "Docs done."}});
        let s = outgoing_send("mcp__frogg__send_agent_prompt", &d).unwrap();
        assert_eq!(
            (s.target.as_str(), s.text.as_str()),
            ("s_H8EF6C0B", "Docs done.")
        );
        assert!(outgoing_send("mcp__frogg__get_agent_status", &d).is_none());
        let sh = |c: &str| outgoing_send("bash", &json!({"type": "shell", "command": c}));
        let s = sh("frogg agent send cf989ce1 'Calendar is synced, take it from here.' --no-wait")
            .unwrap();
        assert_eq!(s.target, "cf989ce1");
        assert_eq!(s.text, "Calendar is synced, take it from here.");
        let s =
            sh("cd x && ~/.local/bin/frogg agent send --host h:1 s_AB \"a \\\"q\\\"\"").unwrap();
        assert_eq!((s.target.as_str(), s.text.as_str()), ("s_AB", "a \"q\""));
        let s = sh("frogg agent send abc --prompt 'hello there'").unwrap();
        assert_eq!(s.text, "hello there");
        assert!(sh("echo agent send x y").is_none());
        assert!(sh("frogg agent ls").is_none());
    }
}
