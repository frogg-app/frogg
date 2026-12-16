//! `connector-http.ts`: the OAuth 2.1 authorization server (RFC 8414 metadata, RFC 7591
//! dynamic registration, PKCE S256, RFC 7009 revocation), protected-resource metadata
//! (RFC 9728) and the bearer-protected MCP endpoint. Transport-agnostic: the same code answers
//! the local `/connector` route and requests the relay tunnels at `/d/<serverId>`.

use axum::http::{header, HeaderMap};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::mcp::Backend;
use super::store::{normalize_scopes, IssuedTokens, Store, SCOPES};
use super::url::{is_allowed_redirect_uri, with_params};
use super::HttpResponse;

/// One request below the connector's base URL.
pub struct Request<'a> {
    pub method: &'a str,
    /// Below the base, starting with "/" (e.g. "/mcp", "/oauth/token").
    pub path: &'a str,
    /// The raw query string, without "?".
    pub query: &'a str,
    pub headers: &'a HeaderMap,
    pub body: &'a [u8],
}

fn json_response(status: u16, body: &Value, extra: Vec<(String, String)>) -> HttpResponse {
    let mut headers = vec![
        ("content-type".to_string(), "application/json".to_string()),
        ("cache-control".to_string(), "no-store".to_string()),
    ];
    headers.extend(extra);
    HttpResponse {
        status,
        headers,
        body: body.to_string().into_bytes(),
    }
}

fn ok_json(body: &Value) -> HttpResponse {
    json_response(200, body, Vec::new())
}

fn oauth_error(error: &str, description: &str, status: u16) -> HttpResponse {
    json_response(
        status,
        &json!({ "error": error, "error_description": description }),
        Vec::new(),
    )
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' | '<' | '>' | '"' | '\'' => out.push_str(&format!("&#{};", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

/// `verifyPkceS256`.
pub fn verify_pkce_s256(verifier: &str, challenge: &str) -> bool {
    let well_formed = (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'));
    if !well_formed {
        return false;
    }
    let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    computed.len() == challenge.len() && bool::from(computed.as_bytes().ct_eq(challenge.as_bytes()))
}

pub fn authorization_server_metadata(base: &str) -> Value {
    json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "revocation_endpoint": format!("{base}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": SCOPES,
    })
}

pub fn protected_resource_metadata(base: &str) -> Value {
    json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": SCOPES,
        "bearer_methods_supported": ["header"],
        "resource_name": "Frogg",
    })
}

fn consent_page(client_name: &str, user_code: &str, scopes: &[String], status_url: &str) -> String {
    let scope_text = if scopes.iter().any(|s| s == "operate") {
        "see your agents and to-dos, and start agents, send prompts and answer approvals"
    } else {
        "see your agents, approvals and to-dos (read only)"
    };
    let name = escape_html(client_name);
    let status_url = serde_json::to_string(status_url).unwrap_or_default();
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Connect {name} to Frogg</title>
<style>body{{font-family:system-ui,sans-serif;max-width:28rem;margin:4rem auto;padding:0 1rem;color:#1b1f1b}}
.code{{font:600 2rem ui-monospace,monospace;letter-spacing:.15em;padding:1rem;border-radius:.5rem;background:#eef3ee;text-align:center}}
.muted{{color:#5b645b}}</style></head>
<body><h1>Connect to Frogg</h1>
<p><strong>{name}</strong> wants to {scope}.</p>
<p>Open Frogg on a paired device, go to <em>Settings &rarr; Claude connector</em>, and approve the request showing this code:</p>
<div class="code" id="code">{code}</div>
<p class="muted" id="status">Waiting for approval&hellip;</p>
<script>
(async function poll(){{
  try {{
    const res = await fetch({status_url}, {{cache:"no-store"}});
    const body = await res.json();
    if (body.redirectTo) {{ location.replace(body.redirectTo); return; }}
    if (body.status === "expired") {{ document.getElementById("status").textContent = "This request expired. Start the connection again."; return; }}
  }} catch (e) {{}}
  setTimeout(poll, 2000);
}})();
</script></body></html>"#,
        scope = escape_html(scope_text),
        code = escape_html(user_code),
    )
}

/// `URLSearchParams.get`: the first value.
fn param(pairs: &[(String, String)], key: &str) -> Option<String> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

fn query_pairs(raw: &[u8]) -> Vec<(String, String)> {
    form_urlencoded::parse(raw)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// `readForm`: a JSON object's string fields, or an urlencoded body.
fn read_form(req: &Request<'_>) -> Vec<(String, String)> {
    let content_type = req
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if content_type.contains("application/json") {
        let body: Map<String, Value> = serde_json::from_slice(req.body).unwrap_or_default();
        return body
            .into_iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
            .collect();
    }
    query_pairs(req.body)
}

fn unauthorized(base: &str, error: Option<&str>) -> HttpResponse {
    let mut parts = vec![
        format!("resource_metadata=\"{base}/.well-known/oauth-protected-resource\""),
        format!("scope=\"{}\"", SCOPES.join(" ")),
    ];
    if let Some(e) = error {
        parts.insert(0, format!("error=\"{e}\""));
    }
    json_response(
        401,
        &json!({ "error": error.unwrap_or("unauthorized") }),
        vec![(
            "www-authenticate".into(),
            format!("Bearer {}", parts.join(", ")),
        )],
    )
}

fn register(store: &Store, req: &Request<'_>) -> HttpResponse {
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(req.body) else {
        return oauth_error("invalid_client_metadata", "Body must be JSON", 400);
    };
    let redirect_uris: Vec<String> = body
        .get("redirect_uris")
        .and_then(Value::as_array)
        .map(|uris| {
            uris.iter()
                .filter_map(|u| u.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if redirect_uris.is_empty() || redirect_uris.len() > 10 {
        return oauth_error(
            "invalid_redirect_uri",
            "Between one and ten redirect_uris are required",
            400,
        );
    }
    if let Some(bad) = redirect_uris.iter().find(|u| !is_allowed_redirect_uri(u)) {
        return oauth_error(
            "invalid_redirect_uri",
            &format!("Redirect URI must be https or loopback: {bad}"),
            400,
        );
    }
    if body
        .get("token_endpoint_auth_method")
        .is_some_and(|m| m != "none")
    {
        return oauth_error(
            "invalid_client_metadata",
            "Only public clients (auth method none)",
            400,
        );
    }
    let name = body
        .get("client_name")
        .and_then(Value::as_str)
        .unwrap_or("Unnamed client");
    let client = store.register_client(name, redirect_uris);
    json_response(
        201,
        &json!({
            "client_id": client.client_id,
            "client_id_issued_at": client.created_at / 1000,
            "client_name": client.client_name,
            "redirect_uris": client.redirect_uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        }),
        Vec::new(),
    )
}

fn redirect(location: String) -> HttpResponse {
    HttpResponse {
        status: 302,
        headers: vec![("location".into(), location)],
        body: Vec::new(),
    }
}

fn authorize(store: &Store, req: &Request<'_>, base: &str) -> HttpResponse {
    let params = query_pairs(req.query.as_bytes());
    let get = |k: &str| param(&params, k);
    let client = store.client(&get("client_id").unwrap_or_default());
    let redirect_uri = get("redirect_uri").unwrap_or_default();
    // Never redirect to an unvalidated URI: errors before this point render inline.
    let Some(client) = client else {
        return oauth_error("invalid_client", "Unknown client_id", 400);
    };
    if !client.redirect_uris.contains(&redirect_uri) {
        return oauth_error(
            "invalid_request",
            "redirect_uri is not registered for this client",
            400,
        );
    }
    let state = get("state");
    let fail = |error: &str, description: &str| {
        let mut set = vec![
            ("error", error.to_string()),
            ("error_description", description.to_string()),
        ];
        if let Some(s) = state.clone().filter(|s| !s.is_empty()) {
            set.push(("state", s));
        }
        redirect(with_params(&redirect_uri, &set))
    };
    if get("response_type").as_deref() != Some("code") {
        return fail("unsupported_response_type", "response_type must be code");
    }
    let challenge = get("code_challenge").unwrap_or_default();
    let challenge_ok = challenge.len() == 43
        && challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if get("code_challenge_method").as_deref() != Some("S256") || !challenge_ok {
        return fail(
            "invalid_request",
            "PKCE with code_challenge_method=S256 is required",
        );
    }
    let Some(scopes) = normalize_scopes(get("scope").as_deref()) else {
        return fail(
            "invalid_scope",
            &format!("Scopes are: {}", SCOPES.join(", ")),
        );
    };
    let resource = get("resource");
    if let Some(r) = resource.as_deref().filter(|r| !r.is_empty()) {
        if r != format!("{base}/mcp") && r != base {
            return fail("invalid_target", "Unknown resource");
        }
    }
    let consent = store.create_consent(
        &client,
        &redirect_uri,
        scopes.clone(),
        state,
        &challenge,
        resource,
    );
    let status_url = format!(
        "{base}/oauth/authorize/status?consent={}",
        form_urlencoded::byte_serialize(consent.consent_id.as_bytes()).collect::<String>()
    );
    HttpResponse {
        status: 200,
        headers: vec![
            ("content-type".into(), "text/html; charset=utf-8".into()),
            ("cache-control".into(), "no-store".into()),
            ("x-frame-options".into(), "DENY".into()),
            (
                "content-security-policy".into(),
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'".into(),
            ),
        ],
        body: consent_page(&client.client_name, &consent.user_code, &scopes, &status_url)
            .into_bytes(),
    }
}

fn authorize_status(store: &Store, req: &Request<'_>) -> HttpResponse {
    let params = query_pairs(req.query.as_bytes());
    let consent_id = param(&params, "consent").unwrap_or_default();
    match store.consent(&consent_id) {
        None => ok_json(&json!({ "status": "expired" })),
        Some(c) => ok_json(&json!({ "status": c.status.as_str(), "redirectTo": c.redirect_to })),
    }
}

fn token_body(tokens: &IssuedTokens) -> Value {
    json!({
        "access_token": tokens.access_token,
        "token_type": "Bearer",
        "expires_in": tokens.expires_in,
        "refresh_token": tokens.refresh_token,
        "scope": tokens.scopes.join(" "),
    })
}

fn token(store: &Store, req: &Request<'_>) -> HttpResponse {
    let form = read_form(req);
    let get = |k: &str| param(&form, k);
    let client_id = get("client_id").unwrap_or_default();
    if store.client(&client_id).is_none() {
        return oauth_error("invalid_client", "Unknown client_id", 401);
    }
    match get("grant_type").as_deref() {
        Some("authorization_code") => {
            let code = store.consume_auth_code(&get("code").unwrap_or_default());
            let Some(code) = code.filter(|c| c.client_id == client_id) else {
                return oauth_error(
                    "invalid_grant",
                    "Authorization code is invalid or expired",
                    400,
                );
            };
            if let Some(uri) = get("redirect_uri").filter(|u| !u.is_empty()) {
                if uri != code.redirect_uri {
                    return oauth_error("invalid_grant", "redirect_uri mismatch", 400);
                }
            }
            if !verify_pkce_s256(
                &get("code_verifier").unwrap_or_default(),
                &code.code_challenge,
            ) {
                return oauth_error("invalid_grant", "PKCE verification failed", 400);
            }
            ok_json(&token_body(&store.issue_tokens(&client_id, code.scopes)))
        }
        Some("refresh_token") => {
            match store.refresh(&client_id, &get("refresh_token").unwrap_or_default()) {
                Some(tokens) => ok_json(&token_body(&tokens)),
                None => oauth_error("invalid_grant", "Refresh token is invalid or expired", 400),
            }
        }
        _ => oauth_error(
            "unsupported_grant_type",
            "Use authorization_code or refresh_token",
            400,
        ),
    }
}

fn revoke(store: &Store, req: &Request<'_>) -> HttpResponse {
    if let Some(token) = param(&read_form(req), "token").filter(|t| !t.is_empty()) {
        store.revoke_token(&token);
    }
    HttpResponse {
        status: 200,
        headers: Vec::new(),
        body: Vec::new(),
    }
}

/// `/^Bearer\s+(.+)$/i`, trimmed.
fn bearer(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, rest) = value.split_at_checked(6)?;
    if !scheme.eq_ignore_ascii_case("bearer") || !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let token = rest.trim();
    (!token.is_empty()).then(|| token.to_string())
}

async fn mcp(
    store: &Store,
    backend: &dyn Backend,
    version: &str,
    req: &Request<'_>,
    base: &str,
) -> HttpResponse {
    let Some(token) = bearer(req.headers) else {
        return unauthorized(base, None);
    };
    let Some(grant) = store.authenticate(&token) else {
        return unauthorized(base, Some("invalid_token"));
    };
    if req.method != "POST" {
        return json_response(
            405,
            &json!({ "jsonrpc": "2.0", "error": { "code": -32000, "message": "Method not allowed" }, "id": null }),
            Vec::new(),
        );
    }
    super::mcp::handle(backend, &grant.scopes, version, req.headers, req.body).await
}

/// `createConnectorHttpHandler(..)(request)`.
pub async fn handle(
    store: &Store,
    backend: &dyn Backend,
    version: &str,
    req: Request<'_>,
    base: &str,
) -> HttpResponse {
    if !store.is_enabled() {
        return json_response(
            404,
            &json!({ "error": "Claude connector is disabled on this host" }),
            Vec::new(),
        );
    }
    let method = req.method.to_ascii_uppercase();
    let path = req.path;
    match method.as_str() {
        "OPTIONS" => HttpResponse {
            status: 204,
            headers: vec![
                ("access-control-allow-origin".into(), "*".into()),
                (
                    "access-control-allow-methods".into(),
                    "GET, POST, OPTIONS".into(),
                ),
                (
                    "access-control-allow-headers".into(),
                    "authorization, content-type, mcp-protocol-version".into(),
                ),
            ],
            body: Vec::new(),
        },
        "GET" if path.starts_with("/.well-known/oauth-protected-resource") => {
            ok_json(&protected_resource_metadata(base))
        }
        "GET"
            if path.starts_with("/.well-known/oauth-authorization-server")
                || path.starts_with("/.well-known/openid-configuration") =>
        {
            ok_json(&authorization_server_metadata(base))
        }
        "POST" if path == "/oauth/register" => register(store, &req),
        "GET" if path == "/oauth/authorize" => authorize(store, &req, base),
        "GET" if path == "/oauth/authorize/status" => authorize_status(store, &req),
        "POST" if path == "/oauth/token" => token(store, &req),
        "POST" if path == "/oauth/revoke" => revoke(store, &req),
        _ if path == "/mcp" => {
            let req = Request {
                method: &method,
                ..req
            };
            mcp(store, backend, version, &req, base).await
        }
        _ => json_response(404, &json!({ "error": "not_found" }), Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::mcp::tests::{Fake, NOW};
    use super::*;

    const BASE: &str = "https://relay.test/d/srv_1";
    const REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";

    fn store() -> Store {
        let s = Store::new(None);
        s.set_enabled(true);
        s
    }

    fn backend() -> Fake {
        Fake {
            now: NOW,
            ..Default::default()
        }
    }

    async fn call(
        store: &Store,
        method: &str,
        target: &str,
        headers: &HeaderMap,
        body: &[u8],
    ) -> (u16, Value, HttpResponse) {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let fake = backend();
        let req = Request {
            method,
            path,
            query,
            headers,
            body,
        };
        let r = handle(store, &fake, "1.0.0", req, BASE).await;
        let v = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
        (r.status, v, r)
    }

    fn header_of<'a>(r: &'a HttpResponse, name: &str) -> Option<&'a str> {
        r.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn json_headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        h
    }

    fn pkce() -> (String, String) {
        let verifier = "v".repeat(50);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        (verifier, challenge)
    }

    #[test]
    fn pkce_s256_matches_rfc_7636() {
        // RFC 7636 appendix B.
        assert!(verify_pkce_s256(
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        ));
        assert!(!verify_pkce_s256(
            "short",
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        ));
        assert!(!verify_pkce_s256(
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cX"
        ));
    }

    #[tokio::test]
    async fn disabled_connector_is_404() {
        let s = Store::new(None);
        let (status, v, _) = call(
            &s,
            "GET",
            "/.well-known/oauth-protected-resource",
            &HeaderMap::new(),
            b"",
        )
        .await;
        assert_eq!(status, 404);
        assert_eq!(v["error"], "Claude connector is disabled on this host");
    }

    #[tokio::test]
    async fn metadata_and_registration() {
        let s = store();
        let (_, v, _) = call(
            &s,
            "GET",
            "/.well-known/oauth-authorization-server",
            &HeaderMap::new(),
            b"",
        )
        .await;
        assert_eq!(v["token_endpoint"], format!("{BASE}/oauth/token"));
        assert_eq!(v["scopes_supported"], json!(["read", "operate"]));
        let (_, v, _) = call(
            &s,
            "GET",
            "/.well-known/oauth-protected-resource/mcp",
            &HeaderMap::new(),
            b"",
        )
        .await;
        assert_eq!(v["resource"], format!("{BASE}/mcp"));
        let bad = json!({ "redirect_uris": ["http://evil.example/cb"] }).to_string();
        let (status, v, _) = call(
            &s,
            "POST",
            "/oauth/register",
            &json_headers(),
            bad.as_bytes(),
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(v["error"], "invalid_redirect_uri");
        let secret = json!({ "redirect_uris": [REDIRECT], "token_endpoint_auth_method": "client_secret_post" }).to_string();
        let (status, _, _) = call(
            &s,
            "POST",
            "/oauth/register",
            &json_headers(),
            secret.as_bytes(),
        )
        .await;
        assert_eq!(status, 400);
        let (status, v, _) = call(&s, "POST", "/oauth/register", &json_headers(), b"nope").await;
        assert_eq!(
            (status, v["error"].as_str()),
            (400, Some("invalid_client_metadata"))
        );
    }

    #[tokio::test]
    async fn full_oauth_flow_then_mcp() {
        let s = store();
        let reg = json!({ "client_name": "Claude", "redirect_uris": [REDIRECT] }).to_string();
        let (status, v, _) = call(
            &s,
            "POST",
            "/oauth/register",
            &json_headers(),
            reg.as_bytes(),
        )
        .await;
        assert_eq!(status, 201);
        let client_id = v["client_id"].as_str().unwrap().to_string();
        let (verifier, challenge) = pkce();
        let q = format!(
            "/oauth/authorize?client_id={client_id}&redirect_uri={}&response_type=code&code_challenge={challenge}&code_challenge_method=S256&scope=read%20operate&state=xyz&resource={}",
            form_urlencoded::byte_serialize(REDIRECT.as_bytes()).collect::<String>(),
            form_urlencoded::byte_serialize(format!("{BASE}/mcp").as_bytes()).collect::<String>(),
        );
        let (status, _, page) = call(&s, "GET", &q, &HeaderMap::new(), b"").await;
        assert_eq!(status, 200);
        assert_eq!(header_of(&page, "x-frame-options"), Some("DENY"));
        let html = String::from_utf8(page.body.clone()).unwrap();
        let pending = s.pending_consents();
        assert_eq!(pending.len(), 1);
        assert!(html.contains(&pending[0].user_code));
        assert!(html.contains("start agents, send prompts"));
        let status_path = format!("/oauth/authorize/status?consent={}", pending[0].consent_id);
        let (_, v, _) = call(&s, "GET", &status_path, &HeaderMap::new(), b"").await;
        assert_eq!(v, json!({ "status": "pending", "redirectTo": null }));
        // The owner approves from a paired device (the update RPC).
        let approved = s
            .respond_to_consent(&pending[0].consent_id, true, None)
            .unwrap();
        let (_, v, _) = call(&s, "GET", &status_path, &HeaderMap::new(), b"").await;
        let to = v["redirectTo"].as_str().unwrap();
        assert_eq!(Some(to), approved.redirect_to.as_deref());
        assert!(to.starts_with(&format!("{REDIRECT}?code=")) && to.ends_with("&state=xyz"));
        let code = to.split("code=").nth(1).unwrap().split('&').next().unwrap();
        let mut form = HeaderMap::new();
        form.insert(
            header::CONTENT_TYPE,
            "application/x-www-form-urlencoded".parse().unwrap(),
        );
        let wrong = format!(
            "grant_type=authorization_code&client_id={client_id}&code={code}&code_verifier={}",
            "w".repeat(50)
        );
        let (status, v, _) = call(&s, "POST", "/oauth/token", &form, wrong.as_bytes()).await;
        assert_eq!((status, v["error"].as_str()), (400, Some("invalid_grant")));
        // The failed exchange consumed the code; a fresh approval is needed.
        let (_, _, _) = call(&s, "GET", &q, &HeaderMap::new(), b"").await;
        let consent = s.pending_consents().pop().unwrap();
        let again = s
            .respond_to_consent(&consent.consent_id, true, None)
            .unwrap();
        let to = again.redirect_to.unwrap();
        let code = to.split("code=").nth(1).unwrap().split('&').next().unwrap();
        let body = format!("grant_type=authorization_code&client_id={client_id}&code={code}&code_verifier={verifier}&redirect_uri={}",
            form_urlencoded::byte_serialize(REDIRECT.as_bytes()).collect::<String>());
        let (status, tokens, _) = call(&s, "POST", "/oauth/token", &form, body.as_bytes()).await;
        assert_eq!(status, 200);
        assert_eq!(tokens["token_type"], "Bearer");
        assert_eq!(tokens["scope"], "read operate");
        // MCP with the token.
        let access = tokens["access_token"].as_str().unwrap();
        let mut h = json_headers();
        h.insert(
            header::ACCEPT,
            "application/json, text/event-stream".parse().unwrap(),
        );
        h.insert(
            header::AUTHORIZATION,
            format!("Bearer {access}").parse().unwrap(),
        );
        let list = br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let (status, v, _) = call(&s, "POST", "/mcp", &h, list).await;
        assert_eq!(status, 200);
        assert!(v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "create_todo"));
        // Refresh rotates; JSON bodies work for the token endpoint too.
        let refresh = json!({ "grant_type": "refresh_token", "client_id": client_id,
            "refresh_token": tokens["refresh_token"] })
        .to_string();
        let (status, rotated, _) = call(
            &s,
            "POST",
            "/oauth/token",
            &json_headers(),
            refresh.as_bytes(),
        )
        .await;
        assert_eq!(status, 200);
        let (status, _, _) = call(
            &s,
            "POST",
            "/oauth/token",
            &json_headers(),
            refresh.as_bytes(),
        )
        .await;
        assert_eq!(status, 400);
        let (status, _, _) = call(&s, "POST", "/mcp", &h, list).await;
        assert_eq!(status, 401, "the rotated-out access token stops working");
        // Revocation.
        let revoke = format!("token={}", rotated["refresh_token"].as_str().unwrap());
        let (status, _, _) = call(&s, "POST", "/oauth/revoke", &form, revoke.as_bytes()).await;
        assert_eq!(status, 200);
        assert!(s.connected_clients().is_empty());
    }

    #[tokio::test]
    async fn authorize_errors_redirect_only_to_registered_uris() {
        let s = store();
        let client = s.register_client("c", vec![REDIRECT.into()]);
        let enc = form_urlencoded::byte_serialize(REDIRECT.as_bytes()).collect::<String>();
        let (status, v, _) = call(
            &s,
            "GET",
            "/oauth/authorize?client_id=nope",
            &HeaderMap::new(),
            b"",
        )
        .await;
        assert_eq!((status, v["error"].as_str()), (400, Some("invalid_client")));
        let other = format!(
            "/oauth/authorize?client_id={}&redirect_uri=https%3A%2F%2Fevil%2Fcb",
            client.client_id
        );
        let (status, v, _) = call(&s, "GET", &other, &HeaderMap::new(), b"").await;
        assert_eq!(
            (status, v["error"].as_str()),
            (400, Some("invalid_request"))
        );
        let no_pkce = format!(
            "/oauth/authorize?client_id={}&redirect_uri={enc}&response_type=code&state=s",
            client.client_id
        );
        let (status, _, r) = call(&s, "GET", &no_pkce, &HeaderMap::new(), b"").await;
        assert_eq!(status, 302);
        let location = header_of(&r, "location").unwrap();
        assert!(location.starts_with(&format!(
            "{REDIRECT}?error=invalid_request&error_description=PKCE"
        )));
        assert!(location.ends_with("&state=s"));
        let (_, challenge) = pkce();
        let bad_scope = format!("/oauth/authorize?client_id={}&redirect_uri={enc}&response_type=code&code_challenge={challenge}&code_challenge_method=S256&scope=admin", client.client_id);
        let (_, _, r) = call(&s, "GET", &bad_scope, &HeaderMap::new(), b"").await;
        assert!(header_of(&r, "location")
            .unwrap()
            .contains("error=invalid_scope"));
        let bad_resource = format!("/oauth/authorize?client_id={}&redirect_uri={enc}&response_type=code&code_challenge={challenge}&code_challenge_method=S256&resource=https%3A%2F%2Fother", client.client_id);
        let (_, _, r) = call(&s, "GET", &bad_resource, &HeaderMap::new(), b"").await;
        assert!(header_of(&r, "location")
            .unwrap()
            .contains("error=invalid_target"));
    }

    #[tokio::test]
    async fn mcp_requires_a_valid_bearer() {
        let s = store();
        let (status, v, r) = call(&s, "POST", "/mcp", &HeaderMap::new(), b"{}").await;
        assert_eq!(status, 401);
        assert_eq!(v["error"], "unauthorized");
        assert_eq!(
            header_of(&r, "www-authenticate"),
            Some(format!("Bearer resource_metadata=\"{BASE}/.well-known/oauth-protected-resource\", scope=\"read operate\"").as_str())
        );
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, "bearer fcat_nope".parse().unwrap());
        let (status, v, r) = call(&s, "POST", "/mcp", &h, b"{}").await;
        assert_eq!((status, v["error"].as_str()), (401, Some("invalid_token")));
        assert!(header_of(&r, "www-authenticate")
            .unwrap()
            .starts_with("Bearer error=\"invalid_token\""));
        let client = s.register_client("c", vec![REDIRECT.into()]);
        let tokens = s.issue_tokens(&client.client_id, vec!["read".into()]);
        h.insert(
            header::AUTHORIZATION,
            format!("Bearer {}", tokens.access_token).parse().unwrap(),
        );
        let (status, v, _) = call(&s, "GET", "/mcp", &h, b"").await;
        assert_eq!(
            (status, v["error"]["message"].as_str()),
            (405, Some("Method not allowed"))
        );
        let (status, _, r) = call(&s, "OPTIONS", "/mcp", &HeaderMap::new(), b"").await;
        assert_eq!(status, 204);
        assert_eq!(header_of(&r, "access-control-allow-origin"), Some("*"));
        let (status, _, _) = call(&s, "GET", "/nothing", &HeaderMap::new(), b"").await;
        assert_eq!(status, 404);
    }
}
