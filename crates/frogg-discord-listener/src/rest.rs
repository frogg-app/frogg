// Minimal Discord REST over rustls: one HTTP/1.1 request per call, Connection: close. Only used for
// the 👀 react on receipt (and moving it to a burst's latest message) and acking ask button clicks,
// so no HTTP client dependency. The token is only written to the socket.

use crate::log;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

const HOST: &str = "discord.com";
/// 👀, percent-encoded for the reactions path.
const EYES: &str = "%F0%9F%91%80";

fn tls() -> TlsConnector {
    static CFG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    let cfg = CFG.get_or_init(|| {
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        // ring, as for the gateway socket (see Cargo.toml); rustls deprecates it only for lacking PQ kx.
        #[allow(deprecated)]
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        Arc::new(
            ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("rustls protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    });
    TlsConnector::from(cfg.clone())
}

pub fn eyes_request(method: &str, token: &str, channel_id: &str, message_id: &str) -> String {
    format!(
        "{method} /api/v10/channels/{channel_id}/messages/{message_id}/reactions/{EYES}/@me HTTP/1.1\r\n\
         Host: {HOST}\r\nAuthorization: Bot {token}\r\n\
         User-Agent: DiscordBot (https://frogg.app, 0.1) frogg-discord-listener\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n"
    )
}

/// Interaction callbacks authenticate with the interaction token in the path, not the bot token.
pub fn callback_request(id: &str, token: &str, body: &str) -> String {
    format!(
        "POST /api/v10/interactions/{id}/{token}/callback HTTP/1.1\r\n\
         Host: {HOST}\r\nUser-Agent: DiscordBot (https://frogg.app, 0.1) frogg-discord-listener\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// `POST /channels/{id}/messages` with the bot token (Frogg @mention tags).
pub fn message_request(token: &str, channel_id: &str, body: &str) -> String {
    format!(
        "POST /api/v10/channels/{channel_id}/messages HTTP/1.1\r\n\
         Host: {HOST}\r\nAuthorization: Bot {token}\r\n\
         User-Agent: DiscordBot (https://frogg.app, 0.1) frogg-discord-listener\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

pub async fn post_message(token: &str, channel_id: &str, body: &str) -> Result<u16, String> {
    let req = message_request(token, channel_id, body);
    match tokio::time::timeout(Duration::from_secs(15), send(req)).await {
        Ok(r) => r,
        Err(_) => Err("timed out".into()),
    }
}

/// Acks a button click. Discord drops the interaction after 3s, so there is no retry.
pub async fn interaction_callback(id: String, token: String, reply: serde_json::Value) {
    let req = callback_request(&id, &token, &reply.to_string());
    match tokio::time::timeout(Duration::from_secs(3), send(req)).await {
        Ok(Ok(200 | 204)) => {}
        Ok(Ok(code)) => log!("interaction {id}: HTTP {code}"),
        Ok(Err(e)) => log!("interaction {id} failed: {e}"),
        Err(_) => log!("interaction {id} timed out"),
    }
}

/// Parses the status code from an HTTP/1.1 status line. Public for tests.
pub fn status(head: &[u8]) -> Option<u16> {
    let line = std::str::from_utf8(head.split(|&b| b == b'\n').next()?).ok()?;
    line.split_whitespace().nth(1)?.parse().ok()
}

async fn send(req: String) -> Result<u16, String> {
    let tcp = TcpStream::connect((HOST, 443))
        .await
        .map_err(|e| e.to_string())?;
    let name = HOST.try_into().map_err(|_| "bad host".to_string())?;
    let mut tls = tls().connect(name, tcp).await.map_err(|e| e.to_string())?;
    tls.write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut head = [0u8; 64];
    let n = tls.read(&mut head).await.map_err(|e| e.to_string())?;
    status(&head[..n]).ok_or_else(|| "no HTTP status".into())
}

/// Adds the bot's 👀 react, then takes it off `prev` (the burst's previous message), so a run of
/// messages shows one 👀 on the latest. Add first so the burst never shows none; the two writes can't
/// overlap anyway (Discord allows one reaction write per 250ms per channel). Removing a 👀 that
/// discord.mjs already swapped for 🤔/✅ is a no-op.
pub async fn react_eyes(
    token: String,
    channel_id: String,
    message_id: String,
    prev: Option<(String, String)>,
) {
    eyes("PUT", &token, &channel_id, &message_id).await;
    if let Some((c, m)) = prev {
        eyes("DELETE", &token, &c, &m).await;
    }
}

async fn eyes(method: &str, token: &str, channel_id: &str, message_id: &str) {
    let req = eyes_request(method, token, channel_id, message_id);
    // Back-to-back messages race their writes into Discord's per-channel reaction limit; retry a 429.
    for _ in 0..3 {
        match tokio::time::timeout(Duration::from_secs(15), send(req.clone())).await {
            Ok(Ok(429)) => tokio::time::sleep(Duration::from_millis(400)).await,
            r => return report(method, message_id, r),
        }
    }
    log!("eyes {method} on {message_id}: rate limited");
}

fn report(
    method: &str,
    message_id: &str,
    r: Result<Result<u16, String>, tokio::time::error::Elapsed>,
) {
    match r {
        Ok(Ok(204 | 200)) => {}
        Ok(Ok(code)) => log!("eyes {method} on {message_id}: HTTP {code}"),
        Ok(Err(e)) => log!("eyes {method} on {message_id} failed: {e}"),
        Err(_) => log!("eyes {method} on {message_id} timed out"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_shape() {
        let r = eyes_request("PUT", "T", "1", "2");
        assert!(eyes_request("DELETE", "T", "1", "2").starts_with("DELETE /api/v10/channels/1/"));
        assert!(r.starts_with(
            "PUT /api/v10/channels/1/messages/2/reactions/%F0%9F%91%80/@me HTTP/1.1\r\n"
        ));
        assert!(r.contains("Authorization: Bot T\r\n"));
        assert!(r.contains("Content-Length: 0\r\n"));
        assert!(r.ends_with("\r\n\r\n"));
        assert_eq!(
            EYES,
            "👀"
                .bytes()
                .map(|b| format!("%{b:02X}"))
                .collect::<String>()
        );
    }

    /// Live: `DISCORD_BOT_TOKEN=.. LIVE_CHANNEL=.. LIVE_MESSAGE=.. cargo test -- --ignored live_eyes`
    #[tokio::test]
    #[ignore]
    async fn live_eyes() {
        let v = |k| std::env::var(k).expect(k);
        let req = eyes_request(
            "PUT",
            &v("DISCORD_BOT_TOKEN"),
            &v("LIVE_CHANNEL"),
            &v("LIVE_MESSAGE"),
        );
        assert_eq!(send(req).await, Ok(204));
    }

    #[test]
    fn callback_shape() {
        let r = callback_request("1", "abc", r#"{"type":7}"#);
        assert!(r.starts_with("POST /api/v10/interactions/1/abc/callback HTTP/1.1\r\n"));
        assert!(!r.contains("Authorization"));
        assert!(r.contains("Content-Length: 10\r\n"));
        assert!(r.ends_with("\r\n\r\n{\"type\":7}"));
    }

    #[test]
    fn parses_status() {
        assert_eq!(status(b"HTTP/1.1 204 No Content\r\n"), Some(204));
        assert_eq!(status(b"HTTP/1.1 429 Too Many"), Some(429));
        assert_eq!(status(b"garbage"), None);
    }
}
