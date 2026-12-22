//! The front's speech service: the live speech config (re-read from config.json so
//! settings changes apply without a restart), the local speech sidecar, and one entry
//! point each for STT and TTS that routes to OpenAI over HTTP or to the sidecar.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::watch;

use super::config::{self, Route, SpeechConfig};
use super::models::{self, Unavailable, Use};
use super::openai::{self, SttConfig, TtsConfig};
use super::sidecar::{self, Sidecar};

const RELOAD_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default)]
pub struct Transcript {
    pub text: String,
    pub language: Option<String>,
    pub duration_ms: Option<u64>,
    pub avg_logprob: Option<f64>,
    pub is_low_confidence: Option<bool>,
}

pub struct Speech {
    home: Option<PathBuf>,
    config: watch::Receiver<Arc<SpeechConfig>>,
    sidecar: Option<Arc<Sidecar>>,
    models: watch::Sender<models::State>,
}

static SHARED: OnceLock<Arc<Speech>> = OnceLock::new();

/// The daemon's speech service; the first call (inside the runtime) starts the reloader.
pub fn shared() -> Arc<Speech> {
    SHARED
        .get_or_init(|| {
            let home = crate::daemon_config::resolve_home();
            Speech::start(home, sidecar::shared())
        })
        .clone()
}

fn load(home: Option<&std::path::Path>, local_runtime: bool) -> SpeechConfig {
    let persisted = config::read_persisted(home);
    config::resolve(home, &persisted, &config::process_env, local_runtime)
}

/// Whether the voice defaults hinge on the local runtime (no explicit switch decides).
fn needs_probe(home: Option<&std::path::Path>) -> bool {
    let off = load(home, false);
    let on = load(home, true);
    off.dictation_stt.enabled != on.dictation_stt.enabled
        || off.voice_stt.enabled != on.voice_stt.enabled
        || off.notifications_enabled != on.notifications_enabled
}

impl Speech {
    pub fn start(home: Option<PathBuf>, sidecar: Option<Arc<Sidecar>>) -> Arc<Self> {
        let (tx, rx) = watch::channel(Arc::new(load(home.as_deref(), false)));
        let speech = Arc::new(Self {
            home: home.clone(),
            config: rx,
            sidecar: sidecar.clone(),
            models: watch::channel(models::State::default()).0,
        });
        tokio::spawn(async move {
            let mut local_runtime: Option<bool> = None;
            loop {
                if local_runtime.is_none() {
                    local_runtime = match &sidecar {
                        Some(sc) if needs_probe(home.as_deref()) => Some(sc.probe().await),
                        Some(_) => None,
                        None => Some(false),
                    };
                }
                let next = load(home.as_deref(), local_runtime.unwrap_or(false));
                tx.send_if_modified(|current| {
                    if format!("{:?}", current) == format!("{next:?}") {
                        return false;
                    }
                    *current = Arc::new(next);
                    true
                });
                if tx.is_closed() {
                    return;
                }
                tokio::time::sleep(RELOAD_INTERVAL).await;
            }
        });
        speech
    }

    pub fn home(&self) -> Option<&std::path::Path> {
        self.home.as_deref()
    }

    pub fn config(&self) -> Arc<SpeechConfig> {
        self.config.borrow().clone()
    }

    pub fn sidecar(&self) -> Option<&Arc<Sidecar>> {
        self.sidecar.as_ref()
    }

    /// For the task that keeps the models present (`models::spawn_watch`).
    pub(super) fn model_channels(
        &self,
    ) -> (
        watch::Receiver<Arc<SpeechConfig>>,
        watch::Sender<models::State>,
    ) {
        (self.config.clone(), self.models.clone())
    }

    /// Changes when a voice feature may have become available or stopped being so.
    pub fn models_changed(&self) -> watch::Receiver<models::State> {
        self.models.subscribe()
    }

    /// Why the local models behind `uses` cannot serve yet, if they cannot.
    pub fn models_blocked(&self, uses: &[Use]) -> Option<Unavailable> {
        self.models.borrow().blocked(&self.config(), uses)
    }

    /// A route the front can serve: OpenAI always, local only with a sidecar.
    pub fn servable<T>(&self, route: Option<Route<T>>) -> Option<Route<T>> {
        match route? {
            Route::Local if self.sidecar.is_none() => None,
            r => Some(r),
        }
    }

    /// Transcribes PCM16 mono at `rate`. `model` picks the local model ("dictation" or
    /// "voice"); OpenAI gets a WAV.
    pub async fn transcribe(
        &self,
        route: &Route<SttConfig>,
        pcm: &[u8],
        rate: u32,
        language: &str,
        prompt: Option<&str>,
        model: &str,
    ) -> Result<Transcript, String> {
        match route {
            Route::OpenAi(cfg) => {
                let wav = openai::wav_from_pcm16(pcm, rate);
                let t = openai::transcribe(cfg, &wav, language, prompt).await?;
                Ok(Transcript {
                    text: t.text,
                    language: t.language,
                    duration_ms: Some(t.duration_ms),
                    avg_logprob: t.avg_logprob,
                    is_low_confidence: Some(t.is_low_confidence),
                })
            }
            Route::Local => {
                let sc = self
                    .sidecar
                    .as_ref()
                    .ok_or("Local speech is not available")?;
                let what = if model == "voice" {
                    Use::VoiceStt
                } else {
                    Use::Dictation
                };
                if let Some(why) = self.models_blocked(&[what]) {
                    return Err(why.message);
                }
                let local = self.config().local.to_json();
                let v = sc.transcribe(&local, model, pcm, rate).await?;
                Ok(Transcript {
                    text: v
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    language: v.get("language").and_then(Value::as_str).map(str::to_owned),
                    duration_ms: v.get("duration").and_then(Value::as_u64),
                    avg_logprob: v.get("avgLogprob").and_then(Value::as_f64),
                    is_low_confidence: v.get("isLowConfidence").and_then(Value::as_bool),
                })
            }
        }
    }

    /// Returns `(audio, format)`; OpenAI audio is raw 24 kHz PCM (`pcm`).
    pub async fn synthesize(
        &self,
        route: &Route<TtsConfig>,
        text: &str,
    ) -> Result<(Vec<u8>, String), String> {
        self.synthesize_at(route, text, None).await
    }

    /// `synthesize` with a speaking rate (OpenAI only; the local voice ignores it).
    pub async fn synthesize_at(
        &self,
        route: &Route<TtsConfig>,
        text: &str,
        speed: Option<f64>,
    ) -> Result<(Vec<u8>, String), String> {
        match route {
            Route::OpenAi(cfg) => {
                let audio = openai::synthesize(cfg, text, speed).await?;
                let format = cfg.response_format.clone().unwrap_or_else(|| "pcm".into());
                Ok((audio, format))
            }
            Route::Local => {
                let sc = self
                    .sidecar
                    .as_ref()
                    .ok_or("Local speech is not available")?;
                if let Some(why) = self.models_blocked(&[Use::Tts]) {
                    return Err(why.message);
                }
                sc.synthesize(&self.config().local.to_json(), text).await
            }
        }
    }
}
