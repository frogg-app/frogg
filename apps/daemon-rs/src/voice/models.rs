//! The local speech models: the catalog, the background download of the ones the settings
//! need, and what is missing meanwhile. Port of `speech-runtime.ts` (readiness and the
//! background download) and `providers/local/sherpa/{model-catalog,model-downloader}.ts`.
//!
//! A model directory appears only once complete: the archive downloads to a partial file,
//! is unpacked and checked beside the models, and is then renamed into place.
//!
//! Differences from Node: a feature waits only for the models it uses, a settings change
//! retries a failed download, and spoken alerts get their voice with voice mode off.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use tokio::sync::watch;

use super::config::{ProviderKind, Requested, Route, SpeechConfig};
use super::native_speech::{DEFAULT_STT_MODEL, DEFAULT_TTS_MODEL};
use super::service::Speech;

const RELEASES: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download";
const MONITOR_INTERVAL: Duration = Duration::from_secs(3);
/// Longest silence from the server before a download counts as failed.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REDIRECTS: usize = 10;
/// A partial download this old belongs to no running daemon.
const STALE_PARTIAL: Duration = Duration::from_secs(24 * 3600);

struct Spec {
    id: &'static str,
    /// Under [`RELEASES`]; the model id and the archive's directory can differ.
    archive: &'static str,
    dir: &'static str,
    required: &'static [&'static str],
}

const PARAKEET_FILES: &[&str] = &[
    "encoder.int8.onnx",
    "decoder.int8.onnx",
    "joiner.int8.onnx",
    "tokens.txt",
];

/// `SHERPA_ONNX_MODEL_CATALOG`.
const CATALOG: &[Spec] = &[
    Spec {
        id: "parakeet-tdt-0.6b-v2-int8",
        archive: "asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8.tar.bz2",
        dir: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8",
        required: PARAKEET_FILES,
    },
    Spec {
        id: "parakeet-tdt-0.6b-v3-int8",
        archive: "asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
        dir: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
        required: PARAKEET_FILES,
    },
    Spec {
        id: "kitten-nano-en-v0_8-fp32",
        archive: "tts-models/kitten-nano-en-v0_8-fp32.tar.bz2",
        dir: "kitten-nano-en-v0_8-fp32",
        required: &[
            "model.fp32.onnx",
            "voices.bin",
            "tokens.txt",
            "espeak-ng-data",
            "LICENSE",
        ],
    },
    Spec {
        id: "kokoro-int8-multi-lang-v1_0",
        archive: "tts-models/kokoro-int8-multi-lang-v1_0.tar.bz2",
        dir: "kokoro-int8-multi-lang-v1_0",
        required: &[
            "model.int8.onnx",
            "voices.bin",
            "tokens.txt",
            "espeak-ng-data",
            "lexicon-us-en.txt",
            "lexicon-gb-en.txt",
            "LICENSE",
        ],
    },
    Spec {
        id: "piper-ljspeech-medium",
        archive: "tts-models/vits-piper-en_US-ljspeech-medium.tar.bz2",
        dir: "vits-piper-en_US-ljspeech-medium",
        required: &["en_US-ljspeech-medium.onnx", "tokens.txt", "espeak-ng-data"],
    },
    Spec {
        id: "kokoro-en-v0_19",
        archive: "tts-models/kokoro-en-v0_19.tar.bz2",
        dir: "kokoro-en-v0_19",
        required: &["model.onnx", "voices.bin", "tokens.txt", "espeak-ng-data"],
    },
];

fn spec(id: &str) -> Option<&'static Spec> {
    CATALOG.iter().find(|s| s.id == id)
}

/// `extractedDir`.
pub fn dir_name(id: &str) -> Option<&'static str> {
    spec(id).map(|s| s.dir)
}

/// What a feature needs a local model for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    Dictation,
    VoiceStt,
    Tts,
}

/// The local model behind `what`, when the settings send it to local speech.
fn model_for(c: &SpeechConfig, what: Use) -> Option<String> {
    let on = |r: Requested| r.enabled && r.provider == ProviderKind::Local;
    let (used, model, default) = match what {
        Use::Dictation => (
            on(c.dictation_stt),
            &c.local.dictation_stt_model,
            DEFAULT_STT_MODEL,
        ),
        Use::VoiceStt => (on(c.voice_stt), &c.local.voice_stt_model, DEFAULT_STT_MODEL),
        // Spoken alerts use the voice's TTS under their own switch.
        Use::Tts => (
            on(c.voice_tts) || matches!(c.alert_tts_route(), Some(Route::Local)),
            &c.local.voice_tts_model,
            DEFAULT_TTS_MODEL,
        ),
    };
    let model = model.as_deref().map(str::trim).filter(|m| !m.is_empty());
    used.then(|| model.unwrap_or(default).to_owned())
}

/// `computeRequiredLocalModelIds`.
fn required(c: &SpeechConfig) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for what in [Use::Dictation, Use::VoiceStt, Use::Tts] {
        ids.extend(model_for(c, what).filter(|id| !ids.contains(id)));
    }
    ids
}

/// A file that is not empty and, for an `.onnx` model, not cut off: an interrupted unpack leaves a
/// plausible file behind. Models are protobuf, where a field states its length, so this reads a
/// few bytes at any size. What is not protobuf at all passes; loading it is the real test.
pub fn is_whole_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    let onnx = path.extension().is_some_and(|e| e == "onnx");
    meta.is_file() && meta.len() > 0 && !(onnx && cut_off(path, meta.len()).unwrap_or(false))
}

fn cut_off(path: &Path, size: u64) -> std::io::Result<bool> {
    fn varint(file: &mut impl Read) -> std::io::Result<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let mut byte = [0];
            file.read_exact(&mut byte)?;
            value |= u64::from(byte[0] & 0x7f) << shift;
            if byte[0] < 0x80 {
                break;
            }
        }
        Ok(value)
    }
    let mut file = std::io::BufReader::with_capacity(64, std::fs::File::open(path)?);
    while file.stream_position()? < size {
        // The low bits of a field's tag say how long it is.
        let skip = match varint(&mut file)? & 7 {
            0 => varint(&mut file).map(|_| 0)?,
            1 => 8,
            2 => varint(&mut file)?,
            5 => 4,
            _ => return Ok(false),
        };
        let end = file.stream_position()?.saturating_add(skip);
        if end > size {
            return Ok(true);
        }
        file.seek(SeekFrom::Start(end))?;
    }
    Ok(false)
}

/// `hasRequiredFiles`: directories, and [whole](is_whole_file) files.
fn complete(dir: &Path, spec: &Spec) -> bool {
    spec.required.iter().all(|file| {
        let path = dir.join(file);
        path.is_dir() || is_whole_file(&path)
    })
}

/// `findMissingRequiredLocalModels`; an id outside the catalog is missing.
fn missing(models_dir: &Path, ids: &[String]) -> Vec<String> {
    ids.iter()
        .filter(|id| !spec(id).is_some_and(|s| complete(&models_dir.join(s.dir), s)))
        .cloned()
        .collect()
}

/// What the last look at the models found. The default blocks nothing: with a Node worker
/// or no local speech, nobody looks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    missing: Vec<String>,
    downloading: bool,
    error: Option<String>,
}

/// Why a voice feature cannot run (`SpeechReadinessState`).
#[derive(Debug, Clone, PartialEq)]
pub struct Unavailable {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
    pub missing: Vec<String>,
}

impl State {
    /// `buildVoiceFeatureReadiness`, for the models `uses` need.
    pub fn blocked(&self, c: &SpeechConfig, uses: &[Use]) -> Option<Unavailable> {
        let mut missing: Vec<String> = Vec::new();
        for id in uses.iter().filter_map(|u| model_for(c, *u)) {
            if self.missing.contains(&id) && !missing.contains(&id) {
                missing.push(id);
            }
        }
        if missing.is_empty() {
            return None;
        }
        let names = missing.join(", ");
        let (code, message, retryable) = if self.downloading {
            (
                "model_download_in_progress",
                format!("Voice features are unavailable while models download in the background ({names})."),
                true,
            )
        } else if let Some(error) = &self.error {
            (
                "model_download_failed",
                format!("Voice features are unavailable: model download failed ({error})."),
                false,
            )
        } else {
            (
                "models_missing",
                format!("Voice features are unavailable: missing local models ({names})."),
                true,
            )
        };
        Some(Unavailable {
            code,
            message,
            retryable,
            missing,
        })
    }
}

/// Removes its path when dropped, so a failed or abandoned step leaves nothing behind.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = std::fs::remove_dir_all(&self.0);
        } else {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// Streams `url` into `out`, following redirects. An HTTPS download stays on HTTPS.
async fn download(url: &str, out: &Path) -> Result<(), String> {
    let fail = |why: String| format!("Failed to download {url}: {why}");
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = hyper_rustls::HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(provider)
        .map_err(|e| e.to_string())?;
    let tls = if url.starts_with("https:") {
        tls.https_only()
    } else {
        tls.https_or_http()
    };
    let client: Client<_, Empty<Bytes>> =
        Client::builder(TokioExecutor::new()).build(tls.enable_http1().build());

    let mut at = url.to_owned();
    let mut redirects = 0;
    let mut body = loop {
        let req = hyper::Request::get(&at)
            .body(Empty::new())
            .map_err(|e| fail(e.to_string()))?;
        let res = tokio::time::timeout(STALL_TIMEOUT, client.request(req))
            .await
            .map_err(|_| fail("the server did not answer".into()))?
            .map_err(|_| fail("fetch failed".into()))?;
        let status = res.status();
        if status.is_success() {
            break res.into_body();
        }
        let location = res
            .headers()
            .get(hyper::header::LOCATION)
            .and_then(|l| l.to_str().ok())
            .filter(|_| status.is_redirection() && redirects < MAX_REDIRECTS);
        let Some(location) = location else {
            return Err(fail(status.to_string()));
        };
        redirects += 1;
        at = if location.starts_with('/') {
            let origin = at.split('/').take(3).collect::<Vec<_>>().join("/");
            format!("{origin}{location}")
        } else {
            location.to_owned()
        };
    };

    let mut file = std::fs::File::create(out).map_err(|e| fail(e.to_string()))?;
    loop {
        // A body shorter than its declared length ends in an error here, not in `None`.
        let frame = tokio::time::timeout(STALL_TIMEOUT, body.frame())
            .await
            .map_err(|_| fail("the download stalled".into()))?;
        let Some(frame) = frame else { break };
        let frame = frame.map_err(|_| fail("the connection was lost".into()))?;
        if let Some(data) = frame.data_ref() {
            file.write_all(data).map_err(|e| fail(e.to_string()))?;
        }
    }
    file.sync_all().map_err(|e| fail(e.to_string()))
}

/// Unpacks `archive` beside the models, checks it, and moves it into place.
fn install(archive: &Path, models_dir: &Path, spec: &Spec) -> Result<(), String> {
    let staging = Temp(
        models_dir
            .join(".downloads")
            .join(format!("extract-{}", uuid::Uuid::new_v4())),
    );
    let failed = |e: std::io::Error| format!("Could not unpack {}: {e}", spec.archive);
    std::fs::create_dir_all(&staging.0).map_err(failed)?;
    let file = std::io::BufReader::new(std::fs::File::open(archive).map_err(failed)?);
    // Entries that would leave `staging` are refused by the unpacker.
    tar::Archive::new(bzip2::bufread::MultiBzDecoder::new(file))
        .unpack(&staging.0)
        .map_err(failed)?;
    let unpacked = staging.0.join(spec.dir);
    if !complete(&unpacked, spec) {
        return Err(format!(
            "Downloaded and extracted {}, but required files are still missing.",
            spec.archive
        ));
    }
    let dest = models_dir.join(spec.dir);
    if complete(&dest, spec) {
        return Ok(());
    }
    if std::fs::symlink_metadata(&dest).is_ok() {
        // An incomplete model (say, a file deleted by hand) makes way; it goes with staging.
        std::fs::rename(&dest, staging.0.join("replaced")).map_err(failed)?;
    }
    std::fs::rename(&unpacked, &dest).map_err(failed)
}

/// Partial downloads and unpacked trees a killed daemon left behind.
fn sweep_stale(downloads: &Path) {
    for entry in std::fs::read_dir(downloads).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > STALE_PARTIAL));
        if stale && (name.ends_with(".partial") || name.starts_with("extract-")) {
            drop(Temp(entry.path()));
        }
    }
}

/// `ensureSherpaOnnxModel`.
async fn ensure(base: &str, models_dir: &Path, id: &str) -> Result<(), String> {
    let spec = spec(id).ok_or_else(|| format!("Unknown local speech model id: {id}"))?;
    if complete(&models_dir.join(spec.dir), spec) {
        return Ok(());
    }
    tracing::info!(model = id, dir = %models_dir.display(), "Starting speech model download");
    let downloads = models_dir.join(".downloads");
    std::fs::create_dir_all(&downloads)
        .map_err(|e| format!("Could not create {}: {e}", downloads.display()))?;
    sweep_stale(&downloads);
    let partial = Temp(downloads.join(format!("{id}-{}.partial", uuid::Uuid::new_v4())));
    download(&format!("{base}/{}", spec.archive), &partial.0).await?;
    tracing::info!(model = id, "Extracting speech model");
    let dir = models_dir.to_path_buf();
    // The task owns the archive: dropped mid-way, this still finishes or cleans up.
    tokio::task::spawn_blocking(move || install(&partial.0, &dir, spec))
        .await
        .map_err(|e| format!("Unpacking {id} failed: {e}"))??;
    tracing::info!(model = id, "Speech model ready");
    Ok(())
}

/// Every model is tried; the first failure is the one reported.
async fn ensure_all(base: &str, models_dir: &Path, ids: &[String]) -> Result<(), String> {
    let mut result = Ok(());
    for id in ids {
        if let Err(error) = ensure(base, models_dir, id).await {
            tracing::error!(model = %id, %error, "Speech model download failed");
            result = result.and(Err(error));
        }
    }
    result
}

/// Keeps the models the settings need present, for as long as `config` lives.
pub fn spawn_watch(speech: &Arc<Speech>) {
    if speech.sidecar().is_none() {
        return;
    }
    let (config, state) = speech.model_channels();
    tokio::spawn(watch_models(RELEASES.into(), config, state));
}

async fn watch_models(
    base: String,
    mut config: watch::Receiver<Arc<SpeechConfig>>,
    state: watch::Sender<State>,
) {
    let mut wanted: Option<(PathBuf, Vec<String>)> = None;
    let mut error = None;
    loop {
        let changed = config.has_changed().unwrap_or(true);
        let current = config.borrow_and_update().clone();
        let next = (PathBuf::from(&current.local.models_dir), required(&current));
        if wanted.as_ref() != Some(&next) {
            // Other models, or voice switched off and on: an earlier failure is history.
            error = None;
            wanted = Some(next.clone());
        }
        let (dir, ids) = next;
        let mut found = State {
            missing: missing(&dir, &ids),
            downloading: false,
            error: error.clone(),
        };
        found.downloading = !found.missing.is_empty() && error.is_none();
        // Also after a settings change alone: what each client was told may be out of date.
        state.send_if_modified(|s| {
            let modified = changed || *s != found;
            *s = found.clone();
            modified
        });
        if found.downloading {
            let first = found.missing.clone();
            let work = ensure_all(&base, &dir, &first);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    result = &mut work => {
                        error = result.err();
                        break;
                    }
                    alive = config.changed() => {
                        if alive.is_err() {
                            return;
                        }
                        let now = config.borrow().clone();
                        if PathBuf::from(&now.local.models_dir) != dir || required(&now) != ids {
                            break;
                        }
                    }
                    // One model may be ready while the next still downloads.
                    _ = tokio::time::sleep(MONITOR_INTERVAL) => {
                        found.missing = missing(&dir, &ids);
                        state.send_if_modified(|s| {
                            let modified = *s != found && !found.missing.is_empty();
                            if modified {
                                *s = found.clone();
                            }
                            modified
                        });
                    }
                }
            }
            // Finished or no longer wanted: look again at once.
            config.mark_changed();
            continue;
        }
        tokio::select! {
            alive = config.changed() => {
                if alive.is_err() {
                    return;
                }
                config.mark_changed();
            }
            _ = tokio::time::sleep(MONITOR_INTERVAL) => {}
        }
    }
}

#[cfg(test)]
#[path = "models_tests.rs"]
mod tests;
