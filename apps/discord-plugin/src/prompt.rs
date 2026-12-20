//! What agents are told: the first prompt, the wake-up for an owner, one block per message, and
//! screenshots as images.

use std::path::Path;

use base64::Engine;
use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::discord::{self, id_of};
use crate::route::Job;

/// The agent brief, built into the binary so the plugin works from any repo.
pub(crate) const PLAYBOOK: &str = include_str!("triage-agent.md");

/// The command agents answer with: this binary's absolute path plus `triage`, so it needs no
/// wrapper script or PATH entry in the agent's repo.
pub(crate) fn triage_cmd() -> String {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "frogg-discord".into());
    if exe.contains(' ') {
        format!("\"{exe}\" triage")
    } else {
        format!("{exe} triage")
    }
}

fn howto() -> String {
    format!(
        "Answer with `{} done -` (reply on stdin); that command is `triage` in your brief. It acts on the latest message above; `--item <id>` picks another. 🤔 is already set.",
        triage_cmd()
    )
}

pub(crate) fn wake(bodies: &[String]) -> String {
    let mut v = vec![
        "New messages in your Discord thread(s). Finish anything mid-edit, then handle them."
            .to_owned(),
        String::new(),
    ];
    v.extend(bodies.iter().cloned());
    v.push(String::new());
    v.push(howto());
    v.join("\n")
}

/// `bot` is the bot's Discord username: the agent speaks as it.
pub(crate) fn first_prompt(j: &Job, rules: Option<&str>, bot: &str) -> String {
    let rules = rules.map(str::trim).filter(|r| !r.is_empty()).map(|r| {
        format!("Project rules (follow these for every message from this channel):\n{r}\n")
    });
    rules
        .into_iter()
        .chain([
        format!("Act as {bot}, this Discord channel's agent. Your brief:\n\n{}", PLAYBOOK.trim()),
        String::new(),
        if j.posts.is_empty() {
            "You now own an existing thread that an earlier agent answered; read it with `triage read` before replying.".to_owned()
        } else {
            format!(
                "You own {} new post(s) and the thread you open for them.",
                j.posts.len()
            )
        },
        String::new(),
        j.body.clone(),
        String::new(),
        howto(),
    ])
    .collect::<Vec<_>>()
    .join("\n")
}

const CHANNEL: &str = "frogg-app";

/// `onBehalfOf` for a delivery: the first item's author speaks for it, `items` carries each.
pub(crate) fn on_behalf_of(items: &[Value]) -> Option<Value> {
    let first = items.first()?;
    let name = first["author"].as_str().filter(|s| !s.is_empty())?;
    let id = first["authorId"].as_str().unwrap_or(name);
    let items: Vec<Value> = items
        .iter()
        .map(|i| {
            let mut i = i.clone();
            i.as_object_mut().map(|o| o.remove("authorId"));
            i
        })
        .collect();
    Some(json!({
        "source": "discord",
        "externalId": cut(id, 64),
        "displayName": cut(name, 80),
        "items": items,
    }))
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn item(kind: &str, thread: Option<String>, j: &Job, m: &Value, images: Vec<String>) -> Value {
    let mut v = json!({
        "kind": kind,
        "id": id_of(m),
        "channelName": CHANNEL,
        "author": cut(discord::username(m), 80),
        "authorId": discord::author_id(m),
        "time": m["timestamp"].as_str().unwrap_or_default(),
        "text": cut(&discord::text(m), 8000),
    });
    if let Some(t) = thread {
        v["threadId"] = json!(t);
    }
    if let Some(t) = &j.title {
        v["threadTitle"] = json!(cut(t, 200));
    }
    if let Some(g) = m["guild_id"].as_str() {
        v["guildId"] = json!(g);
    }
    if !images.is_empty() {
        v["images"] = json!(images);
    }
    v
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

    /// One structured item per message in `j`, the same order as [`Self::render`], so a client
    /// can draw each as a Discord bubble (`onBehalfOf.items`).
    pub(crate) async fn items_of(&self, j: &Job) -> Vec<Value> {
        let state = self.store.load().ok();
        let thread = |root: &str| {
            state
                .as_ref()
                .and_then(|s| s.thread_of(root))
                .unwrap_or_else(|| root.to_owned())
        };
        let mut out = Vec::new();
        let msgs = j
            .posts
            .iter()
            .map(|m| ("post", Some(id_of(m).to_owned()), m))
            .chain(j.context.iter().map(|m| ("context", None, m)))
            .chain(j.replies.iter().map(|(r, m)| ("reply", Some(r.clone()), m)));
        for (kind, root, m) in msgs {
            let images: Vec<String> = self
                .discord
                .download(&self.store.dir, m)
                .await
                .iter()
                .filter(|f| is_image(f))
                .map(|f| f.display().to_string())
                .collect();
            out.push(item(kind, root.map(|r| thread(&r)), j, m, images));
        }
        for a in &j.answers {
            let mut v = json!({
                "kind": "answer",
                "id": a.ask_id,
                "threadId": thread(&a.root_id),
                "channelName": CHANNEL,
                "author": a.author,
                "picked": a.label,
            });
            if let Some(t) = &j.title {
                v["threadTitle"] = json!(t);
            }
            if let Some(q) = state.as_ref().and_then(|s| {
                s.asks
                    .as_ref()?
                    .get(&a.ask_id)?
                    .extra
                    .get("question")?
                    .as_str()
                    .map(str::to_owned)
            }) {
                v["question"] = json!(q);
            }
            out.push(v);
        }
        out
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

#[cfg(test)]
mod rule_tests {
    use super::*;

    #[test]
    fn project_rules_lead_the_first_prompt() {
        let j = Job {
            body: "post".into(),
            ..Default::default()
        };
        let p = first_prompt(
            &j,
            Some("  open a GitHub issue for every report \n"),
            "FroggBot",
        );
        assert!(p.starts_with("Project rules"));
        assert!(p.contains("open a GitHub issue for every report\n"));
        assert!(p.contains("post"));
        assert!(first_prompt(&j, Some("  "), "FroggBot").starts_with("Act as FroggBot"));
        let p = first_prompt(&j, None, "FroggBot");
        assert!(p.starts_with("Act as FroggBot"));
        assert!(p.contains("# Discord triage"));
        assert!(!p.contains(".claude/agents"));
    }
}
