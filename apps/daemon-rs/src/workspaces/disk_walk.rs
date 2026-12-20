//! One parallel walk that sizes many, possibly nested, directories at once.
//!
//! The storage scan wants the size of every worktree, the build caches inside them, the project
//! checkouts around them and Frogg home around those. One `du` each reads the same files up to
//! four times; here every file is read once, counted for the deepest marked directory above it
//! and rolled up to the marks around that one.
//!
//! Sizes are allocated blocks like `du`: directories count, symlinks are never followed and a
//! hard-linked file counts once per marked directory.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Condvar, Mutex};

const NONE: usize = usize::MAX;

/// A directory to size. `known`: its size is already known, so it is not walked.
pub struct Mark {
    pub path: PathBuf,
    pub known: Option<u64>,
}

struct Seg {
    bytes: AtomicU64,
    /// Directories still to read, plus nested marks still open.
    pending: AtomicUsize,
    parent: AtomicUsize,
    visited: AtomicBool,
    links: Mutex<HashSet<(u64, u64)>>,
}

#[derive(Default)]
struct Queue {
    dirs: Vec<(PathBuf, usize)>,
    /// Directories queued or being read, shared or in a thread's own stack.
    open: usize,
    idle: usize,
}

struct Walk<'a> {
    marks: &'a [Mark],
    index: HashMap<&'a Path, usize>,
    segs: Vec<Seg>,
    queue: Mutex<Queue>,
    wake: Condvar,
    idle: AtomicUsize,
    measured: &'a AtomicU64,
    stop: &'a AtomicBool,
    done: &'a (dyn Fn(usize, u64) + Sync),
}

#[cfg(unix)]
fn blocks(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.blocks() * 512
}
#[cfg(not(unix))]
fn blocks(meta: &std::fs::Metadata) -> u64 {
    meta.len()
}

/// (device, inode) of a file with more than one name.
#[cfg(unix)]
fn link_id(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    (!meta.is_dir() && meta.nlink() > 1).then(|| (meta.dev(), meta.ino()))
}
#[cfg(not(unix))]
fn link_id(_: &std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

impl Walk<'_> {
    /// Opens mark `i` below `parent`. Returns the directory to read, if any.
    fn open(&self, i: usize, parent: usize, meta: Option<&std::fs::Metadata>) -> Option<PathBuf> {
        let seg = &self.segs[i];
        if seg.visited.swap(true, SeqCst) {
            return None;
        }
        seg.parent.store(parent, SeqCst);
        if parent != NONE {
            self.segs[parent].pending.fetch_add(1, SeqCst);
        }
        seg.pending.store(1, SeqCst);
        if let Some(known) = self.marks[i].known {
            seg.bytes.store(known, SeqCst);
        } else if let Some(meta) = meta {
            self.add(i, blocks(meta));
            if meta.is_dir() {
                return Some(self.marks[i].path.clone());
            }
        }
        self.close(i);
        None
    }

    fn add(&self, i: usize, bytes: u64) {
        self.segs[i].bytes.fetch_add(bytes, SeqCst);
        self.measured.fetch_add(bytes, SeqCst);
    }

    /// One unit of `i`'s pending work is finished; completes it and the marks around it.
    fn close(&self, mut i: usize) {
        while i != NONE && self.segs[i].pending.fetch_sub(1, SeqCst) == 1 {
            let total = self.segs[i].bytes.load(SeqCst);
            (self.done)(i, total);
            let parent = self.segs[i].parent.load(SeqCst);
            if parent != NONE {
                self.segs[parent].bytes.fetch_add(total, SeqCst);
            }
            i = parent;
        }
    }

    fn read(&self, dir: &Path, seg: usize, out: &mut Vec<(PathBuf, usize)>) {
        let mut own = 0;
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            // lstat: never through a symlink.
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                let path = e.path();
                if let Some(&i) = self.index.get(path.as_path()) {
                    out.extend(self.open(i, seg, Some(&meta)).map(|p| (p, i)));
                    continue;
                }
                own += blocks(&meta);
                self.segs[seg].pending.fetch_add(1, SeqCst);
                out.push((path, seg));
            } else if link_id(&meta)
                .is_none_or_new(|id| self.segs[seg].links.lock().unwrap().insert(id))
            {
                own += blocks(&meta);
            }
        }
        self.add(seg, own);
        self.close(seg);
    }

    fn work(&self) {
        let mut mine: Vec<(PathBuf, usize)> = Vec::new();
        let mut found = Vec::new();
        loop {
            let next = mine.pop().or_else(|| self.take());
            let Some((dir, seg)) = next else { return };
            if !self.stop.load(SeqCst) {
                self.read(&dir, seg, &mut found);
            }
            // The directory just read leaves `open`, what it held joins.
            let share = self.idle.load(SeqCst) > 0;
            let mut q = self.queue.lock().unwrap();
            q.open += found.len();
            q.open -= 1;
            mine.append(&mut found);
            if share && mine.len() > 1 {
                let half = mine.len() / 2;
                q.dirs.extend(mine.drain(..half));
                self.wake.notify_all();
            }
            if q.open == 0 {
                self.wake.notify_all();
            }
        }
    }

    fn take(&self) -> Option<(PathBuf, usize)> {
        let mut q = self.queue.lock().unwrap();
        loop {
            if let Some(d) = q.dirs.pop() {
                return Some(d);
            }
            if q.open == 0 {
                return None;
            }
            q.idle += 1;
            self.idle.store(q.idle, SeqCst);
            q = self.wake.wait(q).unwrap();
            q.idle -= 1;
            self.idle.store(q.idle, SeqCst);
        }
    }
}

trait NoneOr<T> {
    fn is_none_or_new(self, f: impl FnOnce(T) -> bool) -> bool;
}
impl<T> NoneOr<T> for Option<T> {
    /// `Option::is_none_or`, which is newer than this crate's minimum Rust.
    fn is_none_or_new(self, f: impl FnOnce(T) -> bool) -> bool {
        self.map_or(true, f)
    }
}

/// Sizes every mark (paths must be distinct), nested marks included in the ones around them.
/// `done` is called from the walking threads as each is complete; `measured` counts bytes as they
/// are read; setting `stop` ends the walk early with partial sizes.
pub fn walk(
    marks: &[Mark],
    threads: usize,
    measured: &AtomicU64,
    stop: &AtomicBool,
    done: &(dyn Fn(usize, u64) + Sync),
) -> Vec<u64> {
    let w = Walk {
        marks,
        index: marks
            .iter()
            .enumerate()
            .map(|(i, m)| (m.path.as_path(), i))
            .collect(),
        segs: marks
            .iter()
            .map(|_| Seg {
                bytes: AtomicU64::new(0),
                pending: AtomicUsize::new(0),
                parent: AtomicUsize::new(NONE),
                visited: AtomicBool::new(false),
                links: Mutex::default(),
            })
            .collect(),
        queue: Mutex::default(),
        wake: Condvar::new(),
        idle: AtomicUsize::new(0),
        measured,
        stop,
        done,
    };
    // Outermost marks first. Another round picks up marks the walk could not reach from them:
    // inside one whose size was known, or behind a symlink.
    loop {
        let left: HashSet<&Path> = (0..marks.len())
            .filter(|&i| !w.segs[i].visited.load(SeqCst))
            .map(|i| marks[i].path.as_path())
            .collect();
        if left.is_empty() || stop.load(SeqCst) {
            break;
        }
        let starts: Vec<(PathBuf, usize)> = left
            .iter()
            .filter(|p| !p.ancestors().skip(1).any(|a| left.contains(a)))
            .filter_map(|p| {
                let i = w.index[p];
                let meta = std::fs::symlink_metadata(p).ok();
                w.open(i, NONE, meta.as_ref()).map(|d| (d, i))
            })
            .collect();
        {
            let mut q = w.queue.lock().unwrap();
            q.open = starts.len();
            q.dirs = starts;
        }
        std::thread::scope(|s| {
            for _ in 0..threads.max(1) {
                s.spawn(|| w.work());
            }
        });
    }
    w.segs.iter().map(|s| s.bytes.load(SeqCst)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::temp_dir;

    fn run(marks: &[Mark]) -> Vec<u64> {
        let calls = Mutex::new(vec![0; marks.len()]);
        let out = walk(
            marks,
            4,
            &AtomicU64::new(0),
            &AtomicBool::new(false),
            &|i, _| calls.lock().unwrap()[i] += 1,
        );
        assert_eq!(*calls.lock().unwrap(), vec![1; marks.len()]);
        out
    }

    fn mark(path: PathBuf) -> Mark {
        Mark { path, known: None }
    }

    #[cfg(unix)]
    fn du(p: &Path) -> u64 {
        let o = std::process::Command::new("du")
            .args(["-s", "-B1"])
            .arg(p)
            .output()
            .unwrap();
        let text = String::from_utf8(o.stdout).unwrap();
        text.split_whitespace().next().unwrap().parse().unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn nested_marks_match_du() {
        let root = temp_dir().join("walk");
        for d in 0..30 {
            let dir = root.join(format!("a/{d}/x/y"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..10 {
                std::fs::write(dir.join(format!("{f}")), vec![1u8; 700 * (f + 1)]).unwrap();
            }
        }
        std::fs::hard_link(root.join("a/0/x/y/9"), root.join("a/0/again")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("a/loop")).unwrap();
        let marks = [
            mark(root.join("a/0")),
            mark(root.clone()),
            mark(root.join("a")),
            mark(root.join("a/1/x")),
            mark(root.join("gone")),
        ];
        let got = run(&marks);
        for (m, b) in marks.iter().zip(&got).take(4) {
            assert_eq!(*b, du(&m.path), "{}", m.path.display());
        }
        assert_eq!(got[4], 0);
    }

    #[cfg(unix)]
    #[test]
    fn known_marks_are_not_walked_but_their_nested_marks_are() {
        let root = temp_dir().join("walk");
        let inner = root.join("tree/target");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("o"), vec![1u8; 9000]).unwrap();
        let marks = [
            mark(root.clone()),
            Mark {
                path: root.join("tree"),
                known: Some(1 << 30),
            },
            mark(inner.clone()),
        ];
        let got = run(&marks);
        assert_eq!(got[1], 1 << 30);
        assert_eq!(got[2], du(&inner));
        assert!(got[0] > 1 << 30 && got[0] < (1 << 30) + 100_000);
    }
}
