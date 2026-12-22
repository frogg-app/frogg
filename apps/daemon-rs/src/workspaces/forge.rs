//! Forge / PR RPCs for GitHub.com checkouts, ported from `checkout-session.ts`
//! (`handleCheckoutPrCreateRequest`, `handlePullRequestTimelineRequest`,
//! `handleCheckoutForgeGetCheckDetailsRequest`, `handleCheckoutCiGetJobLogTailRequest`,
//! `handleCheckoutCiDownloadJobLogRequest`, `handleForgeSearchRequest`) and the
//! GitHub adapter in `services/github-service.ts` / `services/ci/github-actions.ts`.
//!
//! The forge is decided synchronously in `claims` (`resolve.rs`): github.com, ssh
//! aliases of it and probed GitHub Enterprise hosts are served here, every `gh`
//! call carrying `GH_HOST` for Enterprise; GitLab and the Gitea family go to
//! their adapters. Without a forge (no `origin`, a plain folder, a host no CLI knows)
//! the answer is `no_remote`.
//!
//! PR status / merge / auto-merge live in `forge/pr.rs`, CI run listing in `forge/ci.rs`.
//!
//! `checkout_pr_create_request` without a title or a body stays with Node when there is a
//! worker, unless native agents are on (`git_metadata.rs` then writes the text first).

pub mod batch;
mod ci;
pub mod ci_watch;
pub(super) mod gitea;
pub(super) mod gitlab;
mod jenkins;
mod pr;
pub mod repo_search;
pub mod resolve;

use super::git::{self, checkout_error, Ctx};
use super::{has_str, opt_is, Outcome};
use futures_util::{future::BoxFuture, StreamExt};
use resolve::{ForgeId, Resolution};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Checkouts looked up by themselves at once.
const PARALLEL_POLLS: usize = 4;
const GH_TIMEOUT: Duration = Duration::from_millis(30_000);
const GITHUB_HOSTS: [&str; 2] = ["github.com", "ssh.github.com"];
const CHECK_ANNOTATION_PAGE_MAX: usize = 20;
const CHECK_LOG_TAIL_MAX_LINES: usize = 200;
const CHECK_LOG_TAIL_MAX_BYTES: usize = 16 * 1024;
const ACTIONS_JOB_PAGE_MAX: usize = 100;
const FAILED_CHECK_JOB_LIMIT: usize = 5;
const LOG_TAIL_DEFAULT: u64 = 60;
const LOG_TAIL_MAX: u64 = 500;
const JOB_ID_PREFIX: &str = "githubActions:job:";

/// The `gh` binary: `FROGG_RS_GH_BIN` (tests), else `gh` from PATH.
pub fn gh_bin() -> String {
    std::env::var("FROGG_RS_GH_BIN").unwrap_or_else(|_| "gh".into())
}

tokio::task_local! {
    /// The GitHub Enterprise host of the checkout being served: every `gh` call in
    /// the task carries it as `GH_HOST` (`resolveGitHubEnterpriseHost` + `run`).
    static GH_HOST: Option<String>;
}

fn enterprise_host() -> Option<String> {
    GH_HOST.try_with(Clone::clone).ok().flatten()
}

// ---------------------------------------------------------------------------
// Claiming

pub fn claims(message: &Value) -> bool {
    if !has_str(message, "requestId") || !has_str(message, "cwd") {
        return false;
    }
    let shape_ok = match message.get("type").and_then(Value::as_str) {
        Some("checkout_pr_create_request") => {
            // Missing title or body: an LLM writes it (`git_metadata.rs`, native agents), or Node.
            let non_empty = |k: &str| {
                message
                    .get(k)
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
            };
            (crate::standalone::active() || (non_empty("title") && non_empty("body")))
                && opt_is(message, "baseRef", Value::is_string)
        }
        Some("pull_request_timeline_request") => {
            message.get("prNumber").is_some_and(Value::is_number)
                && has_str(message, "repoOwner")
                && has_str(message, "repoName")
        }
        Some("checkout.forge.get_check_details.request")
        | Some("checkout.github.get_check_details.request") => {
            let pos_int = |v: &Value| v.as_u64().is_some_and(|n| n > 0);
            let seg = |v: &Value| v.as_str().is_some_and(is_repo_segment);
            opt_is(message, "repoOwner", seg)
                && opt_is(message, "repoName", seg)
                && opt_is(message, "checkRunId", pos_int)
                && opt_is(message, "workflowRunId", pos_int)
                && opt_is(message, "changeRequestNumber", pos_int)
        }
        Some("checkout.ci.get_job_log_tail.request") => {
            has_str(message, "jobId")
                && opt_is(message, "lines", |v| v.as_u64().is_some_and(|n| n > 0))
        }
        Some("checkout.ci.download_job_log.request") => {
            has_str(message, "jobId") && opt_is(message, "jobName", Value::is_string)
        }
        Some("checkout_pr_status_request") => true,
        Some("checkout_pr_merge_request") => matches!(
            message.get("mergeMethod").and_then(Value::as_str),
            Some("merge" | "squash" | "rebase")
        ),
        Some("checkout.forge.set_auto_merge.request")
        | Some("checkout.github.set_auto_merge.request") => {
            message.get("enabled").is_some_and(Value::is_boolean)
                && opt_is(message, "mergeMethod", |v| {
                    matches!(v.as_str(), Some("merge" | "squash" | "rebase"))
                })
        }
        Some("checkout.ci.list_runs.request") => true,
        Some("forge.search.request") | Some("github_search_request") => {
            has_str(message, "query")
                && opt_is(message, "limit", |v| {
                    v.as_u64().is_some_and(|n| (1..=50).contains(&n))
                })
                && opt_is(message, "kinds", |v| {
                    v.as_array().is_some_and(|a| {
                        a.iter().all(|k| {
                            matches!(
                                k.as_str(),
                                Some(
                                    "issue"
                                        | "change_request"
                                        | "github-issue"
                                        | "github-pr"
                                        | "pr"
                                )
                            )
                        })
                    })
                })
        }
        _ => false,
    };
    if !shape_ok {
        return false;
    }
    let cwd = git::expand_tilde(message["cwd"].as_str().unwrap_or_default());
    let kind = message["type"].as_str().unwrap_or_default();
    match resolve::resolve_sync(Path::new(&cwd)) {
        // github.com, an ssh alias of it, or a probed GitHub Enterprise host.
        Resolution::Known(r) if r.forge == ForgeId::GitHub => true,
        Resolution::Known(r) => {
            forge_neutral(kind)
                || kind == "github_search_request"
                || match r.forge {
                    ForgeId::GitLab => gitlab::supports(message),
                    _ => gitea::supports(message),
                }
        }
        // `handle` waits for a host's probe, then answers for its forge or as `no_remote`.
        Resolution::NoRemote | Resolution::Unknown => true,
    }
}

/// RPCs whose answer for a non-GitHub checkout does not depend on the forge:
/// CI listing is Jenkins-only there, and job logs are GitHub Actions only.
fn forge_neutral(kind: &str) -> bool {
    matches!(
        kind,
        "checkout.ci.list_runs.request"
            | "checkout.ci.get_job_log_tail.request"
            | "checkout.ci.download_job_log.request"
    )
}

pub(super) fn is_repo_segment(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// `remote.origin.url` read straight from the repo's config file, so `claims`
/// can stay synchronous. None when anything is unusual (Node then decides).
pub fn origin_url_sync(cwd: &Path) -> Option<String> {
    let mut dir = Some(cwd);
    let git_path = loop {
        let d = dir?;
        let candidate = d.join(".git");
        if candidate.exists() {
            break candidate;
        }
        dir = d.parent();
    };
    let git_dir = if git_path.is_file() {
        let text = std::fs::read_to_string(&git_path).ok()?;
        let raw = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("gitdir:"))?;
        let raw = PathBuf::from(raw.trim());
        if raw.is_absolute() {
            raw
        } else {
            git_path.parent()?.join(raw)
        }
    } else {
        git_path
    };
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => {
            let raw = PathBuf::from(text.trim());
            if raw.is_absolute() {
                raw
            } else {
                git_dir.join(raw)
            }
        }
        Err(_) => git_dir,
    };
    let config = std::fs::read_to_string(common.join("config")).ok()?;
    parse_origin_url(&config)
}

fn parse_origin_url(config: &str) -> Option<String> {
    let mut in_origin = false;
    let mut url = None;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            let header = line.trim_start_matches('[').split(']').next().unwrap_or("");
            let (section, sub) = header
                .split_once(char::is_whitespace)
                .unwrap_or((header, ""));
            in_origin = section.eq_ignore_ascii_case("remote") && sub.trim() == "\"origin\"";
            continue;
        }
        if !in_origin {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if key.trim().eq_ignore_ascii_case("url") {
                let v = value.trim().trim_matches('"').to_string();
                // `git config --get` answers the last value.
                url = (!v.is_empty()).then_some(v);
            }
        }
    }
    url
}

/// Port of `parseGitRemoteLocation(...).host`, enough to recognise GitHub cloud.
pub fn remote_host_and_path(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    let (host, path) = if !url.contains("://") {
        let (user_host, path) = url.split_once(':')?;
        let (_, host) = user_host.split_once('@')?;
        (host.to_string(), path.to_string())
    } else {
        let (scheme, rest) = url.split_once("://")?;
        if !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "https" | "http" | "ssh"
        ) {
            return None;
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host_port = authority.rsplit('@').next()?;
        let host = host_port.split(':').next()?;
        (host.to_string(), path.to_string())
    };
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let mut path = path.trim().trim_matches('/').to_string();
    if let Some(p) = path.strip_suffix(".git") {
        path = p.to_string();
    }
    (!host.is_empty() && !path.is_empty()).then_some((host, path))
}

#[cfg(test)]
fn is_github_cloud_remote(url: &str) -> bool {
    remote_host_and_path(url).is_some_and(|(h, _)| GITHUB_HOSTS.contains(&h.as_str()))
}

/// `parseGitHubRemoteUrl(...).repo`.
fn github_slug(url: &str) -> Option<String> {
    let (host, path) = remote_host_and_path(url)?;
    if !GITHUB_HOSTS.contains(&host.as_str()) {
        return None;
    }
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    (segs.len() == 2).then(|| format!("{}/{}", segs[0], segs[1]))
}

// ---------------------------------------------------------------------------
// gh runner (port of `createForgeCliRunner` for gh)

#[derive(Debug)]
pub enum GhError {
    Missing,
    Auth { stderr: String },
    Command { args: Vec<String>, stderr: String },
}

impl std::fmt::Display for GhError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GhError::Missing => f.write_str("GitHub CLI (gh) is not installed or not in PATH"),
            GhError::Auth { .. } => f.write_str("GitHub CLI authentication failed"),
            GhError::Command { args, .. } => {
                write!(f, "GitHub CLI command failed: gh {}", args.join(" "))
            }
        }
    }
}
impl std::error::Error for GhError {}

fn is_auth_failure_text(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "gh auth login",
        "not logged into any github hosts",
        "authentication failed",
        "authentication required",
        "bad credentials",
        "http 401",
    ]
    .iter()
    .any(|n| t.contains(n))
}

fn command_error(args: &[&str], stderr: String) -> GhError {
    GhError::Command {
        args: args.iter().map(|s| s.to_string()).collect(),
        stderr,
    }
}

/// Runs `gh args` in `cwd`; stdout trimmed.
pub async fn gh_run(
    gh: &str,
    cwd: &str,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<String, GhError> {
    match gh_output(gh, cwd, args, env).await {
        (stdout, None) => Ok(stdout),
        (_, Some(error)) => Err(error),
    }
}

/// [`gh_run`] with what a failed run still printed.
async fn gh_output(
    gh: &str,
    cwd: &str,
    args: &[&str],
    env: &[(&str, &str)],
) -> (String, Option<GhError>) {
    let mut cmd = crate::command::tool(gh);
    cmd.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(host) = enterprise_host() {
        cmd.env("GH_HOST", host);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let output = match tokio::time::timeout(GH_TIMEOUT, cmd.output()).await {
        Err(_) => {
            let error = command_error(
                args,
                format!(
                    "gh was terminated before completing (timed out after {}ms or exceeded the output limit)",
                    GH_TIMEOUT.as_millis()
                ),
            );
            return (String::new(), Some(error));
        }
        Ok(Err(e)) => {
            let error = match e.kind() {
                std::io::ErrorKind::NotFound => GhError::Missing,
                _ => command_error(args, e.to_string()),
            };
            return (String::new(), Some(error));
        }
        Ok(Ok(o)) => o,
    };
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        return (stdout, None);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let message = format!("Command failed: gh {}\n{stderr}", args.join(" "));
    if is_auth_failure_text(&stderr) || is_auth_failure_text(&message) {
        return (stdout, Some(GhError::Auth { stderr }));
    }
    let text = if stderr.is_empty() { message } else { stderr };
    (stdout, Some(command_error(args, text)))
}

/// `runGhJson`: empty stdout becomes `fallback`; invalid JSON is a command error.
async fn gh_json(gh: &str, cwd: &str, args: &[&str], fallback: &str) -> Result<Value, GhError> {
    let stdout = gh_run(gh, cwd, args, &[]).await?;
    let text = if stdout.is_empty() {
        fallback.to_string()
    } else {
        stdout
    };
    serde_json::from_str(&text).map_err(|_| {
        command_error(
            args,
            format!("gh did not return valid JSON ({} bytes)", text.len()),
        )
    })
}

fn schema_error(args: &[&str], what: &str) -> GhError {
    command_error(
        args,
        format!("gh JSON did not match the expected schema: {what}"),
    )
}

// ---------------------------------------------------------------------------
// Dispatch

pub async fn handle(message: &Value, ctx: &Ctx, gh: &str) -> Option<Outcome> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let reply_cwd = message.get("cwd")?.as_str()?.to_string();
    let cwd = git::expand_tilde(&reply_cwd);
    // The legacy search is GitHub's by definition, whatever the checkout's forge.
    let legacy_search = kind == "github_search_request";
    let resolution = resolve::resolve(Path::new(&cwd)).await;
    let empty = |k: &str| message[k].as_str().is_none_or(|t| t.trim().is_empty());
    if kind == "checkout_pr_create_request"
        && matches!(resolution, Resolution::Known(_))
        && (empty("title") || empty("body"))
    {
        // Native agents are off, so nothing could write it.
        return Some(Outcome::reply(
            "checkout_pr_create_response",
            json!({ "cwd": reply_cwd, "url": null, "number": null,
                "error": { "code": "UNKNOWN", "message": "Enter a title and a description" },
                "requestId": request_id }),
        ));
    }
    let host = match resolution {
        Resolution::Known(r) if r.forge != ForgeId::GitHub && !legacy_search => {
            if forge_neutral(kind) {
                return Some(non_github(kind, message, &cwd, &reply_cwd, &request_id).await);
            }
            return match r.forge {
                ForgeId::GitLab => gitlab::handle(message, ctx, &r).await,
                _ => gitea::handle(message, ctx, &r).await,
            };
        }
        Resolution::NoRemote | Resolution::Unknown if !legacy_search => {
            return Some(no_remote(kind, message, &cwd, &reply_cwd, &request_id).await)
        }
        Resolution::Known(r)
            if r.forge == ForgeId::GitHub && !GITHUB_HOSTS.contains(&r.host.as_str()) =>
        {
            Some(r.host)
        }
        _ => None,
    };
    GH_HOST
        .scope(
            host,
            handle_github(kind, message, ctx, gh, cwd, reply_cwd, request_id),
        )
        .await
}

/// The background poll of `polls`' pull requests; `report` gets the `forge` half of each runtime
/// snapshot, or None when there is no news. GitHub checkouts share their queries ([`batch`]).
pub async fn poll_pull_requests(
    polls: Vec<batch::Poll>,
    ctx: &Ctx,
    gh: &str,
    report: &(dyn Fn(&str, Option<Value>) + Sync),
) {
    let mut github: std::collections::HashMap<Option<String>, Vec<batch::Poll>> =
        Default::default();
    let mut others = Vec::new();
    for poll in polls {
        // A host not seen before is recognised while its first poll waits for that.
        match resolve::resolve_sync(Path::new(&poll.cwd)) {
            Resolution::Known(r) if r.forge == ForgeId::GitHub => {
                let host = Some(r.host).filter(|h| !GITHUB_HOSTS.contains(&h.as_str()));
                github.entry(host).or_default().push(poll);
            }
            _ => others.push(poll.cwd),
        }
    }
    let settle = |cwd: &str, state: Option<pr::ForgeState>| {
        report(cwd, state.as_ref().map(pr::runtime_half));
    };
    let mut batches: Vec<BoxFuture<'_, ()>> = Vec::new();
    for (host, polls) in github {
        batches.push(Box::pin(batch::poll(gh, ctx, host, polls, &settle)));
    }
    let batches = futures_util::future::join_all(batches);
    let mut singles: Vec<BoxFuture<'_, ()>> = Vec::new();
    for cwd in others {
        singles.push(Box::pin(async move {
            let half = runtime_half(&cwd, ctx, gh).await;
            report(&cwd, Some(half));
        }));
    }
    tokio::join!(batches, run_some(singles));
}

/// Runs `all`, [`PARALLEL_POLLS`] at a time.
async fn run_some(all: Vec<BoxFuture<'_, ()>>) {
    let mut running = futures_util::stream::iter(all).buffer_unordered(PARALLEL_POLLS);
    while running.next().await.is_some() {}
}

/// The `forge` half of `cwd`'s runtime snapshot, asked for by itself.
async fn runtime_half(cwd: &str, ctx: &Ctx, gh: &str) -> Value {
    let request = json!({ "type": "checkout_pr_status_request", "cwd": cwd,
        "requestId": format!("{}git-runtime", super::INTERNAL_REQUEST_PREFIX) });
    let Some(out) = handle(&request, ctx, gh).await else {
        return json!({ "featuresEnabled": false, "pullRequest": null, "error": null });
    };
    let p = &out.reply["message"]["payload"];
    let mut half = json!({
        "featuresEnabled": p["githubFeaturesEnabled"] == true,
        "pullRequest": p["status"].clone(),
        "error": p["error"]["message"].as_str().map(|m| json!({ "message": m })),
    });
    if let Some(name) = p["forge"].as_str() {
        half["forge"] = json!(name);
    }
    half
}

/// Whether the checkout has no forge to serve it.
pub async fn lacks_forge(cwd: &str) -> bool {
    matches!(
        resolve::resolve(Path::new(&git::expand_tilde(cwd))).await,
        Resolution::NoRemote | Resolution::Unknown
    )
}

async fn handle_github(
    kind: &str,
    message: &Value,
    ctx: &Ctx,
    gh: &str,
    cwd: String,
    reply_cwd: String,
    request_id: String,
) -> Option<Outcome> {
    Some(match kind {
        "checkout_pr_create_request" => {
            let title = message.get("title")?.as_str()?.trim().to_string();
            let body = message.get("body")?.as_str()?.trim().to_string();
            let base = message.get("baseRef").and_then(Value::as_str);
            match create_pull_request(gh, &cwd, ctx, &title, &body, base).await {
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
        "checkout_pr_status_request" => pr::pr_status(gh, &cwd, &reply_cwd, &request_id, ctx).await,
        "checkout_pr_merge_request" => {
            let method = message.get("mergeMethod")?.as_str()?;
            pr::pr_merge(gh, &cwd, &reply_cwd, &request_id, ctx, method).await
        }
        "checkout.forge.set_auto_merge.request" | "checkout.github.set_auto_merge.request" => {
            let enabled = message.get("enabled")?.as_bool()?;
            let method = message.get("mergeMethod").and_then(Value::as_str);
            let response = kind.replace(".request", ".response");
            pr::auto_merge(
                gh,
                &cwd,
                &reply_cwd,
                &request_id,
                ctx,
                &response,
                enabled,
                method,
            )
            .await
        }
        "checkout.ci.list_runs.request" => {
            ci::list_runs(Some(gh), &cwd, &reply_cwd, &request_id).await
        }
        "pull_request_timeline_request" => Outcome::reply(
            "pull_request_timeline_response",
            timeline(gh, &cwd, &reply_cwd, &request_id, message).await,
        ),
        "checkout.forge.get_check_details.request"
        | "checkout.github.get_check_details.request" => {
            let response = kind.replace(".request", ".response");
            let payload = match check_details(gh, &cwd, message).await {
                Ok(details) => {
                    json!({ "cwd": reply_cwd, "success": true, "details": details, "error": null, "requestId": request_id })
                }
                Err(err) => json!({ "cwd": reply_cwd, "success": false, "details": null,
                    "error": { "code": "UNKNOWN", "message": err.to_string() }, "requestId": request_id }),
            };
            Outcome::reply(&response, payload)
        }
        "checkout.ci.get_job_log_tail.request" => {
            let job_id = message.get("jobId")?.as_str()?.to_string();
            let lines = message.get("lines").and_then(Value::as_u64);
            let result = match parse_job_id(&job_id) {
                None => Err(anyhow::anyhow!(
                    "Logs are only available for GitHub Actions jobs"
                )),
                Some(id) => fetch_job_log(gh, &cwd, id)
                    .await
                    .map(|t| tail_lines(&t, lines)),
            };
            let payload = match result {
                Ok(lines) => {
                    json!({ "cwd": reply_cwd, "jobId": job_id, "lines": lines, "error": null, "requestId": request_id })
                }
                Err(err) => json!({ "cwd": reply_cwd, "jobId": job_id, "lines": [],
                    "error": { "code": "UNKNOWN", "message": err.to_string() }, "requestId": request_id }),
            };
            Outcome::reply("checkout.ci.get_job_log_tail.response", payload)
        }
        "checkout.ci.download_job_log.request" => {
            let job_id = message.get("jobId")?.as_str()?.to_string();
            let job_name = message
                .get("jobName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let result = match parse_job_id(&job_id) {
                None => Err(anyhow::anyhow!(
                    "Logs can only be attached for GitHub Actions jobs"
                )),
                Some(id) => match fetch_job_log(gh, &cwd, id).await {
                    Ok(text) => {
                        save_ci_job_log(&ctx.home, &id.to_string(), job_name, &text, now_ms())
                    }
                    Err(e) => Err(e),
                },
            };
            let payload = match result {
                Ok(file) => {
                    json!({ "cwd": reply_cwd, "jobId": job_id, "file": file, "error": null, "requestId": request_id })
                }
                Err(err) => json!({ "cwd": reply_cwd, "jobId": job_id, "file": null,
                    "error": { "code": "UNKNOWN", "message": err.to_string() }, "requestId": request_id }),
            };
            Outcome::reply("checkout.ci.download_job_log.response", payload)
        }
        "forge.search.request" | "github_search_request" => {
            let legacy = kind == "github_search_request";
            let query = message.get("query")?.as_str()?;
            let limit = message.get("limit").and_then(Value::as_u64).unwrap_or(20);
            let kinds = normalize_search_kinds(message.get("kinds"));
            let result = search(gh, &cwd, query, limit, &kinds).await;
            let items: Vec<Value> = result
                .items
                .into_iter()
                .map(|mut item| {
                    item["forge"] = json!("github");
                    if legacy && item["kind"] == "change_request" {
                        item["kind"] = json!("pr");
                    }
                    item
                })
                .collect();
            if legacy {
                Outcome::reply(
                    "github_search_response",
                    json!({ "items": items, "featuresEnabled": result.features_enabled, "authState": result.auth_state,
                        "githubFeaturesEnabled": result.features_enabled, "error": null, "requestId": request_id }),
                )
            } else {
                Outcome::reply(
                    "forge.search.response",
                    json!({ "items": items, "authState": result.auth_state, "error": null, "requestId": request_id }),
                )
            }
        }
        _ => return None,
    })
}

/// A checkout whose forge is not GitHub: CI lists Jenkins only and job logs
/// are refused the way `checkout-session.ts` refuses them.
async fn non_github(
    kind: &str,
    message: &Value,
    cwd: &str,
    reply_cwd: &str,
    request_id: &str,
) -> Outcome {
    if kind == "checkout.ci.list_runs.request" {
        return ci::list_runs(None, cwd, reply_cwd, request_id).await;
    }
    let job_id = message["jobId"].as_str().unwrap_or_default();
    let tail = kind == "checkout.ci.get_job_log_tail.request";
    let msg = match (parse_job_id(job_id), tail) {
        (None, true) => "Logs are only available for GitHub Actions jobs",
        (None, false) => "Logs can only be attached for GitHub Actions jobs",
        (Some(_), _) => "This checkout has no GitHub remote to read job logs from",
    };
    let error = json!({ "code": "UNKNOWN", "message": msg });
    if tail {
        Outcome::reply(
            "checkout.ci.get_job_log_tail.response",
            json!({ "cwd": reply_cwd, "jobId": job_id, "lines": [], "error": error, "requestId": request_id }),
        )
    } else {
        Outcome::reply(
            "checkout.ci.download_job_log.response",
            json!({ "cwd": reply_cwd, "jobId": job_id, "file": null, "error": error, "requestId": request_id }),
        )
    }
}

/// A checkout without a forge: `resolveForgeService` is null.
async fn no_remote(
    kind: &str,
    message: &Value,
    cwd: &str,
    reply_cwd: &str,
    request_id: &str,
) -> Outcome {
    match kind {
        "forge.search.request" => Outcome::reply(
            "forge.search.response",
            json!({ "items": [], "authState": "no_remote", "error": null, "requestId": request_id }),
        ),
        "pull_request_timeline_request" => {
            let pr = message.get("prNumber").cloned().unwrap_or(Value::Null);
            let valid = pr.as_u64().is_some_and(|n| n > 0)
                && ["repoOwner", "repoName"]
                    .iter()
                    .all(|k| message[*k].as_str().is_some_and(is_repo_segment));
            let payload = if valid {
                json!({ "cwd": reply_cwd, "prNumber": pr, "items": [], "truncated": false,
                    "error": { "kind": "unknown", "message": "No supported forge remote is configured for this workspace" },
                    "requestId": request_id, "githubFeaturesEnabled": false, "authState": "no_remote" })
            } else {
                invalid_timeline_identity(reply_cwd, pr, request_id)
            };
            Outcome::reply("pull_request_timeline_response", payload)
        }
        "checkout_pr_status_request" => Outcome::reply(
            "checkout_pr_status_response",
            json!({ "cwd": reply_cwd, "status": null, "githubFeaturesEnabled": false,
                "authState": "no_remote", "error": null, "requestId": request_id }),
        ),
        "checkout_pr_create_request" => Outcome::reply(
            "checkout_pr_create_response",
            json!({ "cwd": reply_cwd, "url": null, "number": null,
                "error": { "code": "UNKNOWN", "message": no_forge(reply_cwd) },
                "requestId": request_id }),
        ),
        "checkout_pr_merge_request" => Outcome::reply(
            "checkout_pr_merge_response",
            json!({ "cwd": reply_cwd, "success": false,
                "error": { "code": "UNKNOWN", "message": no_forge(reply_cwd) },
                "requestId": request_id }),
        ),
        "checkout.forge.set_auto_merge.request" | "checkout.github.set_auto_merge.request" => {
            Outcome::reply(
                &kind.replace(".request", ".response"),
                json!({ "cwd": reply_cwd, "enabled": message["enabled"], "success": false,
                    "error": { "code": "UNKNOWN", "message": no_forge(reply_cwd) },
                    "requestId": request_id }),
            )
        }
        "checkout.forge.get_check_details.request"
        | "checkout.github.get_check_details.request" => {
            let addressed = ["checkRunId", "workflowRunId"]
                .iter()
                .any(|k| message.get(*k).is_some());
            let error = if addressed {
                no_forge(reply_cwd)
            } else {
                "Check details request must address a check by checkRunId or workflowRunId".into()
            };
            Outcome::reply(
                &kind.replace(".request", ".response"),
                json!({ "cwd": reply_cwd, "success": false, "details": null,
                    "error": { "code": "UNKNOWN", "message": error }, "requestId": request_id }),
            )
        }
        _ => non_github(kind, message, cwd, reply_cwd, request_id).await,
    }
}

/// `NoResolvedForgeServiceError`.
fn no_forge(cwd: &str) -> String {
    format!("No supported forge remote is configured for {cwd}")
}

/// `isValidPullRequestTimelineIdentity` failure reply.
pub(crate) fn invalid_timeline_identity(reply_cwd: &str, pr: Value, request_id: &str) -> Value {
    json!({ "cwd": reply_cwd, "prNumber": pr, "items": [], "truncated": false,
        "error": { "kind": "unknown", "message": "Pull request timeline request has invalid PR identity" },
        "requestId": request_id, "githubFeaturesEnabled": true })
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// PR create (`createPullRequest` in checkout-git.ts + the GitHub adapter)

async fn create_pull_request(
    gh: &str,
    cwd: &str,
    ctx: &Ctx,
    title: &str,
    body: &str,
    requested_base: Option<&str>,
) -> anyhow::Result<(String, Value)> {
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

    let mut slug = git::origin_url(cwd).await.and_then(|u| github_slug(&u));
    if slug.is_none() {
        let args = ["repo", "view", "--json", "owner,name,parent"];
        match gh_json(gh, cwd, &args, "{}").await {
            Ok(v) => {
                let owner = v
                    .pointer("/owner/login")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let name = v
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                if let (Some(o), Some(n)) = (owner, name) {
                    slug = Some(format!("{o}/{n}"));
                }
            }
            Err(e @ (GhError::Missing | GhError::Auth { .. })) => return Err(e.into()),
            Err(_) => {}
        }
    }
    let Some(slug) = slug else {
        anyhow::bail!("Unable to resolve GitHub repository for pull request creation");
    };
    let path = format!("repos/{slug}/pulls");
    let (t, h, b) = (
        format!("title={title}"),
        format!("head={head}"),
        format!("base={base}"),
    );
    let body_arg = format!("body={body}");
    let mut args: Vec<&str> = vec!["api", "-X", "POST", &path, "-f", &t, "-f", &h, "-f", &b];
    if !body.is_empty() {
        args.extend(["-f", body_arg.as_str()]);
    }
    let parsed = gh_json(gh, cwd, &args, "{}").await?;
    match (
        parsed.get("url").and_then(Value::as_str),
        parsed.get("number").filter(|v| v.is_number()),
    ) {
        (Some(url), Some(number)) => Ok((url.to_string(), number.clone())),
        _ => Err(schema_error(&args, "expected { url: string, number: number }").into()),
    }
}

// ---------------------------------------------------------------------------
// Timeline

const PULL_REQUEST_TIMELINE_QUERY: &str = "
query PullRequestTimeline($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      number
      reviews(first: 100) {
        nodes {
          id
          state
          body
          bodyHTML
          url
          submittedAt
          author {
            login
            url
            avatarUrl
          }
        }
        pageInfo {
          hasNextPage
        }
      }
      comments(first: 100) {
        nodes {
          id
          body
          bodyHTML
          url
          createdAt
          author {
            login
            url
            avatarUrl
          }
        }
        pageInfo {
          hasNextPage
        }
      }
      reviewThreads(first: 100) {
        nodes {
          id
          path
          line
          startLine
          isResolved
          isOutdated
          comments(first: 100) {
            nodes {
              id
              body
              bodyHTML
              url
              createdAt
              author {
                login
                url
                avatarUrl
              }
              pullRequestReview {
                id
              }
            }
            pageInfo {
              hasNextPage
            }
          }
        }
        pageInfo {
          hasNextPage
        }
      }
    }
  }
}";

async fn timeline(
    gh: &str,
    cwd: &str,
    reply_cwd: &str,
    request_id: &str,
    message: &Value,
) -> Value {
    let pr_number = message["prNumber"].clone();
    let owner = message["repoOwner"].as_str().unwrap_or_default();
    let name = message["repoName"].as_str().unwrap_or_default();
    let failure = |msg: String, enabled: bool, auth: Option<&str>| {
        let mut v = json!({ "cwd": reply_cwd, "prNumber": pr_number.clone(), "items": [], "truncated": false,
            "error": { "kind": "unknown", "message": msg }, "requestId": request_id, "githubFeaturesEnabled": enabled });
        if let Some(a) = auth {
            v["authState"] = json!(a);
        }
        v
    };
    let number = pr_number.as_f64().filter(|n| n.fract() == 0.0 && *n > 0.0);
    let Some(number) = number.filter(|_| is_repo_segment(owner) && is_repo_segment(name)) else {
        return failure(
            "Pull request timeline request has invalid PR identity".into(),
            true,
            None,
        );
    };
    let number = number as u64;
    if let Err(err) = gh_run(gh, cwd, &["auth", "status"], &[]).await {
        let state = if matches!(err, GhError::Missing) {
            "cli_missing"
        } else {
            "unauthenticated"
        };
        return failure(
            "GitHub CLI is unavailable or not authenticated".into(),
            false,
            Some(state),
        );
    }
    let (q, o, n, num) = (
        format!("query={PULL_REQUEST_TIMELINE_QUERY}"),
        format!("owner={owner}"),
        format!("name={name}"),
        format!("number={number}"),
    );
    let args: [&str; 10] = ["api", "graphql", "-f", &q, "-F", &o, "-F", &n, "-F", &num];
    let (pr, items, truncated, error) = match gh_json(gh, cwd, &args, "{}").await {
        Ok(parsed) if parsed.is_object() => to_timeline(&parsed, number),
        Ok(_) => (
            json!(number),
            vec![],
            false,
            timeline_error(&schema_error(&args, "expected object")),
        ),
        Err(err) => (json!(number), vec![], false, timeline_error(&err)),
    };
    json!({ "cwd": reply_cwd, "prNumber": pr, "items": items, "truncated": truncated, "error": error,
        "requestId": request_id, "githubFeaturesEnabled": true })
}

fn timeline_error(err: &GhError) -> Value {
    match err {
        GhError::Command { stderr, .. } => {
            let message = if stderr.is_empty() {
                err.to_string()
            } else {
                stderr.clone()
            };
            json!({ "kind": classify_timeline_error(stderr), "message": message })
        }
        GhError::Auth { stderr } => {
            let message = if stderr.is_empty() {
                err.to_string()
            } else {
                stderr.clone()
            };
            json!({ "kind": "forbidden", "message": message })
        }
        GhError::Missing => json!({ "kind": "unknown", "message": err.to_string() }),
    }
}

fn classify_timeline_error(stderr: &str) -> &'static str {
    let s = stderr.to_lowercase();
    if [
        "could not resolve to a pullrequest",
        "pull request not found",
        "pullrequest not found",
    ]
    .iter()
    .any(|n| s.contains(n))
    {
        return "not_found";
    }
    if [
        "forbidden",
        "resource not accessible",
        "permission",
        "access denied",
        "requires authentication",
        "http 403",
    ]
    .iter()
    .any(|n| s.contains(n))
    {
        return "forbidden";
    }
    "unknown"
}

fn s_or<'a>(v: &'a Value, key: &str, default: &'a str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or(default)
}
fn nodes<'a>(v: Option<&'a Value>) -> Vec<&'a Value> {
    v.and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|n| n.is_object()).collect())
        .unwrap_or_default()
}
fn has_next(v: Option<&Value>) -> bool {
    v.and_then(|c| c.pointer("/pageInfo/hasNextPage"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn author_fields(node: &Value) -> (Value, Value, Value) {
    let author = node.get("author").filter(|a| a.is_object());
    let login = author
        .and_then(|a| a.get("login"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let url = author.and_then(|a| a.get("url")).and_then(Value::as_str);
    let avatar = author
        .and_then(|a| a.get("avatarUrl"))
        .and_then(Value::as_str);
    (json!(login), json!(url), json!(avatar))
}

fn comment_item(node: &Value) -> Value {
    let (author, author_url, avatar) = author_fields(node);
    json!({
        "kind": "comment",
        "id": s_or(node, "id", ""),
        "author": author,
        "authorUrl": author_url,
        "avatarUrl": avatar,
        "body": normalize_timeline_body(s_or(node, "body", ""), s_or(node, "bodyHTML", "")),
        "createdAt": parse_optional_time(node.get("createdAt").and_then(Value::as_str)),
        "url": s_or(node, "url", ""),
    })
}

fn review_item(node: &Value) -> Option<Value> {
    let body = s_or(node, "body", "");
    let state = map_review_state(s_or(node, "state", ""), body)?;
    let (author, author_url, avatar) = author_fields(node);
    Some(json!({
        "kind": "review",
        "id": s_or(node, "id", ""),
        "author": author,
        "authorUrl": author_url,
        "avatarUrl": avatar,
        "body": normalize_timeline_body(body, s_or(node, "bodyHTML", "")),
        "createdAt": parse_optional_time(node.get("submittedAt").and_then(Value::as_str)),
        "url": s_or(node, "url", ""),
        "reviewState": state,
    }))
}

fn map_review_state(state: &str, body: &str) -> Option<&'static str> {
    match state {
        "APPROVED" => Some("approved"),
        "CHANGES_REQUESTED" => Some("changes_requested"),
        "COMMENTED" => Some("commented"),
        _ => (!body.trim().is_empty()).then_some("commented"),
    }
}

fn thread_items(thread: &Value) -> Vec<Value> {
    let comments = thread.get("comments");
    nodes(comments)
        .into_iter()
        .map(|c| {
            let mut item = comment_item(c);
            if let Some(id) = c
                .pointer("/pullRequestReview/id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                item["reviewId"] = json!(id);
            }
            let mut loc = Map::new();
            loc.insert("path".into(), json!(s_or(thread, "path", "")));
            if let Some(line) = thread.get("line").filter(|v| v.is_number()) {
                loc.insert("line".into(), line.clone());
            }
            if let Some(line) = thread.get("startLine").filter(|v| v.is_number()) {
                loc.insert("startLine".into(), line.clone());
            }
            let tid = s_or(thread, "id", "");
            if !tid.is_empty() {
                loc.insert("threadId".into(), json!(tid));
            }
            loc.insert(
                "isResolved".into(),
                json!(thread
                    .get("isResolved")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)),
            );
            loc.insert(
                "isOutdated".into(),
                json!(thread
                    .get("isOutdated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)),
            );
            item["location"] = Value::Object(loc);
            item
        })
        .collect()
}

/// Port of `toPullRequestTimeline`: (prNumber, items, truncated, error).
fn to_timeline(parsed: &Value, number: u64) -> (Value, Vec<Value>, bool, Value) {
    let Some(pr) = parsed
        .pointer("/data/repository/pullRequest")
        .filter(|p| p.is_object())
    else {
        return (
            json!(number),
            vec![],
            false,
            json!({ "kind": "not_found", "message": "Pull request not found" }),
        );
    };
    let threads = nodes(pr.get("reviewThreads"));
    let thread_items: Vec<Value> = threads.iter().flat_map(|t| thread_items(t)).collect();
    let thread_ids: std::collections::HashSet<String> = thread_items
        .iter()
        .filter_map(|i| {
            i["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .collect();
    let mut items: Vec<Value> = nodes(pr.get("reviews"))
        .into_iter()
        .filter_map(review_item)
        .collect();
    items.extend(
        nodes(pr.get("comments"))
            .into_iter()
            .filter(|c| !thread_ids.contains(s_or(c, "id", "")))
            .map(comment_item),
    );
    items.extend(thread_items);
    items.sort_by(|a, b| {
        let (ta, tb) = (
            a["createdAt"].as_f64().unwrap_or(0.0),
            b["createdAt"].as_f64().unwrap_or(0.0),
        );
        ta.partial_cmp(&tb)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a["id"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["id"].as_str().unwrap_or(""))
            })
    });
    let truncated = has_next(pr.get("reviews"))
        || has_next(pr.get("comments"))
        || has_next(pr.get("reviewThreads"))
        || threads.iter().any(|t| has_next(t.get("comments")));
    let pr_number = pr
        .get("number")
        .filter(|n| n.is_number())
        .cloned()
        .unwrap_or(json!(number));
    (pr_number, items, truncated, Value::Null)
}

/// `parseOptionalTime`: epoch ms of an ISO-8601 timestamp, 0 when absent/invalid.
pub fn parse_optional_time(value: Option<&str>) -> i64 {
    value.and_then(parse_iso_ms).unwrap_or(0)
}

pub(crate) fn parse_iso_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let t = s.get(r)?;
        t.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| t.parse().ok())?
    };
    if b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (y, mo, d, h, mi, se) = (
        num(0..4)?,
        num(5..7)?,
        num(8..10)?,
        num(11..13)?,
        num(14..16)?,
        num(17..19)?,
    );
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    let mut i = 19;
    let mut ms = 0i64;
    if b.get(i) == Some(&b'.') {
        let start = i + 1;
        i = start;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let frac = &s[start..i];
        if frac.is_empty() {
            return None;
        }
        let padded: String = frac.chars().chain(std::iter::repeat('0')).take(3).collect();
        ms = padded.parse().ok()?;
    }
    let offset_min = match s.get(i..)? {
        "Z" | "z" => 0,
        tz if tz.len() == 6 && (tz.starts_with('+') || tz.starts_with('-')) && &tz[3..4] == ":" => {
            let sign = if tz.starts_with('-') { -1 } else { 1 };
            sign * (num(i + 1..i + 3)? * 60 + num(i + 4..i + 6)?)
        }
        _ => return None,
    };
    // days_from_civil (Howard Hinnant).
    let (yy, m) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 86_400 + h * 3600 + mi * 60 + se) - offset_min * 60) * 1000 + ms)
}

// --- body image normalisation (`normalizeGitHubTimelineBody`)

struct ImageRef {
    src: String,
    start: usize,
    end: usize,
}

fn decode_html_attribute(v: &str) -> String {
    v.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// `<img\b[^>]*\bsrc\s*=\s*(["'])(.*?)\1[^>]*>` (case-insensitive).
fn html_image_refs(source: &str) -> Vec<ImageRef> {
    let b = source.as_bytes();
    let lower = source.to_ascii_lowercase();
    let lb = lower.as_bytes();
    let mut refs = Vec::new();
    let mut from = 0;
    while let Some(off) = lower[from..].find("<img") {
        let tag = from + off;
        from = tag + 1;
        let after = tag + 4;
        if after < b.len() && is_word(b[after]) {
            continue;
        }
        // `[^>]*` cannot cross a '>', and it is greedy: try the last `src` first.
        let limit = lower[after..].find('>').map_or(b.len(), |p| after + p);
        let mut candidates: Vec<usize> = Vec::new();
        let mut k = after;
        while let Some(p) = lower[k..limit].find("src") {
            let at = k + p;
            if at == 0 || !is_word(lb[at - 1]) {
                candidates.push(at);
            }
            k = at + 1;
        }
        let mut matched = None;
        for &at in candidates.iter().rev() {
            let mut j = at + 3;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if b.get(j) != Some(&b'=') {
                continue;
            }
            j += 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            let Some(&q) = b.get(j).filter(|c| **c == b'"' || **c == b'\'') else {
                continue;
            };
            let vstart = j + 1;
            // Lazy `.*?` (no newlines) then `\1[^>]*>`.
            let mut e = vstart;
            let mut found = None;
            while e < b.len() && b[e] != b'\n' {
                if b[e] == q {
                    let rest = &source[e + 1..];
                    let gt = rest.find('>');
                    if gt.is_some() {
                        found = Some(e);
                        break;
                    }
                }
                e += 1;
            }
            if let Some(vend) = found {
                matched = Some((vstart, vend));
                break;
            }
        }
        if let Some((vstart, vend)) = matched {
            let raw = &source[vstart..vend];
            let src = decode_html_attribute(raw);
            if !src.is_empty() {
                refs.push(ImageRef {
                    src,
                    start: vstart,
                    end: vend,
                });
            }
            let close = source[vend + 1..]
                .find('>')
                .map_or(b.len(), |p| vend + 1 + p);
            from = close.max(from);
        }
    }
    refs
}

/// `!\[[^\]]*\]\(\s*([^\s)]+)(?:\s+["'][^)]*["'])?\s*\)`.
fn markdown_image_refs(source: &str) -> Vec<ImageRef> {
    let b = source.as_bytes();
    let mut refs = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        if !(b[i] == b'!' && b[i + 1] == b'[') {
            i += 1;
            continue;
        }
        let parse = || -> Option<(usize, usize, usize)> {
            let close = i + 2 + source[i + 2..].find(']')?;
            let mut j = close + 1;
            if b.get(j) != Some(&b'(') {
                return None;
            }
            j += 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            let start = j;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b')' {
                j += 1;
            }
            if j == start {
                return None;
            }
            let end = j;
            // Optional title: \s+["'][^)]*["']
            let mut k = j;
            while k < b.len() && b[k].is_ascii_whitespace() {
                k += 1;
            }
            if k > j && matches!(b.get(k), Some(b'"' | b'\'')) {
                if let Some(p) = source[k + 1..].find(')') {
                    let inner = &source[k + 1..k + 1 + p];
                    // `[^)]*["']` then `\s*\)`: the title must end in a quote before trailing spaces.
                    let trimmed = inner.trim_end();
                    if trimmed.ends_with('"') || trimmed.ends_with('\'') {
                        return Some((start, end, k + 1 + p + 1));
                    }
                }
            }
            let mut m = j;
            while m < b.len() && b[m].is_ascii_whitespace() {
                m += 1;
            }
            (b.get(m) == Some(&b')')).then_some((start, end, m + 1))
        };
        match parse() {
            Some((start, end, next)) => {
                refs.push(ImageRef {
                    src: source[start..end].to_string(),
                    start,
                    end,
                });
                i = next;
            }
            None => i += 1,
        }
    }
    refs
}

fn url_host_if_https(src: &str) -> Option<(String, String)> {
    let rest = src.strip_prefix("https://").or_else(|| {
        (src.len() > 8 && src[..8].eq_ignore_ascii_case("https://")).then(|| &src[8..])
    })?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority
        .rsplit('@')
        .next()?
        .split(':')
        .next()?
        .to_ascii_lowercase();
    let path_end = rest[end..].find(['?', '#']).map_or(rest.len(), |p| end + p);
    let path = if end < rest.len() && rest.as_bytes()[end] == b'/' {
        &rest[end..path_end]
    } else {
        "/"
    };
    Some((host, path.to_string()))
}

fn normalize_timeline_body(body: &str, body_html: &str) -> String {
    let mut raw = html_image_refs(body);
    raw.extend(markdown_image_refs(body));
    raw.sort_by_key(|r| r.start);
    if raw.is_empty() {
        return body.to_string();
    }
    let rendered: Vec<String> = html_image_refs(body_html)
        .into_iter()
        .map(|r| r.src)
        .collect();
    if rendered.len() != raw.len() {
        return body.to_string();
    }
    let mut out = String::new();
    let mut cursor = 0;
    for (image, rendered_src) in raw.iter().zip(&rendered) {
        let raw_ok = url_host_if_https(&image.src)
            .is_some_and(|(h, p)| h == "github.com" && p.starts_with("/user-attachments/assets/"));
        let rendered_ok = url_host_if_https(rendered_src).is_some_and(|(h, _)| {
            h == "camo.githubusercontent.com" || h == "private-user-images.githubusercontent.com"
        });
        if !raw_ok || !rendered_ok || image.start < cursor {
            return body.to_string();
        }
        out.push_str(&body[cursor..image.start]);
        out.push_str(rendered_src);
        cursor = image.end;
    }
    out.push_str(&body[cursor..]);
    out
}

// ---------------------------------------------------------------------------
// Check details

async fn check_details(gh: &str, cwd: &str, message: &Value) -> anyhow::Result<Value> {
    let check_run_id = message.get("checkRunId").and_then(Value::as_u64);
    let input_workflow = message.get("workflowRunId").and_then(Value::as_u64);
    if check_run_id.is_none() && input_workflow.is_none() {
        anyhow::bail!("Check details request must address a check by checkRunId or workflowRunId");
    }
    let owner = message
        .get("repoOwner")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let name = message
        .get("repoName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let (Some(owner), Some(name)) = (owner, name) else {
        anyhow::bail!("GitHub getCheckDetails requires repoOwner and repoName");
    };
    let Some(check_run_id) = check_run_id else {
        anyhow::bail!("GitHub getCheckDetails requires checkRunId");
    };
    let repo_path = format!("repos/{owner}/{name}");

    let run_path = format!("{repo_path}/check-runs/{check_run_id}");
    let run_args = ["api", run_path.as_str()];
    let check_run = gh_json(gh, cwd, &run_args, "{}").await?;
    let Some(run_id) = check_run.get("id").filter(|v| v.is_number()).cloned() else {
        return Err(schema_error(&run_args, "id: Required").into());
    };

    let ann_path = format!("{repo_path}/check-runs/{check_run_id}/annotations");
    let per_page = format!("per_page={CHECK_ANNOTATION_PAGE_MAX}");
    let annotations =
        to_annotations(&gh_json(gh, cwd, &["api", &ann_path, "-f", &per_page], "[]").await?);

    let workflow_run_id = input_workflow
        .map(|n| json!(n))
        .or_else(|| {
            check_run
                .pointer("/check_suite/workflow_run/id")
                .filter(|v| v.is_number())
                .cloned()
        })
        .unwrap_or(Value::Null);
    let mut failed_jobs = Vec::new();
    let mut truncated = annotations.len() >= CHECK_ANNOTATION_PAGE_MAX;
    if let Some(wf) = workflow_run_id.as_u64() {
        let jobs_path = format!("{repo_path}/actions/runs/{wf}/jobs");
        let per_page = format!("per_page={ACTIONS_JOB_PAGE_MAX}");
        let jobs =
            to_actions_jobs(&gh_json(gh, cwd, &["api", &jobs_path, "-f", &per_page], "{}").await?);
        let failed: Vec<&Value> = jobs
            .iter()
            .filter(|j| {
                matches!(
                    j.get("conclusion").and_then(Value::as_str),
                    Some("failure" | "cancelled" | "timed_out" | "action_required")
                )
            })
            .collect();
        truncated |= jobs.len() >= ACTIONS_JOB_PAGE_MAX;
        truncated |= failed.len() > FAILED_CHECK_JOB_LIMIT;
        for job in failed.into_iter().take(FAILED_CHECK_JOB_LIMIT) {
            let log_path = format!("{repo_path}/actions/jobs/{}/logs", job["jobId"]);
            let log = gh_run(gh, cwd, &["api", &log_path], &[]).await?;
            let (tail, log_truncated) = cap_check_log_tail(&log);
            truncated |= log_truncated;
            let mut entry = Map::new();
            for key in ["jobId", "name", "status", "conclusion", "url"] {
                if let Some(v) = job.get(key) {
                    entry.insert(key.into(), v.clone());
                }
            }
            entry.insert("logTail".into(), json!(tail));
            entry.insert("logTruncated".into(), json!(log_truncated));
            failed_jobs.push(Value::Object(entry));
        }
    }

    let mut details = Map::new();
    details.insert("checkRunId".into(), run_id);
    details.insert("workflowRunId".into(), workflow_run_id);
    details.insert(
        "name".into(),
        json!(check_run.get("name").and_then(Value::as_str).unwrap_or("")),
    );
    for (from, to) in [
        ("status", "status"),
        ("conclusion", "conclusion"),
        ("html_url", "url"),
        ("details_url", "detailsUrl"),
    ] {
        if let Some(v) = check_run.get(from).filter(|v| v.is_string() || v.is_null()) {
            details.insert(to.into(), v.clone());
        }
    }
    match check_run.get("output") {
        Some(Value::Null) => {
            details.insert("output".into(), Value::Null);
        }
        Some(Value::Object(o)) => {
            let mut out = Map::new();
            for key in ["title", "summary", "text"] {
                if let Some(v) = o.get(key).filter(|v| v.is_string() || v.is_null()) {
                    out.insert(key.into(), v.clone());
                }
            }
            details.insert("output".into(), Value::Object(out));
        }
        _ => {}
    }
    details.insert("annotations".into(), Value::Array(annotations));
    details.insert("failedJobs".into(), Value::Array(failed_jobs));
    details.insert("truncated".into(), json!(truncated));
    Ok(Value::Object(details))
}

/// `toGitHubCheckAnnotations` behind `GitHubCheckAnnotationsSchema` (`.catch([])`).
fn to_annotations(value: &Value) -> Vec<Value> {
    let Some(list) = value.as_array() else {
        return vec![];
    };
    let str_keys = [
        "path",
        "annotation_level",
        "message",
        "title",
        "raw_details",
    ];
    let valid = list.iter().all(|a| {
        a.as_object().is_some_and(|o| {
            str_keys
                .iter()
                .all(|k| o.get(*k).map_or(true, Value::is_string))
                && ["start_line", "end_line"]
                    .iter()
                    .all(|k| o.get(*k).map_or(true, Value::is_number))
        })
    });
    if !valid {
        return vec![];
    }
    list.iter()
        .map(|a| {
            let mut out = Map::new();
            let truthy = |k: &str| {
                a.get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| json!(s))
            };
            if let Some(v) = truthy("path") {
                out.insert("path".into(), v);
            }
            if let Some(v) = a.get("start_line") {
                out.insert("startLine".into(), v.clone());
            }
            if let Some(v) = a.get("end_line") {
                out.insert("endLine".into(), v.clone());
            }
            for (from, to) in [
                ("annotation_level", "annotationLevel"),
                ("message", "message"),
                ("title", "title"),
                ("raw_details", "rawDetails"),
            ] {
                if let Some(v) = truthy(from) {
                    out.insert(to.into(), v);
                }
            }
            Value::Object(out)
        })
        .collect()
}

/// `toGitHubActionsJobs` behind `GitHubActionsJobsSchema` (`jobs` `.catch([])`).
fn to_actions_jobs(value: &Value) -> Vec<Value> {
    let Some(list) = value.get("jobs").and_then(Value::as_array) else {
        return vec![];
    };
    let nullable_str =
        |o: &Map<String, Value>, k: &str| o.get(k).map_or(true, |v| v.is_string() || v.is_null());
    let valid = list.iter().all(|j| {
        j.as_object().is_some_and(|o| {
            o.get("id").is_some_and(Value::is_number)
                && ["status", "conclusion", "html_url", "completed_at"]
                    .iter()
                    .all(|k| nullable_str(o, k))
        })
    });
    if !valid {
        return vec![];
    }
    list.iter()
        .map(|j| {
            let mut out = Map::new();
            out.insert("jobId".into(), j["id"].clone());
            out.insert(
                "name".into(),
                json!(j.get("name").and_then(Value::as_str).unwrap_or("")),
            );
            for (from, to) in [
                ("status", "status"),
                ("conclusion", "conclusion"),
                ("html_url", "url"),
            ] {
                if let Some(v) = j.get(from) {
                    out.insert(to.into(), v.clone());
                }
            }
            Value::Object(out)
        })
        .collect()
}

/// `capCheckLogTail`: last 200 lines, then at most 16 KiB from the end.
fn cap_check_log_tail(log: &str) -> (String, bool) {
    let lines: Vec<&str> = log.split('\n').collect();
    let mut truncated = lines.len() > CHECK_LOG_TAIL_MAX_LINES;
    let mut tail = lines[lines.len().saturating_sub(CHECK_LOG_TAIL_MAX_LINES)..].join("\n");
    if tail.len() > CHECK_LOG_TAIL_MAX_BYTES {
        truncated = true;
        let mut cut = tail.len() - CHECK_LOG_TAIL_MAX_BYTES;
        while !tail.is_char_boundary(cut) {
            cut += 1;
        }
        tail = tail[cut..].to_string();
    }
    (tail, truncated)
}

// ---------------------------------------------------------------------------
// CI job logs

/// `parseGitHubActionsJobId`.
pub fn parse_job_id(id: &str) -> Option<u64> {
    let rest = id.strip_prefix(JOB_ID_PREFIX)?;
    let n: u64 = rest.parse().ok()?;
    (n > 0 && n <= 9_007_199_254_740_991).then_some(n)
}

async fn fetch_job_log(gh: &str, cwd: &str, job_id: u64) -> anyhow::Result<String> {
    let path = format!("repos/{{owner}}/{{repo}}/actions/jobs/{job_id}/logs");
    Ok(clean_actions_log(
        &gh_run(gh, cwd, &["api", &path], &[]).await?,
    ))
}

/// `cleanGitHubActionsLog`: drops per-line timestamps and ANSI colour codes.
pub fn clean_actions_log(raw: &str) -> String {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    raw.split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            strip_ansi(strip_timestamp(line))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z `
fn strip_timestamp(line: &str) -> &str {
    let b = line.as_bytes();
    let shape = b"dddd-dd-ddTdd:dd:dd";
    if b.len() < shape.len() + 2
        || !shape.iter().zip(b).all(|(s, c)| {
            if *s == b'd' {
                c.is_ascii_digit()
            } else {
                s == c
            }
        })
    {
        return line;
    }
    let mut i = shape.len();
    if b[i] == b'.' {
        let start = i + 1;
        i = start;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return line;
        }
    }
    if b.get(i) == Some(&b'Z') && b.get(i + 1) == Some(&b' ') {
        &line[i + 2..]
    } else {
        line
    }
}

/// `/\u001b\[[0-9;]*[A-Za-z]/g`
fn strip_ansi(line: &str) -> String {
    let b = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut copied = 0;
    while i < b.len() {
        if b[i] == 0x1b && b.get(i + 1) == Some(&b'[') {
            let mut j = i + 2;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b';') {
                j += 1;
            }
            if j < b.len() && b[j].is_ascii_alphabetic() {
                out.push_str(&line[copied..i]);
                i = j + 1;
                copied = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&line[copied..]);
    out
}

/// `tailLines`.
pub fn tail_lines(text: &str, count: Option<u64>) -> Vec<String> {
    let n = count.unwrap_or(LOG_TAIL_DEFAULT).clamp(1, LOG_TAIL_MAX) as usize;
    let mut lines: Vec<&str> = text.split('\n').collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines[lines.len().saturating_sub(n)..]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

fn sanitize_name(value: &str) -> String {
    let mut replaced = String::new();
    for c in value.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ' ' | '-') {
            replaced.push(c);
        } else {
            // JS replaces per UTF-16 code unit.
            for _ in 0..c.len_utf16() {
                replaced.push('_');
            }
        }
    }
    let mut collapsed = String::new();
    let mut in_space = false;
    for c in replaced.chars() {
        if c == ' ' {
            if !in_space {
                collapsed.push('-');
            }
            in_space = true;
        } else {
            collapsed.push(c);
            in_space = false;
        }
    }
    let cut: String = collapsed.chars().take(80).collect();
    if cut.is_empty() {
        "job".into()
    } else {
        cut
    }
}

/// `saveCiJobLog`: writes `<home>/uploads/<id>/<name>.log` and describes it as an upload.
pub fn save_ci_job_log(
    home: &Path,
    job_key: &str,
    job_name: Option<&str>,
    text: &str,
    now: u128,
) -> anyhow::Result<Value> {
    let id = format!("ci-log_{}_{now}", sanitize_name(job_key));
    let dir = home.join("uploads").join(&id);
    std::fs::create_dir_all(&dir)?;
    let file_name = format!("{}.log", sanitize_name(job_name.unwrap_or(job_key)));
    let path = dir.join(&file_name);
    std::fs::write(&path, text)?;
    Ok(json!({
        "type": "uploaded_file",
        "id": id,
        "fileName": file_name,
        "mimeType": "text/plain",
        "size": text.len(),
        "path": path.to_string_lossy(),
    }))
}

// ---------------------------------------------------------------------------
// Search

struct SearchResult {
    items: Vec<Value>,
    features_enabled: bool,
    auth_state: &'static str,
}

pub(super) fn normalize_search_kinds(kinds: Option<&Value>) -> Vec<&'static str> {
    match kinds.and_then(Value::as_array) {
        None => vec!["issue", "change_request"],
        Some(list) => list
            .iter()
            .filter_map(|k| match k.as_str()? {
                "issue" | "github-issue" => Some("issue"),
                _ => Some("change_request"),
            })
            .collect(),
    }
}

/// `normalizeGitHubSearchQuery`: github.com links, plus the Enterprise host's.
fn normalize_search_query(query: &str, enterprise: Option<&str>) -> String {
    let trimmed = query.trim();
    let lower = trimmed.to_ascii_lowercase();
    for host in std::iter::once("github.com").chain(enterprise) {
        if let Some(n) = issue_or_pr_number(trimmed, &lower, &host.to_ascii_lowercase()) {
            return n;
        }
    }
    query.to_string()
}

fn issue_or_pr_number(trimmed: &str, lower: &str, host: &str) -> Option<String> {
    let rest = lower
        .strip_prefix(&format!("https://{host}/"))
        .or_else(|| lower.strip_prefix(&format!("http://{host}/")));
    if let Some(rest) = rest {
        let offset = trimmed.len() - rest.len();
        let original = &trimmed[offset..];
        let parts: Vec<&str> = original.splitn(4, '/').collect();
        if parts.len() == 4
            && !parts[0].is_empty()
            && !parts[1].is_empty()
            && !parts[0].contains(char::is_whitespace)
            && !parts[1].contains(char::is_whitespace)
            && matches!(parts[2].to_ascii_lowercase().as_str(), "pull" | "issues")
        {
            let tail = parts[3];
            let digits_end = tail
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(tail.len());
            let after = &tail[digits_end..];
            if digits_end > 0
                && (after.is_empty() || after.starts_with(['/', '?', '#']))
                && !after.contains('\n')
            {
                return Some(tail[..digits_end].to_string());
            }
        }
    }
    None
}

fn labels(item: &Value) -> Vec<String> {
    item.get("labels")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|l| l.get("name").and_then(Value::as_str))
                .filter(|n| !n.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

async fn list_items(
    gh: &str,
    cwd: &str,
    pr: bool,
    query: &str,
    limit: u64,
) -> Result<Vec<Value>, GhError> {
    let limit_s = limit.to_string();
    let (sub, fields) = if pr {
        (
            "pr",
            "number,title,url,state,body,labels,baseRefName,headRefName,updatedAt",
        )
    } else {
        ("issue", "number,title,url,state,body,labels,updatedAt")
    };
    let args: [&str; 8] = [
        sub, "list", "--search", query, "--json", fields, "--limit", &limit_s,
    ];
    let parsed = gh_json(gh, cwd, &args, "[]").await?;
    let Some(list) = parsed.as_array() else {
        return Err(schema_error(&args, "Expected array"));
    };
    if !list
        .iter()
        .all(|i| i.get("number").is_some_and(Value::is_number))
    {
        return Err(schema_error(&args, "number: Required"));
    }
    Ok(list
        .iter()
        .map(|i| {
            let s = |k: &str| json!(i.get(k).and_then(Value::as_str).unwrap_or(""));
            json!({
                "kind": if pr { "change_request" } else { "issue" },
                "number": i["number"],
                "title": s("title"),
                "url": s("url"),
                "state": s("state"),
                "body": i.get("body").and_then(Value::as_str),
                "labels": labels(i),
                "baseRefName": if pr { s("baseRefName") } else { Value::Null },
                "headRefName": if pr { s("headRefName") } else { Value::Null },
                "updatedAt": s("updatedAt"),
            })
        })
        .collect())
}

async fn search(gh: &str, cwd: &str, query: &str, limit: u64, kinds: &[&str]) -> SearchResult {
    let want_issues = kinds.contains(&"issue");
    let want_prs = kinds.contains(&"change_request");
    let query = normalize_search_query(query, enterprise_host().as_deref());
    let (issues, prs) = tokio::join!(
        async {
            if want_issues {
                Some(list_items(gh, cwd, false, &query, limit).await)
            } else {
                None
            }
        },
        async {
            if want_prs {
                Some(list_items(gh, cwd, true, &query, limit).await)
            } else {
                None
            }
        }
    );
    let requested: Vec<&Result<Vec<Value>, GhError>> = [issues.as_ref(), prs.as_ref()]
        .into_iter()
        .flatten()
        .collect();
    if !requested.is_empty()
        && requested
            .iter()
            .all(|r| matches!(r, Err(GhError::Missing | GhError::Auth { .. })))
    {
        let missing = requested.iter().any(|r| matches!(r, Err(GhError::Missing)));
        return SearchResult {
            items: vec![],
            features_enabled: false,
            auth_state: if missing {
                "cli_missing"
            } else {
                "unauthenticated"
            },
        };
    }
    let mut items: Vec<Value> = Vec::new();
    for r in [issues, prs].into_iter().flatten() {
        if let Ok(list) = r {
            items.extend(list);
        }
    }
    // Stable sort, newest first.
    items.sort_by_key(|i| std::cmp::Reverse(parse_optional_time(i["updatedAt"].as_str())));
    SearchResult {
        items,
        features_enabled: true,
        auth_state: "authenticated",
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{payload, sh, temp_dir, temp_repo};
    use super::*;

    /// A fake `gh`: logs each argv (NUL-separated, one invocation per line) to
    /// `args.log` and answers from `responses/<n>` files by match on the args.
    struct FakeGh {
        dir: PathBuf,
        bin: String,
    }

    impl FakeGh {
        /// `rules`: (substring of the joined args, exit code, stdout, stderr).
        fn new(rules: &[(&str, i32, &str, &str)]) -> Self {
            let dir = temp_dir();
            // Concurrent calls (issue + pr search run in parallel) must not interleave
            // their args, so each call appends its whole record in one write.
            let mut script = String::from("#!/bin/sh\nlog=\"$(dirname \"$0\")/args.log\"\nrec=\"\"\nfor a in \"$@\"; do rec=\"$rec$a$(printf '\\037')\"; done\nprintf '%s\\036' \"$rec\" >> \"$log\"\nall=\"$*\"\n");
            for (i, (needle, code, out, err)) in rules.iter().enumerate() {
                std::fs::write(dir.join(format!("out{i}")), out).unwrap();
                std::fs::write(dir.join(format!("err{i}")), err).unwrap();
                script.push_str(&format!(
                    "case \"$all\" in *'{needle}'*) cat \"$(dirname \"$0\")/out{i}\"; cat \"$(dirname \"$0\")/err{i}\" >&2; exit {code};; esac\n"
                ));
            }
            script.push_str("echo \"unexpected gh call: $all\" >&2\nexit 99\n");
            let bin = dir.join("gh");
            std::fs::write(&bin, script).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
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

    fn github_repo() -> PathBuf {
        let repo = temp_repo();
        sh(
            &repo,
            &["remote", "add", "origin", "git@github.com:acme/widgets.git"],
        );
        repo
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

    #[test]
    fn remote_parsing_recognises_github_cloud_only() {
        assert!(is_github_cloud_remote("git@github.com:acme/widgets.git"));
        assert!(is_github_cloud_remote("https://github.com/acme/widgets"));
        assert!(is_github_cloud_remote(
            "ssh://git@ssh.github.com:443/acme/widgets.git"
        ));
        assert!(!is_github_cloud_remote("git@gitlab.com:acme/widgets.git"));
        assert!(!is_github_cloud_remote("https://ghe.acme.com/acme/widgets"));
        assert!(!is_github_cloud_remote("git@github-work:acme/widgets.git"));
        assert_eq!(
            github_slug("https://github.com/acme/widgets.git").as_deref(),
            Some("acme/widgets")
        );
    }

    #[test]
    fn claims_needs_a_github_origin_and_a_full_pr_text() {
        let repo = github_repo();
        let full = json!({ "title": "T", "body": "B" });
        assert!(claims(&msg(
            "checkout_pr_create_request",
            &repo,
            full.clone()
        )));
        // LLM-generated title/body stays in Node.
        assert!(!claims(&msg(
            "checkout_pr_create_request",
            &repo,
            json!({ "title": "T" })
        )));
        assert!(!claims(&msg(
            "checkout_pr_create_request",
            &repo,
            json!({ "title": "T", "body": "  " })
        )));
        // Subdirectory and linked worktree resolve the same origin.
        let sub = repo.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(claims(&msg(
            "forge.search.request",
            &sub,
            json!({ "query": "x" })
        )));
        let wt = repo.parent().unwrap().join("wt");
        sh(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature",
                wt.to_str().unwrap(),
            ],
        );
        assert!(claims(&msg(
            "forge.search.request",
            &wt,
            json!({ "query": "x" })
        )));
        // Other forges: the forge-neutral RPCs are native everywhere.
        let gitlab = temp_repo();
        sh(
            &gitlab,
            &["remote", "add", "origin", "git@gitlab.com:acme/widgets.git"],
        );
        assert!(claims(&msg(
            "checkout.ci.list_runs.request",
            &gitlab,
            json!({})
        )));
        // So are a remote-less repo and the GitHub search there.
        assert!(claims(&msg(
            "forge.search.request",
            &temp_repo(),
            json!({ "query": "x" })
        )));
        assert!(claims(&msg(
            "github_search_request",
            &temp_repo(),
            json!({ "query": "x" })
        )));
        // An unprobed self-hosted host: `handle` waits for the probe.
        let ghes = temp_repo();
        sh(
            &ghes,
            &[
                "remote",
                "add",
                "origin",
                "https://git.unprobed.invalid/o/r.git",
            ],
        );
        assert!(claims(&msg(
            "checkout.ci.list_runs.request",
            &ghes,
            json!({})
        )));
        for kind in [
            "checkout_pr_status_request",
            "checkout_pr_merge_request",
            "checkout.ci.list_runs.request",
        ] {
            assert!(claims(&msg(
                kind,
                &repo,
                json!({ "mergeMethod": "squash" })
            )));
        }
        assert!(!claims(&msg(
            "checkout_pr_merge_request",
            &repo,
            json!({ "mergeMethod": "ff" })
        )));
        assert!(claims(&msg(
            "checkout.forge.set_auto_merge.request",
            &repo,
            json!({ "enabled": false })
        )));
        assert!(!claims(&msg(
            "checkout.forge.set_auto_merge.request",
            &repo,
            json!({})
        )));
        // Jenkins CI is native too.
        std::fs::write(
            repo.join("frogg.json"),
            r#"{"ci":{"jenkins":{"url":"https://ci","job":"x"}}}"#,
        )
        .unwrap();
        assert!(claims(&msg(
            "checkout.ci.list_runs.request",
            &repo,
            json!({})
        )));
        // Malformed shapes stay unclaimed.
        assert!(!claims(&msg(
            "forge.search.request",
            &repo,
            json!({ "query": "x", "limit": 0 })
        )));
        assert!(!claims(&msg(
            "forge.search.request",
            &repo,
            json!({ "query": "x", "kinds": ["nope"] })
        )));
        assert!(!claims(&msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 1 })
        )));
    }

    #[tokio::test]
    async fn pr_create_pushes_then_posts_and_refreshes() {
        let repo = github_repo();
        let bare = temp_dir().join("remote.git");
        sh(&repo, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        // Push to a local bare repo; the gh slug still comes from the github URL.
        sh(
            &repo,
            &["config", "remote.origin.pushurl", bare.to_str().unwrap()],
        );
        sh(&repo, &["checkout", "-q", "-b", "feature"]);
        let gh = FakeGh::new(&[(
            "repos/acme/widgets/pulls",
            0,
            r#"{"url":"https://github.com/acme/widgets/pull/7","number":7,"id":1}"#,
            "",
        )]);
        let m = msg(
            "checkout_pr_create_request",
            &repo,
            json!({ "title": " Title ", "body": "Body", "baseRef": "main" }),
        );
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(out.reply["message"]["type"], "checkout_pr_create_response");
        assert_eq!(
            payload(&out),
            &json!({ "cwd": repo.to_string_lossy(), "url": "https://github.com/acme/widgets/pull/7", "number": 7, "error": null, "requestId": "r1" })
        );
        assert_eq!(out.refresh, vec![repo.to_string_lossy().to_string()]);
        assert_eq!(
            gh.calls(),
            vec![vec![
                "api",
                "-X",
                "POST",
                "repos/acme/widgets/pulls",
                "-f",
                "title=Title",
                "-f",
                "head=feature",
                "-f",
                "base=main",
                "-f",
                "body=Body"
            ]]
        );
        let pushed = std::process::Command::new("git")
            .args(["--git-dir", bare.to_str().unwrap(), "rev-parse", "feature"])
            .output()
            .unwrap();
        assert!(pushed.status.success());
    }

    #[tokio::test]
    async fn pr_create_failure_reports_checkout_error_without_refresh() {
        let repo = github_repo();
        let bare = temp_dir().join("remote.git");
        sh(&repo, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        sh(
            &repo,
            &["config", "remote.origin.pushurl", bare.to_str().unwrap()],
        );
        sh(&repo, &["checkout", "-q", "-b", "feature"]);
        let gh = FakeGh::new(&[("pulls", 1, "", "HTTP 422: A pull request already exists")]);
        let m = msg(
            "checkout_pr_create_request",
            &repo,
            json!({ "title": "T", "body": "B", "baseRef": "main" }),
        );
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        let p = payload(&out);
        assert_eq!(p["url"], Value::Null);
        assert_eq!(p["number"], Value::Null);
        assert_eq!(p["error"]["code"], "UNKNOWN");
        assert_eq!(
            p["error"]["message"],
            "GitHub CLI command failed: gh api -X POST repos/acme/widgets/pulls -f title=T -f head=feature -f base=main -f body=B"
        );
        assert!(out.refresh.is_empty());
    }

    #[tokio::test]
    async fn job_log_tail_cleans_and_tails() {
        let repo = github_repo();
        let log = "\u{feff}2024-01-01T00:00:00.1234567Z one\r\n2024-01-01T00:00:01Z \u{1b}[31mtwo\u{1b}[0m\nthree\n\n";
        let gh = FakeGh::new(&[("actions/jobs/42/logs", 0, log, "")]);
        let m = msg(
            "checkout.ci.get_job_log_tail.request",
            &repo,
            json!({ "jobId": "githubActions:job:42", "lines": 2 }),
        );
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(
            out.reply["message"]["type"],
            "checkout.ci.get_job_log_tail.response"
        );
        assert_eq!(
            payload(&out),
            &json!({ "cwd": repo.to_string_lossy(), "jobId": "githubActions:job:42", "lines": ["two", "three"], "error": null, "requestId": "r1" })
        );
        assert_eq!(
            gh.calls(),
            vec![vec!["api", "repos/{owner}/{repo}/actions/jobs/42/logs"]]
        );

        let bad = msg(
            "checkout.ci.get_job_log_tail.request",
            &repo,
            json!({ "jobId": "jenkins:job:1" }),
        );
        let out = handle(&bad, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(payload(&out)["lines"], json!([]));
        assert_eq!(
            payload(&out)["error"],
            json!({ "code": "UNKNOWN", "message": "Logs are only available for GitHub Actions jobs" })
        );
    }

    #[tokio::test]
    async fn download_job_log_writes_an_upload() {
        let repo = github_repo();
        let ctx = ctx();
        let gh = FakeGh::new(&[(
            "actions/jobs/9/logs",
            0,
            "2024-01-01T00:00:00Z hello\nworld",
            "",
        )]);
        let m = msg(
            "checkout.ci.download_job_log.request",
            &repo,
            json!({ "jobId": "githubActions:job:9", "jobName": "build / linux (x64)" }),
        );
        let out = handle(&m, &ctx, &gh.bin).await.unwrap();
        let p = payload(&out);
        assert_eq!(p["error"], Value::Null);
        let file = &p["file"];
        assert_eq!(file["type"], "uploaded_file");
        assert_eq!(file["fileName"], "build-_-linux-_x64_.log");
        assert_eq!(file["mimeType"], "text/plain");
        assert_eq!(file["size"], 11);
        assert!(file["id"].as_str().unwrap().starts_with("ci-log_9_"));
        let path = PathBuf::from(file["path"].as_str().unwrap());
        assert!(path.starts_with(ctx.home.join("uploads")));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "hello\nworld");
    }

    #[tokio::test]
    async fn search_merges_sorts_and_keeps_both_reply_shapes() {
        let repo = github_repo();
        let gh = FakeGh::new(&[
            (
                "issue list",
                0,
                r#"[{"number":1,"title":"Old issue","url":"u1","state":"OPEN","body":null,"labels":[{"name":"bug"},{}],"updatedAt":"2024-01-01T00:00:00Z"}]"#,
                "",
            ),
            (
                "pr list",
                0,
                r#"[{"number":2,"title":"New PR","url":"u2","state":"OPEN","body":"b","labels":[],"baseRefName":"main","headRefName":"f","updatedAt":"2024-02-01T00:00:00Z"}]"#,
                "",
            ),
        ]);
        let m = msg(
            "forge.search.request",
            &repo,
            json!({ "query": "https://github.com/acme/widgets/pull/2", "limit": 5 }),
        );
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(out.reply["message"]["type"], "forge.search.response");
        assert_eq!(
            payload(&out),
            &json!({ "items": [
                { "kind": "change_request", "number": 2, "title": "New PR", "url": "u2", "state": "OPEN", "body": "b", "labels": [],
                  "baseRefName": "main", "headRefName": "f", "updatedAt": "2024-02-01T00:00:00Z", "forge": "github" },
                { "kind": "issue", "number": 1, "title": "Old issue", "url": "u1", "state": "OPEN", "body": null, "labels": ["bug"],
                  "baseRefName": null, "headRefName": null, "updatedAt": "2024-01-01T00:00:00Z", "forge": "github" }
            ], "authState": "authenticated", "error": null, "requestId": "r1" })
        );
        let calls = gh.calls();
        assert!(calls.contains(
            &vec![
                "issue",
                "list",
                "--search",
                "2",
                "--json",
                "number,title,url,state,body,labels,updatedAt",
                "--limit",
                "5"
            ]
            .into_iter()
            .map(String::from)
            .collect()
        ));
        assert!(calls.contains(
            &vec![
                "pr",
                "list",
                "--search",
                "2",
                "--json",
                "number,title,url,state,body,labels,baseRefName,headRefName,updatedAt",
                "--limit",
                "5"
            ]
            .into_iter()
            .map(String::from)
            .collect()
        ));

        let legacy = msg(
            "github_search_request",
            &repo,
            json!({ "query": "x", "kinds": ["pr"] }),
        );
        let out = handle(&legacy, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(out.reply["message"]["type"], "github_search_response");
        let p = payload(&out);
        assert_eq!(p["items"].as_array().unwrap().len(), 1);
        assert_eq!(p["items"][0]["kind"], "pr");
        assert_eq!(p["featuresEnabled"], true);
        assert_eq!(p["githubFeaturesEnabled"], true);
        assert_eq!(p["authState"], "authenticated");
    }

    #[tokio::test]
    async fn github_enterprise_checkouts_route_gh_through_gh_host() {
        let repo = temp_repo();
        sh(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "git@ghes.p3test.io:acme/widgets.git",
            ],
        );
        resolve::remember("ghes.p3test.io", Some((ForgeId::GitHub, "ghes.p3test.io")));
        let dir = temp_dir();
        let bin = dir.join("gh");
        std::fs::write(
            &bin,
            "#!/bin/sh\necho \"[{\\\"number\\\":1,\\\"title\\\":\\\"$GH_HOST $4\\\",\\\"url\\\":\\\"u\\\",\\\"state\\\":\\\"OPEN\\\",\\\"labels\\\":[]}]\"\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let m = msg(
            "forge.search.request",
            &repo,
            json!({ "query": "https://ghes.p3test.io/acme/widgets/issues/9", "kinds": ["issue"] }),
        );
        assert!(claims(&m));
        let out = handle(&m, &ctx(), &bin.to_string_lossy()).await.unwrap();
        assert_eq!(payload(&out)["items"][0]["title"], "ghes.p3test.io 9");
        assert_eq!(payload(&out)["items"][0]["forge"], "github");
    }

    #[tokio::test]
    async fn search_reports_auth_and_missing_cli() {
        let repo = github_repo();
        let gh = FakeGh::new(&[(
            "list",
            1,
            "",
            "To get started with GitHub CLI, please run:  gh auth login",
        )]);
        let m = msg("github_search_request", &repo, json!({ "query": "x" }));
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(
            payload(&out),
            &json!({ "items": [], "featuresEnabled": false, "authState": "unauthenticated", "githubFeaturesEnabled": false, "error": null, "requestId": "r1" })
        );
        let m = msg("forge.search.request", &repo, json!({ "query": "x" }));
        let out = handle(&m, &ctx(), "/nonexistent/gh").await.unwrap();
        assert_eq!(
            payload(&out),
            &json!({ "items": [], "authState": "cli_missing", "error": null, "requestId": "r1" })
        );
    }

    #[tokio::test]
    async fn timeline_builds_sorted_items() {
        let repo = github_repo();
        let graphql = json!({ "data": { "repository": { "pullRequest": {
            "number": 5,
            "reviews": { "nodes": [
                { "id": "R1", "state": "APPROVED", "body": "", "bodyHTML": "", "url": "ru", "submittedAt": "2024-01-03T00:00:00Z",
                  "author": { "login": "alice", "url": "au", "avatarUrl": "av" } },
                { "id": "R2", "state": "PENDING", "body": "", "bodyHTML": "", "url": "", "submittedAt": null, "author": null }
            ], "pageInfo": { "hasNextPage": false } },
            "comments": { "nodes": [
                { "id": "C1", "body": "see ![x](https://github.com/user-attachments/assets/abc)",
                  "bodyHTML": "<p>see <img src=\"https://private-user-images.githubusercontent.com/1.png?jwt=a&amp;b\" alt=\"x\"></p>",
                  "url": "cu", "createdAt": "2024-01-01T00:00:00Z", "author": { "login": "bob" } }
            ], "pageInfo": { "hasNextPage": true } },
            "reviewThreads": { "nodes": [
                { "id": "T1", "path": "a.rs", "line": 3, "startLine": null, "isResolved": true, "isOutdated": false,
                  "comments": { "nodes": [
                    { "id": "TC1", "body": "nit", "bodyHTML": "", "url": "tu", "createdAt": "2024-01-02T00:00:00Z",
                      "author": { "login": "carol" }, "pullRequestReview": { "id": "R1" } }
                  ], "pageInfo": { "hasNextPage": false } } }
            ], "pageInfo": { "hasNextPage": false } }
        } } } });
        let gh = FakeGh::new(&[
            ("auth status", 0, "", ""),
            ("graphql", 0, &graphql.to_string(), ""),
        ]);
        let m = msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 5, "repoOwner": "acme", "repoName": "widgets" }),
        );
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(
            out.reply["message"]["type"],
            "pull_request_timeline_response"
        );
        let p = payload(&out);
        assert_eq!(p["prNumber"], 5);
        assert_eq!(p["truncated"], true);
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["githubFeaturesEnabled"], true);
        assert!(p.get("authState").is_none());
        let items = p["items"].as_array().unwrap();
        assert_eq!(
            items
                .iter()
                .map(|i| i["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["C1", "TC1", "R1"]
        );
        assert_eq!(
            items[0]["body"],
            "see ![x](https://private-user-images.githubusercontent.com/1.png?jwt=a&b)"
        );
        assert_eq!(items[0]["createdAt"], 1_704_067_200_000i64);
        assert_eq!(items[0]["authorUrl"], Value::Null);
        assert_eq!(items[1]["reviewId"], "R1");
        assert_eq!(
            items[1]["location"],
            json!({ "path": "a.rs", "line": 3, "threadId": "T1", "isResolved": true, "isOutdated": false })
        );
        assert_eq!(items[2]["reviewState"], "approved");
        let calls = gh.calls();
        assert_eq!(calls[0], vec!["auth", "status"]);
        assert_eq!(&calls[1][..3], &["api", "graphql", "-f"]);
        assert_eq!(
            &calls[1][4..],
            &["-F", "owner=acme", "-F", "name=widgets", "-F", "number=5"]
        );
    }

    #[tokio::test]
    async fn timeline_error_paths() {
        let repo = github_repo();
        let m = msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 5, "repoOwner": "ac me", "repoName": "w" }),
        );
        let out = handle(&m, &ctx(), "/nonexistent/gh").await.unwrap();
        assert_eq!(
            payload(&out)["error"]["message"],
            "Pull request timeline request has invalid PR identity"
        );
        assert_eq!(payload(&out)["githubFeaturesEnabled"], true);

        let m = msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 5, "repoOwner": "acme", "repoName": "widgets" }),
        );
        let out = handle(&m, &ctx(), "/nonexistent/gh").await.unwrap();
        assert_eq!(
            payload(&out),
            &json!({ "cwd": repo.to_string_lossy(), "prNumber": 5, "items": [], "truncated": false,
                "error": { "kind": "unknown", "message": "GitHub CLI is unavailable or not authenticated" },
                "requestId": "r1", "githubFeaturesEnabled": false, "authState": "cli_missing" })
        );

        let gh = FakeGh::new(&[
            ("auth status", 0, "", ""),
            (
                "graphql",
                1,
                "",
                "GraphQL: Could not resolve to a PullRequest with the number of 5.",
            ),
        ]);
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(
            payload(&out)["error"],
            json!({ "kind": "not_found", "message": "GraphQL: Could not resolve to a PullRequest with the number of 5." })
        );
        assert_eq!(payload(&out)["githubFeaturesEnabled"], true);
    }

    #[tokio::test]
    async fn check_details_collects_annotations_and_failed_job_logs() {
        let repo = github_repo();
        let gh = FakeGh::new(&[
            (
                "check-runs/11/annotations",
                0,
                r#"[{"path":"a.rs","start_line":1,"end_line":2,"annotation_level":"failure","message":"boom","title":""}]"#,
                "",
            ),
            (
                "check-runs/11",
                0,
                r#"{"id":11,"name":"build","status":"completed","conclusion":"failure","html_url":"h","details_url":null,"output":{"title":"t","summary":null,"extra":1},"check_suite":{"workflow_run":{"id":22}}}"#,
                "",
            ),
            (
                "runs/22/jobs",
                0,
                r#"{"jobs":[{"id":1,"name":"ok","status":"completed","conclusion":"success","html_url":"j1"},{"id":2,"name":"bad","status":"completed","conclusion":"failure","html_url":"j2","completed_at":"x"}]}"#,
                "",
            ),
            ("jobs/2/logs", 0, "l1\nl2", ""),
        ]);
        let m = msg(
            "checkout.github.get_check_details.request",
            &repo,
            json!({ "repoOwner": "acme", "repoName": "widgets", "checkRunId": 11 }),
        );
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(
            out.reply["message"]["type"],
            "checkout.github.get_check_details.response"
        );
        assert_eq!(
            payload(&out),
            &json!({ "cwd": repo.to_string_lossy(), "success": true, "details": {
                "checkRunId": 11, "workflowRunId": 22, "name": "build", "status": "completed", "conclusion": "failure",
                "url": "h", "detailsUrl": null, "output": { "title": "t", "summary": null },
                "annotations": [{ "path": "a.rs", "startLine": 1, "endLine": 2, "annotationLevel": "failure", "message": "boom" }],
                "failedJobs": [{ "jobId": 2, "name": "bad", "status": "completed", "conclusion": "failure", "url": "j2", "logTail": "l1\nl2", "logTruncated": false }],
                "truncated": false
            }, "error": null, "requestId": "r1" })
        );
        assert_eq!(
            gh.calls(),
            vec![
                vec!["api", "repos/acme/widgets/check-runs/11"],
                vec![
                    "api",
                    "repos/acme/widgets/check-runs/11/annotations",
                    "-f",
                    "per_page=20"
                ],
                vec![
                    "api",
                    "repos/acme/widgets/actions/runs/22/jobs",
                    "-f",
                    "per_page=100"
                ],
                vec!["api", "repos/acme/widgets/actions/jobs/2/logs"],
            ]
        );

        let m = msg(
            "checkout.forge.get_check_details.request",
            &repo,
            json!({ "repoOwner": "acme", "repoName": "widgets" }),
        );
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(
            out.reply["message"]["type"],
            "checkout.forge.get_check_details.response"
        );
        assert_eq!(
            payload(&out),
            &json!({ "cwd": repo.to_string_lossy(), "success": false, "details": null,
                "error": { "code": "UNKNOWN", "message": "Check details request must address a check by checkRunId or workflowRunId" }, "requestId": "r1" })
        );
    }

    const PR_VIEW: &str = r#"{"number":7,"url":"https://github.com/acme/widgets/pull/7","title":"Add","state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"feature","headRefOid":"abc","mergedAt":null,"reviewDecision":"APPROVED","mergeable":"MERGEABLE","headRepositoryOwner":{"login":"acme"},"statusCheckRollup":[{"__typename":"StatusContext","context":"ci","state":"SUCCESS","targetUrl":"t"}]}"#;

    fn facts_json(merge_state: &str, auto: bool) -> String {
        json!({ "data": { "repository": {
            "autoMergeAllowed": true, "mergeCommitAllowed": true, "squashMergeAllowed": true, "rebaseMergeAllowed": false,
            "viewerDefaultMergeMethod": "SQUASH",
            "pullRequest": { "mergeStateStatus": merge_state,
                "autoMergeRequest": if auto { json!({ "enabledAt": "x", "mergeMethod": "SQUASH", "enabledBy": { "login": "a" } }) } else { Value::Null },
                "viewerCanEnableAutoMerge": true, "viewerCanDisableAutoMerge": true }
        } } })
        .to_string()
    }

    /// A repository on GitHub Enterprise `host`, on branch `feature`.
    fn enterprise_repo(host: &str, slug: &str) -> String {
        resolve::remember(host, Some((ForgeId::GitHub, host)));
        let repo = temp_repo();
        let url = format!("https://{host}/{slug}.git");
        sh(&repo, &["remote", "add", "origin", &url]);
        sh(&repo, &["checkout", "-q", "-b", "feature"]);
        repo.to_string_lossy().into_owned()
    }

    async fn poll_all(gh: &FakeGh, cwds: &[(&str, bool)]) -> Vec<(String, Option<Value>)> {
        let polls = cwds.iter().map(|(cwd, asked)| batch::Poll {
            cwd: cwd.to_string(),
            asked: *asked,
        });
        let seen = std::sync::Mutex::new(Vec::new());
        let report = |cwd: &str, half: Option<Value>| {
            seen.lock().unwrap().push((cwd.to_string(), half));
        };
        poll_pull_requests(polls.collect(), &ctx(), &gh.bin, &report).await;
        let mut seen = seen.into_inner().unwrap();
        seen.sort_by_key(|(cwd, _)| cwds.iter().position(|(c, _)| c == cwd));
        seen
    }

    fn batch_answer(left: u32, repositories: Value) -> String {
        let mut data = repositories;
        data["rateLimit"] =
            json!({ "limit": 5000, "remaining": left, "resetAt": "2999-01-01T00:00:00Z" });
        json!({ "data": data }).to_string()
    }

    #[tokio::test]
    async fn background_polls_share_a_query_and_leave_a_reserve() {
        let host = "ghe-batch.test";
        let own = enterprise_repo(host, "acme/widgets");
        let none = enterprise_repo(host, "acme/empty");
        let fork = enterprise_repo(host, "me/fork");
        let gone = enterprise_repo(host, "acme/gone");
        let pr = |number: u32, owner: &str| {
            json!({ "number": number, "url": format!("https://{host}/acme/widgets/pull/{number}"),
                "title": "T", "state": "OPEN", "headRefName": "feature", "headRefOid": "x",
                "headRepositoryOwner": { "login": owner }, "mergeStateStatus": "CLEAN" })
        };
        let found = |prs: Value| {
            json!({ "owner": { "login": "acme" }, "isFork": false, "squashMergeAllowed": true,
                "pullRequests": { "nodes": prs } })
        };
        let first = batch_answer(
            4000,
            json!({
                // Another fork's branch of the same name is not this checkout's.
                "t0": found(json!([pr(9, "stranger"), pr(7, "Acme")])),
                "t1": found(json!([])),
                "t2": { "owner": { "login": "me" }, "isFork": true,
                    "parent": { "owner": { "login": "acme" }, "name": "upstream" },
                    "pullRequests": { "nodes": [] } },
                "t3": null }),
        );
        let second = batch_answer(4000, json!({ "t0": found(json!([pr(8, "me")])) }));
        let checks = json!({ "pullRequest": { "commits": { "nodes": [{ "commit": {
            "statusCheckRollup": { "contexts": { "nodes": [{ "__typename": "CheckRun",
                "name": "ci", "status": "IN_PROGRESS",
                "checkSuite": { "workflowRun": { "databaseId": 5, "workflow": { "name": "CI" } } }
            }] } } } }] } } });
        let checks = batch_answer(4000, json!({ "t0": checks }));
        let gh = FakeGh::new(&[
            ("FroggBatchPullRequestChecks", 0, &checks, ""),
            ("\"upstream\"", 0, &second, ""),
            // `gh` fails for the one it cannot see.
            (
                "FroggBatchPullRequestStatus",
                1,
                &first,
                "Could not resolve",
            ),
        ]);
        let all = [
            (own.as_str(), false),
            (&none, false),
            (&fork, false),
            (&gone, false),
        ];
        let seen = poll_all(&gh, &all).await;
        assert_eq!(gh.calls().len(), 4, "status, checks, and both for the fork");
        assert_eq!(seen.len(), 4);
        let half = |i: usize| seen[i].1.clone().unwrap();
        assert_eq!(half(0)["pullRequest"]["number"], 7);
        assert_eq!(half(0)["pullRequest"]["checksStatus"], "pending");
        assert_eq!(half(0)["pullRequest"]["checks"][0]["workflow"], "CI");
        let github = &half(0)["pullRequest"]["github"];
        assert_eq!(github["mergeStateStatus"], "CLEAN");
        assert_eq!(github["repository"]["squashMergeAllowed"], true);
        assert_eq!(half(1)["featuresEnabled"], true);
        assert_eq!(half(1)["pullRequest"], Value::Null);
        assert_eq!(half(1)["error"], Value::Null);
        assert_eq!(half(2)["pullRequest"]["number"], 8);
        assert!(half(3)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("acme/gone"));

        // Down to the reserve: no news, and nothing more is asked until the reset.
        let low = batch_answer(2000, json!({ "t0": found(json!([])) }));
        let gh = FakeGh::new(&[
            ("FroggBatchPullRequestStatus", 0, &low, ""),
            ("auth status", 0, "", ""),
            ("pr view", 1, "", "no pull requests found"),
            ("repo view", 0, "{}", ""),
        ]);
        assert_eq!(poll_all(&gh, &[(&own, false)]).await[0].1, None);
        assert!(batch::paused_until(host).is_some());
        assert_eq!(poll_all(&gh, &all).await.len(), 4);
        assert_eq!(gh.calls().len(), 1);
        // A checkout somebody waits for is still answered.
        let asked = poll_all(&gh, &[(&own, true), (&none, false)]).await;
        assert_eq!(asked[0].1.as_ref().unwrap()["featuresEnabled"], true);
        assert_eq!(asked[1].1, None);
    }

    #[tokio::test]
    async fn a_used_up_allowance_pauses_the_polls_until_it_is_back() {
        let host = "ghe-limit.test";
        let cwd = enterprise_repo(host, "acme/widgets");
        let gh = FakeGh::new(&[
            (
                "graphql",
                1,
                "",
                "gh: API rate limit exceeded for user ID 1",
            ),
            (
                "api rate_limit",
                0,
                r#"{"resources":{"graphql":{"remaining":0,"reset":32472144000}}}"#,
                "",
            ),
        ]);
        assert_eq!(poll_all(&gh, &[(&cwd, false)]).await[0].1, None);
        assert_eq!(batch::paused_until(host), Some(32_472_144_001_000));
    }

    fn feature_repo() -> PathBuf {
        let repo = github_repo();
        sh(&repo, &["checkout", "-q", "-b", "feature"]);
        repo
    }

    #[tokio::test]
    async fn pr_status_reports_the_current_pr_with_facts() {
        let repo = feature_repo();
        let facts = facts_json("CLEAN", false);
        let gh = FakeGh::new(&[
            ("auth status", 0, "", ""),
            ("pr view", 0, PR_VIEW, ""),
            ("graphql", 0, &facts, ""),
        ]);
        let out = handle(
            &msg("checkout_pr_status_request", &repo, json!({})),
            &ctx(),
            &gh.bin,
        )
        .await
        .unwrap();
        assert_eq!(out.reply["message"]["type"], "checkout_pr_status_response");
        let p = payload(&out);
        assert_eq!(p["authState"], "authenticated");
        assert_eq!(p["githubFeaturesEnabled"], true);
        assert_eq!(p["forge"], "github");
        assert_eq!(p["error"], Value::Null);
        let s = &p["status"];
        assert_eq!(s["forge"], "github");
        assert_eq!(s["number"], 7);
        assert_eq!(s["state"], "open");
        assert_eq!(s["projectPath"], "acme/widgets");
        assert_eq!(s["reviewDecision"], "approved");
        assert_eq!(
            s["checks"],
            json!([{ "name": "ci", "status": "success", "url": "t" }])
        );
        assert_eq!(s["checksStatus"], "success");
        assert_eq!(s["forgeSpecific"]["forge"], "github");
        assert_eq!(s["forgeSpecific"]["mergeStateStatus"], "CLEAN");
        assert!(s["github"].get("forge").is_none());
        assert_eq!(s["github"]["repository"]["squashMergeAllowed"], true);
        assert!(out.refresh.is_empty());
        let calls = gh.calls();
        assert_eq!(calls[1][..3], ["pr", "view", "--json"]);
        assert!(calls[1][3].ends_with(",statusCheckRollup"));
        assert_eq!(
            calls[2][4..],
            ["-F", "owner=acme", "-F", "name=widgets", "-F", "number=7"]
        );
    }

    #[tokio::test]
    async fn pr_status_auth_states() {
        let repo = feature_repo();
        let out = handle(
            &msg("checkout_pr_status_request", &repo, json!({})),
            &ctx(),
            "/nonexistent/gh",
        )
        .await
        .unwrap();
        assert_eq!(
            payload(&out),
            &json!({ "cwd": repo.to_string_lossy(), "status": null, "githubFeaturesEnabled": false, "authState": "cli_missing",
                "forge": "github", "error": null, "requestId": "r1" })
        );
        let gh = FakeGh::new(&[(
            "auth status",
            1,
            "",
            "You are not logged into any GitHub hosts. Run gh auth login",
        )]);
        let out = handle(
            &msg("checkout_pr_status_request", &repo, json!({})),
            &ctx(),
            &gh.bin,
        )
        .await
        .unwrap();
        assert_eq!(payload(&out)["authState"], "unauthenticated");
        // No PR from view or list: authenticated, null status.
        let gh = FakeGh::new(&[
            ("auth status", 0, "", ""),
            (
                "pr view",
                1,
                "",
                "no pull requests found for branch \"feature\"",
            ),
            (
                "repo view",
                0,
                r#"{"owner":{"login":"acme"},"name":"widgets","parent":null}"#,
                "",
            ),
            ("pr list", 0, "[]", ""),
        ]);
        let out = handle(
            &msg("checkout_pr_status_request", &repo, json!({})),
            &ctx(),
            &gh.bin,
        )
        .await
        .unwrap();
        assert_eq!(payload(&out)["status"], Value::Null);
        assert_eq!(payload(&out)["authState"], "authenticated");
        assert_eq!(
            gh.calls()[3][..8],
            ["pr", "list", "--state", "all", "--head", "feature", "--limit", "10"]
        );
        // A command failure is an error with features still enabled.
        let gh = FakeGh::new(&[("auth status", 0, "", ""), ("pr view", 1, "", "HTTP 502")]);
        let out = handle(
            &msg("checkout_pr_status_request", &repo, json!({})),
            &ctx(),
            &gh.bin,
        )
        .await
        .unwrap();
        let p = payload(&out);
        assert_eq!(p["githubFeaturesEnabled"], true);
        assert_eq!(p["error"]["code"], "UNKNOWN");
        assert!(p["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("GitHub CLI command failed: gh pr view --json"));
    }

    #[tokio::test]
    async fn pr_merge_checks_fresh_facts_then_merges() {
        let repo = feature_repo();
        let facts = facts_json("CLEAN", false);
        let gh = FakeGh::new(&[
            ("auth status", 0, "", ""),
            ("pr view", 0, PR_VIEW, ""),
            ("graphql", 0, &facts, ""),
            ("pr merge", 0, "", ""),
        ]);
        let out = handle(
            &msg(
                "checkout_pr_merge_request",
                &repo,
                json!({ "mergeMethod": "squash" }),
            ),
            &ctx(),
            &gh.bin,
        )
        .await
        .unwrap();
        assert_eq!(
            payload(&out),
            &json!({ "cwd": repo.to_string_lossy(), "success": true, "error": null, "requestId": "r1" })
        );
        assert_eq!(out.refresh, vec![repo.to_string_lossy().to_string()]);
        assert_eq!(
            gh.calls().last().unwrap(),
            &["pr", "merge", "7", "--squash"]
        );

        let out = handle(
            &msg(
                "checkout_pr_merge_request",
                &repo,
                json!({ "mergeMethod": "rebase" }),
            ),
            &ctx(),
            &gh.bin,
        )
        .await
        .unwrap();
        assert_eq!(
            payload(&out)["error"]["message"],
            "Direct merge is not available because rebase is disabled"
        );
        assert!(out.refresh.is_empty());

        let blocked = facts_json("BLOCKED", false);
        let gh = FakeGh::new(&[
            ("auth status", 0, "", ""),
            ("pr view", 0, PR_VIEW, ""),
            ("graphql", 0, &blocked, ""),
        ]);
        let out = handle(
            &msg(
                "checkout_pr_merge_request",
                &repo,
                json!({ "mergeMethod": "squash" }),
            ),
            &ctx(),
            &gh.bin,
        )
        .await
        .unwrap();
        assert_eq!(
            payload(&out)["error"]["message"],
            "GitHub does not report this pull request as ready for direct merge"
        );

        let out = handle(
            &msg(
                "checkout_pr_merge_request",
                &repo,
                json!({ "mergeMethod": "squash" }),
            ),
            &ctx(),
            "/nonexistent/gh",
        )
        .await
        .unwrap();
        assert_eq!(
            payload(&out)["error"]["message"],
            "Unable to determine current change request number for merge"
        );
    }

    #[tokio::test]
    async fn auto_merge_enable_and_disable() {
        let repo = feature_repo();
        let blocked = facts_json("BLOCKED", false);
        let gh = FakeGh::new(&[
            ("auth status", 0, "", ""),
            ("pr view", 0, PR_VIEW, ""),
            ("graphql", 0, &blocked, ""),
            ("pr merge", 0, "", ""),
        ]);
        let m = msg(
            "checkout.forge.set_auto_merge.request",
            &repo,
            json!({ "enabled": true, "mergeMethod": "merge" }),
        );
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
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
            gh.calls().last().unwrap(),
            &["pr", "merge", "7", "--auto", "--merge"]
        );

        let m = msg(
            "checkout.github.set_auto_merge.request",
            &repo,
            json!({ "enabled": true }),
        );
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(
            out.reply["message"]["type"],
            "checkout.github.set_auto_merge.response"
        );
        assert_eq!(
            payload(&out)["error"]["message"],
            "mergeMethod is required when enabling auto-merge"
        );

        let m = msg(
            "checkout.forge.set_auto_merge.request",
            &repo,
            json!({ "enabled": false }),
        );
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(payload(&out)["enabled"], false);
        assert_eq!(
            payload(&out)["error"]["message"],
            "Auto-merge is not enabled for this pull request"
        );

        let on = facts_json("BLOCKED", true);
        let gh = FakeGh::new(&[
            ("auth status", 0, "", ""),
            ("pr view", 0, PR_VIEW, ""),
            ("graphql", 0, &on, ""),
            ("pr merge", 0, "", ""),
        ]);
        let out = handle(&m, &ctx(), &gh.bin).await.unwrap();
        assert_eq!(payload(&out)["success"], true);
        assert_eq!(
            gh.calls().last().unwrap(),
            &["pr", "merge", "7", "--disable-auto"]
        );
    }

    #[tokio::test]
    async fn ci_list_runs_builds_runs_jobs_needs_and_history() {
        let repo = feature_repo();
        let runs = json!({ "workflow_runs": [
            { "id": 100, "name": "CI", "workflow_id": 1, "path": ".github/workflows/ci.yml", "head_sha": "abc", "run_number": 3,
              "event": "push", "status": "in_progress", "conclusion": null, "html_url": "r3", "head_branch": "feature",
              "run_started_at": "2024-01-01T00:00:00Z", "updated_at": "2024-01-01T00:01:00Z" },
            { "id": 99, "name": "CI", "workflow_id": 1, "path": ".github/workflows/ci.yml", "head_sha": "old", "run_number": 2,
              "status": "completed", "conclusion": "success", "head_branch": "feature",
              "run_started_at": "2024-01-01T00:00:00Z", "updated_at": "2024-01-01T00:00:30Z" }
        ]});
        let jobs = json!({ "jobs": [
            { "id": 1, "name": "lint", "status": "completed", "conclusion": "success", "runner_name": "r", "runner_group_name": "GitHub Actions", "labels": ["ubuntu"],
              "steps": [{ "name": "s", "status": "completed", "conclusion": "success" }] },
            { "id": 2, "name": "Build linux", "status": "in_progress", "steps": [
                { "name": "a", "status": "completed", "conclusion": "success" }, { "name": "b", "status": "in_progress" } ] }
        ]});
        let yaml =
            "jobs:\n  lint: {}\n  build:\n    name: Build ${{ matrix.os }}\n    needs: lint\n";
        let content = json!({ "encoding": "base64", "content": b64(yaml) });
        let gh = FakeGh::new(&[
            ("actions/runs?per_page=100", 0, &runs.to_string(), ""),
            ("runs/100/jobs", 0, &jobs.to_string(), ""),
            ("runs/99/jobs", 0, r#"{"jobs":[]}"#, ""),
            (
                "contents/.github/workflows/ci.yml?ref=abc",
                0,
                &content.to_string(),
                "",
            ),
        ]);
        let out = handle(
            &msg("checkout.ci.list_runs.request", &repo, json!({})),
            &ctx(),
            &gh.bin,
        )
        .await
        .unwrap();
        assert_eq!(
            out.reply["message"]["type"],
            "checkout.ci.list_runs.response"
        );
        let p = payload(&out);
        assert_eq!(p["branch"], "feature");
        assert_eq!(p["providers"], json!(["githubActions"]));
        assert_eq!(p["providerErrors"], json!([]));
        assert_eq!(p["error"], Value::Null);
        let runs = p["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1);
        let run = &runs[0];
        assert_eq!(run["id"], "githubActions:run:100");
        assert_eq!(run["status"], "running");
        assert_eq!(run["completedAt"], Value::Null);
        assert_eq!(run["progress"], 0.75);
        assert_eq!(
            run["history"],
            json!([{ "number": 2, "status": "success", "durationSec": 30 }])
        );
        let jobs = run["jobs"].as_array().unwrap();
        assert_eq!(
            jobs[0]["runner"],
            json!({ "name": "r", "hosted": true, "labels": ["ubuntu"] })
        );
        assert_eq!(jobs[0]["progress"], 1);
        assert_eq!(jobs[1]["progress"], 0.5);
        assert_eq!(jobs[1]["needs"], json!(["githubActions:job:1"]));

        // Another repository: this one's runs were only just read.
        let repo = feature_repo();
        let gh = FakeGh::new(&[("actions/runs", 1, "", "HTTP 403: rate limit exceeded")]);
        let out = handle(
            &msg("checkout.ci.list_runs.request", &repo, json!({})),
            &ctx(),
            &gh.bin,
        )
        .await
        .unwrap();
        let p = payload(&out);
        assert_eq!(p["runs"], json!([]));
        assert_eq!(p["providerErrors"][0]["provider"], "githubActions");

        std::fs::write(repo.join("frogg.json"), r#"{"ci":{"githubActions":false}}"#).unwrap();
        let out = handle(
            &msg("checkout.ci.list_runs.request", &repo, json!({})),
            &ctx(),
            &gh.bin,
        )
        .await
        .unwrap();
        assert_eq!(payload(&out)["providers"], json!([]));
    }

    fn b64(text: &str) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in text.as_bytes().chunks(3) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |acc, (i, b)| acc | (*b as u32) << (16 - 8 * i));
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    #[test]
    fn helpers_match_ts() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:01.5Z"), Some(1500));
        assert_eq!(
            parse_iso_ms("2024-01-01T02:00:00+02:00"),
            Some(1_704_067_200_000)
        );
        assert_eq!(parse_optional_time(Some("garbage")), 0);
        assert_eq!(parse_job_id("githubActions:job:12"), Some(12));
        assert_eq!(parse_job_id("githubActions:job:0"), None);
        assert_eq!(tail_lines("a\nb\n  \n", None), vec!["a", "b"]);
        assert_eq!(sanitize_name(""), "job");
        let (tail, truncated) = cap_check_log_tail(&"x\n".repeat(300));
        assert!(truncated);
        assert_eq!(tail.split('\n').count(), 200);
        assert_eq!(
            normalize_search_query("https://github.com/a/b/issues/12#x", None),
            "12"
        );
        assert_eq!(
            normalize_search_query("https://gitlab.com/a/b/issues/12", None),
            "https://gitlab.com/a/b/issues/12"
        );
        assert_eq!(
            normalize_search_kinds(Some(&json!(["github-issue", "pr"]))),
            vec!["issue", "change_request"]
        );
    }
}
