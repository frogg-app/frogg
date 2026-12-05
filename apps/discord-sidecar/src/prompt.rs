//! What agents are told: the first prompt, the wake-up for an owner, one block per message, and
//! screenshots as images.

use std::path::Path;

use base64::Engine;
use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::discord::{self, id_of};
use crate::route::Job;

const HOWTO: &str = "Answer with `scripts/discord/triage done -` (reply on stdin). It acts on the latest message above; `--item <id>` picks another. 🤔 is already set.";

pub(crate) fn wake(bodies: &[String]) -> String {
    let mut v = vec![
        "New messages in your #frogg-app thread(s). Finish anything mid-edit, then handle them."
            .to_owned(),
        String::new(),
    ];
    v.extend(bodies.iter().cloned());
    v.push(String::new());
    v.push(HOWTO.into());
    v.join("\n")
}

pub(crate) fn first_prompt(j: &Job) -> String {
    [
        "Act as the discord-triage agent: read and follow .claude/agents/discord-triage.md in this repo.".to_owned(),
        if j.posts.is_empty() {
            "You now own an existing #frogg-app thread that an earlier agent answered; read it with `thread <id>` before replying.".to_owned()
        } else {
            format!(
                "You own {} new #frogg-app post(s) and the thread you open for them.",
                j.posts.len()
            )
        },
        String::new(),
        j.body.clone(),
        String::new(),
        HOWTO.into(),
    ]
    .join("\n")
}

fn hhmm(ts: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|d| d.with_timezone(&chrono::Utc).format("%H:%M").to_string())
        .unwrap_or_default()
}

fn is_image(p: &Path) -> bool {
    mime(p).is_some()
}

fn mime(p: &Path) -> Option<&'static str> {
    match p.extension()?.to_string_lossy().to_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

impl Ctx {
    /// One readable block per message: the ids the agent needs, who said what, and attachments.
    async fn line(&self, m: &Value, root: Option<&str>, context: bool) -> String {
        let id = id_of(m);
        let head = match (root, context) {
            (Some(r), _) => format!("[reply {id} in thread {r}]"),
            (None, true) => format!(
                "[context {id}, replying to {}]",
                m["referenced_message"]["author"]["username"]
                    .as_str()
                    .unwrap_or("someone")
            ),
            _ => format!("[post {id}]"),
        };
        let files: String = self
            .discord
            .download(&self.store.dir, m)
            .await
            .iter()
            .map(|f| {
                format!(
                    "\n  {}: {}",
                    if is_image(f) { "image" } else { "file" },
                    f.display()
                )
            })
            .collect();
        let t = discord::text(m);
        let t = if t.is_empty() {
            "(no text)".to_owned()
        } else {
            t
        };
        format!(
            "{head} {} {} UTC:\n  {}{files}",
            discord::username(m),
            hhmm(m["timestamp"].as_str().unwrap_or("")),
            t.replace('\n', "\n  ")
        )
    }

    pub(crate) async fn render(&self, j: &Job) -> String {
        let mut out = Vec::new();
        for m in &j.posts {
            out.push(self.line(m, None, false).await);
        }
        for m in &j.context {
            out.push(self.line(m, None, true).await);
        }
        for (root, m) in &j.replies {
            out.push(self.line(m, Some(root), false).await);
        }
        for a in &j.answers {
            let choice = match &a.choice {
                Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            out.push(format!(
                "[answer to ask {} in thread {}] {} picked {choice} \"{}\"",
                a.ask_id, a.root_id, a.author, a.label
            ));
        }
        out.join("\n")
    }

    /// Screenshots go in as images, so the agent sees them without a Read. Large files stay
    /// path-only.
    pub(crate) async fn images_of(&self, j: &Job) -> Vec<Value> {
        let mut out = Vec::new();
        let msgs = j
            .posts
            .iter()
            .chain(&j.context)
            .chain(j.replies.iter().map(|(_, m)| m));
        for m in msgs {
            for f in self.discord.download(&self.store.dir, m).await {
                let Some(mt) = mime(&f) else { continue };
                if std::fs::metadata(&f).map(|x| x.len()).unwrap_or(u64::MAX) > 4_000_000 {
                    continue;
                }
                if let Ok(bytes) = std::fs::read(&f) {
                    out.push(json!({
                        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                        "mimeType": mt,
                    }));
                }
            }
        }
        out
    }
}
