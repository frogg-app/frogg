//! `checkout.ci.list_runs` for GitHub Actions, ported from `services/ci/ci-service.ts`
//! (`listCiRuns`) and `services/ci/github-actions.ts` (`listGitHubActionsRuns`,
//! `loadWorkflowGraph`, `applyNeeds`). Jenkins comes from `jenkins.rs`.
//!
//! Node's per-repo shared fetch, rate-limit cooldown and completed-jobs cache are
//! not ported; each request asks `gh` afresh.

use super::{gh_run, GhError};
use crate::workspaces::git;
use crate::workspaces::Outcome;
use futures_util::stream::{self, StreamExt};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use yaml_rust2::{Yaml, YamlLoader};

const MAX_RUNS: usize = 20;
const HISTORY_LIMIT: usize = 20;
const JOBS_CONCURRENCY: usize = 4;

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

/// `listGitHubActionsRuns` (unfiltered: the whole project).
pub(super) async fn list_actions_runs(
    gh: &str,
    cwd: &str,
    head_sha: Option<&str>,
) -> Result<Vec<Value>, String> {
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
            let jobs_v = api(
                gh,
                cwd,
                &format!(
                    "repos/{{owner}}/{{repo}}/actions/runs/{}/jobs?per_page=100&filter=latest",
                    run["id"]
                ),
            )
            .await?;
            let jobs_raw = jobs_v
                .get("jobs")
                .and_then(Value::as_array)
                .ok_or("jobs: Required")?;
            if !jobs_raw.iter().all(|j| {
                j.get("id").is_some_and(Value::is_number)
                    && j.get("name").is_some_and(Value::is_string)
            }) {
                return Err("jobs: invalid job".to_string());
            }
            let mut jobs: Vec<Value> = jobs_raw.iter().map(to_job).collect();
            if let Some(graph) =
                load_workflow_graph(gh, cwd, s(&run, "path"), s(&run, "head_sha")).await
            {
                jobs = apply_needs(jobs, &graph);
            }
            let history: Vec<Value> = history
                .into_iter()
                .filter(|h| h["number"] != run["run_number"])
                .collect();
            let finished = status != "running" && status != "queued";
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

async fn fetch_workflow_yaml(gh: &str, cwd: &str, path: &str, git_ref: &str) -> Option<Yaml> {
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
    .await
    .ok()?;
    if res.get("encoding").and_then(Value::as_str) != Some("base64") {
        return None;
    }
    let content = res
        .get("content")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())?;
    let text = String::from_utf8(base64_decode(content)?).ok()?;
    YamlLoader::load_from_str(&text).ok()?.into_iter().next()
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
    path: Option<&str>,
    git_ref: Option<&str>,
) -> Option<Vec<Node>> {
    let (path, git_ref) = (
        path.filter(|p| !p.is_empty())?,
        git_ref.filter(|r| !r.is_empty())?,
    );
    let jobs = jobs_of(fetch_workflow_yaml(gh, cwd, path, git_ref).await)?;
    let mut callees: Vec<(String, Option<JobsMap>)> = Vec::new();
    for (_, job) in &jobs {
        if let Some(uses) = yaml_str(job, "uses").filter(|u| u.starts_with("./")) {
            if !callees.iter().any(|(k, _)| k == uses) {
                let file = uses[2..].split('@').next().unwrap_or("");
                callees.push((
                    uses.to_string(),
                    jobs_of(fetch_workflow_yaml(gh, cwd, file, git_ref).await),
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
            Some(gh) => Some(list_actions_runs(gh, cwd, None).await),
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
