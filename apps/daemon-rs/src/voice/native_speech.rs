//! Local speech run in-process through the sherpa-onnx C API (`sherpa_sys`), replacing the
//! Node speech sidecar when the library loads. It mirrors the Node worker
//! (`packages/server/src/server/speech/providers/local/worker-process.ts` and `sherpa/`):
//! the same models, model settings, silence gate, gain, TTS output and Silero VAD state
//! machine. Models load lazily on first use and stay cached per config, as in Node.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::model_check::{self, Model};
use super::resample::{parse_pcm_rate_from_format, pcm16le_peak_abs, Pcm16MonoResampler};
use super::sherpa_sys::{self as sys, Api, Opaque};
use super::sidecar::SessionEvent;

pub const DEFAULT_STT_MODEL: &str = "parakeet-tdt-0.6b-v2-int8";
pub const DEFAULT_TTS_MODEL: &str = "kitten-nano-en-v0_8-fp32";
const STT_SAMPLE_RATE: u32 = 16_000;
const SILENCE_PEAK_THRESHOLD: u32 = 300;

/// `defaultTtsSpeakerId` from the model catalog.
fn default_speaker(model: &str) -> i32 {
    match model {
        "kitten-nano-en-v0_8-fp32" => 5,
        "kokoro-int8-multi-lang-v1_0" => 3,
        _ => 0,
    }
}

/// The sidecar's `normalizeConfig`: a `LocalConfig::to_json` object with defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalSpeech {
    pub models_dir: PathBuf,
    pub dictation_stt: String,
    pub voice_stt: String,
    pub tts: String,
    pub speaker: Option<i32>,
    pub speed: Option<f32>,
}

impl LocalSpeech {
    pub fn from_json(raw: &Value) -> Result<Self, String> {
        let s = |k: &str| {
            raw.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let n = |k: &str| raw.get(k).and_then(Value::as_f64).filter(|v| v.is_finite());
        let models_dir = s("modelsDir").ok_or("Local speech config is missing modelsDir")?;
        Ok(Self {
            models_dir: models_dir.into(),
            dictation_stt: s("dictationSttModel").unwrap_or_else(|| DEFAULT_STT_MODEL.into()),
            voice_stt: s("voiceSttModel").unwrap_or_else(|| DEFAULT_STT_MODEL.into()),
            tts: s("voiceTtsModel").unwrap_or_else(|| DEFAULT_TTS_MODEL.into()),
            speaker: n("voiceTtsSpeakerId").map(|v| v as i32),
            speed: n("voiceTtsSpeed").map(|v| v as f32),
        })
    }

    fn model_dir(&self, model: &str) -> Result<PathBuf, String> {
        let dir =
            super::models::dir_name(model).ok_or_else(|| format!("Unknown local model {model}"))?;
        Ok(self.models_dir.join(dir))
    }
}

fn require(path: &Path, label: &str) -> Result<CString, String> {
    if !path.exists() {
        return Err(format!("Missing {label}: {}", path.display()));
    }
    cstr(&path.to_string_lossy())
}

fn cstr(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| format!("Invalid path {s:?}"))
}

/// `pcm16leToFloat32`: scale, gain, clamp.
pub fn pcm16_to_f32(pcm: &[u8], gain: f32) -> Vec<f32> {
    pcm.chunks_exact(2)
        .map(|b| ((i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0) * gain).clamp(-1.0, 1.0))
        .collect()
}

/// `float32ToPcm16le`.
pub fn f32_to_pcm16(samples: &[f32]) -> Vec<u8> {
    samples
        .iter()
        .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes())
        .collect()
}

/// The STT gain: lift quiet audio towards a 0.6 peak, at most 50x.
pub fn stt_gain(peak: u32) -> f32 {
    let peak = peak as f32 / 32768.0;
    if peak > 0.0 && peak < 0.6 {
        (0.6 / peak).min(50.0)
    } else {
        1.0
    }
}

/// An offline Parakeet (NeMo transducer) recognizer.
struct Recognizer {
    api: Arc<Api>,
    ptr: *const Opaque,
    /// sherpa allows one decode per stream; one at a time keeps CPU use like Node's.
    lock: Mutex<()>,
}

// SAFETY: the recognizer is an immutable native object; decodes are serialised by `lock`.
unsafe impl Send for Recognizer {}
unsafe impl Sync for Recognizer {}

impl Recognizer {
    fn new(api: Arc<Api>, dir: &Path) -> Result<Self, String> {
        let encoder = require(&dir.join("encoder.int8.onnx"), "offline encoder")?;
        let decoder = require(&dir.join("decoder.int8.onnx"), "offline decoder")?;
        let joiner = require(&dir.join("joiner.int8.onnx"), "offline joiner")?;
        let tokens = require(&dir.join("tokens.txt"), "tokens")?;
        let cpu = cstr("cpu")?;
        let model_type = cstr("nemo_transducer")?;
        let greedy = cstr("greedy_search")?;
        // SAFETY: an all-zero config is sherpa's "use defaults"; every field is a
        // pointer, integer or float.
        let mut c: sys::SherpaOnnxOfflineRecognizerConfig = unsafe { std::mem::zeroed() };
        c.feat_config.sample_rate = STT_SAMPLE_RATE as i32;
        c.feat_config.feature_dim = 80;
        c.model_config.transducer.encoder = encoder.as_ptr();
        c.model_config.transducer.decoder = decoder.as_ptr();
        c.model_config.transducer.joiner = joiner.as_ptr();
        c.model_config.tokens = tokens.as_ptr();
        c.model_config.model_type = model_type.as_ptr();
        c.model_config.num_threads = 2;
        c.model_config.provider = cpu.as_ptr();
        c.decoding_method = greedy.as_ptr();
        c.max_active_paths = 4;
        let ptr = api.create_recognizer(&c).map_err(|e| {
            format!(
                "Failed to load the local STT model in {}: {e}",
                dir.display()
            )
        })?;
        tracing::info!(dir = %dir.display(), "native sherpa offline recognizer loaded");
        Ok(Self {
            api,
            ptr,
            lock: Mutex::new(()),
        })
    }

    /// Decodes 16 kHz PCM16 with the gain the Node engine applies.
    fn decode(&self, pcm: &[u8]) -> Result<String, String> {
        if pcm.len() < 2 {
            return Ok(String::new());
        }
        let gain = stt_gain(pcm16le_peak_abs(pcm).unwrap_or(0));
        let samples = pcm16_to_f32(pcm, gain);
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let api = &self.api;
            let stream = (api.SherpaOnnxCreateOfflineStream)(self.ptr);
            if stream.is_null() {
                return Err("Failed to create a sherpa offline stream".into());
            }
            (api.SherpaOnnxAcceptWaveformOffline)(
                stream,
                STT_SAMPLE_RATE as i32,
                samples.as_ptr(),
                samples.len() as i32,
            );
            if let Err(e) = api.decode(self.ptr, stream) {
                (api.SherpaOnnxDestroyOfflineStream)(stream);
                return Err(e);
            }
            let result = (api.SherpaOnnxGetOfflineStreamResult)(stream);
            let text = if result.is_null() || (*result).text.is_null() {
                String::new()
            } else {
                CStr::from_ptr((*result).text)
                    .to_string_lossy()
                    .trim()
                    .to_owned()
            };
            if !result.is_null() {
                (api.SherpaOnnxDestroyOfflineRecognizerResult)(result);
            }
            (api.SherpaOnnxDestroyOfflineStream)(stream);
            Ok(text)
        }
    }

    /// `SherpaOnnxParakeetSTT.transcribeAudio` for raw PCM16 at `format`'s rate.
    fn transcribe(&self, pcm: &[u8], format: &str) -> Result<Value, String> {
        let start = Instant::now();
        if !format.to_ascii_lowercase().contains("audio/pcm") {
            return Err(format!(
                "Unsupported audio format for sherpa Parakeet STT: {format}"
            ));
        }
        let rate =
            parse_pcm_rate_from_format(format, Some(STT_SAMPLE_RATE)).unwrap_or(STT_SAMPLE_RATE);
        if pcm16le_peak_abs(pcm)? < SILENCE_PEAK_THRESHOLD {
            return Ok(json!({
                "text": "",
                "duration": start.elapsed().as_millis() as u64,
                "isLowConfidence": true,
            }));
        }
        let resampled;
        let pcm = if rate != STT_SAMPLE_RATE {
            resampled = Pcm16MonoResampler::new(rate, STT_SAMPLE_RATE).process_chunk(pcm)?;
            &resampled[..]
        } else {
            pcm
        };
        let text = self.decode(pcm)?;
        let mut out = json!({ "text": text, "duration": start.elapsed().as_millis() as u64 });
        if text.is_empty() {
            out["isLowConfidence"] = json!(true);
        }
        Ok(out)
    }
}

impl Drop for Recognizer {
    fn drop(&mut self) {
        unsafe { (self.api.SherpaOnnxDestroyOfflineRecognizer)(self.ptr) }
    }
}

struct Tts {
    api: Arc<Api>,
    ptr: *const Opaque,
    speaker: i32,
    speed: f32,
    lock: Mutex<()>,
}

// SAFETY: generation is serialised by `lock`.
unsafe impl Send for Tts {}
unsafe impl Sync for Tts {}

impl Tts {
    fn new(api: Arc<Api>, cfg: &LocalSpeech) -> Result<Self, String> {
        let preset = cfg.tts.as_str();
        let dir = cfg.model_dir(preset)?;
        let speaker = cfg.speaker.unwrap_or_else(|| default_speaker(preset));
        let file = match preset {
            "piper-ljspeech-medium" => "en_US-ljspeech-medium.onnx",
            "kitten-nano-en-v0_8-fp32" => "model.fp32.onnx",
            "kokoro-int8-multi-lang-v1_0" => "model.int8.onnx",
            _ => "model.onnx",
        };
        let model = require(&dir.join(file), "TTS model")?;
        let tokens = require(&dir.join("tokens.txt"), "TTS tokens")?;
        let data_dir = require(&dir.join("espeak-ng-data"), "TTS espeak-ng dataDir")?;
        let cpu = cstr("cpu")?;
        let mut keep: Vec<CString> = Vec::new();
        // SAFETY: zeroed is sherpa's default for every field.
        let mut c: sys::SherpaOnnxOfflineTtsConfig = unsafe { std::mem::zeroed() };
        c.model.num_threads = 2;
        c.model.provider = cpu.as_ptr();
        c.max_num_sentences = 1;
        if preset == "piper-ljspeech-medium" {
            c.model.vits.model = model.as_ptr();
            c.model.vits.tokens = tokens.as_ptr();
            c.model.vits.data_dir = data_dir.as_ptr();
            c.model.vits.length_scale = 1.0;
        } else {
            let voices = require(&dir.join("voices.bin"), "TTS voices")?;
            if preset == "kitten-nano-en-v0_8-fp32" {
                c.model.kitten.model = model.as_ptr();
                c.model.kitten.voices = voices.as_ptr();
                c.model.kitten.tokens = tokens.as_ptr();
                c.model.kitten.data_dir = data_dir.as_ptr();
                c.model.kitten.length_scale = 1.0;
            } else {
                c.model.kokoro.model = model.as_ptr();
                c.model.kokoro.voices = voices.as_ptr();
                c.model.kokoro.tokens = tokens.as_ptr();
                c.model.kokoro.data_dir = data_dir.as_ptr();
                c.model.kokoro.length_scale = 1.0;
                if preset == "kokoro-int8-multi-lang-v1_0" {
                    let british = (20..=27).contains(&speaker);
                    let lexicon = require(
                        &dir.join(if british {
                            "lexicon-gb-en.txt"
                        } else {
                            "lexicon-us-en.txt"
                        }),
                        "TTS pronunciation lexicon",
                    )?;
                    let lang = cstr(if british { "en-gb" } else { "en-us" })?;
                    c.model.kokoro.lexicon = lexicon.as_ptr();
                    c.model.kokoro.lang = lang.as_ptr();
                    keep.push(lexicon);
                    keep.push(lang);
                }
            }
            keep.push(voices);
        }
        let ptr = api.create_tts(&c);
        drop(keep);
        let ptr = ptr.map_err(|e| {
            format!(
                "Failed to load the local TTS model in {}: {e}",
                dir.display()
            )
        })?;
        tracing::info!(preset, dir = %dir.display(), "native sherpa TTS loaded");
        Ok(Self {
            api,
            ptr,
            speaker,
            speed: cfg.speed.unwrap_or(1.0),
            lock: Mutex::new(()),
        })
    }

    /// Returns PCM16 and `pcm;rate=<n>`, as `SherpaOnnxTTS.synthesizeSpeech`.
    fn synthesize(&self, text: &str) -> Result<(Vec<u8>, String), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("Cannot synthesize empty text".into());
        }
        let c = cstr(text)?;
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let api = &self.api;
            let audio = api.generate(self.ptr, &c, self.speaker, self.speed)?;
            if (*audio).samples.is_null() {
                (api.SherpaOnnxDestroyOfflineTtsGeneratedAudio)(audio);
                return Err("Unexpected sherpa TTS output: missing Float32 samples".into());
            }
            let samples = std::slice::from_raw_parts((*audio).samples, (*audio).n.max(0) as usize);
            let pcm = f32_to_pcm16(samples);
            let rate = if (*audio).sample_rate > 0 {
                (*audio).sample_rate
            } else {
                (api.SherpaOnnxOfflineTtsSampleRate)(self.ptr)
            };
            (api.SherpaOnnxDestroyOfflineTtsGeneratedAudio)(audio);
            Ok((pcm, format!("pcm;rate={rate}")))
        }
    }
}

impl Drop for Tts {
    fn drop(&mut self) {
        unsafe { (self.api.SherpaOnnxDestroyOfflineTts)(self.ptr) }
    }
}

/// What `VadMachine::step` decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadEdge {
    Started,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    Confirming(f64),
    Speaking,
    Ending(f64),
}

/// `SherpaSileroVadSession`'s boundary state machine over Silero's per-window detection.
#[derive(Debug, Clone)]
pub struct VadMachine {
    phase: Phase,
    now_ms: f64,
    ms_per_window: f64,
    confirm_ms: f64,
    silence_ms: f64,
}

/// How long speech must last to count, and the silence that ends it (`endpointing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpointing {
    pub confirm_ms: u64,
    pub silence_ms: u64,
}

impl Default for Endpointing {
    fn default() -> Self {
        Self {
            confirm_ms: 800,
            silence_ms: 1000,
        }
    }
}

impl VadMachine {
    pub fn new(sample_rate: u32, window: usize, endpointing: Endpointing) -> Self {
        Self {
            phase: Phase::Idle,
            now_ms: 0.0,
            ms_per_window: window as f64 / sample_rate as f64 * 1000.0,
            confirm_ms: endpointing.confirm_ms as f64,
            silence_ms: endpointing.silence_ms as f64,
        }
    }

    /// Advances one window; `detected` is Silero's verdict after it.
    pub fn step(&mut self, detected: bool) -> Option<VadEdge> {
        self.now_ms += self.ms_per_window;
        self.decide(detected)
    }

    fn decide(&mut self, detected: bool) -> Option<VadEdge> {
        let now = self.now_ms;
        match self.phase {
            Phase::Idle if detected => self.phase = Phase::Confirming(now),
            Phase::Confirming(_) if !detected => self.phase = Phase::Idle,
            Phase::Confirming(at) if now - at >= self.confirm_ms => {
                self.phase = Phase::Speaking;
                return Some(VadEdge::Started);
            }
            Phase::Speaking if !detected => self.phase = Phase::Ending(now),
            Phase::Ending(_) if detected => self.phase = Phase::Speaking,
            Phase::Ending(at) if now - at >= self.silence_ms => {
                self.phase = Phase::Idle;
                return Some(VadEdge::Stopped);
            }
            _ => {}
        }
        None
    }

    /// `flush()`: one more decision without advancing time, then end any open speech.
    pub fn flush(&mut self, detected: bool) -> Vec<VadEdge> {
        let mut out: Vec<_> = self.decide(detected).into_iter().collect();
        match self.phase {
            Phase::Speaking | Phase::Ending(_) => {
                self.phase = Phase::Idle;
                out.push(VadEdge::Stopped);
            }
            Phase::Confirming(_) => self.phase = Phase::Idle,
            Phase::Idle => {}
        }
        out
    }

    pub fn reset(&mut self) {
        self.phase = Phase::Idle;
    }
}

const VAD_RATE: u32 = 16_000;
const VAD_WINDOW: usize = 512;

struct Vad {
    api: Arc<Api>,
    ptr: *const Opaque,
    buffer: Vec<f32>,
    machine: VadMachine,
    events: mpsc::UnboundedSender<SessionEvent>,
}

// SAFETY: each session is used behind its own Mutex.
unsafe impl Send for Vad {}

impl Vad {
    fn new(
        api: Arc<Api>,
        model: &Path,
        endpointing: Endpointing,
        events: mpsc::UnboundedSender<SessionEvent>,
    ) -> Result<Self, String> {
        let model = require(model, "Silero VAD model")?;
        let cpu = cstr("cpu")?;
        // SAFETY: zeroed is sherpa's default for every field.
        let mut c: sys::SherpaOnnxVadModelConfig = unsafe { std::mem::zeroed() };
        c.silero_vad.model = model.as_ptr();
        c.silero_vad.threshold = 0.5;
        c.silero_vad.min_silence_duration = 0.2;
        c.silero_vad.min_speech_duration = 0.1;
        c.silero_vad.window_size = VAD_WINDOW as i32;
        c.sample_rate = VAD_RATE as i32;
        c.num_threads = 1;
        c.provider = cpu.as_ptr();
        let ptr = api.create_vad(&c, 60.0)?;
        Ok(Self {
            api,
            ptr,
            buffer: Vec::new(),
            machine: VadMachine::new(VAD_RATE, VAD_WINDOW, endpointing),
            events,
        })
    }

    fn emit(&self, edge: VadEdge) {
        let _ = self.events.send(match edge {
            VadEdge::Started => SessionEvent::SpeechStarted,
            VadEdge::Stopped => SessionEvent::SpeechStopped,
        });
    }

    fn detected(&self) -> bool {
        unsafe { (self.api.SherpaOnnxVoiceActivityDetectorDetected)(self.ptr) != 0 }
    }

    /// Drops the detector's finished segments; only `detected()` matters here.
    fn drain(&self) {
        unsafe {
            while (self.api.SherpaOnnxVoiceActivityDetectorEmpty)(self.ptr) == 0 {
                (self.api.SherpaOnnxVoiceActivityDetectorPop)(self.ptr);
            }
        }
    }

    fn append(&mut self, pcm: &[u8]) {
        if pcm.len() % 2 != 0 {
            let _ = self.events.send(SessionEvent::Error(format!(
                "PCM16 chunk byteLength must be even, got {}",
                pcm.len()
            )));
            return;
        }
        self.buffer.extend(pcm16_to_f32(pcm, 1.0));
        // Like Node: process while strictly more than one window is buffered.
        let mut offset = 0;
        while self.buffer.len() - offset > VAD_WINDOW {
            let window = &self.buffer[offset..offset + VAD_WINDOW];
            let accepted = unsafe { self.api.vad_accept(self.ptr, window) };
            offset += VAD_WINDOW;
            if let Err(e) = accepted {
                let _ = self.events.send(SessionEvent::Error(e));
                break;
            }
            if let Some(edge) = self.machine.step(self.detected()) {
                self.emit(edge);
            }
        }
        self.buffer.drain(..offset);
        self.drain();
    }

    fn flush(&mut self) {
        if let Err(e) = unsafe { self.api.vad_flush(self.ptr) } {
            let _ = self.events.send(SessionEvent::Error(e));
            return;
        }
        for edge in self.machine.flush(self.detected()) {
            self.emit(edge);
        }
        self.drain();
    }

    fn reset(&mut self) {
        unsafe { (self.api.SherpaOnnxVoiceActivityDetectorReset)(self.ptr) };
        self.buffer.clear();
        self.machine.reset();
    }
}

impl Drop for Vad {
    fn drop(&mut self) {
        unsafe { (self.api.SherpaOnnxDestroyVoiceActivityDetector)(self.ptr) }
    }
}

/// `ensureSileroVadModel`: `<modelsDir>/silero-vad/silero_vad.onnx`, copied from the
/// bundled asset on first use.
pub fn ensure_vad_model(models_dir: &Path, bundled: Option<&Path>) -> Result<PathBuf, String> {
    let dest = models_dir.join("silero-vad").join("silero_vad.onnx");
    if super::models::is_whole_file(&dest) {
        return Ok(dest);
    }
    let src = bundled
        .filter(|p| p.is_file())
        .ok_or_else(|| format!("Missing Silero VAD model: {}", dest.display()))?;
    std::fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::copy(src, &dest).map_err(|e| e.to_string())?;
    tracing::info!(dest = %dest.display(), "copied Silero VAD model to models directory");
    Ok(dest)
}

/// What a [`model_check`] child does: loads the library and one model, and drops them.
pub fn load_model(runtime_dir: &Path, model: Model) -> Result<(), String> {
    let api = Arc::new(Api::load(runtime_dir)?);
    match model {
        Model::Stt(dir) => Recognizer::new(api, &dir).map(drop),
        Model::Tts(cfg) => Tts::new(api, &cfg).map(drop),
        Model::Vad(file) => Vad::new(
            api,
            &file,
            Endpointing::default(),
            mpsc::unbounded_channel().0,
        )
        .map(drop),
    }
}

/// The in-process local speech engine.
pub struct NativeSpeech {
    api: Arc<Api>,
    runtime_dir: PathBuf,
    bundled_vad: Option<PathBuf>,
    /// The VAD is made anew for every session; its file is checked for the first.
    vad_checked: AtomicBool,
    stt: Mutex<HashMap<String, Arc<Recognizer>>>,
    tts: Mutex<HashMap<String, Arc<Tts>>>,
    sessions: Mutex<HashMap<String, Arc<Mutex<Vad>>>>,
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("Local speech task failed: {e}"))?
}

impl NativeSpeech {
    /// Loads the C API from the npm package directory. `bundled_vad` is the shipped
    /// `silero_vad.onnx`, copied into the models directory on first VAD use.
    pub fn load(runtime_dir: &Path, bundled_vad: Option<PathBuf>) -> Result<Arc<Self>, String> {
        let api = Api::load(runtime_dir)?;
        tracing::info!(version = %api.version(), dir = %runtime_dir.display(), "native sherpa-onnx loaded");
        Ok(Arc::new(Self {
            api: Arc::new(api),
            runtime_dir: runtime_dir.to_owned(),
            bundled_vad,
            vad_checked: AtomicBool::new(false),
            stt: Mutex::default(),
            tts: Mutex::default(),
            sessions: Mutex::default(),
        }))
    }

    fn recognizer(&self, cfg: &LocalSpeech, model: &str) -> Result<Arc<Recognizer>, String> {
        let id = if model == "voice" {
            &cfg.voice_stt
        } else {
            &cfg.dictation_stt
        };
        let key = format!("{}:{id}", cfg.models_dir.display());
        let mut map = self.stt.lock().unwrap();
        if let Some(r) = map.get(&key) {
            return Ok(r.clone());
        }
        let dir = cfg.model_dir(id)?;
        model_check::check(&self.runtime_dir, Model::Stt(dir.clone())).map_err(|e| {
            format!(
                "Failed to load the local STT model in {}: {e}",
                dir.display()
            )
        })?;
        let r = Arc::new(Recognizer::new(self.api.clone(), &dir)?);
        map.insert(key, r.clone());
        Ok(r)
    }

    fn tts(&self, cfg: &LocalSpeech) -> Result<Arc<Tts>, String> {
        let key = format!(
            "{}:{}:{:?}:{:?}",
            cfg.models_dir.display(),
            cfg.tts,
            cfg.speaker,
            cfg.speed
        );
        let mut map = self.tts.lock().unwrap();
        if let Some(t) = map.get(&key) {
            return Ok(t.clone());
        }
        let dir = cfg.model_dir(&cfg.tts)?;
        model_check::check(&self.runtime_dir, Model::Tts(cfg.clone())).map_err(|e| {
            format!(
                "Failed to load the local TTS model in {}: {e}",
                dir.display()
            )
        })?;
        let t = Arc::new(Tts::new(self.api.clone(), cfg)?);
        map.insert(key, t.clone());
        Ok(t)
    }

    pub async fn transcribe(
        self: &Arc<Self>,
        config: &Value,
        model: &str,
        pcm: &[u8],
        rate: u32,
    ) -> Result<Value, String> {
        let cfg = LocalSpeech::from_json(config)?;
        let (me, model, pcm) = (self.clone(), model.to_owned(), pcm.to_vec());
        blocking(move || {
            me.recognizer(&cfg, &model)?
                .transcribe(&pcm, &format!("audio/pcm;rate={rate}"))
        })
        .await
    }

    pub async fn synthesize(
        self: &Arc<Self>,
        config: &Value,
        text: &str,
    ) -> Result<(Vec<u8>, String), String> {
        let cfg = LocalSpeech::from_json(config)?;
        let (me, text) = (self.clone(), text.to_owned());
        blocking(move || me.tts(&cfg)?.synthesize(&text)).await
    }

    /// Opens a VAD session. (Streaming STT sessions are not used by the Rust front.)
    pub async fn open_session(
        self: &Arc<Self>,
        config: &Value,
        kind: &str,
        endpointing: Option<Endpointing>,
    ) -> Result<(String, u32, mpsc::UnboundedReceiver<SessionEvent>), String> {
        if kind != "vad" {
            return Err(format!("Unsupported native speech session kind {kind}"));
        }
        let cfg = LocalSpeech::from_json(config)?;
        let (tx, rx) = mpsc::unbounded_channel();
        let me = self.clone();
        let vad = blocking(move || {
            let model = ensure_vad_model(&cfg.models_dir, me.bundled_vad.as_deref())?;
            if !me.vad_checked.load(Relaxed) {
                model_check::check(&me.runtime_dir, Model::Vad(model.clone()))
                    .map_err(|e| format!("Failed to load {}: {e}", model.display()))?;
                me.vad_checked.store(true, Relaxed);
            }
            Vad::new(me.api.clone(), &model, endpointing.unwrap_or_default(), tx)
        })
        .await?;
        let id = uuid::Uuid::new_v4().to_string();
        self.sessions
            .lock()
            .unwrap()
            .insert(id.clone(), Arc::new(Mutex::new(vad)));
        Ok((id, VAD_RATE, rx))
    }

    pub fn has_session(&self, id: &str) -> bool {
        self.sessions.lock().unwrap().contains_key(id)
    }

    fn session(&self, id: &str) -> Result<Arc<Mutex<Vad>>, String> {
        self.sessions
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Unknown speech session {id}"))
    }

    pub async fn append(&self, id: &str, pcm: &[u8]) -> Result<(), String> {
        let session = self.session(id)?;
        let pcm = pcm.to_vec();
        blocking(move || {
            session.lock().unwrap().append(&pcm);
            Ok(())
        })
        .await
    }

    pub fn flush(&self, id: &str) -> Result<(), String> {
        self.session(id)?.lock().unwrap().flush();
        Ok(())
    }

    pub fn reset(&self, id: &str) -> Result<(), String> {
        self.session(id)?.lock().unwrap().reset();
        Ok(())
    }

    pub fn close_session(&self, id: &str) {
        self.sessions.lock().unwrap().remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_config_like_the_sidecar() {
        assert!(LocalSpeech::from_json(&json!({})).is_err());
        let c = LocalSpeech::from_json(&json!({
            "modelsDir": " /m ", "voiceSttModel": "", "voiceTtsSpeakerId": 7, "voiceTtsSpeed": null
        }))
        .unwrap();
        assert_eq!(c.models_dir, PathBuf::from("/m"));
        assert_eq!(c.voice_stt, DEFAULT_STT_MODEL);
        assert_eq!(c.tts, DEFAULT_TTS_MODEL);
        assert_eq!(c.speaker, Some(7));
        assert_eq!(c.speed, None);
        assert_eq!(
            c.model_dir("piper-ljspeech-medium").unwrap(),
            PathBuf::from("/m/vits-piper-en_US-ljspeech-medium")
        );
        assert!(c.model_dir("nope").is_err());
    }

    #[test]
    fn converts_audio_like_node() {
        let pcm = [0x00, 0x40, 0x00, 0xc0, 0xff, 0x7f];
        assert_eq!(pcm16_to_f32(&pcm, 1.0), vec![0.5, -0.5, 32767.0 / 32768.0]);
        assert_eq!(pcm16_to_f32(&pcm, 4.0), vec![1.0, -1.0, 1.0]);
        assert_eq!(
            f32_to_pcm16(&[1.5, -1.0, 0.0]),
            vec![0xff, 0x7f, 0x01, 0x80, 0, 0]
        );
        assert_eq!(stt_gain(0), 1.0);
        assert_eq!(stt_gain(32767), 1.0);
        assert_eq!(stt_gain(100), 50.0);
        assert!((stt_gain(8192) - 2.4).abs() < 1e-4);
    }

    #[test]
    fn vad_machine_confirms_then_ends_speech() {
        // 512 samples at 16 kHz = 32 ms per window.
        let mut m = VadMachine::new(16_000, 512, Endpointing::default());
        let mut edges = Vec::new();
        // A blip shorter than 800 ms is ignored.
        for _ in 0..10 {
            edges.extend(m.step(true));
        }
        edges.extend(m.step(false));
        assert!(edges.is_empty());
        // 26 windows (832 ms) confirm speech.
        for _ in 0..27 {
            edges.extend(m.step(true));
        }
        assert_eq!(edges, vec![VadEdge::Started]);
        // Short pauses do not end it; 1 s of silence does.
        for _ in 0..5 {
            edges.extend(m.step(false));
        }
        edges.extend(m.step(true));
        for _ in 0..33 {
            edges.extend(m.step(false));
        }
        assert_eq!(edges, vec![VadEdge::Started, VadEdge::Stopped]);
        // Flush ends open speech and drops unconfirmed speech.
        for _ in 0..27 {
            m.step(true);
        }
        assert_eq!(m.flush(true), vec![VadEdge::Stopped]);
        m.step(true);
        assert!(m.flush(true).is_empty());
    }

    /// The Companion's settings: a short onset, and a pause of its own length.
    #[test]
    fn vad_machine_follows_the_endpointing() {
        let endpointing = Endpointing {
            confirm_ms: 120,
            silence_ms: 3000,
        };
        let mut m = VadMachine::new(16_000, 512, endpointing);
        let onset = (1..).find(|_| m.step(true).is_some()).unwrap();
        assert_eq!(onset, 5, "the first window plus 128 ms");
        let pause = (1..).find(|_| m.step(false).is_some()).unwrap();
        assert_eq!(pause, 95, "3 s of silence, not 1");
    }

    #[test]
    fn copies_the_bundled_vad_model_once() {
        let root = std::env::temp_dir().join(format!("frogg-vad-{}", uuid::Uuid::new_v4()));
        let bundled = root.join("bundled.onnx");
        std::fs::create_dir_all(&root).unwrap();
        assert!(ensure_vad_model(&root.join("models"), Some(&bundled)).is_err());
        std::fs::write(&bundled, b"onnx").unwrap();
        let dest = ensure_vad_model(&root.join("models"), Some(&bundled)).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"onnx");
        std::fs::remove_file(&bundled).unwrap();
        assert_eq!(ensure_vad_model(&root.join("models"), None).unwrap(), dest);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Runs against the real library and models when present (this dev box has them):
    /// `FROGG_TEST_SHERPA_DIR` (npm package dir) and `FROGG_TEST_SPEECH_MODELS`.
    #[tokio::test]
    async fn real_library_round_trip_when_available() {
        let (Some(dir), Some(models)) = (
            std::env::var_os("FROGG_TEST_SHERPA_DIR"),
            std::env::var_os("FROGG_TEST_SPEECH_MODELS"),
        ) else {
            return;
        };
        let models = PathBuf::from(models);
        let bundled = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
            "../../packages/server/src/server/speech/providers/local/sherpa/assets/silero_vad.onnx",
        );
        let native = NativeSpeech::load(Path::new(&dir), Some(bundled)).unwrap();
        let config = json!({ "modelsDir": models });
        let (pcm, format) = native
            .synthesize(&config, "Hello from the native speech engine.")
            .await
            .unwrap();
        let rate: u32 = format.strip_prefix("pcm;rate=").unwrap().parse().unwrap();
        assert!(pcm.len() > rate as usize, "at least half a second of audio");
        let t = native
            .transcribe(&config, "dictation", &pcm, rate)
            .await
            .unwrap();
        let text = t["text"].as_str().unwrap().to_lowercase();
        assert!(text.contains("native speech"), "transcript was {text:?}");
        let silent = native
            .transcribe(&config, "dictation", &vec![0; 3200], 16_000)
            .await
            .unwrap();
        assert_eq!(silent["text"], "");

        let (id, rate16, mut events) = native.open_session(&config, "vad", None).await.unwrap();
        assert_eq!(rate16, 16_000);
        let speech = Pcm16MonoResampler::new(rate, 16_000)
            .process_chunk(&pcm)
            .unwrap();
        native.append(&id, &speech).await.unwrap();
        native.append(&id, &vec![0; 16_000 * 2 * 2]).await.unwrap();
        assert!(matches!(events.try_recv(), Ok(SessionEvent::SpeechStarted)));
        assert!(matches!(events.try_recv(), Ok(SessionEvent::SpeechStopped)));
        native.close_session(&id);
        assert!(!native.has_session(&id));
    }

    /// A truncated model makes onnxruntime throw C++ exceptions; the guard turns them
    /// into errors instead of aborting the daemon. Needs `FROGG_TEST_SHERPA_DIR`.
    #[tokio::test]
    async fn corrupt_model_is_an_error_not_an_abort() {
        let Some(dir) = std::env::var_os("FROGG_TEST_SHERPA_DIR") else {
            return;
        };
        let root = std::env::temp_dir().join(format!("frogg-badmodel-{}", uuid::Uuid::new_v4()));
        let stt = root.join("sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8");
        std::fs::create_dir_all(&stt).unwrap();
        for f in ["encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx"] {
            std::fs::write(stt.join(f), b"not a model").unwrap();
        }
        std::fs::write(stt.join("tokens.txt"), "a 0\n").unwrap();
        let native = NativeSpeech::load(Path::new(&dir), None).unwrap();
        let config = json!({ "modelsDir": root });
        let err = native
            .transcribe(&config, "dictation", &[0x00, 0x40].repeat(1600), 16_000)
            .await
            .unwrap_err();
        assert!(err.contains("Failed to load the local STT model"), "{err}");
        // A model that was never downloaded is an error too.
        let err = native.synthesize(&config, "hi").await.unwrap_err();
        assert!(err.contains("Failed to load the local TTS model"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }
}
