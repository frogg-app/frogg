//! Optional public reviewer page: a supervised `node tools/server.mjs` sharing the same stores.
//! GitHub sync and activity polling are off there (the daemon runs them); the passphrase comes
//! from `feedback-pass`.

use std::sync::Arc;
use std::time::Duration;

use frogg_protocol::feedback_loop as fl;
use tokio::sync::Notify;

use super::node_link::NodeLink;
use super::FeedbackLoop;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:7943";

pub fn listen_of(c: &fl::Config) -> String {
    c.public_page
        .as_ref()
        .and_then(|p| p.listen.clone())
        .unwrap_or_else(|| DEFAULT_LISTEN.into())
}

pub fn port_of(c: &fl::Config) -> u16 {
    listen_of(c)
        .rsplit(':')
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or(7943)
}

pub struct PublicPage {
    stop: Arc<Notify>,
}

impl Drop for PublicPage {
    fn drop(&mut self) {
        self.stop.notify_waiters();
    }
}

impl PublicPage {
    pub fn start(svc: &Arc<FeedbackLoop<NodeLink>>, c: &fl::Config) -> Self {
        let stop = Arc::new(Notify::new());
        let listen = listen_of(c);
        let (host, port) = listen
            .rsplit_once(':')
            .map(|(h, p)| (h.to_string(), p.to_string()))
            .unwrap_or(("127.0.0.1".into(), "7943".into()));
        let open = c.public_page.as_ref().and_then(|p| p.open) == Some(true);
        let svc = svc.clone();
        let s2 = stop.clone();
        tokio::spawn(async move {
            let mut backoff = 1u64;
            loop {
                let mut cmd = tokio::process::Command::new(
                    std::env::var("FROGG_RS_NODE").unwrap_or_else(|_| "node".into()),
                );
                cmd.arg(svc.tools.join("server.mjs"))
                    .env("HOST", &host)
                    .env("PORT", &port)
                    .env("SITE_ROOT", &svc.site)
                    .env("VFL_TOOLS", &svc.tools)
                    .env("VFL_STATE_DIR", &svc.state)
                    .env("VFL_PASS_FILE", svc.root.join("feedback-pass"))
                    .env("VFL_GH_SYNC", "0")
                    .env("VFL_ACTIVITY", "0")
                    .env("VFL_HOST", &svc.upstream_host)
                    .kill_on_drop(true);
                if open {
                    cmd.env("VFL_FEEDBACK_OPEN", "1");
                }
                let started = tokio::time::Instant::now();
                match cmd.spawn() {
                    Ok(mut child) => tokio::select! {
                        _ = s2.notified() => { let _ = child.kill().await; return; }
                        r = child.wait() => tracing::warn!("public page exited: {r:?}"),
                    },
                    Err(e) => tracing::warn!("public page: {e}"),
                }
                if started.elapsed() > Duration::from_secs(60) {
                    backoff = 1;
                }
                tokio::select! {
                    _ = s2.notified() => return,
                    _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
                }
                backoff = (backoff * 2).min(60);
            }
        });
        Self { stop }
    }
}
