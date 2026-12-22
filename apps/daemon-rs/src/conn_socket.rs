//! A client's `/ws` socket: which peers are still there, and what is kept for them.
//!
//! Node's lease (`websocket/physical-socket.ts`) drops a peer it has not heard from in 45
//! seconds. A send here waits until the peer has taken the frame, so this keeps reading while it
//! sends: a phone on a slow link that needs minutes for a large frame still sends its pings and
//! is left alone, and one that is gone does not hold the connection.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{Sink, Stream};
use tokio::time::Instant;

/// The ws library's default, which Node's daemon runs with.
pub const MAX_MESSAGE: usize = 100 * 1024 * 1024;
/// For a socket that was refused and only gets a close frame.
pub const MAX_REFUSED: usize = 64 * 1024;
/// What is read ahead during a send. Past it the peer waits, as it would without reading ahead.
const MAX_HELD: usize = 1024 * 1024;

#[derive(Clone, Copy)]
pub struct Limits {
    /// How often to look.
    pub check: Duration,
    /// How long a client that sends pings of its own may be silent.
    pub lease: Duration,
    /// The same for one that does not, or whose pings cannot be read because it sent more than
    /// is held for it.
    pub patient: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            check: Duration::from_secs(10),
            lease: Duration::from_secs(45),
            patient: Duration::from_secs(300),
        }
    }
}

pub struct Socket {
    ws: WebSocket,
    limits: Limits,
    /// Read during a send, for [`Self::recv`].
    held: VecDeque<Message>,
    held_bytes: usize,
    last_heard: Instant,
    /// The client sends `{"type":"ping"}` by itself.
    pings: bool,
    /// A relay answers protocol pings itself, whether or not the client behind it is there.
    relayed: bool,
    ended: bool,
}

fn size(message: &Message) -> usize {
    // The entry itself counts too, so empty frames cannot pile up.
    64 + match message {
        Message::Text(t) => t.len(),
        Message::Binary(b) | Message::Ping(b) | Message::Pong(b) => b.len(),
        Message::Close(_) => 0,
    }
}

impl Socket {
    pub fn new(ws: WebSocket, limits: Limits, relayed: bool) -> Self {
        Self {
            ws,
            limits,
            held: VecDeque::new(),
            held_bytes: 0,
            last_heard: Instant::now(),
            pings: false,
            relayed,
            ended: false,
        }
    }

    fn heard(&mut self, message: &Message) {
        self.last_heard = Instant::now();
        if let Message::Text(text) = message {
            self.pings = self.pings
                || (text.len() < 256
                    && crate::envelope::peek(text).is_some_and(|p| p.kind == "ping"));
        }
    }

    /// Takes what has arrived, as far as there is room to hold it.
    fn read_ahead(&mut self, cx: &mut Context<'_>) {
        while !self.ended && self.held_bytes < MAX_HELD {
            match Pin::new(&mut self.ws).poll_next(cx) {
                Poll::Ready(Some(Ok(message))) => {
                    self.heard(&message);
                    self.held_bytes += size(&message);
                    self.held.push_back(message);
                }
                Poll::Ready(_) => self.ended = true,
                Poll::Pending => return,
            }
        }
    }

    /// When a peer that stays silent counts as gone.
    fn deadline(&self) -> Instant {
        let unheard = !self.pings || self.held_bytes >= MAX_HELD;
        self.last_heard
            + if unheard {
                self.limits.patient
            } else {
                self.limits.lease
            }
    }

    /// The next frame, or None once the connection is over.
    pub async fn recv(&mut self) -> Option<Result<Message, axum::Error>> {
        if let Some(message) = self.held.pop_front() {
            self.held_bytes -= size(&message);
            return Some(Ok(message));
        }
        if self.ended {
            return None;
        }
        let next = self.ws.recv().await;
        match &next {
            Some(Ok(message)) => self.heard(message),
            _ => self.ended = true,
        }
        next
    }

    /// The outcome of a send on a connection that has ended. What the client sent before it
    /// closed is still served, as a script that sends one request and leaves expects.
    fn over(&self) -> Result<(), Gone> {
        if self.held.is_empty() {
            Err(Gone)
        } else {
            Ok(())
        }
    }

    /// Err when the connection is over, or the peer has gone silent while this waited for it.
    pub async fn send(&mut self, message: Message) -> Result<(), Gone> {
        if self.ended {
            return self.over();
        }
        let mut message = Some(message);
        // From now on: the loop may have been busy elsewhere, with frames waiting to be read.
        let started = Instant::now();
        let mut timer = Box::pin(tokio::time::sleep_until(started + self.limits.check));
        std::future::poll_fn(|cx| {
            self.read_ahead(cx);
            if message.is_some() {
                match Pin::new(&mut self.ws).poll_ready(cx) {
                    Poll::Ready(Ok(())) => {
                        let message = message.take().expect("checked");
                        if Pin::new(&mut self.ws).start_send(message).is_err() {
                            self.ended = true;
                        }
                    }
                    Poll::Ready(Err(_)) => self.ended = true,
                    Poll::Pending => {}
                }
            }
            if message.is_none() && !self.ended {
                match Pin::new(&mut self.ws).poll_flush(cx) {
                    Poll::Ready(Ok(())) => return Poll::Ready(Ok(())),
                    Poll::Ready(Err(_)) => self.ended = true,
                    Poll::Pending => {}
                }
            }
            if self.ended {
                return Poll::Ready(self.over());
            }
            while timer.as_mut().poll(cx).is_ready() {
                let now = Instant::now();
                if now >= self.deadline().max(started + self.limits.check) {
                    tracing::info!("closing a connection that stopped taking data");
                    self.ended = true;
                    self.held.clear();
                    return Poll::Ready(Err(Gone));
                }
                timer.as_mut().reset(now + self.limits.check);
            }
            Poll::Pending
        })
        .await
    }

    /// Called every [`Limits::check`]: false when the peer is gone.
    pub async fn check(&mut self) -> bool {
        // What waits to be read counts as heard.
        std::future::poll_fn(|cx| {
            self.read_ahead(cx);
            Poll::Ready(())
        })
        .await;
        let now = Instant::now();
        if now >= self.deadline() {
            tracing::info!("closing a connection that went silent");
            // It may still be there, only slow: tell it, but do not wait for it.
            let bye = Message::Close(Some(CloseFrame {
                code: crate::WS_CLOSE_TRY_AGAIN,
                reason: "Connection went silent".into(),
            }));
            let _ = tokio::time::timeout(Duration::from_secs(5), self.send(bye)).await;
            return false;
        }
        let quiet = now.duration_since(self.last_heard) >= self.limits.check;
        if quiet && !(self.relayed && self.pings) {
            return self.send(Message::Ping(Vec::new())).await.is_ok();
        }
        true
    }
}

/// The connection is over.
#[derive(Debug)]
pub struct Gone;

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::Message as Tung;

    const LIMITS: Limits = Limits {
        check: Duration::from_millis(50),
        lease: Duration::from_millis(400),
        patient: Duration::from_millis(1200),
    };

    /// Serves one socket: `big` bytes are sent first, then every text is echoed. Reports how
    /// long the connection lived and what it read.
    async fn serve(big: usize) -> (String, mpsc::UnboundedReceiver<(Duration, Vec<String>)>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(move |ws: axum::extract::WebSocketUpgrade| async move {
                ws.on_upgrade(move |ws| async move {
                    let started = Instant::now();
                    let mut socket = Socket::new(ws, LIMITS, false);
                    let mut seen = Vec::new();
                    let mut tick = tokio::time::interval(LIMITS.check);
                    let mut open = match socket.recv().await {
                        Some(_) if big > 0 => {
                            socket.send(Message::Binary(vec![0; big])).await.is_ok()
                        }
                        first => first.is_some(),
                    };
                    while open {
                        tokio::select! {
                            _ = tick.tick() => open = socket.check().await,
                            next = socket.recv() => match next {
                                Some(Ok(Message::Text(text))) => {
                                    seen.push(text.clone());
                                    open = socket.send(Message::Text(text)).await.is_ok();
                                }
                                Some(Ok(_)) => {}
                                _ => open = false,
                            },
                        }
                    }
                    let _ = tx.send((started.elapsed(), seen));
                })
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, rx)
    }

    async fn dial(
        url: &str,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>
    {
        tokio_tungstenite::connect_async(url).await.unwrap().0
    }

    const PING: &str = r#"{"type":"ping"}"#;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_peer_is_dropped_and_a_reading_one_is_kept() {
        let (url, mut done) = serve(0).await;
        // Neither reads nor writes after its first ping: no pong either.
        let mut silent = dial(&url).await;
        silent.send(Tung::Text(PING.into())).await.unwrap();
        let (lived, _) = done.recv().await.unwrap();
        assert!(lived >= LIMITS.lease - LIMITS.check, "{lived:?}");
        assert!(lived < LIMITS.patient * 3, "{lived:?}");
        // One that sends nothing itself, but is there to answer.
        let mut idle = dial(&url).await;
        idle.send(Tung::Text("hi".into())).await.unwrap();
        let read = async { while idle.next().await.is_some() {} };
        assert!(tokio::time::timeout(LIMITS.patient * 2, read)
            .await
            .is_err());
        assert!(done.try_recv().is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_peer_that_still_pings_gets_its_large_frame() {
        let big = 15 * 1024 * 1024; // the test client takes frames of up to 16
        let (url, mut done) = serve(big).await;
        let (mut tx, mut rx) = dial(&url).await.split();
        tx.send(Tung::Text(PING.into())).await.unwrap();
        // Takes nothing for much longer than any limit, but pings.
        let until = Instant::now() + LIMITS.patient * 2;
        let mut sent = 0;
        while Instant::now() < until {
            tx.send(Tung::Text(PING.into())).await.unwrap();
            sent += 1;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(done.try_recv().is_err());
        let mut got = 0;
        let mut answers = 0;
        while answers < sent {
            match rx.next().await.unwrap().unwrap() {
                Tung::Binary(b) => got = b.len(),
                Tung::Text(_) => answers += 1,
                _ => {}
            }
        }
        assert_eq!(got, big);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_a_client_sent_before_closing_is_served() {
        let (url, mut done) = serve(15 * 1024 * 1024).await;
        let mut ws = dial(&url).await;
        for text in ["first", "a", "b"] {
            ws.send(Tung::Text(text.into())).await.unwrap();
        }
        ws.close(None).await.unwrap();
        while ws.next().await.is_some_and(|m| m.is_ok()) {}
        assert_eq!(done.recv().await.unwrap().1, ["a", "b"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_peer_that_vanishes_during_a_send_does_not_hold_it() {
        let (url, mut done) = serve(24 * 1024 * 1024).await;
        let mut gone = dial(&url).await;
        gone.send(Tung::Text(PING.into())).await.unwrap();
        let ended = tokio::time::timeout(LIMITS.patient * 3, done.recv()).await;
        assert!(ended.is_ok(), "the send never ended");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_is_held_during_a_send_is_bounded() {
        let (url, mut done) = serve(24 * 1024 * 1024).await;
        let (mut tx, _rx) = dial(&url).await.split();
        tx.send(Tung::Text(PING.into())).await.unwrap();
        // Never reads, and sends far more than is held: it must be made to wait.
        let flood = async {
            for _ in 0..400 {
                if tx
                    .send(Tung::Text("x".repeat(256 * 1024).into()))
                    .await
                    .is_err()
                {
                    return false;
                }
            }
            true
        };
        let through = tokio::time::timeout(LIMITS.patient / 2, flood).await;
        assert!(through.is_err(), "everything was taken in");
        let ended = tokio::time::timeout(LIMITS.patient * 3, done.recv()).await;
        assert!(ended.is_ok());
    }
}
