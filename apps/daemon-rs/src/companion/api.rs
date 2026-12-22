//! The API backend (`backends/api.ts`): the Anthropic Messages API, streamed over SSE. The
//! frozen system prompt is a cached prefix; the volatile notebook rides the last user turn.
//! Only used when `features.companion.backend` is `api` (explicit API billing).

use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::backend::{
    Abort, Backend, BoxFut, Event, ToolCall, ToolHost, ToolResult, Turn, TurnError, TurnInput,
};
use super::text::SYSTEM_PROMPT;

const MAX_TOKENS: u32 = 1024;
const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

pub struct ApiBackend {
    api_key: String,
    base_url: String,
    model: String,
    tools: Arc<dyn ToolHost>,
}

impl ApiBackend {
    pub fn new(
        api_key: String,
        base_url: Option<String>,
        model: String,
        tools: Arc<dyn ToolHost>,
    ) -> Self {
        Self {
            api_key,
            base_url: base_url.unwrap_or_else(|| DEFAULT_BASE_URL.into()),
            model,
            tools,
        }
    }

    /// `toAnthropicTools`.
    fn tool_params(&self) -> Vec<Value> {
        self.tools
            .specs()
            .into_iter()
            .map(|t| json!({ "name": t.name, "description": t.description, "input_schema": t.input_schema }))
            .collect()
    }
}

struct ApiTurn<'a> {
    backend: &'a ApiBackend,
    messages: Vec<Value>,
    abort: Arc<Abort>,
}

impl Backend for ApiBackend {
    fn kind(&self) -> &'static str {
        "api"
    }
    fn warm(&self) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn begin_turn(&self, input: TurnInput) -> Box<dyn Turn + '_> {
        let mut messages: Vec<Value> = input
            .history
            .iter()
            .map(|(role, text)| json!({ "role": role, "content": text }))
            .collect();
        messages.push(json!({ "role": "user", "content": input.text }));
        Box::new(ApiTurn {
            backend: self,
            messages,
            abort: input.abort,
        })
    }
    fn close(&self) -> BoxFut<'_, ()> {
        Box::pin(async {})
    }
}

impl Turn for ApiTurn<'_> {
    fn respond<'a>(
        &'a mut self,
        results: Vec<ToolResult>,
        events: &'a mpsc::UnboundedSender<Event>,
    ) -> BoxFut<'a, Result<Vec<ToolCall>, TurnError>> {
        Box::pin(async move {
            if !results.is_empty() {
                let blocks: Vec<Value> = results
                    .iter()
                    .map(|r| {
                        let mut b = json!({ "type": "tool_result", "tool_use_id": r.id, "content": r.content });
                        if r.is_error {
                            b["is_error"] = json!(true);
                        }
                        b
                    })
                    .collect();
                self.messages
                    .push(json!({ "role": "user", "content": blocks }));
            }
            let body = json!({
                "model": self.backend.model,
                "max_tokens": MAX_TOKENS,
                "stream": true,
                "system": [{ "type": "text", "text": SYSTEM_PROMPT, "cache_control": { "type": "ephemeral" } }],
                "tools": self.backend.tool_params(),
                "messages": self.messages,
            });
            let abort = self.abort.clone();
            let streamed = tokio::select! {
                r = stream_message(self.backend, &body, events) => r,
                () = abort.wait() => return Ok(Vec::new()),
            };
            let message = match streamed {
                Ok(m) => m,
                Err(_) if self.abort.aborted() => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            self.messages
                .push(json!({ "role": "assistant", "content": message.content }));
            Ok(message.tool_calls())
        })
    }
}

#[derive(Default)]
struct Message {
    content: Vec<Value>,
    partial: Vec<String>,
    stop_reason: Option<String>,
}

impl Message {
    /// `toToolCalls`: only a `tool_use` stop hands calls back.
    fn tool_calls(&self) -> Vec<ToolCall> {
        if self.stop_reason.as_deref() != Some("tool_use") {
            return Vec::new();
        }
        self.content
            .iter()
            .filter(|b| b.get("type") == Some(&json!("tool_use")))
            .map(|b| ToolCall {
                id: b["id"].as_str().unwrap_or("").into(),
                name: b["name"].as_str().unwrap_or("").into(),
                input: b.get("input").cloned().unwrap_or(json!({})),
            })
            .collect()
    }

    /// One SSE `data:` payload. Err on a stream `error` event.
    fn apply(
        &mut self,
        event: &Value,
        events: &mpsc::UnboundedSender<Event>,
    ) -> Result<(), TurnError> {
        let index = event.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        match event.get("type").and_then(Value::as_str).unwrap_or("") {
            "content_block_start" => {
                let mut block = event.get("content_block").cloned().unwrap_or(json!({}));
                if block.get("type") == Some(&json!("tool_use")) {
                    block["input"] = json!({});
                }
                while self.content.len() <= index {
                    self.content.push(json!({}));
                    self.partial.push(String::new());
                }
                self.content[index] = block;
            }
            "content_block_delta" => {
                let delta = event.get("delta").cloned().unwrap_or(json!({}));
                let Some(block) = self.content.get_mut(index) else {
                    return Ok(());
                };
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        let text = delta["text"].as_str().unwrap_or("");
                        let joined = format!("{}{text}", block["text"].as_str().unwrap_or(""));
                        block["text"] = json!(joined);
                        let _ = events.send(Event::TextDelta(text.to_string()));
                    }
                    Some("input_json_delta") => {
                        self.partial[index].push_str(delta["partial_json"].as_str().unwrap_or(""));
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let Some(block) = self.content.get_mut(index) {
                    let raw = self.partial[index].trim();
                    if block.get("type") == Some(&json!("tool_use")) && !raw.is_empty() {
                        block["input"] = serde_json::from_str(raw).unwrap_or(json!({}));
                    }
                }
            }
            "message_delta" => {
                if let Some(reason) = event.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop_reason = Some(reason.to_string());
                }
            }
            "error" => {
                let message = event
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("The model stream failed");
                return Err(TurnError::new("api", message, None));
            }
            _ => {}
        }
        Ok(())
    }
}

/// `toTurnError` by HTTP status: 401 authentication, 429 rate limit, the rest the API's.
fn status_error(status: u16, body: &[u8]) -> TurnError {
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| String::from_utf8_lossy(body).trim().to_string());
    let message = format!("{status} {message}");
    match status {
        401 => TurnError::new("authentication", message, Some(status)),
        429 => TurnError::new("rate_limit", message, Some(status)),
        _ => TurnError::new("api", message, Some(status)),
    }
}

/// POSTs `/v1/messages` and folds the SSE stream into the final message, forwarding text
/// deltas as they arrive.
async fn stream_message(
    backend: &ApiBackend,
    body: &Value,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<Message, TurnError> {
    let connection = |e: String| TurnError::new("connection", e, None);
    let url = format!("{}/v1/messages", backend.base_url.trim_end_matches('/'));
    let uri: hyper::Uri = url
        .parse()
        .map_err(|_| connection(format!("Invalid URL: {url}")))?;
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = hyper_rustls::HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(provider)
        .map_err(|e| connection(e.to_string()))?
        .https_or_http()
        .enable_http1()
        .build();
    let client: Client<_, Full<Bytes>> = Client::builder(TokioExecutor::new()).build(tls);
    let request = hyper::Request::post(uri)
        .header("x-api-key", &backend.api_key)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .header("accept", "text/event-stream")
        .body(Full::new(Bytes::from(body.to_string())))
        .map_err(|e| connection(e.to_string()))?;
    let response = client
        .request(request)
        .await
        .map_err(|e| connection(e.to_string()))?;
    let status = response.status().as_u16();
    let mut body = response.into_body();
    if !(200..300).contains(&status) {
        let bytes = body
            .collect()
            .await
            .map(|b| b.to_bytes().to_vec())
            .unwrap_or_default();
        return Err(status_error(status, &bytes));
    }
    let mut message = Message::default();
    let mut records = crate::agents::opencode::SseRecords::default();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|e| connection(e.to_string()))?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        for event in records.push(&data) {
            message.apply(&event, events)?;
        }
    }
    Ok(message)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::companion::orchestrator::tests::EchoTools;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A one-shot fake Messages API: answers each connection with the next canned response
    /// and records each request body.
    pub async fn fake_api(
        responses: Vec<(u16, String)>,
    ) -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        tokio::spawn(async move {
            for (status, body) in responses {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut raw = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let n = socket.read(&mut buf).await.unwrap();
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some(head) = text.find("\r\n\r\n") {
                        let len = text[..head]
                            .lines()
                            .find_map(|l| {
                                let l = l.to_ascii_lowercase();
                                l.strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if raw.len() >= head + 4 + len {
                            let body: Value =
                                serde_json::from_slice(&raw[head + 4..head + 4 + len]).unwrap();
                            record.lock().unwrap().push(body);
                            break;
                        }
                    }
                }
                let kind = if status == 200 {
                    "text/event-stream"
                } else {
                    "application/json"
                };
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
                let _ = socket.shutdown().await;
            }
        });
        (format!("http://{addr}"), seen)
    }

    pub fn sse(events: &[Value]) -> String {
        events
            .iter()
            .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
            .collect()
    }

    pub fn text_reply(text: &str) -> String {
        sse(&[
            json!({ "type": "message_start", "message": { "id": "m", "content": [] } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" } }),
            json!({ "type": "message_stop" }),
        ])
    }

    #[tokio::test]
    async fn text_cut_anywhere_by_the_network_arrives_whole() {
        let body = text_reply("Déjà vu 🐸").replace('\n', "\r\n");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.set_nodelay(true);
            let _ = socket.read(&mut [0u8; 8192]).await.unwrap();
            let head =
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            socket.write_all(head.as_bytes()).await.unwrap();
            for byte in body.as_bytes() {
                socket.write_all(&[*byte]).await.unwrap();
                tokio::time::sleep(std::time::Duration::from_micros(200)).await;
            }
        });
        let tools = Arc::new(EchoTools::default());
        let backend = ApiBackend::new("sk-test".into(), Some(url), "m".into(), tools);
        let (tx, mut rx) = mpsc::unbounded_channel();
        stream_message(&backend, &json!({}), &tx).await.unwrap();
        drop(tx);
        let mut text = String::new();
        while let Some(event) = rx.recv().await {
            if let Event::TextDelta(delta) = event {
                text.push_str(&delta);
            }
        }
        assert_eq!(text, "Déjà vu 🐸");
    }

    #[tokio::test]
    async fn streams_text_runs_tools_and_sends_the_cached_prefix() {
        let tool_round = sse(&[
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Checking." } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "get_agent_status", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"agentId\":" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "\"agent-7\"}" } }),
            json!({ "type": "content_block_stop", "index": 1 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } }),
        ]);
        let (url, seen) = fake_api(vec![(200, tool_round), (200, text_reply("All good."))]).await;
        let tools = Arc::new(EchoTools::default());
        let backend: Arc<dyn Backend> = Arc::new(ApiBackend::new(
            "sk-test".into(),
            Some(url),
            "claude-haiku-4-5".into(),
            tools.clone(),
        ));
        let mut o = crate::companion::orchestrator::Orchestrator::new(
            backend,
            tools.clone(),
            crate::companion::orchestrator::tests::store(),
            String::new(),
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        o.turn("status?", &|| String::new(), Abort::new(), &tx)
            .await
            .unwrap();
        drop(tx);
        let mut last = None;
        while let Some(e) = rx.recv().await {
            last = Some(e);
        }
        assert!(
            matches!(last, Some(crate::companion::orchestrator::TurnEvent::Completed { reply, .. }) if reply == "Checking.All good.")
        );
        assert_eq!(
            *tools.calls.lock().unwrap(),
            vec![json!({ "agentId": "agent-7" })]
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0]["model"], "claude-haiku-4-5");
        assert_eq!(seen[0]["max_tokens"], 1024);
        assert_eq!(
            seen[0]["system"][0]["cache_control"],
            json!({ "type": "ephemeral" })
        );
        assert_eq!(seen[0]["tools"][0]["name"], "get_agent_status");
        let messages = seen[1]["messages"].as_array().unwrap();
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(
            messages[1]["content"][1]["input"],
            json!({ "agentId": "agent-7" })
        );
        assert_eq!(
            messages[2],
            json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "toolu_1", "content": "{\"status\":\"running\"}" }] })
        );
    }

    #[tokio::test]
    async fn statuses_map_to_turn_failure_reasons() {
        for (status, reason) in [(401, "authentication"), (429, "rate_limit"), (500, "api")] {
            let (url, _) = fake_api(vec![(
                status,
                json!({ "type": "error", "error": { "type": "x", "message": "nope" } }).to_string(),
            )])
            .await;
            let backend = ApiBackend::new(
                "k".into(),
                Some(url),
                "m".into(),
                Arc::new(EchoTools::default()),
            );
            let mut turn = backend.begin_turn(TurnInput {
                text: "hi".into(),
                history: vec![],
                abort: Abort::new(),
            });
            let (tx, _rx) = mpsc::unbounded_channel();
            let error = turn.respond(vec![], &tx).await.unwrap_err();
            assert_eq!((error.reason, error.status), (reason, Some(status)));
            assert_eq!(error.message, format!("{status} nope"));
        }
        let backend = ApiBackend::new(
            "k".into(),
            Some("http://127.0.0.1:1".into()),
            "m".into(),
            Arc::new(EchoTools::default()),
        );
        let mut turn = backend.begin_turn(TurnInput {
            text: "hi".into(),
            history: vec![],
            abort: Abort::new(),
        });
        let (tx, _rx) = mpsc::unbounded_channel();
        assert_eq!(
            turn.respond(vec![], &tx).await.unwrap_err().reason,
            "connection"
        );
    }
}
