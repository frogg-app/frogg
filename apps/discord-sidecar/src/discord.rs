//! Discord REST: the few endpoints triage uses, with discord.mjs's 429 retry and multipart
//! uploads. Messages stay `serde_json::Value`: triage reads a handful of optional fields off them.

use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::Method;
use serde_json::{json, Value};

#[derive(Clone)]
pub struct Discord {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
}

/// A file to upload: `files[i]` in the multipart body.
#[derive(Debug, Clone)]
pub struct Upload {
    pub path: PathBuf,
    pub name: String,
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("DiscordBot (https://frogg.app, 1) frogg-discord-sidecar")
        .timeout(Duration::from_secs(60))
        .build()
        .expect("http client")
}

impl Discord {
    pub fn new(http: reqwest::Client, base: impl Into<String>, token: Option<String>) -> Self {
        Discord {
            http,
            base: base.into().trim_end_matches('/').to_owned(),
            token,
        }
    }

    pub async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        files: &[Upload],
    ) -> Result<Value, String> {
        let token = self
            .token
            .as_deref()
            .ok_or("no bot token: set DISCORD_BOT_TOKEN or configure frogg.discord".to_owned())?;
        let mut attempt = 0;
        loop {
            let mut req = self
                .http
                .request(method.clone(), format!("{}{path}", self.base))
                .header("Authorization", format!("Bot {token}"));
            if !files.is_empty() {
                let mut form = reqwest::multipart::Form::new().text(
                    "payload_json",
                    body.cloned().unwrap_or_else(|| json!({})).to_string(),
                );
                for (i, f) in files.iter().enumerate() {
                    let bytes =
                        std::fs::read(&f.path).map_err(|e| format!("{}: {e}", f.path.display()))?;
                    form = form.part(
                        format!("files[{i}]"),
                        reqwest::multipart::Part::bytes(bytes).file_name(f.name.clone()),
                    );
                }
                req = req.multipart(form);
            } else if let Some(b) = body {
                req = req.json(b);
            } else {
                req = req.header("Content-Type", "application/json");
                if method != Method::GET && method != Method::DELETE {
                    req = req.header("Content-Length", "0");
                }
            }
            let res = req
                .send()
                .await
                .map_err(|e| format!("{method} {path}: {e}"))?;
            let status = res.status();
            if status.as_u16() == 429 && attempt < 5 {
                attempt += 1;
                let wait = res
                    .json::<Value>()
                    .await
                    .ok()
                    .and_then(|v| v["retry_after"].as_f64())
                    .unwrap_or(1.0);
                tokio::time::sleep(Duration::from_millis((wait * 1000.0) as u64 + 100)).await;
                continue;
            }
            if !status.is_success() {
                let text = res.text().await.unwrap_or_default();
                return Err(format!("{method} {path}: {} {text}", status.as_u16()));
            }
            if status.as_u16() == 204 {
                return Ok(Value::Null);
            }
            let text = res.text().await.map_err(|e| e.to_string())?;
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_str(&text).map_err(|e| format!("{method} {path}: {e}"));
        }
    }

    pub async fn get(&self, path: &str) -> Result<Value, String> {
        self.call(Method::GET, path, None, &[]).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.call(Method::POST, path, Some(body), &[]).await
    }

    pub async fn post_empty(&self, path: &str) -> Result<Value, String> {
        self.call(Method::POST, path, None, &[]).await
    }

    pub async fn patch(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.call(Method::PATCH, path, Some(body), &[]).await
    }

    pub async fn put(&self, path: &str) -> Result<Value, String> {
        self.call(Method::PUT, path, None, &[]).await
    }

    pub async fn delete(&self, path: &str) -> Result<Value, String> {
        self.call(Method::DELETE, path, None, &[]).await
    }

    pub async fn message(&self, channel: &str, id: &str) -> Result<Value, String> {
        self.get(&format!("/channels/{channel}/messages/{id}"))
            .await
    }

    /// Messages after `after`, oldest first, up to `limit`. With no cursor (a first run) only the
    /// latest page.
    pub async fn fetch_after(
        &self,
        channel: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Value>, String> {
        let mut all: Vec<Value> = Vec::new();
        let mut cursor = after.map(str::to_owned);
        while all.len() < limit {
            let q = match &cursor {
                Some(c) => format!("after={c}&limit=100"),
                None => "limit=50".into(),
            };
            let page = self
                .get(&format!("/channels/{channel}/messages?{q}"))
                .await?;
            let mut page = page.as_array().cloned().unwrap_or_default();
            if page.is_empty() {
                break;
            }
            sort_by_id(&mut page);
            let n = page.len();
            let last = id_of(page.last().unwrap()).to_owned();
            all.extend(page);
            if cursor.is_none() {
                break;
            }
            cursor = Some(last);
            if n < 100 {
                break;
            }
        }
        Ok(all)
    }

    /// Downloads a message's attachments (and forwarded ones) into `<dir>/attachments/<msgId>/`,
    /// once. A failed fetch (an expired CDN link) is skipped, never cached.
    pub async fn download(&self, state_dir: &Path, m: &Value) -> Vec<PathBuf> {
        let mut atts: Vec<Value> = m["attachments"].as_array().cloned().unwrap_or_default();
        for s in m["message_snapshots"].as_array().into_iter().flatten() {
            atts.extend(
                s["message"]["attachments"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
            );
        }
        let mut out = Vec::new();
        for a in atts {
            let dir = state_dir.join("attachments").join(id_of(m));
            let _ = std::fs::create_dir_all(&dir);
            let filename = a["filename"].as_str().unwrap_or("file");
            let file = dir.join(sanitize(filename));
            if !file.exists() {
                let url = a["url"].as_str().unwrap_or_default();
                let res = self.http.get(url).send().await;
                let bytes = match res {
                    Ok(r) if r.status().is_success() => r.bytes().await.ok(),
                    Ok(r) => {
                        eprintln!(
                            "attachment {filename}: HTTP {}; skipped",
                            r.status().as_u16()
                        );
                        continue;
                    }
                    Err(_) => None,
                };
                let Some(bytes) = bytes else {
                    eprintln!("attachment {filename}: HTTP error; skipped");
                    continue;
                };
                let part = file.with_file_name(format!(
                    "{}.part",
                    file.file_name().unwrap().to_string_lossy()
                ));
                if std::fs::write(&part, &bytes).is_err() || std::fs::rename(&part, &file).is_err()
                {
                    eprintln!("attachment {filename}: could not save; skipped");
                    continue;
                }
            }
            out.push(file);
        }
        out
    }
}

/// `[^\w.-]` → `_`.
pub fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn id_of(m: &Value) -> &str {
    m["id"].as_str().unwrap_or_default()
}

pub fn sort_by_id(v: &mut [Value]) {
    v.sort_by_key(|m| crate::state::snowflake(id_of(m)));
}

/// The message's text, or its forwarded messages' text.
pub fn text(m: &Value) -> String {
    match m["content"].as_str() {
        Some(c) if !c.is_empty() => c.to_owned(),
        _ => m["message_snapshots"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|s| s["message"]["content"].as_str().unwrap_or("").to_owned())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default(),
    }
}

pub fn is_bot(m: &Value) -> bool {
    m["author"]["bot"].as_bool().unwrap_or(false)
}

pub fn author_id(m: &Value) -> &str {
    m["author"]["id"].as_str().unwrap_or_default()
}

pub fn username(m: &Value) -> &str {
    m["author"]["username"].as_str().unwrap_or_default()
}

/// A reply to another person (not the bot) is conversation context, not a new item.
pub fn reply_to_user(m: &Value) -> bool {
    let r = &m["referenced_message"];
    r.is_object() && !r["author"]["bot"].as_bool().unwrap_or(false)
}

/// `encodeURIComponent` for emoji and ids in paths.
pub fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_encode_uri_component() {
        assert_eq!(enc("👀"), "%F0%9F%91%80");
        assert_eq!(enc("name:123"), "name%3A123");
        assert_eq!(enc("a b"), "a%20b");
    }

    #[test]
    fn text_falls_back_to_forwards() {
        let m = serde_json::json!({"content": "", "message_snapshots": [{"message": {"content": "fwd"}}]});
        assert_eq!(text(&m), "fwd");
        assert_eq!(sanitize("a b/c.png"), "a_b_c.png");
    }
}
