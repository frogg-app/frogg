//! COMPAT(workspaceIdBackfill): one-time legacy backfill, ported from Node's
//! `backfill-workspace-id.migration.ts`. Agent records written before workspaceId
//! stamping have no owner; at startup each is stamped with the workspace that owned
//! its directory, then written back.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::Hub;
use crate::store::registry::WorkspaceRecord;

/// `path.resolve` without touching the disk.
fn resolve(path: &str) -> PathBuf {
    let base = if Path::new(path).is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_default()
    };
    let mut out = PathBuf::from("/");
    for part in base.join(path).components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::Normal(p) => out.push(p),
            _ => {}
        }
    }
    out
}

fn oldest<'a>(
    candidates: impl Iterator<Item = &'a WorkspaceRecord>,
) -> Option<&'a WorkspaceRecord> {
    candidates.reduce(|oldest, c| {
        if c.created_at < oldest.created_at {
            c
        } else {
            oldest
        }
    })
}

/// `resolveLegacyWorkspaceOwner`: the oldest exact-cwd workspace, else the oldest of
/// the deepest enclosing ones (never the home directory).
pub(crate) fn legacy_owner(
    cwd: &str,
    workspaces: &[WorkspaceRecord],
    include_archived: bool,
) -> Option<String> {
    let cwd = resolve(cwd);
    let home = std::env::var("HOME").ok().map(|h| resolve(&h));
    let live: Vec<_> = workspaces
        .iter()
        .filter(|w| include_archived || w.archived_at.is_none())
        .collect();
    if let Some(w) = oldest(live.iter().copied().filter(|w| resolve(&w.cwd) == cwd)) {
        return Some(w.workspace_id.clone());
    }
    let enclosing: Vec<_> = live
        .into_iter()
        .filter(|w| {
            let root = resolve(&w.cwd);
            Some(&root) != home.as_ref() && cwd.starts_with(&root)
        })
        .collect();
    let deepest = enclosing
        .iter()
        .map(|w| resolve(&w.cwd).as_os_str().len())
        .max()?;
    oldest(
        enclosing
            .into_iter()
            .filter(|w| resolve(&w.cwd).as_os_str().len() == deepest),
    )
    .map(|w| w.workspace_id.clone())
}

impl Hub {
    /// `backfillWorkspaceIdForLegacyAgents`: stamps and persists every agent with no
    /// workspaceId whose directory a workspace owns. Returns how many were migrated.
    pub fn backfill_workspace_ids(&self, workspaces: &[WorkspaceRecord]) -> usize {
        let mut state = self.state.lock().unwrap();
        let mut migrated = 0;
        for agent in state.agents.values_mut() {
            if agent
                .record
                .get("workspaceId")
                .and_then(|v| v.as_str())
                .is_some_and(|v| !v.is_empty())
            {
                continue;
            }
            let archived = agent.record.get("archivedAt").is_some_and(|v| !v.is_null());
            let Some(owner) = legacy_owner(agent.str("cwd").unwrap_or(""), workspaces, archived)
            else {
                continue;
            };
            agent.record.insert("workspaceId".into(), json!(owner));
            self.persist(agent);
            migrated += 1;
        }
        if migrated > 0 {
            tracing::info!(migrated, "backfilled workspaceId for legacy agent records");
        }
        migrated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: &str, cwd: &str, created: &str, archived: bool) -> WorkspaceRecord {
        serde_json::from_value(json!({
            "workspaceId": id, "projectId": "p", "cwd": cwd, "kind": "directory",
            "displayName": id, "createdAt": created, "updatedAt": created,
            "archivedAt": archived.then_some("2026-01-01"),
        }))
        .unwrap()
    }

    #[test]
    fn legacy_owner_prefers_exact_then_deepest_oldest() {
        let all = vec![
            ws("a", "/r", "2", false),
            ws("b", "/r/x", "3", false),
            ws("c", "/r/x", "1", false),
            ws("d", "/r/y", "1", true),
        ];
        assert_eq!(legacy_owner("/r/x", &all, false).as_deref(), Some("c"));
        assert_eq!(legacy_owner("/r/x/deep", &all, false).as_deref(), Some("c"));
        assert_eq!(legacy_owner("/r/y", &all, false).as_deref(), Some("a"));
        assert_eq!(legacy_owner("/r/y", &all, true).as_deref(), Some("d"));
        assert_eq!(legacy_owner("/rx", &all, false), None);
    }
}
