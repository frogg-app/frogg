//! Branch RPCs and discard: `validate_branch_request`, `branch_suggestions_request`,
//! `checkout.rename_branch.request`, `checkout.refresh.request` and `checkout.discard_changes.request`. Ported from `checkout-session.ts`,
//! `resolveBranchCheckout`, `listBranchSuggestions` and `discardChanges`.

use super::git::{self, Opts, READ};
use super::stash::mutation_payload;
use super::{has_str, opt_is, Outcome};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

const DISCARD_TIMEOUT: Duration = Duration::from_millis(120_000);

pub fn claims(message: &Value) -> bool {
    if !has_str(message, "requestId") || !has_str(message, "cwd") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("validate_branch_request") => has_str(message, "branchName"),
        Some("branch_suggestions_request") => {
            opt_is(message, "query", Value::is_string)
                && opt_is(message, "limit", |l| {
                    l.as_u64().is_some_and(|n| (1..=200).contains(&n))
                })
        }
        Some("checkout.rename_branch.request") => has_str(message, "branch"),
        Some("checkout.refresh.request") => true,
        Some("checkout.discard_changes.request") => message
            .get("paths")
            .and_then(Value::as_array)
            .is_some_and(|p| !p.is_empty() && p.iter().all(Value::is_string)),
        _ => false,
    }
}

pub async fn handle(message: &Value) -> Option<Outcome> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let reply_cwd = message.get("cwd")?.as_str()?.to_string();
    let cwd = git::expand_tilde(&reply_cwd);
    Some(match kind {
        "validate_branch_request" => {
            let name = message.get("branchName")?.as_str()?;
            let payload = match validate(&cwd, name).await {
                Ok(Resolution::Local(n)) => {
                    json!({ "exists": true, "resolvedRef": n, "isRemote": false })
                }
                Ok(Resolution::Remote(r)) => {
                    json!({ "exists": true, "resolvedRef": r, "isRemote": true })
                }
                Ok(Resolution::NotFound) => {
                    json!({ "exists": false, "resolvedRef": null, "isRemote": false })
                }
                Err(err) => {
                    json!({ "exists": false, "resolvedRef": null, "isRemote": false, "error": err.to_string() })
                }
            };
            let mut payload = payload;
            if payload.get("error").is_none() {
                payload["error"] = Value::Null;
            }
            payload["requestId"] = json!(request_id);
            Outcome::reply("validate_branch_response", payload)
        }
        "branch_suggestions_request" => {
            let query = message.get("query").and_then(Value::as_str).unwrap_or("");
            let limit = message.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            match suggestions(&cwd, query, limit).await {
                Ok(details) => Outcome::reply(
                    "branch_suggestions_response",
                    json!({
                        "branches": details.iter().map(|d| d["name"].clone()).collect::<Vec<_>>(),
                        "branchDetails": details, "error": null, "requestId": request_id,
                    }),
                ),
                Err(err) => Outcome::reply(
                    "branch_suggestions_response",
                    json!({ "branches": [], "branchDetails": [], "error": err.to_string(), "requestId": request_id }),
                ),
            }
        }
        "checkout.rename_branch.request" => {
            let branch = message.get("branch")?.as_str()?;
            match rename(&reply_cwd, branch).await {
                Ok(current) => Outcome::reply(
                    "checkout.rename_branch.response",
                    json!({ "cwd": reply_cwd, "success": true, "currentBranch": current,
                            "error": null, "requestId": request_id }),
                )
                .refreshing(reply_cwd.clone()),
                Err(err) => Outcome::reply(
                    "checkout.rename_branch.response",
                    json!({ "cwd": reply_cwd, "success": false, "currentBranch": null,
                            "error": super::git::checkout_error(&err), "requestId": request_id }),
                ),
            }
        }
        "checkout.discard_changes.request" => {
            let paths: Vec<String> = message
                .get("paths")?
                .as_array()?
                .iter()
                .filter_map(|p| p.as_str().map(str::to_string))
                .collect();
            let result = discard(&cwd, &paths).await;
            let ok = result.is_ok();
            let out = Outcome::reply(
                "checkout.discard_changes.response",
                mutation_payload(&reply_cwd, &request_id, result),
            );
            if ok {
                out.refreshing(reply_cwd)
            } else {
                out
            }
        }
        // `handleRefreshRequest`: force a git + forge re-read of the checkout and its diffs.
        "checkout.refresh.request" => {
            super::git_runtime::refresh(&cwd);
            Outcome::reply(
                "checkout.refresh.response",
                json!({ "cwd": reply_cwd, "success": true, "error": null, "requestId": request_id }),
            )
            .refreshing(reply_cwd)
        }
        _ => return None,
    })
}

/// `validateBranchSlug` (packages/protocol/src/branch-slug.ts).
pub fn validate_slug(slug: &str) -> Result<(), &'static str> {
    if slug.is_empty() {
        return Err("Branch name cannot be empty");
    }
    if slug.chars().count() > 100 {
        return Err("Branch name too long (max 100 characters)");
    }
    if !slug
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '/')
    {
        return Err("Branch name must contain only lowercase letters, numbers, hyphens, and forward slashes");
    }
    if slug.starts_with('-') || slug.ends_with('-') {
        return Err("Branch name cannot start or end with a hyphen");
    }
    if slug.contains("--") {
        return Err("Branch name cannot have consecutive hyphens");
    }
    Ok(())
}

/// `renameCurrentBranch` + `rebindFroggWorktreeChangeRequestHint`. Returns the new branch.
/// Node's registry picks the branch up from the refresh this triggers, as it does
/// from `handleWorkspaceGitBranchSnapshot` in TS.
pub async fn rename(cwd: &str, new_name: &str) -> anyhow::Result<Option<String>> {
    validate_slug(new_name).map_err(|e| anyhow::anyhow!(e))?;
    let root = git::worktree_root(cwd)
        .await
        .ok_or_else(|| git::not_git_repo(cwd))?;
    let previous = git::current_branch(cwd).await;
    let Some(previous) = previous.filter(|b| b != "HEAD") else {
        anyhow::bail!("Cannot rename branch in detached HEAD state");
    };
    git::run(cwd, &["branch", "-m", new_name], git::WRITE).await?;
    let current = git::current_branch(cwd).await;
    if let Some(current) = &current {
        rebind_change_request_hint(std::path::Path::new(&root), &previous, current)?;
    }
    Ok(current)
}

fn rebind_change_request_hint(
    root: &std::path::Path,
    previous: &str,
    current: &str,
) -> anyhow::Result<bool> {
    let Some(mut metadata) = git::read_worktree_metadata(root) else {
        return Ok(false);
    };
    let Some(target) = metadata
        .get("changeRequestLookupTarget")
        .cloned()
        .filter(Value::is_object)
    else {
        return Ok(false);
    };
    let s = |k: &str| target.get(k).and_then(Value::as_str);
    let matches = match s("localBranchName") {
        Some(local) => local == previous,
        // COMPAT(change-request-local-branch): pre-v0.2.5 metadata.
        None => {
            let head = s("headRef").unwrap_or("");
            match s("headRepositoryOwner") {
                Some(owner) => {
                    let lower = owner.trim().to_lowercase();
                    let legacy = (!lower.is_empty()
                        && lower
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
                    .then(|| format!("{lower}/{head}"));
                    previous == format!("{owner}/{head}") || legacy.as_deref() == Some(previous)
                }
                None => previous == head,
            }
        }
    };
    if !matches {
        return Ok(false);
    }
    let mut next = target.clone();
    if s("headRef") == Some(previous)
        && s("headRepositoryOwner").is_none()
        && target.get("changeRequestNumber").is_none()
    {
        next["headRef"] = json!(current);
    }
    next["localBranchName"] = json!(current);
    metadata["changeRequestLookupTarget"] = next;
    let path = git::worktree_metadata_path(root);
    let text = format!("{}\n", crate::store::atomic::to_json_pretty(&metadata));
    crate::store::atomic::write_file_atomic(&path, text.as_bytes())?;
    Ok(true)
}

pub enum Resolution {
    Local(String),
    Remote(String),
    NotFound,
}

/// `assertSafeGitRef` + `resolveBranchCheckout`.
pub async fn validate(cwd: &str, name: &str) -> anyhow::Result<Resolution> {
    git::assert_safe_ref(name, "branch")?;
    git::require_git_repo(cwd).await?;
    let Some(n) = normalize_name(name) else {
        return Ok(Resolution::NotFound);
    };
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
        return Ok(Resolution::Local(n));
    }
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
    Ok(if remote.code == 0 {
        Resolution::Remote(format!("origin/{n}"))
    } else {
        Resolution::NotFound
    })
}

/// `normalizeBranchSuggestionName`.
pub fn normalize_name(raw: &str) -> Option<String> {
    let t = raw.trim();
    let t = t
        .strip_prefix("refs/heads/")
        .or_else(|| t.strip_prefix("refs/remotes/"))
        .unwrap_or(t);
    let t = t.strip_prefix("origin/").unwrap_or(t);
    (!t.is_empty() && t != "HEAD" && t != "origin").then(|| t.to_string())
}

#[derive(Default, Clone)]
struct Meta {
    date: i64,
    local: Option<String>,
    remote: Option<String>,
}

async fn list_refs(cwd: &str, prefix: &str) -> anyhow::Result<Vec<(String, i64, String)>> {
    let out = git::run(
        cwd,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%09%(committerdate:unix)%09%(objectname)",
            prefix,
        ],
        READ,
    )
    .await?;
    Ok(out
        .stdout
        .lines()
        .filter_map(|l| {
            let mut parts = l.trim().split('\t');
            let (name, date, oid) = (parts.next()?, parts.next().unwrap_or(""), parts.next()?);
            (!name.is_empty() && !oid.is_empty())
                .then(|| (name.to_string(), date.parse().unwrap_or(0), oid.to_string()))
        })
        .collect())
}

/// `listBranchSuggestions`.
pub async fn suggestions(cwd: &str, query: &str, limit: usize) -> anyhow::Result<Vec<Value>> {
    git::require_git_repo(cwd).await?;
    let limit = limit.clamp(1, 200);
    let raw = query.trim().to_lowercase();
    let query = normalize_name(&raw).unwrap_or(raw);
    let (local, remote) = tokio::join!(
        list_refs(cwd, "refs/heads"),
        list_refs(cwd, "refs/remotes/origin")
    );
    let mut meta: BTreeMap<String, Meta> = BTreeMap::new();
    // Insertion order matters for ties in TS only via localeCompare; BTreeMap is fine.
    for (name, date, oid) in local? {
        let Some(n) = normalize_name(&name) else {
            continue;
        };
        let e = meta.entry(n).or_default();
        e.local = Some(oid);
        e.date = e.date.max(date);
    }
    for (name, date, oid) in remote? {
        let Some(n) = normalize_name(&name) else {
            continue;
        };
        let e = meta.entry(n).or_default();
        e.remote = Some(oid);
        e.date = e.date.max(date);
    }
    let mut names: Vec<&String> = meta
        .keys()
        .filter(|n| query.is_empty() || n.to_lowercase().contains(&query))
        .collect();
    names.sort_by(|a, b| {
        if !query.is_empty() {
            let (ap, bp) = (
                a.to_lowercase().starts_with(&query),
                b.to_lowercase().starts_with(&query),
            );
            if ap != bp {
                return bp.cmp(&ap);
            }
        }
        meta[*b]
            .date
            .cmp(&meta[*a].date)
            .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)))
    });
    let mut out = Vec::new();
    for name in names.into_iter().take(limit) {
        let m = &meta[name];
        let mut s = json!({ "name": name, "committerDate": m.date, "hasLocal": m.local.is_some(), "hasRemote": m.remote.is_some() });
        if let (Some(l), Some(r)) = (&m.local, &m.remote) {
            if l == r {
                s["localAhead"] = json!(0);
                s["localBehind"] = json!(0);
            } else if let Ok(o) = git::run(
                cwd,
                &[
                    "rev-list",
                    "--left-right",
                    "--count",
                    &format!("refs/heads/{name}...refs/remotes/origin/{name}"),
                ],
                READ,
            )
            .await
            {
                let mut it = o.stdout.split_whitespace().map(str::parse::<u64>);
                if let (Some(Ok(a)), Some(Ok(b))) = (it.next(), it.next()) {
                    s["localAhead"] = json!(a);
                    s["localBehind"] = json!(b);
                }
            }
        }
        out.push(s);
    }
    Ok(out)
}

/// `discardChanges`.
pub async fn discard(cwd: &str, paths: &[String]) -> anyhow::Result<()> {
    git::require_git_repo(cwd).await?;
    if paths.is_empty() {
        return Ok(());
    }
    let opts = Opts {
        timeout: DISCARD_TIMEOUT,
        read_only: false,
        by_user: true,
        accept: &[0],
    };
    let with = |head: &[&'static str]| -> Vec<String> {
        head.iter()
            .map(|s| s.to_string())
            .chain(paths.iter().cloned())
            .collect()
    };
    let run = |args: Vec<String>| async move {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        git::run(cwd, &refs, opts).await
    };
    if run(with(&["--literal-pathspecs", "reset", "-q", "HEAD", "--"]))
        .await
        .is_err()
    {
        // Unborn HEAD: no commit to reset to, so drop the paths from the index.
        run(with(&[
            "--literal-pathspecs",
            "rm",
            "--cached",
            "-r",
            "-q",
            "--ignore-unmatch",
            "--",
        ]))
        .await?;
    }
    let status = run(with(&[
        "--literal-pathspecs",
        "status",
        "--porcelain=v1",
        "-z",
        "--",
    ]))
    .await?;
    let (mut tracked, mut untracked) = (Vec::new(), Vec::new());
    let tokens: Vec<&str> = status.stdout.split('\0').collect();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        i += 1;
        if token.len() < 4 {
            continue;
        }
        let (state, path) = (&token[..2], token[3..].to_string());
        if state.starts_with('R') || state.starts_with('C') {
            i += 1;
        }
        if state == "??" {
            untracked.push(path);
        } else {
            tracked.push(path);
        }
    }
    if !tracked.is_empty() {
        let args: Vec<String> = ["--literal-pathspecs", "checkout", "-q", "--"]
            .iter()
            .map(|s| s.to_string())
            .chain(tracked)
            .collect();
        run(args).await?;
    }
    if !untracked.is_empty() {
        let args: Vec<String> = ["--literal-pathspecs", "clean", "-fd", "-q", "--"]
            .iter()
            .map(|s| s.to_string())
            .chain(untracked)
            .collect();
        run(args).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    async fn call(msg: Value) -> Outcome {
        assert!(claims(&msg), "not claimed: {msg}");
        handle(&msg).await.unwrap()
    }

    #[tokio::test]
    async fn validate_branch_local_remote_missing_and_unsafe() {
        let origin = temp_repo();
        sh(&origin, &["branch", "only-remote"]);
        let clone = temp_dir().join("c");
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
        let v = |b: &str| json!({"type":"validate_branch_request","cwd":cwd,"branchName":b,"requestId":"r"});
        let p = call(v("main")).await;
        assert_eq!(
            *payload(&p),
            json!({"exists":true,"resolvedRef":"main","isRemote":false,"error":null,"requestId":"r"})
        );
        let p = call(v("only-remote")).await;
        assert_eq!(payload(&p)["resolvedRef"], "origin/only-remote");
        assert_eq!(payload(&p)["isRemote"], true);
        let p = call(v("nope")).await;
        assert_eq!(payload(&p)["exists"], false);
        assert_eq!(payload(&p)["error"], Value::Null);
        let p = call(v("a..b")).await;
        assert_eq!(payload(&p)["error"], "Invalid branch: a..b");
    }

    #[tokio::test]
    async fn suggestions_merge_local_and_remote_and_filter() {
        let origin = temp_repo();
        sh(&origin, &["branch", "feature/x"]);
        let clone = temp_dir().join("c");
        sh(
            &origin,
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        configure(&clone);
        sh(&clone, &["checkout", "-qb", "local-only"]);
        let cwd = clone.to_str().unwrap();
        let p = call(json!({"type":"branch_suggestions_request","cwd":cwd,"requestId":"r"})).await;
        let details = payload(&p)["branchDetails"].as_array().unwrap().clone();
        let by_name = |n: &str| details.iter().find(|d| d["name"] == n).unwrap().clone();
        assert_eq!(by_name("main")["hasLocal"], true);
        assert_eq!(by_name("main")["hasRemote"], true);
        assert_eq!(by_name("main")["localAhead"], 0);
        assert_eq!(by_name("feature/x")["hasLocal"], false);
        assert_eq!(by_name("local-only")["hasRemote"], false);
        let p = call(json!({"type":"branch_suggestions_request","cwd":cwd,"query":"origin/feat","requestId":"r"})).await;
        assert_eq!(payload(&p)["branches"], json!(["feature/x"]));
    }

    #[tokio::test]
    async fn rename_validates_renames_and_rebinds_the_pr_hint() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        sh(&repo, &["checkout", "-qb", "old-name"]);
        let meta_path = repo.join(".git/frogg/worktree.json");
        std::fs::create_dir_all(meta_path.parent().unwrap()).unwrap();
        std::fs::write(&meta_path, r#"{"version":1,"baseRefName":"main","changeRequestLookupTarget":{"headRef":"old-name"}}"#).unwrap();

        let r = |b: &str| json!({"type":"checkout.rename_branch.request","cwd":cwd,"branch":b,"requestId":"r"});
        let out = call(r("Bad Name")).await;
        assert_eq!(payload(&out)["success"], false);
        assert_eq!(payload(&out)["error"]["message"], "Branch name must contain only lowercase letters, numbers, hyphens, and forward slashes");

        let out = call(r("new-name")).await;
        assert_eq!(payload(&out)["success"], true, "{out:?}");
        assert_eq!(payload(&out)["currentBranch"], "new-name");
        assert_eq!(out.refresh, vec![cwd.to_string()]);
        let meta: Value =
            serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap()).unwrap();
        assert_eq!(
            meta["changeRequestLookupTarget"],
            json!({"headRef":"new-name","localBranchName":"new-name"})
        );
        assert_eq!(meta["baseRefName"], "main");
    }

    #[tokio::test]
    async fn discard_restores_tracked_and_cleans_untracked() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        std::fs::write(repo.join("a.txt"), "changed").unwrap();
        sh(&repo, &["add", "a.txt"]);
        std::fs::write(repo.join("new file.txt"), "x").unwrap();
        std::fs::write(repo.join("keep.txt"), "x").unwrap();
        let p = call(json!({"type":"checkout.discard_changes.request","cwd":cwd,
                            "paths":["a.txt","new file.txt"],"requestId":"r"}))
        .await;
        assert_eq!(payload(&p)["success"], true, "{p:?}");
        assert_eq!(p.refresh, vec![cwd.to_string()]);
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "one");
        assert!(!repo.join("new file.txt").exists());
        assert!(repo.join("keep.txt").exists());
    }

    #[tokio::test]
    async fn refresh_request_replies_and_schedules_refresh() {
        let p =
            call(json!({"type":"checkout.refresh.request","cwd":"/repo","requestId":"r7"})).await;
        assert_eq!(
            payload(&p),
            &json!({"cwd":"/repo","success":true,"error":null,"requestId":"r7"})
        );
        assert_eq!(p.refresh, vec!["/repo".to_string()]);
    }
}
