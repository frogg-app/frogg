//! Picks up store edits made outside the daemon (agents run the Python tools): 500 ms mtime
//! poll, 150 ms debounce, then a broadcast. Feedback changes also kick the worker.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use frogg_protocol::feedback_loop::StoreName;
use tokio::sync::Notify;

use super::node_link::NodeApi;
use super::FeedbackLoop;

const FILES: &[(&str, StoreName)] = &[
    ("items.json", StoreName::Items),
    ("feedback.json", StoreName::Feedback),
    ("activity.json", StoreName::Activity),
    ("archive.json", StoreName::Archive),
    ("people.json", StoreName::People),
];

fn stamp(p: &std::path::Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.modified().ok()?, m.len()))
}

pub async fn run<N: NodeApi>(svc: Arc<FeedbackLoop<N>>, stop: Arc<Notify>) {
    let mut seen: Vec<Option<(SystemTime, u64)>> = FILES
        .iter()
        .map(|(f, _)| stamp(&svc.site.join(f)))
        .collect();
    let mut iv = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            _ = stop.notified() => break,
            _ = iv.tick() => {}
        }
        let mut changed = Vec::new();
        for (i, (f, s)) in FILES.iter().enumerate() {
            let now = stamp(&svc.site.join(f));
            if now != seen[i] {
                seen[i] = now;
                changed.push(*s);
            }
        }
        if changed.is_empty() {
            continue;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        for s in changed {
            svc.publish(s);
            if s == StoreName::Feedback {
                svc.kick.notify_one();
            }
        }
        svc.publish(StoreName::Worker);
    }
}
