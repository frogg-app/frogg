//! The active host's directory (ui-next `sessions/directory.ts`, loading half): projects,
//! workspaces (labels, pins, chats) and the label catalog, plus the RPC actions the session list
//! and New session run against it.
//!
//! The store is a lazily built singleton (`projects::get()`) so it needs no slot in `AppState`.
//! It reloads whenever the active host comes online and clears on a host switch.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use frogg_client_core::protocol::inbound;
use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::sessions::SessionExt;
use super::Conn;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Project {
    #[serde(rename = "projectId")]
    pub project_id: String,
    #[serde(rename = "projectKey", default)]
    pub project_key: Option<String>,
    #[serde(rename = "projectDisplayName", default)]
    pub project_display_name: String,
    #[serde(rename = "projectCustomName", default)]
    pub project_custom_name: Option<String>,
    #[serde(rename = "projectRootPath", default)]
    pub project_root_path: String,
    #[serde(rename = "projectKind", default)]
    pub project_kind: Option<String>,
    #[serde(default)]
    pub chats: Option<bool>,
}

impl Project {
    pub fn name(&self) -> String {
        self.project_custom_name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| self.project_display_name.clone())
    }

    pub fn is_git(&self) -> bool {
        self.project_kind.as_deref() == Some("git")
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Workspace {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    #[serde(rename = "projectId", default, deserialize_with = "opt_id_string")]
    pub project_id: Option<String>,
    #[serde(default, deserialize_with = "null_vec")]
    pub labels: Vec<String>,
    #[serde(rename = "pinnedAt", default)]
    pub pinned_at: Option<String>,
    #[serde(default)]
    pub chat: Option<bool>,
    #[serde(rename = "diffStat", default)]
    pub diff_stat: Option<DiffStat>,
    #[serde(rename = "workspaceDirectory", default)]
    pub directory: Option<String>,
    #[serde(rename = "workspaceKind", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "createdAt", default)]
    pub created_at: Option<String>,
}

/// A workspace checkout's uncommitted change size.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct DiffStat {
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabelDef {
    pub name: String,
    pub color: String,
}

fn id_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::String(s) => s,
        other => other.to_string(),
    })
}

fn opt_id_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::Null => None,
        Value::String(s) => Some(s),
        other => Some(other.to_string()),
    })
}

fn null_vec<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(d)?.unwrap_or_default())
}

#[derive(Clone, Copy)]
pub struct Directory {
    pub loaded: RwSignal<bool>,
    pub error: RwSignal<Option<String>>,
    /// Projects, chats project left out.
    pub projects: RwSignal<Vec<Project>>,
    pub chats_project_id: RwSignal<Option<String>>,
    pub workspaces: RwSignal<HashMap<String, Workspace>>,
    pub labels: RwSignal<Vec<LabelDef>>,
    /// Pinned workspaces by host id, for every host seen online: the session list spans hosts,
    /// and a pin must not drop out while another host becomes the active one.
    pub pins: RwSignal<HashMap<String, HashSet<String>>>,
}

thread_local! {
    static DIR: Cell<Option<Directory>> = const { Cell::new(None) };
}

/// The directory store, built (and wired to the active host) on first use.
pub fn get() -> Directory {
    if let Some(d) = DIR.with(Cell::get) {
        return d;
    }
    let owner = crate::state::app_root();
    let d = owner.with(Directory::build);
    std::mem::forget(owner);
    DIR.with(|c| c.set(Some(d)));
    d
}

impl Directory {
    fn build() -> Self {
        let d = Self {
            loaded: RwSignal::new(false),
            error: RwSignal::new(None),
            projects: RwSignal::new(Vec::new()),
            chats_project_id: RwSignal::new(None),
            workspaces: RwSignal::new(HashMap::new()),
            labels: RwSignal::new(Vec::new()),
            pins: RwSignal::new(HashMap::new()),
        };
        let app = super::get();
        // Host switch clears; the active host coming online loads.
        Effect::new(move |prev: Option<(Option<String>, bool)>| {
            let host = app.hosts.active_id.get();
            let online = app.conn.active_link().conn == Conn::Online;
            let (prev_host, prev_online) = prev.clone().unwrap_or((None, false));
            if prev.is_some() && prev_host != host {
                d.clear();
            }
            if online && (!prev_online || prev_host != host) {
                d.reload();
            }
            (host, online)
        });
        // The other hosts' pins load once each time one comes online.
        Effect::new(move |prev: Option<HashSet<String>>| {
            let active = app.hosts.active_id.get();
            let online: HashSet<String> = app
                .hosts
                .hosts
                .get()
                .into_iter()
                .map(|h| h.id)
                .filter(|id| app.conn.link(id).conn == Conn::Online)
                .collect();
            for host in &online {
                if Some(host) == active.as_ref() || prev.as_ref().is_some_and(|p| p.contains(host))
                {
                    continue;
                }
                let Some(c) = app.conn.client_of(host) else {
                    continue;
                };
                let host = host.clone();
                spawn_local(async move {
                    if let Ok(map) = fetch_workspaces(&c).await {
                        d.keep_pins(host, &map);
                    }
                });
            }
            online
        });
        // A session in a workspace not seen yet means a new workspace: refetch, coalesced.
        let pending = StoredValue::new(false);
        Effect::new(move |_| {
            let sessions = app.sessions();
            if !d.loaded.get_untracked() || pending.get_value() {
                return;
            }
            let unknown = d.workspaces.with_untracked(|w| {
                sessions
                    .iter()
                    .filter_map(|s| s.workspace_id())
                    .any(|id| !w.contains_key(&id))
            });
            if unknown {
                pending.set_value(true);
                set_timeout(
                    move || {
                        pending.set_value(false);
                        spawn_local(async move {
                            if let Ok(c) = need() {
                                let _ = d.load_workspaces(&c).await;
                            }
                        });
                    },
                    Duration::from_millis(600),
                );
            }
        });
        d
    }

    fn clear(&self) {
        self.loaded.set(false);
        self.error.set(None);
        self.projects.set(Vec::new());
        self.chats_project_id.set(None);
        self.workspaces.set(HashMap::new());
        self.labels.set(Vec::new());
    }

    /// Loads projects, workspaces and labels from the active host.
    pub fn reload(&self) {
        let d = *self;
        spawn_local(async move {
            let Ok(c) = need() else { return };
            let res = async {
                let projects = list_projects_on(&c).await?;
                let labels = c
                    .list_workspace_labels("rs-session-list", None)
                    .await
                    .ok()
                    .and_then(|r| conv::<Vec<LabelDef>>(&r.labels).ok())
                    .unwrap_or_default();
                d.load_workspaces(&c).await?;
                Ok::<_, String>((projects, labels))
            }
            .await;
            match res {
                Ok((projects, labels)) => {
                    d.chats_project_id.set(
                        projects
                            .iter()
                            .find(|p| p.chats == Some(true))
                            .map(|p| p.project_id.clone()),
                    );
                    d.projects.set(
                        projects
                            .into_iter()
                            .filter(|p| p.chats != Some(true))
                            .collect(),
                    );
                    d.labels.set(labels);
                    d.error.set(None);
                }
                Err(e) => d.error.set(Some(e)),
            }
            d.loaded.set(true);
        });
    }

    async fn load_workspaces(&self, c: &DaemonClient) -> Result<(), String> {
        let host = super::get().hosts.active_id.get_untracked();
        let map = fetch_workspaces(c).await?;
        if let Some(host) = host {
            self.keep_pins(host, &map);
        }
        self.workspaces.set(map);
        Ok(())
    }

    fn keep_pins(&self, host: String, workspaces: &HashMap<String, Workspace>) {
        let pins = pinned_ids(workspaces);
        self.pins.update(|p| {
            p.insert(host, pins);
        });
    }

    pub fn workspace(&self, id: Option<&str>) -> Option<Workspace> {
        let id = id?;
        self.workspaces.with(|w| w.get(id).cloned())
    }

    pub fn label_color(&self, name: &str) -> Option<String> {
        self.labels
            .with(|l| l.iter().find(|x| x.name == name).map(|x| x.color.clone()))
    }

    /// Assigns or removes a label on a workspace, creating the label when new.
    pub async fn set_label(
        &self,
        workspace_id: &str,
        label: LabelDef,
        assigned: bool,
    ) -> Result<(), String> {
        let wire: inbound::WorkspaceLabelAssignmentSetRequestLabel = build(json!(label))?;
        let res = need()?
            .set_workspace_label(workspace_id, &wire, assigned)
            .await
            .map_err(err)?;
        let res: Value = conv(&res)?;
        if let Ok(l) = serde_json::from_value::<LabelDef>(res["label"].clone()) {
            self.labels.update(|ls| {
                if !ls.iter().any(|x| x.name == l.name) {
                    ls.push(l);
                }
            });
        }
        let assigned: Vec<String> =
            serde_json::from_value(res["workspaceLabels"].clone()).unwrap_or_default();
        self.workspaces.update(|w| {
            if let Some(x) = w.get_mut(workspace_id) {
                x.labels = assigned;
            }
        });
        Ok(())
    }

    pub async fn set_pinned(&self, workspace_id: &str, pinned: bool) -> Result<(), String> {
        let host = super::get().hosts.active_id.get_untracked();
        let at = need()?
            .set_workspace_pinned(workspace_id, pinned)
            .await
            .map_err(err)?;
        if let Some(host) = host {
            self.pins.update(|p| {
                let p = p.entry(host).or_default();
                if at.is_some() {
                    p.insert(workspace_id.to_owned());
                } else {
                    p.remove(workspace_id);
                }
            });
        }
        self.workspaces.update(|w| {
            if let Some(x) = w.get_mut(workspace_id) {
                x.pinned_at = at;
            }
        });
        Ok(())
    }
}

// ---- helpers ----

async fn fetch_workspaces(c: &DaemonClient) -> Result<HashMap<String, Workspace>, String> {
    let req: inbound::FetchWorkspacesRequest =
        build(json!({ "requestId": "", "page": { "limit": 200 } }))?;
    let res = c.fetch_workspaces(&req).await.map_err(err)?;
    Ok(res
        .entries
        .iter()
        .filter_map(|e| serde_json::from_value::<Workspace>(e.clone()).ok())
        .map(|w| (w.id.clone(), w))
        .collect())
}

fn pinned_ids(workspaces: &HashMap<String, Workspace>) -> HashSet<String> {
    workspaces
        .values()
        .filter(|w| w.pinned_at.is_some())
        .map(|w| w.id.clone())
        .collect()
}

pub fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// The active host's client, or the error the UI shows.
pub fn need() -> Result<DaemonClient, String> {
    super::get()
        .conn
        .client()
        .ok_or_else(|| "Not connected to a host".to_owned())
}

/// Builds a generated wire type from JSON (fills the many optional fields by omission).
pub fn build<T: DeserializeOwned>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(err)
}

/// Re-reads a generated payload as a local struct.
pub fn conv<T: DeserializeOwned>(v: &impl Serialize) -> Result<T, String> {
    serde_json::to_value(v)
        .and_then(serde_json::from_value)
        .map_err(err)
}

pub async fn list_projects_on(c: &DaemonClient) -> Result<Vec<Project>, String> {
    let r = c.list_projects(None).await.map_err(err)?;
    let v: Value = conv(&r)?;
    Ok(v["projects"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|p| serde_json::from_value(p.clone()).ok())
                .collect()
        })
        .unwrap_or_default())
}

// ---- actions ----

pub async fn rename_session(agent_id: &str, name: &str) -> Result<(), String> {
    need()?
        .update_agent(agent_id, Some(name), None)
        .await
        .map_err(err)
}

/// The agent's workspace id when no other live session on `host` shares it.
fn last_live_workspace(host: &str, agent_id: &str) -> Option<String> {
    use super::sessions::SessionExt;
    super::get().agents.by_host.with_untracked(|m| {
        let sessions = m.get(host)?;
        let ws = sessions.get(agent_id)?.workspace_id()?;
        let others_live = sessions.values().any(|s| {
            s.agent.id != agent_id
                && s.agent.archived_at.is_none()
                && s.workspace_id().as_deref() == Some(ws.as_str())
        });
        (!others_live).then_some(ws)
    })
}

/// Archives `workspace` after its last agent was archived; a failure only costs disk.
async fn archive_workspace_quietly(client: &DaemonClient, workspace: Option<String>) {
    if let Some(ws) = workspace {
        if let Err(e) = client.archive_workspace(&ws).await {
            leptos::logging::warn!("archive workspace {ws}: {e}");
        }
    }
}

/// Archives a session. When it was the workspace's last live agent, the workspace is archived
/// too (D1), so the daemon releases the checkout's build output instead of leaving a "ghost"
/// workspace holding disk.
pub async fn archive_session(agent_id: &str) -> Result<(), String> {
    let client = need()?;
    let app = super::get();
    let host = app.hosts.active_id.get_untracked();
    let workspace = host.as_ref().and_then(|h| last_live_workspace(h, agent_id));
    client.archive_agent(agent_id).await.map_err(err)?;
    archive_workspace_quietly(&client, workspace).await;
    if let Some(host) = host {
        app.agents.by_host.update(|m| {
            if let Some(s) = m.get_mut(&host) {
                s.remove(agent_id);
            }
        });
    }
    Ok(())
}

/// Archives optimistically: the session leaves the lists (and the view, if open) at once and
/// the daemon call finishes in the background. On failure the session comes back and an error
/// toast says why.
pub fn archive_session_optimistic(agent_id: &str) {
    let app = super::get();
    let client = match need() {
        Ok(c) => c,
        Err(e) => {
            push_archive_error(e);
            return;
        }
    };
    let Some(host) = app.hosts.active_id.get_untracked() else {
        return;
    };
    let id = agent_id.to_owned();
    if app.ui.selected.get_untracked().as_deref() == Some(id.as_str()) {
        app.ui.select(None);
    }
    // Read before begin_archive drops the session from the list. When this was the
    // workspace's last live agent the workspace is archived too, so it doesn't linger as a
    // "ghost" holding its worktree (#147).
    let workspace = last_live_workspace(&host, &id);
    let removed = app.agents.begin_archive(&host, &id);
    spawn_local(async move {
        match client.archive_agent(&id).await {
            Ok(_) => {
                app.agents.end_archive(&host, &id, None);
                archive_workspace_quietly(&client, workspace).await;
            }
            // The daemon no longer knows this agent: archiving is moot, so drop the stale
            // row instead of restoring it with an error the user can't act on.
            Err(e) if err(&e).contains("Agent not found") => {
                app.agents.end_archive(&host, &id, None);
                archive_workspace_quietly(&client, workspace).await;
            }
            Err(e) => {
                app.agents.end_archive(&host, &id, removed);
                push_archive_error(err(e));
            }
        }
    });
}

fn push_archive_error(e: String) {
    use crate::shell::toast::{Toast, ToastKind};
    super::get()
        .toasts
        .push(Toast::new(ToastKind::Error, "Archive failed").detail(e));
}

/// Approves (or denies) a pending permission in place.
/// The `response` body of an `agent_permission_response`. Optional fields are omitted, never
/// sent as `null`: the daemon validates `selectedActionId` / `message` as `undefined | string`
/// and silently drops the whole message when either is `null`.
pub fn permission_response(allow: bool, action: Option<&str>, message: Option<&str>) -> Value {
    let mut r = serde_json::Map::new();
    r.insert(
        "behavior".into(),
        json!(if allow { "allow" } else { "deny" }),
    );
    if let Some(a) = action {
        r.insert("selectedActionId".into(), json!(a));
    }
    if let Some(m) = message.or((!allow).then_some("Denied from Frogg")) {
        r.insert("message".into(), json!(m));
    }
    Value::Object(r)
}

/// Answers a pending permission. Shared by the session row's inline approve and the chat card.
pub fn respond_permission(agent_id: &str, request_id: &str, response: Value) -> Result<(), String> {
    need()?
        .respond_to_permission(agent_id, request_id, response)
        .map_err(err)
}

pub fn answer_permission(agent_id: &str, request_id: &str, allow: bool) -> Result<(), String> {
    respond_permission(agent_id, request_id, permission_response(allow, None, None))
}

pub async fn clear_attention(ids: Vec<String>) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    need()?.clear_agent_attention(&ids).await.map_err(err)
}

/// Adds a folder as a project on `c`'s host, then reloads the directory if that is the active one.
/// Returns the new project's id when the daemon names it.
pub async fn add_project(c: &DaemonClient, cwd: &str) -> Result<Option<String>, String> {
    let r = c.add_project(cwd).await.map_err(err)?;
    let id = project_id_of_response(&conv(&r)?)?;
    get().reload();
    Ok(id)
}

/// Gives a project its own display name (empty clears it), then reloads the directory.
pub async fn rename_project(c: &DaemonClient, project_id: &str, name: &str) -> Result<(), String> {
    let name = name.trim();
    let r = c
        .rename_project(project_id, Some(name).filter(|n| !n.is_empty()))
        .await
        .map_err(err)?;
    if let Some(e) = r.error {
        return Err(e);
    }
    get().reload();
    Ok(())
}

/// The new project's id out of an add / create / clone response, or its error.
fn project_id_of_response(v: &Value) -> Result<Option<String>, String> {
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        return Err(e.to_owned());
    }
    Ok(v["project"]["projectId"].as_str().map(str::to_owned))
}

/// Creates `name` inside `parent` on `c`'s host and registers it as a project.
pub async fn create_project(
    c: &DaemonClient,
    parent: &str,
    name: &str,
) -> Result<Option<String>, String> {
    let r = c
        .create_project_directory(parent, name.trim())
        .await
        .map_err(err)?;
    let id = project_id_of_response(&conv(&r)?)?;
    get().reload();
    Ok(id)
}

/// Clones `repo` into a new folder under `parent` on `c`'s host and registers it as a project.
pub async fn clone_project(
    c: &DaemonClient,
    repo: &str,
    parent: &str,
) -> Result<Option<String>, String> {
    let repo = repo.trim();
    let r = c
        .clone_project(repo, clone_protocol(repo), parent)
        .await
        .map_err(err)?;
    let id = project_id_of_response(&conv(&r)?)?;
    get().reload();
    Ok(id)
}

/// Removes a project from the host (its sessions are archived; files stay), then reloads.
pub async fn remove_project(c: &DaemonClient, project_id: &str) -> Result<(), String> {
    let r = c.remove_project(project_id).await.map_err(err)?;
    if let Some(e) = r.error {
        return Err(e);
    }
    if !r.accepted {
        return Err("The host declined to remove the project".into());
    }
    get().reload();
    Ok(())
}

/// The daemon needs a protocol for `owner/repo` shorthand; full remotes carry their own.
pub fn clone_protocol(repo: &str) -> Option<&'static str> {
    let r = repo.trim();
    let remote = r.contains("://") || r.starts_with("git@") || r.contains(':');
    (!remote).then_some("https")
}

/// The folder a clone of `repo` lands in (its last path segment, `.git` dropped); None when
/// `repo` is not a usable remote or `owner/repo`.
pub fn clone_folder_name(repo: &str) -> Option<String> {
    let r = repo.trim().trim_end_matches('/');
    if r.is_empty() || r.chars().any(char::is_whitespace) {
        return None;
    }
    let remote = r.contains("://") || r.contains(':');
    if !remote && r.split('/').count() != 2 {
        return None;
    }
    let last = r.rsplit(['/', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    let ok = !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    ok.then(|| name.to_owned())
}

/// Why a new folder name is unusable, as an i18n key; None when it is fine.
pub fn folder_name_problem(name: &str) -> Option<&'static str> {
    let n = name.trim();
    if n.is_empty() {
        Some("proj.add.err_name_empty")
    } else if n == "." || n == ".." || n.contains(['/', '\\']) {
        Some("proj.add.err_name_bad")
    } else {
        None
    }
}

/// Projects that list with no sessions of their own: in `scope` ("all" or one project id),
/// in the given order, skipping any `has_sessions` claims.
pub fn sessionless<'a>(
    projects: &'a [Project],
    scope: &str,
    has_sessions: impl Fn(&str) -> bool,
) -> Vec<&'a Project> {
    projects
        .iter()
        .filter(|p| scope == "all" || scope == p.project_id)
        .filter(|p| !has_sessions(&p.project_id))
        .collect()
}

/// The active host's project with this id (reactive).
/// The workspace a project row stands for: the one whose working directory is the project
/// root (its main checkout). Worktrees are workspaces of their own; their sessions' rows carry
/// their IDs. None when the project has no root checkout workspace.
pub fn root_workspace<'a>(
    p: &Project,
    ws: impl IntoIterator<Item = &'a Workspace>,
) -> Option<Workspace> {
    let root = p.project_root_path.trim_end_matches(['/', '\\']);
    // The daemon can hold several workspaces on one directory (sessions started there); the
    // project's own is the first created, so every surface names the same one.
    ws.into_iter()
        .filter(|w| w.project_id.as_deref() == Some(p.project_id.as_str()))
        .filter(|w| {
            w.directory
                .as_deref()
                .is_some_and(|d| d.trim_end_matches(['/', '\\']) == root)
        })
        .min_by(|a, b| {
            let key = |w: &Workspace| (w.created_at.is_none(), w.created_at.clone(), w.id.clone());
            key(a).cmp(&key(b))
        })
        .cloned()
}

pub fn project(id: &str) -> Option<Project> {
    get()
        .projects
        .with(|ps| ps.iter().find(|p| p.project_id == id).cloned())
}

/// The project the session list is scoped to, when it is one (not all, chats or history).
pub fn focused() -> Option<Project> {
    let scope = super::sessions::get().scope.get();
    if matches!(scope.as_str(), "all" | "chats" | "archived") {
        return None;
    }
    project(&scope)
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirEntry {
    pub name: String,
    pub path: String,
}

/// A host folder's subfolders, plus the folder's absolute path as the host spells it.
pub async fn list_dir(c: &DaemonClient, dir: &str) -> Result<(String, Vec<DirEntry>), String> {
    let v = c.list_directory(dir, ".").await.map_err(err)?;
    let path = v
        .get("absolutePath")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .unwrap_or(dir)
        .to_owned();
    let windows = super::sessions::paths::is_windows(&path);
    let mut out: Vec<DirEntry> = v
        .get("entries")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|e| e.get("kind").and_then(Value::as_str) == Some("directory"))
                .filter_map(|e| e.get("name").and_then(Value::as_str))
                .filter(|n| {
                    !n.starts_with('.') && !(windows && super::sessions::paths::is_system_folder(n))
                })
                .map(|n| DirEntry {
                    name: n.to_owned(),
                    path: super::sessions::paths::join(&path, n),
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|a| a.name.to_lowercase());
    Ok((path, out))
}

/// One row of the folder browser: a subfolder (with the daemon's optional probes) or a file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
    pub dir: bool,
    pub size: u64,
    /// Entries inside a subfolder; None when the daemon did not probe it.
    pub child_count: Option<u64>,
    /// Set when the subfolder is a git repo.
    pub git: Option<GitProbe>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GitProbe {
    pub branch: Option<String>,
    pub changed: Option<u64>,
}

impl FolderEntry {
    /// Dot-folders, and Windows system folders, which the hidden toggle reveals.
    pub fn hidden(&self, windows: bool) -> bool {
        self.name.starts_with('.')
            || (windows && super::sessions::paths::is_system_folder(&self.name))
    }
}

/// Parses a probed `file_explorer` listing: folders first, then files, each by name.
pub fn parse_folder(v: &Value, dir: &str) -> (String, Vec<FolderEntry>) {
    let path = v
        .get("absolutePath")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .unwrap_or(dir)
        .to_owned();
    let mut out: Vec<FolderEntry> = v
        .get("entries")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    let name = e.get("name").and_then(Value::as_str)?.to_owned();
                    let dir = e.get("kind").and_then(Value::as_str) == Some("directory");
                    let git = e.get("git").filter(|g| g.is_object()).map(|g| GitProbe {
                        branch: g.get("branch").and_then(Value::as_str).map(str::to_owned),
                        changed: g.get("changed").and_then(Value::as_u64),
                    });
                    Some(FolderEntry {
                        path: super::sessions::paths::join(&path, &name),
                        name,
                        dir,
                        size: e.get("size").and_then(Value::as_u64).unwrap_or(0),
                        child_count: e.get("childCount").and_then(Value::as_u64),
                        git,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    (path, out)
}

/// A host folder's folders and files with git/child-count probes, plus its absolute path.
pub async fn list_folder(
    c: &DaemonClient,
    dir: &str,
) -> Result<(String, Vec<FolderEntry>), String> {
    let v = c.list_directory_probed(dir, ".").await.map_err(err)?;
    Ok(parse_folder(&v, dir))
}

/// The drive roots a Windows host can list.
pub async fn list_drives(c: &DaemonClient) -> Vec<DirEntry> {
    let mut out = Vec::new();
    for l in "CDEFGHIJKLMNOPQRSTUVWXYZAB".chars() {
        let root = format!("{l}:\\");
        if c.list_directory(&root, ".").await.is_ok() {
            out.push(DirEntry {
                name: format!("{l}:"),
                path: root,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub async fn make_dir(c: &DaemonClient, parent: &str, name: &str) -> Result<(), String> {
    let r = c
        .create_project_directory(parent, name)
        .await
        .map_err(err)?;
    let v: Value = conv(&r)?;
    match v.get("error").and_then(Value::as_str) {
        Some(e) => Err(e.to_owned()),
        None => Ok(()),
    }
}

/// An archived session as `fetch_agent_history` lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    pub agent: Value,
    pub project: Option<Value>,
}

impl HistoryEntry {
    pub fn id(&self) -> String {
        self.agent["id"].as_str().unwrap_or_default().to_owned()
    }
    pub fn str(&self, k: &str) -> Option<String> {
        self.agent.get(k).and_then(Value::as_str).map(str::to_owned)
    }
}

/// The History list's orders: `(pref value, label)`. The daemon sorts, so an order holds across
/// every page and not just those loaded.
pub const HISTORY_SORTS: [(&str, &str); 3] = [
    ("recent", "Last active"),
    ("oldest", "Oldest first"),
    ("name", "Name"),
];

/// A History order as `fetch_agent_history` takes it.
fn history_sort(order: &str) -> Value {
    let (key, direction) = match order {
        "oldest" => ("updated_at", "asc"),
        "name" => ("title", "asc"),
        _ => ("updated_at", "desc"),
    };
    json!([{ "key": key, "direction": direction }])
}

/// Archived sessions for the History list in `order`, and the cursor for more.
///
/// The daemon has no archived-only filter: `includeArchived` adds archived agents to the live
/// ones, so a page can hold few or none. Keep paging (bounded) until a page's worth of archived
/// rows is in hand, so History doesn't read "No archived sessions yet" while they exist.
pub async fn fetch_history(
    search: &str,
    order: &str,
    cursor: Option<String>,
) -> Result<(Vec<HistoryEntry>, Option<String>), String> {
    const WANT: usize = 50;
    const MAX_PAGES: usize = 10;
    let client = need()?;
    let mut entries = Vec::new();
    let mut cursor = cursor;
    for _ in 0..MAX_PAGES {
        let mut page = json!({ "limit": 200 });
        if let Some(c) = cursor.take() {
            page["cursor"] = c.into();
        }
        let mut req = json!({
            "requestId": "",
            "filter": { "includeArchived": true },
            "sort": history_sort(order),
            "page": page,
        });
        if !search.is_empty() {
            req["search"] = search.into();
        }
        let req: inbound::FetchAgentHistoryRequest = build(req)?;
        let res = client.fetch_agent_history(&req).await.map_err(err)?;
        let v: Value = conv(&res)?;
        let (mut found, next) = archived_page(&v);
        entries.append(&mut found);
        cursor = next;
        if cursor.is_none() || entries.len() >= WANT {
            break;
        }
    }
    Ok((entries, cursor))
}

/// One `fetch_agent_history` page: its archived entries and the next cursor, if any.
fn archived_page(v: &Value) -> (Vec<HistoryEntry>, Option<String>) {
    let entries = v["entries"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|e| !e["agent"]["archivedAt"].is_null())
                .map(|e| HistoryEntry {
                    agent: e["agent"].clone(),
                    project: Some(e["project"].clone()).filter(|p| !p.is_null()),
                })
                .collect()
        })
        .unwrap_or_default();
    let next = if v["pageInfo"]["hasMore"].as_bool() == Some(true) {
        v["pageInfo"]["nextCursor"].as_str().map(str::to_owned)
    } else {
        None
    };
    (entries, next)
}

/// What has to happen to a chat's workspace before the chat itself is unarchived.
#[derive(Debug, PartialEq)]
enum Folder {
    Ready,
    Recreate,
    Gone(&'static str),
}

/// Reads a `workspace.recovery.inspect` state.
fn folder_of(state: &Value) -> Folder {
    match (state["kind"].as_str(), state["reason"].as_str()) {
        (Some("recoverable"), _) if state["action"] == "restore" => Folder::Recreate,
        (Some("unavailable"), Some("worktree_branch_missing")) => Folder::Gone(
            "Its worktree was removed and no branch was recorded, so it cannot be recreated. You can still read the chat.",
        ),
        (Some("unavailable"), Some("workspace_directory_missing" | "project_directory_missing")) => {
            Folder::Gone("Its folder no longer exists on the host. You can still read the chat.")
        }
        _ => Folder::Ready,
    }
}

/// Unarchives a chat on the daemon, first recreating its worktree when that was removed.
async fn unarchive(id: &str, workspace: Option<&str>) -> Result<(), String> {
    let client = need()?;
    if let Some(w) = workspace {
        // A host that cannot say is asked to unarchive the chat all the same.
        if let Ok(state) = client.inspect_workspace_recovery(w).await {
            match folder_of(&state) {
                Folder::Ready => {}
                Folder::Recreate => client.restore_workspace(w).await.map_err(err)?,
                Folder::Gone(why) => return Err(why.into()),
            }
        }
    }
    // Refreshing an archived agent unarchives it on the daemon.
    client.refresh_agent(id).await.map_err(err)?;
    Ok(())
}

/// Unarchives a chat that is open (from Search); it joins the session list again.
pub async fn unarchive_open(host: &str, s: &super::Session) -> Result<(), String> {
    let id = &s.agent.id;
    unarchive(id, s.agent.raw["workspaceId"].as_str()).await?;
    super::get().agents.by_host.update(|m| {
        if let Some(s) = m.get_mut(host).and_then(|l| l.get_mut(id)) {
            s.agent.archived_at = None;
        }
    });
    Ok(())
}

/// Whether an archived workspace still has to be restored, from its recovery state; an error says
/// why it cannot be.
fn needs_restore(state: &Value) -> Result<bool, String> {
    match folder_of(state) {
        Folder::Gone(why) => Err(why.into()),
        // Someone restored it meanwhile: it only has to be opened.
        _ => Ok(state["reason"] != "workspace_not_archived"),
    }
}

/// The chat to open for a restored workspace: `wanted`, or with `any` the one used last when
/// that is not there.
fn chat_of(
    sessions: &HashMap<String, super::Session>,
    workspace: &str,
    wanted: Option<&str>,
    any: bool,
) -> Option<String> {
    let live = |s: &&super::Session| s.agent.archived_at.is_none();
    if let Some(s) = wanted.and_then(|id| sessions.get(id)).filter(live) {
        return Some(s.agent.id.clone());
    }
    sessions
        .values()
        .filter(|_| any || wanted.is_none())
        .filter(live)
        .filter(|s| s.agent.raw["workspaceId"] == workspace)
        .max_by(|a, b| a.agent.updated_at.cmp(&b.agent.updated_at))
        .map(|s| s.agent.id.clone())
}

/// Restores an archived workspace on `host` with its chats, recreating a removed worktree, and
/// returns the chat to open: `agent` when it is known. None when the workspace has no chat.
pub async fn restore_workspace_chat(
    host: &str,
    workspace: &str,
    agent: Option<&str>,
) -> Result<Option<String>, String> {
    let app = super::get();
    let client = app.conn.client_of(host);
    let client = client.ok_or("The host is not connected.")?;
    // A host that cannot say is asked to restore it all the same.
    let needed = match client.inspect_workspace_recovery(workspace).await {
        Ok(state) => needs_restore(&state)?,
        Err(_) => true,
    };
    if needed {
        client.restore_workspace(workspace).await.map_err(err)?;
    }
    let find = |any: bool| {
        app.agents.by_host.with_untracked(|m| {
            m.get(host)
                .and_then(|sessions| chat_of(sessions, workspace, agent, any))
        })
    };
    let wait = |tries: u32| async move {
        for _ in 0..tries {
            if find(false).is_some() {
                break;
            }
            crate::plugins::sandbox::sleep(100).await;
        }
        find(false)
    };
    if let Some(id) = wait(10).await {
        return Ok(Some(id));
    }
    // A chat archived on its own before its workspace was stays archived; refreshing it brings
    // it back.
    let Some(agent) = agent else {
        return Ok(None);
    };
    let refreshed = client.refresh_agent(agent).await.map_err(err);
    if refreshed.is_ok() {
        if let Some(id) = wait(50).await {
            return Ok(Some(id));
        }
    }
    match (find(true), refreshed) {
        (Some(id), _) => Ok(Some(id)),
        (None, Err(e)) => Err(format!(
            "The session is restored, but its chat did not open: {e}"
        )),
        (None, Ok(_)) => Ok(None),
    }
}

pub async fn restore_session(e: &HistoryEntry) -> Result<(), String> {
    unarchive(&e.id(), e.str("workspaceId").as_deref()).await?;
    let app = super::get();
    let mut agent = e.agent.clone();
    agent["archivedAt"] = Value::Null;
    if let (Some(host), Some(s)) = (
        app.hosts.active_id.get_untracked(),
        super::Session::from_entry(&agent, e.project.as_ref()),
    ) {
        app.agents.by_host.update(|m| {
            place_restored(m.entry(host).or_default(), s);
        });
    }
    Ok(())
}

/// Adds a restored session unless the daemon's live push for it already landed. The daemon sends
/// that push before it answers the refresh, and the History entry is older (its stored status,
/// timestamps and no pending permissions), so it only fills in when nothing live is there.
fn place_restored(sessions: &mut HashMap<String, super::Session>, s: super::Session) {
    match sessions.get(&s.agent.id) {
        Some(live) if live.agent.archived_at.is_none() => {}
        _ => {
            sessions.insert(s.agent.id.clone(), s);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Importable {
    #[serde(rename = "providerId")]
    pub provider_id: String,
    #[serde(rename = "providerLabel", default)]
    pub provider_label: String,
    #[serde(rename = "providerHandleId")]
    pub provider_handle_id: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(rename = "firstPromptPreview", default)]
    pub first_prompt_preview: Option<String>,
    #[serde(rename = "lastActivityAt", default)]
    pub last_activity_at: String,
}

/// Provider sessions on the host that are not in Frogg yet: the latest ones, or up to 500 of one
/// folder.
pub async fn fetch_importable(folder: Option<&str>) -> Result<(Vec<Importable>, u64), String> {
    fetch_importable_on(&need()?, folder).await
}

pub async fn fetch_importable_on(
    client: &DaemonClient,
    folder: Option<&str>,
) -> Result<(Vec<Importable>, u64), String> {
    let mut fields = json!({ "requestId": "", "limit": if folder.is_some() { 500 } else { 100 } });
    if let Some(folder) = folder {
        fields["cwd"] = json!(folder);
    }
    let req: inbound::FetchRecentProviderSessionsRequest = build(fields)?;
    let res = client
        .fetch_recent_provider_sessions(&req)
        .await
        .map_err(err)?;
    let v: Value = conv(&res)?;
    let entries = v["entries"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| serde_json::from_value(e.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    Ok((
        entries,
        v["filteredAlreadyImportedCount"].as_u64().unwrap_or(0),
    ))
}

pub async fn import_session(e: &Importable) -> Result<String, String> {
    let req: inbound::ImportAgentRequest = build(json!({
        "requestId": "",
        "providerId": e.provider_id,
        "providerHandleId": e.provider_handle_id,
        "cwd": e.cwd,
    }))?;
    let agent = need()?.import_agent(&req).await.map_err(err)?;
    Ok(agent["id"].as_str().unwrap_or_default().to_owned())
}

/// This device's own view of each host's project list (ui-next `sessions/localProjects.ts`),
/// kept beside (not on) the daemon: folders pinned to the top, daemon projects hidden here, and
/// folders listed here that the daemon does not have. Keyed by saved-host id and project root
/// path, so it survives the daemon forgetting or re-creating a project.
pub mod local {
    use std::cell::Cell;
    use std::collections::HashMap;

    use leptos::prelude::*;
    use serde::{Deserialize, Serialize};

    use super::Project;
    use crate::state::storage;

    const KEY: &str = "frogg-next:local-projects";
    pub const LOCAL_PREFIX: &str = "local:";

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    pub struct HostProjectPrefs {
        #[serde(default)]
        pub pinned: Vec<String>,
        #[serde(default)]
        pub hidden: Vec<String>,
        #[serde(default)]
        pub added: Vec<String>,
    }

    #[derive(Default, Serialize, Deserialize)]
    struct Saved {
        #[serde(default, rename = "byHost")]
        by_host: HashMap<String, HostProjectPrefs>,
    }

    type ByHost = RwSignal<HashMap<String, HostProjectPrefs>>;

    thread_local! {
        static STORE: Cell<Option<ByHost>> = const { Cell::new(None) };
    }

    /// Every host's device-local prefs (reactive), loaded on first use and saved on change.
    pub fn store() -> ByHost {
        if let Some(s) = STORE.with(Cell::get) {
            return s;
        }
        let owner = crate::state::app_root();
        let s = owner.with(|| {
            let saved: Saved = storage::get_json(KEY).unwrap_or_default();
            let s = RwSignal::new(saved.by_host);
            Effect::new(move |prev: Option<()>| {
                let by_host = s.get();
                if prev.is_some() {
                    storage::set_json(KEY, &Saved { by_host });
                }
            });
            s
        });
        std::mem::forget(owner);
        STORE.with(|c| c.set(Some(s)));
        s
    }

    /// One host's prefs (reactive).
    pub fn prefs_of(host: Option<&str>) -> HostProjectPrefs {
        let Some(h) = host else {
            return HostProjectPrefs::default();
        };
        store().with(|m| m.get(h).cloned().unwrap_or_default())
    }

    fn edit(host: &str, f: impl FnOnce(&mut HostProjectPrefs)) {
        store().update(|m| f(m.entry(host.to_owned()).or_default()));
    }

    fn flip(list: &mut Vec<String>, root: &str, on: bool) {
        list.retain(|x| x != root);
        if on {
            list.push(root.to_owned());
        }
    }

    pub fn pin(host: &str, root: &str, on: bool) {
        edit(host, |p| flip(&mut p.pinned, root, on));
    }

    pub fn hide(host: &str, root: &str, on: bool) {
        edit(host, |p| flip(&mut p.hidden, root, on));
    }

    /// Lists a folder on this device only; the daemon learns of it when a session starts there.
    pub fn add(host: &str, root: &str) {
        edit(host, |p| {
            flip(&mut p.added, root, true);
            flip(&mut p.hidden, root, false);
        });
    }

    pub fn remove(host: &str, root: &str) {
        edit(host, |p| {
            flip(&mut p.added, root, false);
            flip(&mut p.pinned, root, false);
        });
    }

    pub fn is_local(p: &Project) -> bool {
        p.project_id.starts_with(LOCAL_PREFIX)
    }

    fn base_name(path: &str) -> String {
        path.trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_owned()
    }

    /// A folder listed on this device only, shaped like a daemon project.
    pub fn local_project(root: &str) -> Project {
        let base = base_name(root);
        Project {
            project_id: format!("{LOCAL_PREFIX}{root}"),
            project_key: Some(format!("{LOCAL_PREFIX}{root}")),
            project_display_name: if base.is_empty() {
                root.to_owned()
            } else {
                base
            },
            project_custom_name: None,
            project_root_path: root.to_owned(),
            project_kind: Some("directory".into()),
            chats: None,
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct Merged {
        pub project: Project,
        pub pinned: bool,
        pub hidden: bool,
        /// Listed on this device only.
        pub local: bool,
    }

    /// The daemon's projects merged with this device's list: pinned first (in pin order), then
    /// the daemon's order, then folders only this device lists. Hidden ones are kept, marked.
    pub fn merge(daemon: &[Project], prefs: &HostProjectPrefs) -> Vec<Merged> {
        let all: Vec<Merged> = daemon
            .iter()
            .cloned()
            .chain(
                prefs
                    .added
                    .iter()
                    .filter(|r| !daemon.iter().any(|p| &p.project_root_path == *r))
                    .map(|r| local_project(r)),
            )
            .map(|project| Merged {
                pinned: prefs.pinned.contains(&project.project_root_path),
                hidden: prefs.hidden.contains(&project.project_root_path),
                local: is_local(&project),
                project,
            })
            .collect();
        let rank = |m: &Merged| {
            prefs
                .pinned
                .iter()
                .position(|r| r == &m.project.project_root_path)
        };
        let mut out: Vec<Merged> = all.iter().filter(|m| m.pinned).cloned().collect();
        out.sort_by_key(rank);
        out.extend(all.into_iter().filter(|m| !m.pinned));
        out
    }

    /// A host's project list as this device shows it (hidden ones left out; reactive).
    pub fn visible(host: Option<&str>, daemon: &[Project]) -> Vec<Project> {
        merge(daemon, &prefs_of(host))
            .into_iter()
            .filter(|m| !m.hidden)
            .map(|m| m.project)
            .collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn p(root: &str) -> Project {
            Project {
                project_id: root.into(),
                project_key: None,
                project_display_name: root.into(),
                project_custom_name: None,
                project_root_path: root.into(),
                project_kind: None,
                chats: None,
            }
        }

        #[test]
        fn merge_orders_pins_then_daemon_then_local() {
            let prefs = HostProjectPrefs {
                pinned: vec!["/b".into(), "/a".into()],
                hidden: vec!["/c".into()],
                added: vec!["/x".into(), "/a".into()],
            };
            let m = merge(&[p("/a"), p("/b"), p("/c")], &prefs);
            let roots: Vec<_> = m
                .iter()
                .map(|m| m.project.project_root_path.as_str())
                .collect();
            assert_eq!(roots, ["/b", "/a", "/c", "/x"]);
            assert!(m[2].hidden);
            assert!(m[3].local && m[3].project.project_id == "local:/x");
            assert_eq!(base_name("/home/u/repo/"), "repo");
        }
    }
}

#[cfg(test)]
mod folder_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_probes_and_orders_folders_first() {
        let v = json!({ "absolutePath": "/p", "entries": [
            { "name": "b.txt", "kind": "file", "size": 12 },
            { "name": "repo", "kind": "directory", "size": 0, "childCount": 4, "git": { "branch": "main", "changed": 3 } },
            { "name": ".hid", "kind": "directory", "size": 0 },
        ]});
        let (p, e) = parse_folder(&v, "x");
        assert_eq!(p, "/p");
        assert_eq!(
            e.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            [".hid", "repo", "b.txt"]
        );
        assert!(e[0].hidden(false));
        assert_eq!(e[1].child_count, Some(4));
        assert_eq!(e[1].git.as_ref().unwrap().changed, Some(3));
        assert_eq!(e[1].path, "/p/repo");
        assert!(!e[2].dir);
        assert_eq!(e[2].size, 12);
    }
}

#[cfg(test)]
mod row_workspace_tests {
    use super::*;

    fn ws(id: &str, dir: &str, kind: &str) -> Workspace {
        serde_json::from_value(serde_json::json!({
            "id": id, "projectId": "p1", "workspaceDirectory": dir, "workspaceKind": kind,
        }))
        .unwrap()
    }

    fn proj() -> Project {
        serde_json::from_value(serde_json::json!({
            "projectId": "p1", "projectDisplayName": "repo", "projectRootPath": "/r/repo/",
        }))
        .unwrap()
    }

    #[test]
    fn project_row_is_its_root_checkout_only() {
        let a = ws("wks_b", "/r/repo", "local_checkout");
        let b = ws("wks_a", "/w/x", "worktree");
        let other: Workspace =
            serde_json::from_value(serde_json::json!({"id": "z", "projectId": "p2"})).unwrap();
        assert_eq!(
            root_workspace(&proj(), [&b, &a, &other]).unwrap().id,
            "wks_b"
        );
        assert_eq!(root_workspace(&proj(), [&b, &other]), None);
        // Several on the root: the first created.
        let mut old = ws("wks_z", "/r/repo", "local_checkout");
        old.created_at = Some("2026-01-01T00:00:00Z".into());
        let mut new = ws("wks_a2", "/r/repo", "local_checkout");
        new.created_at = Some("2026-02-01T00:00:00Z".into());
        assert_eq!(root_workspace(&proj(), [&new, &old]).unwrap().id, "wks_z");
    }
}

#[cfg(test)]
mod action_tests {
    use super::*;

    fn p(id: &str) -> Project {
        Project {
            project_id: id.into(),
            project_key: None,
            project_display_name: id.into(),
            project_custom_name: None,
            project_root_path: format!("/{id}"),
            project_kind: None,
            chats: None,
        }
    }

    #[test]
    fn clone_folder_from_remotes_and_shorthand() {
        assert_eq!(
            clone_folder_name("https://github.com/a/b.git").as_deref(),
            Some("b")
        );
        assert_eq!(
            clone_folder_name("git@github.com:a/repo-x.git").as_deref(),
            Some("repo-x")
        );
        assert_eq!(
            clone_folder_name("ssh://git@host:22/x/y/").as_deref(),
            Some("y")
        );
        assert_eq!(clone_folder_name(" owner/name ").as_deref(), Some("name"));
        assert_eq!(clone_folder_name("justname"), None);
        assert_eq!(clone_folder_name("a/b/c"), None);
        assert_eq!(clone_folder_name("a b/c"), None);
        assert_eq!(clone_folder_name(""), None);
    }

    #[test]
    fn clone_protocol_only_for_shorthand() {
        assert_eq!(clone_protocol("owner/name"), Some("https"));
        assert_eq!(clone_protocol("https://github.com/a/b"), None);
        assert_eq!(clone_protocol("git@github.com:a/b.git"), None);
    }

    #[test]
    fn folder_name_rules() {
        assert_eq!(folder_name_problem("  "), Some("proj.add.err_name_empty"));
        assert_eq!(folder_name_problem("a/b"), Some("proj.add.err_name_bad"));
        assert_eq!(folder_name_problem(".."), Some("proj.add.err_name_bad"));
        assert_eq!(folder_name_problem("my-app"), None);
    }

    #[test]
    fn sessionless_respects_scope_and_sessions() {
        let all = [p("a"), p("b"), p("c")];
        let has = |id: &str| id == "b";
        let ids = |v: Vec<&Project>| v.iter().map(|p| p.project_id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(sessionless(&all, "all", has)), ["a", "c"]);
        assert_eq!(ids(sessionless(&all, "c", has)), ["c"]);
        assert!(sessionless(&all, "b", has).is_empty());
    }

    #[test]
    fn response_ids_and_errors() {
        let ok = json!({ "project": { "projectId": "p1" }, "error": null });
        assert_eq!(project_id_of_response(&ok), Ok(Some("p1".into())));
        let bad = json!({ "project": null, "error": "Directory not found" });
        assert_eq!(
            project_id_of_response(&bad),
            Err("Directory not found".into())
        );
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    #[test]
    fn archived_page_keeps_archived_rows_and_the_cursor() {
        let v = json!({
            "entries": [
                { "agent": { "id": "live", "archivedAt": null }, "project": null },
                { "agent": { "id": "old", "archivedAt": "2026-12-01T00:00:00.000Z" }, "project": { "projectName": "p" } },
            ],
            "pageInfo": { "hasMore": true, "nextCursor": "c2" },
        });
        let (entries, next) = archived_page(&v);
        assert_eq!(
            entries.iter().map(HistoryEntry::id).collect::<Vec<_>>(),
            vec!["old"]
        );
        assert!(entries[0].project.is_some());
        assert_eq!(next.as_deref(), Some("c2"));

        // A page of only live sessions still hands back the cursor, so History keeps paging.
        let v = json!({
            "entries": [{ "agent": { "id": "live", "archivedAt": null } }],
            "pageInfo": { "hasMore": true, "nextCursor": "c3" },
        });
        let (entries, next) = archived_page(&v);
        assert!(entries.is_empty());
        assert_eq!(next.as_deref(), Some("c3"));

        let v = json!({ "entries": [], "pageInfo": { "hasMore": false, "nextCursor": "x" } });
        assert_eq!(archived_page(&v).1, None);
    }

    fn session(status: &str, archived: Option<&str>) -> crate::state::Session {
        let a = json!({ "id": "a1", "provider": "claude", "cwd": "/x", "status": status,
                        "updatedAt": status, "archivedAt": archived });
        crate::state::Session::from_entry(&a, None).unwrap()
    }

    #[test]
    fn unarchiving_recreates_a_removed_worktree_and_explains_a_lost_one() {
        let of = |v: Value| folder_of(&v);
        assert_eq!(
            of(json!({ "kind": "recoverable", "action": "restore" })),
            Folder::Recreate
        );
        assert_eq!(
            of(json!({ "kind": "recoverable", "action": "unarchive" })),
            Folder::Ready
        );
        let gone = |r: &str| of(json!({ "kind": "unavailable", "reason": r }));
        assert!(matches!(gone("worktree_branch_missing"), Folder::Gone(_)));
        assert!(matches!(
            gone("workspace_directory_missing"),
            Folder::Gone(_)
        ));
        assert_eq!(gone("workspace_not_archived"), Folder::Ready);
        assert_eq!(of(Value::Null), Folder::Ready);
    }

    #[test]
    fn restoring_skips_a_restored_workspace_and_refuses_a_lost_one() {
        let needed = |action: &str| json!({ "kind": "recoverable", "action": action });
        assert_eq!(needs_restore(&needed("restore")), Ok(true));
        assert_eq!(needs_restore(&needed("unarchive")), Ok(true));
        let gone = |r: &str| needs_restore(&json!({ "kind": "unavailable", "reason": r }));
        assert_eq!(gone("workspace_not_archived"), Ok(false));
        // The daemon refuses these with its own words.
        assert_eq!(gone("workspace_not_found"), Ok(true));
        assert!(gone("worktree_branch_missing")
            .unwrap_err()
            .contains("no branch"));
    }

    #[test]
    fn a_restored_workspace_opens_the_chat_that_was_read() {
        let chat = |id: &str, workspace: &str, at: &str, archived: Option<&str>| {
            let a = json!({ "id": id, "provider": "claude", "cwd": "/x", "status": "idle",
                "workspaceId": workspace, "updatedAt": at, "archivedAt": archived });
            (
                id.to_owned(),
                crate::state::Session::from_entry(&a, None).unwrap(),
            )
        };
        let sessions = HashMap::from([
            chat("read", "w", "2026-01-01", None),
            chat("newer", "w", "2026-01-02", None),
            chat("old", "w", "2026-01-03", Some("2026-01-04")),
            chat("other", "x", "2026-01-05", None),
        ]);
        let open = |wanted, any| chat_of(&sessions, "w", wanted, any);
        assert_eq!(open(Some("read"), false).as_deref(), Some("read"));
        assert_eq!(open(Some("old"), false), None, "not live yet");
        assert_eq!(open(Some("old"), true).as_deref(), Some("newer"));
        assert_eq!(open(None, false).as_deref(), Some("newer"));
        assert_eq!(chat_of(&sessions, "none", None, true), None);
    }

    #[test]
    fn history_orders_are_ones_the_daemon_sorts_by() {
        let first = |o: &str| history_sort(o)[0].clone();
        assert_eq!(
            first("recent"),
            json!({ "key": "updated_at", "direction": "desc" })
        );
        assert_eq!(first("unknown"), first("recent"));
        assert_eq!(first("oldest")["direction"], "asc");
        assert_eq!(first("name")["key"], "title");
        for (order, _) in HISTORY_SORTS {
            let req = json!({ "requestId": "", "sort": history_sort(order) });
            assert!(build::<inbound::FetchAgentHistoryRequest>(req).is_ok());
        }
    }

    #[test]
    fn restore_keeps_the_live_push_over_the_history_entry() {
        // The daemon's live push (running) landed before the refresh answered.
        let mut m = HashMap::from([("a1".to_string(), session("running", None))]);
        place_restored(&mut m, session("closed", None));
        assert_eq!(m["a1"].agent.status, "running");

        // Nothing live yet: the History entry fills in.
        let mut m = HashMap::new();
        place_restored(&mut m, session("closed", None));
        assert_eq!(m["a1"].agent.status, "closed");

        // An archived copy (opened from Search) is replaced.
        let mut m = HashMap::from([("a1".to_string(), session("idle", Some("2026-12-01")))]);
        place_restored(&mut m, session("closed", None));
        assert!(m["a1"].agent.archived_at.is_none());
    }
}
