//! The gateway client against a mock gateway: identify, heartbeats, resume, reconnects, closes.

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use serde_json::json;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use frogg_discord::gateway::{run, Event};

/// The next event other than a dropped connection.
async fn event(rx: &mut UnboundedReceiver<Event>) -> Event {
    loop {
        let e = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("an event")
            .expect("the gateway stopped");
        if !matches!(e, Event::Down(_)) {
            return e;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn identifies_heartbeats_and_resumes_when_asked_to_reconnect() {
    let mut gw = gateway().await;
    let (tx, mut rx) = unbounded_channel();
    tokio::spawn(run(gw.url.clone(), "test-token".into(), tx));

    let mut c = gw.accept().await;
    c.hello(50);
    let id = c.next().await;
    assert_eq!(id["op"], 2);
    assert_eq!(id["d"]["token"], "test-token");
    assert_eq!(
        id["d"]["intents"], 33281,
        "GUILDS | GUILD_MESSAGES | MESSAGE_CONTENT"
    );
    assert!(c.heartbeat().await["d"].is_null(), "no sequence yet");

    c.ready(1, "sess-1", &gw.url);
    assert_eq!(
        event(&mut rx).await,
        Event::Ready {
            resumed: false,
            user: "FroggBot".into()
        }
    );
    c.dispatch(2, "MESSAGE_CREATE", json!({ "id": "5", "content": "hi" }));
    assert_eq!(
        event(&mut rx).await,
        Event::Dispatch {
            t: "MESSAGE_CREATE".into(),
            d: json!({ "id": "5", "content": "hi" })
        }
    );
    // Heartbeats carry the last sequence.
    for _ in 0..20 {
        if c.heartbeat().await["d"] == 2 {
            break;
        }
    }

    // Op 7: reconnect at once and resume the session where it left off.
    c.send(json!({ "op": 7, "d": null }));
    let mut c2 = gw.accept().await;
    c2.hello(1000);
    let resume = c2.next().await;
    assert_eq!(resume["op"], 6);
    assert_eq!(
        resume["d"],
        json!({ "token": "test-token", "session_id": "sess-1", "seq": 2 })
    );
    c2.dispatch(3, "RESUMED", json!({}));
    assert_eq!(
        event(&mut rx).await,
        Event::Ready {
            resumed: true,
            user: String::new()
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unacked_heartbeat_drops_the_zombie_connection() {
    let mut gw = gateway().await;
    let (tx, mut rx) = unbounded_channel();
    tokio::spawn(run(gw.url.clone(), "test-token".into(), tx));
    let mut c = gw.accept().await;
    c.ack.store(false, Ordering::SeqCst);
    c.hello(40);
    assert_eq!(c.next().await["op"], 2);
    c.heartbeat().await;
    // No ack before the next beat is due: the client hangs up and dials again.
    let mut c2 = gw.accept().await;
    c2.hello(1000);
    assert_eq!(c2.next().await["op"], 2, "no session yet, so identify");
    let down = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(down, Event::Down(w) if w.contains("heartbeat")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_session_is_identified_again() {
    let mut gw = gateway().await;
    let (tx, mut rx) = unbounded_channel();
    tokio::spawn(run(gw.url.clone(), "test-token".into(), tx));
    let mut c = gw.accept().await;
    c.hello(1000);
    c.next().await;
    c.ready(1, "sess-1", &gw.url);
    event(&mut rx).await;
    // 4009 (session timed out): reconnect after backoff with a fresh identify.
    c.close(4009);
    let mut c2 = gw.accept().await;
    c2.hello(1000);
    assert_eq!(c2.next().await["op"], 2);
    // Any other close resumes.
    c2.ready(1, "sess-2", &gw.url);
    event(&mut rx).await;
    c2.close(1001);
    let mut c3 = gw.accept().await;
    c3.hello(1000);
    let r = c3.next().await;
    assert_eq!(
        (r["op"].clone(), r["d"]["session_id"].clone()),
        (json!(6), json!("sess-2"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_message_content_intent_is_fatal_and_says_what_to_switch_on() {
    let mut gw = gateway().await;
    let (tx, _rx) = unbounded_channel();
    let task = tokio::spawn(run(gw.url.clone(), "test-token".into(), tx));
    let mut c = gw.accept().await;
    c.hello(1000);
    c.next().await;
    c.close(4014);
    let why = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert!(why.contains("Message Content Intent"), "{why}");
    assert!(why.contains("4014"), "{why}");
}
