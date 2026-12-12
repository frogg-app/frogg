//! Runs the vendored `gh_sync.py` on an interval (open issues → items, titles/state/assignees),
//! plus optional auto-archive of done tickets (`archiveDays`).

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;

use super::node_link::NodeApi;
use super::store::Actor;
use super::FeedbackLoop;

pub const DEFAULT_EVERY_MS: u64 = 5 * 60_000;

pub async fn run<N: NodeApi>(svc: Arc<FeedbackLoop<N>>, stop: Arc<Notify>) {
    let every = svc
        .config()
        .gh_every_ms
        .unwrap_or(DEFAULT_EVERY_MS)
        .max(30_000);
    let mut iv = tokio::time::interval(Duration::from_millis(every));
    loop {
        tokio::select! {
            _ = stop.notified() => break,
            _ = iv.tick() => {}
        }
        let c = svc.config();
        let repo = c.gh_repo.clone().unwrap_or_default();
        if c.gh_sync != Some(false) && !repo.is_empty() {
            let out = tokio::process::Command::new("python3")
                .arg(svc.tools.join("gh_sync.py"))
                .env("VFL_GH_REPO", &repo)
                .env("ITEMS_JSON", svc.site.join("items.json"))
                .kill_on_drop(true)
                .output()
                .await;
            match out {
                Ok(o) if o.status.success() => svc.publish_all(),
                Ok(o) => tracing::warn!("gh_sync: {}", String::from_utf8_lossy(&o.stderr).trim()),
                Err(e) => tracing::warn!("gh_sync: {e}"),
            }
        }
        if let Some(days) = c.archive_days.filter(|d| *d > 0.0) {
            let a = Actor {
                email: Some("auto-archive".into()),
                ..Actor::default()
            };
            if let Ok(m) = svc.store.archive_done(days, &a) {
                if !m.is_empty() {
                    svc.publish_all();
                }
            }
        }
    }
}
