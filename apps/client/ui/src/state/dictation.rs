//! Composer dictation: the pure parts (classic `apps/ui/src/hooks/use-dictation*` and
//! `dictation-stream-sender.ts`). The mic delivers float samples at the device rate; [`Chunker`]
//! resamples them to the daemon's 16 kHz, 16-bit PCM and cuts base64 chunks of about a second.
//! [`Phase`] is the button's state machine. Capture lives in `native::mic`, the wiring in
//! `views::chat::dictation`.

use serde_json::Value;

/// The format the daemon's dictation stream takes (`PCM_DICTATION_FORMAT`).
pub const FORMAT: &str = "audio/pcm;rate=16000;bits=16";
pub const RATE: u32 = 16_000;
/// Samples per chunk: about a second, as in classic.
pub const CHUNK_SAMPLES: usize = RATE as usize;

/// Where the dictation is.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Idle,
    /// Asking for the microphone.
    Starting,
    Recording,
    /// Finished; waiting on the daemon's final transcript.
    Transcribing,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ev {
    Start,
    MicReady,
    Stop,
    Cancel,
    Final,
    Error(String),
}

impl Phase {
    /// The next phase; events that make no sense in a phase leave it as it is.
    pub fn step(&self, ev: Ev) -> Phase {
        use Phase::*;
        match (self, ev) {
            (Idle | Failed(_), Ev::Start) => Starting,
            (Starting, Ev::MicReady) => Recording,
            (Recording, Ev::Stop) => Transcribing,
            (Transcribing, Ev::Final) => Idle,
            (_, Ev::Cancel) => Idle,
            (Starting | Recording | Transcribing, Ev::Error(e)) => Failed(e),
            (p, _) => p.clone(),
        }
    }

    pub fn busy(&self) -> bool {
        matches!(
            self,
            Phase::Starting | Phase::Recording | Phase::Transcribing
        )
    }
}

/// Float samples in at any rate, base64 PCM16 chunks out.
pub struct Chunker {
    in_rate: f64,
    /// Fractional read position into the next input block, in input samples.
    pos: f64,
    /// The last input sample of the previous block, for interpolating across blocks.
    prev: f32,
    pending: Vec<i16>,
    chunk: usize,
}

impl Chunker {
    pub fn new(in_rate: f64) -> Self {
        Self::with_chunk(in_rate, CHUNK_SAMPLES)
    }

    pub fn with_chunk(in_rate: f64, chunk: usize) -> Self {
        Self {
            in_rate: if in_rate > 0.0 { in_rate } else { RATE as f64 },
            pos: 0.0,
            prev: 0.0,
            pending: Vec::new(),
            chunk: chunk.max(1),
        }
    }

    /// Feeds one block; returns the whole chunks it completed.
    pub fn push(&mut self, input: &[f32]) -> Vec<String> {
        if input.is_empty() {
            return Vec::new();
        }
        let step = self.in_rate / RATE as f64;
        // Position -1 is `prev`, 0..len is `input`.
        let n = input.len() as f64;
        while self.pos < n - 1.0 + 1e-9 {
            let i = self.pos.floor();
            let frac = (self.pos - i) as f32;
            let at = |k: f64| -> f32 {
                if k < 0.0 {
                    self.prev
                } else {
                    input[(k as usize).min(input.len() - 1)]
                }
            };
            let s = at(i) + (at(i + 1.0) - at(i)) * frac;
            self.pending.push(to_i16(s));
            self.pos += step;
        }
        self.pos -= n;
        self.prev = input[input.len() - 1];
        let mut out = Vec::new();
        while self.pending.len() >= self.chunk {
            let rest = self.pending.split_off(self.chunk);
            out.push(encode(&std::mem::replace(&mut self.pending, rest)));
        }
        out
    }

    /// What is left, as a last short chunk.
    pub fn flush(&mut self) -> Option<String> {
        (!self.pending.is_empty()).then(|| encode(&std::mem::take(&mut self.pending)))
    }
}

fn to_i16(s: f32) -> i16 {
    let s = s.clamp(-1.0, 1.0);
    if s < 0.0 {
        (s * 32768.0) as i16
    } else {
        (s * 32767.0) as i16
    }
}

/// Little-endian PCM16, base64.
pub fn encode(samples: &[i16]) -> String {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    base64(&bytes)
}

pub fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// The transcript spliced into the draft: a space between it and any text before it.
pub fn insert(draft: &str, text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return draft.to_owned();
    }
    if draft.is_empty() || draft.ends_with(char::is_whitespace) {
        format!("{draft}{text}")
    } else {
        format!("{draft} {text}")
    }
}

/// Whether the host offers dictation (`server_info.capabilities.voice.dictation`). An older host
/// that does not report capabilities is taken at its word only when it reports them.
pub fn host_capability(info: &Value) -> Result<(), String> {
    match info.pointer("/capabilities/voice/dictation") {
        Some(cap) if cap["enabled"].as_bool() == Some(true) => Ok(()),
        Some(cap) => Err(cap["reason"]
            .as_str()
            .filter(|r| !r.is_empty())
            .unwrap_or("Dictation is off on this host")
            .to_owned()),
        None => Err("This host does not offer dictation".to_owned()),
    }
}

/// A short user-facing line for a daemon dictation error.
pub fn error_text(payload: &Value) -> String {
    if payload["reasonCode"].as_str() == Some("missing_models")
        || payload["missingModelIds"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    {
        return "The host's speech model is not downloaded yet".to_owned();
    }
    payload["error"]
        .as_str()
        .filter(|e| !e.is_empty())
        .unwrap_or("Dictation failed")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn phases() {
        let p = Phase::Idle.step(Ev::Start);
        assert_eq!(p, Phase::Starting);
        assert_eq!(p.step(Ev::Stop), Phase::Starting);
        let p = p.step(Ev::MicReady);
        assert_eq!(p, Phase::Recording);
        assert!(p.busy());
        let t = p.step(Ev::Stop);
        assert_eq!(t, Phase::Transcribing);
        assert_eq!(t.step(Ev::Final), Phase::Idle);
        assert_eq!(t.step(Ev::Cancel), Phase::Idle);
        let f = p.step(Ev::Error("no mic".into()));
        assert_eq!(f, Phase::Failed("no mic".into()));
        assert!(!f.busy());
        assert_eq!(f.step(Ev::Start), Phase::Starting);
        assert_eq!(Phase::Idle.step(Ev::Error("x".into())), Phase::Idle);
        assert_eq!(Phase::Idle.step(Ev::Final), Phase::Idle);
    }

    #[test]
    fn base64_matches_rfc() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn pcm_is_little_endian_and_clamped() {
        assert_eq!(encode(&[1, -1]), base64(&[1, 0, 0xff, 0xff]));
        assert_eq!(to_i16(2.0), 32767);
        assert_eq!(to_i16(-2.0), -32768);
        assert_eq!(to_i16(0.0), 0);
    }

    fn decoded_len(b64: &str) -> usize {
        let pad = b64.chars().rev().take_while(|c| *c == '=').count();
        (b64.len() / 4 * 3 - pad) / 2
    }

    #[test]
    fn same_rate_chunks_exactly() {
        let mut c = Chunker::with_chunk(16_000.0, 4);
        let out = c.push(&[0.0; 10]);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|s| decoded_len(s) == 4));
        assert_eq!(decoded_len(&c.flush().unwrap()), 2);
        assert!(c.flush().is_none());
    }

    #[test]
    fn downsamples_48k_across_blocks() {
        let mut c = Chunker::new(48_000.0);
        let mut chunks = Vec::new();
        // One second at 48 kHz in ScriptProcessor-sized blocks.
        for _ in 0..(48_000 / 4096) {
            chunks.extend(c.push(&[0.5; 4096]));
        }
        chunks.extend(c.push(&[0.5; 48_000 % 4096]));
        let total: usize = chunks.iter().map(|s| decoded_len(s)).sum::<usize>()
            + c.flush().map(|s| decoded_len(&s)).unwrap_or(0);
        assert!((15_999..=16_001).contains(&total), "{total}");
    }

    #[test]
    fn interpolates_values() {
        let mut c = Chunker::with_chunk(32_000.0, 1000);
        c.push(&[0.0, 0.5, 1.0, 1.0]);
        let s = c.flush().unwrap();
        // Every other sample: 0.0 and 1.0.
        assert_eq!(s, encode(&[0, 32767]));
    }

    #[test]
    fn inserts_with_spacing() {
        assert_eq!(insert("", " hi "), "hi");
        assert_eq!(insert("fix", "this"), "fix this");
        assert_eq!(insert("fix ", "this"), "fix this");
        assert_eq!(insert("fix", "  "), "fix");
    }

    #[test]
    fn capability_and_errors() {
        assert!(host_capability(&json!({})).is_err());
        assert!(host_capability(
            &json!({"capabilities":{"voice":{"dictation":{"enabled":true,"reason":""}}}})
        )
        .is_ok());
        assert_eq!(
            host_capability(
                &json!({"capabilities":{"voice":{"dictation":{"enabled":false,"reason":"No STT"}}}})
            ),
            Err("No STT".into())
        );
        assert_eq!(error_text(&json!({"error":"boom"})), "boom");
        assert_eq!(
            error_text(&json!({"error":"x","missingModelIds":["a"]})),
            "The host's speech model is not downloaded yet"
        );
    }
}
