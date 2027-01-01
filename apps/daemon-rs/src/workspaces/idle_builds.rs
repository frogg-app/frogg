//! Removes Cargo's `target` folders from Frogg's own worktrees once nothing has built or worked
//! there for a while. The stale-worktree sweep (`owned_storage.rs`) keeps a worktree with an open
//! workspace whatever its size; its build output is rebuilt by the next `cargo build`.
//!
//! Only a real, git-ignored folder that Cargo tagged as its cache, beside a `Cargo.toml`, goes,
//! and only while no agent works in the worktree, no terminal or setup is open in it, no program
//! runs from the folder and no build holds its lock. Whatever cannot be read keeps it.

use super::owned_storage::{self, DAY_MS};
use super::storage::{self, inside, last_activity, list_linked, now_ms, resolve, Deps};
use serde_json::Value;
use std::path::{Path, PathBuf};

const DEFAULT_IDLE_DAYS: f64 = 2.0;
/// The longest wait while the disk is low on space.
const LOW_SPACE_IDLE_DAYS: f64 = 0.5;
/// `target/<triple>/<profile>/incremental/<crate>`: a build changes something this near the top.
const ACTIVITY_DEPTH: usize = 4;
const CACHE_TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// `daemon.buildOutputRetentionDays`; None when it is off or not known. Turning the worktree
/// sweep off (`worktreeRetentionDays: 0`) turns this off too.
fn idle_days(home: &Path) -> Option<f64> {
    if !owned_storage::sweep_enabled(home) {
        return None;
    }
    let config: Value = match std::fs::read_to_string(home.join("config.json")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(DEFAULT_IDLE_DAYS),
        other => serde_json::from_str(&other.ok()?).ok()?,
    };
    match config.pointer("/daemon/buildOutputRetentionDays") {
        None => Some(DEFAULT_IDLE_DAYS),
        Some(days) => days.as_f64().filter(|d| *d > 0.0 && *d <= 3650.0),
    }
}

fn is_low(disk: &Value) -> bool {
    match (disk["freeBytes"].as_u64(), disk["totalBytes"].as_u64()) {
        (Some(free), Some(total)) => free < storage::low_space_threshold(total),
        _ => false,
    }
}

/// How long `worktree` must be idle, in ms.
fn required_idle(home: &Path, worktree: &Path) -> Option<i64> {
    let days = idle_days(home)?;
    let low = storage::read_disk(worktree).is_some_and(|d| is_low(&d));
    let days = if low {
        days.min(LOW_SPACE_IDLE_DAYS)
    } else {
        days
    };
    Some((days * DAY_MS as f64) as i64)
}

/// A folder Cargo made: not a link, tagged by it, beside a manifest.
fn is_cargo_target(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir())
        && dir.parent().is_some_and(|p| p.join("Cargo.toml").is_file())
        && std::fs::read_to_string(dir.join("CACHEDIR.TAG"))
            .is_ok_and(|t| t.starts_with(CACHE_TAG) && t.contains("cargo"))
}

fn cargo_targets(worktree: &Path) -> Vec<PathBuf> {
    super::archive_disk::find_build_output_dirs(worktree)
        .into_iter()
        .filter(|d| d.file_name().is_some_and(|n| n == "target") && is_cargo_target(d))
        .collect()
}

/// The newest change near the top of `dir`; None when part of it cannot be read.
fn newest_change(dir: &Path, depth: usize) -> Option<i64> {
    let mut newest = storage::mtime_ms(&std::fs::symlink_metadata(dir).ok()?);
    if depth == 0 {
        return Some(newest);
    }
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let meta = entry.metadata().ok()?;
        newest = newest.max(if meta.is_dir() {
            newest_change(&entry.path(), depth - 1)?
        } else {
            storage::mtime_ms(&meta)
        });
    }
    Some(newest)
}

/// Whether a program started from `dir` still runs. Only Linux can tell.
fn runs_from(dir: &Path) -> bool {
    if std::env::current_exe().is_ok_and(|exe| inside(dir, &exe)) {
        return true;
    }
    #[cfg(target_os = "linux")]
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        if std::fs::read_link(entry.path().join("exe")).is_ok_and(|exe| inside(dir, &exe)) {
            return true;
        }
    }
    false
}

/// Takes the locks a build holds (`target/[<triple>/]<profile>/.cargo-lock`), so one that starts
/// meanwhile waits. None when a build has one, or that cannot be told.
#[cfg(unix)]
pub(super) fn lock_builds(target: &Path) -> Option<Vec<std::fs::File>> {
    use std::os::fd::AsRawFd;
    fn walk(dir: &Path, depth: usize, held: &mut Vec<std::fs::File>) -> Option<()> {
        for entry in std::fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry.file_type().ok()?;
            if kind.is_dir() && depth > 0 {
                walk(&entry.path(), depth - 1, held)?;
            } else if kind.is_file() && name.starts_with(".cargo") && name.ends_with("lock") {
                let file = std::fs::File::open(entry.path()).ok()?;
                // SAFETY: `file` is an open descriptor for the length of the call.
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                    return None;
                }
                held.push(file);
            }
        }
        Some(())
    }
    let mut held = Vec::new();
    walk(target, 2, &mut held)?;
    Some(held)
}

/// Windows refuses to delete what a build has open.
#[cfg(not(unix))]
pub(super) fn lock_builds(_target: &Path) -> Option<Vec<std::fs::File>> {
    Some(Vec::new())
}

/// Whether an agent works in `worktree`, or a terminal or a setup is open in it.
fn busy(deps: &Deps, worktree: &Path) -> bool {
    let real = crate::realpath::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    storage::with_real_paths([deps.working.clone(), deps.terminals.clone()].concat())
        .iter()
        .any(|c| inside(worktree, c) || inside(&real, c))
}

/// When something last happened in `worktree`: git, its files' top, or a chat.
async fn worktree_activity(deps: &Deps, worktree: &Path) -> i64 {
    let chats = deps
        .agents
        .iter()
        .filter(|a| inside(worktree, &resolve(&a.cwd)))
        .filter_map(|a| a.last_activity_at)
        .max()
        .unwrap_or(0);
    last_activity(worktree).await.max(chats)
}

/// Removes `target` if nothing uses it at this moment.
fn remove_idle(target: &Path, wait: i64) -> std::io::Result<bool> {
    let idle = |t: &Path| newest_change(t, ACTIVITY_DEPTH).is_some_and(|at| now_ms() - at >= wait);
    if !is_cargo_target(target) || !idle(target) || runs_from(target) {
        return Ok(false);
    }
    let Some(_locks) = lock_builds(target) else {
        return Ok(false);
    };
    std::fs::remove_dir_all(target)?;
    Ok(true)
}

/// One pass: the folders removed.
pub(super) async fn sweep(deps: &Deps) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    if idle_days(&deps.home).is_none() || deps.ensure_known().is_err() {
        return removed;
    }
    for repo in storage::discover_repo_roots(deps) {
        let linked = list_linked(&repo).await;
        for raw in &linked {
            let tree = &raw.path;
            if raw.locked || !inside(&deps.worktrees_base, tree) || !tree.is_dir() {
                continue;
            }
            let Some(wait) = required_idle(&deps.home, tree) else {
                continue;
            };
            if busy(deps, tree) || now_ms() - worktree_activity(deps, tree).await < wait {
                continue;
            }
            let root = tree.clone();
            let mut found = tokio::task::spawn_blocking(move || cargo_targets(&root))
                .await
                .unwrap_or_default();
            // A worktree inside this one answers for its own.
            found.retain(|t| {
                !linked
                    .iter()
                    .any(|w| w.path != *tree && inside(tree, &w.path) && inside(&w.path, t))
            });
            let ignored = storage::git_ignored(tree, &found).await;
            for target in found.into_iter().filter(|t| ignored.contains(t)) {
                let bytes = storage::size_of(&target, true).await;
                // Sizing takes a while, so what can change by the second is read last.
                let now = deps.fresh();
                if now.ensure_known().is_err()
                    || idle_days(&now.home).is_none()
                    || busy(&now, tree)
                    || now_ms() - worktree_activity(&now, tree).await < wait
                {
                    break;
                }
                let path = target.clone();
                let result = tokio::task::spawn_blocking(move || remove_idle(&path, wait)).await;
                storage::forget_size(&target);
                match result {
                    Ok(Ok(true)) => {
                        tracing::info!(path = %target.display(), bytes_freed = bytes,
                            "Removed idle build output");
                        removed.push(target);
                    }
                    Ok(Ok(false)) => {}
                    Ok(Err(error)) => tracing::warn!(%error, path = %target.display(),
                        "Failed to remove idle build output"),
                    Err(error) => tracing::warn!(%error, "build output removal stopped"),
                }
            }
        }
    }
    removed
}

#[cfg(all(test, unix))]
#[path = "idle_builds_tests.rs"]
mod tests;
