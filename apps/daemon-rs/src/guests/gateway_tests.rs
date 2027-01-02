use super::*;
use crate::guests::accounts::AuthKind;
use crate::guests::models::Effort;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type Seen = Arc<Mutex<Vec<String>>>;

/// A provider that records each request and answers `answer`.
async fn provider(answer: String) -> (String, Seen) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .find_map(|l| {
                            l.to_lowercase()
                                .strip_prefix("content-length: ")?
                                .parse()
                                .ok()
                        })
                        .unwrap_or(0usize);
                    if body.len() >= length {
                        break;
                    }
                }
                let n = stream.read(&mut buf).await.unwrap();
                got.extend_from_slice(&buf[..n]);
            }
            log.lock().unwrap().push(String::from_utf8(got).unwrap());
            stream.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    (base, seen)
}

fn http(status: &str, kind: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\ncontent-type: {kind}\r\nset-cookie: a=b\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len())
}

struct Setup {
    socket: std::path::PathBuf,
    ledger: Arc<Ledger>,
}

fn gateway(base: &str, api: Api, model: &str, no_cost: bool, limit: Option<f64>) -> Setup {
    let dir = std::env::temp_dir().join(format!("fg-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("s");
    let grant = Grant {
        rules: Rules {
            api,
            models: vec![model.into()],
            max_effort: Some(Effort::Medium),
            official: true,
            local: false,
            limited: false,
        },
        upstream: Upstream {
            api,
            base: base.into(),
            key: Some(Secret::new("REAL-KEY")),
            bearer: false,
            kind: AuthKind::ApiKey,
            no_cost,
        },
    };
    let ledger = Arc::new(Ledger::new(limit, 0.0, Box::new(|_, _| {})));
    let grants = HashMap::from([("p".to_string(), grant)]);
    let gateway = Arc::new(Gateway::new(grants, Secret::new("TOKEN"), ledger.clone()));
    let listener = crate::guests::sock::listen(&socket).unwrap();
    tokio::spawn(gateway.serve(listener));
    Setup { socket, ledger }
}

async fn post(setup: &Setup, path: &str, headers: &str, body: &Value) -> String {
    let mut stream = tokio::net::UnixStream::connect(&setup.socket)
        .await
        .unwrap();
    let body = body.to_string();
    let request = format!(
        "POST {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-length: {}\r\n{headers}\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).await.unwrap();
    out
}

const TOKEN: &str = "authorization: Bearer TOKEN\r\nx-codex-exclude: usage\r\ncookie: c\r\n";

fn sse(events: &[Value]) -> String {
    let body: String = events
        .iter()
        .map(|e| format!("event: x\ndata: {e}\n\n"))
        .collect();
    http("200 OK", "text/event-stream", &body)
}

/// One request and one streamed answer per API: 1,000,000 output tokens each time.
fn apis() -> Vec<(Api, &'static str, &'static str, Value, String)> {
    vec![
        (
            Api::Anthropic,
            "claude-opus-5-6",
            "/p/p/v1/messages",
            json!({ "model": "claude-opus-5-6", "max_tokens": 9, "stream": true, "messages": [] }),
            sse(&[
                json!({ "type": "message_start", "message": { "usage": { "input_tokens": 1_000_000, "output_tokens": 1 } } }),
                json!({ "type": "message_delta", "usage": { "output_tokens": 1_000_000 } }),
            ]),
        ),
        (
            Api::Responses,
            "gpt-5.5",
            "/p/p/v1/responses",
            json!({ "model": "gpt-5.5", "stream": true, "input": "hi" }),
            sse(&[
                json!({ "type": "response.created", "response": { "usage": null } }),
                json!({ "type": "response.completed", "response": { "output": [], "usage": { "input_tokens": 0, "output_tokens": 1_000_000 } } }),
            ]),
        ),
        (
            Api::Chat,
            "gpt-5.5",
            "/p/p/v1/chat/completions",
            json!({ "model": "gpt-5.5", "stream": true, "messages": [] }),
            sse(&[
                json!({ "choices": [{}], "usage": null }),
                json!({ "choices": [], "usage": { "prompt_tokens": 0, "completion_tokens": 1_000_000 } }),
            ]),
        ),
        (
            Api::Gemini,
            "gemini-4-neon",
            "/p/p/v1beta/models/gemini-4-neon:streamGenerateContent?alt=sse",
            json!({ "contents": [] }),
            sse(&[
                json!({ "candidates": [{}], "usageMetadata": { "candidatesTokenCount": 3 } }),
                json!({ "candidates": [{ "finishReason": "STOP" }], "usageMetadata": { "promptTokenCount": 0, "candidatesTokenCount": 1_000_000 } }),
            ]),
        ),
    ]
}

/// The gateway prices only a provider's own address, so the meter is checked against the table.
#[test]
fn each_api_reports_its_streamed_usage() {
    let wants = [24.0, 30.0, 30.0, 15.0];
    for ((api, model, _, _, answer), want) in apis().into_iter().zip(wants) {
        let body = answer.split_once("\r\n\r\n").unwrap().1;
        let mut meter = Meter::new(api, true);
        for chunk in body.as_bytes().chunks(7) {
            meter.feed(chunk);
        }
        let cost = meter
            .finish()
            .unwrap()
            .cost(&models::price(api, model).unwrap());
        assert!((cost - want).abs() < 1e-6, "{api:?} {cost}");
    }
}

#[test]
fn an_answer_cut_short_has_no_usage() {
    let mut meter = Meter::new(Api::Anthropic, true);
    meter
        .feed(b"data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n");
    assert_eq!(meter.finish(), None);
}

#[test]
fn an_unsettled_bill_costs_what_was_held() {
    let ledger = Arc::new(Ledger::new(Some(9.0), 0.0, Box::new(|_, _| {})));
    drop(Bill {
        ledger: ledger.clone(),
        price: models::price(Api::Chat, "gpt-5.5").unwrap(),
        hold: 2.0,
        cost: 2.0,
    });
    assert_eq!(ledger.spent(), 2.0);
}

#[tokio::test]
async fn the_real_key_goes_out_and_the_token_does_not() {
    for (api, model, path, body, answer) in apis() {
        let (base, seen) = provider(answer).await;
        let setup = gateway(&base, api, model, true, None);
        let out = post(&setup, path, TOKEN, &body).await;
        assert!(out.starts_with("HTTP/1.1 200"), "{api:?} {out}");
        assert!(
            out.contains("data: {") && !out.contains("set-cookie"),
            "{out}"
        );
        let sent = seen.lock().unwrap()[0].clone();
        assert!(
            sent.contains("REAL-KEY") && !sent.contains("TOKEN"),
            "{sent}"
        );
        assert!(
            !sent.contains("cookie") && !sent.contains("x-codex"),
            "{sent}"
        );
        assert_eq!(setup.ledger.spent(), 0.0);
    }
}

#[tokio::test]
async fn refused_requests_never_reach_the_provider() {
    for (api, model, path, body, answer) in apis() {
        let (base, seen) = provider(answer).await;
        let setup = gateway(&base, api, model, true, None);
        let wrong = post(&setup, path, "x-api-key: NOPE\r\n", &body).await;
        assert!(wrong.starts_with("HTTP/1.1 401"), "{wrong}");
        let mut other = body.clone();
        let other_path = path.replace(model, "other-model");
        other["model"] = json!("other-model");
        let out = post(&setup, &other_path, TOKEN, &other).await;
        assert!(out.starts_with("HTTP/1.1 403"), "{api:?} {out}");
        let mut high = body.clone();
        match api {
            Api::Anthropic => high["output_config"] = json!({ "effort": "xhigh" }),
            Api::Responses => high["reasoning"] = json!({ "effort": "xhigh" }),
            Api::Chat => high["reasoning_effort"] = json!("xhigh"),
            Api::Gemini => {
                high["generationConfig"] = json!({ "thinkingConfig": { "thinkingLevel": "XHIGH" } })
            }
        }
        let out = post(&setup, path, TOKEN, &high).await;
        assert!(
            out.starts_with("HTTP/1.1 403") && out.contains("highest level"),
            "{out}"
        );
        let out = post(&setup, "/p/other/v1/messages", TOKEN, &body).await;
        assert!(out.starts_with("HTTP/1.1 403"), "{out}");
        assert!(seen.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_key_error_is_not_passed_on() {
    let answer = http(
        "401 Unauthorized",
        "application/json",
        "{\"error\":\"bad key REAL-K***\"}",
    );
    let (base, _) = provider(answer).await;
    let setup = gateway(&base, Api::Chat, "gpt-5.5", true, None);
    let body = json!({ "model": "gpt-5.5", "messages": [] });
    let out = post(&setup, "/p/p/v1/chat/completions", TOKEN, &body).await;
    assert!(
        out.starts_with("HTTP/1.1 502") && !out.contains("REAL"),
        "{out}"
    );
}

#[test]
fn only_the_makers_own_address_has_known_prices() {
    let mut upstream = Upstream {
        api: Api::Chat,
        base: "https://api.openai.com".into(),
        key: None,
        bearer: false,
        kind: AuthKind::ApiKey,
        no_cost: false,
    };
    assert!(price_of(&upstream, "gpt-5.5").is_some());
    assert!(price_of(&upstream, "gpt-unknown").is_none());
    upstream.base = "https://openrouter.ai/api".into();
    assert!(price_of(&upstream, "gpt-5.5").is_none());
}

#[tokio::test]
async fn a_silent_connection_is_closed_and_many_do_not_pile_up() {
    let setup = gateway("http://127.0.0.1:1", Api::Chat, "gpt-5.5", true, None);
    let mut open = Vec::new();
    for _ in 0..MAX_CONNECTIONS * 3 {
        let stream = tokio::net::UnixStream::connect(&setup.socket).await;
        open.push(stream.unwrap());
    }
    let mut byte = [0u8; 1];
    let closed = tokio::time::timeout(HEAD_LIMIT * 2, open[0].read(&mut byte)).await;
    assert!(closed.is_ok(), "one that says nothing stays open");
}

#[tokio::test]
async fn a_large_or_unmeasured_body_is_refused_before_it_is_read() {
    let setup = gateway("http://127.0.0.1:1", Api::Chat, "gpt-5.5", true, None);
    for (length, want) in [
        (format!("content-length: {}", MAX_REQUEST + 1), "413"),
        ("transfer-encoding: chunked".to_string(), "411"),
    ] {
        let stream = tokio::net::UnixStream::connect(&setup.socket).await;
        let mut stream = stream.unwrap();
        let head =
            format!("POST /p/p/v1/chat/completions HTTP/1.1\r\nhost: x\r\n{TOKEN}{length}\r\n\r\n");
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut answer = [0u8; 12];
        stream.read_exact(&mut answer).await.unwrap();
        let answer = String::from_utf8_lossy(&answer).into_owned();
        assert!(answer.ends_with(want), "{length}: {answer}");
    }
}

#[test]
fn bodies_in_flight_share_a_fixed_room() {
    const { assert!(MAX_REQUEST / 1024 < MAX_BODIES && MAX_BODIES < MAX_BODIES_ALL) };
    const { assert!(MAX_BODIES_ALL <= 32 * 1024) };
}

#[test]
fn a_long_answer_is_read_without_keeping_it() {
    let filler = "x".repeat(2 << 20);
    let event = json!({ "type": "response.completed", "response": { "instructions": filler,
        "tools": [{ "type": "function" }], "output": [{ "type": "web_search_call" }],
        "usage": { "input_tokens": 7, "output_tokens": 3 } } });
    let mut meter = Meter::new(Api::Responses, true);
    for chunk in format!("data: {event}\n").as_bytes().chunks(16_384) {
        meter.feed(chunk);
    }
    let usage = meter.finish().unwrap();
    assert_eq!((usage.input, usage.output, usage.searches), (7, 3, 1));
}
