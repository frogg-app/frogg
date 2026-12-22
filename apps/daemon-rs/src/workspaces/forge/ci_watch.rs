//! `checkout.ci.watch_runs` / `unwatch_runs` and the `checkout.ci.watched_runs.update` push,
//! ported from `services/ci/ci-run-watcher.ts`, `ci-watch-scope.ts` and
//! `session/ci-runs/ci-runs-session.ts`. Each connection polls the GitHub Actions runs for a
//! watched checkout's HEAD and upstream tip: fast while a run is active, backing off when idle.

use super::resolve::{self, ForgeId, Resolution};
use super::{ci, GH_HOST, GITHUB_HOSTS};
use crate::workspaces::{diff::Subscriptions, envelope, git, has_str, Outcome};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

/// Poll interval while any of the checkout's runs is queued or running.
pub const ACTIVE: Duration = Duration::from_secs(10);
/// First idle poll; doubles per idle poll up to the cap.
pub const IDLE_BASE: Duration = Duration::from_secs(30);
pub const IDLE_CAP: Duration = Duration::from_secs(5 * 60);
/// Checkouts with nothing to watch (no GitHub, Actions off, no commit) are retried this rarely.
pub const UNAVAILABLE: Duration = Duration::from_secs(10 * 60);
/// Finished runs stay in the set this long so clients can show the outcome.
pub const RECENT_MS: i64 = 3 * 60_000;

const WATCH: &str = "checkout.ci.watch_runs.request";
const UNWATCH: &str = "checkout.ci.unwatch_runs.request";

pub fn claims(message: &Value) -> bool {
    matches!(
        message.get("type").and_then(Value::as_str),
        Some(WATCH | UNWATCH)
    ) && has_str(message, "cwd")
        && has_str(message, "requestId")
}

fn is_active(run: &Value) -> bool {
    matches!(run["status"].as_str(), Some("running" | "queued"))
}

fn millis(v: &Value) -> Option<i64> {
    super::parse_iso_ms(v.as_str()?)
}

/// Runs worth showing: every active one, plus ones that finished within `RECENT_MS`; newest first.
pub fn select_watched_runs(runs: Vec<Value>, now_ms: i64) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<Value> = runs
        .into_iter()
        .filter(|r| seen.insert(r["id"].to_string()))
        .filter(|r| {
            is_active(r) || millis(&r["completedAt"]).is_some_and(|d| now_ms - d <= RECENT_MS)
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(millis(&r["startedAt"]).unwrap_or(i64::MIN)));
    out
}

/// Next poll delay: fast while active, doubling idle backoff otherwise.
pub fn next_poll_delay(active: bool, idle_streak: u32) -> Duration {
    if active {
        return ACTIVE;
    }
    let factor = 1u32 << idle_streak.saturating_sub(1).min(16);
    (IDLE_BASE * factor).min(IDLE_CAP)
}

async fn rev_parse(cwd: &str, rev: &str) -> Option<String> {
    let out = git::run(cwd, &["rev-parse", rev], git::READ).await.ok()?;
    Some(out.stdout.trim().to_string()).filter(|s| !s.is_empty())
}

fn pokes() -> &'static broadcast::Sender<String> {
    static POKES: OnceLock<broadcast::Sender<String>> = OnceLock::new();
    POKES.get_or_init(|| broadcast::channel(64).0)
}

/// The checkout at `cwd` was pushed, committed to or switched: its watchers look for runs now
/// and start their backoff over.
pub fn poke(cwd: &str) {
    let _ = pokes().send(cwd.to_string());
}

/// Returns when `cwd` is poked.
async fn poked(pokes: &mut broadcast::Receiver<String>, cwd: &str) {
    loop {
        match pokes.recv().await {
            Ok(other) if other != cwd => {}
            // Lagged: `cwd` may have been among those missed.
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => return,
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// One poll. `Ok(None)`: nothing to watch here. `Err`: gh failed; keep the last set.
/// `poked`: when the checkout last was, if that is why it is polled.
async fn poll(gh: &str, cwd: &str, poked: Option<Instant>) -> Result<Option<Vec<Value>>, String> {
    let host = match resolve::resolve_sync(Path::new(cwd)) {
        Resolution::Known(r) if r.forge == ForgeId::GitHub => {
            (!GITHUB_HOSTS.contains(&r.host.as_str())).then_some(r.host)
        }
        _ => return Ok(None),
    };
    let Some(root) = git::worktree_root(cwd).await else {
        return Ok(None);
    };
    if ci::ci_config(Path::new(&root)).get("githubActions") == Some(&json!(false)) {
        return Ok(None);
    }
    let Some(head) = rev_parse(cwd, "HEAD").await else {
        return Ok(None);
    };
    let mut shas = vec![head.clone()];
    if let Some(up) = rev_parse(cwd, "@{upstream}").await.filter(|u| *u != head) {
        shas.push(up);
    }
    GH_HOST
        .scope(host, async {
            let mut runs = Vec::new();
            for sha in &shas {
                runs.extend(ci::list_actions_runs(gh, cwd, Some(sha), poked).await?);
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            Ok(Some(select_watched_runs(runs, now)))
        })
        .await
}

/// Answers a claimed watch/unwatch. Watches live in the connection's `subs` (closed with it).
pub async fn handle(
    message: &Value,
    subs: &Subscriptions,
    push: mpsc::Sender<Value>,
    gh: String,
) -> Option<Outcome> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let reply_cwd = message.get("cwd")?.as_str()?.to_string();
    let key = format!("ci-watch:{reply_cwd}");
    if kind == UNWATCH {
        subs.close(&key);
        return Some(Outcome::reply(
            "checkout.ci.unwatch_runs.response",
            json!({ "cwd": reply_cwd, "error": null, "requestId": request_id }),
        ));
    }
    // Idempotent per cwd: a second watch answers with the latest set.
    if let Some(runs) = subs.ci_runs(&key) {
        return Some(Outcome::reply(
            "checkout.ci.watch_runs.response",
            json!({ "cwd": reply_cwd, "runs": runs, "error": null, "requestId": request_id }),
        ));
    }
    subs.set_ci_runs(&key, Vec::new());
    let cwd = git::expand_tilde(&reply_cwd);
    let (task_subs, task_key, task_cwd) = (subs.clone(), key.clone(), reply_cwd.clone());
    let task = tokio::spawn(async move {
        let mut last: Vec<Value> = Vec::new();
        let mut idle: u32 = 0;
        let mut pokes = pokes().subscribe();
        let mut since = None;
        loop {
            let delay = match poll(&gh, &cwd, since).await {
                Ok(found) => {
                    let unavailable = found.is_none();
                    let runs = found.unwrap_or_default();
                    let active = runs.iter().any(is_active);
                    if runs != last {
                        last = runs.clone();
                        task_subs.set_ci_runs(&task_key, runs.clone());
                        let update = envelope(
                            "checkout.ci.watched_runs.update",
                            json!({ "cwd": task_cwd, "runs": runs }),
                        );
                        if push.send(update).await.is_err() {
                            return;
                        }
                    }
                    if unavailable {
                        UNAVAILABLE
                    } else {
                        idle = if active { 0 } else { idle + 1 };
                        next_poll_delay(active, idle)
                    }
                }
                Err(_) => {
                    idle += 1;
                    next_poll_delay(false, idle)
                }
            };
            since = tokio::select! {
                () = tokio::time::sleep(delay) => None,
                () = poked(&mut pokes, &cwd) => {
                    idle = 0;
                    Some(Instant::now())
                }
            };
        }
    });
    subs.insert(&key, task.abort_handle());
    Some(Outcome::reply(
        "checkout.ci.watch_runs.response",
        json!({ "cwd": reply_cwd, "runs": [], "error": null, "requestId": request_id }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_active_and_recent_newest_first() {
        let now = millis(&json!("2026-01-01T00:10:00Z")).unwrap();
        let runs = vec![
            json!({"id": "a", "status": "success", "startedAt": "2026-01-01T00:00:00Z", "completedAt": "2026-01-01T00:01:00Z"}),
            json!({"id": "b", "status": "failure", "startedAt": "2026-01-01T00:05:00Z", "completedAt": "2026-01-01T00:08:00Z"}),
            json!({"id": "c", "status": "running", "startedAt": "2026-01-01T00:09:00Z", "completedAt": null}),
            json!({"id": "c", "status": "running", "startedAt": "2026-01-01T00:09:00Z", "completedAt": null}),
        ];
        let ids: Vec<_> = select_watched_runs(runs, now)
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(ids, vec!["c", "b"]);
    }

    #[test]
    fn backs_off_when_idle() {
        assert_eq!(next_poll_delay(true, 5), ACTIVE);
        assert_eq!(next_poll_delay(false, 1), IDLE_BASE);
        assert_eq!(next_poll_delay(false, 2), IDLE_BASE * 2);
        assert_eq!(next_poll_delay(false, 30), IDLE_CAP);
    }

    /// FRG-10: runs of a push show up at once, not when the idle backoff ends.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_poke_finds_new_runs_past_a_cached_empty_answer() {
        use crate::workspaces::testutil::{sh, temp_dir, temp_repo};
        use std::os::unix::fs::PermissionsExt;
        let (repo, dir) = (temp_repo(), temp_dir());
        sh(
            &repo,
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        );
        let (gh, runs) = (dir.join("gh"), dir.join("runs.json"));
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in *actions/runs\\?*) cat '{}';; *jobs*) echo '{{\"jobs\":[]}}';; *) exit 1;; esac\n",
            runs.display()
        );
        std::fs::write(&gh, script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&runs, r#"{"workflow_runs":[]}"#).unwrap();

        let cwd = repo.to_string_lossy().to_string();
        let subs = Subscriptions::default();
        let (tx, mut rx) = mpsc::channel(8);
        let watch = json!({ "type": WATCH, "cwd": cwd, "requestId": "r" });
        let gh_path = gh.to_string_lossy().to_string();
        handle(&watch, &subs, tx, gh_path).await.unwrap();
        // The first poll finds nothing.
        let wait = Duration::from_secs(2);
        assert!(tokio::time::timeout(wait, rx.recv()).await.is_err());
        let run = json!({ "id": 1, "workflow_id": 1, "run_number": 1, "status": "in_progress",
            "name": "CI", "created_at": "2026-01-01T00:00:00Z" });
        std::fs::write(&runs, json!({ "workflow_runs": [run] }).to_string()).unwrap();
        poke("/another/checkout");
        poke(&cwd);
        let update = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await;
        let update = update.expect("polled at once").unwrap();
        assert_eq!(
            update.to_string().matches("\"running\"").count(),
            1,
            "{update}"
        );
        subs.close_all();
    }

    #[tokio::test]
    async fn watch_is_idempotent_and_unwatch_stops() {
        let cwd = std::env::temp_dir().to_string_lossy().to_string();
        let subs = Subscriptions::default();
        let (tx, _rx) = mpsc::channel(8);
        let msg = |t: &str| json!({ "type": t, "cwd": cwd, "requestId": "r" });
        assert!(claims(&msg(WATCH)));
        let first = handle(&msg(WATCH), &subs, tx.clone(), "gh".into())
            .await
            .unwrap();
        assert!(format!("{first:?}").contains("checkout.ci.watch_runs.response"));
        handle(&msg(WATCH), &subs, tx.clone(), "gh".into())
            .await
            .unwrap();
        assert_eq!(subs.len(), 1);
        let off = handle(&msg(UNWATCH), &subs, tx, "gh".into()).await.unwrap();
        assert!(format!("{off:?}").contains("checkout.ci.unwatch_runs.response"));
        assert_eq!(subs.len(), 0);
    }
}
