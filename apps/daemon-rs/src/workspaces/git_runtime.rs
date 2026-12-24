//! The polled git and forge snapshot behind workspace descriptors, the front's
//! `workspaceGitService` (`peekSnapshot`'s `git` and `forge` halves) for
//! [`super::directory`].
//!
//! Each active workspace checkout has a filesystem watch ([`super::watch`]) on its
//! worktree and git dir, so edits are re-read within about a second. Checkouts are
//! also fingerprinted (HEAD, index, refs and reflog mtimes) every second, re-read
//! fully every [`FULL_EVERY`] when the watch couldn't be set up (every
//! [`FULL_WATCHED`] otherwise), and right after a native git RPC ([`refresh`]). The forge's change request is polled every 20 seconds while its
//! checks run, else every two minutes, as Node does and only while a client is connected, apart from the git reads: a slow forge holds
//! nothing up. Remotes are fetched in the background
//! ([`super::background_fetch`]).

use super::forge::batch::Poll;
use super::git::{self, Ctx, PROBE, READ};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const TICK: Duration = Duration::from_secs(1);
const FULL_EVERY: Duration = Duration::from_secs(10);
const FULL_WATCHED: Duration = Duration::from_secs(300);
/// How long a failed watch setup waits before it is tried again.
const WATCH_RETRY: Duration = Duration::from_secs(60);
const PR_FAST: Duration = Duration::from_secs(20);
const PR_SLOW: Duration = Duration::from_secs(120);
const PR_GRID: Duration = Duration::from_secs(5);
/// `FORGE_PR_STATUS_POLL_ERROR_BACKOFF_CAP_MS`.
const PR_ERROR_CAP: Duration = Duration::from_secs(300);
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
    /// Somebody waits for the forge half: a pause for the forge's allowance does not hold.
    asked: bool,
    forge_busy: bool,
    /// Failed polls in a row.
    forge_errors: u32,
    /// What the forge half is about.
    forge_for: Option<ForgeKey>,
    /// What the git half stands for.
    key: Option<ForgeKey>,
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
        e.asked = true;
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
fn fingerprint(cwd: &str, base: Option<&str>) -> Option<Vec<u128>> {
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
    let own_ref = std::str::from_utf8(&head)
        .ok()
        .and_then(|h| h.trim().strip_prefix("ref:"))
        .map(str::trim)
        .filter(|r| !r.contains(".."));
    Some(vec![
        head_hash,
        mtime_ns(&git_dir.join("index")),
        mtime_ns(&git_dir.join("logs/HEAD")),
        mtime_ns(&common.join("packed-refs")),
        // The checkout's own branch only: `refs/heads` itself moves whenever any
        // worktree of the repository commits, which would re-read all of them.
        own_ref.map_or(0, |r| mtime_ns(&common.join(r))),
        // And the branch it is compared with, where that is a local one: without a
        // remote, a merge into it elsewhere is what moves this checkout's counts.
        base.filter(|b| !b.contains(".."))
            .map_or(0, |b| mtime_ns(&common.join("refs/heads").join(b))),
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
    shortstat_checked(cwd, args).await.unwrap_or(None)
}

/// [`shortstat`], telling "no changes" from "git did not answer".
async fn shortstat_checked(cwd: &str, args: &[&str]) -> anyhow::Result<Option<(u64, u64)>> {
    let mut full = vec!["diff", "--shortstat"];
    full.extend_from_slice(args);
    Ok(parse_shortstat(&git::run(cwd, &full, READ).await?.stdout))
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

/// Committed-change stats by `(comparison commit, HEAD commit)`. The merge-tree and
/// tree diff behind them cost about a CPU-second on a large repository and depend on
/// nothing but those two commits, so every checkout at the same pair shares one read
/// and an unchanged checkout never repeats it.
fn committed_cache() -> &'static Mutex<HashMap<(String, String), Option<(u64, u64)>>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, String), Option<(u64, u64)>>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}
const COMMITTED_CACHE_MAX: usize = 1024;

/// What `HEAD` adds over `comparison`, working tree aside. Outer `None`: no merge base.
async fn committed_stat(cwd: &str, comparison: &str) -> Option<Option<(u64, u64)>> {
    let revs = git::run(cwd, &["rev-parse", "HEAD", comparison], READ)
        .await
        .ok()?;
    let mut oids = revs.stdout.lines().map(|l| l.trim().to_string());
    let (head, base) = (oids.next()?, oids.next()?);
    let key = (head.clone(), base.clone());
    if let Some(hit) = committed_cache().lock().unwrap().get(&key) {
        return Some(*hit);
    }
    // By commit id from here on: a commit or fetch meanwhile must not be filed under
    // the pair that was asked about.
    let (head, base) = (head.as_str(), base.as_str());
    let merge_base = git::run(cwd, &["merge-base", head, base], READ)
        .await
        .ok()?
        .stdout
        .trim()
        .to_string();
    if merge_base.is_empty() {
        return None;
    }
    // Exit 1 is a conflict, which is an answer; a timeout or a failed start is not one
    // and must not be remembered as if it were.
    let merged = git::run(cwd, &["merge-tree", "--write-tree", base, head], PROBE).await;
    let mut sure = merged.is_ok();
    let merged_tree = merged
        .ok()
        .filter(|m| m.code == 0)
        .and_then(|m| m.stdout.lines().next().map(|l| l.trim().to_string()))
        .filter(|t| !t.is_empty());
    let stat = match &merged_tree {
        Some(tree) => shortstat_checked(cwd, &[base, tree.as_str()]).await,
        // Conflicts with the base: fall back to what the branch itself committed.
        None => shortstat_checked(cwd, &[merge_base.as_str(), head]).await,
    };
    sure &= stat.is_ok();
    let stat = stat.unwrap_or(None);
    if sure {
        let mut cache = committed_cache().lock().unwrap();
        if cache.len() >= COMMITTED_CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, stat);
    }
    Some(stat)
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
    let (committed, uncommitted, untracked) = tokio::join!(
        committed_stat(cwd, &comparison),
        shortstat(cwd, &["HEAD"]),
        untracked_additions(cwd)
    );
    let tracked = match (committed?, uncommitted) {
        (None, b) => b,
        (a, None) => a,
        (Some(a), Some(b)) => Some((a.0 + b.0, a.1 + b.1)),
    };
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

/// `computeGithubNextInterval` and `computeGenericForgeNextInterval`.
fn pr_interval(forge: &Value) -> Duration {
    let pr = &forge["pullRequest"];
    let checks = pr["checks"].as_array();
    if pr["checksStatus"] == "pending"
        || checks.is_some_and(|c| c.iter().any(|c| c["status"] == "pending"))
    {
        PR_FAST
    } else {
        PR_SLOW
    }
}

/// What a forge answer is about.
#[derive(Debug, Clone, Default, PartialEq)]
struct ForgeKey {
    branch: Value,
    remote: Value,
    /// Changes with every commit, checkout and reset.
    head: Option<(u128, u128)>,
}

impl ForgeKey {
    fn same_branch(&self, other: &Self) -> bool {
        self.branch == other.branch && self.remote == other.remote
    }
}

/// `at` on the grid the polls share, so that checkouts end up in one request
/// (`alignGitHubPollTime`).
fn on_grid(at: Instant) -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = *START.get_or_init(Instant::now);
    let grid = PR_GRID.as_nanos();
    let steps = at
        .saturating_duration_since(start)
        .as_nanos()
        .div_ceil(grid);
    start + PR_GRID * steps as u32
}

impl Entry {
    /// How long after a forge poll the next one is due; failed ones less and less often.
    fn forge_wait(&self) -> Duration {
        let forge = self.snap.as_ref().map(|s| &s.forge);
        let base = pr_interval(forge.unwrap_or(&Value::Null));
        match self.forge_errors {
            0 | 1 => base,
            n => PR_ERROR_CAP.min(base * (1 << (n - 1).min(8))),
        }
    }

    fn forge_key(&self, git: &Value) -> ForgeKey {
        ForgeKey {
            branch: git["currentBranch"].clone(),
            remote: git["remoteUrl"].clone(),
            head: self.fingerprint.as_ref().map(|f| (f[0], f[2])),
        }
    }

    /// Stores a fresh git half. After a checkout or a commit the forge is asked again right
    /// away, and another branch's change request is dropped. True when anything clients see
    /// changed.
    fn set_git(&mut self, git: Value) -> bool {
        let is_git = git["isGit"] == true;
        let key = self.forge_key(&git);
        let before = self.key.replace(key.clone());
        let moved = before.as_ref().is_some_and(|b| *b != key);
        if moved {
            self.forge_at = None;
        }
        let mut forge = match &self.snap {
            _ if !is_git => json!({ "featuresEnabled": false, "pullRequest": null, "error": null }),
            Some(s) if s.git["isGit"] == true => s.forge.clone(),
            _ => Value::Null,
        };
        // A branch keeps its open change request through a commit, but not a finished one.
        let stays =
            before.is_some_and(|b| b.same_branch(&key)) && forge["pullRequest"]["state"] == "open";
        if moved && !stays && forge.is_object() {
            forge["pullRequest"] = Value::Null;
            forge["error"] = Value::Null;
        }
        self.set(Snapshot { git, forge })
    }

    /// What a push, a commit or a checkout changes, after which there may be new CI runs.
    fn ci_facts(&self) -> Option<(ForgeKey, [Value; 3])> {
        let git = &self.snap.as_ref()?.git;
        let facts = ["upstreamRef", "aheadOfOrigin", "aheadBehind"];
        Some((self.key.clone()?, facts.map(|k| git[k].clone())))
    }

    /// Stores the answer to a forge poll about `key`. A failed one says nothing about the
    /// change request, so what was last known of the same branch stays, with the error.
    fn set_forge(&mut self, key: ForgeKey, mut forge: Value) -> bool {
        let Some(snap) = self.snap.clone() else {
            return false;
        };
        // Moved to another branch or commit while the forge answered.
        if self.key.as_ref() != Some(&key) {
            self.forge_at = None;
            return false;
        }
        if forge["error"].is_null() {
            self.forge_errors = 0;
        } else {
            self.forge_errors += 1;
            let same = self.forge_for.as_ref().is_some_and(|k| k.same_branch(&key));
            if same && snap.forge.is_object() {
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
    let base = {
        let st = state().lock().unwrap();
        let snap = st.entries.get(cwd).and_then(|e| e.snap.as_ref());
        snap.and_then(|s| s.git["baseRef"].as_str().map(str::to_string))
    };
    let fp = fingerprint(cwd, base.as_deref());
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
    let Some(e) = st.entries.get_mut(cwd) else {
        return false;
    };
    let before = e.ci_facts();
    let changed = e.set_git(git);
    if before.is_some() && before != e.ci_facts() {
        super::forge::ci_watch::poke(cwd);
    }
    changed
}

/// What to ask the forge about `cwd`, when that is due. The caller must poll it.
fn claim_forge(cwd: &str) -> Option<(ForgeKey, Poll)> {
    let mut st = state().lock().unwrap();
    let e = st.entries.get_mut(cwd)?;
    let snap = e.snap.as_ref()?;
    let first = snap.forge.is_null() && e.forge_at.is_none();
    let due = e
        .forge_at
        .is_none_or(|at| Instant::now() >= on_grid(at + e.forge_wait()));
    if snap.git["isGit"] != true || e.forge_busy || !due {
        return None;
    }
    let key = e.key.clone()?;
    let poll = Poll {
        cwd: cwd.to_string(),
        asked: std::mem::take(&mut e.asked) || first,
    };
    e.forge_busy = true;
    // Set before the poll, so a refresh asked for during it polls again.
    e.forge_at = Some(Instant::now());
    Some((key, poll))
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

/// One pass over `cwds`: reads what is due of git, one checkout at a time, then with `ask` starts
/// the forge polls that are due, which nothing here waits for. Each change is announced as it is
/// seen.
async fn tick(
    cwds: &[String],
    watched: &HashSet<String>,
    ctx: &Arc<Ctx>,
    gh: &str,
    ask: bool,
    on_change: &OnChange,
) {
    for cwd in cwds {
        if read_checkout(cwd, watched.contains(cwd), ctx).await {
            on_change(vec![cwd.clone()]);
        }
    }
    if !ask {
        return;
    }
    let mut polls = Vec::new();
    let mut claims = HashMap::new();
    for (key, poll) in cwds.iter().filter_map(|cwd| claim_forge(cwd)) {
        claims.insert(poll.cwd.clone(), (key, ForgePoll(poll.cwd.clone())));
        polls.push(poll);
    }
    if polls.is_empty() {
        return;
    }
    let (ctx, gh, on_change) = (ctx.clone(), gh.to_string(), on_change.clone());
    tokio::spawn(async move {
        let claims = Mutex::new(claims);
        let report = |cwd: &str, forge: Option<Value>| {
            let Some((key, poll)) = claims.lock().unwrap().remove(cwd) else {
                return;
            };
            let changed = {
                let mut st = state().lock().unwrap();
                let entry = st.entries.get_mut(cwd).zip(forge);
                entry.is_some_and(|(e, forge)| e.set_forge(key, forge))
            };
            drop(poll);
            if changed {
                on_change(vec![cwd.to_string()]);
            }
        };
        super::forge::poll_pull_requests(polls, &ctx, &gh, &report).await;
    });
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
        let gh = super::forge::gh_bin();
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
            // As in Node, the forge is only asked while somebody is there to see it.
            let ask = crate::http_native::connected_clients() > 0;
            tick(&list, &watched, &ctx, &gh, ask, &on_change).await;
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
        let ctx = Arc::new(Ctx::load());
        // Nobody is connected: only git is read.
        tick(&cwds, &HashSet::new(), &ctx, "gh", false, &on_change).await;
        for cwd in &cwds {
            assert_eq!(changes.recv().await, Some(vec![cwd.clone()]));
            assert_eq!(peek(cwd).unwrap().forge, Value::Null);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(changes.try_recv().is_err());
        tick(&cwds, &HashSet::new(), &ctx, "gh", true, &on_change).await;
        for cwd in &cwds {
            assert!(claim_forge(cwd).is_none(), "polled once at a time");
        }
        // They have no remote, so that is what the forge half says once it is known.
        for _ in &cwds {
            let changed = changes.recv().await.unwrap();
            assert!(peek(&changed[0]).unwrap().forge.is_object());
        }
    }

    fn git(branch: &str) -> Value {
        json!({ "isGit": true, "currentBranch": branch, "remoteUrl": "r" })
    }

    #[test]
    fn a_failed_forge_poll_keeps_what_was_known_of_the_branch() {
        let open = json!({ "featuresEnabled": true, "error": null, "forge": "github",
            "pullRequest": { "number": 1, "state": "open", "checksStatus": "pending" } });
        let none = json!({ "featuresEnabled": true, "error": null, "pullRequest": null });
        let failed = json!({ "featuresEnabled": false, "error": { "message": "offline" },
            "pullRequest": null });
        let mut e = Entry::default();
        assert!(e.set_git(git("a")));
        let a = e.key.clone().unwrap();
        assert!(e.set_forge(a.clone(), open.clone()));
        assert_eq!(e.forge_wait(), PR_FAST);
        assert!(e.set_forge(a.clone(), failed.clone()));
        let kept = e.snap.clone().unwrap().forge;
        assert_eq!(kept["pullRequest"], open["pullRequest"]);
        assert_eq!(kept["featuresEnabled"], true);
        assert_eq!(kept["error"]["message"], "offline");
        assert_eq!(e.forge_wait(), PR_FAST);
        for _ in 0..9 {
            assert!(!e.set_forge(a.clone(), failed.clone()), "nothing new");
        }
        assert_eq!(e.forge_wait(), PR_ERROR_CAP);
        // A git read in between keeps the forge half.
        let mut dirty = git("a");
        dirty["isDirty"] = json!(true);
        assert!(e.set_git(dirty));
        assert_eq!(e.snap.clone().unwrap().forge, kept);
        // A clean answer without a change request clears it.
        assert!(e.set_forge(a.clone(), none.clone()));
        assert_eq!(e.snap.clone().unwrap().forge, none);
        assert_eq!(e.forge_wait(), PR_SLOW);
        // An open one whose checks are done is asked about less often too.
        let mut passed = open.clone();
        passed["pullRequest"]["checksStatus"] = json!("success");
        e.set_forge(a, passed);
        assert_eq!(e.forge_wait(), PR_SLOW);
    }

    #[test]
    fn a_checkout_or_commit_asks_the_forge_at_once() {
        let half = |state: &str| {
            json!({ "featuresEnabled": true, "error": null, "forge": "github",
                "pullRequest": { "number": 1, "state": state } })
        };
        let at = |head: u128, log: u128| Some(vec![head, 0, log, 0, 0, 0, 0]);
        let mut e = Entry {
            fingerprint: at(1, 1),
            ..Default::default()
        };
        e.set_git(git("a"));
        let a = e.key.clone().unwrap();
        e.set_forge(a.clone(), half("open"));
        e.forge_at = Some(Instant::now());
        e.set_git(git("a"));
        assert!(e.forge_at.is_some(), "nothing moved");
        // A commit: the open one stays while the forge is asked again.
        e.fingerprint = at(1, 2);
        e.set_git(git("a"));
        assert!(e.forge_at.is_none());
        assert_eq!(e.snap.clone().unwrap().forge, half("open"));
        assert!(!e.set_forge(a, half("merged")), "about the old commit");
        // The branch's merged one says nothing about a new commit.
        e.set_forge(e.key.clone().unwrap(), half("merged"));
        e.fingerprint = at(1, 3);
        e.set_git(git("a"));
        assert_eq!(e.snap.clone().unwrap().forge["pullRequest"], Value::Null);
        // Another branch never shows the old one's.
        e.set_forge(e.key.clone().unwrap(), half("open"));
        e.forge_at = Some(Instant::now());
        e.fingerprint = at(2, 4);
        assert!(e.set_git(git("b")));
        assert!(e.forge_at.is_none());
        let forge = e.snap.clone().unwrap().forge;
        assert_eq!(forge["pullRequest"], Value::Null);
        assert_eq!(forge["featuresEnabled"], true);
    }

    #[test]
    fn polls_meet_on_a_grid_and_are_never_early() {
        let now = Instant::now();
        let first = on_grid(now + PR_FAST);
        assert!(first >= now + PR_FAST && first <= now + PR_FAST + PR_GRID);
        let gap = on_grid(now + PR_FAST + Duration::from_millis(1)) - first;
        assert!(gap.is_zero() || gap == PR_GRID);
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
