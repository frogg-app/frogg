// Frogg @mentions to Discord (user-profiles phase 3). The daemon drops one JSON file per mention in
// `<home>/identity/mention-outbox/` for users with a verified Discord ID whose preferences ask for it
// (quiet hours already applied). This posts `<@id> text` in the plugin's first watched channel, pinging
// only that user, and deletes the file. Failed posts stay for the next pass; stale ones (1 day) go.

use std::path::{Path, PathBuf};
use std::time::Duration;

const STALE: Duration = Duration::from_secs(24 * 3600);

pub fn outbox(home: &Path) -> PathBuf {
    home.join("identity").join("mention-outbox")
}

/// The message body for one outbox entry; None when it is malformed. Public for tests.
pub fn body(entry: &serde_json::Value) -> Option<serde_json::Value> {
    let id = entry.get("discordId")?.as_str()?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let text: String = entry.get("text")?.as_str()?.chars().take(1800).collect();
    Some(serde_json::json!({
        "content": format!("<@{id}> {text}"),
        "allowed_mentions": { "parse": [], "users": [id] },
    }))
}

/// Polls the outbox every few seconds for the life of the listener.
pub async fn run(home: PathBuf, token: String, channel: String) {
    let dir = outbox(&home);
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    loop {
        tick.tick().await;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let stale = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > STALE);
            let parsed = std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                .and_then(|v| body(&v));
            let Some(msg) = parsed.filter(|_| !stale) else {
                let _ = std::fs::remove_file(&path);
                continue;
            };
            match crate::rest::post_message(&token, &channel, &msg.to_string()).await {
                Ok(200 | 201) => {
                    let _ = std::fs::remove_file(&path);
                }
                Ok(code) => crate::log!("mention post: HTTP {code}; will retry"),
                Err(err) => crate::log!("mention post failed: {err}; will retry"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_ping_for_one_user_only() {
        let b =
            body(&serde_json::json!({ "discordId": "1093", "text": "Ada mentioned you in Frogg" }))
                .unwrap();
        assert_eq!(b["content"], "<@1093> Ada mentioned you in Frogg");
        assert_eq!(b["allowed_mentions"]["users"], serde_json::json!(["1093"]));
        assert!(body(&serde_json::json!({ "discordId": "<@1>", "text": "x" })).is_none());
        assert!(body(&serde_json::json!({ "text": "x" })).is_none());
    }
}
