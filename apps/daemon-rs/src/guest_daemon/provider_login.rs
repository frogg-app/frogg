//! Signing in to a provider inside the sandbox (`login: "guest"`), without a terminal: the daemon
//! runs that CLI's own sign-in command, shows what it prints (an address, perhaps a code), and
//! hands it the code the provider's page gave. The command is fixed here; a request only names a
//! granted provider and brings a code.
//!
//! - `guest.provider_login.start.request`       `{ provider }`
//! - `guest.provider_login.get.request`         `{ provider }`
//! - `guest.provider_login.submit_code.request` `{ provider, code }`
//! - `guest.provider_login.cancel.request`      `{ provider }`
//!
//! Each answers `{ requestId, provider, state, output, error }`, `state` being `idle`, `running`,
//! `done` or `failed`.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{watch, Notify};

use super::Guest;

const PREFIX: &str = "guest.provider_login.";
/// How long an answer waits for something to show: the address, or the end after a code.
const SHOW: Duration = Duration::from_secs(20);
/// A sign-in nobody finishes.
const LIFE: Duration = Duration::from_secs(15 * 60);
const OUTPUT_MAX: usize = 16 * 1024;

/// Every request type answered here.
const TYPES: [&str; 4] = [
    "guest.provider_login.start.request",
    "guest.provider_login.get.request",
    "guest.provider_login.submit_code.request",
    "guest.provider_login.cancel.request",
];

pub fn claims(kind: &str) -> bool {
    TYPES.contains(&kind)
}

/// The sign-in command that works without a terminal, for the providers that have one.
pub fn command(provider: &str) -> Option<&'static [&'static str]> {
    match provider {
        "claude" => Some(&["claude", "auth", "login"]),
        "codex" => Some(&["codex", "login", "--device-auth"]),
        "antigravity" => Some(&["agy", "login", "--no-browser"]),
        _ => None,
    }
}

#[derive(Clone, Debug, Default)]
struct Shown {
    output: String,
    /// The exit: whether it succeeded.
    ended: Option<bool>,
}

struct Flow {
    shown: watch::Receiver<Shown>,
    code: tokio::sync::mpsc::Sender<String>,
    stop: Arc<Notify>,
}

#[derive(Default)]
pub struct Logins(Mutex<HashMap<String, Arc<Flow>>>);

impl Drop for Flow {
    fn drop(&mut self) {
        self.stop.notify_one();
    }
}

fn flow(mut child: tokio::process::Child) -> Flow {
    let (shown_tx, shown) = watch::channel(Shown::default());
    let (code, mut codes) = tokio::sync::mpsc::channel::<String>(1);
    let stop = Arc::new(Notify::new());
    let mut stdin = child.stdin.take();
    let readers = [
        child
            .stdout
            .take()
            .map(|r| Box::new(r) as Box<dyn AsyncRead + Send + Unpin>),
        child.stderr.take().map(|r| Box::new(r) as _),
    ];
    let shown_tx = Arc::new(shown_tx);
    let readers: Vec<_> = readers
        .into_iter()
        .flatten()
        .map(|mut reader| {
            let shown = shown_tx.clone();
            tokio::spawn(async move {
                let mut buffer = [0u8; 2048];
                while let Ok(n @ 1..) = reader.read(&mut buffer).await {
                    let text = String::from_utf8_lossy(&buffer[..n]);
                    shown.send_modify(|s| {
                        let room = OUTPUT_MAX.saturating_sub(s.output.len());
                        s.output.extend(text.chars().take(room));
                    });
                }
            })
        })
        .collect();
    let stopped = stop.clone();
    tokio::spawn(async move {
        let life = tokio::time::sleep(LIFE);
        tokio::pin!(life);
        let ok = loop {
            tokio::select! {
                status = child.wait() => break status.is_ok_and(|s| s.success()),
                Some(code) = codes.recv() => {
                    if let Some(stdin) = stdin.as_mut() {
                        let _ = stdin.write_all(format!("{code}\n").as_bytes()).await;
                        let _ = stdin.flush().await;
                    }
                }
                _ = stopped.notified() => {
                    let _ = child.kill().await;
                    break false;
                }
                _ = &mut life => {
                    let _ = child.kill().await;
                    break false;
                }
            }
        };
        for reader in readers {
            // What it started may still hold its output open.
            let _ = tokio::time::timeout(Duration::from_secs(1), reader).await;
        }
        shown_tx.send_modify(|s| s.ended = Some(ok));
    });
    Flow { shown, code, stop }
}

impl Flow {
    async fn until(&self, enough: impl Fn(&Shown) -> bool) -> Shown {
        let mut shown = self.shown.clone();
        let wait = shown.wait_for(|s| s.ended.is_some() || enough(s));
        let _ = tokio::time::timeout(SHOW, wait).await;
        let shown = self.shown.borrow().clone();
        shown
    }
}

impl Guest {
    /// Answers a claimed request.
    pub async fn provider_login(&self, message: &Value) -> Value {
        let argv = |provider: &str| {
            let argv = command(provider)?;
            Some(argv.iter().map(|a| a.to_string()).collect::<Vec<_>>())
        };
        self.provider_login_with(message, argv).await
    }

    async fn provider_login_with(
        &self,
        message: &Value,
        argv: impl Fn(&str) -> Option<Vec<String>> + Send + Sync,
    ) -> Value {
        let kind = message["type"].as_str().unwrap_or("");
        let provider = message["provider"].as_str().unwrap_or("");
        let step = kind.trim_start_matches(PREFIX).trim_end_matches(".request");
        let result = self.login_step(step, provider, message, argv).await;
        let (shown, error) = match result {
            Ok(shown) => (shown, None),
            Err(error) => (None, Some(error)),
        };
        let state = match shown.as_ref().map(|s| s.ended) {
            None => "idle",
            Some(None) => "running",
            Some(Some(true)) => "done",
            Some(Some(false)) => "failed",
        };
        json!({ "type": kind.replace(".request", ".response"), "payload": {
            "requestId": message["requestId"], "provider": provider, "state": state,
            "output": shown.map(|s| s.output).unwrap_or_default(), "error": error,
        }})
    }

    async fn login_step(
        &self,
        step: &str,
        provider: &str,
        message: &Value,
        argv: impl Fn(&str) -> Option<Vec<String>> + Send + Sync,
    ) -> Result<Option<Shown>, String> {
        let argv = argv(provider)
            .filter(|_| self.grants.may_sign_in(provider))
            .ok_or_else(|| format!("This guest may not sign in to {provider}"))?;
        let current = || self.logins.0.lock().unwrap().get(provider).cloned();
        match step {
            "start" => {
                let mut command = crate::command::tool(&argv[0]);
                command
                    .args(&argv[1..])
                    // It must not try to open a browser on a machine without one.
                    .env("BROWSER", "true")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                crate::command::without_daemon_env(&mut command);
                let child = command
                    .spawn()
                    .map_err(|e| format!("Could not start {}: {e}", argv[0]))?;
                let flow = Arc::new(flow(child));
                // One at a time: an earlier one stops.
                let old = {
                    let mut logins = self.logins.0.lock().unwrap();
                    logins.insert(provider.into(), flow.clone())
                };
                if let Some(old) = old {
                    old.stop.notify_one();
                }
                Ok(Some(flow.until(|s| s.output.contains("https://")).await))
            }
            "get" => Ok(current().map(|f| f.shown.borrow().clone())),
            "submit_code" => {
                let code = message["code"].as_str().unwrap_or("").trim();
                if code.is_empty() || code.len() > 4096 || code.chars().any(char::is_control) {
                    return Err("Enter the code from the provider's page".into());
                }
                let flow = current().ok_or("Start signing in first")?;
                if flow.shown.borrow().ended.is_some() || flow.code.send(code.into()).await.is_err()
                {
                    return Err("That sign-in is over. Start again".into());
                }
                Ok(Some(flow.until(|_| false).await))
            }
            "cancel" => {
                if let Some(flow) = self.logins.0.lock().unwrap().remove(provider) {
                    flow.stop.notify_one();
                }
                Ok(None)
            }
            _ => Err("Unknown request".into()),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::tests::{config, home};
    use super::*;

    const FAKE: &str = "echo Visit https://example.test/sign-in; echo Paste code; read code; \
                        [ \"$code\" = good ] && echo Signed in";

    async fn step(guest: &Guest, step: &str, provider: &str, code: &str) -> Value {
        let wanted = format!("{PREFIX}{step}.");
        let kind = TYPES.iter().find(|kind| kind.starts_with(&wanted)).unwrap();
        let message = json!({ "type": kind, "requestId": "r", "provider": provider,
            "code": code });
        let fake = |_: &str| Some(["sh", "-c", FAKE].map(String::from).to_vec());
        let reply = guest.provider_login_with(&message, fake).await;
        assert_eq!(reply["type"], format!("{PREFIX}{step}.response"));
        reply["payload"].clone()
    }

    #[tokio::test]
    async fn a_guest_signs_in_with_a_code_and_no_terminal() {
        let home = home();
        let mut config = config();
        config["grants"] = json!([
            { "provider": "codex", "models": ["m"], "maxEffort": "low", "login": "guest" },
            { "provider": "claude", "models": ["m"], "maxEffort": "low", "login": "copied" },
        ]);
        let guest = Guest::parse(&config.to_string(), &home, &home).unwrap();
        assert_eq!(step(&guest, "get", "codex", "").await["state"], "idle");
        let shown = step(&guest, "start", "codex", "").await;
        assert_eq!(shown["state"], "running");
        assert!(shown["output"]
            .as_str()
            .unwrap()
            .contains("https://example.test"));
        assert!(step(&guest, "submit_code", "codex", "a\nb").await["error"].is_string());
        let done = step(&guest, "submit_code", "codex", " good ").await;
        assert_eq!(done["state"], "done", "{done}");
        assert!(done["output"].as_str().unwrap().contains("Signed in"));
        assert!(step(&guest, "submit_code", "codex", "good").await["error"].is_string());

        step(&guest, "start", "codex", "").await;
        assert_eq!(
            step(&guest, "submit_code", "codex", "bad").await["state"],
            "failed"
        );
        step(&guest, "start", "codex", "").await;
        assert_eq!(step(&guest, "cancel", "codex", "").await["state"], "idle");
        // Not on a copied sign-in, nor a provider that was not granted.
        for provider in ["claude", "antigravity", "sh"] {
            assert!(step(&guest, "start", provider, "").await["error"].is_string());
        }
        let _ = std::fs::remove_dir_all(home);
    }
}
