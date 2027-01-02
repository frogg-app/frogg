//! The Storage tool's host-wide scan and cleanup: `daemon.storage.get_status`, `.scan` (with
//! `daemon.storage.scan_progress`), `.list_dir`, `.preview_cleanup` and `.run_cleanup` (with
//! `daemon.storage.cleanup_progress`). Ported from `host/storage-scan.ts` and the helpers it
//! uses in `host/worktree-inventory.ts`.
//!
//! Cleanup deletes only what the TS scanner would: a linked worktree of a known repository that is
//! merged, clean, unlocked and not in use (git re-checks an external one: no `--force`); a
//! `node_modules`/`target` directory beside its `package.json`/`Cargo.toml` inside a known tree
//! and not in use; a git-ignored path strictly inside a known tree, never through a symlink;
//! docker's build cache (`docker builder prune -f`). Every target is re-validated before removal.
//!
//! Differences from TS:
//! - "Live" agents are the non-archived agent records and what the hub holds (TS: agents loaded
//!   in the manager). An open or pinned workspace, a terminal and a running setup also keep a
//!   worktree. This can only mark more trees in use, never fewer.
//! - `daemon.storage.list` / `.clean` (owned-storage categories) live in `owned_storage.rs`.

use super::git::{self, Opts};
use super::Outcome;
use futures_util::future::join_all;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

const GIB: u64 = 1024 * 1024 * 1024;
const GIT: Opts<'static> = Opts {
    timeout: Duration::from_secs(30),
    read_only: true,
    by_user: false,
    accept: &[0],
};
const GIT_PROBE: Opts<'static> = Opts {
    timeout: Duration::from_secs(30),
    read_only: true,
    by_user: false,
    accept: &[0, 1],
};
const SIZE_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const REPORT_REUSE: Duration = Duration::from_secs(10 * 60);
const RECENT_ACTIVITY_MS: i64 = 30 * 60 * 1000;
const GIT_STATE_DEADLINE: Duration = Duration::from_secs(90);
const DESCRIBE_CONCURRENCY: usize = 6;
const CACHE_SEARCH_DEPTH: usize = 4;
const CACHE_SEARCH_MAX_DIRS: usize = 5_000;
const SQUASH_MAX_AHEAD: i64 = 200;
const SQUASH_MAX_BASE_COMMITS: usize = 500;
const DOCKER_TIMEOUT: Duration = Duration::from_secs(60);

const KINDS: [&str; 5] = [
    "daemon.storage.get_status.request",
    "daemon.storage.scan.request",
    "daemon.storage.list_dir.request",
    "daemon.storage.preview_cleanup.request",
    "daemon.storage.run_cleanup.request",
];

fn valid_targets(v: Option<&Value>, min: usize) -> bool {
    let Some(a) = v.and_then(Value::as_array) else {
        return false;
    };
    (min..=500).contains(&a.len())
        && a.iter().all(|t| {
            matches!(
                t.get("kind").and_then(Value::as_str),
                Some("worktree" | "build_cache" | "docker_build_cache" | "path")
            ) && t
                .get("path")
                .and_then(Value::as_str)
                .is_some_and(|p| (1..=4096).contains(&p.len()))
        })
}

pub fn claims(message: &Value) -> bool {
    let Some(kind) = message.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !KINDS.contains(&kind) || !message.get("requestId").is_some_and(Value::is_string) {
        return false;
    }
    match kind {
        "daemon.storage.scan.request" => super::opt_is(message, "refresh", Value::is_boolean),
        "daemon.storage.list_dir.request" => message
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|p| (1..=4096).contains(&p.len())),
        "daemon.storage.preview_cleanup.request" => {
            message.get("targets").map_or(true, Value::is_null)
                || valid_targets(message.get("targets"), 0)
        }
        "daemon.storage.run_cleanup.request" => valid_targets(message.get("targets"), 1),
        _ => true,
    }
}

/// Runs `futs` at most `n` at a time, results in order. One that takes long holds up no other.
async fn bounded<F: Future>(futs: Vec<F>, n: usize) -> Vec<F::Output> {
    let slots = tokio::sync::Semaphore::new(n);
    let slots = &slots;
    join_all(futs.into_iter().map(|f| async move {
        let _slot = slots.acquire().await;
        f.await
    }))
    .await
}

/// How many trees are measured, and how many have their git state read, at once.
fn scan_width() -> usize {
    std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(2, 8))
}

// ---- inputs ----------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Project {
    pub project_id: String,
    pub root: String,
    pub name: String,
    /// Out of the scan's lists, but its worktrees are still found and its folder still kept.
    pub archived: bool,
}

#[derive(Clone, Debug)]
pub struct Workspace {
    pub workspace_id: String,
    pub cwd: String,
    pub worktree_root: Option<String>,
    pub title: Option<String>,
    pub display_name: String,
    pub base_branch: Option<String>,
    pub main_repo_root: Option<String>,
    /// Not archived.
    pub open: bool,
    pub pinned: bool,
}

#[derive(Clone, Debug)]
pub struct AgentInfo {
    pub id: String,
    pub provider: String,
    pub cwd: String,
    pub title: Option<String>,
    pub archived: bool,
    pub last_activity_at: Option<i64>,
    pub record_path: Option<String>,
}

/// What the scanner reads besides the filesystem and git; tests build it directly.
#[derive(Clone)]
pub struct Deps {
    pub home: PathBuf,
    pub worktrees_base: PathBuf,
    pub ctx: Arc<git::Ctx>,
    /// Non-archived projects.
    pub projects: Vec<Project>,
    pub workspaces: Vec<Workspace>,
    pub agents: Vec<AgentInfo>,
    pub live_ids: HashSet<String>,
    pub docker: bool,
    /// Provider config dirs; their `worktrees/` is searched for repositories.
    pub account_dirs: Vec<PathBuf>,
    /// Folders of agents the hub holds (saved or not) and of running worktree setups.
    pub busy: Vec<PathBuf>,
    /// Folders of agents at work now, in a turn or in the background, and of running setups.
    pub working: Vec<PathBuf>,
    /// Folders of open terminals.
    pub terminals: Vec<PathBuf>,
    /// Why it is not known what is in use, if it is not. Nothing is removed then.
    pub unknown: Option<String>,
    /// Reads all of this again; without it [`Deps::fresh`] is a copy.
    pub reload: Option<Arc<dyn Fn() -> Deps + Send + Sync>>,
}

static HUB: std::sync::OnceLock<Arc<crate::agents::Hub>> = std::sync::OnceLock::new();

/// The agents this daemon runs: one started a moment ago may have no record on disk yet.
pub fn install_hub(hub: Arc<crate::agents::Hub>) {
    let _ = HUB.set(hub);
}

pub(super) fn hub() -> Option<&'static Arc<crate::agents::Hub>> {
    HUB.get()
}

/// Folders of agents whose record cannot be used, or why that cannot be told.
fn unreadable_agents(dir: &Path, skipped: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let list = |d: &Path| std::fs::read_dir(d).and_then(Iterator::collect::<Result<Vec<_>, _>>);
    let entries = match list(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        other => other.map_err(|e| format!("the agents folder cannot be read: {e}"))?,
    };
    for entry in entries {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            list(&entry.path()).map_err(|e| format!("an agents folder cannot be read: {e}"))?;
        }
    }
    let mut cwds = Vec::new();
    for path in skipped {
        let record = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let cwd = record.as_ref().and_then(|r| r["cwd"].as_str());
        let Some((record, cwd)) = record.as_ref().zip(cwd) else {
            return Err("an agent record cannot be read".into());
        };
        if !record["archivedAt"].is_string() {
            cwds.push(resolve(cwd));
        }
    }
    Ok(cwds)
}

/// Each path as given and with its links resolved: git lists worktrees by their real path.
pub(super) fn with_real_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for p in paths {
        if !seen.insert(p.clone()) {
            continue;
        }
        if let Ok(real) = crate::realpath::canonicalize(&p) {
            if seen.insert(real.clone()) {
                out.push(real);
            }
        }
        out.push(p);
    }
    out
}

impl Deps {
    pub fn live() -> Self {
        let ctx = git::Ctx::load();
        // The registry files, whether this front or a Node worker owns them.
        let layout = crate::store::Layout::new(&ctx.home);
        let projects = crate::store::registry::load_projects(&layout.projects_file())
            .into_iter()
            .map(|p| Project {
                archived: p.archived_at.is_some(),
                project_id: p.project_id,
                root: p.root_path,
                name: p.display_name,
            })
            .collect();
        let workspaces = crate::store::registry::load_workspaces(&layout.workspaces_file())
            .into_iter()
            .map(|w| Workspace {
                workspace_id: w.workspace_id,
                cwd: w.cwd,
                worktree_root: w.worktree_root,
                title: w.title,
                display_name: w.display_name,
                base_branch: w.base_branch,
                main_repo_root: w.main_repo_root,
                open: w.archived_at.is_none(),
                pinned: w.pinned_at.is_some(),
            })
            .collect();
        let index = crate::store::agents::AgentIndex::scan(&ctx.home.join("agents"));
        let agents: Vec<AgentInfo> = index
            .records
            .values()
            .map(|r| AgentInfo {
                id: r.id().to_string(),
                provider: r.str_field("provider").unwrap_or_default().to_string(),
                cwd: r.cwd().to_string(),
                title: r.str_field("title").map(str::to_owned),
                archived: r.archived_at().is_some(),
                last_activity_at: r
                    .str_field("lastActivityAt")
                    .and_then(crate::push::time::parse_iso_ms),
                record_path: index.paths.get(r.id()).map(|p| p.display().to_string()),
            })
            .collect();
        let live_ids = agents
            .iter()
            .filter(|a| !a.archived)
            .map(|a| a.id.clone())
            .collect();
        let account_dirs = crate::agents::accounts::account_config_dirs(&ctx.home, &user_home());
        let mut busy = super::setup::running_worktrees();
        let mut working = busy.clone();
        working.extend(HUB.get().into_iter().flat_map(|hub| hub.working_cwds()));
        let working = working.iter().map(|p| resolve(p)).collect();
        busy.extend(HUB.get().into_iter().flat_map(|hub| hub.held_cwds()));
        let mut busy: Vec<PathBuf> = busy.iter().map(|p| resolve(p)).collect();
        let unknown = match unreadable_agents(&ctx.home.join("agents"), &index.skipped) {
            Ok(cwds) => {
                busy.extend(cwds);
                None
            }
            Err(reason) => Some(reason),
        };
        let terminals = super::archive::native_terminals()
            .map(|t| t.list(None, None))
            .unwrap_or_default()
            .iter()
            .map(|t| resolve(&t.cwd))
            .collect();
        Self {
            home: ctx.home.clone(),
            worktrees_base: ctx.worktrees_root.clone(),
            ctx: Arc::new(ctx),
            projects,
            workspaces,
            agents,
            live_ids,
            docker: true,
            account_dirs,
            busy,
            working,
            terminals,
            unknown,
            reload: Some(Arc::new(Self::live)),
        }
    }

    /// What is in use now. Asked again before each removal: a cleanup can run for minutes, and
    /// what was free when it began may have an agent in it by then.
    pub(super) fn fresh(&self) -> Self {
        match &self.reload {
            Some(reload) => reload(),
            None => self.clone(),
        }
    }

    /// Whether what is in use could be read at all.
    pub(super) fn ensure_known(&self) -> anyhow::Result<()> {
        crate::store::registry::ensure_readable(&self.home)?;
        match &self.unknown {
            Some(reason) => Err(anyhow::anyhow!("{reason}")),
            None => Ok(()),
        }
    }

    /// The projects the scan lists and its cleanup may enter.
    fn open_projects(&self) -> impl Iterator<Item = &Project> {
        self.projects.iter().filter(|p| !p.archived)
    }

    pub(super) fn live_cwds(&self) -> Vec<PathBuf> {
        let mut out = self.busy.clone();
        out.extend(
            self.agents
                .iter()
                .filter(|a| self.live_ids.contains(&a.id))
                .map(|a| resolve(&a.cwd)),
        );
        with_real_paths(out)
    }

    /// Every folder that keeps the worktree around it: project roots (archived too), live agents,
    /// running setups, open terminals, and open or pinned workspaces.
    pub(super) fn referenced(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self.projects.iter().map(|p| resolve(&p.root)).collect();
        out.extend(self.terminals.iter().cloned());
        for w in self.workspaces.iter().filter(|w| w.open || w.pinned) {
            out.push(resolve(&w.cwd));
            out.extend(w.worktree_root.as_deref().map(resolve));
        }
        let mut out = with_real_paths(out);
        out.extend(self.live_cwds());
        out
    }

    /// Whether anything in [`Self::referenced`] is inside `worktree`.
    pub(super) fn in_use(&self, worktree: &Path) -> bool {
        let real =
            crate::realpath::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
        self.referenced()
            .iter()
            .any(|c| inside(worktree, c) || inside(&real, c))
    }
}

// ---- handler ----------------------------------------------------------------

/// Every storage and host-resources RPC this daemon answers (`storage.rs` and
/// `owned_storage.rs`).
pub fn claims_any(message: &Value) -> bool {
    claims(message) || super::owned_storage::claims(message)
}

/// Answers one claimed request. Progress frames and the response go through `push`, in order.
/// `can_manage`: the session holds `daemon.manage` (`daemon.storage.clean` of logs/tts_cache).
pub async fn handle(message: &Value, push: &mpsc::Sender<Value>, can_manage: bool) {
    let deps = Deps::live();
    if super::owned_storage::claims(message) {
        let reply = super::owned_storage::handle(message, &deps, can_manage).await;
        let _ = push
            .send(json!({ "type": "session", "message": reply }))
            .await;
        return;
    }
    let reply = handle_with(message, &deps, push).await;
    let _ = push.send(reply.reply).await;
}

fn err_text(e: &anyhow::Error) -> String {
    e.to_string().lines().next().unwrap_or_default().to_string()
}

pub async fn handle_with(message: &Value, deps: &Deps, push: &mpsc::Sender<Value>) -> Outcome {
    let kind = message["type"].as_str().unwrap_or_default();
    let request_id = message["requestId"].as_str().unwrap_or_default();
    match kind {
        "daemon.storage.get_status.request" => {
            let status = status(&deps.home);
            let mut payload = status;
            payload["requestId"] = json!(request_id);
            payload["error"] = Value::Null;
            Outcome::reply("daemon.storage.get_status.response", payload)
        }
        "daemon.storage.scan.request" => {
            let refresh = message.get("refresh").and_then(Value::as_bool) == Some(true);
            let sink = Sink::new(
                push.clone(),
                "daemon.storage.scan_progress",
                "scanId",
                request_id,
            );
            let (report, error) = match scan(deps, refresh, Some(&sink)).await {
                Ok(r) => (r, Value::Null),
                Err(e) => {
                    tracing::warn!(error = %e, "Storage scan failed");
                    (Value::Null, json!(err_text(&e)))
                }
            };
            Outcome::reply(
                "daemon.storage.scan.response",
                json!({ "requestId": request_id, "report": report, "error": error }),
            )
        }
        "daemon.storage.list_dir.request" => {
            let path = message["path"].as_str().unwrap_or_default();
            let payload = match list_dir(deps, path).await {
                Ok((p, entries)) => {
                    json!({ "requestId": request_id, "path": p, "entries": entries, "error": null })
                }
                Err(e) => json!({ "requestId": request_id, "path": path, "entries": [],
                                  "error": err_text(&e) }),
            };
            Outcome::reply("daemon.storage.list_dir.response", payload)
        }
        "daemon.storage.preview_cleanup.request" => {
            let targets = parse_targets(message.get("targets"));
            let payload = match preview_cleanup(deps, targets).await {
                Ok(items) => {
                    let total: u64 = items
                        .iter()
                        .filter(|i| i["safe"] == true)
                        .filter_map(|i| i["bytes"].as_u64())
                        .sum();
                    json!({ "requestId": request_id, "items": items, "totalBytes": total,
                            "error": null })
                }
                Err(e) => json!({ "requestId": request_id, "items": [], "totalBytes": 0,
                                  "error": err_text(&e) }),
            };
            Outcome::reply("daemon.storage.preview_cleanup.response", payload)
        }
        _ => {
            let targets = parse_targets(message.get("targets")).unwrap_or_default();
            let sink = Sink::new(
                push.clone(),
                "daemon.storage.cleanup_progress",
                "cleanupId",
                request_id,
            );
            let (removed, skipped, freed) = run_cleanup(deps, &targets, Some(&sink)).await;
            Outcome::reply(
                "daemon.storage.run_cleanup.response",
                json!({ "requestId": request_id, "removed": removed, "skipped": skipped,
                        "bytesFreed": freed, "error": null }),
            )
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub kind: String,
    pub path: String,
    /// A build folder whose worktree is open, as long as nothing runs there.
    pub allow_open: bool,
    /// A worktree whose branch is not merged. The branch stays, and its commits with it.
    pub allow_unmerged: bool,
}

fn parse_targets(v: Option<&Value>) -> Option<Vec<Target>> {
    Some(
        v?.as_array()?
            .iter()
            .map(|t| Target {
                kind: t["kind"].as_str().unwrap_or_default().to_string(),
                path: t["path"].as_str().unwrap_or_default().to_string(),
                allow_open: t["allowOpen"] == true,
                allow_unmerged: t["allowUnmerged"] == true,
            })
            .collect(),
    )
}

/// Progress frames to the requesting client.
pub struct Sink {
    push: mpsc::Sender<Value>,
    kind: &'static str,
    id_key: &'static str,
    id: String,
}

impl Sink {
    fn new(push: mpsc::Sender<Value>, kind: &'static str, id_key: &'static str, id: &str) -> Self {
        Self {
            push,
            kind,
            id_key,
            id: id.to_string(),
        }
    }
    async fn send(&self, mut payload: Value) {
        payload[self.id_key] = json!(self.id);
        let _ = self.push.send(super::envelope(self.kind, payload)).await;
    }
}

// ---- paths -----------------------------------------------------------------

/// `path.resolve` for an absolute path: lexical, no symlinks.
pub(super) fn resolve(p: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for c in Path::new(p).components() {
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

/// `isPathInsideRoot`: `candidate` is `root` or below it.
pub(super) fn inside(root: &Path, candidate: &Path) -> bool {
    candidate.starts_with(root)
}

pub(super) fn s(p: &Path) -> String {
    p.display().to_string()
}

pub(super) fn basename(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(super) fn now_ms() -> i64 {
    crate::push::time::now_ms()
}

pub(super) fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

pub(super) fn user_home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default()
}

// ---- status ----------------------------------------------------------------

pub fn low_space_threshold(total: u64) -> u64 {
    (5 * GIB).max(total / 10)
}

pub(super) fn read_disk(target: &Path) -> Option<Value> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c = CString::new(target.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c` is a valid NUL-terminated path and `st` a valid out pointer.
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        let bsize = st.f_frsize as u64;
        let total = st.f_blocks as u64 * bsize;
        let free = st.f_bavail as u64 * bsize;
        let used = (st.f_blocks as u64).saturating_sub(st.f_bfree as u64) * bsize;
        Some(
            json!({ "path": s(target), "totalBytes": total, "freeBytes": free, "usedBytes": used }),
        )
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let path: Vec<u16> = target.as_os_str().encode_wide().chain([0]).collect();
        // `available` is what this user may still write (a quota), as statfs' f_bavail.
        let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: `path` is NUL-terminated and the three are valid out pointers.
        let ok =
            unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut available, &mut total, &mut free) };
        if ok == 0 {
            return None;
        }
        let used = total.saturating_sub(free);
        Some(
            json!({ "path": s(target), "totalBytes": total, "freeBytes": available, "usedBytes": used }),
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = target;
        None
    }
}

#[cfg(test)]
mod disk_tests {
    /// On every platform: the disk of a folder that exists reads, and adds up.
    #[test]
    fn the_disk_of_a_folder_reads() {
        let disk = super::read_disk(&std::env::temp_dir()).expect("a disk");
        let at = |k: &str| disk[k].as_u64().unwrap();
        assert!(at("totalBytes") > 0);
        assert!(at("freeBytes") + at("usedBytes") <= at("totalBytes"));
        let missing = std::env::temp_dir().join("frogg-no-such-folder-for-disk");
        assert!(super::read_disk(&missing).is_none());
    }
}

fn status(home: &Path) -> Value {
    let disk = read_disk(home);
    let threshold = disk
        .as_ref()
        .and_then(|d| d["totalBytes"].as_u64())
        .map_or(0, low_space_threshold);
    let low = disk
        .as_ref()
        .and_then(|d| d["freeBytes"].as_u64())
        .is_some_and(|f| f < threshold);
    json!({ "hostname": crate::hostname(), "disk": disk, "lowSpace": low,
            "lowSpaceThresholdBytes": threshold })
}

// ---- sizes -----------------------------------------------------------------

struct SizeEntry {
    at: Instant,
    bytes: u64,
    mtime: i64,
}

fn sizes() -> &'static Mutex<HashMap<PathBuf, SizeEntry>> {
    static SIZES: std::sync::OnceLock<Mutex<HashMap<PathBuf, SizeEntry>>> =
        std::sync::OnceLock::new();
    SIZES.get_or_init(Mutex::default)
}

fn cached_size(target: &Path) -> Option<u64> {
    let map = sizes().lock().unwrap();
    map.get(target)
        .filter(|e| e.at.elapsed() < SIZE_CACHE_TTL)
        .map(|e| e.bytes)
}

fn remember_size(target: &Path, bytes: u64) {
    let mtime = std::fs::metadata(target).map_or(-1, |m| mtime_ms(&m));
    let mut map = sizes().lock().unwrap();
    if map.len() > 10_000 {
        map.clear();
    }
    map.insert(
        target.to_path_buf(),
        SizeEntry {
            at: Instant::now(),
            bytes,
            mtime,
        },
    );
}

pub(super) fn forget_size(target: &Path) {
    sizes()
        .lock()
        .unwrap()
        .retain(|k, _| !(inside(target, k) || inside(k, target)));
}

/// `du -sk`; None when `du` is unavailable.
pub(super) async fn du_bytes(target: &Path) -> Option<u64> {
    if cfg!(windows) {
        return None;
    }
    let mut cmd = crate::command::hidden("du");
    cmd.arg("-sk")
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(300), cmd.output())
        .await
        .ok()?
        .ok()?;
    // du exits non-zero on unreadable subdirs but still prints a total.
    match String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .and_then(|k| k.parse::<u64>().ok())
    {
        Some(k) => Some(k * 1024),
        None => (out.status.success()).then_some(0),
    }
}

/// `du`, else the bounded walk (`measureDirectory`).
pub(super) async fn measure_bytes(target: &Path) -> u64 {
    if let Some(b) = du_bytes(target).await {
        return b;
    }
    let t = target.to_path_buf();
    tokio::task::spawn_blocking(move || super::owned_storage::measure_directory(&t, None).bytes)
        .await
        .unwrap_or(0)
}

pub(super) async fn size_of(target: &Path, refresh: bool) -> u64 {
    let mtime = std::fs::metadata(target).map_or(-1, |m| mtime_ms(&m));
    if !refresh {
        let map = sizes().lock().unwrap();
        if let Some(e) = map.get(target) {
            if e.at.elapsed() < SIZE_CACHE_TTL && e.mtime == mtime {
                return e.bytes;
            }
        }
    }
    let bytes = measure_bytes(target).await;
    remember_size(target, bytes);
    bytes
}

// ---- git -------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct RawWorktree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub locked: bool,
    pub prunable: bool,
}

pub fn parse_worktree_list(stdout: &str) -> Vec<RawWorktree> {
    let mut out = Vec::new();
    for block in stdout.split("\n\n") {
        let mut lines = block.lines().filter(|l| !l.is_empty());
        let Some(first) = lines.next().and_then(|l| l.strip_prefix("worktree ")) else {
            continue;
        };
        let mut e = RawWorktree {
            path: resolve(first),
            ..Default::default()
        };
        for line in lines {
            if let Some(h) = line.strip_prefix("HEAD ") {
                e.head = Some(h.to_string());
            } else if let Some(b) = line.strip_prefix("branch ") {
                e.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
            } else if line == "locked" || line.starts_with("locked ") {
                e.locked = true;
            } else if line == "prunable" || line.starts_with("prunable ") {
                e.prunable = true;
            } else if line == "bare" {
                e.prunable = false;
            }
        }
        out.push(e);
    }
    out
}

/// Linked worktrees of `repo_root`, without the main one.
pub(super) async fn list_linked(repo_root: &Path) -> Vec<RawWorktree> {
    match git::run(&s(repo_root), &["worktree", "list", "--porcelain"], GIT).await {
        Ok(o) => parse_worktree_list(&o.stdout).into_iter().skip(1).collect(),
        Err(_) => Vec::new(),
    }
}

pub(super) fn read_git_dir(worktree: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(worktree.join(".git")).ok()?;
    let line = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?;
    let p = Path::new(line.trim());
    Some(if p.is_absolute() {
        resolve(line.trim())
    } else {
        resolve(&s(&worktree.join(p)))
    })
}

pub(super) fn main_repo_root_of(worktree: &Path) -> Option<PathBuf> {
    let git_dir = read_git_dir(worktree)?;
    let parent = git_dir.parent()?;
    if parent.file_name()? != "worktrees" {
        return None;
    }
    let common = parent.parent()?;
    Some(if common.file_name()? == ".git" {
        common.parent()?.to_path_buf()
    } else {
        common.to_path_buf()
    })
}

fn find_worktree_dirs(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for e in entries.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = e.path();
        if std::fs::symlink_metadata(dir.join(".git")).is_ok_and(|m| m.is_file()) {
            out.push(dir);
        } else if depth > 1 {
            find_worktree_dirs(&dir, depth - 1, out);
        }
    }
}

/// Registered projects, archived ones too, plus the repositories behind worktrees under the worktrees root.
pub(super) fn discover_repo_roots(deps: &Deps) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !roots.contains(&p) {
            roots.push(p);
        }
    };
    for p in &deps.projects {
        push(resolve(&p.root));
    }
    let mut found = Vec::new();
    find_worktree_dirs(&deps.worktrees_base, 2, &mut found);
    for dir in &deps.account_dirs {
        find_worktree_dirs(&dir.join("worktrees"), 2, &mut found);
    }
    for dir in found {
        if let Some(root) = main_repo_root_of(&dir) {
            push(root);
        }
    }
    roots
}

async fn verify_ref(repo: &str, r: &str) -> bool {
    let spec = format!("{r}^{{commit}}");
    git::run(
        repo,
        &["rev-parse", "--verify", "--quiet", &spec],
        GIT_PROBE,
    )
    .await
    .is_ok_and(|o| o.code == 0)
}

pub(super) async fn default_branch_refs(repo: &str) -> Vec<String> {
    let mut refs = Vec::new();
    if let Ok(o) = git::run(
        repo,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
        GIT_PROBE,
    )
    .await
    {
        let remote = o.stdout.trim();
        if o.code == 0 && !remote.is_empty() {
            refs.push(remote.to_string());
            refs.push(remote.strip_prefix("origin/").unwrap_or(remote).to_string());
        }
    }
    refs.push("main".into());
    refs.push("master".into());
    let mut out: Vec<String> = Vec::new();
    for r in refs {
        if !out.contains(&r) && verify_ref(repo, &r).await {
            out.push(r);
        }
    }
    out
}

/// The default branch plus every base a workspace of this repository was created from.
pub(super) async fn base_refs(repo_root: &Path, workspaces: &[Workspace]) -> Vec<String> {
    let repo = s(repo_root);
    let mut names: Vec<String> = Vec::new();
    for w in workspaces {
        let Some(base) = &w.base_branch else { continue };
        if let Some(main) = &w.main_repo_root {
            if resolve(main) != repo_root {
                continue;
            }
        }
        let name = base.strip_prefix("origin/").unwrap_or(base).to_string();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let mut out = default_branch_refs(&repo).await;
    for name in names {
        for r in [format!("origin/{name}"), name.clone()] {
            if verify_ref(&repo, &r).await {
                if !out.contains(&r) {
                    out.push(r);
                }
                break;
            }
        }
    }
    out
}

pub(super) async fn last_activity(worktree: &Path) -> i64 {
    let mut candidates = vec![worktree.to_path_buf()];
    if let Some(g) = read_git_dir(worktree) {
        candidates.push(g.join("HEAD"));
        candidates.push(g.join("index"));
    }
    let mut latest = candidates
        .iter()
        .filter_map(|c| std::fs::symlink_metadata(c).ok())
        .map(|m| mtime_ms(&m))
        .max()
        .unwrap_or(0);
    if let Ok(o) = git::run(&s(worktree), &["log", "-1", "--format=%ct", "HEAD"], GIT).await {
        if let Ok(secs) = o.stdout.trim().parse::<i64>() {
            latest = latest.max(secs * 1000);
        }
    }
    latest
}

/// `git status --porcelain` lines; -1 when unknown.
async fn uncommitted_count(worktree: &Path) -> i64 {
    match git::run(
        &s(worktree),
        &[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=normal",
        ],
        GIT,
    )
    .await
    {
        Ok(o) => o.stdout.lines().filter(|l| !l.trim().is_empty()).count() as i64,
        Err(_) => -1,
    }
}

/// `git <args> | git patch-id --stable`: (patch id, commit). None when it could not be read.
async fn patch_ids(cwd: &str, args: &[&str]) -> Option<Vec<(String, String)>> {
    let work = async {
        let mut full = vec!["--no-pager"];
        full.extend_from_slice(args);
        let produced = super::git_guard::command_async(Path::new(cwd), &full, false)
            .await
            .ok()?
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .ok()
            .filter(|o| o.status.success())?;
        let args = ["patch-id", "--stable"];
        let mut child = super::git_guard::command_async(Path::new(cwd), &args, false)
            .await
            .ok()?
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut stdin = child.stdin.take()?;
        let data = produced.stdout;
        let writer = tokio::spawn(async move {
            let _ = stdin.write_all(&data).await;
        });
        let out = child.wait_with_output().await.ok()?;
        let _ = writer.await;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let out = tokio::time::timeout(Duration::from_secs(30), work)
        .await
        .ok()
        .flatten()?;
    let pairs = out.lines().filter_map(|l| l.split_once(' '));
    Some(
        pairs
            .map(|(id, commit)| (id.to_owned(), commit.trim().to_owned()))
            .collect(),
    )
}

/// The commits that made each patch, by patch id.
type Patches = HashMap<String, Vec<String>>;
type SharedPatches = Arc<tokio::sync::OnceCell<Arc<Patches>>>;

/// The patches of the newest commits behind `tip`. Reading them takes seconds and every branch of
/// a repository is held against the same few tips, so each tip is read once.
async fn upstream_patches(repo: &str, tip: &str) -> Option<Arc<Patches>> {
    static READ: std::sync::OnceLock<Mutex<HashMap<(String, String), SharedPatches>>> =
        std::sync::OnceLock::new();
    let cell = {
        let mut read = READ.get_or_init(Mutex::default).lock().unwrap();
        if read.len() > 64 {
            read.clear();
        }
        let key = (repo.to_owned(), tip.to_owned());
        read.entry(key).or_default().clone()
    };
    let load = || async {
        let max = format!("--max-count={SQUASH_MAX_BASE_COMMITS}");
        let pairs = patch_ids(repo, &["log", "-p", "--no-merges", &max, tip])
            .await
            .ok_or(())?;
        let mut patches = Patches::new();
        for (id, commit) in pairs {
            patches.entry(id).or_default().push(commit);
        }
        Ok::<_, ()>(Arc::new(patches))
    };
    cell.get_or_try_init(load).await.ok().cloned()
}

/// Whether `head`'s changes are in `r` under other commits. Two commits never change, so the
/// answer for a pair is kept; what could not be read counts as not merged and is asked again.
pub(super) async fn is_squash_or_rebase_merged(repo: &str, head: &str, r: &str) -> bool {
    static KNOWN: std::sync::OnceLock<Mutex<HashMap<[String; 3], bool>>> =
        std::sync::OnceLock::new();
    let commit = |name: &str| {
        let spec = format!("{name}^{{commit}}");
        async move {
            git::run(
                repo,
                &["rev-parse", "--verify", "--quiet", &spec],
                GIT_PROBE,
            )
            .await
            .ok()
            .filter(|o| o.code == 0)
            .map(|o| o.stdout.trim().to_owned())
        }
    };
    let (Some(head), Some(tip)) = (commit(head).await, commit(r).await) else {
        return false;
    };
    let key = [repo.to_owned(), head.clone(), tip.clone()];
    let known = KNOWN.get_or_init(Mutex::default);
    if let Some(answer) = known.lock().unwrap().get(&key) {
        return *answer;
    }
    let Some(answer) = read_squash_or_rebase_merged(repo, &head, &tip).await else {
        return false;
    };
    let mut known = known.lock().unwrap();
    if known.len() > 10_000 {
        known.clear();
    }
    known.insert(key, answer);
    answer
}

async fn read_squash_or_rebase_merged(repo: &str, head: &str, tip: &str) -> Option<bool> {
    let o = git::run(repo, &["merge-base", tip, head], GIT_PROBE)
        .await
        .ok()?;
    let base = o.stdout.trim().to_string();
    if o.code != 0 || base.is_empty() {
        return Some(false);
    }
    let range = format!("{base}..{head}");
    let ahead = git::run(repo, &["rev-list", "--count", &range], GIT)
        .await
        .ok()?
        .stdout
        .trim()
        .parse::<i64>()
        .ok()?;
    if ahead <= 0 || ahead > SQUASH_MAX_AHEAD {
        return Some(false);
    }
    let cherry = git::run(repo, &["cherry", tip, head, &base], GIT)
        .await
        .ok()?;
    let lines: Vec<&str> = cherry.stdout.lines().filter(|l| !l.is_empty()).collect();
    if !lines.is_empty() && lines.iter().all(|l| l.starts_with('-')) {
        return Some(true);
    }
    let Some((branch_id, _)) = patch_ids(repo, &["diff", &base, head])
        .await?
        .into_iter()
        .next()
    else {
        return Some(false);
    };
    let patches = upstream_patches(repo, tip).await?;
    for commit in patches.get(&branch_id).into_iter().flatten() {
        // The same patch from before the branch began does not merge it.
        let before = git::run(
            repo,
            &["merge-base", "--is-ancestor", commit, &base],
            GIT_PROBE,
        )
        .await
        .ok()?;
        if before.code == 1 {
            return Some(true);
        }
    }
    Some(false)
}

pub(super) async fn find_merged_into(
    repo: &str,
    head: Option<&str>,
    bases: &[String],
) -> Option<String> {
    let head = head?;
    for r in bases {
        if git::run(repo, &["merge-base", "--is-ancestor", head, r], GIT_PROBE)
            .await
            .is_ok_and(|o| o.code == 0)
        {
            return Some(r.clone());
        }
    }
    for r in bases {
        if is_squash_or_rebase_merged(repo, head, r).await {
            return Some(r.clone());
        }
    }
    None
}

#[derive(Clone, Debug)]
struct GitState {
    last_activity_at: i64,
    uncommitted: i64,
    merged_into: Option<String>,
}

fn unknown_state() -> GitState {
    GitState {
        last_activity_at: now_ms(),
        uncommitted: -1,
        merged_into: None,
    }
}

async fn git_state(repo: &Path, raw: &RawWorktree, bases: &[String]) -> GitState {
    let work = async {
        let last_activity_at = last_activity(&raw.path).await;
        let uncommitted = uncommitted_count(&raw.path).await;
        let merged_into = find_merged_into(&s(repo), raw.head.as_deref(), bases).await;
        GitState {
            last_activity_at,
            uncommitted,
            merged_into,
        }
    };
    tokio::time::timeout(GIT_STATE_DEADLINE, work)
        .await
        .unwrap_or_else(|_| unknown_state())
}

// ---- worktrees -------------------------------------------------------------

#[derive(Clone, Debug)]
struct Described {
    repo_root: PathBuf,
    raw: RawWorktree,
    owner: &'static str,
    agent_kind: &'static str,
    created_by: Value,
    missing: bool,
    in_use: bool,
    /// Another worktree is inside it and would go with it.
    holds_worktree: bool,
    bytes: u64,
    build_cache_bytes: u64,
    last_activity_at: i64,
    merged_into: Option<String>,
    uncommitted: i64,
    cleanable: bool,
    blocked: Option<&'static str>,
}

impl Described {
    fn to_value(&self) -> Value {
        json!({
            "path": s(&self.raw.path),
            "repoRoot": s(&self.repo_root),
            "owner": self.owner,
            "agentKind": self.agent_kind,
            "branch": self.raw.branch,
            "lastActivityAt": self.last_activity_at,
            "merged": self.merged_into.is_some(),
            "mergedInto": self.merged_into,
            "uncommittedCount": self.uncommitted,
            "locked": self.raw.locked,
            "missing": self.missing,
            "inUse": self.in_use,
            "bytes": self.bytes,
            "buildCacheBytes": self.build_cache_bytes,
            "createdBy": self.created_by,
            "cleanable": self.cleanable,
            "cleanBlockedReason": self.blocked,
            "branchKept": self.branch_kept(),
        })
    }

    /// Only its branch not being merged keeps it, and that branch keeps its commits.
    fn branch_kept(&self) -> bool {
        self.blocked == Some("unmerged") && self.raw.branch.is_some()
    }

    /// The cleanup verdict once git state is known.
    fn apply(&mut self, state: GitState) {
        let recent =
            self.owner == "external" && now_ms() - state.last_activity_at < RECENT_ACTIVITY_MS;
        self.in_use = self.in_use || recent;
        let blocked = first_block(&[
            (self.in_use, "in_use"),
            (self.raw.locked, "locked"),
            (self.holds_worktree, "holds_worktree"),
            (state.uncommitted > 0, "uncommitted"),
            (state.uncommitted < 0, "unknown_state"),
            (state.merged_into.is_none(), "unmerged"),
        ]);
        self.last_activity_at = state.last_activity_at;
        self.uncommitted = state.uncommitted;
        self.merged_into = state.merged_into;
        self.cleanable = blocked.is_none();
        self.blocked = blocked;
    }
}

fn first_block(rules: &[(bool, &'static str)]) -> Option<&'static str> {
    rules.iter().find(|(hit, _)| *hit).map(|(_, r)| *r)
}

fn agent_kind(owner: &str, p: &Path) -> &'static str {
    if owner == "frogg" {
        return "frogg";
    }
    let text = s(p).replace('\\', "/");
    if let Some(i) = text.rfind("/.claude/worktrees/agent-") {
        if !text[i + "/.claude/worktrees/agent-".len()..].contains('/') {
            return "claude_agent";
        }
    }
    if text.contains("/.codex/") {
        return "codex";
    }
    "other"
}

fn created_by(p: &Path, kind: &str, deps: &Deps) -> Value {
    if kind == "claude_agent" {
        let name = basename(p);
        let id = name.strip_prefix("agent-").unwrap_or(&name).to_string();
        return json!({ "kind": "claude_agent", "id": id, "title": null });
    }
    if let Some(w) = deps.workspaces.iter().find(|w| {
        resolve(w.worktree_root.as_deref().unwrap_or(&w.cwd)) == p || resolve(&w.cwd) == p
    }) {
        return json!({ "kind": "workspace", "id": w.workspace_id,
                       "title": w.title.clone().unwrap_or_else(|| w.display_name.clone()) });
    }
    let mut agents: Vec<&AgentInfo> = deps
        .agents
        .iter()
        .filter(|a| inside(p, &resolve(&a.cwd)))
        .collect();
    agents.sort_by_key(|a| a.last_activity_at.unwrap_or(0));
    agents.first().map_or(
        Value::Null,
        |a| json!({ "kind": "frogg_agent", "id": a.id, "title": a.title }),
    )
}

/// Ownership, creator, presence and in-use; git state pending (`unknown_state`).
fn lite(repo_root: &Path, raw: RawWorktree, deps: &Deps, referenced: &[PathBuf]) -> Described {
    let owner = if inside(&deps.worktrees_base, &raw.path) {
        "frogg"
    } else {
        "external"
    };
    let kind = agent_kind(owner, &raw.path);
    let created = created_by(&raw.path, kind, deps);
    let in_use = referenced.iter().any(|c| inside(&raw.path, c));
    let missing = raw.prunable || std::fs::symlink_metadata(&raw.path).is_err();
    let (cleanable, blocked) = if missing {
        let b = first_block(&[(in_use, "in_use"), (raw.locked, "locked")]);
        (b.is_none(), b)
    } else {
        (false, Some(if in_use { "in_use" } else { "unknown_state" }))
    };
    Described {
        repo_root: repo_root.to_path_buf(),
        raw,
        owner,
        agent_kind: kind,
        created_by: created,
        missing,
        in_use,
        holds_worktree: false,
        bytes: 0,
        build_cache_bytes: 0,
        last_activity_at: 0,
        merged_into: None,
        uncommitted: 0,
        cleanable,
        blocked,
    }
}

async fn list_worktrees(deps: &Deps, referenced: &[PathBuf]) -> Vec<Described> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for repo in discover_repo_roots(deps) {
        for raw in list_linked(&repo).await {
            if seen.insert(raw.path.clone()) {
                out.push(lite(&repo, raw, deps, referenced));
            }
        }
    }
    let present: Vec<PathBuf> = out
        .iter()
        .filter(|w| !w.missing)
        .map(|w| w.raw.path.clone())
        .collect();
    for w in &mut out {
        w.holds_worktree = holds(&w.raw.path, &present);
    }
    out
}

/// Whether one of `others` is strictly inside `root`.
fn holds(root: &Path, others: &[PathBuf]) -> bool {
    others.iter().any(|o| o != root && inside(root, o))
}

/// Fresh state of one linked worktree of a known repository.
async fn find_worktree(deps: &Deps, target: &Path) -> Option<Described> {
    let referenced = deps.referenced();
    for repo in discover_repo_roots(deps) {
        let linked = list_linked(&repo).await;
        if let Some(raw) = linked.iter().find(|w| w.path == target) {
            let mut d = lite(&repo, raw.clone(), deps, &referenced);
            let present: Vec<PathBuf> = linked
                .iter()
                .filter(|w| w.path.exists())
                .map(|w| w.path.clone())
                .collect();
            d.holds_worktree = holds(target, &present);
            if !d.missing {
                let bases = base_refs(&repo, &deps.workspaces).await;
                let state = git_state(&repo, &d.raw, &bases).await;
                d.apply(state);
            }
            return Some(d);
        }
    }
    None
}

/// Projects and linked worktrees the daemon knows.
async fn known_trees(deps: &Deps) -> Vec<PathBuf> {
    let mut trees: Vec<PathBuf> = deps.open_projects().map(|p| resolve(&p.root)).collect();
    for repo in discover_repo_roots(deps) {
        for raw in list_linked(&repo).await {
            trees.push(raw.path);
        }
    }
    let mut seen = HashSet::new();
    trees.retain(|t| seen.insert(t.clone()));
    trees
}

/// A checkout is in use when a referenced cwd is inside it but not inside a nested worktree.
fn tree_in_use(root: &Path, nested: &[PathBuf], referenced: &[PathBuf]) -> bool {
    referenced
        .iter()
        .any(|c| inside(root, c) && !nested.iter().any(|w| inside(w, c)))
}

/// Folders something runs in now: agents at work, setups, terminals, and any program whose
/// working folder or binary is there. None where programs can't be looked up.
fn running_dirs(deps: &Deps) -> Option<Vec<PathBuf>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let mut dirs = with_real_paths([deps.working.clone(), deps.terminals.clone()].concat());
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let links = ["cwd", "exe"].map(|l| std::fs::read_link(entry.path().join(l)));
        dirs.extend(links.into_iter().flatten());
    }
    dirs.sort();
    dirs.dedup();
    Some(dirs)
}

// ---- build caches ----------------------------------------------------------

#[derive(Clone, Debug)]
struct Cache {
    path: PathBuf,
    kind: &'static str,
    worktree: Option<PathBuf>,
    project: Option<PathBuf>,
    in_use: bool,
    /// Open in Frogg with nothing running there.
    idle: bool,
    bytes: u64,
}

fn marker_for(name: &str) -> Option<&'static str> {
    match name {
        "node_modules" => Some("package.json"),
        "target" => Some("Cargo.toml"),
        _ => None,
    }
}

/// Topmost `node_modules` beside a `package.json` and `target` beside a `Cargo.toml`.
pub fn find_build_caches(root: &Path, skip: &HashSet<PathBuf>) -> Vec<(PathBuf, &'static str)> {
    fn walk(
        dir: &Path,
        depth: usize,
        skip: &HashSet<PathBuf>,
        visited: &mut usize,
        found: &mut Vec<(PathBuf, &'static str)>,
    ) {
        *visited += 1;
        if *visited > CACHE_SEARCH_MAX_DIRS + 1 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let entries: Vec<_> = rd.flatten().collect();
        let names: HashSet<String> = entries
            .iter()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        for e in &entries {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let child = dir.join(&name);
            if name == "node_modules" && names.contains("package.json") {
                found.push((child, "node_modules"));
            } else if name == "target" && names.contains("Cargo.toml") {
                found.push((child, "target"));
            } else if depth < CACHE_SEARCH_DEPTH
                && !matches!(name.as_str(), "node_modules" | "target" | ".git")
                && !name.starts_with('.')
                && !skip.contains(&child)
            {
                walk(&child, depth + 1, skip, visited, found);
            }
        }
    }
    let mut found = Vec::new();
    let mut visited = 0;
    walk(root, 0, skip, &mut visited, &mut found);
    found
}

// ---- docker ----------------------------------------------------------------

/// Docker's human sizes (`1.2GB`, `512kB`, `0B`) are decimal.
pub fn parse_docker_size(value: &str) -> u64 {
    let v = value.trim();
    let num_end = v
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(v.len());
    let Ok(n) = v[..num_end].parse::<f64>() else {
        return 0;
    };
    let rest = v[num_end..].trim_start();
    let scale = match rest.chars().next() {
        Some('k' | 'K') => 1e3,
        Some('M') => 1e6,
        Some('G') => 1e9,
        Some('T') => 1e12,
        Some('P') => 1e15,
        _ => 1.0,
    };
    (n * scale).round() as u64
}

pub fn parse_docker_system_df(stdout: &str) -> Value {
    let (mut images, mut containers, mut volumes, mut build, mut prunable) = (0, 0, 0, 0, 0);
    let mut reclaim = 0;
    for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let size = parse_docker_size(row["Size"].as_str().unwrap_or(""));
        let free = parse_docker_size(row["Reclaimable"].as_str().unwrap_or(""));
        reclaim += free;
        match row["Type"].as_str() {
            Some("Images") => images = size,
            Some("Containers") => containers = size,
            Some("Local Volumes") => volumes = size,
            Some("Build Cache") => (build, prunable) = (size, free),
            _ => {}
        }
    }
    json!({ "imagesBytes": images, "containersBytes": containers, "volumesBytes": volumes,
            "buildCacheBytes": build, "buildCachePrunableBytes": prunable,
            "reclaimableBytes": reclaim })
}

async fn read_docker(deps: &Deps) -> Option<Value> {
    if !deps.docker {
        return None;
    }
    let mut cmd = crate::command::hidden("docker");
    cmd.args(["system", "df", "--format", "{{json .}}"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(DOCKER_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| parse_docker_system_df(&String::from_utf8_lossy(&out.stdout)))
}

/// `docker builder prune -f`; images, containers and volumes are never touched.
async fn prune_docker_build_cache() -> anyhow::Result<u64> {
    let mut cmd = crate::command::hidden("docker");
    cmd.args(["builder", "prune", "-f"])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(300), cmd.output()).await??;
    if !out.status.success() {
        anyhow::bail!("docker builder prune failed");
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text
        .lines()
        .find_map(|l| {
            let rest = l.trim().strip_prefix("Total")?;
            let rest = rest
                .trim_start()
                .strip_prefix("reclaimed space")
                .unwrap_or(rest);
            Some(parse_docker_size(rest.trim_start().strip_prefix(':')?))
        })
        .unwrap_or(0))
}

// ---- scan ------------------------------------------------------------------

struct LastReport {
    at: Instant,
    home: PathBuf,
    report: Value,
}

fn last_report() -> &'static Mutex<Option<LastReport>> {
    static LAST: std::sync::OnceLock<Mutex<Option<LastReport>>> = std::sync::OnceLock::new();
    LAST.get_or_init(Mutex::default)
}

#[derive(Default)]
struct Counter {
    scanned: u64,
    completed: u64,
    total: Option<u64>,
}

async fn tick(
    sink: Option<&Sink>,
    counter: &Mutex<Counter>,
    phase: &str,
    node: Option<Value>,
    worktree: Option<Value>,
) {
    let Some(sink) = sink else { return };
    let payload = {
        let mut c = counter.lock().unwrap();
        if let Some(n) = &node {
            c.completed += 1;
            c.scanned += n["bytes"].as_u64().unwrap_or(0);
        }
        let mut p = json!({ "phase": phase, "node": node, "scannedBytes": c.scanned,
                            "completed": c.completed, "total": c.total });
        if let Some(w) = worktree {
            p["worktree"] = w;
        }
        p
    };
    sink.send(payload).await;
}

fn node(
    id: String,
    parent: Option<String>,
    kind: &str,
    label: String,
    path: Option<String>,
    bytes: u64,
) -> Value {
    json!({ "id": id, "parentId": parent, "kind": kind, "label": label, "path": path,
            "bytes": bytes })
}

/// The host's storage in one pass: every size, every worktree's git state and Frogg's own areas.
/// Without `refresh` a report from the last few minutes is given again.
pub async fn scan(deps: &Deps, refresh: bool, sink: Option<&Sink>) -> anyhow::Result<Value> {
    // One at a time: a second device asking meanwhile gets the first one's report.
    static ONE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    let counter = Mutex::new(Counter::default());
    tick(sink, &counter, "discovering", None, None).await;
    let asked = Instant::now();
    let _one = ONE.get_or_init(Default::default).lock().await;
    let recent = last_report()
        .lock()
        .unwrap()
        .as_ref()
        .filter(|r| r.home == deps.home)
        .filter(|r| r.at > asked || (!refresh && r.at.elapsed() < REPORT_REUSE))
        .map(|r| r.report.clone());
    let report = match recent {
        Some(report) => report,
        None => {
            let report = read_all(deps, sink, &counter).await;
            *last_report().lock().unwrap() = Some(LastReport {
                at: Instant::now(),
                home: deps.home.clone(),
                report: report.clone(),
            });
            report
        }
    };
    tick(sink, &counter, "done", None, None).await;
    Ok(report)
}

/// A worktree or a project's checkout, and the build folders in it.
struct Tree {
    root: PathBuf,
    /// The worktree's index; None for a checkout.
    worktree: Option<usize>,
    caches: Vec<Cache>,
}

/// The build folders of one tree, without those of the worktrees inside it.
async fn tree_caches(
    root: PathBuf,
    worktree_in_use: Option<bool>,
    worktrees: &[PathBuf],
    live_cwds: &[PathBuf],
    running: Option<&[PathBuf]>,
) -> Vec<Cache> {
    let nested: Vec<PathBuf> = worktrees
        .iter()
        .filter(|w| **w != root && inside(&root, w))
        .cloned()
        .collect();
    let in_use = worktree_in_use.unwrap_or_else(|| tree_in_use(&root, &nested, live_cwds));
    let idle = running.is_some_and(|dirs| !tree_in_use(&root, &nested, dirs));
    let (r, skip) = (root.clone(), nested.into_iter().collect());
    let found = tokio::task::spawn_blocking(move || find_build_caches(&r, &skip))
        .await
        .unwrap_or_default();
    let is_worktree = worktree_in_use.is_some();
    found
        .into_iter()
        .map(|(path, kind)| Cache {
            path,
            kind,
            worktree: is_worktree.then(|| root.clone()),
            project: (!is_worktree).then(|| root.clone()),
            in_use,
            idle,
            bytes: 0,
        })
        .collect()
}

async fn read_all(deps: &Deps, sink: Option<&Sink>, counter: &Mutex<Counter>) -> Value {
    let referenced = deps.referenced();
    let live_cwds = deps.live_cwds();
    let running = running_dirs(deps);
    let status = status(&deps.home);
    let width = scan_width();

    let mut worktrees = list_worktrees(deps, &referenced).await;
    let present: Vec<usize> = (0..worktrees.len())
        .filter(|&i| !worktrees[i].missing)
        .collect();
    let mut projects: Vec<(PathBuf, &Project)> = Vec::new();
    for p in deps.open_projects() {
        let root = resolve(&p.root);
        if !projects.iter().any(|(r, _)| *r == root) {
            projects.push((root, p));
        }
    }
    let wt_paths: HashSet<PathBuf> = worktrees.iter().map(|w| w.raw.path.clone()).collect();
    let checkouts: Vec<PathBuf> = projects
        .iter()
        .map(|(r, _)| r.clone())
        .filter(|r| !wt_paths.contains(r))
        .collect();
    let present_paths: Vec<PathBuf> = present
        .iter()
        .map(|&i| worktrees[i].raw.path.clone())
        .collect();

    // Build folders per tree.
    let roots: Vec<(PathBuf, Option<usize>)> = present
        .iter()
        .map(|&i| (worktrees[i].raw.path.clone(), Some(i)))
        .chain(checkouts.iter().map(|r| (r.clone(), None)))
        .collect();
    let found = bounded(
        roots
            .iter()
            .map(|(root, w)| {
                let in_use = w.map(|i| worktrees[i].in_use);
                tree_caches(
                    root.clone(),
                    in_use,
                    &present_paths,
                    &live_cwds,
                    running.as_deref(),
                )
            })
            .collect(),
        width,
    )
    .await;
    let trees: Vec<Tree> = roots
        .into_iter()
        .zip(found)
        .map(|((root, worktree), caches)| Tree {
            root,
            worktree,
            caches,
        })
        .collect();

    let sessions_src: Vec<&AgentInfo> = deps
        .agents
        .iter()
        .filter(|a| a.record_path.is_some() || deps.live_ids.contains(&a.id))
        .collect();
    let cache_count: usize = trees.iter().map(|t| t.caches.len()).sum();
    counter.lock().unwrap().total =
        Some((present.len() * 2 + checkouts.len() + cache_count + sessions_src.len() + 2) as u64);
    tick(sink, counter, "discovering", None, None).await;

    let record_bytes = |a: &AgentInfo| {
        let record = a.record_path.as_ref();
        record
            .and_then(|p| std::fs::metadata(p).ok())
            .map_or(0, |m| m.len())
    };
    for a in &sessions_src {
        let n = node(
            format!("session:{}", a.id),
            None,
            "session",
            a.title.clone().unwrap_or_else(|| a.id.clone()),
            a.record_path.clone(),
            record_bytes(a),
        );
        tick(sink, counter, "sessions", Some(n), None).await;
    }

    // Every tree measured on its own; what is inside another is walked without it.
    let home = resolve(&s(&deps.home));
    let apart: Arc<HashSet<PathBuf>> = Arc::new(
        trees
            .iter()
            .flat_map(|t| t.caches.iter().map(|c| &c.path).chain([&t.root]))
            .chain([&home])
            .cloned()
            .collect(),
    );
    let own = |root: PathBuf| {
        let apart = apart.clone();
        async move {
            tokio::task::spawn_blocking(move || super::tree_size::own_bytes(&root, &apart))
                .await
                .unwrap_or(0)
        }
    };
    let measured = bounded(
        trees
            .iter()
            .map(|t| {
                let (own, worktrees, projects) = (&own, &worktrees, &projects);
                async move {
                    let mut caches = t.caches.clone();
                    for c in &mut caches {
                        c.bytes = own(c.path.clone()).await;
                        remember_size(&c.path, c.bytes);
                    }
                    let cache_bytes: u64 = caches.iter().map(|c| c.bytes).sum();
                    let bytes = own(t.root.clone()).await + cache_bytes;
                    remember_size(&t.root, bytes);
                    let path = s(&t.root);
                    let (phase, id, tree_node) = match t.worktree {
                        Some(i) => {
                            let w = &worktrees[i];
                            let label = w.raw.branch.clone().unwrap_or_else(|| basename(&t.root));
                            let id = format!("worktree:{path}");
                            let parent = Some(format!("project:{}", s(&w.repo_root)));
                            let n = node(id.clone(), parent, "worktree", label, Some(path), bytes);
                            ("worktrees", id, n)
                        }
                        None => {
                            let label = projects
                                .iter()
                                .find(|(r, _)| *r == t.root)
                                .map_or_else(|| basename(&t.root), |(_, p)| p.name.clone());
                            let id = format!("project:{path}");
                            let n = node(id.clone(), None, "project", label, Some(path), bytes);
                            ("projects", id, n)
                        }
                    };
                    tick(sink, counter, phase, Some(tree_node), None).await;
                    for c in &caches {
                        let n = node(
                            format!("cache:{}", s(&c.path)),
                            Some(id.clone()),
                            "build_cache",
                            c.kind.into(),
                            Some(s(&c.path)),
                            c.bytes,
                        );
                        tick(sink, counter, "build_caches", Some(n), None).await;
                    }
                    (bytes, caches)
                }
            })
            .collect(),
        width,
    );

    let git_states = async {
        let mut repos: Vec<&PathBuf> = present.iter().map(|&i| &worktrees[i].repo_root).collect();
        repos.sort();
        repos.dedup();
        let bases = join_all(repos.iter().map(|r| base_refs(r, &deps.workspaces))).await;
        let bases: HashMap<&PathBuf, Vec<String>> = repos.into_iter().zip(bases).collect();
        bounded(
            present
                .iter()
                .map(|&i| {
                    let (w, bases) = (&worktrees[i], &bases);
                    async move {
                        let state = git_state(&w.repo_root, &w.raw, &bases[&w.repo_root]).await;
                        let mut shown = w.clone();
                        shown.apply(state.clone());
                        shown.bytes = cached_size(&w.raw.path).unwrap_or(0);
                        if let Some(sink) = sink {
                            let payload = {
                                let mut c = counter.lock().unwrap();
                                c.completed += 1;
                                json!({ "phase": "git", "node": null,
                                        "worktree": shown.to_value(), "scannedBytes": c.scanned,
                                        "completed": c.completed, "total": c.total })
                            };
                            sink.send(payload).await;
                        }
                        state
                    }
                })
                .collect(),
            width,
        )
        .await
    };

    // Frogg home, without the trees under it.
    let home_size = async {
        let bytes = own(home.clone()).await;
        let n = node(
            "frogg_home".into(),
            None,
            "frogg_home",
            basename(&home),
            Some(s(&home)),
            bytes,
        );
        tick(sink, counter, "sessions", Some(n), None).await;
        bytes
    };

    let docker = async {
        let docker = read_docker(deps).await;
        let total: u64 = docker.as_ref().map_or(0, |d| {
            [
                "imagesBytes",
                "containersBytes",
                "volumesBytes",
                "buildCacheBytes",
            ]
            .iter()
            .filter_map(|k| d[*k].as_u64())
            .sum()
        });
        let n = node(
            "docker".into(),
            None,
            "docker",
            "Docker".into(),
            None,
            total,
        );
        tick(sink, counter, "docker", Some(n), None).await;
        (docker, total)
    };

    let (measured, states, home_bytes, (docker, docker_total), owned) = tokio::join!(
        measured,
        git_states,
        home_size,
        docker,
        super::owned_storage::areas(deps)
    );

    let mut caches: Vec<Cache> = Vec::new();
    let mut checkout_bytes: HashMap<PathBuf, u64> = HashMap::new();
    for (t, (bytes, found)) in trees.iter().zip(measured) {
        match t.worktree {
            Some(i) => {
                worktrees[i].bytes = bytes;
                worktrees[i].build_cache_bytes = found.iter().map(|c| c.bytes).sum();
            }
            None => {
                checkout_bytes.insert(t.root.clone(), bytes);
            }
        }
        caches.extend(found);
    }
    for (&i, state) in present.iter().zip(states) {
        worktrees[i].apply(state);
    }
    for c in caches.iter_mut() {
        if let Some(w) = c
            .worktree
            .as_ref()
            .and_then(|p| worktrees.iter().find(|w| &w.raw.path == p))
        {
            c.in_use = w.in_use;
        }
    }

    let mut sessions = Vec::new();
    for a in &sessions_src {
        let cwd = resolve(&a.cwd);
        let wt_bytes: u64 = worktrees
            .iter()
            .filter(|w| inside(&w.raw.path, &cwd))
            .map(|w| w.bytes)
            .sum();
        sessions.push(json!({
            "agentId": a.id, "provider": a.provider, "title": a.title, "cwd": a.cwd,
            "live": deps.live_ids.contains(&a.id), "archived": a.archived,
            "lastActivityAt": a.last_activity_at, "recordBytes": record_bytes(a),
            "worktreeBytes": wt_bytes,
        }));
    }

    let sum = |it: &mut dyn Iterator<Item = u64>| it.sum::<u64>();
    json!({
        "computedAt": crate::push::time::format_iso_ms(now_ms()),
        "hostname": status["hostname"],
        "disk": status["disk"],
        "lowSpace": status["lowSpace"],
        "lowSpaceThresholdBytes": status["lowSpaceThresholdBytes"],
        "categories": [
            { "id": "projects", "bytes": sum(&mut checkout_bytes.values().copied()) },
            { "id": "worktrees", "bytes": sum(&mut worktrees.iter().filter(|w| w.owner == "frogg").map(|w| w.bytes)) },
            { "id": "agent_worktrees", "bytes": sum(&mut worktrees.iter().filter(|w| w.owner != "frogg").map(|w| w.bytes)) },
            { "id": "build_caches", "bytes": sum(&mut caches.iter().map(|c| c.bytes)) },
            { "id": "sessions", "bytes": sum(&mut sessions.iter().filter_map(|x| x["recordBytes"].as_u64())) },
            { "id": "docker", "bytes": docker_total },
            { "id": "frogg_home", "bytes": home_bytes },
        ],
        "projects": projects.iter().map(|(root, p)| {
            let own: Vec<&Described> = worktrees.iter().filter(|w| &w.repo_root == root && &w.raw.path != root).collect();
            json!({
                "rootPath": s(root), "name": p.name, "projectId": p.project_id,
                "checkoutBytes": checkout_bytes.get(root).copied().unwrap_or(0),
                "worktreeBytes": own.iter().map(|w| w.bytes).sum::<u64>(),
                "buildCacheBytes": caches.iter().filter(|c| c.project.as_ref() == Some(root)
                    || own.iter().any(|w| Some(&w.raw.path) == c.worktree.as_ref())).map(|c| c.bytes).sum::<u64>(),
                "worktreeCount": own.len(),
            })
        }).collect::<Vec<_>>(),
        "worktrees": worktrees.iter().map(Described::to_value).collect::<Vec<_>>(),
        "buildCaches": caches.iter().map(|c| json!({
            "path": s(&c.path), "kind": c.kind, "bytes": c.bytes,
            "worktreePath": c.worktree.as_deref().map(s), "projectRoot": c.project.as_deref().map(s),
            "inUse": c.in_use, "idle": c.in_use && c.idle,
        })).collect::<Vec<_>>(),
        "sessions": sessions,
        "docker": docker,
        "froggHomeBytes": home_bytes,
        "owned": owned,
    })
}

// ---- list_dir --------------------------------------------------------------

/// `du -a -d1 --time` over one directory: size and newest mtime of each direct child.
async fn du_children(dir: &Path) -> anyhow::Result<Vec<(PathBuf, u64, i64, bool)>> {
    let mut cmd = crate::command::hidden("du");
    cmd.args(["-a", "-d", "1", "-B1", "--time", "--time-style=+%s", "-x"])
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(600), cmd.output()).await??;
    // du exits 1 on unreadable entries but still prints the rest.
    if out.stdout.is_empty() && !out.status.success() {
        anyhow::bail!("du failed");
    }
    let mut rows = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(b), Some(t), Some(p)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (Ok(bytes), Ok(secs)) = (b.parse::<u64>(), t.parse::<i64>()) else {
            continue;
        };
        let full = PathBuf::from(p);
        if full == dir {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        rows.push((full, bytes, secs * 1000, meta.is_dir()));
    }
    Ok(rows)
}

/// Which of `paths` git ignores inside `tree`.
pub(super) async fn git_ignored(tree: &Path, paths: &[PathBuf]) -> HashSet<PathBuf> {
    if paths.is_empty() {
        return HashSet::new();
    }
    let mut input = Vec::new();
    for p in paths {
        let rel = p.strip_prefix(tree).unwrap_or(p);
        input.extend_from_slice(s(rel).as_bytes());
        input.push(0);
    }
    let work = async {
        let args = ["check-ignore", "--stdin", "-z"];
        let mut child = super::git_guard::command_async(tree, &args, false)
            .await
            .ok()?
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut stdin = child.stdin.take()?;
        let writer = tokio::spawn(async move {
            let _ = stdin.write_all(&input).await;
        });
        let out = child.wait_with_output().await.ok()?;
        let _ = writer.await;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    tokio::time::timeout(Duration::from_secs(30), work)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
        .split('\0')
        .filter(|r| !r.is_empty())
        .map(|r| resolve(&s(&tree.join(r))))
        .collect()
}

pub async fn list_dir(deps: &Deps, dir: &str) -> anyhow::Result<(String, Vec<Value>)> {
    if !Path::new(dir).is_absolute() {
        anyhow::bail!("Path must be absolute");
    }
    let target = crate::realpath::canonicalize(resolve(dir))?;
    let home = resolve(&s(&deps.home));
    let trees = known_trees(deps).await;
    if !inside(&home, &target) && !trees.iter().any(|t| inside(t, &target)) {
        anyhow::bail!("Outside the projects, worktrees and Frogg home this daemon manages");
    }
    let rows = du_children(&target).await?;
    let tree = trees
        .iter()
        .filter(|t| inside(t, &target))
        .max_by_key(|t| t.as_os_str().len());
    let ignored = match tree {
        Some(t) => {
            let paths: Vec<PathBuf> = rows.iter().map(|r| r.0.clone()).collect();
            git_ignored(t, &paths).await
        }
        None => HashSet::new(),
    };
    let mut rows = rows;
    rows.sort_by_key(|r| std::cmp::Reverse(r.1));
    let entries = rows
        .into_iter()
        .map(|(p, bytes, modified, is_dir)| {
            json!({ "name": basename(&p), "path": s(&p), "bytes": bytes, "modifiedAt": modified,
                    "isDir": is_dir, "ignored": ignored.contains(&p) })
        })
        .collect();
    Ok((s(&target), entries))
}

// ---- cleanup ---------------------------------------------------------------

enum Removal {
    Docker,
    Worktree(Box<Described>),
    Dir { path: PathBuf, require_dir: bool },
}

struct Validated {
    item: Value,
    removal: Option<Removal>,
}

fn item(kind: &str, path: &str, bytes: u64, reason: Option<&str>) -> Value {
    json!({ "kind": kind, "path": path, "bytes": bytes, "safe": reason.is_none(),
            "reason": reason })
}

fn unsafe_(t: &Target, reason: &str, bytes: u64) -> Validated {
    Validated {
        item: item(&t.kind, &t.path, bytes, Some(reason)),
        removal: None,
    }
}

async fn validate(deps: &Deps, t: &Target, for_removal: bool) -> Validated {
    if t.kind == "docker_build_cache" {
        let Some(d) = read_docker(deps).await else {
            return unsafe_(t, "not_found", 0);
        };
        return Validated {
            item: item(
                &t.kind,
                "docker",
                d["buildCachePrunableBytes"].as_u64().unwrap_or(0),
                None,
            ),
            removal: Some(Removal::Docker),
        };
    }
    if !Path::new(&t.path).is_absolute() {
        return unsafe_(t, "not_found", 0);
    }
    let target = resolve(&t.path);
    let tp = s(&target);
    match t.kind.as_str() {
        "worktree" => {
            let Some(w) = find_worktree(deps, &target).await else {
                return unsafe_(t, "not_found", 0);
            };
            let bytes = if w.missing {
                0
            } else if let Some(b) = cached_size(&target) {
                b
            } else if for_removal {
                size_of(&target, false).await
            } else {
                0
            };
            if !(w.cleanable || t.allow_unmerged && w.branch_kept()) {
                return unsafe_(t, w.blocked.unwrap_or("unknown_state"), bytes);
            }
            Validated {
                item: item(&t.kind, &tp, bytes, None),
                removal: Some(Removal::Worktree(Box::new(w))),
            }
        }
        "path" => validate_path(deps, t, &target).await,
        _ => {
            let in_use = match find_cache(deps, &target, t.allow_open).await {
                Ok(in_use) => in_use,
                Err(reason) => return unsafe_(t, reason, 0),
            };
            let bytes = match cached_size(&target) {
                Some(b) => b,
                None => size_of(&target, false).await,
            };
            if in_use {
                return unsafe_(t, "in_use", bytes);
            }
            Validated {
                item: item(&t.kind, &tp, bytes, None),
                removal: Some(Removal::Dir {
                    path: target,
                    require_dir: true,
                }),
            }
        }
    }
}

/// A git-ignored file or folder strictly inside a known tree, not through a symlink, not in use.
async fn validate_path(deps: &Deps, t: &Target, target: &Path) -> Validated {
    let Ok(meta) = std::fs::symlink_metadata(target) else {
        return unsafe_(t, "not_found", 0);
    };
    if meta.file_type().is_symlink() {
        return unsafe_(t, "not_a_cache", 0);
    }
    if crate::realpath::canonicalize(target).ok().as_deref() != Some(target) {
        return unsafe_(t, "not_found", 0);
    }
    let trees = known_trees(deps).await;
    let Some(tree) = trees
        .iter()
        .filter(|r| inside(r, target) && r.as_path() != target)
        .max_by_key(|r| r.as_os_str().len())
    else {
        return unsafe_(t, "not_found", 0);
    };
    if !git_ignored(tree, &[target.to_path_buf()])
        .await
        .contains(target)
    {
        return unsafe_(t, "tracked", 0);
    }
    if deps.live_cwds().iter().any(|c| inside(tree, c)) {
        return unsafe_(t, "in_use", 0);
    }
    let bytes = match cached_size(target) {
        Some(b) => b,
        None if meta.is_dir() => size_of(target, false).await,
        None => meta.len(),
    };
    Validated {
        item: item("path", &s(target), bytes, None),
        removal: Some(Removal::Dir {
            path: target.to_path_buf(),
            require_dir: false,
        }),
    }
}

/// `Ok(in_use)` for a real build cache inside a known tree; `Err(reason)` otherwise. With
/// `allow_open` an open tree is in use only while something runs in it, where that can be told.
async fn find_cache(deps: &Deps, target: &Path, allow_open: bool) -> Result<bool, &'static str> {
    let Some(marker) = marker_for(&basename(target)) else {
        return Err("not_a_cache");
    };
    let Ok(meta) = std::fs::symlink_metadata(target) else {
        return Err("not_found");
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("not_a_cache");
    }
    let parent = target.parent().ok_or("not_a_cache")?;
    if std::fs::symlink_metadata(parent.join(marker)).is_err() {
        return Err("not_a_cache");
    }
    let real_parent = crate::realpath::canonicalize(parent).map_err(|_| "not_found")?;
    let mut linked = Vec::new();
    for repo in discover_repo_roots(deps) {
        linked.extend(list_linked(&repo).await.into_iter().map(|w| w.path));
    }
    let trees: Vec<PathBuf> = deps
        .open_projects()
        .map(|p| resolve(&p.root))
        .chain(linked.iter().cloned())
        .collect();
    let owner = trees
        .iter()
        .filter(|t| inside(t, parent))
        .max_by_key(|t| t.as_os_str().len())
        .ok_or("not_a_cache")?;
    let real_owner = crate::realpath::canonicalize(owner).unwrap_or_else(|_| owner.clone());
    if !inside(&real_owner, &real_parent) {
        return Err("not_a_cache");
    }
    let nested: Vec<PathBuf> = linked
        .into_iter()
        .filter(|w| w != owner && inside(owner, w))
        .collect();
    let running = allow_open.then(|| running_dirs(deps)).flatten();
    let users = running.unwrap_or_else(|| deps.live_cwds());
    Ok(tree_in_use(owner, &nested, &users))
}

async fn default_targets(deps: &Deps) -> anyhow::Result<Vec<Target>> {
    let report = scan(deps, false, None).await?;
    let mut out = Vec::new();
    for w in report["worktrees"].as_array().into_iter().flatten() {
        if w["cleanable"] == true {
            out.push(Target {
                kind: "worktree".into(),
                path: w["path"].as_str().unwrap_or_default().into(),
                ..Target::default()
            });
        }
    }
    for c in report["buildCaches"].as_array().into_iter().flatten() {
        if c["inUse"] != true {
            out.push(Target {
                kind: "build_cache".into(),
                path: c["path"].as_str().unwrap_or_default().into(),
                ..Target::default()
            });
        }
    }
    if report["docker"]["buildCachePrunableBytes"]
        .as_u64()
        .unwrap_or(0)
        > 0
    {
        out.push(Target {
            kind: "docker_build_cache".into(),
            path: "docker".into(),
            ..Target::default()
        });
    }
    Ok(out)
}

pub async fn preview_cleanup(
    deps: &Deps,
    targets: Option<Vec<Target>>,
) -> anyhow::Result<Vec<Value>> {
    let targets = match targets {
        Some(t) => t,
        None => default_targets(deps).await?,
    };
    Ok(bounded(
        targets
            .iter()
            .map(|t| async move { validate(deps, t, false).await.item })
            .collect(),
        DESCRIBE_CONCURRENCY,
    )
    .await)
}

async fn remove(deps: &Deps, removal: Removal, bytes: u64) -> anyhow::Result<u64> {
    deps.ensure_known()?;
    match removal {
        Removal::Docker => prune_docker_build_cache().await,
        Removal::Worktree(w) => {
            let repo = s(&w.repo_root);
            // Reading its git state took a while: look once more.
            let now = deps.fresh();
            now.ensure_known()?;
            if now.in_use(&w.raw.path) {
                anyhow::bail!("in use");
            }
            if !w.missing && uncommitted_count(&w.raw.path).await != 0 {
                anyhow::bail!("it has uncommitted changes");
            }
            if w.missing {
                git::run(&repo, &["worktree", "prune"], git::WRITE).await?;
            } else if w.owner == "frogg" {
                super::archive_disk::delete_worktree(
                    Some(&repo),
                    &s(&w.raw.path),
                    None,
                    &deps.ctx,
                    &[],
                )
                .await?;
            } else {
                // No --force: git re-checks cleanliness and the lock.
                git::run(&repo, &["worktree", "remove", &s(&w.raw.path)], git::WRITE).await?;
            }
            Ok(bytes)
        }
        Removal::Dir { path, require_dir } => {
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() || (require_dir && !meta.is_dir()) {
                anyhow::bail!("not a directory");
            }
            let p = path.clone();
            tokio::task::spawn_blocking(move || {
                // Held while the folder goes, so a build that starts now waits.
                let _locks = if basename(&p) == "target" && meta.is_dir() {
                    Some(
                        super::idle_builds::lock_builds(&p)
                            .ok_or_else(|| std::io::Error::other("a build is running in it"))?,
                    )
                } else {
                    None
                };
                if meta.is_dir() {
                    std::fs::remove_dir_all(&p)
                } else {
                    std::fs::remove_file(&p)
                }
            })
            .await??;
            Ok(bytes)
        }
    }
}

pub async fn run_cleanup(
    deps: &Deps,
    targets: &[Target],
    sink: Option<&Sink>,
) -> (Vec<Value>, Vec<Value>, u64) {
    let mut removed = Vec::new();
    let mut skipped = Vec::new();
    let mut freed = 0u64;
    let total = targets.len();
    let progress = |removed: usize, skipped: usize, freed: u64, current: Option<&Target>| {
        json!({ "completed": removed + skipped, "total": total, "bytesFreed": freed,
                "removedCount": removed, "skippedCount": skipped,
                "current": current.map(|t| json!({ "kind": t.kind, "path": t.path })) })
    };
    for t in targets {
        if let Some(sink) = sink {
            sink.send(progress(removed.len(), skipped.len(), freed, Some(t)))
                .await;
        }
        // The first pass measures, which can take minutes on a large tree; the second decides.
        let mut now = deps.fresh();
        let mut v = validate(&now, t, true).await;
        if v.removal.is_some() && t.kind != "docker_build_cache" {
            now = deps.fresh();
            v = validate(&now, t, true).await;
        }
        let (Some(removal), true) = (v.removal, v.item["safe"] == true) else {
            let reason = v.item["reason"].as_str().unwrap_or("unsafe").to_string();
            skipped.push(json!({ "kind": t.kind, "path": t.path, "reason": reason }));
            continue;
        };
        let bytes = v.item["bytes"].as_u64().unwrap_or(0);
        match remove(&now, removal, bytes).await {
            Ok(b) => {
                removed.push(json!({ "kind": t.kind, "path": t.path, "bytes": b }));
                freed += b;
                forget_size(&resolve(&t.path));
            }
            Err(e) => {
                tracing::warn!(error = %e, path = %t.path, "Storage cleanup target failed");
                skipped.push(json!({ "kind": t.kind, "path": t.path, "reason": "failed" }));
            }
        }
    }
    if let Some(sink) = sink {
        sink.send(progress(removed.len(), skipped.len(), freed, None))
            .await;
    }
    if !removed.is_empty() {
        *last_report().lock().unwrap() = None;
    }
    (removed, skipped, freed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::{sh, temp_dir, temp_repo};

    fn deps(home: &Path, project: &Path) -> Deps {
        let ctx = git::Ctx::for_home(home.to_path_buf());
        Deps {
            home: home.to_path_buf(),
            worktrees_base: ctx.worktrees_root.clone(),
            ctx: Arc::new(ctx),
            projects: vec![Project {
                project_id: "p1".into(),
                root: s(project),
                name: "proj".into(),
                archived: false,
            }],
            workspaces: Vec::new(),
            agents: Vec::new(),
            live_ids: HashSet::new(),
            docker: false,
            account_dirs: Vec::new(),
            busy: Vec::new(),
            working: Vec::new(),
            terminals: Vec::new(),
            unknown: None,
            reload: None,
        }
    }

    fn target(kind: &str, p: &Path) -> Target {
        Target {
            kind: kind.into(),
            path: s(p),
            ..Target::default()
        }
    }

    #[test]
    fn parses_docker_sizes_and_df() {
        assert_eq!(parse_docker_size("1.5GB"), 1_500_000_000);
        assert_eq!(parse_docker_size("512kB"), 512_000);
        assert_eq!(parse_docker_size("0B"), 0);
        let df = parse_docker_system_df(
            "{\"Type\":\"Images\",\"Size\":\"2GB\",\"Reclaimable\":\"1GB (50%)\"}\n\
             {\"Type\":\"Build Cache\",\"Size\":\"300MB\",\"Reclaimable\":\"200MB\"}\n",
        );
        assert_eq!(df["imagesBytes"], 2_000_000_000u64);
        assert_eq!(df["buildCacheBytes"], 300_000_000u64);
        assert_eq!(df["buildCachePrunableBytes"], 200_000_000u64);
        assert_eq!(df["reclaimableBytes"], 1_200_000_000u64);
    }

    #[test]
    fn claims_validates_shapes() {
        assert!(claims(
            &json!({"type": "daemon.storage.get_status.request", "requestId": "r"})
        ));
        assert!(claims(
            &json!({"type": "daemon.storage.preview_cleanup.request", "requestId": "r"})
        ));
        assert!(!claims(
            &json!({"type": "daemon.storage.run_cleanup.request", "requestId": "r", "targets": []})
        ));
        assert!(!claims(
            &json!({"type": "daemon.storage.run_cleanup.request", "requestId": "r",
                                "targets": [{"kind": "rm", "path": "/"}]})
        ));
        assert!(!claims(
            &json!({"type": "daemon.storage.list.request", "requestId": "r"})
        ));
    }

    #[test]
    fn agent_kinds() {
        assert_eq!(
            agent_kind("external", Path::new("/r/.claude/worktrees/agent-ab")),
            "claude_agent"
        );
        assert_eq!(agent_kind("external", Path::new("/h/.codex/wt/x")), "codex");
        assert_eq!(agent_kind("frogg", Path::new("/x")), "frogg");
        assert_eq!(agent_kind("external", Path::new("/x")), "other");
    }

    #[tokio::test]
    async fn scan_streams_progress_and_cleanup_removes_only_safe_targets() {
        let home = temp_dir();
        let repo = temp_repo();
        // A merged, clean external worktree.
        let merged = repo.parent().unwrap().join("wt-merged");
        sh(&repo, &["worktree", "add", "-q", "-b", "done", &s(&merged)]);
        // An unmerged one.
        let open = repo.parent().unwrap().join("wt-open");
        sh(&repo, &["worktree", "add", "-q", "-b", "open", &s(&open)]);
        std::fs::write(open.join("b.txt"), "x").unwrap();
        sh(&open, &["add", "."]);
        sh(
            &open,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "b",
            ],
        );
        // A build cache in the checkout.
        std::fs::write(repo.join("package.json"), "{}").unwrap();
        std::fs::create_dir_all(repo.join("node_modules/x")).unwrap();
        std::fs::write(repo.join("node_modules/x/i.js"), "1").unwrap();
        std::fs::write(repo.join(".gitignore"), "node_modules\ndist\n").unwrap();
        std::fs::create_dir_all(repo.join("dist")).unwrap();
        std::fs::write(repo.join("dist/o.js"), "1").unwrap();

        let d = deps(&home, &repo);
        let (tx, mut rx) = mpsc::channel(1024);
        let sink = Sink::new(tx, "daemon.storage.scan_progress", "scanId", "s1");
        let report = scan(&d, true, Some(&sink)).await.unwrap();
        drop(sink);
        let mut phases = Vec::new();
        while let Some(f) = rx.recv().await {
            assert_eq!(f["message"]["payload"]["scanId"], "s1");
            phases.push(
                f["message"]["payload"]["phase"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
        }
        assert_eq!(phases.first().map(String::as_str), Some("discovering"));
        assert_eq!(phases.last().map(String::as_str), Some("done"));
        assert!(phases.iter().any(|p| p == "git"));
        let wts = report["worktrees"].as_array().unwrap();
        assert_eq!(wts.len(), 2);
        let find = |p: &Path| wts.iter().find(|w| w["path"] == s(p)).unwrap().clone();
        // Created seconds ago with no agent: an external tree is recent, so in use.
        assert_eq!(find(&merged)["merged"], true);
        assert_eq!(find(&open)["cleanBlockedReason"], "in_use");
        assert_eq!(report["buildCaches"].as_array().unwrap().len(), 1);

        // Tracked file, symlink, outside path, unmerged worktree: never removed.
        let outside = temp_dir().join("nope");
        std::fs::create_dir_all(&outside).unwrap();
        let link = repo.join("link");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let targets = vec![
            target("path", &repo.join("a.txt")),
            target("path", &link),
            target("path", &outside),
            target("build_cache", &outside),
            target("worktree", &open),
            target("path", &repo.join("dist")),
            target("build_cache", &repo.join("node_modules")),
        ];
        let (removed, skipped, _) = run_cleanup(&d, &targets, None).await;
        let reasons: Vec<&str> = skipped
            .iter()
            .map(|x| x["reason"].as_str().unwrap())
            .collect();
        assert_eq!(
            reasons,
            [
                "tracked",
                "not_a_cache",
                "not_found",
                "not_a_cache",
                "in_use"
            ]
        );
        assert_eq!(removed.len(), 2);
        assert!(repo.join("a.txt").exists() && outside.exists() && open.exists());
        assert!(!repo.join("dist").exists() && !repo.join("node_modules").exists());

        // A live agent in the checkout blocks cache removal.
        std::fs::create_dir_all(repo.join("node_modules")).unwrap();
        let mut d2 = d.clone();
        d2.agents.push(AgentInfo {
            id: "a1".into(),
            provider: "claude".into(),
            cwd: s(&repo),
            title: None,
            archived: false,
            last_activity_at: None,
            record_path: None,
        });
        d2.live_ids.insert("a1".into());
        let items = preview_cleanup(
            &d2,
            Some(vec![target("build_cache", &repo.join("node_modules"))]),
        )
        .await
        .unwrap();
        assert_eq!(items[0]["reason"], "in_use");

        // list_dir inside the project; refused outside.
        let (_, entries) = list_dir(&d, &s(&repo)).await.unwrap();
        assert!(entries
            .iter()
            .any(|e| e["name"] == "a.txt" && e["ignored"] == false));
        assert!(list_dir(&d, &s(&outside)).await.is_err());
    }

    #[tokio::test]
    async fn a_cleanup_looks_again_before_each_removal() {
        let home = temp_dir();
        let repo = temp_repo();
        std::fs::write(repo.join(".gitignore"), "node_modules\n").unwrap();
        std::fs::write(repo.join("package.json"), "{}").unwrap();
        let cache = repo.join("node_modules");
        std::fs::create_dir_all(&cache).unwrap();
        let wt = home.join("worktrees/abcd1234/done");
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        sh(&repo, &["worktree", "add", "-q", "-b", "done", &s(&wt)]);
        let base = deps(&home, &repo);
        let targets = [target("build_cache", &cache), target("worktree", &wt)];
        // An agent starts in both after the request began.
        let mut d = base.clone();
        let (inner, busy) = (base.clone(), vec![repo.clone(), wt.clone()]);
        d.reload = Some(Arc::new(move || Deps {
            busy: busy.clone(),
            ..inner.clone()
        }));
        let (removed, skipped, _) = run_cleanup(&d, &targets, None).await;
        assert!(removed.is_empty(), "{removed:?}");
        assert!(skipped.iter().all(|s| s["reason"] == "in_use"));
        assert!(cache.exists() && wt.exists());
        // One that starts between the check and the removal of the worktree.
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let (inner, busy) = (base.clone(), wt.clone());
        d.reload = Some(Arc::new(move || {
            let mut now = inner.clone();
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 2 {
                now.busy.push(busy.clone());
            }
            now
        }));
        // `remove` asks once more itself, through the same reader.
        d.reload = d.reload.map(|f| {
            fn keep(d: Deps, f: Arc<dyn Fn() -> Deps + Send + Sync>) -> Deps {
                let g = f.clone();
                Deps {
                    reload: Some(Arc::new(move || keep(g(), g.clone()))),
                    ..d
                }
            }
            let f: Arc<dyn Fn() -> Deps + Send + Sync> = f;
            Arc::new(move || keep(f(), f.clone())) as Arc<dyn Fn() -> Deps + Send + Sync>
        });
        let (removed, skipped, _) = run_cleanup(&d, &targets[1..], None).await;
        assert!(removed.is_empty(), "{removed:?}");
        assert_eq!(skipped[0]["reason"], "failed");
        assert!(wt.exists());
        assert_eq!(run_cleanup(&base, &targets, None).await.0.len(), 2);
        assert!(!cache.exists() && !wt.exists());
    }

    #[tokio::test]
    async fn an_unmerged_worktree_goes_only_when_asked_for_and_leaves_its_branch() {
        let home = temp_dir();
        let repo = temp_repo();
        let d = deps(&home, &repo);
        let add = |name: &str, args: &[&str]| {
            let tree = d.worktrees_base.join("abc").join(name);
            std::fs::create_dir_all(tree.parent().unwrap()).unwrap();
            let path = s(&tree);
            let mut full = vec!["worktree", "add", "-q"];
            full.extend_from_slice(args);
            full.push(&path);
            sh(&repo, &full);
            std::fs::write(tree.join("b.txt"), name).unwrap();
            sh(&tree, &["add", "."]);
            let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
            sh(&tree, &[&who[..], &["commit", "-qm", name]].concat());
            tree
        };
        let kept = add("kept", &["-b", "kept"]);
        let detached = add("detached", &["--detach"]);
        let report = scan(&d, true, None).await.unwrap();
        let of = |p: &Path| {
            let all = report["worktrees"].as_array().unwrap();
            all.iter().find(|w| w["path"] == s(p)).unwrap().clone()
        };
        assert_eq!(of(&kept)["cleanBlockedReason"], "unmerged");
        assert_eq!(of(&kept)["branchKept"], true);
        assert_eq!(of(&detached)["branchKept"], false);

        let ask = |p: &Path, allow_unmerged: bool| Target {
            allow_unmerged,
            ..target("worktree", p)
        };
        let (removed, skipped, _) =
            run_cleanup(&d, &[ask(&kept, false), ask(&detached, true)], None).await;
        assert!(removed.is_empty() && kept.exists() && detached.exists());
        assert!(skipped.iter().all(|x| x["reason"] == "unmerged"));

        std::fs::write(kept.join("new.txt"), "x").unwrap();
        let (_, skipped, _) = run_cleanup(&d, &[ask(&kept, true)], None).await;
        assert_eq!(skipped[0]["reason"], "uncommitted");
        std::fs::remove_file(kept.join("new.txt")).unwrap();

        let (removed, _, _) = run_cleanup(&d, &[ask(&kept, true)], None).await;
        assert_eq!(removed.len(), 1);
        assert!(!kept.exists());
        sh(&repo, &["rev-parse", "--verify", "-q", "refs/heads/kept"]);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn build_folders_of_an_open_tree_go_only_while_nothing_runs_there() {
        let home = temp_dir();
        let repo = temp_repo();
        let modules = repo.join("node_modules");
        std::fs::write(repo.join("package.json"), "{}").unwrap();
        std::fs::create_dir_all(modules.join("x")).unwrap();
        let mut d = deps(&home, &repo);
        d.agents.push(AgentInfo {
            id: "a1".into(),
            provider: "claude".into(),
            cwd: s(&repo),
            title: None,
            archived: false,
            last_activity_at: None,
            record_path: None,
        });
        d.live_ids.insert("a1".into());
        let ask = |allow_open: bool| Target {
            allow_open,
            ..target("build_cache", &modules)
        };
        let report = scan(&d, true, None).await.unwrap();
        assert_eq!(report["buildCaches"][0]["inUse"], true);
        assert_eq!(report["buildCaches"][0]["idle"], true);
        let skipped = |r: (Vec<Value>, Vec<Value>, u64)| r.1[0]["reason"].clone();
        assert_eq!(
            skipped(run_cleanup(&d, &[ask(false)], None).await),
            "in_use"
        );

        let mut at_work = d.clone();
        at_work.working.push(repo.clone());
        assert_eq!(
            skipped(run_cleanup(&at_work, &[ask(true)], None).await),
            "in_use"
        );
        let mut program = std::process::Command::new("sleep")
            .arg("60")
            .current_dir(&repo)
            .spawn()
            .unwrap();
        let blocked = run_cleanup(&d, &[ask(true)], None).await;
        program.kill().unwrap();
        program.wait().unwrap();
        assert_eq!(skipped(blocked), "in_use");
        assert!(modules.exists());

        assert_eq!(run_cleanup(&d, &[ask(true)], None).await.0.len(), 1);
        assert!(!modules.exists());
    }

    #[test]
    fn unusable_agent_records_count_as_in_use_or_unknown() {
        let dir = temp_dir();
        assert_eq!(unreadable_agents(&dir.join("none"), &[]), Ok(Vec::new()));
        let file = dir.join("a.json");
        std::fs::write(&file, r#"{"cwd":"/w/x","labels":3}"#).unwrap();
        let skipped = [file.clone()];
        assert_eq!(
            unreadable_agents(&dir, &skipped),
            Ok(vec![PathBuf::from("/w/x")])
        );
        std::fs::write(&file, r#"{"cwd":"/w/x","archivedAt":"2026-01-01"}"#).unwrap();
        assert_eq!(unreadable_agents(&dir, &skipped), Ok(Vec::new()));
        std::fs::write(&file, "{").unwrap();
        assert!(unreadable_agents(&dir, &skipped).is_err());
    }
}
