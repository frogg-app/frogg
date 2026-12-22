//! The polled git and forge snapshot behind workspace descriptors, the front's
//! `workspaceGitService` (`peekSnapshot`'s `git` and `forge` halves) for
//! [`super::directory`].
//!
//! Each active workspace checkout has a filesystem watch ([`super::watch`]) on its
//! worktree and git dir, so edits are re-read within about a second. Checkouts are
//! also fingerprinted (HEAD, index, refs and reflog mtimes) every second, re-read
//! fully every [`FULL_EVERY`] when the watch couldn't be set up (every
//! [`FULL_WATCHED`] otherwise), and right after a native git RPC ([`refresh`]). The forge's change request is polled every 20 seconds while one is
//! open, else every two minutes, as Node does, apart from the git reads: a slow forge holds
//! nothing up. Remotes are fetched in the background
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
/// `FORGE_PR_STATUS_POLL_ERROR_BACKOFF_CAP_MS`.
const PR_ERROR_CAP: Duration = Duration::from_secs(300);
/// Checkouts whose forge is asked at once.
const PARALLEL_FORGE: usize = 4;
const UNTRACKED_MAX_FILES: usize = 500;

#[derive(Clone, Default)]
pub struct Snapshot {
    /// The `git` half (`WorkspaceGitRuntimeSnapshot.git`).
    pub git: Value,
    /// The `forge` half: `featuresEnabled`, `pullRequest`, `error`, `forge`. Null until the
    /// forge first answered.
    pub forge: Value,
}

#[derive(Default)]
struct Entry {
    snap: Option<Snapshot>,
    fingerprint: Option<Vec<u128>>,
    full_at: Option<Instant>,
    /// A refresh was asked for out of turn.
    stale: bool,
    /// When the forge was last asked; None asks it on the next tick.
    forge_at: Option<Instant>,
    forge_busy: bool,
    /// Failed polls in a row.
    forge_errors: u32,
    /// What the forge half is about ([`forge_key`]).
    forge_for: Option<(Value, Value)>,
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
        e.forge_at = None;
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

/// The branch and remote a forge answer is about.
fn forge_key(git: &Value) -> (Value, Value) {
    (git["currentBranch"].clone(), git["remoteUrl"].clone())
}

impl Entry {
    /// How long after a forge poll the next one is due. Failed ones are tried again soon, then
    /// less and less often (`computeGenericForgeNextInterval`).
    fn forge_wait(&self) -> Duration {
        match self.forge_errors {
            0 => self
                .snap
                .as_ref()
                .map_or(PR_FAST, |s| pr_interval(&s.forge)),
            n => PR_ERROR_CAP.min(PR_FAST * (1 << (n - 1).min(8))),
        }
    }

    /// Stores a fresh git half. The forge half stays, but another branch's is looked up again
    /// right away. True when anything clients see changed.
    fn set_git(&mut self, git: Value) -> bool {
        let is_git = git["isGit"] == true;
        let key = forge_key(&git);
        if self.forge_for.as_ref().is_some_and(|k| *k != key) {
            self.forge_at = None;
        }
        let forge = match &self.snap {
            _ if !is_git => json!({ "featuresEnabled": false, "pullRequest": null, "error": null }),
            Some(s) if s.git["isGit"] == true => s.forge.clone(),
            _ => Value::Null,
        };
        self.set(Snapshot { git, forge })
    }

    /// Stores the answer to a forge poll about `key`. A failed one says nothing about the
    /// change request, so what was last known of the same branch stays, with the error.
    fn set_forge(&mut self, key: (Value, Value), mut forge: Value) -> bool {
        let Some(snap) = self.snap.clone() else {
            return false;
        };
        // Moved to another branch while the forge answered.
        if forge_key(&snap.git) != key {
            self.forge_at = None;
            return false;
        }
        if forge["error"].is_null() {
            self.forge_errors = 0;
        } else {
            self.forge_errors += 1;
            if self.forge_for.as_ref() == Some(&key) && snap.forge.is_object() {
                for (k, v) in snap.forge.as_object().into_iter().flatten() {
                    if k != "error" {
                        forge[k] = v.clone();
                    }
                }
            }
        }
        self.forge_for = Some(key);
        self.set(Snapshot { forge, ..snap })
    }

    fn set(&mut self, next: Snapshot) -> bool {
        let same = |p: &Snapshot| p.git == next.git && p.forge == next.forge;
        let differs = !self.snap.as_ref().is_some_and(same);
        self.snap = Some(next);
        differs
    }
}

/// Re-reads the git half of `cwd` when it is due. True when its snapshot changed.
async fn read_checkout(cwd: &str, watched: bool, ctx: &Ctx) -> bool {
    let now = Instant::now();
    let fp = fingerprint(cwd);
    {
        let mut st = state().lock().unwrap();
        let e = st.entries.entry(cwd.to_string()).or_default();
        let full = if watched { FULL_WATCHED } else { FULL_EVERY };
        let due = e.snap.is_none()
            || e.stale
            || e.fingerprint != fp
            || e.full_at.is_none_or(|at| now.duration_since(at) >= full);
        if !due {
            return false;
        }
        // Set before the read, so an edit during it is read again.
        e.stale = false;
        e.fingerprint = fp;
        e.full_at = Some(now);
    }
    let git = read_git(cwd, ctx).await;
    let mut st = state().lock().unwrap();
    st.entries.get_mut(cwd).is_some_and(|e| e.set_git(git))
}

/// What to ask the forge about `cwd`, when that is due. The caller must poll it.
fn claim_forge(cwd: &str) -> Option<(Value, Value)> {
    let mut st = state().lock().unwrap();
    let e = st.entries.get_mut(cwd)?;
    let git = &e.snap.as_ref()?.git;
    let due = e.forge_at.is_none_or(|at| at.elapsed() >= e.forge_wait());
    if git["isGit"] != true || e.forge_busy || !due {
        return None;
    }
    let key = forge_key(git);
    e.forge_busy = true;
    // Set before the poll, so a refresh asked for during it polls again.
    e.forge_at = Some(Instant::now());
    Some(key)
}

/// Frees a claimed checkout for its next poll, also when the poll is dropped or panics.
struct ForgePoll(String);

impl Drop for ForgePoll {
    fn drop(&mut self) {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = st.entries.get_mut(&self.0) {
            e.forge_busy = false;
        }
    }
}

type OnChange = Arc<dyn Fn(Vec<String>) + Send + Sync>;

/// One pass over `cwds`: reads what is due of git, one checkout at a time, and starts the forge
/// polls that are due, which nothing here waits for. Each change is announced as it is seen.
async fn tick(
    cwds: &[String],
    watched: &HashSet<String>,
    ctx: &Arc<Ctx>,
    slots: &Arc<tokio::sync::Semaphore>,
    on_change: &OnChange,
) {
    for cwd in cwds {
        if read_checkout(cwd, watched.contains(cwd), ctx).await {
            on_change(vec![cwd.clone()]);
        }
        let Some(key) = claim_forge(cwd) else {
            continue;
        };
        let (cwd, ctx, slots, on_change) =
            (cwd.clone(), ctx.clone(), slots.clone(), on_change.clone());
        tokio::spawn(async move {
            let poll = ForgePoll(cwd.clone());
            let _slot = slots.acquire().await;
            let forge = read_forge(&cwd, &ctx).await;
            let changed = {
                let mut st = state().lock().unwrap();
                let entry = st.entries.get_mut(&cwd);
                entry.is_some_and(|e| e.set_forge(key, forge))
            };
            drop(poll);
            if changed {
                on_change(vec![cwd]);
            }
        });
    }
}

/// Polls the checkouts `cwds()` names; `on_change` gets the cwds whose snapshot moved.
pub fn spawn(
    cwds: impl Fn() -> Vec<String> + Send + 'static,
    on_change: impl Fn(Vec<String>) + Send + Sync + 'static,
) {
    let on_change: OnChange = Arc::new(on_change);
    let nudge = NUDGE
        .get_or_init(|| Arc::new(tokio::sync::Notify::new()))
        .clone();
    tokio::spawn(async move {
        let ctx = Arc::new(Ctx::load());
        let slots = Arc::new(tokio::sync::Semaphore::new(PARALLEL_FORGE));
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
            tick(&list, &watched, &ctx, &slots, &on_change).await;
            let with_origin = list
                .iter()
                .filter(|cwd| peek(cwd).is_some_and(|s| s.git["remoteUrl"].is_string()));
            fetches.start(with_origin.cloned().collect(), |cwds| {
                cwds.iter().for_each(|cwd| mark_stale(cwd));
            });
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
        assert!(read_checkout(&cwd, false, &Ctx::load()).await);
        let snap = peek(&cwd).unwrap();
        assert_eq!(snap.git["isGit"], true);
        assert!(snap.git["currentBranch"].is_string());
        // Nothing moved: no change on the next pass.
        assert!(!read_checkout(&cwd, false, &Ctx::load()).await);
    }

    #[tokio::test]
    async fn a_slow_forge_holds_up_neither_git_nor_the_other_checkouts() {
        let repos = [0, 1].map(|_| crate::workspaces::testutil::temp_repo());
        let cwds = repos.map(|r| r.to_string_lossy().to_string());
        let (seen, mut changes) = tokio::sync::mpsc::unbounded_channel();
        let on_change: OnChange = Arc::new(move |cwds| {
            let _ = seen.send(cwds);
        });
        // No forge poll gets a turn.
        let slots = Arc::new(tokio::sync::Semaphore::new(0));
        let ctx = Arc::new(Ctx::load());
        tick(&cwds, &HashSet::new(), &ctx, &slots, &on_change).await;
        for cwd in &cwds {
            assert_eq!(changes.recv().await, Some(vec![cwd.clone()]));
            assert_eq!(peek(cwd).unwrap().forge, Value::Null);
            assert!(claim_forge(cwd).is_none(), "polled once at a time");
        }
        slots.add_permits(2);
        // They have no remote, so that is what the forge half says once it is known.
        for _ in &cwds {
            let changed = changes.recv().await.unwrap();
            assert!(peek(&changed[0]).unwrap().forge.is_object());
        }
    }

    #[test]
    fn a_failed_forge_poll_keeps_what_was_known_of_the_branch() {
        let git = |branch: &str| {
            json!({ "isGit": true, "currentBranch": branch,
            "remoteUrl": "r" })
        };
        let key = |branch: &str| forge_key(&git(branch));
        let open = json!({ "featuresEnabled": true, "error": null, "forge": "github",
            "pullRequest": { "number": 1, "state": "open", "isMerged": false } });
        let none = json!({ "featuresEnabled": true, "error": null, "pullRequest": null });
        let failed = json!({ "featuresEnabled": false, "error": { "message": "offline" },
            "pullRequest": null });
        let mut e = Entry::default();
        assert!(e.set_git(git("a")));
        assert!(e.set_forge(key("a"), open.clone()));
        assert_eq!(e.forge_wait(), PR_FAST);
        assert!(e.set_forge(key("a"), failed.clone()));
        let kept = e.snap.clone().unwrap().forge;
        assert_eq!(kept["pullRequest"], open["pullRequest"]);
        assert_eq!(kept["featuresEnabled"], true);
        assert_eq!(kept["error"]["message"], "offline");
        assert_eq!(e.forge_wait(), PR_FAST);
        for _ in 0..9 {
            assert!(!e.set_forge(key("a"), failed.clone()), "nothing new");
        }
        assert_eq!(e.forge_wait(), PR_ERROR_CAP);
        // A git read in between keeps the forge half.
        let mut dirty = git("a");
        dirty["isDirty"] = json!(true);
        assert!(e.set_git(dirty));
        assert_eq!(e.snap.clone().unwrap().forge, kept);
        // A clean answer without a change request clears it.
        assert!(e.set_forge(key("a"), none.clone()));
        assert_eq!(e.snap.clone().unwrap().forge, none);
        assert_eq!(e.forge_wait(), PR_SLOW);

        // Another branch: asked at once, and nothing of the old one is kept.
        e.set_forge(key("a"), open.clone());
        e.forge_at = Some(Instant::now());
        e.set_git(git("b"));
        assert!(e.forge_at.is_none());
        assert!(!e.set_forge(key("a"), open), "about the old branch");
        e.set_forge(key("b"), failed.clone());
        assert_eq!(e.snap.unwrap().forge, failed);
    }

    #[tokio::test]
    async fn watched_edit_marks_the_checkout_stale_within_a_second() {
        let repo = crate::workspaces::testutil::temp_repo();
        let cwd = repo.to_string_lossy().to_string();
        read_checkout(&cwd, true, &Ctx::load()).await;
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
        assert!(read_checkout(&cwd, true, &Ctx::load()).await);
        drop(w);
    }
}
