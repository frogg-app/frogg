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
//! a restart does not push an alert phones already had (`storage-alert.json`).

use super::git::{self, Opts};
use super::host_counters;
use super::storage::{
    self, default_branch_refs, find_merged_into, inside, last_activity, list_linked, now_ms,
    resolve, s, Deps, RawWorktree,
};
use crate::push::native::PushService;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const GIT: Opts<'static> = Opts {
    timeout: Duration::from_secs(30),
    read_only: true,
    by_user: false,
    accept: &[0],
};
const GIT_PROBE: Opts<'static> = Opts {
    timeout: Duration::from_secs(30),
    read_only: true,
    by_user: false,
    accept: &[0, 1],
};
pub(super) const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const DEFAULT_RETENTION_DAYS: f64 = 7.0;
/** Merged worktrees go sooner: their commits already live on the default branch. */
pub(super) const MERGED_GRACE_MS: i64 = DAY_MS;
const LIST_TTL: Duration = Duration::from_secs(5 * 60);
pub const MEASURE_MAX_ENTRIES: usize = 200_000;
const DEBRIS_STALE_AFTER_MS: i64 = DAY_MS;
const DEAD_OWNER_GRACE_MS: i64 = 10 * 60 * 1000;
const CLASSIFY_HOME_MAX_ENTRIES: usize = 1000;
const SWEEP_INITIAL_DELAY: Duration = Duration::from_secs(5 * 60);
const SWEEP_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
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
        Some("daemon.storage.list.request") => super::opt_is(message, "refresh", Value::is_boolean),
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
            let refresh = message.get("refresh").and_then(Value::as_bool) == Some(true);
            let report = list(deps, refresh).await;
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

/// `.frogg-clone-<unique>`, as 1.7 and as `projects.rs` name it.
fn clone_staging(name: &str) -> bool {
    let uuid = |s: &str| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit());
    name.strip_prefix(".frogg-clone-")
        .is_some_and(|unique| alnum6(unique) || uuid(unique))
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
                if !clone_staging(&name) {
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
    retention_setting(home).unwrap_or(DEFAULT_RETENTION_DAYS)
}

/// `daemon.worktreeRetentionDays`; None when it is not known what the owner set.
fn retention_setting(home: &Path) -> Option<f64> {
    let text = match std::fs::read_to_string(home.join("config.json")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(DEFAULT_RETENTION_DAYS),
        other => other.ok()?,
    };
    let config: Value = serde_json::from_str(&text).ok()?;
    match config.pointer("/daemon/worktreeRetentionDays") {
        None => Some(DEFAULT_RETENTION_DAYS),
        Some(days) => days.as_f64().filter(|d| (0.0..=3650.0).contains(d)),
    }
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
            "--ignore-submodules=none",
        ],
        GIT,
    )
    .await
    {
        Ok(o) => super::archive_disk::has_real_changes(&o.stdout),
        Err(_) => true,
    }
}

/// Commits on `head` that no remote has. Unknown counts as unpushed.
async fn has_unpushed(repo: &Path, head: Option<&str>) -> bool {
    let Some(head) = head else { return true };
    let args = ["rev-list", "--count", head, "--not", "--remotes"];
    match git::run(&s(repo), &args, GIT).await {
        Ok(o) => o.stdout.trim() != "0",
        Err(_) => true,
    }
}

/// One linked worktree's staleness. Whatever cannot be read keeps it.
async fn describe(
    deps: &Deps,
    repo: &Path,
    raw: &RawWorktree,
    siblings: &[RawWorktree],
    bases: &[String],
) -> StaleEntry {
    let retention_ms = (retention_days(&deps.home) * DAY_MS as f64) as i64;
    let owner = if inside(&deps.worktrees_base, &raw.path) {
        "frogg"
    } else {
        "external"
    };
    let mut e = StaleEntry {
        path: raw.path.clone(),
        repo_root: repo.to_path_buf(),
        owner,
        branch: raw.branch.clone(),
        missing: false,
        merged: false,
        bytes: 0,
        stale: false,
    };
    let kept = raw.locked || deps.in_use(&raw.path);
    match std::fs::symlink_metadata(&raw.path) {
        Ok(_) => {}
        Err(err) => {
            // Only a folder that is truly gone; one that cannot be looked at may hold work.
            e.missing = err.kind() == std::io::ErrorKind::NotFound;
            // The entry of a detached HEAD may be all that keeps its commits.
            e.stale = e.missing && !kept && raw.branch.is_some();
            return e;
        }
    }
    if raw.prunable {
        return e; // the folder is there, but its link to the repository is broken
    }
    // Read activity before running git status in the worktree.
    let idle = now_ms() - last_activity(&raw.path).await;
    let dirty = is_dirty(&raw.path).await;
    e.merged = find_merged_into(&s(repo), raw.head.as_deref(), bases)
        .await
        .is_some();
    // Its folder goes with everything inside, another worktree included.
    let holds_worktree = siblings
        .iter()
        .any(|w| w.path != raw.path && inside(&raw.path, &w.path) && w.path.exists());
    e.stale = !kept
        && !dirty
        && !holds_worktree
        && if e.merged {
            idle >= MERGED_GRACE_MS
        } else {
            retention_ms > 0
                && idle >= retention_ms
                // A detached HEAD that is not merged holds commits no branch keeps.
                && raw.branch.is_some()
                && !has_unpushed(repo, raw.head.as_deref()).await
        };
    e
}

/// `WorktreeInventory.list`: every linked worktree of a known repository with its staleness.
/// `measure_all`: size every present tree, else only stale ones.
pub async fn inventory(deps: &Deps, measure_all: bool) -> Vec<StaleEntry> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for repo in storage::discover_repo_roots(deps) {
        let bases = default_branch_refs(&s(&repo)).await;
        let linked = list_linked(&repo).await;
        for raw in &linked {
            if !seen.insert(raw.path.clone()) {
                continue;
            }
            let mut e = describe(deps, &repo, raw, &linked, &bases).await;
            if !e.missing && (measure_all || e.stale) {
                e.bytes = storage::size_of(&raw.path, false).await;
            }
            out.push(e);
        }
    }
    out
}

/// Looks at one entry of the inventory again, with everything read anew: an agent may have
/// started or written work since. None keeps it.
async fn still_stale(deps: &Deps, e: &StaleEntry) -> Option<StaleEntry> {
    let now = deps.fresh();
    now.ensure_known().ok()?;
    let linked = list_linked(&e.repo_root).await;
    let raw = linked.iter().find(|w| w.path == e.path)?;
    let bases = default_branch_refs(&s(&e.repo_root)).await;
    let mut entry = describe(&now, &e.repo_root, raw, &linked, &bases).await;
    entry.bytes = e.bytes;
    if !entry.stale || entry.missing != e.missing {
        return None;
    }
    // The history checks above take seconds in a large repository, so what can change by the
    // second is read last.
    let now = deps.fresh();
    let free = now.ensure_known().is_ok()
        && !now.in_use(&e.path)
        && (entry.missing || !is_dirty(&e.path).await);
    free.then_some(entry)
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

/// Whether the periodic sweep may remove anything: not when the owner turned it off, and not
/// while their setting cannot be read.
pub(super) fn sweep_enabled(home: &Path) -> bool {
    retention_setting(home).is_some_and(|days| days > 0.0)
}

/// One pass of `startStaleWorktreeSweep`: the paths removed.
async fn sweep_stale(deps: &Deps) -> Vec<PathBuf> {
    if !sweep_enabled(&deps.home) {
        return Vec::new();
    }
    let _guard = queue().lock().await;
    let mut removed = Vec::new();
    for owner in ["frogg", "external"] {
        let (bytes_freed, paths) = remove_stale_if(deps, owner, || sweep_enabled(&deps.home)).await;
        if !paths.is_empty() {
            tracing::info!(owner, bytes_freed, ?paths, "Removed stale worktrees");
        }
        removed.extend(paths);
    }
    if !removed.is_empty() {
        *cache().lock().unwrap() = None;
    }
    removed
}

/// Removes the scratch files earlier daemons left behind, once (`sweepFroggDebris`).
pub fn start_debris_sweep() {
    // Never in the temp folder or home of whoever runs the tests.
    if cfg!(test) {
        return;
    }
    tokio::task::spawn_blocking(|| sweep_debris(&DebrisScan::live(&Deps::live())));
}

fn sweep_debris(scan: &DebrisScan) {
    let found = scan.find();
    let (removed, bytes_freed) = remove_paths(&found);
    if !found.is_empty() {
        let failed = found.len() as u64 - removed;
        tracing::info!(
            removed,
            failed,
            bytes_freed,
            "removed stale Frogg scratch files"
        );
    }
}

/// Removes stale worktrees and idle build output shortly after start, then every few hours (no Node worker: with one,
/// Node does).
pub fn start_stale_sweep() {
    // Never against the home of whoever runs the tests.
    if cfg!(test) {
        return;
    }
    tokio::spawn(async {
        tokio::time::sleep(SWEEP_INITIAL_DELAY).await;
        loop {
            sweep_stale(&Deps::live()).await;
            {
                let _guard = queue().lock().await;
                super::idle_builds::sweep(&Deps::live()).await;
            }
            tokio::time::sleep(SWEEP_INTERVAL).await;
        }
    });
}

/// `removeStale(owner)`: (bytes freed, removed count).
pub async fn remove_stale(deps: &Deps, owner: &str) -> (u64, u64) {
    let (freed, removed) = remove_stale_if(deps, owner, || true).await;
    (freed, removed.len() as u64)
}

/// [`remove_stale`] for as long as `allowed` says so: (bytes freed, the paths removed).
async fn remove_stale_if(
    deps: &Deps,
    owner: &str,
    allowed: impl Fn() -> bool,
) -> (u64, Vec<PathBuf>) {
    let (mut freed, mut removed) = (0, Vec::new());
    if let Err(error) = deps.ensure_known() {
        tracing::warn!(%error, "stale worktrees stay: what is in use is unknown");
        return (freed, removed);
    }
    for e in inventory(deps, false).await {
        if !e.stale || e.owner != owner {
            continue;
        }
        // Frogg-owned removal forces past git's own checks.
        let Some(e) = still_stale(deps, &e).await else {
            continue;
        };
        if !allowed() {
            break;
        }
        let repo = s(&e.repo_root);
        let res = if !e.missing && e.owner == "frogg" {
            super::archive_disk::delete_worktree(Some(&repo), &s(&e.path), None, &deps.ctx, &[])
                .await
        } else {
            // No --force: git re-checks cleanliness and the lock. For a missing folder this
            // drops its entry only, where a prune would drop every other missing one too.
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
                removed.push(e.path);
            }
            Err(err) => {
                tracing::warn!(error = %err, path = %e.path.display(), "Failed to remove stale worktree")
            }
        }
    }
    (freed, removed)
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

/// `OwnedStorageService.list`: `{ computedAt, categories }`, cached for five minutes.
pub async fn list(deps: &Deps, refresh: bool) -> Value {
    if !refresh {
        if let Some(c) = cache().lock().unwrap().as_ref() {
            if c.at.elapsed() < LIST_TTL {
                return c.report.clone();
            }
        }
    }
    let _guard = queue().lock().await;
    let worktrees = inventory(deps, true).await;
    let stale_bytes = |owner: &str| -> u64 {
        worktrees
            .iter()
            .filter(|e| e.owner == owner && e.stale)
            .map(|e| e.bytes)
            .sum()
    };
    let worktrees_root = resolve(&s(&deps.worktrees_base));
    let mut wt = measure(worktrees_root.clone(), None).await;
    wt.exists = wt.exists || worktrees_root.exists();
    let worktrees_cat = category(
        "worktrees",
        Some(&worktrees_root),
        wt,
        Some(stale_bytes("frogg")),
    );
    let external: Vec<&StaleEntry> = worktrees.iter().filter(|e| e.owner == "external").collect();
    let agent_wt = json!({
        "id": "agent_worktrees", "path": null, "exists": !external.is_empty(),
        "bytes": external.iter().map(|e| e.bytes).sum::<u64>(), "entryCount": external.len(),
        "truncated": false, "cleanable": true, "reclaimableBytes": stale_bytes("external"),
    });

    let mut categories = areas(deps).await;
    categories.extend([worktrees_cat, agent_wt]);
    let report = json!({
        "computedAt": crate::push::time::format_iso_ms(now_ms()),
        "categories": categories,
    });
    *cache().lock().unwrap() = Some(Cached {
        at: Instant::now(),
        report: report.clone(),
    });
    report
}

/// Frogg's own areas by category, without the worktrees.
pub(super) async fn areas(deps: &Deps) -> Vec<Value> {
    let home = resolve(&s(&deps.home));

    // logs
    let top: Vec<PathBuf> = regular_files(&home)
        .into_iter()
        .filter(|f| {
            let n = storage::basename(f);
            n == "daemon.log" || is_rotated_log(&n)
        })
        .collect();
    let logs_dir = measure(home.join("logs"), None).await;
    let rotated = rotated_logs(&home);
    let logs = json!({
        "id": "logs", "path": s(&home), "exists": true,
        "bytes": logs_dir.bytes + top.iter().map(|f| file_size(f)).sum::<u64>(),
        "entryCount": top.len() as u64 + logs_dir.entries, "truncated": logs_dir.truncated,
        "cleanable": true, "reclaimableBytes": rotated.iter().map(|f| file_size(f)).sum::<u64>(),
    });

    let dir = |id: &'static str, p: PathBuf| async move {
        let m = measure(p.clone(), None).await;
        category(id, Some(&p), m, None)
    };

    // provider accounts
    let mut acc = Measurement::default();
    for d in &deps.account_dirs {
        let m = measure(d.clone(), None).await;
        acc.exists |= m.exists;
        acc.bytes += m.bytes;
        acc.entries += m.entries;
        acc.truncated |= m.truncated;
    }
    let acc_path = (deps.account_dirs.len() == 1).then(|| deps.account_dirs[0].clone());
    let accounts = category("provider_accounts", acc_path.as_deref(), acc, None);

    let tts_path = home.join("tts-cache");
    let tts_m = measure(tts_path.clone(), None).await;
    let tts = category("tts_cache", Some(&tts_path), tts_m, Some(tts_m.bytes));

    let versions = match versions_dir() {
        Some(v) => dir("daemon_versions", v).await,
        None => category("daemon_versions", None, Measurement::default(), None),
    };

    // temp
    let scan = DebrisScan::live(deps);
    let mut temp_m = Measurement {
        exists: true,
        ..Default::default()
    };
    let user = scan.user.clone();
    for e in std::fs::read_dir(&scan.tmp_root)
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = e.file_name().to_string_lossy().into_owned();
        if !is_frogg_temp_name(&name, user.as_deref()) || scan.owned(&e.path()).is_none() {
            continue;
        }
        let m = measure(e.path(), Some(20_000)).await;
        temp_m.bytes += m.bytes;
        temp_m.entries += m.entries;
        temp_m.truncated |= m.truncated;
    }
    let mut temp_reclaim = 0;
    for p in scan.find() {
        temp_reclaim += measure(p, Some(20_000)).await.bytes;
    }
    let temp = category("temp", Some(&scan.tmp_root), temp_m, Some(temp_reclaim));

    vec![
        logs,
        dir("agents", home.join("agents")).await,
        dir("projects", home.join("projects")).await,
        accounts,
        dir("uploads", home.join("uploads")).await,
        dir(
            "project_import_staging",
            home.join("project-import-staging"),
        )
        .await,
        tts,
        dir("models", home.join("models")).await,
        versions,
        temp,
    ]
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

static PUSH: std::sync::OnceLock<Arc<PushService>> = std::sync::OnceLock::new();

/// The level phones were last told about, kept across restarts.
#[derive(serde::Serialize, serde::Deserialize)]
struct PushedLevel {
    level: String,
}

const PUSHED_FILE: &str = "storage-alert.json";

/// `isAtOrAbove`'s order.
fn rank(level: &str) -> u8 {
    match level {
        "critical" => 2,
        "warn" => 1,
        _ => 0,
    }
}

/// Whether a level change is worth a push: it rises, over what phones already heard before a
/// restart too, and reaches the level the owner asked to hear about.
fn alert_pushes(level: &str, previous: &str, told: &str, notify_at: &str) -> bool {
    rank(level) > rank(previous).max(rank(told)) && rank(level) >= rank(notify_at)
}

/// `formatStorageAlertNotification`.
fn alert_notification(alert: &Value, host: &str) -> (String, String) {
    let gib = |k: &str| {
        let bytes = alert[k].as_u64().unwrap_or(0);
        format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
    };
    let what = if alert["level"] == "critical" {
        "very large"
    } else {
        "growing"
    };
    let body = if alert["reclaimableBytes"].as_u64().unwrap_or(0) > 0 {
        format!(
            "{} in use, {} of it reclaimable by clearing stale worktrees and agent storage.",
            gib("totalBytes"),
            gib("reclaimableBytes")
        )
    } else {
        format!("{} in use.", gib("totalBytes"))
    };
    (format!("Storage is {what} on {host}"), body)
}

/// Tells phones about a risen level (`broadcastStorageAlert`).
fn push_alert(home: &Path, alert: &Value, previous: &str) {
    let level = alert["level"].as_str().unwrap_or("ok");
    let file = home.join(PUSHED_FILE);
    let told = std::fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice::<PushedLevel>(&b).ok())
        .map_or_else(String::new, |p| p.level);
    let config = alerts_config(home);
    let notify_at = config["notifyAt"].as_str().unwrap_or("warn");
    if alert_pushes(level, previous, &told, notify_at) {
        if let Some(push) = PUSH.get() {
            let (title, body) = alert_notification(alert, &crate::hostname());
            push.push_kind("storage_alert", &title, &body);
        }
    } else if rank(level) >= rank(&told) {
        return; // nothing new was said, and the level did not fall
    }
    let saved = json!(PushedLevel {
        level: level.to_string(),
    });
    if let Err(e) = std::fs::write(&file, saved.to_string()) {
        tracing::warn!(error = %e, "could not save the pushed storage level");
    }
}

/// `StorageAlertMonitor.check`: measures and broadcasts a level change.
async fn check_alert(deps: &Deps, refresh: bool) {
    let Some(previous) = alert_level().lock().unwrap().clone() else {
        return; // the monitor is not running (a Node worker broadcasts)
    };
    let report = list(deps, refresh).await;
    let alert = evaluate_alert(&report, &alerts_config(&deps.home));
    let level = alert["level"].as_str().unwrap_or("ok").to_string();
    *alert_level().lock().unwrap() = Some(level.clone());
    push_alert(&deps.home, &alert, &previous);
    if level != previous {
        crate::fanout::send(
            json!({ "type": "session", "message": { "type": "status", "payload": {
                "status": "storage_alert", "alert": alert, "previousLevel": previous } } })
            .to_string(),
        );
    }
}

/// Starts the hourly growing-storage check (no Node worker: this front broadcasts).
pub fn start_alert_monitor(push: Option<Arc<PushService>>) {
    if let Some(push) = push {
        let _ = PUSH.set(push);
    }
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
    cpu: host_counters::CpuTimes,
    process_secs: f64,
}

fn read_counters() -> Counters {
    Counters {
        at: Instant::now(),
        cpu: host_counters::cpu_times(),
        process_secs: host_counters::process_cpu_secs(),
    }
}

fn last_counters() -> &'static Mutex<Option<Counters>> {
    static L: std::sync::OnceLock<Mutex<Option<Counters>>> = std::sync::OnceLock::new();
    L.get_or_init(Mutex::default)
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
    let total = current.cpu.total.saturating_sub(previous.cpu.total);
    let usage = (total > 0).then(|| {
        let busy = total.saturating_sub(current.cpu.idle.saturating_sub(previous.cpu.idle));
        round1((busy as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
    });
    let elapsed = current.at.duration_since(previous.at).as_secs_f64();
    let process_cpu = (elapsed > 0.0).then(|| {
        let secs = (current.process_secs - previous.process_secs).max(0.0);
        round1(secs / elapsed * 100.0)
    });
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (mem_total, mem_free) = host_counters::memory();
    let rss = host_counters::rss();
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
        "uptimeSeconds": host_counters::uptime_secs().round(),
        "cpu": { "cores": cores, "model": host_counters::cpu_model(), "usagePercent": usage,
                 "loadAverage": host_counters::load_average() },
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
    use crate::workspaces::testutil::{sh, sh_out, temp_dir, temp_repo};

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
        // Interrupted clones, 1.7's and this daemon's, beside folders of the user.
        let parent = temp_dir();
        let uuid = uuid::Uuid::new_v4().simple();
        let clones = [
            parent.join(".frogg-clone-aB3dE9"),
            parent.join(format!(".frogg-clone-{uuid}")),
        ];
        let kept = [parent.join(".frogg-clone-mine"), parent.join("app")];
        for d in clones.iter().chain(&kept) {
            std::fs::create_dir_all(d.join("sub")).unwrap();
        }
        let target = temp_dir();
        std::os::unix::fs::symlink(&target, tmp.join("frogg-stt-999998-link")).unwrap();
        std::fs::create_dir_all(home.join("frogg-classify-home-abc123/x")).unwrap();
        std::fs::create_dir_all(home.join("frogg-classify-home-def456")).unwrap();
        std::fs::write(home.join("frogg-classify-home-def456/f"), "1").unwrap();
        let scan = DebrisScan {
            tmp_root: tmp.clone(),
            home_dir: home.clone(),
            staging_parents: vec![parent.clone()],
            // Everything is old enough.
            now: now_ms() + DAY_MS * 2,
            alive: |pid| pid == std::process::id(),
            user: Some("bob".into()),
        };
        let mut found = scan.find();
        found.sort();
        let mut want = vec![dead.clone(), home.join("frogg-classify-home-abc123")];
        want.extend(clones);
        want.sort();
        assert_eq!(found, want);
        // Nothing goes while it may still be in use.
        let young = DebrisScan {
            now: now_ms(),
            ..scan
        };
        assert_eq!(young.find(), [home.join("frogg-classify-home-abc123")]);
        let scan = DebrisScan {
            now: now_ms() + DAY_MS * 2,
            ..young
        };
        sweep_debris(&scan);
        assert!(found.iter().all(|p| !p.exists()));
        assert!(kept.iter().all(|p| p.join("sub").exists()));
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

    #[test]
    fn a_risen_level_is_pushed_once() {
        // Rising, and high enough for the owner's setting.
        assert!(alert_pushes("warn", "ok", "", "warn"));
        assert!(alert_pushes("critical", "warn", "warn", "critical"));
        assert!(!alert_pushes("warn", "ok", "", "critical"));
        // Falling.
        assert!(!alert_pushes("warn", "critical", "critical", "warn"));
        // After a restart the monitor starts at ok again: phones know already.
        assert!(!alert_pushes("warn", "ok", "warn", "warn"));
        assert!(alert_pushes("critical", "ok", "warn", "warn"));

        let home = temp_dir();
        let told = || std::fs::read_to_string(home.join(PUSHED_FILE)).unwrap_or_default();
        let at = |level: &str| json!({ "level": level });
        push_alert(&home, &at("warn"), "ok");
        assert_eq!(told(), r#"{"level":"warn"}"#);
        push_alert(&home, &at("ok"), "warn");
        assert_eq!(told(), r#"{"level":"ok"}"#, "the next rise is news again");

        let alert = json!({ "level": "critical", "totalBytes": 55u64 << 30,
            "reclaimableBytes": 3u64 << 29 });
        let (title, body) = alert_notification(&alert, "box");
        assert_eq!(title, "Storage is very large on box");
        assert!(body.starts_with("55.0 GiB in use, 1.5 GiB of it reclaimable"));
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
            busy: Vec::new(),
            working: Vec::new(),
            terminals: Vec::new(),
            unknown: None,
            reload: None,
        };
        let report = list(&deps, true).await;
        let cats = report["categories"].as_array().unwrap();
        assert_eq!(cats.len(), 12);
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

    /// A pushed repository with one Frogg worktree on branch `feat`, a commit ahead of main,
    /// pushed, untouched for a month. Everything is in temp folders.
    struct Old {
        home: PathBuf,
        repo: PathBuf,
        wt: PathBuf,
        deps: Deps,
    }

    fn age(wt: &Path) {
        let old = std::time::SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
        let git_dir = storage::read_git_dir(wt).unwrap();
        for p in [
            wt.to_path_buf(),
            git_dir.join("HEAD"),
            git_dir.join("index"),
        ] {
            std::fs::File::open(p).unwrap().set_modified(old).unwrap();
        }
    }

    fn old_commit(wt: &Path, file: &str) {
        std::fs::write(wt.join(file), file).unwrap();
        sh(wt, &["add", "."]);
        let out = std::process::Command::new("git")
            .args(["commit", "-qm", file, "--date=2020-01-01T00:00:00Z"])
            .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
            .current_dir(wt)
            .status();
        assert!(out.unwrap().success());
    }

    fn old_worktree() -> Old {
        let home = temp_dir().canonicalize().unwrap();
        let repo = temp_repo().canonicalize().unwrap();
        let top = repo.parent().unwrap();
        sh(top, &["init", "-q", "--bare", "origin.git"]);
        let origin = s(&top.join("origin.git"));
        sh(&repo, &["remote", "add", "origin", &origin]);
        sh(&repo, &["push", "-q", "origin", "main"]);
        let wt = home.join("worktrees/abcd1234/feat");
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        sh(&repo, &["worktree", "add", "-q", "-b", "feat", &s(&wt)]);
        old_commit(&wt, "b.txt");
        sh(&wt, &["push", "-q", "origin", "feat"]);
        age(&wt);
        let ctx = git::Ctx::for_home(home.clone());
        let deps = Deps {
            home: home.clone(),
            worktrees_base: ctx.worktrees_root.clone(),
            ctx: std::sync::Arc::new(ctx),
            projects: vec![storage::Project {
                project_id: "p".into(),
                root: s(&repo),
                name: "p".into(),
                archived: false,
            }],
            workspaces: Vec::new(),
            agents: Vec::new(),
            live_ids: Default::default(),
            docker: false,
            account_dirs: Vec::new(),
            busy: Vec::new(),
            working: Vec::new(),
            terminals: Vec::new(),
            unknown: None,
            reload: None,
        };
        Old {
            home,
            repo,
            wt,
            deps,
        }
    }

    fn workspace(cwd: &Path, open: bool, pinned: bool) -> storage::Workspace {
        storage::Workspace {
            workspace_id: "w".into(),
            cwd: s(cwd),
            worktree_root: None,
            title: None,
            display_name: "w".into(),
            base_branch: None,
            main_repo_root: None,
            open,
            pinned,
        }
    }

    #[tokio::test]
    async fn an_idle_pushed_worktree_goes_and_its_branch_stays() {
        let mut o = old_worktree();
        // An archived workspace alone does not keep it.
        o.deps.workspaces.push(workspace(&o.wt, false, false));
        assert_eq!(remove_stale(&o.deps, "external").await.1, 0);
        assert!(o.wt.exists());
        assert_eq!(remove_stale(&o.deps, "frogg").await.1, 1);
        assert!(!o.wt.exists());
        sh(&o.repo, &["rev-parse", "--verify", "refs/heads/feat"]);
    }

    #[tokio::test]
    async fn external_worktrees_of_an_archived_project_are_listed_and_cleaned() {
        let mut o = old_worktree();
        let outside = o.home.join("outside");
        sh(&o.repo, &["worktree", "move", &s(&o.wt), &s(&outside)]);
        age(&outside);
        o.deps.projects[0].archived = true;
        let found = inventory(&o.deps, true).await;
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].owner, found[0].stale), ("external", true));
        assert_eq!(remove_stale(&o.deps, "external").await.1, 1);
        assert!(!outside.exists());
    }

    #[tokio::test]
    async fn a_worktree_in_the_old_layout_is_cleaned_like_any_other() {
        let o = old_worktree();
        let flat = o.home.join("worktrees/feat");
        sh(&o.repo, &["worktree", "move", &s(&o.wt), &s(&flat)]);
        std::fs::write(flat.join("new.txt"), "x").unwrap();
        age(&flat);
        assert_eq!(remove_stale(&o.deps, "frogg").await.1, 0, "it holds work");
        std::fs::remove_file(flat.join("new.txt")).unwrap();
        age(&flat);
        assert_eq!(remove_stale(&o.deps, "frogg").await.1, 1);
        assert!(!flat.exists());
    }

    #[tokio::test]
    async fn worktrees_with_work_or_a_user_are_kept() {
        type Change = fn(&mut Old);
        let cases: &[(&str, Change)] = &[
            ("untracked file", |o| {
                std::fs::write(o.wt.join("new.txt"), "x").unwrap();
                age(&o.wt);
            }),
            ("uncommitted change", |o| {
                std::fs::write(o.wt.join("a.txt"), "changed").unwrap();
                age(&o.wt);
            }),
            ("unpushed commit", |o| {
                old_commit(&o.wt, "c.txt");
                age(&o.wt);
            }),
            ("detached unmerged head", |o| {
                sh(&o.wt, &["checkout", "-q", "--detach"]);
                age(&o.wt);
            }),
            ("locked", |o| sh(&o.repo, &["worktree", "lock", &s(&o.wt)])),
            ("recent", |o| {
                std::fs::File::open(&o.wt)
                    .unwrap()
                    .set_modified(std::time::SystemTime::now())
                    .unwrap();
            }),
            ("open workspace", |o| {
                o.deps
                    .workspaces
                    .push(workspace(&o.wt.join("sub"), true, false))
            }),
            ("pinned archived workspace", |o| {
                o.deps.workspaces.push(workspace(&o.wt, false, true))
            }),
            ("agent or setup", |o| o.deps.busy.push(o.wt.join("sub"))),
            ("terminal", |o| o.deps.terminals.push(o.wt.clone())),
            ("agent through a link", |o| {
                let link = o.home.join("link");
                std::os::unix::fs::symlink(&o.wt, &link).unwrap();
                o.deps.busy.push(link);
            }),
            ("project root", |o| o.deps.projects[0].root = s(&o.wt)),
            ("archived project root", |o| {
                o.deps.projects.push(storage::Project {
                    project_id: "archived".into(),
                    root: s(&o.wt),
                    name: "archived".into(),
                    archived: true,
                })
            }),
            ("another worktree inside", |o| {
                std::fs::write(o.repo.join(".git/info/exclude"), "inner\n").unwrap();
                let inner = s(&o.wt.join("inner"));
                sh(&o.repo, &["worktree", "add", "-q", "-b", "inner", &inner]);
                age(&o.wt);
            }),
            ("unknown agents", |o| o.deps.unknown = Some("x".into())),
            ("unreadable status", |o| {
                let index = storage::read_git_dir(&o.wt).unwrap().join("index");
                std::fs::write(index, "broken").unwrap();
                age(&o.wt);
            }),
            ("unreadable registry", |o| {
                let file = crate::store::Layout::new(&o.home).workspaces_file();
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, "{").unwrap();
            }),
            ("retention off", |o| {
                std::fs::write(
                    o.home.join("config.json"),
                    r#"{"daemon":{"worktreeRetentionDays":0}}"#,
                )
                .unwrap();
            }),
        ];
        for (name, change) in cases {
            let mut o = old_worktree();
            change(&mut o);
            assert_eq!(remove_stale(&o.deps, "frogg").await.1, 0, "{name}");
            assert!(o.wt.join("b.txt").exists(), "{name}");
        }
    }

    #[tokio::test]
    async fn an_agent_started_during_the_clean_keeps_its_worktree() {
        let mut o = old_worktree();
        // Free when the clean began and at the first look; the agent is there at the last one.
        let (calls, base, wt) = (
            std::sync::atomic::AtomicUsize::new(0),
            o.deps.clone(),
            o.wt.clone(),
        );
        o.deps.reload = Some(std::sync::Arc::new(move || {
            let mut now = base.clone();
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
                now.busy.push(wt.clone());
            }
            now
        }));
        assert_eq!(remove_stale(&o.deps, "frogg").await.1, 0);
        assert!(o.wt.exists());
    }

    #[tokio::test]
    async fn a_missing_worktree_loses_only_its_own_entry() {
        let mut o = old_worktree();
        let other = o.home.join("worktrees/abcd1234/other");
        sh(
            &o.repo,
            &["worktree", "add", "-q", "-b", "other", &s(&other)],
        );
        for wt in [&o.wt, &other] {
            std::fs::remove_dir_all(wt).unwrap();
        }
        o.deps.workspaces.push(workspace(&other, true, false));
        assert_eq!(remove_stale(&o.deps, "frogg").await.1, 1);
        let left = list_linked(&o.repo).await;
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].path, other);
    }

    #[tokio::test]
    async fn the_sweep_follows_the_retention_setting() {
        let mut o = old_worktree();
        let outside = o.repo.parent().unwrap().join("outside");
        sh(
            &o.repo,
            &["worktree", "add", "-q", "-b", "outside", &s(&outside)],
        );
        old_commit(&outside, "o.txt");
        sh(&outside, &["push", "-q", "origin", "outside"]);
        age(&outside);
        let config = o.home.join("config.json");
        // Off, unreadable or senseless: nothing goes. Neither does what is younger than the setting.
        for text in [
            r#"{"daemon":{"worktreeRetentionDays":0}}"#,
            "{",
            r#"{"daemon":{"worktreeRetentionDays":"7"}}"#,
            r#"{"daemon":{"worktreeRetentionDays":-1}}"#,
            r#"{"daemon":{"worktreeRetentionDays":60}}"#,
        ] {
            std::fs::write(&config, text).unwrap();
            assert!(sweep_stale(&o.deps).await.is_empty(), "{text}");
        }
        // The default applies when nothing is set, to worktrees of every origin but those in use.
        std::fs::write(&config, "{}").unwrap();
        o.deps.workspaces.push(workspace(&o.wt, true, false));
        assert_eq!(sweep_stale(&o.deps).await, [outside.clone()]);
        assert!(o.wt.exists() && !outside.exists());
        o.deps.workspaces.clear();
        assert_eq!(sweep_stale(&o.deps).await, [o.wt.clone()]);
        assert!(!o.wt.exists() && o.repo.join("a.txt").exists());
    }

    #[tokio::test]
    async fn a_merged_worktree_goes_after_a_day_with_its_branch() {
        let o = old_worktree();
        sh(&o.repo, &["merge", "-q", "feat"]);
        let hours = |h: u64| {
            let at = std::time::SystemTime::now() - Duration::from_secs(h * 3600);
            std::fs::File::open(&o.wt)
                .unwrap()
                .set_modified(at)
                .unwrap();
        };
        hours(23);
        assert!(sweep_stale(&o.deps).await.is_empty());
        hours(25);
        assert_eq!(sweep_stale(&o.deps).await, [o.wt.clone()]);
        assert_eq!(sh_out(&o.repo, &["branch", "--list", "feat"]), "");
    }
}
