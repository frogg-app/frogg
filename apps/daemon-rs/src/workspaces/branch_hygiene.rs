//! Branch & worktree hygiene: `project.branches.get_report`, `project.branches.delete` and
//! `project.branches.update_settings`. Ported from `host/branch-hygiene.ts` and
//! `host/branch-hygiene-classify.ts`.
//!
//! Fast path, as the TS version: one `git for-each-ref --merged=<base>` per base (in parallel),
//! upstream-gone from `%(upstream:track)`, the open-PR lookup (`gh pr list`) alongside the fetch
//! with a null fallback, and a timeout on every subprocess.
//!
//! Not ported yet:
//! - TODO(branch-hygiene): rebase/cherry-pick/squash detection (`isSquashOrRebaseMerged`);
//!   only ancestry counts as merged here.
//! - TODO(branch-hygiene): the periodic sweep, auto-clean and the `project.branches.prompt`
//!   push, and `project.branches.report_progress` (so `branchReportProgress` is not advertised).
//! - TODO(branch-hygiene): worktree retention (`stale`); worktrees are gone/locked/dirty/merged.

use super::git::{self, Opts};
use super::{has_str, opt_is, Outcome};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

const GIT_OPTS: Opts<'static> = Opts {
    timeout: Duration::from_secs(60),
    read_only: true,
    accept: &[0],
};
const GIT_WRITE: Opts<'static> = Opts {
    timeout: Duration::from_secs(60),
    read_only: false,
    accept: &[0],
};
const GH_TIMEOUT: Duration = Duration::from_secs(30);
const BASE_NAMES: [&str; 3] = ["main", "master", "frogg-next"];
const PROTECTED: [&str; 5] = ["main", "master", "frogg-next", "stable", "HEAD"];
const PROTECTED_PREFIXES: [&str; 3] = ["release/", "archive/", "backup/"];
const STALE_DAYS: i64 = 30;
const DAY_MS: i64 = 86_400_000;

pub fn claims(message: &Value) -> bool {
    if !has_str(message, "requestId") || !has_str(message, "cwd") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("project.branches.get_report.request") => {
            opt_is(message, "refresh", Value::is_boolean)
        }
        Some("project.branches.delete.request") => {
            opt_is(message, "confirmRemote", Value::is_boolean)
                && message
                    .get("ids")
                    .and_then(Value::as_array)
                    .is_some_and(|ids| {
                        (1..=2000).contains(&ids.len()) && ids.iter().all(Value::is_string)
                    })
        }
        Some("project.branches.update_settings.request") => {
            message.get("settings").is_some_and(Value::is_object)
        }
        _ => false,
    }
}

pub async fn handle(message: &Value) -> Option<Outcome> {
    let deps = Deps::live();
    Some(handle_with(message, &deps).await)
}

/// What the handlers read beyond git; tests substitute these.
pub struct Deps {
    pub home: PathBuf,
    /// Open-PR head branches, or None when `gh` is unavailable.
    pub prs: Option<Box<dyn Fn(&str) -> Option<HashSet<String>> + Send + Sync>>,
    pub fetch: bool,
    /// Cwds of live workspaces; worktrees under them count as in use.
    pub referenced: Vec<String>,
    pub now_ms: i64,
}

impl Deps {
    fn live() -> Self {
        let referenced = super::registry::global()
            .map(|r| {
                r.workspaces()
                    .into_iter()
                    .filter(|w| w.archived_at.is_none())
                    .map(|w| w.cwd)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            home: git::Ctx::load().home,
            prs: None,
            fetch: true,
            referenced,
            now_ms: now_ms(),
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub async fn handle_with(message: &Value, deps: &Deps) -> Outcome {
    let kind = message["type"].as_str().unwrap_or_default();
    let request_id = message["requestId"].as_str().unwrap_or_default();
    let reply_cwd = message["cwd"].as_str().unwrap_or_default();
    let cwd = git::expand_tilde(reply_cwd);
    let err_text = |e: anyhow::Error| e.to_string().lines().next().unwrap_or_default().to_string();
    match kind {
        "project.branches.get_report.request" => {
            let refresh = message.get("refresh").and_then(Value::as_bool) != Some(false);
            let (report, error, settings) = match report(&cwd, refresh, deps).await {
                Ok(r) => {
                    let s = get_settings(&deps.home, r["repoRoot"].as_str().unwrap_or(""));
                    let mut r = r;
                    r["cwd"] = json!(reply_cwd);
                    (r, Value::Null, s)
                }
                Err(e) => (Value::Null, json!(err_text(e)), defaults()),
            };
            Outcome::reply(
                "project.branches.get_report.response",
                json!({ "requestId": request_id, "cwd": reply_cwd, "error": error,
                        "report": report, "settings": settings }),
            )
        }
        "project.branches.delete.request" => {
            let ids: Vec<String> = message["ids"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let confirm = message.get("confirmRemote").and_then(Value::as_bool) == Some(true);
            let (results, error) = match delete(&cwd, &ids, confirm, deps).await {
                Ok(r) => (r, Value::Null),
                Err(e) => (Vec::new(), json!(err_text(e))),
            };
            Outcome::reply(
                "project.branches.delete.response",
                json!({ "requestId": request_id, "cwd": reply_cwd, "error": error, "results": results }),
            )
        }
        _ => {
            let result = match resolve_repo_root(&cwd).await {
                Ok(root) => update_settings(&deps.home, &root, &message["settings"]),
                Err(e) => Err(e),
            };
            let (settings, error) = match result {
                Ok(s) => (s, Value::Null),
                Err(e) => (defaults(), json!(err_text(e))),
            };
            Outcome::reply(
                "project.branches.update_settings.response",
                json!({ "requestId": request_id, "cwd": reply_cwd, "error": error, "settings": settings }),
            )
        }
    }
}

// --- settings (`<home>/branch-hygiene.json`, shared with the TS daemon) ---

fn defaults() -> Value {
    json!({ "autoCleanLocal": false, "threshold": 10, "intervalMinutes": 360 })
}

fn settings_path(home: &Path) -> PathBuf {
    home.join("branch-hygiene.json")
}

fn load_all(home: &Path) -> Map<String, Value> {
    std::fs::read_to_string(settings_path(home))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("repos")?.as_object().cloned())
        .unwrap_or_default()
}

fn get_settings(home: &Path, repo_root: &str) -> Value {
    let mut s = defaults();
    if let Some(saved) = load_all(home).get(repo_root).and_then(Value::as_object) {
        for (k, v) in saved {
            if s.get(k).is_some() {
                s[k] = v.clone();
            }
        }
    }
    s
}

fn update_settings(home: &Path, repo_root: &str, patch: &Value) -> anyhow::Result<Value> {
    let mut next = get_settings(home, repo_root);
    if let Some(b) = patch.get("autoCleanLocal").and_then(Value::as_bool) {
        next["autoCleanLocal"] = json!(b);
    }
    if let Some(n) = patch
        .get("threshold")
        .and_then(Value::as_f64)
        .filter(|n| *n >= 1.0)
    {
        next["threshold"] = json!(n.floor() as i64);
    }
    if let Some(n) = patch
        .get("intervalMinutes")
        .and_then(Value::as_f64)
        .filter(|n| *n >= 15.0)
    {
        next["intervalMinutes"] = json!(n.floor() as i64);
    }
    let mut all = load_all(home);
    all.insert(repo_root.to_string(), next.clone());
    std::fs::create_dir_all(home)?;
    let text = serde_json::to_string_pretty(&json!({ "repos": all }))?;
    crate::store::atomic::write_file_atomic(&settings_path(home), text.as_bytes())?;
    Ok(next)
}

// --- classification (branch-hygiene-classify.ts) ---

pub fn is_protected(branch: &str, extra: &[String]) -> bool {
    PROTECTED.contains(&branch)
        || extra.iter().any(|e| e == branch)
        || PROTECTED_PREFIXES.iter().any(|p| branch.starts_with(p))
}

fn iso(at_ms: i64) -> Value {
    if at_ms > 0 {
        json!(super::worktrees::iso_millis(at_ms))
    } else {
        Value::Null
    }
}

fn item(
    kind: &str,
    name: &str,
    path: Option<&str>,
    at: i64,
    category: &str,
    reason: &str,
) -> Value {
    let id_key = path.unwrap_or(name);
    json!({
        "id": format!("{kind}:{id_key}"),
        "kind": kind,
        "name": name,
        "path": path,
        "category": category,
        "reason": reason,
        "lastCommitAt": iso(at),
        "cleanable": matches!(category, "merged" | "gone" | "stale"),
    })
}

pub struct BranchFacts<'a> {
    pub kind: &'a str,
    pub branch: &'a str,
    pub remote: Option<&'a str>,
    pub at: i64,
    pub gone: bool,
    pub merged_into: Option<&'a str>,
    pub open_pr: Option<bool>,
    pub checked_out: bool,
    pub live: bool,
    pub protected_names: &'a [String],
}

pub fn classify_branch(f: &BranchFacts, now: i64) -> Value {
    let full = match f.remote {
        Some(r) if f.kind == "remote" => format!("{r}/{}", f.branch),
        _ => f.branch.to_string(),
    };
    let make = |c: &str, r: &str| item(f.kind, &full, None, f.at, c, r);
    if is_protected(f.branch, f.protected_names) {
        return make("protected", "protected");
    }
    if f.checked_out {
        return make("active", "checked out in a worktree");
    }
    if f.live {
        return make("active", "a live agent uses it");
    }
    if f.open_pr == Some(true) {
        return make("active", "open pull request");
    }
    if let Some(base) = f.merged_into {
        return make("merged", &format!("patch in {base}"));
    }
    if f.kind == "local" && f.gone {
        return make("gone", "upstream gone");
    }
    // Without PR data we can't tell what is in review, so nothing is stale.
    if f.open_pr == Some(false) && f.at > 0 && f.at < now - STALE_DAYS * DAY_MS {
        return make("stale", &format!("older than {STALE_DAYS}d, no open PR"));
    }
    make("active", "recent work")
}

#[derive(Debug, Default, Clone)]
pub struct Worktree {
    pub path: String,
    pub branch: Option<String>,
    pub locked: bool,
    pub prunable: bool,
}

/// `git worktree list --porcelain`, with locked/prunable.
pub fn parse_worktrees(out: &str) -> Vec<Worktree> {
    let mut all = Vec::new();
    let mut cur: Option<Worktree> = None;
    for line in out.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            all.extend(cur.take());
            cur = Some(Worktree {
                path: p.to_string(),
                ..Default::default()
            });
        } else if let Some(c) = cur.as_mut() {
            if let Some(b) = line.strip_prefix("branch ") {
                c.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
            } else if line == "locked" || line.starts_with("locked ") {
                c.locked = true;
            } else if line == "prunable" || line.starts_with("prunable ") {
                c.prunable = true;
            }
        }
    }
    all.extend(cur);
    all
}

/// `%(refname:short)\t%(committerdate:unix)\t%(upstream:track)` lines.
pub fn parse_refs(out: &str) -> Vec<(String, i64, bool)> {
    out.lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let name = p.next().filter(|n| !n.is_empty())?.to_string();
            let at = p
                .next()
                .and_then(|t| t.trim().parse::<i64>().ok())
                .unwrap_or(0)
                * 1000;
            Some((name, at, p.next() == Some("[gone]")))
        })
        .collect()
}

fn counts(items: &[Value]) -> Value {
    let mut c: HashMap<&str, u64> = HashMap::new();
    let mut worktrees = 0;
    for i in items {
        *c.entry(i["category"].as_str().unwrap_or("active"))
            .or_default() += 1;
        if i["kind"] == "worktree" && i["cleanable"] == true {
            worktrees += 1;
        }
    }
    let g = |k| c.get(k).copied().unwrap_or(0);
    json!({ "merged": g("merged"), "gone": g("gone"), "stale": g("stale"), "active": g("active"),
            "protected": g("protected"), "worktrees": worktrees })
}

// --- git ---

async fn out(cwd: &str, args: &[&str]) -> anyhow::Result<String> {
    Ok(git::run(cwd, args, GIT_OPTS).await?.stdout)
}

async fn ok(cwd: &str, args: &[&str]) -> bool {
    git::run(cwd, args, GIT_OPTS).await.is_ok()
}

/// Main repository root for any checkout (a linked worktree resolves to its main repo).
pub async fn resolve_repo_root(cwd: &str) -> anyhow::Result<String> {
    let common = out(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let common = PathBuf::from(common.trim());
    Ok(if common.file_name().is_some_and(|n| n == ".git") {
        common
            .parent()
            .unwrap_or(&common)
            .to_string_lossy()
            .into_owned()
    } else {
        common.to_string_lossy().into_owned()
    })
}

async fn gh_open_prs(repo_root: &str) -> Option<HashSet<String>> {
    let mut cmd = tokio::process::Command::new(super::forge::gh_bin());
    cmd.args([
        "pr",
        "list",
        "--state",
        "open",
        "--limit",
        "1000",
        "--json",
        "headRefName",
    ])
    .current_dir(repo_root)
    .stdin(std::process::Stdio::null())
    .kill_on_drop(true);
    let output = tokio::time::timeout(GH_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout).ok()?;
    Some(
        rows.iter()
            .filter_map(|r| r.get("headRefName")?.as_str().map(str::to_owned))
            .collect(),
    )
}

fn inside(path: &str, cwd: &str) -> bool {
    let (p, c) = (Path::new(path), Path::new(cwd));
    c == p || c.starts_with(p)
}

pub async fn report(cwd: &str, refresh: bool, deps: &Deps) -> anyhow::Result<Value> {
    let repo_root = resolve_repo_root(cwd).await?;
    let root = repo_root.as_str();
    let remotes = out(root, &["remote"]).await.unwrap_or_default();
    let remotes: Vec<&str> = remotes
        .lines()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .collect();
    let remote = if remotes.contains(&"origin") {
        Some("origin".to_string())
    } else {
        remotes.first().map(|r| r.to_string())
    };

    // The open-PR lookup (network) runs alongside the fetch.
    let prs_task = async {
        match &deps.prs {
            Some(f) => f(root),
            None => gh_open_prs(root).await,
        }
    };
    let fetch_task = async {
        if let (Some(r), true, true) = (&remote, refresh, deps.fetch) {
            if let Err(e) = git::run(root, &["fetch", "--prune", "--quiet", r], GIT_WRITE).await {
                tracing::debug!(error = %e, repo_root = root, "branch hygiene fetch failed");
            }
        }
    };
    let (prs, ()) = tokio::join!(prs_task, fetch_task);

    let default = match &remote {
        Some(r) => git::run(
            root,
            &[
                "symbolic-ref",
                "--quiet",
                "--short",
                &format!("refs/remotes/{r}/HEAD"),
            ],
            Opts {
                accept: &[0, 1, 128],
                ..GIT_OPTS
            },
        )
        .await
        .ok()
        .filter(|o| o.code == 0)
        .and_then(|o| {
            o.stdout
                .trim()
                .strip_prefix(&format!("{r}/"))
                .map(str::to_owned)
        }),
        None => None,
    };
    let protected_names: Vec<String> = default.iter().cloned().collect();
    let mut names: Vec<String> = default.iter().cloned().collect();
    for n in BASE_NAMES {
        if !names.iter().any(|x| x == n) {
            names.push(n.into());
        }
    }
    let candidates: Vec<String> = names
        .iter()
        .flat_map(|n| match &remote {
            Some(r) => vec![format!("{r}/{n}"), n.clone()],
            None => vec![n.clone()],
        })
        .collect();
    let verified = futures_util::future::join_all(candidates.iter().map(|c| {
        let arg = format!("{c}^{{commit}}");
        async move { ok(root, &["rev-parse", "--verify", "--quiet", &arg]).await }
    }))
    .await;
    let bases: Vec<String> = candidates
        .into_iter()
        .zip(verified)
        .filter_map(|(c, v)| v.then_some(c))
        .collect();

    // One `for-each-ref --merged` per base, in parallel.
    let remote_pattern = remote.as_ref().map(|r| format!("refs/remotes/{r}"));
    let merged_sets = futures_util::future::join_all(bases.iter().map(|b| {
        let merged = format!("--merged={b}");
        let pattern = remote_pattern.clone();
        async move {
            let mut args = vec![
                "for-each-ref",
                "--format=%(refname)",
                merged.as_str(),
                "refs/heads",
            ];
            if let Some(p) = pattern.as_deref() {
                args.push(p);
            }
            out(root, &args)
                .await
                .map(|o| o.lines().map(str::to_owned).collect::<HashSet<_>>())
                .unwrap_or_default()
        }
    }))
    .await;
    let merged_into = |full_ref: &str| -> Option<String> {
        bases
            .iter()
            .zip(&merged_sets)
            .find(|(_, set)| set.contains(full_ref))
            .map(|(b, _)| b.clone())
    };

    let worktrees = parse_worktrees(&out(root, &["worktree", "list", "--porcelain"]).await?);
    let checked_out: HashSet<String> = worktrees.iter().filter_map(|w| w.branch.clone()).collect();
    let in_use = |path: &str| deps.referenced.iter().any(|c| inside(path, c));
    let live: HashSet<String> = worktrees
        .iter()
        .filter(|w| in_use(&w.path))
        .filter_map(|w| w.branch.clone())
        .collect();

    let locals = parse_refs(
        &out(
            root,
            &[
                "for-each-ref",
                "--format=%(refname:short)\t%(committerdate:unix)\t%(upstream:track)",
                "refs/heads",
            ],
        )
        .await?,
    );
    let remote_refs = match &remote {
        Some(r) => parse_refs(
            &out(
                root,
                &[
                    "for-each-ref",
                    "--format=%(refname:short)\t%(committerdate:unix)",
                    &format!("refs/remotes/{r}"),
                ],
            )
            .await?,
        )
        .into_iter()
        .filter(|(n, _, _)| n != r && n.starts_with(&format!("{r}/")))
        .collect(),
        None => Vec::new(),
    };

    let now = deps.now_ms;
    let mut items = Vec::new();
    let mut local_at = HashMap::new();
    for (name, at, gone) in &locals {
        local_at.insert(name.clone(), *at);
        let is_checked_out = checked_out.contains(name);
        let merged = if is_checked_out || is_protected(name, &protected_names) {
            None
        } else {
            merged_into(&format!("refs/heads/{name}"))
        };
        items.push(classify_branch(
            &BranchFacts {
                kind: "local",
                branch: name,
                remote: None,
                at: *at,
                gone: *gone,
                merged_into: merged.as_deref(),
                open_pr: prs.as_ref().map(|p| p.contains(name)),
                checked_out: is_checked_out,
                live: live.contains(name),
                protected_names: &protected_names,
            },
            now,
        ));
    }
    if let Some(r) = &remote {
        for (name, at, _) in &remote_refs {
            let branch = &name[r.len() + 1..];
            let has_pr = prs.as_ref().map(|p| p.contains(branch));
            let merged = if has_pr == Some(true) || is_protected(branch, &protected_names) {
                None
            } else {
                merged_into(&format!("refs/remotes/{name}"))
            };
            items.push(classify_branch(
                &BranchFacts {
                    kind: "remote",
                    branch,
                    remote: Some(r),
                    at: *at,
                    gone: false,
                    merged_into: merged.as_deref(),
                    open_pr: has_pr,
                    checked_out: false,
                    live: live.contains(branch),
                    protected_names: &protected_names,
                },
                now,
            ));
        }
    }

    // Linked worktrees (the first entry is the main checkout).
    let linked: Vec<&Worktree> = worktrees.iter().skip(1).collect();
    let dirty = futures_util::future::join_all(linked.iter().map(|w| async move {
        if w.prunable || !Path::new(&w.path).exists() {
            return false;
        }
        // Unknown state counts as dirty so it is never offered for removal.
        out(&w.path, &["status", "--porcelain"])
            .await
            .map_or(true, |s| !s.trim().is_empty())
    }))
    .await;
    for (w, dirty) in linked.into_iter().zip(dirty) {
        let name = w.branch.clone().unwrap_or_else(|| "(detached)".into());
        let at = w
            .branch
            .as_ref()
            .and_then(|b| local_at.get(b).copied())
            .unwrap_or(0);
        let make = |c: &str, r: &str| item("worktree", &name, Some(&w.path), at, c, r);
        let merged = w.branch.as_ref().is_some_and(|b| {
            !is_protected(b, &protected_names) && merged_into(&format!("refs/heads/{b}")).is_some()
        });
        items.push(if w.prunable || !Path::new(&w.path).exists() {
            make("gone", "directory missing")
        } else if in_use(&w.path) {
            make("active", "an agent or workspace uses it")
        } else if w.locked {
            make("protected", "locked")
        } else if dirty {
            make("active", "uncommitted changes")
        } else if merged {
            make("merged", "merged into the default branch")
        } else {
            make("active", "recent work")
        });
    }

    let cleanable = items.iter().filter(|i| i["cleanable"] == true).count();
    Ok(json!({
        "cwd": cwd,
        "repoRoot": repo_root,
        "generatedAt": super::worktrees::iso_millis(now),
        "remote": remote,
        "bases": bases,
        "ghAvailable": prs.is_some(),
        "counts": counts(&items),
        "items": items,
        "cleanable": cleanable,
    }))
}

/// Deletes the given ids after re-classifying them against a fresh (no-fetch) report; only
/// items still cleanable go. Worktrees first, so a branch they held becomes deletable next time.
pub async fn delete(
    cwd: &str,
    ids: &[String],
    confirm_remote: bool,
    deps: &Deps,
) -> anyhow::Result<Vec<Value>> {
    let rep = report(cwd, false, deps).await?;
    let root = rep["repoRoot"].as_str().unwrap_or_default().to_string();
    let remote = rep["remote"].as_str().map(str::to_owned);
    let by_id: HashMap<&str, &Value> = rep["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| Some((i["id"].as_str()?, i)))
        .collect();
    let mut ordered: Vec<&String> = ids.iter().collect();
    ordered.sort_by_key(|id| !id.starts_with("worktree:"));
    let mut results: HashMap<&str, Value> = HashMap::new();
    for id in ordered {
        let result = async {
            let item = by_id
                .get(id.as_str())
                .ok_or_else(|| anyhow::anyhow!("not found"))?;
            if item["cleanable"] != true {
                anyhow::bail!("not cleanable: {}", item["reason"].as_str().unwrap_or(""));
            }
            let name = item["name"].as_str().unwrap_or_default();
            match item["kind"].as_str() {
                Some("worktree") => {
                    let path = item["path"].as_str().unwrap_or_default();
                    if item["category"] == "gone" {
                        git::run(&root, &["worktree", "prune"], GIT_WRITE).await?;
                    } else {
                        git::run(&root, &["worktree", "remove", path], GIT_WRITE).await?;
                    }
                }
                Some("local") => {
                    git::run(&root, &["branch", "-D", name], GIT_WRITE).await?;
                }
                _ => {
                    if !confirm_remote {
                        anyhow::bail!("remote deletion needs confirmation");
                    }
                    let r = remote
                        .as_deref()
                        .ok_or_else(|| anyhow::anyhow!("no remote"))?;
                    let branch = &name[r.len() + 1..];
                    let spec = format!(":refs/heads/{branch}");
                    git::run(
                        &root,
                        &["push", "--quiet", r, &spec],
                        Opts {
                            timeout: Duration::from_secs(120),
                            ..GIT_WRITE
                        },
                    )
                    .await?;
                }
            }
            Ok(())
        }
        .await;
        let error = result
            .err()
            .map(|e| e.to_string().lines().next().unwrap_or_default().to_string());
        results.insert(
            id,
            json!({ "id": id, "ok": error.is_none(), "error": error }),
        );
    }
    Ok(ids.iter().map(|id| results[id.as_str()].clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    fn deps(home: PathBuf, prs: Option<Vec<&'static str>>) -> Deps {
        Deps {
            home,
            prs: Some(Box::new(move |_| {
                prs.clone()
                    .map(|p| p.into_iter().map(String::from).collect())
            })),
            fetch: false,
            referenced: Vec::new(),
            now_ms: now_ms(),
        }
    }

    fn commit(repo: &Path, file: &str) {
        std::fs::write(repo.join(file), file).unwrap();
        sh(repo, &["add", "."]);
        sh(repo, &["commit", "-qm", file]);
    }

    fn find<'a>(rep: &'a Value, id: &str) -> &'a Value {
        rep["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing: {rep}"))
    }

    /// main; `merged` (ancestor of main); `open` (has a PR); `old` (unmerged, 60 days old);
    /// `gone` (upstream deleted); a linked worktree on merged branch `wt`.
    fn fixture() -> (PathBuf, PathBuf) {
        let repo = temp_repo();
        let origin = repo.parent().unwrap().join("origin.git");
        sh(
            repo.parent().unwrap(),
            &["init", "-q", "--bare", "origin.git"],
        );
        sh(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        sh(&repo, &["branch", "merged"]);
        sh(&repo, &["branch", "wt"]);
        sh(&repo, &["checkout", "-qb", "open"]);
        commit(&repo, "open.txt");
        sh(&repo, &["checkout", "-q", "main"]);
        sh(&repo, &["checkout", "-qb", "old"]);
        std::fs::write(repo.join("old.txt"), "x").unwrap();
        sh(&repo, &["add", "."]);
        let out = std::process::Command::new("git")
            .args(["commit", "-qm", "old"])
            .current_dir(&repo)
            .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
            .output()
            .unwrap();
        assert!(out.status.success());
        sh(&repo, &["checkout", "-q", "main"]);
        sh(&repo, &["checkout", "-qb", "gone"]);
        commit(&repo, "gone.txt");
        sh(&repo, &["push", "-q", "-u", "origin", "gone"]);
        sh(&repo, &["push", "-q", "origin", "main", "merged"]);
        sh(&repo, &["push", "-q", "origin", "--delete", "gone"]);
        sh(&repo, &["fetch", "-q", "--prune", "origin"]);
        sh(&repo, &["checkout", "-q", "main"]);
        let wt = repo.parent().unwrap().join("wt");
        sh(
            &repo,
            &["worktree", "add", "-q", wt.to_str().unwrap(), "wt"],
        );
        (repo, wt)
    }

    #[tokio::test]
    async fn report_classifies_branches_and_worktrees() {
        let (repo, wt) = fixture();
        let home = temp_dir();
        let d = deps(home, Some(vec!["open"]));
        let rep = report(repo.to_str().unwrap(), true, &d).await.unwrap();
        assert_eq!(rep["remote"], "origin");
        assert_eq!(rep["ghAvailable"], true);
        assert!(rep["bases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "origin/main"));
        assert_eq!(find(&rep, "local:main")["category"], "protected");
        assert_eq!(find(&rep, "local:merged")["category"], "merged");
        assert_eq!(find(&rep, "local:open")["category"], "active");
        assert_eq!(find(&rep, "local:old")["category"], "stale");
        assert_eq!(find(&rep, "local:gone")["category"], "gone");
        assert_eq!(
            find(&rep, "local:wt")["reason"],
            "checked out in a worktree"
        );
        assert_eq!(find(&rep, "remote:origin/merged")["category"], "merged");
        let w = find(&rep, &format!("worktree:{}", wt.to_str().unwrap()));
        assert_eq!(w["category"], "merged");
        assert_eq!(w["cleanable"], true);
        assert_eq!(rep["counts"]["worktrees"], 1);

        // No PR data: nothing is stale.
        let rep = report(repo.to_str().unwrap(), false, &deps(temp_dir(), None))
            .await
            .unwrap();
        assert_eq!(rep["ghAvailable"], false);
        assert_eq!(find(&rep, "local:old")["category"], "active");

        // A dirty worktree is kept; a referenced one is in use.
        std::fs::write(wt.join("dirty.txt"), "x").unwrap();
        let rep = report(repo.to_str().unwrap(), false, &d).await.unwrap();
        assert_eq!(
            find(&rep, &format!("worktree:{}", wt.to_str().unwrap()))["reason"],
            "uncommitted changes"
        );
        let mut d2 = deps(temp_dir(), None);
        d2.referenced = vec![wt.to_str().unwrap().into()];
        let rep = report(wt.to_str().unwrap(), false, &d2).await.unwrap();
        assert_eq!(rep["repoRoot"], repo.to_str().unwrap());
        assert_eq!(
            find(&rep, &format!("worktree:{}", wt.to_str().unwrap()))["category"],
            "active"
        );
    }

    #[tokio::test]
    async fn delete_rechecks_and_needs_confirm_for_remote() {
        let (repo, wt) = fixture();
        let d = deps(temp_dir(), Some(vec!["open"]));
        let cwd = repo.to_str().unwrap();
        let wt_id = format!("worktree:{}", wt.to_str().unwrap());
        let ids: Vec<String> = [
            "local:merged",
            "local:open",
            "remote:origin/merged",
            "nope",
            &wt_id,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let res = delete(cwd, &ids, false, &d).await.unwrap();
        assert_eq!(res[0]["ok"], true);
        assert!(res[1]["error"]
            .as_str()
            .unwrap()
            .starts_with("not cleanable"));
        assert_eq!(res[2]["error"], "remote deletion needs confirmation");
        assert_eq!(res[3]["error"], "not found");
        assert_eq!(res[4]["ok"], true, "{res:?}");
        assert!(!wt.exists());
        assert!(!sh_out(&repo, &["branch"]).contains("merged"));
        let res = delete(cwd, &["remote:origin/merged".into()], true, &d)
            .await
            .unwrap();
        assert_eq!(res[0]["ok"], true, "{res:?}");
        assert!(!sh_out(&repo, &["branch", "-r"]).contains("origin/merged"));
    }

    #[tokio::test]
    async fn rpc_round_trip_and_settings() {
        let repo = temp_repo();
        let home = temp_dir();
        let d = deps(home.clone(), None);
        let cwd = repo.to_str().unwrap();
        let msg = json!({"type":"project.branches.update_settings.request","requestId":"u","cwd":cwd,
                         "settings":{"autoCleanLocal":true,"threshold":3.7,"intervalMinutes":5}});
        assert!(claims(&msg));
        let out = handle_with(&msg, &d).await;
        let p = &out.reply["message"]["payload"];
        assert_eq!(p["error"], Value::Null);
        assert_eq!(
            p["settings"],
            json!({"autoCleanLocal":true,"threshold":3,"intervalMinutes":360})
        );

        let msg = json!({"type":"project.branches.get_report.request","requestId":"r","cwd":cwd,"refresh":false});
        assert!(claims(&msg));
        let out = handle_with(&msg, &d).await;
        assert_eq!(
            out.reply["message"]["type"],
            "project.branches.get_report.response"
        );
        let p = &out.reply["message"]["payload"];
        assert_eq!(p["requestId"], "r");
        assert_eq!(p["settings"]["threshold"], 3);
        assert_eq!(p["report"]["remote"], Value::Null);
        assert_eq!(p["report"]["bases"], json!(["main"]));

        let bad = json!({"type":"project.branches.get_report.request","requestId":"r","cwd":"/nonexistent-frogg"});
        let p = handle_with(&bad, &d).await.reply["message"]["payload"].clone();
        assert!(p["error"].is_string());
        assert_eq!(p["report"], Value::Null);

        assert!(!claims(
            &json!({"type":"project.branches.delete.request","requestId":"r","cwd":cwd,"ids":[]})
        ));
    }
}
