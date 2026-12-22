//! `daemon.bug_report.submit.*`: the in-app "Report bug" button.
//!
//! The destination is a typed setting, resolved per request:
//!
//! 1. config.json `bugReports`: `false` turns reports off; an object picks a destination;
//!    `true` means "the brand's default" (and, for the upstream brand only, the local
//!    Discord triage service).
//! 2. Otherwise the brand's `services.bugReports` (brand.json, non-secret fields only).
//! 3. Otherwise off: no `features.bugReport`, so no button. A white-label build never falls
//!    back to the upstream Discord service.
//!
//! Destinations:
//! - `{ "type": "discord", "url"?, "key"? }`: POST to the triage service (`apps/discord-plugin`,
//!   `/api/report`, default `http://127.0.0.1:7464/api/report`), which holds the bot token and
//!   posts to its channel. `key` is the service's `uiKey` when it is not on loopback.
//! - `{ "type": "gitlab", "baseUrl", "project", "labels"?, "token"?, "caFile"? }`: creates an issue through
//!   the GitLab issues API (`POST /api/v4/projects/:id/issues`). The token comes from
//!   `<PREFIX>_BUG_REPORTS_TOKEN`, else config.json `token`; never from brand.json.
//! - `{ "type": "webhook", "url", "headers"?, "caFile"? }`: POSTs the report as JSON.
//!
//! HTTPS trusts the bundled web roots, the OS certificate store and, when set, the PEM
//! certificates in `caFile` (a private CA). There is no way to skip verification.
//!
//! Secrets (`token`, `key`, `headers`) stay in the daemon: they are never sent to clients,
//! put in server_info, or included in error messages.

use serde_json::{json, Map, Value};
use std::path::Path;

pub const SUBMIT: &str = "daemon.bug_report.submit.request";
const DISCORD_DEFAULT_URL: &str = "http://127.0.0.1:7464/api/report";

pub fn claims(kind: &str) -> bool {
    kind == SUBMIT
}

#[derive(Debug, Clone, PartialEq)]
pub enum Destination {
    Discord {
        url: String,
        key: Option<String>,
    },
    GitLab {
        base_url: String,
        project: String,
        labels: Vec<String>,
        token: Option<String>,
        /// Extra PEM CA certificates to trust (a private CA), besides the OS store.
        ca_file: Option<String>,
    },
    Webhook {
        url: String,
        headers: Vec<(String, String)>,
        ca_file: Option<String>,
    },
}

fn str_of(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// One destination object (from config.json or the brand), or `None` if it is malformed.
pub fn parse(v: &Value) -> Option<Destination> {
    match v.get("type").and_then(Value::as_str)? {
        "discord" => {
            let url = str_of(v, "url").unwrap_or_else(|| DISCORD_DEFAULT_URL.to_owned());
            is_http(&url).then(|| Destination::Discord {
                url,
                key: str_of(v, "key"),
            })
        }
        "gitlab" => {
            let base_url = str_of(v, "baseUrl")?.trim_end_matches('/').to_owned();
            is_http(&base_url).then_some(())?;
            Some(Destination::GitLab {
                base_url,
                project: str_of(v, "project")?,
                labels: v
                    .get("labels")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
                token: str_of(v, "token"),
                ca_file: str_of(v, "caFile"),
            })
        }
        "webhook" => {
            let url = str_of(v, "url")?;
            is_http(&url).then_some(())?;
            Some(Destination::Webhook {
                url,
                headers: v
                    .get("headers")
                    .and_then(Value::as_object)
                    .map(|h| {
                        h.iter()
                            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                            .collect()
                    })
                    .unwrap_or_default(),
                ca_file: str_of(v, "caFile"),
            })
        }
        _ => None,
    }
}

/// Resolves the destination from config.json, the brand default and the brand id.
pub fn resolve(config: &Value, brand_default: &str, upstream: bool) -> Option<Destination> {
    let brand = serde_json::from_str::<Value>(brand_default)
        .ok()
        .and_then(|v| parse(&v));
    match config.get("bugReports") {
        Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => brand.or_else(|| {
            upstream.then(|| Destination::Discord {
                url: DISCORD_DEFAULT_URL.to_owned(),
                key: None,
            })
        }),
        Some(v @ Value::Object(_)) => parse(v),
        _ => brand,
    }
}

fn read_config(home: &Path) -> Value {
    std::fs::read_to_string(home.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}

pub fn destination() -> Option<Destination> {
    let config = crate::daemon_config::resolve_home()
        .map(|h| read_config(&h))
        .unwrap_or(Value::Null);
    let mut d = resolve(
        &config,
        crate::branding::BUG_REPORTS,
        crate::branding::ID == "frogg",
    )?;
    if let Destination::GitLab { token, .. } = &mut d {
        if let Some(t) = crate::branding::env_value("BUG_REPORTS_TOKEN") {
            *token = Some(t);
        }
    }
    Some(d)
}

/// Whether to advertise `features.bugReport`.
pub fn enabled() -> bool {
    destination().is_some()
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// The report, normalised and trimmed: what every destination is built from.
pub fn body(message: &Value, reporter: &str, daemon_version: &str) -> Result<Value, String> {
    let text = |k: &str, max: usize| {
        clip(
            message.get(k).and_then(Value::as_str).unwrap_or("").trim(),
            max,
        )
    };
    let title = text("title", 200);
    if title.is_empty() {
        return Err("A title is required".into());
    }
    let kind = match text("kind", 20).as_str() {
        "feature" => "feature",
        "performance" => "performance",
        _ => "bug",
    };
    let diagnostics: Vec<Value> = message
        .get("diagnostics")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .take(12)
                .map(|d| {
                    json!({
                        "label": clip(d.get("label").and_then(Value::as_str).unwrap_or(""), 60),
                        "text": clip(d.get("text").and_then(Value::as_str).unwrap_or(""), 3000),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "kind": kind,
        "title": title,
        "description": text("description", 4000),
        "steps": text("steps", 3000),
        "diagnostics": diagnostics,
        "reporter": reporter,
        "daemonVersion": daemon_version,
    }))
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "feature" => "Feature request",
        "performance" => "Performance issue",
        _ => "Bug",
    }
}

/// GitLab runs quick actions (`/close`, `/assign @x`, `/label ~y`) from description lines that
/// start with `/`, with the token's rights. Indent such lines so they render as text instead.
fn defuse_quick_actions(text: &str) -> String {
    text.lines()
        .map(|l| {
            if l.trim_start().starts_with('/') {
                format!("\u{200b}{l}")
            } else {
                l.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A GitLab issue (title, Markdown description, labels) for a report.
pub fn gitlab_issue(r: &Value, labels: &[String]) -> Value {
    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("");
    let mut md = String::new();
    if !s("description").is_empty() {
        md.push_str(&defuse_quick_actions(s("description")));
        md.push_str("\n\n");
    }
    if !s("steps").is_empty() {
        md.push_str("### Steps to reproduce\n\n");
        md.push_str(&defuse_quick_actions(s("steps")));
        md.push_str("\n\n");
    }
    for d in r["diagnostics"].as_array().into_iter().flatten() {
        let text = d["text"].as_str().unwrap_or("");
        if text.is_empty() {
            continue;
        }
        md.push_str(&format!(
            "<details><summary>{}</summary>\n\n```\n{}\n```\n\n</details>\n\n",
            html_escape(d["label"].as_str().unwrap_or("Info")),
            text.replace("```", "ˋˋˋ")
        ));
    }
    md.push_str(&format!(
        "_Sent from the app by {} · daemon {}_",
        html_escape(s("reporter")),
        html_escape(s("daemonVersion"))
    ));
    let mut all: Vec<String> = labels.to_vec();
    all.push(s("kind").to_owned());
    json!({
        "title": format!("{}: {}", kind_label(s("kind")), s("title")),
        "description": md,
        "labels": all.join(","),
    })
}

fn enc_path(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Why a send failed, for the user; the full cause goes to the daemon log.
#[derive(Debug, PartialEq)]
pub enum SendError {
    /// The server's certificate did not verify (unknown CA, wrong name, expired).
    Certificate,
    Unreachable,
    Other(String),
}

fn tls_config(ca_file: Option<&str>) -> Result<rustls::ClientConfig, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let native = rustls_native_certs::load_native_certs();
    if !native.errors.is_empty() {
        tracing::debug!(
            errors = native.errors.len(),
            "bug report: some OS certificates did not load"
        );
    }
    roots.add_parsable_certificates(native.certs);
    if let Some(path) = ca_file {
        use rustls_pki_types::pem::PemObject;
        let certs: Vec<_> = rustls_pki_types::CertificateDer::pem_file_iter(path)
            .map_err(|e| format!("caFile {path}: {e}"))?
            .collect::<Result<_, _>>()
            .map_err(|e| format!("caFile {path}: {e}"))?;
        if certs.is_empty() {
            return Err(format!("caFile {path}: no certificates"));
        }
        let (added, _) = roots.add_parsable_certificates(certs);
        if added == 0 {
            return Err(format!("caFile {path}: no usable certificates"));
        }
    }
    #[allow(deprecated)]
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Whether an error chain bottoms out in a certificate verification failure.
fn is_certificate_error(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = cur {
        if let Some(r) = err.downcast_ref::<rustls::Error>() {
            return matches!(
                r,
                rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented
            );
        }
        // rustls errors arrive wrapped in (possibly nested) io::Errors, which hide them from
        // `source()`: follow `get_ref` instead.
        if let Some(inner) = err
            .downcast_ref::<std::io::Error>()
            .and_then(|io| io.get_ref())
        {
            cur = Some(inner);
            continue;
        }
        cur = err.source();
    }
    false
}

async fn post_json(
    url: &str,
    headers: Vec<(&str, String)>,
    body: &Value,
    ca_file: Option<&str>,
) -> Result<(u16, Value), SendError> {
    use http_body_util::{BodyExt, Full};
    use hyper::body::Bytes;
    let uri: hyper::Uri = url
        .parse()
        .map_err(|_| SendError::Other("The destination URL is not valid".into()))?;
    let tls = tls_config(ca_file).map_err(|e| {
        tracing::warn!(error = %e, "bug report: TLS setup failed");
        SendError::Other(e)
    })?;
    let https = hyper_rustls::HttpsConnectorBuilder::new()
        .with_tls_config(tls)
        .https_or_http()
        .enable_http1()
        .build();
    let client: hyper_util::client::legacy::Client<_, Full<Bytes>> =
        hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
            .build(https);
    let mut req = hyper::Request::post(uri).header("content-type", "application/json");
    for (k, v) in &headers {
        req = req.header(*k, v.as_str());
    }
    let req = req
        .body(Full::new(Bytes::from(body.to_string())))
        .map_err(|_| SendError::Other("A configured header is not valid".into()))?;
    let host = url.split('/').nth(2).unwrap_or("").to_owned();
    let work = async {
        let res = client.request(req).await.map_err(|e| {
            // Headers (tokens) are never part of a connection error, so the chain is safe to log.
            tracing::warn!(host = %host, error = ?e, "bug report: send failed");
            if is_certificate_error(&e) {
                SendError::Certificate
            } else {
                SendError::Unreachable
            }
        })?;
        let status = res.status().as_u16();
        let bytes = res
            .into_body()
            .collect()
            .await
            .map_err(|_| SendError::Unreachable)?
            .to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), work)
        .await
        .unwrap_or_else(|_| {
            tracing::warn!(host = %host, "bug report: send timed out");
            Err(SendError::Unreachable)
        })
}

fn explain(what: &str, e: SendError) -> String {
    match e {
        SendError::Certificate => format!(
            "The {what}'s TLS certificate is not trusted. Add its CA to the OS store or set caFile in bugReports"
        ),
        SendError::Unreachable => format!("The {what} is not reachable"),
        SendError::Other(m) => m,
    }
}

fn failed(what: &str, status: u16, v: &Value) -> String {
    let detail = v
        .get("error")
        .or_else(|| v.get("message"))
        .map(|e| match e {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    if detail.is_empty() {
        format!("The {what} answered {status}")
    } else {
        format!("The {what} answered {status}: {}", clip(&detail, 200))
    }
}

/// Sends one report; answers a link to it when the destination gives one.
pub async fn send(d: &Destination, report: &Value) -> Result<Option<String>, String> {
    let url_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    match d {
        Destination::Discord { url, key } => {
            let headers = key.iter().map(|k| ("x-frogg-key", k.clone())).collect();
            let (status, v) = post_json(url, headers, report, None)
                .await
                .map_err(|e| explain("bug report service", e))?;
            if !(200..300).contains(&status) {
                return Err(failed("bug report service", status, &v));
            }
            Ok(url_of(&v, "url"))
        }
        Destination::GitLab {
            base_url,
            project,
            labels,
            token,
            ca_file,
        } => {
            let token = token
                .clone()
                .ok_or("No issue tracker token is set on this daemon")?;
            let url = format!("{base_url}/api/v4/projects/{}/issues", enc_path(project));
            let (status, v) = post_json(
                &url,
                vec![("private-token", token)],
                &gitlab_issue(report, labels),
                ca_file.as_deref(),
            )
            .await
            .map_err(|e| explain("issue tracker", e))?;
            if !(200..300).contains(&status) {
                return Err(failed("issue tracker", status, &v));
            }
            Ok(url_of(&v, "web_url"))
        }
        Destination::Webhook {
            url,
            headers,
            ca_file,
        } => {
            let h = headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.clone()))
                .collect();
            let (status, v) = post_json(url, h, report, ca_file.as_deref())
                .await
                .map_err(|e| explain("bug report webhook", e))?;
            if !(200..300).contains(&status) {
                return Err(failed("bug report webhook", status, &v));
            }
            Ok(url_of(&v, "url"))
        }
    }
}

/// Answers one `daemon.bug_report.submit.request`.
pub async fn handle(message: &Value, reporter: &str) -> Value {
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    let reply = |url: Option<String>, error: Option<String>| {
        let mut p = Map::new();
        p.insert("requestId".into(), request_id.clone());
        p.insert("url".into(), json!(url));
        p.insert("error".into(), json!(error));
        json!({ "type": "daemon.bug_report.submit.response", "payload": p })
    };
    let Some(d) = destination() else {
        return reply(None, Some("Bug reports are off on this daemon".into()));
    };
    let report = match body(message, reporter, env!("CARGO_PKG_VERSION")) {
        Ok(b) => b,
        Err(e) => return reply(None, Some(e)),
    };
    match send(&d, &report).await {
        Ok(url) => reply(url, None),
        Err(e) => reply(None, Some(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn resolves_config_over_brand_and_never_falls_back_for_white_label() {
        let gitlab =
            r#"{"type":"gitlab","baseUrl":"https://git.example.test/","project":"team/app"}"#;
        // Nothing set: off, upstream or not.
        assert_eq!(resolve(&json!({}), "", true), None);
        // `true` on the upstream brand: the local triage service.
        assert!(matches!(
            resolve(&json!({ "bugReports": true }), "", true),
            Some(Destination::Discord { .. })
        ));
        // `true` on a white-label brand with no default: still off.
        assert_eq!(resolve(&json!({ "bugReports": true }), "", false), None);
        // A brand default applies with no config, and config `false` turns it off.
        let d = resolve(&json!({}), gitlab, false).unwrap();
        assert!(
            matches!(&d, Destination::GitLab { base_url, project, token: None, .. }
            if base_url == "https://git.example.test" && project == "team/app")
        );
        assert_eq!(
            resolve(&json!({ "bugReports": false }), gitlab, false),
            None
        );
        // Config overrides the brand.
        let d = resolve(
            &json!({ "bugReports": { "type": "webhook", "url": "http://127.0.0.1:1/x",
                                      "headers": { "authorization": "Bearer s" } } }),
            gitlab,
            false,
        )
        .unwrap();
        assert!(matches!(d, Destination::Webhook { headers, .. } if headers.len() == 1));
        // Malformed objects are off, not a fallback.
        assert_eq!(
            resolve(&json!({ "bugReports": { "type": "gitlab" } }), "", true),
            None
        );
        assert_eq!(
            resolve(&json!({ "bugReports": { "type": "x" } }), "", true),
            None
        );
    }

    #[test]
    fn body_requires_title_and_clips() {
        assert!(body(&json!({ "title": " " }), "me", "1").is_err());
        let b = body(
            &json!({ "kind": "nonsense", "title": "x", "description": "d".repeat(5000),
                     "diagnostics": [{ "label": "OS", "text": "linux" }] }),
            "me",
            "1",
        )
        .unwrap();
        assert_eq!(b["kind"], "bug");
        assert_eq!(b["description"].as_str().unwrap().chars().count(), 4001);
        assert_eq!(b["diagnostics"][0]["label"], "OS");
    }

    /// A one-shot HTTP server: answers `status`/`body` and hands back the request it got.
    async fn mock(status: u16, body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = s.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if rest.len() >= len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let _ = s
                .write_all(
                    format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
            String::from_utf8_lossy(&buf).to_string()
        });
        (base, task)
    }

    fn report() -> Value {
        body(
            &json!({ "kind": "performance", "title": "Slow", "description": "lag", "steps": "1. open",
                     "diagnostics": [{ "label": "Versions", "text": "app 1" }] }),
            "dev1",
            "9.9.9",
        )
        .unwrap()
    }

    #[tokio::test]
    async fn gitlab_creates_an_issue() {
        let (base, req) = mock(
            201,
            r#"{"iid":7,"web_url":"https://git.example.test/team/app/-/issues/7"}"#,
        )
        .await;
        let d = Destination::GitLab {
            base_url: base,
            project: "team/app".into(),
            labels: vec!["from-app".into()],
            token: Some("tok-123".into()),
            ca_file: None,
        };
        let url = send(&d, &report()).await.unwrap();
        assert_eq!(
            url.as_deref(),
            Some("https://git.example.test/team/app/-/issues/7")
        );
        let req = req.await.unwrap();
        assert!(
            req.starts_with("POST /api/v4/projects/team%2Fapp/issues "),
            "{req}"
        );
        assert!(req.to_ascii_lowercase().contains("private-token: tok-123"));
        assert!(req.contains("\"title\":\"Performance issue: Slow\""));
        assert!(req.contains("\"labels\":\"from-app,performance\""));
        assert!(req.contains("### Steps to reproduce"));
        assert!(req.contains("<details><summary>Versions</summary>"));
    }

    #[tokio::test]
    async fn gitlab_errors_never_echo_the_token() {
        let (base, _req) = mock(401, r#"{"message":"401 Unauthorized"}"#).await;
        let d = Destination::GitLab {
            base_url: base,
            project: "1".into(),
            labels: vec![],
            token: Some("tok-secret".into()),
            ca_file: None,
        };
        let e = send(&d, &report()).await.unwrap_err();
        assert!(e.contains("401") && !e.contains("tok-secret"), "{e}");
        let none = Destination::GitLab {
            base_url: "http://127.0.0.1:1".into(),
            project: "1".into(),
            labels: vec![],
            token: None,
            ca_file: None,
        };
        assert!(send(&none, &report()).await.unwrap_err().contains("token"));
    }

    #[tokio::test]
    async fn discord_and_webhook_post_the_report() {
        let (base, req) = mock(
            200,
            r#"{"ok":true,"url":"https://discord.com/channels/1/2/3"}"#,
        )
        .await;
        let d = Destination::Discord {
            url: format!("{base}/api/report"),
            key: Some("k".into()),
        };
        assert_eq!(
            send(&d, &report()).await.unwrap().as_deref(),
            Some("https://discord.com/channels/1/2/3")
        );
        let req = req.await.unwrap();
        assert!(req.starts_with("POST /api/report "));
        assert!(req.to_ascii_lowercase().contains("x-frogg-key: k"));

        let (base, req) = mock(204, "").await;
        let d = Destination::Webhook {
            url: format!("{base}/hook"),
            headers: vec![("authorization".into(), "Bearer s".into())],
            ca_file: None,
        };
        assert_eq!(send(&d, &report()).await.unwrap(), None);
        let req = req.await.unwrap();
        assert!(req.contains("\"title\":\"Slow\"") && req.contains("authorization: Bearer s"));
    }

    #[test]
    fn gitlab_text_cannot_run_quick_actions_or_inject_html() {
        let r = body(
            &json!({ "title": "t", "description": "hi\n/close\n  /assign @me",
                     "steps": "/label ~x\n1. ok",
                     "diagnostics": [{ "label": "<img src=x onerror=1>", "text": "a" }] }),
            "<b>me</b>",
            "1",
        )
        .unwrap();
        let md = gitlab_issue(&r, &[])["description"]
            .as_str()
            .unwrap()
            .to_owned();
        for line in md.lines() {
            assert!(!line.starts_with('/'), "{line:?}");
        }
        assert!(md.contains("\u{200b}/close") && md.contains("\u{200b}  /assign @me"));
        assert!(md.contains("\u{200b}/label ~x\n1. ok"));
        assert!(md.contains("<summary>&lt;img src=x onerror=1&gt;</summary>"));
        assert!(md.contains("&lt;b&gt;me&lt;/b&gt;"));
    }

    const CA: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/bug-report-tls/ca.pem"
    );

    /// An HTTPS mock signed by the throwaway CA in tests/fixtures/bug-report-tls.
    async fn tls_mock() -> String {
        use rustls_pki_types::pem::PemObject;
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/bug-report-tls");
        let certs = rustls_pki_types::CertificateDer::pem_file_iter(format!("{dir}/server.pem"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = rustls_pki_types::PrivateKeyDer::from_pem_file(format!("{dir}/server.pk8.pem"))
            .unwrap();
        #[allow(deprecated)]
        let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(cfg));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((sock, _)) = l.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut s) = acceptor.accept(sock).await else {
                        return;
                    };
                    let mut buf = [0u8; 8192];
                    let _ = s.read(&mut buf).await;
                    let body = r#"{"web_url":"https://localhost/i/1"}"#;
                    let _ = s
                        .write_all(format!("HTTP/1.1 201 Created\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes())
                        .await;
                    let _ = s.shutdown().await;
                });
            }
        });
        format!("https://localhost:{port}")
    }

    #[tokio::test]
    async fn private_ca_needs_ca_file_and_says_so() {
        let base = tls_mock().await;
        let gl = |ca: Option<&str>| Destination::GitLab {
            base_url: base.clone(),
            project: "1".into(),
            labels: vec![],
            token: Some("tok".into()),
            ca_file: ca.map(str::to_owned),
        };
        let e = send(&gl(None), &report()).await.unwrap_err();
        assert!(
            e.contains("certificate is not trusted") && e.contains("caFile"),
            "{e}"
        );
        let url = send(&gl(Some(CA)), &report()).await.unwrap();
        assert_eq!(url.as_deref(), Some("https://localhost/i/1"));
        let bad = send(&gl(Some("/nonexistent/ca.pem")), &report())
            .await
            .unwrap_err();
        assert!(bad.contains("caFile"), "{bad}");
    }
}
