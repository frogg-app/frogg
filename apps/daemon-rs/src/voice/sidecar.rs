//! The local speech sidecar: a small Node process
//! (`packages/server/src/server/speech/providers/local/speech-sidecar.ts`) that hosts the
//! sherpa-onnx models over JSON-RPC on stdio. Rust spawns it on first use, restarts it
//! after it exits (with a short backoff so a crash loop cannot spin), and routes every
//! local STT, TTS and voice-activity request to it. Audio travels as base64.
//!
//! When the sherpa-onnx C library in the `sherpa-onnx-<platform>-<arch>` npm package
//! loads, every request runs in-process instead (`native_speech`) and Node is never
//! spawned; set `FROGG_RS_SPEECH_NODE=1` to force the Node sidecar.
//!
//! Found through `FROGG_RS_SPEECH_SIDECAR` (the built `speech-sidecar.js`, or a test
//! fake; an explicit script always runs as Node, never the native engine) and `FROGG_RS_NODE`, or, when the front supervises the worker, next to the worker
//! (`dist/server/server/speech/providers/local/speech-sidecar.js`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::native_speech::{Endpointing, NativeSpeech};
use crate::agents::rpc::{Incoming, Launch, RpcProcess};

/// Long enough for a cold model load (the worker's own cold-start grace is 60 s).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);
const RESTART_BACKOFF: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct SidecarLaunch {
    pub node: PathBuf,
    pub script: PathBuf,
}

static SUPERVISED: OnceLock<SidecarLaunch> = OnceLock::new();

/// Called by `main` when it supervises the worker.
pub fn set_supervised(node: PathBuf, worker: &std::path::Path) {
    let script = worker.parent().map(|dir| {
        dir.join("speech")
            .join("providers")
            .join("local")
            .join("speech-sidecar.js")
    });
    if let Some(script) = script.filter(|s| s.exists()) {
        let _ = SUPERVISED.set(SidecarLaunch { node, script });
    }
}

pub fn launch() -> Option<SidecarLaunch> {
    if let Ok(script) = std::env::var("FROGG_RS_SPEECH_SIDECAR") {
        let node = std::env::var("FROGG_RS_NODE").unwrap_or_else(|_| "node".into());
        return Some(SidecarLaunch {
            node: node.into(),
            script: script.into(),
        });
    }
    SUPERVISED.get().cloned()
}

/// A voice-activity / streaming session event from the sidecar.
#[derive(Debug, Clone)]
pub enum SessionEvent {
    SpeechStarted,
    SpeechStopped,
    Committed(Value),
    Transcript(Value),
    Error(String),
}

type Listeners = Arc<Mutex<HashMap<String, mpsc::UnboundedSender<SessionEvent>>>>;

struct Running {
    process: Arc<RpcProcess>,
}

pub struct Sidecar {
    launch: SidecarLaunch,
    slot: tokio::sync::Mutex<Option<Running>>,
    last_start: Mutex<Option<Instant>>,
    listeners: Listeners,
    /// Times the process was (re)started, for tests and logs.
    starts: std::sync::atomic::AtomicU64,
    /// The in-process engine; `None` inside means the library did not load.
    native: OnceLock<Option<Arc<NativeSpeech>>>,
    allow_native: bool,
}

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn unb64(s: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|e| e.to_string())
}

impl Sidecar {
    pub fn new(launch: SidecarLaunch) -> Arc<Self> {
        let allow_native = !std::env::var("FROGG_RS_SPEECH_NODE").is_ok_and(|v| v == "1");
        Self::build(launch, allow_native)
    }

    /// Always the Node process (tests with a fake sidecar).
    pub fn node_only(launch: SidecarLaunch) -> Arc<Self> {
        Self::build(launch, false)
    }

    fn build(launch: SidecarLaunch, allow_native: bool) -> Arc<Self> {
        Arc::new(Self {
            launch,
            slot: tokio::sync::Mutex::new(None),
            last_start: Mutex::new(None),
            listeners: Arc::default(),
            starts: Default::default(),
            native: OnceLock::new(),
            allow_native,
        })
    }

    /// The native engine, loaded once from the npm package next to the script (or
    /// `FROGG_RS_SHERPA_DIR`). A load failure is logged and Node serves instead.
    pub fn native(&self) -> Option<&Arc<NativeSpeech>> {
        if !self.allow_native {
            return None;
        }
        self.native
            .get_or_init(|| {
                let dir = std::env::var_os("FROGG_RS_SHERPA_DIR")
                    .map(PathBuf::from)
                    .or_else(|| sherpa_runtime_dir(&self.launch.script))?;
                let bundled_vad = self.launch.script.parent().map(|d| {
                    d.join("sherpa").join("assets").join("silero_vad.onnx")
                });
                match NativeSpeech::load(&dir, bundled_vad) {
                    Ok(native) => Some(native),
                    Err(e) => {
                        tracing::warn!(error = %e, "native sherpa-onnx unavailable; using the Node speech sidecar");
                        None
                    }
                }
            })
            .as_ref()
    }

    pub fn starts(&self) -> u64 {
        self.starts.load(std::sync::atomic::Ordering::Relaxed)
    }

    async fn process(self: &Arc<Self>) -> Result<Arc<RpcProcess>, String> {
        let mut slot = self.slot.lock().await;
        if let Some(running) = slot.as_ref() {
            return Ok(running.process.clone());
        }
        let wait = self
            .last_start
            .lock()
            .unwrap()
            .map(|at| RESTART_BACKOFF.saturating_sub(at.elapsed()))
            .unwrap_or_default();
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        *self.last_start.lock().unwrap() = Some(Instant::now());
        let cwd = self
            .launch
            .script
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let spec = Launch {
            command: self.launch.node.to_string_lossy().into_owned(),
            args: vec![self.launch.script.to_string_lossy().into_owned()],
            cwd,
            env: Vec::new(),
            tagged: false,
            own: true,
        };
        let (process, mut incoming) = RpcProcess::spawn(&spec)
            .map_err(|e| format!("Failed to start the speech sidecar: {e}"))?;
        self.starts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tracing::info!(script = %self.launch.script.display(), "speech sidecar started");
        let me = Arc::downgrade(self);
        let current = process.clone();
        tokio::spawn(async move {
            while let Some(message) = incoming.recv().await {
                let Some(me) = me.upgrade() else { return };
                match message {
                    Incoming::Notification { method, params } if method == "session.event" => {
                        me.route_event(&params);
                    }
                    Incoming::Notification { .. } | Incoming::Request { .. } => {}
                    Incoming::Exit { status, stderr } => {
                        tracing::warn!(%status, stderr = %stderr.trim_end(), "speech sidecar exited");
                        let mut slot = me.slot.lock().await;
                        if slot
                            .as_ref()
                            .is_some_and(|r| Arc::ptr_eq(&r.process, &current))
                        {
                            *slot = None;
                        }
                        drop(slot);
                        // Sessions die with the process; their owners see an error.
                        let listeners: Vec<_> = me
                            .listeners
                            .lock()
                            .unwrap()
                            .drain()
                            .map(|(_, l)| l)
                            .collect();
                        for l in listeners {
                            let _ =
                                l.send(SessionEvent::Error("Local speech sidecar exited".into()));
                        }
                        return;
                    }
                }
            }
        });
        *slot = Some(Running {
            process: process.clone(),
        });
        Ok(process)
    }

    fn route_event(&self, params: &Value) {
        let Some(id) = params.get("sessionId").and_then(Value::as_str) else {
            return;
        };
        let event = match params.get("type").and_then(Value::as_str).unwrap_or("") {
            "speech_started" => SessionEvent::SpeechStarted,
            "speech_stopped" => SessionEvent::SpeechStopped,
            "committed" => {
                SessionEvent::Committed(params.get("payload").cloned().unwrap_or_default())
            }
            "transcript" => {
                SessionEvent::Transcript(params.get("payload").cloned().unwrap_or_default())
            }
            "error" => SessionEvent::Error(
                params
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Local speech session failed")
                    .to_owned(),
            ),
            _ => return,
        };
        if let Some(l) = self.listeners.lock().unwrap().get(id) {
            let _ = l.send(event);
        }
    }

    pub async fn request(self: &Arc<Self>, method: &str, params: Value) -> Result<Value, String> {
        let process = self.process().await?;
        process.request(method, params, Some(REQUEST_TIMEOUT)).await
    }

    /// Whether the sherpa-onnx runtime is installed, resolved natively first (as Node's
    /// `resolveSherpaLoaderEnv` does) so startup does not spawn Node just to probe. Falls
    /// back to asking the sidecar when the package is not found next to the script.
    pub async fn probe(self: &Arc<Self>) -> bool {
        if sherpa_runtime_dir(&self.launch.script).is_some() {
            return true;
        }
        self.request("probe", json!({}))
            .await
            .ok()
            .and_then(|v| v.get("localRuntimeAvailable").and_then(Value::as_bool))
            .unwrap_or(false)
    }

    /// Batch transcription of raw PCM16 (`model`: "dictation" or "voice").
    pub async fn transcribe(
        self: &Arc<Self>,
        config: &Value,
        model: &str,
        pcm: &[u8],
        rate: u32,
    ) -> Result<Value, String> {
        if let Some(native) = self.native() {
            return native.transcribe(config, model, pcm, rate).await;
        }
        self.request(
            "stt.transcribe",
            json!({
                "config": config,
                "model": model,
                "audio": b64(pcm),
                "format": format!("audio/pcm;rate={rate}"),
            }),
        )
        .await
    }

    /// Returns `(audio, format)`.
    pub async fn synthesize(
        self: &Arc<Self>,
        config: &Value,
        text: &str,
    ) -> Result<(Vec<u8>, String), String> {
        if let Some(native) = self.native() {
            return native.synthesize(config, text).await;
        }
        let v = self
            .request("tts.synthesize", json!({ "config": config, "text": text }))
            .await?;
        let audio = unb64(v.get("audio").and_then(Value::as_str).unwrap_or(""))?;
        let format = v
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("pcm")
            .to_owned();
        Ok((audio, format))
    }

    /// Opens a session (`kind`: "vad", "voiceStt" or "dictationStt"); events arrive on the
    /// returned channel. Returns the session id and the sample rate it needs. `endpointing`
    /// replaces a "vad" session's default timing.
    pub async fn open_session(
        self: &Arc<Self>,
        config: &Value,
        kind: &str,
        endpointing: Option<Endpointing>,
    ) -> Result<(String, u32, mpsc::UnboundedReceiver<SessionEvent>), String> {
        if let Some(native) = self.native().filter(|_| kind == "vad") {
            return native.open_session(config, kind, endpointing).await;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = mpsc::unbounded_channel();
        self.listeners.lock().unwrap().insert(id.clone(), tx);
        let mut params = json!({ "config": config, "sessionId": id, "kind": kind });
        if let Some(e) = endpointing {
            params["endpointing"] = json!({ "confirmMs": e.confirm_ms, "silenceMs": e.silence_ms });
        }
        let result = self.request("session.create", params).await;
        match result {
            Ok(v) => {
                let rate = v
                    .get("requiredSampleRate")
                    .and_then(Value::as_u64)
                    .unwrap_or(16_000) as u32;
                Ok((id, rate, rx))
            }
            Err(e) => {
                self.listeners.lock().unwrap().remove(&id);
                Err(e)
            }
        }
    }

    pub async fn append(self: &Arc<Self>, session: &str, pcm: &[u8]) -> Result<(), String> {
        if let Some(native) = self.native().filter(|n| n.has_session(session)) {
            return native.append(session, pcm).await;
        }
        self.request(
            "session.append",
            json!({ "sessionId": session, "audio": b64(pcm) }),
        )
        .await
        .map(|_| ())
    }

    pub async fn close_session(self: &Arc<Self>, session: &str) {
        if let Some(native) = self.native().filter(|n| n.has_session(session)) {
            native.close_session(session);
            return;
        }
        self.listeners.lock().unwrap().remove(session);
        let running = self.slot.lock().await.as_ref().map(|r| r.process.clone());
        if let Some(p) = running {
            let _ = p
                .request(
                    "session.close",
                    json!({ "sessionId": session }),
                    Some(Duration::from_secs(5)),
                )
                .await;
        }
    }

    pub async fn shutdown(&self) {
        if let Some(r) = self.slot.lock().await.take() {
            r.process.kill().await;
        }
    }
}

/// `sherpa-onnx-<platform>-<arch>` as `sherpaPlatformPackageName` names it.
pub fn sherpa_package_name() -> Option<String> {
    let platform = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "darwin",
        "windows" => "win",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        "arm" => "arm",
        _ => return None,
    };
    Some(format!("sherpa-onnx-{platform}-{arch}"))
}

/// Node's `require.resolve("<pkg>/package.json")` from the script: the first
/// `node_modules/<pkg>` in the script's directory or an ancestor.
pub fn sherpa_runtime_dir(script: &std::path::Path) -> Option<PathBuf> {
    let pkg = sherpa_package_name()?;
    script.parent()?.ancestors().find_map(|dir| {
        let candidate = dir.join("node_modules").join(&pkg);
        candidate
            .join("package.json")
            .is_file()
            .then_some(candidate)
    })
}

static SHARED: OnceLock<Option<Arc<Sidecar>>> = OnceLock::new();

/// The daemon's one speech sidecar, when a launch is configured.
pub fn shared() -> Option<Arc<Sidecar>> {
    SHARED
        .get_or_init(|| {
            // An explicit `FROGG_RS_SPEECH_SIDECAR` names the process to use (a test fake, or a
            // pinned script), so the in-process engine must not shadow it.
            let explicit = std::env::var_os("FROGG_RS_SPEECH_SIDECAR").is_some();
            launch().map(|l| {
                if explicit {
                    Sidecar::node_only(l)
                } else {
                    Sidecar::new(l)
                }
            })
        })
        .clone()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn fake() -> Option<SidecarLaunch> {
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/fake-speech-sidecar.mjs");
        let node = which("node")?;
        Some(SidecarLaunch { node, script })
    }

    fn which(bin: &str) -> Option<PathBuf> {
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|p| p.join(bin))
                .find(|p| p.exists())
        })
    }

    #[test]
    fn resolves_sherpa_runtime_like_node_require() {
        let root = std::env::temp_dir().join(format!("frogg-sherpa-{}", uuid::Uuid::new_v4()));
        let script = root.join("dist/server/speech/speech-sidecar.js");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        assert_eq!(sherpa_runtime_dir(&script), None);
        let pkg = root
            .join("node_modules")
            .join(sherpa_package_name().unwrap());
        std::fs::create_dir_all(&pkg).unwrap();
        assert_eq!(sherpa_runtime_dir(&script), None, "needs package.json");
        std::fs::write(pkg.join("package.json"), "{}").unwrap();
        assert_eq!(sherpa_runtime_dir(&script), Some(pkg));
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn native_probe_skips_spawning_node() {
        let root = std::env::temp_dir().join(format!("frogg-sherpa-{}", uuid::Uuid::new_v4()));
        let pkg = root
            .join("node_modules")
            .join(sherpa_package_name().unwrap());
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("package.json"), "{}").unwrap();
        let sc = Sidecar::new(SidecarLaunch {
            node: "/nonexistent/node".into(),
            script: root.join("speech-sidecar.js"),
        });
        assert!(sc.probe().await);
        assert_eq!(sc.starts(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn serves_requests_sessions_and_restarts_after_exit() {
        let Some(launch) = fake() else { return };
        let sc = Sidecar::node_only(launch);
        assert!(sc.probe().await);
        let (audio, format) = sc.synthesize(&json!({}), "hi").await.unwrap();
        assert!(!audio.is_empty());
        assert!(format.starts_with("pcm"));
        let t = sc
            .transcribe(&json!({}), "dictation", &vec![0x10; 3200], 16_000)
            .await
            .unwrap();
        assert_eq!(t["text"], "local transcript");

        let (id, rate, mut events) = sc.open_session(&json!({}), "vad", None).await.unwrap();
        assert_eq!(rate, 16_000);
        // Loud audio starts speech; silence stops it.
        sc.append(&id, &[0x00, 0x40].repeat(1600)).await.unwrap();
        assert!(matches!(
            events.recv().await,
            Some(SessionEvent::SpeechStarted)
        ));
        sc.append(&id, &vec![0; 3200]).await.unwrap();
        assert!(matches!(
            events.recv().await,
            Some(SessionEvent::SpeechStopped)
        ));

        // A crash fails open sessions and the next request restarts the process.
        let _ = sc.request("crash", json!({})).await;
        assert!(matches!(events.recv().await, Some(SessionEvent::Error(_))));
        // (probe may resolve natively now, so restart through the RPC itself.)
        assert_eq!(
            sc.request("probe", json!({})).await.unwrap()["localRuntimeAvailable"],
            true
        );
        assert_eq!(sc.starts(), 2);
        sc.shutdown().await;
    }
}
