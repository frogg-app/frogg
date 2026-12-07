//! Card replies: a thread's open progress card is edited into the next card while it is still the
//! latest message, each progress step is kept as a short log, and `--image` files show in a gallery.

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::cards::{self, Ask, IS_COMPONENTS_V2};
use crate::ctx::Ctx;
use crate::discord::{self, id_of, Upload};
use crate::reply::ReplyOpts;

impl Ctx {
    /// Posts (or edits in) the card for `o` in thread `tid`; returns the message.
    pub(crate) async fn post_card(
        &self,
        tid: &str,
        kind: &str,
        o: &ReplyOpts,
        ask: Option<&Ask>,
    ) -> Result<Value, String> {
        let tid = tid.to_owned();
        let mut body = o.body.clone();
        let last: Value;
        // A thread's open progress card is edited into the next card, while it is still the
        // thread's latest message; otherwise it goes and a fresh card is posted.
        let mut open = self
            .store
            .load()?
            .progress_card
            .and_then(|p| p.get(&tid).cloned());
        if let Some(id) = open.clone() {
            let latest = self
                .discord
                .get(&format!("/channels/{tid}/messages?limit=1"))
                .await
                .ok();
            if let Some(l) = latest.as_ref().and_then(|l| l.get(0)) {
                if id_of(l) != id {
                    let _ = self
                        .discord
                        .delete(&format!("/channels/{tid}/messages/{id}"))
                        .await;
                    open = None;
                }
            }
        }
        // Progress steps are kept per thread: a progress card lists the steps before it and
        // the outcome card keeps them as a short log.
        let s = self.store.load()?;
        let steps: Vec<String> = if s
            .progress_card
            .as_ref()
            .is_some_and(|p| p.contains_key(&tid))
        {
            s.progress_log
                .as_ref()
                .and_then(|l| l.get(&tid).cloned())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let headline = cards::strip_head(body.trim().split('\n').next().unwrap_or(""));
        if !steps.is_empty() {
            let log = cards::cut(
                &format!(
                    "\n---\n{}",
                    steps
                        .iter()
                        .map(|x| format!("-# ✓ {x}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
                2000,
            );
            let t = body.trim().to_owned();
            let mut it = t.split('\n');
            let h = it.next().unwrap_or("");
            let r: Vec<&str> = it.collect();
            body = if kind == "progress" {
                format!("{h}{log}\n---\n{}", r.join("\n"))
            } else {
                format!("{t}{log}")
            };
        }
        let mut files = Vec::new();
        for (i, p) in o.images.iter().take(10).enumerate() {
            let path = PathBuf::from(p);
            if !path.exists() {
                return Err(format!("--image: no file at {p}"));
            }
            let base = path
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default();
            files.push(Upload {
                name: format!("{i}-{}", discord::sanitize(&base)),
                path,
            });
        }
        let sessions = self.session_buttons(&o.sessions);
        let mut card = cards::card(
            kind,
            &body,
            &o.fields,
            ask,
            &sessions,
            chrono::Utc::now().timestamp(),
        )?;
        if !files.is_empty() {
            let comps = card["components"].as_array_mut().unwrap();
            let at = comps
                .iter()
                .position(|c| c["type"] == 1 && c["components"][0]["custom_id"].is_null());
            let gallery = json!({
                "type": 12,
                "items": files.iter().map(|f| json!({ "media": { "url": format!("attachment://{}", f.name) } })).collect::<Vec<_>>(),
            });
            comps.insert(at.unwrap_or(comps.len()), gallery);
        }
        let mut payload = json!({
            "flags": IS_COMPONENTS_V2,
            "components": [card],
            "allowed_mentions": { "parse": [] },
        });
        if !files.is_empty() {
            payload["attachments"] = files
                .iter()
                .enumerate()
                .map(|(id, f)| json!({ "id": id, "filename": f.name }))
                .collect();
        }
        let mut posted = None;
        if let Some(id) = &open {
            posted = self
                .discord
                .call(
                    reqwest::Method::PATCH,
                    &format!("/channels/{tid}/messages/{id}"),
                    Some(&payload),
                    &files,
                )
                .await
                .ok()
                .filter(|v| v.is_object());
        }
        last = match posted {
            Some(p) => p,
            None => {
                self.discord
                    .call(
                        reqwest::Method::POST,
                        &format!("/channels/{tid}/messages"),
                        Some(&payload),
                        &files,
                    )
                    .await?
            }
        };
        let last_id = id_of(&last).to_owned();
        let is_progress = kind == "progress";
        self.store.mutate(|s1| {
            let pc = s1.progress_card.get_or_insert_with(Default::default);
            let pl = s1.progress_log.get_or_insert_with(Default::default);
            if is_progress {
                pc.insert(tid.clone(), last_id.clone());
                let mut next = steps.clone();
                next.push(headline.clone());
                pl.insert(tid.clone(), next);
            } else {
                pc.shift_remove(&tid);
                pl.shift_remove(&tid);
            }
        })?;
        Ok(last)
    }
}
