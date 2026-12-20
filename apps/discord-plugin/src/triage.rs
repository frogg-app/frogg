//! `triage <verb>`: the agent-facing command. It acts on the caller's current item, so agents
//! pass no ids.

use crate::args::{take_all, take_flag, take_switch};
use crate::cards::{self};
use crate::ctx::Ctx;
use crate::reply::ReplyOpts;

pub const TRIAGE_USAGE: &str = "triage phase|say|done|ask|skip|hold|read [--item <id>]";

/// Triage sessions read "<bot>: <topic>", `bot` being the bot's Discord username.
pub fn agent_name(bot: &str, topic: &str) -> String {
    cards::cut(&format!("{bot}: {topic}"), 60)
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
                let mut images = take_all(&mut args, "--image");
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
                // Local image paths in card text go up as attachments so they show inline.
                let body = if card.is_some() {
                    lift_image_paths(&body, &mut images)
                } else {
                    body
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

/// Moves existing local image paths (png/jpg/gif/webp) out of `body` into `images`.
fn lift_image_paths(body: &str, images: &mut Vec<String>) -> String {
    let re = regex::Regex::new(r#"(?i)`?(/[^\s`'"()<>]+\.(?:png|jpe?g|gif|webp))`?"#).unwrap();
    re.replace_all(body, |c: &regex::Captures| {
        let path = &c[1];
        if !std::path::Path::new(path).is_file() || images.iter().any(|i| i == path) {
            return c[0].to_owned();
        }
        images.push(path.to_owned());
        String::new()
    })
    .into_owned()
}

#[cfg(test)]
mod lift_tests {
    use super::lift_image_paths;

    // Lifting matches absolute Unix paths only; the plugin runs on Linux.
    #[cfg(unix)]
    #[test]
    fn lifts_existing_image_paths_only() {
        let dir = std::env::temp_dir().join(format!("lift-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("shot.png");
        std::fs::write(&img, b"x").unwrap();
        let p = img.to_str().unwrap();
        let mut images = vec![];
        let out = lift_image_paths(&format!("see `{p}` and /nope/missing.png"), &mut images);
        assert_eq!(images, vec![p.to_owned()]);
        assert_eq!(out, "see  and /nope/missing.png");
        std::fs::remove_dir_all(dir).ok();
    }
}
