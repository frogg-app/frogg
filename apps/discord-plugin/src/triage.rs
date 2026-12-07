//! `triage <verb>`: the agent-facing command. It acts on the caller's current item, so agents
//! pass no ids.

use crate::args::{take_all, take_flag, take_switch};
use crate::cards::{self};
use crate::ctx::Ctx;
use crate::reply::ReplyOpts;

pub const TRIAGE_USAGE: &str = "triage phase|say|done|ask|skip|hold|read [--item <id>]";

/// Triage sessions read "DISCORD: <topic>".
pub fn agent_name(topic: &str) -> String {
    cards::cut(&format!("DISCORD: {topic}"), 60)
}

impl Ctx {
    /// `triage <verb>`: acts on the caller's current item, so agents pass no ids.
    pub async fn triage(&self, mut args: Vec<String>) -> Result<(), String> {
        if args.is_empty() {
            return Err(TRIAGE_USAGE.into());
        }
        let verb = args.remove(0);
        let pick = take_flag(&mut args, "--item");
        let state = self.store.load()?;
        let cur = match &pick {
            Some(p) => {
                let root = state
                    .items
                    .as_ref()
                    .and_then(|i| i.get(p))
                    .map(|i| i.root.clone())
                    .unwrap_or_else(|| p.clone());
                crate::state::Current {
                    in_thread: &root != p,
                    root,
                    item: Some(p.clone()),
                }
            }
            None => state
                .current
                .as_ref()
                .and_then(|c| c.get(&self.me_key()))
                .cloned()
                .ok_or("no current item: pass --item <message id>")?,
        };
        let in_root = (cur.in_thread && cur.item.as_deref() != Some(cur.root.as_str()))
            .then(|| cur.root.clone());
        match verb.as_str() {
            "phase" => {
                let Some(item) = &cur.item else { return Ok(()) };
                let kind = args.first().cloned().unwrap_or_default();
                self.react(item, &kind, in_root).await
            }
            "say" | "done" | "ask" => {
                let mut multi = false;
                let mut ask = None;
                if verb == "ask" {
                    multi = take_switch(&mut args, "--multi");
                    ask = take_flag(&mut args, "--ask");
                    if ask.is_none() && !args.is_empty() {
                        ask = Some(args.remove(0));
                    }
                }
                let plain = take_switch(&mut args, "--plain");
                let card = take_flag(&mut args, "--card");
                let title = take_flag(&mut args, "--title");
                let fields = take_all(&mut args, "--field");
                let sessions = take_all(&mut args, "--session");
                let images = take_all(&mut args, "--image");
                let default_card = match verb.as_str() {
                    "say" => "progress",
                    "done" => "done",
                    _ => "needs",
                };
                let card = card.or((!plain).then(|| default_card.to_owned()));
                if let Some(stray) = args.iter().find(|a| {
                    a.starts_with("--")
                        && a[2..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
                }) {
                    return Err(format!("triage {verb}: unknown flag {stray}"));
                }
                let t = args.join(" ");
                let body = if !t.is_empty() && t != "-" {
                    t
                } else {
                    self.read_stdin()?
                };
                let mut o = ReplyOpts {
                    msg_id: cur.root.clone(),
                    body,
                    title,
                    card,
                    fields,
                    images,
                    sessions,
                    ..Default::default()
                };
                match verb.as_str() {
                    "say" => o.status_id = cur.item.clone(),
                    "done" => o.done_id = cur.item.clone(),
                    _ => {
                        o.ask = Some(ask.unwrap_or_default());
                        o.multi = multi;
                        o.done_id = cur.item.clone();
                    }
                }
                self.reply(o).await.map(|_| ())
            }
            "skip" => {
                let Some(item) = &cur.item else { return Ok(()) };
                let note = Some(args.join(" ")).filter(|n| !n.is_empty());
                self.mark(item, "skip", note)?;
                self.react(item, "clear", in_root).await
            }
            "hold" => {
                if let Some(item) = &cur.item {
                    let note = Some(args.join(" ")).filter(|n| !n.is_empty());
                    self.mark(item, "in-progress", note)?;
                }
                Ok(())
            }
            "read" => self.thread(&cur.root).await,
            _ => Err(TRIAGE_USAGE.into()),
        }
    }
}
