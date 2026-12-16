//! Native GitLab adapter, ported from `services/gitlab-service.ts` (+
//! `gitlab-facts.ts`) and the forge-neutral session handlers in
//! `checkout-session.ts`. Shells out to `glab` exactly as the TS adapter does.
//!
//! Native: `forge.search.request`, `pull_request_timeline_request`,
//! `checkout.forge.get_check_details.request` (+ legacy github alias) and
//! `checkout_pr_create_request` with a title and body, and the current-MR
//! path: `checkout_pr_status_request`, `checkout_pr_merge_request` and
//! `checkout.forge.set_auto_merge.request` (+ legacy github alias). Those port
//! Node's snapshot path (`loadForgeSnapshot` without an auth probe, since GitLab's
//! `authProbeCanThrow` is false; lookup target from `pr::facts`;
//! `getCurrentPullRequestStatus` → `buildCheckoutPrStatusPayloadFromSnapshot`)
//! and its merge guards, without caches: every request asks `glab` afresh.
//!
//! Still served by Node, on purpose:
//! - `github_search_request`: always asks Node's GitHub service, whatever the forge.

use super::pr;
use super::resolve::Resolved;
use super::{is_repo_segment, normalize_search_kinds, parse_optional_time, remote_host_and_path};
use crate::workspaces::git::{self, checkout_error, Ctx};
use crate::workspaces::Outcome;
use serde_json::{json, Map, Value};
use std::time::Duration;
use tokio::process::Command;

const GLAB_TIMEOUT: Duration = Duration::from_millis(30_000);
const TIMELINE_PAGE_SIZE: usize = 100;
/// `GITLAB_ACTIVE_PIPELINE_STATUSES` (`@frogg/protocol/gitlab-pipeline`).
const ACTIVE_PIPELINE_STATUSES: [&str; 7] = [
    "created",
    "waiting_for_resource",
    "preparing",
    "pending",
    "running",
    "canceling",
    "scheduled",
];

/// The `glab` binary: `FROGG_RS_GLAB_BIN` (tests), else `glab` from PATH.
pub fn glab_bin() -> String {
    std::env::var("FROGG_RS_GLAB_BIN").unwrap_or_else(|_| "glab".into())
}

/// Whether this adapter fully serves `message` (its shape is already checked).
pub fn supports(message: &Value) -> bool {
    match message.get("type").and_then(Value::as_str) {
        Some(
            "forge.search.request"
            | "pull_request_timeline_request"
            | "checkout.forge.get_check_details.request"
            | "checkout.github.get_check_details.request",
        ) => true,
        // Shape check already demands a non-empty title and body.
        Some("checkout_pr_create_request") => true,
        Some(
            "checkout_pr_status_request"
            | "checkout_pr_merge_request"
            | "checkout.forge.set_auto_merge.request"
            | "checkout.github.set_auto_merge.request",
        ) => true,
        _ => false,
    }
}

pub async fn handle(message: &Value, ctx: &Ctx, forge: &Resolved) -> Option<Outcome> {
    handle_with(message, ctx, forge, &glab_bin()).await
}

// ---------------------------------------------------------------------------
// glab runner (createForgeCliRunner for glab)

#[derive(Debug)]
pub enum GlabError {
    Missing,
    Auth { stderr: String },
    Command { args: Vec<String>, stderr: String },
}

impl std::fmt::Display for GlabError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GlabError::Missing => f.write_str("GitLab CLI (glab) is not installed or not in PATH"),
            GlabError::Auth { .. } => f.write_str("GitLab CLI authentication failed"),
            GlabError::Command { args, .. } => {
                write!(f, "GitLab CLI command failed: glab {}", args.join(" "))
            }
        }
    }
}
impl std::error::Error for GlabError {}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `/\b(401|unauthorized|not logged in|authentication failed|no token|invalid token)\b/i`
pub fn is_auth_failure_text(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    let b = t.as_bytes();
    [
        "401",
        "unauthorized",
        "not logged in",
        "authentication failed",
        "no token",
        "invalid token",
    ]
    .iter()
    .any(|needle| {
        t.match_indices(needle).any(|(i, _)| {
            let end = i + needle.len();
            (i == 0 || !is_word_byte(b[i - 1])) && (end == b.len() || !is_word_byte(b[end]))
        })
    })
}

fn command_error(args: &[String], stderr: String) -> GlabError {
    GlabError::Command {
        args: args.to_vec(),
        stderr,
    }
}

/// Runs `glab args` in `cwd`; stdout trimmed. Errors classified like TS.
async fn run(glab: &str, cwd: &str, args: &[String]) -> Result<String, GlabError> {
    let mut cmd = Command::new(glab);
    cmd.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GLAB_CHECK_UPDATE", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = match tokio::time::timeout(GLAB_TIMEOUT, cmd.output()).await {
        Err(_) => {
            return Err(command_error(
                args,
                format!(
                    "glab was terminated before completing (timed out after {}ms or exceeded the output limit)",
                    GLAB_TIMEOUT.as_millis()
                ),
            ))
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => return Err(GlabError::Missing),
        Ok(Err(e)) => return Err(command_error(args, e.to_string())),
        Ok(Ok(o)) => o,
    };
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        return Ok(stdout.trim().to_string());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let message = format!("Command failed: glab {}\n{stderr}", args.join(" "));
    if is_auth_failure_text(&stderr) || is_auth_failure_text(&message) {
        return Err(GlabError::Auth { stderr });
    }
    Err(command_error(
        args,
        if stderr.is_empty() { message } else { stderr },
    ))
}

/// `runJson`: parse + validate; failures become classified command errors.
async fn run_json(
    glab: &str,
    cwd: &str,
    args: &[String],
    validate: fn(&Value) -> Result<(), String>,
) -> Result<Value, GlabError> {
    let stdout = run(glab, cwd, args).await?;
    let data: Value = serde_json::from_str(&stdout).map_err(|_| {
        command_error(
            args,
            format!("glab did not return valid JSON ({} bytes)", stdout.len()),
        )
    })?;
    validate(&data).map_err(|e| {
        command_error(
            args,
            format!("glab JSON did not match the expected schema: {e}"),
        )
    })?;
    Ok(data)
}

fn strs(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

// ---------------------------------------------------------------------------
// Schemas (the zod shapes, required fields and their types only)

fn need(v: &Value, key: &str, ok: fn(&Value) -> bool, what: &str) -> Result<(), String> {
    match v.get(key) {
        Some(x) if ok(x) => Ok(()),
        _ => Err(format!("{key}: expected {what}")),
    }
}
fn optional(v: &Value, key: &str, ok: fn(&Value) -> bool, what: &str) -> Result<(), String> {
    match v.get(key) {
        None => Ok(()),
        Some(x) if ok(x) => Ok(()),
        _ => Err(format!("{key}: expected {what}")),
    }
}
fn nullable(ok: fn(&Value) -> bool) -> impl Fn(&Value) -> bool {
    move |v| v.is_null() || ok(v)
}

fn validate_summary_common(v: &Value) -> Result<(), String> {
    if !v.is_object() {
        return Err("expected object".into());
    }
    need(v, "iid", Value::is_number, "number")?;
    need(v, "title", Value::is_string, "string")?;
    need(v, "web_url", Value::is_string, "string")?;
    need(v, "state", Value::is_string, "string")?;
    if !v
        .get("description")
        .map_or(true, nullable(Value::is_string))
    {
        return Err("description: expected string".into());
    }
    optional(
        v,
        "labels",
        |l| l.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
        "string[]",
    )?;
    optional(v, "updated_at", Value::is_string, "string")?;
    optional(v, "references", Value::is_object, "object")?;
    Ok(())
}

fn validate_mr(v: &Value) -> Result<(), String> {
    validate_summary_common(v)?;
    need(v, "source_branch", Value::is_string, "string")?;
    need(v, "target_branch", Value::is_string, "string")
}

fn validate_array(v: &Value, item: fn(&Value) -> Result<(), String>) -> Result<(), String> {
    let a = v.as_array().ok_or("expected array")?;
    for (i, x) in a.iter().enumerate() {
        item(x).map_err(|e| format!("[{i}].{e}"))?;
    }
    Ok(())
}

fn validate_mr_list(v: &Value) -> Result<(), String> {
    validate_array(v, validate_mr)
}
fn validate_issue_list(v: &Value) -> Result<(), String> {
    validate_array(v, validate_summary_common)
}
fn validate_discussions(v: &Value) -> Result<(), String> {
    validate_array(v, |d| {
        need(d, "id", Value::is_string, "string")?;
        optional(d, "notes", Value::is_array, "array")?;
        for n in d
            .get("notes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            need(n, "id", Value::is_number, "number")?;
        }
        Ok(())
    })
}
fn validate_pipeline(v: &Value) -> Result<(), String> {
    need(v, "id", Value::is_number, "number")?;
    need(v, "status", Value::is_string, "string")?;
    optional(v, "jobs", Value::is_array, "array")?;
    for j in v
        .get("jobs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        need(j, "id", Value::is_number, "number")?;
        need(j, "name", Value::is_string, "string")?;
        need(j, "stage", Value::is_string, "string")?;
        need(j, "status", Value::is_string, "string")?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Mapping

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn map_mr_state(state: &str) -> &'static str {
    match state {
        "opened" => "open",
        "merged" => "merged",
        _ => "closed",
    }
}

fn extract_project_path(full: Option<&str>) -> Option<String> {
    let full = full?;
    let p = full.split('!').next()?.split('#').next()?;
    (!p.is_empty()).then(|| p.to_string())
}

fn full_ref(v: &Value) -> Option<&str> {
    v.get("references").and_then(|r| s(r, "full"))
}

fn labels(v: &Value) -> Value {
    v.get("labels").cloned().unwrap_or_else(|| json!([]))
}

fn search_item(v: &Value, kind: &str) -> Value {
    let mut m = Map::new();
    m.insert("kind".into(), json!(kind));
    m.insert("number".into(), v["iid"].clone());
    m.insert("title".into(), v["title"].clone());
    m.insert("url".into(), v["web_url"].clone());
    let state = s(v, "state").unwrap_or_default();
    m.insert(
        "state".into(),
        json!(if kind == "issue" {
            state
        } else {
            map_mr_state(state)
        }),
    );
    m.insert(
        "body".into(),
        v.get("description").cloned().unwrap_or(Value::Null),
    );
    m.insert("labels".into(), labels(v));
    if let Some(p) = extract_project_path(full_ref(v)) {
        m.insert("projectPath".into(), json!(p));
    }
    if kind == "issue" {
        m.insert("baseRefName".into(), Value::Null);
        m.insert("headRefName".into(), Value::Null);
    } else {
        m.insert("baseRefName".into(), v["target_branch"].clone());
        m.insert("headRefName".into(), v["source_branch"].clone());
    }
    m.insert("updatedAt".into(), json!(s(v, "updated_at").unwrap_or("")));
    Value::Object(m)
}

fn normalize_job_status(raw: &str) -> &'static str {
    match raw {
        "success" | "passed" => "success",
        "failed" => "failed",
        "running" => "running",
        "created" => "created",
        "canceled" | "cancelled" => "canceled",
        "skipped" => "skipped",
        "manual" => "manual",
        r if ACTIVE_PIPELINE_STATUSES.contains(&r) => "pending",
        _ => "unknown",
    }
}

const STAGE_STATUS_PRIORITY: [&str; 8] = [
    "running", "failed", "pending", "created", "manual", "canceled", "skipped", "success",
];

fn to_check_details(p: &Value) -> Value {
    let mut jobs: Vec<&Value> = p
        .get("jobs")
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    jobs.sort_by(|a, b| {
        a["id"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&b["id"].as_f64().unwrap_or(0.0))
    });
    let mut stages: Vec<(String, Vec<Value>)> = Vec::new();
    for j in jobs {
        let raw = s(j, "status").unwrap_or_default();
        let job = json!({
            "id": j["id"],
            "name": j["name"],
            "stage": j["stage"],
            "status": normalize_job_status(raw),
            "rawStatus": raw,
            "url": j.get("web_url").cloned().unwrap_or(Value::Null),
            "allowFailure": j.get("allow_failure").and_then(Value::as_bool).unwrap_or(false),
            "durationSeconds": j.get("duration").cloned().unwrap_or(Value::Null),
        });
        let stage = s(j, "stage").unwrap_or_default().to_string();
        match stages.iter_mut().find(|(n, _)| *n == stage) {
            Some((_, list)) => list.push(job),
            None => stages.push((stage, vec![job])),
        }
    }
    let stages: Vec<Value> = stages
        .into_iter()
        .map(|(name, jobs)| {
            let present: Vec<&str> = jobs
                .iter()
                .map(|j| {
                    let st = j["status"].as_str().unwrap_or_default();
                    if j["allowFailure"] == json!(true) && (st == "failed" || st == "manual") {
                        "success"
                    } else {
                        st
                    }
                })
                .collect();
            let status = STAGE_STATUS_PRIORITY
                .iter()
                .find(|s| present.contains(s))
                .copied()
                .unwrap_or("unknown");
            json!({ "name": name, "status": status, "jobs": jobs })
        })
        .collect();
    let raw = s(p, "status").unwrap_or_default();
    let url = p.get("web_url").cloned().unwrap_or(Value::Null);
    let git_ref = p.get("ref").cloned().unwrap_or(Value::Null);
    let name = match git_ref.as_str() {
        Some(r) if !r.is_empty() => format!("Pipeline ({r})"),
        _ => format!("Pipeline #{}", p["id"]),
    };
    json!({
        "checkRunId": p["id"],
        "workflowRunId": null,
        "name": name,
        "status": null,
        "conclusion": null,
        "url": url,
        "detailsUrl": url,
        "output": null,
        "annotations": [],
        "failedJobs": [],
        "truncated": false,
        "pipeline": {
            "id": p["id"],
            "status": normalize_job_status(raw),
            "rawStatus": raw,
            "url": url,
            "ref": git_ref,
            "sha": p.get("sha").cloned().unwrap_or(Value::Null),
            "stages": stages,
        },
    })
}

fn is_thread_discussion(d: &Value) -> bool {
    match d.get("individual_note").and_then(Value::as_bool) {
        Some(true) => false,
        Some(false) => true,
        None => d["notes"].as_array().is_some_and(|n| n.len() > 1),
    }
}

fn position_line(endpoint: &Value) -> Option<Value> {
    [endpoint.get("new_line"), endpoint.get("old_line")]
        .into_iter()
        .flatten()
        .find(|v| !v.is_null())
        .cloned()
}

fn non_null<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.get(k).filter(|x| !x.is_null())
}

fn timeline_comment(note: &Value, d: &Value, mr_url: &str) -> Option<Value> {
    if note.get("system") == Some(&json!(true)) {
        return None;
    }
    let resolvable = note.get("resolvable") == Some(&json!(true));
    let resolved = note
        .get("resolved")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let location = non_null(note, "position").and_then(|pos| {
        let path = s(pos, "new_path")
            .or_else(|| s(pos, "old_path"))
            .filter(|p| !p.is_empty())?;
        let line = position_line(pos);
        let start = non_null(pos, "line_range")
            .and_then(|r| non_null(r, "start"))
            .and_then(position_line);
        let mut loc = Map::new();
        loc.insert("path".into(), json!(path));
        if let Some(l) = &line {
            loc.insert("line".into(), l.clone());
        }
        if let Some(st) = start.filter(|st| Some(st) != line.as_ref()) {
            loc.insert("startLine".into(), st);
        }
        loc.insert("threadId".into(), d["id"].clone());
        if resolvable {
            loc.insert("isResolved".into(), json!(resolved));
        }
        Some(Value::Object(loc))
    });
    let author = non_null(note, "author");
    let a = |k: &str| author.and_then(|x| non_null(x, k)).cloned();
    let id = note["id"].to_string();
    let mut m = Map::new();
    m.insert("kind".into(), json!("comment"));
    m.insert("id".into(), json!(id));
    m.insert(
        "author".into(),
        a("username")
            .or_else(|| a("name"))
            .unwrap_or_else(|| json!("unknown")),
    );
    m.insert("authorUrl".into(), a("web_url").unwrap_or(Value::Null));
    m.insert("avatarUrl".into(), a("avatar_url").unwrap_or(Value::Null));
    m.insert("body".into(), json!(s(note, "body").unwrap_or("")));
    m.insert(
        "createdAt".into(),
        json!(parse_optional_time(s(note, "created_at"))),
    );
    m.insert("url".into(), json!(format!("{mr_url}#note_{id}")));
    if is_thread_discussion(d) {
        m.insert("threadId".into(), d["id"].clone());
    }
    if location.is_none() && resolvable {
        m.insert("threadIsResolved".into(), json!(resolved));
    }
    if let Some(l) = location {
        m.insert("location".into(), l);
    }
    Some(Value::Object(m))
}

fn timeline_error(err: &GlabError) -> Value {
    match err {
        GlabError::Auth { stderr } => json!({ "kind": "forbidden",
            "message": if stderr.is_empty() { err.to_string() } else { stderr.clone() } }),
        GlabError::Command { stderr, .. } => {
            let n = stderr.to_lowercase();
            let kind = if n.contains("404") || n.contains("not found") {
                "not_found"
            } else if n.contains("403") || n.contains("forbidden") || is_auth_failure_text(stderr) {
                "forbidden"
            } else {
                "unknown"
            };
            json!({ "kind": kind,
                "message": if stderr.is_empty() { err.to_string() } else { stderr.clone() } })
        }
        GlabError::Missing => json!({ "kind": "unknown", "message": err.to_string() }),
    }
}

// ---------------------------------------------------------------------------
// Operations

async fn is_authenticated(glab: &str, cwd: &str, forge: &Resolved) -> bool {
    // TS reads the host from the remote URL as written (an ssh alias stays the alias).
    let Some((host, _)) = remote_host_and_path(&forge.remote_url) else {
        return false;
    };
    run(glab, cwd, &strs(&["auth", "status", "--hostname", &host]))
        .await
        .is_ok()
}

async fn view_mr(glab: &str, cwd: &str, number: u64) -> Result<Value, GlabError> {
    let args = strs(&["mr", "view", &number.to_string(), "-F", "json"]);
    run_json(glab, cwd, &args, validate_mr).await
}

/// `getPullRequestTimeline`: (prNumber, items, truncated, error).
async fn get_timeline(glab: &str, cwd: &str, number: u64) -> (Vec<Value>, bool, Value) {
    let result: Result<(Vec<Value>, bool, Value), GlabError> = async {
        let mr = view_mr(glab, cwd, number).await?;
        let Some(project) = extract_project_path(full_ref(&mr)) else {
            return Ok((
                vec![],
                false,
                json!({ "kind": "not_found", "message": "GitLab merge request project path is unavailable" }),
            ));
        };
        let iid = &mr["iid"];
        let encoded = super::jenkins::encode_uri_component(&project);
        let args = strs(&[
            "api",
            &format!("projects/{encoded}/merge_requests/{iid}/discussions?per_page={TIMELINE_PAGE_SIZE}"),
        ]);
        let discussions = run_json(glab, cwd, &args, validate_discussions).await?;
        let list = discussions.as_array().cloned().unwrap_or_default();
        let mr_url = s(&mr, "web_url").unwrap_or_default();
        let mut items: Vec<Value> = list
            .iter()
            .flat_map(|d| {
                d.get("notes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(move |n| timeline_comment(n, d, mr_url))
            })
            .collect();
        items.sort_by(|a, b| {
            a["createdAt"]
                .as_i64()
                .cmp(&b["createdAt"].as_i64())
                .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
        });
        let truncated = if list.len() >= TIMELINE_PAGE_SIZE {
            let probe = strs(&[
                "api",
                &format!(
                    "projects/{encoded}/merge_requests/{iid}/discussions?per_page=1&page={}",
                    TIMELINE_PAGE_SIZE + 1
                ),
            ]);
            match run_json(glab, cwd, &probe, validate_discussions).await {
                Ok(v) => v.as_array().is_some_and(|a| !a.is_empty()),
                Err(_) => true,
            }
        } else {
            false
        };
        Ok((items, truncated, Value::Null))
    }
    .await;
    result.unwrap_or_else(|e| (vec![], false, timeline_error(&e)))
}

async fn timeline(
    glab: &str,
    cwd: &str,
    reply_cwd: &str,
    request_id: &str,
    message: &Value,
    forge: &Resolved,
) -> Value {
    let pr = message["prNumber"].clone();
    let owner = message["repoOwner"].as_str().unwrap_or_default();
    let name = message["repoName"].as_str().unwrap_or_default();
    let number = pr.as_f64().filter(|n| n.fract() == 0.0 && *n > 0.0);
    let Some(number) = number.filter(|_| is_repo_segment(owner) && is_repo_segment(name)) else {
        return super::invalid_timeline_identity(reply_cwd, pr, request_id);
    };
    if !is_authenticated(glab, cwd, forge).await {
        // isAuthenticated returns false (never throws) for GitLab, so no authState.
        return json!({ "cwd": reply_cwd, "prNumber": pr, "items": [], "truncated": false,
            "error": { "kind": "unknown", "message": "GitLab CLI is unavailable or not authenticated" },
            "requestId": request_id, "githubFeaturesEnabled": false });
    }
    let (items, truncated, error) = get_timeline(glab, cwd, number as u64).await;
    json!({ "cwd": reply_cwd, "prNumber": number as u64, "items": items, "truncated": truncated,
        "error": error, "requestId": request_id, "githubFeaturesEnabled": true })
}

async fn check_details(glab: &str, cwd: &str, message: &Value) -> Result<Value, String> {
    let check = message.get("checkRunId").and_then(Value::as_u64);
    let workflow = message.get("workflowRunId").and_then(Value::as_u64);
    if check.is_none() && workflow.is_none() {
        return Err(
            "Check details request must address a check by checkRunId or workflowRunId".into(),
        );
    }
    let selector = match message.get("changeRequestNumber").and_then(Value::as_u64) {
        Some(n) => ["--merge-request".to_string(), n.to_string()],
        None => [
            "--pipeline-id".to_string(),
            check.map_or("undefined".into(), |c| c.to_string()),
        ],
    };
    let mut args = strs(&["ci", "get"]);
    args.extend(selector);
    args.extend(strs(&["--with-job-details", "-F", "json"]));
    let pipeline = run_json(glab, cwd, &args, validate_pipeline)
        .await
        .map_err(|e| e.to_string())?;
    Ok(to_check_details(&pipeline))
}

async fn list(
    glab: &str,
    cwd: &str,
    issues: bool,
    query: &str,
    limit: Option<u64>,
) -> Result<Vec<Value>, GlabError> {
    let mut args = if issues {
        strs(&["issue", "list", "-O", "json"])
    } else {
        strs(&["mr", "list", "-F", "json"])
    };
    let q = query.trim();
    if !q.is_empty() {
        args.extend(strs(&["--search", q]));
    }
    if let Some(l) = limit {
        args.extend(["-P".to_string(), l.to_string()]);
    }
    let v = run_json(
        glab,
        cwd,
        &args,
        if issues {
            validate_issue_list
        } else {
            validate_mr_list
        },
    )
    .await?;
    let kind = if issues { "issue" } else { "change_request" };
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .map(|x| search_item(x, kind))
        .collect())
}

/// `searchIssuesAndPrs`: Ok((items, authState)) or Err(message).
async fn search(
    glab: &str,
    cwd: &str,
    query: &str,
    limit: Option<u64>,
    kinds: &[&str],
) -> Result<(Vec<Value>, &'static str), String> {
    let want_issues = kinds.contains(&"issue");
    let want_mrs = kinds.contains(&"change_request");
    let (issues, mrs) = tokio::join!(
        async {
            if want_issues {
                Some(list(glab, cwd, true, query, limit).await)
            } else {
                None
            }
        },
        async {
            if want_mrs {
                Some(list(glab, cwd, false, query, limit).await)
            } else {
                None
            }
        },
    );
    let requested: Vec<&Result<Vec<Value>, GlabError>> = [issues.as_ref(), mrs.as_ref()]
        .into_iter()
        .flatten()
        .collect();
    let is_auth = |r: &&Result<Vec<Value>, GlabError>| {
        matches!(r, Err(GlabError::Missing | GlabError::Auth { .. }))
    };
    if !requested.is_empty() && requested.iter().all(is_auth) {
        let missing = requested
            .iter()
            .any(|r| matches!(r, Err(GlabError::Missing)));
        return Ok((
            vec![],
            if missing {
                "cli_missing"
            } else {
                "unauthenticated"
            },
        ));
    }
    if let Some(Err(e)) = requested.iter().find(|r| !is_auth(r) && r.is_err()) {
        return Err(e.to_string());
    }
    let mut items: Vec<Value> = [issues, mrs]
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .flatten()
        .collect();
    // Stable sort, newest first (Array.prototype.sort is stable).
    items.sort_by_key(|i| std::cmp::Reverse(parse_optional_time(i["updatedAt"].as_str())));
    Ok((items, "authenticated"))
}

fn extract_mr_url(stdout: &str) -> Option<String> {
    stdout.split_whitespace().find_map(|tok| {
        let start = tok.find("http://").or_else(|| tok.find("https://"))?;
        let t = &tok[start..];
        let i = t.find("/-/merge_requests/")?;
        let rest = &t[i + "/-/merge_requests/".len()..];
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        (digits > 0).then(|| t[..i + "/-/merge_requests/".len() + digits].to_string())
    })
}

async fn create_mr(
    glab: &str,
    cwd: &str,
    ctx: &Ctx,
    title: &str,
    body: &str,
    requested_base: Option<&str>,
) -> anyhow::Result<(String, u64)> {
    git::require_git_repo(cwd).await?;
    let head = git::current_branch(cwd).await;
    let (stored, resolved) = git::base_ref_for_cwd(cwd, ctx).await;
    let base = git::operation_base_ref(stored, resolved, requested_base)?;
    let Some(head) = head else {
        anyhow::bail!("Unable to determine head branch for PR");
    };
    let Some(base) = base else {
        anyhow::bail!("Unable to determine base branch for PR");
    };
    let base = git::branch_name_from_ref(&base);
    git::run(cwd, &["push", "-u", "origin", &head], git::WRITE).await?;
    let args = strs(&[
        "mr",
        "create",
        "--title",
        title,
        "--description",
        body,
        "--source-branch",
        &head,
        "--target-branch",
        &base,
        "--yes",
    ]);
    let stdout = run(glab, cwd, &args).await?;
    let Some(url) = extract_mr_url(&stdout) else {
        anyhow::bail!("GitLab merge request was created but no URL was returned by glab");
    };
    let number = url
        .rsplit('/')
        .next()
        .and_then(|n| n.parse::<u64>().ok())
        .ok_or_else(|| anyhow::anyhow!("GitLab merge request URL did not contain an iid: {url}"))?;
    Ok((url, number))
}

// ---------------------------------------------------------------------------
// Current MR status, merge and auto-merge (`getCurrentPullRequestStatus`,
// `mergePullRequest`, `enable/disablePullRequestAutoMerge`)

const MR_LIST_PREFIX: [&str; 4] = ["mr", "list", "--all", "--source-branch"];
const MR_LIST_SUFFIX: [&str; 8] = [
    "--order",
    "updated_at",
    "--sort",
    "desc",
    "--per-page",
    "100",
    "-F",
    "json",
];

fn validate_object(v: &Value) -> Result<(), String> {
    if v.is_object() {
        Ok(())
    } else {
        Err("expected object".into())
    }
}

/// `/no (open )?merge requests?/i`
fn is_no_merge_request_text(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("no merge request") || t.contains("no open merge request")
}

fn is_no_mr_error(e: &GlabError) -> bool {
    matches!(e, GlabError::Command { stderr, .. } if is_no_merge_request_text(stderr))
}

/// `resolveCurrentMergeRequest`.
async fn resolve_current_mr(
    glab: &str,
    cwd: &str,
    head_ref: &str,
    head_sha: Option<&str>,
) -> Result<Option<Value>, GlabError> {
    let mut args = strs(&MR_LIST_PREFIX);
    args.push(head_ref.to_string());
    args.extend(strs(&MR_LIST_SUFFIX));
    let list = run_json(glab, cwd, &args, validate_mr_list).await?;
    let candidates: Vec<&Value> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|mr| s(mr, "source_branch") == Some(head_ref))
        .collect();
    let open = |mr: &&&Value| map_mr_state(s(mr, "state").unwrap_or_default()) == "open";
    let found = candidates.iter().find(open).or_else(|| {
        candidates
            .iter()
            .find(|mr| !open(mr) && head_sha.is_some() && s(mr, "sha") == head_sha)
    });
    match found {
        Some(mr) => Ok(Some(view_mr_ref(glab, cwd, &mr["iid"].to_string()).await?)),
        None => Ok(None),
    }
}

async fn view_mr_ref(glab: &str, cwd: &str, iid: &str) -> Result<Value, GlabError> {
    run_json(
        glab,
        cwd,
        &strs(&["mr", "view", iid, "-F", "json"]),
        validate_mr,
    )
    .await
}

/// `fetchApprovals`: best effort, any failure is None.
async fn fetch_approvals(glab: &str, cwd: &str, mr: &Value) -> Option<Value> {
    let project = extract_project_path(full_ref(mr))?;
    let encoded = super::jenkins::encode_uri_component(&project);
    let args = strs(&[
        "api",
        &format!("projects/{encoded}/merge_requests/{}/approvals", mr["iid"]),
    ]);
    run_json(glab, cwd, &args, validate_object).await.ok()
}

/// `toPullRequestCheck`.
fn to_pr_check(job: &Value) -> Value {
    let raw = s(job, "status").unwrap_or_default().to_lowercase();
    let allow = job
        .get("allow_failure")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let status = if raw == "failed" && allow {
        "success"
    } else if raw == "manual" && allow {
        "skipped"
    } else {
        match normalize_job_status(&raw) {
            "success" => "success",
            "failed" => "failure",
            "canceled" => "cancelled",
            "skipped" => "skipped",
            _ => "pending",
        }
    };
    let mut c = Map::new();
    c.insert("name".into(), job["name"].clone());
    c.insert("status".into(), json!(status));
    if raw == "manual" {
        c.insert(
            "traits".into(),
            if allow {
                json!(["manual"])
            } else {
                json!(["manual", "action_required"])
            },
        );
    } else if raw == "failed" && allow {
        c.insert("traits".into(), json!(["warning"]));
    }
    c.insert(
        "url".into(),
        job.get("web_url").cloned().unwrap_or(Value::Null),
    );
    c.insert("workflow".into(), job["stage"].clone());
    c.insert("checkRunId".into(), job["id"].clone());
    Value::Object(c)
}

/// `fetchPipelineChecks`: (checks, pipelineStatus). Command failures degrade to
/// no checks; auth and missing-CLI failures propagate.
async fn fetch_pipeline_checks(
    glab: &str,
    cwd: &str,
    mr: &Value,
) -> Result<(Vec<Value>, Option<String>), GlabError> {
    if !mr
        .pointer("/head_pipeline/id")
        .is_some_and(Value::is_number)
    {
        return Ok((vec![], None));
    }
    let args = strs(&[
        "ci",
        "get",
        "--merge-request",
        &mr["iid"].to_string(),
        "--with-job-details",
        "-F",
        "json",
    ]);
    match run_json(glab, cwd, &args, validate_pipeline).await {
        Ok(p) => {
            let mut jobs: Vec<&Value> = p
                .get("jobs")
                .and_then(Value::as_array)
                .map(|a| a.iter().collect())
                .unwrap_or_default();
            jobs.sort_by(|a, b| {
                a["id"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .total_cmp(&b["id"].as_f64().unwrap_or(0.0))
            });
            let checks = jobs.into_iter().map(to_pr_check).collect();
            Ok((checks, s(&p, "status").map(str::to_string)))
        }
        Err(GlabError::Command { stderr, .. }) => {
            tracing::warn!(
                "Failed to load GitLab pipeline jobs for MR !{}: {}",
                mr["iid"],
                stderr.trim()
            );
            Ok((vec![], None))
        }
        Err(e) => Err(e),
    }
}

/// `mapPipelineChecksStatus`.
fn checks_status(status: Option<&str>) -> &'static str {
    match status {
        Some("success" | "passed") => "success",
        Some("failed") => "failure",
        Some("canceled" | "cancelled") => "none",
        Some("manual") => "pending",
        Some(s) if ACTIVE_PIPELINE_STATUSES.contains(&s) => "pending",
        _ => "none",
    }
}

/// `isGitLabMergeReady`.
fn merge_ready(detailed: &Value, legacy: &Value, has_conflicts: bool) -> bool {
    if !detailed.is_null() {
        return detailed == "mergeable";
    }
    legacy == "can_be_merged" && !has_conflicts
}

fn non_null_or(v: Option<&Value>, fallback: Value) -> Value {
    v.filter(|x| !x.is_null()).cloned().unwrap_or(fallback)
}

/// `countApprovalsGiven`.
fn approvals_given(a: &Value) -> Option<Value> {
    if let Some(list) = a.get("approved_by").and_then(Value::as_array) {
        return Some(json!(list.len()));
    }
    let req = a.get("approvals_required").filter(|v| !v.is_null())?;
    let left = a.get("approvals_left").filter(|v| !v.is_null())?;
    Some(match (req.as_i64(), left.as_i64()) {
        (Some(r), Some(l)) => json!((r - l).max(0)),
        _ => json!((req.as_f64()? - left.as_f64()?).max(0.0)),
    })
}

/// `toGitLabStatusFacts` tagged with `forge: "gitlab"`.
fn status_facts(mr: &Value, approvals: Option<&Value>) -> Value {
    let hp = mr.get("head_pipeline").filter(|v| v.is_object());
    let hp_field = |k: &str| non_null_or(hp.and_then(|p| p.get(k)), Value::Null);
    let b = |k: &str, d: bool| mr.get(k).and_then(Value::as_bool).unwrap_or(d);
    json!({
        "forge": "gitlab",
        "detailedMergeStatus": non_null_or(mr.get("detailed_merge_status"), Value::Null),
        "mergeStatus": non_null_or(mr.get("merge_status"), Value::Null),
        "hasConflicts": b("has_conflicts", false),
        "blockingDiscussionsResolved": b("blocking_discussions_resolved", true),
        "approvalsRequired": non_null_or(
            approvals.and_then(|a| a.get("approvals_required")).filter(|v| !v.is_null()).or(mr.get("approvals_required")),
            json!(0),
        ),
        "approvalsGiven": approvals
            .and_then(approvals_given)
            .unwrap_or_else(|| non_null_or(mr.get("approvals_given"), json!(0))),
        "pipelineStatus": hp_field("status"),
        "pipelineId": hp_field("id"),
        "pipelineUrl": hp_field("web_url"),
        "mergeWhenPipelineSucceeds": b("merge_when_pipeline_succeeds", false),
    })
}

/// `toCurrentPullRequestStatus`.
fn to_current_status(
    mr: &Value,
    approvals: Option<&Value>,
    checks: Vec<Value>,
    pipeline_status: Option<&str>,
) -> Map<String, Value> {
    let full = full_ref(mr);
    let project = extract_project_path(full);
    let segs: Vec<&str> = project
        .as_deref()
        .map(|p| p.split('/').filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();
    let state = s(mr, "state").unwrap_or_default();
    let has_conflicts = mr.get("has_conflicts").and_then(Value::as_bool);
    let null = Value::Null;
    let mergeable = if has_conflicts == Some(true) {
        "CONFLICTING"
    } else if merge_ready(
        mr.get("detailed_merge_status").unwrap_or(&null),
        mr.get("merge_status").unwrap_or(&null),
        has_conflicts.unwrap_or(false),
    ) {
        "MERGEABLE"
    } else {
        "UNKNOWN"
    };
    let draft = mr
        .get("draft")
        .and_then(Value::as_bool)
        .or_else(|| mr.get("work_in_progress").and_then(Value::as_bool))
        .unwrap_or(false);
    let pipeline = pipeline_status.or_else(|| {
        mr.get("head_pipeline")
            .and_then(|p| p.get("status"))
            .and_then(Value::as_str)
    });
    let mut m = Map::new();
    m.insert("number".into(), mr["iid"].clone());
    if let (Some(first), Some(last)) = (segs.first(), segs.last()) {
        m.insert("repoOwner".into(), json!(first));
        m.insert("repoName".into(), json!(last));
    }
    if let Some(p) = &project {
        m.insert("projectPath".into(), json!(p));
    }
    m.insert("url".into(), mr["web_url"].clone());
    m.insert("title".into(), mr["title"].clone());
    m.insert("state".into(), json!(map_mr_state(state)));
    m.insert("baseRefName".into(), mr["target_branch"].clone());
    m.insert("headRefName".into(), mr["source_branch"].clone());
    m.insert(
        "isMerged".into(),
        json!(state == "merged" || mr.get("merged_at").is_some_and(|v| !v.is_null())),
    );
    m.insert("isDraft".into(), json!(draft));
    m.insert("mergeable".into(), json!(mergeable));
    m.insert("checks".into(), Value::Array(checks));
    m.insert("checksStatus".into(), json!(checks_status(pipeline)));
    m.insert("reviewDecision".into(), Value::Null);
    m.insert("forgeSpecific".into(), status_facts(mr, approvals));
    m
}

/// `getCurrentPullRequestStatus` for GitLab.
async fn current_status(
    glab: &str,
    cwd: &str,
    t: &pr::Target,
) -> Result<Option<Map<String, Value>>, GlabError> {
    let result = async {
        let Some(mr) = resolve_current_mr(glab, cwd, &t.head_ref, t.head_sha.as_deref()).await?
        else {
            return Ok(None);
        };
        let (approvals, pipeline) = tokio::join!(
            fetch_approvals(glab, cwd, &mr),
            fetch_pipeline_checks(glab, cwd, &mr)
        );
        let (checks, pipeline_status) = pipeline?;
        Ok(Some(to_current_status(
            &mr,
            approvals.as_ref(),
            checks,
            pipeline_status.as_deref(),
        )))
    }
    .await;
    match result {
        Err(e) if is_no_mr_error(&e) => Ok(None),
        other => other,
    }
}

/// Port of `loadForgeSnapshot` for a GitLab remote (no auth probe: GitLab's
/// `authProbeCanThrow` is false, so auth state comes from the lookup itself).
async fn forge_state(glab: &str, cwd: &str, ctx: &Ctx) -> pr::ForgeState {
    let state = |auth_state, pull_request, error| pr::ForgeState {
        auth_state,
        pull_request,
        error,
    };
    let f = pr::facts(cwd, ctx).await;
    let Some(target) = f.target else {
        return state(
            if f.branch.is_none() && f.frogg_owned {
                "authenticated"
            } else {
                "no_remote"
            },
            None,
            None,
        );
    };
    match current_status(glab, cwd, &target).await {
        Ok(status) => state("authenticated", status, None),
        Err(GlabError::Missing) => state("cli_missing", None, None),
        Err(GlabError::Auth { .. }) => state("unauthenticated", None, None),
        Err(e) => state("authenticated", None, Some(e.to_string())),
    }
}

/// `normalizeCheckoutPrStatusPayload` for forge "gitlab" (no `github` mirror).
fn wire_status(st: &Map<String, Value>) -> Value {
    let mut p = Map::new();
    p.insert("forge".into(), json!("gitlab"));
    for key in [
        "number",
        "url",
        "title",
        "state",
        "repoOwner",
        "repoName",
        "baseRefName",
        "headRefName",
        "isMerged",
        "isDraft",
        "mergeable",
        "checks",
        "checksStatus",
        "reviewDecision",
    ] {
        if let Some(v) = st.get(key) {
            p.insert(key.into(), v.clone());
        }
    }
    if let Some(path) = st.get("projectPath") {
        p.insert("projectPath".into(), path.clone());
    } else if let (Some(o), Some(n)) = (
        st.get("repoOwner").and_then(Value::as_str),
        st.get("repoName").and_then(Value::as_str),
    ) {
        p.insert("projectPath".into(), json!(format!("{o}/{n}")));
    }
    if let Some(fs) = st.get("forgeSpecific") {
        p.insert("forgeSpecific".into(), fs.clone());
    }
    Value::Object(p)
}

async fn pr_status(glab: &str, cwd: &str, reply_cwd: &str, request_id: &str, ctx: &Ctx) -> Outcome {
    let st = forge_state(glab, cwd, ctx).await;
    Outcome::reply(
        "checkout_pr_status_response",
        json!({
            "cwd": reply_cwd,
            "status": st.pull_request.as_ref().map(wire_status),
            "githubFeaturesEnabled": st.auth_state == "authenticated",
            "authState": st.auth_state,
            "forge": "gitlab",
            "error": st.error.map(|m| json!({ "code": "UNKNOWN", "message": m })),
            "requestId": request_id,
        }),
    )
}

/// `resolveCurrentPullRequest`: the fresh status's MR and its iid.
async fn current_mr(
    glab: &str,
    cwd: &str,
    ctx: &Ctx,
    op: &str,
) -> anyhow::Result<(Map<String, Value>, String)> {
    match forge_state(glab, cwd, ctx).await.pull_request {
        Some(mr) if mr.get("number").is_some_and(Value::is_number) => {
            let n = mr["number"].to_string();
            Ok((mr, n))
        }
        _ => anyhow::bail!("Unable to determine current change request number for {op}"),
    }
}

fn gitlab_facts(st: &Map<String, Value>) -> Option<&Value> {
    st.get("forgeSpecific").filter(|f| f["forge"] == "gitlab")
}

fn method_flag(args: &mut Vec<String>, method: Option<&str>) {
    match method {
        Some("squash") => args.push("--squash".into()),
        Some("rebase") => args.push("--rebase".into()),
        _ => {}
    }
}

async fn merge(glab: &str, cwd: &str, ctx: &Ctx, method: &str) -> anyhow::Result<()> {
    let (mr, number) = current_mr(glab, cwd, ctx, "merge").await?;
    let Some(f) = gitlab_facts(&mr) else {
        anyhow::bail!("GitLab merge facts are unavailable for this merge request");
    };
    if f["mergeWhenPipelineSucceeds"] == true {
        anyhow::bail!("Direct merge is not available because auto-merge is already enabled");
    }
    if !merge_ready(
        &f["detailedMergeStatus"],
        &f["mergeStatus"],
        f["hasConflicts"] == true,
    ) {
        anyhow::bail!("GitLab does not report this merge request as ready for direct merge");
    }
    let mut args = strs(&["mr", "merge", &number, "--auto-merge=false", "--yes"]);
    method_flag(&mut args, Some(method));
    run(glab, cwd, &args).await?;
    Ok(())
}

async fn set_auto_merge(
    glab: &str,
    cwd: &str,
    ctx: &Ctx,
    enabled: bool,
    method: Option<&str>,
) -> anyhow::Result<()> {
    let (mr, number) = current_mr(glab, cwd, ctx, "auto-merge").await?;
    if enabled {
        let Some(method) = method else {
            anyhow::bail!("mergeMethod is required when enabling auto-merge");
        };
        let Some(f) = gitlab_facts(&mr) else {
            anyhow::bail!("GitLab auto-merge facts are unavailable for this merge request");
        };
        if f["mergeWhenPipelineSucceeds"] == true {
            anyhow::bail!("Auto-merge is already enabled for this merge request");
        }
        if !f["pipelineStatus"]
            .as_str()
            .is_some_and(|p| ACTIVE_PIPELINE_STATUSES.contains(&p))
        {
            anyhow::bail!(
                "GitLab auto-merge requires an in-progress pipeline; without one the merge would run immediately"
            );
        }
        let mut args = strs(&["mr", "merge", &number, "--auto-merge", "--yes"]);
        method_flag(&mut args, Some(method));
        run(glab, cwd, &args).await?;
    } else {
        if method.is_some() {
            anyhow::bail!("mergeMethod is not allowed when disabling auto-merge");
        }
        let path = format!(
            "projects/:fullpath/merge_requests/{number}/cancel_merge_when_pipeline_succeeds"
        );
        run(glab, cwd, &strs(&["api", "--method", "POST", &path])).await?;
    }
    Ok(())
}

pub async fn handle_with(
    message: &Value,
    ctx: &Ctx,
    forge: &Resolved,
    glab: &str,
) -> Option<Outcome> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let reply_cwd = message.get("cwd")?.as_str()?.to_string();
    let cwd = git::expand_tilde(&reply_cwd);
    Some(match kind {
        "forge.search.request" => {
            let query = message.get("query")?.as_str()?;
            let limit = message.get("limit").and_then(Value::as_u64);
            let kinds = normalize_search_kinds(message.get("kinds"));
            match search(glab, &cwd, query, limit, &kinds).await {
                Ok((items, auth)) => {
                    let items: Vec<Value> = items
                        .into_iter()
                        .map(|mut i| {
                            i["forge"] = json!("gitlab");
                            i
                        })
                        .collect();
                    Outcome::reply(
                        "forge.search.response",
                        json!({ "items": items, "authState": auth, "error": null, "requestId": request_id }),
                    )
                }
                Err(msg) => Outcome::reply(
                    "forge.search.response",
                    json!({ "items": [], "authState": "error", "error": msg, "requestId": request_id }),
                ),
            }
        }
        "pull_request_timeline_request" => Outcome::reply(
            "pull_request_timeline_response",
            timeline(glab, &cwd, &reply_cwd, &request_id, message, forge).await,
        ),
        "checkout.forge.get_check_details.request"
        | "checkout.github.get_check_details.request" => {
            let response = kind.replace(".request", ".response");
            let payload = match check_details(glab, &cwd, message).await {
                Ok(details) => {
                    json!({ "cwd": reply_cwd, "success": true, "details": details, "error": null, "requestId": request_id })
                }
                Err(msg) => json!({ "cwd": reply_cwd, "success": false, "details": null,
                    "error": { "code": "UNKNOWN", "message": msg }, "requestId": request_id }),
            };
            Outcome::reply(&response, payload)
        }
        "checkout_pr_create_request" => {
            let title = message.get("title")?.as_str()?.trim().to_string();
            let body = message.get("body")?.as_str()?.trim().to_string();
            let base = message.get("baseRef").and_then(Value::as_str);
            match create_mr(glab, &cwd, ctx, &title, &body, base).await {
                Ok((url, number)) => Outcome::reply(
                    "checkout_pr_create_response",
                    json!({ "cwd": reply_cwd, "url": url, "number": number, "error": null, "requestId": request_id }),
                )
                .refreshing(reply_cwd),
                Err(err) => Outcome::reply(
                    "checkout_pr_create_response",
                    json!({ "cwd": reply_cwd, "url": null, "number": null, "error": checkout_error(&err), "requestId": request_id }),
                ),
            }
        }
        "checkout_pr_status_request" => pr_status(glab, &cwd, &reply_cwd, &request_id, ctx).await,
        "checkout_pr_merge_request" => {
            let method = message.get("mergeMethod")?.as_str()?;
            match merge(glab, &cwd, ctx, method).await {
                Ok(()) => Outcome::reply(
                    "checkout_pr_merge_response",
                    json!({ "cwd": reply_cwd, "success": true, "error": null, "requestId": request_id }),
                )
                .refreshing(reply_cwd),
                Err(e) => Outcome::reply(
                    "checkout_pr_merge_response",
                    json!({ "cwd": reply_cwd, "success": false, "error": checkout_error(&e), "requestId": request_id }),
                ),
            }
        }
        "checkout.forge.set_auto_merge.request" | "checkout.github.set_auto_merge.request" => {
            let response = kind.replace(".request", ".response");
            let enabled = message.get("enabled")?.as_bool()?;
            let method = message.get("mergeMethod").and_then(Value::as_str);
            match set_auto_merge(glab, &cwd, ctx, enabled, method).await {
                Ok(()) => Outcome::reply(
                    &response,
                    json!({ "cwd": reply_cwd, "enabled": enabled, "success": true, "error": null, "requestId": request_id }),
                )
                .refreshing(reply_cwd),
                Err(e) => Outcome::reply(
                    &response,
                    json!({ "cwd": reply_cwd, "enabled": enabled, "success": false, "error": checkout_error(&e), "requestId": request_id }),
                ),
            }
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::resolve::ForgeId;
    use super::*;
    use crate::workspaces::testutil::*;
    use std::path::{Path, PathBuf};

    /// A fake `glab`: `rules` are (substring of joined args, exit, stdout, stderr).
    struct FakeGlab {
        dir: PathBuf,
        bin: String,
    }

    impl FakeGlab {
        fn new(rules: &[(&str, i32, &str, &str)]) -> Self {
            let dir = temp_dir();
            let mut script = String::from("#!/bin/sh\nlog=\"$(dirname \"$0\")/args.log\"\nrec=\"\"\nfor a in \"$@\"; do rec=\"$rec$a$(printf '\\037')\"; done\nprintf '%s\\036' \"$rec\" >> \"$log\"\nall=\"$*\"\n");
            for (i, (needle, code, out, err)) in rules.iter().enumerate() {
                std::fs::write(dir.join(format!("out{i}")), out).unwrap();
                std::fs::write(dir.join(format!("err{i}")), err).unwrap();
                script.push_str(&format!(
                    "case \"$all\" in *'{needle}'*) cat \"$(dirname \"$0\")/out{i}\"; cat \"$(dirname \"$0\")/err{i}\" >&2; exit {code};; esac\n"
                ));
            }
            script.push_str("echo \"unexpected glab call: $all\" >&2\nexit 99\n");
            let bin = dir.join("glab");
            std::fs::write(&bin, script).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self {
                bin: bin.to_string_lossy().into_owned(),
                dir,
            }
        }

        fn calls(&self) -> Vec<Vec<String>> {
            std::fs::read_to_string(self.dir.join("args.log"))
                .unwrap_or_default()
                .split('\u{1e}')
                .filter(|l| !l.is_empty())
                .map(|l| {
                    l.split('\u{1f}')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .collect()
        }
    }

    fn gitlab_repo() -> PathBuf {
        let repo = temp_repo();
        sh(
            &repo,
            &["remote", "add", "origin", "git@gitlab.com:grp/sub/proj.git"],
        );
        repo
    }

    fn resolved() -> Resolved {
        Resolved {
            forge: ForgeId::GitLab,
            host: "gitlab.com".into(),
            remote_url: "git@gitlab.com:grp/sub/proj.git".into(),
        }
    }

    fn ctx() -> Ctx {
        Ctx::for_home(temp_dir())
    }

    fn msg(kind: &str, cwd: &Path, extra: Value) -> Value {
        let mut m = json!({ "type": kind, "cwd": cwd.to_string_lossy(), "requestId": "r1" });
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        m
    }

    async fn run_msg(m: &Value, glab: &FakeGlab) -> Outcome {
        handle_with(m, &ctx(), &resolved(), &glab.bin)
            .await
            .unwrap()
    }

    #[test]
    fn helpers_match_ts() {
        assert!(is_auth_failure_text("HTTP 401 Unauthorized"));
        assert!(is_auth_failure_text("You are Not Logged In"));
        assert!(!is_auth_failure_text("error 4012"));
        assert_eq!(
            extract_mr_url("Creating...\nhttps://gitlab.com/g/p/-/merge_requests/42\n"),
            Some("https://gitlab.com/g/p/-/merge_requests/42".into())
        );
        assert_eq!(extract_mr_url("no url"), None);
        assert_eq!(
            extract_project_path(Some("grp/sub/proj!12")),
            Some("grp/sub/proj".into())
        );
        assert_eq!(extract_project_path(Some("#3")), None);
        assert_eq!(normalize_job_status("waiting_for_resource"), "pending");
        assert_eq!(normalize_job_status("weird"), "unknown");
        let claimed = |kind: &str| supports(&json!({ "type": kind }));
        assert!(claimed("forge.search.request"));
        assert!(!claimed("github_search_request"));
        assert!(claimed("checkout_pr_status_request"));
        assert!(claimed("checkout_pr_merge_request"));
        assert!(claimed("checkout.github.set_auto_merge.request"));
        assert!(is_no_merge_request_text("No open merge requests found"));
        assert!(!is_no_merge_request_text("404 Not Found"));
    }

    #[tokio::test]
    async fn search_builds_args_merges_and_sorts() {
        let repo = gitlab_repo();
        let glab = FakeGlab::new(&[
            (
                "issue list",
                0,
                r#"[{"iid":1,"title":"Bug","web_url":"https://gitlab.com/grp/sub/proj/-/issues/1","state":"opened","description":null,"labels":["bug"],"updated_at":"2024-01-01T00:00:00Z","references":{"full":"grp/sub/proj#1"}}]"#,
                "",
            ),
            (
                "mr list",
                0,
                r#"[{"iid":2,"title":"Fix","web_url":"https://gitlab.com/grp/sub/proj/-/merge_requests/2","state":"merged","source_branch":"fix","target_branch":"main","updated_at":"2024-02-01T00:00:00Z","references":{"full":"grp/sub/proj!2"}}]"#,
                "",
            ),
        ]);
        let m = msg(
            "forge.search.request",
            &repo,
            json!({ "query": " fix ", "limit": 5 }),
        );
        let out = run_msg(&m, &glab).await;
        let p = payload(&out);
        assert_eq!(out.reply["message"]["type"], "forge.search.response");
        assert_eq!(p["authState"], "authenticated");
        assert_eq!(p["error"], Value::Null);
        let items = p["items"].as_array().unwrap();
        assert_eq!(items[0]["number"], 2);
        assert_eq!(items[0]["state"], "merged");
        assert_eq!(items[0]["kind"], "change_request");
        assert_eq!(items[0]["headRefName"], "fix");
        assert_eq!(items[0]["projectPath"], "grp/sub/proj");
        assert_eq!(items[0]["forge"], "gitlab");
        assert_eq!(items[1]["kind"], "issue");
        assert_eq!(items[1]["state"], "opened");
        assert_eq!(items[1]["baseRefName"], Value::Null);
        assert_eq!(items[1]["body"], Value::Null);
        let mut calls = glab.calls();
        calls.sort();
        assert_eq!(
            calls,
            vec![
                vec!["issue", "list", "-O", "json", "--search", "fix", "-P", "5"],
                vec!["mr", "list", "-F", "json", "--search", "fix", "-P", "5"],
            ]
        );
    }

    #[tokio::test]
    async fn search_auth_states_and_errors() {
        let repo = gitlab_repo();
        let glab = FakeGlab::new(&[("list", 1, "", "401 Unauthorized")]);
        let m = msg("forge.search.request", &repo, json!({ "query": "x" }));
        let p = payload(&run_msg(&m, &glab).await).clone();
        assert_eq!(p["authState"], "unauthenticated");
        assert_eq!(p["items"], json!([]));
        let missing = FakeGlab {
            dir: temp_dir(),
            bin: "/nonexistent/glab".into(),
        };
        let p = payload(&run_msg(&m, &missing).await).clone();
        assert_eq!(p["authState"], "cli_missing");
        let glab = FakeGlab::new(&[("mr list", 0, "not json", ""), ("issue list", 0, "[]", "")]);
        let p = payload(&run_msg(&m, &glab).await).clone();
        assert_eq!(p["authState"], "error");
        assert_eq!(
            p["error"],
            "GitLab CLI command failed: glab mr list -F json --search x"
        );
    }

    fn discussions(n: usize) -> String {
        let mut v = vec![
            json!({"id":"d1","individual_note":false,"notes":[
                {"id":11,"body":"inline","created_at":"2024-01-02T00:00:00Z","resolvable":true,"resolved":true,
                 "author":{"username":"amy","web_url":"https://gitlab.com/amy","avatar_url":null},
                 "position":{"new_path":"a.rs","new_line":10,"line_range":{"start":{"new_line":8},"end":{"new_line":10}}}},
                {"id":12,"body":"reply","created_at":"2024-01-03T00:00:00Z","author":{"name":"Bob"}}]}),
            json!({"id":"d2","individual_note":true,"notes":[
                {"id":13,"body":"general","created_at":"2024-01-01T00:00:00Z","resolvable":true,"resolved":false}]}),
            json!({"id":"d3","individual_note":true,"notes":[{"id":14,"system":true,"body":"approved"}]}),
        ];
        while v.len() < n {
            v.push(json!({"id": format!("x{}", v.len()), "individual_note": true, "notes": []}));
        }
        Value::Array(v).to_string()
    }

    const MR_VIEW: &str = r#"{"iid":7,"title":"T","web_url":"https://gitlab.com/grp/sub/proj/-/merge_requests/7","state":"opened","source_branch":"f","target_branch":"main","references":{"full":"grp/sub/proj!7"}}"#;

    #[tokio::test]
    async fn timeline_maps_notes_and_probes_truncation() {
        let repo = gitlab_repo();
        let full = discussions(100);
        let glab = FakeGlab::new(&[
            ("auth status", 0, "", ""),
            ("mr view", 0, MR_VIEW, ""),
            ("page=101", 0, "[]", ""),
            ("discussions?per_page=100", 0, &full, ""),
        ]);
        let m = msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 7, "repoOwner": "grp", "repoName": "proj" }),
        );
        let out = run_msg(&m, &glab).await;
        let p = payload(&out);
        assert_eq!(p["githubFeaturesEnabled"], true);
        assert_eq!(p["truncated"], false);
        assert_eq!(p["error"], Value::Null);
        let items = p["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["id"], "13");
        assert_eq!(items[0]["threadIsResolved"], false);
        assert!(items[0].get("threadId").is_none());
        assert_eq!(items[0]["author"], "unknown");
        assert_eq!(
            items[1],
            json!({"kind":"comment","id":"11","author":"amy","authorUrl":"https://gitlab.com/amy","avatarUrl":null,
                "body":"inline","createdAt":1704153600000i64,
                "url":"https://gitlab.com/grp/sub/proj/-/merge_requests/7#note_11","threadId":"d1",
                "location":{"path":"a.rs","line":10,"startLine":8,"threadId":"d1","isResolved":true}})
        );
        assert_eq!(items[2]["author"], "Bob");
        assert!(items[2].get("location").is_none());
        let calls = glab.calls();
        assert_eq!(calls[0], vec!["auth", "status", "--hostname", "gitlab.com"]);
        assert_eq!(calls[1], vec!["mr", "view", "7", "-F", "json"]);
        assert_eq!(
            calls[2],
            vec![
                "api",
                "projects/grp%2Fsub%2Fproj/merge_requests/7/discussions?per_page=100"
            ]
        );
        assert_eq!(
            calls[3],
            vec![
                "api",
                "projects/grp%2Fsub%2Fproj/merge_requests/7/discussions?per_page=1&page=101"
            ]
        );
    }

    #[tokio::test]
    async fn timeline_gate_and_errors() {
        let repo = gitlab_repo();
        let m = msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 7, "repoOwner": "grp", "repoName": "proj" }),
        );
        let glab = FakeGlab::new(&[("auth status", 1, "", "not logged in")]);
        let p = payload(&run_msg(&m, &glab).await).clone();
        assert_eq!(
            p,
            json!({ "cwd": repo.to_string_lossy(), "prNumber": 7, "items": [], "truncated": false,
                "error": { "kind": "unknown", "message": "GitLab CLI is unavailable or not authenticated" },
                "requestId": "r1", "githubFeaturesEnabled": false })
        );
        let glab = FakeGlab::new(&[
            ("auth status", 0, "", ""),
            ("mr view", 1, "", "404 Not Found"),
        ]);
        let p = payload(&run_msg(&m, &glab).await).clone();
        assert_eq!(
            p["error"],
            json!({ "kind": "not_found", "message": "404 Not Found" })
        );
        assert_eq!(p["githubFeaturesEnabled"], true);
        let bad = msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 0, "repoOwner": "grp", "repoName": "proj" }),
        );
        let p = payload(&run_msg(&bad, &glab).await).clone();
        assert_eq!(
            p["error"]["message"],
            "Pull request timeline request has invalid PR identity"
        );
    }

    #[tokio::test]
    async fn check_details_builds_pipeline_stages() {
        let repo = gitlab_repo();
        let glab = FakeGlab::new(&[(
            "ci get",
            0,
            r#"{"id":99,"status":"running","ref":"f","sha":"abc","web_url":"https://p/99","jobs":[
            {"id":3,"name":"deploy","stage":"deploy","status":"manual","allow_failure":true},
            {"id":2,"name":"test","stage":"test","status":"failed","allow_failure":false,"duration":4.5,"web_url":"https://j/2"},
            {"id":1,"name":"build","stage":"build","status":"success"}]}"#,
            "",
        )]);
        let m = msg(
            "checkout.forge.get_check_details.request",
            &repo,
            json!({ "checkRunId": 99, "changeRequestNumber": 7 }),
        );
        let out = run_msg(&m, &glab).await;
        assert_eq!(
            out.reply["message"]["type"],
            "checkout.forge.get_check_details.response"
        );
        let d = &payload(&out)["details"];
        assert_eq!(d["name"], "Pipeline (f)");
        assert_eq!(d["workflowRunId"], Value::Null);
        assert_eq!(d["pipeline"]["status"], "running");
        let stages = d["pipeline"]["stages"].as_array().unwrap();
        let names: Vec<_> = stages.iter().map(|s| s["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["build", "test", "deploy"]);
        assert_eq!(stages[1]["status"], "failed");
        assert_eq!(stages[1]["jobs"][0]["durationSeconds"], 4.5);
        assert_eq!(stages[2]["status"], "success");
        assert_eq!(stages[2]["jobs"][0]["status"], "manual");
        assert_eq!(
            glab.calls()[0],
            vec![
                "ci",
                "get",
                "--merge-request",
                "7",
                "--with-job-details",
                "-F",
                "json"
            ]
        );
        // Pipeline id path + command failure message.
        let glab = FakeGlab::new(&[("ci get", 1, "", "boom")]);
        let m = msg(
            "checkout.github.get_check_details.request",
            &repo,
            json!({ "checkRunId": 5 }),
        );
        let out = run_msg(&m, &glab).await;
        assert_eq!(
            payload(&out)["error"],
            json!({ "code": "UNKNOWN", "message": "GitLab CLI command failed: glab ci get --pipeline-id 5 --with-job-details -F json" })
        );
        let m = msg("checkout.forge.get_check_details.request", &repo, json!({}));
        let out = run_msg(&m, &glab).await;
        assert_eq!(
            payload(&out)["error"]["message"],
            "Check details request must address a check by checkRunId or workflowRunId"
        );
    }

    #[tokio::test]
    async fn pr_create_pushes_then_creates() {
        let repo = gitlab_repo();
        let bare = temp_dir().join("remote.git");
        sh(&repo, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        sh(
            &repo,
            &["config", "remote.origin.pushurl", bare.to_str().unwrap()],
        );
        sh(&repo, &["checkout", "-q", "-b", "feature"]);
        let glab = FakeGlab::new(&[(
            "mr create",
            0,
            "Creating merge request for feature into main\nhttps://gitlab.com/grp/sub/proj/-/merge_requests/12\n",
            "",
        )]);
        let m = msg(
            "checkout_pr_create_request",
            &repo,
            json!({ "title": " T ", "body": "B", "baseRef": "main" }),
        );
        let out = run_msg(&m, &glab).await;
        assert_eq!(
            payload(&out),
            &json!({ "cwd": repo.to_string_lossy(), "url": "https://gitlab.com/grp/sub/proj/-/merge_requests/12", "number": 12, "error": null, "requestId": "r1" })
        );
        assert_eq!(out.refresh.len(), 1);
        assert_eq!(
            glab.calls()[0],
            vec![
                "mr",
                "create",
                "--title",
                "T",
                "--description",
                "B",
                "--source-branch",
                "feature",
                "--target-branch",
                "main",
                "--yes"
            ]
        );
        let glab = FakeGlab::new(&[("mr create", 0, "done", "")]);
        let out = run_msg(&m, &glab).await;
        assert_eq!(
            payload(&out)["error"]["message"],
            "GitLab merge request was created but no URL was returned by glab"
        );
        assert!(out.refresh.is_empty());
    }
    fn feature_repo() -> PathBuf {
        let repo = gitlab_repo();
        sh(&repo, &["checkout", "-q", "-b", "feature"]);
        repo
    }

    fn mr_json(extra: Value) -> String {
        let mut v = json!({"iid":7,"title":"T","web_url":"https://gitlab.com/grp/sub/proj/-/merge_requests/7",
            "state":"opened","source_branch":"feature","target_branch":"main",
            "references":{"full":"grp/sub/proj!7"}});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v.to_string()
    }

    fn list_of(mr: &str) -> String {
        format!("[{mr}]")
    }

    #[tokio::test]
    async fn status_found_maps_mr_checks_and_facts() {
        let repo = feature_repo();
        let view = mr_json(json!({"detailed_merge_status":"mergeable","draft":false,
            "head_pipeline":{"id":99,"status":"success","web_url":"https://p/99"},
            "approvals_required":5,"approvals_given":1}));
        let glab = FakeGlab::new(&[
            ("mr list", 0, &list_of(&mr_json(json!({}))), ""),
            ("mr view 7", 0, &view, ""),
            (
                "/approvals",
                0,
                r#"{"approvals_required":2,"approved_by":[{},{}]}"#,
                "",
            ),
            (
                "ci get",
                0,
                r#"{"id":99,"status":"running","jobs":[
                {"id":2,"name":"deploy","stage":"deploy","status":"manual"},
                {"id":1,"name":"lint","stage":"test","status":"failed","allow_failure":true,"web_url":"https://j/1"}]}"#,
                "",
            ),
        ]);
        let m = msg("checkout_pr_status_request", &repo, json!({}));
        let out = run_msg(&m, &glab).await;
        assert_eq!(out.reply["message"]["type"], "checkout_pr_status_response");
        assert_eq!(
            payload(&out),
            &json!({
                "cwd": repo.to_string_lossy(),
                "status": {
                    "forge": "gitlab", "number": 7,
                    "url": "https://gitlab.com/grp/sub/proj/-/merge_requests/7", "title": "T",
                    "state": "open", "repoOwner": "grp", "repoName": "proj",
                    "baseRefName": "main", "headRefName": "feature", "isMerged": false,
                    "isDraft": false, "mergeable": "MERGEABLE",
                    "checks": [
                        {"name":"lint","status":"success","traits":["warning"],"url":"https://j/1","workflow":"test","checkRunId":1},
                        {"name":"deploy","status":"pending","traits":["manual","action_required"],"url":null,"workflow":"deploy","checkRunId":2},
                    ],
                    "checksStatus": "pending", "reviewDecision": null,
                    "projectPath": "grp/sub/proj",
                    "forgeSpecific": {
                        "forge": "gitlab", "detailedMergeStatus": "mergeable", "mergeStatus": null,
                        "hasConflicts": false, "blockingDiscussionsResolved": true,
                        "approvalsRequired": 2, "approvalsGiven": 2,
                        "pipelineStatus": "success", "pipelineId": 99, "pipelineUrl": "https://p/99",
                        "mergeWhenPipelineSucceeds": false,
                    },
                },
                "githubFeaturesEnabled": true, "authState": "authenticated", "forge": "gitlab",
                "error": null, "requestId": "r1",
            })
        );
        let calls = glab.calls();
        assert_eq!(
            calls[0],
            vec![
                "mr",
                "list",
                "--all",
                "--source-branch",
                "feature",
                "--order",
                "updated_at",
                "--sort",
                "desc",
                "--per-page",
                "100",
                "-F",
                "json"
            ]
        );
        assert_eq!(calls[1], vec!["mr", "view", "7", "-F", "json"]);
        assert!(calls.contains(&strs(&[
            "api",
            "projects/grp%2Fsub%2Fproj/merge_requests/7/approvals"
        ])));
        assert!(calls.contains(&strs(&[
            "ci",
            "get",
            "--merge-request",
            "7",
            "--with-job-details",
            "-F",
            "json"
        ])));
        assert!(out.refresh.is_empty());
    }

    #[tokio::test]
    async fn status_none_auth_missing_and_errors() {
        let repo = feature_repo();
        let m = msg("checkout_pr_status_request", &repo, json!({}));
        // A closed MR for another head SHA does not count; an open one on another branch neither.
        let closed = mr_json(json!({"state":"closed","sha":"deadbeef"}));
        let other = mr_json(json!({"source_branch":"other"}));
        let glab = FakeGlab::new(&[("mr list", 0, &format!("[{closed},{other}]"), "")]);
        let p = payload(&run_msg(&m, &glab).await).clone();
        assert_eq!(p["status"], Value::Null);
        assert_eq!(p["authState"], "authenticated");
        assert_eq!(p["error"], Value::Null);
        let glab = FakeGlab::new(&[("mr list", 1, "", "no open merge requests found")]);
        let p = payload(&run_msg(&m, &glab).await).clone();
        assert_eq!(
            (p["status"].clone(), p["error"].clone()),
            (Value::Null, Value::Null)
        );
        let glab = FakeGlab::new(&[("mr list", 1, "", "401 Unauthorized")]);
        let p = payload(&run_msg(&m, &glab).await).clone();
        assert_eq!(p["authState"], "unauthenticated");
        assert_eq!(p["githubFeaturesEnabled"], false);
        assert_eq!(p["forge"], "gitlab");
        let missing = FakeGlab {
            dir: temp_dir(),
            bin: "/nonexistent/glab".into(),
        };
        let p = payload(&run_msg(&m, &missing).await).clone();
        assert_eq!(p["authState"], "cli_missing");
        let glab = FakeGlab::new(&[("mr list", 1, "", "404 Project Not Found")]);
        let p = payload(&run_msg(&m, &glab).await).clone();
        assert_eq!(p["authState"], "authenticated");
        assert_eq!(p["githubFeaturesEnabled"], true);
        assert_eq!(
            p["error"],
            json!({ "code": "UNKNOWN", "message": "GitLab CLI command failed: glab mr list --all --source-branch feature --order updated_at --sort desc --per-page 100 -F json" })
        );
        // Pipeline command failure degrades; no head pipeline skips ci get entirely.
        let view = mr_json(
            json!({"head_pipeline":{"id":1,"status":"failed"},"merge_status":"can_be_merged"}),
        );
        let glab = FakeGlab::new(&[
            ("mr list", 0, &list_of(&mr_json(json!({}))), ""),
            ("mr view", 0, &view, ""),
            ("/approvals", 1, "", "404"),
            ("ci get", 1, "", "boom"),
        ]);
        let p = payload(&run_msg(&m, &glab).await).clone();
        assert_eq!(p["status"]["checks"], json!([]));
        assert_eq!(p["status"]["checksStatus"], "failure");
        assert_eq!(p["status"]["mergeable"], "MERGEABLE");
        assert_eq!(p["status"]["forgeSpecific"]["approvalsRequired"], 0);
    }

    fn merge_glab(view_extra: Value, extra_rules: &[(&str, i32, &str, &str)]) -> FakeGlab {
        let view = mr_json(view_extra);
        let list = list_of(&mr_json(json!({})));
        let mut rules: Vec<(&str, i32, &str, &str)> = vec![
            ("mr list", 0, Box::leak(list.into_boxed_str()), ""),
            ("mr view", 0, Box::leak(view.into_boxed_str()), ""),
            ("/approvals", 0, "{}", ""),
            ("ci get", 0, r#"{"id":1,"status":"running","jobs":[]}"#, ""),
        ];
        rules.extend_from_slice(extra_rules);
        FakeGlab::new(&rules)
    }

    #[tokio::test]
    async fn merge_guards_and_args() {
        let repo = feature_repo();
        let m = msg(
            "checkout_pr_merge_request",
            &repo,
            json!({ "mergeMethod": "squash" }),
        );
        let err = |glab: FakeGlab| {
            let m = m.clone();
            async move { payload(&run_msg(&m, &glab).await)["error"]["message"].clone() }
        };
        assert_eq!(
            err(FakeGlab::new(&[("mr list", 0, "[]", "")])).await,
            "Unable to determine current change request number for merge"
        );
        assert_eq!(
            err(merge_glab(
                json!({"detailed_merge_status":"not_approved"}),
                &[]
            ))
            .await,
            "GitLab does not report this merge request as ready for direct merge"
        );
        assert_eq!(
            err(merge_glab(
                json!({"detailed_merge_status":"mergeable","merge_when_pipeline_succeeds":true}),
                &[]
            ))
            .await,
            "Direct merge is not available because auto-merge is already enabled"
        );
        let glab = merge_glab(
            json!({"detailed_merge_status":"mergeable"}),
            &[("mr merge", 0, "", "")],
        );
        let out = run_msg(&m, &glab).await;
        assert_eq!(
            payload(&out),
            &json!({ "cwd": repo.to_string_lossy(), "success": true, "error": null, "requestId": "r1" })
        );
        assert_eq!(out.refresh.len(), 1);
        assert_eq!(
            glab.calls().last().unwrap(),
            &strs(&[
                "mr",
                "merge",
                "7",
                "--auto-merge=false",
                "--yes",
                "--squash"
            ])
        );
        let m = msg(
            "checkout_pr_merge_request",
            &repo,
            json!({ "mergeMethod": "merge" }),
        );
        let glab = merge_glab(
            json!({"merge_status":"can_be_merged"}),
            &[("mr merge", 1, "", "boom")],
        );
        let out = run_msg(&m, &glab).await;
        assert_eq!(
            payload(&out)["error"],
            json!({ "code": "UNKNOWN", "message": "GitLab CLI command failed: glab mr merge 7 --auto-merge=false --yes" })
        );
        assert!(out.refresh.is_empty());
    }

    #[tokio::test]
    async fn auto_merge_enable_and_disable() {
        let repo = feature_repo();
        let running = json!({"head_pipeline":{"id":1,"status":"running"}});
        let enable = msg(
            "checkout.forge.set_auto_merge.request",
            &repo,
            json!({ "enabled": true, "mergeMethod": "rebase" }),
        );
        let glab = merge_glab(running.clone(), &[("mr merge", 0, "", "")]);
        let out = run_msg(&enable, &glab).await;
        assert_eq!(
            out.reply["message"]["type"],
            "checkout.forge.set_auto_merge.response"
        );
        assert_eq!(
            payload(&out),
            &json!({ "cwd": repo.to_string_lossy(), "enabled": true, "success": true, "error": null, "requestId": "r1" })
        );
        assert_eq!(out.refresh.len(), 1);
        assert_eq!(
            glab.calls().last().unwrap(),
            &strs(&["mr", "merge", "7", "--auto-merge", "--yes", "--rebase"])
        );
        let glab = merge_glab(json!({"head_pipeline":{"id":1,"status":"success"}}), &[]);
        assert_eq!(
            payload(&run_msg(&enable, &glab).await)["error"]["message"],
            "GitLab auto-merge requires an in-progress pipeline; without one the merge would run immediately"
        );
        let glab = merge_glab(
            json!({"head_pipeline":{"id":1,"status":"running"},"merge_when_pipeline_succeeds":true}),
            &[],
        );
        assert_eq!(
            payload(&run_msg(&enable, &glab).await)["error"]["message"],
            "Auto-merge is already enabled for this merge request"
        );
        let no_method = msg(
            "checkout.github.set_auto_merge.request",
            &repo,
            json!({ "enabled": true }),
        );
        let out = run_msg(&no_method, &merge_glab(running.clone(), &[])).await;
        assert_eq!(
            out.reply["message"]["type"],
            "checkout.github.set_auto_merge.response"
        );
        assert_eq!(
            payload(&out)["error"]["message"],
            "mergeMethod is required when enabling auto-merge"
        );
        let disable = msg(
            "checkout.forge.set_auto_merge.request",
            &repo,
            json!({ "enabled": false }),
        );
        let glab = merge_glab(json!({}), &[("cancel_merge", 0, "{}", "")]);
        let out = run_msg(&disable, &glab).await;
        assert_eq!(payload(&out)["success"], true);
        assert_eq!(payload(&out)["enabled"], false);
        assert_eq!(out.refresh.len(), 1);
        assert_eq!(
            glab.calls().last().unwrap(),
            &strs(&[
                "api",
                "--method",
                "POST",
                "projects/:fullpath/merge_requests/7/cancel_merge_when_pipeline_succeeds"
            ])
        );
        let bad = msg(
            "checkout.forge.set_auto_merge.request",
            &repo,
            json!({ "enabled": false, "mergeMethod": "merge" }),
        );
        assert_eq!(
            payload(&run_msg(&bad, &merge_glab(json!({}), &[])).await)["error"]["message"],
            "mergeMethod is not allowed when disabling auto-merge"
        );
    }
}

/// `getPullRequestCheckoutTarget` (`PullRequestCheckoutTarget`'s JSON shape).
pub async fn checkout_target(cwd: &str, number: u64) -> Result<Value, String> {
    let mr = view_mr(&glab_bin(), cwd, number)
        .await
        .map_err(|e| e.to_string())?;
    let iid = mr["iid"].clone();
    let source = s(&mr, "source_branch").unwrap_or("").to_string();
    let (src, dst) = (&mr["source_project_id"], &mr["target_project_id"]);
    let cross = !src.is_null() && !dst.is_null() && src != dst;
    Ok(json!({
        "number": iid,
        "baseRefName": s(&mr, "target_branch").unwrap_or(""),
        "headRefName": source,
        "checkoutRefs": [
            { "remoteName": "origin", "remoteRef": format!("refs/merge-requests/{iid}/head") },
            { "remoteName": "origin", "remoteRef": format!("refs/heads/{source}") },
        ],
        "headOwnerLogin": null, "headRepositorySshUrl": null, "headRepositoryUrl": null,
        "isCrossRepository": cross,
    }))
}
