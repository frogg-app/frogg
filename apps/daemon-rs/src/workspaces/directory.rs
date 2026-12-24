//! Workspace descriptors, `fetch_workspaces` (with its directory sync) and
//! `workspace_update`, owned by the front when it owns both workspaces and agents
//! (`FROGG_RS_NATIVE_WORKSPACES` + `FROGG_RS_NATIVE_AGENTS`). Ported from
//! `workspace-directory.ts` and the session's workspace update path
//! (`describeWorkspaceRecord[WithGitData]`, `emitWorkspaceUpdateBatch`,
//! `handleFetchWorkspacesRequest`).
//!
//! Inputs: the registry files, the native agent manager (status buckets), the
//! front's scripts service (script payloads), [`super::git_runtime`] (git and forge
//! runtime), the archiving marker, and, when terminals are Node's, Node's terminal
//! activity. Anything that moves one of them marks workspaces dirty
//! ([`nudge`]/[`nudge_all`]); a pass rebuilds those descriptors once and sends each
//! subscribed connection what changed for it. A full pass also runs every few
//! seconds to catch what no trigger reports (Node terminal activity).

use super::project_sync::Collection;
use crate::pager::{Pager, Position};
use crate::store::registry::{ProjectRecord, WorkspaceRecord};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const SWEEP: Duration = Duration::from_secs(3);
const OPTIMISTIC_TTL: Duration = Duration::from_secs(5);
const PARENT_AGENT_ID_LABEL: &str = "frogg.parent-agent-id";
const DEFAULT_LIMIT: usize = 200;

struct Sub {
    sync: bool,
    filter: Value,
    push: mpsc::Sender<Value>,
    last: HashMap<String, Value>,
    /// Last `checkout_status_update` payload sent per cwd (Node's fingerprint dedupe).
    status: HashMap<String, Value>,
}

#[derive(Default)]
struct Dirty {
    all: bool,
    ids: HashSet<String>,
}

pub struct Directory {
    hub: Arc<crate::agents::Hub>,
    registry: Arc<super::registry::Registry>,
    archiving: Mutex<HashMap<String, String>>,
    /// Per-workspace last winning bucket and when it was entered.
    history: Mutex<HashMap<String, (String, String)>>,
    /// Workspaces created for a first agent: shown running until the agent is.
    optimistic: Mutex<HashMap<String, Instant>>,
    scripts: Mutex<HashMap<String, Value>>,
    generation: String,
    sync: Mutex<Collection>,
    subs: Mutex<HashMap<String, Sub>>,
    dirty: Mutex<Dirty>,
    wake: tokio::sync::Notify,
    /// Serializes passes so each sub sees updates in order.
    pass: tokio::sync::Mutex<()>,
    /// This front's terminals, when it owns them (else Node's are asked).
    terminals: OnceLock<Arc<crate::terminals::Registry>>,
}

static DIRECTORY: OnceLock<Arc<Directory>> = OnceLock::new();

pub fn global() -> Option<Arc<Directory>> {
    DIRECTORY.get().cloned()
}

/// Turns the native directory on and starts its passes and the git poller.
pub fn install(hub: Arc<crate::agents::Hub>, registry: Arc<super::registry::Registry>) {
    let dir = Arc::new(Directory::new(hub.clone(), registry.clone()));
    if DIRECTORY.set(dir.clone()).is_err() {
        return;
    }
    // Agent changes: the agent's workspace is dirty.
    let mut events = hub.subscribe();
    let d = dir.clone();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    // Timeline rows change no descriptor: a streaming agent would
                    // otherwise rebuild the directory on every text delta.
                    use crate::agents::EventKind as K;
                    if matches!(event.kind, K::Stream | K::Replacement | K::ReplacementRows) {
                        continue;
                    }
                    if let Some((_, Some(ws))) = d.hub.agent_place(&event.agent_id) {
                        d.mark([ws]);
                    } else {
                        d.mark_all();
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => d.mark_all(),
                Err(_) => break,
            }
        }
    });
    // Git and forge runtime of active checkouts.
    let reg = registry.clone();
    let d = dir.clone();
    super::git_runtime::spawn(
        move || {
            let mut cwds: Vec<String> = reg
                .workspaces()
                .into_iter()
                .filter(|w| w.archived_at.is_none() && !is_directory(w))
                .map(|w| w.cwd)
                .collect();
            cwds.sort();
            cwds.dedup();
            cwds
        },
        move |cwds| {
            let ids: Vec<String> = d
                .registry
                .workspaces()
                .into_iter()
                .filter(|w| w.archived_at.is_none() && cwds.contains(&w.cwd))
                .map(|w| w.workspace_id)
                .collect();
            d.mark(ids);
            follow_branches(&cwds, &d.registry);
            d.push_checkout_status(&cwds);
            super::merge_archive::on_change(&cwds, &d.registry, &d.hub);
        },
    );
    // Passes.
    let d = dir.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = d.wake.notified() => {}
                _ = tokio::time::sleep(SWEEP) => d.dirty.lock().unwrap().all = true,
            }
            d.run_pass().await;
        }
    });
}

/// Moves the service addresses of the workspaces in these checkouts to the current branch.
fn follow_branches(cwds: &[String], registry: &super::registry::Registry) {
    let Some(scripts) = crate::scripts::service::global() else {
        return;
    };
    let workspaces: Vec<(String, String)> = registry
        .workspaces()
        .into_iter()
        .filter(|w| w.archived_at.is_none() && cwds.contains(&w.cwd))
        .map(|w| (w.workspace_id, w.cwd))
        .collect();
    tokio::spawn(async move {
        for (id, cwd) in workspaces {
            scripts.follow_branch(&id, &cwd).await;
        }
    });
}

/// `fetch_workspaces_request`, when this front owns the directory.
pub fn claims(message: &Value) -> Option<Arc<Directory>> {
    (message["type"] == "fetch_workspaces_request")
        .then(global)
        .flatten()
}

/// Counts these terminals' activity in the workspace status.
pub fn follow_terminals(terminals: &Arc<crate::terminals::Registry>) {
    if let Some(d) = global() {
        d.follow_terminals(terminals);
    }
}

/// Marks workspaces dirty (no-op without the native directory).
pub fn nudge<I: IntoIterator<Item = String>>(ids: I) {
    if let Some(d) = global() {
        d.mark(ids);
    }
}

/// Marks workspaces dirty and runs the pass now, so subscribers have the update before the
/// caller replies (Node publishes a registry mutation before it answers).
pub async fn flush<I: IntoIterator<Item = String>>(ids: I) {
    if let Some(d) = global() {
        d.dirty.lock().unwrap().ids.extend(ids);
        d.run_pass().await;
    }
}

pub fn nudge_all() {
    if let Some(d) = global() {
        d.mark_all();
    }
}

/// The scripts service's latest payload for a workspace (`script-status`).
pub fn set_scripts(workspace_id: &str, scripts: Value) {
    if let Some(d) = global() {
        d.scripts
            .lock()
            .unwrap()
            .insert(workspace_id.to_string(), scripts);
        d.mark([workspace_id.to_string()]);
    }
}

pub fn forget(conn: &str) {
    if let Some(d) = global() {
        d.subs.lock().unwrap().remove(conn);
    }
}

fn is_directory(w: &WorkspaceRecord) -> bool {
    serde_json::to_value(&w.kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        == Some("directory".into())
}

fn kind_str<T: serde::Serialize>(kind: &T) -> Value {
    serde_json::to_value(kind).unwrap_or(Value::Null)
}

fn valid_iso(value: &str) -> Option<&str> {
    super::archive_bundle::parse_iso_ms(value).map(|_| value)
}

fn basename(path: &str) -> String {
    super::placement::basename(path)
}

/// Sub-agents, background commands or started agents that outlive its turn.
fn has_background_work(agent: &Value) -> bool {
    let work = agent["backgroundWork"].as_object();
    work.is_some_and(|w| w.values().any(|n| n.as_u64().is_some_and(|n| n > 0)))
}

/// `deriveAgentStateBucket`.
fn agent_bucket(agent: &Value) -> &'static str {
    let pending = agent["pendingPermissions"].as_array().map_or(0, Vec::len);
    let reason = agent["attentionReason"].as_str();
    let status = agent["status"].as_str();
    if pending > 0 || reason == Some("permission") {
        "needs_input"
    } else if status == Some("error") || reason == Some("error") {
        "failed"
    } else if status == Some("running") || has_background_work(agent) {
        "running"
    } else if agent["requiresAttention"] == true {
        "attention"
    } else {
        "done"
    }
}

/// `getWorkspaceStateBucketPriority`.
fn priority(bucket: &str) -> u8 {
    match bucket {
        "needs_input" => 0,
        "failed" => 1,
        "running" => 2,
        "attention" => 3,
        _ => 4,
    }
}

/// `deriveTerminalActivityStatusBucket`.
fn terminal_bucket(activity: &Value) -> Option<&'static str> {
    match (
        activity["attentionReason"].as_str(),
        activity["state"].as_str(),
    ) {
        (Some("needs_input"), _) => Some("needs_input"),
        (Some("finished"), _) => Some("attention"),
        (_, Some("working")) => Some("running"),
        (_, Some("attention")) => Some("needs_input"),
        _ => None,
    }
}

fn parent_of(agent: &Value) -> Option<String> {
    agent["labels"][PARENT_AGENT_ID_LABEL]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `resolveWorkspaceRootAgent`.
fn root_agent<'a>(agent: &'a Value, by_id: &'a HashMap<String, &'a Value>) -> Option<&'a Value> {
    let mut seen = HashSet::from([agent["id"].as_str().unwrap_or("").to_string()]);
    let mut current = agent;
    loop {
        let Some(parent_id) = parent_of(current) else {
            return Some(current);
        };
        if !seen.insert(parent_id.clone()) {
            return None;
        }
        let parent = by_id.get(&parent_id)?;
        if parent["workspaceId"] != current["workspaceId"] {
            return Some(current);
        }
        current = parent;
    }
}

fn raise(descriptor: &mut Value, bucket: &str) {
    let current = descriptor["status"].as_str().unwrap_or("done");
    if priority(bucket) < priority(current) {
        descriptor["status"] = json!(bucket);
    }
}

fn iso_ms(ms: i64) -> String {
    crate::push::time::format_iso_ms(ms)
}

/// `checkoutFromPersistedWorkspacePlacement`.
fn placement_checkout(w: &WorkspaceRecord, git: Option<&Value>) -> Value {
    if is_directory(w) {
        return json!({ "cwd": w.cwd, "isGit": false, "currentBranch": null, "remoteUrl": null,
            "worktreeRoot": null, "isFroggOwnedWorktree": false, "mainRepoRoot": null });
    }
    let branch = w
        .branch
        .clone()
        .map(Value::String)
        .or_else(|| git.map(|g| g["currentBranch"].clone()))
        .unwrap_or(Value::Null);
    let root = w
        .worktree_root
        .clone()
        .or_else(|| git.and_then(|g| g["repoRoot"].as_str().map(str::to_string)))
        .unwrap_or_else(|| w.cwd.clone());
    let frogg = w.is_frogg_owned_worktree && w.main_repo_root.is_some();
    json!({ "cwd": w.cwd, "currentBranch": branch, "remoteUrl": null, "worktreeRoot": root,
        "isGit": true, "isFroggOwnedWorktree": frogg, "mainRepoRoot": w.main_repo_root })
}

/// `buildCheckoutStatusPayloadFromSnapshot` + `buildCheckoutPrStatusPayloadFromSnapshot`
/// under `requestId: "subscription:<cwd>"`.
fn checkout_status_update_payload(cwd: &str, snap: &super::git_runtime::Snapshot) -> Value {
    let request_id = format!("subscription:{cwd}");
    let g = &snap.git;
    let mut status = if g["isGit"] == true {
        let pick = |k: &str| g.get(k).cloned().unwrap_or(Value::Null);
        json!({ "cwd": cwd, "isGit": true, "repoRoot": pick("repoRoot"),
            "mainRepoRoot": pick("mainRepoRoot"), "currentBranch": pick("currentBranch"),
            "isDirty": pick("isDirty"), "baseRef": pick("baseRef"),
            "aheadBehind": pick("aheadBehind"), "upstreamRef": pick("upstreamRef"),
            "aheadOfOrigin": pick("aheadOfOrigin"), "behindOfOrigin": pick("behindOfOrigin"),
            "hasRemote": g["hasRemote"] == true, "remoteUrl": pick("remoteUrl"),
            "isFroggOwnedWorktree": g["isFroggOwnedWorktree"] == true,
            "error": null, "requestId": request_id })
    } else {
        json!({ "cwd": cwd, "isGit": false, "repoRoot": null, "currentBranch": null,
            "isDirty": null, "baseRef": null, "aheadBehind": null, "upstreamRef": null,
            "aheadOfOrigin": null, "behindOfOrigin": null, "hasRemote": false,
            "remoteUrl": null, "isFroggOwnedWorktree": false, "error": null,
            "requestId": request_id })
    };
    let f = &snap.forge;
    if !f.is_object() {
        return status;
    }
    let mut pr = json!({ "cwd": cwd,
        "status": f.get("pullRequest").cloned().unwrap_or(Value::Null),
        "githubFeaturesEnabled": f["featuresEnabled"] == true,
        "error": f["error"]["message"].as_str()
            .map_or(Value::Null, |m| json!({ "code": "UNKNOWN", "message": m })),
        "requestId": request_id });
    if let Some(forge) = f["forge"].as_str() {
        pr["forge"] = json!(forge);
    }
    status["prStatus"] = pr;
    status
}

impl Directory {
    /// `CheckoutSession.emitStatusUpdate`: push each subscribed connection a
    /// `checkout_status_update` for every changed checkout, skipping repeats.
    fn push_checkout_status(&self, cwds: &[String]) {
        let mut outgoing: Vec<(mpsc::Sender<Value>, Value)> = Vec::new();
        {
            let mut subs = self.subs.lock().unwrap();
            for cwd in cwds {
                let Some(snap) = super::git_runtime::peek(cwd) else {
                    continue;
                };
                let payload = checkout_status_update_payload(cwd, &snap);
                for sub in subs.values_mut() {
                    if sub.status.get(cwd) == Some(&payload) {
                        continue;
                    }
                    sub.status.insert(cwd.clone(), payload.clone());
                    outgoing.push((sub.push.clone(), payload.clone()));
                }
            }
        }
        if outgoing.is_empty() {
            return;
        }
        tokio::spawn(async move {
            for (push, payload) in outgoing {
                let _ = push
                    .send(json!({ "type": "session", "message": {
                        "type": "checkout_status_update", "payload": payload } }))
                    .await;
            }
        });
    }

    fn new(hub: Arc<crate::agents::Hub>, registry: Arc<super::registry::Registry>) -> Self {
        Self {
            hub,
            registry,
            archiving: Mutex::default(),
            history: Mutex::default(),
            optimistic: Mutex::default(),
            scripts: Mutex::default(),
            generation: uuid::Uuid::new_v4().to_string(),
            sync: Mutex::new(Collection::new("id")),
            subs: Mutex::default(),
            dirty: Mutex::default(),
            wake: tokio::sync::Notify::new(),
            pass: tokio::sync::Mutex::new(()),
            terminals: OnceLock::new(),
        }
    }

    fn mark<I: IntoIterator<Item = String>>(&self, ids: I) {
        self.dirty.lock().unwrap().ids.extend(ids);
        self.wake.notify_one();
    }

    fn mark_all(&self) {
        self.dirty.lock().unwrap().all = true;
        self.wake.notify_one();
    }

    pub fn set_archiving(&self, ids: &[String], at: Option<&str>) {
        {
            let mut map = self.archiving.lock().unwrap();
            for id in ids {
                match at {
                    Some(at) => map.insert(id.clone(), at.to_string()),
                    None => map.remove(id),
                };
            }
        }
        self.mark(ids.iter().cloned());
    }

    /// `expectsInitialAgent`: the next updates show the workspace running.
    pub fn expect_running(&self, ids: &[String]) {
        let now = Instant::now();
        self.optimistic
            .lock()
            .unwrap()
            .extend(ids.iter().map(|id| (id.clone(), now)));
        self.mark(ids.iter().cloned());
    }

    pub fn is_subscribed(&self, conn: &str) -> bool {
        self.subs.lock().unwrap().contains_key(conn)
    }

    async fn scripts_for(&self, workspace_id: &str) -> Value {
        if let Some(s) = self.scripts.lock().unwrap().get(workspace_id) {
            return s.clone();
        }
        let payload = match crate::scripts::service::global() {
            Some(s) => s.payloads_for(workspace_id).await.map(Value::from).ok(),
            None => None,
        }
        .unwrap_or_else(|| json!([]));
        self.scripts
            .lock()
            .unwrap()
            .insert(workspace_id.to_string(), payload.clone());
        payload
    }

    /// `describeWorkspaceRecordWithGitData` (git data for every non-directory workspace).
    async fn describe_record(
        &self,
        w: &WorkspaceRecord,
        project: Option<&ProjectRecord>,
        chats_root: &str,
    ) -> Value {
        let snapshot = if is_directory(w) {
            None
        } else {
            super::git_runtime::peek(&w.cwd)
        };
        let git = snapshot.as_ref().map(|s| &s.git);
        let mut d = Map::new();
        d.insert("id".into(), json!(w.workspace_id));
        d.insert("projectId".into(), json!(w.project_id));
        d.insert(
            "projectDisplayName".into(),
            json!(project.map_or(w.project_id.clone(), |p| p
                .custom_name
                .clone()
                .unwrap_or_else(|| p.display_name.clone()))),
        );
        d.insert(
            "projectCustomName".into(),
            json!(project.and_then(|p| p.custom_name.clone())),
        );
        d.insert(
            "projectCustomIconRevision".into(),
            json!(project.and_then(|p| p.custom_icon_revision.clone())),
        );
        d.insert(
            "projectRootPath".into(),
            json!(project.map_or(w.cwd.clone(), |p| p.root_path.clone())),
        );
        d.insert("workspaceDirectory".into(), json!(w.cwd));
        if w.is_frogg_owned_worktree {
            if let Some(root) = &w.worktree_root {
                d.insert("worktreeSlug".into(), json!(basename(root)));
            }
        }
        let project_kind = project.map(|p| kind_str(&p.kind));
        d.insert(
            "projectKind".into(),
            json!(
                if project_kind.as_ref().and_then(Value::as_str) == Some("git") {
                    "git"
                } else {
                    "non_git"
                }
            ),
        );
        d.insert("workspaceKind".into(), kind_str(&w.kind));
        let name = match (&w.title, &snapshot) {
            (Some(title), _) => title.clone(),
            (None, Some(s)) => {
                let branch = s.git["currentBranch"]
                    .as_str()
                    .map(str::trim)
                    .filter(|b| s.git["isGit"] == true && !b.eq_ignore_ascii_case("HEAD"));
                match branch {
                    Some(b) => b.to_string(),
                    None => basename(&w.cwd.replace('\\', "/")),
                }
            }
            (None, None) => w.display_name.clone(),
        };
        d.insert("name".into(), json!(name));
        d.insert("title".into(), json!(w.title));
        d.insert("pinnedAt".into(), json!(w.pinned_at));
        if let Some(labels) = w.labels.as_ref().filter(|l| !l.is_empty()) {
            d.insert("labels".into(), json!(labels));
        }
        if super::placement::relative_inside(chats_root, &w.cwd).is_some_and(|r| !r.is_empty()) {
            d.insert("chat".into(), json!(true));
        }
        d.insert(
            "archivingAt".into(),
            json!(self.archiving.lock().unwrap().get(&w.workspace_id)),
        );
        d.insert("status".into(), json!("done"));
        d.insert("statusEnteredAt".into(), Value::Null);
        d.insert("activityAt".into(), Value::Null);
        if let Some(at) = valid_iso(&w.created_at) {
            d.insert("createdAt".into(), json!(at));
        }
        if let Some(at) = project.and_then(|p| valid_iso(&p.created_at)) {
            d.insert("projectCreatedAt".into(), json!(at));
        }
        d.insert(
            "diffStat".into(),
            git.map_or(Value::Null, |g| g["diffStat"].clone()),
        );
        d.insert("scripts".into(), self.scripts_for(&w.workspace_id).await);
        if let Some(s) = &snapshot {
            if s.git["isGit"] == true {
                d.insert(
                    "gitRuntime".into(),
                    json!({
                        "currentBranch": s.git["currentBranch"], "remoteUrl": s.git["remoteUrl"],
                        "isFroggOwnedWorktree": s.git["isFroggOwnedWorktree"],
                        "isDirty": s.git["isDirty"], "aheadBehind": s.git["aheadBehind"],
                        "aheadOfOrigin": s.git["aheadOfOrigin"],
                        "behindOfOrigin": s.git["behindOfOrigin"],
                    }),
                );
            }
            if s.forge.is_object() {
                d.insert(
                    "githubRuntime".into(),
                    json!({ "featuresEnabled": s.forge["featuresEnabled"],
                        "pullRequest": s.forge["pullRequest"], "error": s.forge["error"] }),
                );
            }
            if let Some(forge) = s.forge["forge"].as_str() {
                d.insert("forge".into(), json!(forge));
            }
        }
        if let Some(p) = project {
            d.insert(
                "project".into(),
                json!({
                    "projectKey": p.project_id,
                    "projectName": p.custom_name.clone().unwrap_or_else(|| p.display_name.clone()),
                    "workspaceName": w.title.clone().unwrap_or_else(|| w.display_name.clone()),
                    "checkout": placement_checkout(w, git),
                }),
            );
        }
        Value::Object(d)
    }

    fn follow_terminals(self: &Arc<Self>, terminals: &Arc<crate::terminals::Registry>) {
        if self.terminals.set(terminals.clone()).is_err() {
            return;
        }
        let mut changes = terminals.activity_changes();
        let d = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let change = changes.recv().await;
                let Some(d) = d.upgrade() else { return };
                match change {
                    Ok(workspace) => d.mark([workspace]),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => d.mark_all(),
                    Err(_) => return,
                }
            }
        });
    }

    /// `listTerminalActivityContributions`: every terminal's workspace and activity.
    async fn terminal_activity(&self) -> Vec<Value> {
        if let Some(terminals) = self.terminals.get() {
            return terminals
                .list(None, None)
                .iter()
                .map(|t| json!({ "workspaceId": t.workspace_id, "activity": t.activity.to_json() }))
                .collect();
        }
        if !self.registry.has_node() {
            return Vec::new();
        }
        self.registry
            .runtime(json!({ "op": "terminal-activity" }))
            .await
            .and_then(|r| r["contributions"].as_array().cloned())
            .unwrap_or_default()
    }

    /// `buildDescriptorMap` (always with git data).
    async fn build(&self, only: Option<&HashSet<String>>) -> BTreeMap<String, Value> {
        let workspaces = self.registry.workspaces();
        let projects = self.registry.projects();
        let active_projects: HashMap<&str, &ProjectRecord> = projects
            .iter()
            .filter(|p| p.archived_at.is_none())
            .map(|p| (p.project_id.as_str(), p))
            .collect();
        let archived_projects: HashSet<&str> = projects
            .iter()
            .filter(|p| p.archived_at.is_some())
            .map(|p| p.project_id.as_str())
            .collect();
        let active: Vec<&WorkspaceRecord> = workspaces
            .iter()
            .filter(|w| {
                w.archived_at.is_none() && !archived_projects.contains(w.project_id.as_str())
            })
            .collect();
        let chats_root = self
            .registry
            .home()
            .join("chats")
            .to_string_lossy()
            .to_string();
        let mut out = BTreeMap::new();
        for w in active
            .iter()
            .filter(|w| only.is_none_or(|ids| ids.contains(&w.workspace_id)))
        {
            let project = active_projects.get(w.project_id.as_str()).copied();
            out.insert(
                w.workspace_id.clone(),
                self.describe_record(w, project, &chats_root).await,
            );
        }

        let (agents, subagents) = self.hub.directory_activity();
        let by_id: HashMap<String, &Value> = agents
            .iter()
            .filter_map(|a| Some((a["id"].as_str()?.to_string(), a)))
            .collect();
        // Agent buckets: a root agent's bucket, a same-workspace descendant's running.
        for agent in &agents {
            let Some(root) = root_agent(agent, &by_id) else {
                continue;
            };
            let is_root = root["id"] == agent["id"];
            if !is_root && agent["status"] != "running" {
                continue;
            }
            let bucket = if is_root {
                agent_bucket(agent)
            } else {
                "running"
            };
            if let Some(d) = root["workspaceId"].as_str().and_then(|ws| out.get_mut(ws)) {
                raise(d, bucket);
            }
        }
        // Terminal activity, then running provider subagents.
        let mut activity: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for c in self.terminal_activity().await {
            let (Some(ws), Some(bucket)) =
                (c["workspaceId"].as_str(), terminal_bucket(&c["activity"]))
            else {
                continue;
            };
            let Some(d) = out.get_mut(ws) else { continue };
            raise(d, bucket);
            let at = c["activity"]["changedAt"]
                .as_i64()
                .map(iso_ms)
                .unwrap_or_default();
            activity
                .entry(ws.to_string())
                .or_default()
                .push((bucket.to_string(), at));
        }
        for sub in &subagents {
            if sub["status"] != "running" {
                continue;
            }
            let Some(parent) = sub["parentAgentId"].as_str().and_then(|p| by_id.get(p)) else {
                continue;
            };
            let Some(ws) = root_agent(parent, &by_id).and_then(|r| r["workspaceId"].as_str())
            else {
                continue;
            };
            let Some(d) = out.get_mut(ws) else { continue };
            raise(d, "running");
            activity.entry(ws.to_string()).or_default().push((
                "running".into(),
                sub["updatedAt"].as_str().unwrap_or("").to_string(),
            ));
        }
        // Optimistic running for workspaces a first agent is on its way to.
        {
            let mut optimistic = self.optimistic.lock().unwrap();
            optimistic.retain(|_, at| at.elapsed() < OPTIMISTIC_TTL);
            for (id, _) in optimistic.iter() {
                let has_agent = agents.iter().any(|a| a["workspaceId"] == id.as_str());
                if let (Some(d), false) = (out.get_mut(id), has_agent) {
                    raise(d, "running");
                }
            }
        }
        // statusEnteredAt.
        let active_ids: HashSet<&str> = active.iter().map(|w| w.workspace_id.as_str()).collect();
        let created: HashMap<&str, &str> = active
            .iter()
            .map(|w| (w.workspace_id.as_str(), w.created_at.as_str()))
            .collect();
        let now = crate::now_iso8601();
        let mut history = self.history.lock().unwrap();
        for (id, d) in out.iter_mut() {
            let contributing: Vec<&Value> = agents
                .iter()
                .filter(|a| a["workspaceId"] == id.as_str() && active_ids.contains(id.as_str()))
                .collect();
            let entries = activity.get(id).cloned().unwrap_or_default();
            let winning = d["status"].as_str().unwrap_or("done").to_string();
            let previous = history.get(id).cloned();
            let entered: Option<String> = if contributing.is_empty() && entries.is_empty() {
                match previous {
                    None => created.get(id.as_str()).map(|c| c.to_string()),
                    Some((bucket, at)) => Some(if bucket == "done" { at } else { now.clone() }),
                }
                .inspect(|at| {
                    history.insert(id.clone(), ("done".into(), at.clone()));
                })
            } else {
                let at = match previous {
                    None => {
                        let mut candidates: Vec<String> = contributing
                            .iter()
                            .filter(|a| agent_bucket(a) == winning)
                            .filter_map(|a| {
                                a["attentionTimestamp"]
                                    .as_str()
                                    .or(a["updatedAt"].as_str())
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                            })
                            .chain(
                                entries
                                    .iter()
                                    .filter(|(b, _)| *b == winning)
                                    .map(|(_, at)| at.clone()),
                            )
                            .collect();
                        candidates.sort();
                        candidates.pop().unwrap_or_else(|| now.clone())
                    }
                    Some((bucket, at)) if bucket == winning => at,
                    Some(_) => now.clone(),
                };
                history.insert(id.clone(), (winning.clone(), at.clone()));
                Some(at)
            };
            d["statusEnteredAt"] = json!(entered);
        }
        out
    }

    /// `listEmptyProjects`.
    fn empty_projects(&self) -> Vec<Value> {
        let with_active: HashSet<String> = self
            .registry
            .workspaces()
            .into_iter()
            .filter(|w| w.archived_at.is_none())
            .map(|w| w.project_id)
            .collect();
        self.registry
            .projects()
            .into_iter()
            .filter(|p| p.archived_at.is_none() && !with_active.contains(&p.project_id))
            .map(|p| {
                let mut v = json!({
                    "projectId": p.project_id,
                    "projectDisplayName": p.custom_name.clone().unwrap_or_else(|| p.display_name.clone()),
                    "projectCustomName": p.custom_name,
                    "projectCustomIconRevision": p.custom_icon_revision,
                    "projectRootPath": p.root_path,
                    "projectKind": kind_str(&p.kind),
                });
                if let Some(key) = p.project_key {
                    v["projectKey"] = json!(key);
                }
                if let Some(at) = valid_iso(&p.created_at) {
                    v["projectCreatedAt"] = json!(at);
                }
                v
            })
            .collect()
    }

    /// One workspace's current descriptor.
    pub async fn describe(&self, workspace_id: &str) -> Option<Value> {
        let ids = HashSet::from([workspace_id.to_string()]);
        self.build(Some(&ids)).await.remove(workspace_id)
    }

    /// `describeCreatedWorktreeWorkspace`: a new worktree before its git data is read.
    pub fn describe_created_worktree(
        &self,
        w: &WorkspaceRecord,
        branch: &str,
        worktree_path: &str,
        repo_root: &str,
    ) -> Value {
        let project = self
            .registry
            .projects()
            .into_iter()
            .find(|p| p.project_id == w.project_id);
        let mut d = json!({
            "id": w.workspace_id, "projectId": w.project_id,
            "projectDisplayName": project.as_ref().map_or(w.project_id.clone(),
                |p| p.custom_name.clone().unwrap_or_else(|| p.display_name.clone())),
            "projectCustomName": project.as_ref().and_then(|p| p.custom_name.clone()),
            "projectCustomIconRevision": project.as_ref().and_then(|p| p.custom_icon_revision.clone()),
            "projectRootPath": project.as_ref().map_or(repo_root.to_string(), |p| p.root_path.clone()),
            "workspaceDirectory": w.cwd, "worktreeSlug": basename(worktree_path),
            "projectKind": project.as_ref().map_or(json!("git"), |p| kind_str(&p.kind)),
            "workspaceKind": kind_str(&w.kind),
            "name": w.title.clone().unwrap_or_else(||
                if branch.is_empty() { w.display_name.clone() } else { branch.to_string() }),
            "title": w.title, "pinnedAt": w.pinned_at,
            "archivingAt": null, "status": "done", "statusEnteredAt": w.created_at,
            "activityAt": null, "diffStat": { "additions": 0, "deletions": 0 }, "scripts": [],
            "gitRuntime": { "currentBranch": if branch.is_empty() { Value::Null } else { json!(branch) },
                "remoteUrl": null, "isFroggOwnedWorktree": true, "isDirty": false,
                "aheadBehind": null, "aheadOfOrigin": null, "behindOfOrigin": null },
            "githubRuntime": null,
        });
        if let Some(labels) = w.labels.as_ref().filter(|l| !l.is_empty()) {
            d["labels"] = json!(labels);
        }
        if let Some(at) = valid_iso(&w.created_at) {
            d["createdAt"] = json!(at);
        }
        if let Some(at) = project.as_ref().and_then(|p| valid_iso(&p.created_at)) {
            d["projectCreatedAt"] = json!(at);
        }
        d
    }

    fn matches(filter: &Value, d: &Value) -> bool {
        if let Some(pid) = filter["projectId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if d["projectId"] != pid {
                return false;
            }
        }
        if let Some(q) = filter["query"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let q = q.to_lowercase();
            let hit = ["name", "projectId", "id"]
                .iter()
                .any(|k| d[*k].as_str().unwrap_or("").to_lowercase().contains(&q));
            if !hit {
                return false;
            }
        }
        true
    }

    /// The update payload for `id` (None: nothing to send) and its sequenced form.
    fn sequence(&self, payload: Value, value: Option<&Value>, id: &str, sync: bool) -> Value {
        let mut coll = self.sync.lock().unwrap();
        match value {
            Some(v) => coll.replace(v.clone()),
            None => coll.remove(id),
        }
        let mut payload = payload;
        if sync {
            if let Some(seq) = coll.sequence_for(id) {
                payload["generation"] = json!(self.generation);
                payload["seq"] = json!(seq);
            }
        }
        payload
    }

    /// The `remove` payload's project parent (`buildWorkspaceRemoveUpdatePayload`).
    fn remove_payload(&self, id: &str) -> Value {
        let workspaces = self.registry.workspaces();
        let record = workspaces.iter().find(|w| w.workspace_id == id);
        let mut payload = json!({ "kind": "remove", "id": id });
        if let Some(w) = record {
            let project_alive = self
                .registry
                .projects()
                .iter()
                .any(|p| p.project_id == w.project_id && p.archived_at.is_none());
            if !project_alive {
                payload["removedProjectId"] = json!(w.project_id);
            } else if let Some(p) = self
                .empty_projects()
                .into_iter()
                .find(|p| p["projectId"] == w.project_id.as_str())
            {
                payload["emptyProject"] = p;
            }
        }
        payload
    }

    async fn run_pass(&self) {
        let _guard = self.pass.lock().await;
        let dirty = std::mem::take(&mut *self.dirty.lock().unwrap());
        if !dirty.all && dirty.ids.is_empty() {
            return;
        }
        if self.subs.lock().unwrap().is_empty() {
            return;
        }
        let descriptors = if dirty.all {
            self.build(None).await
        } else {
            self.build(Some(&dirty.ids)).await
        };
        let mut ids: HashSet<String> = if dirty.all {
            descriptors.keys().cloned().collect()
        } else {
            dirty.ids
        };
        if dirty.all {
            for sub in self.subs.lock().unwrap().values() {
                ids.extend(sub.last.keys().cloned());
            }
        }
        let mut ids: Vec<String> = ids.into_iter().collect();
        ids.sort();
        let mut outgoing: Vec<(mpsc::Sender<Value>, Value)> = Vec::new();
        {
            let mut subs = self.subs.lock().unwrap();
            for id in &ids {
                let full = descriptors.get(id);
                for sub in subs.values_mut() {
                    let shown = full.filter(|d| Self::matches(&sub.filter, d));
                    let last = sub.last.get(id);
                    let payload = match shown {
                        Some(d) => {
                            let next = json!({ "kind": "upsert", "workspace": d });
                            let seq = self.sequence(next.clone(), full, id, sub.sync);
                            if last == Some(&next) {
                                continue;
                            }
                            sub.last.insert(id.clone(), next);
                            seq
                        }
                        None => {
                            let removal = self.remove_payload(id);
                            let skip = match last {
                                Some(l) if l["kind"] == "remove" => {
                                    removal.get("removedProjectId").is_none()
                                        || l["removedProjectId"] == removal["removedProjectId"]
                                }
                                None => removal.get("removedProjectId").is_none(),
                                _ => false,
                            };
                            if skip {
                                continue;
                            }
                            sub.last.remove(id);
                            self.sequence(removal, full, id, sub.sync)
                        }
                    };
                    outgoing.push((sub.push.clone(), payload));
                }
            }
        }
        for (push, payload) in outgoing {
            let _ = push
                .send(json!({ "type": "session", "message": {
                    "type": "workspace_update", "payload": payload } }))
                .await;
        }
    }

    /// `handleFetchWorkspacesRequest`.
    pub async fn fetch(&self, message: &Value, conn: &str, push: &mpsc::Sender<Value>) {
        let request_id = message["requestId"].as_str().unwrap_or("").to_string();
        let subscription_id = message.get("subscribe").filter(|s| !s.is_null()).map(|s| {
            s["subscriptionId"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
        });
        let sync = message.get("sync").filter(|s| !s.is_null());
        let filter = message.get("filter").cloned().unwrap_or(Value::Null);
        let _guard = self.pass.lock().await;
        let result = if let Some(cursor) = sync {
            if !filter.is_null() {
                Err((
                    "invalid_request",
                    "Sequenced workspace directory reads do not support filters.".to_string(),
                ))
            } else {
                let all: Vec<Value> = self.build(None).await.into_values().collect();
                let mut coll = self.sync.lock().unwrap();
                coll.replace_all(all);
                let (entries, sync) = coll.read(&self.generation, cursor);
                Ok(json!({ "entries": entries, "emptyProjects": [],
                    "pageInfo": { "nextCursor": null, "prevCursor": null, "hasMore": false },
                    "sync": sync }))
            }
        } else {
            self.list_entries(message, &filter).await
        };
        let reply = match result {
            Ok(mut payload) => {
                payload["requestId"] = json!(request_id);
                if let Some(id) = &subscription_id {
                    payload["subscriptionId"] = json!(id);
                }
                json!({ "type": "session", "message": {
                    "type": "fetch_workspaces_response", "payload": payload } })
            }
            Err((code, error)) => json!({ "type": "session", "message": { "type": "rpc_error",
                "payload": { "requestId": request_id, "requestType": "fetch_workspaces_request",
                    "error": error, "code": code } } }),
        };
        let entries: Vec<Value> = reply["message"]["payload"]["entries"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let ok = reply["message"]["type"] == "fetch_workspaces_response";
        let _ = push.send(reply).await;
        if let (Some(_), true) = (subscription_id, ok) {
            let last = entries
                .into_iter()
                .filter_map(|mut e| {
                    let id = e["id"].as_str()?.to_string();
                    if let Some(o) = e.as_object_mut() {
                        o.remove("syncSeq");
                    }
                    Some((id, json!({ "kind": "upsert", "workspace": e })))
                })
                .collect();
            self.subs.lock().unwrap().insert(
                conn.to_string(),
                Sub {
                    sync: sync.is_some(),
                    filter,
                    push: push.clone(),
                    last,
                    status: HashMap::new(),
                },
            );
        }
    }

    /// `listFetchEntries`: filtered, sorted and paged.
    async fn list_entries(
        &self,
        message: &Value,
        filter: &Value,
    ) -> Result<Value, (&'static str, String)> {
        let sort = PAGER.sort(&message["sort"]);
        let mut entries: Vec<(Position, Value)> = self
            .build(None)
            .await
            .into_values()
            .filter(|d| filter.is_null() || Self::matches(filter, d))
            .map(|d| {
                let id = d["id"].as_str().unwrap_or("");
                (Position::new(id, &sort, |key| sort_value(&d, key)), d)
            })
            .collect();
        entries.sort_by(|(a, _), (b, _)| a.compare(b, &sort));
        let cursor = message["page"]["cursor"].as_str().filter(|c| !c.is_empty());
        if let Some(token) = cursor {
            let after = PAGER
                .decode(token, &sort)
                .map_err(|e| ("invalid_cursor", e))?;
            entries.retain(|(at, _)| at.compare(&after, &sort).is_gt());
        }
        let limit = message["page"]["limit"]
            .as_u64()
            .map_or(DEFAULT_LIMIT, |l| l as usize);
        let has_more = entries.len() > limit;
        entries.truncate(limit);
        let next = entries
            .last()
            .filter(|_| has_more)
            .map(|(at, _)| at.encode(&sort));
        let entries: Vec<Value> = entries.into_iter().map(|(_, d)| d).collect();
        let project_filter = filter["projectId"].as_str().map(str::trim);
        let empty = if cursor.is_some() {
            Vec::new()
        } else {
            self.empty_projects()
                .into_iter()
                .filter(|p| project_filter.is_none_or(|f| f.is_empty() || p["projectId"] == f))
                .collect()
        };
        Ok(json!({ "entries": entries, "emptyProjects": empty,
            "pageInfo": { "nextCursor": next, "prevCursor": cursor, "hasMore": has_more } }))
    }
}

// ---------------------------------------------------------------------------
// Sorting for fetch_workspaces.

const PAGER: Pager = Pager {
    keys: &["status_priority", "activity_at", "name", "project_id"],
    default_sort: ("activity_at", false),
    label: "fetch_workspaces",
};

fn sort_value(d: &Value, key: &str) -> Value {
    match key {
        "status_priority" => json!(priority(d["status"].as_str().unwrap_or("done"))),
        "activity_at" => d["activityAt"]
            .as_str()
            .and_then(super::archive_bundle::parse_iso_ms)
            .map_or(Value::Null, |ms| json!(ms)),
        "name" => json!(d["name"].as_str().unwrap_or("").to_lowercase()),
        _ => json!(d["projectId"].as_str().unwrap_or("").to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkout_status_update_projects_the_snapshot() {
        let snap = super::super::git_runtime::Snapshot {
            git: json!({ "isGit": true, "repoRoot": "/r", "mainRepoRoot": null,
                "currentBranch": "main", "isDirty": false, "baseRef": "main",
                "aheadBehind": null, "upstreamRef": null, "aheadOfOrigin": null,
                "behindOfOrigin": null, "hasRemote": true, "remoteUrl": "u",
                "isFroggOwnedWorktree": false, "diffStat": null, "error": null, "requestId": "" }),
            forge: json!({ "featuresEnabled": true, "forge": "github",
                "pullRequest": { "number": 3 }, "error": { "message": "x" } }),
        };
        let p = checkout_status_update_payload("/r", &snap);
        assert_eq!(p["requestId"], "subscription:/r");
        assert_eq!(p["cwd"], "/r");
        assert!(p.get("diffStat").is_none());
        assert_eq!(p["currentBranch"], "main");
        assert_eq!(p["prStatus"]["status"]["number"], 3);
        assert_eq!(p["prStatus"]["githubFeaturesEnabled"], true);
        assert_eq!(p["prStatus"]["forge"], "github");
        assert_eq!(p["prStatus"]["error"]["message"], "x");
        assert_eq!(p["prStatus"]["requestId"], "subscription:/r");

        let not_git = super::super::git_runtime::Snapshot {
            git: json!({ "isGit": false }),
            forge: json!({ "featuresEnabled": false, "pullRequest": null, "error": null }),
        };
        let p = checkout_status_update_payload("/n", &not_git);
        assert_eq!(p["isGit"], false);
        assert_eq!(p["hasRemote"], false);
        assert!(p["prStatus"]["status"].is_null());
        assert!(p["prStatus"]["error"].is_null());
    }

    #[test]
    fn buckets_follow_the_protocol() {
        assert_eq!(agent_bucket(&json!({ "status": "running" })), "running");
        assert_eq!(
            agent_bucket(&json!({ "status": "idle", "pendingPermissions": [{}] })),
            "needs_input"
        );
        assert_eq!(agent_bucket(&json!({ "status": "error" })), "failed");
        assert_eq!(
            agent_bucket(&json!({ "status": "idle", "requiresAttention": true })),
            "attention"
        );
        assert_eq!(agent_bucket(&json!({ "status": "idle" })), "done");
        assert_eq!(
            terminal_bucket(&json!({ "state": "working" })),
            Some("running")
        );
    }

    /// Regression (WSP-18): a working terminal shows on its workspace, and only there.
    #[tokio::test]
    async fn terminal_activity_shows_on_the_workspace() {
        use crate::terminals::ActivityState;
        let home = std::env::temp_dir().join(format!("frogg-dir-{}", uuid::Uuid::new_v4()));
        let cwd = home.join("w");
        std::fs::create_dir_all(&cwd).unwrap();
        let layout = crate::store::Layout::new(&home);
        std::fs::create_dir_all(layout.workspaces_file().parent().unwrap()).unwrap();
        let record = |id: &str| {
            json!({ "workspaceId": id, "projectId": "p", "cwd": cwd, "kind": "directory",
                "displayName": "w", "createdAt": "2026-01-01T00:00:00.000Z",
                "updatedAt": "2026-01-01T00:00:00.000Z", "archivedAt": null })
        };
        std::fs::write(
            layout.workspaces_file(),
            json!([record("w1"), record("w2")]).to_string(),
        )
        .unwrap();
        let dir = Arc::new(Directory::new(
            crate::agents::Hub::load(&home),
            Arc::new(super::super::registry::Registry::new(&home, None)),
        ));
        let terminals = crate::terminals::Registry::new(None);
        dir.follow_terminals(&terminals);
        let launch = crate::terminals::Launch::new("/bin/sh", vec!["-c".into(), "sleep 30".into()]);
        let info = terminals
            .create(crate::terminals::Create {
                cwd: cwd.to_str().unwrap(),
                workspace_id: "w1",
                name: None,
                launch: &launch,
                explicit_command: true,
                rows: 24,
                cols: 80,
            })
            .unwrap();
        let statuses = || async {
            let all = dir.build(None).await;
            let status = |id: &str| all[id]["status"].as_str().unwrap().to_string();
            (status("w1"), status("w2"))
        };
        let marked = || async {
            tokio::time::timeout(std::time::Duration::from_secs(20), dir.wake.notified())
                .await
                .unwrap();
            std::mem::take(&mut *dir.dirty.lock().unwrap()).ids
        };
        assert_eq!(statuses().await, ("done".into(), "done".into()));
        for (state, status) in [
            (ActivityState::Working, "running"),
            (ActivityState::Attention, "needs_input"),
        ] {
            terminals.set_activity(&info.id, state);
            assert_eq!(marked().await, HashSet::from(["w1".to_string()]));
            assert_eq!(statuses().await, (status.into(), "done".into()));
        }
        // Closing it takes the status away again.
        terminals.kill(&info.id);
        assert_eq!(marked().await, HashSet::from(["w1".to_string()]));
        assert_eq!(statuses().await, ("done".into(), "done".into()));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn root_agent_stops_at_another_workspace() {
        let parent = json!({ "id": "p", "workspaceId": "w1" });
        let child = json!({ "id": "c", "workspaceId": "w1",
            "labels": { PARENT_AGENT_ID_LABEL: "p" } });
        let other = json!({ "id": "o", "workspaceId": "w2",
            "labels": { PARENT_AGENT_ID_LABEL: "p" } });
        let by_id: HashMap<String, &Value> = [
            ("p".into(), &parent),
            ("c".into(), &child),
            ("o".into(), &other),
        ]
        .into();
        assert_eq!(root_agent(&child, &by_id).unwrap()["id"], "p");
        assert_eq!(root_agent(&other, &by_id).unwrap()["id"], "o");
    }
}
