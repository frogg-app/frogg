//! Checkout RPCs: status, commit, push, pull, merge, merge-from-base and switch
//! branch. Ported from `checkout-session.ts`, `git-mutation-service.ts` and the
//! matching functions in `utils/checkout-git.ts`.
//!
//! `checkout_commit_request` without a message is claimed only with native agents
//! on: `git_metadata.rs` writes the message, then this path commits. Otherwise Node's
//! LLM metadata generator answers it.

use super::git::{self, checkout_error, Coded, Ctx, GitFailure, READ, WRITE};
use super::stash::mutation_payload;
use super::{has_str, opt_is, Outcome};
use serde_json::{json, Value};
use std::path::Path;

pub fn claims(message: &Value) -> bool {
    if !has_str(message, "requestId") || !has_str(message, "cwd") {
        return false;
    }
    let opt_bool = |k| opt_is(message, k, Value::is_boolean);
    let opt_str = |k| opt_is(message, k, Value::is_string);
    match message.get("type").and_then(Value::as_str) {
        Some("checkout_status_request" | "checkout_pull_request" | "checkout_push_request") => true,
        Some("checkout_commit_request") => {
            opt_bool("addAll")
                && message
                    .get("message")
                    .and_then(Value::as_str)
                    .is_some_and(|m| !m.trim().is_empty())
        }
        Some("checkout_merge_request") => {
            opt_str("baseRef")
                && opt_bool("requireCleanTarget")
                && opt_is(message, "strategy", |s| {
                    matches!(s.as_str(), Some("merge" | "squash"))
                })
        }
        Some("checkout_merge_from_base_request") => {
            opt_str("baseRef") && opt_bool("requireCleanTarget")
        }
        Some("checkout_switch_branch_request") => has_str(message, "branch"),
        _ => false,
    }
}

pub async fn handle(message: &Value, ctx: &Ctx) -> Option<Outcome> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let reply_cwd = message.get("cwd")?.as_str()?.to_string();
    let str_of = |k: &str| message.get(k).and_then(Value::as_str);
    let bool_of = |k: &str| message.get(k).and_then(Value::as_bool);

    let outcome = match kind {
        "checkout_status_request" => {
            let cwd = git::expand_tilde(&reply_cwd);
            let payload = match status(&cwd, ctx).await {
                Ok(mut p) => {
                    p["cwd"] = json!(reply_cwd);
                    p["requestId"] = json!(request_id);
                    p
                }
                Err(err) => {
                    let mut p = not_git_payload(&reply_cwd, &request_id);
                    p["error"] = checkout_error(&err);
                    p
                }
            };
            Outcome::reply("checkout_status_response", payload)
        }
        "checkout_commit_request" => {
            let message_text = str_of("message").unwrap_or_default().trim().to_string();
            let result = commit(&reply_cwd, &message_text, bool_of("addAll").unwrap_or(true)).await;
            mutated("checkout_commit_response", &reply_cwd, &request_id, result)
        }
        "checkout_pull_request" => {
            let result = pull(&reply_cwd).await;
            mutated("checkout_pull_response", &reply_cwd, &request_id, result)
        }
        "checkout_push_request" => {
            let result = push(&reply_cwd).await;
            mutated("checkout_push_response", &reply_cwd, &request_id, result)
        }
        "checkout_merge_from_base_request" => {
            let result = merge_from_base(
                &reply_cwd,
                str_of("baseRef"),
                bool_of("requireCleanTarget").unwrap_or(true),
                ctx,
            )
            .await;
            mutated(
                "checkout_merge_from_base_response",
                &reply_cwd,
                &request_id,
                result,
            )
        }
        "checkout_merge_request" => {
            let result = merge(
                &reply_cwd,
                str_of("baseRef"),
                str_of("strategy") == Some("squash"),
                bool_of("requireCleanTarget").unwrap_or(false),
                ctx,
            )
            .await;
            match result {
                Ok(target) => Outcome::reply(
                    "checkout_merge_response",
                    json!({ "cwd": reply_cwd, "success": true, "error": null,
                            "targetCwd": target, "requestId": request_id }),
                )
                .refreshing(reply_cwd.clone())
                .refreshing_if_other(&target, &reply_cwd),
                Err(err) => Outcome::reply(
                    "checkout_merge_response",
                    json!({ "cwd": reply_cwd, "success": false, "error": checkout_error(&err),
                            "requestId": request_id }),
                ),
            }
        }
        "checkout_switch_branch_request" => {
            let branch = str_of("branch")?.to_string();
            match switch_branch(&reply_cwd, &branch).await {
                Ok(source) => Outcome::reply(
                    "checkout_switch_branch_response",
                    json!({ "cwd": reply_cwd, "success": true, "branch": branch,
                            "source": source, "error": null, "requestId": request_id }),
                )
                .refreshing(reply_cwd.clone()),
                Err(err) => Outcome::reply(
                    "checkout_switch_branch_response",
                    json!({ "cwd": reply_cwd, "success": false, "branch": branch,
                            "error": checkout_error(&err), "requestId": request_id }),
                ),
            }
        }
        _ => return None,
    };
    Some(outcome)
}

impl Outcome {
    fn refreshing_if_other(self, cwd: &str, already: &str) -> Self {
        if cwd != already {
            self.refreshing(cwd)
        } else {
            self
        }
    }
}

/// A mutation reply. TS refreshes after success only; a failed git op that may
/// have half-applied (conflict, then abort) leaves the tree as it was.
fn mutated<T>(kind: &str, cwd: &str, request_id: &str, result: anyhow::Result<T>) -> Outcome {
    let ok = result.is_ok();
    let outcome = Outcome::reply(kind, mutation_payload(cwd, request_id, result));
    if ok {
        outcome.refreshing(cwd)
    } else {
        outcome
    }
}

fn not_git_payload(cwd: &str, request_id: &str) -> Value {
    json!({
        "cwd": cwd, "isGit": false, "repoRoot": null, "currentBranch": null, "isDirty": null,
        "baseRef": null, "aheadBehind": null, "upstreamRef": null, "aheadOfOrigin": null,
        "behindOfOrigin": null, "hasRemote": false, "remoteUrl": null,
        "isFroggOwnedWorktree": false, "error": null, "requestId": request_id,
    })
}

// ---------------------------------------------------------------------------
// Status (`getCheckoutSnapshotFacts` + `getCheckoutStatus` + status projection)
// ---------------------------------------------------------------------------

/// The status payload without `cwd`/`requestId`.
pub async fn status(cwd: &str, ctx: &Ctx) -> anyhow::Result<Value> {
    let Some(worktree_root) = git::worktree_root(cwd).await else {
        return Ok(not_git_payload("", ""));
    };
    let (current_branch, remote_url, common_dir) = tokio::join!(
        git::current_branch(cwd),
        git::origin_url(cwd),
        git::git_common_dir(cwd)
    );
    let frogg_root = if cwd.contains("/worktrees/") || cwd.contains("\\worktrees\\") {
        ctx.frogg_worktree_root_for(cwd)
            .map(|_| worktree_root.clone())
    } else {
        None
    };
    let stored = frogg_root.as_ref().and_then(|root| {
        git::stored_base_ref(git::read_worktree_metadata(Path::new(root)).as_ref())
    });
    let resolved = match &stored {
        Some(s) => Some(s.clone()),
        None => git::default_branch(cwd).await.ok().flatten(),
    };
    let main_repo_root = match &common_dir {
        Some(dir) => main_repo_root(cwd, dir, ctx).await.ok(),
        None => None,
    };

    let upstream = match &current_branch {
        Some(b) => upstream_status(cwd, b).await,
        None => None,
    };
    let configured_remote_ref = match &current_branch {
        Some(b) => configured_remote_ref(cwd, b).await,
        None => None,
    };
    let is_dirty = git::is_dirty(cwd).await?;
    let ahead_behind = match (&resolved, &current_branch) {
        (Some(base), Some(branch)) => {
            let upstream_ref = upstream
                .as_ref()
                .map(|u| u.0.clone())
                .or(configured_remote_ref);
            ahead_behind(cwd, base, branch, upstream_ref.as_deref()).await?
        }
        _ => None,
    };
    let display_base = resolved.as_deref().map(git::branch_name_from_ref);
    let has_remote = remote_url.is_some();
    let (upstream_ref, ahead_of_origin, behind_of_origin) = match upstream {
        Some((r, a, b)) => (json!(r), json!(a), json!(b)),
        None => (Value::Null, Value::Null, Value::Null),
    };
    let ahead_behind = ahead_behind.map_or(
        Value::Null,
        |(ahead, behind)| json!({ "ahead": ahead, "behind": behind }),
    );

    let frogg_owned = frogg_root.is_some() && resolved.is_some();
    let main_root = if frogg_owned {
        json!(main_repo_root
            .clone()
            .unwrap_or_else(|| worktree_root.clone()))
    } else {
        match &main_repo_root {
            Some(m) if canonical(m) != canonical(&worktree_root) => json!(m),
            _ => Value::Null,
        }
    };
    Ok(json!({
        "cwd": "", "isGit": true, "repoRoot": worktree_root, "mainRepoRoot": main_root,
        "currentBranch": current_branch, "isDirty": is_dirty, "baseRef": display_base,
        "aheadBehind": ahead_behind, "upstreamRef": upstream_ref,
        "aheadOfOrigin": ahead_of_origin, "behindOfOrigin": behind_of_origin,
        "hasRemote": has_remote, "remoteUrl": remote_url,
        "isFroggOwnedWorktree": frogg_owned, "error": null, "requestId": "",
    }))
}

fn canonical(p: &str) -> std::path::PathBuf {
    crate::realpath::canonicalize(p).unwrap_or_else(|_| Path::new(p).to_path_buf())
}

/// Port of `getMainRepoRootFromCommonDir`.
async fn main_repo_root(cwd: &str, common_dir: &Path, ctx: &Ctx) -> anyhow::Result<String> {
    let normalized = crate::realpath::canonicalize(common_dir)?;
    if normalized.file_name().is_some_and(|n| n == ".git") {
        return Ok(normalized
            .parent()
            .unwrap_or(&normalized)
            .display()
            .to_string());
    }
    let out = git::run(cwd, &["worktree", "list", "--porcelain"], READ).await?;
    let base = canonical(&ctx.worktrees_root.display().to_string());
    let candidates: Vec<_> = git::parse_worktree_list(&out.stdout)
        .into_iter()
        .filter(|w| !w.bare && !Path::new(&w.path).starts_with(&base))
        .collect();
    let children: Vec<_> = candidates
        .iter()
        .filter(|w| Path::new(&w.path).starts_with(&normalized) && Path::new(&w.path) != normalized)
        .collect();
    let pick = children
        .iter()
        .find(|w| Path::new(&w.path).file_name().is_some_and(|n| n == "main"))
        .or_else(|| children.first())
        .map(|w| w.path.clone())
        .or_else(|| candidates.first().map(|w| w.path.clone()));
    Ok(pick.unwrap_or_else(|| normalized.display().to_string()))
}

/// Port of `getUpstreamStatus`: (ref, ahead, behind).
async fn upstream_status(cwd: &str, branch: &str) -> Option<(String, u64, u64)> {
    let out = git::run(
        cwd,
        &[
            "for-each-ref",
            "--format=%(upstream)%00%(upstream:track,nobracket)",
            &format!("refs/heads/{branch}"),
        ],
        READ,
    )
    .await
    .ok()?;
    let trimmed = out.stdout.trim();
    let (r, track) = trimmed.split_once('\0').unwrap_or((trimmed, ""));
    if r.is_empty() || track == "gone" {
        return None;
    }
    let count = |label: &str| {
        track
            .split(',')
            .map(str::trim)
            .find_map(|part| part.strip_prefix(label)?.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    Some((r.to_string(), count("ahead "), count("behind ")))
}

/// `checkoutFactsConfiguredRemoteRef`.
async fn configured_remote_ref(cwd: &str, branch: &str) -> Option<String> {
    let remote = git::config_value(cwd, &format!("branch.{branch}.remote")).await?;
    let merge = git::config_value(cwd, &format!("branch.{branch}.merge")).await?;
    let tracked = merge.strip_prefix("refs/heads/")?;
    (remote != ".").then(|| format!("{remote}/{tracked}"))
}

fn normalize_remote_tracking_ref(r: &str) -> &str {
    r.strip_prefix("refs/remotes/").unwrap_or(r)
}

/// Port of `getAheadBehind` + `getAheadBehindForComparisonRef`.
async fn ahead_behind(
    cwd: &str,
    base_ref: &str,
    branch: &str,
    upstream_ref: Option<&str>,
) -> anyhow::Result<Option<(u64, u64)>> {
    let base_name = git::branch_name_from_ref(base_ref);
    if base_name.is_empty() || base_name == branch {
        return Ok(None);
    }
    let Ok(comparison) = git::best_comparison_base_ref(cwd, base_ref).await else {
        // Facts resolve the comparison ref with `.catch(() => null)`.
        return Ok(None);
    };
    let landed = git::branch_name_from_ref(&comparison) != branch
        && upstream_ref.map_or(true, |u| {
            normalize_remote_tracking_ref(u) != normalize_remote_tracking_ref(&comparison)
        });
    // The counts depend on the two commits alone, and the patch-id walk and trial merge
    // behind them are the dear part of a status read: once per pair, not once per poll.
    let key = match git::run(cwd, &["rev-parse", &comparison, branch], READ).await {
        Ok(out) => {
            let mut oids = out.stdout.lines().map(|l| l.trim().to_string());
            oids.next().zip(oids.next()).map(|(c, b)| (c, b, landed))
        }
        Err(_) => None,
    };
    if let Some(hit) = key
        .as_ref()
        .and_then(|k| ahead_behind_cache().lock().unwrap().get(k).copied())
    {
        return Ok(hit);
    }
    // By commit id where known: a commit or fetch meanwhile must not be filed under the
    // pair that was asked about.
    let (left, right) = match &key {
        Some((c, b, _)) => (c.as_str(), b.as_str()),
        None => (comparison.as_str(), branch),
    };
    let range = format!("{left}...{right}");
    let mut args = vec!["rev-list", "--left-right", "--count"];
    if landed {
        args.push("--cherry-pick");
    }
    args.push(&range);
    let out = git::run(cwd, &args, READ).await?;
    let mut parts = out.stdout.split_whitespace().map(|p| p.parse::<u64>());
    // Whether every command answered: only then is the result worth keeping.
    let mut sure = true;
    let counts = match (parts.next(), parts.next()) {
        (Some(Ok(behind)), Some(Ok(mut ahead))) => {
            if landed && ahead > 0 {
                let merged = fully_merged(cwd, left, key.as_ref().map(|k| k.1.as_str())).await;
                sure = merged.is_some();
                if merged == Some(true) {
                    ahead = 0;
                }
            }
            Some((ahead, behind))
        }
        _ => None,
    };
    if let Some(key) = key.filter(|_| sure) {
        let mut cache = ahead_behind_cache().lock().unwrap();
        if cache.len() >= AHEAD_BEHIND_CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, counts);
    }
    Ok(counts)
}

/// (comparison commit, branch commit, landed) to (ahead, behind).
type AheadBehindCache =
    std::sync::Mutex<std::collections::HashMap<(String, String, bool), Option<(u64, u64)>>>;
const AHEAD_BEHIND_CACHE_MAX: usize = 1024;
fn ahead_behind_cache() -> &'static AheadBehindCache {
    static CACHE: std::sync::OnceLock<AheadBehindCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// `resolveUnmergedComparison(...).fullyMerged`. `None` when git did not answer.
async fn fully_merged(cwd: &str, comparison: &str, head: Option<&str>) -> Option<bool> {
    let tree = format!("{comparison}^{{tree}}");
    let merge_args = [
        "merge-tree",
        "--write-tree",
        comparison,
        head.unwrap_or("HEAD"),
    ];
    let tree_args = ["rev-parse", tree.as_str()];
    // Exit 1 from merge-tree is a conflict: an answer, and not "merged".
    let (merged, base) = tokio::join!(
        git::run(cwd, &merge_args, git::PROBE),
        git::run(cwd, &tree_args, READ)
    );
    let (merged, base) = (merged.ok()?, base.ok()?);
    Some(
        merged.code == 0
            && merged
                .stdout
                .lines()
                .next()
                .map(str::trim)
                .is_some_and(|t| !t.is_empty() && t == base.stdout.trim()),
    )
}

// ---------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------

/// Port of `commitChanges`.
async fn commit(cwd: &str, message: &str, add_all: bool) -> anyhow::Result<()> {
    git::require_git_repo(cwd).await?;
    if add_all {
        git::run(cwd, &["add", "-A"], WRITE).await?;
    }
    git::run(cwd, &["commit", "-m", message], WRITE).await?;
    Ok(())
}

fn require_branch(branch: Option<String>, what: &str) -> anyhow::Result<String> {
    match branch {
        Some(b) if b != "HEAD" => Ok(b),
        _ => anyhow::bail!("Unable to determine current branch for {what}"),
    }
}

/// Port of `pullCurrentBranch`.
async fn pull(cwd: &str) -> anyhow::Result<()> {
    git::require_git_repo(cwd).await?;
    require_branch(git::current_branch(cwd).await, "pull")?;
    if git::origin_url(cwd).await.is_none() {
        anyhow::bail!("Remote 'origin' is not configured.");
    }
    if let Err(err) = git::run(cwd, &["pull"], WRITE).await {
        abort_pull_conflict_state(cwd).await;
        return Err(err);
    }
    Ok(())
}

async fn abort_pull_conflict_state(cwd: &str) {
    let Some(dir) = git::absolute_git_dir(cwd).await else {
        return;
    };
    let dir = Path::new(&dir);
    if dir.join("MERGE_HEAD").exists() {
        let _ = git::run(cwd, &["merge", "--abort"], WRITE).await;
    }
    if dir.join("rebase-merge").exists() || dir.join("rebase-apply").exists() {
        let _ = git::run(cwd, &["rebase", "--abort"], WRITE).await;
    }
}

fn parse_head_push_refspec(refspec: Option<&str>) -> Option<String> {
    let normalized = refspec?.trim();
    let normalized = normalized.strip_prefix('+').unwrap_or(normalized);
    let head = normalized.strip_prefix("HEAD:refs/heads/")?.trim();
    (!head.is_empty()).then(|| head.to_string())
}

fn parse_merge_head_ref(merge_ref: Option<&str>) -> Option<String> {
    let head = merge_ref?.strip_prefix("refs/heads/")?.trim();
    (!head.is_empty()).then(|| head.to_string())
}

/// Port of `pushCurrentBranch`.
async fn push(cwd: &str) -> anyhow::Result<()> {
    git::require_git_repo(cwd).await?;
    let branch = require_branch(git::current_branch(cwd).await, "push")?;

    // `getCurrentBranchConfiguredPushTarget`
    if let Some(remote) = git::config_value(cwd, &format!("branch.{branch}.pushRemote")).await {
        let refspec = git::config_value(cwd, &format!("remote.{remote}.push")).await;
        if let Some(head) = parse_head_push_refspec(refspec.as_deref()) {
            if git::config_value(cwd, &format!("remote.{remote}.url"))
                .await
                .is_some()
            {
                git::run(
                    cwd,
                    &["push", &remote, &format!("HEAD:refs/heads/{head}")],
                    WRITE,
                )
                .await?;
                refresh_tracked_ref_after_push(cwd, &branch, &remote, &head).await?;
                return Ok(());
            }
        }
    }
    // `getCurrentBranchUpstreamPushTarget`
    if let Some(remote) = git::config_value(cwd, &format!("branch.{branch}.remote")).await {
        let merge = git::config_value(cwd, &format!("branch.{branch}.merge")).await;
        if let Some(head) = parse_merge_head_ref(merge.as_deref()) {
            if git::config_value(cwd, &format!("remote.{remote}.url"))
                .await
                .is_some()
            {
                git::run(
                    cwd,
                    &["push", "-u", &remote, &format!("HEAD:refs/heads/{head}")],
                    WRITE,
                )
                .await?;
                return Ok(());
            }
        }
    }
    if git::origin_url(cwd).await.is_none() {
        anyhow::bail!("Remote 'origin' is not configured.");
    }
    git::run(cwd, &["push", "-u", "origin", &branch], WRITE).await?;
    Ok(())
}

/// Port of `refreshCurrentBranchTrackedRefAfterPush`.
async fn refresh_tracked_ref_after_push(
    cwd: &str,
    branch: &str,
    remote: &str,
    head: &str,
) -> anyhow::Result<()> {
    let tracking_remote = git::config_value(cwd, &format!("branch.{branch}.remote")).await;
    let tracking_merge = git::config_value(cwd, &format!("branch.{branch}.merge")).await;
    let tracking_head = parse_merge_head_ref(tracking_merge.as_deref());
    if tracking_remote.is_none() && tracking_merge.is_none() {
        if !update_remote_tracking_ref(cwd, remote, head).await? {
            return Ok(());
        }
        git::run(
            cwd,
            &["config", &format!("branch.{branch}.remote"), remote],
            WRITE,
        )
        .await?;
        git::run(
            cwd,
            &[
                "config",
                &format!("branch.{branch}.merge"),
                &format!("refs/heads/{head}"),
            ],
            WRITE,
        )
        .await?;
        return Ok(());
    }
    let Some(tracking_remote) = tracking_remote else {
        return Ok(());
    };
    if tracking_head.as_deref() != Some(head) {
        return Ok(());
    }
    let push_url = |r: String| async move {
        git::read_trimmed(cwd, &["remote", "get-url", "--push", &r]).await
    };
    let (a, b) = tokio::join!(
        push_url(tracking_remote.clone()),
        push_url(remote.to_string())
    );
    if a.is_none() || a != b {
        return Ok(());
    }
    update_remote_tracking_ref(cwd, &tracking_remote, head).await?;
    Ok(())
}

async fn update_remote_tracking_ref(cwd: &str, remote: &str, head: &str) -> anyhow::Result<bool> {
    let tracking = format!("refs/remotes/{remote}/{head}");
    let check = git::run(cwd, &["check-ref-format", &tracking], git::PROBE).await?;
    if check.code != 0 {
        return Ok(false);
    }
    git::run(cwd, &["update-ref", &tracking, "HEAD"], WRITE).await?;
    Ok(true)
}

/// Shared by both conflict detectors: the unmerged paths, or None when there is no conflict.
async fn detect_conflict(cwd: &str, err: &anyhow::Error) -> Option<Vec<String>> {
    let details = match err.downcast_ref::<GitFailure>() {
        Some(f) => format!("{}\n{}\n{}", f.message, f.stderr, f.stdout),
        None => err.to_string(),
    };
    let (unmerged, ls_files, status) = tokio::join!(
        git::run(
            cwd,
            &["diff", "--name-only", "--diff-filter=U"],
            git::Opts {
                read_only: false,
                ..READ
            }
        ),
        git::run(
            cwd,
            &["ls-files", "-u"],
            git::Opts {
                read_only: false,
                ..READ
            }
        ),
        git::run(
            cwd,
            &["status", "--porcelain"],
            git::Opts {
                read_only: false,
                ..READ
            }
        )
    );
    let (Ok(unmerged), Ok(ls_files), Ok(status)) = (unmerged, ls_files, status) else {
        // TS ignores detection failures and rethrows the original error.
        return None;
    };
    let lines = |s: &str| {
        s.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let mut conflicts = lines(&unmerged.stdout);
    conflicts.extend(
        lines(&ls_files.stdout)
            .iter()
            .map(|l| l.rsplit('\t').next().unwrap_or("").to_string()),
    );
    conflicts.extend(lines(&status.stdout).iter().filter_map(|l| {
        let code = l.get(..2)?;
        let sep = l.as_bytes().get(2).is_some_and(|c| c.is_ascii_whitespace());
        (sep && matches!(code, "UU" | "AA" | "DD" | "AU" | "UA" | "UD" | "DU"))
            .then(|| l[3..].trim().to_string())
    }));
    conflicts.retain(|c| !c.is_empty());
    let lower = details.to_lowercase();
    if conflicts.is_empty()
        && !lower.contains("conflict")
        && !lower.contains("automatic merge failed")
    {
        return None;
    }
    let _ = git::run(cwd, &["merge", "--abort"], WRITE).await;
    Some(conflicts)
}

/// Port of `mergeFromBase` (with the session's dirty pre-check).
async fn merge_from_base(
    cwd: &str,
    requested: Option<&str>,
    require_clean: bool,
    ctx: &Ctx,
) -> anyhow::Result<()> {
    if require_clean && git::is_dirty(cwd).await.unwrap_or(false) {
        anyhow::bail!("Working directory has uncommitted changes.");
    }
    git::require_git_repo(cwd).await?;
    let branch = require_branch(git::current_branch(cwd).await, "merge")?;
    let (stored, resolved) = git::base_ref_for_cwd(cwd, ctx).await;
    let Some(base) = git::operation_base_ref(stored, resolved, requested)? else {
        anyhow::bail!("Unable to determine base branch for merge");
    };
    if require_clean && git::is_dirty(cwd).await? {
        anyhow::bail!("Working directory has uncommitted changes.");
    }
    let best = git::most_ahead_base_ref(cwd, &base).await?;
    if best == branch {
        return Ok(());
    }
    if let Err(err) = git::run(cwd, &["merge", &best], WRITE).await {
        if detect_conflict(cwd, &err).await.is_some() {
            return Err(Coded {
                code: "MERGE_CONFLICT",
                message: format!(
                    "Merge conflict while merging {best} into {branch}. Please merge manually."
                ),
            }
            .into());
        }
        return Err(err);
    }
    Ok(())
}

/// Port of `handleCheckoutMergeRequest` + `mergeToBase`. Returns the cwd it mutated.
async fn merge(
    cwd: &str,
    requested: Option<&str>,
    squash: bool,
    require_clean: bool,
    ctx: &Ctx,
) -> anyhow::Result<String> {
    if git::worktree_root(cwd).await.is_none() {
        anyhow::bail!("Not a git repository: {cwd}");
    }
    if require_clean && git::is_dirty(cwd).await? {
        anyhow::bail!("Working directory has uncommitted changes.");
    }
    // The session step: the snapshot's base ref when none was requested, minus `origin/`.
    let (stored, resolved) = git::base_ref_for_cwd(cwd, ctx).await;
    let session_base = requested
        .map(str::to_string)
        .or_else(|| resolved.as_deref().map(git::branch_name_from_ref));
    let Some(session_base) = session_base else {
        anyhow::bail!("Base branch is required for merge");
    };
    let session_base = session_base
        .strip_prefix("origin/")
        .unwrap_or(&session_base)
        .to_string();

    git::require_git_repo(cwd).await?;
    let branch = git::current_branch(cwd).await;
    let Some(base) = git::operation_base_ref(stored, resolved, Some(&session_base))? else {
        anyhow::bail!("Unable to determine base branch for merge");
    };
    let Some(branch) = branch else {
        anyhow::bail!("Unable to determine current branch for merge");
    };
    // `resolveMergeTargetBranch`
    if base.starts_with("refs/remotes/") && !base.starts_with("refs/remotes/origin/") {
        anyhow::bail!("No local merge target is recorded for base ref {base}");
    }
    let target = git::branch_name_from_ref(&base);
    let current_root = git::worktree_root(cwd).await.unwrap_or_else(|| cwd.into());
    if target == branch {
        return Ok(current_root);
    }
    let op_cwd = git::worktree_path_for_branch(cwd, &target)
        .await
        .unwrap_or_else(|| current_root.clone());
    let same_checkout = canonical(&op_cwd) == canonical(&current_root);
    let original = git::current_branch(&op_cwd).await;

    let result = async {
        git::run(&op_cwd, &["checkout", &target], WRITE).await?;
        if squash {
            git::run(&op_cwd, &["merge", "--squash", &branch], WRITE).await?;
            let msg = format!("Squash merge {branch} into {target}");
            git::run(&op_cwd, &["commit", "-m", &msg], WRITE).await?;
        } else {
            git::run(&op_cwd, &["merge", &branch], WRITE).await?;
        }
        anyhow::Ok(())
    }
    .await;
    let result = match result {
        Err(err) if detect_conflict(&op_cwd, &err).await.is_some() => Err(Coded {
            code: "MERGE_CONFLICT",
            message: format!("Merge conflict while merging {branch} into {target}"),
        }
        .into()),
        other => other,
    };
    if same_checkout {
        if let Some(original) = original.filter(|o| *o != target) {
            let _ = git::run(&op_cwd, &["checkout", &original], WRITE).await;
        }
    }
    result.map(|()| op_cwd)
}

/// Port of `checkoutExistingBranch` (`resolveBranchCheckout` + `checkoutResolvedBranch`).
/// Returns the source: "local" or "remote".
async fn switch_branch(cwd: &str, branch: &str) -> anyhow::Result<&'static str> {
    git::assert_safe_ref(branch, "branch")?;
    git::require_git_repo(cwd).await?;
    let name = normalize_branch_name(branch);
    let resolution = match &name {
        None => None,
        Some(n) => {
            let local = git::run(
                cwd,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{n}"),
                ],
                git::PROBE,
            )
            .await?;
            if local.code == 0 {
                Some(("local", n.clone()))
            } else {
                let remote = git::run(
                    cwd,
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        &format!("refs/remotes/origin/{n}"),
                    ],
                    git::PROBE,
                )
                .await?;
                (remote.code == 0).then(|| ("remote", n.clone()))
            }
        }
    };
    let Some((kind, name)) = resolution else {
        anyhow::bail!("Branch not found: {branch}");
    };
    // `ensureCleanWorkingTree`
    let dirty = git::is_dirty(cwd)
        .await
        .map_err(|e| anyhow::anyhow!("Unable to inspect git status for {cwd}: {e}"))?;
    if dirty {
        anyhow::bail!(
            "Working directory has uncommitted changes. Commit or stash before switching branches."
        );
    }
    if kind == "local" {
        let current = git::run(
            cwd,
            &["rev-parse", "--abbrev-ref", "HEAD"],
            git::Opts {
                read_only: false,
                by_user: true,
                ..READ
            },
        )
        .await?;
        if current.stdout.trim() != name {
            git::run(
                cwd,
                &["checkout", &name],
                git::Opts {
                    read_only: false,
                    by_user: true,
                    ..READ
                },
            )
            .await?;
        }
        return Ok("local");
    }
    git::run(
        cwd,
        &[
            "checkout",
            "-b",
            &name,
            "--track",
            &format!("origin/{name}"),
        ],
        git::Opts {
            read_only: false,
            by_user: true,
            ..READ
        },
    )
    .await?;
    Ok("remote")
}

/// `normalizeBranchSuggestionName`.
fn normalize_branch_name(raw: &str) -> Option<String> {
    let t = raw.trim();
    let t = t
        .strip_prefix("refs/heads/")
        .or_else(|| t.strip_prefix("refs/remotes/"))
        .unwrap_or(t);
    let t = t.strip_prefix("origin/").unwrap_or(t);
    (!t.is_empty() && t != "HEAD" && t != "origin").then(|| t.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    fn ctx() -> Ctx {
        Ctx::for_home(std::env::temp_dir().join(format!("frogg-p3-home-{}", uuid::Uuid::new_v4())))
    }

    async fn call(msg: Value) -> Outcome {
        assert!(claims(&msg), "not claimed: {msg}");
        handle(&msg, &ctx()).await.unwrap()
    }

    #[tokio::test]
    async fn status_reports_branch_dirty_and_ahead_of_base() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        sh(&repo, &["checkout", "-qb", "feat"]);
        std::fs::write(repo.join("b.txt"), "b").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-qm", "b"]);
        std::fs::write(repo.join("b.txt"), "dirty").unwrap();

        let out = call(json!({"type":"checkout_status_request","cwd":cwd,"requestId":"s"})).await;
        let p = payload(&out);
        assert_eq!(p["isGit"], true);
        assert_eq!(p["currentBranch"], "feat");
        assert_eq!(p["baseRef"], "main");
        assert_eq!(p["isDirty"], true);
        assert_eq!(p["aheadBehind"], json!({"ahead":1,"behind":0}));
        assert_eq!(p["hasRemote"], false);
        assert_eq!(p["mainRepoRoot"], Value::Null);
        assert_eq!(p["isFroggOwnedWorktree"], false);
        assert_eq!(p["requestId"], "s");
        assert!(out.refresh.is_empty());
    }

    #[tokio::test]
    async fn status_outside_git_is_not_git() {
        let dir = temp_dir();
        let out = call(
            json!({"type":"checkout_status_request","cwd":dir.to_str().unwrap(),"requestId":"s"}),
        )
        .await;
        assert_eq!(payload(&out)["isGit"], false);
        assert_eq!(payload(&out)["error"], Value::Null);
    }

    #[tokio::test]
    async fn commit_then_merge_back_into_base() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        sh(&repo, &["checkout", "-qb", "feat"]);
        std::fs::write(repo.join("c.txt"), "c").unwrap();

        let out = call(
            json!({"type":"checkout_commit_request","cwd":cwd,"message":"add c","requestId":"c"}),
        )
        .await;
        assert_eq!(payload(&out)["success"], true, "{out:?}");
        assert_eq!(out.refresh, vec![cwd.to_string()]);

        let out = call(json!({"type":"checkout_merge_request","cwd":cwd,"requestId":"m"})).await;
        assert_eq!(payload(&out)["success"], true, "{out:?}");
        assert_eq!(payload(&out)["targetCwd"], json!(cwd));
        // Back on the feature branch, and main has the commit.
        assert_eq!(head_branch(&repo), "feat");
        assert_eq!(
            sh_out(&repo, &["log", "-1", "--format=%s", "main"]),
            "add c"
        );
    }

    #[tokio::test]
    async fn merge_conflict_is_reported_and_aborted() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        sh(&repo, &["checkout", "-qb", "feat"]);
        std::fs::write(repo.join("a.txt"), "feat side").unwrap();
        sh(&repo, &["commit", "-qam", "feat"]);
        sh(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("a.txt"), "main side").unwrap();
        sh(&repo, &["commit", "-qam", "main"]);
        sh(&repo, &["checkout", "-q", "feat"]);

        let out =
            call(json!({"type":"checkout_merge_from_base_request","cwd":cwd,"requestId":"m"}))
                .await;
        assert_eq!(payload(&out)["success"], false);
        assert_eq!(payload(&out)["error"]["code"], "MERGE_CONFLICT");
        assert_eq!(
            payload(&out)["error"]["message"],
            "Merge conflict while merging main into feat. Please merge manually."
        );
        assert!(!repo.join(".git/MERGE_HEAD").exists(), "merge aborted");
    }

    #[tokio::test]
    async fn switch_branch_local_remote_and_dirty() {
        let origin = temp_repo();
        sh(&origin, &["branch", "remote-only"]);
        let clone = temp_dir().join("clone");
        sh(
            &origin,
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        let cwd = clone.to_str().unwrap();

        let out = call(json!({"type":"checkout_switch_branch_request","cwd":cwd,"branch":"remote-only","requestId":"1"})).await;
        assert_eq!(payload(&out)["source"], "remote", "{out:?}");
        assert_eq!(head_branch(&clone), "remote-only");

        let out = call(json!({"type":"checkout_switch_branch_request","cwd":cwd,"branch":"main","requestId":"2"})).await;
        assert_eq!(payload(&out)["source"], "local");

        let out = call(json!({"type":"checkout_switch_branch_request","cwd":cwd,"branch":"nope","requestId":"3"})).await;
        assert_eq!(payload(&out)["error"]["message"], "Branch not found: nope");

        std::fs::write(clone.join("a.txt"), "dirty").unwrap();
        let out = call(json!({"type":"checkout_switch_branch_request","cwd":cwd,"branch":"remote-only","requestId":"4"})).await;
        assert_eq!(
            payload(&out)["error"]["message"],
            "Working directory has uncommitted changes. Commit or stash before switching branches."
        );
        let out = call(json!({"type":"checkout_switch_branch_request","cwd":cwd,"branch":"a..b","requestId":"5"})).await;
        assert_eq!(payload(&out)["error"]["message"], "Invalid branch: a..b");
    }

    #[tokio::test]
    async fn push_and_pull_against_a_bare_origin() {
        let seed = temp_repo();
        let bare = temp_dir().join("origin.git");
        sh(
            &seed,
            &[
                "clone",
                "-q",
                "--bare",
                seed.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        let a = temp_dir().join("a");
        let b = temp_dir().join("b");
        sh(
            &seed,
            &["clone", "-q", bare.to_str().unwrap(), a.to_str().unwrap()],
        );
        sh(
            &seed,
            &["clone", "-q", bare.to_str().unwrap(), b.to_str().unwrap()],
        );
        configure(&a);
        configure(&b);

        sh(&a, &["checkout", "-qb", "topic"]);
        std::fs::write(a.join("t.txt"), "t").unwrap();
        sh(&a, &["add", "."]);
        sh(&a, &["commit", "-qm", "topic"]);
        let out =
            call(json!({"type":"checkout_push_request","cwd":a.to_str().unwrap(),"requestId":"p"}))
                .await;
        assert_eq!(payload(&out)["success"], true, "{out:?}");
        assert_eq!(sh_out(&a, &["config", "branch.topic.remote"]), "origin");

        std::fs::write(a.join("t.txt"), "t2").unwrap();
        sh(&a, &["commit", "-qam", "main moves"]);
        sh(&a, &["push", "-q"]);
        sh(&b, &["fetch", "-q"]);
        sh(
            &b,
            &["checkout", "-q", "-b", "topic", "--track", "origin/topic"],
        );
        sh(&b, &["reset", "-q", "--hard", "HEAD~1"]);
        let out =
            call(json!({"type":"checkout_pull_request","cwd":b.to_str().unwrap(),"requestId":"l"}))
                .await;
        assert_eq!(payload(&out)["success"], true, "{out:?}");
        assert_eq!(std::fs::read_to_string(b.join("t.txt")).unwrap(), "t2");

        let status = call(
            json!({"type":"checkout_status_request","cwd":b.to_str().unwrap(),"requestId":"s"}),
        )
        .await;
        assert_eq!(payload(&status)["upstreamRef"], "refs/remotes/origin/topic");
        assert_eq!(payload(&status)["aheadOfOrigin"], 0);
        assert_eq!(payload(&status)["hasRemote"], true);
    }

    #[test]
    fn empty_commit_messages_stay_in_node() {
        assert!(!claims(
            &json!({"type":"checkout_commit_request","cwd":"/x","requestId":"r"})
        ));
        assert!(!claims(
            &json!({"type":"checkout_commit_request","cwd":"/x","message":"  ","requestId":"r"})
        ));
        assert!(!claims(
            &json!({"type":"checkout_merge_request","cwd":"/x","strategy":"rebase","requestId":"r"})
        ));
    }
}
