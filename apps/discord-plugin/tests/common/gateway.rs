//! A mocked Discord gateway on loopback: the test drives each client connection.

use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use super::BOT;

/// One client connection to the mock gateway. Heartbeats are acked unless `ack` is cleared.
pub struct GwConn {
    out: tokio::sync::mpsc::UnboundedSender<Message>,
    inbox: tokio::sync::mpsc::UnboundedReceiver<Value>,
    pub ack: Arc<std::sync::atomic::AtomicBool>,
}

impl GwConn {
    pub fn send(&self, v: Value) {
        let _ = self.out.send(Message::Text(v.to_string()));
    }

    pub fn hello(&self, interval_ms: u64) {
        self.send(json!({ "op": 10, "d": { "heartbeat_interval": interval_ms } }));
    }

    pub fn dispatch(&self, seq: u64, t: &str, d: Value) {
        self.send(json!({ "op": 0, "s": seq, "t": t, "d": d }));
    }

    pub fn ready(&self, seq: u64, session: &str, resume_url: &str) {
        self.dispatch(
            seq,
            "READY",
            json!({ "session_id": session, "resume_gateway_url": resume_url, "user": { "id": BOT, "username": "FroggBot" } }),
        );
    }

    pub fn close(&self, code: u16) {
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;
        let _ = self.out.send(Message::Close(Some(CloseFrame {
            code: code.into(),
            reason: "".into(),
        })));
    }

    async fn frame(&mut self) -> Value {
        tokio::time::timeout(std::time::Duration::from_secs(10), self.inbox.recv())
            .await
            .expect("a frame from the client")
            .expect("the client hung up")
    }

    /// The client's next frame other than a heartbeat.
    pub async fn next(&mut self) -> Value {
        loop {
            let v = self.frame().await;
            if v["op"] != 1 {
                return v;
            }
        }
    }

    /// The client's next heartbeat.
    pub async fn heartbeat(&mut self) -> Value {
        loop {
            let v = self.frame().await;
            if v["op"] == 1 {
                return v;
            }
        }
    }
}

pub struct Gateway {
    pub url: String,
    conns: tokio::sync::mpsc::UnboundedReceiver<GwConn>,
}

impl Gateway {
    /// The next client connection.
    pub async fn accept(&mut self) -> GwConn {
        tokio::time::timeout(std::time::Duration::from_secs(15), self.conns.recv())
            .await
            .expect("a gateway connection")
            .unwrap()
    }
}

/// A Discord gateway on loopback. The test drives each connection: hello, dispatches, closes.
pub async fn gateway() -> Gateway {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", l.local_addr().unwrap());
    let (ctx, conns) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((stream, _)) = l.accept().await {
            let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                continue;
            };
            let (mut sink, mut source) = ws.split();
            let (out, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
            let (in_tx, inbox) = tokio::sync::mpsc::unbounded_channel();
            let ack = Arc::new(std::sync::atomic::AtomicBool::new(true));
            tokio::spawn(async move {
                while let Some(m) = out_rx.recv().await {
                    let close = matches!(m, Message::Close(_));
                    if sink.send(m).await.is_err() || close {
                        break;
                    }
                }
            });
            let (out2, ack2) = (out.clone(), ack.clone());
            tokio::spawn(async move {
                while let Some(Ok(m)) = source.next().await {
                    let Message::Text(t) = m else { continue };
                    let Ok(v) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    if v["op"] == 1 && ack2.load(std::sync::atomic::Ordering::SeqCst) {
                        let _ = out2.send(Message::Text(json!({ "op": 11 }).to_string()));
                    }
                    if in_tx.send(v).is_err() {
                        break;
                    }
                }
            });
            if ctx.send(GwConn { out, inbox, ack }).is_err() {
                break;
            }
        }
    });
    Gateway { url, conns }
}
