//! The storage Frogg owns and the host's load: `daemon.storage.list`, `daemon.storage.clean`,
//! `daemon.host.get_metrics` (the `hostResources` feature) and the growing-storage alert
//! (`storageAlerts`: the level on `list` and the `storage_alert` status broadcast).
//!
//! Ported from `host/owned-storage.ts`, `host/debris-sweep.ts`, `host/measure.ts`,
//! `host/storage-alerts.ts`, `host/host-metrics.ts` and the stale-worktree half of
//! `host/worktree-inventory.ts`.
//!
//! Cleaning removes only what the TS service would: rotated daemon logs (never the live
//! `daemon.log`), files directly in `tts-cache`, Frogg scratch entries of dead processes (exact
//! name patterns, owned by this user, never through a symlink) and stale worktrees (re-checked
//! just before removal; their branch is deleted only when its patch is already upstream).
//!
//! Differences from TS: `daemon.heapUsedBytes` reports the process RSS (there is no JS heap);
//! the alert push notification is not sent (connected clients still get the status).

use super::git::{self, Opts};
use super::storage::{
    self, bounded, default_branch_refs, find_merged_into, inside, last_activity, list_linked,
    now_ms, resolve, s, Deps,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const GIT: Opts<'static> = Opts {
    timeout: Duration::from_secs(30),
    read_only: true,
    accept: &[0],
};
const GIT_PROBE: Opts<'static> = Opts {
    timeout: Duration::from_secs(30),
    read_only: true,
    accept: &[0, 1],
};
const CONCURRENCY: usize = 4;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const DEFAULT_RETENTION_DAYS: f64 = 7.0;
/** Merged worktrees go sooner: their commits already live on the default branch. */
pub(super) const MERGED_GRACE_MS: i64 = DAY_MS;
const LIST_TTL: Duration = Duration::from_secs(5 * 60);
pub const MEASURE_MAX_ENTRIES: usize = 200_000;
const DEBRIS_STALE_AFTER_MS: i64 = DAY_MS;
const DEAD_OWNER_GRACE_MS: i64 = 10 * 60 * 1000;
const CLASSIFY_HOME_MAX_ENTRIES: usize = 1000;
const ALERT_INITIAL_DELAY: Duration = Duration::from_secs(5 * 60);
const ALERT_INTERVAL: Duration = Duration::from_secs(60 * 60);

pub const CLEANABLE: [&str; 5] = ["logs", "worktrees", "agent_worktrees", "tts_cache", "temp"];
/// What a write-permission (operator) session may clear; the rest needs `daemon.manage`.
pub const WRITE_CLEANABLE: [&str; 3] = ["worktrees", "agent_worktrees", "temp"];

pub fn claims(message: &Value) -> bool {
    if !message.get("requestId").is_some_and(Value::is_string) {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("daemon.storage.list.request") => ["refresh", "skipWorktrees"]
            .iter()
            .all(|k| super::opt_is(message, k, Value::is_boolean)),
        Some("daemon.storage.clean.request") => message
            .get("categoryId")
            .and_then(Value::as_str)
            .is_some_and(|c| (1..=64).contains(&c.len())),
        Some("daemon.host.get_metrics.request") => true,
        _ => false,
    }
}

/// The reply message (not enveloped). `can_manage`: the session holds `daemon.manage`.
pub async fn handle(message: &Value, deps: &Deps, can_manage: bool) -> Value {
    let request_id = message["requestId"].as_str().unwrap_or_default();
    match message["type"].as_str().unwrap_or_default() {
        "daemon.host.get_metrics.request" => {
            let home = deps.home.clone();
            let metrics = sample_metrics(&home).await;
            json!({ "type": "daemon.host.get_metrics.response",
                    "payload": { "requestId": request_id, "metrics": metrics, "error": null } })
        }
        "daemon.storage.list.request" => {
            let flag = |k: &str| message.get(k).and_then(Value::as_bool) == Some(true);
            let report = list(deps, flag("refresh"), !flag("skipWorktrees")).await;
            let alert = evaluate_alert(&report, &alerts_config(&deps.home));
            json!({ "type": "daemon.storage.list.response",
                    "payload": { "requestId": request_id, "computedAt": report["computedAt"],
                                 "categories": report["categories"], "alert": alert,
                                 "error": null } })
        }
        _ => {
            let category = message["categoryId"].as_str().unwrap_or_default();
            let result = if !can_manage && !WRITE_CLEANABLE.contains(&category) {
                Err(anyhow::anyhow!(
                    "Clearing {category} needs daemon management permission"
                ))
            } else {
                clean(deps, category).await
            };
            let payload = match result {
                Ok((freed, count)) => {
                    // A cleanup can move the alert level; re-measure (TS `storageAlerts.check`).
                    check_alert(deps, true).await;
                    json!({ "requestId": request_id, "categoryId": category, "bytesFreed": freed,
                            "removedCount": count, "error": null })
                }
                Err(e) => {
                    tracing::warn!(error = %e, category, "Storage cleanup failed");
                    json!({ "requestId": request_id, "categoryId": category, "bytesFreed": 0,
                            "removedCount": 0, "error": e.to_string() })
                }
            };
            json!({ "type": "daemon.storage.clean.response", "payload": payload })
        }
    }
}

// ---- measure ---------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Measurement {
    pub exists: bool,
    pub bytes: u64,
    pub entries: u64,
    pub truncated: bool,
}

/// `measureDirectory`: apparent size of a file or tree, bounded, never following symlinks.
pub fn measure_directory(target: &Path, max_entries: Option<usize>) -> Measurement {
    let max = max_entries.unwrap_or(MEASURE_MAX_ENTRIES) as u64;
    let Ok(root) = std::fs::symlink_metadata(target) else {
        return Measurement::default();
    };
    if !root.is_dir() {
        return Measurement {
            exists: true,
            bytes: root.len(),
            entries: 1,
            truncated: false,
        };
    }
    let mut m = Measurement {
        exists: true,
        ..Default::default()
    };
    let mut pending = vec![target.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            if m.entries >= max {
                m.truncated = true;
                return m;
            }
            let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
                continue;
            };
            m.entries += 1;
            if meta.is_dir() {
                pending.push(e.path());
            } else if !meta.file_type().is_symlink() {
                m.bytes += meta.len();
            }
        }
    }
    m
}

async fn measure(target: PathBuf, max: Option<usize>) -> Measurement {
    tokio::task::spawn_blocking(move || measure_directory(&target, max))
        .await
        .unwrap_or_default()
}

// ---- debris ----------------------------------------------------------------

const TEMP_KINDS: [&str; 4] = ["attachments", "pi-mcp", "pi-extension", "stt"];
const LEGACY_KINDS: [&str; 3] = ["attachments", "pi-mcp", "pi-extension"];

fn alnum6(s: &str) -> bool {
    s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// `frogg-<kind>-<pid>-<unique>`: the pid.
fn pid_temp(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("frogg-")?;
    TEMP_KINDS.iter().find_map(|k| {
        let rest = rest.strip_prefix(k)?.strip_prefix('-')?;
        let (pid, unique) = rest.split_once('-')?;
        let ok = !pid.is_empty()
            && pid.bytes().all(|b| b.is_ascii_digit())
            && !unique.is_empty()
            && unique
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        ok.then(|| pid.parse().ok()).flatten()
    })
}

/// Pre-pid layout from `mkdtemp("frogg-<kind>-")`.
fn legacy_temp(name: &str) -> bool {
    name.strip_prefix("frogg-").is_some_and(|rest| {
        LEGACY_KINDS.iter().any(|k| {
            rest.strip_prefix(k)
                .and_then(|r| r.strip_prefix('-'))
                .is_some_and(alnum6)
        })
    })
}

/// `<user>-frogg-zsh-<pid>`.
fn zsh_runtime(name: &str) -> Option<(&str, u32)> {
    let i = name.rfind("-frogg-zsh-")?;
    let (user, pid) = (&name[..i], &name[i + "-frogg-zsh-".len()..]);
    if user.is_empty() || pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((user, pid.parse().ok()?))
}

fn username() -> Option<String> {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()
        .filter(|u| !u.is_empty())
}

pub fn is_frogg_temp_name(name: &str, user: Option<&str>) -> bool {
    pid_temp(name).is_some()
        || legacy_temp(name)
        || zsh_runtime(name).is_some_and(|(u, _)| Some(u) == user)
}

pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks for the process.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub struct DebrisScan {
    pub tmp_root: PathBuf,
    pub home_dir: PathBuf,
    pub staging_parents: Vec<PathBuf>,
    pub now: i64,
    pub alive: fn(u32) -> bool,
    pub user: Option<String>,
}

impl DebrisScan {
    fn live(deps: &Deps) -> Self {
        Self {
            tmp_root: std::env::temp_dir(),
            home_dir: storage::user_home(),
            staging_parents: deps
                .projects
                .iter()
                .filter_map(|p| resolve(&p.root).parent().map(Path::to_path_buf))
                .collect(),
            now: now_ms(),
            alive: pid_alive,
            user: username(),
        }
    }

    pub fn classify_temp(&self, name: &str, age: i64) -> bool {
        if let Some(pid) = pid_temp(name) {
            return !(self.alive)(pid) && age >= DEAD_OWNER_GRACE_MS;
        }
        if legacy_temp(name) {
            return age >= DEBRIS_STALE_AFTER_MS;
        }
        if let Some((u, pid)) = zsh_runtime(name) {
            if Some(u) == self.user.as_deref() {
                return !(self.alive)(pid) && age >= DEAD_OWNER_GRACE_MS;
            }
        }
        false
    }

    /// lstat that rejects symlinks, non-file/dir entries and other users' entries: (age, is_dir).
    fn owned(&self, p: &Path) -> Option<(i64, bool)> {
        let meta = std::fs::symlink_metadata(p).ok()?;
        if meta.file_type().is_symlink() || !(meta.is_dir() || meta.is_file()) {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: getuid has no preconditions.
            if meta.uid() != unsafe { libc::getuid() } {
                return None;
            }
        }
        Some((self.now - storage::mtime_ms(&meta), meta.is_dir()))
    }

    /// `findFroggDebris`.
    pub fn find(&self) -> Vec<PathBuf> {
        let names = |d: &Path| -> Vec<String> {
            std::fs::read_dir(d)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut found = Vec::new();
        for name in names(&self.tmp_root) {
            if !name.contains("frogg-") {
                continue;
            }
            let p = self.tmp_root.join(&name);
            if let Some((age, _)) = self.owned(&p) {
                if self.classify_temp(&name, age) {
                    found.push(p);
                }
            }
        }
        for name in names(&self.home_dir) {
            let ok = name
                .strip_prefix("frogg-classify-home-")
                .is_some_and(alnum6);
            if !ok {
                continue;
            }
            let p = self.home_dir.join(&name);
            if self.owned(&p).is_some_and(|(_, dir)| dir) && only_directories(&p) {
                found.push(p);
            }
        }
        let mut parents = self.staging_parents.clone();
        parents.sort();
        parents.dedup();
        for parent in parents {
            for name in names(&parent) {
                if !name.strip_prefix(".frogg-clone-").is_some_and(alnum6) {
                    continue;
                }
                let p = parent.join(&name);
                if self
                    .owned(&p)
                    .is_some_and(|(age, dir)| dir && age >= DEBRIS_STALE_AFTER_MS)
                {
                    found.push(p);
                }
            }
        }
        found
    }
}

/// True when `dir` holds nothing but (nested) empty directories. Bounded; never follows links.
fn only_directories(dir: &Path) -> bool {
    let mut visited = 0;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(cur) = pending.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            return false;
        };
        for e in rd.flatten() {
            visited += 1;
            if visited > CLASSIFY_HOME_MAX_ENTRIES {
                return false;
            }
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                return false;
            }
            pending.push(e.path());
        }
    }
    true
}

/// `removeDebris`: (removed count, bytes freed). Never follows symlinks inside the tree.
fn remove_paths(paths: &[PathBuf]) -> (u64, u64) {
    let (mut removed, mut freed) = (0, 0);
    for p in paths {
        let size = measure_directory(p, None).bytes;
        let Ok(meta) = std::fs::symlink_metadata(p) else {
            continue;
        };
        let res = if meta.is_dir() {
            std::fs::remove_dir_all(p)
        } else {
            std::fs::remove_file(p)
        };
        if res.is_ok() {
            removed += 1;
            freed += size;
        }
    }
    (removed, freed)
}

// ---- stale worktrees ---------------------------------------------------------

#[derive(Debug, Clone)]
pub struct StaleEntry {
    pub path: PathBuf,
    pub repo_root: PathBuf,
    pub owner: &'static str,
    pub branch: Option<String>,
    pub missing: bool,
    pub merged: bool,
    pub bytes: u64,
    pub stale: bool,
}

pub(super) fn retention_days(home: &Path) -> f64 {
    std::fs::read_to_string(home.join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|c| c.pointer("/daemon/worktreeRetentionDays")?.as_f64())
        .unwrap_or(DEFAULT_RETENTION_DAYS)
}

/// Unknown state counts as dirty; untracked build output does not.
async fn is_dirty(worktree: &Path) -> bool {
    match git::run(
        &s(worktree),
        &[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=normal",
        ],
        GIT,
    )
    .await
    {
        Ok(o) => super::archive_disk::has_real_changes(&o.stdout),
        Err(_) => true,
    }
}

/// `WorktreeInventory.list`: every linked worktree of a known repository with its staleness.
/// `measure_all`: size every present tree, else only stale ones.
pub async fn inventory(deps: &Deps, measure_all: bool) -> Vec<StaleEntry> {
    let referenced = deps.referenced();
    let retention_ms = (retention_days(&deps.home) * DAY_MS as f64) as i64;
    let now = now_ms();
    let mut seen = std::collections::HashSet::new();
    let mut jobs = Vec::new();
    for repo in storage::discover_repo_roots(deps) {
        let bases = std::sync::Arc::new(default_branch_refs(&s(&repo)).await);
        for raw in list_linked(&repo).await {
            if seen.insert(raw.path.clone()) {
                jobs.push((repo.clone(), raw, bases.clone()));
            }
        }
    }
    let describe =
        |(repo, raw, bases): (PathBuf, storage::RawWorktree, std::sync::Arc<Vec<String>>)| {
            let referenced = &referenced;
            async move {
                let owner = if inside(&deps.worktrees_base, &raw.path) {
                    "frogg"
                } else {
                    "external"
                };
                let is_ref = referenced.iter().any(|c| inside(&raw.path, c));
                let mut e = StaleEntry {
                    path: raw.path.clone(),
                    repo_root: repo.clone(),
                    owner,
                    branch: raw.branch.clone(),
                    missing: false,
                    merged: false,
                    bytes: 0,
                    stale: false,
                };
                if raw.prunable || std::fs::symlink_metadata(&raw.path).is_err() {
                    e.missing = true;
                    e.stale = !raw.locked;
                    return e;
                }
                let root = s(&repo);
                let (activity, dirty, merged) = tokio::join!(
                    last_activity(&raw.path),
                    is_dirty(&raw.path),
                    find_merged_into(&root, raw.head.as_deref(), &bases),
                );
                e.merged = merged.is_some();
                let idle = now - activity;
                // A detached HEAD that is not merged holds commits no branch keeps.
                let unreachable = raw.branch.is_none() && !e.merged;
                e.stale = !raw.locked
                    && !is_ref
                    && !dirty
                    && !unreachable
                    && if e.merged {
                        idle >= MERGED_GRACE_MS
                    } else {
                        retention_ms > 0 && idle >= retention_ms
                    };
                if measure_all || e.stale {
                    e.bytes = storage::size_of(&raw.path, false).await;
                }
                e
            }
        };
    bounded(jobs.into_iter().map(describe).collect(), CONCURRENCY).await
}

fn is_protected_branch(b: &str) -> bool {
    matches!(b, "main" | "master" | "frogg-next" | "stable") || b.starts_with("release/")
}

/// Best effort: a branch checked out elsewhere, protected or not upstream is kept.
async fn delete_merged_branch(e: &StaleEntry) {
    let Some(branch) = e.branch.as_deref().filter(|b| !is_protected_branch(b)) else {
        return;
    };
    let repo = s(&e.repo_root);
    if list_linked(&e.repo_root)
        .await
        .iter()
        .any(|w| w.branch.as_deref() == Some(branch))
    {
        return;
    }
    if let Ok(o) = git::run(
        &repo,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        GIT_PROBE,
    )
    .await
    {
        if o.stdout.trim() == branch {
            return;
        }
    }
    let r = format!("refs/heads/{branch}");
    let tip = match git::run(&repo, &["rev-parse", "--verify", "--quiet", &r], GIT_PROBE).await {
        Ok(o) if o.code == 0 => o.stdout.trim().to_string(),
        _ => return,
    };
    if tip.is_empty() {
        return;
    }
    let bases = default_branch_refs(&repo).await;
    if find_merged_into(&repo, Some(&tip), &bases).await.is_none() {
        return;
    }
    if let Err(err) = git::run(&repo, &["branch", "-D", branch], git::WRITE).await {
        tracing::warn!(error = %err, branch, "Failed to delete merged branch of a reaped worktree");
    }
}

/// `removeStale(owner)`: (bytes freed, removed count).
pub async fn remove_stale(deps: &Deps, owner: &str) -> (u64, u64) {
    let (mut freed, mut count) = (0, 0);
    for e in inventory(deps, false).await {
        if !e.stale || e.owner != owner {
            continue;
        }
        // Frogg-owned removal forces past git's checks: re-verify just before deleting.
        if !e.missing {
            let referenced = deps.referenced();
            if referenced.iter().any(|c| inside(&e.path, c)) || is_dirty(&e.path).await {
                continue;
            }
        }
        let repo = s(&e.repo_root);
        let res = if e.missing {
            git::run(&repo, &["worktree", "prune"], git::WRITE)
                .await
                .map(|_| ())
        } else if e.owner == "frogg" {
            super::archive_disk::delete_worktree(Some(&repo), &s(&e.path), None, &deps.ctx, &[])
                .await
        } else {
            // No --force: git re-checks cleanliness and the lock.
            git::run(&repo, &["worktree", "remove", &s(&e.path)], git::WRITE)
                .await
                .map(|_| ())
        };
        match res {
            Ok(()) => {
                if e.merged && e.branch.is_some() {
                    delete_merged_branch(&e).await;
                }
                freed += e.bytes;
                count += 1;
            }
            Err(err) => {
                tracing::warn!(error = %err, path = %e.path.display(), "Failed to remove stale worktree")
            }
        }
    }
    (freed, count)
}

// ---- categories --------------------------------------------------------------

fn is_rotated_log(name: &str) -> bool {
    // `YYYYMMDD-HHMM-NN-daemon.log`
    let b = name.as_bytes();
    let dated = b.len() == 27
        && name.ends_with("-daemon.log")
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'-'
        && b[9..13].iter().all(u8::is_ascii_digit)
        && b[13] == b'-'
        && b[14..16].iter().all(u8::is_ascii_digit);
    dated
        || name
            .strip_prefix("daemon.log.")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
}

fn regular_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default()
}

fn rotated_logs(home: &Path) -> Vec<PathBuf> {
    [home.to_path_buf(), home.join("logs")]
        .iter()
        .flat_map(|d| regular_files(d))
        .filter(|f| is_rotated_log(&storage::basename(f)))
        .collect()
}

fn file_size(p: &Path) -> u64 {
    std::fs::symlink_metadata(p)
        .ok()
        .filter(|m| m.is_file())
        .map_or(0, |m| m.len())
}

fn category(id: &str, path: Option<&Path>, m: Measurement, reclaim: Option<u64>) -> Value {
    let cleanable = CLEANABLE.contains(&id);
    json!({ "id": id, "path": path.map(s), "exists": m.exists, "bytes": m.bytes,
            "entryCount": m.entries, "truncated": m.truncated, "cleanable": cleanable,
            "reclaimableBytes": if cleanable { json!(reclaim.unwrap_or(0)) } else { Value::Null } })
}

fn versions_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let versions = crate::daemon_update::resolve_install_dir().join("versions");
    crate::daemon_update::find_version_root(&exe, &versions)?
        .parent()
        .map(Path::to_path_buf)
}

struct Cached {
    at: Instant,
    report: Value,
}

fn cache() -> &'static Mutex<Option<Cached>> {
    static C: std::sync::OnceLock<Mutex<Option<Cached>>> = std::sync::OnceLock::new();
    C.get_or_init(Mutex::default)
}

/// One cleanup at a time; a list in flight is shared.
fn queue() -> &'static tokio::sync::Mutex<()> {
    static Q: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    Q.get_or_init(Default::default)
}

/// `OwnedStorageService.list`: `{ computedAt, categories }`, cached for five minutes. Without
/// `with_worktrees` the two worktree categories are left out, with their git and disk reads.
pub async fn list(deps: &Deps, refresh: bool, with_worktrees: bool) -> Value {
    if !refresh {
        if let Some(c) = cache().lock().unwrap().as_ref() {
            if c.at.elapsed() < LIST_TTL {
                return c.report.clone();
            }
        }
    }
    let _guard = queue().lock().await;
    let home = resolve(&s(&deps.home));
    let dir = |id: &'static str, p: PathBuf| async move {
        let m = measure(p.clone(), None).await;
        vec![category(id, Some(&p), m, None)]
    };

    let logs = async {
        let top: Vec<PathBuf> = regular_files(&home)
            .into_iter()
            .filter(|f| {
                let n = storage::basename(f);
                n == "daemon.log" || is_rotated_log(&n)
            })
            .collect();
        let logs_dir = measure(home.join("logs"), None).await;
        let rotated = rotated_logs(&home);
        vec![json!({
            "id": "logs", "path": s(&home), "exists": true,
            "bytes": logs_dir.bytes + top.iter().map(|f| file_size(f)).sum::<u64>(),
            "entryCount": top.len() as u64 + logs_dir.entries, "truncated": logs_dir.truncated,
            "cleanable": true, "reclaimableBytes": rotated.iter().map(|f| file_size(f)).sum::<u64>(),
        })]
    };

    let worktrees = async {
        if !with_worktrees {
            return vec![];
        }
        let worktrees_root = resolve(&s(&deps.worktrees_base));
        let (worktrees, mut wt) =
            tokio::join!(inventory(deps, true), measure(worktrees_root.clone(), None));
        let stale_bytes = |owner: &str| -> u64 {
            worktrees
                .iter()
                .filter(|e| e.owner == owner && e.stale)
                .map(|e| e.bytes)
                .sum()
        };
        wt.exists = wt.exists || worktrees_root.exists();
        let external: Vec<&StaleEntry> =
            worktrees.iter().filter(|e| e.owner == "external").collect();
        vec![
            category(
                "worktrees",
                Some(&worktrees_root),
                wt,
                Some(stale_bytes("frogg")),
            ),
            json!({
                "id": "agent_worktrees", "path": null, "exists": !external.is_empty(),
                "bytes": external.iter().map(|e| e.bytes).sum::<u64>(),
                "entryCount": external.len(), "truncated": false, "cleanable": true,
                "reclaimableBytes": stale_bytes("external"),
            }),
        ]
    };

    let accounts = async {
        let mut acc = Measurement::default();
        let dirs = deps.account_dirs.iter().map(|d| measure(d.clone(), None));
        for m in bounded(dirs.collect(), CONCURRENCY).await {
            acc.exists |= m.exists;
            acc.bytes += m.bytes;
            acc.entries += m.entries;
            acc.truncated |= m.truncated;
        }
        let path = (deps.account_dirs.len() == 1).then(|| deps.account_dirs[0].clone());
        vec![category("provider_accounts", path.as_deref(), acc, None)]
    };

    let tts = async {
        let p = home.join("tts-cache");
        let m = measure(p.clone(), None).await;
        vec![category("tts_cache", Some(&p), m, Some(m.bytes))]
    };

    let versions = async {
        match versions_dir() {
            Some(v) => dir("daemon_versions", v).await,
            None => vec![category(
                "daemon_versions",
                None,
                Measurement::default(),
                None,
            )],
        }
    };

    let temp = async {
        let scan = DebrisScan::live(deps);
        let mut owned: Vec<PathBuf> = std::fs::read_dir(&scan.tmp_root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                is_frogg_temp_name(&name, scan.user.as_deref()) && scan.owned(&e.path()).is_some()
            })
            .map(|e| e.path())
            .collect();
        let in_temp = owned.len();
        let removable: std::collections::HashSet<PathBuf> = scan.find().into_iter().collect();
        // Debris outside the temp folder counts as reclaimable only.
        let known: std::collections::HashSet<PathBuf> = owned.iter().cloned().collect();
        owned.extend(removable.iter().filter(|p| !known.contains(*p)).cloned());
        let sizes = owned.iter().map(|p| measure(p.clone(), Some(20_000)));
        let sizes = bounded(sizes.collect(), CONCURRENCY).await;
        let mut all = Measurement {
            exists: true,
            ..Default::default()
        };
        let mut reclaim = 0;
        for (i, (p, m)) in owned.iter().zip(sizes).enumerate() {
            if i < in_temp {
                all.bytes += m.bytes;
                all.entries += m.entries;
                all.truncated |= m.truncated;
            }
            if removable.contains(p) {
                reclaim += m.bytes;
            }
        }
        vec![category("temp", Some(&scan.tmp_root), all, Some(reclaim))]
    };

    let (
        logs,
        agents,
        projects,
        worktrees,
        accounts,
        uploads,
        staging,
        tts,
        models,
        versions,
        temp,
    ) = tokio::join!(
        logs,
        dir("agents", home.join("agents")),
        dir("projects", home.join("projects")),
        worktrees,
        accounts,
        dir("uploads", home.join("uploads")),
        dir(
            "project_import_staging",
            home.join("project-import-staging")
        ),
        tts,
        dir("models", home.join("models")),
        versions,
        temp,
    );
    let categories: Vec<Value> = [
        logs, agents, projects, worktrees, accounts, uploads, staging, tts, models, versions, temp,
    ]
    .concat();
    let report = json!({
        "computedAt": crate::push::time::format_iso_ms(now_ms()),
        "categories": categories,
    });
    if with_worktrees {
        *cache().lock().unwrap() = Some(Cached {
            at: Instant::now(),
            report: report.clone(),
        });
    }
    report
}

/// `OwnedStorageService.cleanup`: (bytes freed, removed count).
pub async fn clean(deps: &Deps, category: &str) -> anyhow::Result<(u64, u64)> {
    if !CLEANABLE.contains(&category) {
        anyhow::bail!("Storage category is not cleanable: {category}");
    }
    let _guard = queue().lock().await;
    let result = match category {
        "worktrees" => remove_stale(deps, "frogg").await,
        "agent_worktrees" => remove_stale(deps, "external").await,
        _ => {
            let home = resolve(&s(&deps.home));
            let paths = match category {
                "logs" => rotated_logs(&home),
                "tts_cache" => regular_files(&home.join("tts-cache")),
                _ => DebrisScan::live(deps).find(),
            };
            let r = tokio::task::spawn_blocking(move || remove_paths(&paths)).await?;
            (r.1, r.0)
        }
    };
    *cache().lock().unwrap() = None;
    tracing::info!(
        category,
        removed = result.1,
        bytes_freed = result.0,
        "Cleaned Frogg storage"
    );
    Ok(result)
}

// ---- alerts ------------------------------------------------------------------

fn alerts_config(home: &Path) -> Value {
    crate::daemon_config_store::get(home)["storage"]["alerts"].clone()
}

/// `evaluateStorageAlert`.
pub fn evaluate_alert(report: &Value, alerts: &Value) -> Value {
    let present: Vec<&Value> = report["categories"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["exists"] == true)
        .collect();
    let total: u64 = present.iter().filter_map(|c| c["bytes"].as_u64()).sum();
    let reclaim: u64 = present
        .iter()
        .filter(|c| c["id"].as_str().is_some_and(|id| CLEANABLE.contains(&id)))
        .filter_map(|c| c["reclaimableBytes"].as_u64())
        .sum();
    let warn = alerts["warnBytes"].as_u64().unwrap_or(20 << 30);
    let critical = alerts["criticalBytes"]
        .as_u64()
        .unwrap_or(50 << 30)
        .max(warn);
    let level = if alerts["enabled"] == false {
        "ok"
    } else if total >= critical {
        "critical"
    } else if total >= warn {
        "warn"
    } else {
        "ok"
    };
    json!({ "level": level, "totalBytes": total,
            "truncated": present.iter().any(|c| c["truncated"] == true),
            "reclaimableBytes": reclaim, "warnBytes": warn, "criticalBytes": critical,
            "computedAt": report["computedAt"] })
}

/// The last level the monitor saw; `None` until it runs (no worker only).
fn alert_level() -> &'static Mutex<Option<String>> {
    static L: std::sync::OnceLock<Mutex<Option<String>>> = std::sync::OnceLock::new();
    L.get_or_init(Mutex::default)
}

/// `StorageAlertMonitor.check`: measures and broadcasts a level change.
async fn check_alert(deps: &Deps, refresh: bool) {
    let Some(previous) = alert_level().lock().unwrap().clone() else {
        return; // the monitor is not running (a Node worker broadcasts)
    };
    let report = list(deps, refresh, true).await;
    let alert = evaluate_alert(&report, &alerts_config(&deps.home));
    let level = alert["level"].as_str().unwrap_or("ok").to_string();
    *alert_level().lock().unwrap() = Some(level.clone());
    if level != previous {
        crate::fanout::send(
            json!({ "type": "session", "message": { "type": "status", "payload": {
                "status": "storage_alert", "alert": alert, "previousLevel": previous } } })
            .to_string(),
        );
    }
}

/// Starts the hourly growing-storage check (no Node worker: this front broadcasts).
pub fn start_alert_monitor() {
    *alert_level().lock().unwrap() = Some("ok".into());
    tokio::spawn(async {
        tokio::time::sleep(ALERT_INITIAL_DELAY).await;
        loop {
            check_alert(&Deps::live(), false).await;
            tokio::time::sleep(ALERT_INTERVAL).await;
        }
    });
}

// ---- host metrics --------------------------------------------------------------

#[derive(Clone, Copy)]
struct Counters {
    at: Instant,
    idle: u64,
    total: u64,
    process_ticks: u64,
}

fn read_counters() -> Counters {
    let (mut idle, mut total, mut process_ticks) = (0, 0, 0);
    if let Ok(stat) = std::fs::read_to_string("/proc/stat") {
        if let Some(line) = stat.lines().find(|l| l.starts_with("cpu ")) {
            let v: Vec<u64> = line
                .split_whitespace()
                .skip(1)
                .filter_map(|x| x.parse().ok())
                .collect();
            // user nice system idle iowait irq (as os.cpus: user+nice+sys+idle+irq)
            if v.len() >= 6 {
                idle = v[3];
                total = v[0] + v[1] + v[2] + v[3] + v[5];
            }
        }
    }
    if let Ok(stat) = std::fs::read_to_string("/proc/self/stat") {
        if let Some(rest) = stat.rsplit(')').next() {
            let f: Vec<&str> = rest.split_whitespace().collect();
            // fields after the comm: state is f[0]; utime f[11], stime f[12]
            if f.len() > 12 {
                process_ticks =
                    f[11].parse::<u64>().unwrap_or(0) + f[12].parse::<u64>().unwrap_or(0);
            }
        }
    }
    Counters {
        at: Instant::now(),
        idle,
        total,
        process_ticks,
    }
}

fn last_counters() -> &'static Mutex<Option<Counters>> {
    static L: std::sync::OnceLock<Mutex<Option<Counters>>> = std::sync::OnceLock::new();
    L.get_or_init(Mutex::default)
}

fn meminfo() -> (u64, u64) {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kb = |key: &str| {
        text.lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
            .unwrap_or(0)
            * 1024
    };
    (kb("MemTotal:"), kb("MemFree:"))
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn started() -> Instant {
    static S: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *S.get_or_init(Instant::now)
}

/// `HostMetricsSampler.sample`: CPU figures are deltas against the previous call (or a 250ms window).
pub async fn sample_metrics(home: &Path) -> Value {
    let _ = started();
    let previous = {
        let last = *last_counters().lock().unwrap();
        match last {
            Some(c) if c.at.elapsed() >= Duration::from_millis(200) => c,
            _ => {
                let c = read_counters();
                tokio::time::sleep(Duration::from_millis(250)).await;
                c
            }
        }
    };
    let current = read_counters();
    *last_counters().lock().unwrap() = Some(current);
    let total = current.total.saturating_sub(previous.total);
    let usage = (total > 0).then(|| {
        let busy = total.saturating_sub(current.idle.saturating_sub(previous.idle));
        round1((busy as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
    });
    // SAFETY: sysconf has no preconditions.
    #[cfg(unix)]
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    #[cfg(not(unix))]
    let hz = 100.0;
    let elapsed = current.at.duration_since(previous.at).as_secs_f64();
    let process_cpu = (elapsed > 0.0).then(|| {
        let secs = current.process_ticks.saturating_sub(previous.process_ticks) as f64 / hz;
        round1(secs / elapsed * 100.0)
    });
    let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let model = cpuinfo
        .lines()
        .find(|l| l.starts_with("model name"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, m)| m.trim().to_string())
        .filter(|m| !m.is_empty());
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let load: Option<Vec<f64>> = std::fs::read_to_string("/proc/loadavg").ok().map(|t| {
        t.split_whitespace()
            .take(3)
            .map(|x| x.parse().unwrap_or(0.0))
            .collect()
    });
    let uptime = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|t| t.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0)
        .round();
    let (mem_total, mem_free) = meminfo();
    let rss = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|t| t.split_whitespace().nth(1)?.parse::<u64>().ok())
        .unwrap_or(0)
        * 4096;
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        o => o,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        a => a,
    };
    json!({
        "sampledAt": crate::push::time::format_iso_ms(now_ms()),
        "hostname": crate::hostname(),
        "platform": platform,
        "arch": arch,
        "uptimeSeconds": uptime,
        "cpu": { "cores": cores, "model": model, "usagePercent": usage,
                 "loadAverage": if cfg!(windows) { Value::Null } else { json!(load) } },
        "memory": { "totalBytes": mem_total, "freeBytes": mem_free,
                    "usedBytes": mem_total.saturating_sub(mem_free) },
        "daemon": { "pid": std::process::id(), "rssBytes": rss, "heapUsedBytes": rss,
                    "cpuPercent": process_cpu,
                    "uptimeSeconds": started().elapsed().as_secs() },
        "disk": storage::read_disk(home),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::temp_dir;

    #[test]
    fn temp_names_match_the_ts_patterns() {
        assert_eq!(pid_temp("frogg-attachments-123-abc.def"), Some(123));
        assert_eq!(pid_temp("frogg-stt-9-x"), Some(9));
        assert_eq!(pid_temp("frogg-other-9-x"), None);
        assert_eq!(pid_temp("frogg-stt-9-"), None);
        assert!(legacy_temp("frogg-pi-mcp-aB3dE9"));
        assert!(!legacy_temp("frogg-stt-aB3dE9"));
        assert!(!legacy_temp("frogg-pi-mcp-aB3dE"));
        assert!(is_frogg_temp_name("bob-frogg-zsh-42", Some("bob")));
        assert!(!is_frogg_temp_name("eve-frogg-zsh-42", Some("bob")));
        assert!(is_rotated_log("20261219-1200-01-daemon.log"));
        assert!(is_rotated_log("daemon.log.3"));
        assert!(!is_rotated_log("daemon.log"));
        assert!(!is_rotated_log("daemon.log.x"));
    }

    #[test]
    fn debris_scan_takes_only_dead_owners_and_never_symlinks() {
        let tmp = temp_dir();
        let home = temp_dir();
        let dead = tmp.join("frogg-stt-999999-a");
        let live = tmp.join(format!("frogg-stt-{}-a", std::process::id()));
        let other = tmp.join("not-frogg-stt-1-a");
        for d in [&dead, &live, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        let target = temp_dir();
        std::os::unix::fs::symlink(&target, tmp.join("frogg-stt-999998-link")).unwrap();
        std::fs::create_dir_all(home.join("frogg-classify-home-abc123/x")).unwrap();
        std::fs::create_dir_all(home.join("frogg-classify-home-def456")).unwrap();
        std::fs::write(home.join("frogg-classify-home-def456/f"), "1").unwrap();
        let scan = DebrisScan {
            tmp_root: tmp.clone(),
            home_dir: home.clone(),
            staging_parents: Vec::new(),
            // Everything is old enough.
            now: now_ms() + DAY_MS * 2,
            alive: |pid| pid == std::process::id(),
            user: Some("bob".into()),
        };
        let mut found = scan.find();
        found.sort();
        let mut want = vec![dead.clone(), home.join("frogg-classify-home-abc123")];
        want.sort();
        assert_eq!(found, want);
        let (n, _) = remove_paths(&found);
        assert_eq!(n, 2);
        assert!(live.exists() && other.exists() && target.exists());
    }

    #[test]
    fn alert_levels() {
        let report = json!({ "computedAt": "t", "categories": [
            { "id": "logs", "exists": true, "bytes": 30u64 << 30, "truncated": false,
              "reclaimableBytes": 5 },
            { "id": "agents", "exists": true, "bytes": 1, "truncated": true,
              "reclaimableBytes": null },
            { "id": "models", "exists": false, "bytes": 99u64 << 30, "truncated": false },
        ] });
        let cfg =
            json!({ "enabled": true, "warnBytes": 20u64 << 30, "criticalBytes": 10u64 << 30 });
        let a = evaluate_alert(&report, &cfg);
        assert_eq!(a["level"], "critical");
        assert_eq!(a["criticalBytes"], 20u64 << 30);
        assert_eq!(a["reclaimableBytes"], 5);
        assert_eq!(a["truncated"], true);
        let off = evaluate_alert(&report, &json!({ "enabled": false }));
        assert_eq!(off["level"], "ok");
    }

    #[tokio::test]
    async fn list_and_clean_logs_and_tts_cache() {
        let home = temp_dir();
        std::fs::write(home.join("daemon.log"), "live").unwrap();
        std::fs::write(home.join("daemon.log.1"), "old!").unwrap();
        std::fs::create_dir_all(home.join("tts-cache")).unwrap();
        std::fs::write(home.join("tts-cache/a.mp3"), "123").unwrap();
        let ctx = git::Ctx::for_home(home.clone());
        let deps = Deps {
            home: home.clone(),
            worktrees_base: ctx.worktrees_root.clone(),
            ctx: std::sync::Arc::new(ctx),
            projects: Vec::new(),
            workspaces: Vec::new(),
            agents: Vec::new(),
            live_ids: Default::default(),
            docker: false,
            account_dirs: Vec::new(),
        };
        let report = list(&deps, true, true).await;
        let cats = report["categories"].as_array().unwrap();
        assert_eq!(cats.len(), 12);
        let few = list(&deps, true, false).await;
        let ids: Vec<&Value> = few["categories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| &c["id"])
            .collect();
        assert_eq!(ids.len(), 10);
        assert!(!ids
            .iter()
            .any(|i| *i == "worktrees" || *i == "agent_worktrees"));
        let logs = &cats[0];
        assert_eq!(logs["bytes"], 8);
        assert_eq!(logs["reclaimableBytes"], 4);
        assert_eq!(cats[1]["reclaimableBytes"], Value::Null);
        assert!(clean(&deps, "agents").await.is_err());
        assert_eq!(clean(&deps, "logs").await.unwrap(), (4, 1));
        assert!(home.join("daemon.log").exists() && !home.join("daemon.log.1").exists());
        assert_eq!(clean(&deps, "tts_cache").await.unwrap(), (3, 1));

        let reply = handle(
            &json!({ "type": "daemon.storage.clean.request", "requestId": "r", "categoryId": "logs" }),
            &deps,
            false,
        )
        .await;
        assert!(reply["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("daemon management"));
        let m = handle(
            &json!({ "type": "daemon.host.get_metrics.request", "requestId": "m" }),
            &deps,
            false,
        )
        .await;
        assert!(
            m["payload"]["metrics"]["memory"]["totalBytes"]
                .as_u64()
                .unwrap()
                > 0
        );
    }
}
