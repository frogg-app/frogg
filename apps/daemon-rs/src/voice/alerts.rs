//! Spoken-alert audio (`notification.audio.request`), read from the cache Node's
//! `notifications/tts-cache.ts` writes: `$FROGG_HOME/tts-cache/<sha256(id)>.<ext>`. A hit
//! is answered here and refreshes the file's LRU time as Node's `get` does; a miss goes to
//! Node, which may still be synthesizing the alert or can retry a failed synthesis.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const EXTENSIONS: &[(&str, &str)] = &[
    ("wav", "audio/wav"),
    ("mp3", "audio/mpeg"),
    ("ogg", "audio/ogg"),
    ("aac", "audio/aac"),
    ("flac", "audio/flac"),
    ("bin", "application/octet-stream"),
];

pub fn cache_dir(home: &Path) -> PathBuf {
    home.join("tts-cache")
}

fn hash(id: &str) -> String {
    Sha256::digest(id.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The cached file for an alert id and its MIME type.
pub fn cached(home: &Path, id: &str) -> Option<(PathBuf, &'static str)> {
    if id.trim().is_empty() {
        return None;
    }
    let dir = cache_dir(home);
    let stem = hash(id);
    EXTENSIONS.iter().find_map(|(ext, mime)| {
        let path = dir.join(format!("{stem}.{ext}"));
        path.is_file().then_some((path, *mime))
    })
}

/// The `notification.audio.response` for a cached alert, or None when it is not cached.
pub async fn respond(home: &Path, request_id: &str, id: &str) -> Option<Value> {
    let (path, mime) = cached(home, id)?;
    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) => bytes,
        // Evicted between the check and the read: no audio, as Node answers then.
        Err(_) => {
            return Some(json!({ "type": "notification.audio.response", "payload": {
                "requestId": request_id, "notificationId": id, "audio": null,
            }}))
        }
    };
    if let Ok(file) = std::fs::File::options().write(true).open(&path) {
        let _ = file.set_modified(SystemTime::now());
    }
    Some(json!({ "type": "notification.audio.response", "payload": {
        "requestId": request_id,
        "notificationId": id,
        "audio": {
            "base64": base64::engine::general_purpose::STANDARD.encode(bytes),
            "mimeType": mime,
        },
    }}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_nodes_cache_layout() {
        let home = std::env::temp_dir().join(format!("alerts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(cache_dir(&home)).unwrap();
        // sha256("n1"), as tts-cache.ts names it.
        let name = format!("{}.wav", hash("n1"));
        assert!(name.starts_with("676b8bb8"));
        std::fs::write(cache_dir(&home).join(&name), b"RIFF").unwrap();
        let reply = respond(&home, "r1", "n1").await.unwrap();
        assert_eq!(reply["payload"]["audio"]["mimeType"], "audio/wav");
        assert_eq!(reply["payload"]["audio"]["base64"], "UklGRg==");
        assert_eq!(reply["payload"]["notificationId"], "n1");
        assert!(respond(&home, "r2", "missing").await.is_none());
        let _ = std::fs::remove_dir_all(home);
    }
}
