//! Native voice mode on a client connection (`FROGG_RS_NATIVE_VOICE=1` with
//! `FROGG_RS_NATIVE_AGENTS=1`). Port of `session/voice/voice-session.ts`,
//! `voice-turn-controller.ts`, `voice-config.ts` and `agent/tts-manager.ts`.
//!
//! `set_voice_mode` puts the voice block in the agent's system prompt (through the
//! agent hub) and opens a voice-activity session on the local speech sidecar. Client
//! audio (`voice_audio_chunk`) feeds the VAD; each utterance, preroll included, is
//! transcribed (OpenAI or local) and sent to the agent as spoken input. The agent's
//! `speak` tool calls, or its final reply when it made none, are synthesized and streamed
//! back as `audio_output`, one chunk per sentence group, each waiting for the client's
//! `audio_played`. Words from the user (barge-in) or `abort_request` stop playback and
//! interrupt the agent; a noise without words only holds back the next sentence.
//!
//! Differences from Node: utterances are transcribed in one batch when the VAD reports
//! the end of speech. With local speech the utterance is also transcribed while it goes on,
//! until it holds words, which is when `voice_input_state` fires and the agent stops, as on
//! Node's first partial transcript. A remote service would charge for each pass, so there both
//! wait for the end of the utterance.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use super::config::{ProviderKind, Route};
use super::models::{self, Unavailable, Use};
use super::openai::STT_SAMPLE_RATE;
use super::resample::{parse_pcm_rate_from_format, Pcm16MonoResampler};
use super::service::{Speech, Transcript};
use super::sidecar::{unb64, SessionEvent};
use crate::agents::{self, Dispatch, Hub};

const VOICE_PROMPT_BLOCK_START: &str = "<frogg_voice_mode>";
const VOICE_PROMPT_BLOCK_END: &str = "</frogg_voice_mode>";
const MAX_TTS_SEGMENT_CHARS: usize = 260;
/// Audio kept from before the VAD calls speech, so the first syllable is not lost. It
/// also covers the VAD's own latency: chunks keep arriving while its verdict is in flight.
pub(crate) const PREROLL_MS: usize = 1500;
/// The longest a sentence waits for the client's `audio_played`.
const PLAYBACK_WAIT: Duration = Duration::from_secs(120);
/// Between two looks for words in the utterance going on.
const WORDS_INTERVAL: Duration = Duration::from_millis(400);
pub(crate) const DEFAULT_INPUT_RATE: u32 = 16_000;

fn enabled_instruction() -> String {
    let name = crate::branding::NAME;
    [
        format!("{name} voice mode is now on."),
        format!("You are the {name} voice assistant."),
        "The user cannot see your chat messages or tool calls.".into(),
        "Always use the speak tool for all user-facing communication.".into(),
        "Before calling any non-speak tool, first call speak with a short acknowledgement of what you heard and what you will do next.".into(),
        "For long-running work, use speak to provide progress updates before and during execution.".into(),
        "Treat the user input as transcribed speech.".into(),
        "If the user intent is clear, proceed without extra confirmation.".into(),
        "If the transcription seems incomplete, cut off, ambiguous, or may contain a non-obvious mistake or misspelling, ask a clarifying question via speak before taking action.".into(),
        "Use concise plain language suitable for speech output.".into(),
    ]
    .join(" ")
}

fn disabled_instruction() -> String {
    let name = crate::branding::NAME;
    format!(
        "{name} voice mode is now off. Ignore any earlier {name} voice mode instructions in this thread."
    )
}

/// `stripVoiceModeSystemPrompt`.
pub fn strip_voice_prompt(existing: Option<&str>) -> Option<String> {
    let mut text = existing?.trim().to_owned();
    while let Some(start) = text.find(VOICE_PROMPT_BLOCK_START) {
        let Some(rel_end) = text[start..].find(VOICE_PROMPT_BLOCK_END) else {
            break;
        };
        let end = start + rel_end + VOICE_PROMPT_BLOCK_END.len();
        text.replace_range(start..end, "");
    }
    let text = text.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// `buildVoiceModeSystemPrompt`.
pub fn build_voice_prompt(existing: Option<&str>, enabled: bool) -> String {
    let instruction = if enabled {
        enabled_instruction()
    } else {
        disabled_instruction()
    };
    let block = format!("{VOICE_PROMPT_BLOCK_START}\n{instruction}\n{VOICE_PROMPT_BLOCK_END}");
    match strip_voice_prompt(existing) {
        Some(base) => format!("{base}\n\n{block}"),
        None => block,
    }
}

/// `wrapSpokenInput`.
pub fn wrap_spoken_input(text: &str) -> String {
    format!(
        "<spoken-input>\n{text}\n</spoken-input>\n<instruction>This message was spoken by the user. Respond using the speak tool only, not normal messages, because the user may not be looking at the chat.</instruction>"
    )
}

/// `isSpeakToolName`: the last alphanumeric token is `speak`.
pub fn is_speak_tool(name: &str) -> bool {
    name.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .rfind(|t| !t.is_empty())
        == Some("speak")
}

fn split_oversized(fragment: &str, max: usize) -> Vec<String> {
    let trimmed = fragment.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.chars().count() <= max {
        return vec![trimmed.to_owned()];
    }
    // Clauses first, then words.
    let mut parts = Vec::new();
    let mut current = String::new();
    for word in trimmed.split_whitespace() {
        let next_len = current.chars().count() + 1 + word.chars().count();
        if !current.is_empty() && next_len > max {
            parts.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
        let clause_end = word.ends_with([',', ';', ':']);
        if clause_end && current.chars().count() > max / 2 {
            parts.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// `splitTextForTts`: sentences, each split further when over the segment limit.
pub fn split_text_for_tts(text: &str) -> Vec<String> {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut sentences = Vec::new();
    let mut start = 0;
    let bytes: Vec<(usize, char)> = normalized.char_indices().collect();
    for (i, (at, c)) in bytes.iter().enumerate() {
        if matches!(c, '.' | '!' | '?') && bytes.get(i + 1).is_some_and(|(_, n)| *n == ' ') {
            sentences.push(&normalized[start..at + c.len_utf8()]);
            start = at + c.len_utf8() + 1;
        }
    }
    if start < normalized.len() {
        sentences.push(&normalized[start..]);
    }
    sentences
        .into_iter()
        .flat_map(|s| split_oversized(s, MAX_TTS_SEGMENT_CHARS))
        .collect()
}

fn activity(kind: &str, content: &str) -> Value {
    json!({ "type": "activity_log", "payload": {
        "id": uuid::Uuid::new_v4().to_string(),
        "timestamp": crate::now_iso8601(),
        "type": kind,
        "content": content,
    }})
}

/// `capabilities.voice` of `server_info` (`buildServerCapabilities` with
/// `buildDictationReadiness` / `buildRealtimeVoiceReadiness` of speech-runtime.ts).
pub fn capability(speech: &Speech) -> Value {
    let models = speech.models_changed().borrow().clone();
    capability_for(&speech.config(), &models, |local| {
        !local || speech.sidecar().is_some()
    })
}

/// Restates `capabilities.voice` on a `server_info` frame.
pub fn patch_server_info(speech: &Speech, text: &str) -> Option<String> {
    let mut frame: Value = serde_json::from_str(text).ok()?;
    let voice = frame.pointer_mut("/message/payload/capabilities/voice")?;
    *voice = capability(speech);
    Some(frame.to_string())
}

/// What a client shows while a feature waits for its models (`resolveCapabilityReason`).
fn models_reason(why: Unavailable) -> String {
    if why.code == "model_download_in_progress" {
        format!("{} Try again in a few minutes.", why.message)
    } else {
        why.message
    }
}

/// `served(is_local)`: whether a route of that kind can be served.
pub(crate) fn capability_for(
    c: &super::config::SpeechConfig,
    models: &models::State,
    served: impl Fn(bool) -> bool,
) -> Value {
    let ready = |route_local: Option<bool>| route_local.is_some_and(&served);
    let local = |r: super::config::Requested| r.provider == ProviderKind::Local;
    let state = |enabled: bool, reason: &str| json!({ "enabled": enabled, "reason": reason });
    let dictation = if !c.dictation_stt.enabled {
        state(false, "Dictation is disabled in daemon config.")
    } else if !ready(
        c.dictation_route()
            .map(|r| matches!(r, super::config::Route::Local)),
    ) {
        state(
            true,
            "Dictation is unavailable: speech-to-text service is not ready.",
        )
    } else if let Some(why) = models.blocked(c, &[Use::Dictation]) {
        state(true, &models_reason(why))
    } else {
        state(true, "")
    };
    let (td, stt, tts) = (c.voice_turn_detection, c.voice_stt, c.voice_tts);
    let voice = if !td.enabled && !stt.enabled && !tts.enabled {
        state(false, "Realtime voice is disabled in daemon config.")
    } else if td.enabled && !(local(td) && served(true)) {
        state(
            true,
            "Realtime voice is unavailable: turn-detection service is not ready.",
        )
    } else if stt.enabled
        && !ready(
            c.voice_stt_route()
                .map(|r| matches!(r, super::config::Route::Local)),
        )
    {
        state(
            true,
            "Realtime voice is unavailable: speech-to-text service is not ready.",
        )
    } else if tts.enabled
        && !ready(
            c.voice_tts_route()
                .map(|r| matches!(r, super::config::Route::Local)),
        )
    {
        state(
            true,
            "Realtime voice is unavailable: text-to-speech service is not ready.",
        )
    } else if let Some(why) = models.blocked(
        c,
        if tts.enabled {
            &[Use::VoiceStt, Use::Tts]
        } else {
            &[Use::VoiceStt]
        },
    ) {
        state(true, &models_reason(why))
    } else {
        state(true, "")
    };
    json!({ "dictation": dictation, "voice": voice })
}

/// Why voice mode cannot start (`SpeechReadinessState` of `speech-runtime.ts`).
pub(crate) fn readiness_error(speech: &Speech) -> Option<Unavailable> {
    let no = |(code, message): (&'static str, &str)| {
        Some(Unavailable {
            code,
            message: message.into(),
            retryable: false,
            missing: Vec::new(),
        })
    };
    let c = speech.config();
    let (td, stt, tts) = (c.voice_turn_detection, c.voice_stt, c.voice_tts);
    if !td.enabled && !stt.enabled && !tts.enabled {
        return no(("disabled", "Realtime voice is disabled in daemon config."));
    }
    // Turn detection is local only (Silero VAD in the sidecar).
    if !td.enabled || td.provider != ProviderKind::Local || speech.sidecar().is_none() {
        return no((
            "turn_detection_unavailable",
            "Realtime voice is unavailable: turn-detection service is not ready.",
        ));
    }
    if speech.servable(c.voice_stt_route()).is_none() {
        return no((
            "stt_unavailable",
            "Realtime voice is unavailable: speech-to-text service is not ready.",
        ));
    }
    if speech.servable(c.voice_tts_route()).is_none() {
        return no((
            "tts_unavailable",
            "Realtime voice is unavailable: text-to-speech service is not ready.",
        ));
    }
    speech.models_blocked(&[Use::VoiceStt, Use::Tts])
}

fn is_uuid(s: &str) -> bool {
    uuid::Uuid::parse_str(s.trim()).is_ok()
}

enum Cmd {
    Msg(Value),
    Vad {
        session: String,
        event: SessionEvent,
    },
    /// Whether the utterance going on holds words yet.
    Words {
        utterance: u64,
        found: bool,
    },
    Transcribed {
        /// The agent was already interrupted for this utterance.
        heard: bool,
        result: Result<Transcript, String>,
    },
    Close,
}

type Playbacks = Arc<Mutex<HashMap<String, oneshot::Sender<()>>>>;

/// One connection's voice mode.
pub struct VoiceMode {
    tx: mpsc::UnboundedSender<Cmd>,
    active: Arc<AtomicBool>,
}

impl VoiceMode {
    pub fn new(speech: Arc<Speech>, hub: Arc<Hub>, emit: mpsc::Sender<Value>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let active = Arc::new(AtomicBool::new(false));
        let (epoch, _) = watch::channel(0u64);
        let actor = Actor {
            speech,
            hub,
            emit,
            tx: tx.clone(),
            active: active.clone(),
            conn: Arc::new(Mutex::new(agents::Conn::default())),
            state: None,
            playbacks: Arc::default(),
            epoch: Arc::new(epoch),
            hold: Arc::new(watch::channel(false).0),
            turn: None,
        };
        tokio::spawn(actor.run(rx));
        Self { tx, active }
    }

    pub fn may_claim(raw: &str) -> bool {
        raw.contains("set_voice_mode")
            || raw.contains("voice_audio_chunk")
            || raw.contains("audio_played")
            || raw.contains("abort_request")
    }

    /// True when the front serves this message; false sends it on to Node.
    pub fn claim(&mut self, message: &Value) -> bool {
        let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
        let take = match kind {
            // The agent lives in the Rust hub, so Node could not find it.
            "set_voice_mode" => true,
            "voice_audio_chunk" | "audio_played" | "abort_request" => {
                self.active.load(Ordering::SeqCst)
            }
            _ => false,
        };
        take && self.tx.send(Cmd::Msg(message.clone())).is_ok()
    }
}

impl Drop for VoiceMode {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Close);
    }
}

struct Active {
    agent_id: String,
    base_prompt: Option<String>,
    vad_session: String,
    vad_rate: u32,
    input_rate: u32,
    to_vad: Pcm16MonoResampler,
    to_stt: Pcm16MonoResampler,
    capturing: bool,
    capture: Vec<u8>,
    preroll: VecDeque<u8>,
    /// Counts utterances, so a late [`Cmd::Words`] is told apart.
    utterance: u64,
    /// The utterance holds words: the agent was interrupted.
    heard: bool,
    /// When to look for words next; None while a transcription runs.
    next_look: Option<Instant>,
    /// The agent's voice-caller registration (`voice::callers`).
    caller_token: u64,
}

struct Actor {
    speech: Arc<Speech>,
    hub: Arc<Hub>,
    emit: mpsc::Sender<Value>,
    tx: mpsc::UnboundedSender<Cmd>,
    active: Arc<AtomicBool>,
    conn: agents::ConnRef,
    state: Option<Active>,
    playbacks: Playbacks,
    /// Bumped to stop the current playback (barge-in, abort, disable).
    epoch: Arc<watch::Sender<u64>>,
    /// True from the start of an utterance until it is transcribed: no new sentence starts.
    hold: Arc<watch::Sender<bool>>,
    turn: Option<tokio::task::JoinHandle<()>>,
}

async fn dispatch(hub: &Arc<Hub>, message: &Value, conn: &agents::ConnRef) -> Vec<Value> {
    match hub.dispatch(message, conn) {
        Dispatch::Now(frames) => frames,
        Dispatch::Later(future) => future.await,
    }
}

impl Actor {
    async fn send(&self, message: Value) {
        let _ = self.emit.send(message).await;
    }

    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Cmd>) {
        while let Some(cmd) = rx.recv().await {
            match cmd {
                Cmd::Close => {
                    self.disable(true).await;
                    return;
                }
                Cmd::Msg(m) => self.on_message(m).await,
                Cmd::Vad { session, event } => {
                    if self
                        .state
                        .as_ref()
                        .is_some_and(|s| s.vad_session == session)
                    {
                        self.on_vad(event).await;
                    }
                }
                Cmd::Words { utterance, found } => self.on_words(utterance, found).await,
                Cmd::Transcribed { heard, result } => self.on_transcript(heard, result).await,
            }
        }
        self.disable(true).await;
    }

    async fn on_message(&mut self, m: Value) {
        let s = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_owned);
        match m.get("type").and_then(Value::as_str).unwrap_or("") {
            "set_voice_mode" => {
                let enabled = m.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                self.set_mode(enabled, s("agentId"), s("requestId")).await;
            }
            "voice_audio_chunk" => {
                let audio = s("audio").unwrap_or_default();
                let format = s("format").unwrap_or_default();
                if let Err(error) = self.on_chunk(&audio, &format).await {
                    tracing::warn!(%error, "voice audio chunk failed");
                }
            }
            "audio_played" => {
                let id = s("id").unwrap_or_default();
                let audio_id = id.split(':').next().unwrap_or("").to_owned();
                if let Some(done) = self.playbacks.lock().unwrap().remove(&audio_id) {
                    let _ = done.send(());
                }
            }
            "abort_request" => self.abort(true).await,
            _ => {}
        }
    }

    async fn respond(
        &self,
        request_id: Option<String>,
        accepted: bool,
        error: Option<String>,
        reason: Option<Unavailable>,
    ) {
        let Some(request_id) = request_id else { return };
        let mut payload = json!({
            "requestId": request_id,
            "enabled": self.state.is_some(),
            "agentId": self.state.as_ref().map(|s| s.agent_id.clone()),
            "accepted": accepted,
            "error": error,
        });
        if let Some(why) = reason {
            payload["reasonCode"] = json!(why.code);
            payload["retryable"] = json!(why.retryable);
            payload["missingModelIds"] = json!(why.missing);
        }
        self.send(json!({ "type": "set_voice_mode_response", "payload": payload }))
            .await;
    }

    async fn set_mode(&mut self, enabled: bool, agent: Option<String>, request_id: Option<String>) {
        if !enabled {
            self.disable(true).await;
            self.respond(request_id, true, None, None).await;
            return;
        }
        if let Some(why) = readiness_error(&self.speech) {
            self.respond(request_id, false, Some(why.message.clone()), Some(why))
                .await;
            return;
        }
        let agent = agent.unwrap_or_default();
        if !is_uuid(&agent) {
            self.respond(
                request_id,
                false,
                Some("set_voice_mode: agentId must be a UUID".into()),
                None,
            )
            .await;
            return;
        }
        if self.state.as_ref().is_some_and(|s| s.agent_id == agent) {
            self.respond(request_id, true, None, None).await;
            return;
        }
        self.disable(true).await;
        match self.enable(&agent).await {
            Ok(()) => self.respond(request_id, true, None, None).await,
            Err(error) => self.respond(request_id, false, Some(error), None).await,
        }
    }

    async fn enable(&mut self, agent: &str) -> Result<(), String> {
        let (agent_id, prompt) = self.hub.system_prompt(agent)?;
        let base = strip_voice_prompt(prompt.as_deref());
        let sidecar = self
            .speech
            .sidecar()
            .cloned()
            .ok_or("Voice turn detection is not configured")?;
        let local = self.speech.config().local.to_json();
        let (session, rate, mut events) = sidecar.open_session(&local, "vad", None).await?;
        if let Err(error) = self
            .hub
            .set_system_prompt(&agent_id, Some(build_voice_prompt(base.as_deref(), true)))
        {
            sidecar.close_session(&session).await;
            return Err(error);
        }
        let tx = self.tx.clone();
        let id = session.clone();
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let cmd = Cmd::Vad {
                    session: id.clone(),
                    event,
                };
                if tx.send(cmd).is_err() {
                    return;
                }
            }
        });
        self.state = Some(Active {
            agent_id,
            base_prompt: base,
            vad_session: session,
            vad_rate: rate,
            input_rate: DEFAULT_INPUT_RATE,
            to_vad: Pcm16MonoResampler::new(DEFAULT_INPUT_RATE, rate),
            to_stt: Pcm16MonoResampler::new(DEFAULT_INPUT_RATE, STT_SAMPLE_RATE),
            capturing: false,
            capture: Vec::new(),
            preroll: VecDeque::new(),
            utterance: 0,
            heard: false,
            next_look: None,
            caller_token: 0,
        });
        // `registerVoiceBridgeForAgent`: the agent's MCP session gets `speak`, and its
        // calls play here.
        let speaker = Speaker {
            speech: self.speech.clone(),
            emit: self.emit.clone(),
            playbacks: self.playbacks.clone(),
            epoch: self.epoch.subscribe(),
            hold: self.hold.subscribe(),
        };
        let speaker = Arc::new(speaker);
        let token = super::callers::register(
            &self.state.as_ref().unwrap().agent_id,
            Arc::new(move |text: String| {
                let speaker = speaker.clone();
                Box::pin(async move {
                    let started = *speaker.epoch.borrow();
                    speaker.speak(&text, started).await;
                })
            }),
        );
        if let Some(state) = self.state.as_mut() {
            state.caller_token = token;
        }
        self.active.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Leaves voice mode; `restore` writes the "voice mode is off" block back.
    async fn disable(&mut self, restore: bool) {
        self.abort(false).await;
        self.hold.send_replace(false);
        self.active.store(false, Ordering::SeqCst);
        let Some(state) = self.state.take() else {
            return;
        };
        super::callers::unregister(&state.agent_id, state.caller_token);
        if let Some(sidecar) = self.speech.sidecar() {
            sidecar.close_session(&state.vad_session).await;
        }
        if restore {
            let prompt = build_voice_prompt(state.base_prompt.as_deref(), false);
            if let Err(error) = self.hub.set_system_prompt(&state.agent_id, Some(prompt)) {
                tracing::warn!(%error, "failed to restore the agent prompt after voice mode");
            }
        }
    }

    /// Stops playback; `interrupt` also cancels the agent's running turn, whoever started it.
    async fn abort(&mut self, interrupt: bool) {
        self.epoch.send_modify(|e| *e += 1);
        for (_, done) in self.playbacks.lock().unwrap().drain() {
            let _ = done.send(());
        }
        let running = self.turn.as_ref().is_some_and(|t| !t.is_finished());
        if let Some(turn) = self.turn.take() {
            turn.abort();
        }
        if let Some(state) = self.state.as_ref().filter(|_| interrupt) {
            let status = self.hub.agent_snapshot(&state.agent_id);
            if running || status.is_some_and(|a| a["status"] == "running") {
                let cancel = json!({ "type": "cancel_agent_request", "agentId": state.agent_id });
                dispatch(&self.hub, &cancel, &self.conn).await;
            }
        }
    }

    async fn on_chunk(&mut self, audio: &str, format: &str) -> Result<(), String> {
        let Some(state) = self.state.as_mut() else {
            return Ok(());
        };
        let rate = parse_pcm_rate_from_format(format, Some(DEFAULT_INPUT_RATE))
            .unwrap_or(DEFAULT_INPUT_RATE);
        if rate != state.input_rate {
            state.input_rate = rate;
            state.to_vad = Pcm16MonoResampler::new(rate, state.vad_rate);
            state.to_stt = Pcm16MonoResampler::new(rate, STT_SAMPLE_RATE);
        }
        let pcm = unb64(audio)?;
        let for_stt = state.to_stt.process_chunk(&pcm)?;
        if state.capturing {
            state.capture.extend_from_slice(&for_stt);
        } else {
            state.preroll.extend(for_stt);
            let keep = STT_SAMPLE_RATE as usize * 2 * PREROLL_MS / 1000;
            while state.preroll.len() > keep {
                state.preroll.pop_front();
            }
        }
        let for_vad = state.to_vad.process_chunk(&pcm)?;
        let session = state.vad_session.clone();
        let sidecar = self.speech.sidecar().cloned().ok_or("no sidecar")?;
        self.look_for_words();
        sidecar.append(&session, &for_vad).await
    }

    /// Transcribes the utterance so far, one pass at a time, until it holds words.
    fn look_for_words(&mut self) {
        let config = self.speech.config();
        let Some(state) = self.state.as_mut() else {
            return;
        };
        if !state.capturing || state.heard || state.next_look.is_none_or(|t| t > Instant::now()) {
            return;
        }
        let Some(route @ Route::Local) = self.speech.servable(config.voice_stt_route()) else {
            return;
        };
        state.next_look = None;
        let (pcm, utterance) = (state.capture.clone(), state.utterance);
        let (speech, tx) = (self.speech.clone(), self.tx.clone());
        let language = config.voice_language.clone();
        tokio::spawn(async move {
            let found = speech
                .transcribe(&route, &pcm, STT_SAMPLE_RATE, &language, None, "voice")
                .await
                .is_ok_and(|t| !spoken_text(&t).is_empty());
            let _ = tx.send(Cmd::Words { utterance, found });
        });
    }

    async fn on_words(&mut self, utterance: u64, found: bool) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        // Over already: its transcript decides.
        if state.utterance != utterance || !state.capturing {
            return;
        }
        state.next_look = Some(Instant::now() + WORDS_INTERVAL);
        if found && !state.heard {
            state.heard = true;
            self.interrupt().await;
        }
    }

    /// Barge-in: the user said something, so stop talking and stop the agent.
    async fn interrupt(&mut self) {
        self.send(json!({ "type": "voice_input_state", "payload": { "isSpeaking": true } }))
            .await;
        self.abort(true).await;
    }

    async fn on_vad(&mut self, event: SessionEvent) {
        tracing::debug!(?event, "voice activity");
        match event {
            SessionEvent::SpeechStarted => {
                if let Some(state) = self.state.as_mut() {
                    state.capturing = true;
                    state.capture = state.preroll.drain(..).collect();
                    state.utterance += 1;
                    state.heard = false;
                    state.next_look = Some(Instant::now());
                }
                // It may be a cough: the agent works on until there are words.
                self.hold.send_replace(true);
                self.look_for_words();
            }
            SessionEvent::SpeechStopped => {
                let Some(state) = self.state.as_mut() else {
                    return;
                };
                state.capturing = false;
                let heard = state.heard;
                let pcm = std::mem::take(&mut state.capture);
                self.send(
                    json!({ "type": "voice_input_state", "payload": { "isSpeaking": false } }),
                )
                .await;
                self.send(activity("system", "Transcribing audio...")).await;
                let config = self.speech.config();
                let Some(route) = self.speech.servable(config.voice_stt_route()) else {
                    let _ = self.tx.send(Cmd::Transcribed {
                        heard,
                        result: Err("Voice speech-to-text is not configured".into()),
                    });
                    return;
                };
                let (speech, tx) = (self.speech.clone(), self.tx.clone());
                let language = config.voice_language.clone();
                tokio::spawn(async move {
                    let result = speech
                        .transcribe(&route, &pcm, STT_SAMPLE_RATE, &language, None, "voice")
                        .await;
                    let _ = tx.send(Cmd::Transcribed { heard, result });
                });
            }
            SessionEvent::Error(error) => {
                tracing::warn!(%error, "voice activity session failed");
                self.send(activity("error", &format!("Voice input failed: {error}")))
                    .await;
                // The VAD session is gone; leave voice mode so the client can re-enable it.
                self.disable(true).await;
            }
            SessionEvent::Committed(_) | SessionEvent::Transcript(_) => {}
        }
    }

    async fn on_transcript(&mut self, heard: bool, result: Result<Transcript, String>) {
        let capturing = self.state.as_ref().is_some_and(|s| s.capturing);
        // Unless the user speaks again, the agent may go on talking.
        if !capturing {
            self.hold.send_replace(false);
        }
        let t = match result {
            Ok(t) => t,
            Err(error) => {
                self.send(activity("error", &format!("Transcription error: {error}")))
                    .await;
                return;
            }
        };
        let text = spoken_text(&t).to_owned();
        let mut payload = json!({
            "text": text,
            "requestId": uuid::Uuid::new_v4().to_string(),
        });
        if let Some(l) = &t.language {
            payload["language"] = json!(l);
        }
        if let Some(d) = t.duration_ms {
            payload["duration"] = json!(d);
        }
        if let Some(a) = t.avg_logprob {
            payload["avgLogprob"] = json!(a);
        }
        if let Some(l) = t.is_low_confidence {
            payload["isLowConfidence"] = json!(l);
        }
        self.send(json!({ "type": "transcription_result", "payload": payload }))
            .await;
        if text.is_empty() {
            return;
        }
        self.send(activity("transcript", &text)).await;
        let Some(agent_id) = self.state.as_ref().map(|s| s.agent_id.clone()) else {
            return;
        };
        if heard {
            self.abort(false).await;
        } else {
            self.interrupt().await;
            if !capturing {
                let done =
                    json!({ "type": "voice_input_state", "payload": { "isSpeaking": false } });
                self.send(done).await;
            }
        }
        let ctx = TurnCtx {
            hub: self.hub.clone(),
            conn: self.conn.clone(),
            speech: self.speech.clone(),
            emit: self.emit.clone(),
            playbacks: self.playbacks.clone(),
            epoch: self.epoch.subscribe(),
            hold: self.hold.subscribe(),
            agent_id,
        };
        self.turn = Some(tokio::spawn(ctx.run(text)));
    }
}

/// What was said; empty for a transcript the service calls likely noise.
fn spoken_text(t: &Transcript) -> &str {
    if t.is_low_confidence == Some(true) {
        ""
    } else {
        t.text.trim()
    }
}

struct TurnCtx {
    hub: Arc<Hub>,
    conn: agents::ConnRef,
    speech: Arc<Speech>,
    emit: mpsc::Sender<Value>,
    playbacks: Playbacks,
    epoch: watch::Receiver<u64>,
    hold: watch::Receiver<bool>,
    agent_id: String,
}

/// The text of a `speak` tool call in an agent event frame, once per call.
fn speak_call(frame: &str, agent_id: &str, seen: &mut HashSet<String>) -> Option<String> {
    let v: Value = serde_json::from_str(frame).ok()?;
    let payload = v.pointer("/message/payload")?;
    if v.pointer("/message/type")?.as_str()? != "agent_stream"
        || payload.get("agentId")?.as_str()? != agent_id
    {
        return None;
    }
    let item = payload.pointer("/event/item")?;
    if item.get("type")?.as_str()? != "tool_call" || !is_speak_tool(item.get("name")?.as_str()?) {
        return None;
    }
    let input = item.pointer("/detail/input")?;
    let input = match input {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        other => other.clone(),
    };
    let text = input.get("text")?.as_str()?.trim().to_owned();
    let call = item
        .get("callId")
        .and_then(Value::as_str)
        .unwrap_or(&text)
        .to_owned();
    (!text.is_empty() && seen.insert(call)).then_some(text)
}

/// What plays text to the client: shared by turns and the MCP `speak` handler.
struct Speaker {
    speech: Arc<Speech>,
    emit: mpsc::Sender<Value>,
    playbacks: Playbacks,
    epoch: watch::Receiver<u64>,
    hold: watch::Receiver<bool>,
}

impl TurnCtx {
    fn speaker(&self) -> Speaker {
        Speaker {
            speech: self.speech.clone(),
            emit: self.emit.clone(),
            playbacks: self.playbacks.clone(),
            epoch: self.epoch.clone(),
            hold: self.hold.clone(),
        }
    }

    async fn speak(&self, text: &str, started: u64) {
        self.speaker().speak(text, started).await;
    }

    /// A `speak` tool call seen in the agent's events: played once, whether it is
    /// this frame or the MCP call that reaches voice mode first.
    async fn say(&self, text: &str, started: u64) {
        match super::callers::speak(&self.agent_id, text, super::callers::Source::Frame) {
            Some(done) => done.await,
            None => self.speak(text, started).await,
        }
    }

    async fn run(self, text: String) {
        let started = *self.epoch.borrow();
        let mut events = self.hub.subscribe();
        let send = json!({
            "type": "send_agent_message_request",
            "requestId": uuid::Uuid::new_v4().to_string(),
            "agentId": self.agent_id,
            "text": wrap_spoken_input(&text),
        });
        let replies = dispatch(&self.hub, &send, &self.conn).await;
        let refused = replies.iter().find_map(|f| {
            let p = f.pointer("/message/payload")?;
            (p.get("accepted") == Some(&json!(false))).then(|| {
                p.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            })
        });
        if let Some(error) = refused {
            let _ = self
                .emit
                .send(activity("error", &format!("Voice message failed: {error}")))
                .await;
            return;
        }
        let wait = json!({
            "type": "wait_for_finish_request",
            "requestId": uuid::Uuid::new_v4().to_string(),
            "agentId": self.agent_id,
        });
        let hub = self.hub.clone();
        let conn = self.conn.clone();
        let mut finished = Box::pin(async move { dispatch(&hub, &wait, &conn).await });
        let mut seen = HashSet::new();
        let mut spoke = false;
        let last = loop {
            tokio::select! {
                frames = &mut finished => {
                    break frames.first().and_then(|f| {
                        f.pointer("/message/payload/lastMessage")?.as_str().map(str::to_owned)
                    });
                }
                event = events.recv() => match event {
                    Ok(event) => {
                        if let Some(say) = speak_call(&event.frame, &self.agent_id, &mut seen) {
                            spoke = true;
                            self.say(&say, started).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                },
            }
        };
        // Speak calls published just before the turn ended.
        while let Ok(event) = events.try_recv() {
            if let Some(say) = speak_call(&event.frame, &self.agent_id, &mut seen) {
                spoke = true;
                self.say(&say, started).await;
            }
        }
        if !spoke {
            if let Some(reply) = last.filter(|t| !t.trim().is_empty()) {
                self.speak(&reply, started).await;
            }
        }
    }
}

impl Speaker {
    fn cancelled(&self, started: u64) -> bool {
        *self.epoch.borrow() != started
    }

    /// `generateAndWaitForPlayback`: one `audio_output` per segment, each awaiting
    /// the client's `audio_played`.
    async fn speak(&self, text: &str, started: u64) {
        let config = self.speech.config();
        let Some(route) = self.speech.servable(config.voice_tts_route()) else {
            let _ = self
                .emit
                .send(activity("error", "Voice text-to-speech is not configured"))
                .await;
            return;
        };
        for segment in split_text_for_tts(text) {
            if self.cancelled(started) {
                return;
            }
            let (audio, format) = match self.speech.synthesize(&route, &segment).await {
                Ok(out) => out,
                Err(error) => {
                    let _ = self
                        .emit
                        .send(activity(
                            "error",
                            &format!("Speech synthesis failed: {error}"),
                        ))
                        .await;
                    return;
                }
            };
            let _ = self.hold.clone().wait_for(|held| !held).await;
            if self.cancelled(started) || audio.is_empty() {
                return;
            }
            let audio_id = uuid::Uuid::new_v4().to_string();
            let (done, played) = oneshot::channel();
            self.playbacks
                .lock()
                .unwrap()
                .insert(audio_id.clone(), done);
            let _ = self
                .emit
                .send(json!({ "type": "audio_output", "payload": {
                    "id": format!("{audio_id}:0"),
                    "groupId": audio_id,
                    "chunkIndex": 0,
                    "isLastChunk": true,
                    "audio": super::sidecar::b64(&audio),
                    "format": format,
                    "isVoiceMode": true,
                }}))
                .await;
            let _ = tokio::time::timeout(PLAYBACK_WAIT, played).await;
            self.playbacks.lock().unwrap().remove(&audio_id);
        }
        if !self.cancelled(started) {
            let _ = self.emit.send(activity("assistant", text)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_reports_node_reasons() {
        let mut c = super::super::config::resolve(None, &Value::Null, &|_| None, true);
        for r in [
            &mut c.dictation_stt,
            &mut c.voice_turn_detection,
            &mut c.voice_stt,
            &mut c.voice_tts,
        ] {
            r.enabled = false;
        }
        let v = capability_for(&c, &models::State::default(), |_| true);
        assert_eq!(
            v,
            json!({
                "dictation": { "enabled": false, "reason": "Dictation is disabled in daemon config." },
                "voice": { "enabled": false, "reason": "Realtime voice is disabled in daemon config." },
            })
        );
        for r in [
            &mut c.dictation_stt,
            &mut c.voice_turn_detection,
            &mut c.voice_stt,
            &mut c.voice_tts,
        ] {
            r.enabled = true;
            r.provider = ProviderKind::Local;
        }
        // Local routes with no sidecar are not ready.
        let v = capability_for(&c, &models::State::default(), |local| !local);
        assert_eq!(
            v["dictation"]["reason"],
            "Dictation is unavailable: speech-to-text service is not ready."
        );
        assert_eq!(
            v["voice"]["reason"],
            "Realtime voice is unavailable: turn-detection service is not ready."
        );
        let v = capability_for(&c, &models::State::default(), |_| true);
        assert_eq!(v["dictation"], json!({ "enabled": true, "reason": "" }));
        assert_eq!(v["voice"], json!({ "enabled": true, "reason": "" }));
    }

    /// A noise without words leaves the agent and its reply alone; words stop both.
    /// Voice mode, on for `agent_id`.
    fn actor(home: &std::path::Path, agent_id: &str) -> (Actor, mpsc::Receiver<Value>) {
        let (emit, sent) = mpsc::channel(64);
        let actor = Actor {
            speech: Speech::start(Some(home.to_path_buf()), None),
            hub: Hub::load(home),
            emit,
            tx: mpsc::unbounded_channel().0,
            active: Arc::default(),
            conn: Arc::new(Mutex::new(agents::Conn::default())),
            state: Some(Active {
                agent_id: agent_id.into(),
                base_prompt: None,
                vad_session: "v".into(),
                vad_rate: 16_000,
                input_rate: 16_000,
                to_vad: Pcm16MonoResampler::new(16_000, 16_000),
                to_stt: Pcm16MonoResampler::new(16_000, STT_SAMPLE_RATE),
                capturing: false,
                capture: Vec::new(),
                preroll: VecDeque::new(),
                utterance: 0,
                heard: false,
                next_look: None,
                caller_token: 0,
            }),
            playbacks: Arc::default(),
            epoch: Arc::new(watch::channel(0).0),
            hold: Arc::new(watch::channel(false).0),
            turn: None,
        };
        (actor, sent)
    }

    fn temp_home() -> std::path::PathBuf {
        let home = std::env::temp_dir().join(format!("frogg-voice-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[tokio::test]
    async fn stop_interrupts_a_turn_that_was_typed() {
        let home = temp_home();
        let (mut actor, _sent) = actor(&home, "a");
        let (hub, conn) = (actor.hub.clone(), actor.conn.clone());
        let created = dispatch(
            &hub,
            &json!({ "type": "create_agent_request", "requestId": "c",
                "config": { "provider": "mock", "cwd": home }, "initialPrompt": "wait for interrupt" }),
            &conn,
        )
        .await;
        let id = created
            .iter()
            .find_map(|f| f.pointer("/message/payload/agent/id"))
            .and_then(Value::as_str)
            .expect("created")
            .to_string();
        actor.state.as_mut().unwrap().agent_id = id.clone();
        let until = |status: &'static str| {
            let (hub, id) = (hub.clone(), id.clone());
            async move {
                for _ in 0..200 {
                    if hub.agent_snapshot(&id).unwrap()["status"] == status {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                panic!("never {status}: {}", hub.agent_snapshot(&id).unwrap());
            }
        };
        until("running").await;
        actor.abort(false).await;
        assert_eq!(hub.agent_snapshot(&id).unwrap()["status"], "running");
        actor.abort(true).await;
        until("idle").await;
        let _ = std::fs::remove_dir_all(home);
    }

    #[tokio::test]
    async fn only_words_interrupt_the_agent() {
        let home = temp_home();
        let (mut actor, mut sent) = actor(&home, "a");
        actor.turn = Some(tokio::spawn(std::future::pending()));
        let mut speaking = || {
            let mut out = Vec::new();
            while let Ok(m) = sent.try_recv() {
                if m["type"] == "voice_input_state" {
                    out.push(m["payload"]["isSpeaking"] == true);
                }
            }
            out
        };
        let said = |text: &str| {
            Ok(Transcript {
                text: text.into(),
                ..Default::default()
            })
        };
        // A cough: the next sentence waits for the verdict, nothing is cancelled.
        actor.on_vad(SessionEvent::SpeechStarted).await;
        assert!(*actor.hold.borrow());
        actor.on_words(1, false).await;
        actor.on_vad(SessionEvent::SpeechStopped).await;
        actor.on_transcript(false, said(" ")).await;
        assert!(!*actor.hold.borrow());
        assert_eq!(*actor.epoch.borrow(), 0);
        assert!(actor.turn.as_ref().is_some_and(|t| !t.is_finished()));
        assert_eq!(speaking(), vec![false]);
        // Words while the user still speaks stop it at once, and only once.
        actor.on_vad(SessionEvent::SpeechStarted).await;
        actor.on_words(1, true).await;
        assert_eq!(*actor.epoch.borrow(), 0, "a look at the last utterance");
        actor.on_words(2, true).await;
        actor.on_words(2, true).await;
        assert_eq!(*actor.epoch.borrow(), 1);
        assert!(actor.turn.is_none());
        assert_eq!(speaking(), vec![true]);
        // Words known only at the end of the utterance.
        actor.turn = Some(tokio::spawn(std::future::pending()));
        actor.on_vad(SessionEvent::SpeechStarted).await;
        actor.on_vad(SessionEvent::SpeechStopped).await;
        actor.on_transcript(false, said("stop")).await;
        assert_eq!(*actor.epoch.borrow(), 2);
        assert_eq!(speaking(), vec![false, true, false]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn voice_prompt_round_trips_like_node() {
        let on = build_voice_prompt(Some("Be nice."), true);
        assert!(on.starts_with("Be nice.\n\n<frogg_voice_mode>\n"));
        assert!(on.ends_with("\n</frogg_voice_mode>"));
        assert_eq!(strip_voice_prompt(Some(&on)).as_deref(), Some("Be nice."));
        let off = build_voice_prompt(Some(&on), false);
        assert!(off.contains("voice mode is now off"));
        assert_eq!(off.matches(VOICE_PROMPT_BLOCK_START).count(), 1);
        assert!(build_voice_prompt(None, true).starts_with(VOICE_PROMPT_BLOCK_START));
        assert_eq!(strip_voice_prompt(Some("  ")), None);
    }

    #[test]
    fn speak_tool_names() {
        assert!(is_speak_tool("speak"));
        assert!(is_speak_tool("mcp__frogg__speak"));
        assert!(is_speak_tool("frogg.speak"));
        assert!(!is_speak_tool("speaker"));
        assert!(!is_speak_tool("speak_now"));
    }

    #[test]
    fn splits_sentences_and_long_text() {
        assert_eq!(
            split_text_for_tts("Hello  there. How are you?  Fine"),
            vec!["Hello there.", "How are you?", "Fine"]
        );
        let long = "word ".repeat(120);
        let parts = split_text_for_tts(&long);
        assert!(parts.len() >= 2);
        assert!(parts
            .iter()
            .all(|p| p.chars().count() <= MAX_TTS_SEGMENT_CHARS));
    }

    #[test]
    fn finds_speak_calls_once() {
        let frame = json!({ "type": "session", "message": { "type": "agent_stream", "payload": {
            "agentId": "a", "event": { "type": "timeline", "item": {
                "type": "tool_call", "name": "mcp__frogg__speak", "callId": "c1",
                "detail": { "type": "unknown", "input": { "text": "Hi there" } }
            }}
        }}})
        .to_string();
        let mut seen = HashSet::new();
        assert_eq!(
            speak_call(&frame, "a", &mut seen).as_deref(),
            Some("Hi there")
        );
        assert_eq!(speak_call(&frame, "a", &mut seen), None);
        assert_eq!(speak_call(&frame, "b", &mut HashSet::new()), None);
    }
}
