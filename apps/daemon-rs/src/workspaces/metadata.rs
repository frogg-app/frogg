//! Port of `session/workspace-metadata/workspace-metadata-session.ts`:
//! `workspace.title.set` and `workspace.pin.set`, written through the registry's
//! single writer. Node publishes the workspace updates once it reloads.

use serde_json::{json, Value};

use super::registry::Registry;
use super::{has_str, Outcome};

pub fn claims(message: &Value) -> bool {
    if super::registry::global().is_none() || !has_str(message, "requestId") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("workspace.title.set.request") => {
            has_str(message, "workspaceId")
                && message
                    .get("title")
                    .is_some_and(|t| t.is_null() || t.is_string())
        }
        Some("workspace.pin.set.request") => {
            has_str(message, "workspaceId") && message.get("pinned").is_some_and(Value::is_boolean)
        }
        _ => false,
    }
}

pub async fn handle(message: &Value, registry: &Registry) -> Option<Outcome> {
    let request_id = message.get("requestId")?.as_str()?;
    let workspace_id = message.get("workspaceId")?.as_str()?;
    match message.get("type")?.as_str()? {
        "workspace.title.set.request" => {
            let title = message
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned);
            Some(set_title(registry, workspace_id, title, request_id).await)
        }
        "workspace.pin.set.request" => {
            let pinned = message.get("pinned")?.as_bool()?;
            Some(set_pinned(registry, workspace_id, pinned, request_id).await)
        }
        _ => None,
    }
}

async fn set_title(
    registry: &Registry,
    workspace_id: &str,
    title: Option<String>,
    request_id: &str,
) -> Outcome {
    let updated_at = crate::now_iso8601();
    let next = title.clone();
    let result = registry
        .mutate_workspaces(|records| {
            let record = records
                .iter_mut()
                .find(|r| r.workspace_id == workspace_id)?;
            record.title = next;
            record.updated_at = updated_at;
            Some(())
        })
        .await;
    let (accepted, title, error) = match result {
        Ok(Some(())) => (true, title, None),
        Ok(None) => (false, None, Some("Workspace not found".to_string())),
        Err(e) => (false, None, Some(e.to_string())),
    };
    Outcome::reply(
        "workspace.title.set.response",
        json!({ "requestId": request_id, "workspaceId": workspace_id, "accepted": accepted,
            "title": title, "error": error }),
    )
    .publishing(accepted)
}

async fn set_pinned(
    registry: &Registry,
    workspace_id: &str,
    pinned: bool,
    request_id: &str,
) -> Outcome {
    let now = crate::now_iso8601();
    let pinned_at = pinned.then(|| now.clone());
    let next = pinned_at.clone();
    let result = registry
        .mutate_workspaces(|records| {
            let record = records
                .iter_mut()
                .find(|r| r.workspace_id == workspace_id)?;
            record.pinned_at = next;
            record.updated_at = now;
            Some(())
        })
        .await;
    let (accepted, pinned_at, error) = match result {
        Ok(Some(())) => (true, pinned_at, None),
        Ok(None) => (false, None, Some("Workspace not found".to_string())),
        Err(e) => (false, None, Some(e.to_string())),
    };
    Outcome::reply(
        "workspace.pin.set.response",
        json!({ "requestId": request_id, "workspaceId": workspace_id, "accepted": accepted,
            "pinnedAt": pinned_at, "error": error }),
    )
    .publishing(accepted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::{payload, temp_dir};

    fn seed(home: &std::path::Path) {
        let path = crate::store::Layout::new(home).workspaces_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            json!([{"workspaceId":"w1","projectId":"p","cwd":"/w","kind":"directory",
                "displayName":"w","createdAt":"c","updatedAt":"u","archivedAt":null}])
            .to_string(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn title_trims_clears_and_reports_missing() {
        let home = temp_dir();
        seed(&home);
        let registry = Registry::new(&home, None);
        let out = set_title(&registry, "w1", Some("Hi".into()), "r1").await;
        assert_eq!(payload(&out)["accepted"], true);
        assert!(out.publish);
        assert_eq!(registry.workspaces()[0].title.as_deref(), Some("Hi"));

        let msg = json!({"type":"workspace.title.set.request","workspaceId":"w1","title":"  ",
            "requestId":"r2"});
        let out = handle(&msg, &registry).await.unwrap();
        assert_eq!(payload(&out)["title"], Value::Null);
        assert_eq!(registry.workspaces()[0].title, None);

        let out = set_title(&registry, "nope", None, "r3").await;
        assert_eq!(payload(&out)["error"], "Workspace not found");
        assert!(!out.publish);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn pin_sets_and_clears_pinned_at() {
        let home = temp_dir();
        seed(&home);
        let registry = Registry::new(&home, None);
        let out = set_pinned(&registry, "w1", true, "r1").await;
        let at = payload(&out)["pinnedAt"].as_str().unwrap().to_string();
        assert_eq!(
            registry.workspaces()[0].pinned_at.as_deref(),
            Some(at.as_str())
        );
        let out = set_pinned(&registry, "w1", false, "r2").await;
        assert_eq!(payload(&out)["pinnedAt"], Value::Null);
        assert_eq!(registry.workspaces()[0].pinned_at, None);
        std::fs::remove_dir_all(home).unwrap();
    }
}
