//! One client's conversation (`session.ts`): start and stop, typed and spoken turns,
//! barge-in, speech output paced by the client's `companion.audio.played`, the stall
//! guard's fillers, and settled jobs re-entering the conversation.
//!
//! Speech input uses the sidecar VAD plus one batch transcription per utterance, as voice
//! mode does here; Node's turn controller also streams partial transcripts.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot};

use super::backend::{Abort, Backend, BoxFut, ToolHost, ToolOutcome, ToolSpec};
use super::codex::{CodexOptions, NativeVoice, VoiceEvent};
use super::jobs::{self, describe_settled};
use super::model::{self, ModelConfig};
use super::orchestrator::{Orchestrator, TurnEvent};
use super::text::{to_spoken_text, Conversation, SegmentCutter};
use super::{fillers, notebook, Runtime};
use crate::voice::native_speech::Endpointing;
use crate::voice::openai::STT_SAMPLE_RATE;
use crate::voice::resample::{parse_pcm_rate_from_format, Pcm16MonoResampler};
use crate::voice::sidecar::{b64, unb64, SessionEvent};

pub const DISABLED: &str = "companion_disabled";
pub const SPEECH_UNAVAILABLE: &str = "companion_speech_unavailable";
pub const BACKEND_FAILED: &str = "companion_backend_failed";
const CLOSED: &str = "companion_session_closed";
const NATIVE_UNAVAILABLE: &str = "companion_native_unavailable";
const PLAYBACK_WAIT: Duration = Duration::from_secs(120);
const SHUTDOWN_WAIT: Duration = Duration::from_millis(2500);

fn failure_line(reason: &str) -> &'static str {
    match reason {
        "authentication" => "I can't sign in to my own model right now, so I can't answer that.",
        "rate_limit" => "I'm being rate limited at the moment. Give me a minute and ask again.",
        "connection" => {
            "I can't reach my model right now. Check the daemon's network and try again."
        }
        _ => "My model just errored out on that one. Try me again.",
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Outcome {
    Delivered,
    Interrupted,
    Failed,
    Silent,
}

struct Vad {
    session: String,
    vad_rate: u32,
    input_rate: u32,
    to_vad: Pcm16MonoResampler,
    to_stt: Pcm16MonoResampler,
    capturing: bool,
    capture: Vec<u8>,
    preroll: std::collections::VecDeque<u8>,
}

#[derive(Default)]
struct St {
    started: bool,
    starting: bool,
    generation: u64,
    session_id: String,
    turn_id: u64,
    conversation: Option<Conversation>,
    orchestrator: Option<Arc<tokio::sync::Mutex<Orchestrator>>>,
    backend: Option<Arc<dyn Backend>>,
    abort: Option<Arc<Abort>>,
    user_speaking: bool,
    spoken: Arc<Mutex<String>>,
    pending_user_text: Vec<String>,
    dispatched_task: bool,
    tool_failed: bool,
    running_turn: bool,
    pending_jobs: Vec<Value>,
    retry_jobs: Vec<Value>,
    playbacks: HashMap<String, oneshot::Sender<()>>,
    filler_groups: HashSet<String>,
    stall_epoch: u64,
    vad: Option<Vad>,
    native: Option<Arc<NativeVoice>>,
    native_handoffs: HashSet<String>,
    native_unspoken: Vec<String>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

struct Inner {
    rt: Arc<Runtime>,
    emit: mpsc::Sender<String>,
    owner: String,
    st: Mutex<St>,
    turns: tokio::sync::Mutex<()>,
}

/// A connection's Companion; dropping it ends the conversation.
pub struct Session {
    inner: Arc<Inner>,
    audio: mpsc::UnboundedSender<Chunk>,
}

/// Microphone audio on its way to the conversation it was recorded for.
struct Chunk {
    generation: u64,
    audio: String,
    format: String,
}

/// Adds the audio in the order it came. What a stopped conversation left behind is dropped.
async fn take_audio(inner: Weak<Inner>, mut chunks: mpsc::UnboundedReceiver<Chunk>) {
    while let Some(chunk) = chunks.recv().await {
        let Some(inner) = inner.upgrade() else { return };
        if !inner.current(chunk.generation) {
            continue;
        }
        if let Err(error) = inner.audio_chunk(&chunk.audio, &chunk.format).await {
            tracing::warn!(%error, "Companion audio chunk failed");
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let inner = self.inner.clone();
        tokio::spawn(async move { inner.shutdown().await });
    }
}

fn frame(kind: &str, payload: Value) -> String {
    crate::voice::conn::envelope(json!({ "type": kind, "payload": payload })).to_string()
}

impl Session {
    /// `emit` takes whole client frames.
    pub fn new(rt: Arc<Runtime>, emit: mpsc::Sender<String>) -> Self {
        let inner = Arc::new(Inner {
            rt,
            emit,
            owner: uuid::Uuid::new_v4().to_string(),
            st: Mutex::new(St {
                session_id: uuid::Uuid::new_v4().to_string(),
                ..Default::default()
            }),
            turns: tokio::sync::Mutex::new(()),
        });
        let (audio, chunks) = mpsc::unbounded_channel();
        tokio::spawn(take_audio(Arc::downgrade(&inner), chunks));
        Self { inner, audio }
    }

    /// Serves one claimed message; long work runs on its own task.
    pub fn handle(&self, message: &Value) {
        let inner = self.inner.clone();
        let message = message.clone();
        let s = |k: &str| {
            message
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let request_id = s("requestId");
        match message["type"].as_str().unwrap_or("") {
            "companion.session.start.request" => {
                tokio::spawn(async move { inner.start(&request_id, &message).await });
            }
            "companion.session.stop.request" => {
                tokio::spawn(async move {
                    inner.shutdown().await;
                    inner
                        .send(frame(
                            "companion.session.stop.response",
                            json!({ "requestId": request_id, "accepted": true }),
                        ))
                        .await;
                });
            }
            "companion.audio.chunk" => {
                let _ = self.audio.send(Chunk {
                    generation: inner.st.lock().unwrap().generation,
                    audio: s("audio"),
                    format: s("format"),
                });
            }
            "companion.audio.played" => inner.audio_played(&s("id")),
            "companion.message.send.request" => {
                let text = s("text");
                tokio::spawn(async move { inner.message_send(&request_id, &text).await });
            }
            "companion.notebook.fetch.request" => {
                tokio::spawn(async move {
                    let notebook = inner.rt.notebook.get().await.unwrap_or_default();
                    inner
                        .send(frame(
                            "companion.notebook.fetch.response",
                            json!({ "requestId": request_id, "notebook": notebook::payload(&notebook) }),
                        ))
                        .await;
                });
            }
            _ => {}
        }
    }
}

/// The catalog, recording what each turn's tool calls did (`dispatchedTask`, `toolFailed`).
struct Tracked {
    tools: super::tools::Tools,
    session: Weak<Inner>,
}

impl ToolHost for Tracked {
    fn specs(&self) -> Vec<ToolSpec> {
        self.tools.specs()
    }
    fn invoke<'a>(&'a self, name: &'a str, input: Value) -> BoxFut<'a, ToolOutcome> {
        Box::pin(async move {
            let abort = self
                .session
                .upgrade()
                .and_then(|s| s.st.lock().unwrap().abort.clone());
            let deferred = self.specs().iter().any(|s| s.name == name && s.deferred);
            let result = self.tools.invoke(name, input).await;
            if let Some(inner) = self.session.upgrade() {
                let mut st = inner.st.lock().unwrap();
                let same = match (&abort, &st.abort) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b) && !a.aborted(),
                    _ => false,
                };
                if same {
                    if result.is_err() {
                        st.tool_failed = true;
                    } else if deferred || name == "create_agent" || name == "send_agent_prompt" {
                        st.dispatched_task = true;
                    }
                }
            }
            result
        })
    }
}

impl Inner {
    async fn send(&self, frame: String) {
        let _ = self.emit.send(frame).await;
    }

    fn conversation(&self) -> Conversation {
        self.st
            .lock()
            .unwrap()
            .conversation
            .clone()
            .unwrap_or_default()
    }

    fn ids(&self) -> (String, u64) {
        let st = self.st.lock().unwrap();
        (st.session_id.clone(), st.turn_id)
    }

    async fn start_response(&self, request_id: &str, refusal: Option<(&str, bool)>) {
        let session_id = self.st.lock().unwrap().session_id.clone();
        let mut payload = json!({
            "requestId": request_id,
            "accepted": refusal.is_none(),
            "reasonCode": refusal.map(|r| r.0),
            "retryable": refusal.is_some_and(|r| r.1),
        });
        if refusal.is_none() {
            payload["sessionId"] = json!(session_id);
        }
        self.send(frame("companion.session.start.response", payload))
            .await;
    }

    fn release(&self) {
        let mut active = self.rt.active.lock().unwrap();
        if active.as_deref() == Some(&self.owner) {
            *active = None;
        }
    }

    async fn start(self: &Arc<Self>, request_id: &str, message: &Value) {
        if self.st.lock().unwrap().started {
            return self.start_response(request_id, None).await;
        }
        let busy = {
            let mut active = self.rt.active.lock().unwrap();
            let busy = active.as_ref().is_some_and(|a| *a != self.owner);
            if !busy {
                *active = Some(self.owner.clone());
            }
            busy
        };
        if busy {
            return self
                .start_response(request_id, Some(("companion_busy", true)))
                .await;
        }
        let already_starting = {
            let mut st = self.st.lock().unwrap();
            let starting = st.starting;
            if !starting {
                st.starting = true;
                st.conversation = Some(Conversation::parse(
                    message.get("conversation").unwrap_or(&Value::Null),
                ));
            }
            starting
        };
        if already_starting {
            return self
                .start_response(request_id, Some((BACKEND_FAILED, true)))
                .await;
        }
        let sdp = message
            .pointer("/voiceTransport/sdp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // The native voice talks for itself.
        let fillers = sdp.is_none() && self.conversation().acknowledge_tasks;
        self.start_session(request_id, sdp).await;
        let started = {
            let mut st = self.st.lock().unwrap();
            st.starting = false;
            st.started
        };
        if !started {
            let mut st = self.st.lock().unwrap();
            for task in st.tasks.drain(..) {
                task.abort();
            }
            drop(st);
            self.release();
        } else if fillers {
            let rt = self.rt.clone();
            tokio::spawn(async move {
                let speech = crate::voice::service::shared();
                rt.fillers.prewarm(&speech).await;
            });
        }
    }

    fn refuse_start(&self) -> Option<(&'static str, bool)> {
        let resolved = self.rt.resolved();
        if matches!(*resolved.model, ModelConfig::Unavailable { .. }) {
            return Some((model::BACKEND_MISSING, false));
        }
        if self.rt.capability()["enabled"] != true {
            return Some((DISABLED, false));
        }
        if crate::voice::mode::readiness_error(&crate::voice::service::shared()).is_some() {
            return Some((SPEECH_UNAVAILABLE, true));
        }
        None
    }

    fn tools(self: &Arc<Self>, conversation_id: &str) -> Arc<Tracked> {
        let weak = Arc::downgrade(self);
        let end: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(inner) = weak.upgrade() {
                tokio::spawn(async move {
                    let session_id = inner.st.lock().unwrap().session_id.clone();
                    inner
                        .send(frame(
                            "companion.input.state",
                            json!({ "isSpeaking": false, "ended": true, "sessionId": session_id }),
                        ))
                        .await;
                    inner.shutdown().await;
                });
            }
        });
        Arc::new(Tracked {
            tools: super::tools::Tools {
                agents: Arc::new(super::tools::HubAgents {
                    hub: self.rt.hub.clone(),
                    mcp: self.rt.mcp.clone(),
                }),
                jobs: self.rt.jobs.clone(),
                notebook: self.rt.notebook.clone(),
                conversation_id: Some(conversation_id.to_string()),
                end_conversation: Some(end),
            },
            session: Arc::downgrade(self),
        })
    }

    fn create_backend(&self, model: &ModelConfig, tools: Arc<Tracked>) -> Option<Arc<dyn Backend>> {
        let cwd = self.rt.home.clone();
        Some(match model {
            ModelConfig::Api {
                api_key,
                base_url,
                model,
            } => Arc::new(super::api::ApiBackend::new(
                api_key.clone(),
                base_url.clone(),
                model.clone(),
                tools,
            )),
            ModelConfig::Cli { model } => {
                Arc::new(super::cli::CliBackend::new(super::cli::CliOptions {
                    command: model::claude_command(),
                    model: model.clone(),
                    cwd,
                    tools,
                }))
            }
            ModelConfig::Codex { model } => Arc::new(super::codex::CodexBackend::new(
                CodexOptions::new(model.clone(), cwd, tools),
            )),
            ModelConfig::Unavailable { .. } => return None,
        })
    }

    fn current(&self, generation: u64) -> bool {
        self.st.lock().unwrap().generation == generation
    }

    async fn start_session(self: &Arc<Self>, request_id: &str, sdp: Option<String>) {
        let (generation, session_id) = {
            let mut st = self.st.lock().unwrap();
            st.generation += 1;
            st.session_id = uuid::Uuid::new_v4().to_string();
            st.turn_id = 0;
            (st.generation, st.session_id.clone())
        };
        self.rt.refresh().await;
        if !self.current(generation) {
            return self.start_response(request_id, Some((CLOSED, true))).await;
        }
        let mut refusal = self.refuse_start();
        if sdp.is_some() {
            refusal = None;
            if !self.rt.resolved().native_voice_preview || self.rt.capability()["enabled"] != true {
                refusal = Some((NATIVE_UNAVAILABLE, false));
            }
        }
        if let Some(refusal) = refusal {
            tracing::info!(reason = refusal.0, "Companion session start refused");
            return self.start_response(request_id, Some(refusal)).await;
        }
        self.watch_launched_agent(&session_id);
        let tools = self.tools(&session_id);
        if let Some(sdp) = sdp {
            return self.start_native(request_id, &sdp, tools, generation).await;
        }
        let model = self.rt.resolved().model;
        let Some(backend) = self.create_backend(&model, tools.clone()) else {
            return self
                .start_response(request_id, Some((model::BACKEND_MISSING, false)))
                .await;
        };
        self.st.lock().unwrap().backend = Some(backend.clone());
        if let Err(error) = backend.warm().await {
            tracing::error!(%error, "Companion backend failed to warm");
            backend.close().await;
            self.st.lock().unwrap().backend = None;
            return self
                .start_response(request_id, Some((BACKEND_FAILED, true)))
                .await;
        }
        if !self.current(generation) {
            backend.close().await;
            return self.start_response(request_id, Some((CLOSED, true))).await;
        }
        self.subscribe_jobs();
        let instructions = self.conversation().instructions();
        let orchestrator = Orchestrator::new(
            backend.clone(),
            tools,
            self.rt.notebook.clone(),
            instructions,
        );
        self.st.lock().unwrap().orchestrator =
            Some(Arc::new(tokio::sync::Mutex::new(orchestrator)));
        if let Err(error) = self.start_vad().await {
            tracing::warn!(%error, "Companion microphone setup failed");
            self.shutdown().await;
            return self
                .start_response(request_id, Some((SPEECH_UNAVAILABLE, true)))
                .await;
        }
        if !self.current(generation) {
            self.close_vad().await;
            return self.start_response(request_id, Some((CLOSED, true))).await;
        }
        self.st.lock().unwrap().started = true;
        self.start_response(request_id, None).await;
        self.emit_notebook().await;
        self.replay_jobs();
    }

    async fn start_native(
        self: &Arc<Self>,
        request_id: &str,
        sdp: &str,
        tools: Arc<Tracked>,
        generation: u64,
    ) {
        let options = CodexOptions::new(
            model::CODEX_DEFAULT_MODEL.to_string(),
            self.rt.home.clone(),
            tools,
        );
        let instructions = self.conversation().instructions();
        match NativeVoice::start(&options, &instructions, sdp).await {
            Ok((voice, answer, events)) => {
                let voice = Arc::new(voice);
                if !self.current(generation) {
                    voice.close().await;
                    return self.start_response(request_id, Some((CLOSED, true))).await;
                }
                let session_id = {
                    let mut st = self.st.lock().unwrap();
                    st.native = Some(voice);
                    st.started = true;
                    st.session_id.clone()
                };
                self.spawn_native_events(events, generation);
                self.subscribe_jobs();
                self.send(frame(
                    "companion.session.start.response",
                    json!({ "requestId": request_id, "accepted": true, "reasonCode": null,
                        "retryable": false, "sessionId": session_id, "sdp": answer,
                        "backend": "codex-webrtc" }),
                ))
                .await;
                self.emit_notebook().await;
                self.replay_jobs();
            }
            Err(error) => {
                tracing::warn!(%error, "Native Companion failed to start");
                self.start_response(request_id, Some((NATIVE_UNAVAILABLE, true)))
                    .await;
            }
        }
    }

    fn spawn_native_events(
        self: &Arc<Self>,
        mut events: mpsc::UnboundedReceiver<VoiceEvent>,
        generation: u64,
    ) {
        let weak = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(inner) = weak.upgrade() else { return };
                if !inner.current(generation) {
                    return;
                }
                match event {
                    VoiceEvent::Transcript {
                        role,
                        text,
                        is_final,
                    } => {
                        if role == "user" {
                            inner.emit_transcript(&text, is_final).await;
                        } else {
                            inner.emit_reply(&text, is_final).await;
                            if is_final {
                                let spoken =
                                    std::mem::take(&mut inner.st.lock().unwrap().native_unspoken);
                                for id in spoken {
                                    let _ = inner.rt.jobs.mark_announced(&id);
                                }
                            }
                        }
                    }
                    VoiceEvent::Error(error) => {
                        tracing::warn!(%error, "Companion native voice failed");
                        let session_id = inner.st.lock().unwrap().session_id.clone();
                        inner
                            .send(frame(
                                "companion.input.state",
                                json!({ "isSpeaking": false, "ended": true, "sessionId": session_id }),
                            ))
                            .await;
                        tokio::spawn(async move { inner.shutdown().await });
                        return;
                    }
                }
            }
        });
        self.st.lock().unwrap().tasks.push(task);
    }

    fn watch_launched_agent(self: &Arc<Self>, session_id: &str) {
        let conversation = self.conversation();
        if let Some(agent_id) = conversation.agent_id {
            let task =
                self.rt
                    .watch_agent(agent_id, session_id.to_string(), conversation.workspace_id);
            self.st.lock().unwrap().tasks.push(task);
        }
    }

    fn subscribe_jobs(self: &Arc<Self>) {
        let mut rx = self.rt.jobs.subscribe();
        let weak = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(job) => {
                        let Some(inner) = weak.upgrade() else { return };
                        inner.handle_job(job).await;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        self.st.lock().unwrap().tasks.push(task);
    }

    fn replay_jobs(self: &Arc<Self>) {
        for job in self.rt.jobs.list() {
            let announced = job.get("announced") == Some(&json!(true));
            let running = jobs::status(&job) == "running";
            let summary = job.get("summary").is_some_and(|s| !s.is_null());
            if !announced && (!running || summary) {
                let inner = self.clone();
                tokio::spawn(async move { inner.handle_job(job).await });
            }
        }
    }

    async fn handle_job(self: &Arc<Self>, job: Value) {
        self.send(frame("companion.job.update", jobs::update_payload(&job)))
            .await;
        let status = jobs::status(&job).to_string();
        let summary = job.get("summary").and_then(Value::as_str);
        if status == "running" && summary.is_none() {
            return;
        }
        let updates = self.conversation().updates;
        if status != "running" && updates == "off" {
            return;
        }
        if status == "failed" && updates == "completion" {
            return;
        }
        let job_id = job["jobId"].as_str().unwrap_or("").to_string();
        let native = self.st.lock().unwrap().native.clone();
        if let Some(native) = native {
            let handoff = format!("{job_id}:{status}:{}", summary.unwrap_or(""));
            if !self
                .st
                .lock()
                .unwrap()
                .native_handoffs
                .insert(handoff.clone())
            {
                return;
            }
            let text = if status == "running" {
                format!(
                    "{}. Ask about this specific permission.",
                    summary.unwrap_or("")
                )
            } else {
                describe_settled(&job)
            };
            let generation = self.st.lock().unwrap().generation;
            match native.append_speech(&text).await {
                Ok(()) => {
                    if self.current(generation) && status != "running" {
                        self.st.lock().unwrap().native_unspoken.push(job_id);
                    }
                }
                Err(error) => {
                    self.st.lock().unwrap().native_handoffs.remove(&handoff);
                    tracing::warn!(%error, "Native result handoff failed");
                }
            }
            return;
        }
        {
            let mut st = self.st.lock().unwrap();
            st.retry_jobs.retain(|j| j["jobId"] != job_id.as_str());
            st.pending_jobs.retain(|j| j["jobId"] != job_id.as_str());
            st.pending_jobs.push(job);
        }
        self.flush_jobs();
    }

    fn flush_jobs(self: &Arc<Self>) {
        let (mut jobs, generation) = {
            let mut st = self.st.lock().unwrap();
            if !st.started || st.user_speaking || st.running_turn || st.pending_jobs.is_empty() {
                return;
            }
            st.running_turn = true;
            (std::mem::take(&mut st.pending_jobs), st.generation)
        };
        jobs.sort_by_key(|j| (jobs::status(j) != "running") as u8);
        let text = jobs
            .iter()
            .map(|job| {
                if jobs::status(job) == "running" {
                    format!(
                        "{}. Ask the user about this specific permission.",
                        job["summary"].as_str().unwrap_or("")
                    )
                } else {
                    describe_settled(job)
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let inner = self.clone();
        tokio::spawn(async move {
            let outcome = inner.enqueue_turn(text, true).await;
            if inner.current(generation) {
                if outcome == Outcome::Delivered {
                    for job in &jobs {
                        if jobs::status(job) != "running" {
                            let _ = inner
                                .rt
                                .jobs
                                .mark_announced(job["jobId"].as_str().unwrap_or(""));
                        }
                    }
                } else {
                    let mut st = inner.st.lock().unwrap();
                    for job in jobs {
                        if !st.pending_jobs.iter().any(|p| p["jobId"] == job["jobId"]) {
                            st.retry_jobs.retain(|r| r["jobId"] != job["jobId"]);
                            st.retry_jobs.push(job);
                        }
                    }
                }
            }
            inner.flush_jobs();
        });
    }

    async fn message_send(self: &Arc<Self>, request_id: &str, text: &str) {
        let text = text.trim();
        let duplicate = self.rt.receipts.has(request_id);
        let mut reason: Option<&str> = None;
        if !duplicate {
            let st = self.st.lock().unwrap();
            if !st.started || st.orchestrator.is_none() {
                reason = Some(CLOSED);
            } else if text.is_empty() {
                reason = Some("companion_message_empty");
            }
        }
        if reason.is_none() && !duplicate {
            if let Err(error) = self.rt.receipts.add(request_id) {
                tracing::error!(%error, "Companion acceptance could not be persisted");
                return self
                    .send(frame(
                        "companion.message.send.response",
                        json!({ "requestId": request_id, "accepted": false,
                            "reasonCode": "companion_receipt_failed" }),
                    ))
                    .await;
            }
        }
        self.send(frame(
            "companion.message.send.response",
            json!({ "requestId": request_id, "accepted": reason.is_none(), "reasonCode": reason }),
        ))
        .await;
        if reason.is_some() || duplicate {
            return;
        }
        self.emit_transcript(text, true).await;
        self.barge_in();
        self.emit_input_state(false).await;
        self.arm_stall();
        self.enqueue_turn(text.to_string(), false).await;
    }

    /// Talking over the Companion stops it dead.
    fn barge_in(&self) {
        let mut st = self.st.lock().unwrap();
        st.stall_epoch += 1;
        st.turn_id += 1;
        if let Some(abort) = &st.abort {
            abort.abort();
        }
        for (_, done) in st.playbacks.drain() {
            let _ = done.send(());
        }
    }

    fn arm_stall(self: &Arc<Self>) {
        let (epoch, delay) = {
            let mut st = self.st.lock().unwrap();
            st.stall_epoch += 1;
            let backend = self.rt.resolved().model.backend().unwrap_or("api");
            (st.stall_epoch, fillers::stall_delay_ms(backend))
        };
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            let Some(inner) = weak.upgrade() else { return };
            if inner.st.lock().unwrap().stall_epoch == epoch {
                inner.speak_filler().await;
            }
        });
    }

    fn cancel_stall(&self) {
        self.st.lock().unwrap().stall_epoch += 1;
    }

    async fn speak_filler(&self) {
        if !self.conversation().acknowledge_tasks {
            return;
        }
        let Some(filler) = self.rt.fillers.take() else {
            return;
        };
        let (session_id, turn_id, group) = {
            let mut st = self.st.lock().unwrap();
            if st.user_speaking || st.abort.as_ref().is_some_and(|a| a.aborted()) {
                return;
            }
            let group = format!("companion-filler-{}", super::now_ms());
            st.filler_groups.insert(group.clone());
            (st.session_id.clone(), st.turn_id, group)
        };
        self.send(frame(
            "companion.audio.output",
            json!({ "audio": filler.audio, "format": filler.format, "id": format!("{group}:0"),
                "groupId": group, "isLastChunk": true, "sessionId": session_id, "turnId": turn_id }),
        ))
        .await;
    }

    fn audio_played(&self, id: &str) {
        let group = id.split(':').next().unwrap_or("");
        let mut st = self.st.lock().unwrap();
        if st.filler_groups.remove(group) {
            return;
        }
        if let Some(done) = st.playbacks.remove(group) {
            let _ = done.send(());
        }
    }

    fn enqueue_turn(
        self: &Arc<Self>,
        text: String,
        announcement: bool,
    ) -> BoxFut<'static, Outcome> {
        let inner = self.clone();
        Box::pin(async move {
            let (generation, turn_id) = {
                let st = inner.st.lock().unwrap();
                (st.generation, st.turn_id)
            };
            let outcome = {
                let _queue = inner.turns.lock().await;
                let superseded = announcement && inner.st.lock().unwrap().turn_id != turn_id;
                if !inner.current(generation) || superseded {
                    inner.st.lock().unwrap().running_turn = false;
                    Outcome::Interrupted
                } else {
                    inner.run_turn(&text).await
                }
            };
            if !announcement && inner.current(generation) {
                {
                    let mut st = inner.st.lock().unwrap();
                    let retry = std::mem::take(&mut st.retry_jobs);
                    for job in retry {
                        if !st.pending_jobs.iter().any(|p| p["jobId"] == job["jobId"]) {
                            st.pending_jobs.push(job);
                        }
                    }
                }
                inner.flush_jobs();
            }
            outcome
        })
    }

    async fn run_turn(self: &Arc<Self>, text: &str) -> Outcome {
        let (orchestrator, generation, abort, spoken, conversation) = {
            let mut st = self.st.lock().unwrap();
            let Some(orchestrator) = st.orchestrator.clone() else {
                st.running_turn = false;
                return Outcome::Interrupted;
            };
            st.running_turn = true;
            let abort = Abort::new();
            st.abort = Some(abort.clone());
            st.dispatched_task = false;
            st.tool_failed = false;
            st.spoken = Arc::new(Mutex::new(String::new()));
            (
                orchestrator,
                st.generation,
                abort,
                st.spoken.clone(),
                st.conversation.clone().unwrap_or_default(),
            )
        };
        let (segments, speaker) = self.speaker(abort.clone(), spoken.clone(), &conversation);
        let final_only = !conversation.acknowledge_tasks;
        let mut cutter = SegmentCutter::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let heard_from = spoken.clone();
        let heard = move || heard_from.lock().unwrap().clone();
        let mut guard = orchestrator.lock().await;
        let turn = async {
            let result = guard.turn(text, &heard, abort.clone(), &tx).await;
            drop(tx);
            result
        };
        let consume = async {
            let mut reply = String::new();
            let mut completed = false;
            while let Some(event) = rx.recv().await {
                if abort.aborted() {
                    continue;
                }
                match event {
                    TurnEvent::TextDelta(delta) => {
                        reply.push_str(&delta);
                        if !final_only {
                            for segment in cutter.push(&delta) {
                                let _ = segments.send(segment);
                            }
                        }
                        self.emit_reply(&reply, false).await;
                    }
                    TurnEvent::Completed { reply: full, .. } => {
                        completed = true;
                        if !final_only {
                            reply = full;
                        }
                    }
                    TurnEvent::ToolStarted { .. } => {
                        if final_only {
                            reply.clear();
                        }
                    }
                }
            }
            (reply, completed)
        };
        let (result, (reply, mut completed)) = tokio::join!(turn, consume);
        match result {
            Ok(()) => {
                if !abort.aborted() {
                    let speak_final = {
                        let st = self.st.lock().unwrap();
                        !st.dispatched_task || st.tool_failed
                    };
                    if final_only && speak_final {
                        for segment in cutter.push(&reply) {
                            let _ = segments.send(segment);
                        }
                    }
                    if let Some(rest) = cutter.end() {
                        let _ = segments.send(rest);
                    }
                    self.emit_reply(&reply, true).await;
                }
            }
            Err(error) => {
                completed = false;
                tracing::warn!(reason = error.reason, status = ?error.status, message = %error.message,
                    "Companion turn failed");
                if !abort.aborted() {
                    let line = failure_line(error.reason);
                    self.emit_reply(line, true).await;
                    let _ = segments.send(line.to_string());
                }
            }
        }
        drop(segments);
        self.cancel_stall();
        let speech_failed = speaker.await.unwrap_or(true);
        let heard_text = spoken.lock().unwrap().clone();
        guard.reconcile_last_reply(&heard_text);
        drop(guard);
        self.st.lock().unwrap().running_turn = false;
        if !abort.aborted() {
            self.emit_notebook().await;
        }
        if abort.aborted() || !self.current(generation) {
            return Outcome::Interrupted;
        }
        if !completed || speech_failed {
            return Outcome::Failed;
        }
        if heard_text.is_empty() {
            Outcome::Silent
        } else {
            Outcome::Delivered
        }
    }

    /// The speech stream: segments synthesised in order, each awaiting the client's
    /// playback ack. The task's result says whether any segment failed to speak.
    fn speaker(
        self: &Arc<Self>,
        abort: Arc<Abort>,
        spoken: Arc<Mutex<String>>,
        conversation: &Conversation,
    ) -> (mpsc::UnboundedSender<String>, tokio::task::JoinHandle<bool>) {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let inner = self.clone();
        let speed = conversation.speech_speed.unwrap_or(1.3);
        let interruptible = conversation.interruptible;
        let task = tokio::spawn(async move {
            let speech = crate::voice::service::shared();
            let mut failed = false;
            while let Some(segment) = rx.recv().await {
                if abort.aborted() {
                    continue;
                }
                let text = to_spoken_text(&segment);
                if text.is_empty() {
                    continue;
                }
                let Some(route) = speech.servable(speech.config().voice_tts_route()) else {
                    failed = true;
                    continue;
                };
                let (audio, format) = match speech.synthesize_at(&route, &text, Some(speed)).await {
                    Ok(out) => out,
                    Err(error) => {
                        tracing::warn!(%error, "Companion segment failed to speak");
                        failed = true;
                        continue;
                    }
                };
                if abort.aborted() || audio.is_empty() {
                    continue;
                }
                inner.cancel_stall();
                let group = uuid::Uuid::new_v4().to_string();
                let (done, played) = oneshot::channel();
                let (session_id, turn_id, drop_it) = {
                    let mut st = inner.st.lock().unwrap();
                    let drop_it = st.user_speaking && interruptible;
                    if !drop_it {
                        st.playbacks.insert(group.clone(), done);
                    }
                    (st.session_id.clone(), st.turn_id, drop_it)
                };
                if drop_it {
                    continue;
                }
                inner
                    .send(frame(
                        "companion.audio.output",
                        json!({ "audio": b64(&audio), "format": format, "id": format!("{group}:0"),
                            "groupId": group, "isLastChunk": true, "sessionId": session_id,
                            "turnId": turn_id }),
                    ))
                    .await;
                tokio::select! {
                    _ = tokio::time::timeout(PLAYBACK_WAIT, played) => {}
                    _ = abort.wait() => {}
                }
                inner.st.lock().unwrap().playbacks.remove(&group);
                if !abort.aborted() {
                    let mut heard = spoken.lock().unwrap();
                    if !heard.is_empty() {
                        heard.push(' ');
                    }
                    heard.push_str(&text);
                }
            }
            failed
        });
        (tx, task)
    }

    // ----- speech input -------------------------------------------------------------

    async fn start_vad(self: &Arc<Self>) -> Result<(), String> {
        let speech = crate::voice::service::shared();
        let sidecar = speech
            .sidecar()
            .cloned()
            .ok_or("Companion turn detection is not configured")?;
        let local = speech.config().local.to_json();
        let conversation = self.conversation();
        let endpointing = Endpointing {
            confirm_ms: conversation.interrupt_delay_ms.unwrap_or(120),
            silence_ms: conversation.pause_ms,
        };
        let (session, rate, mut events) = sidecar
            .open_session(&local, "vad", Some(endpointing))
            .await?;
        let input = crate::voice::mode::DEFAULT_INPUT_RATE;
        self.st.lock().unwrap().vad = Some(Vad {
            session: session.clone(),
            vad_rate: rate,
            input_rate: input,
            to_vad: Pcm16MonoResampler::new(input, rate),
            to_stt: Pcm16MonoResampler::new(input, STT_SAMPLE_RATE),
            capturing: false,
            capture: Vec::new(),
            preroll: Default::default(),
        });
        let weak = Arc::downgrade(self);
        let generation = self.st.lock().unwrap().generation;
        let task = tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(inner) = weak.upgrade() else { return };
                if !inner.current(generation) {
                    return;
                }
                inner.on_vad(event, generation).await;
            }
        });
        self.st.lock().unwrap().tasks.push(task);
        Ok(())
    }

    async fn close_vad(&self) {
        let vad = self.st.lock().unwrap().vad.take();
        if let (Some(vad), Some(sidecar)) = (vad, crate::voice::service::shared().sidecar()) {
            sidecar.close_session(&vad.session).await;
        }
    }

    async fn audio_chunk(&self, audio: &str, format: &str) -> Result<(), String> {
        let pcm = unb64(audio)?;
        let (session, for_vad) = {
            let mut st = self.st.lock().unwrap();
            let Some(vad) = st.vad.as_mut() else {
                return Ok(());
            };
            let default = crate::voice::mode::DEFAULT_INPUT_RATE;
            let rate = parse_pcm_rate_from_format(format, Some(default)).unwrap_or(default);
            if rate != vad.input_rate {
                vad.input_rate = rate;
                vad.to_vad = Pcm16MonoResampler::new(rate, vad.vad_rate);
                vad.to_stt = Pcm16MonoResampler::new(rate, STT_SAMPLE_RATE);
            }
            let for_stt = vad.to_stt.process_chunk(&pcm)?;
            if vad.capturing {
                vad.capture.extend_from_slice(&for_stt);
            } else {
                vad.preroll.extend(for_stt);
                let keep = STT_SAMPLE_RATE as usize * 2 * crate::voice::mode::PREROLL_MS / 1000;
                while vad.preroll.len() > keep {
                    vad.preroll.pop_front();
                }
            }
            (vad.session.clone(), vad.to_vad.process_chunk(&pcm)?)
        };
        let sidecar = crate::voice::service::shared()
            .sidecar()
            .cloned()
            .ok_or("no sidecar")?;
        sidecar.append(&session, &for_vad).await
    }

    async fn on_vad(self: &Arc<Self>, event: SessionEvent, generation: u64) {
        match event {
            SessionEvent::SpeechStarted => {
                let interruptible = self.conversation().interruptible;
                {
                    let mut st = self.st.lock().unwrap();
                    st.user_speaking = true;
                    if let Some(vad) = st.vad.as_mut() {
                        vad.capturing = true;
                        vad.capture = vad.preroll.drain(..).collect();
                    }
                }
                if interruptible {
                    self.barge_in();
                }
                self.emit_input_state(interruptible).await;
            }
            SessionEvent::SpeechStopped => {
                let pcm = {
                    let mut st = self.st.lock().unwrap();
                    st.user_speaking = false;
                    st.vad.as_mut().map(|v| {
                        v.capturing = false;
                        std::mem::take(&mut v.capture)
                    })
                };
                self.emit_input_state(false).await;
                self.arm_stall();
                let Some(pcm) = pcm else { return };
                let speech = crate::voice::service::shared();
                let config = speech.config();
                let Some(route) = speech.servable(config.voice_stt_route()) else {
                    return;
                };
                let inner = self.clone();
                let language = config.voice_language.clone();
                tokio::spawn(async move {
                    let result = speech
                        .transcribe(&route, &pcm, STT_SAMPLE_RATE, &language, None, "voice")
                        .await;
                    if !inner.current(generation) {
                        return;
                    }
                    match result {
                        Ok(t) => {
                            let low = t.is_low_confidence == Some(true);
                            let text = if low { "" } else { t.text.trim() };
                            inner.on_final(text).await;
                        }
                        Err(error) => {
                            tracing::error!(%error, "Companion transcription failed");
                            inner.on_final("").await;
                        }
                    }
                });
            }
            SessionEvent::Error(error) => {
                tracing::error!(%error, "Companion voice turn detection failed");
            }
            SessionEvent::Committed(_) | SessionEvent::Transcript(_) => {}
        }
    }

    async fn on_final(self: &Arc<Self>, text: &str) {
        let utterance = {
            let mut st = self.st.lock().unwrap();
            if !text.is_empty() {
                st.pending_user_text.push(text.to_string());
            }
            if st.user_speaking {
                return;
            }
            std::mem::take(&mut st.pending_user_text).join(" ")
        };
        if utterance.is_empty() {
            self.cancel_stall();
            self.flush_jobs();
            return;
        }
        self.emit_transcript(&utterance, true).await;
        self.enqueue_turn(utterance, false).await;
    }

    // ----- frames -------------------------------------------------------------------

    async fn emit_input_state(&self, speaking: bool) {
        let (session_id, turn_id) = self.ids();
        self.send(frame(
            "companion.input.state",
            json!({ "isSpeaking": speaking, "sessionId": session_id, "turnId": turn_id }),
        ))
        .await;
    }

    async fn emit_transcript(&self, text: &str, is_final: bool) {
        let (session_id, turn_id) = self.ids();
        self.send(frame(
            "companion.transcript",
            json!({ "text": text, "isFinal": is_final, "sessionId": session_id, "turnId": turn_id }),
        ))
        .await;
    }

    async fn emit_reply(&self, text: &str, is_final: bool) {
        let (session_id, turn_id) = self.ids();
        self.send(frame(
            "companion.reply",
            json!({ "text": text, "isFinal": is_final, "sessionId": session_id, "turnId": turn_id }),
        ))
        .await;
    }

    async fn emit_notebook(&self) {
        let notebook = self.rt.notebook.get().await.unwrap_or_default();
        self.send(frame(
            "companion.notebook.update",
            json!({ "notebook": notebook::payload(&notebook) }),
        ))
        .await;
    }

    async fn shutdown(&self) {
        self.release();
        let (backend, native, tasks) = {
            let mut st = self.st.lock().unwrap();
            st.generation += 1;
            (
                st.backend.take(),
                st.native.take(),
                std::mem::take(&mut st.tasks),
            )
        };
        self.barge_in();
        for task in tasks {
            task.abort();
        }
        {
            let mut st = self.st.lock().unwrap();
            st.orchestrator = None;
            st.started = false;
            st.pending_jobs.clear();
            st.retry_jobs.clear();
            st.native_handoffs.clear();
            st.native_unspoken.clear();
            st.pending_user_text.clear();
            st.user_speaking = false;
        }
        let cleanup = async {
            if let Some(backend) = backend {
                backend.close().await;
            }
            self.close_vad().await;
            if let Some(native) = native {
                native.close().await;
            }
        };
        let _ = tokio::time::timeout(SHUTDOWN_WAIT, cleanup).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn microphone_audio_is_taken_in_order() {
        use base64::Engine;
        let home = std::env::temp_dir().join(format!("frogg-companion-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let mcp: crate::companion::McpCall = Arc::new(|_| Box::pin(async { None }));
        let rt = Runtime::load(&home, crate::agents::Hub::load(&home), mcp);
        let session = Session::new(Arc::new(rt), mpsc::channel(8).0);
        session.inner.st.lock().unwrap().vad = Some(Vad {
            session: "v".into(),
            vad_rate: STT_SAMPLE_RATE,
            input_rate: STT_SAMPLE_RATE,
            to_vad: Pcm16MonoResampler::new(STT_SAMPLE_RATE, STT_SAMPLE_RATE),
            to_stt: Pcm16MonoResampler::new(STT_SAMPLE_RATE, STT_SAMPLE_RATE),
            capturing: true,
            capture: Vec::new(),
            preroll: Default::default(),
        });
        let chunk = |n: i16| {
            let audio = base64::engine::general_purpose::STANDARD.encode(n.to_le_bytes());
            json!({ "type": "companion.audio.chunk", "audio": audio,
                "format": format!("audio/pcm;rate={STT_SAMPLE_RATE}") })
        };
        for n in 0..500 {
            session.handle(&chunk(n));
        }
        let heard = || {
            let st = session.inner.st.lock().unwrap();
            let bytes = &st.vad.as_ref().unwrap().capture;
            let samples = bytes.chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]]));
            samples.collect::<Vec<_>>()
        };
        for _ in 0..400 {
            if heard().len() == 499 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The resampler keeps the newest sample back.
        assert_eq!(heard(), (0..499).collect::<Vec<i16>>());
        // Audio from before a stop is not heard in the conversation after it.
        session.handle(&chunk(1));
        session.inner.st.lock().unwrap().generation += 1;
        session.handle(&chunk(2));
        session.handle(&chunk(3));
        for _ in 0..400 {
            if heard().len() == 501 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(heard()[499..], [499, 2]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn failure_lines_match_node() {
        assert_eq!(
            failure_line("rate_limit"),
            "I'm being rate limited at the moment. Give me a minute and ask again."
        );
        assert_eq!(
            failure_line("api"),
            "My model just errored out on that one. Try me again."
        );
    }

    #[test]
    fn frames_are_session_wrapped() {
        let f: Value =
            serde_json::from_str(&frame("companion.reply", json!({"text":"hi"}))).unwrap();
        assert_eq!(f["type"], "session");
        assert_eq!(f["message"]["type"], "companion.reply");
    }
}
