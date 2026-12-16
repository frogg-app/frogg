//! Startup migrations over the `FROGG_HOME` layout (port of `server/migrations/`).
//!
//! Each migration is a pure `plan` from a [`Snapshot`] to the record writes it
//! wants, so it is idempotent by construction: once applied, planning again
//! yields nothing. Writes only happen with [`Owner::Rust`]; while Node owns
//! state (phase 2) the runner plans, logs and leaves the disk alone.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::agents::{project_dir_name, AgentRecord};
use super::registry::WorkspaceRecord;
use super::{atomic, Layout, Owner, Snapshot};

/// One record to write. `previous` is removed after the write when it differs,
/// matching `AgentStorage.writeRecord`.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub path: PathBuf,
    pub previous: Option<PathBuf>,
    pub record: Value,
}

pub struct Migration {
    pub id: &'static str,
    pub plan: fn(&Layout, &Snapshot, &Path) -> Vec<Change>,
}

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "backfill-workspace-id",
    plan: plan_backfill_workspace_id,
}];

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub planned: Vec<(&'static str, usize)>,
    pub applied: usize,
}

/// Runs every migration in order, reloading between them so each sees the last.
pub fn run(layout: &Layout, owner: Owner, user_home: &Path) -> std::io::Result<Report> {
    let mut report = Report::default();
    for migration in MIGRATIONS {
        let snapshot = Snapshot::load(layout);
        let changes = (migration.plan)(layout, &snapshot, user_home);
        report.planned.push((migration.id, changes.len()));
        if changes.is_empty() {
            continue;
        }
        if owner != Owner::Rust {
            tracing::info!(
                migration = migration.id,
                pending = changes.len(),
                "node owns state; not applying"
            );
            continue;
        }
        for change in &changes {
            atomic::write_json_atomic(&change.path, &change.record)?;
            if let Some(previous) = &change.previous {
                if previous != &change.path {
                    let _ = std::fs::remove_file(previous);
                }
            }
            report.applied += 1;
        }
        tracing::info!(
            migration = migration.id,
            migrated = changes.len(),
            "applied migration"
        );
    }
    Ok(report)
}

/// `path.resolve` on a POSIX path, lexically.
fn resolve(path: &str) -> PathBuf {
    let joined = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn oldest<'a>(workspaces: &[&'a WorkspaceRecord]) -> &'a WorkspaceRecord {
    workspaces
        .iter()
        .copied()
        .reduce(|oldest, c| {
            if c.created_at < oldest.created_at {
                c
            } else {
                oldest
            }
        })
        .expect("non-empty")
}

/// `resolveLegacyWorkspaceOwner` from `backfill-workspace-id.migration.ts`.
pub fn resolve_legacy_workspace_owner(
    cwd: &str,
    workspaces: &[WorkspaceRecord],
    include_archived: bool,
    user_home: &Path,
) -> Option<String> {
    let cwd = resolve(cwd);
    let user_home = resolve(&user_home.to_string_lossy());
    let candidates: Vec<&WorkspaceRecord> = workspaces
        .iter()
        .filter(|w| include_archived || w.archived_at.is_none())
        .collect();
    let exact: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|w| resolve(&w.cwd) == cwd)
        .collect();
    if !exact.is_empty() {
        return Some(oldest(&exact).workspace_id.clone());
    }
    // `startsWith(workspaceCwd + sep)` is a component-wise prefix test.
    let prefix: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|w| {
            let ws = resolve(&w.cwd);
            ws != user_home && cwd.starts_with(&ws)
        })
        .collect();
    let deepest = prefix
        .iter()
        .map(|w| resolve(&w.cwd).as_os_str().len())
        .max()?;
    let deepest: Vec<_> = prefix
        .into_iter()
        .filter(|w| resolve(&w.cwd).as_os_str().len() == deepest)
        .collect();
    Some(oldest(&deepest).workspace_id.clone())
}

fn plan_backfill_workspace_id(
    layout: &Layout,
    snapshot: &Snapshot,
    user_home: &Path,
) -> Vec<Change> {
    let mut changes = Vec::new();
    for record in snapshot.agents.records.values() {
        if record.workspace_id().is_some_and(|w| !w.is_empty()) {
            continue;
        }
        let Some(workspace_id) = resolve_legacy_workspace_owner(
            record.cwd(),
            &snapshot.workspaces,
            record.archived_at().is_some(),
            user_home,
        ) else {
            continue;
        };
        changes.push(stamp(layout, snapshot, record, workspace_id));
    }
    changes
}

/// `{ ...record, workspaceId }`: an existing key keeps its place, a new one goes last.
fn stamp(
    layout: &Layout,
    snapshot: &Snapshot,
    record: &AgentRecord,
    workspace_id: String,
) -> Change {
    let mut fields = record.fields.clone();
    fields.insert("workspaceId".into(), Value::String(workspace_id));
    let path = layout
        .agents_dir()
        .join(project_dir_name(record.cwd()))
        .join(format!("{}.json", record.id()));
    Change {
        path,
        previous: snapshot.agents.paths.get(record.id()).cloned(),
        record: Value::Object(fields),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ws(id: &str, cwd: &str, created: &str, archived: bool) -> WorkspaceRecord {
        serde_json::from_value(json!({
            "workspaceId": id, "projectId": "p", "cwd": cwd, "kind": "directory",
            "displayName": id, "createdAt": created, "updatedAt": created,
            "archivedAt": if archived { json!("2026-01-01") } else { Value::Null },
        }))
        .unwrap()
    }

    #[test]
    fn owner_resolution_matches_the_ts_rules() {
        let home = Path::new("/home/dev");
        let all = vec![
            ws("home", "/home/dev", "1", false),
            ws("repo-new", "/home/dev/repo", "3", false),
            ws("repo-old", "/home/dev/repo/", "2", false),
            ws("sub", "/home/dev/repo/pkg", "4", false),
            ws("gone", "/srv/old", "1", true),
        ];
        // Exact match, oldest wins.
        assert_eq!(
            resolve_legacy_workspace_owner("/home/dev/repo", &all, false, home).as_deref(),
            Some("repo-old")
        );
        // Deepest enclosing workspace.
        assert_eq!(
            resolve_legacy_workspace_owner("/home/dev/repo/pkg/src", &all, false, home).as_deref(),
            Some("sub")
        );
        // Home never owns descendants, but owns itself exactly.
        assert_eq!(
            resolve_legacy_workspace_owner("/home/dev/other", &all, false, home),
            None
        );
        assert_eq!(
            resolve_legacy_workspace_owner("/home/dev", &all, false, home).as_deref(),
            Some("home")
        );
        // Not a string prefix: /home/dev/repository is not inside /home/dev/repo.
        assert_eq!(
            resolve_legacy_workspace_owner("/home/dev/repository", &all, false, home),
            None
        );
        // Archived workspaces only for archived records.
        assert_eq!(
            resolve_legacy_workspace_owner("/srv/old/x", &all, false, home),
            None
        );
        assert_eq!(
            resolve_legacy_workspace_owner("/srv/old/x", &all, true, home).as_deref(),
            Some("gone")
        );
    }
}
