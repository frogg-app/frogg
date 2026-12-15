//! Discord Gateway v10 client. Hello, then Identify (or Resume); heartbeats with zombie detection;
//! resume after a drop, re-identify when the session is gone, backoff up to a minute. Dispatches
//! go out as `Event`s; the service routes them. The bot token is only ever written to the socket.
//!
//! Intents: GUILDS (THREAD_UPDATE), GUILD_MESSAGES (MESSAGE_CREATE in the channel and its threads)
//! and MESSAGE_CONTENT, which is privileged: it has to be switched on for the bot in the developer
//! portal, or Discord closes with 4014. Without it posts arrive empty, so 4014 is fatal here.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::{sleep, timeout, Instant};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

pub const GATEWAY: &str = "wss://gateway.discord.gg";
const QUERY: &str = "/?v=10&encoding=json";

pub const GUILDS: u64 = 1 << 0;
pub const GUILD_MESSAGES: u64 = 1 << 9;
pub const MESSAGE_CONTENT: u64 = 1 << 15;
pub const INTENTS: u64 = GUILDS | GUILD_MESSAGES | MESSAGE_CONTENT;

/// What the gateway tells the service.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A session is up: `resumed` after a resume, else a fresh identify. Either way the service
    /// runs its catch-up.
    Ready { resumed: bool, user: String },
    /// A dispatch (`t`, `d`) the service may care about.
    Dispatch { t: String, d: Value },
    /// The connection dropped; it will reconnect.
    Down(String),
}

struct Session {
    id: String,
    seq: Option<u64>,
    resume_url: String,
}

enum Next {
    /// Reconnect after the delay; resume if the session is still set.
    Reconnect(Duration),
    Fatal(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum CloseAction {
    Resume,
    Reidentify,
    Fatal(&'static str),
}

/// What a close code means. Public for tests.
pub fn close_action(code: u16) -> CloseAction {
    match code {
        4004 => CloseAction::Fatal("Discord rejected the bot token"),
        4010 | 4011 => CloseAction::Fatal("Discord refused the shard config"),
        4012 => CloseAction::Fatal("Discord refused the gateway version"),
        4013 => CloseAction::Fatal("Discord refused the intents value"),
        4014 => CloseAction::Fatal(
            "Discord refused a privileged intent: switch on Message Content Intent for the bot \
             (developer portal, Bot, Privileged Gateway Intents)",
        ),
        4007 | 4009 => CloseAction::Reidentify,
        _ => CloseAction::Resume,
    }
}

/// Jitter in [0, 1) without an RNG dependency; it only spreads the first heartbeat and retries.
fn jitter() -> f64 {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    f64::from(n % 1000) / 1000.0
}

/// The gateway to dial: `FROGG_DISCORD_GATEWAY` (tests), else Discord's.
pub fn default_url() -> String {
    std::env::var("FROGG_DISCORD_GATEWAY")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| GATEWAY.to_owned())
}

/// Holds a gateway session until something fatal (bad token, refused intents) or the receiver
/// goes away. Returns why it stopped.
pub async fn run(url: String, token: String, tx: UnboundedSender<Event>) -> String {
    let mut session: Option<Session> = None;
    let mut backoff = Duration::from_secs(1);
    loop {
        match connect_once(&url, &token, &mut session, &tx, &mut backoff).await {
            Next::Fatal(msg) => return msg,
            Next::Reconnect(delay) => {
                if tx.is_closed() {
                    return "stopped".into();
                }
                if !delay.is_zero() {
                    sleep(delay).await;
                }
            }
        }
    }
}

fn down(tx: &UnboundedSender<Event>, why: impl Into<String>) {
    let why = why.into();
    eprintln!("gateway: {why}");
    let _ = tx.send(Event::Down(why));
}

async fn connect_once(
    url: &str,
    token: &str,
    session: &mut Option<Session>,
    tx: &UnboundedSender<Event>,
    backoff: &mut Duration,
) -> Next {
    let fail = |backoff: &mut Duration| {
        let d = *backoff;
        *backoff = (*backoff * 2).min(Duration::from_secs(60));
        Next::Reconnect(d)
    };
    let base = session
        .as_ref()
        .map_or(url, |s| s.resume_url.as_str())
        .trim_end_matches('/');
    let dial = format!("{base}{QUERY}");
    let mut ws = match timeout(
        Duration::from_secs(30),
        tokio_tungstenite::connect_async(dial.as_str()),
    )
    .await
    {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => {
            down(tx, format!("connect failed: {e}"));
            return fail(backoff);
        }
        Err(_) => {
            down(tx, "connect timed out");
            return fail(backoff);
        }
    };

    let hello = match timeout(Duration::from_secs(30), ws.next()).await {
        Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str::<Value>(&t).ok(),
        _ => None,
    };
    let Some(interval) = hello
        .as_ref()
        .filter(|h| h["op"] == 10)
        .and_then(|h| h["d"]["heartbeat_interval"].as_u64())
    else {
        down(tx, "no hello from the gateway");
        return fail(backoff);
    };
    let interval = Duration::from_millis(interval.max(1));

    let first = match session {
        Some(s) => json!({"op": 6, "d": {"token": token, "session_id": s.id, "seq": s.seq}}),
        None => json!({"op": 2, "d": {
            "token": token,
            "intents": INTENTS,
            "properties": {"os": std::env::consts::OS, "browser": "frogg-discord", "device": "frogg-discord"},
        }}),
    };
    if ws.send(Message::Text(first.to_string())).await.is_err() {
        return fail(backoff);
    }

    let mut beat_at = Instant::now() + interval.mul_f64(jitter());
    let mut awaiting_ack = false;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(beat_at) => {
                if awaiting_ack {
                    down(tx, "heartbeat not acked; reconnecting");
                    let _ = ws.close(None).await;
                    return Next::Reconnect(Duration::ZERO);
                }
                let seq = session.as_ref().and_then(|s| s.seq);
                if ws.send(Message::Text(json!({"op": 1, "d": seq}).to_string())).await.is_err() {
                    return fail(backoff);
                }
                awaiting_ack = true;
                beat_at = Instant::now() + interval;
            }
            frame = ws.next() => {
                let text = match frame {
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(Message::Close(c))) => {
                        let code = c.as_ref().map_or(1000, |c| u16::from(c.code));
                        let reason = c.as_ref().map(|c| c.reason.to_string()).unwrap_or_default();
                        down(tx, format!("closed {code} {reason}"));
                        return match close_action(code) {
                            CloseAction::Resume => fail(backoff),
                            CloseAction::Reidentify => { *session = None; fail(backoff) }
                            CloseAction::Fatal(m) => Next::Fatal(format!("{m} (close {code})")),
                        };
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => { down(tx, format!("error: {e}")); return fail(backoff); }
                    None => { down(tx, "stream ended"); return fail(backoff); }
                };
                let Ok(p) = serde_json::from_str::<Value>(&text) else { continue };
                match p["op"].as_u64() {
                    Some(0) => {
                        if let (Some(s), Some(seq)) = (session.as_mut(), p["s"].as_u64()) {
                            s.seq = Some(seq);
                        }
                        let t = p["t"].as_str().unwrap_or_default().to_owned();
                        let d = p.get("d").cloned().unwrap_or(Value::Null);
                        let ev = match t.as_str() {
                            "READY" => {
                                *session = Some(Session {
                                    id: d["session_id"].as_str().unwrap_or_default().to_owned(),
                                    seq: p["s"].as_u64(),
                                    resume_url: d["resume_gateway_url"].as_str().unwrap_or(url).to_owned(),
                                });
                                *backoff = Duration::from_secs(1);
                                let user = d["user"]["username"].as_str().unwrap_or("?").to_owned();
                                eprintln!("gateway: ready as {user}");
                                Event::Ready { resumed: false, user }
                            }
                            "RESUMED" => {
                                *backoff = Duration::from_secs(1);
                                eprintln!("gateway: resumed");
                                Event::Ready { resumed: true, user: String::new() }
                            }
                            _ => Event::Dispatch { t, d },
                        };
                        if tx.send(ev).is_err() {
                            return Next::Fatal("stopped".into());
                        }
                    }
                    Some(1) => {
                        let seq = session.as_ref().and_then(|s| s.seq);
                        if ws.send(Message::Text(json!({"op": 1, "d": seq}).to_string())).await.is_err() {
                            return fail(backoff);
                        }
                    }
                    Some(7) => {
                        down(tx, "asked to reconnect");
                        let _ = ws.close(Some(CloseFrame {
                            code: CloseCode::Library(4000),
                            reason: "reconnect".into(),
                        })).await;
                        return Next::Reconnect(Duration::ZERO);
                    }
                    Some(9) => {
                        let resumable = p["d"].as_bool() == Some(true);
                        down(tx, format!("invalid session (resumable: {resumable})"));
                        if !resumable {
                            *session = None;
                        }
                        let _ = ws.close(None).await;
                        return Next::Reconnect(Duration::from_millis(1000 + (jitter() * 4000.0) as u64));
                    }
                    Some(11) => awaiting_ack = false,
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_codes() {
        assert_eq!(
            close_action(4004),
            CloseAction::Fatal("Discord rejected the bot token")
        );
        assert!(
            matches!(close_action(4014), CloseAction::Fatal(m) if m.contains("Message Content"))
        );
        assert_eq!(close_action(4009), CloseAction::Reidentify);
        assert_eq!(close_action(4007), CloseAction::Reidentify);
        assert_eq!(close_action(1001), CloseAction::Resume);
        assert_eq!(close_action(4000), CloseAction::Resume);
    }

    #[test]
    fn intents_are_guilds_messages_content() {
        assert_eq!(INTENTS, 33281);
    }
}
