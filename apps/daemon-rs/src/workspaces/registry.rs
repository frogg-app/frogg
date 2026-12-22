//! The workspace registry's single writer under `FROGG_RS_NATIVE_WORKSPACES`
//! (`projects/projects.json`, `projects/workspaces.json`).
//!
//! Every write to those files happens here, under one lock:
//! - Node's registry still decides most mutations, but it hands each committed
//!   change (record upserts and removes) to its outbox, which [`spawn`] long-polls
//!   at `/internal/front/registry` and acknowledges at `/internal/front/registry-ack`
//!   (`workspace-registry-delegate.ts`).
//! - The RPCs ported here mutate the files directly through [`Registry::mutate_workspaces`]
//!   and [`Registry::mutate_projects`], which first drain Node's queued changes so
//!   they read what Node last committed. Afterwards [`Registry::notify_node`] posts
//!   `/internal/front/registry-changed`, and Node reloads its cache and publishes
//!   the same workspace updates it would after its own mutation.

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use crate::http_proxy::{HttpProxy, FRONT_SECRET_HEADER};
use crate::store::atomic::{to_json_pretty, write_file_atomic};
use crate::store::registry::{
    load_projects, load_workspaces, try_load_projects, try_load_workspaces, ProjectRecord,
    WorkspaceRecord,
};
use crate::store::Layout;
use crate::supervisor::UpstreamUrl;

/// The worker the registry talks to: its loopback URL and the channel secret.
pub struct NodeLink {
    pub secret: String,
    pub upstream: UpstreamUrl,
    pub proxy: HttpProxy,
}

struct State {
    /// The last Node outbox entry applied.
    after: i64,
    /// The worker `after` counts for; a new worker numbers from one again.
    worker: Option<String>,
}

pub struct Registry {
    layout: Layout,
    node: Option<NodeLink>,
    state: tokio::sync::Mutex<State>,
}

static GLOBAL: OnceLock<Arc<Registry>> = OnceLock::new();

/// Installs the process registry (main, when native workspaces are on).
pub fn install(registry: Arc<Registry>) {
    let _ = GLOBAL.set(registry);
}

/// The process registry, if this front owns the registry files.
pub fn global() -> Option<Arc<Registry>> {
    GLOBAL.get().cloned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum File {
    Projects,
    Workspaces,
}

impl Registry {
    pub fn new(home: &Path, node: Option<NodeLink>) -> Self {
        Self {
            layout: Layout::new(home),
            node,
            state: tokio::sync::Mutex::new(State {
                after: 0,
                worker: None,
            }),
        }
    }

    pub fn workspaces(&self) -> Vec<WorkspaceRecord> {
        load_workspaces(&self.layout.workspaces_file())
    }

    pub fn projects(&self) -> Vec<ProjectRecord> {
        load_projects(&self.layout.projects_file())
    }

    /// Applies `update` to the workspace records and writes them if anything changed.
    pub async fn mutate_workspaces<R>(
        &self,
        update: impl FnOnce(&mut Vec<WorkspaceRecord>) -> R,
    ) -> std::io::Result<R> {
        let mut state = self.state.lock().await;
        self.drain(&mut state, Duration::ZERO).await;
        let path = self.layout.workspaces_file();
        let mut records = try_load_workspaces(&path)?;
        let before = records.clone();
        let result = update(&mut records);
        if records != before {
            write_records(&path, &records)?;
        }
        Ok(result)
    }

    /// Applies `update` to the project records and writes them if anything changed.
    pub async fn mutate_projects<R>(
        &self,
        update: impl FnOnce(&mut Vec<ProjectRecord>) -> R,
    ) -> std::io::Result<R> {
        let mut state = self.state.lock().await;
        self.drain(&mut state, Duration::ZERO).await;
        let path = self.layout.projects_file();
        let mut records = try_load_projects(&path)?;
        let before = records.clone();
        let result = update(&mut records);
        if records != before {
            write_records(&path, &records)?;
        }
        Ok(result)
    }

    pub fn home(&self) -> &Path {
        self.layout.home()
    }

    /// `$FROGG_HOME/server-id`, which `deriveProjectKey` folds into local keys.
    pub fn server_id(&self) -> Option<String> {
        std::fs::read_to_string(self.layout.home().join("server-id"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// Whether there is a worker at all, up or not.
    pub fn expects_node(&self) -> bool {
        self.node.is_some()
    }

    /// Whether a worker is linked (false in unit tests and before Node is up).
    pub fn has_node(&self) -> bool {
        self.node
            .as_ref()
            .is_some_and(|n| n.upstream.borrow().is_some())
    }

    /// One `/internal/front/workspace-runtime` op: runtime state Node still owns
    /// (descriptors, the archiving marker, setup, Node terminals and agents, git
    /// caches). None when the worker is unreachable or refused the op.
    pub async fn runtime(&self, body: Value) -> Option<Value> {
        if let Some(reply) = self.runtime_native(&body) {
            return Some(reply);
        }
        let node = self.node.as_ref()?;
        let url = node.upstream.borrow().clone()?;
        let (status, reply) = node
            .proxy
            .post_json_timeout(
                &url,
                "/internal/front/workspace-runtime",
                (FRONT_SECRET_HEADER, &node.secret),
                &body,
                Duration::from_secs(600),
            )
            .await?;
        if status != 200 {
            tracing::warn!(status, op = %body["op"], "workspace runtime op failed");
            return None;
        }
        Some(reply)
    }

    /// The ops the native workspace directory answers or follows (`directory.rs`):
    /// the archiving marker is its own; update fan-outs and git refreshes nudge it
    /// and still reach Node for its own caches. None: Node answers.
    fn runtime_native(&self, body: &Value) -> Option<Value> {
        let dir = super::directory::global()?;
        let ids = || -> Vec<String> {
            body["workspaceIds"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        match body["op"].as_str()? {
            "archiving" => {
                dir.set_archiving(&ids(), body["archivingAt"].as_str());
                return Some(json!({ "ok": true }));
            }
            "emit-workspaces" | "fanout" => super::directory::nudge(ids()),
            "recovered" => {
                super::directory::nudge(body["workspaceId"].as_str().map(str::to_string))
            }
            "snapshot" | "invalidate" => {
                if let Some(cwd) = body["cwd"].as_str() {
                    super::git_runtime::refresh(cwd);
                }
            }
            _ => {}
        }
        None
    }

    /// Has Node reload the files and publish what changed. Waits for it, so the
    /// workspace updates are out before the caller moves on.
    pub async fn notify_node(&self) {
        super::directory::nudge_all();
        let Some(node) = self.node.as_ref() else {
            return;
        };
        let Some(url) = node.upstream.borrow().clone() else {
            return;
        };
        let _ = node
            .proxy
            .post_json(
                &url,
                "/internal/front/registry-changed",
                (FRONT_SECRET_HEADER, &node.secret),
                &json!({}),
            )
            .await;
    }

    /// [`Registry::notify_node`], naming workspaces created for a first agent so
    /// Node publishes them as running (`expectsInitialAgent`).
    pub async fn notify_node_created(&self, expects_initial_agent: &[String]) {
        if let Some(dir) = super::directory::global() {
            dir.expect_running(expects_initial_agent);
            super::directory::nudge_all();
        }
        let body = json!({ "expectsInitialAgent": expects_initial_agent });
        let _ = self
            .node_post("/internal/front/registry-changed", &body)
            .await;
    }

    /// Posts `body` to a front-channel endpoint of the worker; its JSON reply.
    pub async fn node_post(&self, path: &str, body: &Value) -> Option<Value> {
        let node = self.node.as_ref()?;
        let url = node.upstream.borrow().clone()?;
        node.proxy
            .post_json(&url, path, (FRONT_SECRET_HEADER, &node.secret), body)
            .await
            .filter(|(status, _)| *status == 200)
            .map(|(_, body)| body)
    }

    /// Fetches Node's queued changes (waiting up to `wait` for one) and applies
    /// those not applied yet. False when the worker could not be reached.
    async fn drain(&self, state: &mut State, wait: Duration) -> bool {
        let Some(node) = self.node.as_ref() else {
            return false;
        };
        let Some(url) = node.upstream.borrow().clone() else {
            return false;
        };
        if state.worker.as_deref() != Some(url.as_str()) {
            state.after = 0;
            state.worker = Some(url.clone());
        }
        let header = (FRONT_SECRET_HEADER, node.secret.as_str());
        let path = format!(
            "/internal/front/registry?after={}&wait={}",
            state.after,
            wait.as_millis()
        );
        let Some(body) = node.proxy.get_json(&url, &path, header).await else {
            return false;
        };
        let writes = body
            .get("writes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if writes
            .iter()
            .any(|w| w.get("seq").and_then(Value::as_i64).unwrap_or(0) < state.after)
        {
            // The worker restarted behind the same address.
            state.after = 0;
        }
        for write in writes {
            let seq = write.get("seq").and_then(Value::as_i64).unwrap_or(0);
            if seq <= state.after {
                continue;
            }
            let error = self.apply_node_write(&write).err();
            if let Some(error) = &error {
                tracing::error!(seq, %error, "failed to apply a workspace registry write");
            }
            state.after = seq;
            super::directory::nudge_all();
            let _ = node
                .proxy
                .post_json(
                    &url,
                    "/internal/front/registry-ack",
                    header,
                    &json!({ "seq": seq, "error": error }),
                )
                .await;
        }
        true
    }

    fn apply_node_write(&self, write: &Value) -> Result<(), String> {
        let file = match write.get("file").and_then(Value::as_str) {
            Some("projects") => File::Projects,
            Some("workspaces") => File::Workspaces,
            other => return Err(format!("unknown registry file {other:?}")),
        };
        let upserts = write
            .get("upserts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let removes: Vec<String> = write
            .get("removes")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        match file {
            File::Projects => {
                let path = self.layout.projects_file();
                let mut records = try_load_projects(&path).map_err(|e| e.to_string())?;
                apply_changes(&mut records, upserts, &removes, |r: &ProjectRecord| {
                    r.project_id.clone()
                })?;
                write_records(&path, &records).map_err(|e| e.to_string())
            }
            File::Workspaces => {
                let path = self.layout.workspaces_file();
                let mut records = try_load_workspaces(&path).map_err(|e| e.to_string())?;
                apply_changes(&mut records, upserts, &removes, |r: &WorkspaceRecord| {
                    r.workspace_id.clone()
                })?;
                write_records(&path, &records).map_err(|e| e.to_string())
            }
        }
    }
}

/// Node's `Map` semantics: an upsert of a known id keeps its place, a new id is
/// appended, a remove drops it. All records parse before any is applied.
fn apply_changes<T: DeserializeOwned>(
    records: &mut Vec<T>,
    upserts: Vec<Value>,
    removes: &[String],
    id: impl Fn(&T) -> String,
) -> Result<(), String> {
    let parsed = upserts
        .into_iter()
        .map(serde_json::from_value::<T>)
        .collect::<Result<Vec<T>, _>>()
        .map_err(|e| format!("invalid registry record: {e}"))?;
    for record in parsed {
        let key = id(&record);
        match records.iter().position(|r| id(r) == key) {
            Some(i) => records[i] = record,
            None => records.push(record),
        }
    }
    records.retain(|r| !removes.contains(&id(r)));
    Ok(())
}

/// `writeJsonFileAtomic(path, records)`: the whole array, two-space indented.
fn write_records<T: Serialize>(path: &Path, records: &[T]) -> std::io::Result<()> {
    let value = serde_json::to_value(records).map_err(std::io::Error::other)?;
    write_file_atomic(path, to_json_pretty(&value).as_bytes())
}

/// Drains Node's registry outbox for as long as the process runs.
pub fn spawn(registry: Arc<Registry>) {
    tokio::spawn(async move {
        loop {
            // Long-poll without the lock, then apply under it; `drain` skips
            // anything a native mutation applied meanwhile.
            let reachable = {
                let Some(node) = registry.node.as_ref() else {
                    return;
                };
                let url = node.upstream.borrow().clone();
                match url {
                    None => false,
                    Some(url) => {
                        let after = registry.state.lock().await.after;
                        let header = (FRONT_SECRET_HEADER, node.secret.as_str());
                        node.proxy
                            .get_json(
                                &url,
                                &format!("/internal/front/registry?after={after}&wait=5000"),
                                header,
                            )
                            .await
                            .is_some()
                    }
                }
            };
            if !reachable {
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
            let mut state = registry.state.lock().await;
            registry.drain(&mut state, Duration::ZERO).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(id: &str, title: Option<&str>) -> Value {
        json!({"workspaceId":id,"projectId":"p","cwd":format!("/w/{id}"),"kind":"directory",
            "displayName":id,"title":title,"branch":null,"worktreeRoot":null,"baseBranch":null,
            "isFroggOwnedWorktree":false,"mainRepoRoot":null,"createdAt":"c","updatedAt":"u",
            "archivedAt":null,"autoArchivedChangeRequestUrl":null,"pinnedAt":null})
    }

    #[test]
    fn changes_follow_map_order_and_round_trip_bytes() {
        let mut records: Vec<WorkspaceRecord> = vec![
            serde_json::from_value(workspace("a", None)).unwrap(),
            serde_json::from_value(workspace("b", None)).unwrap(),
        ];
        apply_changes(
            &mut records,
            vec![workspace("c", None), workspace("a", Some("T"))],
            &["b".to_string()],
            |r: &WorkspaceRecord| r.workspace_id.clone(),
        )
        .unwrap();
        let ids: Vec<_> = records.iter().map(|r| r.workspace_id.as_str()).collect();
        assert_eq!(ids, ["a", "c"]);
        assert_eq!(records[0].title.as_deref(), Some("T"));
        // What JSON.stringify(records, null, 2) writes for the same records.
        let expected =
            serde_json::to_string_pretty(&json!([workspace("a", Some("T")), workspace("c", None)]))
                .unwrap();
        let actual = to_json_pretty(&serde_json::to_value(&records).unwrap());
        assert_eq!(actual, expected);
    }

    #[test]
    fn an_invalid_record_applies_nothing() {
        let mut records: Vec<WorkspaceRecord> =
            vec![serde_json::from_value(workspace("a", None)).unwrap()];
        let err = apply_changes(
            &mut records,
            vec![workspace("b", None), json!({"workspaceId":"x"})],
            &[],
            |r: &WorkspaceRecord| r.workspace_id.clone(),
        );
        assert!(err.is_err());
        assert_eq!(records.len(), 1);
    }

    #[tokio::test]
    async fn an_unreadable_registry_is_never_written_over() {
        let home = crate::workspaces::testutil::temp_dir();
        let registry = Registry::new(&home, None);
        let path = Layout::new(&home).workspaces_file();
        let add = |id: &'static str| {
            move |records: &mut Vec<WorkspaceRecord>| {
                records.push(serde_json::from_value(workspace(id, None)).unwrap())
            }
        };
        registry.mutate_workspaces(add("a")).await.unwrap();
        registry.mutate_workspaces(add("b")).await.unwrap();
        assert_eq!(registry.workspaces().len(), 2);
        assert!(crate::store::registry::ensure_readable(&home).is_ok());

        let text = std::fs::read_to_string(&path).unwrap();
        let cut = &text[..text.len() - 20];
        std::fs::write(&path, cut).unwrap();
        let error = registry.mutate_workspaces(add("c")).await.unwrap_err();
        assert!(error.to_string().contains("workspaces.json"), "{error}");
        let write = json!({ "file": "workspaces", "upserts": [workspace("d", None)] });
        assert!(registry.apply_node_write(&write).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), cut);
        // Readers keep seeing what was there, and nothing is cleaned up on that basis.
        assert_eq!(registry.workspaces().len(), 2);
        assert!(crate::store::registry::ensure_readable(&home).is_err());

        // A folder in its place stands in for any other read error.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(registry.mutate_workspaces(add("c")).await.is_err());
        std::fs::remove_dir(&path).unwrap();

        std::fs::write(&path, &text).unwrap();
        registry.mutate_workspaces(add("c")).await.unwrap();
        assert_eq!(registry.workspaces().len(), 3);
        // A deleted file is an empty registry.
        std::fs::remove_file(&path).unwrap();
        assert!(registry.workspaces().is_empty());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn native_mutations_write_only_on_change() {
        let home = crate::workspaces::testutil::temp_dir();
        let registry = Registry::new(&home, None);
        let path = Layout::new(&home).workspaces_file();
        registry
            .mutate_workspaces(|records| {
                records.push(serde_json::from_value(workspace("a", None)).unwrap())
            })
            .await
            .unwrap();
        let written = std::fs::metadata(&path).unwrap().modified().unwrap();
        registry.mutate_workspaces(|_| ()).await.unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            written
        );
        assert_eq!(registry.workspaces().len(), 1);
        std::fs::remove_dir_all(home).unwrap();
    }
}
