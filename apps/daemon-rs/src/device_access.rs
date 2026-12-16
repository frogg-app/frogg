//! The claim and pairing-request routes, served by the front over its session
//! channel (`device-access-routes.ts` in the server):
//!
//! - `POST /api/setup/claim`             redeem an offer token or pairing code,
//!                                       or claim an unclaimed daemon in claim mode
//! - `POST /api/setup/request`           ask an owner for access
//! - `GET  /api/setup/request/:pollId`   poll that request
//!
//! The front parses and validates the body, throttles per client and decides
//! whether a claimant is local; the worker's `/internal/front/device-access`
//! runs the store step (offers, codes and requests live only in its memory,
//! and it mints into `principals.json`). `/api/auth/login`, `/api/setup/offer`
//! (QR rendering, offer endpoints) and `/api/identity/proof` (the daemon key,
//! phase 5) stay on the worker.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Map, Value};

use crate::auth_rate_limit::AuthFailureLimiter;
use crate::http_proxy::FRONT_SECRET_HEADER;
use crate::live::LiveCtx;

/// `DEVICE_NAME_MAX_LENGTH` in `device-access.ts`.
const DEVICE_NAME_MAX: usize = 120;
/// `express.json({ limit: "8kb" })`.
pub const BODY_LIMIT: usize = 8 * 1024;

/// A parsed body as express hands it on: JSON only for a JSON content type,
/// otherwise empty. Err is express's own 400 for JSON it cannot parse.
pub fn parse_body(content_type: Option<&str>, bytes: &[u8]) -> Result<Map<String, Value>, ()> {
    let json = content_type.is_some_and(|ct| {
        let ct = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        ct == "application/json" || ct.ends_with("+json")
    });
    if !json || bytes.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(map)) => Ok(map),
        // express.json is strict: only objects and arrays; an array fails zod.
        Ok(Value::Array(_)) => Ok(Map::from_iter([("__array".into(), Value::Null)])),
        _ => Err(()),
    }
}

/// `DeviceNameSchema`: trimmed, 1..=120 characters. Outer None: absent;
/// Some(None): present but invalid.
fn device_name(body: &Map<String, Value>, key: &str) -> Option<Option<String>> {
    let value = body.get(key)?;
    let Some(s) = value.as_str() else {
        return Some(None);
    };
    let trimmed = s.trim();
    let n = trimmed.chars().count();
    Some(
        (1..=DEVICE_NAME_MAX)
            .contains(&n)
            .then(|| trimmed.to_string()),
    )
}

fn optional_string(
    body: &Map<String, Value>,
    key: &str,
    max: Option<usize>,
) -> Result<Option<String>, ()> {
    match body.get(key) {
        None => Ok(None),
        Some(Value::String(s)) if !s.is_empty() && max.is_none_or(|m| s.chars().count() <= m) => {
            Ok(Some(s.clone()))
        }
        _ => Err(()),
    }
}

#[derive(Debug, PartialEq)]
pub struct ClaimRequest {
    pub token: Option<String>,
    pub pairing_code: Option<String>,
    pub claim: bool,
    pub device_name: Option<String>,
}

/// `DeviceClaimRequestSchema`.
pub fn parse_claim(body: &Map<String, Value>) -> Option<ClaimRequest> {
    if body.contains_key("__array") {
        return None;
    }
    let token = optional_string(body, "token", None).ok()?;
    let pairing_code = optional_string(body, "pairingCode", Some(32)).ok()?;
    let claim = match body.get("claim") {
        None => false,
        Some(Value::Bool(true)) => true,
        _ => return None,
    };
    let device_name = match device_name(body, "deviceName") {
        Some(None) => return None,
        other => other.flatten(),
    };
    let label = match device_name_or_invalid(body, "label") {
        Err(()) => return None,
        Ok(label) => label,
    };
    Some(ClaimRequest {
        token,
        pairing_code,
        claim,
        device_name: device_name.or(label),
    })
}

fn device_name_or_invalid(body: &Map<String, Value>, key: &str) -> Result<Option<String>, ()> {
    match device_name(body, key) {
        Some(None) => Err(()),
        other => Ok(other.flatten()),
    }
}

/// `PairingRequestCreateSchema`.
pub fn parse_pairing_request(body: &Map<String, Value>) -> Option<String> {
    if body.contains_key("__array") {
        return None;
    }
    device_name(body, "deviceName").flatten()
}

fn error(status: u16, message: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
        Json(json!({ "error": message })),
    )
        .into_response()
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert("Cache-Control", "no-store".parse().unwrap());
    response
}

/// One store step on the worker. None: the worker is not there or refused
/// (then the caller hands the request to the worker as before).
async fn op(ctx: &LiveCtx, body: Value) -> Option<(String, Value)> {
    let url = ctx.upstream.borrow().clone()?;
    let (status, reply) = ctx
        .proxy
        .post_json(
            &url,
            "/internal/front/device-access",
            (FRONT_SECRET_HEADER, &ctx.secret),
            &body,
        )
        .await?;
    if status != 200 {
        return None;
    }
    let outcome = reply.get("outcome")?.as_str()?.to_string();
    Some((outcome, reply.get("result").cloned().unwrap_or(Value::Null)))
}

/// `createDeviceClaimHandler`. None: the worker could not be reached.
pub async fn claim(
    ctx: &LiveCtx,
    limiter: &AuthFailureLimiter,
    key: &str,
    local_claimant: bool,
    body: Result<Map<String, Value>, ()>,
) -> Option<Response> {
    let Some(request) = body.ok().as_ref().and_then(parse_claim) else {
        return Some(error(400, "Invalid claim request"));
    };
    if limiter.is_blocked(key) {
        return Some(error(429, "Too many failed attempts"));
    }
    let ways = [
        request.token.is_some(),
        request.pairing_code.is_some(),
        request.claim,
    ]
    .into_iter()
    .filter(|w| *w)
    .count();
    if ways != 1 {
        return Some(error(
            400,
            "Send exactly one of token, pairingCode or claim",
        ));
    }
    let name = request.device_name.clone();
    let minted = |result: Value| (StatusCode::CREATED, Json(result)).into_response();
    if let Some(token) = request.token {
        let (outcome, result) = op(
            ctx,
            json!({ "op": "offer", "token": token, "deviceName": name }),
        )
        .await?;
        return Some(if outcome == "ok" {
            limiter.record_success(key);
            minted(result)
        } else {
            limiter.record_failure(key);
            tracing::warn!("Rejected pairing claim with an unknown, used, or expired token");
            error(403, "Invalid or expired claim token")
        });
    }
    if let Some(code) = request.pairing_code {
        let (outcome, result) = op(
            ctx,
            json!({ "op": "code", "pairingCode": code, "deviceName": name }),
        )
        .await?;
        return Some(if outcome == "ok" {
            limiter.record_success(key);
            minted(result)
        } else {
            limiter.record_failure(key);
            error(403, "Invalid or expired pairing code")
        });
    }
    let (outcome, result) = op(
        ctx,
        json!({ "op": "open", "deviceName": name, "localClaimant": local_claimant }),
    )
    .await?;
    Some(match outcome.as_str() {
        "ok" => minted(result),
        "not_claim_mode" => error(409, "This daemon is not in claim mode"),
        "not_local" => {
            limiter.record_failure(key);
            error(403, "This daemon can only be claimed from the host itself")
        }
        _ => {
            limiter.record_failure(key);
            error(409, "This daemon has already been claimed")
        }
    })
}

/// `createPairingRequestCreateHandler`.
pub async fn request(
    ctx: &LiveCtx,
    limiter: &AuthFailureLimiter,
    key: &str,
    remote_address: &str,
    body: Result<Map<String, Value>, ()>,
) -> Option<Response> {
    let Some(name) = body.ok().as_ref().and_then(parse_pairing_request) else {
        return Some(error(400, "Invalid pairing request"));
    };
    if limiter.is_blocked(key) {
        return Some(error(429, "Too many failed attempts"));
    }
    let (outcome, result) = op(
        ctx,
        json!({ "op": "request", "deviceName": name, "remoteAddress": remote_address }),
    )
    .await?;
    Some(match outcome.as_str() {
        "ok" => no_store((StatusCode::CREATED, Json(result)).into_response()),
        "unclaimed" => error(409, "This daemon has not been claimed yet"),
        _ => error(429, "Too many pending pairing requests"),
    })
}

/// `createPairingRequestPollHandler`.
pub async fn poll(ctx: &LiveCtx, poll_id: &str) -> Option<Response> {
    let (_, result) = op(ctx, json!({ "op": "poll", "pollId": poll_id })).await?;
    Some(no_store(Json(result).into_response()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn claim_bodies_follow_the_schema() {
        assert_eq!(
            parse_claim(&obj(
                json!({ "token": "t", "label": "  Phone ", "extra": 1 })
            )),
            Some(ClaimRequest {
                token: Some("t".into()),
                pairing_code: None,
                claim: false,
                device_name: Some("Phone".into()),
            })
        );
        // deviceName wins over the legacy label.
        assert_eq!(
            parse_claim(&obj(
                json!({ "claim": true, "deviceName": "A", "label": "B" })
            ))
            .unwrap()
            .device_name
            .as_deref(),
            Some("A")
        );
        for bad in [
            json!({ "token": "" }),
            json!({ "token": 1 }),
            json!({ "pairingCode": "x".repeat(33) }),
            json!({ "claim": false }),
            json!({ "deviceName": "   " }),
            json!({ "label": "x".repeat(121) }),
        ] {
            assert!(parse_claim(&obj(bad.clone())).is_none(), "{bad}");
        }
        // No ways at all still parses; the handler answers "exactly one".
        assert!(parse_claim(&Map::new()).is_some());
    }

    #[test]
    fn bodies_parse_like_express_json() {
        assert_eq!(parse_body(Some("text/plain"), b"{\"a\":1}"), Ok(Map::new()));
        assert_eq!(
            parse_body(Some("application/json; charset=utf-8"), b"{\"a\":1}"),
            Ok(obj(json!({ "a": 1 })))
        );
        assert!(parse_body(Some("application/json"), b"{nope").is_err());
        assert!(parse_claim(&parse_body(Some("application/json"), b"[]").unwrap()).is_none());
        assert_eq!(
            parse_pairing_request(&obj(json!({ "deviceName": " Tablet " }))),
            Some("Tablet".into())
        );
        assert_eq!(parse_pairing_request(&Map::new()), None);
    }
}
