//! Native dictation on a client connection (`FROGG_RS_NATIVE_VOICE=1`).
//!
//! Node stays the authority on speech configuration. The front reads the dictation STT Node
//! resolved (`/internal/front/dictation`) and serves `dictation_stream_*` itself only while
//! that is the remote OpenAI-compatible provider; local models stay in Node, so those
//! streams (and any stream Node started) are forwarded as before.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use super::dictation::{transcription_prompt, DictationManager, DictationOutput};
use super::openai::{self, SttConfig, STT_SAMPLE_RATE};
use crate::live::LiveCtx;

pub fn enabled() -> bool {
    std::env::var("FROGG_RS_NATIVE_VOICE").is_ok_and(|v| v == "1")
}

/// The dictation STT the front may run, as Node resolved it.
#[derive(Debug, Clone)]
pub struct DictationConfig {
    pub stt: SttConfig,
    pub language: String,
    pub final_timeout_ms: Option<u64>,
}

fn parse_config(body: &Value) -> Option<DictationConfig> {
    if body.get("provider").and_then(Value::as_str) != Some("openai") {
        return None;
    }
    let o = body.get("openai")?;
    Some(DictationConfig {
        stt: SttConfig {
            api_key: o.get("apiKey")?.as_str()?.to_owned(),
            base_url: o.get("baseUrl").and_then(Value::as_str).map(str::to_owned),
            model: o.get("model").and_then(Value::as_str).map(str::to_owned),
            confidence_threshold: o.get("confidenceThreshold").and_then(Value::as_f64),
        },
        language: body
            .get("language")
            .and_then(Value::as_str)
            .unwrap_or("en")
            .to_owned(),
        final_timeout_ms: body.get("finalTimeoutMs").and_then(Value::as_u64),
    })
}

static CONFIG: std::sync::OnceLock<watch::Receiver<Option<DictationConfig>>> =
    std::sync::OnceLock::new();

/// Follows Node's dictation STT (speech settings can change at runtime); one poller per process.
pub fn watch_config(live: &Arc<LiveCtx>) -> watch::Receiver<Option<DictationConfig>> {
    CONFIG.get_or_init(|| spawn_watch(live.clone())).clone()
}

fn spawn_watch(live: Arc<LiveCtx>) -> watch::Receiver<Option<DictationConfig>> {
    let (tx, rx) = watch::channel(None);
    tokio::spawn(async move {
        loop {
            let next = live
                .query("dictation")
                .await
                .as_ref()
                .and_then(parse_config);
            if tx.send(next).is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
    rx
}

enum Event {
    Message(Value),
    Transcribed {
        id: String,
        segment: String,
        result: Result<String, String>,
    },
    Timeout {
        id: String,
        generation: u64,
    },
    Close,
}

/// One connection's native dictation streams.
pub struct ConnDictation {
    config: watch::Receiver<Option<DictationConfig>>,
    tx: mpsc::UnboundedSender<Event>,
    /// Streams this front owns; everything else on the wire goes to Node.
    native: HashSet<String>,
}

const KINDS: [&str; 4] = [
    "dictation_stream_start",
    "dictation_stream_chunk",
    "dictation_stream_finish",
    "dictation_stream_cancel",
];

impl ConnDictation {
    /// `emit` receives session payloads (`{"type":"dictation_stream_ack",...}`).
    pub fn new(
        config: watch::Receiver<Option<DictationConfig>>,
        emit: mpsc::Sender<Value>,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(run(config.clone(), rx, tx.clone(), emit));
        Self {
            config,
            tx,
            native: HashSet::new(),
        }
    }

    /// Cheap pre-check on the raw frame.
    pub fn may_claim(raw: &str) -> bool {
        raw.contains("dictation_stream_")
    }

    /// True when the front serves this message; false sends it on to Node.
    pub fn claim(&mut self, message: &Value) -> bool {
        let Some(kind) = message.get("type").and_then(Value::as_str) else {
            return false;
        };
        if !KINDS.contains(&kind) {
            return false;
        }
        let Some(id) = message.get("dictationId").and_then(Value::as_str) else {
            return false;
        };
        if kind == "dictation_stream_start" {
            if self.config.borrow().is_some() {
                tracing::debug!(dictation_id = id, "dictation served natively");
                self.native.insert(id.to_owned());
            } else {
                // Node owns it now (local STT, or unconfigured): it answers, errors included.
                self.native.remove(id);
                return false;
            }
        }
        if !self.native.contains(id) {
            return false;
        }
        if kind == "dictation_stream_cancel" {
            self.native.remove(id);
        }
        self.tx.send(Event::Message(message.clone())).is_ok()
    }
}

impl Drop for ConnDictation {
    fn drop(&mut self) {
        let _ = self.tx.send(Event::Close);
    }
}

async fn run(
    config: watch::Receiver<Option<DictationConfig>>,
    mut rx: mpsc::UnboundedReceiver<Event>,
    tx: mpsc::UnboundedSender<Event>,
    emit: mpsc::Sender<Value>,
) {
    let initial = config.borrow().clone();
    let mut manager = DictationManager::new(
        true,
        initial.as_ref().and_then(|c| c.final_timeout_ms),
        None,
    );
    let mut generations: HashMap<String, u64> = HashMap::new();
    let mut next_generation = 0u64;
    while let Some(event) = rx.recv().await {
        let outputs = match event {
            Event::Close => {
                manager.cleanup_all();
                return;
            }
            Event::Message(m) => {
                let s = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                let n = |k: &str| m.get(k).and_then(Value::as_i64).unwrap_or(-1);
                match m.get("type").and_then(Value::as_str).unwrap_or("") {
                    "dictation_stream_start" => manager.start(&s("dictationId"), &s("format")),
                    "dictation_stream_chunk" => {
                        manager.chunk(&s("dictationId"), n("seq"), &s("audio"), &s("format"))
                    }
                    "dictation_stream_finish" => manager.finish(&s("dictationId"), n("finalSeq")),
                    "dictation_stream_cancel" => manager.cancel(&s("dictationId")),
                    _ => Vec::new(),
                }
            }
            Event::Transcribed {
                id,
                segment,
                result,
            } => match result {
                Ok(text) => manager.on_transcript(&id, &segment, &text, true),
                Err(error) => manager.on_stt_error(&id, &segment, &error),
            },
            Event::Timeout { id, generation } => {
                if generations.get(&id) == Some(&generation) {
                    manager.on_timeout(&id)
                } else {
                    Vec::new()
                }
            }
        };
        for output in outputs {
            match output {
                DictationOutput::Emit(message) => {
                    if emit.send(message).await.is_err() {
                        return;
                    }
                }
                DictationOutput::Commit {
                    id,
                    segment_id,
                    pcm,
                } => {
                    let Some(cfg) = config.borrow().clone() else {
                        let _ = tx.send(Event::Transcribed {
                            id,
                            segment: segment_id,
                            result: Err("Dictation STT not configured".into()),
                        });
                        continue;
                    };
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        let wav = openai::wav_from_pcm16(&pcm, STT_SAMPLE_RATE);
                        let prompt = transcription_prompt();
                        let result = openai::transcribe(
                            &cfg.stt,
                            &wav,
                            &cfg.language,
                            Some(prompt.as_str()),
                        )
                        .await
                        .map(|t| t.text);
                        let _ = tx.send(Event::Transcribed {
                            id,
                            segment: segment_id,
                            result,
                        });
                    });
                }
                DictationOutput::ArmTimeout { id, ms } => {
                    next_generation += 1;
                    let generation = next_generation;
                    generations.insert(id.clone(), generation);
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                        let _ = tx.send(Event::Timeout { id, generation });
                    });
                }
                DictationOutput::ClearTimeout { id } => {
                    generations.remove(&id);
                }
            }
        }
    }
}

/// Wraps a session payload the way the front sends it to clients.
pub fn envelope(message: Value) -> Value {
    json!({ "type": "session", "message": message })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_an_openai_dictation_config() {
        let cfg = parse_config(&json!({
            "provider": "openai",
            "openai": { "apiKey": "k", "baseUrl": "http://x/v1", "model": "whisper-1" },
            "language": "fr",
            "finalTimeoutMs": null,
        }))
        .unwrap();
        assert_eq!(cfg.stt.api_key, "k");
        assert_eq!(cfg.language, "fr");
        assert_eq!(cfg.final_timeout_ms, None);
        assert!(parse_config(&json!({ "provider": "local", "openai": null })).is_none());
        assert!(parse_config(&json!({ "provider": null })).is_none());
    }
}
