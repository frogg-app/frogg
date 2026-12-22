//! The polled git and forge snapshot behind workspace descriptors, the front's
//! `workspaceGitService` (`peekSnapshot`'s `git` and `forge` halves) for
//! [`super::directory`].
//!
//! Each active workspace checkout has a filesystem watch ([`super::watch`]) on its
//! worktree and git dir, so edits are re-read within about a second. Checkouts are
//! also fingerprinted (HEAD, index, refs and reflog mtimes) every second, re-read
//! fully every [`FULL_EVERY`] when the watch couldn't be set up (every
//! [`FULL_WATCHED`] otherwise), and right after a native git RPC ([`refresh`]). The forge's change request is polled every 20 seconds while one is
//! open, else every two minutes, as Node does. Remotes are fetched in the background
//! ([`super::background_fetch`]).

use super::git::{self, Ctx, READ};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const TICK: Duration = Duration::from_secs(1);
const FULL_EVERY: Duration = Duration::from_secs(10);
const FULL_WATCHED: Duration = Duration::from_secs(60);
/// How long a failed watch setup waits before it is tried again.
const WATCH_RETRY: Duration = Duration::from_secs(60);
const PR_FAST: Duration = Duration::from_secs(20);
const PR_SLOW: Duration = Duration::from_secs(120);
const UNTRACKED_MAX_FILES: usize = 500;

#[derive(Clone, Default)]
pub struct Snapshot {
    /// The `git` half (`WorkspaceGitRuntimeSnapshot.git`).
    pub git: Value,
    /// The `forge` half: `featuresEnabled`, `pullRequest`, `error`, `forge`.
    pub forge: Value,
}

struct Entry {
    snap: Option<Snapshot>,
    fingerprint: Option<Vec<u128>>,
    full_at: Option<Instant>,
    pr_at: Option<Instant>,
    /// A refresh was asked for out of turn.
    stale: bool,
}

#[derive(Default)]
struct State {
    entries: HashMap<String, Entry>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(Mutex::default)
}

/// `peekSnapshot`: the last snapshot read for `cwd`, if any.
pub fn peek(cwd: &str) -> Option<Snapshot> {
    state()
        .lock()
        .unwrap()
        .entries
        .get(cwd)
        .and_then(|e| e.snap.clone())
}

/// Re-read `cwd` (git and forge) on the next tick.
pub fn refresh(cwd: &str) {
    if let Some(e) = state().lock().unwrap().entries.get_mut(cwd) {
        e.stale = true;
        e.pr_at = None;
    }
    if let Some(n) = NUDGE.get() {
        n.notify_one();
    }
}

/// Re-read `cwd`'s git half on the next tick (a watched edit).
fn mark_stale(cwd: &str) {
    if let Some(e) = state().lock().unwrap().entries.get_mut(cwd) {
        e.stale = true;
    }
    if let Some(n) = NUDGE.get() {
        n.notify_one();
    }
}

static NUDGE: OnceLock<Arc<tokio::sync::Notify>> = OnceLock::new();

fn mtime_ns(path: &Path) -> u128 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

/// HEAD, index, reflog, packed and loose branch refs, FETCH_HEAD: what a commit,
/// checkout, stage, fetch or push moves.
fn fingerprint(cwd: &str) -> Option<Vec<u128>> {
    let dot = Path::new(cwd).join(".git");
    let git_dir = if dot.is_dir() {
        dot
    } else {
        let text = std::fs::read_to_string(&dot).ok()?;
        let rel = text.trim().strip_prefix("gitdir:")?.trim().to_string();
        let p = Path::new(&rel);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            Path::new(cwd).join(p)
        }
    };
    let common = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|c| git_dir.join(c.trim()))
        .unwrap_or_else(|| git_dir.clone());
    let head = std::fs::read(git_dir.join("HEAD")).unwrap_or_default();
    let head_hash = head
        .iter()
        .fold(0u128, |h, b| h.wrapping_mul(131).wrapping_add(*b as u128));
    Some(vec![
        head_hash,
        mtime_ns(&git_dir.join("index")),
        mtime_ns(&git_dir.join("logs/HEAD")),
        mtime_ns(&common.join("packed-refs")),
        mtime_ns(&common.join("refs/heads")),
        mtime_ns(&common.join("refs/remotes/origin")),
        mtime_ns(&common.join("FETCH_HEAD")),
    ])
}

/// `getResolvedBaseRefForCwd`, as `checkout::status` resolves it.
async fn resolved_base(cwd: &str, ctx: &Ctx) -> Option<String> {
    let in_worktrees = cwd.contains("/worktrees/") || cwd.contains("\\worktrees\\");
    if in_worktrees {
        if let Some(root) = git::worktree_root(cwd).await {
            if ctx.frogg_worktree_root_for(cwd).is_some() {
                if let Some(stored) =
                    git::stored_base_ref(git::read_worktree_metadata(Path::new(&root)).as_ref())
                {
                    return Some(stored);
                }
            }
        }
    }
    git::default_branch(cwd).await.ok().flatten()
}

fn parse_shortstat(text: &str) -> Option<(u64, u64)> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let num_before = |word: &str| {
        t.split(',').find_map(|part| {
            let part = part.trim();
            part.contains(word)
                .then(|| part.split_whitespace().next()?.parse::<u64>().ok())
                .flatten()
        })
    };
    let a = num_before("insertion").unwrap_or(0);
    let d = num_before("deletion").unwrap_or(0);
    (a > 0 || d > 0).then_some((a, d))
}

async fn shortstat(cwd: &str, args: &[&str]) -> Option<(u64, u64)> {
    let mut full = vec!["diff", "--shortstat"];
    full.extend_from_slice(args);
    parse_shortstat(&git::run(cwd, &full, READ).await.ok()?.stdout)
}

/// `countUntrackedAdditions`.
async fn untracked_additions(cwd: &str) -> u64 {
    let Ok(out) = git::run(cwd, &["ls-files", "--others", "--exclude-standard"], READ).await else {
        return 0;
    };
    let files: Vec<String> = out
        .stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(UNTRACKED_MAX_FILES)
        .map(str::to_string)
        .collect();
    let cwd = cwd.to_string();
    tokio::task::spawn_blocking(move || {
        let mut additions = 0u64;
        for file in files {
            let path = Path::new(&cwd).join(&file);
            if !matches!(
                super::diff::inspect_untracked(&path),
                Some(super::diff::Untracked::Text)
            ) {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            if content.is_empty() {
                continue;
            }
            let normalized = content.replace("\r\n", "\n");
            let lines = normalized.split('\n').count() as u64;
            additions += if normalized.ends_with('\n') {
                lines - 1
            } else {
                lines
            };
        }
        additions
    })
    .await
    .unwrap_or(0)
}

/// `getCheckoutShortstat`.
pub async fn diff_stat(cwd: &str, branch: Option<&str>, ctx: &Ctx) -> Option<(u64, u64)> {
    let branch = branch?;
    let local_base = resolved_base(cwd, ctx).await;
    let comparison = match local_base {
        Some(base) if base != branch => git::best_comparison_base_ref(cwd, &base).await.ok()?,
        _ => {
            let remote = format!("origin/{branch}");
            if !git::ref_exists(cwd, &format!("refs/remotes/{remote}")).await {
                return None;
            }
            remote
        }
    };
    let merge_base = git::run(cwd, &["merge-base", "HEAD", &comparison], READ)
        .await
        .ok()?
        .stdout
        .trim()
        .to_string();
    if merge_base.is_empty() {
        return None;
    }
    let merge_args = ["merge-tree", "--write-tree", comparison.as_str(), "HEAD"];
    let merged = git::run(cwd, &merge_args, READ).await;
    let merged_tree = merged
        .ok()
        .and_then(|m| m.stdout.lines().next().map(|l| l.trim().to_string()))
        .filter(|t| !t.is_empty());
    let (tracked, untracked) = tokio::join!(
        async {
            match &merged_tree {
                None => shortstat(cwd, &[&merge_base]).await,
                Some(tree) => {
                    let committed = [comparison.as_str(), tree.as_str()];
                    let (c, u) =
                        tokio::join!(shortstat(cwd, &committed), shortstat(cwd, &["HEAD"]));
                    match (c, u) {
                        (None, b) => b,
                        (a, None) => a,
                        (Some(a), Some(b)) => Some((a.0 + b.0, a.1 + b.1)),
                    }
                }
            }
        },
        untracked_additions(cwd)
    );
    match tracked {
        Some((a, d)) => Some((a + untracked, d)),
        None if untracked > 0 => Some((untracked, 0)),
        None => None,
    }
}

async fn read_git(cwd: &str, ctx: &Ctx) -> Value {
    let mut git = super::checkout::status(cwd, ctx)
        .await
        .unwrap_or_else(|_| json!({ "isGit": false }));
    if git["isGit"] != true {
        return json!({ "isGit": false, "repoRoot": null, "mainRepoRoot": null,
            "currentBranch": null, "remoteUrl": null, "isFroggOwnedWorktree": false,
            "isDirty": null, "aheadBehind": null, "aheadOfOrigin": null, "behindOfOrigin": null,
            "hasRemote": false, "diffStat": null });
    }
    let branch = git["currentBranch"].as_str().map(str::to_string);
    let stat = diff_stat(cwd, branch.as_deref(), ctx).await;
    git["diffStat"] = stat.map_or(
        Value::Null,
        |(a, d)| json!({ "additions": a, "deletions": d }),
    );
    git
}

async fn read_forge(cwd: &str, ctx: &Ctx) -> Value {
    let request = json!({ "type": "checkout_pr_status_request", "cwd": cwd,
        "requestId": format!("{}git-runtime", super::INTERNAL_REQUEST_PREFIX) });
    let Some(out) = super::forge::handle(&request, ctx, &super::forge::gh_bin()).await else {
        return json!({ "featuresEnabled": false, "pullRequest": null, "error": null });
    };
    let p = &out.reply["message"]["payload"];
    let mut forge = json!({
        "featuresEnabled": p["githubFeaturesEnabled"] == true,
        "pullRequest": p["status"].clone(),
        "error": p["error"]["message"].as_str().map(|m| json!({ "message": m })),
    });
    if let Some(name) = p["forge"].as_str() {
        forge["forge"] = json!(name);
    }
    forge
}

fn pr_interval(forge: &Value) -> Duration {
    let pr = &forge["pullRequest"];
    if pr.is_object() && pr["isMerged"] != true && pr["state"].as_str() != Some("closed") {
        PR_FAST
    } else {
        PR_SLOW
    }
}

/// One pass over `cwds`: what changed. Reads run one checkout at a time.
async fn tick(cwds: &[String], watched: &HashSet<String>, ctx: &Ctx) -> Vec<String> {
    let now = Instant::now();
    let mut changed = Vec::new();
    for cwd in cwds {
        let fp = fingerprint(cwd);
        let (need_git, need_pr) = {
            let mut st = state().lock().unwrap();
            let e = st.entries.entry(cwd.clone()).or_insert(Entry {
                snap: None,
                fingerprint: None,
                full_at: None,
                pr_at: None,
                stale: true,
            });
            let full = if watched.contains(cwd) {
                FULL_WATCHED
            } else {
                FULL_EVERY
            };
            let need_git = e.stale
                || e.fingerprint != fp
                || e.full_at.is_none_or(|at| now.duration_since(at) >= full);
            let interval = e.snap.as_ref().map_or(PR_FAST, |s| pr_interval(&s.forge));
            let need_pr = e.pr_at.is_none_or(|at| now.duration_since(at) >= interval);
            (need_git, need_pr)
        };
        if !need_git && !need_pr {
            continue;
        }
        let previous = peek(cwd);
        let git = if need_git || previous.is_none() {
            read_git(cwd, ctx).await
        } else {
            previous.as_ref().map(|s| s.git.clone()).unwrap_or_default()
        };
        let forge = if git["isGit"] != true {
            json!({ "featuresEnabled": false, "pullRequest": null, "error": null })
        } else if need_pr || previous.is_none() {
            read_forge(cwd, ctx).await
        } else {
            previous
                .as_ref()
                .map(|s| s.forge.clone())
                .unwrap_or_default()
        };
        let next = Snapshot { git, forge };
        let differs = previous
            .as_ref()
            .is_none_or(|p| p.git != next.git || p.forge != next.forge);
        let mut st = state().lock().unwrap();
        if let Some(e) = st.entries.get_mut(cwd) {
            e.snap = Some(next);
            e.fingerprint = fp;
            if need_git {
                e.full_at = Some(now);
                e.stale = false;
            }
            if need_pr {
                e.pr_at = Some(now);
            }
        }
        if differs {
            changed.push(cwd.clone());
        }
    }
    changed
}

/// Polls the checkouts `cwds()` names; `on_change` gets the cwds whose snapshot moved.
pub fn spawn(
    cwds: impl Fn() -> Vec<String> + Send + 'static,
    on_change: impl Fn(Vec<String>) + Send + 'static,
) {
    let nudge = NUDGE
        .get_or_init(|| Arc::new(tokio::sync::Notify::new()))
        .clone();
    tokio::spawn(async move {
        let ctx = Ctx::load();
        let mut watches: HashMap<String, Watched> = HashMap::new();
        let fetches = super::background_fetch::Fetches::default();
        loop {
            let list = cwds();
            let keep: HashSet<&String> = list.iter().collect();
            state()
                .lock()
                .unwrap()
                .entries
                .retain(|cwd, _| keep.contains(cwd));
            // Dropping a Watched aborts its task and releases the watch.
            watches.retain(|cwd, _| keep.contains(cwd));
            for cwd in &list {
                let retry = watches
                    .get(cwd)
                    .is_some_and(|w| w.task.is_none() && w.since.elapsed() >= WATCH_RETRY);
                if !watches.contains_key(cwd) || retry {
                    watches.insert(cwd.clone(), Watched::open(cwd).await);
                }
            }
            let watched: HashSet<String> = watches
                .iter()
                .filter(|(_, w)| w.task.is_some())
                .map(|(c, _)| c.clone())
                .collect();
            let changed = tick(&list, &watched, &ctx).await;
            let with_origin = list
                .iter()
                .filter(|cwd| peek(cwd).is_some_and(|s| s.git["remoteUrl"].is_string()));
            fetches.start(with_origin.cloned().collect(), |cwds| {
                cwds.iter().for_each(|cwd| mark_stale(cwd));
            });
            if !changed.is_empty() {
                on_change(changed);
            }
            tokio::select! {
                _ = tokio::time::sleep(TICK) => {}
                _ = nudge.notified() => {}
            }
        }
    });
}

/// A checkout's filesystem watch, or when it failed (`task` is `None`).
struct Watched {
    task: Option<tokio::task::JoinHandle<()>>,
    since: Instant,
}

impl Watched {
    async fn open(cwd: &str) -> Self {
        let root = git::worktree_root(cwd)
            .await
            .unwrap_or_else(|| cwd.to_string());
        let task = super::watch::subscribe_async(&root).await.map(|handle| {
            let cwd = cwd.to_string();
            let mut rx = handle.changes();
            tokio::spawn(async move {
                let _handle = handle;
                while super::watch::next_change(&mut rx).await {
                    mark_stale(&cwd);
                }
            })
        });
        if task.is_none() {
            tracing::debug!(cwd, "workspace watch unavailable; polling");
        }
        Watched {
            task,
            since: Instant::now(),
        }
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        if let Some(t) = &self.task {
            t.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortstat_parses_like_node() {
        assert_eq!(
            parse_shortstat(" 3 files changed, 10 insertions(+), 2 deletions(-)\n"),
            Some((10, 2))
        );
        assert_eq!(
            parse_shortstat(" 1 file changed, 1 insertion(+)"),
            Some((1, 0))
        );
        assert_eq!(parse_shortstat(""), None);
    }

    #[tokio::test]
    async fn snapshot_reads_branch_and_untracked_lines() {
        let repo = crate::workspaces::testutil::temp_repo();
        let cwd = repo.to_string_lossy().to_string();
        std::fs::write(repo.join("new.txt"), "a\nb\n").unwrap();
        let changed = tick(std::slice::from_ref(&cwd), &HashSet::new(), &Ctx::load()).await;
        assert_eq!(changed, vec![cwd.clone()]);
        let snap = peek(&cwd).unwrap();
        assert_eq!(snap.git["isGit"], true);
        assert!(snap.git["currentBranch"].is_string());
        // Nothing moved: no change on the next pass.
        assert!(
            tick(std::slice::from_ref(&cwd), &HashSet::new(), &Ctx::load())
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn watched_edit_marks_the_checkout_stale_within_a_second() {
        let repo = crate::workspaces::testutil::temp_repo();
        let cwd = repo.to_string_lossy().to_string();
        let watched: HashSet<String> = [cwd.clone()].into();
        tick(std::slice::from_ref(&cwd), &watched, &Ctx::load()).await;
        let w = Watched::open(&cwd).await;
        assert!(w.task.is_some(), "watch set up");
        // An edit that moves no git metadata: only the watch can see it.
        std::fs::write(repo.join("a.txt"), "edited").unwrap();
        let start = Instant::now();
        loop {
            if state().lock().unwrap().entries[&cwd].stale {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(1), "not seen in 1s");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let changed = tick(std::slice::from_ref(&cwd), &watched, &Ctx::load()).await;
        assert_eq!(changed, vec![cwd.clone()]);
        drop(w);
    }
}
