//! The background pull request poll for GitHub checkouts (`runGitHubPollBatch` in
//! `github-service.ts`): up to 25 checkouts in one GraphQL query, and a pause until the hourly
//! allowance resets once it is down to a reserve that the user, agents and the app keep.

use super::pr::{self, ForgeState, Target};
use super::{gh_output, github_slug, origin_url_sync, remote_host_and_path, run_some};
use super::{GhError, GH_HOST, PARALLEL_POLLS};
use crate::workspaces::git::Ctx;
use futures_util::{future::BoxFuture, StreamExt};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

const BATCH_MAX: usize = 25;
/// Pull requests of one branch name looked at per checkout.
const CANDIDATES: usize = 10;
const RESERVE_RATIO: f64 = 0.4;
const RESET_GRACE_MS: u64 = 1_000;
const FROZEN_MAX: usize = 512;

const PR_FRAGMENT: &str = "
fragment FroggPollPullRequest on PullRequest {
  number url title state isDraft baseRefName headRefName headRefOid mergedAt mergeable reviewDecision
  headRepositoryOwner { login }
  mergeStateStatus
  autoMergeRequest { enabledAt mergeMethod enabledBy { login } }
  viewerCanEnableAutoMerge viewerCanDisableAutoMerge viewerCanMergeAsAdmin viewerCanUpdateBranch
  isMergeQueueEnabled isInMergeQueue
}";

const CHECKS: &str =
    "commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 100) { nodes {
  __typename
  ... on CheckRun { databaseId name status conclusion detailsUrl startedAt completedAt
    checkSuite { workflowRun { databaseId workflow { name } } } }
  ... on StatusContext { context state targetUrl createdAt }
} } } } } }";

/// What the polls of this process know between them.
#[derive(Default)]
struct Shared {
    /// Host ("" is github.com) -> when its polls go on, in Unix milliseconds.
    paused: HashMap<String, u64>,
    /// (host, fork) -> the repository its pull requests are in, and the fork's owner.
    parents: HashMap<(String, String), Repo>,
    /// The finished checks of closed pull requests, which no longer change.
    frozen: HashMap<String, Value>,
}

fn shared() -> std::sync::MutexGuard<'static, Shared> {
    static S: OnceLock<Mutex<Shared>> = OnceLock::new();
    let shared = S.get_or_init(Mutex::default);
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone)]
struct Repo {
    owner: String,
    name: String,
    /// Whose branch to look for, when that is not `owner`'s.
    head_owner: Option<String>,
}

/// One checkout to ask about.
#[derive(Debug, Clone)]
pub struct Poll {
    pub cwd: String,
    /// The user or the app waits for this one: a pause does not hold it back.
    pub asked: bool,
}

struct Entry {
    poll: Poll,
    slug: String,
    repo: Repo,
    target: Target,
}

/// Gets each checkout's answer; None when nothing new was learned.
pub type Report<'a> = &'a (dyn Fn(&str, Option<ForgeState>) + Sync);

/// Polls checkouts whose origin is on one GitHub `host` (None is github.com).
pub async fn poll(gh: &str, ctx: &Ctx, host: Option<String>, polls: Vec<Poll>, report: Report<'_>) {
    let batches = Batches {
        gh,
        host: host.clone().unwrap_or_default(),
        report,
    };
    GH_HOST.scope(host, batches.run(ctx, polls)).await
}

struct Batches<'a> {
    gh: &'a str,
    host: String,
    report: Report<'a>,
}

fn quoted(text: &str) -> String {
    json!(text).to_string()
}

fn query(name: &str, parts: Vec<String>, tail: &str) -> String {
    let aliases: Vec<String> = parts
        .into_iter()
        .enumerate()
        .map(|(i, part)| format!("t{i}: {part}"))
        .collect();
    format!(
        "query {name} {{\nrateLimit {{ limit remaining resetAt }}\n{}\n}}{tail}",
        aliases.join("\n")
    )
}

fn status_query(entries: &[Entry]) -> String {
    let repository = |e: &Entry| {
        format!(
            "repository(owner: {}, name: {}) {{ owner {{ login }} isFork parent {{ owner {{ login }} name }}
  autoMergeAllowed mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed viewerDefaultMergeMethod
  pullRequests(headRefName: {}, first: {CANDIDATES}, orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ ...FroggPollPullRequest }} }} }}",
            quoted(&e.repo.owner),
            quoted(&e.repo.name),
            quoted(&e.target.head_ref),
        )
    };
    let parts = entries.iter().map(repository).collect();
    query("FroggBatchPullRequestStatus", parts, PR_FRAGMENT)
}

fn checks_query(found: &[Found]) -> String {
    let repository = |f: &Found| {
        format!(
            "repository(owner: {}, name: {}) {{ pullRequest(number: {}) {{ {CHECKS} }} }}",
            quoted(&f.entry.repo.owner),
            quoted(&f.entry.repo.name),
            f.node["number"]
        )
    };
    let parts = found.iter().map(repository).collect();
    query("FroggBatchPullRequestChecks", parts, "")
}

/// A checkout's pull request, still without its checks.
struct Found {
    entry: Entry,
    repository: Value,
    node: Value,
    /// Set for a closed one.
    frozen: Option<String>,
}

/// GraphQL's check contexts in the shape of `gh pr view --json statusCheckRollup`.
fn rollup(repository: &Value) -> Option<Value> {
    let pr = repository.get("pullRequest").filter(|p| p.is_object())?;
    let nodes = pr.pointer("/commits/nodes/0/commit/statusCheckRollup/contexts/nodes");
    let mut nodes = nodes.and_then(Value::as_array).cloned().unwrap_or_default();
    for node in &mut nodes {
        let name = node.pointer("/checkSuite/workflowRun/workflow/name");
        if let Some(name) = name.cloned() {
            node["workflowName"] = name;
        }
    }
    Some(Value::Array(nodes))
}

/// Whether GitHub refused for want of allowance (`isGitHubRateLimitError`).
fn is_rate_limit(error: &GhError) -> bool {
    let GhError::Command { stderr, .. } = error else {
        return false;
    };
    let text = stderr.to_lowercase();
    (text.contains("rate limit") || text.contains("rate_limit"))
        && (text.contains("exceed") || text.contains("exhaust"))
}

/// When to go on, if `limit` (GraphQL's `rateLimit`) is down to the reserve.
fn reserve_reached(limit: &Value) -> Option<u64> {
    let (all, left) = (limit["limit"].as_f64()?, limit["remaining"].as_f64()?);
    if left > all * RESERVE_RATIO {
        return None;
    }
    let reset = super::parse_iso_ms(limit["resetAt"].as_str()?)?;
    Some(u64::try_from(reset).ok()? + RESET_GRACE_MS)
}

fn failed(error: &GhError) -> ForgeState {
    match pr::auth_state_of(error) {
        Some(auth_state) => ForgeState {
            auth_state,
            pull_request: None,
            error: None,
        },
        None => broken(error.to_string()),
    }
}

fn broken(message: String) -> ForgeState {
    ForgeState {
        auth_state: "authenticated",
        pull_request: None,
        error: Some(message),
    }
}

fn settled(pull_request: Option<Map<String, Value>>) -> ForgeState {
    ForgeState {
        auth_state: "authenticated",
        pull_request,
        error: None,
    }
}

impl Batches<'_> {
    fn paused(&self) -> bool {
        let mut shared = shared();
        let until = shared.paused.get(&self.host).copied().unwrap_or(0);
        if until <= super::now_ms() as u64 {
            shared.paused.remove(&self.host);
            return false;
        }
        true
    }

    fn pause_until(&self, until: u64) {
        let mut shared = shared();
        let entry = shared.paused.entry(self.host.clone()).or_default();
        if until > *entry {
            tracing::info!(host = %self.host, until, "GitHub allowance low: pull request polls paused");
            *entry = until;
        }
    }

    async fn run(&self, ctx: &Ctx, polls: Vec<Poll>) {
        let polls = if self.paused() {
            self.hold(polls).await
        } else {
            polls
        };
        let mut entries: Vec<Entry> = Vec::new();
        let mut alone: Vec<(Poll, Target)> = Vec::new();
        let mut lookups: Vec<BoxFuture<'_, (Poll, pr::Facts)>> = Vec::new();
        for poll in polls {
            lookups.push(Box::pin(async move {
                let facts = pr::facts(&poll.cwd, ctx).await;
                (poll, facts)
            }));
        }
        let mut facts = futures_util::stream::iter(lookups).buffered(PARALLEL_POLLS);
        while let Some((poll, facts)) = facts.next().await {
            let Some(target) = facts.target else {
                (self.report)(&poll.cwd, Some(pr::without_branch(&facts)));
                continue;
            };
            let url = origin_url_sync(Path::new(&poll.cwd)).unwrap_or_default();
            let path = remote_host_and_path(&url).map(|(_, path)| path);
            let slug = github_slug(&url).or_else(|| {
                let path = path?;
                let path = path.trim_matches('/');
                (path.split('/').count() == 2).then(|| path.to_string())
            });
            let Some((owner, name)) = slug.as_deref().and_then(|s| s.split_once('/')) else {
                alone.push((poll, target));
                continue;
            };
            let slug = format!("{owner}/{name}");
            let parent = shared()
                .parents
                .get(&(self.host.clone(), slug.clone()))
                .cloned();
            let repo = parent.unwrap_or(Repo {
                owner: owner.into(),
                name: name.into(),
                head_owner: None,
            });
            entries.push(Entry {
                poll,
                slug,
                repo,
                target,
            });
        }
        while !entries.is_empty() {
            let rest = entries.split_off(entries.len().min(BATCH_MAX));
            let chunk = std::mem::replace(&mut entries, rest);
            if self.paused() {
                let polls = chunk.into_iter().map(|e| e.poll).collect();
                self.ask_each(self.hold(polls).await, ctx).await;
                continue;
            }
            // A fork's pull requests are in its parent: asked for there right away, and from
            // then on.
            let forks = self.batch(chunk, ctx, &mut alone).await;
            if !forks.is_empty() {
                self.batch(forks, ctx, &mut alone).await;
            }
        }
        if self.paused() {
            alone.retain(|(poll, _)| {
                if !poll.asked {
                    (self.report)(&poll.cwd, None);
                }
                poll.asked
            });
        }
        let mut singles: Vec<BoxFuture<'_, ()>> = Vec::new();
        for (poll, target) in alone {
            singles.push(Box::pin(async move {
                let state = match pr::current_status(self.gh, &poll.cwd, &target).await {
                    Ok(status) => settled(status),
                    Err(error) => failed(&error),
                };
                (self.report)(&poll.cwd, Some(state));
            }));
        }
        run_some(singles).await;
    }

    /// Drops the polls that can wait for the allowance.
    async fn hold(&self, polls: Vec<Poll>) -> Vec<Poll> {
        let (asked, waiting): (Vec<Poll>, Vec<Poll>) = polls.into_iter().partition(|p| p.asked);
        for poll in waiting {
            (self.report)(&poll.cwd, None);
        }
        asked
    }

    /// Looks each checkout up by itself, as for a user who asks.
    async fn ask_each(&self, polls: Vec<Poll>, ctx: &Ctx) {
        let mut singles: Vec<BoxFuture<'_, ()>> = Vec::new();
        for poll in polls {
            singles.push(Box::pin(async move {
                let state = pr::forge_state(self.gh, &poll.cwd, ctx).await;
                (self.report)(&poll.cwd, Some(state));
            }));
        }
        run_some(singles).await;
    }

    /// Runs `query`. None when it paused the polls instead, or failed for all of `cwds`, which
    /// is then reported.
    async fn graphql(&self, query: String, polls: &[Poll], ctx: &Ctx) -> Option<(Value, String)> {
        let cwd = &polls[0].cwd;
        let query = format!("query={query}");
        let args = ["api", "graphql", "-f", query.as_str()];
        let (stdout, error) = gh_output(self.gh, cwd, &args, &[]).await;
        if let Some(error) = error.as_ref().filter(|e| is_rate_limit(e)) {
            if let Some(until) = self.reset_at(cwd).await {
                self.pause_until(until);
                polls.iter().for_each(|p| (self.report)(&p.cwd, None));
                return None;
            }
            tracing::debug!(%error, "GitHub allowance used up");
        }
        // `gh` fails when one repository does, and still prints the others.
        let body: Value = serde_json::from_str(&stdout).unwrap_or(Value::Null);
        let Some(data) = body.get("data").filter(|d| d.is_object()) else {
            let error = error.unwrap_or_else(|| {
                super::command_error(&args[..2], "gh did not return a GraphQL answer".into())
            });
            for poll in polls {
                (self.report)(&poll.cwd, Some(failed(&error)));
            }
            return None;
        };
        if let Some(until) = reserve_reached(&data["rateLimit"]) {
            self.pause_until(until);
            // As in Node, what was known stays until the polls go on.
            let asked = self.hold(polls.to_vec()).await;
            self.ask_each(asked, ctx).await;
            return None;
        }
        let refusals = match error {
            Some(GhError::Command { stderr, .. }) => stderr,
            _ => String::new(),
        };
        Some((data.clone(), refusals))
    }

    /// When the used up allowance is back; asking that costs none of it.
    async fn reset_at(&self, cwd: &str) -> Option<u64> {
        let limits = super::gh_json(self.gh, cwd, &["api", "rate_limit"], "{}").await;
        let reset = limits.ok()?.pointer("/resources/graphql/reset")?.as_u64()?;
        Some(reset * 1_000 + RESET_GRACE_MS)
    }

    /// One batch. Returns the checkouts of forks, now addressed to the parent repository;
    /// `alone` gets those a batch cannot settle.
    async fn batch(
        &self,
        entries: Vec<Entry>,
        ctx: &Ctx,
        alone: &mut Vec<(Poll, Target)>,
    ) -> Vec<Entry> {
        let polls: Vec<Poll> = entries.iter().map(|e| e.poll.clone()).collect();
        let answer = self.graphql(status_query(&entries), &polls, ctx).await;
        let Some((data, _)) = answer else {
            return Vec::new();
        };
        let mut forks = Vec::new();
        let mut open: Vec<Found> = Vec::new();
        for (i, mut entry) in entries.into_iter().enumerate() {
            let repository = data[format!("t{i}")].clone();
            if !repository.is_object() {
                let Repo { owner, name, .. } = &entry.repo;
                let message = format!("GitHub did not return the repository {owner}/{name}");
                (self.report)(&entry.poll.cwd, Some(broken(message)));
                continue;
            }
            let fork = repository["isFork"] == true;
            let parent = (
                repository.pointer("/parent/owner/login"),
                repository.pointer("/parent/name"),
            );
            if let (true, None, Some(owner), Some(name)) = (
                fork,
                &entry.repo.head_owner,
                parent.0.and_then(Value::as_str),
                parent.1.and_then(Value::as_str),
            ) {
                let fork_owner = repository.pointer("/owner/login").and_then(Value::as_str);
                entry.repo = Repo {
                    head_owner: Some(fork_owner.unwrap_or(&entry.repo.owner).to_string()),
                    owner: owner.into(),
                    name: name.into(),
                };
                let key = (self.host.clone(), entry.slug.clone());
                shared().parents.insert(key, entry.repo.clone());
                forks.push(entry);
                continue;
            }
            let nodes = repository.pointer("/pullRequests/nodes");
            let nodes = nodes.and_then(Value::as_array).cloned().unwrap_or_default();
            let Some(node) = select(&entry, &repository, &nodes) else {
                // The parent holds a fork's pull requests, and a full page may lack ours.
                if fork || nodes.len() >= CANDIDATES {
                    alone.push((entry.poll, entry.target));
                } else {
                    (self.report)(&entry.poll.cwd, Some(settled(None)));
                }
                continue;
            };
            let sha = node["headRefOid"].as_str().unwrap_or("");
            let frozen = (node["state"] != "OPEN" && !sha.is_empty()).then(|| {
                let Repo { owner, name, .. } = &entry.repo;
                format!("{}/{owner}/{name}#{}@{sha}", self.host, node["number"])
            });
            let known = frozen
                .as_ref()
                .and_then(|k| shared().frozen.get(k).cloned());
            let found = Found {
                entry,
                repository,
                node,
                frozen,
            };
            match known {
                Some(checks) => self.settle(found, checks),
                None => open.push(found),
            }
        }
        if !open.is_empty() {
            self.checks(open, ctx).await;
        }
        forks
    }

    async fn checks(&self, found: Vec<Found>, ctx: &Ctx) {
        let polls: Vec<Poll> = found.iter().map(|f| f.entry.poll.clone()).collect();
        let answer = self.graphql(checks_query(&found), &polls, ctx).await;
        let Some((data, refusals)) = answer else {
            return;
        };
        // A token that may not read checks still shows the pull request.
        let refusals = refusals.to_lowercase();
        let unreadable =
            refusals.contains("statuscheckrollup") || refusals.contains("resource not accessible");
        for (i, found) in found.into_iter().enumerate() {
            match rollup(&data[format!("t{i}")]) {
                Some(checks) => {
                    let done = pr::parse_status_check_rollup(Some(&checks), 0)
                        .iter()
                        .all(|c| c["status"] != "pending");
                    if let Some(key) = found.frozen.clone().filter(|_| done) {
                        let mut shared = shared();
                        if shared.frozen.len() >= FROZEN_MAX {
                            shared.frozen.clear();
                        }
                        shared.frozen.insert(key, checks.clone());
                    }
                    self.settle(found, checks);
                }
                None if unreadable => self.settle(found, json!([])),
                None => {
                    let message = "GitHub did not return the pull request's checks".to_string();
                    (self.report)(&found.entry.poll.cwd, Some(broken(message)));
                }
            }
        }
    }

    fn settle(&self, found: Found, checks: Value) {
        let Found {
            entry,
            repository,
            mut node,
            ..
        } = found;
        node["statusCheckRollup"] = checks;
        let now = super::now_ms() as i64;
        let status = pr::to_candidate(&node, &entry.target.head_ref, now).map(|c| {
            let mut status = c.status;
            pr::attach_facts(&mut status, pr::facts_from(&repository, &node));
            status
        });
        (self.report)(&entry.poll.cwd, Some(settled(status)));
    }
}

/// The checkout's own pull request among those of its branch name (`selectBatchPollNode`).
fn select(entry: &Entry, repository: &Value, nodes: &[Value]) -> Option<Value> {
    let hint = entry.target.head_owner.as_ref();
    let owner = hint.or(entry.repo.head_owner.as_ref());
    // The repository's own spelling: the remote's may be old.
    let own = repository.pointer("/owner/login").and_then(Value::as_str);
    let own = own.unwrap_or(&entry.repo.owner);
    let candidates = nodes
        .iter()
        .filter_map(|n| pr::to_candidate(n, &entry.target.head_ref, 0))
        // Forks may have a branch of the same name.
        .filter(|c| {
            let head = c.head_owner.as_deref().unwrap_or("");
            owner.is_some() || head.eq_ignore_ascii_case(own)
        })
        .collect();
    let picked = pr::pick(candidates, &entry.target, owner.map(String::as_str))?;
    let number = picked.status.get("number")?;
    nodes
        .iter()
        .find(|n| n.get("number") == Some(number))
        .cloned()
}

#[cfg(test)]
pub fn paused_until(host: &str) -> Option<u64> {
    shared().paused.get(host).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reserve_is_forty_percent() {
        let limit = |left: u64| json!({ "limit": 5000, "remaining": left, "resetAt": "2026-01-01T00:00:00Z" });
        assert_eq!(reserve_reached(&limit(2001)), None);
        assert_eq!(reserve_reached(&limit(2000)), Some(1_767_225_601_000));
        assert_eq!(reserve_reached(&Value::Null), None);
        let refused = |text: &str| is_rate_limit(&super::super::command_error(&[], text.into()));
        assert!(refused("gh: API rate limit exceeded for user ID 1."));
        assert!(!refused("HTTP 502"));
    }
}
