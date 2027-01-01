//! Sizes for the Storage scan. The trees it measures sit inside each other (a build folder in a
//! worktree in a project, worktrees in Frogg's home), so each is walked without the others and the
//! caller adds them up: every file is read once however deep the nesting goes.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Bytes on disk under `root`, leaving out the folders in `apart` and other filesystems. Never
/// follows symlinks; a file with several hard links counts once.
pub(super) fn own_bytes(root: &Path, apart: &HashSet<PathBuf>) -> u64 {
    let Ok(top) = std::fs::symlink_metadata(root) else {
        return 0;
    };
    let mut links = HashSet::new();
    let mut total = on_disk(&top, &mut links);
    if !top.is_dir() {
        return total;
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // `DirEntry::metadata` does not follow links.
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_dir() {
                total += on_disk(&meta, &mut links);
                continue;
            }
            let path = entry.path();
            if same_device(&top, &meta) && !apart.contains(&path) {
                total += on_disk(&meta, &mut links);
                pending.push(path);
            }
        }
    }
    total
}

#[cfg(unix)]
fn on_disk(meta: &std::fs::Metadata, links: &mut HashSet<u64>) -> u64 {
    use std::os::unix::fs::MetadataExt;
    if !meta.is_dir() && meta.nlink() > 1 && !links.insert(meta.ino()) {
        return 0;
    }
    meta.blocks() * 512
}

#[cfg(not(unix))]
fn on_disk(meta: &std::fs::Metadata, _links: &mut HashSet<u64>) -> u64 {
    if meta.is_file() {
        meta.len()
    } else {
        0
    }
}

#[cfg(unix)]
fn same_device(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev()
}

#[cfg(not(unix))]
fn same_device(_a: &std::fs::Metadata, _b: &std::fs::Metadata) -> bool {
    true
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::workspaces::testutil::temp_dir;

    #[test]
    fn nested_trees_are_left_out_and_links_count_once() {
        let root = temp_dir();
        let inner = root.join("a/inner");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(root.join("a/one"), vec![1u8; 100_000]).unwrap();
        std::fs::write(inner.join("two"), vec![1u8; 300_000]).unwrap();
        let none = HashSet::new();
        let all = own_bytes(&root, &none);
        let apart = HashSet::from([inner.clone()]);
        let rest = own_bytes(&root, &apart);
        assert!(rest >= 100_000 && rest < 300_000);
        assert_eq!(rest + own_bytes(&inner, &apart), all);

        std::fs::hard_link(root.join("a/one"), root.join("a/again")).unwrap();
        std::os::unix::fs::symlink(&inner, root.join("link")).unwrap();
        assert!(own_bytes(&root, &apart) < rest + 50_000);
        assert_eq!(own_bytes(&root.join("gone"), &none), 0);
    }
}
