//! What agents are told: the first prompt, the wake-up for an owner, one block per message, and
//! screenshots as images.

use std::path::Path;

use base64::Engine;
use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::discord::{self, id_of};
use crate::relay::{who_of, Part};
use crate::route::Job;

pub(crate) const HOWTO: &str = "Answer with `scripts/discord/triage done -` (reply on stdin). It acts on the latest message above; `--item <id>` picks another. 🤔 is already set.";

pub(crate) const WAKE_HEAD: &str =
    "New messages in your #frogg-app thread(s). Finish anything mid-edit, then handle them.";

pub(crate) fn first_head(j: &Job) -> String {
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

    /// A job's messages in prompt order, each with its author and images.
    pub(crate) async fn parts(&self, j: &Job) -> Vec<Part> {
        let mut out = Vec::new();
        let msgs = j
            .posts
            .iter()
            .map(|m| (m, None, false))
            .chain(j.context.iter().map(|m| (m, None, true)))
            .chain(j.replies.iter().map(|(r, m)| (m, Some(r.as_str()), false)));
        for (m, root, context) in msgs {
            out.push(Part {
                who: who_of(&m["author"]),
                lines: vec![self.line(m, root, context).await],
                images: self.images_of(m).await,
            });
        }
        // An answer click knows only the username; borrow the id when that person also wrote here.
        let authors: Vec<&Value> = j
            .posts
            .iter()
            .chain(&j.context)
            .chain(j.replies.iter().map(|(_, m)| m))
            .map(|m| &m["author"])
            .collect();
        for a in &j.answers {
            let choice = match &a.choice {
                Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            let who = authors
                .iter()
                .rev()
                .find(|u| u["username"].as_str() == Some(a.author.as_str()))
                .map(|u| who_of(u))
                .unwrap_or_else(|| {
                    who_of(&json!({ "id": format!("user:{}", a.author), "username": a.author }))
                });
            out.push(Part {
                who,
                lines: vec![format!(
                    "[answer to ask {} in thread {}] {} picked {choice} \"{}\"",
                    a.ask_id, a.root_id, a.author, a.label
                )],
                images: Vec::new(),
            });
        }
        out
    }

    pub(crate) async fn render(&self, j: &Job) -> String {
        self.parts(j)
            .await
            .iter()
            .flat_map(|p| p.lines.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Screenshots go in as images, so the agent sees them without a Read. Large files stay
    /// path-only.
    async fn images_of(&self, m: &Value) -> Vec<Value> {
        let mut out = Vec::new();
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
        out
    }
}
