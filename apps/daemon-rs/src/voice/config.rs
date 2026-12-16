//! Speech configuration read by the front itself: `$FROGG_HOME/config.json` plus the
//! environment, with the precedence of `speech/speech-config-resolver.ts`,
//! `providers/openai/config.ts` and `providers/local/config.ts`. Model ids for local
//! providers are passed through as written; the speech sidecar validates them and fills
//! its catalog defaults.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::openai::{SttConfig, TtsConfig, DEFAULT_TTS_MODEL, DEFAULT_TTS_VOICE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    OpenAi,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Requested {
    pub provider: ProviderKind,
    pub enabled: bool,
}

/// Local (sherpa) settings for the speech sidecar's worker (`LocalSpeechWorkerConfig`).
#[derive(Debug, Clone, PartialEq)]
pub struct LocalConfig {
    pub models_dir: String,
    pub dictation_stt_model: Option<String>,
    pub voice_stt_model: Option<String>,
    pub voice_tts_model: Option<String>,
    pub voice_tts_speaker_id: Option<i64>,
    pub voice_tts_speed: Option<f64>,
}

impl LocalConfig {
    /// The JSON the sidecar takes as `config`.
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "modelsDir": self.models_dir,
            "dictationSttModel": self.dictation_stt_model,
            "voiceSttModel": self.voice_stt_model,
            "voiceTtsModel": self.voice_tts_model,
            "voiceTtsSpeakerId": self.voice_tts_speaker_id,
            "voiceTtsSpeed": self.voice_tts_speed,
        })
    }
}

#[derive(Debug, Clone)]
pub struct SpeechConfig {
    pub dictation_stt: Requested,
    pub voice_turn_detection: Requested,
    pub voice_stt: Requested,
    pub voice_tts: Requested,
    pub notifications_enabled: bool,
    pub openai_stt: Option<SttConfig>,
    pub openai_tts: Option<TtsConfig>,
    pub local: LocalConfig,
    pub dictation_language: String,
    pub voice_language: String,
}

/// Where an STT or TTS request goes.
#[derive(Debug, Clone)]
pub enum Route<T> {
    OpenAi(T),
    Local,
}

impl SpeechConfig {
    fn route<T: Clone>(&self, req: Requested, openai: &Option<T>) -> Option<Route<T>> {
        if !req.enabled {
            return None;
        }
        match req.provider {
            ProviderKind::OpenAi => openai.clone().map(Route::OpenAi),
            ProviderKind::Local => Some(Route::Local),
        }
    }
    pub fn dictation_route(&self) -> Option<Route<SttConfig>> {
        self.route(self.dictation_stt, &self.openai_stt)
    }
    pub fn voice_stt_route(&self) -> Option<Route<SttConfig>> {
        self.route(self.voice_stt, &self.openai_stt)
    }
    /// Voice-mode TTS.
    pub fn voice_tts_route(&self) -> Option<Route<TtsConfig>> {
        self.route(self.voice_tts, &self.openai_tts)
    }
    /// Spoken alerts use the voice TTS provider, gated by their own switch.
    pub fn alert_tts_route(&self) -> Option<Route<TtsConfig>> {
        if !self.notifications_enabled {
            return None;
        }
        let req = Requested {
            enabled: true,
            ..self.voice_tts
        };
        self.route(req, &self.openai_tts)
    }
    pub fn uses_local(&self) -> bool {
        [
            self.dictation_stt,
            self.voice_turn_detection,
            self.voice_stt,
            self.voice_tts,
        ]
        .iter()
        .any(|r| r.enabled && r.provider == ProviderKind::Local)
    }
}

pub fn config_path(home: &Path) -> PathBuf {
    home.join("config.json")
}

pub fn read_persisted(home: Option<&Path>) -> Value {
    home.map(config_path)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

/// `OptionalBooleanFlagSchema`.
pub(crate) fn flag(v: Option<&Value>) -> Option<bool> {
    match v? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "1" | "true" | "yes" | "y" | "on" => Some(true),
            "0" | "false" | "no" | "n" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn provider_kind(v: Option<&str>) -> ProviderKind {
    match v.map(|s| s.trim().to_lowercase()) {
        Some(s) if s == "openai" => ProviderKind::OpenAi,
        _ => ProviderKind::Local,
    }
}

struct Inputs<'a> {
    env: &'a dyn Fn(&str) -> Option<String>,
    persisted: &'a Value,
}

impl Inputs<'_> {
    fn env(&self, k: &str) -> Option<Value> {
        (self.env)(k).map(Value::String)
    }
    fn p(&self, path: &str) -> Option<Value> {
        self.persisted
            .pointer(path)
            .filter(|v| !v.is_null())
            .cloned()
    }
    /// `firstSpeechDefinedValue` over an env var then a persisted pointer.
    fn first(&self, env: &str, path: &str) -> Option<Value> {
        self.env(env).or_else(|| self.p(path))
    }
    fn str_first(&self, env: &str, path: &str) -> Option<String> {
        self.first(env, path)
            .and_then(|v| v.as_str().map(str::to_owned))
    }
}

/// `firstDefined` of the OpenAI resolver: skips null and blank strings.
fn first_nonblank(values: impl IntoIterator<Item = Option<Value>>) -> Option<Value> {
    values.into_iter().flatten().find(|v| match v {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        _ => true,
    })
}

fn as_trimmed(v: Option<Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.trim().to_owned()).filter(|s| !s.is_empty()),
        other => Some(other.to_string()),
    }
}

fn as_f64(v: Option<Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|f: &f64| f.is_finite())
}

/// Resolves the speech settings. `local_runtime` is whether the local speech runtime
/// (sherpa-onnx) is installed, which decides the voice defaults.
pub fn resolve(
    home: Option<&Path>,
    persisted: &Value,
    env: &dyn Fn(&str) -> Option<String>,
    local_runtime: bool,
) -> SpeechConfig {
    let i = Inputs { env, persisted };
    let umbrella = flag(i.first("FROGG_VOICE", "/features/voice/enabled").as_ref());
    let feature = |fine: Option<bool>| -> bool {
        if umbrella == Some(false) {
            return false;
        }
        fine.or(umbrella).unwrap_or(local_runtime)
    };
    let voice_mode = feature(flag(
        i.first("FROGG_VOICE_MODE_ENABLED", "/features/voiceMode/enabled")
            .as_ref(),
    ));
    let req = |env: &str, path: &str, enabled: bool| Requested {
        provider: provider_kind(i.str_first(env, path).as_deref()),
        enabled,
    };
    let dictation_stt = req(
        "FROGG_DICTATION_STT_PROVIDER",
        "/features/dictation/stt/provider",
        feature(flag(
            i.first("FROGG_DICTATION_ENABLED", "/features/dictation/enabled")
                .as_ref(),
        )),
    );
    let voice_turn_detection = req(
        "FROGG_VOICE_TURN_DETECTION_PROVIDER",
        "/features/voiceMode/turnDetection/provider",
        voice_mode,
    );
    let voice_stt = req(
        "FROGG_VOICE_STT_PROVIDER",
        "/features/voiceMode/stt/provider",
        voice_mode,
    );
    let voice_tts = req(
        "FROGG_VOICE_TTS_PROVIDER",
        "/features/voiceMode/tts/provider",
        voice_mode,
    );
    let notifications_enabled = feature(flag(
        i.first(
            "FROGG_VOICE_NOTIFICATIONS",
            "/features/voice/notifications/enabled",
        )
        .as_ref(),
    ));

    let is_openai = |r: Requested| r.enabled && r.provider == ProviderKind::OpenAi;
    let is_local = |r: Requested| r.enabled && r.provider == ProviderKind::Local;
    let pick_openai = |r: Requested, path: &str| if is_openai(r) { i.p(path) } else { None };

    // OpenAI endpoints.
    let key = |specific: &str, env_specific: &str| {
        as_trimmed(first_nonblank([
            i.p(&format!("/providers/openai/{specific}/apiKey")),
            i.env(env_specific),
            i.p("/providers/openai/apiKey"),
            i.env("OPENAI_API_KEY"),
        ]))
    };
    let base = |specific: &str, env_specific: &str| {
        as_trimmed(first_nonblank([
            i.p(&format!("/providers/openai/{specific}/baseUrl")),
            i.env(env_specific),
            i.p("/providers/openai/baseUrl"),
            i.env("OPENAI_BASE_URL"),
        ]))
    };
    let openai_stt = key("stt", "OPENAI_STT_API_KEY").map(|api_key| SttConfig {
        api_key,
        base_url: base("stt", "OPENAI_STT_BASE_URL"),
        model: as_trimmed(first_nonblank([
            i.env("STT_MODEL"),
            pick_openai(voice_stt, "/features/voiceMode/stt/model"),
            pick_openai(dictation_stt, "/features/dictation/stt/model"),
        ])),
        confidence_threshold: as_f64(first_nonblank([
            i.env("STT_CONFIDENCE_THRESHOLD"),
            i.p("/features/dictation/stt/confidenceThreshold"),
        ])),
    });
    let openai_tts = key("tts", "OPENAI_TTS_API_KEY").map(|api_key| TtsConfig {
        api_key,
        base_url: base("tts", "OPENAI_TTS_BASE_URL"),
        voice: Some(
            as_trimmed(first_nonblank([
                i.env("TTS_VOICE"),
                pick_openai(voice_tts, "/features/voiceMode/tts/voice"),
            ]))
            .map(|v| v.to_lowercase())
            .unwrap_or_else(|| DEFAULT_TTS_VOICE.into()),
        ),
        model: Some(
            as_trimmed(first_nonblank([
                i.env("TTS_MODEL"),
                pick_openai(voice_tts, "/features/voiceMode/tts/model"),
            ]))
            .map(|v| v.to_lowercase())
            .unwrap_or_else(|| DEFAULT_TTS_MODEL.into()),
        ),
        response_format: Some("pcm".into()),
    });

    // Local models.
    let local_model = |env: &str, r: Requested, path: &str| {
        i.env(env)
            .or_else(|| if is_local(r) { i.p(path) } else { None })
            .and_then(|v| v.as_str().map(str::to_owned))
    };
    let models_dir = i
        .str_first("FROGG_LOCAL_MODELS_DIR", "/providers/local/modelsDir")
        .or_else(|| {
            home.map(|h| {
                h.join("models")
                    .join("local-speech")
                    .to_string_lossy()
                    .into_owned()
            })
        })
        .unwrap_or_default();
    let local = LocalConfig {
        models_dir,
        dictation_stt_model: local_model(
            "FROGG_DICTATION_LOCAL_STT_MODEL",
            dictation_stt,
            "/features/dictation/stt/model",
        ),
        voice_stt_model: local_model(
            "FROGG_VOICE_LOCAL_STT_MODEL",
            voice_stt,
            "/features/voiceMode/stt/model",
        ),
        voice_tts_model: local_model(
            "FROGG_VOICE_LOCAL_TTS_MODEL",
            voice_tts,
            "/features/voiceMode/tts/model",
        ),
        voice_tts_speaker_id: as_f64(i.first(
            "FROGG_VOICE_LOCAL_TTS_SPEAKER_ID",
            "/features/voiceMode/tts/speakerId",
        ))
        .map(|f| f as i64),
        voice_tts_speed: as_f64(i.first(
            "FROGG_VOICE_LOCAL_TTS_SPEED",
            "/features/voiceMode/tts/speed",
        )),
    };
    let nonblank = |v: Option<Value>| {
        v.and_then(|v| v.as_str().map(|s| s.trim().to_owned()))
            .filter(|s| !s.is_empty())
    };
    let dictation_language = nonblank(i.env("FROGG_DICTATION_LANGUAGE"))
        .or_else(|| nonblank(i.p("/features/dictation/stt/language")))
        .unwrap_or_else(|| "en".into());
    let voice_language = nonblank(i.env("FROGG_VOICE_LANGUAGE"))
        .or_else(|| nonblank(i.env("FROGG_DICTATION_LANGUAGE")))
        .or_else(|| nonblank(i.p("/features/voiceMode/stt/language")))
        .or_else(|| nonblank(i.p("/features/dictation/stt/language")))
        .unwrap_or_else(|| "en".into());

    SpeechConfig {
        dictation_stt,
        voice_turn_detection,
        voice_stt,
        voice_tts,
        notifications_enabled,
        openai_stt,
        openai_tts,
        local,
        dictation_language,
        voice_language,
    }
}

/// The process environment.
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn defaults_follow_the_local_runtime() {
        let none = env_of(&[]);
        let c = resolve(None, &Value::Null, &none, false);
        assert!(!c.dictation_stt.enabled && !c.voice_stt.enabled && !c.notifications_enabled);
        let c = resolve(None, &Value::Null, &none, true);
        assert!(c.dictation_stt.enabled && c.voice_tts.enabled);
        assert_eq!(c.dictation_stt.provider, ProviderKind::Local);
        assert!(c.openai_stt.is_none());
        let env = env_of(&[("FROGG_VOICE", "0"), ("FROGG_DICTATION_ENABLED", "1")]);
        assert!(
            !resolve(None, &Value::Null, &env, true)
                .dictation_stt
                .enabled
        );
    }

    #[test]
    fn openai_keys_and_options_follow_node_precedence() {
        let persisted = json!({
            "providers": { "openai": { "apiKey": "shared", "tts": { "apiKey": "tts-key" } } },
            "features": {
                "dictation": { "enabled": true, "stt": { "provider": "openai", "model": "whisper-x", "language": "fr" } },
                "voiceMode": { "enabled": true, "tts": { "provider": "openai", "voice": "Nova" } }
            }
        });
        let env = env_of(&[
            ("OPENAI_STT_API_KEY", "  "),
            ("OPENAI_BASE_URL", "http://x/v1"),
        ]);
        let c = resolve(Some(Path::new("/h")), &persisted, &env, false);
        let stt = c.openai_stt.clone().unwrap();
        assert_eq!(stt.api_key, "shared");
        assert_eq!(stt.base_url.as_deref(), Some("http://x/v1"));
        assert_eq!(stt.model.as_deref(), Some("whisper-x"));
        let tts = c.openai_tts.clone().unwrap();
        assert_eq!(tts.api_key, "tts-key");
        assert_eq!(tts.voice.as_deref(), Some("nova"));
        assert_eq!(tts.model.as_deref(), Some("tts-1"));
        assert!(matches!(c.dictation_route(), Some(Route::OpenAi(_))));
        assert!(matches!(c.voice_tts_route(), Some(Route::OpenAi(_))));
        // voiceStt is enabled (voice mode on) but local.
        assert!(matches!(c.voice_stt_route(), Some(Route::Local)));
        assert_eq!(c.dictation_language, "fr");
        assert_eq!(c.voice_language, "fr");
        assert_eq!(c.local.models_dir, "/h/models/local-speech");
        assert_eq!(c.local.dictation_stt_model, None);
    }
}
