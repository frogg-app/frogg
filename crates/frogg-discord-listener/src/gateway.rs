// Discord Gateway v10 client: Hello -> Identify/Resume, heartbeats with zombie detection, resume on
// drop, re-identify when the session is gone. Feeds dispatches to the Filter and sends hits out.
// The token is only ever written to the socket, never logged.

use crate::filter::{Filter, Hit};
use crate::log;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::{sleep, timeout, Instant};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message;

const GATEWAY: &str = "wss://gateway.discord.gg";
const QUERY: &str = "/?v=10&encoding=json";

pub const GUILDS: u64 = 1 << 0;
pub const GUILD_MESSAGES: u64 = 1 << 9;
pub const GUILD_MESSAGE_REACTIONS: u64 = 1 << 10;
pub const MESSAGE_CONTENT: u64 = 1 << 15;

struct Session {
    id: String,
    seq: Option<u64>,
    resume_url: String,
}

enum Next {
    /// Reconnect after `delay`; resume if the session is still set.
    Reconnect(Duration),
    Fatal(String),
}

/// What a close code means for us. Public for tests.
#[derive(Debug, PartialEq, Eq)]
pub enum CloseAction {
    Resume,
    Reidentify,
    DropContentIntent,
    Fatal(&'static str),
}

pub fn close_action(code: u16, has_content_intent: bool) -> CloseAction {
    match code {
        4004 => CloseAction::Fatal("Discord rejected the bot token"),
        4010 | 4011 => CloseAction::Fatal("Discord refused the shard config"),
        4012 => CloseAction::Fatal("Discord refused the gateway version"),
        4013 => CloseAction::Fatal("Discord refused the intents value"),
        4014 if has_content_intent => CloseAction::DropContentIntent,
        4014 => CloseAction::Fatal("Discord refused a privileged intent"),
        4007 | 4009 => CloseAction::Reidentify,
        _ => CloseAction::Resume,
    }
}

/// Jitter in [0, 1) without a RNG dependency; only spreads the first heartbeat.
fn jitter() -> f64 {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    f64::from(n % 1000) / 1000.0
}

pub async fn run(token: String, mut filter: Filter, tx: UnboundedSender<Hit>) -> String {
    let mut intents = GUILDS | GUILD_MESSAGES | GUILD_MESSAGE_REACTIONS | MESSAGE_CONTENT;
    let mut session: Option<Session> = None;
    let mut backoff = Duration::from_secs(1);
    loop {
        match connect_once(
            &token,
            &mut intents,
            &mut session,
            &mut filter,
            &tx,
            &mut backoff,
        )
        .await
        {
            Next::Fatal(msg) => return msg,
            Next::Reconnect(delay) => {
                if !delay.is_zero() {
                    sleep(delay).await;
                }
            }
        }
    }
}

async fn connect_once(
    token: &str,
    intents: &mut u64,
    session: &mut Option<Session>,
    filter: &mut Filter,
    tx: &UnboundedSender<Hit>,
    backoff: &mut Duration,
) -> Next {
    let fail = |backoff: &mut Duration| {
        let d = *backoff;
        *backoff = (*backoff * 2).min(Duration::from_secs(60));
        Next::Reconnect(d)
    };
    let base = session
        .as_ref()
        .map_or(GATEWAY, |s| s.resume_url.as_str())
        .trim_end_matches('/');
    let url = format!("{base}{QUERY}");
    let mut ws = match timeout(
        Duration::from_secs(30),
        tokio_tungstenite::connect_async(url.as_str()),
    )
    .await
    {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => {
            log!("connect failed: {e}");
            return fail(backoff);
        }
        Err(_) => {
            log!("connect timed out");
            return fail(backoff);
        }
    };

    // Hello
    let hello = match timeout(Duration::from_secs(30), ws.next()).await {
        Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str::<Value>(&t).ok(),
        _ => None,
    };
    let Some(interval) = hello
        .as_ref()
        .and_then(|h| h.pointer("/d/heartbeat_interval"))
        .and_then(Value::as_u64)
    else {
        log!("no hello from gateway");
        return fail(backoff);
    };
    let interval = Duration::from_millis(interval);

    let first = match session {
        Some(s) => json!({"op": 6, "d": {"token": token, "session_id": s.id, "seq": s.seq}}),
        None => json!({"op": 2, "d": {
            "token": token,
            "intents": *intents,
            "properties": {"os": std::env::consts::OS, "browser": "frogg-discord-listener", "device": "frogg-discord-listener"}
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
                    log!("heartbeat not acked; reconnecting");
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
                        log!("gateway closed {code} {reason}");
                        return match close_action(code, *intents & MESSAGE_CONTENT != 0) {
                            CloseAction::Resume => fail(backoff),
                            CloseAction::Reidentify => { *session = None; fail(backoff) }
                            CloseAction::DropContentIntent => {
                                log!("Message Content intent not enabled for this bot; continuing without it (mentions and ids still work)");
                                *intents &= !MESSAGE_CONTENT;
                                *session = None;
                                Next::Reconnect(Duration::from_secs(1))
                            }
                            CloseAction::Fatal(m) => Next::Fatal(format!("{m} (close {code})")),
                        };
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => { log!("gateway error: {e}"); return fail(backoff); }
                    None => { log!("gateway stream ended"); return fail(backoff); }
                };
                let Ok(p) = serde_json::from_str::<Value>(&text) else { continue };
                match p.get("op").and_then(Value::as_u64) {
                    Some(0) => {
                        if let (Some(s), Some(seq)) = (session.as_mut(), p.get("s").and_then(Value::as_u64)) {
                            s.seq = Some(seq);
                        }
                        let t = p.get("t").and_then(Value::as_str).unwrap_or_default();
                        let d = p.get("d").unwrap_or(&Value::Null);
                        match t {
                            "READY" => {
                                *session = Some(Session {
                                    id: d.get("session_id").and_then(Value::as_str).unwrap_or_default().to_owned(),
                                    seq: p.get("s").and_then(Value::as_u64),
                                    resume_url: d.get("resume_gateway_url").and_then(Value::as_str).unwrap_or(GATEWAY).to_owned(),
                                });
                                *backoff = Duration::from_secs(1);
                                let user = d.pointer("/user/username").and_then(Value::as_str).unwrap_or("?");
                                log!("ready as {user}");
                            }
                            "RESUMED" => {
                                *backoff = Duration::from_secs(1);
                                log!("resumed");
                            }
                            _ => {}
                        }
                        if t == "INTERACTION_CREATE" {
                            if let Some(click) = filter.on_click(d) {
                                tokio::spawn(crate::rest::interaction_callback(click.id, click.token, click.reply));
                                if let Some(hit) = click.hit {
                                    if tx.send(hit).is_err() {
                                        return Next::Fatal("listener stopped".into());
                                    }
                                }
                            }
                        }
                        if let Some((id, name, code)) = filter.link_request(t, d) {
                            crate::attest::submit(&id, &name, &code);
                        }
                        if let Some(hit) = filter.on_dispatch(t, d) {
                            if tx.send(hit).is_err() {
                                return Next::Fatal("listener stopped".into());
                            }
                        }
                    }
                    Some(1) => {
                        let seq = session.as_ref().and_then(|s| s.seq);
                        if ws.send(Message::Text(json!({"op": 1, "d": seq}).to_string())).await.is_err() {
                            return fail(backoff);
                        }
                    }
                    Some(7) => {
                        log!("gateway asked to reconnect");
                        let _ = ws.close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                            code: CloseCode::Library(4000),
                            reason: "reconnect".into(),
                        })).await;
                        return Next::Reconnect(Duration::ZERO);
                    }
                    Some(9) => {
                        let resumable = p.get("d").and_then(Value::as_bool) == Some(true);
                        log!("invalid session (resumable: {resumable})");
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
            close_action(4004, true),
            CloseAction::Fatal("Discord rejected the bot token")
        );
        assert_eq!(close_action(4014, true), CloseAction::DropContentIntent);
        assert!(matches!(close_action(4014, false), CloseAction::Fatal(_)));
        assert_eq!(close_action(4009, true), CloseAction::Reidentify);
        assert_eq!(close_action(4007, true), CloseAction::Reidentify);
        assert_eq!(close_action(1001, true), CloseAction::Resume);
        assert_eq!(close_action(4000, true), CloseAction::Resume);
    }

    #[test]
    fn intents_are_guilds_messages_content() {
        assert_eq!(GUILDS | GUILD_MESSAGES | MESSAGE_CONTENT, 33281);
    }
}
