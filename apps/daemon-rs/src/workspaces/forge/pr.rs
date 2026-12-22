//! Current-PR status, merge and auto-merge for GitHub checkouts. Ports the path
//! Node's workspace snapshot takes (`loadForgeSnapshot` → `getPullRequestStatus`
//! → `getCheckoutSnapshotFacts` lookup target → `GitHubService.getCurrentPullRequestStatus`),
//! without its caches: every request asks `gh` afresh.

use super::{command_error, gh_json, gh_run, parse_optional_time, remote_host_and_path, GhError};
use crate::workspaces::git::{self, checkout_error, Ctx};
use crate::workspaces::Outcome;
use serde_json::{json, Map, Value};
use std::path::Path;

const BASE_FIELDS: &str = "number,url,title,state,isDraft,baseRefName,headRefName,headRefOid,mergedAt,reviewDecision,mergeable,headRepositoryOwner";

const FACTS_QUERY: &str = "
query PullRequestStatusFacts($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    autoMergeAllowed
    mergeCommitAllowed
    squashMergeAllowed
    rebaseMergeAllowed
    viewerDefaultMergeMethod
    pullRequest(number: $number) {
      mergeStateStatus
      autoMergeRequest {
        enabledAt
        mergeMethod
        enabledBy {
          login
        }
      }
      viewerCanEnableAutoMerge
      viewerCanDisableAutoMerge
      viewerCanMergeAsAdmin
      viewerCanUpdateBranch
      isMergeQueueEnabled
      isInMergeQueue
    }
  }
}";

fn status_fields() -> String {
    format!("{BASE_FIELDS},statusCheckRollup")
}

// ---------------------------------------------------------------------------
// Lookup target (`resolveFactsPullRequestLookupTarget` + `addHeadShaToPullRequestLookupTarget`)

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub head_ref: String,
    pub head_sha: Option<String>,
    pub head_owner: Option<String>,
}

impl Target {
    fn plain(head_ref: &str) -> Self {
        Self {
            head_ref: head_ref.into(),
            head_sha: None,
            head_owner: None,
        }
    }
}

/// Host-agnostic `owner/name` (`parseRepositoryIdentityFromRemote`).
fn repo_identity(url: Option<&str>) -> Option<String> {
    let (_, path) = remote_host_and_path(url?)?;
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    (segs.len() == 2).then(|| format!("{}/{}", segs[0], segs[1]))
}

/// GitHub-only `owner/name` (`parseGitHubRepoFromRemote`).
fn github_repo(url: Option<&str>) -> Option<String> {
    super::github_slug(url?)
}

fn same_repo(a: &Option<String>, b: &Option<String>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.to_lowercase() == b.to_lowercase())
}

fn merge_head_ref(merge_ref: Option<&str>) -> Option<String> {
    let rest = merge_ref?.strip_prefix("refs/heads/")?.trim();
    (!rest.is_empty()).then(|| rest.to_string())
}

fn push_head_ref(refspec: Option<&str>) -> Option<String> {
    let n = refspec?.trim();
    let n = n.strip_prefix('+').unwrap_or(n);
    let rest = n.strip_prefix("HEAD:refs/heads/")?.trim();
    (!rest.is_empty()).then(|| rest.to_string())
}

pub struct BranchConfig<'a> {
    pub current: &'a str,
    pub remote_name: Option<&'a str>,
    pub merge_ref: Option<&'a str>,
    pub remote_url: Option<&'a str>,
    pub origin_url: Option<&'a str>,
    pub base_ref: Option<&'a str>,
}

/// `buildPullRequestLookupTargetFromBranchConfig`.
pub fn target_from_branch_config(c: &BranchConfig) -> Target {
    let tracked = merge_head_ref(c.merge_ref);
    let (Some(_), Some(tracked)) = (c.remote_name, tracked) else {
        return Target::plain(c.current);
    };
    let remote_repo = repo_identity(c.remote_url);
    let origin_repo = repo_identity(c.origin_url);
    let same = same_repo(&remote_repo, &origin_repo);
    let owner = match &remote_repo {
        Some(r) if !same => r.split('/').next().map(str::to_string),
        _ => None,
    };
    let base = c.base_ref.map(git::branch_name_from_ref);
    let identifies = c.current == tracked
        || owner.as_ref().is_some_and(|o| {
            c.current == format!("{o}/{tracked}")
                || c.current == format!("{}/{tracked}", o.to_lowercase())
        });
    if Some(&tracked) == base.as_ref() && !identifies {
        return Target::plain(c.current);
    }
    Target {
        head_ref: tracked,
        head_sha: None,
        head_owner: if same { None } else { owner },
    }
}

/// `buildPullRequestLookupTargetFromPushConfig`.
fn target_from_push_config(
    current: &str,
    push_refspec: Option<&str>,
    push_url: Option<&str>,
    origin_url: Option<&str>,
    base_ref: Option<&str>,
) -> Option<Target> {
    let pushed = push_head_ref(push_refspec)?;
    if pushed == current {
        return None;
    }
    let remote_repo = github_repo(push_url);
    let origin_repo = github_repo(origin_url);
    let same = same_repo(&remote_repo, &origin_repo);
    let owner = match &remote_repo {
        Some(r) if !same => r.split('/').next().map(str::to_string),
        _ => None,
    };
    let base = base_ref.map(git::branch_name_from_ref);
    if Some(&pushed) == base.as_ref() && owner.is_none() {
        return None;
    }
    Some(Target {
        head_ref: pushed,
        head_sha: None,
        head_owner: owner,
    })
}

/// `getFroggWorktreeChangeRequestHintForBranch` over worktree metadata.
pub fn target_from_metadata(metadata: Option<&Value>, current: &str) -> Option<Target> {
    let t = metadata?.get("changeRequestLookupTarget")?;
    let head_ref = t.get("headRef")?.as_str()?;
    let owner = t
        .get("headRepositoryOwner")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let matches = match t
        .get("localBranchName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(local) => local == current,
        None => match owner {
            Some(o) => {
                let normalized = o.trim().to_lowercase();
                let legacy_ok = !normalized.is_empty()
                    && normalized
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
                current == format!("{o}/{head_ref}")
                    || (legacy_ok && current == format!("{normalized}/{head_ref}"))
            }
            None => current == head_ref,
        },
    };
    matches.then(|| Target {
        head_ref: head_ref.into(),
        head_sha: None,
        head_owner: owner.map(str::to_string),
    })
}

pub struct Facts {
    pub branch: Option<String>,
    pub frogg_owned: bool,
    pub target: Option<Target>,
}

pub async fn facts(cwd: &str, ctx: &Ctx) -> Facts {
    let branch = git::current_branch(cwd).await;
    let origin = git::origin_url(cwd).await;
    let frogg_root = ctx.frogg_worktree_root_for(cwd);
    let metadata = match &frogg_root {
        Some(_) => {
            let root = git::worktree_root(cwd).await.unwrap_or_else(|| cwd.into());
            git::read_worktree_metadata(Path::new(&root))
        }
        None => None,
    };
    let stored = git::stored_base_ref(metadata.as_ref());
    let base = match stored {
        Some(s) => Some(s),
        None => git::default_branch(cwd).await.ok().flatten(),
    };
    let Some(current) = branch.clone() else {
        return Facts {
            branch,
            frogg_owned: frogg_root.is_some(),
            target: None,
        };
    };
    let mut target = match target_from_metadata(metadata.as_ref(), &current) {
        Some(t) => t,
        None => {
            let remote_name = git::config_value(cwd, &format!("branch.{current}.remote")).await;
            let (mut merge_ref, mut remote_url) = (None, None);
            if let Some(name) = &remote_name {
                merge_ref = git::config_value(cwd, &format!("branch.{current}.merge")).await;
                remote_url = if name == "origin" {
                    origin.clone()
                } else {
                    git::config_value(cwd, &format!("remote.{name}.url")).await
                };
            }
            let t = target_from_branch_config(&BranchConfig {
                current: &current,
                remote_name: remote_name.as_deref(),
                merge_ref: merge_ref.as_deref(),
                remote_url: remote_url.as_deref(),
                origin_url: origin.as_deref(),
                base_ref: base.as_deref(),
            });
            if t.head_ref == current && t.head_owner.is_none() {
                match git::config_value(cwd, &format!("branch.{current}.pushRemote")).await {
                    Some(push_remote) => {
                        let refspec =
                            git::config_value(cwd, &format!("remote.{push_remote}.push")).await;
                        let push_url =
                            git::config_value(cwd, &format!("remote.{push_remote}.url")).await;
                        target_from_push_config(
                            &current,
                            refspec.as_deref(),
                            push_url.as_deref(),
                            origin.as_deref(),
                            base.as_deref(),
                        )
                        .unwrap_or(t)
                    }
                    None => t,
                }
            } else {
                t
            }
        }
    };
    target.head_sha = git::read_trimmed(cwd, &["rev-parse", "HEAD"]).await;
    Facts {
        branch,
        frogg_owned: frogg_root.is_some(),
        target: Some(target),
    }
}

// ---------------------------------------------------------------------------
// gh status resolution (`resolveCurrentPullRequestView` + facts)

pub(super) struct Candidate {
    pub(super) status: Map<String, Value>,
    head_sha: Option<String>,
    pub(super) head_owner: Option<String>,
}

fn is_no_pr_found(err: &GhError) -> bool {
    matches!(err, GhError::Command { stderr, .. } if stderr.to_lowercase().contains("no pull requests found"))
}

/// `runCurrentPullRequestStatusCommand`: falls back to the base fields when the
/// token cannot read `statusCheckRollup`.
async fn run_status_command(gh: &str, cwd: &str, args: &[&str]) -> Result<String, GhError> {
    let fields = status_fields();
    let mut full: Vec<&str> = args.to_vec();
    full.extend(["--json", fields.as_str()]);
    match gh_run(gh, cwd, &full, &[]).await {
        Err(GhError::Command { stderr, .. })
            if stderr.to_lowercase().contains("statuscheckrollup") =>
        {
            let mut base: Vec<&str> = args.to_vec();
            base.extend(["--json", BASE_FIELDS]);
            gh_run(gh, cwd, &base, &[]).await
        }
        other => other,
    }
}

fn parse_json_text(args: &[&str], stdout: &str, fallback: &str) -> Result<Value, GhError> {
    let text = if stdout.is_empty() { fallback } else { stdout };
    serde_json::from_str(text).map_err(|_| {
        command_error(
            args,
            format!("gh did not return valid JSON ({} bytes)", text.len()),
        )
    })
}

/// `parseGitHubPullRequestRepo`: owner/name from a `/owner/name/pull/N` URL.
fn pr_repo(url: &str) -> Option<(String, String)> {
    let rest = url.split_once("://")?.1;
    let path = rest.split_once('/').map_or("", |(_, p)| p);
    let path = path.split(['?', '#']).next().unwrap_or("");
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segs.as_slice() {
        [owner, name, "pull", ..] => Some((owner.to_string(), name.to_string())),
        _ => None,
    }
}

fn str_field<'a>(item: &'a Value, key: &str) -> &'a str {
    item.get(key).and_then(Value::as_str).unwrap_or("")
}

/// `toCurrentPullRequestCandidate` / `toCurrentPullRequestStatus`.
pub(super) fn to_candidate(item: &Value, fallback_head: &str, now_ms: i64) -> Option<Candidate> {
    let url = str_field(item, "url");
    let title = str_field(item, "title");
    if url.is_empty() || title.is_empty() {
        return None;
    }
    let merged_at = item
        .get("mergedAt")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let raw_state = str_field(item, "state");
    let state = if merged_at.is_some() {
        "merged".to_string()
    } else {
        raw_state
            .trim()
            .is_empty()
            .then(String::new)
            .unwrap_or_else(|| raw_state.to_lowercase())
    };
    let checks = parse_status_check_rollup(item.get("statusCheckRollup"), now_ms);
    let mut s = Map::new();
    if let Some(n) = item.get("number").filter(|v| v.is_number()) {
        s.insert("number".into(), n.clone());
    }
    if let Some((owner, name)) = pr_repo(url) {
        s.insert("repoOwner".into(), json!(owner));
        s.insert("repoName".into(), json!(name));
    }
    let head = str_field(item, "headRefName");
    let mergeable = match str_field(item, "mergeable") {
        m @ ("MERGEABLE" | "CONFLICTING" | "UNKNOWN") => m,
        _ => "UNKNOWN",
    };
    s.insert("url".into(), json!(url));
    s.insert("title".into(), json!(title));
    s.insert("state".into(), json!(state));
    s.insert("baseRefName".into(), json!(str_field(item, "baseRefName")));
    s.insert(
        "headRefName".into(),
        json!(if head.is_empty() { fallback_head } else { head }),
    );
    s.insert("isMerged".into(), json!(merged_at.is_some()));
    s.insert(
        "isDraft".into(),
        json!(item
            .get("isDraft")
            .and_then(Value::as_bool)
            .unwrap_or(false)),
    );
    s.insert("mergeable".into(), json!(mergeable));
    s.insert("checksStatus".into(), json!(checks_status(&checks)));
    s.insert("checks".into(), Value::Array(checks));
    s.insert(
        "reviewDecision".into(),
        match item.get("reviewDecision").and_then(Value::as_str) {
            Some("APPROVED") => json!("approved"),
            Some("CHANGES_REQUESTED") => json!("changes_requested"),
            Some("REVIEW_REQUIRED") => json!("pending"),
            _ => Value::Null,
        },
    );
    Some(Candidate {
        status: s,
        head_sha: item
            .get("headRefOid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        head_owner: item
            .pointer("/headRepositoryOwner/login")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    })
}

pub(super) fn checks_status(checks: &[Value]) -> &'static str {
    if checks.is_empty() {
        "none"
    } else if checks.iter().any(|c| c["status"] == "failure") {
        "failure"
    } else if checks.iter().any(|c| c["status"] == "pending") {
        "pending"
    } else {
        "success"
    }
}

/// `parseStatusCheckRollup`: one check per name, the most recent wins.
pub fn parse_status_check_rollup(value: Option<&Value>, now_ms: i64) -> Vec<Value> {
    let entries = match value {
        Some(Value::Array(a)) => a,
        Some(Value::Object(o)) => match o.get("contexts") {
            Some(Value::Array(a)) => a,
            _ => return vec![],
        },
        _ => return vec![],
    };
    let mut order: Vec<String> = Vec::new();
    let mut best: std::collections::HashMap<String, (Value, f64)> = Default::default();
    for entry in entries {
        let Some((check, recency)) = build_check(entry, now_ms) else {
            continue;
        };
        let name = check["name"].as_str().unwrap_or("").to_string();
        match best.get(&name) {
            Some((_, r)) if recency <= *r => {}
            existing => {
                if existing.is_none() {
                    order.push(name.clone());
                }
                best.insert(name, (check, recency));
            }
        }
    }
    order
        .into_iter()
        .filter_map(|n| best.remove(&n).map(|(c, _)| c))
        .collect()
}

fn opt_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn build_check(entry: &Value, now_ms: i64) -> Option<(Value, f64)> {
    match opt_str(entry, "__typename")? {
        "CheckRun" => {
            let name = opt_str(entry, "name")?;
            let status = if opt_str(entry, "status") != Some("COMPLETED") {
                "pending"
            } else {
                match opt_str(entry, "conclusion") {
                    Some("SUCCESS") => "success",
                    Some("FAILURE" | "TIMED_OUT" | "ACTION_REQUIRED") => "failure",
                    Some("CANCELLED") => "cancelled",
                    Some("SKIPPED" | "NEUTRAL") => "skipped",
                    _ => "pending",
                }
            };
            let mut c = Map::new();
            c.insert("name".into(), json!(name));
            c.insert("status".into(), json!(status));
            c.insert("url".into(), json!(opt_str(entry, "detailsUrl")));
            if let Some(w) = opt_str(entry, "workflowName").filter(|w| !w.trim().is_empty()) {
                c.insert("workflow".into(), json!(w));
            }
            if let Some(id) = entry.get("databaseId").filter(|v| v.is_number()) {
                c.insert("checkRunId".into(), id.clone());
            }
            let run_id = entry
                .pointer("/checkSuite/workflowRun/databaseId")
                .filter(|v| v.is_number());
            if let Some(id) = run_id {
                c.insert("workflowRunId".into(), id.clone());
            }
            let started = parse_optional_time(opt_str(entry, "startedAt"));
            let completed = parse_optional_time(opt_str(entry, "completedAt"));
            if started > 0 {
                let ended = if completed > 0 { completed } else { now_ms };
                if ended >= started {
                    c.insert(
                        "duration".into(),
                        json!(format_duration((ended - started) / 1000)),
                    );
                }
            }
            let recency = match run_id.and_then(Value::as_f64) {
                Some(id) => id,
                None => {
                    // `completedAt ?? startedAt`: only a null/absent completedAt falls through.
                    let source = match entry.get("completedAt") {
                        Some(Value::String(s)) => Some(s.as_str()),
                        _ => opt_str(entry, "startedAt"),
                    };
                    parse_optional_time(source) as f64
                }
            };
            Some((Value::Object(c), recency))
        }
        "StatusContext" => {
            let name = opt_str(entry, "context")?;
            let status = match opt_str(entry, "state") {
                Some("SUCCESS") => "success",
                Some("FAILURE" | "ERROR") => "failure",
                _ => "pending",
            };
            Some((
                json!({ "name": name, "status": status, "url": opt_str(entry, "targetUrl") }),
                parse_optional_time(opt_str(entry, "createdAt")) as f64,
            ))
        }
        _ => None,
    }
}

fn format_duration(total: i64) -> String {
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(format!("{h}h"));
    }
    if m > 0 {
        parts.push(format!("{m}m"));
    }
    if s > 0 || parts.is_empty() {
        parts.push(format!("{s}s"));
    }
    parts.join(" ")
}

fn state_rank(c: &Candidate) -> u8 {
    if c.status["state"] == "open" || c.status["isDraft"] == true {
        0
    } else if c.status["state"] == "merged" {
        1
    } else {
        2
    }
}

/// `pickPullRequestCandidate`.
pub(super) fn pick(
    candidates: Vec<Candidate>,
    t: &Target,
    owner: Option<&str>,
) -> Option<Candidate> {
    let mut matching: Vec<Candidate> = candidates
        .into_iter()
        .filter(|c| {
            c.status["headRefName"] == t.head_ref.as_str()
                && c.status.get("repoOwner").is_some()
                && (c.status["state"] == "open"
                    || (t.head_sha.is_some() && c.head_sha == t.head_sha))
                && owner.map_or(true, |o| c.head_owner.as_deref() == Some(o))
        })
        .collect();
    let exact = |c: &Candidate| t.head_sha.is_some() && c.head_sha == t.head_sha;
    matching.sort_by(|a, b| {
        state_rank(a)
            .cmp(&state_rank(b))
            .then_with(|| exact(b).cmp(&exact(a)))
    });
    matching.into_iter().next()
}

async fn resolve_view(
    gh: &str,
    cwd: &str,
    t: &Target,
    now_ms: i64,
) -> Result<Option<Map<String, Value>>, GhError> {
    let view = match run_status_command(gh, cwd, &["pr", "view"]).await {
        Ok(stdout) => {
            let v = parse_json_text(&["pr", "view"], &stdout, "{}")?;
            to_candidate(&v, &t.head_ref, now_ms)
        }
        Err(e) if is_no_pr_found(&e) => None,
        Err(e) => return Err(e),
    };
    if let Some(m) = pick(view.into_iter().collect(), t, t.head_owner.as_deref()) {
        return Ok(Some(m.status));
    }
    let mut list_head = t.head_ref.clone();
    let mut list_repo = None;
    let mut owner = t.head_owner.clone();
    if owner.is_none() {
        let args = ["repo", "view", "--json", "owner,name,parent"];
        let repo = match gh_json(gh, cwd, &args, "{}").await {
            Ok(v) => Some(v),
            Err(e @ (GhError::Missing | GhError::Auth { .. })) => return Err(e),
            Err(_) => None,
        };
        let login = |v: Option<&Value>, p: &str| {
            v.and_then(|v| v.pointer(p))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let Some(fork_owner) = login(repo.as_ref(), "/owner/login") else {
            return Ok(None);
        };
        if let (Some(po), Some(pn)) = (
            login(repo.as_ref(), "/parent/owner/login"),
            login(repo.as_ref(), "/parent/name"),
        ) {
            list_head = format!("{fork_owner}:{}", t.head_ref);
            list_repo = Some(format!("{po}/{pn}"));
        }
        owner = Some(fork_owner);
    }
    let mut args: Vec<&str> = vec!["pr", "list"];
    if let Some(r) = &list_repo {
        args.extend(["--repo", r.as_str()]);
    }
    args.extend([
        "--state",
        "all",
        "--head",
        list_head.as_str(),
        "--limit",
        "10",
    ]);
    let candidates = match run_status_command(gh, cwd, &args).await {
        Ok(stdout) => match parse_json_text(&args, &stdout, "[]")? {
            Value::Array(items) => items
                .iter()
                .filter_map(|i| to_candidate(i, &t.head_ref, now_ms))
                .collect(),
            _ => vec![],
        },
        Err(e) if is_no_pr_found(&e) => vec![],
        Err(e) => return Err(e),
    };
    Ok(pick(candidates, t, owner.as_deref()).map(|c| c.status))
}

/// `loadPullRequestGithubFacts`: None on a command failure or no PR.
async fn load_facts(
    gh: &str,
    cwd: &str,
    owner: &str,
    name: &str,
    number: &Value,
) -> Result<Option<Value>, GhError> {
    let (q, o, n, num) = (
        format!("query={FACTS_QUERY}"),
        format!("owner={owner}"),
        format!("name={name}"),
        format!("number={number}"),
    );
    let args: [&str; 10] = ["api", "graphql", "-f", &q, "-F", &o, "-F", &n, "-F", &num];
    let parsed = match gh_json(gh, cwd, &args, "{}").await {
        Ok(v) => v,
        Err(GhError::Command { .. }) => return Ok(None),
        Err(e) => return Err(e),
    };
    let Some(repo) = parsed.pointer("/data/repository").filter(|v| v.is_object()) else {
        return Ok(None);
    };
    let Some(pr) = repo.get("pullRequest").filter(|v| v.is_object()) else {
        return Ok(None);
    };
    Ok(Some(facts_from(repo, pr)))
}

/// The merge facts in a repository and a pull request of GitHub's GraphQL.
pub(super) fn facts_from(repo: &Value, pr: &Value) -> Value {
    let b = |v: &Value, k: &str| json!(v.get(k).and_then(Value::as_bool).unwrap_or(false));
    let s = |v: &Value, k: &str| json!(v.get(k).and_then(Value::as_str));
    let auto = match pr.get("autoMergeRequest").filter(|v| v.is_object()) {
        Some(a) => json!({ "enabledAt": s(a, "enabledAt"), "mergeMethod": s(a, "mergeMethod"),
            "enabledBy": a.pointer("/enabledBy/login").and_then(Value::as_str) }),
        None => Value::Null,
    };
    json!({
        "mergeStateStatus": s(pr, "mergeStateStatus"),
        "autoMergeRequest": auto,
        "viewerCanEnableAutoMerge": b(pr, "viewerCanEnableAutoMerge"),
        "viewerCanDisableAutoMerge": b(pr, "viewerCanDisableAutoMerge"),
        "viewerCanMergeAsAdmin": b(pr, "viewerCanMergeAsAdmin"),
        "viewerCanUpdateBranch": b(pr, "viewerCanUpdateBranch"),
        "repository": {
            "autoMergeAllowed": b(repo, "autoMergeAllowed"),
            "mergeCommitAllowed": b(repo, "mergeCommitAllowed"),
            "squashMergeAllowed": b(repo, "squashMergeAllowed"),
            "rebaseMergeAllowed": b(repo, "rebaseMergeAllowed"),
            "viewerDefaultMergeMethod": s(repo, "viewerDefaultMergeMethod"),
        },
        "isMergeQueueEnabled": b(pr, "isMergeQueueEnabled"),
        "isInMergeQueue": b(pr, "isInMergeQueue"),
    })
}

/// Puts `facts` on a status as its `forgeSpecific`.
pub(super) fn attach_facts(status: &mut Map<String, Value>, mut facts: Value) {
    let mut tagged = Map::new();
    tagged.insert("forge".into(), json!("github"));
    tagged.extend(std::mem::take(facts.as_object_mut().unwrap()));
    status.insert("forgeSpecific".into(), Value::Object(tagged));
}

/// Status with `forgeSpecific` attached (`getCurrentPullRequestStatus`).
pub(super) async fn current_status(
    gh: &str,
    cwd: &str,
    t: &Target,
) -> Result<Option<Map<String, Value>>, GhError> {
    let now = super::now_ms() as i64;
    let Some(mut status) = resolve_view(gh, cwd, t, now).await? else {
        return Ok(None);
    };
    if let (Some(owner), Some(name), Some(number)) = (
        status
            .get("repoOwner")
            .and_then(Value::as_str)
            .map(str::to_string),
        status
            .get("repoName")
            .and_then(Value::as_str)
            .map(str::to_string),
        status.get("number").cloned(),
    ) {
        if let Some(facts) = load_facts(gh, cwd, &owner, &name, &number).await? {
            attach_facts(&mut status, facts);
        }
    }
    Ok(Some(status))
}

/// What Node's snapshot holds as `forge`: (authState, pullRequest, error message).
pub struct ForgeState {
    pub auth_state: &'static str,
    pub pull_request: Option<Map<String, Value>>,
    pub error: Option<String>,
}

pub(super) fn auth_state_of(e: &GhError) -> Option<&'static str> {
    match e {
        GhError::Missing => Some("cli_missing"),
        GhError::Auth { .. } => Some("unauthenticated"),
        GhError::Command { .. } => None,
    }
}

/// The state of a checkout that is on no branch.
pub(super) fn without_branch(f: &Facts) -> ForgeState {
    ForgeState {
        auth_state: if f.branch.is_none() && f.frogg_owned {
            "authenticated"
        } else {
            "no_remote"
        },
        pull_request: None,
        error: None,
    }
}

/// The `forge` half of a workspace's runtime snapshot.
pub(super) fn runtime_half(state: &ForgeState) -> Value {
    json!({
        "featuresEnabled": state.auth_state == "authenticated",
        "pullRequest": state.pull_request.as_ref().map(wire_status),
        "error": state.error.as_ref().map(|m| json!({ "message": m })),
        "forge": "github",
    })
}

/// Port of `loadForgeSnapshot` for a GitHub remote.
pub async fn forge_state(gh: &str, cwd: &str, ctx: &Ctx) -> ForgeState {
    let state = |auth_state, pull_request, error| ForgeState {
        auth_state,
        pull_request,
        error,
    };
    if let Err(e) = gh_run(gh, cwd, &["auth", "status"], &[]).await {
        // `isAuthenticated` rethrows; `forgeAuthStateFromError` maps non-missing to unauthenticated.
        return state(
            if matches!(e, GhError::Missing) {
                "cli_missing"
            } else {
                "unauthenticated"
            },
            None,
            None,
        );
    }
    let f = facts(cwd, ctx).await;
    let Some(target) = f.target else {
        return without_branch(&f);
    };
    match current_status(gh, cwd, &target).await {
        Ok(status) => state("authenticated", status, None),
        Err(e) => match auth_state_of(&e) {
            Some(auth) => state(auth, None, None),
            None => state("authenticated", None, Some(e.to_string())),
        },
    }
}

/// `normalizeCheckoutPrStatusPayload` for forge "github".
fn wire_status(s: &Map<String, Value>) -> Value {
    let mut p = Map::new();
    p.insert("forge".into(), json!("github"));
    if let Some(n) = s.get("number") {
        p.insert("number".into(), n.clone());
    }
    for key in [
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
        if let Some(v) = s.get(key) {
            p.insert(key.into(), v.clone());
        }
    }
    if let (Some(o), Some(n)) = (
        s.get("repoOwner").and_then(Value::as_str),
        s.get("repoName").and_then(Value::as_str),
    ) {
        p.insert("projectPath".into(), json!(format!("{o}/{n}")));
    }
    if let Some(fs) = s.get("forgeSpecific") {
        p.insert("forgeSpecific".into(), fs.clone());
        let mut github = fs.as_object().cloned().unwrap_or_default();
        github.remove("forge");
        p.insert("github".into(), Value::Object(github));
    }
    Value::Object(p)
}

pub async fn pr_status(
    gh: &str,
    cwd: &str,
    reply_cwd: &str,
    request_id: &str,
    ctx: &Ctx,
) -> Outcome {
    let st = forge_state(gh, cwd, ctx).await;
    Outcome::reply(
        "checkout_pr_status_response",
        json!({
            "cwd": reply_cwd,
            "status": st.pull_request.as_ref().map(wire_status),
            "githubFeaturesEnabled": st.auth_state == "authenticated",
            "authState": st.auth_state,
            "forge": "github",
            "error": st.error.map(|m| json!({ "code": "UNKNOWN", "message": m })),
            "requestId": request_id,
        }),
    )
}

// ---------------------------------------------------------------------------
// Merge / auto-merge

fn method_allowed(repo: &Value, method: &str) -> bool {
    let key = match method {
        "squash" => "squashMergeAllowed",
        "merge" => "mergeCommitAllowed",
        _ => "rebaseMergeAllowed",
    };
    repo.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn github_facts(status: &Map<String, Value>) -> Option<&Value> {
    status
        .get("forgeSpecific")
        .filter(|f| f["forge"] == "github")
}

fn merge_queue(f: &Value) -> bool {
    f["isMergeQueueEnabled"] == true || f["isInMergeQueue"] == true
}

/// `resolveCurrentPullRequest`: the fresh status's PR and its number.
async fn current_pr(
    gh: &str,
    cwd: &str,
    ctx: &Ctx,
    op: &str,
) -> anyhow::Result<(Map<String, Value>, String)> {
    let st = forge_state(gh, cwd, ctx).await;
    match st.pull_request {
        Some(pr) if pr.get("number").is_some_and(Value::is_number) => {
            let n = pr["number"].to_string();
            Ok((pr, n))
        }
        _ => anyhow::bail!("Unable to determine current change request number for {op}"),
    }
}

async fn merge(gh: &str, cwd: &str, ctx: &Ctx, method: &str) -> anyhow::Result<()> {
    let (pr, number) = current_pr(gh, cwd, ctx, "merge").await?;
    let Some(f) = github_facts(&pr) else {
        anyhow::bail!("GitHub merge facts are unavailable for this pull request");
    };
    if !matches!(f["mergeStateStatus"].as_str(), Some("CLEAN" | "HAS_HOOKS")) {
        anyhow::bail!("GitHub does not report this pull request as ready for direct merge");
    }
    if merge_queue(f) {
        anyhow::bail!("Direct merge is not available because this repository uses a merge queue");
    }
    if !f["autoMergeRequest"].is_null() {
        anyhow::bail!("Direct merge is not available because auto-merge is already enabled");
    }
    if !method_allowed(&f["repository"], method) {
        anyhow::bail!("Direct merge is not available because {method} is disabled");
    }
    let flag = format!("--{method}");
    gh_run(
        gh,
        cwd,
        &["pr", "merge", &number, &flag],
        &[("GH_PROMPT_DISABLED", "1")],
    )
    .await?;
    Ok(())
}

async fn set_auto_merge(
    gh: &str,
    cwd: &str,
    ctx: &Ctx,
    enabled: bool,
    method: Option<&str>,
) -> anyhow::Result<()> {
    let (pr, number) = current_pr(gh, cwd, ctx, "auto-merge").await?;
    if enabled {
        let Some(method) = method else {
            anyhow::bail!("mergeMethod is required when enabling auto-merge");
        };
        let Some(f) = github_facts(&pr) else {
            anyhow::bail!("GitHub auto-merge facts are unavailable for this pull request");
        };
        if f["mergeStateStatus"] != "BLOCKED" {
            anyhow::bail!("GitHub does not report this pull request as blocked for auto-merge");
        }
        if f["viewerCanEnableAutoMerge"] != true {
            anyhow::bail!("GitHub does not allow this viewer to enable auto-merge");
        }
        if f["repository"]["autoMergeAllowed"] != true {
            anyhow::bail!("Auto-merge is disabled for this repository");
        }
        if !method_allowed(&f["repository"], method) {
            anyhow::bail!("Auto-merge is not available because {method} is disabled");
        }
        if !f["autoMergeRequest"].is_null() {
            anyhow::bail!("Auto-merge is already enabled for this pull request");
        }
        if merge_queue(f) {
            anyhow::bail!("Auto-merge is not available because this repository uses a merge queue");
        }
        if pr.get("mergeable").and_then(Value::as_str) == Some("CONFLICTING") {
            anyhow::bail!("Auto-merge is not available because this pull request has conflicts");
        }
        let flag = format!("--{method}");
        gh_run(
            gh,
            cwd,
            &["pr", "merge", &number, "--auto", &flag],
            &[("GH_PROMPT_DISABLED", "1")],
        )
        .await?;
    } else {
        if method.is_some() {
            anyhow::bail!("mergeMethod is not allowed when disabling auto-merge");
        }
        let Some(f) = github_facts(&pr) else {
            anyhow::bail!("GitHub auto-merge facts are unavailable for this pull request");
        };
        if f["autoMergeRequest"].is_null() {
            anyhow::bail!("Auto-merge is not enabled for this pull request");
        }
        if f["viewerCanDisableAutoMerge"] != true {
            anyhow::bail!("GitHub does not allow this viewer to disable auto-merge");
        }
        if merge_queue(f) {
            anyhow::bail!("Auto-merge is not available because this repository uses a merge queue");
        }
        gh_run(
            gh,
            cwd,
            &["pr", "merge", &number, "--disable-auto"],
            &[("GH_PROMPT_DISABLED", "1")],
        )
        .await?;
    }
    Ok(())
}

pub async fn pr_merge(
    gh: &str,
    cwd: &str,
    reply_cwd: &str,
    request_id: &str,
    ctx: &Ctx,
    method: &str,
) -> Outcome {
    match merge(gh, cwd, ctx, method).await {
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

pub async fn auto_merge(
    gh: &str,
    cwd: &str,
    reply_cwd: &str,
    request_id: &str,
    ctx: &Ctx,
    response: &str,
    enabled: bool,
    method: Option<&str>,
) -> Outcome {
    match set_auto_merge(gh, cwd, ctx, enabled, method).await {
        Ok(()) => Outcome::reply(
            response,
            json!({ "cwd": reply_cwd, "enabled": enabled, "success": true, "error": null, "requestId": request_id }),
        )
        .refreshing(reply_cwd),
        Err(e) => Outcome::reply(
            response,
            json!({ "cwd": reply_cwd, "enabled": enabled, "success": false, "error": checkout_error(&e), "requestId": request_id }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_config_targets() {
        let t = target_from_branch_config(&BranchConfig {
            current: "feat",
            remote_name: Some("fork"),
            merge_ref: Some("refs/heads/topic"),
            remote_url: Some("git@github.com:alice/widgets.git"),
            origin_url: Some("git@github.com:acme/widgets.git"),
            base_ref: Some("main"),
        });
        assert_eq!(
            t,
            Target {
                head_ref: "topic".into(),
                head_sha: None,
                head_owner: Some("alice".into())
            }
        );
        let t = target_from_branch_config(&BranchConfig {
            current: "feat",
            remote_name: Some("origin"),
            merge_ref: Some("refs/heads/main"),
            remote_url: Some("git@github.com:acme/widgets.git"),
            origin_url: Some("git@github.com:acme/widgets.git"),
            base_ref: Some("origin/main"),
        });
        assert_eq!(t, Target::plain("feat"));
        assert_eq!(
            target_from_push_config(
                "feat",
                Some("+HEAD:refs/heads/topic"),
                Some("git@github.com:acme/widgets.git"),
                Some("https://github.com/acme/widgets"),
                Some("main")
            ),
            Some(Target::plain("topic"))
        );
        let meta = json!({ "changeRequestLookupTarget": { "headRef": "fix", "headRepositoryOwner": "Bob" } });
        assert_eq!(
            target_from_metadata(Some(&meta), "bob/fix")
                .unwrap()
                .head_owner
                .as_deref(),
            Some("Bob")
        );
        assert!(target_from_metadata(Some(&meta), "fix").is_none());
    }

    #[test]
    fn rollup_dedupes_by_recency_and_formats_duration() {
        let rollup = json!([
            { "__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "FAILURE",
              "detailsUrl": "u1", "databaseId": 1, "checkSuite": { "workflowRun": { "databaseId": 10 } },
              "startedAt": "2024-01-01T00:00:00Z", "completedAt": "2024-01-01T01:02:03Z", "workflowName": "CI" },
            { "__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS",
              "databaseId": 2, "checkSuite": { "workflowRun": { "databaseId": 11 } } },
            { "__typename": "StatusContext", "context": "lint", "state": "PENDING", "targetUrl": null },
            { "__typename": "Other" }
        ]);
        let checks = parse_status_check_rollup(Some(&rollup), 0);
        assert_eq!(
            checks,
            vec![
                json!({ "name": "build", "status": "success", "url": null, "checkRunId": 2, "workflowRunId": 11 }),
                json!({ "name": "lint", "status": "pending", "url": null }),
            ]
        );
        assert_eq!(checks_status(&checks), "pending");
        assert_eq!(format_duration(3723), "1h 2m 3s");
        assert_eq!(format_duration(0), "0s");
    }
}
