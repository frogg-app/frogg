//! Follows Node's writes without a second writer: a cheap fingerprint (path,
//! length, mtime) of every store file decides whether the snapshot is reloaded.
//! Polled rather than inotify-driven so it behaves the same on every OS.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use super::{agents, Layout, Snapshot};

type Fingerprint = Vec<(PathBuf, u64, Option<SystemTime>)>;

fn fingerprint(layout: &Layout) -> Fingerprint {
    let mut files = agents::record_files(&layout.agents_dir());
    files.push(layout.projects_file());
    files.push(layout.workspaces_file());
    files
        .into_iter()
        .map(|path| {
            let meta = std::fs::metadata(&path).ok();
            let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let modified = meta.and_then(|m| m.modified().ok());
            (path, len, modified)
        })
        .collect()
}

pub struct StoreCache {
    layout: Layout,
    state: Mutex<(Fingerprint, Arc<Snapshot>)>,
}

impl StoreCache {
    pub fn new(layout: Layout) -> Self {
        let print = fingerprint(&layout);
        let snapshot = Arc::new(Snapshot::load(&layout));
        Self {
            layout,
            state: Mutex::new((print, snapshot)),
        }
    }

    /// The current snapshot, reloaded first if anything on disk changed.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        let print = fingerprint(&self.layout);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.0 != print {
            *state = (print, Arc::new(Snapshot::load(&self.layout)));
        }
        state.1.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::atomic::write_json_atomic;
    use serde_json::json;

    #[test]
    fn picks_up_node_writes_and_deletes() {
        let home = std::env::temp_dir().join(format!("frogg-watch-{}", uuid::Uuid::new_v4()));
        let layout = Layout::new(&home);
        let cache = StoreCache::new(layout.clone());
        assert!(cache.snapshot().agents.records.is_empty());

        let path = layout.agents_dir().join("x").join("a1.json");
        write_json_atomic(
            &path,
            &json!({"id":"a1","provider":"p","cwd":"/x","createdAt":"c","updatedAt":"u"}),
        )
        .unwrap();
        assert!(cache.snapshot().agents.get("a1").is_some());

        std::fs::remove_file(&path).unwrap();
        assert!(cache.snapshot().agents.get("a1").is_none());
        std::fs::remove_dir_all(home).unwrap();
    }
}
