//! JSON-RPC over a child's stdio, one JSON object per line: the transport for
//! the process-backed providers (Codex app-server, the ACP family, Pi/OMP and the
//! Claude sidecar). Requests are correlated by id; notifications and requests
//! from the child arrive on the `Incoming` channel. Codex app-server omits the
//! `"jsonrpc": "2.0"` tag and ACP requires it, so the tag is a launch option.

// Used by the provider ports as they land.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Clone)]
pub struct Launch {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// Send `"jsonrpc": "2.0"` on every frame.
    pub tagged: bool,
    /// One of the daemon's own helpers, which gets its settings; any other program does not.
    pub own: bool,
}

#[derive(Debug)]
pub enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    /// The child asks us something; answer with [`RpcProcess::respond`].
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// The child exited or closed stdout; `stderr` holds its last output.
    Exit {
        status: String,
        stderr: String,
    },
}

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>;

pub struct RpcProcess {
    stdin: tokio::sync::Mutex<ChildStdin>,
    pending: Pending,
    next_id: AtomicU64,
    child: tokio::sync::Mutex<Child>,
    tagged: bool,
    pid: Option<u32>,
    /// The child closed stdout, refused a write or was killed; it answers nothing more.
    closed: Arc<AtomicBool>,
}

fn id_key(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl RpcProcess {
    /// The child's PID, if it was known at spawn.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Whether the child is gone, so a cached process must be replaced.
    pub fn exited(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
            // Something it started may still hold its stdout open.
            || self
                .child
                .try_lock()
                .is_ok_and(|mut child| matches!(child.try_wait(), Ok(Some(_))))
    }

    pub fn spawn(
        launch: &Launch,
    ) -> std::io::Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>)> {
        Self::start(launch, super::procs::spawn)
    }

    /// [`RpcProcess::spawn`] for a program that runs agents (`resources`).
    pub fn spawn_agent(
        launch: &Launch,
    ) -> std::io::Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>)> {
        Self::start(launch, |command| {
            if launch.own {
                // It serves agents in many folders, whose builds are capped one by one.
                crate::resources::spawn_low(command, super::procs::spawn)
            } else {
                crate::resources::spawn(command)
            }
        })
    }

    fn start(
        launch: &Launch,
        spawn: impl FnOnce(tokio::process::Command) -> std::io::Result<Child>,
    ) -> std::io::Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>)> {
        let mut command = crate::command::agent_for(&launch.command, &launch.env);
        crate::command::args(&mut command, &launch.args);
        command
            .current_dir(&launch.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in &launch.env {
            command.env(k, v);
        }
        if !launch.own {
            crate::command::without_daemon_env(&mut command);
        }
        let mut child = spawn(command)?;
        let pid = child.id();
        super::procs::track(pid, &launch.command);
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let pending: Pending = Arc::default();
        let (tx, rx) = mpsc::unbounded_channel();
        let tail = Arc::new(Mutex::new(String::new()));
        {
            let tail = tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut tail = tail.lock().unwrap();
                    tail.push_str(&line);
                    tail.push('\n');
                    let len = tail.len();
                    if len > 8192 {
                        let mut cut = len - 8192;
                        while !tail.is_char_boundary(cut) {
                            cut += 1;
                        }
                        tail.drain(..cut);
                    }
                }
            });
        }
        let closed = Arc::new(AtomicBool::new(false));
        let process = Arc::new(Self {
            closed: closed.clone(),
            stdin: tokio::sync::Mutex::new(stdin),
            pending: pending.clone(),
            next_id: AtomicU64::new(1),
            child: tokio::sync::Mutex::new(child),
            tagged: launch.tagged,
            pid,
        });
        let weak = Arc::downgrade(&process);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(message) = serde_json::from_str::<Value>(line.trim()) else {
                    tracing::debug!(%line, "non-JSON provider output");
                    continue;
                };
                let method = message
                    .get("method")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let id = message.get("id").filter(|v| !v.is_null()).cloned();
                match (method, id) {
                    (Some(method), Some(id)) => {
                        let params = message.get("params").cloned().unwrap_or(Value::Null);
                        let _ = tx.send(Incoming::Request { id, method, params });
                    }
                    (Some(method), None) => {
                        let params = message.get("params").cloned().unwrap_or(Value::Null);
                        let _ = tx.send(Incoming::Notification { method, params });
                    }
                    (None, Some(id)) => {
                        let waiter = pending.lock().unwrap().remove(&id_key(&id));
                        if let Some(waiter) = waiter {
                            let result = match message.get("error") {
                                Some(error) if !error.is_null() => Err(error
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| error.to_string())),
                                _ => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                            };
                            let _ = waiter.send(result);
                        }
                    }
                    (None, None) => {}
                }
            }
            // Fail every request still waiting; `request` refuses later ones.
            closed.store(true, Ordering::SeqCst);
            for (_, waiter) in pending.lock().unwrap().drain() {
                let _ = waiter.send(Err("provider process exited".into()));
            }
            let status = match weak.upgrade() {
                Some(process) => match process.child.lock().await.wait().await {
                    Ok(status) => status.to_string(),
                    Err(error) => error.to_string(),
                },
                None => "closed".into(),
            };
            let stderr = tail.lock().unwrap().clone();
            let _ = tx.send(Incoming::Exit { status, stderr });
        });
        Ok((process, rx))
    }

    async fn write(&self, mut frame: Value) -> Result<(), String> {
        if self.tagged {
            frame["jsonrpc"] = json!("2.0");
        }
        let mut line = frame.to_string();
        line.push('\n');
        let mut stdin = self.stdin.lock().await;
        let sent = match stdin.write_all(line.as_bytes()).await {
            Ok(()) => stdin.flush().await,
            failed => failed,
        };
        sent.map_err(|e| {
            self.closed.store(true, Ordering::SeqCst);
            e.to_string()
        })
    }

    /// Sends a request and waits for its result (`None` timeout waits forever).
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.to_string(), tx);
        // Checked after the insert: the reader sets it before it fails what is pending.
        if self.closed.load(Ordering::SeqCst) {
            self.pending.lock().unwrap().remove(&id.to_string());
            return Err("provider process exited".into());
        }
        let sent = self
            .write(json!({ "id": id, "method": method, "params": params }))
            .await;
        if let Err(error) = sent {
            self.pending.lock().unwrap().remove(&id.to_string());
            return Err(error);
        }
        let result = match timeout {
            Some(limit) => tokio::time::timeout(limit, rx)
                .await
                .map_err(|_| format!("{method} timed out"))?,
            None => rx.await,
        };
        self.pending.lock().unwrap().remove(&id.to_string());
        result.map_err(|_| "provider process exited".to_string())?
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        self.write(json!({ "method": method, "params": params }))
            .await
    }

    pub async fn respond(&self, id: Value, result: Value) -> Result<(), String> {
        self.write(json!({ "id": id, "result": result })).await
    }

    pub async fn respond_error(&self, id: Value, code: i64, message: &str) -> Result<(), String> {
        self.write(json!({ "id": id, "error": { "code": code, "message": message } }))
            .await
    }

    pub async fn kill(&self) {
        self.closed.store(true, Ordering::SeqCst);
        super::procs::kill(&mut *self.child.lock().await).await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A shell "server" that answers one request and sends a notification.
    #[tokio::test]
    async fn round_trips_requests_and_notifications() {
        let script = r#"read line; id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/'); printf '{"method":"note","params":{"n":1}}\n{"id":%s,"result":{"ok":true}}\n' "$id"; read rest"#;
        let launch = Launch {
            command: "sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            tagged: true,
            own: false,
        };
        let (process, mut incoming) = RpcProcess::spawn(&launch).unwrap();
        let result = process
            .request("ping", json!({}), Some(Duration::from_secs(5)))
            .await
            .unwrap();
        assert_eq!(result, json!({ "ok": true }));
        match incoming.recv().await {
            Some(Incoming::Notification { method, params }) => {
                assert_eq!(method, "note");
                assert_eq!(params["n"], 1);
            }
            other => panic!("unexpected {other:?}"),
        }
        process.kill().await;
        assert!(matches!(incoming.recv().await, Some(Incoming::Exit { .. })));
    }
}
