//! Port of `agent/pcm16-resampler.ts` and the PCM helpers in `speech/audio.ts`.
//! Byte-identical to the TS implementation (f32 sample storage, f64 interpolation,
//! JS `Math.round` semantics).

/// Streaming linear-interpolation resampler for mono PCM16LE.
pub struct Pcm16MonoResampler {
    step: f64,
    pos: f64,
    carry_sample: Option<i16>,
}

/// JS `Math.round`: halves round towards +infinity.
fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 {
        f + 1.0
    } else {
        f
    }
}

impl Pcm16MonoResampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        Self {
            step: input_rate as f64 / output_rate as f64,
            pos: 0.0,
            carry_sample: None,
        }
    }

    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.carry_sample = None;
    }

    pub fn process_chunk(&mut self, pcm16le: &[u8]) -> Result<Vec<u8>, String> {
        if pcm16le.is_empty() {
            return Ok(Vec::new());
        }
        if pcm16le.len() % 2 != 0 {
            return Err(format!(
                "PCM16 chunk byteLength must be even, got {}",
                pcm16le.len()
            ));
        }
        let chunk: Vec<i16> = pcm16le
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        let src_len = chunk.len() + usize::from(self.carry_sample.is_some());
        if src_len < 2 {
            if let Some(&last) = chunk.last() {
                self.carry_sample = Some(last);
            }
            return Ok(Vec::new());
        }
        let mut src: Vec<f32> = Vec::with_capacity(src_len);
        if let Some(c) = self.carry_sample {
            src.push(c as f32 / 32768.0);
        }
        src.extend(chunk.iter().map(|&s| s as f32 / 32768.0));

        let mut out = Vec::new();
        let max_pos = (src.len() - 1) as f64;
        while self.pos < max_pos {
            let i = self.pos.floor() as usize;
            let frac = self.pos - i as f64;
            let s0 = src[i] as f64;
            let s1 = src[i + 1] as f64;
            let sample = s0 + (s1 - s0) * frac;
            let clamped = sample.clamp(-1.0, 1.0);
            let v = js_round(clamped * 32767.0) as i16;
            out.extend_from_slice(&v.to_le_bytes());
            self.pos += self.step;
        }
        self.carry_sample = chunk.last().copied();
        self.pos -= max_pos;
        if self.pos < 0.0 {
            self.pos = 0.0;
        }
        Ok(out)
    }
}

/// `parsePcmRateFromFormat`: reads `rate=N` from a format string like `audio/pcm;rate=16000`.
pub fn parse_pcm_rate_from_format(format: &str, fallback: Option<u32>) -> Option<u32> {
    let lower = format.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let is_sep = |c: u8| c == b';' || c == b',' || c.is_ascii_whitespace();
    let mut start = 0;
    while let Some(off) = lower[start..].find("rate") {
        let at = start + off;
        start = at + 1;
        if at > 0 && !is_sep(bytes[at - 1]) {
            continue;
        }
        let mut j = at + 4;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'=' {
            continue;
        }
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        let d0 = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j == d0 || (j < bytes.len() && !is_sep(bytes[j])) {
            continue;
        }
        return match lower[d0..j].parse::<u64>() {
            Ok(r) if r > 0 && r <= u32::MAX as u64 => Some(r as u32),
            _ => fallback,
        };
    }
    fallback
}

/// `pcm16lePeakAbs`: largest absolute sample value (−32768 yields 32768).
pub fn pcm16le_peak_abs(pcm16le: &[u8]) -> Result<u32, String> {
    if pcm16le.len() % 2 != 0 {
        return Err(format!(
            "PCM16 chunk byteLength must be even, got {}",
            pcm16le.len()
        ));
    }
    let mut peak = 0u32;
    for b in pcm16le.chunks_exact(2) {
        let abs = (i16::from_le_bytes([b[0], b[1]]) as i32).unsigned_abs();
        if abs > peak {
            peak = abs;
            if peak >= 32767 {
                break;
            }
        }
    }
    Ok(peak)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    #[test]
    fn byte_exact_against_ts_vectors() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/voice/resample.json"
        );
        let cases: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD;
        for case in cases.as_array().unwrap() {
            let mut r = Pcm16MonoResampler::new(
                case["inputRate"].as_u64().unwrap() as u32,
                case["outputRate"].as_u64().unwrap() as u32,
            );
            let chunks = case["chunks"].as_array().unwrap();
            let outs = case["outputs"].as_array().unwrap();
            for (c, o) in chunks.iter().zip(outs) {
                let input = b64.decode(c.as_str().unwrap()).unwrap();
                let expected = b64.decode(o.as_str().unwrap()).unwrap();
                assert_eq!(r.process_chunk(&input).unwrap(), expected, "case {case}");
            }
        }
    }

    #[test]
    fn odd_length_errors() {
        let mut r = Pcm16MonoResampler::new(16000, 24000);
        assert_eq!(
            r.process_chunk(&[1, 2, 3]).unwrap_err(),
            "PCM16 chunk byteLength must be even, got 3"
        );
    }

    #[test]
    fn parses_rate() {
        assert_eq!(
            parse_pcm_rate_from_format("audio/pcm;rate=16000", None),
            Some(16000)
        );
        assert_eq!(
            parse_pcm_rate_from_format("audio/pcm; RATE = 48000;x", None),
            Some(48000)
        );
        assert_eq!(parse_pcm_rate_from_format("rate=8000", None), Some(8000));
        assert_eq!(
            parse_pcm_rate_from_format("audio/pcm;samplerate=8000", Some(1)),
            Some(1)
        );
        assert_eq!(
            parse_pcm_rate_from_format("audio/pcm;rate=0", Some(7)),
            Some(7)
        );
        assert_eq!(parse_pcm_rate_from_format("audio/pcm;rate=16k", None), None);
        assert_eq!(
            parse_pcm_rate_from_format("audio/pcm", Some(16000)),
            Some(16000)
        );
    }

    #[test]
    fn peak_abs() {
        assert_eq!(pcm16le_peak_abs(&[]).unwrap(), 0);
        assert_eq!(pcm16le_peak_abs(&(-300i16).to_le_bytes()).unwrap(), 300);
        assert_eq!(pcm16le_peak_abs(&i16::MIN.to_le_bytes()).unwrap(), 32768);
    }
}
