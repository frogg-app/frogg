//! Port of `dictation/dictation-stream-manager.ts` with the OpenAI STT session
//! (`speech/providers/openai/stt.ts` `createSession`) modelled inline.
//!
//! Sans-IO: every method returns [`DictationOutput`]s. The caller sends `Emit`
//! messages to the session, runs `Commit` transcriptions (WAV via
//! [`super::openai::transcribe`]) and feeds the result back through
//! [`DictationManager::on_transcript`] / [`DictationManager::on_stt_error`], and
//! keeps one timer per dictation id for `ArmTimeout` / `ClearTimeout`, calling
//! [`DictationManager::on_timeout`] when it fires.
//!
//! Not ported: the FROGG_DICTATION_DEBUG recording path (debug chunk writer,
//! persisted WAV, `debugRecordingPath` fields and the `activity_log` message).

use super::openai::STT_SAMPLE_RATE;
use super::resample::{parse_pcm_rate_from_format, pcm16le_peak_abs, Pcm16MonoResampler};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const DEFAULT_FINAL_TIMEOUT_MS: u64 = 10_000;
pub const DEFAULT_AUTO_COMMIT_SECONDS: f64 = 15.0;
/// The least audio worth a live transcript.
const OPEN_SEGMENT_MIN_MS: usize = 400;
const FINAL_TIMEOUT_MAX_MS: u64 = 5 * 60 * 1000;
const FINAL_TIMEOUT_PER_PENDING_SEGMENT_MS: u64 = 15 * 1000;
const FINAL_TIMEOUT_PER_PENDING_AUDIO_SECOND_MS: u64 = 1500;
const FINAL_TIMEOUT_PER_MISSING_SEQ_MS: u64 = 250;
pub const DEFAULT_LANGUAGE: &str = "en";
const DEFAULT_TRANSCRIPTION_PROMPT: &str = "Transcribe only what the speaker says. Do not add words. Preserve punctuation and casing. If the audio is silence or non-speech noise, return an empty transcript.";

/// `FROGG_DICTATION_TRANSCRIPTION_PROMPT` or the built-in prompt.
pub fn transcription_prompt() -> String {
    std::env::var("FROGG_DICTATION_TRANSCRIPTION_PROMPT")
        .unwrap_or_else(|_| DEFAULT_TRANSCRIPTION_PROMPT.to_string())
}

/// JS `Number.parseInt(v, 10)`; `None` stands for NaN.
fn js_parse_int(v: &str) -> Option<i64> {
    let s = v.trim_start();
    let (neg, rest) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let n: i64 = digits.parse().ok()?;
    Some(if neg { -n } else { n })
}

/// `parseNonNegativeNumber` (close to `Number.parseFloat` for plain decimals).
fn parse_non_negative(v: &str) -> Option<f64> {
    let s = v.trim_start();
    let end = s
        .char_indices()
        .take_while(|(i, c)| {
            c.is_ascii_digit() || *c == '.' || (*i == 0 && (*c == '-' || *c == '+'))
        })
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    let mut num = &s[..end];
    // parseFloat stops at a second '.'.
    if let Some(first) = num.find('.') {
        if let Some(second) = num[first + 1..].find('.') {
            num = &num[..first + 1 + second];
        }
    }
    let p: f64 = num.trim_end_matches('.').parse().ok()?;
    (p.is_finite() && p >= 0.0).then_some(p)
}

#[derive(Debug, Clone, PartialEq)]
pub enum DictationOutput {
    /// An outbound session message, exactly as the TS manager emits it.
    Emit(Value),
    /// Transcribe `pcm` (PCM16 mono at 24 kHz) and report back for `segment_id`.
    Commit {
        id: String,
        segment_id: String,
        pcm: Vec<u8>,
    },
    /// (Re)arm the finalization timer for `id`, replacing any existing one.
    ArmTimeout { id: String, ms: u64 },
    /// Cancel the finalization timer for `id`.
    ClearTimeout { id: String },
}

struct StreamState {
    input_format: String,
    resampler: Option<Pcm16MonoResampler>,
    received_chunks: BTreeMap<i64, Vec<u8>>,
    next_seq_to_forward: i64,
    ack_seq: i64,
    auto_commit_bytes: u64,
    bytes_since_commit: u64,
    peak_since_commit: u32,
    committed_segment_ids: Vec<String>,
    /// Insertion-ordered like a JS Map.
    transcripts: Vec<(String, String)>,
    final_transcript_segment_ids: HashSet<String>,
    in_flight_commit_count: u32,
    awaiting_final_commit: bool,
    finish_requested: bool,
    finish_sealed: bool,
    final_seq: Option<i64>,
    timeout_armed: bool,
    // OpenAI STT session.
    stt_pcm: Vec<u8>,
    stt_segment_id: String,
}

impl StreamState {
    fn transcript(&self, seg: &str) -> &str {
        self.transcripts
            .iter()
            .find(|(k, _)| k == seg)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }
    fn set_transcript(&mut self, seg: &str, text: &str) {
        match self.transcripts.iter_mut().find(|(k, _)| k == seg) {
            Some(e) => e.1 = text.to_string(),
            None => self.transcripts.push((seg.to_string(), text.to_string())),
        }
    }
    fn stt_clear(&mut self) {
        self.stt_pcm.clear();
        self.stt_segment_id = new_segment_id();
    }
}

fn new_segment_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn msg(kind: &str, payload: Value) -> DictationOutput {
    DictationOutput::Emit(json!({ "type": kind, "payload": payload }))
}

/// The text so far: the committed segments, then the open one's live transcript.
fn partial(id: &str, state: &StreamState) -> DictationOutput {
    let text = state
        .committed_segment_ids
        .iter()
        .chain([&state.stt_segment_id])
        .map(|s| state.transcript(s))
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string();
    msg(
        "dictation_stream_partial",
        json!({ "dictationId": id, "text": text }),
    )
}

fn is_buffer_too_small_error(message: &str) -> bool {
    message.to_lowercase().contains("buffer too small")
}

pub struct DictationManager {
    has_stt: bool,
    final_timeout_ms: u64,
    auto_commit_seconds: f64,
    /// `None` mirrors a NaN threshold in TS (silence is never cleared).
    silence_peak_threshold: Option<i64>,
    streams: HashMap<String, StreamState>,
    /// Empty-buffer commits whose `transcript("")` the TS session emits asynchronously.
    deferred_empty: Vec<(String, String)>,
}

impl DictationManager {
    /// `final_timeout_ms` defaults to 10000; `auto_commit_seconds` defaults to
    /// FROGG_DICTATION_AUTO_COMMIT_SECONDS, then 15. The silence threshold comes
    /// from FROGG_DICTATION_SILENCE_PEAK_THRESHOLD (default 300).
    pub fn new(
        has_stt: bool,
        final_timeout_ms: Option<u64>,
        auto_commit_seconds: Option<f64>,
    ) -> Self {
        let auto_commit_seconds = auto_commit_seconds
            .or_else(|| {
                std::env::var("FROGG_DICTATION_AUTO_COMMIT_SECONDS")
                    .ok()
                    .and_then(|v| parse_non_negative(&v))
            })
            .unwrap_or(DEFAULT_AUTO_COMMIT_SECONDS);
        let silence_peak_threshold = js_parse_int(
            &std::env::var("FROGG_DICTATION_SILENCE_PEAK_THRESHOLD")
                .unwrap_or_else(|_| "300".into()),
        );
        Self {
            has_stt,
            final_timeout_ms: final_timeout_ms.unwrap_or(DEFAULT_FINAL_TIMEOUT_MS),
            auto_commit_seconds,
            silence_peak_threshold,
            streams: HashMap::new(),
            deferred_empty: Vec::new(),
        }
    }

    pub fn set_silence_peak_threshold(&mut self, threshold: Option<i64>) {
        self.silence_peak_threshold = threshold;
    }

    pub fn is_active(&self, id: &str) -> bool {
        self.streams.contains_key(id)
    }

    fn is_silent(&self, peak: u32) -> bool {
        matches!(self.silence_peak_threshold, Some(t) if (peak as i64) < t)
    }

    pub fn cleanup_all(&mut self) -> Vec<DictationOutput> {
        let mut out = Vec::new();
        let ids: Vec<String> = self.streams.keys().cloned().collect();
        for id in ids {
            self.cleanup(&id, &mut out);
        }
        out
    }

    pub fn start(&mut self, id: &str, format: &str) -> Vec<DictationOutput> {
        let mut out = Vec::new();
        self.cleanup(id, &mut out);
        if !self.has_stt {
            Self::fail(id, "Dictation STT not configured", false, &mut out);
            return out;
        }
        // parsePcmRateFromFormat only yields positive rates, so the TS
        // "Invalid dictation input rate" branch is unreachable.
        let input_rate = parse_pcm_rate_from_format(format, Some(16000)).unwrap_or(16000);
        let output_rate = STT_SAMPLE_RATE;
        let auto_commit_bytes = if self.auto_commit_seconds > 0.0 {
            ((self.auto_commit_seconds * output_rate as f64 * 2.0).round() as u64).max(1)
        } else {
            0
        };
        self.streams.insert(
            id.to_string(),
            StreamState {
                input_format: format.to_string(),
                resampler: (input_rate != output_rate)
                    .then(|| Pcm16MonoResampler::new(input_rate, output_rate)),
                received_chunks: BTreeMap::new(),
                next_seq_to_forward: 0,
                ack_seq: -1,
                auto_commit_bytes,
                bytes_since_commit: 0,
                peak_since_commit: 0,
                committed_segment_ids: Vec::new(),
                transcripts: Vec::new(),
                final_transcript_segment_ids: HashSet::new(),
                in_flight_commit_count: 0,
                awaiting_final_commit: false,
                finish_requested: false,
                finish_sealed: false,
                final_seq: None,
                timeout_armed: false,
                stt_pcm: Vec::new(),
                stt_segment_id: new_segment_id(),
            },
        );
        Self::ack(id, -1, &mut out);
        out
    }

    pub fn chunk(
        &mut self,
        id: &str,
        seq: i64,
        audio_base64: &str,
        format: &str,
    ) -> Vec<DictationOutput> {
        let mut out = Vec::new();
        let Some(state) = self.streams.get_mut(id) else {
            Self::fail(id, "Dictation stream not started", true, &mut out);
            return out;
        };
        if format != state.input_format {
            let m = format!("Mismatched dictation stream format: {format}");
            self.fail_and_cleanup(id, &m, false, &mut out);
            return out;
        }
        if seq < state.next_seq_to_forward {
            Self::ack(id, state.ack_seq, &mut out);
            return out;
        }
        state.received_chunks.entry(seq).or_insert_with(|| {
            // Buffer.from(_, "base64") is lenient; ignore padding and bad input.
            let cleaned: String = audio_base64
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/')
                .collect();
            base64::engine::general_purpose::STANDARD_NO_PAD
                .decode(cleaned.as_bytes())
                .unwrap_or_default()
        });

        loop {
            let state = self.streams.get_mut(id).expect("stream");
            let next = state.next_seq_to_forward;
            let Some(pcm16) = state.received_chunks.remove(&next) else {
                break;
            };
            let resampled = match state.resampler.as_mut() {
                Some(r) => r.process_chunk(&pcm16),
                None => Ok(pcm16),
            };
            let resampled = match resampled.and_then(|r| pcm16le_peak_abs(&r).map(|p| (r, p))) {
                Ok(v) => v,
                Err(e) => {
                    self.fail_and_cleanup(id, &e, true, &mut out);
                    return out;
                }
            };
            let (resampled, peak) = resampled;
            if !resampled.is_empty() {
                state.stt_pcm.extend_from_slice(&resampled);
                state.bytes_since_commit += resampled.len() as u64;
                state.peak_since_commit = state.peak_since_commit.max(peak);
                self.maybe_auto_commit(id, &mut out);
            }
            let Some(state) = self.streams.get_mut(id) else {
                return out;
            };
            state.next_seq_to_forward += 1;
            state.ack_seq = state.next_seq_to_forward - 1;
        }
        if let Some(state) = self.streams.get(id) {
            Self::ack(id, state.ack_seq, &mut out);
        }
        self.maybe_seal(id, &mut out);
        self.maybe_finalize(id, &mut out);
        self.flush_deferred(&mut out);
        out
    }

    pub fn finish(&mut self, id: &str, final_seq: i64) -> Vec<DictationOutput> {
        let mut out = Vec::new();
        let Some(state) = self.streams.get_mut(id) else {
            Self::fail(id, "Dictation stream not started", true, &mut out);
            return out;
        };
        state.finish_requested = true;
        state.final_seq = Some(final_seq);
        if final_seq >= 0
            && state.ack_seq < 0
            && state.next_seq_to_forward == 0
            && state.received_chunks.is_empty()
        {
            let m = format!(
                "Dictation finished (finalSeq={final_seq}) but no audio chunks were received"
            );
            Self::fail(id, &m, true, &mut out);
            self.cleanup(id, &mut out);
            return out;
        }
        self.maybe_seal(id, &mut out);
        self.maybe_finalize(id, &mut out);
        if let Some(state) = self.streams.get_mut(id) {
            let ms = estimate_timeout(state, self.final_timeout_ms);
            state.timeout_armed = true;
            out.push(DictationOutput::ArmTimeout {
                id: id.to_string(),
                ms,
            });
            out.push(msg(
                "dictation_stream_finish_accepted",
                json!({ "dictationId": id, "timeoutMs": ms }),
            ));
        }
        self.flush_deferred(&mut out);
        out
    }

    pub fn cancel(&mut self, id: &str) -> Vec<DictationOutput> {
        let mut out = Vec::new();
        self.cleanup(id, &mut out);
        out
    }

    /// The audio spoken since the last commit, for a live transcript: `(segment, pcm)`. None
    /// while there is too little of it, only silence, or once the stream is finishing.
    pub fn open_segment(&self, id: &str) -> Option<(String, Vec<u8>)> {
        let state = self.streams.get(id)?;
        let enough = STT_SAMPLE_RATE as usize * 2 * OPEN_SEGMENT_MIN_MS / 1000;
        (!state.finish_requested
            && state.stt_pcm.len() >= enough
            && !self.is_silent(state.peak_since_commit))
        .then(|| (state.stt_segment_id.clone(), state.stt_pcm.clone()))
    }

    /// The live transcript of an open segment, shown after the committed text. One that arrives
    /// after its segment was committed or dropped is ignored.
    pub fn on_open_transcript(
        &mut self,
        id: &str,
        segment: &str,
        text: &str,
    ) -> Vec<DictationOutput> {
        let Some(state) = self.streams.get_mut(id) else {
            return Vec::new();
        };
        if state.finish_requested
            || state.stt_segment_id != segment
            || state.transcript(segment) == text
        {
            return Vec::new();
        }
        state.set_transcript(segment, text);
        vec![partial(id, state)]
    }

    /// The session's `committed` event. Applied internally whenever a `Commit` is
    /// produced; public for completeness.
    pub fn on_committed(&mut self, id: &str, segment: &str) -> Vec<DictationOutput> {
        let mut out = Vec::new();
        self.apply_committed(id, segment, &mut out);
        self.flush_deferred(&mut out);
        out
    }

    /// The session's `transcript` event for a committed segment.
    pub fn on_transcript(
        &mut self,
        id: &str,
        segment: &str,
        text: &str,
        is_final: bool,
    ) -> Vec<DictationOutput> {
        let mut out = Vec::new();
        self.apply_transcript(id, segment, text, is_final, &mut out);
        self.flush_deferred(&mut out);
        out
    }

    /// The session's `error` event (a failed transcription of `segment`).
    /// Errors for segments this stream never committed are stale and ignored.
    pub fn on_stt_error(&mut self, id: &str, segment: &str, message: &str) -> Vec<DictationOutput> {
        let mut out = Vec::new();
        let Some(state) = self.streams.get_mut(id) else {
            return out;
        };
        if !state.committed_segment_ids.iter().any(|s| s == segment) {
            return out;
        }
        if state.finish_requested && is_buffer_too_small_error(message) {
            if state.in_flight_commit_count > 0 {
                state.in_flight_commit_count -= 1;
            }
            state.awaiting_final_commit = false;
            self.maybe_finalize(id, &mut out);
        } else {
            self.fail_and_cleanup(id, message, true, &mut out);
        }
        self.flush_deferred(&mut out);
        out
    }

    pub fn on_timeout(&mut self, id: &str) -> Vec<DictationOutput> {
        let mut out = Vec::new();
        if self.streams.get(id).is_some_and(|s| s.timeout_armed) {
            self.fail_and_cleanup(
                id,
                "Timed out waiting for final transcription",
                true,
                &mut out,
            );
        }
        out
    }

    // ---- internals ----

    fn ack(id: &str, ack_seq: i64, out: &mut Vec<DictationOutput>) {
        out.push(msg(
            "dictation_stream_ack",
            json!({ "dictationId": id, "ackSeq": ack_seq }),
        ));
    }

    fn fail(id: &str, error: &str, retryable: bool, out: &mut Vec<DictationOutput>) {
        out.push(msg(
            "dictation_stream_error",
            json!({ "dictationId": id, "error": error, "retryable": retryable }),
        ));
    }

    fn fail_and_cleanup(
        &mut self,
        id: &str,
        error: &str,
        retryable: bool,
        out: &mut Vec<DictationOutput>,
    ) {
        Self::fail(id, error, retryable, out);
        self.cleanup(id, out);
    }

    fn cleanup(&mut self, id: &str, out: &mut Vec<DictationOutput>) {
        if let Some(state) = self.streams.remove(id) {
            if state.timeout_armed {
                out.push(DictationOutput::ClearTimeout { id: id.to_string() });
            }
        }
        self.deferred_empty.retain(|(d, _)| d != id);
    }

    fn flush_deferred(&mut self, out: &mut Vec<DictationOutput>) {
        while !self.deferred_empty.is_empty() {
            let (id, seg) = self.deferred_empty.remove(0);
            self.apply_transcript(&id, &seg, "", true, out);
        }
    }

    fn maybe_auto_commit(&mut self, id: &str, out: &mut Vec<DictationOutput>) {
        let silent;
        {
            let Some(state) = self.streams.get(id) else {
                return;
            };
            if state.finish_requested
                || state.auto_commit_bytes == 0
                || state.bytes_since_commit < state.auto_commit_bytes
            {
                return;
            }
            silent = self.is_silent(state.peak_since_commit);
        }
        let state = self.streams.get_mut(id).expect("stream");
        if silent {
            state.stt_clear();
            state.bytes_since_commit = 0;
            state.peak_since_commit = 0;
            return;
        }
        self.request_commit(id, out);
    }

    /// `requestDictationCommit` + the OpenAI session's `commit()`.
    fn request_commit(&mut self, id: &str, out: &mut Vec<DictationOutput>) {
        let Some(state) = self.streams.get_mut(id) else {
            return;
        };
        state.bytes_since_commit = 0;
        state.peak_since_commit = 0;
        state.in_flight_commit_count += 1;
        let segment_id = std::mem::replace(&mut state.stt_segment_id, new_segment_id());
        let pcm = std::mem::take(&mut state.stt_pcm);
        if pcm.is_empty() {
            self.deferred_empty
                .push((id.to_string(), segment_id.clone()));
        } else {
            out.push(DictationOutput::Commit {
                id: id.to_string(),
                segment_id: segment_id.clone(),
                pcm,
            });
        }
        // The TS session emits `committed` synchronously from commit().
        self.apply_committed(id, &segment_id, out);
    }

    fn apply_committed(&mut self, id: &str, segment: &str, out: &mut Vec<DictationOutput>) {
        let Some(state) = self.streams.get_mut(id) else {
            return;
        };
        if state.in_flight_commit_count > 0 {
            state.in_flight_commit_count -= 1;
        }
        state.committed_segment_ids.push(segment.to_string());
        if state.finish_requested && state.awaiting_final_commit {
            state.awaiting_final_commit = false;
        }
        self.maybe_finalize(id, out);
    }

    fn apply_transcript(
        &mut self,
        id: &str,
        segment: &str,
        text: &str,
        is_final: bool,
        out: &mut Vec<DictationOutput>,
    ) {
        let Some(state) = self.streams.get_mut(id) else {
            return;
        };
        if !state.committed_segment_ids.iter().any(|s| s == segment) {
            // Stale (from a previous stream under the same id).
            return;
        }
        state.set_transcript(segment, text);
        if is_final {
            state
                .final_transcript_segment_ids
                .insert(segment.to_string());
        }
        if state.finish_requested && state.awaiting_final_commit && is_final {
            state.awaiting_final_commit = false;
        }
        out.push(partial(id, state));
        self.maybe_seal(id, out);
        self.maybe_finalize(id, out);
    }

    fn maybe_seal(&mut self, id: &str, out: &mut Vec<DictationOutput>) {
        let silent;
        {
            let Some(state) = self.streams.get(id) else {
                return;
            };
            let Some(final_seq) = state.final_seq else {
                return;
            };
            if !state.finish_requested || state.ack_seq < final_seq || state.finish_sealed {
                return;
            }
            silent = self.is_silent(state.peak_since_commit);
        }
        let state = self.streams.get_mut(id).expect("stream");
        if state.bytes_since_commit > 0 {
            if silent {
                state.stt_clear();
                state.bytes_since_commit = 0;
                state.peak_since_commit = 0;
                state.awaiting_final_commit = false;
            } else {
                state.awaiting_final_commit = true;
                self.request_commit(id, out);
            }
        } else {
            state.awaiting_final_commit = false;
        }
        if let Some(state) = self.streams.get_mut(id) {
            state.finish_sealed = true;
        }
    }

    fn maybe_finalize(&mut self, id: &str, out: &mut Vec<DictationOutput>) {
        let Some(state) = self.streams.get_mut(id) else {
            return;
        };
        let Some(final_seq) = state.final_seq else {
            return;
        };
        if !state.finish_requested
            || state.ack_seq < final_seq
            || state.awaiting_final_commit
            || state.in_flight_commit_count > 0
        {
            return;
        }
        // dropUncommittedNonFinalTranscripts
        let committed: HashSet<String> = state.committed_segment_ids.iter().cloned().collect();
        let finals = &state.final_transcript_segment_ids;
        state
            .transcripts
            .retain(|(k, _)| committed.contains(k) || finals.contains(k));

        let mut ordered = state.committed_segment_ids.clone();
        for (k, _) in &state.transcripts {
            if !committed.contains(k) {
                ordered.push(k.clone());
            }
        }
        let text = if ordered.is_empty() {
            String::new()
        } else {
            if !ordered
                .iter()
                .all(|s| state.final_transcript_segment_ids.contains(s))
            {
                return;
            }
            ordered
                .iter()
                .map(|s| state.transcript(s))
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_string()
        };
        out.push(msg(
            "dictation_stream_final",
            json!({ "dictationId": id, "text": text }),
        ));
        self.cleanup(id, out);
    }
}

fn estimate_timeout(state: &StreamState, final_timeout_ms: u64) -> u64 {
    let bytes_per_second = (STT_SAMPLE_RATE as u64 * 2).max(1);
    let pending_committed = state
        .committed_segment_ids
        .iter()
        .filter(|s| !state.final_transcript_segment_ids.contains(*s))
        .count() as u64;
    let pending_segments = pending_committed + state.in_flight_commit_count as u64;
    let pending_audio_seconds = state.bytes_since_commit.div_ceil(bytes_per_second);
    let missing = state
        .final_seq
        .map(|f| (f - state.ack_seq).max(0) as u64)
        .unwrap_or(0);
    let extra = pending_segments * FINAL_TIMEOUT_PER_PENDING_SEGMENT_MS
        + pending_audio_seconds * FINAL_TIMEOUT_PER_PENDING_AUDIO_SECOND_MS
        + missing * FINAL_TIMEOUT_PER_MISSING_SEQ_MS;
    final_timeout_ms.max(FINAL_TIMEOUT_MAX_MS.min(final_timeout_ms + extra))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FMT: &str = "audio/pcm;rate=24000";

    fn b64(pcm: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(pcm)
    }
    fn tone(samples: usize, amp: i16) -> Vec<u8> {
        (0..samples)
            .flat_map(|i| (if i % 2 == 0 { amp } else { -amp }).to_le_bytes())
            .collect()
    }
    fn emits(out: &[DictationOutput]) -> Vec<String> {
        out.iter()
            .filter_map(|o| match o {
                DictationOutput::Emit(v) => Some(v.to_string()),
                _ => None,
            })
            .collect()
    }
    fn commits(out: &[DictationOutput]) -> Vec<(String, usize)> {
        out.iter()
            .filter_map(|o| match o {
                DictationOutput::Commit {
                    segment_id, pcm, ..
                } => Some((segment_id.clone(), pcm.len())),
                _ => None,
            })
            .collect()
    }
    fn mgr() -> DictationManager {
        let mut m = DictationManager::new(true, None, Some(15.0));
        m.set_silence_peak_threshold(Some(300));
        m
    }

    #[test]
    fn start_acks_minus_one() {
        let mut m = mgr();
        assert_eq!(
            emits(&m.start("d", FMT)),
            vec![r#"{"type":"dictation_stream_ack","payload":{"dictationId":"d","ackSeq":-1}}"#]
        );
    }

    #[test]
    fn no_stt_configured() {
        let mut m = DictationManager::new(false, None, None);
        assert_eq!(
            emits(&m.start("d", FMT)),
            vec![
                r#"{"type":"dictation_stream_error","payload":{"dictationId":"d","error":"Dictation STT not configured","retryable":false}}"#
            ]
        );
    }

    #[test]
    fn chunk_without_start() {
        let mut m = mgr();
        assert_eq!(
            emits(&m.chunk("d", 0, "", FMT)),
            vec![
                r#"{"type":"dictation_stream_error","payload":{"dictationId":"d","error":"Dictation stream not started","retryable":true}}"#
            ]
        );
    }

    #[test]
    fn in_order_out_of_order_and_duplicate() {
        let mut m = mgr();
        m.start("d", FMT);
        let c = b64(&tone(10, 1000));
        assert!(emits(&m.chunk("d", 0, &c, FMT))[0].contains(r#""ackSeq":0"#));
        assert!(emits(&m.chunk("d", 2, &c, FMT))[0].contains(r#""ackSeq":0"#));
        assert!(emits(&m.chunk("d", 1, &c, FMT))[0].contains(r#""ackSeq":2"#));
        assert!(emits(&m.chunk("d", 1, &c, FMT))[0].contains(r#""ackSeq":2"#));
    }

    #[test]
    fn format_mismatch_fails_and_cleans_up() {
        let mut m = mgr();
        m.start("d", FMT);
        assert_eq!(
            emits(&m.chunk("d", 0, "", "audio/pcm;rate=16000")),
            vec![
                r#"{"type":"dictation_stream_error","payload":{"dictationId":"d","error":"Mismatched dictation stream format: audio/pcm;rate=16000","retryable":false}}"#
            ]
        );
        assert!(!m.is_active("d"));
    }

    #[test]
    fn finish_with_no_chunks() {
        let mut m = mgr();
        m.start("d", FMT);
        assert_eq!(
            emits(&m.finish("d", 3)),
            vec![
                r#"{"type":"dictation_stream_error","payload":{"dictationId":"d","error":"Dictation finished (finalSeq=3) but no audio chunks were received","retryable":true}}"#
            ]
        );
        assert!(!m.is_active("d"));
    }

    #[test]
    fn finish_empty_final_seq_minus_one() {
        let mut m = mgr();
        m.start("d", FMT);
        let out = m.finish("d", -1);
        assert_eq!(
            emits(&out),
            vec![r#"{"type":"dictation_stream_final","payload":{"dictationId":"d","text":""}}"#]
        );
    }

    #[test]
    fn silence_tail_cleared_final_empty() {
        let mut m = mgr();
        m.start("d", FMT);
        m.chunk("d", 0, &b64(&tone(100, 10)), FMT);
        let out = m.finish("d", 0);
        assert!(commits(&out).is_empty());
        assert_eq!(
            emits(&out),
            vec![r#"{"type":"dictation_stream_final","payload":{"dictationId":"d","text":""}}"#]
        );
        assert!(!m.is_active("d"));
    }

    #[test]
    fn single_commit_final_text() {
        let mut m = mgr();
        m.start("d", FMT);
        m.chunk("d", 0, &b64(&tone(100, 5000)), FMT);
        let out = m.finish("d", 0);
        let c = commits(&out);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].1, 200);
        assert!(out.contains(&DictationOutput::ArmTimeout {
            id: "d".into(),
            ms: 25_000
        }));
        assert_eq!(
            emits(&out),
            vec![
                r#"{"type":"dictation_stream_finish_accepted","payload":{"dictationId":"d","timeoutMs":25000}}"#
            ]
        );
        let out = m.on_transcript("d", &c[0].0, " hello world ", true);
        assert_eq!(
            emits(&out),
            vec![
                r#"{"type":"dictation_stream_partial","payload":{"dictationId":"d","text":"hello world"}}"#,
                r#"{"type":"dictation_stream_final","payload":{"dictationId":"d","text":"hello world"}}"#
            ]
        );
        assert!(out.contains(&DictationOutput::ClearTimeout { id: "d".into() }));
        assert!(!m.is_active("d"));
    }

    #[test]
    fn auto_commit_and_ordered_final() {
        let mut m = DictationManager::new(true, None, Some(0.001)); // 48 bytes
        m.set_silence_peak_threshold(Some(300));
        m.start("d", FMT);
        let c1 = commits(&m.chunk("d", 0, &b64(&tone(30, 4000)), FMT));
        assert_eq!(c1.len(), 1);
        assert_eq!(c1[0].1, 60);
        // Silent auto-commit window is cleared, not committed.
        assert!(commits(&m.chunk("d", 1, &b64(&tone(30, 5)), FMT)).is_empty());
        m.chunk("d", 2, &b64(&tone(10, 4000)), FMT);
        let out = m.finish("d", 2);
        let c2 = commits(&out);
        assert_eq!(c2.len(), 1);
        assert_eq!(c2[0].1, 20);
        // Second segment answers first; final waits for both, ordered by commit.
        let out = m.on_transcript("d", &c2[0].0, "world", true);
        assert_eq!(
            emits(&out),
            vec![
                r#"{"type":"dictation_stream_partial","payload":{"dictationId":"d","text":"world"}}"#
            ]
        );
        let out = m.on_transcript("d", &c1[0].0, "hello", true);
        assert!(emits(&out)
            .contains(&r#"{"type":"dictation_stream_final","payload":{"dictationId":"d","text":"hello world"}}"#.to_string()));
    }

    #[test]
    fn open_segment_shows_text_before_the_commit() {
        let text = |out: &[DictationOutput]| match out {
            [DictationOutput::Emit(v)] => v["payload"]["text"].as_str().unwrap().to_owned(),
            other => panic!("{other:?}"),
        };
        let mut m = DictationManager::new(true, None, Some(1.0));
        m.set_silence_peak_threshold(Some(300));
        m.start("d", FMT);
        let half = b64(&tone(12_000, 4000));
        m.chunk("d", 0, &b64(&tone(2_400, 4000)), FMT);
        assert!(m.open_segment("d").is_none(), "too short");
        m.chunk("d", 1, &half, FMT);
        let (first, pcm) = m.open_segment("d").unwrap();
        assert_eq!(pcm.len(), 28_800);
        assert_eq!(text(&m.on_open_transcript("d", &first, "hello")), "hello");
        assert!(m.on_open_transcript("d", &first, "hello").is_empty());
        // Committed: a late live transcript is dropped, the text stays until the final one.
        assert_eq!(commits(&m.chunk("d", 2, &half, FMT))[0].0, first);
        assert!(m.on_open_transcript("d", &first, "late").is_empty());
        m.chunk("d", 3, &half, FMT);
        let (second, _) = m.open_segment("d").unwrap();
        assert_eq!(
            text(&m.on_open_transcript("d", &second, "wor")),
            "hello wor"
        );
        assert_eq!(
            text(&m.on_transcript("d", &first, "Hello,", true)),
            "Hello, wor"
        );
        m.finish("d", 3);
        assert!(m.open_segment("d").is_none());
        assert!(m.on_open_transcript("d", &second, "x").is_empty());
        // Silence is not transcribed.
        m.start("s", FMT);
        m.chunk("s", 0, &b64(&tone(12_000, 10)), FMT);
        assert!(m.open_segment("s").is_none());
    }

    #[test]
    fn timeout_fails() {
        let mut m = mgr();
        m.start("d", FMT);
        m.chunk("d", 0, &b64(&tone(10, 5000)), FMT);
        m.finish("d", 0);
        let out = m.on_timeout("d");
        assert_eq!(
            emits(&out),
            vec![
                r#"{"type":"dictation_stream_error","payload":{"dictationId":"d","error":"Timed out waiting for final transcription","retryable":true}}"#
            ]
        );
        assert!(!m.is_active("d"));
        assert!(m.on_timeout("d").is_empty());
    }

    #[test]
    fn missing_chunks_extend_timeout_and_resample() {
        let mut m = mgr();
        m.start("d", "audio/pcm;rate=16000");
        m.chunk("d", 0, &b64(&tone(160, 5000)), "audio/pcm;rate=16000");
        let out = m.finish("d", 4);
        // 4 missing seqs * 250, 1 pending audio second * 1500.
        assert!(out.contains(&DictationOutput::ArmTimeout {
            id: "d".into(),
            ms: 12_500
        }));
    }

    #[test]
    fn stt_error_fails_unless_buffer_too_small() {
        let mut m = mgr();
        m.start("d", FMT);
        m.chunk("d", 0, &b64(&tone(10, 5000)), FMT);
        let seg = commits(&m.finish("d", 0))[0].0.clone();
        let out = m.on_stt_error("d", &seg, "STT transcription failed: Buffer too small");
        // Treated as an empty segment: committed id without transcript never becomes final.
        assert!(emits(&out).is_empty());
        let out = m.on_stt_error("d", &seg, "STT transcription failed: boom");
        assert_eq!(
            emits(&out),
            vec![
                r#"{"type":"dictation_stream_error","payload":{"dictationId":"d","error":"STT transcription failed: boom","retryable":true}}"#
            ]
        );
    }

    #[test]
    fn parse_helpers() {
        assert_eq!(js_parse_int("300"), Some(300));
        assert_eq!(js_parse_int("12abc"), Some(12));
        assert_eq!(js_parse_int("abc"), None);
        assert_eq!(parse_non_negative("2.5s"), Some(2.5));
        assert_eq!(parse_non_negative("-1"), None);
        assert_eq!(parse_non_negative("x"), None);
    }
}
