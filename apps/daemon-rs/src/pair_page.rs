//! The pairing landing page, ported from `server/pairing-code-page.ts`,
//! `pairing-page-chrome.ts` and `pairing-code-route.ts`, plus the standalone service
//! from `pair-page-server.ts` / `pair-page-cli.ts` (`frogg-daemond --pair-page`).
//!
//! The HTML is byte-identical to the TS renderer for the same inputs; the goldens in
//! `tests/fixtures/pair-page` come from it (`generate.mts` there regenerates them).
//!
//! Public by design (the code is the secret) and incurious: anything that is not a
//! live pairing code renders the same "expired" page. On the daemon the claim-offer
//! store lives in the Node worker, so whether an own offer is still live is asked
//! over the session channel (`offer_live`); a front without a worker has issued no
//! offers, so its own codes render as expired, as an empty store would.

use std::net::SocketAddr;
use std::path::Path;

use axum::extract::Query;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use base64::Engine;
use serde_json::{json, Map, Value};

use crate::branding;

const MAX_CODE_LENGTH: usize = 8192;

/// `CONTENT_SECURITY_POLICY` in pairing-page-chrome.ts.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// `escapeHtml`.
pub fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn styles() -> String {
    use branding::*;
    format!(
        r#"
:root{{color-scheme:light dark;--accent:{da};--accent-fg:{dafg};--bg:{dbg};--card:{dbg};--fg:{dfg};--muted:{dfg};--border:#52616b}}
@media (prefers-color-scheme:light){{:root{{--accent:{la};--accent-fg:{lafg};--bg:{lbg};--card:{lbg};--fg:{lfg};--muted:{lfg};--border:#c0c9cf}}}}
*{{box-sizing:border-box}}html,body{{margin:0;height:100%}}
body{{background:var(--bg);color:var(--fg);font:15px/1.5 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;display:flex;align-items:center;justify-content:center;padding:24px}}
main{{width:100%;max-width:520px;background:var(--card);border:1px solid var(--border);border-radius:14px;padding:28px 28px 22px}}
.brand{{display:flex;align-items:center;gap:10px;margin-bottom:6px}}
.brand .dot{{width:12px;height:12px;border-radius:50%;background:var(--accent)}}
.brand b{{letter-spacing:.06em;font-size:13px;color:var(--accent)}}
h1{{font-size:22px;margin:0 0 6px}}p{{margin:0 0 12px;color:var(--muted)}}
.host{{color:var(--fg);font-weight:600}}
.qr{{display:flex;justify-content:center;background:#fff;border-radius:10px;padding:12px;margin:16px 0}}
.qr svg{{width:220px;height:220px}}
ol{{padding-left:20px;margin:0 0 14px;color:var(--fg)}}ol li{{margin:4px 0}}
.link{{display:block;word-break:break-all;font:12px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace;background:var(--bg);border:1px solid var(--border);border-radius:8px;padding:10px;color:var(--fg);text-decoration:none}}
.row{{display:flex;gap:10px;align-items:center;margin-top:12px;flex-wrap:wrap}}
button,.button{{display:inline-block;background:var(--accent);color:var(--accent-fg);border:0;border-radius:8px;padding:9px 14px;font:inherit;font-weight:600;cursor:pointer;text-decoration:none}}
button.secondary{{background:transparent;color:var(--accent);border:1px solid var(--accent)}}
.status{{font-size:13px;color:var(--muted)}}
.meta{{margin-top:16px;font-size:12px;color:var(--muted);border-top:1px solid var(--border);padding-top:10px}}
"#,
        da = COLOR_DARK_ACCENT,
        dafg = COLOR_DARK_ACCENT_FOREGROUND,
        dbg = COLOR_DARK_BACKGROUND,
        dfg = COLOR_DARK_FOREGROUND,
        la = COLOR_LIGHT_ACCENT,
        lafg = COLOR_LIGHT_ACCENT_FOREGROUND,
        lbg = COLOR_LIGHT_BACKGROUND,
        lfg = COLOR_LIGHT_FOREGROUND,
    )
}

fn shell(title: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n<meta name=\"robots\" content=\"noindex\">\n<title>{}</title>\n<style>{}</style>\n</head>\n<body>\n<main>\n  <div class=\"brand\"><span class=\"dot\"></span><b>{}</b></div>\n{}\n</main>\n</body>\n</html>\n",
        escape_html(title),
        styles(),
        escape_html(branding::NAME),
        body
    )
}

/// `renderExpiredPairingPage`: the only thing an unknown, malformed or expired code renders.
pub fn render_expired() -> String {
    shell(
        &format!("{} pairing", branding::NAME),
        &format!(
            "  <h1>This pairing link has expired</h1>\n  <p>Pairing links are single-use and valid for a few minutes. Run <code>{} pair</code> on the machine running the daemon to get a new one.</p>",
            escape_html(branding::CLI_NAME)
        ),
    )
}

const SCRIPT: &str = r#"
(function(){
  var copy=document.getElementById('copy');
  if(copy){copy.addEventListener('click',function(){
    // The full link: every app version accepts it, the bare payload only newer ones.
    var link=location.origin+'/code/'+document.body.dataset.code;
    if(navigator.clipboard){navigator.clipboard.writeText(link).then(function(){copy.textContent='Copied';});}
  });}
  var pairHere=document.getElementById('pair-here');
  if(pairHere){pairHere.addEventListener('click',function(event){
    event.preventDefault();
    // The web UI runs the claim itself: it redeems the single-use token and
    // stores the returned credential as this host's password.
    location.href='/#offer='+document.body.dataset.code;
  });}
})();
"#;

/// `renderPairingCodePage`.
pub fn render_code_page(
    code: &str,
    hostname: Option<&str>,
    qr_svg: Option<&str>,
    can_pair_this_browser: bool,
) -> String {
    let name = escape_html(branding::NAME);
    let escaped_code = escape_html(code);
    // `buildPairingDeepLink(`#offer=${code}`)`: the trimmed payload after the prefix.
    let deep_link = match code.trim() {
        "" => None,
        payload => Some(format!(
            "{}://pair#offer={payload}",
            branding::PAIRING_SCHEME
        )),
    };
    let open_in_app = deep_link
        .map(|link| {
            format!(
                "<a class=\"button\" href=\"{}\">Open in {name}</a>",
                escape_html(&link)
            )
        })
        .unwrap_or_default();
    let pair_here = if can_pair_this_browser {
        "<button id=\"pair-here\" type=\"button\" class=\"secondary\">Pair this browser</button>"
    } else {
        ""
    };
    let qr = match qr_svg {
        Some(svg) => format!("<div class=\"qr\">{svg}</div>"),
        None => "<p>QR rendering is unavailable; use the code below.</p>".to_string(),
    };
    let host = match hostname {
        Some(h) if !h.is_empty() => format!(
            "<p>This link pairs a device with the {name} daemon on <span class=\"host\">{}</span>.</p>",
            escape_html(h)
        ),
        _ => format!("<p>This link pairs a device with an {name} daemon.</p>"),
    };
    let body = format!(
        "  <h1>Pair with {name}</h1>\n{host}\n  {qr}\n  <ol>\n    <li>On a phone: open the {name} app and scan the code above.</li>\n    <li>On a computer with the {name} desktop app: <em>Open in {name}</em>.</li>\n    <li>Or open the app, choose <em>Paste pairing link</em>, and paste the copied link.</li>\n  </ol>\n  <p class=\"link\" id=\"code\">{escaped_code}</p>\n  <div class=\"row\">\n    {open_in_app}\n    {pair_here}\n    <button id=\"copy\" type=\"button\" class=\"secondary\">Copy link</button>\n  </div>\n  <div class=\"meta\">Pairing codes are single-use and expire after a few minutes. Treat this one like a password: anyone who has it can pair with the daemon.</div>\n<script>{SCRIPT}</script>"
    );
    shell(&format!("Pair with {}", branding::NAME), &body).replacen(
        "<body>",
        &format!("<body data-code=\"{escaped_code}\">"),
        1,
    )
}

/// `ClaimGatePageInput`.
pub struct ClaimGate<'a> {
    pub hostname: &'a str,
    pub server_id: &'a str,
    pub version: &'a str,
    pub pairing_url: &'a str,
    pub qr_svg: Option<&'a str>,
    pub expires_at: &'a str,
    pub endpoints: &'a [String],
}

/// `renderClaimGatePage` (`server/claim-gate-page.ts`): what the web UI serves in place
/// of the app while the daemon is unclaimed. Self-contained; polls `/api/setup/status`
/// until a device has paired, then reloads into the app.
pub fn render_claim_gate(input: &ClaimGate<'_>) -> String {
    let name = escape_html(branding::NAME);
    let url = escape_html(input.pairing_url);
    // `buildPairingDeepLink`: the offer payload after `#offer=`.
    let open_in_app = input
        .pairing_url
        .split_once("#offer=")
        .map(|(_, payload)| payload.trim())
        .filter(|payload| !payload.is_empty())
        .map(|payload| {
            let link = format!("{}://pair#offer={payload}", branding::PAIRING_SCHEME);
            format!(
                "<a id=\"open-app\" class=\"button\" href=\"{}\">Open in {name} app</a>",
                escape_html(&link)
            )
        })
        .unwrap_or_default();
    let qr = match input.qr_svg {
        Some(svg) => format!("<div class=\"qr\">{svg}</div>"),
        None => "<p>QR rendering is unavailable; use the link below.</p>".to_string(),
    };
    let endpoints = input
        .endpoints
        .iter()
        .map(|e| escape_html(e))
        .collect::<Vec<_>>()
        .join(", ");
    let paired = serde_json::to_string(&format!("Paired. Loading {}…", branding::NAME))
        .unwrap_or_default()
        .replace('<', "\\u003c");
    let script = format!(
        r#"
(function(){{
  var status=document.getElementById('status');
  var expiresAt=new Date(document.body.dataset.expiresAt).getTime();
  var copy=document.getElementById('copy');
  copy.addEventListener('click',function(){{
    var link=document.getElementById('link').getAttribute('href');
    if(navigator.clipboard){{navigator.clipboard.writeText(link).then(function(){{copy.textContent='Copied';}});}}
  }});
  document.getElementById('refresh').addEventListener('click',function(){{location.reload();}});
  function tick(){{
    if(Date.now()>expiresAt){{status.textContent='This pairing code expired. Refresh for a new one.';return;}}
    fetch('/api/setup/status',{{cache:'no-store'}}).then(function(r){{return r.json();}}).then(function(s){{
      if(s&&s.claimed){{status.textContent={paired};setTimeout(function(){{location.reload();}},600);return;}}
      var left=Math.max(0,Math.round((expiresAt-Date.now())/60000));
      status.textContent='Waiting for a device to pair… code valid for about '+left+' min.';
      setTimeout(tick,2000);
    }}).catch(function(){{status.textContent='Daemon unreachable, retrying…';setTimeout(tick,3000);}});
  }}
  tick();
}})();
"#
    );
    let cli = escape_html(branding::CLI_NAME);
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n<meta name=\"robots\" content=\"noindex\">\n<title>Claim this {name} daemon</title>\n<style>{styles}</style>\n</head>\n<body data-expires-at=\"{expires}\">\n<main>\n  <div class=\"brand\"><span class=\"dot\"></span><b>{name}</b></div>\n  <h1>Claim this {name} daemon</h1>\n  <p>This {name} daemon on <span class=\"host\">{host}</span> has not been claimed yet. The first device that pairs becomes its owner.</p>\n  {qr}\n  <ol>\n    <li>On a phone, scan this code with the {name} app. On a computer with the {name} desktop app installed, <em>Open in {name} app</em> opens the link directly.</li>\n    <li>Or open the app, choose <em>Paste pairing link</em>, and paste the link below.</li>\n    <li>This page switches to {name} as soon as the device is paired.</li>\n  </ol>\n  <a id=\"link\" class=\"link\" href=\"{url}\">{url}</a>\n  <div class=\"row\">\n    {open_in_app}\n    <button id=\"copy\" type=\"button\" class=\"secondary\">Copy link</button>\n    <button id=\"refresh\" class=\"secondary\" type=\"button\">New code</button>\n    <span id=\"status\" class=\"status\">Waiting for a device to pair…</span>\n  </div>\n  <div class=\"meta\">Reachable at {endpoints} · server {server} · {name} {version}. You are seeing this page because no device has claimed this daemon yet, and every device must register before it connects. On the daemon's own machine: <code>{cli} daemon pair</code>, or <code>{cli} daemon set-password</code> to use a password instead.</div>\n</main>\n<script>{script}</script>\n</body>\n</html>\n",
        styles = styles(),
        expires = escape_html(input.expires_at),
        host = escape_html(input.hostname),
        server = escape_html(input.server_id),
        version = escape_html(input.version),
    )
}

/// A decoded offer, as far as the page needs it.
#[derive(Debug, PartialEq)]
pub enum Offer {
    /// A relay (v2) offer: no expiry, no claim token.
    Relay,
    Direct {
        server_id: String,
        hostname: Option<String>,
        token: String,
        expires_at: String,
    },
}

fn non_empty(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// `z.boolean().optional()`: absent or a boolean.
fn optional_bool(obj: &Map<String, Value>, key: &str) -> bool {
    obj.get(key).is_none_or(Value::is_boolean)
}

fn relay_ok(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|r| non_empty(r, "endpoint").is_some() && optional_bool(r, "useTls"))
}

/// `parseAnyConnectionOfferFromUrl(`#offer=${code}`)`: base64url JSON checked against
/// `AnyConnectionOfferSchema`. None for anything malformed.
pub fn decode_offer(code: &str) -> Option<Offer> {
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::URL_SAFE,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let bytes = engine.decode(code.trim()).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let obj = value.as_object()?;
    non_empty(obj, "serverId")?;
    non_empty(obj, "daemonPublicKeyB64")?;
    match obj.get("v")?.as_f64()? {
        v if v == 2.0 => relay_ok(obj.get("relay")?).then_some(Offer::Relay),
        v if v == 3.0 => {
            if obj.get("product").is_some_and(|p| p != "frogg") {
                return None;
            }
            let hostname = match obj.get("hostname") {
                None => None,
                Some(Value::String(h)) => Some(h.clone()),
                Some(_) => return None,
            };
            let direct = obj.get("direct")?.as_object()?;
            let endpoints = direct.get("endpoints")?.as_array()?;
            if endpoints.is_empty()
                || !endpoints
                    .iter()
                    .all(|e| e.as_str().is_some_and(|s| !s.is_empty()))
                || !optional_bool(direct, "useTls")
            {
                return None;
            }
            if obj.get("relay").is_some_and(|r| !relay_ok(r)) {
                return None;
            }
            let claim = obj.get("claim")?.as_object()?;
            Some(Offer::Direct {
                server_id: non_empty(obj, "serverId")?,
                hostname,
                token: non_empty(claim, "token")?,
                expires_at: non_empty(claim, "expiresAt")?,
            })
        }
        _ => None,
    }
}

/// `Date.parse` for the ISO 8601 forms offers carry (`YYYY-MM-DD[THH:MM[:SS[.fff]]][Z|±HH:MM]`).
/// None stands in for `NaN`: an unparseable expiry never compares as past.
pub fn parse_iso_ms(value: &str) -> Option<i64> {
    let b = value.as_bytes();
    let num = |range: std::ops::Range<usize>| -> Option<i64> {
        let s = value.get(range)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let (mut h, mut mi, mut s, mut ms, mut offset_min) = (0, 0, 0, 0i64, 0i64);
    if b.len() > 10 {
        if b[10] != b'T' || b.len() < 16 || b[13] != b':' {
            return None;
        }
        h = num(11..13)?;
        mi = num(14..16)?;
        let mut i = 16;
        if b.get(i) == Some(&b':') {
            s = num(i + 1..i + 3)?;
            i += 3;
            if b.get(i) == Some(&b'.') {
                let start = i + 1;
                let mut end = start;
                while end < b.len() && b[end].is_ascii_digit() {
                    end += 1;
                }
                if end == start {
                    return None;
                }
                let digits = &value[start..end.min(start + 3)];
                ms = format!("{digits:0<3}").parse().ok()?;
                i = end;
            }
        }
        match b.get(i) {
            Some(b'Z') if i + 1 == b.len() => {}
            Some(sign @ (b'+' | b'-')) if b.len() == i + 6 && b[i + 3] == b':' => {
                let off = num(i + 1..i + 3)? * 60 + num(i + 4..i + 6)?;
                offset_min = if *sign == b'+' { off } else { -off };
            }
            // A date-time without an offset is local time in JS; offers always carry one.
            _ => return None,
        }
        if h > 24 || mi > 59 || s > 59 {
            return None;
        }
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 24 + h) * 60 + mi - offset_min) * 60_000 + s * 1000 + ms)
}

#[derive(Debug, PartialEq)]
pub struct Resolved {
    pub hostname: Option<String>,
    pub can_pair_this_browser: bool,
}

fn code_shape_ok(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= MAX_CODE_LENGTH
        && code
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// What a code needs checked against the claim-offer store, if anything.
pub enum Pending {
    Done(Option<Resolved>),
    /// An unexpired offer from this daemon: live only while its token is.
    OwnToken {
        token: String,
        hostname: Option<String>,
    },
}

/// `resolvePairingCode`, split around the store lookup (which may be remote).
pub fn resolve(code: &str, server_id: &str, now_ms: i64) -> Pending {
    if !code_shape_ok(code) {
        return Pending::Done(None);
    }
    match decode_offer(code) {
        None => Pending::Done(None),
        Some(Offer::Relay) => Pending::Done(Some(Resolved {
            hostname: None,
            can_pair_this_browser: false,
        })),
        Some(Offer::Direct {
            server_id: offer_server,
            hostname,
            token,
            expires_at,
        }) => {
            if parse_iso_ms(&expires_at).is_some_and(|at| at <= now_ms) {
                return Pending::Done(None);
            }
            if offer_server == server_id {
                Pending::OwnToken { token, hostname }
            } else {
                Pending::Done(Some(Resolved {
                    hostname: None,
                    can_pair_this_browser: false,
                }))
            }
        }
    }
}

pub fn finish(pending: Pending, token_live: bool) -> Option<Resolved> {
    match pending {
        Pending::Done(resolved) => resolved,
        Pending::OwnToken { hostname, .. } => token_live.then_some(Resolved {
            hostname,
            can_pair_this_browser: true,
        }),
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `createPairingCodeHandler`'s body for an already-resolved code: (status, HTML).
pub fn render(code: &str, resolved: Option<Resolved>, pairing_base_url: &str) -> (u16, String) {
    let Some(resolved) = resolved.filter(|_| !code.is_empty()) else {
        return (404, render_expired());
    };
    let url = if pairing_base_url.is_empty() {
        format!("{}://pair#offer={code}", branding::PAIRING_SCHEME)
    } else {
        format!("{}/code/{code}", pairing_base_url.trim_end_matches('/'))
    };
    let qr = crate::pairing_qr::svg(&url);
    (
        200,
        render_code_page(
            code,
            resolved.hostname.as_deref(),
            qr.as_deref(),
            resolved.can_pair_this_browser,
        ),
    )
}

/// The route's headers on a rendered page.
pub fn html_response(status: u16, html: String) -> Response {
    let mut response = (
        StatusCode::from_u16(status).unwrap_or(StatusCode::NOT_FOUND),
        html,
    )
        .into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response
}

/// `resolvePairingBaseUrl` over config.json's `app.pairingBaseUrl` / `app.baseUrl`.
fn persisted_pairing_base_url(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(home.join("config.json")).ok()?;
    let config: Value = serde_json::from_str(&text).ok()?;
    let app = config.get("app")?;
    ["pairingBaseUrl", "baseUrl"].iter().find_map(|key| {
        let trimmed = app
            .get(*key)?
            .as_str()?
            .trim()
            .trim_end_matches('/')
            .to_string();
        let superseded = branding::LEGACY_FROGG && trimmed == "https://frogg.app/pair";
        (!trimmed.is_empty() && !superseded).then_some(trimmed)
    })
}

/// The daemon's pairing base URL (`appBaseUrl` in config.ts): the env, then
/// config.json, then the brand's pairing service.
pub fn daemon_pairing_base_url(home: Option<&Path>) -> String {
    branding::env_value("PAIRING_BASE_URL")
        .or_else(|| {
            std::env::var("FROGG_APP_BASE_URL")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .or_else(|| home.and_then(persisted_pairing_base_url))
        .unwrap_or_else(|| branding::PAIRING_URL.to_string())
}

// ---------------------------------------------------------------------------
// Standalone service (`pair-page-server.ts`, `pair-page-cli.ts`).

#[derive(Clone)]
pub struct StandaloneOptions {
    pub pairing_base_url: String,
    pub root_redirect: String,
    /// A random id no offer can carry: every code is another daemon's.
    pub server_id: String,
}

impl StandaloneOptions {
    pub fn from_env() -> Self {
        Self {
            pairing_base_url: branding::env_value("PAIRING_BASE_URL")
                .unwrap_or_else(|| branding::PAIRING_URL.to_string()),
            root_redirect: branding::env_value("PAIR_ROOT_REDIRECT")
                .unwrap_or_else(|| branding::WEBSITE_URL.to_string()),
            server_id: format!("pair-page-{}", uuid::Uuid::new_v4()),
        }
    }
}

fn standalone_code(options: &StandaloneOptions, code: Option<&str>) -> Response {
    let code = code.map(str::trim).unwrap_or_default();
    let resolved = if code.is_empty() {
        None
    } else {
        // The service issues no offers: its store is always empty.
        finish(resolve(code, &options.server_id, now_ms()), false)
    };
    let (status, html) = render(code, resolved, &options.pairing_base_url);
    html_response(status, html)
}

async fn security_headers(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn typed(content_type: &'static str, status: StatusCode, body: String) -> Response {
    let mut response = (status, body).into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

/// `createPairPageApp`.
pub fn standalone_router(options: StandaloneOptions) -> Router {
    let by_path = options.clone();
    let by_query = options.clone();
    let root = options.root_redirect.clone();
    Router::new()
        .route(
            "/healthz",
            get(|| async {
                let mut response = typed(
                    "application/json; charset=utf-8",
                    StatusCode::OK,
                    json!({ "ok": true, "service": format!("{}-pair-page", branding::ID) })
                        .to_string(),
                );
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            }),
        )
        .route(
            "/robots.txt",
            get(|| async {
                typed(
                    "text/plain; charset=utf-8",
                    StatusCode::OK,
                    "User-agent: *\nDisallow: /\n".into(),
                )
            }),
        )
        .route(
            "/",
            get(move || {
                let root = root.clone();
                async move {
                    if root.is_empty() {
                        typed("text/html; charset=utf-8", StatusCode::OK, render_expired())
                    } else {
                        // express `res.redirect(302, url)`, body and all.
                        let body = format!("Found. Redirecting to {}", escape_html(&root));
                        let mut response =
                            typed("text/plain; charset=utf-8", StatusCode::FOUND, body);
                        if let Ok(location) = HeaderValue::from_str(&root) {
                            response.headers_mut().insert(header::LOCATION, location);
                        }
                        response
                    }
                }
            }),
        )
        .route(
            "/code/:code",
            get(
                move |axum::extract::Path(code): axum::extract::Path<String>| {
                    let options = by_path.clone();
                    async move { standalone_code(&options, Some(&code)) }
                },
            ),
        )
        .route(
            "/pair",
            get(
                move |Query(query): Query<std::collections::HashMap<String, String>>| {
                    let options = by_query.clone();
                    async move { standalone_code(&options, query.get("code").map(String::as_str)) }
                },
            ),
        )
        .fallback(|| async {
            typed(
                "text/html; charset=utf-8",
                StatusCode::NOT_FOUND,
                render_expired(),
            )
        })
        .layer(axum::middleware::from_fn(security_headers))
}

/// `pair-page-cli.ts`: `<PREFIX>_PAIR_HOST` (default 0.0.0.0), `<PREFIX>_PAIR_PORT`
/// (default 8787), `<PREFIX>_PAIRING_BASE_URL`, `<PREFIX>_PAIR_ROOT_REDIRECT`.
pub async fn run_standalone() -> anyhow::Result<()> {
    let host = branding::env_value("PAIR_HOST").unwrap_or_else(|| "0.0.0.0".into());
    let raw_port = branding::env_value("PAIR_PORT");
    let port = match raw_port.as_deref().map(str::parse::<u16>) {
        None => 8787,
        Some(Ok(port)) if port > 0 => port,
        _ => {
            eprintln!(
                "[{}-pair-page] invalid {}: {}",
                branding::ID,
                branding::env_key("PAIR_PORT"),
                raw_port.unwrap_or_default()
            );
            std::process::exit(1);
        }
    };
    let options = StandaloneOptions::from_env();
    let base = options.pairing_base_url.clone();
    let addr: SocketAddr = tokio::net::lookup_host((host.as_str(), port))
        .await?
        .next()
        .ok_or_else(|| anyhow::anyhow!("cannot resolve {host}"))?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!(
        "[{}-pair-page] listening on http://{host}:{port} for {base}",
        branding::ID
    );
    axum::serve(listener, standalone_router(options))
        .with_graceful_shutdown(async {
            shutdown_signal().await;
            // Don't let a hung keep-alive connection block the shutdown.
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                std::process::exit(0);
            });
        })
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async { match term.as_mut() { Some(t) => { t.recv().await; } None => std::future::pending().await } } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Case {
        name: String,
        code: String,
        live_tokens: Vec<String>,
        pairing_base_url: String,
        server_id: String,
        status: u16,
    }

    fn fixtures() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pair-page")
    }

    #[test]
    fn renders_byte_identical_to_node() {
        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(fixtures().join("cases.json")).unwrap())
                .unwrap();
        assert!(cases.len() >= 7);
        for case in cases {
            let pending = resolve(&case.code, &case.server_id, now_ms());
            let live = match &pending {
                Pending::OwnToken { token, .. } => case.live_tokens.contains(token),
                Pending::Done(_) => false,
            };
            let (status, html) = render(&case.code, finish(pending, live), &case.pairing_base_url);
            let golden =
                std::fs::read_to_string(fixtures().join(format!("{}.html", case.name))).unwrap();
            assert_eq!(status, case.status, "{}", case.name);
            assert_eq!(html, golden, "{}", case.name);
        }
    }

    #[test]
    fn decodes_offers_like_the_schema() {
        let enc = |v: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
        let good = json!({"v":3,"serverId":"s","daemonPublicKeyB64":"k","direct":{"endpoints":["a"]},"claim":{"token":"t","expiresAt":"x"}});
        assert!(matches!(
            decode_offer(&enc(good.clone())),
            Some(Offer::Direct { .. })
        ));
        for (key, bad) in [
            ("hostname", Value::Null),
            ("product", json!("other")),
            ("direct", json!({"endpoints": []})),
            ("claim", json!({"token": "", "expiresAt": "x"})),
            ("relay", json!({"endpoint": ""})),
        ] {
            let mut v = good.clone();
            v[key] = bad;
            assert_eq!(decode_offer(&enc(v)), None, "{key}");
        }
        assert_eq!(decode_offer("a"), None);
        assert_eq!(decode_offer(&enc(json!({"v": 4}))), None);
    }

    #[test]
    fn parses_iso_dates_like_date_parse() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(parse_iso_ms("2000-03-01T00:00:00Z"), Some(951_868_800_000));
        assert_eq!(parse_iso_ms("1970-01-01T01:00:00.5+01:00"), Some(500));
        assert_eq!(parse_iso_ms("1970-01-02"), Some(86_400_000));
        assert_eq!(parse_iso_ms("soon"), None);
    }

    async fn get(router: &Router, uri: &str) -> (StatusCode, axum::http::HeaderMap, String) {
        let response = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, headers, String::from_utf8(bytes.to_vec()).unwrap())
    }

    fn options(root: &str) -> StandaloneOptions {
        StandaloneOptions {
            pairing_base_url: "https://pair.example.test".into(),
            root_redirect: root.into(),
            server_id: "pair-page-x".into(),
        }
    }

    #[tokio::test]
    async fn standalone_routes_match_the_express_service() {
        let router = standalone_router(options("https://example.test"));
        let (status, headers, body) = get(&router, "/healthz").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["cache-control"], "no-store");
        assert_eq!(headers["content-security-policy"], CONTENT_SECURITY_POLICY);
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["referrer-policy"], "no-referrer");
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"ok": true, "service": format!("{}-pair-page", branding::ID)})
        );

        let (status, headers, body) = get(&router, "/robots.txt").await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/plain"));
        assert_eq!(body, "User-agent: *\nDisallow: /\n");

        let (status, headers, _) = get(&router, "/").await;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(headers["location"], "https://example.test");

        let (status, headers, body) = get(&router, "/nope").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(headers["content-security-policy"], CONTENT_SECURITY_POLICY);
        assert_eq!(body, render_expired());

        let (status, _, body) = get(&router, "/code/garbage").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, render_expired());

        // A live offer from some daemon: the hand-off page, never "Pair this browser".
        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(fixtures().join("cases.json")).unwrap())
                .unwrap();
        let own = cases.iter().find(|c| c.name == "own-live").unwrap();
        for uri in [
            format!("/code/{}", own.code),
            format!("/pair?code={}", own.code),
        ] {
            let (status, headers, body) = get(&router, &uri).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(headers["cache-control"], "no-store");
            assert_eq!(headers["content-type"], "text/html; charset=utf-8");
            assert!(body.contains("Pair with"));
            assert!(!body.contains("id=\"pair-here\""));
            assert!(
                !body.contains("box &lt;"),
                "a foreign offer hides its hostname"
            );
        }

        let (status, _, body) = get(&standalone_router(options("")), "/").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, render_expired());
    }
}
