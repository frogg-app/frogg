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
use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use tokio::net::UnixListener;
use tokio::sync::{mpsc, Semaphore};

use super::accounts::{Secret, Upstream};
use super::models::{self, Api, Price, Usage};
use super::policy::{self, Checked, Rules};
use super::spend::Ledger;

/// What the APIs take at most.
const MAX_REQUEST: usize = 32 * 1024 * 1024;
/// What is kept of an answer to find its usage in.
const MAX_KEPT: usize = 32 * 1024 * 1024;
const MAX_REQUESTS: usize = 16;
const ANSWER_LIMIT: Duration = Duration::from_secs(30 * 60);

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
}

impl Gateway {
    pub fn new(grants: HashMap<String, Grant>, token: Secret, ledger: Arc<Ledger>) -> Self {
        let mut http = HttpConnector::new();
        http.enforce_http(false);
        http.set_connect_timeout(Some(Duration::from_secs(10)));
        // As elsewhere in the daemon (`workspaces/https.rs`).
        #[allow(deprecated)]
        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_provider_and_webpki_roots(rustls::crypto::ring::default_provider())
            .expect("TLS setup")
            .https_or_http()
            .enable_http1()
            .wrap_connector(http);
        Self {
            grants,
            token,
            ledger,
            client: Client::builder(TokioExecutor::new()).build(https),
            slots: Arc::new(Semaphore::new(MAX_REQUESTS)),
        }
    }

    pub async fn serve(self: Arc<Self>, listener: UnixListener) {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let me = self.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |request| {
                    let me = me.clone();
                    async move { Ok::<_, Infallible>(me.answer(request).await) }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .timer(hyper_util::rt::TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(60))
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
        let slot = self.slots.clone().try_acquire_owned().map_err(|_| {
            (
                StatusCode::TOO_MANY_REQUESTS,
                "Too many requests at once".into(),
            )
        })?;
        let bytes = Limited::new(body, MAX_REQUEST)
            .collect()
            .await
            .map_err(|_| {
                (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "The request is too large".into(),
                )
            })?
            .to_bytes();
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
        let api = grant.upstream.api;
        let me = self.clone();
        // On its own: an answer the sandbox stopped waiting for is billed all the same.
        let sent =
            tokio::spawn(async move { me.send(request, api, checked.stream, bill, slot).await });
        sent.await
            .unwrap_or_else(|_| Err((StatusCode::BAD_GATEWAY, "The gateway failed".into())))
    }

    async fn send(
        &self,
        request: Request<Full<Bytes>>,
        api: Api,
        stream: bool,
        mut bill: Option<Bill>,
        slot: tokio::sync::OwnedSemaphorePermit,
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
        if let Ok(event) = serde_json::from_slice::<Value>(data) {
            self.event(&event);
        }
    }

    fn event(&mut self, event: &Value) {
        let kind = event["type"].as_str().unwrap_or("");
        let (usage, last) = match self.api {
            Api::Anthropic => match kind {
                "message_start" => (&event["message"]["usage"], false),
                "message_delta" => (&event["usage"], true),
                "message" => (&event["usage"], true),
                _ => return,
            },
            Api::Responses => {
                if !self.stream {
                    self.searches(event);
                    (&event["usage"], true)
                } else if matches!(
                    kind,
                    "response.completed" | "response.incomplete" | "response.failed"
                ) {
                    self.searches(&event["response"]);
                    (&event["response"]["usage"], true)
                } else {
                    return;
                }
            }
            Api::Chat => (&event["usage"], true),
            Api::Gemini => (
                &event["usageMetadata"],
                event["candidates"][0]["finishReason"].is_string()
                    || event["promptFeedback"]["blockReason"].is_string(),
            ),
        };
        if usage.is_object() {
            self.usage = self.usage.max(Usage::read(self.api, usage));
            self.done |= last;
        }
    }

    /// OpenAI bills searches apart from the tokens; the answer lists each one.
    fn searches(&mut self, response: &Value) {
        let calls = response["output"].as_array().into_iter().flatten();
        let count = calls.filter(|i| i["type"] == "web_search_call").count();
        self.usage.searches = self.usage.searches.max(count as u64);
    }

    /// The usage, when the answer came to an end that says it.
    fn finish(mut self) -> Option<Usage> {
        let rest = std::mem::take(&mut self.kept);
        if self.stream {
            self.line(&rest);
        } else if let Ok(answer) = serde_json::from_slice::<Value>(&rest) {
            self.event(&answer);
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
