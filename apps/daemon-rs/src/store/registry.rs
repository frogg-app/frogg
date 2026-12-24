//! `projects/projects.json` and `projects/workspaces.json`, read as
//! `workspace-registry.ts` reads them: the whole file is one JSON array, and a
//! single invalid record makes the file unreadable. An unreadable file is never written over.
//! Field order and defaults follow the zod schemas so a re-serialised record is
//! byte-identical to what Node writes.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    Git,
    NonGit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceKind {
    LocalCheckout,
    Worktree,
    Directory,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRecord {
    pub project_id: String,
    #[serde(deserialize_with = "crate::realpath::stored")]
    pub root_path: String,
    pub kind: ProjectKind,
    pub display_name: String,
    #[serde(default, deserialize_with = "crate::realpath::stored_opt")]
    pub project_key: Option<String>,
    #[serde(default)]
    pub custom_name: Option<String>,
    #[serde(default)]
    pub custom_icon_revision: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(deserialize_with = "required_nullable")]
    pub archived_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRecord {
    pub workspace_id: String,
    pub project_id: String,
    #[serde(deserialize_with = "crate::realpath::stored")]
    pub cwd: String,
    pub kind: WorkspaceKind,
    pub display_name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default, deserialize_with = "crate::realpath::stored_opt")]
    pub worktree_root: Option<String>,
    #[serde(default)]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub is_frogg_owned_worktree: bool,
    #[serde(default, deserialize_with = "crate::realpath::stored_opt")]
    pub main_repo_root: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(deserialize_with = "required_nullable")]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub auto_archived_change_request_url: Option<String>,
    #[serde(default)]
    pub pinned_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
}

/// zod `.nullable()` without `.optional()`: the key must be present, null allowed.
fn required_nullable<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(d)
}

/// The text of each registry file as it last parsed, so a file that turns unreadable while the
/// daemon runs does not look like an empty registry.
/// What a registry file last held when it could be read, and the records that text parses
/// to. The registry is read on every agent publish and sweep, so an unchanged file is not
/// parsed again: the text is compared, which a stat could not promise.
struct Good {
    text: String,
    parsed: Box<dyn std::any::Any + Send>,
}

static LAST_GOOD: Mutex<Option<HashMap<PathBuf, Good>>> = Mutex::new(None);

fn try_load_array<T: DeserializeOwned + Clone + Send + 'static>(
    path: &Path,
) -> std::io::Result<Vec<T>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let mut good = LAST_GOOD.lock().unwrap_or_else(|e| e.into_inner());
            good.as_mut().map(|g| g.remove(path));
            return Ok(Vec::new());
        }
        Err(e) => return Err(unreadable(path, &e)),
    };
    {
        let good = LAST_GOOD.lock().unwrap_or_else(|e| e.into_inner());
        let hit = good
            .as_ref()
            .and_then(|g| g.get(path))
            .filter(|g| g.text == text)
            .and_then(|g| g.parsed.downcast_ref::<Vec<T>>());
        if let Some(records) = hit {
            return Ok(records.clone());
        }
    }
    let records: Vec<T> = serde_json::from_str(&text).map_err(|e| unreadable(path, &e))?;
    let mut good = LAST_GOOD.lock().unwrap_or_else(|e| e.into_inner());
    good.get_or_insert_with(HashMap::new).insert(
        path.to_path_buf(),
        Good {
            text,
            parsed: Box::new(records.clone()),
        },
    );
    Ok(records)
}

fn unreadable(path: &Path, error: &dyn std::fmt::Display) -> std::io::Error {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    std::io::Error::other(format!(
        "{name} in the daemon's projects folder cannot be read, so nothing was changed. Repair it or restore a copy: {error}"
    ))
}

/// For reads: an unreadable file gives what it held when it last could be read.
fn load_array<T: DeserializeOwned + Clone + Send + 'static>(path: &Path) -> Vec<T> {
    try_load_array(path).unwrap_or_else(|error| {
        tracing::error!(path = %path.display(), %error, "failed to load registry file");
        let good = LAST_GOOD.lock().unwrap_or_else(|e| e.into_inner());
        good.as_ref()
            .and_then(|g| serde_json::from_str(&g.get(path)?.text).ok())
            .unwrap_or_default()
    })
}

/// Whether both registry files can be read. Asked before deleting anything because no
/// workspace uses it.
pub fn ensure_readable(home: &Path) -> std::io::Result<()> {
    let layout = super::Layout::new(home);
    try_load_projects(&layout.projects_file())?;
    try_load_workspaces(&layout.workspaces_file())?;
    Ok(())
}

/// Later duplicates win, as with Node's `Map#set` cache.
fn dedupe<T, K: std::hash::Hash + Eq>(records: Vec<T>, key: impl Fn(&T) -> K) -> Vec<T> {
    let mut out: Vec<T> = Vec::with_capacity(records.len());
    let mut at: std::collections::HashMap<K, usize> =
        std::collections::HashMap::with_capacity(records.len());
    for record in records {
        match at.entry(key(&record)) {
            std::collections::hash_map::Entry::Occupied(e) => out[*e.get()] = record,
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(out.len());
                out.push(record);
            }
        }
    }
    out
}

fn project_id(r: &ProjectRecord) -> String {
    r.project_id.clone()
}

fn workspace_id(r: &WorkspaceRecord) -> String {
    r.workspace_id.clone()
}

pub fn load_projects(path: &Path) -> Vec<ProjectRecord> {
    dedupe(load_array(path), project_id)
}

pub fn load_workspaces(path: &Path) -> Vec<WorkspaceRecord> {
    dedupe(load_array(path), workspace_id)
}

/// For writers: an error when the file is there but cannot be read.
pub fn try_load_projects(path: &Path) -> std::io::Result<Vec<ProjectRecord>> {
    Ok(dedupe(try_load_array(path)?, project_id))
}

/// [`try_load_projects`], for workspaces.
pub fn try_load_workspaces(path: &Path) -> std::io::Result<Vec<WorkspaceRecord>> {
    Ok(dedupe(try_load_array(path)?, workspace_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_missing_archived_at_is_an_error_but_null_is_fine() {
        let ok = json!({"projectId":"p","rootPath":"/r","kind":"git","displayName":"r",
            "createdAt":"c","updatedAt":"u","archivedAt":null});
        assert!(serde_json::from_value::<ProjectRecord>(ok.clone()).is_ok());
        let mut missing = ok;
        missing.as_object_mut().unwrap().remove("archivedAt");
        assert!(serde_json::from_value::<ProjectRecord>(missing).is_err());
    }

    #[test]
    fn workspace_defaults_serialise_in_schema_order() {
        let record: WorkspaceRecord = serde_json::from_value(json!({
            "workspaceId":"w","projectId":"p","cwd":"/r","kind":"worktree","displayName":"r",
            "createdAt":"c","updatedAt":"u","archivedAt":null,"extra":1
        }))
        .unwrap();
        let keys: Vec<String> = serde_json::to_value(&record)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(
            keys,
            [
                "workspaceId",
                "projectId",
                "cwd",
                "kind",
                "displayName",
                "title",
                "branch",
                "worktreeRoot",
                "baseBranch",
                "isFroggOwnedWorktree",
                "mainRepoRoot",
                "createdAt",
                "updatedAt",
                "archivedAt",
                "autoArchivedChangeRequestUrl",
                "pinnedAt",
            ]
        );
    }
}
