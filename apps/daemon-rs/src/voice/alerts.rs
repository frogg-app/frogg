//! Spoken-alert audio (`notification.audio.request`), read from the cache Node's
//! `notifications/tts-cache.ts` writes: `$FROGG_HOME/tts-cache/<sha256(id)>.<ext>`. A hit
//! is answered here and refreshes the file's LRU time as Node's `get` does; a miss goes to
//! Node, which may still be synthesizing the alert or can retry a failed synthesis.
//!
//! [`Alerts`] is `spoken-alerts.ts` for alerts the front raises itself (native agents): it
//! synthesizes through the speech service (OpenAI-compatible HTTP or the sidecar), writes the
//! cache in Node's layout and LRU budget, and retries a failed synthesis on read.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use tokio::sync::watch;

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

/// A cached alert's bytes and MIME type; refreshes its LRU time as Node's `get` does.
pub async fn load(home: &Path, id: &str) -> Option<(Vec<u8>, &'static str)> {
    let (path, mime) = cached(home, id)?;
    // Evicted between the check and the read: no audio.
    let bytes = tokio::fs::read(&path).await.ok()?;
    if let Ok(file) = std::fs::File::options().write(true).open(&path) {
        let _ = file.set_modified(SystemTime::now());
    }
    Some((bytes, mime))
}

/// The `notification.audio.response` for `entry` (None: no audio).
pub fn response(request_id: &str, id: &str, entry: Option<(Vec<u8>, &str)>) -> Value {
    let audio = entry.map(|(bytes, mime)| {
        json!({
            "base64": base64::engine::general_purpose::STANDARD.encode(bytes),
            "mimeType": mime,
        })
    });
    json!({ "type": "notification.audio.response", "payload": {
        "requestId": request_id,
        "notificationId": id,
        "audio": audio,
    }})
}

/// The `notification.audio.response` for a cached alert, or None when it is not cached.
pub async fn respond(home: &Path, request_id: &str, id: &str) -> Option<Value> {
    cached(home, id)?;
    Some(response(request_id, id, load(home, id).await))
}

/// `TTS_CACHE_DEFAULT_MAX_BYTES`.
const CACHE_MAX_BYTES: u64 = 50 * 1024 * 1024;
const SYNTHESIS_TIMEOUT: Duration = Duration::from_secs(90);
const RETRY_TEXT_LIMIT: usize = 64;
const DEFAULT_PCM_RATE: u32 = 24_000;

/// `toCacheEntry`: raw PCM gets a WAV header, codecs stay as they are.
pub fn to_cache_entry(audio: Vec<u8>, format: &str) -> (Vec<u8>, &'static str) {
    let f = format.trim().to_lowercase();
    if f.starts_with("pcm") || f.starts_with("audio/pcm") {
        let rate = super::resample::parse_pcm_rate_from_format(&f, Some(DEFAULT_PCM_RATE))
            .unwrap_or(DEFAULT_PCM_RATE);
        return (super::openai::wav_from_pcm16(&audio, rate), "audio/wav");
    }
    let mime = match f.as_str() {
        "wav" | "audio/wav" => "audio/wav",
        "mp3" | "audio/mpeg" => "audio/mpeg",
        "opus" | "ogg" => "audio/ogg",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    };
    (audio, mime)
}

/// `TtsCache.put`: replaces the id's file, evicts least recently used files to fit the budget.
pub fn put(home: &Path, id: &str, bytes: &[u8], mime: &str) -> std::io::Result<()> {
    let dir = cache_dir(home);
    std::fs::create_dir_all(&dir)?;
    let stem = hash(id);
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.split('.').next() == Some(stem.as_str()) {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        files.push((
            path,
            meta.len(),
            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        ));
    }
    files.sort_by_key(|(_, _, used)| *used);
    let budget = CACHE_MAX_BYTES.saturating_sub(bytes.len() as u64);
    let mut used: u64 = files.iter().map(|(_, len, _)| len).sum();
    for (path, len, _) in files {
        if used <= budget {
            break;
        }
        let _ = std::fs::remove_file(path);
        used -= len;
    }
    let ext = EXTENSIONS
        .iter()
        .find(|(_, m)| *m == mime)
        .map(|(e, _)| *e)
        .unwrap_or("bin");
    std::fs::write(dir.join(format!("{stem}.{ext}")), bytes)
}

type Done = Option<bool>;

/// The front's spoken-alert service (`createSpokenAlertService`).
pub struct Alerts {
    speech: Arc<super::service::Speech>,
    /// Synthesis running per id; `Some(ok)` once it settles.
    in_flight: Mutex<HashMap<String, watch::Receiver<Done>>>,
    /// Texts of failed syntheses, oldest first, retried on read.
    retryable: Mutex<Vec<(String, String)>>,
}

impl Alerts {
    pub fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<Alerts>> = OnceLock::new();
        SHARED
            .get_or_init(|| Self::new(super::service::shared()))
            .clone()
    }

    pub fn new(speech: Arc<super::service::Speech>) -> Arc<Self> {
        Arc::new(Self {
            speech,
            in_flight: Mutex::default(),
            retryable: Mutex::default(),
        })
    }

    /// `isAvailable`: spoken alerts are on and a TTS route this front can serve exists.
    pub fn available(&self) -> bool {
        self.speech.home().is_some()
            && self
                .speech
                .servable(self.speech.config().alert_tts_route())
                .is_some()
    }

    /// Whether this front raised the alert (running, or failed and retryable).
    pub fn owns(&self, id: &str) -> bool {
        self.in_flight.lock().unwrap().contains_key(id)
            || self.retryable.lock().unwrap().iter().any(|(k, _)| k == id)
    }

    /// `prepare`: starts synthesis in the background; true when audio will exist for `id`.
    pub fn prepare(self: &Arc<Self>, id: &str, text: &str) -> bool {
        if !self.available()
            || self
                .speech
                .models_blocked(&[super::models::Use::Tts])
                .is_some()
        {
            return false;
        }
        if !self.in_flight.lock().unwrap().contains_key(id) {
            self.start(id, text);
        }
        true
    }

    fn start(self: &Arc<Self>, id: &str, text: &str) -> watch::Receiver<Done> {
        let (tx, rx) = watch::channel(None);
        self.in_flight
            .lock()
            .unwrap()
            .insert(id.to_owned(), rx.clone());
        let (this, id, text) = (self.clone(), id.to_owned(), text.to_owned());
        tokio::spawn(async move {
            let ok = this.synthesize(&id, &text).await;
            {
                let mut retry = this.retryable.lock().unwrap();
                retry.retain(|(k, _)| *k != id);
                if !ok {
                    retry.push((id.clone(), text));
                    let excess = retry.len().saturating_sub(RETRY_TEXT_LIMIT);
                    retry.drain(..excess);
                }
            }
            this.in_flight.lock().unwrap().remove(&id);
            let _ = tx.send(Some(ok));
        });
        rx
    }

    async fn synthesize(&self, id: &str, text: &str) -> bool {
        let (Some(home), Some(route)) = (
            self.speech.home().map(Path::to_path_buf),
            self.speech.servable(self.speech.config().alert_tts_route()),
        ) else {
            return false;
        };
        match tokio::time::timeout(SYNTHESIS_TIMEOUT, self.speech.synthesize(&route, text)).await {
            Ok(Ok((audio, format))) => {
                let (bytes, mime) = to_cache_entry(audio, &format);
                match put(&home, id, &bytes, mime) {
                    Ok(()) => true,
                    Err(err) => {
                        tracing::warn!(%err, id, "spoken alert cache write failed");
                        false
                    }
                }
            }
            Ok(Err(err)) => {
                tracing::warn!(%err, id, "Spoken alert synthesis failed");
                false
            }
            Err(_) => {
                tracing::warn!(id, "Spoken alert synthesis timed out");
                false
            }
        }
    }

    /// `read`, as a `notification.audio.response`.
    pub async fn read(self: &Arc<Self>, request_id: &str, id: &str) -> Value {
        response(request_id, id, self.entry(id).await)
    }

    /// `read`: waits on running synthesis, serves the cache, retries a failed synthesis.
    pub async fn entry(self: &Arc<Self>, id: &str) -> Option<(Vec<u8>, &'static str)> {
        let pending = self.in_flight.lock().unwrap().get(id).cloned();
        let pending = pending.or_else(|| {
            let text = self
                .retryable
                .lock()
                .unwrap()
                .iter()
                .find(|(k, _)| k == id)
                .map(|(_, t)| t.clone());
            let home = self.speech.home()?;
            if cached(home, id).is_some() {
                return None;
            }
            text.filter(|_| self.available())
                .map(|t| self.start(id, &t))
        });
        if let Some(mut rx) = pending {
            let _ = rx.wait_for(Option::is_some).await;
        }
        load(self.speech.home()?, id).await
    }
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

    #[test]
    fn caches_pcm_as_wav_and_replaces_by_id() {
        let home = std::env::temp_dir().join(format!("alerts-{}", uuid::Uuid::new_v4()));
        let (bytes, mime) = to_cache_entry(vec![0, 0, 1, 0], "pcm;rate=24000");
        assert_eq!((mime, &bytes[..4]), ("audio/wav", &b"RIFF"[..]));
        assert_eq!(to_cache_entry(vec![1], "mp3").1, "audio/mpeg");
        put(&home, "n1", &bytes, mime).unwrap();
        put(&home, "n1", b"ID3", "audio/mpeg").unwrap();
        let (path, mime) = cached(&home, "n1").unwrap();
        assert_eq!(mime, "audio/mpeg");
        assert_eq!(std::fs::read(path).unwrap(), b"ID3");
        assert_eq!(std::fs::read_dir(cache_dir(&home)).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(home);
    }
}
