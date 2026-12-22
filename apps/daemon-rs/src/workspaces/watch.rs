//! Shared filesystem watches on a checkout's worktree and git dir, the front's
//! `requestWorkingTreeWatch` / repo-metadata watch in `workspace-git-service.ts`.
//!
//! [`subscribe`] hands out one watch per worktree root, shared by every consumer
//! (the git runtime, diff subscriptions) and torn down when the last handle drops.
//! Directories are watched one by one rather than with a recursive watch, so the
//! ignored trees Node skips (`.git`, `node_modules`, anything
//! `git ls-files -o -i --directory --exclude-standard` lists) never cost an inotify
//! watch. In the git dirs, `objects/`, `logs/`, `hooks/` and `worktrees/` are pruned
//! as `getPrunedGitMetadataPaths` does. A watch that can't be set up (inotify limits,
//! too many directories) yields `None` and the caller keeps polling.

use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::watch;

/// How long events settle before consumers re-read.
pub const DEBOUNCE: Duration = Duration::from_millis(150);
/// Past this many directories the tree is polled instead.
const MAX_DIRS: usize = 20_000;
/// Always skipped, whatever .gitignore says.
const SKIP_NAMES: &[&str] = &[".git", "node_modules"];
/// `getPrunedGitMetadataPaths`, plus other worktrees' admin dirs.
const GIT_PRUNED: &[&str] = &["objects", "logs", "hooks", "worktrees", "lfs"];

/// A live watch. Clone the receiver from [`Handle::changes`]; drop the handle to
/// release the watch.
pub struct Handle {
    inner: Arc<Inner>,
}

impl Handle {
    /// Bumped (after filtering) on every relevant change.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.inner.tx.subscribe()
    }
}

struct Inner {
    tx: watch::Sender<u64>,
    _watcher: Arc<Mutex<RecommendedWatcher>>,
}

struct Tree {
    root: PathBuf,
    git_dirs: Vec<PathBuf>,
    ignored: HashSet<PathBuf>,
    watched: HashSet<PathBuf>,
}

fn registry() -> &'static Mutex<HashMap<PathBuf, Weak<Inner>>> {
    static REG: OnceLock<Mutex<HashMap<PathBuf, Weak<Inner>>>> = OnceLock::new();
    REG.get_or_init(Mutex::default)
}

#[cfg(test)]
pub fn is_live(root: &str) -> bool {
    let root = crate::realpath::canonicalize(root).unwrap();
    registry()
        .lock()
        .unwrap()
        .get(&root)
        .is_some_and(|w| w.strong_count() > 0)
}

/// Watches the worktree at `root` (its top level) and its git dirs. Blocking: call
/// from `spawn_blocking`. `None` when the watch can't be set up.
pub fn subscribe(root: &str) -> Option<Handle> {
    let root = crate::realpath::canonicalize(root).ok()?;
    let mut reg = registry().lock().unwrap();
    reg.retain(|_, w| w.strong_count() > 0);
    if let Some(inner) = reg.get(&root).and_then(Weak::upgrade) {
        return Some(Handle { inner });
    }
    let inner = open(&root)?;
    reg.insert(root, Arc::downgrade(&inner));
    Some(Handle { inner })
}

/// [`subscribe`] off the async runtime.
pub async fn subscribe_async(root: &str) -> Option<Handle> {
    let root = root.to_string();
    tokio::task::spawn_blocking(move || subscribe(&root))
        .await
        .ok()
        .flatten()
}

fn git_dirs(root: &Path) -> Vec<PathBuf> {
    let dot = root.join(".git");
    let git_dir = if dot.is_dir() {
        dot
    } else {
        let Ok(text) = std::fs::read_to_string(&dot) else {
            return Vec::new();
        };
        let Some(rel) = text.trim().strip_prefix("gitdir:") else {
            return Vec::new();
        };
        let p = Path::new(rel.trim());
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        }
    };
    let mut dirs = vec![crate::realpath::canonicalize(&git_dir).unwrap_or(git_dir.clone())];
    if let Ok(c) = std::fs::read_to_string(git_dir.join("commondir")) {
        let common = git_dir.join(c.trim());
        let common = crate::realpath::canonicalize(&common).unwrap_or(common);
        if !dirs.contains(&common) {
            dirs.push(common);
        }
    }
    dirs
}

/// `loadIgnoredDirs`: ignored directories git reports, absolute.
fn ignored_dirs(root: &Path) -> HashSet<PathBuf> {
    let args = ["ls-files", "-o", "-i", "--directory", "--exclude-standard"];
    let Ok(out) = super::git_guard::read_command(root, &args)
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return HashSet::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.strip_suffix('/'))
        .map(|rel| root.join(rel.trim_end_matches('/')))
        .collect()
}

fn is_ignored_by_git(root: &Path, dir: &Path) -> bool {
    super::git_guard::read_command(root, &["check-ignore", "-q", "--"])
        .arg(dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

impl Tree {
    fn in_git_dir(&self, path: &Path) -> Option<&Path> {
        self.git_dirs
            .iter()
            .find(|g| path.starts_with(g))
            .map(|g| g.as_path())
    }

    /// Whether `path` is noise: inside a skipped or ignored tree.
    fn ignored(&self, path: &Path) -> bool {
        if let Some(g) = self.in_git_dir(path) {
            let rel = path.strip_prefix(g).unwrap_or(path);
            let first = rel.components().next().and_then(|c| c.as_os_str().to_str());
            // Own worktree admin dir sits under the common dir's worktrees/.
            let inside_other = self
                .git_dirs
                .iter()
                .any(|o| o != g && o.starts_with(g) && path.starts_with(o));
            return !inside_other && first.is_some_and(|f| GIT_PRUNED.contains(&f));
        }
        let Ok(rel) = path.strip_prefix(&self.root) else {
            return true;
        };
        if rel.components().any(|c| {
            c.as_os_str()
                .to_str()
                .is_some_and(|s| SKIP_NAMES.contains(&s))
        }) {
            return true;
        }
        self.ignored.iter().any(|i| path.starts_with(i))
    }

    /// Directories under `dir` to watch, `dir` included.
    fn collect(&self, dir: &Path, out: &mut Vec<PathBuf>) -> bool {
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            if self.ignored(&d) || self.watched.contains(&d) {
                continue;
            }
            out.push(d.clone());
            if out.len() + self.watched.len() > MAX_DIRS {
                return false;
            }
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in entries.flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(e.path());
                }
            }
        }
        true
    }

    /// Drops the watches at and under `dir`. After a rename the system keeps them and would
    /// report under the old path.
    fn forget(&mut self, w: &mut RecommendedWatcher, dir: &Path) {
        if !self.watched.contains(dir) {
            return;
        }
        let (gone, kept) = self.watched.drain().partition(|d| d.starts_with(dir));
        self.watched = kept;
        let gone: HashSet<PathBuf> = gone;
        for d in gone {
            let _ = w.unwatch(&d);
        }
    }

    fn add(&mut self, w: &mut RecommendedWatcher, dir: &Path) -> bool {
        let mut dirs = Vec::new();
        if !self.collect(dir, &mut dirs) {
            return false;
        }
        for d in dirs {
            if w.watch(&d, RecursiveMode::NonRecursive).is_err() {
                // Vanished in between is fine; a limit is not.
                if d.exists() {
                    return false;
                }
                continue;
            }
            self.watched.insert(d);
        }
        true
    }
}

fn open(root: &Path) -> Option<Arc<Inner>> {
    let git_dirs = git_dirs(root);
    let mut tree = Tree {
        root: root.to_path_buf(),
        ignored: if git_dirs.is_empty() {
            HashSet::new()
        } else {
            ignored_dirs(root)
        },
        git_dirs,
        watched: HashSet::new(),
    };
    let (ev_tx, ev_rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher = notify::recommended_watcher(move |res| {
        let _ = ev_tx.send(res);
    })
    .ok()?;
    if !tree.add(&mut watcher, root) {
        return None;
    }
    for g in tree.git_dirs.clone() {
        if !tree.add(&mut watcher, &g) {
            return None;
        }
    }
    let (tx, _) = watch::channel(0u64);
    let watcher = Arc::new(Mutex::new(watcher));
    let inner = Arc::new(Inner {
        tx,
        _watcher: watcher.clone(),
    });
    let weak_watcher = Arc::downgrade(&watcher);
    let weak_inner = Arc::downgrade(&inner);
    drop(watcher);
    std::thread::Builder::new()
        .name("frogg-watch".into())
        .spawn(move || pump(tree, ev_rx, weak_watcher, weak_inner))
        .ok()?;
    Some(inner)
}

/// Filters raw events, follows new directories, and bumps the generation. Ends when
/// the watcher (and with it the event sender) is dropped.
fn pump(
    mut tree: Tree,
    rx: mpsc::Receiver<notify::Result<Event>>,
    watcher: Weak<Mutex<RecommendedWatcher>>,
    inner: Weak<Inner>,
) {
    while let Ok(res) = rx.recv() {
        let Some(inner) = inner.upgrade() else { return };
        let relevant = match res {
            // Overflow or a watcher error: say something changed.
            Err(_) => true,
            Ok(ev) => {
                if matches!(ev.kind, EventKind::Access(_)) {
                    false
                } else {
                    let mut any = ev.need_rescan();
                    for p in &ev.paths {
                        if tree.ignored(p) {
                            continue;
                        }
                        let renamed = match ev.kind {
                            // Told apart from its two halves only on Linux, after both.
                            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => None,
                            EventKind::Modify(ModifyKind::Name(mode)) => Some(mode),
                            _ => None,
                        };
                        if renamed.is_some() {
                            if let Some(w) = watcher.upgrade() {
                                tree.forget(&mut w.lock().unwrap(), p);
                            }
                        }
                        // A folder that is new at this path.
                        let new_dir = (matches!(ev.kind, EventKind::Create(_))
                            || renamed.is_some_and(|mode| mode != RenameMode::From))
                            && std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
                        // node_modules-like dirs created after setup are skipped too.
                        if new_dir
                            && tree.in_git_dir(p).is_none()
                            && is_ignored_by_git(&tree.root, p)
                        {
                            tree.ignored.insert(p.clone());
                            continue;
                        }
                        any = true;
                        if new_dir {
                            if let Some(w) = watcher.upgrade() {
                                let _ = tree.add(&mut w.lock().unwrap(), p);
                            }
                        }
                        if matches!(ev.kind, EventKind::Remove(_)) {
                            tree.watched.retain(|d| !d.starts_with(p));
                        }
                        if p.file_name().is_some_and(|n| n == ".gitignore") {
                            tree.ignored = ignored_dirs(&tree.root);
                        }
                    }
                    any
                }
            }
        };
        if relevant {
            inner.tx.send_modify(|g| *g = g.wrapping_add(1));
        }
    }
}

/// Waits for the next change, then lets the burst settle. `false` once the watch is gone.
pub async fn next_change(rx: &mut watch::Receiver<u64>) -> bool {
    if rx.changed().await.is_err() {
        return false;
    }
    tokio::time::sleep(DEBOUNCE).await;
    rx.borrow_and_update();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::temp_repo;
    use std::time::Instant;

    #[tokio::test]
    async fn edits_fire_ignored_trees_do_not_and_drop_tears_down() {
        let repo = temp_repo();
        std::fs::write(repo.join(".gitignore"), "build/\n").unwrap();
        std::fs::create_dir_all(repo.join("build/out")).unwrap();
        std::fs::create_dir_all(repo.join("node_modules/x")).unwrap();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        let root = repo.to_str().unwrap();
        let h = subscribe_async(root).await.unwrap();
        let h2 = subscribe_async(root).await.unwrap();
        assert!(
            Arc::ptr_eq(&h.inner, &h2.inner),
            "one shared watch per root"
        );
        let mut rx = h.changes();

        // Ignored trees and git objects are silent.
        std::fs::write(repo.join("build/out/x.o"), "x").unwrap();
        std::fs::write(repo.join("node_modules/x/i.js"), "x").unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!rx.has_changed().unwrap(), "ignored edits must not fire");

        let t = Instant::now();
        std::fs::write(repo.join("a.txt"), "root edit").unwrap();
        tokio::time::timeout(Duration::from_secs(1), next_change(&mut rx))
            .await
            .expect("root edit seen within 1s");
        std::fs::write(repo.join("src/deep/a.rs"), "fn a() {}").unwrap();
        tokio::time::timeout(Duration::from_secs(1), next_change(&mut rx))
            .await
            .expect("edit seen within 1s");
        assert!(t.elapsed() < Duration::from_secs(1));

        // New directories are followed.
        std::fs::create_dir_all(repo.join("src/new")).unwrap();
        tokio::time::timeout(Duration::from_secs(1), next_change(&mut rx))
            .await
            .unwrap();
        std::fs::write(repo.join("src/new/b.rs"), "x").unwrap();
        tokio::time::timeout(Duration::from_secs(1), next_change(&mut rx))
            .await
            .expect("edit in a new dir seen");

        drop(h);
        drop(h2);
        drop(rx);
        assert!(!is_live(root));
    }

    /// Regression (WSP-25): a renamed folder is followed to its new name, and its old name is
    /// free for another one.
    #[tokio::test]
    async fn edits_in_a_renamed_folder_fire() {
        let repo = temp_repo();
        std::fs::write(repo.join(".gitignore"), "out/\n").unwrap();
        std::fs::create_dir_all(repo.join("a/deep")).unwrap();
        let h = subscribe_async(repo.to_str().unwrap()).await.unwrap();
        let fires = |path: &'static str| {
            let (h, repo) = (&h, &repo);
            async move {
                tokio::time::sleep(Duration::from_millis(600)).await;
                let mut rx = h.changes();
                std::fs::write(repo.join(path), uuid::Uuid::new_v4().to_string()).unwrap();
                tokio::time::timeout(Duration::from_secs(3), next_change(&mut rx))
                    .await
                    .is_ok()
            }
        };
        std::fs::rename(repo.join("a"), repo.join("b")).unwrap();
        assert!(fires("b/x.txt").await);
        assert!(fires("b/deep/x.txt").await);
        std::fs::create_dir_all(repo.join("a/deep")).unwrap();
        assert!(fires("a/deep/x.txt").await);
        assert!(fires("b/deep/y.txt").await);
        // Renamed to an ignored name, and back.
        std::fs::rename(repo.join("b"), repo.join("out")).unwrap();
        assert!(!fires("out/deep/x.txt").await);
        std::fs::rename(repo.join("out"), repo.join("c")).unwrap();
        assert!(fires("c/deep/x.txt").await);
    }
}
