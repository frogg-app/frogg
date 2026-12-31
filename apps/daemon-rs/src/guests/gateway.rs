//! The model gateway of one sandbox: an HTTP server on a unix socket, on the host. The sandbox
//! has a random token that only works here; the API keys stay on this side. Each request is
//! checked (`policy.rs`), sent on with the real key, and its answer read for what it cost.
//!
//! API keys only. A sign-in copied into a sandbox never comes through here.

use std::collections::HashMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Body, Frame, Incoming};
use hyper::header::{HeaderMap, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::client::legacy::{connect::HttpConnector, Client};
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde::Deserialize;
use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use tokio::net::UnixListener;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

use super::accounts::{Secret, Upstream};
use super::models::{self, Api, Price, Usage};
use super::policy::{self, Checked, Rules};
use super::sock::Slots;
use super::spend::Ledger;

/// A long conversation with a few pictures. The APIs take 32 MB.
const MAX_REQUEST: usize = 10 * 1024 * 1024;
/// Request bodies held at once, for one sandbox and for all of them, in KiB. Parsed, a body can
/// take some 25 times its size.
const MAX_BODIES: usize = 12 * 1024;
const MAX_BODIES_ALL: usize = 24 * 1024;
/// What is kept of an answer to find its usage in. An answer can repeat the request.
const MAX_KEPT: usize = 12 * 1024 * 1024;
const MAX_REQUESTS: usize = 16;
const MAX_CONNECTIONS: usize = 32;
/// For the head of a request, the first one included.
const HEAD_LIMIT: Duration = Duration::from_secs(20);
const BODY_LIMIT: Duration = Duration::from_secs(60);
const ANSWER_LIMIT: Duration = Duration::from_secs(30 * 60);

static ALL_BODIES: std::sync::LazyLock<Arc<Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(Semaphore::new(MAX_BODIES_ALL)));

type Https = hyper_rustls::HttpsConnector<HttpConnector>;

pub struct Grant {
    pub rules: Rules,
    pub upstream: Upstream,
}

pub struct Gateway {
    /// By provider id, the first part of the path.
    grants: HashMap<String, Grant>,
    token: Secret,
    ledger: Arc<Ledger>,
    client: Client<Https, Full<Bytes>>,
    slots: Arc<Semaphore>,
    bodies: Arc<Semaphore>,
}

/// TLS over `http`, trusting the usual authorities.
pub fn https<R>(http: HttpConnector<R>) -> hyper_rustls::HttpsConnector<HttpConnector<R>> {
    // As elsewhere in the daemon (`workspaces/https.rs`).
    #[allow(deprecated)]
    let builder = hyper_rustls::HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(rustls::crypto::ring::default_provider())
        .expect("TLS setup");
    builder.https_or_http().enable_http1().wrap_connector(http)
}

pub fn https_client() -> Client<Https, Full<Bytes>> {
    let mut http = HttpConnector::new();
    http.enforce_http(false);
    http.set_connect_timeout(Some(Duration::from_secs(10)));
    Client::builder(TokioExecutor::new()).build(https(http))
}

impl Gateway {
    pub fn new(grants: HashMap<String, Grant>, token: Secret, ledger: Arc<Ledger>) -> Self {
        Self {
            grants,
            token,
            ledger,
            client: https_client(),
            slots: Arc::new(Semaphore::new(MAX_REQUESTS)),
            bodies: Arc::new(Semaphore::new(MAX_BODIES)),
        }
    }

    /// Room for a request body: it has to say its size, and waits for others to finish.
    async fn room(&self, body: &Incoming) -> Result<[OwnedSemaphorePermit; 2], Refused> {
        let Some(size) = body.size_hint().exact() else {
            return Err((
                StatusCode::LENGTH_REQUIRED,
                "The request does not say its length".into(),
            ));
        };
        if size > MAX_REQUEST as u64 {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                "The request is larger than 10 MB".into(),
            ));
        }
        let kib = (size / 1024 + 1) as u32;
        let wait = async {
            let own = self.bodies.clone().acquire_many_owned(kib).await.ok()?;
            let all = ALL_BODIES.clone().acquire_many_owned(kib).await.ok()?;
            Some([own, all])
        };
        match tokio::time::timeout(BODY_LIMIT, wait).await {
            Ok(Some(room)) => Ok(room),
            _ => Err(busy()),
        }
    }

    pub async fn serve(self: Arc<Self>, listener: UnixListener) {
        let slots = Slots::new(MAX_CONNECTIONS);
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let Some(place) = slots.take().await else {
                continue;
            };
            let me = self.clone();
            tokio::spawn(async move {
                let _place = place;
                let service = hyper::service::service_fn(move |request| {
                    let me = me.clone();
                    async move { Ok::<_, Infallible>(me.answer(request).await) }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .timer(hyper_util::rt::TokioTimer::new())
                    .header_read_timeout(HEAD_LIMIT)
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    }

    async fn answer(self: Arc<Self>, request: Request<Incoming>) -> Response<Answer> {
        self.forward(request)
            .await
            .unwrap_or_else(|(status, why)| refusal(status, &why))
    }

    fn token_fits(&self, headers: &HeaderMap) -> bool {
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let given = header("x-api-key")
            .or_else(|| header("x-goog-api-key"))
            .or_else(|| header("authorization").and_then(|v| v.strip_prefix("Bearer ")))
            .unwrap_or("");
        given
            .as_bytes()
            .ct_eq(self.token.expose().as_bytes())
            .into()
    }

    async fn forward(
        self: Arc<Self>,
        request: Request<Incoming>,
    ) -> Result<Response<Answer>, (StatusCode, String)> {
        let (parts, body) = request.into_parts();
        if !self.token_fits(&parts.headers) {
            return Err((
                StatusCode::UNAUTHORIZED,
                "The gateway token is wrong".into(),
            ));
        }
        let denied = |why: String| (StatusCode::FORBIDDEN, why);
        let unknown = || denied("This address is not available to guests".into());
        let (provider, path) = parts
            .uri
            .path()
            .strip_prefix("/p/")
            .and_then(|rest| rest.split_once('/'))
            .ok_or_else(unknown)?;
        let path = format!("/{path}");
        let grant = self.grants.get(provider).ok_or_else(unknown)?;
        let slot = self.slots.clone().try_acquire_owned().map_err(|_| busy())?;
        let room = self.room(&body).await?;
        let read = Limited::new(body, MAX_REQUEST).collect();
        let bytes = match tokio::time::timeout(BODY_LIMIT, read).await {
            Ok(Ok(body)) => body.to_bytes(),
            Ok(Err(_)) => {
                let why = "The request could not be read";
                return Err((StatusCode::BAD_REQUEST, why.into()));
            }
            Err(_) => {
                let why = "The request took too long to arrive";
                return Err((StatusCode::REQUEST_TIMEOUT, why.into()));
            }
        };
        let beta = parts.headers.get("anthropic-beta");
        let mut checked = policy::check(
            &grant.rules,
            parts.method.as_str(),
            &path,
            parts.uri.query(),
            beta.and_then(|v| v.to_str().ok()),
            &bytes,
        )
        .map_err(denied)?;
        let price = price_of(&grant.upstream, &checked.model);
        let mut bill = None;
        if let Some(price) = price.filter(|_| checked.billable) {
            let (hold, cap) = self
                .ledger
                .hold(&checked, bytes.len(), &price)
                .map_err(|why| (StatusCode::PAYMENT_REQUIRED, why))?;
            if let Some(cap) = cap.filter(|cap| Some(*cap) != checked.max_output) {
                policy::cap_output(grant.upstream.api, &mut checked, cap);
            }
            bill = Some(Bill {
                ledger: self.ledger.clone(),
                price,
                hold,
                cost: hold,
            });
        }
        let request = outgoing(&grant.upstream, &checked, &parts.headers).map_err(|()| {
            (
                StatusCode::BAD_GATEWAY,
                "The provider could not be asked".into(),
            )
        })?;
        // Parsed and as it came: only what is sent on stays, until the provider has it.
        let (api, stream) = (grant.upstream.api, checked.stream);
        drop((checked, bytes));
        let me = self.clone();
        // On its own: an answer the sandbox stopped waiting for is billed all the same.
        let sent =
            tokio::spawn(async move { me.send(request, api, stream, bill, slot, room).await });
        sent.await
            .unwrap_or_else(|_| Err((StatusCode::BAD_GATEWAY, "The gateway failed".into())))
    }

    async fn send(
        &self,
        request: Request<Full<Bytes>>,
        api: Api,
        stream: bool,
        mut bill: Option<Bill>,
        slot: OwnedSemaphorePermit,
        room: [OwnedSemaphorePermit; 2],
    ) -> Result<Response<Answer>, (StatusCode, String)> {
        let silent = || {
            (
                StatusCode::BAD_GATEWAY,
                "The provider did not answer".to_string(),
            )
        };
        let response = tokio::time::timeout(ANSWER_LIMIT, self.client.request(request))
            .await
            .map_err(|_| silent())?;
        let failed = !response.as_ref().is_ok_and(|r| r.status().is_success());
        if let Some(bill) = bill.as_mut().filter(|_| failed) {
            bill.cost = 0.0;
        }
        drop(room);
        let response = response.map_err(|_| silent())?;
        let status = response.status();
        // An error about the key can repeat part of it.
        if matches!(status.as_u16(), 401 | 403) || status.is_redirection() {
            return Err((
                StatusCode::BAD_GATEWAY,
                "The provider refused this sandbox's account. Its owner can check the key.".into(),
            ));
        }
        let mut answer = Response::builder().status(status);
        for name in ["content-type", "request-id", "x-request-id", "retry-after"] {
            if let Some(value) = response.headers().get(name) {
                answer = answer.header(name, value);
            }
        }
        let meter = Meter::new(api, stream);
        let (tx, rx) = mpsc::channel(16);
        tokio::spawn(async move {
            let _slot = slot;
            relay(response.into_body(), tx, meter, bill.filter(|_| !failed)).await;
        });
        Ok(answer.body(Answer(rx)).expect("valid answer"))
    }
}

type Refused = (StatusCode, String);

fn busy() -> Refused {
    let why = "Too many requests at once. Try again in a moment.";
    (StatusCode::TOO_MANY_REQUESTS, why.into())
}

/// None when the owner's server costs nothing, or when nobody knows; `guests.create` refuses the
/// second together with a spending limit.
pub fn price_of(upstream: &Upstream, model: &str) -> Option<Price> {
    if upstream.no_cost || !upstream.official() {
        return None;
    }
    models::price(upstream.api, model)
}

/// A held amount. Whatever happens to the request, it is settled once, on drop.
struct Bill {
    ledger: Arc<Ledger>,
    price: Price,
    hold: f64,
    /// The whole hold until the answer says what it used.
    cost: f64,
}

impl Drop for Bill {
    fn drop(&mut self) {
        self.ledger.settle(self.hold, self.cost);
    }
}

/// Copies the answer to the sandbox. It is read to its end even when nobody listens any more: the
/// provider bills it, and only its end says how much.
async fn relay(mut body: Incoming, tx: mpsc::Sender<Bytes>, mut meter: Meter, bill: Option<Bill>) {
    let copy = async {
        while let Some(Ok(frame)) = body.frame().await {
            if let Ok(data) = frame.into_data() {
                if bill.is_some() {
                    meter.feed(&data);
                }
                let _ = tx.send(data).await;
            }
        }
    };
    let _ = tokio::time::timeout(ANSWER_LIMIT, copy).await;
    drop(tx);
    if let (Some(mut bill), Some(usage)) = (bill, meter.finish()) {
        bill.cost = usage.cost(&bill.price);
    }
}

/// The request as the provider gets it. Only these headers: a client header can hide the usage
/// from the answer (Codex sends one that does), pick another workspace or carry a credential.
fn outgoing(
    upstream: &Upstream,
    checked: &Checked,
    given: &HeaderMap,
) -> Result<Request<Full<Bytes>>, ()> {
    let mut request = Request::post(format!("{}{}", upstream.base, checked.path))
        .header("content-type", "application/json")
        .header("accept-encoding", "identity")
        .header("user-agent", "frogg-sandbox-gateway");
    if upstream.api == Api::Anthropic {
        let version = given
            .get("anthropic-version")
            .and_then(|v| v.to_str().ok())
            .filter(|v| v.len() == 10 && v.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
            .unwrap_or("2023-06-01");
        request = request.header("anthropic-version", version);
        if let Some(beta) = &checked.beta {
            request = request.header("anthropic-beta", beta);
        }
    }
    if let Some(key) = &upstream.key {
        let (name, value) = match upstream.api {
            Api::Anthropic if !upstream.bearer => ("x-api-key", key.expose().to_string()),
            Api::Gemini => ("x-goog-api-key", key.expose().to_string()),
            _ => ("authorization", format!("Bearer {}", key.expose())),
        };
        let mut value = HeaderValue::from_str(&value).map_err(|_| ())?;
        value.set_sensitive(true);
        request = request.header(name, value);
    }
    request
        .body(Full::new(Bytes::from(checked.body.to_string())))
        .map_err(|_| ())
}

/// What the meter reads of an answer. The rest is skipped, not kept: it can repeat the request.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Event {
    #[serde(rename = "type")]
    kind: Option<String>,
    usage: Option<Value>,
    output: Option<Vec<Item>>,
    message: Option<Answered>,
    response: Option<Answered>,
    #[serde(rename = "usageMetadata")]
    metadata: Option<Value>,
    candidates: Option<Vec<Candidate>>,
    #[serde(rename = "promptFeedback")]
    feedback: Option<Feedback>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Answered {
    usage: Option<Value>,
    output: Option<Vec<Item>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Item {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Candidate {
    #[serde(rename = "finishReason")]
    reason: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Feedback {
    #[serde(rename = "blockReason")]
    reason: Option<String>,
}

/// Reads an answer's usage as it passes.
struct Meter {
    api: Api,
    stream: bool,
    kept: Vec<u8>,
    overflow: bool,
    usage: Usage,
    done: bool,
}

impl Meter {
    fn new(api: Api, stream: bool) -> Self {
        Self {
            api,
            stream,
            kept: Vec::new(),
            overflow: false,
            usage: Usage::default(),
            done: false,
        }
    }

    fn feed(&mut self, data: &[u8]) {
        if self.kept.len() + data.len() > MAX_KEPT {
            self.overflow = true;
            self.kept.clear();
        }
        if self.overflow {
            return;
        }
        self.kept.extend_from_slice(data);
        if self.stream {
            while let Some(end) = self.kept.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.kept.drain(..=end).collect();
                self.line(&line);
            }
        }
    }

    fn line(&mut self, line: &[u8]) {
        let line = line.trim_ascii();
        let Some(data) = line.strip_prefix(b"data:") else {
            return;
        };
        if let Ok(event) = serde_json::from_slice::<Event>(data) {
            self.event(event);
        }
    }

    fn event(&mut self, event: Event) {
        let kind = event.kind.unwrap_or_default();
        let (usage, last) = match self.api {
            Api::Anthropic => match kind.as_str() {
                "message_start" => (event.message.and_then(|m| m.usage), false),
                "message_delta" | "message" => (event.usage, true),
                _ => return,
            },
            Api::Responses => {
                let ends = [
                    "response.completed",
                    "response.incomplete",
                    "response.failed",
                ];
                let answer = match (self.stream, ends.contains(&kind.as_str())) {
                    (true, false) => return,
                    (true, true) => event.response.unwrap_or_default(),
                    (false, _) => Answered {
                        usage: event.usage,
                        output: event.output,
                    },
                };
                // OpenAI bills searches apart from the tokens; the answer lists each one.
                let items = answer.output.unwrap_or_default();
                let searches = items.iter().filter(|i| i.kind == "web_search_call").count();
                self.usage.searches = self.usage.searches.max(searches as u64);
                (answer.usage, true)
            }
            Api::Chat => (event.usage, true),
            Api::Gemini => {
                let last = event
                    .candidates
                    .iter()
                    .flatten()
                    .any(|c| c.reason.is_some())
                    || event.feedback.is_some_and(|f| f.reason.is_some());
                (event.metadata, last)
            }
        };
        if let Some(usage) = usage.filter(Value::is_object) {
            self.usage = self.usage.max(Usage::read(self.api, &usage));
            self.done |= last;
        }
    }

    /// The usage, when the answer came to an end that says it.
    fn finish(mut self) -> Option<Usage> {
        let rest = std::mem::take(&mut self.kept);
        if self.stream {
            self.line(&rest);
        } else if let Ok(answer) = serde_json::from_slice::<Event>(&rest) {
            self.event(answer);
        }
        (self.done && !self.overflow).then_some(self.usage)
    }
}

/// The body of an answer, as it comes in.
struct Answer(mpsc::Receiver<Bytes>);

impl Body for Answer {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0.poll_recv(cx).map(|b| b.map(|b| Ok(Frame::data(b))))
    }
}

/// An error in a shape every CLI here reads.
fn refusal(status: StatusCode, why: &str) -> Response<Answer> {
    let kind = match status.as_u16() {
        401 => "authentication_error",
        402 => "billing_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        502 => "api_error",
        _ => "permission_error",
    };
    let body = json!({ "type": "error", "error": {
        "type": kind, "code": status.as_u16(), "status": kind.to_uppercase(), "message": why,
    }});
    let (tx, rx) = mpsc::channel(1);
    let _ = tx.try_send(Bytes::from(body.to_string()));
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Answer(rx))
        .expect("valid answer")
}

#[cfg(test)]
#[path = "gateway_tests.rs"]
mod tests;
