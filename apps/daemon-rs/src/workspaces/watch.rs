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
//!
//! On Linux every checkout shares one inotify instance and one thread ([`backend`]).
//! `notify`'s inotify backend is not used there: it subscribes to `IN_OPEN`, so every
//! file an agent's grep, compiler or `git status` opens woke the daemon, and it needs
//! an instance and two threads per checkout, which runs into
//! `fs.inotify.max_user_instances` (128 by default) on a busy host.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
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
    /// Releases the OS watches when the last handle drops.
    _guard: backend::Guard,
}

struct Tree {
    root: PathBuf,
    git_dirs: Vec<PathBuf>,
    ignored: HashSet<PathBuf>,
    watched: HashSet<PathBuf>,
}

/// Adds one non-recursive directory watch. `false` when the OS refused it.
trait DirWatcher {
    fn watch(&mut self, dir: &Path) -> bool;
    fn unwatch(&mut self, dir: &Path);
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Create,
    Remove,
    /// Renamed away from this path.
    MovedFrom,
    /// Renamed, and maybe to this path.
    Renamed,
    Other,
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
    fn forget(&mut self, w: &mut dyn DirWatcher, dir: &Path) {
        if !self.watched.contains(dir) {
            return;
        }
        let (gone, kept) = self.watched.drain().partition(|d| d.starts_with(dir));
        self.watched = kept;
        let gone: HashSet<PathBuf> = gone;
        for d in gone {
            w.unwatch(&d);
        }
    }

    fn add(&mut self, w: &mut dyn DirWatcher, dir: &Path) -> bool {
        let mut dirs = Vec::new();
        if !self.collect(dir, &mut dirs) {
            return false;
        }
        for d in dirs {
            if !w.watch(&d) {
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

    /// Watches every directory that should be and is not. After the system dropped events,
    /// folders made meanwhile are otherwise never followed.
    fn rescan(&mut self, w: &mut dyn DirWatcher) {
        let mut stack = vec![self.root.clone()];
        stack.extend(self.git_dirs.iter().cloned());
        let mut seen = 0usize;
        while let Some(d) = stack.pop() {
            seen += 1;
            if self.ignored(&d) || seen > MAX_DIRS {
                continue;
            }
            if !self.watched.contains(&d) && w.watch(&d) {
                self.watched.insert(d.clone());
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
    }

    /// Whether `path` is another branch's ref. Every worktree of a repository shares
    /// `refs/heads`, so without this one agent's commit re-read all of them.
    fn other_branch(&self, path: &Path) -> bool {
        let Some(rel) = self
            .in_git_dir(path)
            .and_then(|g| path.strip_prefix(g).ok())
            .filter(|rel| rel.starts_with("refs/heads"))
        else {
            return false;
        };
        let head = self
            .git_dirs
            .first()
            .and_then(|g| std::fs::read_to_string(g.join("HEAD")).ok())
            .unwrap_or_default();
        let Some(own) = head.trim().strip_prefix("ref:").map(str::trim) else {
            // Detached: no branch ref is this checkout's.
            return true;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        rel != own && rel.strip_suffix(".lock") != Some(own)
    }

    /// Folds one raw change into the tree (following new directories) and says
    /// whether consumers should re-read.
    fn apply(&mut self, w: &mut dyn DirWatcher, p: &Path, kind: Kind) -> bool {
        if self.ignored(p) {
            return false;
        }
        if matches!(kind, Kind::MovedFrom | Kind::Renamed) {
            self.forget(w, p);
        }
        // A folder that is new at this path.
        let new_dir = matches!(kind, Kind::Create | Kind::Renamed)
            && std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
        // node_modules-like dirs created after setup are skipped too.
        if new_dir && self.in_git_dir(p).is_none() && is_ignored_by_git(&self.root, p) {
            self.ignored.insert(p.to_path_buf());
            return false;
        }
        if new_dir {
            let _ = self.add(w, p);
        }
        if kind == Kind::Remove {
            // Not just forgotten here: the system can keep a deleted folder's watch alive
            // (a shell still sits in it), and a folder made anew at this path must get its own.
            self.forget(w, p);
        }
        if p.file_name().is_some_and(|n| n == ".gitignore") {
            self.ignored = ignored_dirs(&self.root);
        }
        !self.other_branch(p)
    }
}

fn new_tree(root: &Path) -> Tree {
    let git_dirs = git_dirs(root);
    Tree {
        root: root.to_path_buf(),
        ignored: if git_dirs.is_empty() {
            HashSet::new()
        } else {
            ignored_dirs(root)
        },
        git_dirs,
        watched: HashSet::new(),
    }
}

fn open(root: &Path) -> Option<Arc<Inner>> {
    backend::open(new_tree(root))
}

/// Watches the tree's root and git dirs through `w`. `false`: fall back to polling.
fn add_roots(tree: &mut Tree, w: &mut dyn DirWatcher) -> bool {
    let root = tree.root.clone();
    if !tree.add(w, &root) {
        return false;
    }
    for g in tree.git_dirs.clone() {
        if !tree.add(w, &g) {
            return false;
        }
    }
    true
}

/// One inotify instance and one reader thread for every watched checkout.
#[cfg(target_os = "linux")]
mod backend {
    use super::{add_roots, DirWatcher, Inner, Kind, Tree};
    use inotify::{EventMask, Inotify, WatchDescriptor, WatchMask, Watches};
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    use tokio::sync::watch;

    struct Slot {
        tree: Arc<Mutex<Tree>>,
        inner: Weak<Inner>,
    }

    struct Shared {
        watches: Watches,
        /// Watched directory to its descriptor and the trees that asked for it. The
        /// shared git dir of a repository's worktrees is one watch, not one each.
        dirs: HashMap<PathBuf, (WatchDescriptor, HashSet<u64>)>,
        /// The paths a descriptor stands for. More than one when the same folder is reached
        /// by two paths (a moved checkout, a bind mount): the system has one watch per folder.
        by_wd: HashMap<WatchDescriptor, HashSet<PathBuf>>,
        trees: HashMap<u64, Slot>,
        next_id: u64,
    }

    static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();

    // Lock order: a tree, then `Shared`. Never the other way round.
    fn shared() -> Option<&'static Mutex<Shared>> {
        if let Some(shared) = SHARED.get() {
            return Some(shared);
        }
        // A failure is not kept: out of descriptors now may not be so in a minute.
        static INIT: Mutex<()> = Mutex::new(());
        let _init = INIT.lock().unwrap_or_else(|e| e.into_inner());
        if SHARED.get().is_none() {
            let inotify = Inotify::init().ok()?;
            let watches = inotify.watches();
            let _ = SHARED.set(Mutex::new(Shared {
                watches,
                dirs: HashMap::new(),
                by_wd: HashMap::new(),
                trees: HashMap::new(),
                next_id: 0,
            }));
            // Reads nothing before a watch is added, which needs `SHARED`.
            if std::thread::Builder::new()
                .name("frogg-watch".into())
                .spawn(move || read(inotify))
                .is_err()
            {
                tracing::error!("workspace watch thread did not start; checkouts are polled");
            }
        }
        SHARED.get()
    }

    pub struct Guard(u64);

    impl Shared {
        /// Tree `id` no longer wants `dir`; the watch goes with its last tree.
        fn release(&mut self, id: u64, dir: &Path) {
            let Some((wd, trees)) = self.dirs.get_mut(dir) else {
                return;
            };
            if trees.remove(&id) && trees.is_empty() {
                let wd = wd.clone();
                self.dirs.remove(dir);
                self.unmap(&wd, dir);
            }
        }
    }

    impl Shared {
        /// `dir` no longer stands behind `wd`; the system's watch goes with its last path.
        fn unmap(&mut self, wd: &WatchDescriptor, dir: &Path) {
            let Some(paths) = self.by_wd.get_mut(wd) else {
                return;
            };
            paths.remove(dir);
            if paths.is_empty() {
                self.by_wd.remove(wd);
                let _ = self.watches.remove(wd.clone());
            }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            let Some(shared) = SHARED.get() else { return };
            let mut sh = shared.lock().unwrap();
            sh.trees.remove(&self.0);
            let mine: Vec<PathBuf> = sh
                .dirs
                .iter()
                .filter(|(_, (_, trees))| trees.contains(&self.0))
                .map(|(dir, _)| dir.clone())
                .collect();
            for dir in mine {
                sh.release(self.0, &dir);
            }
        }
    }

    struct Adder(u64);

    impl DirWatcher for Adder {
        fn watch(&mut self, dir: &Path) -> bool {
            let Some(shared) = shared() else { return false };
            let mut sh = shared.lock().unwrap();
            // Asked of the system every time, also for a path already known: the folder
            // there may be a new one, whose descriptor then differs.
            // No IN_OPEN / IN_ACCESS / IN_CLOSE_NOWRITE: reads are not changes.
            let mask = WatchMask::ATTRIB
                | WatchMask::CREATE
                | WatchMask::DELETE
                | WatchMask::CLOSE_WRITE
                | WatchMask::MODIFY
                | WatchMask::MOVED_FROM
                | WatchMask::MOVED_TO
                | WatchMask::ONLYDIR;
            let Ok(wd) = sh.watches.add(dir, mask) else {
                return false;
            };
            let mut trees = HashSet::from([self.0]);
            if let Some((old, known)) = sh.dirs.remove(dir) {
                trees.extend(known);
                if old != wd {
                    sh.unmap(&old, dir);
                }
            }
            sh.by_wd
                .entry(wd.clone())
                .or_default()
                .insert(dir.to_path_buf());
            sh.dirs.insert(dir.to_path_buf(), (wd, trees));
            true
        }

        fn unwatch(&mut self, dir: &Path) {
            if let Some(shared) = shared() {
                shared.lock().unwrap().release(self.0, dir);
            }
        }
    }

    pub fn open(tree: Tree) -> Option<Arc<Inner>> {
        let shared = shared()?;
        let id = {
            let mut sh = shared.lock().unwrap();
            sh.next_id += 1;
            sh.next_id
        };
        let (tx, _) = watch::channel(0u64);
        let inner = Arc::new(Inner {
            tx,
            _guard: Guard(id),
        });
        // Registered before the first watch so nothing created during setup is
        // missed: the reader waits on the tree lock until setup is done.
        let tree = Arc::new(Mutex::new(tree));
        let mut setup = tree.lock().unwrap();
        shared.lock().unwrap().trees.insert(
            id,
            Slot {
                tree: tree.clone(),
                inner: Arc::downgrade(&inner),
            },
        );
        // On failure dropping `inner` releases whatever was added.
        add_roots(&mut setup, &mut Adder(id)).then(|| inner.clone())
    }

    fn bump(inner: &Inner) {
        inner.tx.send_modify(|g| *g = g.wrapping_add(1));
    }

    fn read(mut inotify: Inotify) {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let raw: Vec<(WatchDescriptor, EventMask, Option<std::ffi::OsString>)> =
                match inotify.read_events_blocking(&mut buf) {
                    Ok(events) => events
                        .map(|e| (e.wd, e.mask, e.name.map(|n| n.to_os_string())))
                        .collect(),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        std::thread::sleep(std::time::Duration::from_secs(1));
                        continue;
                    }
                };
            let Some(shared) = SHARED.get() else { continue };
            for (wd, mask, name) in raw {
                if mask.contains(EventMask::Q_OVERFLOW) {
                    // Events were lost: look for what was made meanwhile, and say
                    // everything changed.
                    let all: Vec<(u64, Arc<Mutex<Tree>>, Weak<Inner>)> = {
                        let sh = shared.lock().unwrap();
                        let slot = |(id, s): (&u64, &Slot)| (*id, s.tree.clone(), s.inner.clone());
                        sh.trees.iter().map(slot).collect()
                    };
                    for (id, tree, inner) in all {
                        let Some(inner) = inner.upgrade() else {
                            continue;
                        };
                        tree.lock().unwrap().rescan(&mut Adder(id));
                        bump(&inner);
                    }
                    continue;
                }
                let targets: Vec<(PathBuf, Vec<(u64, Arc<Mutex<Tree>>, Weak<Inner>)>)> = {
                    let mut sh = shared.lock().unwrap();
                    if mask.contains(EventMask::IGNORED) {
                        // The directory is gone and the kernel dropped its watch.
                        for dir in sh.by_wd.remove(&wd).unwrap_or_default() {
                            if sh.dirs.get(&dir).is_some_and(|d| d.0 == wd) {
                                sh.dirs.remove(&dir);
                            }
                        }
                        continue;
                    }
                    let dirs: Vec<PathBuf> = sh
                        .by_wd
                        .get(&wd)
                        .map(|paths| paths.iter().cloned().collect())
                        .unwrap_or_default();
                    dirs.into_iter()
                        .map(|dir| {
                            let ids = sh.dirs.get(&dir).map(|d| d.1.clone()).unwrap_or_default();
                            let slots = ids
                                .into_iter()
                                .filter_map(|id| {
                                    let s = sh.trees.get(&id)?;
                                    Some((id, s.tree.clone(), s.inner.clone()))
                                })
                                .collect();
                            (dir, slots)
                        })
                        .collect()
                };
                let kind = if mask.contains(EventMask::CREATE) {
                    Kind::Create
                } else if mask.contains(EventMask::MOVED_TO) {
                    Kind::Renamed
                } else if mask.contains(EventMask::MOVED_FROM) {
                    Kind::MovedFrom
                } else if mask.contains(EventMask::DELETE) {
                    Kind::Remove
                } else {
                    Kind::Other
                };
                for (dir, slots) in targets {
                    let path = match &name {
                        Some(n) => dir.join(n),
                        None => dir,
                    };
                    for (id, tree, inner) in slots {
                        let Some(inner) = inner.upgrade() else {
                            continue;
                        };
                        let relevant = tree.lock().unwrap().apply(&mut Adder(id), &path, kind);
                        if relevant {
                            bump(&inner);
                        }
                    }
                }
            }
        }
    }
}

/// `notify`'s native watcher (FSEvents, ReadDirectoryChangesW, kqueue), one per tree.
#[cfg(not(target_os = "linux"))]
mod backend {
    use super::{add_roots, DirWatcher, Inner, Kind, Tree};
    use notify::event::{ModifyKind, RenameMode};
    use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
    use std::path::Path;
    use std::sync::{mpsc, Arc, Mutex, Weak};
    use tokio::sync::watch;

    pub struct Guard(#[allow(dead_code)] Arc<Mutex<RecommendedWatcher>>);

    impl DirWatcher for RecommendedWatcher {
        fn watch(&mut self, dir: &Path) -> bool {
            Watcher::watch(self, dir, RecursiveMode::NonRecursive).is_ok()
        }

        fn unwatch(&mut self, dir: &Path) {
            let _ = Watcher::unwatch(self, dir);
        }
    }

    pub fn open(mut tree: Tree) -> Option<Arc<Inner>> {
        let (ev_tx, ev_rx) = mpsc::channel::<notify::Result<Event>>();
        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = ev_tx.send(res);
        })
        .ok()?;
        if !add_roots(&mut tree, &mut watcher) {
            return None;
        }
        let (tx, _) = watch::channel(0u64);
        let watcher = Arc::new(Mutex::new(watcher));
        let inner = Arc::new(Inner {
            tx,
            _guard: Guard(watcher.clone()),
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

    /// Filters raw events, follows new directories, and bumps the generation. Ends
    /// when the watcher (and with it the event sender) is dropped.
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
                Ok(ev) if matches!(ev.kind, EventKind::Access(_)) => false,
                Ok(ev) => {
                    let kind = match ev.kind {
                        EventKind::Create(_) => Kind::Create,
                        EventKind::Remove(_) => Kind::Remove,
                        // Told apart from its two halves only on Linux, after both.
                        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => Kind::Other,
                        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => Kind::MovedFrom,
                        EventKind::Modify(ModifyKind::Name(_)) => Kind::Renamed,
                        _ => Kind::Other,
                    };
                    let mut any = ev.need_rescan();
                    let Some(w) = watcher.upgrade() else { return };
                    for p in &ev.paths {
                        any |= tree.apply(&mut *w.lock().unwrap(), p, kind);
                    }
                    any
                }
            };
            if relevant {
                inner.tx.send_modify(|g| *g = g.wrapping_add(1));
            }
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

    /// A folder deleted while something still sits in it keeps its old watch for a while;
    /// the folder made anew at that path must be followed all the same.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_folder_recreated_under_a_lingering_process_is_followed() {
        let repo = temp_repo();
        std::fs::create_dir_all(repo.join("held")).unwrap();
        let h = subscribe_async(repo.to_str().unwrap()).await.unwrap();
        let mut sitter = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(repo.join("held"))
            .spawn()
            .unwrap();
        std::fs::remove_dir(repo.join("held")).unwrap();
        std::fs::create_dir_all(repo.join("held")).unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        let mut rx = h.changes();
        rx.borrow_and_update();
        std::fs::write(repo.join("held/x.txt"), "x").unwrap();
        let seen = tokio::time::timeout(Duration::from_secs(3), next_change(&mut rx)).await;
        let _ = sitter.kill();
        let _ = sitter.wait();
        assert!(seen.is_ok(), "edit in the recreated folder seen");
    }
}
