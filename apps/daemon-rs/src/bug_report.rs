//! `daemon.bug_report.submit.*`: the team-only "Report bug" button in the client.
//!
//! Off unless config.json sets `teamBugReports`: `true` forwards to the Discord triage service
//! on its default loopback UI (`http://127.0.0.1:7464/api/report`); an object
//! `{ "url": "http://127.0.0.1:PORT/api/report", "key": "..." }` names another endpoint (and the
//! service's `uiKey` when it is not on loopback). The daemon holds no bot token: the triage
//! service (`apps/discord-plugin`) posts the report to its configured channel.

use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const SUBMIT: &str = "daemon.bug_report.submit.request";
const DEFAULT_URL: &str = "http://127.0.0.1:7464/api/report";

pub fn claims(kind: &str) -> bool {
    kind == SUBMIT
}

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub path: String,
    pub key: Option<String>,
}

/// The configured endpoint, or `None` when bug reports are off.
pub fn target_from(config: &Value) -> Option<Target> {
    let (url, key) = match config.get("teamBugReports")? {
        Value::Bool(true) => (DEFAULT_URL.to_owned(), None),
        Value::Object(o) if o.get("enabled") != Some(&Value::Bool(false)) => (
            o.get("url")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_URL)
                .to_owned(),
            o.get("key").and_then(Value::as_str).map(str::to_owned),
        ),
        _ => return None,
    };
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_owned()),
        None => (rest, "/api/report".to_owned()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h.to_owned(), p.parse().ok()?),
        None => (authority.to_owned(), 80),
    };
    Some(Target {
        host,
        port,
        path,
        key,
    })
}

fn read_config(home: &Path) -> Value {
    std::fs::read_to_string(home.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}

pub fn target() -> Option<Target> {
    target_from(&read_config(&crate::daemon_config::resolve_home()?))
}

/// Whether to advertise `features.bugReport`.
pub fn enabled() -> bool {
    target().is_some()
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// The body sent to the triage service: the client's fields, trimmed, plus who sent it.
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
        "kind": text("kind", 20),
        "title": title,
        "description": text("description", 4000),
        "steps": text("steps", 3000),
        "diagnostics": diagnostics,
        "reporter": reporter,
        "daemonVersion": daemon_version,
    }))
}

/// One HTTP/1.1 POST over a plain TCP socket (the service is on loopback or the LAN).
async fn post(t: &Target, body: &Value) -> Result<Value, String> {
    let payload = body.to_string();
    let key = t
        .key
        .as_ref()
        .map(|k| format!("x-frogg-key: {k}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "POST {} HTTP/1.1\r\nhost: {}:{}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{key}connection: close\r\n\r\n{payload}",
        t.path,
        t.host,
        t.port,
        payload.len()
    );
    let io = async {
        let mut sock = tokio::net::TcpStream::connect((t.host.as_str(), t.port))
            .await
            .map_err(|e| {
                format!("Bug reports are on but the Discord service is not reachable ({e})")
            })?;
        sock.write_all(req.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        sock.read_to_end(&mut buf)
            .await
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(String::from_utf8_lossy(&buf).into_owned())
    };
    let raw = tokio::time::timeout(Duration::from_secs(20), io)
        .await
        .map_err(|_| "The Discord service did not answer".to_string())??;
    let (head, rest) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    // The service answers with `content-length` and `connection: close`; no chunked bodies.
    let parsed: Value = serde_json::from_str(rest.trim()).unwrap_or(Value::Null);
    if (200..300).contains(&status) {
        Ok(parsed)
    } else {
        Err(parsed
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                format!(
                    "The Discord service answered {status}: {}",
                    clip(rest.trim(), 200)
                )
            }))
    }
}

/// Answers one `daemon.bug_report.submit.request`.
pub async fn handle(message: &Value, reporter: &str) -> Value {
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    let reply = |url: Value, error: Value| {
        json!({
            "type": "daemon.bug_report.submit.response",
            "payload": { "requestId": request_id, "url": url, "error": error },
        })
    };
    let Some(t) = target() else {
        return reply(
            Value::Null,
            json!("Bug reports are off on this daemon (teamBugReports)"),
        );
    };
    let body = match body(message, reporter, env!("CARGO_PKG_VERSION")) {
        Ok(b) => b,
        Err(e) => return reply(Value::Null, json!(e)),
    };
    match post(&t, &body).await {
        Ok(v) => reply(v.get("url").cloned().unwrap_or(Value::Null), Value::Null),
        Err(e) => reply(Value::Null, json!(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_and_parses_targets() {
        assert_eq!(target_from(&json!({})), None);
        assert_eq!(target_from(&json!({ "teamBugReports": false })), None);
        assert_eq!(
            target_from(&json!({ "teamBugReports": { "enabled": false } })),
            None
        );
        let t = target_from(&json!({ "teamBugReports": true })).unwrap();
        assert_eq!(
            (t.host.as_str(), t.port, t.path.as_str()),
            ("127.0.0.1", 7464, "/api/report")
        );
        let t = target_from(
            &json!({ "teamBugReports": { "url": "http://10.0.0.2:9000/x", "key": "k" } }),
        )
        .unwrap();
        assert_eq!(
            (t.host.as_str(), t.port, t.path.as_str()),
            ("10.0.0.2", 9000, "/x")
        );
        assert_eq!(t.key.as_deref(), Some("k"));
    }

    #[test]
    fn body_requires_title_and_clips() {
        assert!(body(&json!({ "title": " " }), "me", "1").is_err());
        let b = body(
            &json!({ "kind": "bug", "title": "x", "description": "d".repeat(5000),
                     "diagnostics": [{ "label": "OS", "text": "linux" }] }),
            "me",
            "1",
        )
        .unwrap();
        assert_eq!(b["description"].as_str().unwrap().chars().count(), 4001);
        assert_eq!(b["diagnostics"][0]["label"], "OS");
        assert_eq!(b["reporter"], "me");
    }

    #[tokio::test]
    async fn posts_to_the_service() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).await.unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).contains("\"title\":\"t\""));
            let body = r#"{"url":"https://discord.com/channels/1/2/3"}"#;
            let _ = s
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
        });
        let t = Target {
            host: "127.0.0.1".into(),
            port,
            path: "/api/report".into(),
            key: None,
        };
        let v = post(&t, &json!({ "title": "t" })).await.unwrap();
        assert_eq!(v["url"], "https://discord.com/channels/1/2/3");
    }
}
