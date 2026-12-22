//! Native bodies for the agent MCP to-do tools (`agent/tools/todo-tools.ts`) over a port of
//! `project-todos/` (`ProjectTodoService`, `ProjectTodoStore`, `operations.ts`).
//!
//! Storage is Node's, byte for byte: `<project todo root>/.frogg/todos/index.json`
//! (`JSON.stringify(index, null, 2)` plus a newline), one markdown plan per item under
//! `plans/<id>.md`, and a `.gitignore` written once. The todo root comes from the project
//! and workspace registries under FROGG_HOME (`resolveProjectTodoRoot`). Node keeps no
//! to-do cache: every operation re-reads the index, and so does this module.
//!
//! Not shared with Node: its per-root promise lock is in-process only, and its change
//! listeners (the session `project_todo_changed` pushes) never see a write made here.
//! `TodoStore::with_on_change` hands each committed change to the caller so it can be
//! relayed. Without `with_agent_running`, `call` answers None: claim `stale` flags and
//! takeovers depend on which agents run, which only the caller knows.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Map, Value};

use crate::store::atomic::write_file_atomic;
use crate::store::registry::{load_projects, load_workspaces, WorkspaceKind};

const TITLE_MAX: usize = 200;
const DESCRIPTION_MAX: usize = 20_000;
const CATEGORY_MAX: usize = 64;
const NOTE_MAX: usize = 4_000;
const PLAN_MAX: usize = 200_000;
const GITIGNORE_CONTENT: &str = "# Managed by the Frogg daemon. Project to-dos stay local.\n*\n";
pub(super) const STATUSES: [&str; 7] = [
    "backlog",
    "ready",
    "claimed",
    "in_progress",
    "review",
    "done",
    "blocked",
];
const CREATE_STATUSES: [&str; 5] = ["backlog", "ready", "review", "done", "blocked"];
pub(super) const PRIORITIES: [&str; 4] = ["low", "medium", "high", "urgent"];

/// The MCP caller, resolved as `resolveCaller` in todo-tools.ts does.
#[derive(Debug, Clone)]
pub struct TodoCaller {
    pub project_id: String,
    pub agent_id: String,
    pub session_id: Option<String>,
    pub workspace_id: String,
    pub branch: Option<String>,
}

/// A committed change, as `ProjectTodoChange { kind: "upsert" }` (summary projection).
#[derive(Debug, Clone)]
pub struct TodoChange {
    pub project_id: String,
    pub item: Value,
    /// Set for a deletion (`kind: "remove"`); `item` is then null.
    pub removed_id: Option<String>,
}

impl TodoChange {
    /// The `project.todo.changed` payload.
    pub fn payload(&self) -> Value {
        match &self.removed_id {
            Some(id) => json!({ "kind": "remove", "projectId": self.project_id, "todoId": id }),
            None => json!({ "kind": "upsert", "projectId": self.project_id, "item": self.item }),
        }
    }
}

type IsRunning = Arc<dyn Fn(&str) -> bool + Send + Sync>;
type OnChange = Arc<dyn Fn(TodoChange) + Send + Sync>;

pub struct TodoStore {
    home: PathBuf,
    /// Serialises every read-modify-write, as Node's per-root lock does (one lock for all
    /// roots here: to-do writes are rare and small).
    lock: Mutex<()>,
    is_running: Option<IsRunning>,
    on_change: Option<OnChange>,
}

impl TodoStore {
    #[allow(non_snake_case)]
    pub fn new(froggHome: &Path) -> Self {
        Self {
            home: froggHome.to_path_buf(),
            lock: Mutex::new(()),
            is_running: None,
            on_change: None,
        }
    }

    /// Node's `isAgentRunning`: the agent exists and its lifecycle is not `closed`.
    pub fn with_agent_running(mut self, f: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.is_running = Some(Arc::new(f));
        self
    }

    /// Called after each committed write, where Node would notify its listeners.
    pub fn with_on_change(mut self, f: impl Fn(TodoChange) + Send + Sync + 'static) -> Self {
        self.on_change = Some(Arc::new(f));
        self
    }
}

// ---------------------------------------------------------------------------------------
// Persisted shapes, in zod schema key order so re-serialisation matches Node.

fn required_nullable<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(d)
}

/// `order: z.number().nullable().optional()`: absent stays absent, null stays null, and
/// the number keeps its textual form.
fn present_value<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    let v = Value::deserialize(d)?;
    if !(v.is_null() || v.is_number()) {
        return Err(serde::de::Error::custom("order must be a number or null"));
    }
    Ok(Some(v))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Claim {
    agent_id: String,
    #[serde(deserialize_with = "required_nullable")]
    session_id: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    workspace_id: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    branch: Option<String>,
    claimed_at: String,
    last_heartbeat: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    title: String,
    description: String,
    #[serde(deserialize_with = "required_nullable")]
    category: Option<String>,
    priority: String,
    status: String,
    allow_parallel: bool,
    claims: Vec<Claim>,
    progress: Vec<Progress>,
    created_at: String,
    updated_at: String,
    #[serde(deserialize_with = "required_nullable")]
    plan_updated_at: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    order: Option<Value>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Index {
    version: u8,
    items: Vec<Item>,
}

fn parse_index(raw: &str) -> Option<Index> {
    let index: Index = serde_json::from_str(raw).ok()?;
    let valid = index.version == 1
        && index.items.iter().all(|i| {
            PRIORITIES.contains(&i.priority.as_str()) && STATUSES.contains(&i.status.as_str())
        });
    valid.then_some(index)
}

// ---------------------------------------------------------------------------------------
// Errors.

enum Fail {
    /// `ProjectTodoError`: a structured `todoErrorResult`.
    Todo {
        code: &'static str,
        message: String,
        claimants: Option<Vec<Value>>,
    },
    /// Anything else Node's handler would throw (`createToolError`).
    Thrown(String),
}

fn todo_err(code: &'static str, message: impl Into<String>) -> Fail {
    Fail::Todo {
        code,
        message: message.into(),
        claimants: None,
    }
}

fn io_err(e: std::io::Error) -> Fail {
    Fail::Thrown(e.to_string())
}

// ---------------------------------------------------------------------------------------
// Text helpers matching JS semantics.

fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}')
}

fn normalize_title(title: &str) -> Result<String, Fail> {
    let t = js_trim(title);
    if t.is_empty() {
        return Err(todo_err("invalid_request", "title must not be empty"));
    }
    if js_len(t) > TITLE_MAX {
        return Err(todo_err(
            "invalid_request",
            format!("title must be at most {TITLE_MAX} characters"),
        ));
    }
    Ok(t.to_string())
}

fn normalize_description(d: &str) -> Result<String, Fail> {
    if js_len(d) > DESCRIPTION_MAX {
        return Err(todo_err(
            "invalid_request",
            format!("description must be at most {DESCRIPTION_MAX} characters"),
        ));
    }
    Ok(d.to_string())
}

fn normalize_category(c: Option<&str>) -> Result<Option<String>, Fail> {
    let t = js_trim(c.unwrap_or(""));
    if t.is_empty() {
        return Ok(None);
    }
    if js_len(t) > CATEGORY_MAX {
        return Err(todo_err(
            "invalid_request",
            format!("category must be at most {CATEGORY_MAX} characters"),
        ));
    }
    Ok(Some(t.to_string()))
}

fn normalize_note(note: &str) -> Result<String, Fail> {
    let t = js_trim(note);
    if t.is_empty() {
        return Err(todo_err("invalid_request", "note must not be empty"));
    }
    if js_len(t) > NOTE_MAX {
        return Err(todo_err(
            "invalid_request",
            format!("note must be at most {NOTE_MAX} characters"),
        ));
    }
    Ok(t.to_string())
}

fn is_valid_todo_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Node's `path.resolve` for one argument: absolute against the cwd, lexically normalised.
fn path_resolve(p: &str) -> PathBuf {
    let base = Path::new(p);
    let joined = if base.is_absolute() {
        base.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(base)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// Operations (operations.ts).

struct Ctx<'a> {
    is_running: &'a (dyn Fn(&str) -> bool + Send + Sync),
    now: String,
}

fn claim_views(claims: &[Claim], ctx: &Ctx) -> Vec<Value> {
    claims
        .iter()
        .map(|c| {
            let mut v = serde_json::to_value(c).expect("claim serialises");
            v.as_object_mut()
                .expect("object")
                .insert("stale".into(), Value::Bool(!(ctx.is_running)(&c.agent_id)));
            v
        })
        .collect()
}

fn to_summary(item: &Item, ctx: &Ctx) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".into(), json!(item.id));
    m.insert("title".into(), json!(item.title));
    m.insert("description".into(), json!(item.description));
    m.insert("category".into(), json!(item.category));
    m.insert("priority".into(), json!(item.priority));
    m.insert("status".into(), json!(item.status));
    m.insert("allowParallel".into(), json!(item.allow_parallel));
    m.insert("createdAt".into(), json!(item.created_at));
    m.insert("updatedAt".into(), json!(item.updated_at));
    m.insert("planUpdatedAt".into(), json!(item.plan_updated_at));
    if let Some(order) = &item.order {
        m.insert("order".into(), order.clone());
    }
    m.insert(
        "claims".into(),
        Value::Array(claim_views(&item.claims, ctx)),
    );
    m.insert("progressCount".into(), json!(item.progress.len()));
    m.insert(
        "lastProgress".into(),
        item.progress
            .last()
            .map(|p| serde_json::to_value(p).expect("progress serialises"))
            .unwrap_or(Value::Null),
    );
    m
}

fn find_item<'a>(index: &'a mut Index, id: &str) -> Result<&'a mut Item, Fail> {
    index
        .items
        .iter_mut()
        .find(|i| i.id == id)
        .ok_or_else(|| todo_err("todo_not_found", format!("To-do not found: {id}")))
}

fn describe_claimants(views: &[Value]) -> String {
    views
        .iter()
        .map(|v| {
            let mut s = format!("agent {}", v["agentId"].as_str().unwrap_or(""));
            if let Some(ws) = v["workspaceId"].as_str().filter(|w| !w.is_empty()) {
                s.push_str(&format!(" in workspace {ws}"));
            }
            if v["stale"] == Value::Bool(true) {
                s.push_str(" (stale)");
            }
            s
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn claim_item(item: &mut Item, caller: &TodoCaller, takeover: bool, ctx: &Ctx) -> Result<(), Fail> {
    let now = &ctx.now;
    if item.status == "done" {
        return Err(todo_err(
            "invalid_request",
            "A done to-do cannot be claimed",
        ));
    }
    if let Some(own) = item
        .claims
        .iter_mut()
        .find(|c| c.agent_id == caller.agent_id)
    {
        if caller.session_id.is_some() {
            own.session_id = caller.session_id.clone();
        }
        own.workspace_id = Some(caller.workspace_id.clone());
        if caller.branch.is_some() {
            own.branch = caller.branch.clone();
        }
        own.last_heartbeat = now.clone();
        item.updated_at = now.clone();
        return Ok(());
    }
    if !item.claims.is_empty() && !item.allow_parallel {
        let views = claim_views(&item.claims, ctx);
        if !takeover {
            return Err(Fail::Todo {
                code: "claim_conflict",
                message: format!(
                    "To-do {} is claimed by {}",
                    item.id,
                    describe_claimants(&views)
                ),
                claimants: Some(views),
            });
        }
        if views.iter().any(|v| v["stale"] != Value::Bool(true)) {
            return Err(Fail::Todo {
                code: "takeover_not_allowed",
                message: format!(
                    "To-do {} is claimed by a running agent; takeover only replaces stale claims",
                    item.id
                ),
                claimants: Some(views),
            });
        }
        let from: Vec<String> = item.claims.drain(..).map(|c| c.agent_id).collect();
        item.progress.push(Progress {
            at: now.clone(),
            agent_id: Some(caller.agent_id.clone()),
            note: format!("Took over stale claim from {}", from.join(", ")),
        });
    }
    item.claims.push(Claim {
        agent_id: caller.agent_id.clone(),
        session_id: caller.session_id.clone(),
        workspace_id: Some(caller.workspace_id.clone()),
        branch: caller.branch.clone(),
        claimed_at: now.clone(),
        last_heartbeat: now.clone(),
    });
    if item.status == "backlog" || item.status == "ready" {
        item.status = "claimed".into();
    }
    item.updated_at = now.clone();
    Ok(())
}

fn release_item(item: &mut Item, agent_id: &str, now: &str) -> bool {
    let before = item.claims.len();
    item.claims.retain(|c| c.agent_id != agent_id);
    if item.claims.len() == before {
        return false;
    }
    if item.claims.is_empty() && (item.status == "claimed" || item.status == "in_progress") {
        item.status = "ready".into();
    }
    item.updated_at = now.to_string();
    true
}

fn append_progress(item: &mut Item, note: &str, agent_id: &str, now: &str) -> Result<(), Fail> {
    let note = normalize_note(note)?;
    item.progress.push(Progress {
        at: now.to_string(),
        agent_id: (!agent_id.is_empty()).then(|| agent_id.to_string()),
        note,
    });
    if !agent_id.is_empty() {
        if let Some(own) = item.claims.iter_mut().find(|c| c.agent_id == agent_id) {
            own.last_heartbeat = now.to_string();
        }
    }
    item.updated_at = now.to_string();
    Ok(())
}

fn generate_id() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut base36 = String::new();
    let mut n = millis;
    loop {
        let d = (n % 36) as u32;
        base36.insert(0, std::char::from_digit(d, 36).expect("digit"));
        n /= 36;
        if n == 0 {
            break;
        }
    }
    let bytes = uuid::Uuid::new_v4();
    let hex: String = bytes.as_bytes()[..4]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("t{base36}{hex}")
}

// ---------------------------------------------------------------------------------------
// Files (store.ts) and root resolution (service.ts).

struct Files {
    dir: PathBuf,
}

impl Files {
    fn index_path(&self) -> PathBuf {
        self.dir.join("index.json")
    }

    fn plan_path(&self, id: &str) -> Result<PathBuf, Fail> {
        if !is_valid_todo_id(id) {
            return Err(Fail::Thrown(format!("Invalid to-do id: {id}")));
        }
        Ok(self.dir.join("plans").join(format!("{id}.md")))
    }

    fn read_index(&self) -> Result<Index, Fail> {
        let path = self.index_path();
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Index {
                    version: 1,
                    items: Vec::new(),
                })
            }
            Err(e) => return Err(io_err(e)),
        };
        parse_index(&raw).ok_or_else(|| {
            Fail::Thrown(format!(
                "Project to-do index is unreadable: {}",
                path.display()
            ))
        })
    }

    fn ensure_gitignore(&self) -> Result<(), Fail> {
        let target = self.dir.join(".gitignore");
        if target.exists() {
            return Ok(());
        }
        write_file_atomic(&target, GITIGNORE_CONTENT.as_bytes()).map_err(io_err)
    }

    fn write_index(&self, index: &Index) -> Result<(), Fail> {
        self.ensure_gitignore()?;
        let mut text =
            serde_json::to_string_pretty(index).map_err(|e| Fail::Thrown(e.to_string()))?;
        text.push('\n');
        write_file_atomic(&self.index_path(), text.as_bytes()).map_err(io_err)
    }

    fn read_plan(&self, id: &str) -> Result<Option<String>, Fail> {
        match std::fs::read_to_string(self.plan_path(id)?) {
            Ok(plan) => Ok(Some(plan)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err(e)),
        }
    }

    fn write_plan(&self, item: &mut Item, plan: &str, now: &str) -> Result<(), Fail> {
        if js_len(plan) > PLAN_MAX {
            return Err(todo_err(
                "invalid_request",
                format!("plan must be at most {PLAN_MAX} characters"),
            ));
        }
        self.ensure_gitignore()?;
        write_file_atomic(&self.plan_path(&item.id)?, plan.as_bytes()).map_err(io_err)?;
        item.plan_updated_at = Some(now.to_string());
        item.updated_at = now.to_string();
        Ok(())
    }

    fn detail(&self, item: &Item, ctx: &Ctx) -> Result<Value, Fail> {
        let mut m = to_summary(item, ctx);
        m.insert(
            "progress".into(),
            serde_json::to_value(&item.progress).expect("progress serialises"),
        );
        m.insert("plan".into(), json!(self.read_plan(&item.id)?));
        Ok(Value::Object(m))
    }
}

/// `resolveRoot` + `resolveProjectTodoRoot`, from the registry files under FROGG_HOME.
fn resolve_root(home: &Path, project_id: &str) -> Result<PathBuf, Fail> {
    let projects_dir = home.join("projects");
    let project = load_projects(&projects_dir.join("projects.json"))
        .into_iter()
        .find(|p| p.project_id == project_id)
        .ok_or_else(|| {
            todo_err(
                "project_not_found",
                format!("Project not found: {project_id}"),
            )
        })?;
    let mut own: Vec<_> = load_workspaces(&projects_dir.join("workspaces.json"))
        .into_iter()
        .filter(|w| w.project_id == project_id)
        .collect();
    own.sort_by_key(|w| w.archived_at.is_some());
    let main_root = own
        .iter()
        .find_map(|w| w.main_repo_root.clone().filter(|r| !r.is_empty()));
    let checkout = own.iter().find(|w| w.kind == WorkspaceKind::LocalCheckout);
    let candidate = main_root
        .or_else(|| {
            checkout.map(|w| {
                w.worktree_root
                    .clone()
                    .filter(|r| !r.is_empty())
                    .unwrap_or_else(|| w.cwd.clone())
            })
        })
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| project.root_path.clone());
    let resolved = path_resolve(&candidate);
    let is_worktree_root = own
        .iter()
        .filter(|w| w.kind == WorkspaceKind::Worktree)
        .flat_map(|w| [w.worktree_root.clone(), Some(w.cwd.clone())])
        .flatten()
        .filter(|v| !v.is_empty())
        .any(|v| path_resolve(&v) == resolved);
    if is_worktree_root {
        return Err(todo_err(
            "project_todos_unavailable",
            format!("Cannot resolve the main checkout for project {project_id}"),
        ));
    }
    Ok(resolved)
}

// ---------------------------------------------------------------------------------------
// Argument parsing: None means zod would reject (or we are unsure), so Node answers.

fn opt_str<'a>(args: &'a Map<String, Value>, key: &str) -> Option<Option<&'a str>> {
    match args.get(key) {
        None => Some(None),
        Some(Value::String(s)) => Some(Some(s)),
        Some(_) => None,
    }
}

fn req_str<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)?.as_str()
}

fn opt_bool(args: &Map<String, Value>, key: &str) -> Option<Option<bool>> {
    match args.get(key) {
        None => Some(None),
        Some(Value::Bool(b)) => Some(Some(*b)),
        Some(_) => None,
    }
}

fn opt_enum<'a>(
    args: &'a Map<String, Value>,
    key: &str,
    allowed: &[&str],
) -> Option<Option<&'a str>> {
    let v = opt_str(args, key)?;
    match v {
        Some(s) if !allowed.contains(&s) => None,
        other => Some(other),
    }
}

fn opt_note<'a>(args: &'a Map<String, Value>) -> Option<Option<&'a str>> {
    let note = opt_str(args, "note")?;
    match note {
        Some(n) if js_len(n) > NOTE_MAX => None,
        other => Some(other),
    }
}

enum Op<'a> {
    List {
        statuses: Vec<&'a str>,
        category: Option<&'a str>,
    },
    Get(&'a str),
    Create {
        title: &'a str,
        description: Option<&'a str>,
        category: Option<&'a str>,
        priority: Option<&'a str>,
        status: Option<&'a str>,
        allow_parallel: Option<bool>,
        plan: Option<&'a str>,
    },
    Update {
        id: &'a str,
        title: Option<&'a str>,
        description: Option<&'a str>,
        /// None: absent; Some(None): null.
        category: Option<Option<&'a str>>,
        priority: Option<&'a str>,
        allow_parallel: Option<bool>,
        /// `order` (session RPC only): None absent, Some(Null) clears.
        order: Option<Value>,
    },
    UpdatePlan(&'a str, &'a str),
    /// A user's release (session RPC): one agent's claim, or every claim with None.
    ReleaseAny(&'a str, Option<&'a str>),
    Claim(&'a str, bool),
    Release(&'a str),
    Progress(&'a str, &'a str),
    SetStatus(&'a str, &'a str, Option<&'a str>),
}

fn parse<'a>(name: &str, args: &'a Map<String, Value>) -> Option<Op<'a>> {
    Some(match name {
        "todo_list" => {
            let statuses = match args.get("status") {
                None => Vec::new(),
                Some(Value::Array(values)) => values
                    .iter()
                    .map(|v| v.as_str().filter(|s| STATUSES.contains(s)))
                    .collect::<Option<Vec<_>>>()?,
                Some(_) => return None,
            };
            Op::List {
                statuses,
                category: opt_str(args, "category")?,
            }
        }
        "todo_get" => Op::Get(req_str(args, "todoId")?),
        "todo_create" => Op::Create {
            title: req_str(args, "title")?,
            description: opt_str(args, "description")?,
            category: opt_str(args, "category")?,
            priority: opt_enum(args, "priority", &PRIORITIES)?,
            status: opt_enum(args, "status", &CREATE_STATUSES)?,
            allow_parallel: opt_bool(args, "allowParallel")?,
            plan: opt_str(args, "plan")?,
        },
        "todo_update" => Op::Update {
            id: req_str(args, "todoId")?,
            title: opt_str(args, "title")?,
            description: opt_str(args, "description")?,
            category: match args.get("category") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(Value::String(s)) => Some(Some(s)),
                Some(_) => return None,
            },
            priority: opt_enum(args, "priority", &PRIORITIES)?,
            allow_parallel: opt_bool(args, "allowParallel")?,
            order: None,
        },
        "todo_update_plan" => Op::UpdatePlan(req_str(args, "todoId")?, req_str(args, "plan")?),
        "todo_claim" => Op::Claim(
            req_str(args, "todoId")?,
            opt_bool(args, "takeover")?.unwrap_or(false),
        ),
        "todo_release" => Op::Release(req_str(args, "todoId")?),
        "todo_progress" => {
            let note = req_str(args, "note")?;
            if js_len(note) > NOTE_MAX {
                return None;
            }
            Op::Progress(req_str(args, "todoId")?, note)
        }
        "todo_set_status" => {
            let status = req_str(args, "status")?;
            if !STATUSES.contains(&status) {
                return None;
            }
            Op::SetStatus(req_str(args, "todoId")?, status, opt_note(args)?)
        }
        _ => return None,
    })
}

/// `resolveCaller` throws only `ProjectTodoError`s; recover the code from its message.
fn caller_error(message: String) -> Fail {
    if message.starts_with("Project to-do tools are only available") {
        todo_err("invalid_request", message)
    } else if message.starts_with("Caller agent ") || message.starts_with("Workspace not found: ") {
        todo_err("project_not_found", message)
    } else {
        Fail::Thrown(message)
    }
}

// ---------------------------------------------------------------------------------------
// Entry point.

/// The MCP tools/call `result` value, or None when Node must answer (unknown tool, args
/// zod would reject, or no `with_agent_running` configured).
pub async fn call(
    store: &TodoStore,
    name: &str,
    args: &Map<String, Value>,
    caller: Result<TodoCaller, String>,
) -> Option<Value> {
    let is_running = store.is_running.clone()?;
    let op = parse(name, args)?;
    let outcome = caller
        .map_err(caller_error)
        .and_then(|caller| run(store, &*is_running, op, &caller));
    Some(match outcome {
        Ok(structured) => json!({
            "content": [{ "type": "text", "text": super::tools::model_text(&structured) }],
            "structuredContent": structured,
        }),
        Err(Fail::Todo {
            code,
            message,
            claimants,
        }) => {
            let mut error = Map::new();
            error.insert("code".into(), json!(code));
            error.insert("message".into(), json!(message));
            if let Some(c) = claimants {
                error.insert("claimants".into(), Value::Array(c));
            }
            let payload = json!({ "error": error });
            json!({
                "content": [{ "type": "text", "text": payload.to_string() }],
                "structuredContent": payload,
                "isError": true,
            })
        }
        Err(Fail::Thrown(message)) => json!({
            "content": [{ "type": "text", "text": message }],
            "isError": true,
        }),
    })
}

fn run(
    store: &TodoStore,
    is_running: &(dyn Fn(&str) -> bool + Send + Sync),
    op: Op,
    caller: &TodoCaller,
) -> Result<Value, Fail> {
    let project_id = caller.project_id.as_str();
    let root = resolve_root(&store.home, project_id)?;
    let files = Files {
        dir: root.join(".frogg").join("todos"),
    };
    let _guard = store.lock.lock().unwrap_or_else(|p| p.into_inner());
    let ctx = Ctx {
        is_running,
        now: crate::now_iso8601(),
    };
    let mut index = files.read_index()?;
    let now = ctx.now.clone();

    // Reads.
    match op {
        Op::List { statuses, category } => {
            let category = match category {
                Some(c) => Some(normalize_category(Some(c))?),
                None => None,
            };
            let items: Vec<Value> = index
                .items
                .iter()
                .filter(|i| statuses.is_empty() || statuses.contains(&i.status.as_str()))
                .filter(|i| category.as_ref().is_none_or(|c| &i.category == c))
                .map(|i| Value::Object(to_summary(i, &ctx)))
                .collect();
            let mut categories: Vec<String> = index
                .items
                .iter()
                .filter_map(|i| i.category.clone())
                .collect();
            categories.sort_by(|a, b| crate::files::locale_compare(a, b));
            categories.dedup();
            return Ok(
                json!({ "projectId": project_id, "items": items, "categories": categories }),
            );
        }
        Op::Get(id) => {
            let item = find_item(&mut index, id)?;
            return Ok(json!({ "item": files.detail(item, &ctx)? }));
        }
        _ => {}
    }

    // Mutations (`mutate`): apply, then write unless unchanged.
    let (pos, changed) = match op {
        Op::Create {
            title,
            description,
            category,
            priority,
            status,
            allow_parallel,
            plan,
        } => {
            let mut id = generate_id();
            while index.items.iter().any(|i| i.id == id) {
                id = generate_id();
            }
            let status = status.unwrap_or("backlog");
            let mut item = Item {
                id,
                title: normalize_title(title)?,
                description: normalize_description(description.unwrap_or(""))?,
                category: normalize_category(category)?,
                priority: priority.unwrap_or("medium").to_string(),
                status: status.to_string(),
                allow_parallel: allow_parallel.unwrap_or(false),
                claims: Vec::new(),
                progress: Vec::new(),
                created_at: now.clone(),
                updated_at: now.clone(),
                plan_updated_at: None,
                order: None,
            };
            if let Some(plan) = plan.filter(|p| !p.is_empty()) {
                files.write_plan(&mut item, plan, &now)?;
            }
            index.items.push(item);
            (index.items.len() - 1, true)
        }
        Op::Update {
            id,
            title,
            description,
            category,
            priority,
            allow_parallel,
            order,
        } => {
            let item = find_item(&mut index, id)?;
            if let Some(o) = order {
                item.order = (!o.is_null()).then_some(o);
            }
            if let Some(t) = title {
                item.title = normalize_title(t)?;
            }
            if let Some(d) = description {
                item.description = normalize_description(d)?;
            }
            if let Some(c) = category {
                item.category = normalize_category(c)?;
            }
            if let Some(p) = priority {
                item.priority = p.to_string();
            }
            if let Some(a) = allow_parallel {
                item.allow_parallel = a;
            }
            let any = title.is_some()
                || description.is_some()
                || category.is_some()
                || priority.is_some()
                || allow_parallel.is_some();
            if any {
                item.updated_at = now.clone();
            }
            (position(&index, id), true)
        }
        Op::UpdatePlan(id, plan) => {
            let item = find_item(&mut index, id)?;
            files.write_plan(item, plan, &now)?;
            (position(&index, id), true)
        }
        Op::Claim(id, takeover) => {
            let item = find_item(&mut index, id)?;
            claim_item(item, caller, takeover, &ctx)?;
            (position(&index, id), true)
        }
        Op::Release(id) => {
            let item = find_item(&mut index, id)?;
            if !release_item(item, &caller.agent_id, &now) {
                return Err(todo_err(
                    "not_claimed",
                    format!("To-do {id} is not claimed by {}", caller.agent_id),
                ));
            }
            (position(&index, id), true)
        }
        Op::ReleaseAny(id, agent) => {
            let item = find_item(&mut index, id)?;
            let before = item.claims.len();
            match agent {
                Some(agent) => item.claims.retain(|c| c.agent_id != agent),
                None => item.claims.clear(),
            }
            let changed = item.claims.len() != before;
            if changed {
                if item.claims.is_empty()
                    && (item.status == "claimed" || item.status == "in_progress")
                {
                    item.status = "ready".into();
                }
                item.updated_at = now.clone();
            }
            (position(&index, id), changed)
        }
        Op::Progress(id, note) => {
            let item = find_item(&mut index, id)?;
            append_progress(item, note, &caller.agent_id, &now)?;
            (position(&index, id), true)
        }
        Op::SetStatus(id, status, note) => {
            let item = find_item(&mut index, id)?;
            if let Some(n) = note.filter(|n| !js_trim(n).is_empty()) {
                append_progress(item, n, &caller.agent_id, &now)?;
            }
            item.status = status.to_string();
            if status == "done" {
                item.claims.clear();
            }
            item.updated_at = now.clone();
            (position(&index, id), true)
        }
        Op::List { .. } | Op::Get(_) => unreachable!("handled above"),
    };
    if changed {
        files.write_index(&index)?;
        if let Some(notify) = &store.on_change {
            notify(TodoChange {
                project_id: project_id.to_string(),
                item: Value::Object(to_summary(&index.items[pos], &ctx)),
                removed_id: None,
            });
        }
    }
    Ok(json!({ "item": files.detail(&index.items[pos], &ctx)? }))
}

fn position(index: &Index, id: &str) -> usize {
    index
        .items
        .iter()
        .position(|i| i.id == id)
        .expect("found above")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Env {
        home: PathBuf,
        root: PathBuf,
    }

    impl Drop for Env {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn env() -> Env {
        let base = std::env::temp_dir().join(format!("frogg-todo-{}", uuid::Uuid::new_v4()));
        let home = base.join("home");
        let root = base.join("repo");
        std::fs::create_dir_all(home.join("projects")).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let ts = "2026-01-01T00:00:00.000Z";
        std::fs::write(
            home.join("projects/projects.json"),
            json!([{"projectId":"p1","rootPath":root,"kind":"git","displayName":"repo",
                "createdAt":ts,"updatedAt":ts,"archivedAt":null}])
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            home.join("projects/workspaces.json"),
            json!([{"workspaceId":"w1","projectId":"p1","cwd":root,"kind":"local_checkout",
                "displayName":"main","branch":"main","createdAt":ts,"updatedAt":ts,"archivedAt":null}])
            .to_string(),
        )
        .unwrap();
        Env { home, root }
    }

    fn store(env: &Env) -> TodoStore {
        TodoStore::new(&env.home).with_agent_running(|id| id == "running")
    }

    fn caller(agent: &str) -> Result<TodoCaller, String> {
        Ok(TodoCaller {
            project_id: "p1".into(),
            agent_id: agent.into(),
            session_id: Some("s1".into()),
            workspace_id: "w1".into(),
            branch: Some("main".into()),
        })
    }

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    /// An index exactly as Node writes it.
    const FIXTURE: &str = r#"{
  "version": 1,
  "items": [
    {
      "id": "tabc123",
      "title": "Port it",
      "description": "",
      "category": "rust",
      "priority": "high",
      "status": "claimed",
      "allowParallel": false,
      "claims": [
        {
          "agentId": "gone",
          "sessionId": null,
          "workspaceId": "w1",
          "branch": null,
          "claimedAt": "2026-01-01T00:00:00.000Z",
          "lastHeartbeat": "2026-01-01T00:00:00.000Z"
        }
      ],
      "progress": [
        {
          "at": "2026-01-01T00:00:00.000Z",
          "note": "started"
        }
      ],
      "createdAt": "2026-01-01T00:00:00.000Z",
      "updatedAt": "2026-01-01T00:00:00.000Z",
      "planUpdatedAt": null,
      "order": 1
    }
  ]
}
"#;

    fn write_fixture(env: &Env) -> PathBuf {
        let dir = env.root.join(".frogg/todos");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.json"), FIXTURE).unwrap();
        dir.join("index.json")
    }

    #[tokio::test]
    async fn node_fixture_round_trips_byte_for_byte() {
        let env = env();
        let path = write_fixture(&env);
        let index = Files {
            dir: path.parent().unwrap().to_path_buf(),
        }
        .read_index()
        .ok()
        .unwrap();
        let mut text = serde_json::to_string_pretty(&index).unwrap();
        text.push('\n');
        assert_eq!(text, FIXTURE);

        let s = store(&env);
        let out = call(&s, "todo_list", &args(json!({})), caller("running"))
            .await
            .unwrap();
        let sc = &out["structuredContent"];
        assert_eq!(sc["projectId"], "p1");
        assert_eq!(sc["categories"], json!(["rust"]));
        let item = &sc["items"][0];
        let keys: Vec<&str> = item
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "id",
                "title",
                "description",
                "category",
                "priority",
                "status",
                "allowParallel",
                "createdAt",
                "updatedAt",
                "planUpdatedAt",
                "order",
                "claims",
                "progressCount",
                "lastProgress"
            ]
        );
        assert_eq!(item["claims"][0]["stale"], true);
        assert_eq!(item["progressCount"], 1);
        assert!(out["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("items_count=1\nitems_ids=tabc123\ncategories_count=1\n\n"));
    }

    #[tokio::test]
    async fn create_claim_progress_release_done() {
        let env = env();
        let s = store(&env);
        let out = call(
            &s,
            "todo_create",
            &args(json!({"title":"  Do it ","plan":"# Plan","category":" x "})),
            caller("running"),
        )
        .await
        .unwrap();
        let item = &out["structuredContent"]["item"];
        let id = item["id"].as_str().unwrap().to_string();
        assert!(id.starts_with('t'));
        assert_eq!(item["title"], "Do it");
        assert_eq!(item["category"], "x");
        assert_eq!(item["plan"], "# Plan");
        assert!(item["planUpdatedAt"].is_string());
        let dir = env.root.join(".frogg/todos");
        assert!(dir.join(".gitignore").exists());
        assert!(std::fs::read_to_string(dir.join("index.json"))
            .unwrap()
            .ends_with("}\n"));

        let out = call(
            &s,
            "todo_claim",
            &args(json!({"todoId":id})),
            caller("running"),
        )
        .await
        .unwrap();
        let item = &out["structuredContent"]["item"];
        assert_eq!(item["status"], "claimed");
        assert_eq!(item["claims"][0]["branch"], "main");
        assert_eq!(item["claims"][0]["stale"], false);

        let out = call(
            &s,
            "todo_progress",
            &args(json!({"todoId":id,"note":" halfway "})),
            caller("running"),
        )
        .await
        .unwrap();
        assert_eq!(
            out["structuredContent"]["item"]["progress"][0]["note"],
            "halfway"
        );
        assert_eq!(
            out["structuredContent"]["item"]["progress"][0]["agentId"],
            "running"
        );

        let out = call(
            &s,
            "todo_release",
            &args(json!({"todoId":id})),
            caller("running"),
        )
        .await
        .unwrap();
        assert_eq!(out["structuredContent"]["item"]["status"], "ready");
        let out = call(
            &s,
            "todo_release",
            &args(json!({"todoId":id})),
            caller("running"),
        )
        .await
        .unwrap();
        assert_eq!(out["isError"], true);
        assert_eq!(out["structuredContent"]["error"]["code"], "not_claimed");

        let out = call(
            &s,
            "todo_set_status",
            &args(json!({"todoId":id,"status":"done","note":"shipped"})),
            caller("running"),
        )
        .await
        .unwrap();
        let item = &out["structuredContent"]["item"];
        assert_eq!(item["status"], "done");
        assert_eq!(item["progressCount"], 2);
    }

    #[tokio::test]
    async fn claim_conflicts_and_stale_takeover() {
        let env = env();
        write_fixture(&env);
        let s = store(&env);
        // "gone" holds the claim and is stale.
        let out = call(
            &s,
            "todo_claim",
            &args(json!({"todoId":"tabc123"})),
            caller("running"),
        )
        .await
        .unwrap();
        assert_eq!(out["isError"], true);
        let err = &out["structuredContent"]["error"];
        assert_eq!(err["code"], "claim_conflict");
        assert_eq!(
            err["message"],
            "To-do tabc123 is claimed by agent gone in workspace w1 (stale)"
        );
        assert_eq!(err["claimants"][0]["agentId"], "gone");
        assert_eq!(
            out["content"][0]["text"],
            out["structuredContent"].to_string()
        );

        let out = call(
            &s,
            "todo_claim",
            &args(json!({"todoId":"tabc123","takeover":true})),
            caller("running"),
        )
        .await
        .unwrap();
        let item = &out["structuredContent"]["item"];
        assert_eq!(item["claims"].as_array().unwrap().len(), 1);
        assert_eq!(item["claims"][0]["agentId"], "running");
        assert_eq!(
            item["lastProgress"]["note"],
            "Took over stale claim from gone"
        );

        // Now a running agent holds it: takeover by another agent is refused.
        let out = call(
            &s,
            "todo_claim",
            &args(json!({"todoId":"tabc123","takeover":true})),
            caller("other"),
        )
        .await
        .unwrap();
        assert_eq!(
            out["structuredContent"]["error"]["code"],
            "takeover_not_allowed"
        );
    }

    #[tokio::test]
    async fn errors_and_fallbacks() {
        let env = env();
        let s = store(&env);
        // zod would reject these: Node answers.
        assert!(call(&s, "todo_get", &args(json!({})), caller("a"))
            .await
            .is_none());
        assert!(call(
            &s,
            "todo_set_status",
            &args(json!({"todoId":"x","status":"nope"})),
            caller("a")
        )
        .await
        .is_none());
        assert!(call(
            &s,
            "todo_create",
            &args(json!({"title":"t","status":"claimed"})),
            caller("a")
        )
        .await
        .is_none());
        assert!(call(&s, "other_tool", &args(json!({})), caller("a"))
            .await
            .is_none());
        assert!(call(
            &TodoStore::new(&env.home),
            "todo_list",
            &args(json!({})),
            caller("a")
        )
        .await
        .is_none());

        let out = call(&s, "todo_get", &args(json!({"todoId":"zz"})), caller("a"))
            .await
            .unwrap();
        assert_eq!(out["structuredContent"]["error"]["code"], "todo_not_found");
        let out = call(
            &s,
            "todo_create",
            &args(json!({"title":"   "})),
            caller("a"),
        )
        .await
        .unwrap();
        assert_eq!(
            out["structuredContent"]["error"]["message"],
            "title must not be empty"
        );

        let out = call(
            &s,
            "todo_list",
            &args(json!({})),
            Err("Caller agent a has no current workspace".into()),
        )
        .await
        .unwrap();
        assert_eq!(
            out["structuredContent"]["error"]["code"],
            "project_not_found"
        );

        let mut missing = caller("a").unwrap();
        missing.project_id = "nope".into();
        let out = call(&s, "todo_list", &args(json!({})), Ok(missing))
            .await
            .unwrap();
        assert_eq!(
            out["structuredContent"]["error"]["message"],
            "Project not found: nope"
        );

        let dir = env.root.join(".frogg/todos");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.json"), "{").unwrap();
        let out = call(&s, "todo_list", &args(json!({})), caller("a"))
            .await
            .unwrap();
        assert_eq!(out["isError"], true);
        assert!(out.get("structuredContent").is_none());
        assert!(out["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("Project to-do index is unreadable: "));
    }

    #[test]
    fn worktree_root_is_unavailable() {
        let env = env();
        let ts = "2026-01-01T00:00:00.000Z";
        std::fs::write(
            env.home.join("projects/workspaces.json"),
            json!([{"workspaceId":"w2","projectId":"p1","cwd":env.root,"kind":"worktree",
                "displayName":"wt","createdAt":ts,"updatedAt":ts,"archivedAt":null}])
            .to_string(),
        )
        .unwrap();
        assert!(matches!(
            resolve_root(&env.home, "p1"),
            Err(Fail::Todo {
                code: "project_todos_unavailable",
                ..
            })
        ));
    }

    #[test]
    fn session_rpcs_create_reorder_release_and_delete() {
        let env = env();
        let changes: Arc<Mutex<Vec<Value>>> = Arc::default();
        let seen = changes.clone();
        let store = store(&env).with_on_change(move |c| seen.lock().unwrap().push(c.payload()));
        let rpc = |extra: Value| {
            let mut m = json!({ "requestId": "r", "projectId": "p1" });
            for (k, v) in extra.as_object().unwrap() {
                m[k] = v.clone();
            }
            session(&store, &m)
        };
        let (kind, created) = rpc(json!({ "type": "project.todo.create.request",
            "title": " Ship it ", "category": null, "status": "ready", "plan": "# plan" }));
        assert_eq!(kind, "project.todo.create.response");
        assert_eq!(created["error"], Value::Null, "{created}");
        let item = &created["item"];
        assert_eq!(item["title"], "Ship it");
        assert_eq!(item["plan"], "# plan");
        let id = item["id"].as_str().unwrap().to_string();
        let updated_at = item["updatedAt"].clone();

        // An order-only update keeps updatedAt.
        let (_, ordered) =
            rpc(json!({ "type": "project.todo.update.request", "todoId": id, "order": 2.5 }));
        assert_eq!(ordered["item"]["order"], 2.5);
        assert_eq!(ordered["item"]["updatedAt"], updated_at);

        let (_, listed) =
            rpc(json!({ "type": "project.todo.list.request", "statuses": ["ready"] }));
        assert_eq!(listed["items"].as_array().unwrap().len(), 1);
        let (_, none) = rpc(json!({ "type": "project.todo.list.request", "statuses": ["done"] }));
        assert_eq!(none["items"], json!([]));

        let (_, status) = rpc(
            json!({ "type": "project.todo.set_status.request", "todoId": id, "status": "done" }),
        );
        assert_eq!(status["item"]["status"], "done");
        let (_, released) = rpc(json!({ "type": "project.todo.release.request", "todoId": id }));
        assert_eq!(released["error"], Value::Null);

        let (_, missing) = rpc(json!({ "type": "project.todo.get.request", "todoId": "nope" }));
        assert_eq!(missing["item"], Value::Null);
        assert!(missing["error"]["code"].is_string());

        let (kind, deleted) = rpc(json!({ "type": "project.todo.delete.request", "todoId": id }));
        assert_eq!(kind, "project.todo.delete.response");
        assert_eq!(deleted["deleted"], true);
        assert_eq!(
            rpc(json!({ "type": "project.todo.delete.request", "todoId": id })).1["deleted"],
            false
        );

        let (_, unknown) = rpc(json!({ "type": "project.todo.list.request", "projectId": "zz" }));
        assert_eq!(unknown["items"], json!([]));

        let kinds: Vec<String> = changes
            .lock()
            .unwrap()
            .iter()
            .map(|c| c["kind"].as_str().unwrap().to_string())
            .collect();
        // create, order, status (release unchanged: no write), delete
        assert_eq!(kinds, ["upsert", "upsert", "upsert", "remove"]);
    }
}

// ---------------------------------------------------------------------------------------
// Session RPCs (`project-todos-session.ts`): the user's board, over the same store.

const SESSION_TYPES: &[&str] = &[
    "project.todo.list.request",
    "project.todo.get.request",
    "project.todo.create.request",
    "project.todo.update.request",
    "project.todo.update_plan.request",
    "project.todo.set_status.request",
    "project.todo.release.request",
    "project.todo.delete.request",
    "project.todo.unsubscribe.request",
];

pub fn session_claims(message: &Value) -> bool {
    let is_str = |k: &str| message.get(k).is_some_and(Value::is_string);
    message
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| SESSION_TYPES.contains(&t))
        && is_str("requestId")
        && is_str("projectId")
}

fn wire_error(fail: Fail) -> Value {
    match fail {
        Fail::Todo {
            code,
            message,
            claimants,
        } => {
            let mut e = json!({ "code": code, "message": message });
            if let Some(c) = claimants {
                e["claimants"] = Value::Array(c);
            }
            e
        }
        Fail::Thrown(message) => json!({ "code": "todo_failed", "message": message }),
    }
}

fn invalid(message: &str) -> Fail {
    todo_err("invalid_request", message)
}

/// One session request (not list subscription bookkeeping): the response type and payload.
pub fn session(store: &TodoStore, message: &Value) -> (String, Value) {
    let kind = message["type"].as_str().unwrap_or_default();
    let response = kind.replace(".request", ".response");
    let request_id = message["requestId"].as_str().unwrap_or_default();
    let project_id = message["projectId"].as_str().unwrap_or_default();
    let base = json!({ "requestId": request_id, "projectId": project_id });
    let str_opt = |k: &str| message.get(k).and_then(Value::as_str);
    let todo_id = str_opt("todoId").unwrap_or_default();
    let mut payload = base.clone();
    if kind == "project.todo.unsubscribe.request" {
        payload["error"] = Value::Null;
        return (response, payload);
    }
    if kind == "project.todo.delete.request" {
        payload["todoId"] = json!(todo_id);
        match delete(store, project_id, todo_id) {
            Ok(deleted) => {
                payload["deleted"] = json!(deleted);
                payload["error"] = Value::Null;
            }
            Err(e) => {
                payload["deleted"] = json!(false);
                payload["error"] = wire_error(e);
            }
        }
        return (response, payload);
    }
    let caller = TodoCaller {
        project_id: project_id.to_string(),
        agent_id: String::new(),
        session_id: None,
        workspace_id: String::new(),
        branch: None,
    };
    let enumerated = |k: &str, allowed: &[&str]| -> Result<Option<&str>, Fail> {
        match message.get(k) {
            None => Ok(None),
            Some(Value::String(v)) if allowed.contains(&v.as_str()) => Ok(Some(v.as_str())),
            Some(_) => Err(invalid(&format!("{k} is invalid"))),
        }
    };
    let op: Result<Op, Fail> = (|| {
        Ok(match kind {
            "project.todo.list.request" => Op::List {
                statuses: match message.get("statuses").and_then(Value::as_array) {
                    Some(list) => list
                        .iter()
                        .map(|v| v.as_str().filter(|s| STATUSES.contains(s)))
                        .collect::<Option<Vec<_>>>()
                        .ok_or_else(|| invalid("statuses is invalid"))?,
                    None => Vec::new(),
                },
                category: str_opt("category"),
            },
            "project.todo.get.request" => Op::Get(todo_id),
            "project.todo.create.request" => Op::Create {
                title: str_opt("title").ok_or_else(|| invalid("title is required"))?,
                description: str_opt("description"),
                category: str_opt("category"),
                priority: enumerated("priority", &PRIORITIES)?,
                status: enumerated("status", &STATUSES)?,
                allow_parallel: message.get("allowParallel").and_then(Value::as_bool),
                plan: str_opt("plan"),
            },
            "project.todo.update.request" => Op::Update {
                id: todo_id,
                title: str_opt("title"),
                description: str_opt("description"),
                category: match message.get("category") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(Value::String(c)) => Some(Some(c.as_str())),
                    Some(_) => return Err(invalid("category is invalid")),
                },
                priority: enumerated("priority", &PRIORITIES)?,
                allow_parallel: message.get("allowParallel").and_then(Value::as_bool),
                order: message.get("order").cloned(),
            },
            "project.todo.update_plan.request" => Op::UpdatePlan(
                todo_id,
                str_opt("plan").ok_or_else(|| invalid("plan is required"))?,
            ),
            "project.todo.set_status.request" => Op::SetStatus(
                todo_id,
                enumerated("status", &STATUSES)?.ok_or_else(|| invalid("status is required"))?,
                str_opt("_note"),
            ),
            // From plugins only (`todo_plugins`): clients have no such request.
            "project.todo.add_note.request" => {
                Op::Progress(todo_id, str_opt("_note").unwrap_or_default())
            }
            _ => Op::ReleaseAny(todo_id, str_opt("agentId")),
        })
    })();
    let never = |_: &str| false;
    let is_running: Arc<dyn Fn(&str) -> bool + Send + Sync> =
        store.is_running.clone().unwrap_or_else(|| Arc::new(never));
    let result = op.and_then(|op| run(store, &*is_running, op, &caller));
    match (kind, result) {
        ("project.todo.list.request", Ok(list)) => {
            payload["items"] = list["items"].clone();
            payload["categories"] = list["categories"].clone();
            payload["error"] = Value::Null;
        }
        ("project.todo.list.request", Err(e)) => {
            payload["items"] = json!([]);
            payload["categories"] = json!([]);
            payload["error"] = wire_error(e);
        }
        (_, Ok(detail)) => {
            payload["item"] = detail["item"].clone();
            payload["error"] = Value::Null;
        }
        (_, Err(e)) => {
            payload["item"] = Value::Null;
            payload["error"] = wire_error(e);
        }
    }
    (response, payload)
}

/// `ProjectTodoService.releaseAgent`: an archived agent gives up every claim it holds, in
/// every project. A project that cannot be read is logged and passed over.
pub fn release_agent(store: &TodoStore, agent_id: &str) {
    let mut seen = std::collections::HashSet::new();
    for project in load_projects(&store.home.join("projects").join("projects.json")) {
        let id = project.project_id.as_str();
        let Ok(root) = resolve_root(&store.home, id) else {
            continue;
        };
        if !seen.insert(root.clone()) {
            continue;
        }
        if let Err(Fail::Thrown(error) | Fail::Todo { message: error, .. }) =
            release_agent_in(store, id, &root, agent_id)
        {
            tracing::warn!(agent = %agent_id, project = %id, %error, "archived agent's to-do claims not released");
        }
    }
}

fn release_agent_in(
    store: &TodoStore,
    project_id: &str,
    root: &Path,
    agent_id: &str,
) -> Result<(), Fail> {
    let files = Files {
        dir: root.join(".frogg").join("todos"),
    };
    let _guard = store.lock.lock().unwrap_or_else(|p| p.into_inner());
    let mut index = files.read_index()?;
    let now = crate::now_iso8601();
    let mut changed = Vec::new();
    for (at, item) in index.items.iter_mut().enumerate() {
        if release_item(item, agent_id, &now) {
            item.progress.push(Progress {
                at: now.clone(),
                agent_id: Some(agent_id.to_string()),
                note: "Claim released: agent archived".into(),
            });
            changed.push(at);
        }
    }
    if changed.is_empty() {
        return Ok(());
    }
    files.write_index(&index)?;
    if let Some(notify) = &store.on_change {
        let never: &(dyn Fn(&str) -> bool + Send + Sync) = &|_| false;
        let ctx = Ctx {
            is_running: store.is_running.as_deref().unwrap_or(never),
            now,
        };
        for at in changed {
            notify(TodoChange {
                project_id: project_id.to_string(),
                item: Value::Object(to_summary(&index.items[at], &ctx)),
                removed_id: None,
            });
        }
    }
    Ok(())
}

/// `ProjectTodoService.delete`: drops the item and its plan; false when it was not there.
fn delete(store: &TodoStore, project_id: &str, todo_id: &str) -> Result<bool, Fail> {
    let root = resolve_root(&store.home, project_id)?;
    let files = Files {
        dir: root.join(".frogg").join("todos"),
    };
    let _guard = store.lock.lock().unwrap_or_else(|p| p.into_inner());
    let mut index = files.read_index()?;
    let before = index.items.len();
    index.items.retain(|i| i.id != todo_id);
    if index.items.len() == before {
        return Ok(false);
    }
    files.write_index(&index)?;
    if let Ok(plan) = files.plan_path(todo_id) {
        let _ = std::fs::remove_file(plan);
    }
    if let Some(notify) = &store.on_change {
        notify(TodoChange {
            project_id: project_id.to_string(),
            item: Value::Null,
            removed_id: Some(todo_id.to_string()),
        });
    }
    Ok(true)
}
