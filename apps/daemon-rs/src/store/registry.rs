//! `projects/projects.json` and `projects/workspaces.json`, read as
//! `workspace-registry.ts` reads them: the whole file is one JSON array, and a
//! single invalid record makes Node ignore the file, so it does here too.
//! Field order and defaults follow the zod schemas so a re-serialised record is
//! byte-identical to what Node writes.

use std::path::Path;

use serde::{Deserialize, Serialize};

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
    pub root_path: String,
    pub kind: ProjectKind,
    pub display_name: String,
    #[serde(default)]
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
    pub cwd: String,
    pub kind: WorkspaceKind,
    pub display_name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub worktree_root: Option<String>,
    #[serde(default)]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub is_frogg_owned_worktree: bool,
    #[serde(default)]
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

fn load_array<T: serde::de::DeserializeOwned>(path: &Path) -> Vec<T> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            tracing::error!(path = %path.display(), %e, "failed to read registry file");
            return Vec::new();
        }
    };
    match serde_json::from_str::<Vec<T>>(&text) {
        Ok(records) => records,
        Err(e) => {
            tracing::error!(path = %path.display(), %e, "failed to load registry file");
            Vec::new()
        }
    }
}

/// Later duplicates win, as with Node's `Map#set` cache.
fn dedupe<T, K: PartialEq>(records: Vec<T>, key: impl Fn(&T) -> K) -> Vec<T> {
    let mut out: Vec<T> = Vec::with_capacity(records.len());
    for record in records {
        if let Some(i) = out.iter().position(|r| key(r) == key(&record)) {
            out[i] = record;
        } else {
            out.push(record);
        }
    }
    out
}

pub fn load_projects(path: &Path) -> Vec<ProjectRecord> {
    dedupe(load_array(path), |r: &ProjectRecord| r.project_id.clone())
}

pub fn load_workspaces(path: &Path) -> Vec<WorkspaceRecord> {
    dedupe(load_array(path), |r: &WorkspaceRecord| {
        r.workspace_id.clone()
    })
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
