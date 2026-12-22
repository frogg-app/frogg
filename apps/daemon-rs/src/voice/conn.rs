//! Native dictation on a client connection (`FROGG_RS_NATIVE_VOICE=1`).
//!
//! The front reads the speech config itself (`config.rs`) and serves `dictation_stream_*`
//! when dictation STT is the remote OpenAI-compatible provider, or local models through the
//! speech sidecar. With dictation off (or local models and no sidecar) streams go to Node,
//! which answers, errors included; with no worker the front answers those errors itself.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::config::Route;
use super::dictation::{transcription_prompt, DictationManager, DictationOutput};
use super::openai::STT_SAMPLE_RATE;
use super::service::Speech;

pub fn enabled() -> bool {
    std::env::var("FROGG_RS_NATIVE_VOICE").is_ok_and(|v| v == "1")
}

enum Event {
    Message(Value),
    Transcribed {
        id: String,
        segment: String,
        result: Result<String, String>,
    },
    /// A live transcript of audio not committed yet; None when it failed.
    Live {
        id: String,
        segment: String,
        text: Option<String>,
        took: Duration,
    },
    Timeout {
        id: String,
        generation: u64,
    },
    Close,
}

/// One connection's native voice: dictation streams and, with native agents, voice mode.
pub struct ConnVoice {
    speech: Arc<Speech>,
    mode: Option<super::mode::VoiceMode>,
    emit: mpsc::Sender<Value>,
    tx: mpsc::UnboundedSender<Event>,
    /// Streams this front owns; everything else on the wire goes to Node.
    native: HashSet<String>,
    /// A Node worker sits behind this front; without one every voice message is answered here.
    worker: bool,
}

const KINDS: [&str; 4] = [
    "dictation_stream_start",
    "dictation_stream_chunk",
    "dictation_stream_finish",
    "dictation_stream_cancel",
];

impl ConnVoice {
    /// `emit` receives session payloads (`{"type":"dictation_stream_ack",...}`). With the
    /// agent hub (native agents) voice mode runs here too.
    pub fn new(
        speech: Arc<Speech>,
        hub: Option<Arc<crate::agents::Hub>>,
        emit: mpsc::Sender<Value>,
        worker: bool,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let mode = hub.map(|hub| super::mode::VoiceMode::new(speech.clone(), hub, emit.clone()));
        tokio::spawn(run(speech.clone(), rx, tx.clone(), emit.clone()));
        Self {
            speech,
            mode,
            emit,
            tx,
            native: HashSet::new(),
            worker,
        }
    }

    /// Cheap pre-check on the raw frame.
    pub fn may_claim(raw: &str) -> bool {
        raw.contains("dictation_stream_")
            || raw.contains("notification.audio.request")
            || super::mode::VoiceMode::may_claim(raw)
    }

    /// True when the front serves this message; false sends it on to Node.
    pub fn claim(&mut self, message: &Value) -> bool {
        if message.get("type").and_then(Value::as_str) == Some("notification.audio.request") {
            return self.claim_alert_audio(message);
        }
        if let Some(mode) = self.mode.as_mut() {
            if mode.claim(message) {
                return true;
            }
        }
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
            let config = self.speech.config();
            let blocked = self.speech.models_blocked(&[super::models::Use::Dictation]);
            if let Some(why) = blocked {
                self.native.remove(id);
                let _ = self.emit.try_send(json!({
                    "type": "dictation_stream_error",
                    "payload": {
                        "dictationId": id,
                        "error": why.message,
                        "retryable": why.retryable,
                        "reasonCode": why.code,
                        "missingModelIds": why.missing,
                    },
                }));
                return true;
            }
            if self.speech.servable(config.dictation_route()).is_some() {
                tracing::debug!(dictation_id = id, "dictation served natively");
                self.native.insert(id.to_owned());
            } else if self.worker {
                // Node owns it now (local STT, or unconfigured): it answers, errors included.
                self.native.remove(id);
                return false;
            } else {
                // No worker: Node's `handleStart` error, from here.
                self.native.remove(id);
                let _ = self.emit.try_send(json!({
                    "type": "dictation_stream_error",
                    "payload": {
                        "dictationId": id,
                        "error": "Dictation STT not configured",
                        "retryable": false,
                    },
                }));
                return true;
            }
        }
        if !self.native.contains(id) {
            // No worker: a stream nobody started is dropped, as Node ignores unknown ids.
            return !self.worker;
        }
        if kind == "dictation_stream_cancel" {
            self.native.remove(id);
        }
        self.tx.send(Event::Message(message.clone())).is_ok()
    }
}

impl ConnVoice {
    /// Spoken-alert audio already in the shared cache, or synthesized here (`alerts::Alerts`),
    /// is served here; a miss goes to Node while a worker runs, else it is retried or answered
    /// with no audio here.
    fn claim_alert_audio(&self, message: &Value) -> bool {
        let s = |k: &str| {
            message
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let (request_id, id) = (s("requestId"), s("notificationId"));
        let home = self.speech.home().map(std::path::Path::to_path_buf);
        let cached = home
            .as_deref()
            .is_some_and(|h| super::alerts::cached(h, &id).is_some());
        let alerts = super::alerts::Alerts::shared();
        if !cached && self.worker && !alerts.owns(&id) {
            return false;
        }
        let emit = self.emit.clone();
        tokio::spawn(async move {
            let reply = alerts.read(&request_id, &id).await;
            let _ = emit.send(reply).await;
        });
        true
    }
}

impl Drop for ConnVoice {
    fn drop(&mut self) {
        let _ = self.tx.send(Event::Close);
    }
}

/// Between two live transcripts of one stream, as in Node's local realtime session.
const LIVE_INTERVAL: Duration = Duration::from_millis(400);

/// Transcribes what was said since the last commit, so the words appear while the user speaks.
/// Local speech only: a remote service would charge for every pass. False when there is nothing
/// to transcribe.
fn transcribe_live(
    speech: &Arc<Speech>,
    manager: &DictationManager,
    id: &str,
    tx: &mpsc::UnboundedSender<Event>,
) -> bool {
    let config = speech.config();
    let Some(route @ Route::Local) = speech.servable(config.dictation_route()) else {
        return false;
    };
    let Some((segment, pcm)) = manager.open_segment(id) else {
        return false;
    };
    let (speech, tx, id) = (speech.clone(), tx.clone(), id.to_owned());
    let language = config.dictation_language.clone();
    tokio::spawn(async move {
        let started = Instant::now();
        let text = speech
            .transcribe(&route, &pcm, STT_SAMPLE_RATE, &language, None, "dictation")
            .await
            .inspect_err(|error| tracing::debug!(%error, "live dictation transcript failed"))
            .ok()
            .map(|t| t.text);
        let _ = tx.send(Event::Live {
            id,
            segment,
            text,
            took: started.elapsed(),
        });
    });
    true
}

async fn run(
    speech: Arc<Speech>,
    mut rx: mpsc::UnboundedReceiver<Event>,
    tx: mpsc::UnboundedSender<Event>,
    emit: mpsc::Sender<Value>,
) {
    let mut manager = DictationManager::new(true, None, None);
    let mut generations: HashMap<String, u64> = HashMap::new();
    let mut next_generation = 0u64;
    // When each stream may have its next live transcript; None while one runs.
    let mut live: HashMap<String, Option<Instant>> = HashMap::new();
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
                        let id = s("dictationId");
                        let out = manager.chunk(&id, n("seq"), &s("audio"), &s("format"));
                        live.retain(|id, at| at.is_none() || manager.is_active(id));
                        if live
                            .get(&id)
                            .is_none_or(|at| at.is_some_and(|t| t <= Instant::now()))
                            && transcribe_live(&speech, &manager, &id, &tx)
                        {
                            live.insert(id, None);
                        }
                        out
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
            Event::Live {
                id,
                segment,
                text,
                took,
            } => {
                // A slow machine gets as much rest as it worked.
                let next = Instant::now() + took.max(LIVE_INTERVAL);
                live.insert(id.clone(), Some(next));
                text.map(|t| manager.on_open_transcript(&id, &segment, t.trim()))
                    .unwrap_or_default()
            }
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
                    let config = speech.config();
                    let Some(route) = speech.servable(config.dictation_route()) else {
                        let _ = tx.send(Event::Transcribed {
                            id,
                            segment: segment_id,
                            result: Err("Dictation STT not configured".into()),
                        });
                        continue;
                    };
                    let tx = tx.clone();
                    let speech = speech.clone();
                    let language = config.dictation_language.clone();
                    tokio::spawn(async move {
                        let prompt = transcription_prompt();
                        let result = speech
                            .transcribe(
                                &route,
                                &pcm,
                                STT_SAMPLE_RATE,
                                &language,
                                Some(prompt.as_str()),
                                "dictation",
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
