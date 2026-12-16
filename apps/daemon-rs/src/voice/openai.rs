//! OpenAI speech over plain HTTP: port of `speech/providers/openai/{stt,tts}.ts`.
//! The streaming session semantics live in [`super::dictation`]; this module only
//! performs the requests.

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{json, Map, Value};
use std::time::Duration;

pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_STT_MODEL: &str = "whisper-1";
pub const DEFAULT_TTS_MODEL: &str = "tts-1";
pub const DEFAULT_TTS_VOICE: &str = "alloy";
pub const DEFAULT_TTS_FORMAT: &str = "pcm";
pub const DEFAULT_CONFIDENCE_THRESHOLD: f64 = -3.0;
/// The OpenAI STT session's input sample rate.
pub const STT_SAMPLE_RATE: u32 = 24000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct SttConfig {
    pub api_key: String,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub confidence_threshold: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct TtsConfig {
    pub api_key: String,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub voice: Option<String>,
    pub response_format: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogprobToken {
    pub token: String,
    pub logprob: f64,
    pub bytes: Option<Vec<f64>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transcription {
    pub text: String,
    pub duration_ms: u64,
    pub logprobs: Option<Vec<LogprobToken>>,
    pub avg_logprob: Option<f64>,
    pub is_low_confidence: bool,
    pub language: Option<String>,
}

fn base_url(b: &Option<String>) -> String {
    b.as_deref()
        .unwrap_or(DEFAULT_BASE_URL)
        .trim_end_matches('/')
        .to_string()
}

/// 44-byte RIFF header + mono 16-bit PCM.
pub fn wav_from_pcm16(pcm: &[u8], rate: u32) -> Vec<u8> {
    let mut w = Vec::with_capacity(44 + pcm.len());
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(rate * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(pcm);
    w
}

fn supports_logprobs(model: &str) -> bool {
    model == "gpt-4o-transcribe" || model == "gpt-4o-mini-transcribe"
}

/// Hand-built multipart/form-data body for `/audio/transcriptions`.
/// Field order follows the OpenAI SDK: file, language, model, prompt?, include[]?, response_format.
pub fn transcription_multipart(
    boundary: &str,
    wav: &[u8],
    model: &str,
    language: &str,
    prompt: Option<&str>,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(wav.len() + 1024);
    let text = |body: &mut Vec<u8>, name: &str, value: &str| {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    };
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(b"\r\n");
    text(&mut body, "language", language);
    text(&mut body, "model", model);
    if let Some(p) = prompt.filter(|p| !p.is_empty()) {
        text(&mut body, "prompt", p);
    }
    if supports_logprobs(model) {
        text(&mut body, "include[]", "logprobs");
    }
    text(&mut body, "response_format", "json");
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

async fn post(
    url: &str,
    api_key: &str,
    content_type: &str,
    body: Vec<u8>,
) -> Result<(u16, Vec<u8>), String> {
    let uri: hyper::Uri = url.parse().map_err(|_| format!("Invalid URL: {url}"))?;
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = hyper_rustls::HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(provider)
        .map_err(|e| e.to_string())?
        .https_or_http()
        .enable_http1()
        .build();
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build(tls);
    let req = hyper::Request::post(uri)
        .header("authorization", format!("Bearer {api_key}"))
        .header("content-type", content_type)
        .body(Full::new(Bytes::from(body)))
        .map_err(|e| e.to_string())?;
    let work = async {
        let res = client.request(req).await.map_err(|e| e.to_string())?;
        let status = res.status().as_u16();
        let bytes = res
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes();
        Ok((status, bytes.to_vec()))
    };
    tokio::time::timeout(REQUEST_TIMEOUT, work)
        .await
        .map_err(|_| "Request timed out.".to_string())?
}

/// Error text in the style of the OpenAI SDK: `<status> <error.message>`.
fn http_error(status: u16, body: &[u8]) -> String {
    let msg = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| String::from_utf8_lossy(body).trim().to_string());
    if msg.is_empty() {
        format!("{status} status code (no body)")
    } else {
        format!("{status} {msg}")
    }
}

fn parse_logprobs(v: &Value) -> Option<Vec<LogprobToken>> {
    let arr = v.as_array()?;
    arr.iter()
        .map(|t| {
            let token = t.get("token")?.as_str()?.to_string();
            let logprob = t.get("logprob")?.as_f64()?;
            let bytes = match t.get("bytes") {
                None => None,
                Some(b) => Some(
                    b.as_array()?
                        .iter()
                        .map(Value::as_f64)
                        .collect::<Option<Vec<_>>>()?,
                ),
            };
            Some(LogprobToken {
                token,
                logprob,
                bytes,
            })
        })
        .collect()
}

/// POST `{baseUrl}/audio/transcriptions` with a WAV file.
pub async fn transcribe(
    cfg: &SttConfig,
    wav: &[u8],
    language: &str,
    prompt: Option<&str>,
) -> Result<Transcription, String> {
    let started = std::time::Instant::now();
    let model = cfg.model.as_deref().unwrap_or(DEFAULT_STT_MODEL);
    let boundary = format!("----frogg-{}", uuid::Uuid::new_v4().simple());
    let body = transcription_multipart(&boundary, wav, model, language, prompt);
    let url = format!("{}/audio/transcriptions", base_url(&cfg.base_url));
    let fail = |m: String| format!("STT transcription failed: {m}");
    let (status, bytes) = post(
        &url,
        &cfg.api_key,
        &format!("multipart/form-data; boundary={boundary}"),
        body,
    )
    .await
    .map_err(fail)?;
    if !(200..300).contains(&status) {
        return Err(fail(http_error(status, &bytes)));
    }
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| fail(e.to_string()))?;
    let text = v
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let threshold = cfg
        .confidence_threshold
        .unwrap_or(DEFAULT_CONFIDENCE_THRESHOLD);
    let logprobs = if supports_logprobs(model) {
        v.get("logprobs").and_then(parse_logprobs)
    } else {
        None
    };
    let (avg_logprob, is_low_confidence) = match &logprobs {
        Some(lp) if !lp.is_empty() => {
            let avg = lp.iter().map(|t| t.logprob).sum::<f64>() / lp.len() as f64;
            (Some(avg), avg < threshold)
        }
        _ => (None, false),
    };
    Ok(Transcription {
        text,
        duration_ms: started.elapsed().as_millis() as u64,
        logprobs,
        avg_logprob,
        is_low_confidence,
        language: v
            .get("language")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// JSON body for `/audio/speech`.
pub fn speech_request_body(cfg: &TtsConfig, text: &str, speed: Option<f64>) -> Value {
    let mut m = Map::new();
    m.insert(
        "model".into(),
        json!(cfg.model.as_deref().unwrap_or(DEFAULT_TTS_MODEL)),
    );
    m.insert(
        "voice".into(),
        json!(cfg.voice.as_deref().unwrap_or(DEFAULT_TTS_VOICE)),
    );
    m.insert("input".into(), json!(text));
    if let Some(s) = speed {
        m.insert("speed".into(), json!(s));
    }
    m.insert(
        "response_format".into(),
        json!(cfg.response_format.as_deref().unwrap_or(DEFAULT_TTS_FORMAT)),
    );
    Value::Object(m)
}

/// POST `{baseUrl}/audio/speech`; returns the audio bytes (raw PCM by default).
pub async fn synthesize(
    cfg: &TtsConfig,
    text: &str,
    speed: Option<f64>,
) -> Result<Vec<u8>, String> {
    if text.trim().is_empty() {
        return Err("Cannot synthesize empty text".to_string());
    }
    let fail = |m: String| format!("TTS synthesis failed: {m}");
    let url = format!("{}/audio/speech", base_url(&cfg.base_url));
    let body = speech_request_body(cfg, text, speed)
        .to_string()
        .into_bytes();
    let (status, bytes) = post(&url, &cfg.api_key, "application/json", body)
        .await
        .map_err(fail)?;
    if !(200..300).contains(&status) {
        return Err(fail(http_error(status, &bytes)));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn wav_header() {
        let w = wav_from_pcm16(&[1, 2, 3, 4], 24000);
        assert_eq!(w.len(), 48);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()), 40);
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(w[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(w[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(w[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 24000);
        assert_eq!(u32::from_le_bytes(w[28..32].try_into().unwrap()), 48000);
        assert_eq!(u16::from_le_bytes(w[32..34].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(w[34..36].try_into().unwrap()), 16);
        assert_eq!(&w[36..40], b"data");
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 4);
        assert_eq!(&w[44..], &[1, 2, 3, 4]);
    }

    #[test]
    fn multipart_shape() {
        let b = transcription_multipart("XB", b"WAV", "gpt-4o-transcribe", "en", Some("hi"));
        let s = String::from_utf8(b).unwrap();
        assert_eq!(
            s,
            "--XB\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\nWAV\r\n\
--XB\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nen\r\n\
--XB\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ngpt-4o-transcribe\r\n\
--XB\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\nhi\r\n\
--XB\r\nContent-Disposition: form-data; name=\"include[]\"\r\n\r\nlogprobs\r\n\
--XB\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\njson\r\n--XB--\r\n"
        );
        let s =
            String::from_utf8(transcription_multipart("XB", b"", "whisper-1", "en", None)).unwrap();
        assert!(!s.contains("include[]"));
        assert!(!s.contains("prompt"));
    }

    #[test]
    fn speech_body_order() {
        let cfg = TtsConfig {
            api_key: "k".into(),
            base_url: None,
            model: None,
            voice: None,
            response_format: None,
        };
        assert_eq!(
            speech_request_body(&cfg, "hi", Some(1.5)).to_string(),
            r#"{"model":"tts-1","voice":"alloy","input":"hi","speed":1.5,"response_format":"pcm"}"#
        );
    }

    /// One-shot local HTTP server: returns (base_url, join handle yielding the raw request).
    async fn serve_once(
        status: &'static str,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let h = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = sock.read(&mut buf).await.unwrap();
                req.extend_from_slice(&buf[..n]);
                if let Some(he) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&req[..he]).to_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map(|v| v.trim().parse::<usize>().unwrap())
                        .unwrap_or(0);
                    if req.len() >= he + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let resp = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            req
        });
        (format!("http://{addr}/v1"), h)
    }

    #[tokio::test]
    async fn transcribe_against_local_server() {
        let (url, h) = serve_once(
            "200 OK",
            r#"{"text":"hello","logprobs":[{"token":"a","logprob":-4},{"token":"b","logprob":-3}]}"#,
        )
        .await;
        let cfg = SttConfig {
            api_key: "sk-test".into(),
            base_url: Some(url),
            model: Some("gpt-4o-mini-transcribe".into()),
            confidence_threshold: None,
        };
        let t = transcribe(&cfg, &wav_from_pcm16(&[0, 0], 24000), "en", None)
            .await
            .unwrap();
        assert_eq!(t.text, "hello");
        assert_eq!(t.avg_logprob, Some(-3.5));
        assert!(t.is_low_confidence);
        let req = String::from_utf8_lossy(&h.await.unwrap()).to_string();
        assert!(req.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
        assert!(req.contains("authorization: Bearer sk-test"));
        assert!(req.contains("multipart/form-data; boundary="));
    }

    #[tokio::test]
    async fn errors_are_prefixed() {
        let (url, _h) = serve_once("401 Unauthorized", r#"{"error":{"message":"bad key"}}"#).await;
        let cfg = TtsConfig {
            api_key: "k".into(),
            base_url: Some(url),
            model: None,
            voice: None,
            response_format: None,
        };
        assert_eq!(
            synthesize(&cfg, "hi", None).await.unwrap_err(),
            "TTS synthesis failed: 401 bad key"
        );
        assert_eq!(
            synthesize(&cfg, "  ", None).await.unwrap_err(),
            "Cannot synthesize empty text"
        );
    }
}
