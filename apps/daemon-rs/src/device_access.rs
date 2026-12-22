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
//! and it mints into `principals.json`).
//!
//! - `POST /api/auth/login`              the front checks the password and throttles;
//!                                       the worker mints the owner device
//! - `POST /api/setup/offer`             the front gates and renders the QR; the
//!                                       worker issues the offer into its store
//!
//! `/api/identity/proof` goes to the worker, or `Devices::identity_proof` without one.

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
    /// Optional base64 Ed25519 device signing key (user profiles); never required.
    pub sign_public_key: Option<String>,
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
        // Malformed or absent: ignored, the device pairs as before.
        sign_public_key: body
            .get("signPublicKey")
            .and_then(Value::as_str)
            .filter(|k| k.len() <= 64)
            .map(str::to_string),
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

/// Nothing the caller did wrong, so never counted against it.
fn damaged() -> Response {
    error(503, crate::device_store::DAMAGED_MESSAGE)
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert("Cache-Control", "no-store".parse().unwrap());
    response
}

/// Where the store step runs: the worker over the session channel, or, for a
/// front with no worker, the front's own stores (`device_store.rs`).
#[derive(Clone, Copy)]
pub enum Store<'a> {
    Worker(&'a LiveCtx),
    Native(
        &'a crate::device_store::Devices,
        &'a crate::auth::AuthConfig,
    ),
}

/// One store step. None: the worker is not there or refused (then the caller
/// hands the request to the worker as before).
async fn op(store: Store<'_>, body: Value) -> Option<(String, Value)> {
    let ctx = match store {
        Store::Worker(ctx) => ctx,
        Store::Native(devices, auth) => return devices.op(&body, auth),
    };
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
    ctx: Store<'_>,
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
    let sign_key = request.sign_public_key.clone();
    let minted = |result: Value| {
        if let (Store::Native(devices, _), Some(key), Some(id)) = (
            ctx,
            sign_key.as_deref(),
            result.get("credentialId").and_then(Value::as_str),
        ) {
            crate::identity::rpc::register_key_b64(devices.home(), id, key);
        }
        (StatusCode::CREATED, Json(result)).into_response()
    };
    if let Some(token) = request.token {
        let (outcome, result) = op(
            ctx,
            json!({ "op": "offer", "token": token, "deviceName": name }),
        )
        .await?;
        if outcome == crate::device_store::DAMAGED {
            return Some(damaged());
        }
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
        if outcome == crate::device_store::DAMAGED {
            return Some(damaged());
        }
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
        crate::device_store::DAMAGED => damaged(),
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
    ctx: Store<'_>,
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
        crate::device_store::DAMAGED => damaged(),
        "unclaimed" => error(409, "This daemon has not been claimed yet"),
        _ => error(429, "Too many pending pairing requests"),
    })
}

/// `PasswordLoginRequestSchema`: password 1..=1024 characters, optional device name.
pub fn parse_login(body: &Map<String, Value>) -> Option<(String, Option<String>)> {
    if body.contains_key("__array") {
        return None;
    }
    let password = match body.get("password") {
        Some(Value::String(p)) if (1..=1024).contains(&p.chars().count()) => p.clone(),
        _ => return None,
    };
    let name = device_name_or_invalid(body, "deviceName").ok()?;
    Some((password, name))
}

/// `createPasswordLoginHandler`. `password_hash` is the daemon password, if any.
/// None: the worker could not be reached.
pub async fn login(
    ctx: Store<'_>,
    limiter: &AuthFailureLimiter,
    key: &str,
    password_hash: Option<String>,
    body: Result<Map<String, Value>, ()>,
) -> Option<Response> {
    let Some((password, name)) = body.ok().as_ref().and_then(parse_login) else {
        return Some(error(400, "Invalid login request"));
    };
    if limiter.is_blocked(key) {
        return Some(error(429, "Too many failed attempts"));
    }
    let Some(hash) = password_hash else {
        return Some(error(409, "This daemon has no password configured"));
    };
    let ok = tokio::task::spawn_blocking(move || crate::auth::verify_password(&password, &hash))
        .await
        .unwrap_or(false);
    if !ok {
        limiter.record_failure(key);
        return Some(error(401, "Unauthorized"));
    }
    let (outcome, result) = op(ctx, json!({ "op": "login", "deviceName": name })).await?;
    if outcome == crate::device_store::DAMAGED {
        return Some(damaged());
    }
    if outcome != "ok" {
        return None;
    }
    limiter.record_success(key);
    Some((StatusCode::CREATED, Json(result)).into_response())
}

/// `OfferRequestSchema`: `{ qr?: "svg" | "terminal" }`; anything else renders no QR.
pub fn parse_offer_qr(body: &Result<Map<String, Value>, ()>) -> Option<&'static str> {
    match body.as_ref().ok()?.get("qr")?.as_str()? {
        "svg" => Some("svg"),
        "terminal" => Some("terminal"),
        _ => None,
    }
}

/// Issues a direct claim offer (`buildDirectClaimOffer`): the store's outcome and
/// `{ url, expiresAt, endpoints }`. None: the worker could not be reached.
pub async fn issue_offer(
    ctx: Store<'_>,
    request_host: Option<&str>,
    use_tls: bool,
) -> Option<(String, Value)> {
    let mut body = json!({ "op": "issue_offer", "useTls": use_tls });
    if let Some(host) = request_host {
        body["requestHost"] = json!(host);
    }
    op(ctx, body)
        .await
        .map(|(outcome, result)| (outcome.to_string(), result))
}

/// `createSetupOfferHandler`, after its credential gate. None: the worker could
/// not be reached.
pub async fn offer(
    ctx: Store<'_>,
    request_host: Option<&str>,
    use_tls: bool,
    claimed: bool,
    qr_mode: Option<&'static str>,
) -> Option<Response> {
    let (outcome, result) = issue_offer(ctx, request_host, use_tls).await?;
    if outcome == crate::device_store::DAMAGED {
        return Some(damaged());
    }
    if outcome != "ok" {
        let message = result
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Could not issue an offer");
        return Some(error(409, message));
    }
    let url = result.get("url")?.as_str()?.to_string();
    let qr = match qr_mode {
        Some("svg") => crate::pairing_qr::svg(&url),
        Some("terminal") => crate::pairing_qr::terminal(&url),
        _ => None,
    };
    Some(no_store(
        Json(json!({
            "url": url,
            "expiresAt": result.get("expiresAt").cloned().unwrap_or(Value::Null),
            "endpoints": result.get("endpoints").cloned().unwrap_or(Value::Null),
            "claimed": claimed,
            "qr": qr,
        }))
        .into_response(),
    ))
}

/// Whether a claim offer token is live in the worker's store, without consuming it.
/// False when the worker is not there: it holds every offer.
pub async fn offer_live(ctx: Store<'_>, token: &str) -> bool {
    op(ctx, json!({ "op": "offer_live", "token": token }))
        .await
        .is_some_and(|(outcome, result)| outcome == "ok" && result["live"] == true)
}

/// `createPairingRequestPollHandler`.
pub async fn poll(ctx: Store<'_>, poll_id: &str) -> Option<Response> {
    let (outcome, result) = op(ctx, json!({ "op": "poll", "pollId": poll_id })).await?;
    if outcome == crate::device_store::DAMAGED {
        return Some(damaged());
    }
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
                sign_public_key: None,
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
    fn login_bodies_follow_the_schema() {
        assert_eq!(
            parse_login(&obj(
                json!({ "password": "pw", "deviceName": " Mac ", "x": 1 })
            )),
            Some(("pw".into(), Some("Mac".into())))
        );
        assert_eq!(
            parse_login(&obj(json!({ "password": "pw" }))),
            Some(("pw".into(), None))
        );
        for bad in [
            json!({}),
            json!({ "password": "" }),
            json!({ "password": "x".repeat(1025) }),
            json!({ "password": 1 }),
            json!({ "password": "pw", "deviceName": "  " }),
        ] {
            assert!(parse_login(&obj(bad.clone())).is_none(), "{bad}");
        }
    }

    /// A password set through `auth.password.set` signs in on both paths; an old bcrypt hash
    /// still does; a wrong password is refused.
    #[tokio::test]
    async fn a_password_set_by_rpc_signs_in() {
        let home = std::env::temp_dir().join(format!("frogg-login-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let devices = crate::device_store::Devices::new(&home, "srv", "host", "127.0.0.1:0");
        let unset = crate::auth::AuthConfig::default();
        let ctx = crate::device_rpc::Ctx {
            devices: Some(&devices),
            home: &home,
            auth: &unset,
            caller: None,
            role: crate::auth::Role::Owner,
        };
        let reply = crate::device_rpc::handle(
            &ctx,
            &json!({ "type": "auth.password.set.request", "requestId": "r", "password": "correct horse" }),
        )
        .unwrap();
        assert_eq!(reply["payload"]["error"], Value::Null);
        let config: Value =
            serde_json::from_slice(&std::fs::read(home.join("config.json")).unwrap()).unwrap();
        let saved = config["daemon"]["auth"]["password"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(saved.starts_with("scrypt$"));

        for hash in [saved, bcrypt::hash("correct horse", 4).unwrap()] {
            let auth = crate::auth::AuthConfig {
                password_hash: Some(hash.clone()),
                ..Default::default()
            };
            let limiter = AuthFailureLimiter::default();
            for (password, status) in [("correct horse", 201), ("wrong horse", 401)] {
                let response = login(
                    Store::Native(&devices, &auth),
                    &limiter,
                    "192.0.2.7",
                    Some(hash.clone()),
                    Ok(obj(json!({ "password": password }))),
                )
                .await
                .unwrap();
                assert_eq!(response.status(), status, "{password} against {hash}");
            }
        }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn offer_qr_mode_is_svg_terminal_or_none() {
        assert_eq!(
            parse_offer_qr(&Ok(obj(json!({ "qr": "svg" })))),
            Some("svg")
        );
        assert_eq!(
            parse_offer_qr(&Ok(obj(json!({ "qr": "terminal" })))),
            Some("terminal")
        );
        assert_eq!(parse_offer_qr(&Ok(obj(json!({ "qr": "png" })))), None);
        assert_eq!(parse_offer_qr(&Err(())), None);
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
