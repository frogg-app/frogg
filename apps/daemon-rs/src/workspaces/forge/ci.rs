//! `checkout.ci.list_runs` for GitHub Actions, ported from `services/ci/ci-service.ts`
//! (`listCiRuns`) and `services/ci/github-actions.ts` (`listGitHubActionsRuns`,
//! `loadWorkflowGraph`, `applyNeeds`). Jenkins comes from `jenkins.rs`.
//!
//! Every pane, watch and client asking about the same commits of a repository shares one
//! fetch ([`Repo::shared`]); a finished run's jobs and a commit's workflow files are asked for
//! once ([`Kept`]).

use super::{gh_run, GhError};
use crate::workspaces::git;
use crate::workspaces::Outcome;
use futures_util::stream::{self, StreamExt};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use yaml_rust2::{Yaml, YamlLoader};

const MAX_RUNS: usize = 20;
const HISTORY_LIMIT: usize = 20;
const JOBS_CONCURRENCY: usize = 4;
/// `GITHUB_SHARED_TTL_MS`: requests within this window share one fetch.
const SHARED_FOR: Duration = Duration::from_secs(8);
/// `GITHUB_RATE_LIMIT_COOLDOWN_MS`: how long nothing is asked after GitHub limits us.
const PAUSE: Duration = Duration::from_secs(5 * 60);
/// How long the runs of a commit nobody asks about any more are kept.
const KEEP_COMMIT: Duration = Duration::from_secs(15 * 60);

/// The worktree root (the directory holding `.git`), found without running git.
fn worktree_root_sync(cwd: &Path) -> Option<PathBuf> {
    let mut dir = Some(cwd);
    while let Some(d) = dir {
        if d.join(".git").exists() {
            return Some(d.to_path_buf());
        }
        dir = d.parent();
    }
    None
}

pub fn has_git_dir(cwd: &Path) -> bool {
    worktree_root_sync(cwd).is_some()
}

/// `frogg.json` → `ci`, `{}` when missing, unreadable or invalid (`readCiConfig`).
pub(super) fn ci_config(repo_root: &Path) -> Value {
    let ci = std::fs::read_to_string(repo_root.join("frogg.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("ci").cloned())
        .unwrap_or_else(|| json!({}));
    let valid = ci.is_object()
        && ci.get("githubActions").map_or(true, Value::is_boolean)
        && super::jenkins::Config::from_ci(&ci).is_ok();
    if valid {
        ci
    } else {
        json!({})
    }
}

fn err_message(e: &GhError) -> String {
    e.to_string()
}

async fn api(gh: &str, cwd: &str, path: &str) -> Result<Value, String> {
    let stdout = gh_run(gh, cwd, &["api", path], &[])
        .await
        .map_err(|e| err_message(&e))?;
    serde_json::from_str(&stdout).map_err(|e| e.to_string())
}

/// JS numbers print without a trailing `.0`.
fn num(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

fn map_status(status: Option<&str>, conclusion: Option<&str>) -> &'static str {
    match status {
        Some("completed") => match conclusion {
            Some("success") => "success",
            Some("cancelled") => "cancelled",
            Some("skipped" | "neutral") => "skipped",
            _ => "failure",
        },
        Some("in_progress") => "running",
        _ => "queued",
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn to_job(job: &Value) -> Value {
    let status = map_status(s(job, "status"), s(job, "conclusion"));
    let steps: Vec<Value> = job
        .get("steps")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|st| {
                    json!({
                        "name": s(st, "name").unwrap_or(""),
                        "status": map_status(s(st, "status"), s(st, "conclusion")),
                        "startedAt": s(st, "started_at"),
                        "completedAt": s(st, "completed_at"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let progress = if status == "queued" {
        num(0.0)
    } else if status != "running" {
        num(1.0)
    } else if steps.is_empty() {
        Value::Null
    } else {
        let done = steps
            .iter()
            .filter(|st| !matches!(st["status"].as_str(), Some("queued" | "running")))
            .count();
        num(done as f64 / steps.len() as f64)
    };
    let runner = s(job, "runner_name").filter(|n| !n.is_empty()).map(|name| {
        json!({
            "name": name,
            "hosted": s(job, "runner_group_name") == Some("GitHub Actions"),
            "labels": job.get("labels").cloned().unwrap_or_else(|| json!([])),
        })
    });
    json!({
        "id": format!("githubActions:job:{}", job["id"]),
        "name": s(job, "name").unwrap_or(""),
        "status": status,
        "progress": progress,
        "startedAt": s(job, "started_at"),
        "completedAt": s(job, "completed_at"),
        "url": s(job, "html_url"),
        "runner": runner,
        "steps": steps,
        "createdAt": s(job, "created_at"),
    })
}

fn summarize_progress(status: &str, jobs: &[Value]) -> Value {
    if status != "running" && status != "queued" {
        return num(1.0);
    }
    let known: Vec<f64> = jobs.iter().filter_map(|j| j["progress"].as_f64()).collect();
    if known.is_empty() {
        return if status == "queued" {
            num(0.0)
        } else {
            Value::Null
        };
    }
    num(known.iter().sum::<f64>() / jobs.len() as f64)
}

fn seconds_between(a: Option<&str>, b: Option<&str>) -> Value {
    let (Some(a), Some(b)) = (a, b) else {
        return Value::Null;
    };
    let (Some(ta), Some(tb)) = (super::parse_iso_ms(a), super::parse_iso_ms(b)) else {
        return Value::Null;
    };
    let d = (tb - ta) as f64 / 1000.0;
    if d >= 0.0 {
        num(d)
    } else {
        Value::Null
    }
}

fn run_key(run: &Value) -> String {
    format!(
        "{}:{}",
        run["workflow_id"],
        s(run, "head_branch").unwrap_or("")
    )
}

fn valid_runs(v: &Value) -> Result<Vec<Value>, String> {
    let runs = v
        .get("workflow_runs")
        .and_then(Value::as_array)
        .ok_or_else(|| "workflow_runs: Required".to_string())?;
    for r in runs {
        if !(r.get("id").is_some_and(Value::is_number)
            && r.get("workflow_id").is_some_and(Value::is_number)
            && r.get("run_number").is_some_and(Value::is_number))
        {
            return Err("workflow_runs: invalid run".into());
        }
    }
    Ok(runs.clone())
}

fn is_rate_limit(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("rate limit")
        || error.contains("too many requests")
        || error
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| word == "429")
}

/// The last fetch of one commit's runs, or of the whole project's.
#[derive(Default)]
struct Fetched {
    done: Option<(Instant, Result<Vec<Value>, String>)>,
    /// The newest runs that could be read.
    runs: Option<Vec<Value>>,
}

type Slot = Arc<tokio::sync::Mutex<Fetched>>;

/// What is known of one repository's runs (`GitHubRunsEntry`), for all of its worktrees.
#[derive(Default)]
struct Repo {
    /// By head commit; None lists the project.
    commits: Mutex<HashMap<Option<String>, (Instant, Slot)>>,
    /// Until when GitHub is left alone, and what to say meanwhile.
    paused: Mutex<Option<(Instant, String)>>,
}

impl Repo {
    fn slot(&self, head_sha: Option<&str>) -> Slot {
        let now = Instant::now();
        let mut commits = self.commits.lock().unwrap();
        commits.retain(|_, (used, _)| now.duration_since(*used) < KEEP_COMMIT);
        let (used, slot) = commits
            .entry(head_sha.map(str::to_owned))
            .or_insert_with(|| (now, Slot::default()));
        *used = now;
        slot.clone()
    }

    fn pause_message(&self) -> Option<String> {
        let paused = self.paused.lock().unwrap();
        let (until, message) = paused.as_ref()?;
        (Instant::now() < *until).then(|| message.clone())
    }

    /// `loadGitHubRunsShared`: a recent or running fetch's answer, else `load`'s. After a rate
    /// limit the last runs stand in for five minutes. That there are none is not taken from an
    /// answer older than `changed`.
    async fn shared<F: Future<Output = Result<Vec<Value>, String>>>(
        &self,
        head_sha: Option<&str>,
        changed: Option<Instant>,
        load: impl FnOnce() -> F,
    ) -> Result<Vec<Value>, String> {
        let asked = Instant::now();
        let slot = self.slot(head_sha);
        let mut last = slot.lock().await;
        if let Some((at, result)) = &last.done {
            // Fetched while this request waited, or shortly before.
            let recent = at.elapsed() < SHARED_FOR
                && match result {
                    Ok(runs) => !runs.is_empty() || changed.is_none_or(|changed| *at >= changed),
                    Err(_) => false,
                };
            if *at >= asked || recent {
                return result.clone();
            }
        }
        if let Some(message) = self.pause_message() {
            return last.runs.clone().ok_or(message);
        }
        let result = load().await;
        match &result {
            Ok(runs) => last.runs = Some(runs.clone()),
            Err(error) if is_rate_limit(error) => {
                let message = format!(
                    "GitHub rate limit reached; pausing CI refresh for 5 minutes ({error})"
                );
                *self.paused.lock().unwrap() = Some((Instant::now() + PAUSE, message));
            }
            Err(_) => {}
        }
        last.done = Some((Instant::now(), result.clone()));
        result
    }
}

/// Answers that never change, the oldest dropped past `limit`.
struct Kept<V> {
    entries: Mutex<(HashMap<String, V>, std::collections::VecDeque<String>)>,
    limit: usize,
}

impl<V: Clone> Kept<V> {
    fn new(limit: usize) -> Self {
        Self {
            entries: Mutex::default(),
            limit,
        }
    }
    fn get(&self, key: &str) -> Option<V> {
        self.entries.lock().unwrap().0.get(key).cloned()
    }
    fn insert(&self, key: String, value: V) {
        let mut entries = self.entries.lock().unwrap();
        if entries.0.insert(key.clone(), value).is_none() {
            entries.1.push_back(key);
        }
        while entries.1.len() > self.limit {
            if let Some(oldest) = entries.1.pop_front() {
                entries.0.remove(&oldest);
            }
        }
    }
}

/// `completedJobsCache`: a finished run's jobs, by repository, run and when it last changed.
fn finished_jobs() -> &'static Kept<Vec<Value>> {
    static JOBS: OnceLock<Kept<Vec<Value>>> = OnceLock::new();
    JOBS.get_or_init(|| Kept::new(500))
}

/// `workflowYamlCache`: a workflow file's jobs at a commit; None when it has none.
fn workflow_files() -> &'static Kept<Option<JobsMap>> {
    static FILES: OnceLock<Kept<Option<JobsMap>>> = OnceLock::new();
    FILES.get_or_init(|| Kept::new(200))
}

/// The repository of `cwd`, whichever worktree that is.
fn repo_key(cwd: &str) -> String {
    let dir = crate::workspaces::git_guard::common_dir(cwd.as_ref());
    dir.unwrap_or_else(|| cwd.into())
        .to_string_lossy()
        .into_owned()
}

/// A repository's runs, or those of one commit, through what its other askers know.
/// `changed`: when something happened that may have started runs.
pub(super) async fn list_actions_runs(
    gh: &str,
    cwd: &str,
    head_sha: Option<&str>,
    changed: Option<Instant>,
) -> Result<Vec<Value>, String> {
    static REPOS: OnceLock<Mutex<HashMap<String, Arc<Repo>>>> = OnceLock::new();
    let repo = {
        let mut repos = REPOS.get_or_init(Mutex::default).lock().unwrap();
        repos.entry(repo_key(cwd)).or_default().clone()
    };
    repo.shared(head_sha, changed, || fetch_actions_runs(gh, cwd, head_sha))
        .await
}

/// `listGitHubActionsRuns` (unfiltered: the whole project).
async fn fetch_actions_runs(
    gh: &str,
    cwd: &str,
    head_sha: Option<&str>,
) -> Result<Vec<Value>, String> {
    let repo = &repo_key(cwd);
    let path = match head_sha {
        Some(sha) => format!("repos/{{owner}}/{{repo}}/actions/runs?per_page=100&head_sha={sha}"),
        None => "repos/{owner}/{repo}/actions/runs?per_page=100".to_string(),
    };
    let all = valid_runs(&api(gh, cwd, &path).await?)?;
    let mut seen = std::collections::HashSet::new();
    let latest: Vec<Value> = all
        .iter()
        .filter(|r| seen.insert(run_key(r)))
        .take(MAX_RUNS)
        .cloned()
        .collect();
    let mut history: std::collections::HashMap<String, Vec<Value>> = Default::default();
    for r in &all {
        let status = map_status(s(r, "status"), s(r, "conclusion"));
        if status == "running" || status == "queued" {
            continue;
        }
        let list = history.entry(run_key(r)).or_default();
        if list.len() >= HISTORY_LIMIT {
            continue;
        }
        list.push(json!({
            "number": r["run_number"],
            "status": status,
            "durationSec": seconds_between(s(r, "run_started_at"), s(r, "updated_at")),
        }));
    }
    let results: Vec<Result<Value, String>> = stream::iter(latest.into_iter().map(|run| {
        let history = history.get(&run_key(&run)).cloned().unwrap_or_default();
        async move {
            let status = map_status(s(&run, "status"), s(&run, "conclusion"));
            let finished = status != "running" && status != "queued";
            let kept_as = format!("{repo} {} {}", run["id"], run["updated_at"]);
            let kept = finished.then(|| finished_jobs().get(&kept_as)).flatten();
            let mut jobs = match kept {
                Some(jobs) => jobs,
                None => {
                    let jobs = fetch_jobs(gh, cwd, &run["id"]).await?;
                    if finished {
                        finished_jobs().insert(kept_as, jobs.clone());
                    }
                    jobs
                }
            };
            if let Some(graph) =
                load_workflow_graph(gh, cwd, repo, s(&run, "path"), s(&run, "head_sha")).await
            {
                jobs = apply_needs(jobs, &graph);
            }
            let history: Vec<Value> = history
                .into_iter()
                .filter(|h| h["number"] != run["run_number"])
                .collect();
            Ok(json!({
                "id": format!("githubActions:run:{}", run["id"]),
                "provider": "githubActions",
                "pipeline": s(&run, "name").unwrap_or("Workflow"),
                "branch": s(&run, "head_branch"),
                "headSha": s(&run, "head_sha"),
                "number": run["run_number"],
                "trigger": s(&run, "event"),
                "status": status,
                "progress": summarize_progress(status, &jobs),
                "startedAt": s(&run, "run_started_at"),
                "completedAt": if finished { json!(s(&run, "updated_at")) } else { Value::Null },
                "url": s(&run, "html_url"),
                "jobs": jobs,
                "history": history,
            }))
        }
    }))
    .buffered(JOBS_CONCURRENCY)
    .collect()
    .await;
    results.into_iter().collect()
}

/// The jobs of a run's latest attempt.
async fn fetch_jobs(gh: &str, cwd: &str, run: &Value) -> Result<Vec<Value>, String> {
    let path =
        format!("repos/{{owner}}/{{repo}}/actions/runs/{run}/jobs?per_page=100&filter=latest");
    let reply = api(gh, cwd, &path).await?;
    let jobs = reply
        .get("jobs")
        .and_then(Value::as_array)
        .ok_or("jobs: Required")?;
    if !jobs.iter().all(|j| {
        j.get("id").is_some_and(Value::is_number) && j.get("name").is_some_and(Value::is_string)
    }) {
        return Err("jobs: invalid job".to_string());
    }
    Ok(jobs.iter().map(to_job).collect())
}

// ---------------------------------------------------------------------------
// Workflow graph

pub struct Node {
    /// Literal pieces of the display-name template; `${{ … }}` sits between them.
    pieces: Vec<String>,
    pub needs: Vec<usize>,
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0;
    for c in input.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The jobs of a workflow file at a commit, asked for once.
async fn workflow_jobs(
    gh: &str,
    cwd: &str,
    repo: &str,
    path: &str,
    git_ref: &str,
) -> Option<JobsMap> {
    let key = format!("{repo} {path}@{git_ref}");
    if let Some(known) = workflow_files().get(&key) {
        return known;
    }
    let jobs = match fetch_workflow_yaml(gh, cwd, path, git_ref).await {
        Ok(doc) => jobs_of(doc),
        Err(error) if error.contains("HTTP 404") => None,
        // It may be readable next time.
        Err(_) => return None,
    };
    workflow_files().insert(key, jobs.clone());
    jobs
}

async fn fetch_workflow_yaml(
    gh: &str,
    cwd: &str,
    path: &str,
    git_ref: &str,
) -> Result<Option<Yaml>, String> {
    let encoded = path
        .split('/')
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/");
    let res = api(
        gh,
        cwd,
        &format!(
            "repos/{{owner}}/{{repo}}/contents/{encoded}?ref={}",
            encode_uri_component(git_ref)
        ),
    )
    .await?;
    if res.get("encoding").and_then(Value::as_str) != Some("base64") {
        return Ok(None);
    }
    let text = res
        .get("content")
        .and_then(Value::as_str)
        .and_then(base64_decode)
        .and_then(|bytes| String::from_utf8(bytes).ok());
    let docs = text.and_then(|text| YamlLoader::load_from_str(&text).ok());
    Ok(docs.and_then(|docs| docs.into_iter().next()))
}

type JobsMap = Vec<(String, Yaml)>;

fn jobs_of(doc: Option<Yaml>) -> Option<JobsMap> {
    let doc = doc?;
    match &doc["jobs"] {
        Yaml::Hash(h) => Some(
            h.iter()
                .filter_map(|(k, v)| {
                    let key = match k {
                        Yaml::String(s) => s.clone(),
                        Yaml::Integer(i) => i.to_string(),
                        Yaml::Real(r) => r.clone(),
                        Yaml::Boolean(b) => b.to_string(),
                        _ => return None,
                    };
                    Some((key, v.clone()))
                })
                .collect(),
        ),
        _ => None,
    }
}

fn yaml_str<'a>(job: &'a Yaml, key: &str) -> Option<&'a str> {
    job[key].as_str()
}

fn needs_of(job: &Yaml) -> Vec<String> {
    match &job["needs"] {
        Yaml::String(s) => vec![s.clone()],
        Yaml::Array(a) => a
            .iter()
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect(),
        _ => vec![],
    }
}

/// Splits a template on `${{ … }}` (`/\$\{\{[^}]*\}\}/`).
fn name_pattern(template: &str) -> Node {
    let mut pieces = Vec::new();
    let mut rest = template;
    let mut current = String::new();
    loop {
        match rest.find("${{") {
            Some(at) => {
                let after = &rest[at + 3..];
                let close = after.find('}');
                match close {
                    Some(c) if after[c..].starts_with("}}") => {
                        current.push_str(&rest[..at]);
                        pieces.push(std::mem::take(&mut current));
                        rest = &after[c + 2..];
                    }
                    _ => {
                        current.push_str(&rest[..at + 3]);
                        rest = after;
                    }
                }
            }
            None => {
                current.push_str(rest);
                pieces.push(current);
                break;
            }
        }
    }
    Node {
        pieces,
        needs: vec![],
    }
}

/// Full match of literal pieces with `.*` between them.
fn glob_match(pieces: &[String], text: &str) -> bool {
    match pieces {
        [] => text.is_empty(),
        [only] => text == only,
        [first, rest @ ..] => {
            let Some(mut tail) = text.strip_prefix(first.as_str()) else {
                return false;
            };
            let (middle, last) = rest.split_at(rest.len() - 1);
            for piece in middle {
                match tail.find(piece.as_str()) {
                    Some(at) => tail = &tail[at + piece.len()..],
                    None => return false,
                }
            }
            tail.len() >= last[0].len() && tail.ends_with(last[0].as_str())
        }
    }
}

impl Node {
    /// `^<pieces joined by .*>(?: \(.*\))?$`
    pub fn matches(&self, name: &str) -> bool {
        if glob_match(&self.pieces, name) {
            return true;
        }
        if !name.ends_with(')') {
            return false;
        }
        name.match_indices(" (")
            .any(|(i, _)| glob_match(&self.pieces, &name[..i]))
    }
}

async fn load_workflow_graph(
    gh: &str,
    cwd: &str,
    repo: &str,
    path: Option<&str>,
    git_ref: Option<&str>,
) -> Option<Vec<Node>> {
    let (path, git_ref) = (
        path.filter(|p| !p.is_empty())?,
        git_ref.filter(|r| !r.is_empty())?,
    );
    let jobs = workflow_jobs(gh, cwd, repo, path, git_ref).await?;
    let mut callees: Vec<(String, Option<JobsMap>)> = Vec::new();
    for (_, job) in &jobs {
        if let Some(uses) = yaml_str(job, "uses").filter(|u| u.starts_with("./")) {
            if !callees.iter().any(|(k, _)| k == uses) {
                let file = uses[2..].split('@').next().unwrap_or("");
                callees.push((
                    uses.to_string(),
                    workflow_jobs(gh, cwd, repo, file, git_ref).await,
                ));
            }
        }
    }
    Some(build_workflow_graph(&jobs, &callees))
}

/// `buildWorkflowGraph`.
pub fn build_workflow_graph(jobs: &JobsMap, callees: &[(String, Option<JobsMap>)]) -> Vec<Node> {
    struct Pending {
        index: usize,
        outer: Vec<String>,
        inner: Vec<(usize, String)>,
    }
    let mut nodes: Vec<Node> = Vec::new();
    let mut by_key: std::collections::HashMap<String, Vec<usize>> = Default::default();
    let mut inner_maps: Vec<std::collections::HashMap<String, Vec<usize>>> = Vec::new();
    let mut pending: Vec<Pending> = Vec::new();
    for (key, job) in jobs {
        let display = yaml_str(job, "name").unwrap_or(key);
        let callee = yaml_str(job, "uses")
            .and_then(|u| callees.iter().find(|(k, _)| k == u))
            .and_then(|(_, c)| c.as_ref());
        if let Some(callee) = callee {
            let map_index = inner_maps.len();
            inner_maps.push(Default::default());
            let mut created = Vec::new();
            for (ik, ij) in callee {
                let idisplay = yaml_str(ij, "name").unwrap_or(ik);
                nodes.push(name_pattern(&format!("{display} / {idisplay}")));
                let index = nodes.len() - 1;
                inner_maps[map_index].insert(ik.clone(), vec![index]);
                created.push(index);
                let inner_needs = needs_of(ij);
                pending.push(Pending {
                    index,
                    outer: if inner_needs.is_empty() {
                        needs_of(job)
                    } else {
                        vec![]
                    },
                    inner: inner_needs.into_iter().map(|k| (map_index, k)).collect(),
                });
            }
            by_key.insert(key.clone(), created);
        } else {
            nodes.push(name_pattern(display));
            let index = nodes.len() - 1;
            by_key.insert(key.clone(), vec![index]);
            pending.push(Pending {
                index,
                outer: needs_of(job),
                inner: vec![],
            });
        }
    }
    for p in pending {
        let mut deps: Vec<usize> = Vec::new();
        let mut add = |i: usize| {
            if !deps.contains(&i) {
                deps.push(i);
            }
        };
        for k in &p.outer {
            for &i in by_key.get(k).map(Vec::as_slice).unwrap_or(&[]) {
                add(i);
            }
        }
        for (m, k) in &p.inner {
            for &i in inner_maps[*m].get(k).map(Vec::as_slice).unwrap_or(&[]) {
                add(i);
            }
        }
        deps.retain(|&i| i != p.index);
        nodes[p.index].needs = deps;
    }
    nodes
}

/// `applyNeeds`.
pub fn apply_needs(jobs: Vec<Value>, graph: &[Node]) -> Vec<Value> {
    let node_of: Vec<Option<usize>> = jobs
        .iter()
        .map(|j| {
            graph
                .iter()
                .position(|n| n.matches(j["name"].as_str().unwrap_or("")))
        })
        .collect();
    let mut jobs_of_node: std::collections::HashMap<usize, Vec<Value>> = Default::default();
    for (i, n) in node_of.iter().enumerate() {
        if let Some(n) = n {
            jobs_of_node
                .entry(*n)
                .or_default()
                .push(jobs[i]["id"].clone());
        }
    }
    jobs.into_iter()
        .zip(node_of)
        .map(|(mut job, n)| {
            if let Some(n) = n {
                let needs: Vec<Value> = graph[n]
                    .needs
                    .iter()
                    .flat_map(|d| jobs_of_node.get(d).cloned().unwrap_or_default())
                    .collect();
                job["needs"] = Value::Array(needs);
            }
            job
        })
        .collect()
}

// ---------------------------------------------------------------------------
// RPC

/// `listCiRuns`: GitHub Actions when `gh` is given (a github.com checkout),
/// Jenkins when frogg.json configures it and HEAD is on a branch; both at once.
pub async fn list_runs(gh: Option<&str>, cwd: &str, reply_cwd: &str, request_id: &str) -> Outcome {
    let branch = git::current_branch(cwd).await;
    let root = git::worktree_root(cwd).await;
    let ci = root
        .as_deref()
        .map(|r| ci_config(Path::new(r)))
        .unwrap_or_else(|| json!({}));
    let mut providers = Vec::new();
    let github = gh.filter(|_| ci.get("githubActions") != Some(&json!(false)));
    if github.is_some() {
        providers.push("githubActions");
    }
    let jenkins = super::jenkins::Config::from_ci(&ci)
        .ok()
        .flatten()
        .zip(branch.clone());
    if jenkins.is_some() {
        providers.push("jenkins");
    }
    let github_task = async {
        match github {
            Some(gh) => Some(list_actions_runs(gh, cwd, None, None).await),
            None => None,
        }
    };
    let jenkins_task = async {
        match &jenkins {
            Some((config, branch)) => {
                let creds = super::jenkins::read_credentials(|k| std::env::var(k).ok());
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as f64)
                    .unwrap_or(0.0);
                Some(super::jenkins::list_runs(config, branch, creds.as_ref(), now).await)
            }
            None => None,
        }
    };
    let (gh_result, jenkins_result) = tokio::join!(github_task, jenkins_task);
    let mut runs = Vec::new();
    let mut provider_errors = Vec::new();
    for (provider, result) in [("githubActions", gh_result), ("jenkins", jenkins_result)] {
        match result {
            Some(Ok(r)) => runs.extend(r),
            Some(Err(message)) => {
                provider_errors.push(json!({ "provider": provider, "message": message }))
            }
            None => {}
        }
    }
    let mut payload = Map::new();
    payload.insert("cwd".into(), json!(reply_cwd));
    payload.insert("branch".into(), json!(branch));
    payload.insert("runs".into(), Value::Array(runs));
    payload.insert("providers".into(), json!(providers));
    payload.insert("providerErrors".into(), Value::Array(provider_errors));
    payload.insert("error".into(), Value::Null);
    payload.insert("requestId".into(), json!(request_id));
    Outcome::reply("checkout.ci.list_runs.response", Value::Object(payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jobs(yaml: &str) -> JobsMap {
        jobs_of(YamlLoader::load_from_str(yaml).unwrap().into_iter().next()).unwrap()
    }

    #[test]
    fn graph_expands_reusable_workflows_and_matches_names() {
        let outer = jobs("jobs:\n  lint: {}\n  build:\n    name: Build ${{ matrix.os }}\n    needs: lint\n  release:\n    uses: ./.github/workflows/rel.yml\n    needs: [build]\n");
        let callee = jobs("jobs:\n  pack: {name: Pack}\n  publish:\n    needs: pack\n");
        let graph = build_workflow_graph(
            &outer,
            &[("./.github/workflows/rel.yml".into(), Some(callee))],
        );
        assert_eq!(graph.len(), 4);
        assert!(graph[1].matches("Build linux"));
        assert!(graph[1].matches("Build linux (x64, 1)"));
        assert!(!graph[1].matches("Rebuild linux"));
        assert!(graph[2].matches("release / Pack"));
        assert_eq!(graph[1].needs, vec![0]);
        assert_eq!(graph[2].needs, vec![1]);
        assert_eq!(graph[3].needs, vec![2]);
        let applied = apply_needs(
            vec![
                json!({ "id": "a", "name": "lint" }),
                json!({ "id": "b", "name": "Build mac" }),
                json!({ "id": "c", "name": "other" }),
            ],
            &graph,
        );
        assert_eq!(applied[1]["needs"], json!(["a"]));
        assert_eq!(applied[0]["needs"], json!([]));
        assert!(applied[2].get("needs").is_none());
    }

    #[test]
    fn decodes_base64_and_encodes_paths() {
        assert_eq!(base64_decode("aGVs\nbG8=").unwrap(), b"hello");
        assert_eq!(encode_uri_component("a b/c"), "a%20b%2Fc");
        assert_eq!(num(1.0), json!(1));
        assert_eq!(num(0.5), json!(0.5));
    }

    #[tokio::test]
    async fn askers_share_a_fetch_and_a_rate_limit_pauses_them() {
        let repo = Arc::new(Repo::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ask = |sha: Option<&'static str>, answer: Result<i64, &'static str>| {
            let (repo, calls) = (repo.clone(), calls.clone());
            async move {
                let load = || async move {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    answer.map(|n| vec![json!(n)]).map_err(str::to_owned)
                };
                repo.shared(sha, None, load).await
            }
        };
        let count = || calls.load(std::sync::atomic::Ordering::SeqCst);
        // At once, and a failure is everyone's too.
        let (a, b) = tokio::join!(ask(None, Err("offline")), ask(None, Ok(1)));
        assert_eq!((a, b), (Err("offline".into()), Err("offline".into())));
        assert_eq!(count(), 1);
        // A failure is not kept, an answer is.
        assert_eq!(ask(None, Ok(1)).await, Ok(vec![json!(1)]));
        assert_eq!(ask(None, Ok(2)).await, Ok(vec![json!(1)]));
        assert_eq!(count(), 2);
        // Another commit is asked for itself; its rate limit pauses the repository.
        let limited = "gh: API rate limit exceeded (HTTP 403)";
        assert_eq!(ask(Some("s"), Err(limited)).await, Err(limited.into()));
        let paused = ask(Some("s"), Ok(3)).await.unwrap_err();
        assert!(paused.contains("pausing CI refresh for 5 minutes"));
        let slot = repo.slot(None);
        slot.lock().await.done = None;
        assert_eq!(ask(None, Ok(4)).await, Ok(vec![json!(1)]), "the last runs");
        assert_eq!(count(), 3);
        *repo.paused.lock().unwrap() = Some((Instant::now(), String::new()));
        assert_eq!(ask(None, Ok(4)).await, Ok(vec![json!(4)]));
        assert!(is_rate_limit("HTTP 429: slow down") && !is_rate_limit("run 14290 failed"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn finished_jobs_and_workflow_files_are_asked_for_once() {
        use std::os::unix::fs::PermissionsExt;
        let repo = crate::workspaces::testutil::temp_repo();
        let log = repo.join("calls.log");
        let gh = repo.join("gh");
        let run = |id: u32, status: &str| {
            json!({ "id": id, "name": "CI", "workflow_id": id, "head_branch": "main",
                "head_sha": "abc", "run_number": 1, "event": "push", "status": status,
                "conclusion": "success", "path": ".github/workflows/ci.yml",
                "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:01:00Z",
                "run_started_at": "2026-01-01T00:00:00Z", "html_url": "https://x" })
        };
        let runs = json!({ "workflow_runs": [run(1, "completed"), run(2, "in_progress")] });
        let jobs = json!({ "jobs": [{ "id": 5, "name": "lint", "status": "completed" }] });
        let script = format!(
            "#!/bin/sh\necho \"$2\" >> '{}'\ncase \"$2\" in\n*/jobs*) echo '{jobs}';;\n\
             */contents/*) echo '{{\"encoding\":\"base64\",\"content\":\"am9iczoKICBsaW50OiB7fQo=\"}}';;\n\
             *) echo '{runs}';;\nesac\n",
            log.display()
        );
        std::fs::write(&gh, script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (gh, cwd) = (gh.to_str().unwrap(), repo.to_str().unwrap());
        for _ in 0..2 {
            let listed = fetch_actions_runs(gh, cwd, None).await.unwrap();
            assert_eq!(listed.len(), 2);
            assert_eq!(listed[0]["jobs"][0]["needs"], json!([]));
        }
        let log = std::fs::read_to_string(log).unwrap();
        let count = |part: &str| log.lines().filter(|l| l.contains(part)).count();
        assert_eq!((count("runs/1/jobs"), count("runs/2/jobs")), (1, 2));
        assert!((1..=2).contains(&count("contents")), "{log}");
        std::fs::remove_dir_all(repo).ok();
    }

    fn request(kind: &str, cwd: &Path, extra: Value) -> Value {
        let mut m = json!({ "type": kind, "cwd": cwd.to_str().unwrap(), "requestId": "r1" });
        m.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        m
    }

    #[tokio::test]
    async fn non_github_checkouts_list_jenkins_only_and_refuse_job_logs() {
        use crate::workspaces::testutil::{payload, sh, temp_dir, temp_repo};
        let (base, _) = crate::workspaces::https::mock::serve(|path| {
            if path.starts_with("/job/app/job/main/api/json") {
                (200, r#"{"displayName":"app","lastBuild":{"number":2,"url":"{BASE}/b/2/","building":false,"result":"SUCCESS","timestamp":0,"duration":1000}}"#.into())
            } else {
                (404, String::new())
            }
        })
        .await;
        let repo = temp_repo();
        sh(
            &repo,
            &["remote", "add", "origin", "https://gitlab.com/acme/app.git"],
        );
        std::fs::write(
            repo.join("frogg.json"),
            format!(r#"{{"ci":{{"jenkins":{{"url":"{base}","job":"app"}}}}}}"#),
        )
        .unwrap();
        let ctx = git::Ctx::for_home(temp_dir());
        let msg = request("checkout.ci.list_runs.request", &repo, json!({}));
        assert!(super::super::claims(&msg));
        // `gh` must not be consulted for a non-GitHub forge.
        let out = super::super::handle(&msg, &ctx, "/nonexistent/gh")
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(p["branch"], "main");
        assert_eq!(p["providers"], json!(["jenkins"]));
        assert_eq!(p["providerErrors"], json!([]));
        assert_eq!(p["runs"][0]["status"], "success");
        assert_eq!(p["runs"][0]["provider"], "jenkins");

        let msg = request(
            "checkout.ci.get_job_log_tail.request",
            &repo,
            json!({ "jobId": "githubActions:job:5" }),
        );
        let out = super::super::handle(&msg, &ctx, "/nonexistent/gh")
            .await
            .unwrap();
        assert_eq!(
            payload(&out)["error"]["message"],
            "This checkout has no GitHub remote to read job logs from"
        );
        let msg = request(
            "checkout.ci.download_job_log.request",
            &repo,
            json!({ "jobId": "jenkins:build:x" }),
        );
        let out = super::super::handle(&msg, &ctx, "/nonexistent/gh")
            .await
            .unwrap();
        assert_eq!(payload(&out)["file"], Value::Null);
        assert_eq!(
            payload(&out)["error"]["message"],
            "Logs can only be attached for GitHub Actions jobs"
        );
    }

    #[tokio::test]
    async fn remote_less_checkouts_answer_no_remote() {
        use crate::workspaces::testutil::{payload, temp_dir, temp_repo};
        let repo = temp_repo();
        let ctx = git::Ctx::for_home(temp_dir());
        let msg = request("forge.search.request", &repo, json!({ "query": "x" }));
        let out = super::super::handle(&msg, &ctx, "/nonexistent/gh")
            .await
            .unwrap();
        assert_eq!(
            payload(&out),
            &json!({ "items": [], "authState": "no_remote", "error": null, "requestId": "r1" })
        );
        let msg = request(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 3, "repoOwner": "o", "repoName": "r" }),
        );
        let out = super::super::handle(&msg, &ctx, "/nonexistent/gh")
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(p["authState"], "no_remote");
        assert_eq!(p["githubFeaturesEnabled"], false);
        assert_eq!(
            p["error"]["message"],
            "No supported forge remote is configured for this workspace"
        );
        // A plain folder and a host no forge CLI knows answer alike.
        let plain = temp_dir();
        let unknown = temp_repo();
        super::super::resolve::remember("git.no-forge.invalid", None);
        let origin = "https://git.no-forge.invalid/o/r.git";
        crate::workspaces::testutil::sh(&unknown, &["remote", "add", "origin", origin]);
        for dir in [&repo, &plain, &unknown] {
            let cwd = dir.to_string_lossy().to_string();
            let refusal = format!("No supported forge remote is configured for {cwd}");
            for (kind, fields) in [
                ("checkout_pr_status_request", json!({})),
                ("forge.search.request", json!({ "query": "x" })),
                ("checkout.ci.list_runs.request", json!({})),
                (
                    "checkout_pr_create_request",
                    json!({ "title": "T", "body": "B" }),
                ),
                (
                    "checkout_pr_merge_request",
                    json!({ "mergeMethod": "squash" }),
                ),
                (
                    "checkout.forge.set_auto_merge.request",
                    json!({ "enabled": false }),
                ),
                (
                    "checkout.github.get_check_details.request",
                    json!({ "checkRunId": 1 }),
                ),
            ] {
                let msg = request(kind, dir, fields);
                assert!(super::super::claims(&msg), "{kind} in {cwd}");
                let out = super::super::handle(&msg, &ctx, "/nonexistent/gh").await;
                let out = out.unwrap();
                let p = payload(&out);
                assert_eq!(p["requestId"], "r1");
                match kind {
                    "checkout_pr_status_request" => {
                        assert_eq!(p["authState"], "no_remote");
                        assert_eq!((&p["status"], &p["error"]), (&Value::Null, &Value::Null));
                    }
                    "forge.search.request" => assert_eq!(p["authState"], "no_remote"),
                    "checkout.ci.list_runs.request" => assert_eq!(p["error"], Value::Null),
                    _ => assert_eq!(p["error"]["message"], refusal, "{kind}"),
                }
            }
            // The older search asks GitHub whatever the checkout is.
            let msg = request("github_search_request", dir, json!({ "query": "x" }));
            assert!(super::super::claims(&msg));
            let out = super::super::handle(&msg, &ctx, "/nonexistent/gh").await;
            assert_eq!(payload(&out.unwrap())["authState"], "cli_missing");
        }
        // Bad config drops the whole ci block: no providers at all.
        std::fs::write(repo.join("frogg.json"), r#"{"ci":{"githubActions":"yes"}}"#).unwrap();
        let msg = request("checkout.ci.list_runs.request", &repo, json!({}));
        let out = super::super::handle(&msg, &ctx, "/nonexistent/gh")
            .await
            .unwrap();
        assert_eq!(payload(&out)["providers"], json!([]));
    }
}
